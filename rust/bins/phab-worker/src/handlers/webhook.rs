//! `HeraldWebhookWorker`: sends a Herald webhook request
//! (`herald_webhookrequest`, queued by Herald's "Call webhooks" action, the
//! firehose and `/herald/webhook/test/`) to its webhook's URI, signed
//! with the webhook's HMAC key, and records how it went on the request's
//! row: `sent`, or `failed` with the error, or retried for requests in
//! `forever` retry mode. The request goes through the worker's
//! [`HttpClient`]; without one, requests are left to PHP.
//!
//! Requests about revisions, commits and webhooks are sent (the objects
//! `PhabricatorObjectQuery` loads, with their transactions); those about
//! other objects are left to PHP, as are request PHIDs which are not
//! strings, unusual request properties, webhook URIs `PhutilURI` would
//! parse differently, `daemon.lock-log` (the lock log PHP writes) and
//! failures of the request Rust can't name with cURL's error number.

use std::sync::Arc;
use std::time::Duration;

use phab_core::{Config, Phid, php};
use phab_db::sqlx::pool::PoolConnection;
use phab_db::sqlx::{self, MySql};
use phab_db::{Database, DbError, rows};
use serde_json::{Map, Value, json};

use crate::handler::{Claim, ClaimFuture, Failure, Handler, Unleased, Work, WorkFuture};
use crate::http::{HttpClient, HttpRequest, ReqwestClient};

/// The task class.
pub const WORKER: &str = "HeraldWebhookWorker";

/// `getErrorBackoffWindow()`: 5 minutes.
const BACKOFF_WINDOW: i64 = 5 * 60;

/// `setTimeout(15)`.
const TIMEOUT: Duration = Duration::from_secs(15);

/// `HeraldWebhookWorker`, which sends requests with its client.
#[derive(Clone)]
pub struct WebhookWorker {
    client: Option<Arc<dyn HttpClient>>,
}

impl Default for WebhookWorker {
    /// The worker, sending requests with [`ReqwestClient`].
    fn default() -> Self {
        Self::with_client(Arc::new(ReqwestClient::default()))
    }
}

impl WebhookWorker {
    /// The worker, sending requests with `client`.
    pub fn with_client(client: Arc<dyn HttpClient>) -> Self {
        Self {
            client: Some(client),
        }
    }

    /// The worker without a client: requests are left to PHP.
    pub fn without_client() -> Self {
        Self { client: None }
    }
}

/// The request and its webhook.
struct Request {
    id: i64,
    phid: String,
    object_phid: String,
    status: String,
    properties: Map<String, Value>,
    date_created: i64,
    hook_phid: String,
    hook_uri: String,
    hook_status: String,
    hmac_key: String,
}

#[allow(clippy::needless_pass_by_value)] // For `map_err()`.
fn temporary(error: DbError) -> Failure {
    Failure::Temporary(error.to_string())
}

fn decline(reason: &str) -> Failure {
    Failure::Decline(reason.to_owned())
}

/// `HeraldWebhookRequestQuery::withPHIDs()`, which drops requests whose
/// webhook doesn't load.
async fn load(database: &Database, phid: &str) -> Result<Option<Request>, Failure> {
    let sql = format!(
        "SELECT r.id, r.phid, r.objectPHID, r.status, r.properties, r.dateCreated, \
         h.phid AS hookPHID, h.webhookURI, h.status AS hookStatus, h.hmacKey FROM {} r JOIN {} h \
         ON h.phid = r.webhookPHID WHERE r.phid = ?",
        database.table("herald", "herald_webhookrequest"),
        database.table("herald", "herald_webhook"),
    );
    let row = sqlx::query(&sql)
        .bind(phid)
        .fetch_optional(database.pool())
        .await
        .map_err(|error| temporary(error.into()))?;
    let Some(row) = row else {
        return Ok(None);
    };
    let read = || -> Result<Request, DbError> {
        Ok(Request {
            id: rows::int(&row, "id")?,
            phid: rows::text(&row, "phid")?,
            object_phid: rows::text(&row, "objectPHID")?,
            status: rows::text(&row, "status")?,
            properties: Map::new(),
            date_created: rows::int(&row, "dateCreated")?,
            hook_phid: rows::text(&row, "hookPHID")?,
            hook_uri: rows::text(&row, "webhookURI")?,
            hook_status: rows::text(&row, "hookStatus")?,
            hmac_key: rows::text(&row, "hmacKey")?,
        })
    };
    let mut request = read().map_err(temporary)?;
    let properties = rows::text(&row, "properties").map_err(temporary)?;
    request.properties = match serde_json::from_str::<Value>(&properties) {
        Ok(Value::Object(map)) => map
            .iter()
            .map(|(key, value)| (key.clone(), php::round_trip(value)))
            .collect(),
        Ok(Value::Array(list)) if list.is_empty() => Map::new(),
        _ => return Err(decline("webhook requests with unusual properties")),
    };
    Ok(Some(request))
}

