//! `HeraldWebhookWorker` against a throwaway `MySQL` database and a
//! recording HTTP client: the signed request, and the request rows PHP's
//! worker writes for each outcome (sent, failed, retried, hook errors).

use std::sync::{Arc, Mutex};

use phab_core::Config;
use phab_db::testing::TestDatabase;
use phab_db::worker::{Task, schedule_task};
use phab_worker::handlers::webhook::WebhookWorker;
use phab_worker::http::{HttpClient, HttpFuture, HttpRequest, HttpResponse};
use phab_worker::{Executed, LeaseOwner, Registry, Worker};
use serde_json::{Map, Value, json};

const DATABASES: &[&str] = &["worker", "repository", "differential", "herald"];

/// Records the requests and answers with `answer`.
struct Recorder {
    answer: HttpResponse,
    sent: Mutex<Vec<HttpRequest>>,
}

impl HttpClient for Recorder {
    fn send<'a>(&'a self, request: &'a HttpRequest) -> HttpFuture<'a> {
        self.sent.lock().unwrap().push(request.clone());
        Box::pin(std::future::ready(Some(self.answer.clone())))
    }
}

fn recorder(status: u32, transport_error: bool) -> Arc<Recorder> {
    Arc::new(Recorder {
        answer: HttpResponse {
            status,
            transport_error,
            body: Vec::new(),
        },
        sent: Mutex::new(Vec::new()),
    })
}

