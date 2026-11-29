//! `ReviewHelperAutoRequestWorker` (moz-extensions): asks Review Helper,
//! Mozilla's AI review service (`reviewhelper.url`), to review a revision
//! on its author's behalf (`ReviewHelperService::requestReview()`).
//!
//! It writes no row: whatever Review Helper answers, or if it can't be
//! reached, the outcome is logged and the task succeeds. The request goes
//! through the worker's [`HttpClient`]; without one, tasks which would send
//! a request are left to PHP.
//!
//! Also left to PHP: task data which is not a dictionary or names the
//! revision with something else than a string, a revision without diffs
//! (PHP's `max()` of no diff ID throws an error the taskmaster doesn't
//! catch), a `phabricator.timezone` other than UTC (the request carries
//! the revision's creation date in PHP's time zone), an unusual
//! `reviewhelper.timeout` or `reviewhelper.repository-phids`, and an
//! install without `phabricator.base-uri`.

use std::sync::Arc;
use std::time::Duration;

use phab_core::{Config, php};
use phab_db::{Database, DbError, rows};
use serde_json::{Value, json};

use crate::handler::{Claim, ClaimFuture, Failure, Handler, Unleased, Work, WorkFuture};
use crate::http::{HttpClient, HttpRequest, HttpResponse, ReqwestClient};
use crate::task::ActiveTask;

/// The task class.
pub const WORKER: &str = "ReviewHelperAutoRequestWorker";

/// `PhabricatorPolicies::POLICY_PUBLIC` and `POLICY_USER`.
const OPEN_POLICIES: [&str; 2] = ["public", "users"];

/// `ReviewHelperAutoRequestWorker`, which sends requests with its client.
#[derive(Clone)]
pub struct ReviewHelperWorker {
    client: Option<Arc<dyn HttpClient>>,
}

impl Default for ReviewHelperWorker {
    /// The worker, sending requests with [`ReqwestClient`].
    fn default() -> Self {
        Self::with_client(Arc::new(ReqwestClient::default()))
    }
}

impl ReviewHelperWorker {
    /// The worker, sending requests with `client`.
    pub fn with_client(client: Arc<dyn HttpClient>) -> Self {
        Self {
            client: Some(client),
        }
    }

    /// The worker without a client: tasks which would send a request are
    /// left to PHP.
    pub fn without_client() -> Self {
        Self { client: None }
    }
}

/// The revision, as `DifferentialRevisionQuery` loads it with
/// `needDiffIDs(true)`.
struct Revision {
    id: i64,
    author_phid: Option<String>,
    view_policy: String,
    repository_phid: Option<String>,
    date_created: i64,
    diff_ids: Vec<i64>,
}

/// The author (`PhabricatorPeopleQuery`).
struct Author {
    id: i64,
    user_name: String,
}

