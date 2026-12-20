//! The inline comment editor of commits (`/diffusion/inline/edit/<PHID>/`)
//! against a test database: the rows each operation writes, the answers
//! which don't render, and what it leaves to PHP.

// The checks share one database, so they are one long function.
#![allow(clippy::too_many_lines)]

use std::sync::Arc;

use axum::body::{self, Body};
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
const ALICE: &str = "phsid=alice-token; phab_ui=rust";
const BOB: &str = "phsid=bob-token; phab_ui=rust";
const LEGACY_SOURCE: &str = r#"{"source":"legacy","params":[]}"#;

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
}

fn session_key(token: &str) -> String {
    hash::hmac_sha256(token.as_bytes(), &hex::decode(DIGEST_KEY_HEX).unwrap()).unwrap()
}

const COMMIT: &str = "PHID-CMIT-1";

/// Alice's commit in a Git repository, a path, and Bob's drafts on it: 30
/// being edited, 31 published, 32 on another commit.
async fn setup() -> Option<TestDatabase> {
    let test_db = TestDatabase::create(&[
        "audit",
        "differential",
        "repository",
        "project",
        "user",
        "policy",
        "spaces",
        "auth",
        "draft",
        "cache",
        "harbormaster",
        "search",
        "file",
    ])
    .await?;
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_user`.user (phid, userName, realName, dateCreated, dateModified, \
               conduitCertificate, isSystemAgent, isDisabled, isAdmin, isEmailVerified, \
               isApproved, accountSecret, isEnrolledInMultiFactor, isMailingList) VALUES \
             ('PHID-USER-alice', 'alice', 'Alice', 1, 1, 'c', 0, 0, 0, 1, 1, '{secret}', 0, 0), \
             ('PHID-USER-bob', 'bob', 'Bob', 1, 1, 'c', 0, 0, 0, 1, 1, '{secret}', 0, 0); \
             INSERT INTO `{{ns}}_auth`.auth_hmackey (keyName, keyValue, dateCreated, dateModified) \
             VALUES ('session.digest', '{DIGEST_KEY_HEX}', 1, 1), ('csrf', '6b3379', 1, 1); \
             INSERT INTO `{{ns}}_user`.phabricator_session \
               (userPHID, type, sessionKey, sessionStart, sessionExpires, phid, isPartial, \
                highSecurityUntil) VALUES \
             ('PHID-USER-alice', 'web', '{alice}', 1699000000, {expires}, 'PHID-SSSN-1', 0, NULL), \
             ('PHID-USER-bob', 'web', '{bob}', 1699000000, {expires}, 'PHID-SSSN-2', 0, NULL); \
             INSERT INTO `{{ns}}_repository`.repository (id, phid, name, callsign, \
               versionControlSystem, details, dateCreated, dateModified, viewPolicy, editPolicy, \
               pushPolicy) VALUES \
             (1, 'PHID-REPO-git', 'Git', 'GIT', 'git', '{{}}', 1, 1, 'users', 'admin', 'admin'); \
             INSERT INTO `{{ns}}_repository`.repository_commit (id, repositoryID, phid, \
               commitIdentifier, epoch, auditStatus, summary, importStatus, authorPHID) VALUES \
             (1, 1, 'PHID-CMIT-1', 'aaaa', 1, 'none', 'One', 15, 'PHID-USER-alice'), \
             (2, 1, 'PHID-CMIT-2', 'bbbb', 1, 'none', 'Two', 15, NULL); \
             INSERT INTO `{{ns}}_repository`.repository_path (id, path, pathHash) VALUES \
             (7, '/a.c', MD5('/a.c')); \
             INSERT INTO `{{ns}}_audit`.audit_transaction_comment (id, phid, \
               transactionPHID, authorPHID, viewPolicy, editPolicy, commentVersion, content, \
               contentSource, isDeleted, dateCreated, dateModified, commitPHID, pathID, \
               isNewFile, lineNumber, lineLength, fixedState, hasReplies, replyToCommentPHID, \
               attributes) VALUES \
             (30, 'PHID-XCMT-30', NULL, 'PHID-USER-bob', 'public', 'PHID-USER-bob', 1, 'Nit', \
               '{{\"source\":\"web\"}}', 0, 1, 1, 'PHID-CMIT-1', 7, 1, 5, 0, NULL, 0, NULL, \
               '{{\"editing\":true}}'), \
             (31, 'PHID-XCMT-31', 'PHID-XACT-CMIT-31', 'PHID-USER-bob', 'public', \
               'PHID-USER-bob', 1, 'Published', '{{}}', 0, 1, 1, 'PHID-CMIT-1', 7, 1, 5, 0, \
               NULL, 0, NULL, '[]'), \
             (32, 'PHID-XCMT-32', NULL, 'PHID-USER-bob', 'public', 'PHID-USER-bob', 1, 'Other', \
               '{{}}', 0, 1, 1, 'PHID-CMIT-2', 7, 1, 1, 0, NULL, 0, NULL, '[]'); \
             INSERT INTO `{{ns}}_repository`.edge (src, type, dst, dateCreated, seq) VALUES \
             ('PHID-CMIT-1', 64, 'PHID-USER-bob', 1, 0)",
            secret = ACCOUNT_SECRET,
            alice = session_key("alice-token"),
            bob = session_key("bob-token"),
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

async fn post(test_db: &TestDatabase, cookie: &str, pairs: &[(&str, &str)]) -> Response {
    let mut config = Config::default();
    let mut values = Map::new();
    values.insert(
        "phabricator.base-uri".to_owned(),
        json!("http://phabricator.test/"),
    );
    config.push_layer("test", values);
    let state = Arc::new(State {
        database: test_db.database().clone(),
        remarkup: phab_web::remarkup::new_engine(&config),
        config,
    });
    let body = form_urlencoded::Serializer::new(String::new())
        .extend_pairs(pairs)
        .finish();
    phab_web::router::<State>()
        .with_state(state)
        .oneshot(
            Request::post(format!("/diffusion/inline/edit/{COMMIT}/"))
                .header(header::COOKIE, cookie)
                .header(header::HOST, "phabricator.test")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap()
}

/// Posts `pairs` as `user`, with the `__ajax__` flag and a CSRF token.
async fn op(test_db: &TestDatabase, user: &str, pairs: &[(&str, &str)]) -> Response {
    let (cookie, phid, token) = if user == "alice" {
        (ALICE, "PHID-USER-alice", "alice-token")
    } else {
        (BOB, "PHID-USER-bob", "bob-token")
    };
    let csrf = csrf_token(test_db, phid, token).await;
    let mut all = vec![("__ajax__", "true"), ("__csrf__", csrf.as_str())];
    all.extend_from_slice(pairs);
    post(test_db, cookie, &all).await
}

async fn payload(response: Response) -> String {
    let status = response.status();
    let reason = response
        .headers()
        .get(FALLBACK_HEADER)
        .map(|value| value.to_str().unwrap().to_owned());
    let bytes = body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    assert_eq!(status, StatusCode::OK, "{reason:?} {text}");
    text
}

fn fallback_reason(response: &Response) -> &str {
    assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST);
    response.headers()[FALLBACK_HEADER].to_str().unwrap()
}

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

async fn comment(test_db: &TestDatabase, id: i64) -> String {
    lines(
        test_db,
        &format!(
            "SELECT CONCAT_WS(' | ', content, isDeleted, IFNULL(fixedState, '-'), editPolicy, \
               contentSource, attributes, dateModified) AS line \
             FROM `{{ns}}_audit`.audit_transaction_comment WHERE id = {id}"
        ),
    )
    .await
    .remove(0)
}

async fn has_draft_edge(test_db: &TestDatabase) -> Vec<String> {
    lines(
        test_db,
        "SELECT CONCAT(dst, ' ', dateCreated) AS line FROM `{ns}_repository`.edge \
         WHERE type = 64",
    )
    .await
}

const EMPTY: &str = r#"for (;;);{"error":null,"payload":{"inline":[],"view":null}}"#;

#[tokio::test]
async fn commit_inline_comment_editor() {
    let Some(test_db) = setup().await else {
        return;
    };

    // Hiding without IDs answers nothing; with IDs, PHP fails (its Ajax
    // error, drawn by the error pages).
    assert_eq!(
        payload(op(&test_db, "bob", &[("op", "hide"), ("ids", " ,")]).await).await,
        r#"for (;;);{"error":null,"payload":[]}"#
    );
    assert_eq!(
        fallback_reason(&op(&test_db, "bob", &[("op", "show"), ("ids", "30")]).await),
        "PHP's unhandled exceptions"
    );

    // Done: Bob's own draft, then Alice (the commit's author) on his
    // published comment, which Bob may not mark.
    let done = op(&test_db, "bob", &[("op", "done"), ("id", "30")]).await;
    assert_eq!(
        payload(done).await,
        r#"for (;;);{"error":null,"payload":{"isChecked":true,"draftState":true}}"#
    );
    assert_eq!(
        comment(&test_db, 30).await,
        format!("Nit | 0 | draft | PHID-USER-bob | {LEGACY_SOURCE} | {{\"editing\":true}} | {NOW}")
    );
    assert_eq!(
        fallback_reason(&op(&test_db, "bob", &[("op", "done"), ("id", "31")]).await),
        "PHP's unhandled exceptions"
    );
    payload(op(&test_db, "alice", &[("op", "done"), ("id", "31")]).await).await;
    assert_eq!(
        comment(&test_db, 31).await,
        format!("Published | 0 | draft | PHID-USER-bob | {LEGACY_SOURCE} | [] | {NOW}")
    );

    // A versioned draft, then deleting the draft: Bob has none left.
    assert_eq!(
        payload(
            op(
                &test_db,
                "bob",
                &[("op", "draft"), ("id", "30"), ("text", "Nit!")]
            )
            .await
        )
        .await,
        EMPTY
    );
    assert_eq!(has_draft_edge(&test_db).await, vec!["PHID-USER-bob 1"]);
    payload(op(&test_db, "bob", &[("op", "delete"), ("id", "30")]).await).await;
    assert_eq!(
        comment(&test_db, 30).await,
        format!(
            "Nit | 1 | draft | PHID-USER-bob | {LEGACY_SOURCE} | {{\"editing\":false}} | {NOW}"
        )
    );
    assert_eq!(
        lines(
            &test_db,
            "SELECT objectPHID AS line FROM `{ns}_draft`.draft_versioneddraft"
        )
        .await,
        Vec::<String>::new()
    );
    assert_eq!(has_draft_edge(&test_db).await, Vec::<String>::new());
    payload(op(&test_db, "bob", &[("op", "undelete"), ("id", "30")]).await).await;
    assert_eq!(
        has_draft_edge(&test_db).await,
        vec![format!("PHID-USER-bob {NOW}")]
    );

    // Closing the editor with its text.
    payload(
        op(
            &test_db,
            "bob",
            &[
                ("op", "cancel"),
                ("id", "30"),
                ("hasContentState", "1"),
                ("text", "Done <now>"),
            ],
        )
        .await,
    )
    .await;
    assert_eq!(
        comment(&test_db, 30).await,
        format!(
            "Done <now> | 0 | draft | PHID-USER-bob | {LEGACY_SOURCE} | {{\"editing\":false,\
             \"inline.state\":{{\"text\":\"Done <now>\",\"hasSuggestion\":false,\
             \"suggestionText\":\"\"}}}} | {NOW}"
        )
    );

    // A new comment by the commit's author: "Done" as a draft, saved
    // deleted then undeleted with its initial state.
    let created = payload(
        op(
            &test_db,
            "alice",
            &[
                ("op", "new"),
                ("changesetID", "7"),
                ("is_new", "1"),
                ("on_right", "1"),
                ("renderer", "2up"),
                ("number", "3"),
                ("length", "0"),
            ],
        )
        .await,
    )
    .await;
    assert!(created.contains("New Inline Comment"), "{created}");
    assert!(created.contains(r#""canSuggestEdit":false"#), "{created}");
    let new_row = lines(
        &test_db,
        "SELECT CONCAT_WS(' | ', content, isDeleted, fixedState, pathID, isNewFile, \
           lineNumber, lineLength, attributes) AS line FROM `{ns}_audit`.audit_transaction_comment \
         WHERE authorPHID = 'PHID-USER-alice'",
    )
    .await;
    assert_eq!(
        new_row,
        vec![
            " | 0 | draft | 7 | 1 | 3 | 0 | {\"editing\":true,\"startOffset\":null,\
             \"endOffset\":null,\"inline.state.initial\":{\"text\":\"\",\"hasSuggestion\":false,\
             \"suggestionText\":null},\"inline.state\":{\"text\":\"\",\"hasSuggestion\":false,\
             \"suggestionText\":null}}"
        ]
    );
    // An empty new comment is void: Alice has no draft.
    assert!(
        has_draft_edge(&test_db)
            .await
            .iter()
            .all(|line| !line.contains("alice"))
    );

    // Saving Bob's draft: the comment, marked up.
    let saved = payload(
        op(
            &test_db,
            "bob",
            &[
                ("op", "save"),
                ("id", "30"),
                ("on_right", "0"),
                ("renderer", "1up"),
                ("hasContentState", "1"),
                ("text", "**Bold**"),
            ],
        )
        .await,
    )
    .await;
    assert!(saved.contains(r"\u003cstrong\u003eBold"), "{saved}");
    assert!(
        comment(&test_db, 30)
            .await
            .contains("\"inline.state.committed\":{\"text\":\"**Bold**\"")
    );

    // A reply to Bob's published comment: on its line, with its PHID.
    let reply = payload(
        op(
            &test_db,
            "bob",
            &[
                ("op", "reply"),
                ("on_right", "1"),
                ("renderer", "2up"),
                ("changesetID", "8"),
                ("number", "40"),
                ("length", "0"),
                ("replyToCommentPHID", "PHID-XCMT-31"),
            ],
        )
        .await,
    )
    .await;
    assert!(reply.contains("Reply to Inline Comment"), "{reply}");
    assert!(reply.contains(r#""canSuggestEdit":false"#), "{reply}");
    assert_eq!(
        lines(
            &test_db,
            "SELECT CONCAT(pathID, ' ', lineNumber, ' ', replyToCommentPHID) AS line \
             FROM `{ns}_audit`.audit_transaction_comment WHERE replyToCommentPHID IS NOT NULL",
        )
        .await,
        vec!["7 5 PHID-XCMT-31".to_owned()]
    );

    // PHP's exceptions (its Ajax errors, which the error pages draw), and
    // what is left to PHP.
    for (pairs, reason) in [
        (
            vec![("op", "save"), ("id", "30")],
            "PHP's unhandled exceptions",
        ),
        (
            vec![("op", "refdelete"), ("id", "30")],
            "the confirmation of a deletion",
        ),
        (
            vec![("op", "cancel"), ("id", "30")],
            "PHP's unhandled exceptions",
        ),
        (
            vec![("op", "delete"), ("id", "31")],
            "PHP's unhandled exceptions",
        ),
        (
            vec![("op", "delete"), ("id", "32")],
            "PHP's unhandled exceptions",
        ),
        (
            vec![("op", "edit"), ("replyToCommentPHID", "PHID-XCMT-99")],
            "PHP's unhandled exceptions",
        ),
        (
            vec![("op", "delete"), ("id", "99")],
            "PHP's unhandled exceptions",
        ),
        (
            vec![
                ("op", "new"),
                ("changesetID", "8"),
                ("on_right", "1"),
                ("number", "1"),
                ("length", "0"),
            ],
            "PHP's unhandled exceptions",
        ),
        (
            vec![("op", "new"), ("changesetID", "7"), ("number", "1")],
            "editors without a side",
        ),
    ] {
        assert_eq!(
            fallback_reason(&op(&test_db, "bob", &pairs).await),
            reason,
            "{pairs:?}"
        );
    }
    assert_eq!(
        fallback_reason(&post(&test_db, BOB, &[("op", "hide")]).await),
        "invalid CSRF tokens"
    );
}