/// Webhook 1 (to 127.0.0.1:9), webhook 2 (disabled), D1 with two
/// transactions, and request 5 about D1.
async fn setup(properties: &str) -> Option<TestDatabase> {
    let test_db = TestDatabase::create(DATABASES).await?;
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_herald`.herald_webhook (id, phid, name, webhookURI, viewPolicy, \
               editPolicy, status, hmacKey, dateCreated, dateModified) VALUES \
             (1, 'PHID-HWBH-1', 'CI', 'http://127.0.0.1:9/hook?x=1', 'users', 'admin', \
               'enabled', 'abcdefghijklmnopqrstuvwxyz234567', 1, 1), \
             (2, 'PHID-HWBH-2', 'Old', 'http://127.0.0.1:9/', 'users', 'admin', 'disabled', \
               'k', 1, 1); \
             INSERT INTO `{{ns}}_differential`.differential_revision (id, title, phid, status, \
               summary, testPlan, authorPHID, dateCreated, dateModified, attached, mailKey, \
               viewPolicy, editPolicy, repositoryPHID, properties, activeDiffPHID) VALUES \
             (1, 'Ships', 'PHID-DREV-1', 'needs-review', '', '', 'PHID-USER-alice', 1, 1, '{{}}', \
               'k', 'users', 'users', NULL, '{{}}', 'PHID-DIFF-1'); \
             INSERT INTO `{{ns}}_differential`.differential_transaction (id, phid, authorPHID, \
               objectPHID, viewPolicy, editPolicy, commentPHID, commentVersion, \
               transactionType, oldValue, newValue, contentSource, metadata, dateCreated, \
               dateModified) VALUES \
             (1, 'PHID-XACT-DREV-1', 'PHID-USER-alice', 'PHID-DREV-1', 'users', 'users', NULL, \
               0, 'core:create', 'null', 'null', '{{}}', '{{}}', 1, 1), \
             (2, 'PHID-XACT-DREV-2', 'PHID-USER-alice', 'PHID-DREV-1', 'users', 'users', NULL, \
               0, 'differential.revision.title', '\"\"', '\"Ships\"', '{{}}', '{{}}', 1, 1); \
             INSERT INTO `{{ns}}_herald`.herald_webhookrequest (id, phid, webhookPHID, \
               objectPHID, status, properties, lastRequestResult, lastRequestEpoch, \
               dateCreated, dateModified) VALUES \
             (5, 'PHID-HWBR-5', 'PHID-HWBH-1', 'PHID-DREV-1', 'queued', '{properties}', 'none', \
               0, 1794600000, 1794600000)"
        ))
        .await;
    Some(test_db)
}

const PROPERTIES: &str = "{\"retry\":\"never\",\"triggerPHIDs\":[\"PHID-HRUL-1\"],\
     \"transactionPHIDs\":[\"PHID-XACT-DREV-1\",\"PHID-XACT-DREV-2\",\"PHID-XACT-DREV-9\"]}";

fn config(silent: bool) -> Config {
    let mut config = Config::default();
    let mut layer = Map::new();
    layer.insert("security.outbound-blacklist".to_owned(), json!([]));
    layer.insert("phabricator.silent".to_owned(), json!(silent));
    config.push_layer("test", layer);
    config
}

async fn run(test_db: &TestDatabase, worker: WebhookWorker, config: Config) -> Option<Executed> {
    let data = phab_core::php::json_encode(&json!({"webhookRequestPHID": "PHID-HWBR-5"}));
    let database = test_db.database();
    let mut connection = database.pool().acquire().await.unwrap();
    let task = Task {
        class: "HeraldWebhookWorker",
        data: &data,
        priority: 2000,
        object_phid: Some("PHID-HWBR-5"),
    };
    let id = schedule_task(&mut connection, database, task, 1_600_000_000)
        .await
        .unwrap();
    let mut registry = Registry::default();
    registry.register(worker);
    let worker = Worker::new(
        database.clone(),
        config,
        registry,
        LeaseOwner::new("rust-test"),
    );
    let ran = worker
        .work_on(Some(&[i64::try_from(id).unwrap()]))
        .await
        .unwrap()?;
    Some(ran.outcome.unwrap())
}

/// Request 5: its status, properties, last result and epoch.
async fn request(test_db: &TestDatabase) -> (String, Value, String, i64) {
    let sql = format!(
        "SELECT status, properties, lastRequestResult, lastRequestEpoch FROM {} WHERE id = 5",
        test_db.database().table("herald", "herald_webhookrequest")
    );
    let row = phab_db::sqlx::query(&sql)
        .fetch_one(test_db.database().pool())
        .await
        .unwrap();
    let properties = phab_db::rows::text(&row, "properties").unwrap();
    (
        phab_db::rows::text(&row, "status").unwrap(),
        serde_json::from_str(&properties).unwrap(),
        phab_db::rows::text(&row, "lastRequestResult").unwrap(),
        phab_db::rows::int(&row, "lastRequestEpoch").unwrap(),
    )
}

#[tokio::test]
async fn sends_the_signed_request() {
    let Some(test_db) = setup(PROPERTIES).await else {
        return;
    };
    let client = recorder(200, false);
    let outcome = run(
        &test_db,
        WebhookWorker::with_client(client.clone()),
        config(false),
    )
    .await;
    assert!(
        matches!(outcome, Some(Executed::Succeeded(_))),
        "{outcome:?}"
    );
    let sent = client.sent.lock().unwrap().clone();
    assert_eq!(sent.len(), 1);
    let payload = "{\n  \"object\": {\n    \"type\": \"DREV\",\n    \"phid\": \"PHID-DREV-1\"\n  \
                   },\n  \"triggers\": [\n    {\n      \"phid\": \"PHID-HRUL-1\"\n    }\n  ],\n  \
                   \"action\": {\n    \"test\": false,\n    \"silent\": false,\n    \"secure\": \
                   false,\n    \"epoch\": 1794600000\n  },\n  \"transactions\": [\n    {\n      \
                   \"phid\": \"PHID-XACT-DREV-2\"\n    },\n    {\n      \"phid\": \
                   \"PHID-XACT-DREV-1\"\n    }\n  ]\n}\n";
    assert_eq!(String::from_utf8(sent[0].body.clone()).unwrap(), payload);
    let signature =
        phab_core::hash::hmac_sha256(payload.as_bytes(), b"abcdefghijklmnopqrstuvwxyz234567")
            .unwrap();
    assert_eq!(sent[0].uri, "http://127.0.0.1:9/hook?x=1");
    assert_eq!(
        sent[0].headers,
        [
            ("Content-Type", "application/json"),
            ("X-Phabricator-Webhook-Signature", signature.as_str()),
            ("Host", "127.0.0.1:9"),
        ]
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
    );
    let (status, properties, result, epoch) = request(&test_db).await;
    assert_eq!(status, "sent");
    assert_eq!(result, "okay");
    assert!(epoch > 1_700_000_000);
    assert_eq!(properties["errorType"], "http");
    assert_eq!(properties["errorCode"], 200);
    assert_eq!(properties["retry"], "never");
    test_db.drop_databases().await;
}

#[tokio::test]
async fn fails_or_retries_failed_requests() {
    let Some(test_db) = setup(PROPERTIES).await else {
        return;
    };
    let outcome = run(
        &test_db,
        WebhookWorker::with_client(recorder(500, false)),
        config(false),
    )
    .await;
    assert!(
        matches!(&outcome, Some(Executed::FailedPermanently { .. })),
        "{outcome:?}"
    );
    let (status, properties, result, _) = request(&test_db).await;
    assert_eq!((status.as_str(), result.as_str()), ("failed", "fail"));
    assert_eq!(properties["errorCode"], 500);
    test_db.drop_databases().await;

    let Some(test_db) = setup(&PROPERTIES.replace("never", "forever")).await else {
        return;
    };
    let outcome = run(
        &test_db,
        WebhookWorker::with_client(recorder(28, true)),
        config(false),
    )
    .await;
    assert!(
        matches!(&outcome, Some(Executed::Failed { .. })),
        "{outcome:?}"
    );
    let (status, properties, result, _) = request(&test_db).await;
    assert_eq!((status.as_str(), result.as_str()), ("queued", "fail"));
    assert_eq!(properties["errorType"], "timeout");
    assert_eq!(properties["errorCode"], 28);
    test_db.drop_databases().await;
}

#[tokio::test]
async fn fails_requests_with_hook_errors() {
    let Some(test_db) = setup(PROPERTIES).await else {
        return;
    };
    let client = recorder(200, false);
    // Silent: failed, the task succeeds.
    let outcome = run(
        &test_db,
        WebhookWorker::with_client(client.clone()),
        config(true),
    )
    .await;
    assert!(
        matches!(outcome, Some(Executed::Succeeded(_))),
        "{outcome:?}"
    );
    let (status, properties, result, epoch) = request(&test_db).await;
    assert_eq!(
        (status.as_str(), result.as_str(), epoch),
        ("failed", "none", 0)
    );
    assert_eq!(properties["errorType"], "hook");
    assert_eq!(properties["errorCode"], "silent");
    // Not queued any more: a permanent failure, without writes.
    let outcome = run(
        &test_db,
        WebhookWorker::with_client(client.clone()),
        config(false),
    )
    .await;
    assert!(
        matches!(&outcome, Some(Executed::FailedPermanently { .. })),
        "{outcome:?}"
    );
    // A disabled hook, an object which doesn't load, a blacklisted URI.
    for (setup_sql, code) in [
        (
            "UPDATE `{ns}_herald`.herald_webhookrequest SET status = 'queued', webhookPHID = \
             'PHID-HWBH-2'",
            "disabled",
        ),
        (
            "UPDATE `{ns}_herald`.herald_webhookrequest SET status = 'queued', webhookPHID = \
             'PHID-HWBH-1', objectPHID = 'PHID-DREV-9'",
            "object",
        ),
    ] {
        test_db.execute(setup_sql).await;
        let outcome = run(
            &test_db,
            WebhookWorker::with_client(client.clone()),
            config(false),
        )
        .await;
        assert!(
            matches!(&outcome, Some(Executed::FailedPermanently { .. })),
            "{code}: {outcome:?}"
        );
        assert_eq!(request(&test_db).await.1["errorCode"], code);
    }
    test_db
        .execute(
            "UPDATE `{ns}_herald`.herald_webhookrequest SET status = 'queued', objectPHID = \
             'PHID-DREV-1'",
        )
        .await;
    let outcome = run(
        &test_db,
        WebhookWorker::with_client(client.clone()),
        Config::default(),
    )
    .await;
    assert!(
        matches!(&outcome, Some(Executed::FailedPermanently { .. })),
        "{outcome:?}"
    );
    assert_eq!(request(&test_db).await.1["errorCode"], "uri");
    assert!(client.sent.lock().unwrap().is_empty());
    test_db.drop_databases().await;
}

#[tokio::test]
async fn yields_in_error_backoff() {
    let Some(test_db) = setup(PROPERTIES).await else {
        return;
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let mut failures = Vec::new();
    for id in 10..20 {
        failures.push(format!(
            "({id}, 'PHID-HWBR-{id}', 'PHID-HWBH-1', 'PHID-DREV-1', 'failed', '{{}}', 'fail', \
             {now}, 1, 1)"
        ));
    }
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_herald`.herald_webhookrequest (id, phid, webhookPHID, \
               objectPHID, status, properties, lastRequestResult, lastRequestEpoch, \
               dateCreated, dateModified) VALUES {}",
            failures.join(", ")
        ))
        .await;
    let client = recorder(200, false);
    let outcome = run(
        &test_db,
        WebhookWorker::with_client(client.clone()),
        config(false),
    )
    .await;
    assert!(
        matches!(&outcome, Some(Executed::Yielded(_))),
        "{outcome:?}"
    );
    assert_eq!(request(&test_db).await.0, "queued");
    assert!(client.sent.lock().unwrap().is_empty());
    // Without a client, the task is left to PHP.
    test_db
        .execute("DELETE FROM `{ns}_herald`.herald_webhookrequest WHERE id >= 10")
        .await;
    assert!(
        run(&test_db, WebhookWorker::without_client(), config(false))
            .await
            .is_none()
    );
    test_db.drop_databases().await;
}
