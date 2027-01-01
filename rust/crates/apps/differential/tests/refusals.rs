//! PHP's refusals of `differential.revision.edit` and of the legacy
//! methods which run it, against a test database: the validation errors
//! of every transaction type, in PHP's order, and the policy exception of
//! a diff the actor can't see, answered before anything is written.

// The fixtures build JSON values.
#![allow(clippy::needless_pass_by_value)]
// One database, many refusals: creating schemas is slow.
#![allow(clippy::too_many_lines)]

use phab_conduit::{Context, Envelope, HttpRequest, Mode, Registry, Response, call};
use phab_core::Config;
use phab_db::testing::TestDatabase;
use serde_json::{Value, json};

/// Alice's token.
const TOKEN: &str = "api-rfrfrfrfrfrfrfrfrfrfrfrfrfrf";
const NOW: i64 = 1_700_000_000;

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
];

async fn call_method(context: &Context, method: &str, params: Value) -> Response {
    let mut registry = Registry::default();
    phab_app_differential::register(&mut registry);
    let mut params = params;
    params["__conduit__"] = json!({"token": TOKEN});
    let body: String = form_urlencoded::Serializer::new(String::new())
        .append_pair("params", &params.to_string())
        .finish();
    let http = HttpRequest {
        body,
        ..HttpRequest::default()
    };
    call::dispatch(context, &registry, method, &http, Mode::Serve, NOW)
        .await
        .response
}

fn edit_of(id: Option<i64>, transactions: Value) -> Value {
    match id {
        Some(id) => json!({"objectIdentifier": format!("D{id}"), "transactions": transactions}),
        None => json!({"transactions": transactions}),
    }
}

/// The message of the error the call answers.
async fn error(context: &Context, method: &str, params: Value) -> String {
    match call_method(context, method, params.clone()).await {
        Response::Envelope(Envelope {
            error_code: Some(code),
            error_info: Some(info),
            ..
        }) if code == "ERR-CONDUIT-CORE" => info,
        other => panic!("{method} {params}: expected an error, got {other:?}"),
    }
}

/// The validation exception of these errors.
fn refused(errors: &[&str]) -> String {
    let mut message = "Validation errors:".to_owned();
    for error in errors {
        message.push_str("\n  - ");
        message.push_str(error);
    }
    message
}

/// Every row an edit could write: transactions, revisions, reviewers,
/// edges and tasks.
async fn rows(test_db: &TestDatabase) -> Vec<String> {
    let mut found = Vec::new();
    for sql in [
        "SELECT CONCAT(id, ' ', status, ' ', title, ' ', dateModified) AS value FROM \
         `{ns}_differential`.differential_revision",
        "SELECT phid AS value FROM `{ns}_differential`.differential_transaction",
        "SELECT CONCAT(revisionPHID, reviewerPHID, reviewerStatus) AS value FROM \
         `{ns}_differential`.differential_reviewer",
        "SELECT CONCAT(src, type, dst) AS value FROM `{ns}_differential`.edge",
        "SELECT taskClass AS value FROM `{ns}_worker`.worker_activetask",
        "SELECT CONCAT(id, ' ', IFNULL(revisionID, '-')) AS value FROM \
         `{ns}_differential`.differential_diff",
    ] {
        let sql = sql.replace("{ns}", test_db.database().namespace());
        let rows = phab_db::sqlx::query(&sql)
            .fetch_all(test_db.database().pool())
            .await
            .unwrap_or_else(|error| panic!("{sql}: {error}"));
        found.extend(
            rows.iter()
                .map(|row| phab_db::rows::text(row, "value").expect("a value")),
        );
    }
    found
}

