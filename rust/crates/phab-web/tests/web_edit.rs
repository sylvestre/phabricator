//! The comment form and the subscribe action of revisions against a test
//! database: the rows the Rust editor writes for them, and what it leaves
//! to PHP.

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
use serde_json::{Map, json};
use tower::ServiceExt;

const NOW: i64 = 1_700_000_000;
/// A user's `accountSecret`, which fills its `binary(64)` column.
const ACCOUNT_SECRET: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const DIGEST_KEY_HEX: &str = "00112233445566778899aabbccddeeff";
const BOB: &str = "phsid=bob-token; phab_ui=rust";
const DAVE: &str = "phsid=dave-token; phab_ui=rust";
const WEB_SOURCE: &str = r#"{"source":"web","params":[]}"#;

const DATABASES: &[&str] = &[
    "differential",
    "audit",
    "repository",
    "project",
    "user",
    "policy",
    "spaces",
    "conduit",
    "auth",
    "herald",
    "worker",
    "harbormaster",
    "draft",
    "search",
    "file",
    "cache",
    "calendar",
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

/// Alice's revision D1, which Bob reviews and Carol resigned from, with
/// Bob's draft of a comment; Dave has a session too.
async fn setup() -> Option<TestDatabase> {
    let test_db = TestDatabase::create(DATABASES).await?;
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_user`.user (phid, userName, realName, dateCreated, dateModified, \
               conduitCertificate, isSystemAgent, isDisabled, isAdmin, isEmailVerified, \
               isApproved, accountSecret, isEnrolledInMultiFactor, isMailingList) VALUES \
             ('PHID-USER-alice', 'alice', 'Alice', 1, 1, 'c', 0, 0, 0, 1, 1, '{secret}', 0, 0), \
             ('PHID-USER-bob', 'bob', 'Bob', 1, 1, 'c', 0, 0, 0, 1, 1, '{secret}', 0, 0), \
             ('PHID-USER-dave', 'dave', 'Dave', 1, 1, 'c', 0, 0, 0, 1, 1, '{secret}', 0, 0); \
             INSERT INTO `{{ns}}_auth`.auth_hmackey (keyName, keyValue, dateCreated, dateModified) \
             VALUES ('session.digest', '{DIGEST_KEY_HEX}', 1, 1), ('csrf', '6b3379', 1, 1); \
             INSERT INTO `{{ns}}_user`.phabricator_session \
               (userPHID, type, sessionKey, sessionStart, sessionExpires, phid, isPartial, \
                highSecurityUntil) VALUES \
             ('PHID-USER-bob', 'web', '{bob}', 1699000000, {expires}, 'PHID-SSSN-1', 0, NULL), \
             ('PHID-USER-dave', 'web', '{dave}', 1699000000, {expires}, 'PHID-SSSN-2', 0, NULL); \
             INSERT INTO `{{ns}}_differential`.differential_revision (id, title, phid, status, \
               summary, testPlan, authorPHID, dateCreated, dateModified, attached, mailKey, \
               viewPolicy, editPolicy, repositoryPHID, properties, activeDiffPHID) VALUES \
             (1, 'Open', 'PHID-DREV-1', 'needs-review', '', '', 'PHID-USER-alice', 1, 1, '{{}}', \
               'k', 'users', 'users', NULL, '{{}}', 'PHID-DIFF-1'), \
             (2, 'Draft', 'PHID-DREV-2', 'draft', '', '', 'PHID-USER-alice', 1, 1, '{{}}', \
               'k', 'users', 'users', NULL, '{{}}', 'PHID-DIFF-2'); \
             INSERT INTO `{{ns}}_differential`.differential_reviewer (revisionPHID, \
               reviewerPHID, reviewerStatus, dateCreated, dateModified, options) VALUES \
             ('PHID-DREV-1', 'PHID-USER-bob', 'added', 1, 1, '{{}}'), \
             ('PHID-DREV-1', 'PHID-USER-carol', 'resigned', 1, 1, '{{}}'); \
             INSERT INTO `{{ns}}_differential`.edge (src, type, dst, dateCreated, seq) VALUES \
             ('PHID-DREV-1', 64, 'PHID-USER-bob', 1, 0), \
             ('PHID-DREV-1', 64, 'PHID-USER-alice', 1, 0); \
             INSERT INTO `{{ns}}_draft`.draft_versioneddraft (objectPHID, authorPHID, version, \
               properties, dateCreated, dateModified) VALUES \
             ('PHID-DREV-1', 'PHID-USER-bob', 1, '{{\"comment\":\"LG\"}}', 1, 1), \
             ('PHID-DREV-1', 'PHID-USER-alice', 1, '{{\"comment\":\"Hm\"}}', 1, 1)",
            secret = ACCOUNT_SECRET,
            bob = session_key("bob-token"),
            dave = session_key("dave-token"),
            expires = NOW + 29 * 86_400,
        ))
        .await;
    Some(test_db)
}

/// A CSRF token of `user`'s session `token`.
async fn csrf_token(test_db: &TestDatabase, user: &str, token: &str) -> String {
    let Outcome::Done(key) = csrf::load_key(test_db.database()).await.unwrap() else {
        panic!("no CSRF key");
    };
    let secret = CsrfSecret::for_session(&Phid::new(user), ACCOUNT_SECRET, &session_key(token));
    csrf::new_token(&secret, &key, NOW).unwrap()
}

async fn post(
    test_db: &TestDatabase,
    path: &str,
    cookie: &str,
    pairs: &[(&str, &str)],
) -> Response {
    let config = config();
    let state = Arc::new(State {
        database: test_db.database().clone(),
        remarkup: phab_web::remarkup::new_engine(&config),
        config,
    });
    let body = form_urlencoded::Serializer::new(String::new())
        .extend_pairs(pairs)
        .finish();
    phab_web::router::<State>()
        .layer(axum::middleware::map_request(modern_style))
        .with_state(state)
        .oneshot(
            Request::post(path)
                .header(header::COOKIE, cookie)
                .header(header::HOST, "phabricator.test")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap()
}

async fn get(test_db: &TestDatabase, path: &str, cookie: &str) -> String {
    let config = config();
    let state = Arc::new(State {
        database: test_db.database().clone(),
        remarkup: phab_web::remarkup::new_engine(&config),
        config,
    });
    let response = phab_web::router::<State>()
        .layer(axum::middleware::map_request(modern_style))
        .with_state(state)
        .oneshot(
            Request::get(path)
                .header(header::COOKIE, cookie)
                .header(header::HOST, "phabricator.test")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK, "{path}");
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    String::from_utf8(body.to_vec()).unwrap()
}

/// Posts the comment form of D1 as Bob.
async fn comment(test_db: &TestDatabase, actions: &str, extra: &[(&str, &str)]) -> Response {
    let token = csrf_token(test_db, "PHID-USER-bob", "bob-token").await;
    let mut pairs = vec![
        ("__form__", "1"),
        ("__csrf__", token.as_str()),
        ("__draft__", ""),
        ("draft.version", "1"),
        ("editengine.actions", actions),
        ("comment", "Looks good."),
        ("comment_metadata", "{}"),
    ];
    pairs.extend_from_slice(extra);
    post(
        test_db,
        "/differential/revision/edit/1/comment/",
        BOB,
        &pairs,
    )
    .await
}

/// The modern style's dialog of a refused comment (an empty comment, or
/// actions without effect): its page, with a way back to the revision.
async fn assert_modern_dialog(response: Response) {
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let body = String::from_utf8_lossy(&body);
    assert!(body.contains(r#"<h1 id="dialog-title">"#), "{body}");
    assert!(body.contains(r#"<a href="/D1">Cancel</a>"#), "{body}");
}

/// The body of `response`.
async fn text(response: Response) -> String {
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    String::from_utf8(body.to_vec()).unwrap()
}

fn fallback_reason(response: &Response) -> &str {
    assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST);
    response.headers()[FALLBACK_HEADER].to_str().unwrap()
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

/// The transactions of D1: type, content source and metadata without the
/// group ID.
async fn transactions(test_db: &TestDatabase) -> Vec<String> {
    lines(
        test_db,
        "SELECT CONCAT_WS(' ', transactionType, contentSource, \
           REPLACE(metadata, SUBSTRING(metadata, LOCATE('core.groupID', metadata) + 15, 32), \
             'G')) AS line \
         FROM `{ns}_differential`.differential_transaction ORDER BY id",
    )
    .await
}

async fn via_stamp(test_db: &TestDatabase) -> serde_json::Value {
    let data = lines(
        test_db,
        "SELECT data AS line FROM `{ns}_worker`.worker_taskdata ORDER BY id",
    )
    .await;
    let data: serde_json::Value = serde_json::from_str(&data[0]).unwrap();
    data["state"]["mailStamps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|stamp| stamp["key"] == "via")
        .unwrap()["value"]
        .clone()
}

#[tokio::test]
async fn comments_are_written_from_the_web() {
    let Some(test_db) = setup().await else {
        return;
    };
    let response = comment(
        &test_db,
        r#"[{"type":"accept","value":true,"initialValue":null}]"#,
        &[],
    )
    .await;
    assert_eq!(
        response.status(),
        StatusCode::FOUND,
        "{:?}",
        response.headers()
    );
    assert_eq!(
        response.headers()[header::LOCATION],
        "http://phabricator.test/D1"
    );
    assert_eq!(
        transactions(&test_db).await,
        vec![
            format!(r#"differential.revision.accept {WEB_SOURCE} {{"core.groupID":"G"}}"#),
            format!(r#"core:comment {WEB_SOURCE} {{"remarkup.control":[],"core.groupID":"G"}}"#),
            format!("differential.revision.status {WEB_SOURCE} []"),
        ]
    );
    assert_eq!(
        lines(
            &test_db,
            "SELECT CONCAT_WS(' ', content, contentSource) AS line \
             FROM `{ns}_differential`.differential_transaction_comment"
        )
        .await,
        vec![format!("Looks good. {WEB_SOURCE}")]
    );
    assert_eq!(via_stamp(&test_db).await, json!("web"));
    // Bob's draft is gone, Alice's stays.
    assert_eq!(
        lines(
            &test_db,
            "SELECT authorPHID AS line FROM `{ns}_draft`.draft_versioneddraft"
        )
        .await,
        vec!["PHID-USER-alice"]
    );
    assert_eq!(
        lines(
            &test_db,
            "SELECT dst AS line FROM `{ns}_differential`.edge WHERE type = 64"
        )
        .await,
        vec!["PHID-USER-alice"]
    );
}

/// Inserts F1 (Alice's, visible to users) and F2 (Alice's, visible to no
/// one else).
async fn insert_files(test_db: &TestDatabase) {
    test_db
        .execute(
            "INSERT INTO `{ns}_file`.file (id, phid, name, mimeType, byteSize, storageEngine, \
               storageFormat, storageHandle, dateCreated, dateModified, authorPHID, secretKey, \
               metadata, mailKey, viewPolicy, isPartial, isDeleted, ttl, isExplicitUpload) VALUES \
             (1, 'PHID-FILE-1', 'one.txt', 'text/plain', 1, 'blob', 'raw', '1', 1, 1, \
               'PHID-USER-alice', 'key1xxxxxxxxxxxxxxxx', '{}', 'k', 'users', 0, 0, NULL, 1), \
             (2, 'PHID-FILE-2', 'two.txt', 'text/plain', 1, 'blob', 'raw', '1', 1, 1, \
               'PHID-USER-alice', 'key2xxxxxxxxxxxxxxxx', '{}', 'k', 'no-one', 0, 0, NULL, 1)",
        )
        .await;
}

#[tokio::test]
async fn comments_reference_and_attach_the_files_they_embed() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_files(&test_db).await;
    // Bob drops F1 on the text area (it is attached), and names F2, which he
    // can't see (it is neither referenced nor attached).
    let response = comment(
        &test_db,
        "[]",
        &[
            ("comment", "See {F1} and {F2}."),
            (
                "comment_metadata",
                r#"{"attachedFilePHIDs":["PHID-FILE-1","PHID-FILE-2"]}"#,
            ),
        ],
    )
    .await;
    assert_eq!(response.status(), StatusCode::FOUND);
    let attachments = "SELECT CONCAT_WS(' ', objectPHID, filePHID, attachmentMode, attacherPHID) \
                       AS line FROM `{ns}_file`.file_attachment ORDER BY id";
    assert_eq!(
        lines(&test_db, attachments).await,
        ["PHID-DREV-1 PHID-FILE-1 attach PHID-USER-bob"]
    );
    let files = "SELECT CONCAT_WS(' ', oldValue, newValue, metadata) AS line \
                 FROM `{ns}_differential`.differential_transaction \
                 WHERE transactionType = 'core:file'";
    let written = lines(&test_db, files).await;
    assert_eq!(written.len(), 1);
    assert!(
        written[0].starts_with(r#"[] {"PHID-FILE-1":"attach"} {"attach.implicit":true,"#),
        "{written:?}"
    );
    // A comment which embeds it again changes nothing: the revision has it.
    let response = comment(&test_db, "[]", &[("comment", "Again {F1}.")]).await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(lines(&test_db, files).await.len(), 1);
    assert_eq!(lines(&test_db, attachments).await.len(), 1);
}

#[tokio::test]
async fn actions_the_viewer_cant_take_are_dropped() {
    let Some(test_db) = setup().await else {
        return;
    };
    // Bob can't reclaim Alice's D1, which isn't abandoned: the form posts
    // the comment alone, as PHP's does.
    let response = comment(
        &test_db,
        r#"[{"type":"reclaim","value":true,"initialValue":null}]"#,
        &[],
    )
    .await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        transactions(&test_db).await,
        vec![format!(
            r#"core:comment {WEB_SOURCE} {{"remarkup.control":[],"core.groupID":"G"}}"#
        )]
    );
    // He can't reopen it (it isn't closed), and without a comment the
    // empty comment alone is PHP's dialog, which the modern style draws
    // with its templates.
    let response = comment(
        &test_db,
        r#"[{"type":"reopen","value":true,"initialValue":null}]"#,
        &[("comment", "")],
    )
    .await;
    assert_modern_dialog(response).await;
    assert_eq!(transactions(&test_db).await.len(), 1);
    // He may commandeer it: he becomes its author, Alice a reviewer.
    let response = comment(
        &test_db,
        r#"[{"type":"commandeer","value":true,"initialValue":null},
            {"type":"reopen","value":true,"initialValue":null}]"#,
        &[("comment", "")],
    )
    .await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        transactions(&test_db).await[1..],
        [
            format!(r#"differential.revision.commandeer {WEB_SOURCE} {{"core.groupID":"G"}}"#),
            format!(r#"differential.revision.reviewers {WEB_SOURCE} {{"core.groupID":"G"}}"#),
        ]
    );
}

#[tokio::test]
async fn changing_subscribers_adds_them() {
    let Some(test_db) = setup().await else {
        return;
    };
    let response = comment(
        &test_db,
        r#"[{"type":"subscriberPHIDs","value":["PHID-USER-dave"],"initialValue":[]}]"#,
        &[("comment", "")],
    )
    .await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        transactions(&test_db).await,
        vec![format!(
            r#"core:subscribers {WEB_SOURCE} {{"core.groupID":"G"}}"#
        )]
    );
    assert_eq!(
        lines(
            &test_db,
            "SELECT dst AS line FROM `{ns}_differential`.edge WHERE type = 21"
        )
        .await,
        vec!["PHID-USER-dave"]
    );
    // Again, from the same stale form: nothing has an effect, which PHP's
    // form explains in a dialog ("Action Has No Effect"), without writing;
    // the modern style draws it with its templates.
    let response = comment(
        &test_db,
        r#"[{"type":"subscriberPHIDs","value":["PHID-USER-dave"],"initialValue":[]}]"#,
        &[("comment", "")],
    )
    .await;
    assert_modern_dialog(response).await;
    assert_eq!(transactions(&test_db).await.len(), 1);
}

#[tokio::test]
async fn lists_posted_unchanged_have_no_effect() {
    let Some(test_db) = setup().await else {
        return;
    };
    // A tokenizer posted as the form drew it: PHP's edge value is an empty
    // list, which changes nothing. Alone: "Action Has No Effect".
    for unchanged in [
        r#"[{"type":"subscriberPHIDs","value":["PHID-USER-dave"],"initialValue":["PHID-USER-dave"]}]"#,
        r#"[{"type":"subscriberPHIDs","value":[],"initialValue":[]}]"#,
        r#"[{"type":"projectPHIDs","value":[],"initialValue":[]}]"#,
        r#"[{"type":"reviewers","value":["PHID-USER-alice"],"initialValue":["PHID-USER-alice"]}]"#,
    ] {
        let response = comment(&test_db, unchanged, &[("comment", "")]).await;
        assert_modern_dialog(response).await;
        assert_eq!(
            transactions(&test_db).await,
            Vec::<String>::new(),
            "{unchanged}"
        );
    }
    // With a comment: "Post as Comment", which posts the comment alone.
    let unchanged = r#"[{"type":"subscriberPHIDs","value":["PHID-USER-dave"],"initialValue":["PHID-USER-dave"]}]"#;
    let response = comment(&test_db, unchanged, &[("comment", "Ping.")]).await;
    assert_modern_dialog(response).await;
    let continued = [("comment", "Ping."), ("__continue__", "1")];
    let response = comment(&test_db, unchanged, &continued).await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        transactions(&test_db).await,
        [format!(
            r#"core:comment {WEB_SOURCE} {{"remarkup.control":[],"core.groupID":"G"}}"#
        )]
    );
}

#[tokio::test]
async fn continue_posts_drop_what_has_no_effect() {
    let Some(test_db) = setup().await else {
        return;
    };
    let subscribe_dave =
        r#"[{"type":"subscriberPHIDs","value":["PHID-USER-dave"],"initialValue":[]}]"#;
    let response = comment(&test_db, subscribe_dave, &[("comment", "")]).await;
    assert_eq!(response.status(), StatusCode::FOUND);
    // The "Action Has No Effect" dialog has no button, but a continue post
    // of the same stale form saves and publishes the revision with no
    // transaction, as PHP's editor does when it continues on no effect.
    let continued = [("comment", ""), ("__continue__", "1")];
    let response = comment(&test_db, subscribe_dave, &continued).await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(transactions(&test_db).await.len(), 1);
    assert_eq!(
        lines(
            &test_db,
            "SELECT CAST(dateModified AS CHAR) AS line \
             FROM `{ns}_differential`.differential_revision WHERE id = 1"
        )
        .await,
        vec![NOW.to_string()]
    );
    assert_eq!(
        lines(
            &test_db,
            "SELECT CAST(COUNT(*) AS CHAR) AS line FROM `{ns}_worker`.worker_activetask"
        )
        .await,
        vec!["2"]
    );
    // "Post as Comment": the subscription is dropped, the comment posted.
    let continued = [("comment", "Ping."), ("__continue__", "1")];
    let response = comment(&test_db, subscribe_dave, &continued).await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        transactions(&test_db).await[1..],
        [format!(
            r#"core:comment {WEB_SOURCE} {{"remarkup.control":[],"core.groupID":"G"}}"#
        )]
    );
    // `__continue__=0` is no continue post: the dialog again.
    let response = comment(
        &test_db,
        subscribe_dave,
        &[("comment", ""), ("__continue__", "0")],
    )
    .await;
    assert_modern_dialog(response).await;
}

#[tokio::test]
async fn an_empty_comment_continued_subscribes_its_author_alone() {
    let Some(test_db) = setup().await else {
        return;
    };
    // Dave isn't subscribed: his empty comment has no effect, his
    // subscription has ("Action With No Effect"), which the continue post
    // applies alone.
    let token = csrf_token(&test_db, "PHID-USER-dave", "dave-token").await;
    let pairs = [
        ("__form__", "1"),
        ("__csrf__", token.as_str()),
        ("editengine.actions", "[]"),
        ("comment", ""),
        ("comment_metadata", "{}"),
        ("__continue__", "1"),
    ];
    let response = post(
        &test_db,
        "/differential/revision/edit/1/comment/",
        DAVE,
        &pairs,
    )
    .await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        transactions(&test_db).await,
        vec![format!(
            r#"core:subscribers {WEB_SOURCE} {{"core.groupID":"G"}}"#
        )]
    );
    // Again, nothing has an effect: the revision is saved all the same.
    let response = post(
        &test_db,
        "/differential/revision/edit/1/comment/",
        DAVE,
        &pairs,
    )
    .await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(transactions(&test_db).await.len(), 1);
}

#[tokio::test]
async fn an_empty_comment_publishes_pending_inline_states() {
    let Some(test_db) = setup().await else {
        return;
    };
    // A published inline comment of Bob's which he marked "Done" in a
    // draft: the form posts no comment, the state is the edit.
    test_db
        .execute(
            "INSERT INTO `{ns}_differential`.differential_transaction_comment (phid, \
               transactionPHID, authorPHID, viewPolicy, editPolicy, commentVersion, content, \
               contentSource, isDeleted, dateCreated, dateModified, revisionPHID, changesetID, \
               isNewFile, lineNumber, lineLength, fixedState, hasReplies, replyToCommentPHID, \
               attributes) \
             VALUES ('PHID-XCMT-1', 'PHID-XACT-DREV-1', 'PHID-USER-alice', 'public', \
               'PHID-USER-alice', 1, 'Hm', '{}', 0, 1, 1, 'PHID-DREV-1', 1, 1, 1, 1, 'draft', 0, \
               NULL, '[]')",
        )
        .await;
    // Bob isn't its author: the pending state isn't his to publish, and
    // his empty comment alone (he reviews it) is PHP's "Empty Comment" dialog.
    let response = comment(&test_db, "[]", &[("comment", "")]).await;
    assert_modern_dialog(response).await;
    // Alice is.
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_user`.phabricator_session (userPHID, type, sessionKey, \
               sessionStart, sessionExpires, phid, isPartial, highSecurityUntil) VALUES \
             ('PHID-USER-alice', 'web', '{alice}', 1699000000, {expires}, 'PHID-SSSN-3', 0, \
               NULL)",
            alice = session_key("alice-token"),
            expires = NOW + 29 * 86_400,
        ))
        .await;
    let token = csrf_token(&test_db, "PHID-USER-alice", "alice-token").await;
    let pairs = [
        ("__form__", "1"),
        ("__csrf__", token.as_str()),
        ("editengine.actions", "[]"),
        ("comment", ""),
        ("comment_metadata", "{}"),
    ];
    let response = post(
        &test_db,
        "/differential/revision/edit/1/comment/",
        "phsid=alice-token; phab_ui=rust",
        &pairs,
    )
    .await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        transactions(&test_db).await,
        vec![format!(
            r#"core:inlinestate {WEB_SOURCE} {{"inline.details":{{"PHID-XCMT-1":{{"authorPHID":"PHID-USER-alice"}}}},"core.groupID":"G"}}"#
        )]
    );
    assert_eq!(
        lines(
            &test_db,
            "SELECT fixedState AS line FROM `{ns}_differential`.differential_transaction_comment"
        )
        .await,
        vec!["done"]
    );
}

