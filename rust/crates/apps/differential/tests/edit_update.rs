//! `differential.revision.edit` creating revisions and updating their diff
//! against a test database.

use phab_conduit::{Context, Envelope, HttpRequest, Mode, Registry, Response, call};
use phab_core::Config;
use phab_db::testing::TestDatabase;
use serde_json::{Value, json};

/// Bob's token.
const BOB: &str = "api-bbbbbbbbbbbbbbbbbbbbbbbbbbbb";
/// Alice's token.
const ALICE: &str = "api-aaaaaaaaaaaaaaaaaaaaaaaaaaaa";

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
];

async fn edit(context: &Context, token: &str, params: Value) -> Response {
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
        "differential.revision.edit",
        &http,
        Mode::Serve,
        1_700_000_000,
    )
    .await
    .response
}

/// Bob and Alice; D1, Alice's, which Bob rejected and Carol accepted, on
/// diff 1; D2 on diff 2; the unattached diff 101 of Alice, in a Git
/// repository, with two files, its local commit and a view state.
async fn setup() -> Option<(TestDatabase, Context)> {
    let test_db = TestDatabase::create(DATABASES).await?;
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_user`.user (phid, userName, realName, dateCreated, dateModified, \
               conduitCertificate, isSystemAgent, isDisabled, isAdmin, isEmailVerified, isApproved, \
               accountSecret, isEnrolledInMultiFactor, isMailingList) VALUES \
             ('PHID-USER-bob', 'bob', 'Bob', 1, 1, 'c', 0, 0, 0, 1, 1, 's', 0, 0), \
             ('PHID-USER-alice', 'alice', 'Alice', 1, 1, 'c', 0, 0, 0, 1, 1, 's', 0, 0); \
             INSERT INTO `{{ns}}_conduit`.conduit_token \
               (objectPHID, tokenType, token, expires, dateCreated, dateModified) VALUES \
             ('PHID-USER-bob', 'api', '{BOB}', NULL, 1, 1), \
             ('PHID-USER-alice', 'api', '{ALICE}', NULL, 1, 1); \
             INSERT INTO `{{ns}}_repository`.repository (id, phid, name, callsign, \
               versionControlSystem, details, dateCreated, dateModified, viewPolicy, editPolicy, \
               pushPolicy) VALUES \
             (1, 'PHID-REPO-git', 'Git', NULL, 'git', '{{}}', 1, 1, 'users', 'admin', 'admin'); \
             INSERT INTO `{{ns}}_repository`.repository_path (id, path, pathHash) VALUES \
             (7, '/', MD5('/')); \
             INSERT INTO `{{ns}}_differential`.differential_revision (id, title, phid, status, \
               summary, testPlan, authorPHID, dateCreated, dateModified, attached, mailKey, \
               viewPolicy, editPolicy, repositoryPHID, properties, activeDiffPHID) VALUES \
             (1, 'Open', 'PHID-DREV-1', 'needs-revision', '', '', 'PHID-USER-alice', 1, 1, '{{}}', \
               'k', 'users', 'users', NULL, '{{}}', 'PHID-DIFF-1'), \
             (2, 'Other', 'PHID-DREV-2', 'needs-review', '', '', 'PHID-USER-alice', 1, 1, \
               '{{}}', 'k', 'users', 'users', NULL, '{{}}', 'PHID-DIFF-2'); \
             INSERT INTO `{{ns}}_differential`.differential_reviewer (id, revisionPHID, \
               reviewerPHID, reviewerStatus, dateCreated, dateModified, options, \
               lastActionDiffPHID) VALUES \
             (5, 'PHID-DREV-1', 'PHID-USER-bob', 'rejected', 1, 1, '{{}}', 'PHID-DIFF-1'), \
             (6, 'PHID-DREV-1', 'PHID-USER-carol', 'accepted', 1, 1, '{{}}', 'PHID-DIFF-1'); \
             INSERT INTO `{{ns}}_differential`.differential_diff (id, phid, revisionID, \
               authorPHID, repositoryPHID, sourceControlSystem, sourceControlPath, lintStatus, \
               unitStatus, lineCount, dateCreated, dateModified, viewPolicy) VALUES \
             (1, 'PHID-DIFF-1', 1, 'PHID-USER-alice', NULL, 'git', '/', 0, 0, 1, 1, 1, \
               'PHID-USER-alice'), \
             (2, 'PHID-DIFF-2', 2, 'PHID-USER-alice', NULL, 'git', '/', 0, 0, 1, 1, 1, \
               'PHID-USER-alice'), \
             (101, 'PHID-DIFF-new', NULL, 'PHID-USER-alice', 'PHID-REPO-git', 'git', '/', 0, \
               0, 4, 1, 1, 'PHID-USER-alice'); \
             INSERT INTO `{{ns}}_differential`.differential_changeset (id, diffID, oldFile, \
               filename, awayPaths, changeType, fileType, metadata, oldProperties, \
               newProperties, addLines, delLines, dateCreated, dateModified, phid) VALUES \
             (11, 101, 'README.md', 'README.md', '[]', 2, 1, '{{}}', '{{}}', '{{}}', 2, 1, 1, 1, \
               'PHID-DCNG-11'), \
             (12, 101, NULL, 'docs/a.md', '[]', 1, 1, '{{}}', '{{}}', '{{}}', 1, 0, 1, 1, \
               'PHID-DCNG-12'); \
             INSERT INTO `{{ns}}_differential`.differential_diffproperty (diffID, name, data, \
               dateCreated, dateModified) VALUES \
             (101, 'local:commits', '{{\"aaa\":{{\"commit\":\"aaa\",\"tree\":\"ttt\"}}}}', 1, 1); \
             INSERT INTO `{{ns}}_differential`.differential_viewstate (viewerPHID, objectPHID, \
               viewState, dateCreated, dateModified) VALUES \
             ('PHID-USER-alice', 'PHID-DIFF-new', '{{\"x\":1}}', 1, 1)"
        ))
        .await;
    let context = Context {
        database: test_db.database().clone(),
        config: Config::default(),
        hostname: "web1".to_owned(),
    };
    Some((test_db, context))
}

async fn values(test_db: &TestDatabase, sql: &str) -> Vec<String> {
    let sql = sql.replace("{ns}", test_db.database().namespace());
    phab_db::sqlx::query(&sql)
        .fetch_all(test_db.database().pool())
        .await
        .unwrap_or_else(|error| panic!("{sql}: {error}"))
        .iter()
        .map(|row| phab_db::rows::text(row, "value").expect("a value"))
        .collect()
}

fn answer(response: Response) -> Value {
    let Response::Envelope(Envelope {
        result,
        error_code: None,
        ..
    }) = response
    else {
        panic!("expected an answer");
    };
    result
}

fn creation(extra: &[Value]) -> Value {
    let mut transactions = vec![
        json!({"type": "update", "value": "PHID-DIFF-new"}),
        json!({"type": "title", "value": "Add the docs"}),
        json!({"type": "summary", "value": "Documents it.\n\nSee the guide."}),
        json!({"type": "testPlan", "value": "Read it."}),
    ];
    transactions.extend(extra.iter().cloned());
    json!({"transactions": transactions})
}

#[tokio::test]
async fn creates_a_revision_like_php() {
    let Some((test_db, context)) = setup().await else {
        return;
    };
    let params = creation(&[json!({"type": "reviewers.add", "value": ["PHID-USER-bob"]})]);
    let result = answer(edit(&context, ALICE, params).await);
    assert_eq!(result["object"]["id"], json!(3));
    let phid = result["object"]["phid"].as_str().unwrap_or_default();
    assert!(phid.starts_with("PHID-DREV-"), "{phid}");
    assert_eq!(result["transactions"].as_array().map(Vec::len), Some(6));

    let value = |sql: &'static str| values(&test_db, sql);
    assert_eq!(
        value(
            "SELECT CONCAT_WS(' ', title, status, authorPHID, lineCount, viewPolicy, editPolicy, \
             repositoryPHID, activeDiffPHID, attached, LENGTH(mailKey), properties, summary) AS \
             value FROM `{ns}_differential`.differential_revision WHERE id = 3"
        )
        .await,
        [
            "Add the docs draft PHID-USER-alice 4 users users PHID-REPO-git PHID-DIFF-new [] 40 \
             {\"draft.broadcast\":false,\"lines.added\":3,\"lines.removed\":1} Documents it.\n\n\
             See the guide."
        ]
    );
    assert_eq!(
        value(
            "SELECT CONCAT(revisionID, ' ', dateModified) AS value FROM \
             `{ns}_differential`.differential_diff WHERE id = 101"
        )
        .await,
        ["3 1700000000"]
    );
    let transactions = value(
        "SELECT CONCAT_WS(' ', transactionType, oldValue, newValue, metadata) AS value FROM \
         `{ns}_differential`.differential_transaction ORDER BY id",
    )
    .await;
    let types: Vec<&str> = transactions
        .iter()
        .map(|row| row.split(' ').next().unwrap_or_default())
        .collect();
    assert_eq!(
        types,
        [
            "core:create",
            "differential:update",
            "differential.revision.title",
            "differential.revision.summary",
            "differential.revision.testplan",
            "differential.revision.reviewers",
        ]
    );
    assert!(
        transactions[0]
            .starts_with("core:create null null {\"core.create\":true,\"core.groupID\":"),
        "{}",
        transactions[0]
    );
    assert!(
        transactions[1].starts_with("differential:update null \"PHID-DIFF-new\" {\"core.create\""),
        "{}",
        transactions[1]
    );
    // The new files' paths, newest changeset first, after the known root.
    assert_eq!(
        value(
            "SELECT CONCAT(a.repositoryID, ' ', p.path) AS value FROM \
             `{ns}_differential`.differential_affectedpath a JOIN \
             `{ns}_repository`.repository_path p ON p.id = a.pathID WHERE a.revisionID = 3 \
             ORDER BY p.id"
        )
        .await,
        ["1 /", "1 /docs/a.md", "1 /docs", "1 /README.md"]
    );
    assert_eq!(
        value(
            "SELECT CONCAT(type, ' ', TRIM(TRAILING '\\0' FROM hash)) AS value FROM \
             `{ns}_differential`.differential_revisionhash WHERE revisionID = 3 ORDER BY type"
        )
        .await,
        ["gtcm aaa", "gttr ttt"]
    );
    assert_eq!(
        value(
            "SELECT CONCAT(viewerPHID, ' ', viewState) AS value FROM \
             `{ns}_differential`.differential_viewstate WHERE objectPHID LIKE 'PHID-DREV-%'"
        )
        .await,
        ["PHID-USER-alice {\"x\":1}"]
    );
    assert_eq!(
        value(
            "SELECT CONCAT(reviewerPHID, ' ', reviewerStatus) AS value FROM \
             `{ns}_differential`.differential_reviewer WHERE revisionPHID LIKE 'PHID-DREV-%' \
             AND revisionPHID NOT IN ('PHID-DREV-1', 'PHID-DREV-2')"
        )
        .await,
        ["PHID-USER-bob added"]
    );
    check_new_object_task(&test_db, "D3").await;
}

/// The last task is the publish task of the new revision `monogram`,
/// which mails no one.
async fn check_new_object_task(test_db: &TestDatabase, monogram: &str) {
    let task = values(
        test_db,
        "SELECT CAST(data AS CHAR) AS value FROM `{ns}_worker`.worker_taskdata ORDER BY id \
         DESC LIMIT 1",
    )
    .await;
    let data: Value = serde_json::from_str(&task[0]).expect("JSON task data");
    assert_eq!(data["state"]["isNewObject"], json!(true));
    let stamps = data["state"]["mailStamps"].as_array().expect("stamps");
    let stamp = |key: &str| {
        stamps
            .iter()
            .find(|stamp| stamp["key"] == key)
            .map(|stamp| stamp["value"].clone())
    };
    assert_eq!(stamp("monogram"), Some(json!(monogram)));
    assert_eq!(stamp("new"), Some(json!(true)));
    assert_eq!(data["state"]["mailToPHIDs"], json!([]));
}

#[tokio::test]
async fn updates_the_diff_like_php() {
    let Some((test_db, context)) = setup().await else {
        return;
    };
    let params = json!({
        "objectIdentifier": "D1",
        "transactions": [{"type": "update", "value": "PHID-DIFF-new"}],
    });
    let result = answer(edit(&context, ALICE, params).await);
    assert_eq!(result["transactions"].as_array().map(Vec::len), Some(2));

    let value = |sql: &'static str| values(&test_db, sql);
    // Back to review; Bob's rejection is voided, Carol's sticky accept
    // stays, so the status stays.
    assert_eq!(
        value(
            "SELECT CONCAT_WS(' ', status, lineCount, repositoryPHID, activeDiffPHID, \
             properties) AS value FROM `{ns}_differential`.differential_revision WHERE id = 1"
        )
        .await,
        ["needs-review 4 PHID-REPO-git PHID-DIFF-new {\"lines.added\":3,\"lines.removed\":1}"]
    );
    assert_eq!(
        value(
            "SELECT CONCAT_WS(' ', transactionType, oldValue, newValue, metadata) AS value FROM \
             `{ns}_differential`.differential_transaction ORDER BY id"
        )
        .await
        .iter()
        .map(|row| row.split(" {").next().unwrap_or_default().to_owned())
        .collect::<Vec<_>>(),
        [
            "differential:update \"PHID-DIFF-1\" \"PHID-DIFF-new\"",
            "differential.revision.void false",
        ]
    );
    assert_eq!(
        value(
            "SELECT CONCAT(newValue, ' ', metadata) AS value FROM \
             `{ns}_differential`.differential_transaction WHERE transactionType = \
             'differential.revision.void'"
        )
        .await[0]
            .split(",\"core.groupID\"")
            .next(),
        Some("{\"5\":\"PHID-USER-bob\"} {\"void.force\":[]")
    );
    assert_eq!(
        value(
            "SELECT CONCAT(reviewerPHID, ' ', COALESCE(voidedPHID, '-')) AS value FROM \
             `{ns}_differential`.differential_reviewer ORDER BY id"
        )
        .await,
        ["PHID-USER-bob PHID-USER-alice", "PHID-USER-carol -"]
    );
    assert_eq!(
        value(
            "SELECT CAST(revisionID AS CHAR) AS value FROM `{ns}_differential`.differential_diff \
             WHERE id = 101"
        )
        .await,
        ["1"]
    );
    assert_eq!(
        value(
            "SELECT CAST(COUNT(*) AS CHAR) AS value FROM \
             `{ns}_differential`.differential_affectedpath WHERE revisionID = 1"
        )
        .await,
        ["4"]
    );
}

/// The type, old and new values of the transactions of `phid`, without the
/// metadata's group.
async fn transactions_of(test_db: &TestDatabase, phid: &str) -> Vec<String> {
    let sql = format!(
        "SELECT CONCAT_WS(' ', transactionType, oldValue, newValue, metadata) AS value FROM \
         `{{ns}}_differential`.differential_transaction WHERE objectPHID = '{phid}' ORDER BY id"
    );
    values(test_db, &sql)
        .await
        .iter()
        .map(|row| {
            let end = row
                .find(",\"core.groupID\"")
                .or_else(|| row.find("\"core.groupID\""))
                .unwrap_or(row.len());
            row[..end].to_owned()
        })
        .collect()
}

/// moz-phab's `create_revision()`, by an administrator (whose bug ID PHP
/// doesn't check with BMO): an empty summary (no effect), a blocking
/// reviewer, the bug ID, then the diff.
#[tokio::test]
async fn creates_revisions_like_moz_phab() {
    let Some((test_db, context)) = setup().await else {
        return;
    };
    test_db
        .execute("UPDATE `{ns}_user`.user SET isAdmin = 1 WHERE userName = 'alice'")
        .await;
    let params = json!({"transactions": [
        {"type": "title", "value": "Bug 1002 - Fabrique contract change r=bob!"},
        {"type": "summary", "value": ""},
        {"type": "testPlan", "value": "Ran the contract."},
        {"type": "reviewers.set", "value": ["blocking(PHID-USER-bob)"]},
        {"type": "bugzilla.bug-id", "value": "1002"},
        {"type": "update", "value": "PHID-DIFF-new"},
    ]});
    let result = answer(edit(&context, ALICE, params).await);
    let phid = result["object"]["phid"].as_str().unwrap_or_default();
    assert_eq!(result["transactions"].as_array().map(Vec::len), Some(6));
    let rows = transactions_of(&test_db, phid).await;
    let types: Vec<&str> = rows
        .iter()
        .map(|row| row.split(' ').next().unwrap_or_default())
        .collect();
    assert_eq!(
        types,
        [
            "core:create",
            "differential.revision.title",
            "differential.revision.testplan",
            "differential.revision.reviewers",
            "core:customfield",
            "differential:update",
        ]
    );
    assert_eq!(
        rows[4],
        "core:customfield null \"1002\" {\"customfield:key\":\"differential:bugzilla-bug-id\",\
         \"core.create\":true"
    );
    assert_eq!(
        values(
            &test_db,
            "SELECT CONCAT(reviewerPHID, ' ', reviewerStatus) AS value FROM \
             `{ns}_differential`.differential_reviewer WHERE revisionPHID NOT IN \
             ('PHID-DREV-1', 'PHID-DREV-2')"
        )
        .await,
        ["PHID-USER-bob blocking"]
    );
    assert_eq!(
        values(
            &test_db,
            "SELECT CONCAT_WS(' ', status, summary = '') AS value FROM \
             `{ns}_differential`.differential_revision WHERE id = 3"
        )
        .await,
        ["draft 1"]
    );
}

/// moz-phab's stacks: a new revision with its parent, last.
#[tokio::test]
async fn creates_revisions_with_parents() {
    let Some((test_db, context)) = setup().await else {
        return;
    };
    let params = creation(&[json!({"type": "parents.add", "value": ["PHID-DREV-2"]})]);
    let result = answer(edit(&context, ALICE, params).await);
    let phid = result["object"]["phid"].as_str().unwrap_or_default();
    assert_eq!(result["transactions"].as_array().map(Vec::len), Some(6));
    let rows = transactions_of(&test_db, phid).await;
    assert_eq!(
        rows.last().map(String::as_str),
        Some("core:edge [] [\"PHID-DREV-2\"] {\"edge:type\":5,\"core.create\":true")
    );
    assert_eq!(
        transactions_of(&test_db, "PHID-DREV-2").await,
        [format!("core:edge [] [\"{phid}\"] {{\"edge:type\":6")]
    );
    let sql = format!(
        "SELECT CONCAT_WS(' ', src = '{phid}', type, dst = '{phid}') AS value FROM \
         `{{ns}}_differential`.edge WHERE src = '{phid}' OR dst = '{phid}' ORDER BY type"
    );
    assert_eq!(values(&test_db, &sql).await, ["1 5 0", "0 6 1"]);

    // Children, and parents before other transactions, are left to PHP
    // when valid; with the diff attached now, PHP's validation error, to
    // which the stack edges add nothing (a cycle is the edge editor's
    // exception, after validation).
    for params in [
        creation(&[json!({"type": "children.add", "value": ["PHID-DREV-2"]})]),
        json!({"transactions": [
            {"type": "parents.add", "value": ["PHID-DREV-2"]},
            {"type": "update", "value": "PHID-DIFF-new"},
            {"type": "title", "value": "T"},
            {"type": "testPlan", "value": "P"},
        ]}),
    ] {
        let Response::Envelope(envelope) = edit(&context, ALICE, params.clone()).await else {
            panic!("{params}");
        };
        assert_eq!(
            envelope.error_info.as_deref(),
            Some(
                "Validation errors:\n  - You can not update this revision with the specified \
                 diff (\"PHID-DIFF-new\") because the diff is already attached to another \
                 revision."
            ),
            "{params}"
        );
    }
}

/// The merge conflict rechecks of a new revision on top of D2, in a
/// checked repository: the parent's inverse edit runs first
/// (`didCommitTransactions()`), and its `queueChecks()` lists D2 and the
/// new revision above it as `DifferentialRevisionQuery` orders them,
/// latest `dateModified` first, then highest ID: both were saved in the
/// same second, so the new revision comes first. Then the new revision's
/// own `queueCheck()` of its diff. (PHP lists D2 first when its inverse
/// edit is saved a second later than the new revision: a race of PHP's,
/// which `--sides php,php` shows on `mozphab.json`.)
#[tokio::test]
async fn queues_the_merge_checks_of_new_revisions_like_php() {
    let Some((test_db, mut context)) = setup().await else {
        return;
    };
    if let Value::Object(map) = json!({
        "merge.conflict.enabled": true,
        "merge.conflict.repository-phids": ["PHID-REPO-git"],
    }) {
        context.config.push_layer("test", map);
    }
    test_db
        .execute(
            "UPDATE `{ns}_differential`.differential_revision \
             SET repositoryPHID = 'PHID-REPO-git' WHERE id = 2",
        )
        .await;
    let params = creation(&[json!({"type": "parents.add", "value": ["PHID-DREV-2"]})]);
    let result = answer(edit(&context, ALICE, params).await);
    let phid = result["object"]["phid"].as_str().unwrap_or_default();
    let sql = "SELECT CONCAT_WS(' ', task.objectPHID, data.data) AS value \
               FROM `{ns}_worker`.worker_activetask task \
               JOIN `{ns}_worker`.worker_taskdata data ON data.id = task.dataID \
               WHERE task.taskClass = 'RevisionMergeConflictWorker' ORDER BY task.id";
    let check = |revision: &str, diff: &str| {
        format!("{revision} {{\"revisionPHID\":\"{revision}\",\"diffPHID\":\"{diff}\"}}")
    };
    assert_eq!(
        values(&test_db, sql).await,
        [
            check(phid, "PHID-DIFF-new"),
            check("PHID-DREV-2", "PHID-DIFF-2"),
            check(phid, "PHID-DIFF-new"),
        ]
    );
}

/// The merge conflict rechecks of a new revision whose summary says
/// "Depends on D2", as `create-alice.json` creates one on D1: D2 has a
/// child already, saved after the edit (`dateModified` in the future).
/// The parent's inverse edit runs first (`didCommitTransactions()`), and
/// its `queueChecks()` lists D2 and the revisions above it as
/// `DifferentialRevisionQuery` orders them: latest `dateModified` first,
/// then highest ID, never by PHID. With D2's PHID before and after any
/// PHID the new revision gets, the order is the same: the child, then the
/// new revision and D2 (saved in the same second, the new revision has
/// the higher ID), then the new revision's own check of its diff.
#[tokio::test]
async fn orders_the_merge_checks_of_a_new_dependent_revision_whatever_the_phids() {
    for parent in [
        "PHID-DREV-00000000000000000000",
        "PHID-DREV-zzzzzzzzzzzzzzzzzzzz",
    ] {
        let Some((test_db, mut context)) = setup().await else {
            return;
        };
        if let Value::Object(map) = json!({
            "merge.conflict.enabled": true,
            "merge.conflict.repository-phids": ["PHID-REPO-git"],
        }) {
            context.config.push_layer("test", map);
        }
        test_db
            .execute(&format!(
                "UPDATE `{{ns}}_differential`.differential_revision \
                 SET repositoryPHID = 'PHID-REPO-git', phid = '{parent}' WHERE id = 2; \
                 UPDATE `{{ns}}_differential`.differential_reviewer \
                 SET revisionPHID = '{parent}' WHERE revisionPHID = 'PHID-DREV-2'; \
                 INSERT INTO `{{ns}}_differential`.differential_revision (id, title, phid, \
                   status, summary, testPlan, authorPHID, dateCreated, dateModified, attached, \
                   mailKey, viewPolicy, editPolicy, repositoryPHID, properties, \
                   activeDiffPHID) VALUES \
                 (3, 'Child', 'PHID-DREV-child', 'needs-review', '', '', 'PHID-USER-alice', 1, \
                   2000000000, '{{}}', 'k', 'users', 'users', 'PHID-REPO-git', '{{}}', \
                   'PHID-DIFF-3'); \
                 INSERT INTO `{{ns}}_differential`.differential_diff (id, phid, revisionID, \
                   authorPHID, repositoryPHID, sourceControlSystem, sourceControlPath, \
                   lintStatus, unitStatus, lineCount, dateCreated, dateModified, viewPolicy) \
                   VALUES (3, 'PHID-DIFF-3', 3, 'PHID-USER-alice', 'PHID-REPO-git', 'git', '/', \
                   0, 0, 1, 1, 1, 'PHID-USER-alice'); \
                 INSERT INTO `{{ns}}_differential`.edge (src, type, dst, dateCreated, seq) \
                   VALUES ('{parent}', 6, 'PHID-DREV-child', 1, 0), \
                   ('PHID-DREV-child', 5, '{parent}', 1, 0)"
            ))
            .await;
        let params = json!({"transactions": [
            {"type": "update", "value": "PHID-DIFF-new"},
            {"type": "title", "value": "Child"},
            {"type": "summary", "value": "Depends on D2"},
            {"type": "testPlan", "value": "None."},
        ]});
        let result = answer(edit(&context, ALICE, params).await);
        let phid = result["object"]["phid"].as_str().unwrap_or_default();
        assert_eq!(result["object"]["id"], json!(4), "{parent}");
        assert_eq!(
            transactions_of(&test_db, parent).await,
            [format!("core:edge [] [\"{phid}\"] {{\"edge:type\":6")],
            "{parent}"
        );
        let sql = "SELECT CONCAT_WS(' ', task.objectPHID, data.data) AS value \
                   FROM `{ns}_worker`.worker_activetask task \
                   JOIN `{ns}_worker`.worker_taskdata data ON data.id = task.dataID \
                   WHERE task.taskClass = 'RevisionMergeConflictWorker' ORDER BY task.id";
        let check = |revision: &str, diff: &str| {
            format!("{revision} {{\"revisionPHID\":\"{revision}\",\"diffPHID\":\"{diff}\"}}")
        };
        assert_eq!(
            values(&test_db, sql).await,
            [
                check("PHID-DREV-child", "PHID-DIFF-3"),
                check(phid, "PHID-DIFF-new"),
                check(parent, "PHID-DIFF-2"),
                check(phid, "PHID-DIFF-new"),
            ],
            "{parent}"
        );
    }
}

/// A new revision's summary and test plan with a mention, a dependency
/// and a reference: the subscription of the mentioned user, then the
/// "depends on" edge, then the mention edge, after the fields
/// (`expandSupportTransactions()`), and the inverse edits.
#[tokio::test]
async fn creates_revisions_with_remarkup_effects() {
    let Some((test_db, context)) = setup().await else {
        return;
    };
    let params = json!({"transactions": [
        {"type": "title", "value": "Bug 1002 - Mentions"},
        {"type": "summary", "value": "Ask @bob.\n\nDepends on D2"},
        {"type": "testPlan", "value": "See D1 and D2."},
        {"type": "reviewers.set", "value": ["PHID-USER-bob"]},
        {"type": "update", "value": "PHID-DIFF-new"},
    ]});
    let result = answer(edit(&context, ALICE, params).await);
    let phid = result["object"]["phid"].as_str().unwrap_or_default();
    assert_eq!(result["transactions"].as_array().map(Vec::len), Some(9));
    let rows = transactions_of(&test_db, phid).await;
    assert_eq!(
        rows,
        [
            "core:create null null {\"core.create\":true".to_owned(),
            "differential.revision.title \"\" \"Bug 1002 - Mentions\" {\"core.create\":true"
                .to_owned(),
            "differential.revision.summary \"\" \"Ask @bob.\\n\\nDepends on D2\" \
             {\"core.create\":true"
                .to_owned(),
            "differential.revision.testplan \"\" \"See D1 and D2.\" {\"core.create\":true"
                .to_owned(),
            "differential.revision.reviewers [] {\"PHID-USER-bob\":\"added\"} \
             {\"core.create\":true"
                .to_owned(),
            // Bob reviews it once the reviewers apply, after the mentions.
            "differential:update null \"PHID-DIFF-new\" {\"core.create\":true".to_owned(),
            "core:subscribers [] [\"PHID-USER-bob\"] {\"core.create\":true".to_owned(),
            "core:edge [] [\"PHID-DREV-2\"] {\"edge:type\":5,\"core.create\":true".to_owned(),
            "core:edge [] [\"PHID-DREV-1\"] {\"edge:type\":52,\"core.create\":true".to_owned(),
        ]
    );
    assert_eq!(
        transactions_of(&test_db, "PHID-DREV-2").await,
        [format!("core:edge [] [\"{phid}\"] {{\"edge:type\":6")]
    );
    assert_eq!(
        transactions_of(&test_db, "PHID-DREV-1").await,
        [format!("core:edge [] [\"{phid}\"] {{\"edge:type\":51")]
    );
    let sql = format!(
        "SELECT CONCAT_WS(' ', src = '{phid}', type, dst = '{phid}') AS value FROM \
         `{{ns}}_differential`.edge WHERE src = '{phid}' OR dst = '{phid}' ORDER BY type, src"
    );
    assert_eq!(
        values(&test_db, &sql).await,
        ["1 5 0", "0 6 1", "1 21 0", "0 51 1", "1 52 0"]
    );
}

/// moz-phab's stacks with a mention: the parents' edge, "Plan Changes",
/// then the subscription and the mention's edge.
#[tokio::test]
async fn creates_stacked_revisions_with_mentions() {
    let Some((test_db, context)) = setup().await else {
        return;
    };
    let params = json!({"transactions": [
        {"type": "update", "value": "PHID-DIFF-new"},
        {"type": "title", "value": "Add the docs"},
        {"type": "summary", "value": "Ask @bob about D1."},
        {"type": "testPlan", "value": "Read it."},
        {"type": "parents.set", "value": ["PHID-DREV-2"]},
        {"type": "plan-changes", "value": true},
    ]});
    let result = answer(edit(&context, ALICE, params).await);
    let phid = result["object"]["phid"].as_str().unwrap_or_default();
    let rows = transactions_of(&test_db, phid).await;
    let types: Vec<&str> = rows
        .iter()
        .map(|row| row.split(" {").next().unwrap_or_default())
        .collect();
    assert_eq!(
        types,
        [
            "core:create null null",
            "differential:update null \"PHID-DIFF-new\"",
            "differential.revision.title \"\" \"Add the docs\"",
            "differential.revision.summary \"\" \"Ask @bob about D1.\"",
            "differential.revision.testplan \"\" \"Read it.\"",
            "core:edge [] [\"PHID-DREV-2\"]",
            "differential.revision.plan false true",
            "core:subscribers [] [\"PHID-USER-bob\"]",
            "core:edge [] [\"PHID-DREV-1\"]",
        ]
    );
}

/// moz-phab's `update_revision()` of a revision which isn't under review:
/// unchanged fields, the new diff, then "Request Review". Each voids the
/// reviews as they were before the edit.
#[tokio::test]
async fn updates_and_requests_review_like_moz_phab() {
    let Some((test_db, context)) = setup().await else {
        return;
    };
    let params = json!({
        "objectIdentifier": 1,
        "transactions": [
            {"type": "title", "value": "Open"},
            {"type": "summary", "value": ""},
            {"type": "update", "value": "PHID-DIFF-new"},
            {"type": "request-review", "value": true},
        ],
    });
    let result = answer(edit(&context, ALICE, params).await);
    assert_eq!(result["transactions"].as_array().map(Vec::len), Some(4));
    assert_eq!(
        transactions_of(&test_db, "PHID-DREV-1").await,
        [
            "differential:update \"PHID-DIFF-1\" \"PHID-DIFF-new\" {",
            "differential.revision.void false {\"5\":\"PHID-USER-bob\"} {\"void.force\":[]",
            "differential.revision.request false true {",
            "differential.revision.void false {\"5\":\"PHID-USER-bob\",\"6\":\"PHID-USER-carol\"} \
             {\"void.force\":[\"accepted\"]",
        ]
    );
    assert_eq!(
        values(
            &test_db,
            "SELECT CONCAT_WS(' ', status, properties) AS value FROM \
             `{ns}_differential`.differential_revision WHERE id = 1"
        )
        .await,
        ["needs-review {\"lines.added\":3,\"lines.removed\":1,\"draft.broadcast\":true}"]
    );
    assert_eq!(
        values(
            &test_db,
            "SELECT CONCAT(reviewerPHID, ' ', COALESCE(voidedPHID, '-')) AS value FROM \
             `{ns}_differential`.differential_reviewer ORDER BY id"
        )
        .await,
        [
            "PHID-USER-bob PHID-USER-alice",
            "PHID-USER-carol PHID-USER-alice"
        ]
    );
}

/// The same of a draft, which the author's request publishes for the
/// first time.
#[tokio::test]
async fn publishes_drafts_like_moz_phab() {
    let Some((test_db, context)) = setup().await else {
        return;
    };
    test_db
        .execute(
            "UPDATE `{ns}_differential`.differential_revision SET status = 'draft', \
             properties = '{\"draft.broadcast\":false}' WHERE id = 1; \
             DELETE FROM `{ns}_differential`.differential_reviewer WHERE id = 6; \
             UPDATE `{ns}_differential`.differential_reviewer SET reviewerStatus = 'added' \
             WHERE id = 5",
        )
        .await;
    let params = json!({
        "objectIdentifier": 1,
        "transactions": [
            {"type": "update", "value": "PHID-DIFF-new"},
            {"type": "request-review", "value": true},
        ],
    });
    let result = answer(edit(&context, ALICE, params).await);
    assert_eq!(result["transactions"].as_array().map(Vec::len), Some(2));
    assert_eq!(
        transactions_of(&test_db, "PHID-DREV-1").await,
        [
            "differential:update \"PHID-DIFF-1\" \"PHID-DIFF-new\" {",
            "differential.revision.request false true {\"promotion.source\":\"author\"",
        ]
    );
    assert_eq!(
        values(
            &test_db,
            "SELECT CONCAT_WS(' ', status, properties) AS value FROM \
             `{ns}_differential`.differential_revision WHERE id = 1"
        )
        .await,
        ["needs-review {\"draft.broadcast\":true,\"lines.added\":3,\"lines.removed\":1}"]
    );
    let task = values(
        &test_db,
        "SELECT CAST(data AS CHAR) AS value FROM `{ns}_worker`.worker_taskdata ORDER BY id \
         DESC LIMIT 1",
    )
    .await;
    let data: Value = serde_json::from_str(&task[0]).expect("JSON task data");
    assert_eq!(data["state"]["custom"]["firstBroadcast"], json!(true));
    assert_eq!(
        data["state"]["mailToPHIDs"],
        json!(["PHID-USER-alice", "PHID-USER-bob"])
    );
}

/// The status, the properties and the `revision-status` mail stamp of the
/// revision `id`, and the types of its transactions with their values.
async fn revision_state(test_db: &TestDatabase, id: i64) -> (String, Vec<String>, Value) {
    let sql = format!(
        "SELECT CONCAT_WS(' ', phid, status, properties) AS value FROM \
         `{{ns}}_differential`.differential_revision WHERE id = {id}"
    );
    let row = values(test_db, &sql).await.remove(0);
    let (phid, state) = row.split_once(' ').unwrap_or_default();
    let tasks = values(
        test_db,
        "SELECT CAST(data AS CHAR) AS value FROM `{ns}_worker`.worker_taskdata ORDER BY id \
         DESC",
    )
    .await;
    let data: Value = tasks
        .iter()
        .map(|task| serde_json::from_str::<Value>(task).expect("JSON task data"))
        .find(|data| data["objectPHID"] == phid)
        .expect("the revision's publish task");
    let stamps = data["state"]["mailStamps"].as_array().expect("stamps");
    let stamp = stamps
        .iter()
        .find(|stamp| stamp["key"] == "revision-status")
        .map(|stamp| stamp["value"].clone());
    assert_eq!(
        stamp.as_ref().and_then(Value::as_str),
        state.split(' ').next()
    );
    (
        state.to_owned(),
        transactions_of(test_db, phid).await,
        data["state"].clone(),
    )
}

/// moz-phab's `--wip` creations: "Plan Changes" last, after the diff and
/// the parents, with or without reviewers. The draft's changes are planned; it
/// still doesn't broadcast.
#[tokio::test]
async fn creates_wip_revisions_like_moz_phab() {
    let Some((test_db, context)) = setup().await else {
        return;
    };
    let plan = json!({"type": "plan-changes", "value": true});
    let params = json!({"transactions": [
        {"type": "title", "value": "Bug 1002 - WIP"},
        {"type": "summary", "value": ""},
        {"type": "testPlan", "value": "Ran the contract."},
        {"type": "update", "value": "PHID-DIFF-new"},
        {"type": "parents.add", "value": ["PHID-DREV-2"]},
        plan,
    ]});
    let result = answer(edit(&context, ALICE, params).await);
    assert_eq!(result["object"]["id"], json!(3));
    let (state, transactions, task) = revision_state(&test_db, 3).await;
    assert_eq!(
        state,
        "changes-planned {\"draft.broadcast\":false,\"lines.added\":3,\"lines.removed\":1}"
    );
    let types: Vec<&str> = transactions
        .iter()
        .map(|row| row.split(' ').next().unwrap_or_default())
        .collect();
    assert_eq!(
        types,
        [
            "core:create",
            "differential.revision.title",
            "differential.revision.testplan",
            "differential:update",
            "core:edge",
            "differential.revision.plan",
        ]
    );
    assert_eq!(
        transactions[5],
        "differential.revision.plan false true {\"core.create\":true"
    );
    assert_eq!(task["mailToPHIDs"], json!([]));
    assert_eq!(
        result["transactions"].as_array().map(Vec::len),
        Some(types.len())
    );

    // Without parents.
    test_db
        .execute(
            "UPDATE `{ns}_differential`.differential_diff SET revisionID = NULL WHERE id = 101",
        )
        .await;
    let params = creation(std::slice::from_ref(&plan));
    answer(edit(&context, ALICE, params).await);
    let (state, transactions, _) = revision_state(&test_db, 4).await;
    assert!(state.starts_with("changes-planned "), "{state}");
    assert!(
        transactions
            .last()
            .is_some_and(|row| row.starts_with("differential.revision.plan false true")),
        "{transactions:?}"
    );

    // "Plan Changes" before the parents is left to PHP.
    test_db
        .execute(
            "UPDATE `{ns}_differential`.differential_diff SET revisionID = NULL WHERE id = 101",
        )
        .await;
    let params = creation(&[
        plan.clone(),
        json!({"type": "parents.add", "value": ["PHID-DREV-2"]}),
    ]);
    assert!(
        matches!(
            edit(&context, ALICE, params.clone()).await,
            Response::Fallback(_)
        ),
        "{params}"
    );

    // With reviewers: the new revision's changes are planned, its reviewers
    // added.
    let params = creation(&[
        json!({"type": "reviewers.add", "value": ["PHID-USER-bob"]}),
        plan.clone(),
    ]);
    answer(edit(&context, ALICE, params).await);
    let (state, transactions, _) = revision_state(&test_db, 5).await;
    assert!(state.starts_with("changes-planned "), "{state}");
    assert!(
        transactions
            .iter()
            .any(|row| row.starts_with("differential.revision.reviewers")),
        "{transactions:?}"
    );
}

/// moz-phab's `--wip` update of a revision whose changes aren't planned:
/// the new diff first (D1 needed revision: it asks for review again and
/// voids Bob's rejection), then "Plan Changes".
#[tokio::test]
async fn updates_wip_revisions_like_moz_phab() {
    let Some((test_db, context)) = setup().await else {
        return;
    };
    let params = json!({
        "objectIdentifier": 1,
        "transactions": [
            {"type": "title", "value": "Open"},
            {"type": "summary", "value": ""},
            {"type": "testPlan", "value": "Ran it."},
            {"type": "update", "value": "PHID-DIFF-new"},
            {"type": "plan-changes", "value": true},
        ],
    });
    let result = answer(edit(&context, ALICE, params.clone()).await);
    assert_eq!(result["transactions"].as_array().map(Vec::len), Some(4));
    let (state, transactions, _) = revision_state(&test_db, 1).await;
    assert_eq!(
        state,
        "changes-planned {\"lines.added\":3,\"lines.removed\":1}"
    );
    assert_eq!(
        transactions,
        [
            "differential.revision.testplan \"\" \"Ran it.\" {",
            "differential:update \"PHID-DIFF-1\" \"PHID-DIFF-new\" {",
            "differential.revision.void false {\"5\":\"PHID-USER-bob\"} {\"void.force\":[]",
            "differential.revision.plan false true {",
        ]
    );

    // Changes planned already: PHP refuses (with the text of "Request
    // Review"); moz-phab plans them in a second call.
    test_db
        .execute(
            "UPDATE `{ns}_differential`.differential_diff SET revisionID = NULL WHERE id = 101",
        )
        .await;
    assert_eq!(
        edit(&context, ALICE, params).await,
        Response::Envelope(Envelope::error(
            "ERR-CONDUIT-CORE",
            "Validation errors:\n  - You can not request review of this revision because this \
             revision is already under review and the action would have no effect."
        ))
    );
}

/// The same of a draft, through the API (PHI346), and the next submit
/// without `--wip`, which requests review of the revision whose changes
/// were planned before it ever broadcast: it broadcasts for the first
/// time, without a promotion.
#[tokio::test]
async fn plans_changes_to_drafts_like_moz_phab() {
    let Some((test_db, context)) = setup().await else {
        return;
    };
    test_db
        .execute(
            "UPDATE `{ns}_differential`.differential_revision SET status = 'draft', \
             properties = '{\"draft.broadcast\":false}' WHERE id = 1; \
             DELETE FROM `{ns}_differential`.differential_reviewer WHERE id = 6; \
             UPDATE `{ns}_differential`.differential_reviewer SET reviewerStatus = 'added' \
             WHERE id = 5",
        )
        .await;
    let params = json!({
        "objectIdentifier": 1,
        "transactions": [
            {"type": "update", "value": "PHID-DIFF-new"},
            {"type": "plan-changes", "value": true},
        ],
    });
    answer(edit(&context, ALICE, params).await);
    let (state, transactions, task) = revision_state(&test_db, 1).await;
    assert_eq!(
        state,
        "changes-planned {\"draft.broadcast\":false,\"lines.added\":3,\"lines.removed\":1}"
    );
    assert_eq!(
        transactions,
        [
            "differential:update \"PHID-DIFF-1\" \"PHID-DIFF-new\" {",
            "differential.revision.plan false true {",
        ]
    );
    assert_eq!(task["mailToPHIDs"], json!([]));

    test_db
        .execute(
            "UPDATE `{ns}_differential`.differential_diff SET revisionID = NULL WHERE id = 101; \
             UPDATE `{ns}_differential`.differential_revision SET activeDiffPHID = 'PHID-DIFF-1' \
             WHERE id = 1",
        )
        .await;
    let params = json!({
        "objectIdentifier": 1,
        "transactions": [
            {"type": "update", "value": "PHID-DIFF-new"},
            {"type": "request-review", "value": true},
        ],
    });
    answer(edit(&context, ALICE, params).await);
    let (state, transactions, task) = revision_state(&test_db, 1).await;
    assert_eq!(
        state,
        "needs-review {\"draft.broadcast\":true,\"lines.added\":3,\"lines.removed\":1}"
    );
    assert_eq!(
        transactions[2..],
        [
            "differential:update \"PHID-DIFF-1\" \"PHID-DIFF-new\" {",
            "differential.revision.request false true {",
        ]
    );
    assert_eq!(task["custom"]["firstBroadcast"], json!(true));
    assert_eq!(
        task["mailToPHIDs"],
        json!(["PHID-USER-alice", "PHID-USER-bob"])
    );
}

#[tokio::test]
async fn leaves_the_rest_to_php() {
    let Some((test_db, context)) = setup().await else {
        return;
    };
    let update = |diff: &str| json!({"type": "update", "value": diff});
    let title = "Revisions must have a title.";
    let refusals = [
        // Attached to another revision.
        (
            json!({"objectIdentifier": "D1", "transactions": [update("PHID-DIFF-2")]}),
            "You can not update this revision with the specified diff (\"PHID-DIFF-2\") because \
             the diff is already attached to another revision.",
        ),
        // An update with a review of one's own revision.
        (
            json!({"objectIdentifier": "D1", "transactions": [
                update("PHID-DIFF-new"), {"type": "accept", "value": true}]}),
            "You can not accept this revision because you are the revision author. You can \
             only accept revisions you do not own. You can change this behavior by adjusting \
             the \"differential.allow-self-accept\" setting in Config.",
        ),
        // Unknown diffs.
        (
            json!({"objectIdentifier": "D1", "transactions": [update("PHID-DIFF-none")]}),
            "Specified diff (\"PHID-DIFF-none\") does not exist.",
        ),
        // A summary PHP reads as a commit message field.
        (
            json!({"objectIdentifier": "D1", "transactions": [
                {"type": "summary", "value": "Fixes it.\nTest Plan: none"}]}),
            "The value you have entered in \"Summary\" can not be parsed unambiguously when \
             rendered in a commit message. Edit the message so that keywords like \"Summary:\" \
             and \"Test Plan:\" do not appear at the beginning of lines. Parsed keys: testPlan.",
        ),
        // New revisions without a test plan, a diff or a title.
        (
            json!({"transactions": [update("PHID-DIFF-new"), {"type": "title", "value": "T"}]}),
            "You must provide a test plan. Describe the actions you performed to verify the \
             behavior of this change.",
        ),
        (
            json!({"transactions": [{"type": "title", "value": "T"},
                {"type": "testPlan", "value": "P"}]}),
            "You must specify an initial diff when creating a revision.",
        ),
        (
            json!({"transactions": [update("PHID-DIFF-new"),
                {"type": "testPlan", "value": "P"}]}),
            title,
        ),
        // An empty title, the same as a new revision's: PHP validates it
        // all the same.
        (
            json!({"transactions": [update("PHID-DIFF-new"), {"type": "title", "value": ""},
                {"type": "testPlan", "value": "P"}]}),
            title,
        ),
    ];
    for (params, error) in refusals {
        assert_eq!(
            edit(&context, ALICE, params.clone()).await,
            Response::Envelope(Envelope::error(
                "ERR-CONDUIT-CORE",
                format!("Validation errors:\n  - {error}")
            )),
            "{params}"
        );
    }
    let refused = [
        // Files in new revisions, and comments.
        creation(&[json!({"type": "comment", "value": "Hi"})]),
        json!({"transactions": [update("PHID-DIFF-new"), {"type": "title", "value": "T"},
            {"type": "testPlan", "value": "See {F1}."}]}),
    ];
    for params in refused {
        let Response::Envelope(envelope) = edit(&context, ALICE, params.clone()).await else {
            panic!("{params}");
        };
        assert_eq!(
            envelope.error_info.as_deref(),
            Some(
                "Validation errors:\n  - You can not update this revision with the specified \
                 diff (\"PHID-DIFF-new\") because the diff is already attached to another \
                 revision."
            ),
            "{params}"
        );
    }
    // Bob can't see Alice's diff: the policy exception.
    assert_eq!(
        edit(&context, BOB, creation(&[])).await,
        Response::Envelope(Envelope::error(
            "ERR-CONDUIT-CORE",
            "[You Shall Not Pass: Restricted Differential Diff] (Can View) You do not have \
             permission to view this object. // alice (Alice) can take this action. The author \
             of a diff can see it."
        ))
    );
    assert_eq!(
        values(
            &test_db,
            "SELECT CAST(COUNT(*) AS CHAR) AS value FROM \
             `{ns}_differential`.differential_transaction"
        )
        .await,
        ["0"]
    );
}

/// D1's status and properties, and its reviewers: status, void and the
/// diff of their last action.
async fn reviewed_state(test_db: &TestDatabase) -> (Vec<String>, Vec<String>) {
    let revision = values(
        test_db,
        "SELECT CONCAT_WS(' ', status, authorPHID, properties) AS value FROM \
         `{ns}_differential`.differential_revision WHERE id = 1",
    )
    .await;
    let reviewers = values(
        test_db,
        "SELECT CONCAT_WS(' ', reviewerPHID, reviewerStatus, COALESCE(voidedPHID, '-'), \
         COALESCE(lastActionDiffPHID, '-')) AS value FROM \
         `{ns}_differential`.differential_reviewer WHERE revisionPHID = 'PHID-DREV-1' ORDER BY id",
    )
    .await;
    (revision, reviewers)
}

/// A new diff's void applies at its place among the actions, with the
/// reviewers before the edit: a review before it is voided, one after it
/// stands, and both act on the new diff. Carol's accept isn't sticky.
#[tokio::test]
async fn voids_reviews_in_order_with_a_new_diff() {
    let accept = json!({"type": "accept", "value": true});
    let update = json!({"type": "update", "value": "PHID-DIFF-new"});
    let cases = [
        (
            vec![accept.clone(), update.clone()],
            "needs-review",
            "PHID-USER-bob accepted PHID-USER-bob PHID-DIFF-new",
        ),
        (
            vec![update, accept],
            "accepted",
            "PHID-USER-bob accepted - PHID-DIFF-new",
        ),
    ];
    for (transactions, status, bob) in cases {
        let Some((test_db, context)) = setup().await else {
            return;
        };
        test_db
            .execute(
                "UPDATE `{ns}_differential`.differential_diff SET viewPolicy = 'users' WHERE id = \
                 101; UPDATE `{ns}_differential`.differential_reviewer SET options = \
                 '{\"sticky\":false}' WHERE id = 6",
            )
            .await;
        let params = json!({"objectIdentifier": "D1", "transactions": transactions});
        answer(edit(&context, BOB, params).await);
        let (revision, reviewers) = reviewed_state(&test_db).await;
        assert!(
            revision[0].starts_with(&format!("{status} ")),
            "{revision:?}"
        );
        assert_eq!(
            reviewers,
            [bob, "PHID-USER-carol accepted PHID-USER-bob PHID-DIFF-1"]
        );
    }
}

/// "Close" and "Commandeer" with a new diff, in order: the diff's status
/// effect comes before or after closing, and the swap removes the
/// commandeering reviewer whom the void would have voided.
#[tokio::test]
async fn closes_and_commandeers_with_a_new_diff() {
    let Some((test_db, context)) = setup().await else {
        return;
    };
    test_db
        .execute(
            "UPDATE `{ns}_differential`.differential_revision SET status = 'accepted' WHERE id = 1",
        )
        .await;
    let params = json!({"objectIdentifier": "D1", "transactions": [
        {"type": "update", "value": "PHID-DIFF-new"}, {"type": "close", "value": true}]});
    answer(edit(&context, ALICE, params).await);
    let (revision, reviewers) = reviewed_state(&test_db).await;
    assert!(
        revision[0].starts_with("published PHID-USER-alice ")
            && revision[0].contains("\"wasAcceptedBeforeClose\":true"),
        "{revision:?}"
    );
    assert_eq!(
        reviewers,
        [
            "PHID-USER-bob rejected PHID-USER-alice PHID-DIFF-1",
            "PHID-USER-carol accepted - PHID-DIFF-1"
        ]
    );

    let Some((test_db, context)) = setup().await else {
        return;
    };
    test_db
        .execute(
            "UPDATE `{ns}_differential`.differential_diff SET viewPolicy = 'users' WHERE id = 101",
        )
        .await;
    let params = json!({"objectIdentifier": "D1", "transactions": [
        {"type": "commandeer", "value": true}, {"type": "update", "value": "PHID-DIFF-new"}]});
    answer(edit(&context, BOB, params).await);
    let (revision, reviewers) = reviewed_state(&test_db).await;
    // Back to review, then accepted by Carol's sticky accept.
    assert!(
        revision[0].starts_with("accepted PHID-USER-bob "),
        "{revision:?}"
    );
    assert_eq!(
        reviewers,
        [
            "PHID-USER-carol accepted - PHID-DIFF-1",
            "PHID-USER-alice added - -"
        ]
    );
}