/// What the task does.
enum Plan {
    /// Nothing: the revision doesn't load.
    Nothing,
    /// Nothing, after logging why.
    Skip(&'static str),
    /// The request to send.
    Send(HttpRequest),
    /// `makeServiceRequest()` throws before any request.
    Fail(String),
}

#[allow(clippy::needless_pass_by_value)] // For `map_err()`.
fn temporary(error: DbError) -> Failure {
    Failure::Temporary(error.to_string())
}

fn decline(reason: &str) -> Failure {
    Failure::Decline(reason.to_owned())
}

/// `DifferentialRevisionQuery::withPHIDs()` as the omnipotent viewer: not
/// a revision whose repository is gone (`willFilterPage()`).
async fn load_revision(database: &Database, phid: &str) -> Result<Option<Revision>, DbError> {
    let sql = format!(
        "SELECT r.id, r.authorPHID, r.viewPolicy, r.repositoryPHID, r.dateCreated FROM {} r \
         WHERE r.phid = ? AND (r.repositoryPHID IS NULL OR r.repositoryPHID = '' OR EXISTS \
         (SELECT 1 FROM {} p WHERE p.phid = r.repositoryPHID))",
        database.table("differential", "differential_revision"),
        database.table("repository", "repository"),
    );
    let Some(row) = phab_db::sqlx::query(&sql)
        .bind(phid)
        .fetch_optional(database.pool())
        .await?
    else {
        return Ok(None);
    };
    let id = rows::int(&row, "id")?;
    let sql = format!(
        "SELECT id FROM {} WHERE revisionID = ? ORDER BY id DESC",
        database.table("differential", "differential_diff")
    );
    let diff_ids = phab_db::sqlx::query(&sql)
        .bind(id)
        .fetch_all(database.pool())
        .await?
        .iter()
        .map(|row| rows::int(row, "id"))
        .collect::<Result<_, _>>()?;
    Ok(Some(Revision {
        id,
        author_phid: rows::opt_text(&row, "authorPHID")?,
        view_policy: rows::text(&row, "viewPolicy")?,
        repository_phid: rows::opt_text(&row, "repositoryPHID")?,
        date_created: rows::int(&row, "dateCreated")?,
        diff_ids,
    }))
}

async fn load_author(database: &Database, phid: &str) -> Result<Option<Author>, DbError> {
    let sql = format!(
        "SELECT id, userName FROM {} WHERE phid = ?",
        database.table("user", "user")
    );
    let row = phab_db::sqlx::query(&sql)
        .bind(phid)
        .fetch_optional(database.pool())
        .await?;
    row.map(|row| {
        Ok(Author {
            id: rows::int(&row, "id")?,
            user_name: rows::text(&row, "userName")?,
        })
    })
    .transpose()
}

/// `ReviewHelperService::isEligibleForReview()` without the exception for
/// new private revisions (`shouldRequestReview()`).
fn is_eligible(config: &Config, revision: &Revision) -> Result<bool, Failure> {
    if !config.truthy("reviewhelper.allow-private-revisions")
        && !OPEN_POLICIES.contains(&revision.view_policy.as_str())
    {
        return Ok(false);
    }
    let allowed = match config.value("reviewhelper.repository-phids") {
        Some(allowed) if php::is_truthy(allowed) => allowed,
        _ => return Ok(true),
    };
    let items: Vec<&Value> = match allowed {
        Value::Array(list) => list.iter().collect(),
        Value::Object(map) => map.values().collect(),
        _ => return Err(decline("an unusual reviewhelper.repository-phids")),
    };
    // in_array($phid, $allowed, true).
    let phid = revision.repository_phid.as_deref();
    Ok(items
        .iter()
        .any(|item| phid.is_some_and(|phid| item.as_str() == Some(phid))))
}

/// `date('c', $epoch)` in UTC.
fn iso_date(epoch: i64) -> Result<String, Failure> {
    let timestamp = jiff::Timestamp::from_second(epoch)
        .map_err(|_| decline("a revision created at an unusual date"))?;
    Ok(timestamp
        .to_zoned(jiff::tz::TimeZone::UTC)
        .strftime("%Y-%m-%dT%H:%M:%S+00:00")
        .to_string())
}

/// `doWork()` up to the request.
async fn plan(database: &Database, config: &Config, data: &Value) -> Result<Plan, Failure> {
    let phid = match data {
        Value::Object(data) => data.get("revisionPHID"),
        Value::Array(_) => None,
        _ => return Err(decline("task data which is not a dictionary")),
    };
    let Some(Value::String(phid)) = phid else {
        return Err(decline("revision PHIDs which are not strings"));
    };
    let Some(revision) = load_revision(database, phid).await.map_err(temporary)? else {
        return Ok(Plan::Nothing);
    };
    let author = match &revision.author_phid {
        Some(author) => load_author(database, author).await.map_err(temporary)?,
        None => None,
    };
    let Some(author) = author else {
        return Ok(Plan::Skip("The revision author could not be loaded."));
    };
    if !is_eligible(config, &revision)? {
        return Ok(Plan::Skip("The revision is no longer eligible."));
    }
    // requestReview(): the author is the viewer, so the capacity is
    // "author"; IDs are strings, as LiskDAO and queryfx_all() give them.
    let diff_id = revision
        .diff_ids
        .iter()
        .max()
        .ok_or_else(|| decline("a revision without diffs"))?;
    match config.value("phabricator.timezone") {
        None | Some(Value::Null) => {}
        Some(Value::String(zone)) if zone.is_empty() || zone == "UTC" => {}
        Some(_) => return Err(decline("a phabricator.timezone other than UTC")),
    }
    let payload = json!({
        "revision_id": revision.id.to_string(),
        "diff_id": diff_id.to_string(),
        "user_id": author.id.to_string(),
        "user_name": author.user_name,
        "acting_capacity": "author",
        "revision_created_at": iso_date(revision.date_created)?,
    });
    // makeServiceRequest().
    let service_url = match config.value("reviewhelper.url") {
        Some(Value::String(url)) if php::is_truthy_str(url) => url,
        Some(value) if php::is_truthy(value) => {
            return Err(decline("an unusual reviewhelper.url"));
        }
        _ => {
            return Ok(Plan::Fail(
                "Review Helper service is not configured.".to_owned(),
            ));
        }
    };
    let auth_key = config
        .value("reviewhelper.auth-key")
        .map(php::string_cast)
        .unwrap_or_default();
    let timeout = match config.value("reviewhelper.timeout") {
        None => 30,
        Some(Value::Number(number)) => number
            .as_u64()
            .ok_or_else(|| decline("an unusual reviewhelper.timeout"))?,
        Some(_) => return Err(decline("an unusual reviewhelper.timeout")),
    };
    let origin = config
        .base_uri()
        .map_err(|_| decline("an install without phabricator.base-uri"))?
        .trim_end_matches('/')
        .to_owned();
    Ok(Plan::Send(HttpRequest {
        method: "POST".to_owned(),
        uri: format!("{}/request", service_url.trim_end_matches('/')),
        headers: vec![
            ("Content-Type".to_owned(), "application/json".to_owned()),
            ("Authorization".to_owned(), format!("Bearer {auth_key}")),
            ("User-Agent".to_owned(), "Phabricator".to_owned()),
            ("Origin".to_owned(), origin),
        ],
        body: php::json_encode(&payload).into_bytes(),
        timeout: (timeout > 0).then(|| Duration::from_secs(timeout)),
    }))
}

/// The answer of `makeServiceRequest()` and `requestReview()`: the
/// `status` Review Helper gave, or the message of the exception.
fn read_answer(response: Option<&HttpResponse>) -> Result<Option<Value>, String> {
    let Some(response) = response else {
        return Err("Review Helper returned an HTTP error.".to_owned());
    };
    if response.is_timeout() {
        return Err("Review Helper request timed out. Please try again later.".to_owned());
    }
    let decoded = serde_json::from_slice::<Value>(&response.body).ok();
    if !response.transport_error
        && response.status == 422
        && let Some(Value::Object(data)) = &decoded
        && let Some(message) = data.get("error_message")
    {
        return Err(php::string_cast(message).into_owned());
    }
    if response.is_error() {
        return Err(format!(
            "Review Helper returned an HTTP error ({}).",
            response.status
        ));
    }
    let data = match decoded {
        Some(Value::Object(data)) => data,
        // A list is an array without a "message".
        Some(Value::Array(_)) => {
            return Err(
                "The AI review service returned an unexpected or malformed response.".to_owned(),
            );
        }
        Some(_) => return Err("Review Helper returned an unexpected response.".to_owned()),
        None => return Err("Review Helper returned malformed JSON.".to_owned()),
    };
    if !data.contains_key("message") {
        return Err(
            "The AI review service returned an unexpected or malformed response.".to_owned(),
        );
    }
    Ok(data.get("status").cloned())
}

impl ReviewHelperWorker {
    async fn run(&self, database: &Database, config: &Config, data: &Value) -> Result<(), Failure> {
        let revision_id = data.get("revisionPHID").cloned().unwrap_or_default();
        let request = match plan(database, config, data).await? {
            Plan::Nothing => return Ok(()),
            Plan::Skip(reason) => {
                tracing::info!(%revision_id, reason, "Skipped automatic AI review request");
                return Ok(());
            }
            Plan::Fail(error) => {
                tracing::warn!(%revision_id, error, "Automatic AI review request failed");
                return Ok(());
            }
            Plan::Send(request) => request,
        };
        let client = self
            .client
            .as_ref()
            .ok_or_else(|| decline("requests to Review Helper without an HTTP client"))?;
        let response = client.send(&request).await;
        match read_answer(response.as_ref()) {
            Ok(status) => {
                tracing::info!(%revision_id, ?status, "Requested automatic AI review");
            }
            Err(error) => {
                tracing::warn!(%revision_id, error, "Automatic AI review request failed");
            }
        }
        Ok(())
    }
}

impl Handler for ReviewHelperWorker {
    fn class(&self) -> &'static str {
        WORKER
    }

