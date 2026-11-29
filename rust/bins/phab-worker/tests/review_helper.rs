//! `ReviewHelperAutoRequestWorker` against a throwaway `MySQL` database and
//! a recording HTTP client: the request `ReviewHelperService::requestReview()`
//! sends, and the task's success whatever Review Helper answers.

use std::sync::{Arc, Mutex};

use phab_core::Config;
use phab_db::testing::TestDatabase;
use phab_db::worker::{Task, schedule_task};
use phab_worker::handlers::review_helper::ReviewHelperWorker;
use phab_worker::http::{HttpClient, HttpFuture, HttpRequest, HttpResponse};
use phab_worker::{Executed, LeaseOwner, Registry, Worker};
use serde_json::{Map, json};

const DATABASES: &[&str] = &["worker", "repository", "differential", "user"];

/// Records the requests and answers with `answer`.
struct Recorder {
    answer: Option<HttpResponse>,
    sent: Mutex<Vec<HttpRequest>>,
}

impl HttpClient for Recorder {
    fn send<'a>(&'a self, request: &'a HttpRequest) -> HttpFuture<'a> {
        self.sent.lock().unwrap().push(request.clone());
        Box::pin(std::future::ready(self.answer.clone()))
    }
}

fn recorder(status: u32, body: &str) -> Arc<Recorder> {
    Arc::new(Recorder {
        answer: Some(HttpResponse {
            status,
            transport_error: false,
            body: body.as_bytes().to_vec(),
        }),
        sent: Mutex::new(Vec::new()),
    })
}

/// D7 (public) by alice, with diffs 3 and 12; D8 (private).
async fn setup() -> Option<TestDatabase> {
    let test_db = TestDatabase::create(DATABASES).await?;
    test_db
        .execute(
            "INSERT INTO `{ns}_user`.user (id, phid, userName, realName, dateCreated, \
               dateModified, conduitCertificate, isSystemAgent, isDisabled, isAdmin, \
               isEmailVerified, isApproved, accountSecret, isEnrolledInMultiFactor, \
               isMailingList) VALUES \
             (5, 'PHID-USER-alice', 'alice', 'Alice', 1, 1, 'c', 0, 0, 0, 1, 1, 's', 0, 0); \
             INSERT INTO `{ns}_differential`.differential_revision (id, title, phid, status, \
               summary, testPlan, authorPHID, dateCreated, dateModified, attached, mailKey, \
               viewPolicy, editPolicy, repositoryPHID, properties, activeDiffPHID) VALUES \
             (7, 'Public', 'PHID-DREV-7', 'needs-review', '', '', 'PHID-USER-alice', \
               1794600000, 1, '{}', 'k', 'public', 'users', NULL, '{}', 'PHID-DIFF-12'), \
             (8, 'Secure', 'PHID-DREV-8', 'needs-review', '', '', 'PHID-USER-alice', \
               1794600000, 1, '{}', 'k', 'PHID-PROJ-secure', 'users', NULL, '{}', \
               'PHID-DIFF-13'); \
             INSERT INTO `{ns}_differential`.differential_diff (id, phid, revisionID, \
               authorPHID, lintStatus, unitStatus, lineCount, dateCreated, dateModified, \
               viewPolicy) VALUES \
             (3, 'PHID-DIFF-3', 7, 'PHID-USER-alice', 0, 0, 1, 1, 1, 'users'), \
             (12, 'PHID-DIFF-12', 7, 'PHID-USER-alice', 0, 0, 1, 1, 1, 'users'), \
             (13, 'PHID-DIFF-13', 8, 'PHID-USER-alice', 0, 0, 1, 1, 1, 'users')",
        )
        .await;
    Some(test_db)
}