#[tokio::test]
async fn what_rust_does_not_write_goes_to_php() {
    let Some(test_db) = setup().await else {
        return;
    };
    let accept = r#"[{"type":"accept","value":true,"initialValue":null}]"#;
    for (extra, reason) in [
        (
            vec![("__ajax__", "true"), ("__quicksand__", "true")],
            "workflow requests without Ajax",
        ),
        (vec![("__preview__", "1")], "previews without Ajax"),
        (vec![("__csrf__", "B@nope")], "invalid CSRF tokens"),
        (
            vec![("comment_metadata", r#"{"attachedFilePHIDs":[1]}"#)],
            "comments with unusual metadata",
        ),
    ] {
        let response = comment(&test_db, accept, &extra).await;
        assert_eq!(fallback_reason(&response), reason, "{extra:?}");
    }
    // Bob may not accept for a project.
    let accept_for = r#"[{"type":"accept","value":["PHID-PROJ-1"],"initialValue":null}]"#;
    let response = comment(&test_db, accept_for, &[]).await;
    assert_eq!(fallback_reason(&response), "actions with options");

    // PHP asks whether to publish an inline comment Bob is editing.
    insert_inline_draft(&test_db, r#"{"editing":true}"#).await;
    let response = comment(&test_db, accept, &[]).await;
    assert_eq!(fallback_reason(&response), "inline comments being edited");
    assert_eq!(transactions(&test_db).await, Vec::<String>::new());

    // A workflow post of the form (`JX.Workflow`) is saved, and answered
    // with PHP's JSON redirect to the revision.
    test_db
        .execute("DELETE FROM `{ns}_differential`.differential_transaction_comment")
        .await;
    let workflow = [
        ("__ajax__", "true"),
        ("__wflow__", "true"),
        ("__metablock__", "1"),
    ];
    let response = comment(&test_db, "[]", &workflow).await;
    assert_eq!(response.status(), StatusCode::OK);
    let page = text(response).await;
    assert!(
        page.starts_with("for (;;);")
            && page.contains(r#""redirect":"http:\/\/phabricator.test\/D1""#),
        "{page}"
    );
    assert_ne!(transactions(&test_db).await, Vec::<String>::new());
}

/// Posts a preview of the comment form of D1 as Bob, as the JavaScript
/// does, in the Phabricator style.
async fn preview(test_db: &TestDatabase, actions: &str, extra: &[(&str, &str)]) -> Response {
    preview_as(test_db, BOB, actions, extra).await
}

/// [`preview()`] with the cookies `cookie` (Bob's, in a style).
async fn preview_as(
    test_db: &TestDatabase,
    cookie: &str,
    actions: &str,
    extra: &[(&str, &str)],
) -> Response {
    let token = csrf_token(test_db, "PHID-USER-bob", "bob-token").await;
    let mut pairs = vec![
        ("__form__", "1"),
        ("__csrf__", token.as_str()),
        ("__ajax__", "true"),
        ("__metablock__", "3"),
        ("__preview__", "1"),
        ("__draft__", ""),
        ("draft.version", "1"),
        ("editengine.actions", actions),
        ("comment", "Looks **good**."),
        ("comment_metadata", "{}"),
        ("viewData", r#"{"left":"1","right":"1","old":"","new":""}"#),
    ];
    pairs.extend_from_slice(extra);
    let config = config();
    let state = Arc::new(State {
        database: test_db.database().clone(),
        remarkup: phab_web::remarkup::new_engine(&config),
        config,
    });
    let body = form_urlencoded::Serializer::new(String::new())
        .extend_pairs(&pairs)
        .finish();
    phab_web::router::<State>()
        .with_state(state)
        .oneshot(
            Request::post("/differential/revision/edit/1/comment/")
                .header(header::COOKIE, cookie)
                .header(header::HOST, "phabricator.test")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap()
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "a preview, an empty one, then those left to PHP, on one database"
)]
async fn previews_save_the_draft_and_draw_the_transactions() {
    let Some(test_db) = setup().await else {
        return;
    };
    // Bob's profile image, as PHP caches it.
    let version = hash::digest_for_index(&phab_db::phpser::serialize(
        &phab_db::phpser::Value::list([
            phab_db::phpser::Value::str("http://phabricator.test/"),
            phab_db::phpser::Value::from(None::<&str>),
            phab_db::phpser::Value::from(None::<&str>),
        ]),
    ));
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_differential`.differential_diff (id, phid, revisionID, \
               authorPHID, repositoryPHID, sourceControlBaseRevision, lintStatus, unitStatus, \
               lineCount, dateCreated, dateModified, viewPolicy) VALUES \
             (1, 'PHID-DIFF-1', 1, 'PHID-USER-alice', NULL, 'abc', 0, 0, 3, 1, 1, 'users'); \
             INSERT INTO `{{ns}}_user`.user_cache (userPHID, cacheIndex, cacheKey, cacheData, \
               cacheType) VALUES ('PHID-USER-bob', 'y_FPXujT93U3', 'user.profile.image.uri.v1', \
               '{version},http://phabricator.test/file/data/b/PHID-FILE-1/B.png', \
               'user.profile')",
        ))
        .await;
    let accept = r#"[{"type":"accept","value":true,"initialValue":null}]"#;
    let response = preview(&test_db, accept, &[]).await;
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let body = String::from_utf8(body.to_vec()).unwrap();
    assert_eq!(status, StatusCode::OK, "{body}");
    let answer: serde_json::Value =
        serde_json::from_str(body.strip_prefix("for (;;);").unwrap()).unwrap();
    let events = answer["payload"]["xactions"].as_array().unwrap();
    assert_eq!(events.len(), 1, "{body}");
    let event = events[0].as_str().unwrap();
    assert!(
        event.starts_with(
            r#"<div class="phui-timeline-shell phui-timeline-green" data-sigil="anchor-container">"#
        ),
        "{event}"
    );
    assert!(event.contains("accepted this revision."), "{event}");
    assert!(
        event.contains(r#"<span class="phui-timeline-extra">PREVIEW</span>"#),
        "{event}"
    );
    assert!(event.contains("Looks <strong>good</strong>."), "{event}");
    // The comment's transaction has no PHID yet.
    assert!(
        answer["javelin_metadata"]
            .as_array()
            .unwrap()
            .contains(&json!({"phid": null})),
        "{body}"
    );
    assert_eq!(answer["payload"]["previewContent"], json!(""));
    // In the modern style, the same Ajax answer: PHP's fallback gave the
    // comment form the same JSON.
    let response = preview_as(
        &test_db,
        "phsid=bob-token; phab_ui=rust; phab_style=modern",
        accept,
        &[],
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let modern = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(String::from_utf8(modern.to_vec()).unwrap(), body);
    // Nothing was written but the draft, whose edge stays.
    assert_eq!(transactions(&test_db).await, Vec::<String>::new());
    assert_eq!(
        lines(
            &test_db,
            "SELECT CONCAT_WS(' ', authorPHID, version, properties) AS line \
             FROM `{ns}_draft`.draft_versioneddraft ORDER BY id"
        )
        .await,
        vec![
            r#"PHID-USER-bob 1 {"comment":"Looks **good**.","metadata":[],"actions":[{"type":"accept","value":true,"initialValue":null}]}"#,
            r#"PHID-USER-alice 1 {"comment":"Hm"}"#,
        ]
    );
    assert_eq!(
        lines(
            &test_db,
            "SELECT dst AS line FROM `{ns}_differential`.edge WHERE type = 64 ORDER BY dst"
        )
        .await,
        vec!["PHID-USER-alice", "PHID-USER-bob"]
    );

    // An empty comment alone previews nothing, and empties the draft,
    // whose edge goes.
    let response = preview(&test_db, "[]", &[("comment", "")]).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let answer: serde_json::Value = serde_json::from_str(
        String::from_utf8(body.to_vec())
            .unwrap()
            .strip_prefix("for (;;);")
            .unwrap(),
    )
    .unwrap();
    assert_eq!(answer["payload"]["xactions"], json!([]));
    assert_eq!(
        lines(
            &test_db,
            "SELECT dst AS line FROM `{ns}_differential`.edge WHERE type = 64 ORDER BY dst"
        )
        .await,
        vec!["PHID-USER-alice"]
    );

    // View data which isn't JSON: PHP's exception, as an Ajax error.
    let response = preview(&test_db, accept, &[("viewData", "")]).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        text(response).await,
        r#"for (;;);{"error":{"code":"RuntimeException","info":"Undefined array key \"\""},"payload":null}"#
    );
    // Previews Rust doesn't draw go to PHP, before anything is written.
    let response = preview(
        &test_db,
        accept,
        &[("viewData", r#"{"left":"7","right":"7"}"#)],
    )
    .await;
    assert_eq!(
        fallback_reason(&response),
        "previews with unusual view data"
    );
}

/// An unpublished inline comment of Bob's on D1, with `attributes`.
async fn insert_inline_draft(test_db: &TestDatabase, attributes: &str) {
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_differential`.differential_transaction_comment (phid, \
               transactionPHID, authorPHID, viewPolicy, editPolicy, commentVersion, content, \
               contentSource, isDeleted, dateCreated, dateModified, revisionPHID, changesetID, \
               isNewFile, lineNumber, lineLength, fixedState, hasReplies, replyToCommentPHID, \
               attributes) \
             VALUES ('PHID-XCMT-1', NULL, 'PHID-USER-bob', 'public', 'PHID-USER-bob', 1, 'Hm', \
               '{{}}', 0, 1, 1, 'PHID-DREV-1', 1, 1, 1, 1, NULL, 0, NULL, '{attributes}')"
        ))
        .await;
}

#[tokio::test]
async fn the_comment_form_publishes_inline_drafts() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_inline_draft(&test_db, "[]").await;
    // Without text, the form publishes the drafts alone.
    let token = csrf_token(&test_db, "PHID-USER-bob", "bob-token").await;
    let pairs = [
        ("__form__", "1"),
        ("__csrf__", token.as_str()),
        ("editengine.actions", "[]"),
        ("comment", ""),
        ("comment_metadata", "{}"),
    ];
    let response = post(
        &test_db,
        "/differential/revision/edit/1/comment/",
        BOB,
        &pairs,
    )
    .await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        transactions(&test_db).await,
        vec![format!(
            r#"differential:inline {WEB_SOURCE} {{"core.groupID":"G"}}"#
        )]
    );
    assert_eq!(
        lines(
            &test_db,
            "SELECT CONCAT_WS(' ', transactionPHID IS NOT NULL, contentSource, attributes) AS \
             line FROM `{ns}_differential`.differential_transaction_comment"
        )
        .await,
        vec![format!(
            r#"1 {WEB_SOURCE} {{"inline.state":{{"text":"Hm","hasSuggestion":false,"suggestionText":""}},"editing":false}}"#
        )]
    );
    // No draft is left: the "has draft" edge goes.
    assert_eq!(
        lines(
            &test_db,
            "SELECT dst AS line FROM `{ns}_differential`.edge WHERE type = 64"
        )
        .await,
        vec!["PHID-USER-alice"]
    );
}

#[tokio::test]
async fn subscribing_writes_a_web_transaction() {
    let Some(test_db) = setup().await else {
        return;
    };
    let token = csrf_token(&test_db, "PHID-USER-dave", "dave-token").await;
    let form = [("__form__", "1"), ("__csrf__", token.as_str())];
    let response = post(&test_db, "/subscriptions/add/PHID-DREV-1/", DAVE, &form).await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        response.headers()[header::LOCATION],
        "http://phabricator.test/D1"
    );
    assert_eq!(
        transactions(&test_db).await,
        vec![format!(
            r#"core:subscribers {WEB_SOURCE} {{"core.groupID":"G"}}"#
        )]
    );
    assert_eq!(via_stamp(&test_db).await, json!("web"));
    // Drafts are the comment form's.
    assert_eq!(
        lines(
            &test_db,
            "SELECT CAST(COUNT(*) AS CHAR) AS line FROM `{ns}_draft`.draft_versioneddraft"
        )
        .await,
        vec!["2"]
    );

    // Bob reviews D1: he's subscribed already, as PHP says in a dialog.
    let token = csrf_token(&test_db, "PHID-USER-bob", "bob-token").await;
    let form = [("__form__", "1"), ("__csrf__", token.as_str())];
    let response = post(&test_db, "/subscriptions/add/PHID-DREV-1/", BOB, &form).await;
    assert_eq!(response.status(), StatusCode::OK);
    let page = text(response).await;
    assert!(
        page.contains("<h1 id=\"dialog-title\">Automatically Subscribed</h1>"),
        "{page}"
    );
    assert!(
        page.contains("<p>You are automatically subscribed to this object.</p>"),
        "{page}"
    );
    assert!(page.contains("<a href=\"/D1\">Cancel</a>"), "{page}");
    let response = post(&test_db, "/subscriptions/add/PHID-TASK-1/", BOB, &form).await;
    assert_eq!(fallback_reason(&response), "subscriptions to other objects");
}