/// The table of the object's transactions, if `PhabricatorObjectQuery`
/// loads it: revisions (whose repository loads), commits (whose
/// repository loads) and webhooks.
async fn object_transactions(database: &Database, phid: &str) -> Result<Option<String>, Failure> {
    let (exists, transactions) = match Phid::new(phid).phid_type().as_str() {
        "DREV" => (
            format!(
                "SELECT 1 FROM {} r WHERE r.phid = ? AND (r.repositoryPHID IS NULL OR \
                 r.repositoryPHID = '' OR EXISTS (SELECT 1 FROM {} p WHERE p.phid = \
                 r.repositoryPHID))",
                database.table("differential", "differential_revision"),
                database.table("repository", "repository"),
            ),
            database.table("differential", "differential_transaction"),
        ),
        "CMIT" => (
            format!(
                "SELECT 1 FROM {} c JOIN {} r ON r.id = c.repositoryID WHERE c.phid = ?",
                database.table("repository", "repository_commit"),
                database.table("repository", "repository"),
            ),
            database.table("audit", "audit_transaction"),
        ),
        "HWBH" => (
            format!(
                "SELECT 1 FROM {} WHERE phid = ?",
                database.table("herald", "herald_webhook")
            ),
            database.table("herald", "herald_webhooktransaction"),
        ),
        _ => return Err(decline("webhook requests about other objects")),
    };
    let found = sqlx::query(&exists)
        .bind(phid)
        .fetch_optional(database.pool())
        .await
        .map_err(|error| temporary(error.into()))?;
    Ok(found.map(|_| transactions))
}

/// The PHIDs of the request's transactions which load, in the query's
/// order (newest first).
async fn transaction_phids(
    database: &Database,
    table: &str,
    object_phid: &str,
    phids: &[String],
) -> Result<Vec<String>, DbError> {
    if phids.is_empty() {
        return Ok(Vec::new());
    }
    let sql = format!(
        "SELECT phid FROM {table} WHERE objectPHID = ? AND phid IN ({}) ORDER BY id DESC",
        phab_db::placeholders(phids.len())
    );
    phab_db::bind_all(
        sqlx::query(&sql).bind(object_phid),
        phids.iter().map(String::as_str),
    )
    .fetch_all(database.pool())
    .await?
    .iter()
    .map(|row| rows::text(row, "phid"))
    .collect()
}

/// A list of PHIDs among the properties (`getTransactionPHIDs()`,
/// `getTriggerPHIDs()`).
fn phid_list(properties: &Map<String, Value>, key: &str) -> Result<Vec<String>, Failure> {
    let items: Vec<&Value> = match properties.get(key) {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(list)) => list.iter().collect(),
        Some(Value::Object(map)) => map.values().collect(),
        Some(_) => return Err(decline("webhook requests with unusual properties")),
    };
    items
        .into_iter()
        .map(|item| {
            item.as_str()
                .map(str::to_owned)
                .ok_or_else(|| decline("webhook requests with unusual properties"))
        })
        .collect()
}