    /// Service errors are logged, so only unexpected ones are retried.
    fn maximum_retry_count(&self, _task: &ActiveTask) -> Result<Option<i64>, Failure> {
        Ok(Some(2))
    }

    fn inspect<'a>(&'a self, task: &'a Unleased<'a>) -> ClaimFuture<'a> {
        Box::pin(async move {
            match plan(task.database, task.config, task.data).await {
                Ok(Plan::Send(_)) if self.client.is_none() => {
                    Claim::Decline("requests to Review Helper without an HTTP client".to_owned())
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

    fn answer(status: u32, body: &str) -> HttpResponse {
        HttpResponse {
            status,
            transport_error: false,
            body: body.as_bytes().to_vec(),
        }
    }

    #[test]
    fn reads_answers_as_php() {
        assert_eq!(
            read_answer(Some(&answer(200, r#"{"message":"ok","status":"queued"}"#))),
            Ok(Some(json!("queued")))
        );
        assert_eq!(
            read_answer(Some(&answer(200, r#"{"message":"ok"}"#))),
            Ok(None)
        );
        assert_eq!(
            read_answer(Some(&answer(422, r#"{"error_message":"Too big"}"#))),
            Err("Too big".to_owned())
        );
        assert_eq!(
            read_answer(Some(&answer(422, "nope"))),
            Err("Review Helper returned an HTTP error (422).".to_owned())
        );
        assert_eq!(
            read_answer(Some(&answer(200, "nope"))),
            Err("Review Helper returned malformed JSON.".to_owned())
        );
        assert_eq!(
            read_answer(Some(&answer(200, "3"))),
            Err("Review Helper returned an unexpected response.".to_owned())
        );
        assert_eq!(
            read_answer(Some(&answer(200, "[]"))),
            Err("The AI review service returned an unexpected or malformed response.".to_owned())
        );
        let timeout = HttpResponse {
            status: 28,
            transport_error: true,
            body: Vec::new(),
        };
        assert_eq!(
            read_answer(Some(&timeout)),
            Err("Review Helper request timed out. Please try again later.".to_owned())
        );
    }

    #[test]
    fn dates_like_php() {
        assert_eq!(
            iso_date(1_794_600_000).unwrap(),
            "2026-11-13T20:00:00+00:00"
        );
    }
}