#[tokio::test]
async fn muting_writes_the_muted_by_edge() {
    let Some(test_db) = setup().await else {
        return;
    };
    let dialog = get(&test_db, "/subscriptions/mute/PHID-DREV-1/", DAVE).await;
    assert!(dialog.contains("Mute this object? You will no longer receive notifications"));
    let token = csrf_token(&test_db, "PHID-USER-dave", "dave-token").await;
    let form = [("__form__", "1"), ("__csrf__", token.as_str())];
    let response = post(&test_db, "/subscriptions/mute/PHID-DREV-1/", DAVE, &form).await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        response.headers()[header::LOCATION],
        "http://phabricator.test/D1"
    );
    let dialog = get(&test_db, "/subscriptions/mute/PHID-DREV-1/", DAVE).await;
    assert!(dialog.contains("Unmute this object? You will receive notifications"));
    assert_eq!(
        transactions(&test_db).await,
        vec![format!(
            r#"core:edge {WEB_SOURCE} {{"edge:type":68,"core.groupID":"G"}}"#
        )]
    );
    assert_eq!(
        lines(
            &test_db,
            "SELECT CONCAT_WS(' ', oldValue, newValue) AS line \
             FROM `{ns}_differential`.differential_transaction"
        )
        .await,
        vec![r#"[] ["PHID-USER-dave"]"#]
    );
    let edges = "SELECT CONCAT_WS(' ', src, type, dst) AS line FROM `{ns}_differential`.edge \
                 WHERE type = 68 UNION ALL SELECT CONCAT_WS(' ', src, type, dst) AS line \
                 FROM `{ns}_user`.edge WHERE type = 67";
    assert_eq!(
        lines(&test_db, edges).await,
        vec![
            "PHID-DREV-1 68 PHID-USER-dave",
            "PHID-USER-dave 67 PHID-DREV-1"
        ]
    );
    // The publish task reads the muted users once the edge is written.
    let data = lines(
        &test_db,
        "SELECT data AS line FROM `{ns}_worker`.worker_taskdata ORDER BY id",
    )
    .await;
    let data: serde_json::Value = serde_json::from_str(&data[0]).unwrap();
    assert_eq!(data["state"]["mailMutedPHIDs"], json!(["PHID-USER-dave"]));
    assert_eq!(via_stamp(&test_db).await, json!("web"));

    // Posting again unmutes.
    let response = post(&test_db, "/subscriptions/mute/PHID-DREV-1/", DAVE, &form).await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(lines(&test_db, edges).await, Vec::<String>::new());
    let data = lines(
        &test_db,
        "SELECT data AS line FROM `{ns}_worker`.worker_taskdata ORDER BY id",
    )
    .await;
    let data: serde_json::Value = serde_json::from_str(&data[1]).unwrap();
    assert_eq!(data["state"]["mailMutedPHIDs"], json!([]));

    // Other subscribable objects are PHP's but files, Herald rules, Git
    // commits and build plans (`object_subscriptions`); the others, and
    // those which don't exist, are PHP's 400.
    let response = post(&test_db, "/subscriptions/mute/PHID-CEVT-1/", DAVE, &form).await;
    assert_eq!(fallback_reason(&response), "muting other objects");
    let response = post(&test_db, "/subscriptions/mute/PHID-CMIT-1/", DAVE, &form).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let response = post(&test_db, "/subscriptions/mute/PHID-HRUL-1/", DAVE, &form).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let response = post(&test_db, "/subscriptions/mute/PHID-TASK-1/", DAVE, &form).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    // A revision which doesn't exist: PHP's 400, nothing written.
    let response = post(&test_db, "/subscriptions/mute/PHID-DREV-nope/", DAVE, &form).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(text(response).await, "400 Bad Request");
    let workflow = [
        ("__form__", "1"),
        ("__csrf__", token.as_str()),
        ("__wflow__", "true"),
    ];
    let response = post(
        &test_db,
        "/subscriptions/mute/PHID-DREV-1/",
        DAVE,
        &workflow,
    )
    .await;
    assert_eq!(fallback_reason(&response), "workflow requests without Ajax");
    // The dialog's post from PHP's page, with Ajax: unmuted, and PHP's
    // reload (a null URI).
    let ajax = [
        ("__form__", "1"),
        ("__csrf__", token.as_str()),
        ("__wflow__", "true"),
        ("__ajax__", "true"),
        ("__metablock__", "1"),
    ];
    let response = post(&test_db, "/subscriptions/mute/PHID-DREV-1/", DAVE, &ajax).await;
    assert_eq!(response.status(), StatusCode::OK);
    let page = text(response).await;
    assert!(page.contains(r#""redirect":null"#), "{page}");
    let invalid = [("__form__", "1"), ("__csrf__", "B@nope")];
    let response = post(&test_db, "/subscriptions/mute/PHID-DREV-1/", DAVE, &invalid).await;
    assert_eq!(fallback_reason(&response), "invalid CSRF tokens");
}

/// A global Herald rule (H1) and Dave's personal one (H2).
async fn insert_rules(test_db: &TestDatabase) {
    test_db
        .execute(
            "INSERT INTO `{ns}_herald`.herald_rule (id, name, authorPHID, contentType, \
               mustMatchAll, configVersion, dateCreated, dateModified, repetitionPolicy, \
               ruleType, phid, isDisabled, triggerObjectPHID) VALUES \
             (1, 'Global', 'PHID-USER-alice', 'differential', 1, 38, 1, 1, 'every', 'global', \
               'PHID-HRUL-1', 0, NULL), \
             (2, 'Mine', 'PHID-USER-dave', 'differential', 1, 38, 1, 1, 'every', 'personal', \
               'PHID-HRUL-2', 0, NULL)",
        )
        .await;
}

/// The worker tasks' data, in order.
async fn task_data(test_db: &TestDatabase) -> Vec<serde_json::Value> {
    lines(
        test_db,
        "SELECT data AS line FROM `{ns}_worker`.worker_taskdata ORDER BY id",
    )
    .await
    .iter()
    .map(|data| serde_json::from_str::<serde_json::Value>(data).unwrap())
    .collect()
}

/// The worker tasks' publish states, in order.
async fn publish_states(test_db: &TestDatabase) -> Vec<serde_json::Value> {
    lines(
        test_db,
        "SELECT data AS line FROM `{ns}_worker`.worker_taskdata ORDER BY id",
    )
    .await
    .iter()
    .map(|data| serde_json::from_str::<serde_json::Value>(data).unwrap()["state"].clone())
    .collect()
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "the subscriptions and mutes of files and rules share their fixtures"
)]
async fn files_and_herald_rules_are_subscribed_and_muted_through_their_editors() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_files(&test_db).await;
    insert_rules(&test_db).await;
    let token = csrf_token(&test_db, "PHID-USER-dave", "dave-token").await;
    let form = [("__form__", "1"), ("__csrf__", token.as_str())];

    // Dave subscribes to Alice's file F1, then unsubscribes.
    let response = post(&test_db, "/subscriptions/add/PHID-FILE-1/", DAVE, &form).await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        response.headers()[header::LOCATION],
        "http://phabricator.test/F1"
    );
    let file_transactions = "SELECT CONCAT_WS(' ', transactionType, oldValue, newValue, \
         contentSource) AS line FROM `{ns}_file`.file_transaction ORDER BY id";
    assert_eq!(
        lines(&test_db, file_transactions).await,
        vec![format!(
            r#"core:subscribers [] ["PHID-USER-dave"] {WEB_SOURCE}"#
        )]
    );
    let edges = "SELECT CONCAT_WS(' ', src, type, dst) AS line FROM `{ns}_file`.edge \
                 UNION ALL SELECT CONCAT_WS(' ', src, type, dst) AS line \
                 FROM `{ns}_user`.edge ORDER BY line";
    assert_eq!(
        lines(&test_db, edges).await,
        vec![
            "PHID-FILE-1 21 PHID-USER-dave",
            "PHID-USER-dave 22 PHID-FILE-1"
        ]
    );
    let states = publish_states(&test_db).await;
    assert_eq!(states[0]["mailCCPHIDs"], json!(["PHID-USER-dave"]));
    assert_eq!(
        states[0]["mailToPHIDs"],
        json!(["PHID-USER-dave", "PHID-USER-alice"])
    );
    let response = post(&test_db, "/subscriptions/delete/PHID-FILE-1/", DAVE, &form).await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        lines(&test_db, edges).await,
        vec![
            "PHID-FILE-1 23 PHID-USER-dave",
            "PHID-USER-dave 24 PHID-FILE-1"
        ]
    );
    assert_eq!(publish_states(&test_db).await[1]["mailCCPHIDs"], json!([]));
    // Unsubscribing again has no effect: the editor continues on no effect,
    // saves the file (its `dateModified`) and queues a publish task of no
    // transaction, as PHP does.
    test_db
        .execute("UPDATE `{ns}_file`.file SET dateModified = 1 WHERE id = 1")
        .await;
    let response = post(&test_db, "/subscriptions/delete/PHID-FILE-1/", DAVE, &form).await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        response.headers()[header::LOCATION],
        "http://phabricator.test/F1"
    );
    assert_eq!(lines(&test_db, file_transactions).await.len(), 2);
    assert_eq!(
        lines(
            &test_db,
            "SELECT CONCAT(dateModified > 1) AS line FROM `{ns}_file`.file WHERE id = 1"
        )
        .await,
        ["1"]
    );
    let data = task_data(&test_db).await;
    assert_eq!(data.len(), 3);
    assert_eq!(data[2]["objectPHID"], json!("PHID-FILE-1"));
    assert_eq!(data[2]["xactionPHIDs"], json!([]));
    assert_eq!(data[2]["state"]["mailCCPHIDs"], json!([]));
    // Muting a file: PHP's file editor throws, which the modern style
    // leaves to PHP (`tests/styles.rs` draws it in PHP's).
    let response = post(&test_db, "/subscriptions/mute/PHID-FILE-1/", DAVE, &form).await;
    assert_eq!(fallback_reason(&response), "PHP's unhandled exceptions");
    // F2 is visible to no one but Alice.
    let response = post(&test_db, "/subscriptions/add/PHID-FILE-2/", DAVE, &form).await;
    assert_eq!(
        fallback_reason(&response),
        "subscriptions to objects the viewer can't see"
    );

    // Dave mutes the global rule H1.
    let dialog = get(&test_db, "/subscriptions/mute/PHID-HRUL-1/", DAVE).await;
    assert!(dialog.contains("Mute this object?"), "{dialog}");
    let response = post(&test_db, "/subscriptions/mute/PHID-HRUL-1/", DAVE, &form).await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        response.headers()[header::LOCATION],
        "http://phabricator.test/H1"
    );
    assert_eq!(
        lines(
            &test_db,
            "SELECT CONCAT_WS(' ', transactionType, oldValue, newValue, \
               REPLACE(metadata, SUBSTRING(metadata, LOCATE('core.groupID', metadata) + 15, 32), \
               'G')) AS line FROM `{ns}_herald`.herald_ruletransaction ORDER BY id"
        )
        .await,
        vec![r#"core:edge [] ["PHID-USER-dave"] {"edge:type":68,"core.groupID":"G"}"#]
    );
    assert_eq!(
        lines(
            &test_db,
            "SELECT CONCAT_WS(' ', src, type, dst) AS line FROM `{ns}_herald`.edge"
        )
        .await,
        vec!["PHID-HRUL-1 68 PHID-USER-dave"]
    );
    assert_eq!(
        publish_states(&test_db).await[3]["mailMutedPHIDs"],
        json!(["PHID-USER-dave"])
    );
    // And subscribes to it; his own personal rule H2 subscribes him
    // automatically.
    let response = post(&test_db, "/subscriptions/add/PHID-HRUL-1/", DAVE, &form).await;
    assert_eq!(response.status(), StatusCode::FOUND);
    // Subscribing again has no effect: the rule is saved, with a publish
    // task of no transaction, as PHP does.
    let rule_transactions =
        "SELECT transactionType AS line FROM `{ns}_herald`.herald_ruletransaction";
    let before = lines(&test_db, rule_transactions).await.len();
    test_db
        .execute("UPDATE `{ns}_herald`.herald_rule SET dateModified = 1 WHERE id = 1")
        .await;
    let response = post(&test_db, "/subscriptions/add/PHID-HRUL-1/", DAVE, &form).await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(lines(&test_db, rule_transactions).await.len(), before);
    assert_eq!(
        lines(
            &test_db,
            "SELECT CONCAT(dateModified > 1) AS line FROM `{ns}_herald`.herald_rule WHERE id = 1"
        )
        .await,
        ["1"]
    );
    let data = task_data(&test_db).await;
    let last = data.last().unwrap();
    assert_eq!(last["objectPHID"], json!("PHID-HRUL-1"));
    assert_eq!(last["xactionPHIDs"], json!([]));
    assert_eq!(last["state"]["mailCCPHIDs"], json!(["PHID-USER-dave"]));
    // `wip/herald-tail-4` (the module comment of `object_subscriptions.rs`):
    // unsubscribing Bob from a rule he doesn't follow is Rust's too, as
    // `setContinueOnNoEffect(true)`: no transaction, a publish task without
    // one, PHP's redirect.
    let bob_token = csrf_token(&test_db, "PHID-USER-bob", "bob-token").await;
    let bob_form = [("__form__", "1"), ("__csrf__", bob_token.as_str())];
    let tasks = task_data(&test_db).await.len();
    let response = post(
        &test_db,
        "/subscriptions/delete/PHID-HRUL-1/",
        BOB,
        &bob_form,
    )
    .await;
    assert_eq!(
        response.status(),
        StatusCode::FOUND,
        "{:?}",
        response.headers()
    );
    assert_eq!(
        response.headers()[header::LOCATION],
        "http://phabricator.test/H1"
    );
    assert_eq!(lines(&test_db, rule_transactions).await.len(), before);
    let data = task_data(&test_db).await;
    assert_eq!(data.len(), tasks + 1);
    assert_eq!(data.last().unwrap()["xactionPHIDs"], json!([]));
    let response = post(&test_db, "/subscriptions/add/PHID-HRUL-2/", DAVE, &form).await;
    assert_eq!(response.status(), StatusCode::OK);
    let page = text(response).await;
    assert!(page.contains("Automatically Subscribed"), "{page}");
    assert!(page.contains("<a href=\"/H2\">Cancel</a>"), "{page}");
    // Rules which don't exist: PHP's 400 to the mute dialog, its "Bad
    // Object" dialog to the subscribe action.
    let response = post(&test_db, "/subscriptions/mute/PHID-HRUL-nope/", DAVE, &form).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let response = post(&test_db, "/subscriptions/add/PHID-HRUL-nope/", DAVE, &form).await;
    assert_eq!(
        fallback_reason(&response),
        "subscriptions to objects which don't exist"
    );
}

