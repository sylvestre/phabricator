//! The Herald writes of the web interface against a test database:
//! disabling and enabling rules, the rule editor, and the test console.
//!
//! Root is an administrator, who may edit global rules; Alice wrote the
//! personal rule H2. H1 is a global revision rule.

// Few databases, many scenarios each: creating schemas is slow.
#![allow(clippy::too_many_lines)]

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use axum::response::Response;
use phab_auth::Outcome;
use phab_auth::csrf::{self, CsrfSecret};
use phab_core::{Config, Phid, hash};
use phab_db::Database;
use phab_db::testing::TestDatabase;
use phab_web::{FALLBACK_HEADER, WebState};
use serde_json::{Map, Value, json};
use tower::ServiceExt;

const NOW: i64 = 1_700_000_000;
/// A user's `accountSecret`, which fills its `binary(64)` column.
const ACCOUNT_SECRET: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const DIGEST_KEY_HEX: &str = "00112233445566778899aabbccddeeff";
const WEB_SOURCE: &str = r#"{"source":"web","params":[]}"#;

const DATABASES: &[&str] = &[
    "user",
    "policy",
    "spaces",
    "conduit",
    "auth",
    "herald",
    "worker",
    "search",
    "project",
    "differential",
    "repository",
    "file",
    "harbormaster",
];

struct State {
    database: Database,
    config: Config,
    remarkup: phab_remarkup::Engine,
}

impl WebState for State {
    fn database(&self) -> &Database {
        &self.database
    }

    fn config(&self) -> &Config {
        &self.config
    }

    fn now(&self) -> i64 {
        NOW
    }

    fn remarkup(&self) -> &phab_remarkup::Engine {
        &self.remarkup
    }

    fn php(&self) -> Option<&phab_web::php::PhpConduit> {
        None
    }

    fn hostname(&self) -> Option<&str> {
        Some("web1")
    }
}

fn session_key(token: &str) -> String {
    hash::hmac_sha256(token.as_bytes(), &hex::decode(DIGEST_KEY_HEX).unwrap()).unwrap()
}

fn config() -> Config {
    let mut config = Config::default();
    let mut values = Map::new();
    values.insert(
        "phabricator.base-uri".to_owned(),
        json!("http://phabricator.test/"),
    );
    config.push_layer("test", values);
    config
}

