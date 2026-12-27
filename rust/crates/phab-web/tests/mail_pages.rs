//! The pages mail and menus link to: change details and comment
//! histories of revision transactions, subscribers of revisions, and the
//! viewer's flags with their edit and remove dialogs.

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
use serde_json::json;
use tower::ServiceExt;

const NOW: i64 = 1_700_000_000;
const DIGEST_KEY_HEX: &str = "00112233445566778899aabbccddeeff";

const ALICE: &str = "phsid=alice-token";
const BOB: &str = "phsid=bob-token";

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

async fn setup() -> Option<TestDatabase> {
    let test_db = TestDatabase::create(&[
        "user",
        "auth",
        "differential",
        "project",
        "policy",
        "spaces",
        "repository",
        "file",
        "harbormaster",
        "flag",
        "search",
        "application",
    ])
    .await?;
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_user`.user (phid, userName, realName, dateCreated, dateModified, \
               conduitCertificate, isSystemAgent, isDisabled, isAdmin, isEmailVerified, isApproved, \
               accountSecret, isEnrolledInMultiFactor, isMailingList) VALUES \
             ('PHID-USER-alice', 'alice', 'Alice', 1, 1, 'c', 0, 0, 0, 1, 1, 's', 0, 0), \
             ('PHID-USER-bob', 'bob', 'Bob', 1, 1, 'c', 0, 0, 0, 1, 1, 's', 0, 0); \
             INSERT INTO `{{ns}}_auth`.auth_hmackey (keyName, keyValue, dateCreated, dateModified) \
             VALUES ('session.digest', '{DIGEST_KEY_HEX}', 1, 1), ('csrf', '6b3379', 1, 1); \
             INSERT INTO `{{ns}}_user`.phabricator_session \
               (userPHID, type, sessionKey, sessionStart, sessionExpires, phid, isPartial) VALUES \
             ('PHID-USER-alice', 'web', '{alice}', 1, {expires}, 'PHID-SSSN-1', 0), \
             ('PHID-USER-bob', 'web', '{bob}', 1, {expires}, 'PHID-SSSN-2', 0); \
             INSERT INTO `{{ns}}_differential`.differential_revision (id, title, phid, status, \
               summary, testPlan, authorPHID, dateCreated, dateModified, attached, mailKey, \
               viewPolicy, editPolicy, properties, activeDiffPHID) VALUES \
             (1, 'Open', 'PHID-DREV-1', 'needs-review', '', '', 'PHID-USER-alice', 1, 1, '{{}}', \
               'k', 'users', 'users', '{{}}', 'PHID-DIFF-1'), \
             (2, 'Hidden', 'PHID-DREV-2', 'needs-review', '', '', 'PHID-USER-alice', 1, 1, \
               '{{}}', 'k', 'PHID-USER-alice', 'users', '{{}}', 'PHID-DIFF-2'); \
             INSERT INTO `{{ns}}_differential`.differential_transaction (id, phid, authorPHID, \
               objectPHID, viewPolicy, editPolicy, commentPHID, commentVersion, \
               transactionType, oldValue, newValue, contentSource, metadata, dateCreated, \
               dateModified) VALUES \
             (1, 'PHID-XACT-DREV-sum', 'PHID-USER-alice', 'PHID-DREV-1', 'users', 'users', NULL, \
               0, 'differential.revision.summary', '\"Old <summary>\"', '\"New summary\"', \
               '{{}}', '{{}}', 10, 10), \
             (2, 'PHID-XACT-DREV-com', 'PHID-USER-alice', 'PHID-DREV-1', 'users', 'users', \
               'PHID-XCMT-2', 2, 'core:comment', 'null', 'null', '{{}}', '{{}}', 20, 30), \
             (3, 'PHID-XACT-DREV-hid', 'PHID-USER-alice', 'PHID-DREV-2', 'users', 'users', NULL, \
               0, 'differential.revision.summary', '\"a\"', '\"b\"', '{{}}', '{{}}', 10, 10); \
             INSERT INTO `{{ns}}_differential`.differential_transaction_comment (phid, \
               transactionPHID, authorPHID, viewPolicy, editPolicy, commentVersion, content, \
               contentSource, isDeleted, dateCreated, dateModified, isNewFile, lineNumber, \
               lineLength, hasReplies, attributes) VALUES \
             ('PHID-XCMT-1', 'PHID-XACT-DREV-com', 'PHID-USER-alice', 'users', 'users', 1, \
               'First **draft**', '{{}}', 0, 20, 20, 0, 0, 0, 0, '{{}}'), \
             ('PHID-XCMT-2', 'PHID-XACT-DREV-com', 'PHID-USER-alice', 'users', 'users', 2, \
               'Second take', '{{}}', 0, 30, 30, 0, 0, 0, 0, '{{}}'); \
             INSERT INTO `{{ns}}_differential`.edge (src, type, dst, dateCreated, seq) VALUES \
             ('PHID-DREV-1', 21, 'PHID-USER-bob', 1, 0), ('PHID-DREV-1', 21, 'PHID-USER-alice', 2, 0); \
             INSERT INTO `{{ns}}_flag`.flag (ownerPHID, type, objectPHID, reasonPHID, color, \
               note, dateCreated, dateModified) VALUES \
             ('PHID-USER-alice', 'DREV', 'PHID-DREV-1', 'PHID-USER-alice', 3, 'Look again', 5, 5), \
             ('PHID-USER-bob', 'DREV', 'PHID-DREV-1', 'PHID-USER-bob', 0, 'Bob''s', 5, 5); \
             INSERT INTO `{{ns}}_differential`.differential_transaction (id, phid, authorPHID, \
               objectPHID, viewPolicy, editPolicy, commentPHID, commentVersion, \
               transactionType, oldValue, newValue, contentSource, metadata, dateCreated, \
               dateModified) VALUES \
             (4, 'PHID-XACT-DREV-pol', 'PHID-USER-alice', 'PHID-DREV-1', 'users', 'users', NULL, \
               0, 'core:view-policy', '\"users\"', '\"PHID-PLCY-custom\"', '{{}}', '{{}}', 40, \
               40), \
             (5, 'PHID-XACT-DREV-odd', 'PHID-USER-alice', 'PHID-DREV-1', 'users', 'users', NULL, \
               0, 'core:edit-policy', '\"PHID-PLCY-custom\"', '\"PHID-PLCY-odd\"', '{{}}', \
               '{{}}', 50, 50); \
             INSERT INTO `{{ns}}_policy`.policy (phid, rules, defaultAction, dateCreated, \
               dateModified) VALUES \
             ('PHID-PLCY-custom', '[{{\"action\":\"allow\",\"rule\":\"PhabricatorProjectsPolicyRule\",\
               \"value\":[\"PHID-PROJ-team\"]}},{{\"action\":\"deny\",\"rule\":\
               \"PhabricatorUsersPolicyRule\",\"value\":[\"PHID-USER-bob\",\"PHID-USER-alice\"]}},\
               {{\"action\":\"allow\",\"rule\":\"PhabricatorDifferentialReviewersPolicyRule\",\
               \"value\":null}}]', 'deny', 1, 1), \
             ('PHID-PLCY-odd', '[{{\"action\":\"allow\",\"rule\":\"NoSuchPolicyRule\",\
               \"value\":null}}]', 'allow', 1, 1); \
             INSERT INTO `{{ns}}_project`.project (name, phid, authorPHID, dateCreated, \
               dateModified, status, viewPolicy, editPolicy, joinPolicy, icon, color, mailKey, \
               hasWorkboard, hasMilestones, hasSubprojects, projectPath, projectDepth, \
               projectPathKey, properties, subtype, primarySlug) VALUES \
             ('Team', 'PHID-PROJ-team', 'x', 1, 1, '0', 'users', 'users', 'users', 'fa-x', \
               'blue', 'k', 0, 0, 0, 'a', 0, 'k001', '{{}}', 'default', 'team'); \
             INSERT INTO `{{ns}}_application`.application_applicationtransaction (phid, \
               authorPHID, objectPHID, viewPolicy, editPolicy, commentPHID, commentVersion, \
               transactionType, oldValue, newValue, contentSource, metadata, dateCreated, \
               dateModified) VALUES \
             ('PHID-XACT-APPS-pol', 'PHID-USER-alice', \
               'PHID-APPS-PhabricatorDifferentialApplication', 'public', 'admin', NULL, 0, \
               'application.policy', '\"users\"', '\"PHID-PLCY-custom\"', '{{}}', \
               '{{\"capability.name\":\"differential.default.view\"}}', 1, 1)",
            alice = session_key("alice-token"),
            bob = session_key("bob-token"),
            expires = NOW + 29 * 86_400,
        ))
        .await;
    Some(test_db)
}

async fn get(test_db: &TestDatabase, path: &str, cookie: &str) -> Response {
    get_with(test_db, path, cookie, &[]).await
}

/// [`get()`] with extra headers.
async fn get_with(
    test_db: &TestDatabase,
    path: &str,
    cookie: &str,
    headers: &[(&str, &str)],
) -> Response {
    let mut config = Config::default();
    if let serde_json::Value::Object(map) = json!({"phabricator.base-uri": "http://phab.test/"}) {
        config.push_layer("test", map);
    }
    let state = Arc::new(State {
        database: test_db.database().clone(),
        remarkup: phab_web::remarkup::new_engine(&config),
        config,
    });
    phab_web::router::<State>()
        .layer(axum::middleware::map_request(modern_style))
        .with_state(state)
        .oneshot(
            headers
                .iter()
                .fold(
                    Request::get(path).header(header::COOKIE, cookie),
                    |request, (name, value)| request.header(*name, *value),
                )
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
}

async fn page(test_db: &TestDatabase, path: &str, cookie: &str) -> String {
    let response = get(test_db, path, cookie).await;
    let status = response.status();
    let reason = response
        .headers()
        .get(FALLBACK_HEADER)
        .map(|value| value.to_str().unwrap().to_owned());
    let bytes = body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    assert_eq!(status, StatusCode::OK, "{path}: {reason:?} {text}");
    text
}

async fn fallback(test_db: &TestDatabase, path: &str, cookie: &str) -> String {
    let response = get(test_db, path, cookie).await;
    assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST, "{path}");
    response.headers()[FALLBACK_HEADER]
        .to_str()
        .unwrap()
        .to_owned()
}

#[tokio::test]
async fn pages_linked_from_mail() {
    let Some(test_db) = setup().await else {
        return;
    };

    let detail = page(&test_db, "/transactions/detail/PHID-XACT-DREV-sum/", BOB).await;
    assert!(detail.contains("<a href=\"/D1\">D1: Open</a>"), "{detail}");
    assert!(detail.contains("Old &#60;summary&#62;</pre>"), "{detail}");
    assert!(detail.contains("New summary</pre>"), "{detail}");
    assert_eq!(
        fallback(
            &test_db,
            "/transactions/detail/PHID-XACT-DREV-sum/?__wflow__=1",
            BOB
        )
        .await,
        "workflow requests without Ajax"
    );
    assert_eq!(
        fallback(&test_db, "/transactions/detail/PHID-XACT-DREV-com/", BOB).await,
        "change details not ported"
    );
    assert_eq!(
        fallback(&test_db, "/transactions/detail/PHID-XACT-TASK-1/", BOB).await,
        "a transaction of an object not ported"
    );
    // Only Alice sees D2: the policy exception.
    assert_eq!(
        get(&test_db, "/transactions/detail/PHID-XACT-DREV-hid/", BOB)
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    page(&test_db, "/transactions/detail/PHID-XACT-DREV-hid/", ALICE).await;

    let history = page(&test_db, "/transactions/history/PHID-XACT-DREV-com/", BOB).await;
    let first = history.find("<strong>draft</strong>").expect("version 1");
    let second = history.find("Second take").expect("version 2");
    assert!(first < second, "{history}");
    assert!(history.contains("Version 2"), "{history}");
    assert_eq!(
        get(&test_db, "/transactions/history/PHID-XACT-DREV-sum/", BOB)
            .await
            .status(),
        StatusCode::NOT_FOUND
    );

    // The current version of the comment, raw and quoted.
    let raw = page(&test_db, "/transactions/raw/PHID-XACT-DREV-com/", BOB).await;
    assert!(raw.contains(">Second take</textarea>"), "{raw}");
    assert!(!raw.contains("draft"), "{raw}");
    let quote = page(
        &test_db,
        "/transactions/quote/PHID-XACT-DREV-com/?ref=D1",
        BOB,
    )
    .await;
    assert_eq!(
        quote,
        "for (;;);{\"error\":null,\"payload\":{\"quoteText\":\"\\u003e\\u003e! In D1, @alice \
         wrote:\\n\\u003e Second take\"}}"
    );
    // The forms editing and removing it, whose posts PHP answers.
    let edit = page(&test_db, "/transactions/edit/PHID-XACT-DREV-com/", BOB).await;
    assert!(
        edit.contains(
            "<textarea name=\"text\" rows=\"12\" aria-label=\"Comment\">Second take</textarea>"
        ),
        "{edit}"
    );
    assert!(
        edit.contains("action=\"/transactions/edit/PHID-XACT-DREV-com/\""),
        "{edit}"
    );
    assert!(edit.contains("<a href=\"/D1\">Cancel</a>"), "{edit}");
    assert!(!edit.contains("signed with MFA"), "{edit}");
    let remove = page(&test_db, "/transactions/remove/PHID-XACT-DREV-com/", BOB).await;
    assert!(remove.contains("Really remove this comment?"), "{remove}");
    assert!(remove.contains("Remove Comment</button>"), "{remove}");
    for path in [
        "/transactions/edit/PHID-XACT-DREV-sum/",
        "/transactions/remove/PHID-XACT-DREV-sum/",
        "/transactions/raw/PHID-XACT-DREV-sum/",
        "/transactions/quote/PHID-XACT-DREV-sum/",
    ] {
        assert_eq!(
            get(&test_db, path, BOB).await.status(),
            StatusCode::NOT_FOUND,
            "{path}"
        );
    }
    // The policy exception of a revision Bob can't see.
    for path in ["/transactions/raw/PHID-XACT-DREV-hid/"] {
        assert_eq!(
            get(&test_db, path, BOB).await.status(),
            StatusCode::FORBIDDEN,
            "{path}"
        );
    }
    assert_eq!(
        fallback(
            &test_db,
            "/transactions/raw/PHID-XACT-DREV-hid/?__ajax__=1&__metablock__=1",
            BOB
        )
        .await,
        "workflow requests PHP answers with an error"
    );
    assert_eq!(
        fallback(&test_db, "/transactions/raw/PHID-XACT-TASK-1/", BOB).await,
        "a transaction of an object not ported"
    );

    // The rules of the custom policy a policy transaction set.
    let rules = page(&test_db, "/transactions/new/PHID-XACT-DREV-pol/", BOB).await;
    for expected in [
        "These rules are processed in order:",
        "fa-check-circle green\" aria-hidden=\"true\"></span> Allow members of any project \
         <span><a href=\"/tag/team/\">Team</a></span>",
        "fa-minus-circle red\" aria-hidden=\"true\"></span> Deny users <span><a \
         href=\"/p/bob/\">bob</a>, <a href=\"/p/alice/\">alice</a></span>",
        "</span> Allow reviewers</div>",
        "If no rules match, <b>deny</b> all other users.",
        "<a href=\"/D1\"",
    ] {
        assert!(rules.contains(expected), "{expected}: {rules}");
    }
    let application = page(&test_db, "/transactions/new/PHID-XACT-APPS-pol/", BOB).await;
    assert!(
        application.contains("Allow members of any project"),
        "{application}"
    );
    assert!(
        application.contains("<a href=\"/differential/\""),
        "{application}"
    );
    for path in [
        // Global policies have no rules.
        "/transactions/old/PHID-XACT-DREV-pol/",
        "/transactions/old/PHID-XACT-APPS-pol/",
        // Not a policy transaction.
        "/transactions/new/PHID-XACT-DREV-sum/",
        "/transactions/new/PHID-XACT-APPS-none/",
    ] {
        assert_eq!(
            get(&test_db, path, BOB).await.status(),
            StatusCode::NOT_FOUND,
            "{path}"
        );
    }
    // The policy exception of a revision Bob can't see.
    assert_eq!(
        get(&test_db, "/transactions/new/PHID-XACT-DREV-hid/", BOB)
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    page(&test_db, "/transactions/old/PHID-XACT-DREV-odd/", BOB).await;
    assert_eq!(
        fallback(&test_db, "/transactions/new/PHID-XACT-DREV-odd/", BOB).await,
        "an unusual custom policy"
    );
    // The dialog PHP's timelines open (a workflow request).
    let response = get(
        &test_db,
        "/transactions/raw/PHID-XACT-DREV-com/?__ajax__=1&__metablock__=1",
        BOB,
    )
    .await;
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let body = String::from_utf8(body.to_vec()).unwrap();
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.starts_with("for (;;);{\"error\":null,\"payload\":{\"dialog\":"),
        "{body}"
    );
    assert!(body.contains("aphront-dialog-view-standalone"), "{body}");
    assert_eq!(
        fallback(&test_db, "/transactions/new/PHID-XACT-PROJ-1/", BOB).await,
        "a transaction of an object not ported"
    );

    let subscribers = page(&test_db, "/subscriptions/list/PHID-DREV-1/", BOB).await;
    let bob = subscribers
        .find("<a href=\"/p/bob/\">bob (Bob)</a>")
        .expect("bob");
    let alice = subscribers
        .find("<a href=\"/p/alice/\">alice (Alice)</a>")
        .expect("alice");
    // The newest subscriber first.
    assert!(alice < bob, "{subscribers}");
    assert_eq!(
        fallback(&test_db, "/subscriptions/list/PHID-TASK-1/", BOB).await,
        "subscribers of an object not ported"
    );

    test_db
        .execute(
            "INSERT INTO `{ns}_differential`.differential_transaction (id, phid, authorPHID, \
               objectPHID, viewPolicy, editPolicy, commentPHID, commentVersion, \
               transactionType, oldValue, newValue, contentSource, metadata, dateCreated, \
               dateModified) VALUES \
             (6, 'PHID-XACT-DREV-sub', 'PHID-USER-alice', 'PHID-DREV-1', 'users', 'users', \
               NULL, 0, 'core:subscribers', '[\"PHID-USER-bob\"]', \
               '[\"PHID-USER-alice\",\"PHID-PROJ-team\"]', '{}', '{}', 60, 60)",
        )
        .await;
    let added = page(
        &test_db,
        "/subscriptions/transaction/add/PHID-XACT-DREV-sub/",
        BOB,
    )
    .await;
    assert!(
        added.contains("<h1>All 2 subscribers added by <a href=\"/p/alice/\">alice</a></h1>"),
        "{added}"
    );
    assert!(added.contains("<a href=\"/tag/team/\">Team</a>"), "{added}");
    let removed = page(
        &test_db,
        "/subscriptions/transaction/rem/PHID-XACT-DREV-sub/",
        BOB,
    )
    .await;
    assert!(
        removed.contains("All 1 subscribers removed by"),
        "{removed}"
    );
    // Subscribers under `getFullName()`.
    assert!(
        removed.contains("<a href=\"/p/bob/\">bob (Bob)</a>"),
        "{removed}"
    );
    let response = get(
        &test_db,
        "/subscriptions/transaction/other/PHID-XACT-DREV-sub/",
        BOB,
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        fallback(
            &test_db,
            "/subscriptions/transaction/add/PHID-XACT-DREV-sub/?__ajax__=1",
            BOB
        )
        .await,
        "the subscribers dialog"
    );

    let flags = page(&test_db, "/flag/", ALICE).await;
    assert!(flags.contains("<a href=\"/D1\">D1: Open</a>"), "{flags}");
    assert!(flags.contains("Look again"), "{flags}");
    assert!(flags.contains("flag-green"), "{flags}");
    assert!(!flags.contains("Bob"), "{flags}");
    assert_eq!(
        fallback(&test_db, "/flag/query/abc/", ALICE).await,
        "a saved flag query"
    );
    test_db.drop_databases().await;
}

#[tokio::test]
async fn edit_engine_forms() {
    let Some(test_db) = setup().await else {
        return;
    };
    test_db
        .execute(
            "INSERT INTO `{ns}_search`.search_editengineconfiguration (id, phid, engineKey, \
               builtinKey, name, viewPolicy, properties, isDisabled, isDefault, dateCreated, \
               dateModified, isEdit, createOrder, editOrder, subtype) VALUES \
             (1, 'PHID-FORM-1', 'differential.revision', 'default', 'Create Revision', \
               'users', '{}', 0, 1, 1, 1, 0, 0, 0, 'default'), \
             (2, 'PHID-FORM-2', 'differential.revision', NULL, 'Edit Form', 'users', '{}', 0, \
               0, 1, 1, 1, 0, 0, 'default'), \
             (3, 'PHID-FORM-3', 'differential.revision', NULL, 'Secret', 'PHID-USER-alice', \
               '{}', 1, 0, 1, 1, 0, 0, 0, 'default'), \
             (4, 'PHID-FORM-4', 'projects.project', NULL, '', 'users', '{}', 0, 0, 1, 1, 0, \
               0, 0, 'milestone')",
        )
        .await;
    let engines = page(&test_db, "/transactions/editengine/", BOB).await;
    let revision = engines.find("Configure Revision Forms").expect("revisions");
    let projects = engines.find("Configure Project Forms").expect("projects");
    assert!(revision < projects, "{engines}");
    assert!(
        engines.contains("href=\"/transactions/editengine/files.file/\""),
        "{engines}"
    );
    page(&test_db, "/transactions/editengine/query/all/", BOB).await;

    let forms = page(
        &test_db,
        "/transactions/editengine/differential.revision/",
        BOB,
    )
    .await;
    let second = forms.find("Form 2: Edit Form").expect("form 2");
    let first = forms.find("Form 1: Create Revision").expect("form 1");
    assert!(second < first, "{forms}");
    // Bob can't see Alice's form, and the builtin form was saved.
    assert!(!forms.contains("Secret"), "{forms}");
    assert!(!forms.contains("Builtin"), "{forms}");
    assert!(
        forms.contains("href=\"/transactions/editengine/differential.revision/view/2/\""),
        "{forms}"
    );
    let alice = page(
        &test_db,
        "/transactions/editengine/differential.revision/query/all/",
        ALICE,
    )
    .await;
    assert!(alice.contains("Form 3: Secret"), "{alice}");
    let create = page(
        &test_db,
        "/transactions/editengine/differential.revision/query/create/",
        BOB,
    )
    .await;
    assert!(
        create.contains("Form 1:") && !create.contains("Form 2:"),
        "{create}"
    );
    let files = page(&test_db, "/transactions/editengine/files.file/", BOB).await;
    assert!(files.contains("Create File"), "{files}");
    assert!(files.contains("Builtin"), "{files}");
    assert!(
        files.contains("href=\"/transactions/editengine/files.file/view/default/\""),
        "{files}"
    );
    assert_eq!(
        fallback(&test_db, "/transactions/editengine/projects.project/", BOB).await,
        "a form with a subtype"
    );
    assert_eq!(
        fallback(&test_db, "/transactions/editengine/maniphest.task/", BOB).await,
        "an edit engine not ported"
    );
    fallback(
        &test_db,
        "/transactions/editengine/differential.revision/query/abc/",
        BOB,
    )
    .await;
    fallback(&test_db, "/transactions/editengine/?order=newest", BOB).await;
    test_db.drop_databases().await;
}

/// Posts a form as alice, with `__form__` and a valid CSRF token.
async fn post(test_db: &TestDatabase, path: &str, pairs: &[(&str, &str)]) -> Response {
    let Outcome::Done(key) = csrf::load_key(test_db.database()).await.unwrap() else {
        panic!("no CSRF key");
    };
    let secret = CsrfSecret::for_session(
        &Phid::new("PHID-USER-alice"),
        &"a".repeat(64),
        &session_key("alice-token"),
    );
    let token = csrf::new_token(&secret, &key, NOW).unwrap();
    let mut all = vec![("__form__", "1"), ("__csrf__", token.as_str())];
    all.extend_from_slice(pairs);
    let mut config = Config::default();
    if let serde_json::Value::Object(map) = json!({"phabricator.base-uri": "http://phab.test/"}) {
        config.push_layer("test", map);
    }
    let state = Arc::new(State {
        database: test_db.database().clone(),
        remarkup: phab_web::remarkup::new_engine(&config),
        config,
    });
    let body = form_urlencoded::Serializer::new(String::new())
        .extend_pairs(&all)
        .finish();
    phab_web::router::<State>()
        .layer(axum::middleware::map_request(modern_style))
        .with_state(state)
        .oneshot(
            Request::post(path)
                .header(header::COOKIE, ALICE)
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap()
}

async fn body_text(response: Response) -> String {
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

async fn flags(test_db: &TestDatabase) -> Vec<(String, String, i64, String)> {
    let sql = format!(
        "SELECT CAST(ownerPHID AS CHAR), CAST(objectPHID AS CHAR), CAST(color AS SIGNED), \
         CAST(note AS CHAR) FROM {} ORDER BY id",
        test_db.database().table("flag", "flag")
    );
    phab_db::sqlx::query_as(&sql)
        .fetch_all(test_db.database().pool())
        .await
        .unwrap()
}

#[tokio::test]
async fn flags_are_edited_and_removed() {
    let Some(test_db) = setup().await else {
        return;
    };
    // A secret which fills its `binary(64)` column, for the CSRF tokens.
    test_db
        .execute(&format!(
            "UPDATE `{{ns}}_user`.user SET accountSecret = '{}'",
            "a".repeat(64)
        ))
        .await;
    let view = page(&test_db, "/flag/view/all/", ALICE).await;
    assert!(view.contains("Look again"), "{view}");

    let dialog = page(&test_db, "/flag/edit/PHID-DREV-1/", ALICE).await;
    assert!(
        dialog.contains("<h1 id=\"dialog-title\">Flag Differential Revision</h1>"),
        "{dialog}"
    );
    assert!(dialog.contains("value=\"3\" checked"), "{dialog}");
    assert!(dialog.contains(">Look again</textarea>"), "{dialog}");
    assert!(
        dialog.contains("<button type=\"submit\">Save</button>"),
        "{dialog}"
    );
    let dialog = page(&test_db, "/flag/edit/PHID-USER-bob/", ALICE).await;
    assert!(
        dialog.contains("You can flag this User if you want"),
        "{dialog}"
    );
    assert!(dialog.contains("Create Flag"), "{dialog}");
    let response = get(&test_db, "/flag/edit/PHID-DREV-2/", BOB).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        fallback(&test_db, "/flag/edit/PHID-TASK-1/", ALICE).await,
        "flags of objects whose handles aren't ported"
    );

    let response = post(
        &test_db,
        "/flag/edit/PHID-DREV-1/",
        &[("__dialog__", "1"), ("color", "6"), ("note", "Later")],
    )
    .await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        response.headers()[header::LOCATION],
        "http://phab.test/flag/"
    );
    let response = post(
        &test_db,
        "/flag/edit/PHID-USER-bob/",
        &[("__dialog__", "1"), ("color", "0"), ("note", "")],
    )
    .await;
    assert_eq!(response.status(), StatusCode::FOUND);
    let response = post(
        &test_db,
        "/flag/edit/PHID-USER-bob/",
        // Without a color: PHP's `getInt()` default, which Rust leaves to it.
        &[("__dialog__", "1"), ("note", "")],
    )
    .await;
    assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST);
    assert_eq!(
        flags(&test_db).await,
        [
            (
                "PHID-USER-alice".to_owned(),
                "PHID-DREV-1".to_owned(),
                6,
                "Later".to_owned()
            ),
            (
                "PHID-USER-bob".to_owned(),
                "PHID-DREV-1".to_owned(),
                0,
                "Bob's".to_owned()
            ),
            (
                "PHID-USER-alice".to_owned(),
                "PHID-USER-bob".to_owned(),
                0,
                String::new()
            ),
        ]
    );

    let dialog = page(&test_db, "/flag/delete/1/", ALICE).await;
    assert!(dialog.contains("Remove Flag"), "{dialog}");
    // Other users' flags: PHP's 400.
    let response = get(&test_db, "/flag/delete/2/", ALICE).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let response = get(&test_db, "/flag/delete/99/", ALICE).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    // A link carrying a token deletes in PHP (its write guard reads the
    // field or the `X-Phabricator-Csrf` header): PHP's, never the dialog.
    for headers in [
        &[("X-Phabricator-Csrf", "B@any")][..],
        &[
            ("X-Phabricator-Csrf", "B@any"),
            ("X-Phabricator-Via", "/D1"),
        ][..],
    ] {
        let response = get_with(&test_db, "/flag/delete/1/", ALICE, headers).await;
        assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST);
    }
    let response = get(&test_db, "/flag/delete/1/?__csrf__=B@any", ALICE).await;
    assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST);
    // The curtain's workflows: the dialog, standalone, and the deletion
    // its link posts, answered as Ajax.
    let workflow = [("__ajax__", "true"), ("__wflow__", "true")];
    let response = post(
        &test_db,
        "/flag/edit/PHID-USER-bob/",
        &[workflow[0], workflow[1], ("__metablock__", "2")],
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let answer = body_text(response).await;
    assert!(answer.starts_with("for (;;);{\"error\":null,\"payload\":{\"dialog\":"));
    assert!(
        answer.contains("aphront-dialog-view-standalone"),
        "{answer}"
    );
    assert!(answer.contains("data-meta=\\\"2_0\\\""), "{answer}");
    let response = post(
        &test_db,
        "/flag/edit/PHID-USER-bob/",
        &[("__quicksand__", "true"), workflow[0], workflow[1]],
    )
    .await;
    // Quicksand's dialog: PHP's Ajax answer too.
    assert_eq!(response.status(), StatusCode::OK);
    let response = post(&test_db, "/flag/delete/2/", &workflow).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let response = post(&test_db, "/flag/delete/1/", &workflow).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        body_text(response).await,
        "for (;;);{\"error\":null,\"payload\":{\"redirect\":null,\"close\":null}}"
    );
    assert_eq!(flags(&test_db).await.len(), 2);
    let response = post(&test_db, "/flag/delete/3/", &[]).await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        response.headers()[header::LOCATION],
        "http://phab.test/flag/"
    );
    assert_eq!(flags(&test_db).await.len(), 1);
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