#[tokio::test]
async fn the_custom_policy_dialog_saves_a_policy() {
    let Some(test_db) = setup().await else {
        return;
    };
    let dialog = get(
        &test_db,
        "/policy/edit/object/PHID-DREV-1/?capability=view",
        DAVE,
    )
    .await;
    assert!(
        dialog.contains("Custom &#34;Can View&#34; Policy")
            || dialog.contains("Custom &quot;Can View&quot; Policy"),
        "{dialog}"
    );
    assert!(dialog.contains("PhabricatorDifferentialReviewersPolicyRule"));
    let token = csrf_token(&test_db, "PHID-USER-dave", "dave-token").await;
    let rules = r#"[{"action":"allow","rule":"PhabricatorUsersPolicyRule","value":["PHID-USER-bob"]},
        {"action":"deny","rule":"PhabricatorUsersPolicyRule","value":[]},
        {"action":"allow","rule":"PhabricatorSubscriptionsSubscribersPolicyRule"}]"#;
    let form = [
        ("__form__", "1"),
        ("__csrf__", token.as_str()),
        ("rules", rules),
        ("default", "deny"),
    ];
    let response = post(
        &test_db,
        "/policy/edit/object/PHID-DREV-1/select:custom/",
        DAVE,
        &form,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let body = String::from_utf8(body.to_vec()).unwrap();
    let answer: serde_json::Value =
        serde_json::from_str(body.strip_prefix("for (;;);").unwrap()).unwrap();
    let phid = answer["payload"]["phid"].as_str().unwrap().to_owned();
    assert!(phid.starts_with("PHID-PLCY-"));
    assert_eq!(
        answer["payload"]["info"],
        json!({"name": "Custom Policy", "full": "Custom Policy", "icon": "fa-certificate"})
    );
    // The rule without effect is dropped.
    assert_eq!(
        lines(
            &test_db,
            "SELECT CONCAT_WS(' ', phid, rules, defaultAction, dateCreated) AS line \
             FROM `{ns}_policy`.policy"
        )
        .await,
        vec![format!(
            r#"{phid} [{{"action":"allow","rule":"PhabricatorUsersPolicyRule","value":["PHID-USER-bob"]}},{{"action":"allow","rule":"PhabricatorSubscriptionsSubscribersPolicyRule","value":null}}] deny {NOW}"#
        )]
    );

    // Starting from that policy, for the type.
    let dialog = get(&test_db, &format!("/policy/edit/type/DREV/{phid}/"), DAVE).await;
    assert!(dialog.contains("PHID-USER-bob"));
}