fn config(url: &str) -> Config {
    let mut config = Config::default();
    let mut layer = Map::new();
    layer.insert("reviewhelper.url".to_owned(), json!(url));
    layer.insert("reviewhelper.auth-key".to_owned(), json!("sekrit"));
    layer.insert(
        "phabricator.base-uri".to_owned(),
        json!("http://phabricator.test/"),
    );
    config.push_layer("test", layer);
    config
}

async fn run(
    test_db: &TestDatabase,
    worker: ReviewHelperWorker,
    config: Config,
    revision: &str,
) -> Option<Executed> {
    let data = phab_core::php::json_encode(&json!({"revisionPHID": revision}));
    let database = test_db.database();
    let mut connection = database.pool().acquire().await.unwrap();
    let task = Task {
        class: "ReviewHelperAutoRequestWorker",
        data: &data,
        priority: 2000,
        object_phid: Some(revision),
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

fn succeeded(outcome: Option<&Executed>) -> bool {
    matches!(outcome, Some(Executed::Succeeded(_)))
}

#[tokio::test]
async fn requests_a_review_as_the_author() {
    let Some(test_db) = setup().await else {
        return;
    };
    let client = recorder(200, r#"{"message":"Queued","status":"queued"}"#);
    let outcome = run(
        &test_db,
        ReviewHelperWorker::with_client(client.clone()),
        config("http://rh.test/api/"),
        "PHID-DREV-7",
    )
    .await;
    assert!(succeeded(outcome.as_ref()), "{outcome:?}");
    let sent = client.sent.lock().unwrap().clone();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].method, "POST");
    assert_eq!(sent[0].uri, "http://rh.test/api/request");
    assert_eq!(
        sent[0].headers,
        [
            ("Content-Type", "application/json"),
            ("Authorization", "Bearer sekrit"),
            ("User-Agent", "Phabricator"),
            ("Origin", "http://phabricator.test"),
        ]
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
    );
    assert_eq!(
        String::from_utf8(sent[0].body.clone()).unwrap(),
        r#"{"revision_id":"7","diff_id":"12","user_id":"5","user_name":"alice","acting_capacity":"author","revision_created_at":"2026-11-13T20:00:00+00:00"}"#
    );
    assert_eq!(sent[0].timeout, Some(std::time::Duration::from_secs(30)));
    test_db.drop_databases().await;
}

#[tokio::test]
async fn succeeds_whatever_the_service_answers() {
    let Some(test_db) = setup().await else {
        return;
    };
    for (status, body) in [
        (500, "oops"),
        (422, r#"{"error_message":"No"}"#),
        (200, "[]"),
    ] {
        let client = recorder(status, body);
        let outcome = run(
            &test_db,
            ReviewHelperWorker::with_client(client.clone()),
            config("http://rh.test"),
            "PHID-DREV-7",
        )
        .await;
        assert!(succeeded(outcome.as_ref()), "{status}: {outcome:?}");
        assert_eq!(client.sent.lock().unwrap().len(), 1);
    }
    test_db.drop_databases().await;
}

#[tokio::test]
async fn skips_what_is_not_eligible() {
    let Some(test_db) = setup().await else {
        return;
    };
    let client = recorder(200, r#"{"message":"Queued"}"#);
    // A secure revision, a revision which doesn't exist, no service URL.
    for (config, revision) in [
        (config("http://rh.test"), "PHID-DREV-8"),
        (config("http://rh.test"), "PHID-DREV-9"),
        (config(""), "PHID-DREV-7"),
    ] {
        let outcome = run(
            &test_db,
            ReviewHelperWorker::with_client(client.clone()),
            config,
            revision,
        )
        .await;
        assert!(succeeded(outcome.as_ref()), "{revision}: {outcome:?}");
    }
    assert!(client.sent.lock().unwrap().is_empty());
    // Without a client, a request is left to PHP.
    let outcome = run(
        &test_db,
        ReviewHelperWorker::without_client(),
        config("http://rh.test"),
        "PHID-DREV-7",
    )
    .await;
    assert!(outcome.is_none());
    test_db.drop_databases().await;
}
