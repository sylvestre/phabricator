//! The editor's closing, inline states, buildable statuses and custom
//! fields against a test database.

use phab_conduit::{Context, Envelope, HttpRequest, Mode, Registry, Response, call};
use phab_core::Config;
use phab_db::testing::TestDatabase;
use serde_json::{Value, json};

/// Alice's token.
const ALICE: &str = "api-aaaaaaaaaaaaaaaaaaaaaaaaaaaa";
/// Bob's token.
const BOB: &str = "api-bbbbbbbbbbbbbbbbbbbbbbbbbbbb";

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
    "file",
    "draft",
];

async fn invoke(context: &Context, method: &str, token: &str, params: Value) -> Response {
    let mut registry = Registry::default();
    phab_app_differential::register(&mut registry);
    let mut params = params;
    params["__conduit__"] = json!({"token": token});
    let body: String = form_urlencoded::Serializer::new(String::new())
        .append_pair("params", &params.to_string())
        .finish();
    let http = HttpRequest {
        body,
        ..HttpRequest::default()
    };
    call::dispatch(
        context,
        &registry,
        method,
        &http,
        Mode::Serve,
        1_700_000_000,
    )
    .await
    .response
}

async fn edit(context: &Context, token: &str, params: Value) -> Response {
    invoke(context, "differential.revision.edit", token, params).await
}