/// The custom policy dialog of an existing user (users are public: the
/// object query finds them all): the dialog of the type, the users'
/// rules; PHP's 404 for a user who doesn't exist.
#[tokio::test]
async fn users_have_the_custom_policy_dialog_of_their_type() {
    let Some(test_db) = setup().await else {
        return;
    };
    let of_object = get(
        &test_db,
        "/policy/edit/object/PHID-USER-bob/?capability=edit",
        DAVE,
    )
    .await;
    let of_type = get(&test_db, "/policy/edit/type/USER/?capability=edit", DAVE).await;
    assert!(
        of_object.contains("Custom &#34;Can Edit&#34; Policy")
            || of_object.contains("Custom &quot;Can Edit&quot; Policy"),
        "{of_object}"
    );
    assert!(!of_object.contains("PhabricatorDifferentialReviewersPolicyRule"));
    // The rules of the users' type.
    let rules = |page: &str| {
        let mut found: Vec<String> = page
            .split(['<', '>'])
            .filter(|word| word.starts_with("Phabricator") && word.ends_with("PolicyRule"))
            .map(str::to_owned)
            .collect();
        found.sort();
        found.dedup();
        found
    };
    assert!(!rules(&of_object).is_empty(), "{of_object}");
    assert_eq!(rules(&of_object), rules(&of_type));
    let config = config();
    let state = Arc::new(State {
        database: test_db.database().clone(),
        remarkup: phab_web::remarkup::new_engine(&config),
        config,
    });
    let response = phab_web::router::<State>()
        .layer(axum::middleware::map_request(modern_style))
        .with_state(state)
        .oneshot(
            Request::get("/policy/edit/object/PHID-USER-nobody/")
                .header(header::COOKIE, DAVE)
                .header(header::HOST, "phabricator.test")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn custom_policies_php_refuses() {
    let Some(test_db) = setup().await else {
        return;
    };
    let token = csrf_token(&test_db, "PHID-USER-dave", "dave-token").await;
    let path = "/policy/edit/type/DREV/";
    let lunar = [
        ("__form__", "1"),
        ("__csrf__", token.as_str()),
        (
            "rules",
            r#"[{"action":"allow","rule":"PhabricatorLunarPhasePolicyRule","value":"full"}]"#,
        ),
        ("default", "deny"),
    ];
    let empty = [
        ("__form__", "1"),
        ("__csrf__", token.as_str()),
        (
            "rules",
            r#"[{"action":"allow","rule":"PhabricatorUsersPolicyRule","value":[]}]"#,
        ),
        ("default", "deny"),
    ];
    // As a page, PHP's dialog fails while the page renders: its bare
    // exception page.
    let response = post(&test_db, path, DAVE, &empty).await;
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let page = String::from_utf8(bytes.to_vec()).unwrap();
    assert!(
        page.contains(
            "<h1 class=\"unhandled-exception-title\">Exception</h1><div \
             class=\"unhandled-exception-body\">Attempting to add more metadata after metadata \
             has been locked.</div>"
        ),
        "{page}"
    );
    // From a workflow: PHP's dialog again with its error, as JSON;
    // nothing written.
    let mut workflow = empty.to_vec();
    workflow.extend([("__ajax__", "true"), ("__wflow__", "true")]);
    let response = post(&test_db, path, DAVE, &workflow).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = text(response).await;
    let answer: serde_json::Value =
        serde_json::from_str(body.strip_prefix("for (;;);").unwrap()).unwrap();
    let dialog = answer["payload"]["dialog"].as_str().unwrap();
    assert!(
        dialog.contains("None of these policy rules have any effect."),
        "{dialog}"
    );
    assert!(dialog.contains(">Save Policy</button>"), "{dialog}");
    assert!(body.contains("policy-rule-editor"), "{body}");
    assert_eq!(
        lines(&test_db, "SELECT phid AS line FROM `{ns}_policy`.policy").await,
        Vec::<String>::new()
    );
    // An invalid action: PHP's exception, which the Phabricator style
    // draws; nothing written.
    let maybe = [
        ("__form__", "1"),
        ("__csrf__", token.as_str()),
        (
            "rules",
            r#"[{"action":"maybe","rule":"PhabricatorUsersPolicyRule","value":[]}]"#,
        ),
        ("default", "deny"),
    ];
    assert_eq!(
        fallback_reason(&post(&test_db, path, DAVE, &maybe).await),
        "PHP's unhandled exceptions"
    );
    let reviewers = [
        ("__form__", "1"),
        ("__csrf__", token.as_str()),
        (
            "rules",
            r#"[{"action":"allow","rule":"PhabricatorDifferentialReviewersPolicyRule"}]"#,
        ),
        ("default", "deny"),
    ];
    // A rule of another object type: PHP's exception.
    assert_eq!(
        fallback_reason(&post(&test_db, "/policy/edit/type/PROJ/", DAVE, &reviewers).await),
        "PHP's unhandled exceptions"
    );
    assert_eq!(
        fallback_reason(&post(&test_db, "/policy/edit/type/HRUL/", DAVE, &reviewers).await),
        "policies of other object types"
    );
    assert_eq!(
        fallback_reason(
            &post(
                &test_db,
                "/policy/edit/type/DREV/select:project/",
                DAVE,
                &reviewers
            )
            .await
        ),
        "the project selection"
    );
    // The moon's rule applies to every object type.
    let response = post(&test_db, path, DAVE, &lunar).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        lines(&test_db, "SELECT rules AS line FROM `{ns}_policy`.policy").await,
        [r#"[{"action":"allow","rule":"PhabricatorLunarPhasePolicyRule","value":"full"}]"#]
    );
}

#[tokio::test]
async fn comments_on_drafts_are_written() {
    let Some(test_db) = setup().await else {
        return;
    };
    let token = csrf_token(&test_db, "PHID-USER-bob", "bob-token").await;
    let response = post(
        &test_db,
        "/differential/revision/edit/2/comment/",
        BOB,
        &[
            ("__form__", "1"),
            ("__csrf__", token.as_str()),
            ("comment", "Early look."),
        ],
    )
    .await;
    assert_eq!(
        response.status(),
        StatusCode::FOUND,
        "{:?}",
        response.headers()
    );
    assert_eq!(
        lines(
            &test_db,
            "SELECT content AS line \
             FROM `{ns}_differential`.differential_transaction_comment"
        )
        .await,
        vec!["Early look.".to_owned()]
    );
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