/// `PhabricatorGlobalLock::newLock('webhook(<phid>)')->lock()`, without
/// waiting: `None` when another process holds it.
async fn lock(
    database: &Database,
    hook_phid: &str,
) -> Result<Option<(PoolConnection<MySql>, String)>, DbError> {
    let digest = |text: &str| {
        let bytes = phab_core::hash::digest_to_length(text.as_bytes(), 20).unwrap_or_default();
        String::from_utf8_lossy(&bytes).into_owned()
    };
    let name = format!(
        "ph:{}:{}",
        digest(database.namespace()),
        digest(&format!("webhook({hook_phid})()"))
    );
    let mut connection = database.pool().acquire().await?;
    let held: Option<i64> = sqlx::query_scalar("SELECT GET_LOCK(?, 0)")
        .bind(&name)
        .fetch_one(&mut *connection)
        .await?;
    Ok((held == Some(1)).then_some((connection, name)))
}

async fn unlock(mut connection: PoolConnection<MySql>, name: &str) -> Result<(), DbError> {
    sqlx::query("SELECT RELEASE_LOCK(?)")
        .bind(name)
        .execute(&mut *connection)
        .await?;
    Ok(())
}

/// `save()` of the request after its properties, status and last request
/// changed: Lisk writes every column, `dateModified` now.
async fn save(
    database: &Database,
    request: &Request,
    status: &str,
    (result, epoch): (&str, i64),
    now: i64,
) -> Result<(), DbError> {
    let sql = format!(
        "UPDATE {} SET status = ?, properties = ?, lastRequestResult = ?, lastRequestEpoch = ?, \
         dateModified = ? WHERE id = ?",
        database.table("herald", "herald_webhookrequest")
    );
    sqlx::query(&sql)
        .bind(status)
        .bind(php::json_encode(&Value::Object(request.properties.clone())))
        .bind(result)
        .bind(epoch)
        .bind(now)
        .bind(request.id)
        .execute(database.pool())
        .await?;
    Ok(())
}

/// `failRequest()`: failed with a hook error, no request made.
async fn fail_request(
    database: &Database,
    request: &mut Request,
    code: &str,
    now: i64,
) -> Result<(), Failure> {
    request
        .properties
        .insert("errorType".to_owned(), json!("hook"));
    request
        .properties
        .insert("errorCode".to_owned(), json!(code));
    save(database, request, "failed", ("none", 0), now)
        .await
        .map_err(temporary)
}