/// Alice edits. D1 is hers, under review by bob; D2 is bob's, which
/// alice reviews; D3 is hers, abandoned; D4 is hers, accepted; D5 is
/// bob's, where alice resigned. Diff 6 is alice's, without a revision;
/// diff 7 is bob's, which only he can see.
async fn setup() -> Option<(TestDatabase, Context)> {
    let test_db = TestDatabase::create(DATABASES).await?;
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_user`.user (phid, userName, realName, dateCreated, dateModified, \
               conduitCertificate, isSystemAgent, isDisabled, isAdmin, isEmailVerified, isApproved, \
               accountSecret, isEnrolledInMultiFactor, isMailingList) VALUES \
             ('PHID-USER-alice', 'alice', 'Alice', 1, 1, 'c', 0, 0, 0, 1, 1, 's', 0, 0), \
             ('PHID-USER-bob', 'bob', 'Bob Builder', 1, 1, 'c', 0, 0, 0, 1, 1, 's', 0, 0); \
             INSERT INTO `{{ns}}_conduit`.conduit_token \
               (objectPHID, tokenType, token, expires, dateCreated, dateModified) VALUES \
             ('PHID-USER-alice', 'api', '{TOKEN}', NULL, 1, 1); \
             INSERT INTO `{{ns}}_differential`.differential_revision (id, title, phid, status, \
               summary, testPlan, authorPHID, dateCreated, dateModified, attached, mailKey, \
               viewPolicy, editPolicy, repositoryPHID, properties, activeDiffPHID) VALUES \
             (1, 'Mine', 'PHID-DREV-1', 'needs-review', '', 'Ran it.', 'PHID-USER-alice', 1, 1, \
               '{{}}', 'k', 'users', 'users', NULL, '{{}}', 'PHID-DIFF-1'), \
             (2, 'Bob''s', 'PHID-DREV-2', 'needs-review', '', 'Ran it.', 'PHID-USER-bob', 1, 1, \
               '{{}}', 'k', 'users', 'users', NULL, '{{}}', 'PHID-DIFF-2'), \
             (3, 'Abandoned', 'PHID-DREV-3', 'abandoned', '', '', 'PHID-USER-alice', 1, 1, \
               '{{}}', 'k', 'users', 'users', NULL, '{{}}', 'PHID-DIFF-3'), \
             (4, 'Accepted', 'PHID-DREV-4', 'accepted', '', '', 'PHID-USER-alice', 1, 1, \
               '{{}}', 'k', 'users', 'users', NULL, '{{}}', 'PHID-DIFF-4'), \
             (5, 'Resigned', 'PHID-DREV-5', 'needs-review', '', '', 'PHID-USER-bob', 1, 1, \
               '{{}}', 'k', 'users', 'users', NULL, '{{}}', 'PHID-DIFF-5'); \
             INSERT INTO `{{ns}}_differential`.differential_reviewer (revisionPHID, \
               reviewerPHID, reviewerStatus, dateCreated, dateModified, options) VALUES \
             ('PHID-DREV-1', 'PHID-USER-bob', 'added', 1, 1, '{{}}'), \
             ('PHID-DREV-2', 'PHID-USER-alice', 'added', 1, 1, '{{}}'), \
             ('PHID-DREV-5', 'PHID-USER-alice', 'resigned', 1, 1, '{{}}'); \
             INSERT INTO `{{ns}}_differential`.differential_diff (id, phid, revisionID, \
               authorPHID, lintStatus, unitStatus, lineCount, dateCreated, dateModified, \
               viewPolicy) VALUES \
             (1, 'PHID-DIFF-1', 1, 'PHID-USER-alice', 0, 0, 1, 1, 1, 'users'), \
             (2, 'PHID-DIFF-2', 2, 'PHID-USER-bob', 0, 0, 1, 1, 1, 'users'), \
             (3, 'PHID-DIFF-3', 3, 'PHID-USER-alice', 0, 0, 1, 1, 1, 'users'), \
             (4, 'PHID-DIFF-4', 4, 'PHID-USER-alice', 0, 0, 1, 1, 1, 'users'), \
             (5, 'PHID-DIFF-5', 5, 'PHID-USER-bob', 0, 0, 1, 1, 1, 'users'), \
             (6, 'PHID-DIFF-6', NULL, 'PHID-USER-alice', 0, 0, 1, 1, 1, 'PHID-USER-alice'), \
             (7, 'PHID-DIFF-7', NULL, 'PHID-USER-bob', 0, 0, 1, 1, 1, 'PHID-USER-bob'), \
             (8, 'PHID-DIFF-8', 1, 'PHID-USER-alice', 0, 0, 1, 1, 1, 'users')"
        ))
        .await;
    let context = Context {
        database: test_db.database().clone(),
        config: Config::default(),
        hostname: "web1".to_owned(),
    };
    Some((test_db, context))
}

const SELF_ACCEPT: &str = "You can not accept this revision because you are the revision \
     author. You can only accept revisions you do not own. You can change this behavior by \
     adjusting the \"differential.allow-self-accept\" setting in Config.";
const NOT_ACCEPTED: &str = "You can not close this revision because it has not been accepted. \
     Revisions must be accepted before they can be closed.";
const TEST_PLAN: &str = "You must provide a test plan. Describe the actions you performed to \
     verify the behavior of this change.";
const TITLE: &str = "Revisions must have a title.";
const INITIAL_DIFF: &str = "You must specify an initial diff when creating a revision.";

#[tokio::test]
async fn refuses_actions_like_php() {
    let Some((test_db, context)) = setup().await else {
        return;
    };
    let before = rows(&test_db).await;
    let action = |id: i64, kind: &str| edit_of(Some(id), json!([{"type": kind, "value": true}]));
    let cases = [
        (action(1, "accept"), vec![SELF_ACCEPT]),
        (
            action(3, "accept"),
            vec![
                "You can not accept this revision because it has already been closed. Only \
                 open revisions can be accepted.",
            ],
        ),
        (
            action(1, "reject"),
            vec![
                "You can not request changes to this revision because you are the revision \
                 author. You can only request changes to revisions you do not own.",
            ],
        ),
        (
            action(5, "resign"),
            vec!["You can not resign from this revision because you have already resigned."],
        ),
        (
            action(1, "resign"),
            vec![
                "You can not resign from this revision because you are not a reviewer, and do \
                 not have authority over any reviewer.",
            ],
        ),
        (
            action(2, "plan-changes"),
            vec![
                "You can not plan changes to this revision because you do not own it. Only the \
                 author of a revision can plan changes to it.",
            ],
        ),
        (
            action(1, "request-review"),
            vec![
                "You can not request review of this revision because this revision is already \
                 under review and the action would have no effect.",
            ],
        ),
        (
            action(2, "request-review"),
            vec![
                "You can not request review of this revision because this revision is already \
                 under review and the action would have no effect.",
            ],
        ),
        (
            action(1, "reclaim"),
            vec![
                "You can not reclaim this revision because it has not been abandoned. Only \
                 abandoned revisions can be reclaimed.",
            ],
        ),
        (
            action(2, "abandon"),
            vec![
                "You can not abandon this revision because you are not the author. You can only \
                 abandon revisions you own. You can change this behavior by adjusting the \
                 \"differential.always-allow-abandon\" setting in Config.",
            ],
        ),
        (action(1, "close"), vec![NOT_ACCEPTED]),
        (
            action(3, "close"),
            vec![
                "You can not close this revision because it has already been closed. Only open \
                 revisions can be closed.",
            ],
        ),
        // Every type's errors, the actions in PHP's order (the reviews
        // after the others), whatever the call's order; a comment changes
        // nothing.
        (
            edit_of(
                Some(1),
                json!([
                    {"type": "accept", "value": true},
                    {"type": "comment", "value": "Done."},
                    {"type": "close", "value": true},
                ]),
            ),
            vec![NOT_ACCEPTED, SELF_ACCEPT],
        ),
        (
            edit_of(
                Some(1),
                json!([
                    {"type": "title", "value": "T".repeat(256)},
                    {"type": "reviewers.add", "value": ["PHID-USER-alice", "PHID-USER-nobody"]},
                ]),
            ),
            vec![
                "The author of a revision can not be a reviewer.",
                "Reviewer \"PHID-USER-nobody\" is not a valid object.",
                "Revision title is too long: the maximum length of a revision title is 255 \
                 bytes.",
            ],
        ),
        (
            edit_of(
                Some(1),
                json!([{"type": "summary", "value": "Text.\nSummary: again\nReviewers: bob"}]),
            ),
            vec![
                "The value you have entered in \"Summary\" can not be parsed unambiguously when \
                 rendered in a commit message. Edit the message so that keywords like \
                 \"Summary:\" and \"Test Plan:\" do not appear at the beginning of lines. \
                 Parsed keys: summary, reviewerPHIDs.",
            ],
        ),
        (
            edit_of(
                Some(1),
                json!([{"type": "update", "value": "PHID-DIFF-unknown"}]),
            ),
            vec!["Specified diff (\"PHID-DIFF-unknown\") does not exist."],
        ),
        (
            edit_of(Some(1), json!([{"type": "update", "value": "PHID-DIFF-8"}])),
            vec![
                "You can not update this revision with the specified diff (\"PHID-DIFF-8\") \
                 because this diff is already attached to the revision as an older version of \
                 the change.",
            ],
        ),
        (
            edit_of(Some(1), json!([{"type": "update", "value": "PHID-DIFF-4"}])),
            vec![
                "You can not update this revision with the specified diff (\"PHID-DIFF-4\") \
                 because the diff is already attached to another revision.",
            ],
        ),
    ];
    for (params, errors) in cases {
        assert_eq!(
            error(&context, "differential.revision.edit", params.clone()).await,
            refused(&errors),
            "{params}"
        );
    }
    // The legacy action applies the same transaction.
    assert_eq!(
        error(
            &context,
            "differential.createcomment",
            json!({"revision_id": 1, "action": "accept"}),
        )
        .await,
        refused(&[SELF_ACCEPT])
    );
    // A diff alice can't see raises the policy exception, whatever else.
    let rejection = "[You Shall Not Pass: Restricted Differential Diff] (Can View) You do not \
                     have permission to view this object. // bob (Bob Builder) can take this \
                     action. The author of a diff can see it.";
    assert_eq!(
        error(
            &context,
            "differential.revision.edit",
            edit_of(
                Some(1),
                json!([{"type": "update", "value": "PHID-DIFF-7"}, {"type": "accept", "value": true}]),
            ),
        )
        .await,
        rejection
    );
    assert_eq!(rows(&test_db).await, before);
}

#[tokio::test]
async fn refuses_creations_like_php() {
    let Some((test_db, context)) = setup().await else {
        return;
    };
    let before = rows(&test_db).await;
    let create = |transactions: Value| edit_of(None, transactions);
    let cases = [
        (
            create(json!([
                {"type": "update", "value": "PHID-DIFF-6"},
                {"type": "title", "value": "No plan"},
            ])),
            vec![TEST_PLAN],
        ),
        (
            create(json!([{"type": "summary", "value": "Only this."}])),
            vec![TEST_PLAN, TITLE, INITIAL_DIFF],
        ),
        (
            create(json!([
                {"type": "update", "value": "PHID-DIFF-6"},
                {"type": "title", "value": ""},
                {"type": "testPlan", "value": "None."},
                {"type": "reviewers.add", "value": ["PHID-USER-alice"]},
            ])),
            vec!["The author of a revision can not be a reviewer.", TITLE],
        ),
        (
            create(json!([
                {"type": "update", "value": "PHID-DIFF-1"},
                {"type": "title", "value": "Taken"},
                {"type": "testPlan", "value": "Ran it.\nReviewers: bob"},
            ])),
            vec![
                "The value you have entered in \"Test Plan\" can not be parsed unambiguously \
                 when rendered in a commit message. Edit the message so that keywords like \
                 \"Summary:\" and \"Test Plan:\" do not appear at the beginning of lines. \
                 Parsed keys: reviewerPHIDs.",
                "You can not update this revision with the specified diff (\"PHID-DIFF-1\") \
                 because the diff is already attached to another revision.",
            ],
        ),
        // Mozilla's types come after Phabricator's, its editor extension
        // after every type.
        (
            create(json!([
                {"type": "ai-change.request", "value": {"kind": "merge-conflict", "changeDiffID": 6}},
                {"type": "update", "value": "PHID-DIFF-6"},
                {"type": "title", "value": "AI"},
            ])),
            vec![
                TEST_PLAN,
                "An AI change can only be requested on an existing revision. Create the \
                 revision first, then request the approval.",
                "An AI change approval can't be requested in the same edit as a diff update. \
                 Upload the AI change's diff first, then request the approval in its own edit.",
            ],
        ),
    ];
    for (params, errors) in cases {
        assert_eq!(
            error(&context, "differential.revision.edit", params.clone()).await,
            refused(&errors),
            "{params}"
        );
    }
    let rejection = "[You Shall Not Pass: Restricted Differential Diff] (Can View) You do not \
                     have permission to view this object. // bob (Bob Builder) can take this \
                     action. The author of a diff can see it.";
    assert_eq!(
        error(
            &context,
            "differential.revision.edit",
            create(json!([{"type": "update", "value": "PHID-DIFF-7"}])),
        )
        .await,
        rejection
    );
    // The legacy methods load the diff first.
    assert_eq!(
        error(
            &context,
            "differential.createrevision",
            json!({"diffid": 7, "fields": {"title": "Bob's", "testPlan": "None."}}),
        )
        .await,
        rejection
    );
    assert_eq!(
        error(
            &context,
            "differential.createrevision",
            json!({"diffid": 6, "fields": {"testPlan": "None."}}),
        )
        .await,
        refused(&[TITLE])
    );
    assert_eq!(rows(&test_db).await, before);
}

/// `ConduitListParameterType`'s exception for list transactions whose
/// value isn't a list, in the order PHP reads the call: the revision, every
/// type, then each value.
#[tokio::test]
async fn refuses_list_values_which_are_not_lists_like_php() {
    let Some((test_db, context)) = setup().await else {
        return;
    };
    let before = rows(&test_db).await;
    let not_a_list = |kind: &str| {
        format!(
            "Exception when processing transaction of type \"{kind}\": Error while reading \
             \"value\": Expected a list, but value is not a list."
        )
    };
    let edit = |transactions: Value| edit_of(Some(1), transactions);
    let method = "differential.revision.edit";
    assert_eq!(
        error(
            &context,
            method,
            edit(json!([{"type": "subscribers.add", "value": "PHID-USER-nope"}]))
        )
        .await,
        not_a_list("subscribers.add")
    );
    assert_eq!(
        error(
            &context,
            method,
            edit(json!([{"type": "projects.set", "value": null}]))
        )
        .await,
        not_a_list("projects.set")
    );
    assert_eq!(
        error(
            &context,
            method,
            edit(json!([{"type": "subscribers.remove", "value": {"a": "PHID-USER-nope"}}]))
        )
        .await,
        "Exception when processing transaction of type \"subscribers.remove\": Error while \
         reading \"value\": Expected a list, but value is an object."
    );
    // After a comment, which reads fine.
    assert_eq!(
        error(
            &context,
            method,
            edit(json!([
                {"type": "comment", "value": "Never saved."},
                {"type": "subscribers.add", "value": 7},
            ]))
        )
        .await,
        not_a_list("subscribers.add")
    );
    // After a value still to read, whose exception PHP raises first when it
    // has one: PHP's answer.
    for first in [
        json!({"type": "inline.done", "value": "bogus"}),
        json!({"type": "ai-change.approve", "value": "nope"}),
    ] {
        let params = edit(json!([first, {"type": "subscribers.add", "value": "x"}]));
        assert!(
            matches!(
                call_method(&context, method, params.clone()).await,
                Response::Fallback("list values which aren't lists after values still to read")
            ),
            "{params}"
        );
    }
    // Every type is checked first.
    assert!(
        error(
            &context,
            method,
            edit(json!([
                {"type": "subscribers.add", "value": "x"},
                {"type": "nope", "value": "x"},
            ]))
        )
        .await
        .starts_with("Transaction with key \"1\" has invalid type \"nope\"."),
    );
    // The revision is loaded before.
    assert_eq!(
        error(
            &context,
            method,
            edit_of(Some(99), json!([{"type": "subscribers.add", "value": "x"}]))
        )
        .await,
        "Monogram \"D99\" does not identify a valid object."
    );
    assert_eq!(rows(&test_db).await, before);
}