async fn setup() -> Option<TestDatabase> {
    let test_db = TestDatabase::create(DATABASES).await?;
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_user`.user (id, phid, userName, realName, dateCreated, \
               dateModified, conduitCertificate, isSystemAgent, isDisabled, isAdmin, \
               isEmailVerified, isApproved, accountSecret, isEnrolledInMultiFactor, \
               isMailingList) VALUES \
             (1, 'PHID-USER-root', 'root', 'Root', 1, 1, 'c', 0, 0, 1, 1, 1, '{secret}', 0, 0), \
             (2, 'PHID-USER-alice', 'alice', 'Alice', 1, 1, 'c', 0, 0, 0, 1, 1, '{secret}', 0, \
               0); \
             INSERT INTO `{{ns}}_auth`.auth_hmackey (keyName, keyValue, dateCreated, dateModified) \
             VALUES ('session.digest', '{DIGEST_KEY_HEX}', 1, 1), ('csrf', '6b3379', 1, 1); \
             INSERT INTO `{{ns}}_user`.phabricator_session \
               (userPHID, type, sessionKey, sessionStart, sessionExpires, phid, isPartial, \
                highSecurityUntil) VALUES \
             ('PHID-USER-root', 'web', '{root}', 1699000000, {expires}, 'PHID-SSSN-1', 0, NULL), \
             ('PHID-USER-alice', 'web', '{alice}', 1699000000, {expires}, 'PHID-SSSN-2', 0, \
               NULL); \
             INSERT INTO `{{ns}}_herald`.herald_rule (id, name, authorPHID, contentType, \
               mustMatchAll, configVersion, dateCreated, dateModified, repetitionPolicy, ruleType, \
               phid, isDisabled, triggerObjectPHID) VALUES \
             (1, 'Tag CI', 'PHID-USER-root', 'differential', 1, 38, 1, 1, 'every', 'global', \
               'PHID-HRUL-1', 0, NULL), \
             (2, 'Mine', 'PHID-USER-alice', 'differential', 0, 37, 1, 1, 'first', 'personal', \
               'PHID-HRUL-2', 1, NULL); \
             INSERT INTO `{{ns}}_herald`.herald_condition (id, ruleID, fieldName, fieldCondition, \
               value) VALUES \
             (1, 1, 'differential.revision.title', 'contains', '\"ci\"'), \
             (2, 2, 'cc', 'exists', 'null'); \
             INSERT INTO `{{ns}}_herald`.herald_action (id, ruleID, action, target) VALUES \
             (1, 1, 'projects.add', '[\"PHID-PROJ-ci\"]'), \
             (2, 2, 'email.self', 'null'); \
             INSERT INTO `{{ns}}_herald`.edge (src, type, dst, dateCreated, seq) VALUES \
             ('PHID-HRUL-1', 21, 'PHID-USER-alice', 1, 0); \
             INSERT INTO `{{ns}}_herald`.herald_savedheader (phid, header) VALUES \
             ('PHID-HRUL-1', '<3>')",
            secret = ACCOUNT_SECRET,
            root = session_key("root-token"),
            alice = session_key("alice-token"),
            expires = NOW + 29 * 86_400,
        ))
        .await;
    Some(test_db)
}

async fn csrf_token(test_db: &TestDatabase, user: &str) -> String {
    let Outcome::Done(key) = csrf::load_key(test_db.database()).await.unwrap() else {
        panic!("no CSRF key");
    };
    let secret = CsrfSecret::for_session(
        &Phid::new(format!("PHID-USER-{user}")),
        ACCOUNT_SECRET,
        &session_key(&format!("{user}-token")),
    );
    csrf::new_token(&secret, &key, NOW).unwrap()
}

async fn send(test_db: &TestDatabase, request: Request<Body>) -> Response {
    send_styled(test_db, request, true).await
}

/// Sends `request` in the modern style, or in the default Phabricator
/// style.
async fn send_styled(test_db: &TestDatabase, request: Request<Body>, modern: bool) -> Response {
    let config = config();
    let state = Arc::new(State {
        database: test_db.database().clone(),
        remarkup: phab_web::remarkup::new_engine(&config),
        config,
    });
    let router = phab_web::router::<State>();
    let router = if modern {
        router.layer(axum::middleware::map_request(modern_style))
    } else {
        router
    };
    router.with_state(state).oneshot(request).await.unwrap()
}

/// Posts a form as `user`, with `__form__` and a valid CSRF token.
async fn post(test_db: &TestDatabase, user: &str, path: &str, pairs: &[(&str, &str)]) -> Response {
    post_styled(test_db, user, (path, pairs), true).await
}

/// Posts a form as [`post()`] does, in the modern style or not.
async fn post_styled(
    test_db: &TestDatabase,
    user: &str,
    (path, pairs): (&str, &[(&str, &str)]),
    modern: bool,
) -> Response {
    let token = csrf_token(test_db, user).await;
    let mut all = vec![("__form__", "1"), ("__csrf__", token.as_str())];
    all.extend_from_slice(pairs);
    let body = form_urlencoded::Serializer::new(String::new())
        .extend_pairs(&all)
        .finish();
    let request = Request::post(path)
        .header(header::COOKIE, format!("phsid={user}-token; phab_ui=rust"))
        .header(header::HOST, "phabricator.test")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(body))
        .unwrap();
    send_styled(test_db, request, modern).await
}

/// Gets a page as `user`: its status and body.
async fn page(test_db: &TestDatabase, user: &str, path: &str) -> (StatusCode, String) {
    let request = Request::get(path)
        .header(header::COOKIE, format!("phsid={user}-token; phab_ui=rust"))
        .header(header::HOST, "phabricator.test")
        .body(Body::empty())
        .unwrap();
    let response = send(test_db, request).await;
    let status = response.status();
    let reason = response
        .headers()
        .get(FALLBACK_HEADER)
        .map(|value| value.to_str().unwrap().to_owned());
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let body = String::from_utf8_lossy(&body).into_owned();
    (
        status,
        reason.map_or(body, |reason| format!("fallback: {reason}")),
    )
}

/// The modern form again with PHP's errors, nothing written.
async fn modern_errors(response: Response) -> String {
    assert_eq!(response.status(), StatusCode::OK, "{response:?}");
    assert!(response.headers().get(FALLBACK_HEADER).is_none());
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let body = String::from_utf8_lossy(&body).into_owned();
    assert!(
        body.contains("<ul class=\"errors\" role=\"alert\">"),
        "{body}"
    );
    body
}

fn fallback_reason(response: &Response) -> &str {
    assert_eq!(
        response.status(),
        StatusCode::MISDIRECTED_REQUEST,
        "{response:?}"
    );
    response.headers()[FALLBACK_HEADER].to_str().unwrap()
}

fn location(response: &Response) -> &str {
    assert_eq!(response.status(), StatusCode::FOUND, "{response:?}");
    response.headers()[header::LOCATION].to_str().unwrap()
}

/// The rows `sql` selects, as one `line` column each.
async fn lines(test_db: &TestDatabase, sql: &str) -> Vec<String> {
    let sql = sql.replace("{ns}", test_db.database().namespace());
    phab_db::sqlx::query(&sql)
        .fetch_all(test_db.database().pool())
        .await
        .unwrap_or_else(|error| panic!("{sql}: {error}"))
        .iter()
        .map(|row| phab_db::rows::text(row, "line").expect("a line"))
        .collect()
}

/// The rule transactions: object, type, values, author, content source,
/// metadata without the group.
async fn transactions(test_db: &TestDatabase) -> Vec<String> {
    lines(
        test_db,
        "SELECT CONCAT_WS(' ', objectPHID, transactionType, oldValue, newValue, authorPHID, \
           editPolicy, contentSource, REPLACE(metadata, SUBSTRING(metadata, \
           LOCATE('core.groupID', metadata) + 15, 32), 'G')) AS line \
         FROM `{ns}_herald`.herald_ruletransaction ORDER BY id",
    )
    .await
}

/// The state of the last publish task.
async fn last_task(test_db: &TestDatabase) -> Value {
    let data = lines(
        test_db,
        "SELECT CAST(d.data AS CHAR) AS line FROM `{ns}_worker`.worker_activetask t \
         JOIN `{ns}_worker`.worker_taskdata d ON d.id = t.dataID \
         WHERE t.taskClass = 'PhabricatorApplicationTransactionPublishWorker' \
         ORDER BY t.id DESC LIMIT 1",
    )
    .await;
    serde_json::from_str(&data[0]).unwrap()
}

#[tokio::test]
async fn rules_are_disabled_and_enabled_from_the_web() {
    let Some(test_db) = setup().await else {
        return;
    };
    // Only administrators may edit global rules.
    let response = post(&test_db, "alice", "/herald/disable/1/disable/", &[]).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    // Without a CSRF token, PHP explains.
    let request = Request::post("/herald/disable/1/disable/")
        .header(header::COOKIE, "phsid=root-token; phab_ui=rust")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from("__form__=1"))
        .unwrap();
    assert_eq!(
        fallback_reason(&send(&test_db, request).await),
        "invalid CSRF tokens"
    );

    let response = post(&test_db, "root", "/herald/disable/1/disable/", &[]).await;
    assert_eq!(location(&response), "http://phabricator.test/H1");
    assert_eq!(
        lines(
            &test_db,
            "SELECT CONCAT_WS(' ', name, isDisabled, configVersion, dateModified) AS line \
             FROM `{ns}_herald`.herald_rule WHERE id = 1",
        )
        .await,
        [format!("Tag CI 1 38 {NOW}")]
    );
    assert_eq!(
        transactions(&test_db).await,
        [format!(
            "PHID-HRUL-1 herald:disable false true PHID-USER-root PHID-USER-root {WEB_SOURCE} \
             {{\"core.groupID\":\"G\"}}"
        )]
    );
    assert_eq!(
        lines(
            &test_db,
            "SELECT CONCAT_WS(' ', objectPHID, host, dryRun, time) AS line \
             FROM `{ns}_herald`.herald_transcript",
        )
        .await,
        [format!("PHID-HRUL-1 web1 0 {NOW}")]
    );
    assert_eq!(
        lines(
            &test_db,
            "SELECT CONCAT_WS(' ', phid, header) AS line FROM `{ns}_herald`.herald_savedheader",
        )
        .await,
        ["PHID-HRUL-1 <3>, none"]
    );
    let task = last_task(&test_db).await;
    let state = &task["state"];
    assert_eq!(task["objectPHID"], "PHID-HRUL-1");
    assert_eq!(task["actorPHID"], "PHID-USER-root");
    assert_eq!(state["isNewObject"], false);
    assert_eq!(state["heraldHeader"], "<3>, none");
    assert_eq!(state["mailToPHIDs"], json!(["PHID-USER-root"]));
    assert_eq!(state["mailCCPHIDs"], json!(["PHID-USER-alice"]));
    assert_eq!(state["mailShouldSend"], true);
    assert_eq!(state["feedShouldPublish"], false);
    let stamps: Vec<&str> = state["mailStamps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|stamp| stamp["key"].as_str().unwrap())
        .collect();
    assert_eq!(
        stamps,
        [
            "application",
            "monogram",
            "phid",
            "object-type",
            "actor",
            "via",
            "silent",
            "encrypted",
            "new",
            "mention",
            "herald",
            "removed",
            "subscriber"
        ]
    );
    assert_eq!(state["mailStamps"][10]["value"], json!(["H3"]));

    // Disabled already: saved and published anyway, as PHP does.
    let response = post(&test_db, "root", "/herald/disable/1/disable/", &[]).await;
    assert!(response.status().is_redirection(), "{}", response.status());

    // Alice enables her personal rule; she gets the mail twice over.
    let response = post(&test_db, "alice", "/herald/disable/2/enable/", &[]).await;
    assert_eq!(location(&response), "http://phabricator.test/H2");
    let task = last_task(&test_db).await;
    assert_eq!(
        task["state"]["mailToPHIDs"],
        json!(["PHID-USER-alice", "PHID-USER-alice"])
    );
    assert_eq!(
        lines(
            &test_db,
            "SELECT CONCAT_WS(' ', isDisabled, configVersion) AS line \
             FROM `{ns}_herald`.herald_rule WHERE id = 2",
        )
        .await,
        ["0 37"]
    );

    // Rules about Herald rules run on these edits.
    test_db
        .execute(
            "INSERT INTO `{ns}_herald`.herald_rule (id, name, authorPHID, contentType, \
               mustMatchAll, configVersion, dateCreated, dateModified, repetitionPolicy, \
               ruleType, phid, isDisabled, triggerObjectPHID) VALUES \
             (9, 'Watch rules', 'PHID-USER-root', 'HeraldRuleAdapter', 1, 38, 1, 1, 'every', \
               'global', 'PHID-HRUL-9', 0, NULL)",
        )
        .await;
    let response = post(&test_db, "root", "/herald/disable/1/enable/", &[]).await;
    assert_eq!(
        fallback_reason(&response),
        "Herald rules about Herald rules"
    );
    test_db
        .execute("DELETE FROM `{ns}_herald`.herald_rule WHERE id = 9")
        .await;

    let (status, body) = page(&test_db, "root", "/herald/disable/1/enable/").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("Really enable this rule?"), "{body}");
    test_db.drop_databases().await;
}

#[tokio::test]
async fn rules_are_created_and_edited_from_the_web() {
    let Some(test_db) = setup().await else {
        return;
    };
    // The menus.
    let (status, body) = page(&test_db, "alice", "/herald/new/").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains("href=\"/herald/create/?adapter=differential\""),
        "{body}"
    );
    assert!(body.contains("Differential Revisions"), "{body}");
    let (status, body) = page(&test_db, "alice", "/herald/create/?adapter=differential").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains("href=\"/herald/create/?adapter=differential&#38;type=personal\""),
        "{body}"
    );
    assert!(
        body.contains("You do not have permission to create or manage global rules."),
        "{body}"
    );
    let response = post(
        &test_db,
        "root",
        "/herald/create/?adapter=differential&type=global",
        &[],
    )
    .await;
    assert_eq!(
        location(&response),
        "http://phabricator.test/herald/edit/?content_type=differential&rule_type=global"
    );
    assert_eq!(
        fallback_reason(
            &post(
                &test_db,
                "root",
                "/herald/create/?adapter=commit&type=object",
                &[]
            )
            .await
        ),
        "the object form of object rules"
    );

    // The form of a new rule, and its dialogs.
    let (status, body) = page(
        &test_db,
        "root",
        "/herald/edit/?content_type=differential&rule_type=global",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains("Create Herald Rule: Differential Revisions"),
        "{body}"
    );
    let (_, body) = page(
        &test_db,
        "root",
        "/herald/edit/?content_type=differential.diff&rule_type=personal",
    )
    .await;
    assert!(body.contains("Rule/Content Mismatch"), "{body}");
    let (_, body) = page(
        &test_db,
        "root",
        "/herald/edit/?content_type=x&rule_type=global",
    )
    .await;
    assert!(body.contains("Invalid Content Type"), "{body}");
    let (status, body) = page(
        &test_db,
        "alice",
        "/herald/edit/?content_type=differential&rule_type=global",
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");

    let path = "/herald/edit/?content_type=differential&rule_type=global";
    let form = |name: &'static str, rule: &'static str| {
        vec![
            ("content_type", "differential"),
            ("rule_type", "global"),
            ("save", "1"),
            ("name", name),
            ("must_match", "all"),
            ("repetition_policy", "first"),
            ("rule", rule),
        ]
    };
    // PHP's errors, on the form again.
    let rule = r#"{"conditions":[["differential.revision.title","regexp","nope"]],"actions":[["nothing",null]]}"#;
    let response = post(&test_db, "root", path, &form("", rule)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let body = String::from_utf8_lossy(&body);
    assert!(body.contains("<li>Rule must have a name.</li>"), "{body}");
    assert!(
        body.contains("The regular expression &#34;nope&#34; is not valid."),
        "{body}"
    );
    let long = "x".repeat(256);
    let long: &'static str = Box::leak(long.into_boxed_str());
    let rule = r#"{"conditions":[["always","unconditionally",null]],"actions":[["nothing",null]]}"#;
    let response = post(&test_db, "root", path, &form(long, rule)).await;
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    assert!(
        String::from_utf8_lossy(&body).contains("Rule names can be no longer than 255 characters."),
    );
    for (rule, reason) in [
        ("nope", "rule data PHP fails to decode"),
        (
            r#"{"conditions":[],"actions":[["nothing"]]}"#,
            "rule data PHP fails to decode",
        ),
        (
            r#"{"conditions":[["always","unconditionally",null]],"actions":[["flag",1]]}"#,
            "a Herald action not ported",
        ),
    ] {
        let response = post(&test_db, "root", path, &form("Flags", rule)).await;
        assert_eq!(fallback_reason(&response), reason, "{rule}");
    }
    assert_eq!(transactions(&test_db).await, Vec::<String>::new());

    // A new rule.
    let rule = r#"{"conditions":[["differential.revision.author","isany",{"PHID-USER-alice":"Alice"}]],"actions":[["subscribers.add",{"PHID-USER-root":"Root"}]]}"#;
    let response = post(&test_db, "root", path, &form("New", rule)).await;
    assert_eq!(location(&response), "http://phabricator.test/H3");
    assert_eq!(
        lines(
            &test_db,
            "SELECT CONCAT_WS(' ', name, authorPHID, contentType, mustMatchAll, configVersion, \
               dateCreated, repetitionPolicy, ruleType, isDisabled) AS line \
             FROM `{ns}_herald`.herald_rule WHERE id = 3",
        )
        .await,
        [format!(
            "New PHID-USER-root differential 1 38 {NOW} first global 0"
        )]
    );
    assert_eq!(
        lines(
            &test_db,
            "SELECT CONCAT_WS(' ', fieldName, fieldCondition, value) AS line \
             FROM `{ns}_herald`.herald_condition WHERE ruleID = 3 \
             UNION ALL SELECT CONCAT_WS(' ', action, target) FROM `{ns}_herald`.herald_action \
             WHERE ruleID = 3",
        )
        .await,
        [
            "differential.revision.author isany [\"PHID-USER-alice\"]",
            "subscribers.add [\"PHID-USER-root\"]"
        ]
    );
    let created = transactions(&test_db).await;
    let phid = lines(
        &test_db,
        "SELECT phid AS line FROM `{ns}_herald`.herald_rule WHERE id = 3",
    )
    .await
    .remove(0);
    assert_eq!(
        created,
        [
            format!(
                "{phid} core:create null null PHID-USER-root PHID-USER-root {WEB_SOURCE} \
                 {{\"core.create\":true,\"core.groupID\":\"G\"}}"
            ),
            format!(
                "{phid} herald:edit {{\"match_all\":true,\"conditions\":[],\"actions\":[],\
                 \"repetition_policy\":null}} {{\"match_all\":true,\"conditions\":[{{\"field\":\
                 \"differential.revision.author\",\"condition\":\"isany\",\"value\":\
                 [\"PHID-USER-alice\"]}}],\"actions\":[{{\"action\":\"subscribers.add\",\
                 \"target\":[\"PHID-USER-root\"]}}],\"repetition_policy\":\"first\"}} \
                 PHID-USER-root PHID-USER-root {WEB_SOURCE} \
                 {{\"core.create\":true,\"core.groupID\":\"G\"}}"
            ),
            format!(
                "{phid} herald:name null \"New\" PHID-USER-root PHID-USER-root {WEB_SOURCE} \
                 {{\"core.create\":true,\"core.groupID\":\"G\"}}"
            ),
        ]
    );
    let task = last_task(&test_db).await;
    assert_eq!(task["state"]["isNewObject"], true);
    assert_eq!(task["state"]["heraldHeader"], "none");

    // Editing H2, Alice's: its form, then a rename.
    let (status, body) = page(&test_db, "alice", "/herald/edit/2/").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("Edit Herald Rule: Mine"), "{body}");
    assert!(body.contains("&#34;cc&#34;"), "{body}");
    let rule = r#"{"conditions":[["cc","exists",null]],"actions":[["email.self",null]]}"#;
    let response = post(
        &test_db,
        "alice",
        "/herald/edit/2/",
        &[
            ("content_type", "differential"),
            ("rule_type", "personal"),
            ("save", "1"),
            ("name", "Mine, renamed"),
            ("must_match", "any"),
            ("repetition_policy", "first"),
            ("rule", rule),
        ],
    )
    .await;
    assert_eq!(location(&response), "http://phabricator.test/H2");
    let all = transactions(&test_db).await;
    assert_eq!(
        all.last().unwrap(),
        &format!(
            "PHID-HRUL-2 herald:name \"Mine\" \"Mine, renamed\" PHID-USER-alice PHID-USER-alice \
             {WEB_SOURCE} {{\"core.groupID\":\"G\"}}"
        )
    );
    assert_eq!(
        lines(
            &test_db,
            "SELECT CONCAT_WS(' ', id, value) AS line FROM `{ns}_herald`.herald_condition \
             WHERE ruleID = 2",
        )
        .await,
        ["2 null"]
    );
    // The editor reloads the rule: it keeps its version.
    assert_eq!(
        lines(
            &test_db,
            "SELECT CONCAT_WS(' ', name, configVersion) AS line FROM `{ns}_herald`.herald_rule \
             WHERE id = 2",
        )
        .await,
        ["Mine, renamed 37"]
    );
    // Saved again unchanged: PHP saves it anyway.
    let response = post(
        &test_db,
        "alice",
        "/herald/edit/2/",
        &[
            ("save", "1"),
            ("name", "Mine, renamed"),
            ("must_match", "any"),
            ("repetition_policy", "first"),
            ("rule", rule),
        ],
    )
    .await;
    assert!(response.status().is_redirection(), "{}", response.status());
    assert_eq!(
        post(&test_db, "alice", "/herald/edit/1/", &[])
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    test_db.drop_databases().await;
}

#[tokio::test]
async fn the_test_console_runs_the_rules_dry() {
    let Some(test_db) = setup().await else {
        return;
    };
    test_db
        .execute(
            "INSERT INTO `{ns}_differential`.differential_revision (id, title, phid, status, \
               summary, testPlan, authorPHID, dateCreated, dateModified, attached, mailKey, \
               viewPolicy, editPolicy, properties, activeDiffPHID) VALUES \
             (1, 'Fix ci', 'PHID-DREV-1', 'needs-review', '', '', 'PHID-USER-alice', 1, 1, '{}', \
               'k', 'users', 'users', '{}', 'PHID-DIFF-1'), \
             (2, 'Hidden', 'PHID-DREV-2', 'needs-review', '', '', 'PHID-USER-root', 1, 1, '{}', \
               'k', 'no-one', 'no-one', '{}', 'PHID-DIFF-2'); \
             INSERT INTO `{ns}_differential`.differential_transaction (phid, authorPHID, \
               objectPHID, viewPolicy, editPolicy, commentPHID, commentVersion, transactionType, \
               oldValue, newValue, contentSource, metadata, dateCreated, dateModified) VALUES \
             ('PHID-XACT-DREV-1', 'PHID-USER-alice', 'PHID-DREV-1', 'public', 'x', NULL, 0, \
               'differential.revision.title', '\"\"', '\"Fix ci\"', \
               '{\"source\":\"conduit\",\"params\":[]}', '{\"core.groupID\":\"g1\"}', 1, 1), \
             ('PHID-XACT-DREV-2', 'PHID-USER-alice', 'PHID-DREV-1', 'public', 'x', NULL, 0, \
               'core:comment', 'null', 'null', '{\"source\":\"conduit\",\"params\":[]}', \
               '{\"core.groupID\":\"g2\"}', 2, 2), \
             ('PHID-XACT-DREV-3', 'PHID-USER-alice', 'PHID-DREV-1', 'public', 'x', NULL, 0, \
               'core:edge', '[]', '[]', '{\"source\":\"herald\",\"params\":[]}', \
               '{\"herald:transcriptID\":7,\"core.groupID\":\"g2\"}', 2, 2); \
             UPDATE `{ns}_herald`.herald_rule SET repetitionPolicy = 'first' WHERE id = 1; \
             INSERT INTO `{ns}_herald`.herald_ruleapplied (phid, ruleID) VALUES \
             ('PHID-DREV-1', 1)",
        )
        .await;
    let (status, body) = page(&test_db, "alice", "/herald/test/").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("name=\"object_name\""), "{body}");

    for (name, error) in [
        (" ", "An object name is required."),
        ("D2", "No object exists with that name."),
        ("D99", "No object exists with that name."),
    ] {
        let response = post(&test_db, "alice", "/herald/test/", &[("object_name", name)]).await;
        assert_eq!(response.status(), StatusCode::OK, "{name}");
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        assert!(String::from_utf8_lossy(&body).contains(error), "{name}");
    }
    let response = post(
        &test_db,
        "alice",
        "/herald/test/",
        &[("object_name", "rX1")],
    )
    .await;
    // A callsign without a repository: the name's error.
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    assert!(String::from_utf8_lossy(&body).contains("No object exists with that name."));
    let response = post(&test_db, "alice", "/herald/test/", &[("object_name", "D1")]).await;
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    assert!(String::from_utf8_lossy(&body).contains("name=\"adapter\" value=\"differential\""),);

    // The dry run only redirects, whatever the style (the forms posts
    // draw in the Phabricator style: `tests/styles.rs`).
    let response = post_styled(
        &test_db,
        "alice",
        (
            "/herald/test/",
            &[("object_name", "D1"), ("adapter", "differential")],
        ),
        false,
    )
    .await;
    assert_eq!(
        location(&response),
        "http://phabricator.test/herald/transcript/1/"
    );
    let rows = lines(
        &test_db,
        "SELECT CONCAT_WS(' ', objectPHID, dryRun, host, CAST(objectTranscript AS CHAR), \
           CAST(applyTranscripts AS CHAR)) AS line FROM `{ns}_herald`.herald_transcript",
    )
    .await;
    assert_eq!(rows.len(), 1);
    assert!(rows[0].starts_with("PHID-DREV-1 1 web1 "), "{}", rows[0]);
    // The newest group which Herald didn't apply, and the content source
    // of the newest transaction, Herald's.
    assert!(rows[0].contains("s:16:\"PHID-XACT-DREV-2\""), "{}", rows[0]);
    assert!(!rows[0].contains("PHID-XACT-DREV-1"), "{}", rows[0]);
    // H1 applied to D1 the first time already: a dry run evaluates it
    // anyway.
    assert!(
        rows[0].contains("This was a dry run, so no actions were actually taken."),
        "{}",
        rows[0]
    );
    // Nothing else is written: D1 keeps its one row.
    assert_eq!(
        lines(
            &test_db,
            "SELECT CAST(COUNT(*) AS CHAR) AS line FROM `{ns}_herald`.herald_ruleapplied",
        )
        .await,
        ["1"]
    );
    test_db.drop_databases().await;
}

#[tokio::test]
async fn webhooks_are_shown_tested_and_rekeyed() {
    let Some(test_db) = setup().await else {
        return;
    };
    test_db
        .execute(
            "INSERT INTO `{ns}_herald`.herald_webhook (id, phid, name, webhookURI, viewPolicy, \
               editPolicy, status, hmacKey, dateCreated, dateModified) VALUES \
             (1, 'PHID-HWBH-1', 'CI', 'https://ci.example/', 'users', 'admin', 'enabled', \
               'abcdefghijklmnopqrstuvwxyz234567', 1, 1), \
             (2, 'PHID-HWBH-2', 'Secret', 'https://secret.example/', 'no-one', 'no-one', \
               'enabled', 'k', 1, 1); \
             INSERT INTO `{ns}_herald`.herald_webhookrequest (id, phid, webhookPHID, objectPHID, \
               status, properties, lastRequestResult, lastRequestEpoch, dateCreated, \
               dateModified) VALUES \
             (5, 'PHID-HWBR-5', 'PHID-HWBH-1', 'PHID-USER-alice', 'failed', \
               '{\"errorType\":\"hook\",\"errorCode\":\"silent\"}', 'fail', 1699999990, 1, 1); \
             INSERT INTO `{ns}_herald`.herald_webhooktransaction (phid, authorPHID, objectPHID, \
               viewPolicy, editPolicy, commentPHID, commentVersion, transactionType, oldValue, \
               newValue, contentSource, metadata, dateCreated, dateModified) VALUES \
             ('PHID-XACT-HWBH-1', 'PHID-USER-root', 'PHID-HWBH-1', 'public', 'x', NULL, 0, \
               'name', 'null', '\"CI\"', '{}', '{}', 1, 1); \
             INSERT INTO `{ns}_herald`.edge (src, type, dst, dateCreated, seq) VALUES \
             ('PHID-HRUL-1', 69, 'PHID-HWBH-1', 1, 0)",
        )
        .await;
    let (status, body) = page(&test_db, "alice", "/herald/webhook/view/1/request/5/").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("https://ci.example/"), "{body}");
    assert!(body.contains("<a href=\"/H1\">H1 Tag CI</a>"), "{body}");
    assert!(body.contains("<tr class=\"highlighted\">"), "{body}");
    assert!(body.contains("In Silent Mode"), "{body}");
    assert!(body.contains("Hook Error"), "{body}");
    // Alice can't edit it.
    assert!(
        body.contains("aria-disabled=\"true\"><span class=\"fa fa-key\""),
        "{body}"
    );
    let (status, _) = page(&test_db, "alice", "/herald/webhook/view/2/").await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = page(&test_db, "alice", "/herald/webhook/view/9/").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        post(&test_db, "alice", "/herald/webhook/test/1/", &[])
            .await
            .status(),
        StatusCode::FORBIDDEN
    );

    // A test request about the webhook itself.
    let response = post(
        &test_db,
        "root",
        "/herald/webhook/test/1/",
        &[("object", "")],
    )
    .await;
    assert_eq!(
        location(&response),
        "http://phabricator.test/herald/webhook/view/1/request/6/"
    );
    assert_eq!(
        lines(
            &test_db,
            "SELECT CONCAT_WS(' ', webhookPHID, objectPHID, status, properties, \
               lastRequestResult, lastRequestEpoch, dateCreated) AS line \
             FROM `{ns}_herald`.herald_webhookrequest WHERE id = 6",
        )
        .await,
        [format!(
            "PHID-HWBH-1 PHID-HWBH-1 queued {{\"retry\":\"never\",\"triggerPHIDs\":\
             [\"PHID-USER-root\"],\"test\":true,\"transactionPHIDs\":{{\"1\":\"PHID-XACT-HWBH-1\"}}}} \
             none 0 {NOW}"
        )]
    );
    let task = lines(
        &test_db,
        "SELECT CONCAT_WS(' ', t.taskClass, t.priority, CAST(d.data AS CHAR)) AS line \
         FROM `{ns}_worker`.worker_activetask t JOIN `{ns}_worker`.worker_taskdata d \
         ON d.id = t.dataID ORDER BY t.id DESC LIMIT 1",
    )
    .await;
    assert!(task[0].starts_with("HeraldWebhookWorker 2000 {\"webhookRequestPHID\":\"PHID-HWBR-"));
    let response = post(
        &test_db,
        "root",
        "/herald/webhook/test/1/",
        &[("object", "D1")],
    )
    .await;
    // D1 doesn't exist here.
    assert_eq!(
        fallback_reason(&response),
        "test requests about objects PHP doesn't load"
    );

    // The key, then a new one.
    let (status, body) = page(&test_db, "root", "/herald/webhook/key/view/1/").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains("value=\"abcdefghijklmnopqrstuvwxyz234567\""),
        "{body}"
    );
    let (_, body) = page(&test_db, "root", "/herald/webhook/key/cycle/1/").await;
    assert!(body.contains("Regnerate Key"), "{body}");
    let response = post(&test_db, "root", "/herald/webhook/key/cycle/1/", &[]).await;
    assert_eq!(response.status(), StatusCode::OK);
    let key = lines(
        &test_db,
        "SELECT CONCAT_WS(' ', hmacKey, dateModified) AS line FROM `{ns}_herald`.herald_webhook \
         WHERE id = 1",
    )
    .await
    .remove(0);
    assert_ne!(key, format!("abcdefghijklmnopqrstuvwxyz234567 {NOW}"));
    assert!(key.ends_with(&format!(" {NOW}")), "{key}");
    let (status, _) = page(&test_db, "root", "/herald/webhook/key/other/1/").await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // The edit form.
    let (status, body) = page(&test_db, "root", "/herald/webhook/edit/1/").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("Edit Webhook: CI"), "{body}");
    assert!(body.contains("<option value=\"enabled\" selected>Enabled</option>"));
    // The form posts every field; these replace or remove some.
    let edit = |pairs: &'static [(&'static str, &'static str)]| {
        let test_db = &test_db;
        async move {
            let mut all = vec![("editEngine", "true")];
            for (key, value) in [
                ("name", "CI"),
                ("uri", "https://ci.example/"),
                ("status", "enabled"),
                ("policy.view", "users"),
                ("policy.edit", "admin"),
            ] {
                if !pairs.iter().any(|(changed, _)| *changed == key) {
                    all.push((key, value));
                }
            }
            all.extend(pairs.iter().filter(|(_, value)| *value != "-"));
            post(test_db, "root", "/herald/webhook/edit/1/", &all).await
        }
    };
    assert!(
        body.contains("name=\"policy.edit\" value=\"admin\""),
        "{body}"
    );
    // `ci.example` doesn't resolve: PHP refuses the URI, changed or not;
    // Rust leaves names which don't resolve to PHP.
    assert_eq!(
        fallback_reason(&edit(&[("name", "CI builds")]).await),
        "URIs Rust doesn't check as PHP"
    );
    // With a URI Rust checks, the form's errors, which only the
    // Phabricator style draws.
    modern_errors(edit(&[("name", ""), ("uri", "http://93.184.215.14/hook")]).await).await;
    modern_errors(
        edit(&[
            ("status", "sometimes"),
            ("uri", "http://93.184.215.14/hook"),
        ])
        .await,
    )
    .await;
    // A policy change is checked, then the URI.
    assert_eq!(
        fallback_reason(&edit(&[("policy.edit", "users")]).await),
        "URIs Rust doesn't check as PHP"
    );
    assert_eq!(
        fallback_reason(
            &edit(&[
                ("policy.edit", "obj.subscriptions.subscribers"),
                ("uri", "http://93.184.215.14/hook"),
            ])
            .await
        ),
        "policies not ported"
    );
    assert_eq!(
        fallback_reason(
            &edit(&[
                ("projectPHIDs[0]", "PHID-PROJ-1"),
                ("uri", "http://93.184.215.14/hook"),
            ])
            .await
        ),
        "tag or subscriber changes"
    );
    // A missing field is empty for PHP: its validation refuses a missing
    // name, and it fails to save a missing (null) policy.
    modern_errors(edit(&[("name", "-"), ("uri", "http://93.184.215.14/hook")]).await).await;
    assert_eq!(
        fallback_reason(&edit(&[("policy.view", "-"), ("name", "CI builds")]).await),
        "URIs Rust doesn't check as PHP"
    );
    // With valid values, PHP fails to save the null policy: its exception
    // page, which the Phabricator style draws.
    assert_eq!(
        fallback_reason(
            &edit(&[
                ("policy.view", "-"),
                ("name", "CI builds"),
                ("uri", "http://93.184.215.14/hook"),
            ])
            .await
        ),
        "PHP's unhandled exceptions"
    );
    let response = edit(&[
        ("name", "CI builds"),
        ("uri", "http://93.184.215.14/hook"),
        ("status", "firehose"),
        ("policy.view", "users"),
        ("policy.edit", "admin"),
    ])
    .await;
    assert_eq!(
        location(&response),
        "http://phabricator.test/herald/webhook/view/1/"
    );
    assert_eq!(
        lines(
            &test_db,
            "SELECT CONCAT_WS(' ', name, webhookURI, status, dateModified) AS line \
             FROM `{ns}_herald`.herald_webhook WHERE id = 1",
        )
        .await,
        [format!(
            "CI builds http://93.184.215.14/hook firehose {NOW}"
        )]
    );
    assert_eq!(
        lines(
            &test_db,
            "SELECT CONCAT_WS(' ', transactionType, oldValue, newValue, contentSource) AS line \
             FROM `{ns}_herald`.herald_webhooktransaction WHERE id > 1 ORDER BY id",
        )
        .await,
        [
            "name \"CI\" \"CI builds\" {\"source\":\"web\",\"params\":[]}",
            "uri \"https:\\/\\/ci.example\\/\" \"http:\\/\\/93.184.215.14\\/hook\" {\"source\":\"web\",\"params\":[]}",
            "status \"enabled\" \"firehose\" {\"source\":\"web\",\"params\":[]}",
        ]
    );
    assert_eq!(
        last_task(&test_db).await["objectPHID"],
        serde_json::json!("PHID-HWBH-1")
    );
    assert_eq!(
        fallback_reason(
            &edit(&[
                ("name", "CI builds"),
                ("uri", "http://93.184.215.14/hook"),
                ("status", "firehose"),
            ])
            .await
        ),
        "edits without effect"
    );
    // A policy change, after the engine's fields; a policy which takes the
    // capability away from root is PHP's validation error.
    let response = edit(&[
        ("name", "CI builds"),
        ("uri", "http://93.184.215.14/hook"),
        ("status", "firehose"),
        ("policy.view", "admin"),
    ])
    .await;
    assert_eq!(
        location(&response),
        "http://phabricator.test/herald/webhook/view/1/"
    );
    assert_eq!(
        lines(
            &test_db,
            "SELECT CONCAT_WS(' ', transactionType, oldValue, newValue) AS line \
             FROM `{ns}_herald`.herald_webhooktransaction WHERE id > 4 ORDER BY id",
        )
        .await,
        ["core:view-policy \"users\" \"admin\""]
    );
    assert_eq!(
        lines(
            &test_db,
            "SELECT CONCAT_WS(' ', viewPolicy, editPolicy) AS line \
             FROM `{ns}_herald`.herald_webhook WHERE id = 1",
        )
        .await,
        ["admin admin"]
    );
    modern_errors(
        edit(&[
            ("name", "CI builds"),
            ("uri", "http://93.184.215.14/hook"),
            ("status", "firehose"),
            ("policy.view", "admin"),
            ("policy.edit", "no-one"),
        ])
        .await,
    )
    .await;
    // Not the form's post: the form again, with the webhook's values.
    let response = post(
        &test_db,
        "root",
        "/herald/webhook/edit/1/",
        &[("name", "x")],
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    assert!(String::from_utf8_lossy(&body).contains("name=\"name\" value=\"CI"));
    assert_eq!(
        post(&test_db, "alice", "/herald/webhook/edit/1/", &[])
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        fallback_reason(&post(&test_db, "root", "/herald/webhook/edit/", &[]).await),
        "posts which aren't the creation form's"
    );
    // A creation: a random HMAC key, the transactions of each field.
    let response = post(
        &test_db,
        "root",
        "/herald/webhook/edit/",
        &[
            ("editEngine", "true"),
            ("name", "Deploys"),
            ("uri", "http://93.184.215.14/deploys"),
            ("status", "enabled"),
            ("policy.view", "users"),
            ("policy.edit", "admin"),
        ],
    )
    .await;
    let created = location(&response).to_owned();
    assert!(
        created.starts_with("http://phabricator.test/herald/webhook/view/"),
        "{created}"
    );
    let row = lines(
        &test_db,
        "SELECT CONCAT_WS(' ', name, webhookURI, status, viewPolicy, editPolicy, \
           CHAR_LENGTH(hmacKey), hmacKey <> 'abcdefghijklmnopqrstuvwxyz234567') AS line \
         FROM `{ns}_herald`.herald_webhook WHERE name = 'Deploys'",
    )
    .await;
    assert_eq!(
        row,
        ["Deploys http://93.184.215.14/deploys enabled users admin 32 1"]
    );
    test_db.drop_databases().await;
}

/// Asks for the modern style, which these tests check: the Phabricator
/// style hands the modern pages to PHP.
async fn modern_style(mut request: axum::extract::Request) -> axum::extract::Request {
    request.headers_mut().append(
        axum::http::header::COOKIE,
        axum::http::HeaderValue::from_static("phab_style=modern"),
    );
    request
}