/// What the task found before it calls the webhook.
enum Plan {
    /// Not leased by PHP's query either: a permanent failure without
    /// writes.
    Fail(String),
    /// `failRequest()` with this error, then a permanent failure with this
    /// message, or success.
    FailRequest(Box<Request>, &'static str, Option<String>),
    /// The request to send to `fetch_uri`, with its `Host` header.
    Call {
        request: Box<Request>,
        fetch: (String, Option<String>),
        transactions: Vec<String>,
    },
}

/// `doWork()` up to the lock, without writing.
async fn plan(database: &Database, config: &Config, data: &Value) -> Result<Plan, Failure> {
    let phid = match data {
        Value::Object(data) => data.get("webhookRequestPHID"),
        _ => return Err(decline("task data which is not a dictionary")),
    };
    let Some(Value::String(phid)) = phid else {
        return Err(decline("webhook request PHIDs which are not strings"));
    };
    let Some(request) = load(database, phid).await? else {
        return Ok(Plan::Fail(format!(
            "Unable to load webhook request (\"{phid}\"). It may have been garbage collected."
        )));
    };
    if request.status != "queued" {
        let message = format!(
            "Webhook request (\"{phid}\") is not in \"queued\" status (actual status is \
             \"{}\"). Declining call to hook.",
            request.status
        );
        return Ok(Plan::Fail(message));
    }
    if config.truthy("phabricator.silent") {
        return Ok(Plan::FailRequest(Box::new(request), "silent", None));
    }
    if request.hook_status == "disabled" {
        let message = format!(
            "Associated hook (\"{}\") for webhook request (\"{phid}\") is disabled.",
            request.hook_phid
        );
        return Ok(Plan::FailRequest(
            Box::new(request),
            "disabled",
            Some(message),
        ));
    }
    let fetch = phab_app_harbormaster::engine::safe_remote_uri(config, &request.hook_uri)
        .await
        .map_err(|error| Failure::Decline(error.to_string()))?;
    let Some(fetch) = fetch else {
        let message = format!(
            "Associated hook (\"{}\") for webhook request (\"{phid}\") has invalid fetch URI.",
            request.hook_phid
        );
        return Ok(Plan::FailRequest(Box::new(request), "uri", Some(message)));
    };
    let Some(table) = object_transactions(database, &request.object_phid).await? else {
        let message = format!(
            "Unable to load object (\"{}\") for webhook request (\"{phid}\").",
            request.object_phid
        );
        return Ok(Plan::FailRequest(
            Box::new(request),
            "object",
            Some(message),
        ));
    };
    let wanted = phid_list(&request.properties, "transactionPHIDs")?;
    let transactions = transaction_phids(database, &table, &request.object_phid, &wanted)
        .await
        .map_err(temporary)?;
    phid_list(&request.properties, "triggerPHIDs")?;
    if config.truthy("daemon.lock-log") {
        return Err(decline("lock logs (daemon.lock-log)"));
    }
    Ok(Plan::Call {
        request: Box::new(request),
        fetch,
        transactions,
    })
}

/// The JSON `callWebhookWithLock()` posts.
fn payload(request: &Request, transactions: &[String]) -> Result<String, Failure> {
    let property = |key: &str| request.properties.get(key).cloned().unwrap_or(json!(false));
    let triggers = phid_list(&request.properties, "triggerPHIDs")?;
    let object = Phid::new(request.object_phid.as_str());
    let value = json!({
        "object": {"type": object.phid_type().as_str(), "phid": request.object_phid},
        "triggers": triggers.iter().map(|phid| json!({"phid": phid})).collect::<Vec<_>>(),
        "action": {
            "test": property("test"),
            "silent": property("silent"),
            "secure": property("secure"),
            "epoch": request.date_created,
        },
        "transactions": transactions.iter().map(|phid| json!({"phid": phid})).collect::<Vec<_>>(),
    });
    let Value::Object(map) = value else {
        unreachable!("an object literal");
    };
    Ok(phab_app_config::json::encode_formatted(&map))
}

impl WebhookWorker {
    async fn run(&self, database: &Database, config: &Config, data: &Value) -> Result<(), Failure> {
        let now = crate::time();
        let (mut request, fetch, transactions) = match plan(database, config, data).await? {
            Plan::Fail(message) => return Err(Failure::Permanent(message)),
            Plan::FailRequest(mut request, code, message) => {
                fail_request(database, &mut request, code, now).await?;
                return message.map_or(Ok(()), |message| Err(Failure::Permanent(message)));
            }
            Plan::Call {
                request,
                fetch,
                transactions,
            } => (request, fetch, transactions),
        };
        let client = self
            .client
            .as_ref()
            .ok_or_else(|| decline("webhook requests without an HTTP client"))?;
        let Some((connection, name)) = lock(database, &request.hook_phid)
            .await
            .map_err(temporary)?
        else {
            return Err(Failure::Yield(15));
        };
        let outcome = self
            .call(
                database,
                client.as_ref(),
                &mut request,
                (fetch, &transactions),
            )
            .await;
        unlock(connection, &name).await.map_err(temporary)?;
        outcome
    }