/// Alice, Bob (an administrator) and the Harbormaster application; D1,
/// Alice's, accepted by Bob on diff 1, with an inline comment of Bob's
/// marked done in a draft; D2, Alice's, needing review, on diff 2.
async fn setup() -> Option<(TestDatabase, Context)> {
    let test_db = TestDatabase::create(DATABASES).await?;
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_user`.user (phid, userName, realName, dateCreated, dateModified, \
               conduitCertificate, isSystemAgent, isDisabled, isAdmin, isEmailVerified, isApproved, \
               accountSecret, isEnrolledInMultiFactor, isMailingList) VALUES \
             ('PHID-USER-alice', 'alice', 'Alice', 1, 1, 'c', 0, 0, 0, 1, 1, 's', 0, 0), \
             ('PHID-USER-bob', 'bob', 'Bob', 1, 1, 'c', 0, 0, 1, 1, 1, 's', 0, 0); \
             INSERT INTO `{{ns}}_conduit`.conduit_token \
               (objectPHID, tokenType, token, expires, dateCreated, dateModified) VALUES \
             ('PHID-USER-alice', 'api', '{ALICE}', NULL, 1, 1), \
             ('PHID-USER-bob', 'api', '{BOB}', NULL, 1, 1); \
             INSERT INTO `{{ns}}_differential`.differential_revision (id, title, phid, status, \
               summary, testPlan, authorPHID, dateCreated, dateModified, attached, mailKey, \
               viewPolicy, editPolicy, repositoryPHID, properties, activeDiffPHID) VALUES \
             (1, 'Accepted', 'PHID-DREV-1', 'accepted', '', '', 'PHID-USER-alice', 1, 1, '{{}}', \
               'k', 'users', 'users', NULL, '{{\"lines.added\":3,\"lines.removed\":1}}', \
               'PHID-DIFF-1'), \
             (2, 'Open', 'PHID-DREV-2', 'needs-review', '', '', 'PHID-USER-alice', 1, 1, '{{}}', \
               'k', 'users', 'users', NULL, '[]', 'PHID-DIFF-2'); \
             INSERT INTO `{{ns}}_differential`.differential_diff (id, phid, revisionID, \
               authorPHID, repositoryPHID, sourceControlSystem, sourceControlPath, lintStatus, \
               unitStatus, lineCount, dateCreated, dateModified, viewPolicy) VALUES \
             (1, 'PHID-DIFF-1', 1, 'PHID-USER-alice', NULL, 'git', '/', 0, 0, 4, 1, 1, 'users'), \
             (2, 'PHID-DIFF-2', 2, 'PHID-USER-alice', NULL, 'git', '/', 0, 0, 4, 1, 1, 'users'), \
             (101, 'PHID-DIFF-new', NULL, 'PHID-USER-alice', 'PHID-REPO-git', 'git', '/', 0, \
               0, 2, 1, 1, 'users'); \
             INSERT INTO `{{ns}}_repository`.repository (id, phid, name, callsign, \
               versionControlSystem, details, dateCreated, dateModified, viewPolicy, editPolicy, \
               pushPolicy) VALUES \
             (1, 'PHID-REPO-git', 'Git', NULL, 'git', '{{}}', 1, 1, 'users', 'admin', 'admin'); \
             INSERT INTO `{{ns}}_differential`.differential_reviewer (revisionPHID, \
               reviewerPHID, reviewerStatus, lastActionDiffPHID, dateCreated, dateModified, \
               options) VALUES \
             ('PHID-DREV-1', 'PHID-USER-bob', 'accepted', 'PHID-DIFF-1', 1, 1, '{{}}'), \
             ('PHID-DREV-2', 'PHID-USER-bob', 'added', NULL, 1, 1, '{{}}'); \
             INSERT INTO `{{ns}}_differential`.differential_changeset (id, diffID, filename, \
               changeType, fileType, metadata, oldProperties, newProperties, addLines, delLines, \
               dateCreated, dateModified, phid) VALUES \
             (1, 1, 'README', 2, 1, '[]', '[]', '[]', 3, 1, 1, 1, 'PHID-DCNG-1'), \
             (2, 101, 'README', 2, 1, '[]', '[]', '[]', 1, 1, 1, 1, 'PHID-DCNG-2'); \
             INSERT INTO `{{ns}}_differential`.differential_transaction_comment (phid, \
               transactionPHID, authorPHID, viewPolicy, editPolicy, commentVersion, content, \
               contentSource, isDeleted, dateCreated, dateModified, revisionPHID, changesetID, \
               isNewFile, lineNumber, lineLength, fixedState, hasReplies, replyToCommentPHID, \
               attributes) VALUES \
             ('PHID-XCMT-bob', 'PHID-XACT-DREV-old', 'PHID-USER-bob', 'public', 'PHID-USER-bob', \
               1, 'Typo.', '{{}}', 0, 1, 1, 'PHID-DREV-1', 1, 1, 2, 0, 'draft', 0, NULL, '[]'), \
             ('PHID-XCMT-own', NULL, 'PHID-USER-alice', 'public', 'PHID-USER-alice', 1, \
               'Mine.', '{{}}', 0, 1, 1, 'PHID-DREV-1', 1, 1, 3, 0, 'undraft', 0, NULL, '[]'), \
             ('PHID-XCMT-void', NULL, 'PHID-USER-alice', 'public', 'PHID-USER-alice', 1, '', \
               '{{}}', 0, 1, 1, 'PHID-DREV-1', 1, 1, 4, 0, 'draft', 0, NULL, '[]')"
        ))
        .await;
    let mut config = Config::default();
    if let Value::Object(map) = json!({"phabricator.base-uri": "http://phab.test/"}) {
        config.push_layer("test", map);
    }
    let context = Context {
        database: test_db.database().clone(),
        config,
        hostname: "web1".to_owned(),
    };
    Some((test_db, context))
}

async fn rows(test_db: &TestDatabase, sql: &str) -> Vec<Vec<Option<String>>> {
    let sql = sql.replace("{ns}", test_db.database().namespace());
    phab_db::sqlx::query(&sql)
        .fetch_all(test_db.database().pool())
        .await
        .unwrap_or_else(|error| panic!("{sql}: {error}"))
        .iter()
        .map(|row| {
            use phab_db::sqlx::{Column, Row};
            row.columns()
                .iter()
                .map(|column| phab_db::rows::opt_text(row, column.name()).expect("text"))
                .collect()
        })
        .collect()
}

fn answered(response: Response) -> Value {
    match response {
        Response::Envelope(Envelope {
            result,
            error_code: None,
            ..
        }) => result,
        other => panic!("expected an answer, got {other:?}"),
    }
}

/// The transaction types of the revision, in their order, with their old
/// and new values and their metadata without the group.
async fn transactions(test_db: &TestDatabase, revision: &str) -> Vec<Vec<Option<String>>> {
    let mut found = rows(
        test_db,
        &format!(
            "SELECT transactionType, oldValue, newValue, metadata, authorPHID, editPolicy, \
             contentSource FROM `{{ns}}_differential`.differential_transaction WHERE objectPHID \
             = '{revision}' ORDER BY id"
        ),
    )
    .await;
    for row in &mut found {
        if let Some(metadata) = &mut row[3] {
            let mut value: Value = serde_json::from_str(metadata).expect("JSON");
            if let Value::Object(map) = &mut value {
                map.remove("core.groupID");
            }
            *metadata = value.to_string();
        }
    }
    found
}

/// A non-null column's value.
#[allow(clippy::unnecessary_wraps)]
fn text(value: &str) -> Option<String> {
    Some(value.to_owned())
}

#[tokio::test]
async fn closes_like_php() {
    let Some((test_db, context)) = setup().await else {
        return;
    };
    let result = answered(
        edit(
            &context,
            ALICE,
            json!({"objectIdentifier": "D1", "transactions": [{"type": "close", "value": true}]}),
        )
        .await,
    );
    assert_eq!(result["transactions"].as_array().map(Vec::len), Some(1));
    let found = transactions(&test_db, "PHID-DREV-1").await;
    assert_eq!(
        found,
        [vec![
            text("differential.revision.close"),
            text("false"),
            text("true"),
            text("{}"),
            text("PHID-USER-alice"),
            text("PHID-USER-alice"),
            text(r#"{"source":"conduit","params":[]}"#),
        ]]
    );
    assert_eq!(
        rows(
            &test_db,
            "SELECT status, properties FROM `{ns}_differential`.differential_revision WHERE id = 1"
        )
        .await,
        [vec![
            text("published"),
            text(
                r#"{"lines.added":3,"lines.removed":1,"wasAcceptedBeforeClose":true,"draft.broadcast":true}"#
            ),
        ]]
    );
    // The inline comments marked done in a draft are left as they are.
    assert_eq!(
        rows(
            &test_db,
            "SELECT fixedState FROM `{ns}_differential`.differential_transaction_comment \
             ORDER BY id"
        )
        .await,
        [
            vec![text("draft")],
            vec![text("undraft")],
            vec![text("draft")]
        ]
    );
    // Closing it again, or closing a revision which isn't accepted, is
    // refused; someone else's is refused as not accepted first.
    let closed = "You can not close this revision because it has already been closed. Only \
                  open revisions can be closed.";
    let not_accepted = "You can not close this revision because it has not been accepted. \
                        Revisions must be accepted before they can be closed.";
    for (token, id, error) in [
        (ALICE, "D1", closed),
        (ALICE, "D2", not_accepted),
        (BOB, "D2", not_accepted),
    ] {
        let params =
            json!({"objectIdentifier": id, "transactions": [{"type": "close", "value": true}]});
        assert_eq!(
            edit(&context, token, params).await,
            Response::Envelope(phab_conduit::Envelope::error(
                "ERR-CONDUIT-CORE",
                format!("Validation errors:\n  - {error}")
            )),
            "{id}"
        );
    }
    test_db.drop_databases().await;
}

#[tokio::test]
async fn closes_with_request_review_and_closes_drafts_like_php() {
    // D1 is accepted, without a "draft.broadcast" property; the actions
    // apply in order, so "Request Review" after closing opens it again.
    for (order, draft, status, properties) in [
        (
            ["close", "request-review"],
            false,
            "needs-review",
            r#"{"lines.added":3,"lines.removed":1,"wasAcceptedBeforeClose":true,"draft.broadcast":true}"#,
        ),
        (
            ["request-review", "close"],
            false,
            "published",
            r#"{"lines.added":3,"lines.removed":1,"draft.broadcast":true,"wasAcceptedBeforeClose":false}"#,
        ),
        (
            ["close", "close"],
            true,
            "published",
            r#"{"lines.added":3,"lines.removed":1,"draft.broadcast":true,"wasAcceptedBeforeClose":true}"#,
        ),
    ] {
        let Some((test_db, context)) = setup().await else {
            return;
        };
        if draft {
            test_db
                .execute(
                    "UPDATE `{ns}_differential`.differential_revision SET properties = \
                     '{\"lines.added\":3,\"lines.removed\":1,\"draft.broadcast\":false}' \
                     WHERE id = 1",
                )
                .await;
        }
        let actions: Vec<_> = order
            .iter()
            .take(if draft { 1 } else { 2 })
            .map(|kind| json!({"type": kind, "value": true}))
            .collect();
        let params = json!({"objectIdentifier": "D1", "transactions": actions});
        answered(edit(&context, ALICE, params).await);
        assert_eq!(
            rows(
                &test_db,
                "SELECT status, properties FROM `{ns}_differential`.differential_revision \
                 WHERE id = 1"
            )
            .await,
            [vec![text(status), text(properties)]],
            "{order:?}"
        );
        // Closing a draft is its first broadcast.
        let task = rows(
            &test_db,
            "SELECT d.data FROM `{ns}_worker`.worker_activetask t \
             JOIN `{ns}_worker`.worker_taskdata d ON d.id = t.dataID \
             WHERE t.taskClass = 'PhabricatorApplicationTransactionPublishWorker'",
        )
        .await;
        let first = format!(r#""firstBroadcast":{draft}"#);
        assert!(
            task.iter()
                .flatten()
                .flatten()
                .any(|data| data.contains(&first)),
            "{task:?}"
        );
        test_db.drop_databases().await;
    }
}

#[tokio::test]
async fn closes_with_differential_close() {
    let Some((test_db, context)) = setup().await else {
        return;
    };
    let result = invoke(
        &context,
        "differential.close",
        ALICE,
        json!({"revisionID": 1}),
    )
    .await;
    assert_eq!(answered(result), Value::Null);
    assert_eq!(
        rows(
            &test_db,
            "SELECT status FROM `{ns}_differential`.differential_revision WHERE id = 1"
        )
        .await,
        [vec![text("published")]]
    );
    test_db.drop_databases().await;
}

#[tokio::test]
async fn publishes_inline_states_with_a_comment() {
    let Some((test_db, context)) = setup().await else {
        return;
    };
    let params = json!({"objectIdentifier": "D1", "transactions": [
        {"type": "comment", "value": "Fixed."},
        {"type": "title", "value": "Accepted, fixed"},
    ]});
    let result = answered(edit(&context, ALICE, params).await);
    let found = transactions(&test_db, "PHID-DREV-1").await;
    let kinds: Vec<_> = found.iter().map(|row| row[0].clone()).collect();
    // The state follows the comment, which goes last.
    assert_eq!(
        kinds,
        [
            text("core:inlinestate"),
            text("differential.revision.title"),
            text("core:comment"),
        ]
    );
    assert_eq!(result["transactions"].as_array().map(Vec::len), Some(3));
    // Alice's void draft isn't publishable; her other draft and Bob's
    // published comment are, sorted by PHID (`removeUnchangedInlineStates()`).
    assert_eq!(
        found[0][1..4],
        [
            text(r#"{"PHID-XCMT-bob":"draft","PHID-XCMT-own":"undraft"}"#),
            text(r#"{"PHID-XCMT-bob":"done","PHID-XCMT-own":"undone"}"#),
            text(
                r#"{"inline.details":{"PHID-XCMT-bob":{"authorPHID":"PHID-USER-bob"},"PHID-XCMT-own":{"authorPHID":"PHID-USER-alice"}}}"#
            ),
        ]
    );
    assert_eq!(
        rows(
            &test_db,
            "SELECT fixedState FROM `{ns}_differential`.differential_transaction_comment \
             WHERE changesetID IS NOT NULL ORDER BY id"
        )
        .await,
        [
            vec![text("done")],
            vec![text("undone")],
            vec![text("draft")]
        ]
    );
    test_db.drop_databases().await;
}

#[tokio::test]
async fn leaves_inline_states_alone_without_a_trigger() {
    let Some((test_db, context)) = setup().await else {
        return;
    };
    // Bob isn't the author: only his own drafts would count, and he has
    // none; a title edit expands no inline state anyway.
    let params = json!({"objectIdentifier": "D1", "transactions": [
        {"type": "comment", "value": "Thanks."},
    ]});
    answered(edit(&context, BOB, params).await);
    let params = json!({"objectIdentifier": "D1", "transactions": [
        {"type": "title", "value": "Retitled"},
    ]});
    answered(edit(&context, ALICE, params).await);
    let kinds: Vec<_> = transactions(&test_db, "PHID-DREV-1")
        .await
        .into_iter()
        .map(|row| row[0].clone())
        .collect();
    assert!(!kinds.contains(&text("core:inlinestate")), "{kinds:?}");
    test_db.drop_databases().await;
}

/// Published inline comments of Bob's, never marked: `r1` to `r3` on D2,
/// `r4` on D1, and `r5` on D1 marked done in Alice's draft.
async fn add_published_inlines(test_db: &TestDatabase) {
    test_db
        .execute(
            "INSERT INTO `{ns}_differential`.differential_transaction_comment (phid, \
               transactionPHID, authorPHID, viewPolicy, editPolicy, commentVersion, content, \
               contentSource, isDeleted, dateCreated, dateModified, revisionPHID, changesetID, \
               isNewFile, lineNumber, lineLength, fixedState, hasReplies, replyToCommentPHID, \
               attributes) VALUES \
             ('PHID-XCMT-r1', 'PHID-XACT-DREV-r1', 'PHID-USER-bob', 'public', 'PHID-USER-bob', \
               1, 'One.', '{}', 0, 1, 1, 'PHID-DREV-2', 1, 1, 1, 0, NULL, 0, NULL, '[]'), \
             ('PHID-XCMT-r2', 'PHID-XACT-DREV-r2', 'PHID-USER-bob', 'public', 'PHID-USER-bob', \
               1, 'Two.', '{}', 0, 1, 1, 'PHID-DREV-2', 1, 1, 2, 0, NULL, 0, NULL, '[]'), \
             ('PHID-XCMT-r3', 'PHID-XACT-DREV-r3', 'PHID-USER-bob', 'public', 'PHID-USER-bob', \
               1, 'Three.', '{}', 0, 1, 1, 'PHID-DREV-2', 1, 1, 3, 0, NULL, 0, NULL, '[]'), \
             ('PHID-XCMT-r4', 'PHID-XACT-DREV-r4', 'PHID-USER-bob', 'public', 'PHID-USER-bob', \
               1, 'Four.', '{}', 0, 1, 1, 'PHID-DREV-1', 1, 1, 5, 0, NULL, 0, NULL, '[]'), \
             ('PHID-XCMT-r5', 'PHID-XACT-DREV-r5', 'PHID-USER-bob', 'public', 'PHID-USER-bob', \
               1, 'Five.', '{}', 0, 1, 1, 'PHID-DREV-1', 1, 1, 6, 0, 'draft', 0, NULL, '[]')",
        )
        .await;
}

fn inline_done(phid: &str, done: &Value) -> Value {
    json!({"type": "inline.done", "value": {"commentPHID": phid, "done": done}})
}

async fn fixed_state(test_db: &TestDatabase, phid: &str) -> Option<String> {
    let sql = format!(
        "SELECT fixedState FROM `{{ns}}_differential`.differential_transaction_comment WHERE \
         phid = '{phid}'"
    );
    rows(test_db, &sql).await.remove(0).remove(0)
}

/// The inline state transactions of a revision: old and new values, and
/// the metadata.
async fn inline_states(test_db: &TestDatabase, revision: &str) -> Vec<Vec<Option<String>>> {
    transactions(test_db, revision)
        .await
        .into_iter()
        .filter(|row| row[0] == text("core:inlinestate"))
        .map(|row| row[1..4].to_vec())
        .collect()
}

#[tokio::test]
async fn marks_inline_comments_done() {
    let Some((test_db, context)) = setup().await else {
        return;
    };
    add_published_inlines(&test_db).await;
    let mark = |done: Value| json!({"objectIdentifier": "D2", "transactions": [inline_done("PHID-XCMT-r1", &done)]});
    let result = answered(edit(&context, ALICE, mark(json!(true))).await);
    assert_eq!(result["transactions"].as_array().map(Vec::len), Some(1));
    assert_eq!(fixed_state(&test_db, "PHID-XCMT-r1").await, text("done"));
    assert_eq!(
        inline_states(&test_db, "PHID-DREV-2").await,
        [vec![
            text(r#"{"PHID-XCMT-r1":null}"#),
            text(r#"{"PHID-XCMT-r1":"done"}"#),
            text(
                r#"{"inline.explicit":true,"inline.details":{"PHID-XCMT-r1":{"authorPHID":"PHID-USER-bob"}}}"#
            ),
        ]]
    );
    // Form-encoded Conduit calls send booleans as strings.
    answered(edit(&context, ALICE, mark(json!("false"))).await);
    assert_eq!(fixed_state(&test_db, "PHID-XCMT-r1").await, text("undone"));
    // Unlike the web UI, users other than the author can mark them.
    answered(edit(&context, BOB, mark(json!(true))).await);
    assert_eq!(fixed_state(&test_db, "PHID-XCMT-r1").await, text("done"));
    assert_eq!(inline_states(&test_db, "PHID-DREV-2").await.len(), 3);
    test_db.drop_databases().await;
}

#[tokio::test]
async fn merges_inline_done_with_pending_states() {
    let Some((test_db, context)) = setup().await else {
        return;
    };
    add_published_inlines(&test_db).await;
    // The explicit state wins over the pending one of `r5`; the pending
    // states expand from the first `inline.done`, into which they merge.
    let params = json!({"objectIdentifier": "D1", "transactions": [
        inline_done("PHID-XCMT-r4", &json!(true)),
        inline_done("PHID-XCMT-r5", &json!(false)),
        {"type": "comment", "value": "Fixed these."},
    ]});
    answered(edit(&context, ALICE, params).await);
    let kinds: Vec<_> = transactions(&test_db, "PHID-DREV-1")
        .await
        .into_iter()
        .map(|row| row[0].clone())
        .collect();
    assert_eq!(kinds, [text("core:inlinestate"), text("core:comment")]);
    assert_eq!(
        inline_states(&test_db, "PHID-DREV-1").await,
        [vec![
            text(
                r#"{"PHID-XCMT-bob":"draft","PHID-XCMT-own":"undraft","PHID-XCMT-r4":null,"PHID-XCMT-r5":"draft"}"#
            ),
            text(
                r#"{"PHID-XCMT-bob":"done","PHID-XCMT-own":"undone","PHID-XCMT-r4":"done","PHID-XCMT-r5":"undone"}"#
            ),
            text(
                r#"{"inline.explicit":false,"inline.details":{"PHID-XCMT-bob":{"authorPHID":"PHID-USER-bob"},"PHID-XCMT-own":{"authorPHID":"PHID-USER-alice"},"PHID-XCMT-r4":{"authorPHID":"PHID-USER-bob"},"PHID-XCMT-r5":{"authorPHID":"PHID-USER-bob"}}}"#
            ),
        ]]
    );
    for (phid, state) in [
        ("PHID-XCMT-bob", "done"),
        ("PHID-XCMT-own", "undone"),
        ("PHID-XCMT-r4", "done"),
        ("PHID-XCMT-r5", "undone"),
    ] {
        assert_eq!(fixed_state(&test_db, phid).await, text(state), "{phid}");
    }
    test_db.drop_databases().await;
}

#[tokio::test]
async fn merges_inline_done_into_pending_states_after_a_comment() {
    let Some((test_db, context)) = setup().await else {
        return;
    };
    add_published_inlines(&test_db).await;
    // The comment expands the pending states first: `inline.done` merges
    // into them, whose metadata comes first.
    let params = json!({"objectIdentifier": "D1", "transactions": [
        {"type": "comment", "value": "Fixed."},
        inline_done("PHID-XCMT-r4", &json!(true)),
    ]});
    answered(edit(&context, ALICE, params).await);
    let states = inline_states(&test_db, "PHID-DREV-1").await;
    assert_eq!(states.len(), 1);
    assert_eq!(
        states[0][2],
        text(
            r#"{"inline.details":{"PHID-XCMT-bob":{"authorPHID":"PHID-USER-bob"},"PHID-XCMT-own":{"authorPHID":"PHID-USER-alice"},"PHID-XCMT-r4":{"authorPHID":"PHID-USER-bob"},"PHID-XCMT-r5":{"authorPHID":"PHID-USER-bob"}},"inline.explicit":false}"#
        )
    );
    test_db.drop_databases().await;
}

#[tokio::test]
async fn publishes_pending_states_with_inline_done_alone() {
    let Some((test_db, context)) = setup().await else {
        return;
    };
    add_published_inlines(&test_db).await;
    let params = json!({"objectIdentifier": "D1", "transactions": [
        inline_done("PHID-XCMT-r4", &json!("1")),
    ]});
    answered(edit(&context, ALICE, params).await);
    assert_eq!(fixed_state(&test_db, "PHID-XCMT-bob").await, text("done"));
    assert_eq!(fixed_state(&test_db, "PHID-XCMT-r4").await, text("done"));
    assert_eq!(inline_states(&test_db, "PHID-DREV-1").await.len(), 1);
    test_db.drop_databases().await;
}

#[tokio::test]
async fn skips_inline_comments_already_in_their_state() {
    let Some((test_db, context)) = setup().await else {
        return;
    };
    add_published_inlines(&test_db).await;
    let edit_of = |items: Vec<Value>| json!({"objectIdentifier": "D2", "transactions": items});
    // A comment never marked is already "Not Done": nothing has an effect,
    // and the revision is saved all the same, with no transaction.
    let unchanged = edit_of(vec![inline_done("PHID-XCMT-r1", &json!(false))]);
    let result = answered(edit(&context, ALICE, unchanged).await);
    assert_eq!(result["transactions"], json!([]));
    assert_eq!(inline_states(&test_db, "PHID-DREV-2").await.len(), 0);
    let both = edit_of(vec![
        inline_done("PHID-XCMT-r1", &json!(true)),
        inline_done("PHID-XCMT-r2", &json!(true)),
    ]);
    answered(edit(&context, ALICE, both).await);
    // In either order, comments already "Done" are no change.
    let again = edit_of(vec![
        inline_done("PHID-XCMT-r2", &json!(true)),
        inline_done("PHID-XCMT-r1", &json!(true)),
    ]);
    let result = answered(edit(&context, ALICE, again).await);
    assert_eq!(result["transactions"], json!([]));
    // Only the comments which change are recorded.
    let some = edit_of(vec![
        inline_done("PHID-XCMT-r1", &json!(true)),
        inline_done("PHID-XCMT-r3", &json!(true)),
    ]);
    answered(edit(&context, ALICE, some).await);
    let states = inline_states(&test_db, "PHID-DREV-2").await;
    assert_eq!(states.len(), 2);
    assert_eq!(states[1][1], text(r#"{"PHID-XCMT-r3":"done"}"#));
    test_db.drop_databases().await;
}

#[tokio::test]
async fn refuses_inline_done_like_php() {
    let Some((test_db, context)) = setup().await else {
        return;
    };
    add_published_inlines(&test_db).await;
    // PHP's exceptions.
    for value in [
        json!(["PHID-XCMT-r1"]),
        json!({"commentPHID": "PHID-XCMT-r1", "done": true, "x": 1}),
        json!({"done": true}),
        json!({"commentPHID": "PHID-XCMT-r1"}),
        json!({"commentPHID": "PHID-XCMT-r1", "done": "yes"}),
        // Unknown, on another revision, or not published.
        json!({"commentPHID": "PHID-XCMT-xxxxxxxxxxxxxxxxxxxx", "done": true}),
        json!({"commentPHID": "PHID-XCMT-r4", "done": true}),
        json!({"commentPHID": "PHID-XCMT-own", "done": true}),
    ] {
        let params = json!({"objectIdentifier": "D2", "transactions": [
            {"type": "inline.done", "value": value},
        ]});
        let response = edit(&context, ALICE, params).await;
        let Response::Envelope(envelope) = response else {
            panic!("{value}: expected an exception, got {response:?}");
        };
        assert_eq!(
            envelope.error_code.as_deref(),
            Some("ERR-CONDUIT-CORE"),
            "{value}"
        );
        assert!(
            envelope.error_info.as_deref().is_some_and(|info| info
                .starts_with("Exception when processing transaction of type \"inline.done\": ")),
            "{value}"
        );
    }
    // A `done` `phutil_utf8_strtolower()` can't take: PHP's `TypeError`.
    let params = json!({"objectIdentifier": "D2", "transactions": [
        inline_done("PHID-XCMT-r1", &json!([true])),
    ]});
    let response = edit(&context, ALICE, params).await;
    let Response::Envelope(envelope) = response else {
        panic!("expected PHP's TypeError, got {response:?}");
    };
    assert_eq!(envelope.error_code.as_deref(), Some("TypeError"));
    assert_eq!(
        envelope.error_info.as_deref(),
        Some("mb_convert_case(): Argument #1 ($string) must be of type string, array given")
    );
    // Inline comments can not be marked while creating a revision.
    let params = json!({"transactions": [
        {"type": "update", "value": "PHID-DIFF-new"},
        {"type": "title", "value": "New"},
        inline_done("PHID-XCMT-r1", &json!(true)),
    ]});
    assert!(matches!(
        edit(&context, ALICE, params).await,
        Response::Fallback(_)
    ));
    assert_eq!(fixed_state(&test_db, "PHID-XCMT-r1").await, None);
    test_db.drop_databases().await;
}

#[tokio::test]
async fn sets_custom_fields_like_php() {
    let Some((test_db, context)) = setup().await else {
        return;
    };
    // Bob is an administrator: BMO isn't asked.
    let params = json!({"objectIdentifier": "D2", "transactions": [
        {"type": "bugzilla.bug-id", "value": "1002"},
    ]});
    answered(edit(&context, BOB, params.clone()).await);
    let found = transactions(&test_db, "PHID-DREV-2").await;
    assert_eq!(
        found,
        [vec![
            text("core:customfield"),
            text("null"),
            text("\"1002\""),
            text(r#"{"customfield:key":"differential:bugzilla-bug-id"}"#),
            text("PHID-USER-bob"),
            text("PHID-USER-bob"),
            text(r#"{"source":"conduit","params":[]}"#),
        ]]
    );
    assert_eq!(
        rows(
            &test_db,
            "SELECT objectPHID, fieldValue FROM \
             `{ns}_differential`.differential_customfieldstorage"
        )
        .await,
        [vec![text("PHID-DREV-2"), text("1002")]]
    );
    // The same bug again has no effect: the revision is saved anyway.
    let result = answered(edit(&context, BOB, params).await);
    assert_eq!(result["transactions"], json!([]));
    // Alice isn't an administrator: PHP asks BMO.
    let params = json!({"objectIdentifier": "D2", "transactions": [
        {"type": "bugzilla.bug-id", "value": "1003"},
    ]});
    assert!(matches!(
        edit(&context, ALICE, params).await,
        Response::Fallback(_)
    ));
    // The auditors are a JSON list.
    let params = json!({"objectIdentifier": "D2", "transactions": [
        {"type": "phabricator:auditors", "value": ["PHID-USER-bob"]},
    ]});
    answered(edit(&context, ALICE, params).await);
    let found = transactions(&test_db, "PHID-DREV-2").await;
    assert_eq!(
        found[1][..4],
        [
            text("core:customfield"),
            text("\"[]\""),
            text(r#""[\"PHID-USER-bob\"]""#),
            text(r#"{"customfield:key":"phabricator:auditors"}"#),
        ]
    );
    test_db.drop_databases().await;
}

#[tokio::test]
async fn updates_revisions_with_arc_fields() {
    let Some((test_db, context)) = setup().await else {
        return;
    };
    // arc sends every field of the message: those which didn't change are
    // dropped, as the edit continues on no effect.
    let params = json!({"id": 2, "diffid": 101, "fields": {
        "title": "Open",
        "summary": "",
        "testPlan": "Ran it.",
        "reviewerPHIDs": ["PHID-USER-bob"],
        "ccPHIDs": [],
        "bugzilla.bug-id": "",
        "revisionID": 2,
    }, "message": "Update."});
    let result = invoke(&context, "differential.updaterevision", ALICE, params).await;
    assert_eq!(
        answered(result),
        json!({"revisionid": "2", "uri": "http://phab.test/D2"})
    );
    let kinds: Vec<_> = transactions(&test_db, "PHID-DREV-2")
        .await
        .into_iter()
        .map(|row| (row[0].clone(), row[2].clone()))
        .collect();
    assert_eq!(
        kinds,
        [
            (text("differential:update"), text("\"PHID-DIFF-new\"")),
            (text("differential.revision.testplan"), text("\"Ran it.\"")),
            (text("core:customfield"), text("\"\"")),
            (text("core:comment"), text("null")),
        ]
    );
    // The new diff is D2's now: refused, once the diff's description is
    // saved.
    let params = json!({"id": 1, "diffid": 101, "fields": {
        "reviewerPHIDs": [],
    }, "message": "Update."});
    assert_eq!(
        invoke(&context, "differential.updaterevision", ALICE, params).await,
        Response::Envelope(phab_conduit::Envelope::error(
            "ERR-CONDUIT-CORE",
            "Validation errors:\n  - You can not update this revision with the specified diff \
             (\"PHID-DIFF-new\") because the diff is already attached to another revision."
        ))
    );
    // A reviewer edit with effect, with the new diff: the edit applies at
    // its place, the diff's void at its own.
    test_db
        .execute(
            "UPDATE `{ns}_differential`.differential_diff SET revisionID = NULL WHERE id = 101",
        )
        .await;
    let params = json!({"id": 1, "diffid": 101, "fields": {
        "reviewerPHIDs": [],
    }, "message": "Update."});
    assert!(matches!(
        invoke(&context, "differential.updaterevision", ALICE, params).await,
        Response::Envelope(phab_conduit::Envelope {
            error_code: None,
            ..
        })
    ));
    assert_eq!(
        rows(
            &test_db,
            "SELECT CAST(COUNT(*) AS CHAR) FROM `{ns}_differential`.differential_reviewer \
             WHERE revisionPHID = 'PHID-DREV-1'"
        )
        .await,
        [[text("0")]]
    );
    test_db.drop_databases().await;
}

#[tokio::test]
async fn publishes_buildable_statuses() {
    let Some((test_db, context)) = setup().await else {
        return;
    };
    let now = 1_700_000_000;
    let publish = |status| {
        phab_app_differential::edit::publish_buildable(
            &context,
            1,
            ("PHID-HMBB-1", status),
            (now, true),
        )
    };
    publish(Some("passed")).await.expect("published");
    let found = transactions(&test_db, "PHID-DREV-1").await;
    assert_eq!(
        found,
        [vec![
            text("harbormaster:buildable"),
            text("null"),
            text("\"passed\""),
            text(r#"{"harbormaster:buildablePHID":"PHID-HMBB-1"}"#),
            text("PHID-APPS-PhabricatorHarbormasterApplication"),
            text("no-one"),
            text(r#"{"source":"daemon","params":[]}"#),
        ]]
    );
    assert_eq!(
        rows(
            &test_db,
            "SELECT status, properties FROM `{ns}_differential`.differential_revision WHERE id = 1"
        )
        .await,
        [vec![
            text("accepted"),
            text(
                r#"{"lines.added":3,"lines.removed":1,"buildables":{"PHID-HMBB-1":{"status":"passed"}}}"#
            ),
        ]]
    );
    // The same status again: nothing to publish.
    publish(Some("passed")).await.expect("nothing");
    assert_eq!(transactions(&test_db, "PHID-DREV-1").await.len(), 1);
    // A buildable of the active diff still preparing builds gets Herald's
    // `build` message, from Harbormaster (the actor is omnipotent), and its
    // worker task.
    test_db
        .execute(
            "INSERT INTO `{ns}_harbormaster`.harbormaster_buildable (id, phid, buildablePHID, \
               containerPHID, buildableStatus, dateCreated, dateModified, isManualBuildable) \
             VALUES (2, 'PHID-HMBB-2', 'PHID-DIFF-1', 'PHID-DREV-1', 'preparing', 1, 1, 0)",
        )
        .await;
    publish(Some("failed")).await.expect("published");
    assert_eq!(
        rows(
            &test_db,
            "SELECT authorPHID, receiverPHID, type FROM \
             `{ns}_harbormaster`.harbormaster_buildmessage"
        )
        .await,
        [vec![
            text("PHID-APPS-PhabricatorHarbormasterApplication"),
            text("PHID-HMBB-2"),
            text("build"),
        ]]
    );
    assert_eq!(
        rows(
            &test_db,
            "SELECT t.taskClass, d.data FROM `{ns}_worker`.worker_activetask t JOIN \
             `{ns}_worker`.worker_taskdata d ON d.id = t.dataID WHERE \
             t.taskClass = 'HarbormasterBuildWorker'"
        )
        .await,
        [vec![
            text("HarbormasterBuildWorker"),
            text(r#"{"buildablePHID":"PHID-HMBB-2"}"#),
        ]]
    );
    test_db.drop_databases().await;
}

#[tokio::test]
async fn commandeers_like_php() {
    let Some((test_db, context)) = setup().await else {
        return;
    };
    let params =
        json!({"objectIdentifier": "D1", "transactions": [{"type": "commandeer", "value": true}]});
    let result = answered(edit(&context, BOB, params).await);
    assert_eq!(result["transactions"].as_array().map(Vec::len), Some(3));
    // Bob becomes the author and stops reviewing; Alice reviews in his
    // place, and without his accept, the revision needs review.
    let found = transactions(&test_db, "PHID-DREV-1").await;
    let values: Vec<_> = found.iter().map(|row| row[..4].to_vec()).collect();
    assert_eq!(
        values,
        [
            vec![
                text("differential.revision.commandeer"),
                text(r#""PHID-USER-alice""#),
                text(r#""PHID-USER-bob""#),
                text("{}"),
            ],
            vec![
                text("differential.revision.reviewers"),
                text(r#"{"PHID-USER-bob":"accepted"}"#),
                text(r#"{"PHID-USER-alice":"added"}"#),
                text("{}"),
            ],
            vec![
                text("differential.revision.status"),
                text(r#""accepted""#),
                text(r#""needs-review""#),
                text("[]"),
            ],
        ]
    );
    assert_eq!(
        rows(
            &test_db,
            "SELECT authorPHID, status FROM `{ns}_differential`.differential_revision \
             WHERE id = 1"
        )
        .await,
        [vec![text("PHID-USER-bob"), text("needs-review")]]
    );
    assert_eq!(
        rows(
            &test_db,
            "SELECT reviewerPHID, reviewerStatus FROM `{ns}_differential`.differential_reviewer \
             WHERE revisionPHID = 'PHID-DREV-1'"
        )
        .await,
        [vec![text("PHID-USER-alice"), text("added")]]
    );
    // He can't commandeer it again: he is the author now.
    let params =
        json!({"objectIdentifier": "D1", "transactions": [{"type": "commandeer", "value": true}]});
    assert_eq!(
        edit(&context, BOB, params).await,
        Response::Envelope(phab_conduit::Envelope::error(
            "ERR-CONDUIT-CORE",
            "Validation errors:\n  - You can not commandeer this revision because you are \
             already the author."
                .to_owned()
        ))
    );
    test_db.drop_databases().await;
}

/// Commandeering with a review: the swap's values are the reviewers the
/// revision was loaded with, whatever the review wrote before it, and it
/// changes the rows as they are when it applies; a review after it writes
/// a new row for a reviewer the swap removed.
#[tokio::test]
async fn commandeers_with_reviews_like_php() {
    for (order, expected_rows, status) in [
        (
            [
                json!({"type": "commandeer", "value": true}),
                json!({"type": "reject", "value": true}),
            ],
            vec![
                vec![text("PHID-USER-alice"), text("added"), None, text("[]")],
                vec![
                    text("PHID-USER-bob"),
                    text("rejected"),
                    text("PHID-USER-bob"),
                    text(r#"{"sticky":null}"#),
                ],
            ],
            "needs-revision",
        ),
        (
            [
                json!({"type": "reject", "value": true}),
                json!({"type": "commandeer", "value": true}),
            ],
            vec![vec![
                text("PHID-USER-alice"),
                text("added"),
                None,
                text("[]"),
            ]],
            "needs-review",
        ),
    ] {
        let Some((test_db, context)) = setup().await else {
            return;
        };
        let params = json!({"objectIdentifier": "D1", "transactions": order});
        answered(edit(&context, BOB, params).await);
        let found = transactions(&test_db, "PHID-DREV-1").await;
        let values: Vec<_> = found.iter().map(|row| row[..3].to_vec()).collect();
        let swap = vec![
            text("differential.revision.reviewers"),
            text(r#"{"PHID-USER-bob":"accepted"}"#),
            text(r#"{"PHID-USER-alice":"added"}"#),
        ];
        let commandeer = vec![
            text("differential.revision.commandeer"),
            text(r#""PHID-USER-alice""#),
            text(r#""PHID-USER-bob""#),
        ];
        let first_commandeer = order[0]["type"] == "commandeer";
        assert_eq!(
            values[usize::from(!first_commandeer)],
            commandeer,
            "{values:?}"
        );
        assert_eq!(
            values[usize::from(!first_commandeer) + 1],
            swap,
            "{values:?}"
        );
        assert_eq!(
            values[if first_commandeer { 2 } else { 0 }][0],
            text("differential.revision.reject")
        );
        assert_eq!(
            values.last().map(|row| row[2].clone()),
            Some(text(&format!("\"{status}\"")))
        );
        let reviewers = rows(
            &test_db,
            "SELECT reviewerPHID, reviewerStatus, lastActorPHID, options FROM \
             `{ns}_differential`.differential_reviewer WHERE revisionPHID = 'PHID-DREV-1' \
             ORDER BY id",
        )
        .await;
        assert_eq!(reviewers, expected_rows);
        test_db.drop_databases().await;
    }
}

#[tokio::test]
async fn refuses_commandeering_with_the_author_before_as_reviewer() {
    let Some((test_db, context)) = setup().await else {
        return;
    };
    // PHP refuses the explicit edit: the author can not be a reviewer, as
    // the revision is validated before the commandeering applies.
    let params = json!({"objectIdentifier": "D1", "transactions": [
        {"type": "commandeer", "value": true},
        {"type": "reviewers.add", "value": ["PHID-USER-alice"]},
    ]});
    let Response::Envelope(envelope) = edit(&context, BOB, params).await else {
        panic!("not answered");
    };
    assert_eq!(
        envelope.error_info.as_deref(),
        Some("Validation errors:\n  - The author of a revision can not be a reviewer.")
    );
    assert_eq!(transactions(&test_db, "PHID-DREV-1").await.len(), 0);
    test_db.drop_databases().await;
}

#[tokio::test]
async fn reopens_where_configuration_allows_it() {
    let Some((test_db, mut context)) = setup().await else {
        return;
    };
    let close =
        json!({"objectIdentifier": "D1", "transactions": [{"type": "close", "value": true}]});
    answered(edit(&context, ALICE, close).await);
    let reopen =
        json!({"objectIdentifier": "D1", "transactions": [{"type": "reopen", "value": true}]});
    let prevented = "You can not reopen this revision because configuration prevents any \
                     revision from being reopened. You can change this behavior by adjusting \
                     the \"differential.allow-reopen\" setting in Config.";
    assert_eq!(
        edit(&context, BOB, reopen.clone()).await,
        Response::Envelope(phab_conduit::Envelope::error(
            "ERR-CONDUIT-CORE",
            format!("Validation errors:\n  - {prevented}")
        ))
    );
    if let Value::Object(map) = json!({"differential.allow-reopen": true}) {
        context.config.push_layer("reopen", map);
    }
    // Anyone who can edit it may reopen it; Bob's accept still counts, so
    // it is accepted again.
    answered(edit(&context, BOB, reopen).await);
    let found = transactions(&test_db, "PHID-DREV-1").await;
    let values: Vec<_> = found[1..].iter().map(|row| row[..4].to_vec()).collect();
    assert_eq!(
        values,
        [
            vec![
                text("differential.revision.reopen"),
                text("false"),
                text("true"),
                text("{}"),
            ],
            vec![
                text("differential.revision.status"),
                text(r#""needs-review""#),
                text(r#""accepted""#),
                text("[]"),
            ],
        ]
    );
    assert_eq!(
        rows(
            &test_db,
            "SELECT status FROM `{ns}_differential`.differential_revision WHERE id = 1"
        )
        .await,
        [vec![text("accepted")]]
    );
    test_db.drop_databases().await;
}

#[tokio::test]
async fn applies_several_actions_in_order() {
    let Some((test_db, context)) = setup().await else {
        return;
    };
    // Both are valid on D2 as it was: Bob accepts, then requests changes.
    let params = json!({"objectIdentifier": "D2", "transactions": [
        {"type": "accept", "value": true},
        {"type": "reject", "value": true},
    ]});
    answered(edit(&context, BOB, params).await);
    let found = transactions(&test_db, "PHID-DREV-2").await;
    let kinds: Vec<_> = found.iter().map(|row| row[..3].to_vec()).collect();
    assert_eq!(
        kinds,
        [
            vec![
                text("differential.revision.accept"),
                text("false"),
                text("true")
            ],
            vec![
                text("differential.revision.reject"),
                text("false"),
                text("true")
            ],
            vec![
                text("differential.revision.status"),
                text(r#""needs-review""#),
                text(r#""needs-revision""#)
            ],
        ]
    );
    assert_eq!(
        rows(
            &test_db,
            "SELECT reviewerStatus, lastActorPHID FROM `{ns}_differential`.differential_reviewer \
             WHERE revisionPHID = 'PHID-DREV-2'"
        )
        .await,
        [vec![text("rejected"), text("PHID-USER-bob")]]
    );
    // Alice plans changes, then abandons: both are checked against the
    // revision before the edit, then the last status wins.
    let params = json!({"objectIdentifier": "D2", "transactions": [
        {"type": "plan-changes", "value": true},
        {"type": "abandon", "value": true},
    ]});
    answered(edit(&context, ALICE, params).await);
    assert_eq!(
        rows(
            &test_db,
            "SELECT status FROM `{ns}_differential`.differential_revision WHERE id = 2"
        )
        .await,
        [vec![text("abandoned")]]
    );
    // One refused action refuses the edit.
    let params = json!({"objectIdentifier": "D1", "transactions": [
        {"type": "plan-changes", "value": true},
        {"type": "accept", "value": true},
    ]});
    assert_eq!(
        edit(&context, ALICE, params).await,
        Response::Envelope(phab_conduit::Envelope::error(
            "ERR-CONDUIT-CORE",
            "Validation errors:\n  - You can not accept this revision because you are the \
             revision author. You can only accept revisions you do not own. You can change this \
             behavior by adjusting the \"differential.allow-self-accept\" setting in Config."
                .to_owned()
        ))
    );
    test_db.drop_databases().await;
}