    /// `callWebhookWithLock()`.
    async fn call(
        &self,
        database: &Database,
        client: &dyn HttpClient,
        request: &mut Request,
        ((fetch_uri, host), transactions): ((String, Option<String>), &[String]),
    ) -> Result<(), Failure> {
        let hook = Phid::new(request.hook_phid.as_str());
        let now = crate::time();
        if phab_app_herald::webhook::is_in_error_backoff(database, &hook, now)
            .await
            .map_err(temporary)?
        {
            return Err(Failure::Yield(BACKOFF_WINDOW));
        }
        let payload = payload(request, transactions)?;
        let signature =
            phab_core::hash::hmac_sha256(payload.as_bytes(), request.hmac_key.as_bytes())
                .map_err(|error| Failure::Temporary(error.to_string()))?;
        let mut headers = vec![
            ("Content-Type".to_owned(), "application/json".to_owned()),
            ("X-Phabricator-Webhook-Signature".to_owned(), signature),
        ];
        if let Some(host) = host {
            headers.push(("Host".to_owned(), host));
        }
        let sent = HttpRequest {
            method: "POST".to_owned(),
            uri: fetch_uri,
            headers,
            body: payload.into_bytes(),
            timeout: Some(TIMEOUT),
        };
        let response = client
            .send(&sent)
            .await
            .ok_or_else(|| decline("a webhook request which failed without a cURL error"))?;
        let error_type = if response.is_timeout() {
            "timeout"
        } else {
            "http"
        };
        request
            .properties
            .insert("errorType".to_owned(), json!(error_type));
        request
            .properties
            .insert("errorCode".to_owned(), json!(response.status));
        let now = crate::time();
        if !response.is_error() {
            return save(database, request, "sent", ("okay", now), now)
                .await
                .map_err(temporary);
        }
        let retry = request.properties.get("retry").and_then(Value::as_str) == Some("forever");
        let failed = format!(
            "Webhook request (\"{}\", to \"{}\") failed ({error_type} / {}).",
            request.phid, request.hook_uri, response.status
        );
        if retry {
            save(
                database,
                request,
                &request.status.clone(),
                ("fail", now),
                now,
            )
            .await
            .map_err(temporary)?;
            return Err(Failure::Temporary(format!(
                "{failed} The request will be retried."
            )));
        }
        save(database, request, "failed", ("fail", now), now)
            .await
            .map_err(temporary)?;
        Err(Failure::Permanent(format!(
            "{failed} The request will not be retried."
        )))
    }
}

impl Handler for WebhookWorker {
    fn class(&self) -> &'static str {
        WORKER
    }

    fn inspect<'a>(&'a self, task: &'a Unleased<'a>) -> ClaimFuture<'a> {
        Box::pin(async move {
            match plan(task.database, task.config, task.data).await {
                Ok(Plan::Call { .. }) if self.client.is_none() => {
                    Claim::Decline("webhook requests without an HTTP client".to_owned())
                }
                Ok(_) | Err(Failure::Temporary(_)) => Claim::Take,
                Err(failure) => Claim::Decline(failure.to_string()),
            }
        })
    }

    fn do_work<'a>(&'a self, work: &'a Work<'a>) -> WorkFuture<'a> {
        Box::pin(async move { self.run(work.database, work.config, work.data()).await })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signs_phutil_json() {
        let request = Request {
            id: 1,
            phid: "PHID-HWBR-1".to_owned(),
            object_phid: "PHID-DREV-1".to_owned(),
            status: "queued".to_owned(),
            properties: json!({"retry": "never", "triggerPHIDs": ["PHID-USER-1"], "test": true})
                .as_object()
                .cloned()
                .unwrap(),
            date_created: 1_794_600_000,
            hook_phid: "PHID-HWBH-1".to_owned(),
            hook_uri: "http://example.test/".to_owned(),
            hook_status: "enabled".to_owned(),
            hmac_key: "k".to_owned(),
        };
        assert_eq!(
            payload(&request, &["PHID-XACT-DREV-1".to_owned()]).unwrap(),
            "{\n  \"object\": {\n    \"type\": \"DREV\",\n    \"phid\": \"PHID-DREV-1\"\n  },\n  \
             \"triggers\": [\n    {\n      \"phid\": \"PHID-USER-1\"\n    }\n  ],\n  \
             \"action\": {\n    \"test\": true,\n    \"silent\": false,\n    \"secure\": \
             false,\n    \"epoch\": 1794600000\n  },\n  \"transactions\": [\n    {\n      \
             \"phid\": \"PHID-XACT-DREV-1\"\n    }\n  ]\n}\n"
        );
    }
}
