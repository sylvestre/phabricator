//! `DiffusionUpdateObjectAfterCommitWorker` against a throwaway `MySQL`
//! database: the tasks PHP fails for good, the closing of a revision by a
//! commit of the working copy `scripts/seed-dev-git-repo.sh` builds, and
//! what is left to PHP.

// One fixture, many scenarios: creating schemas is slow.
#![allow(clippy::too_many_lines)]

use std::path::Path;

use phab_app_files::mime::MimeCommand;
use phab_core::Config;
use phab_db::testing::TestDatabase;
use phab_db::worker::{Task, schedule_task};
use phab_worker::handlers::update_after_commit::UpdateObjectAfterCommitWorker;
use phab_worker::{Executed, LeaseOwner, Registry, Worker};
use serde_json::{Value, json};

const DATABASES: &[&str] = &[
    "worker",
    "repository",
    "differential",
    "herald",
    "user",
    "project",
    "policy",
    "spaces",
    "audit",
    "file",
    "auth",
    "harbormaster",
];

/// "Add a.txt and a link", and its parent.
const C1: &str = "d61f24fe3e14bb3307532a9bc02968d7462cb336";
const C2: &str = "85948bd7ad4beca2df6fabad0d7f08b90365eff5";

/// The command PHP's answers come from, if this machine has it.
fn mime_command() -> Option<MimeCommand> {
    Path::new("/usr/bin/file")
        .exists()
        .then(|| MimeCommand::parse("/usr/bin/file --brief --mime"))
        .flatten()
}

/// Commit 1 of repository 1, whose working copy is `copy` (C2 when there
/// is one); revision 1, which needs review, with diff 1.
async fn setup(copy: Option<&Path>) -> Option<TestDatabase> {
    let test_db = TestDatabase::create(DATABASES).await?;
    let (path, identifier) = match copy {
        Some(copy) => (format!("'{}/'", copy.display()), C2),
        None => ("NULL".to_owned(), "aaaaaaa111"),
    };
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_auth`.auth_hmackey (keyName, keyValue, dateCreated, \
               dateModified) VALUES ('file.integrity', '00112233445566778899aabbccddeeff', 1, \
               1); \
             INSERT INTO `{{ns}}_repository`.repository (id, phid, name, callsign, \
               versionControlSystem, details, dateCreated, dateModified, viewPolicy, editPolicy, \
               pushPolicy, localPath) VALUES \
             (1, 'PHID-REPO-git', 'Git', NULL, 'git', '{{}}', 1, 1, 'users', 'admin', 'admin', \
               {path}); \
             INSERT INTO `{{ns}}_repository`.repository_commit (id, repositoryID, phid, \
               commitIdentifier, epoch, auditStatus, summary, importStatus, \
               authorIdentityPHID) VALUES \
             (1, 1, 'PHID-CMIT-1', '{identifier}', 1794600100, 'none', 'S1', 1035, \
               'PHID-RIDT-alice'); \
             INSERT INTO `{{ns}}_repository`.repository_commitdata (commitID, authorName, \
               commitMessage, commitDetails) VALUES (1, 'alice', 'Ships', '{{}}'); \
             INSERT INTO `{{ns}}_repository`.repository_identity (id, phid, identityNameHash, \
               identityNameRaw, identityNameEncoding, automaticGuessedUserPHID, \
               manuallySetUserPHID, currentEffectiveUserPHID, dateCreated, dateModified, \
               emailAddress, authorPHID) VALUES \
             (1, 'PHID-RIDT-alice', 'h', 'alice', NULL, NULL, NULL, 'PHID-USER-alice', 1, 1, \
               NULL, 'PHID-APPS-PhabricatorDiffusionApplication'); \
             INSERT INTO `{{ns}}_differential`.differential_revision (id, title, phid, status, \
               summary, testPlan, authorPHID, dateCreated, dateModified, attached, mailKey, \
               viewPolicy, editPolicy, repositoryPHID, properties, activeDiffPHID) VALUES \
             (1, 'Ships', 'PHID-DREV-1', 'needs-review', '', '', 'PHID-USER-alice', 1, 1, '{{}}', \
               'k', 'users', 'users', 'PHID-REPO-git', \
               '{{\"draft.broadcast\":true,\"lines.added\":1,\"lines.removed\":0}}', \
               'PHID-DIFF-1'); \
             INSERT INTO `{{ns}}_differential`.differential_diff (id, phid, revisionID, \
               authorPHID, repositoryPHID, lintStatus, unitStatus, lineCount, dateCreated, \
               dateModified, viewPolicy) VALUES \
             (1, 'PHID-DIFF-1', 1, 'PHID-USER-alice', 'PHID-REPO-git', 0, 0, 1, 1, 1, 'users'); \
             INSERT INTO `{{ns}}_differential`.differential_changeset (id, diffID, oldFile, \
               filename, awayPaths, changeType, fileType, metadata, oldProperties, \
               newProperties, addLines, delLines, dateCreated, dateModified, phid) VALUES \
             (1, 1, 'README', 'README', '[]', 2, 1, '{{}}', '[]', '[]', 1, 0, 1, 1, \
               'PHID-DCNG-1'); \
             INSERT INTO `{{ns}}_differential`.differential_hunk (changesetID, oldOffset, \
               oldLen, newOffset, newLen, dataType, dataEncoding, dataFormat, data, \
               dateCreated, dateModified) VALUES \
             (1, 1, 1, 1, 2, 'text', 'utf8', 'byte', ' Hello\\n+World\\n', 1, 1)"
        ))
        .await;
    Some(test_db)
}

async fn schedule(test_db: &TestDatabase, data: &Value) -> i64 {
    let data = phab_core::php::json_encode(data);
    let database = test_db.database();
    let mut connection = database.pool().acquire().await.unwrap();
    let task = Task {
        class: "DiffusionUpdateObjectAfterCommitWorker",
        data: &data,
        priority: 2000,
        object_phid: None,
    };
    let id = schedule_task(&mut connection, database, task, 1_600_000_000)
        .await
        .unwrap();
    i64::try_from(id).unwrap()
}

/// Runs task `id`; `None` when the handler left it to PHP.
async fn run(test_db: &TestDatabase, id: i64) -> Option<Executed> {
    let mut registry = Registry::default();
    registry.register(UpdateObjectAfterCommitWorker::with_mime(mime_command()));
    let mut config = Config::default();
    if let Value::Object(map) = json!({
        "phabricator.base-uri": "http://phabricator.test/",
        "security.hmac-key": "hmac",
        "storage.mysql-engine.max-size": 8_388_608,
    }) {
        config.push_layer("test", map);
    }
    let worker = Worker::new(
        test_db.database().clone(),
        config,
        registry,
        LeaseOwner::new("rust-test"),
    );
    let ran = worker.work_on(Some(&[id])).await.unwrap()?;
    assert_eq!(ran.id, id);
    Some(ran.outcome.unwrap())
}

/// The values of a query's `value` column, as text.
async fn values(test_db: &TestDatabase, sql: &str) -> Vec<String> {
    let sql = sql.replace("{ns}", test_db.database().namespace());
    phab_db::sqlx::query(&sql)
        .fetch_all(test_db.database().pool())
        .await
        .unwrap()
        .iter()
        .map(|row| {
            phab_db::rows::text(row, "value")
                .or_else(|_| phab_db::rows::int(row, "value").map(|value| value.to_string()))
                .unwrap()
        })
        .collect()
}

fn close_task() -> Value {
    json!({
        "commitPHID": "PHID-CMIT-1",
        "objectPHID": "PHID-DREV-1",
        "properties": {"revisionMatchData": {"usedURI": false}},
    })
}

#[tokio::test]
async fn fails_as_php_does() {
    let Some(test_db) = setup(None).await else {
        return;
    };
    for (data, expected) in [
        (json!({}), "No \"commitPHID\" in task data."),
        (
            json!({"commitPHID": "PHID-CMIT-9"}),
            "Unable to load commit \"PHID-CMIT-9\".",
        ),
        (
            json!({"commitPHID": "PHID-CMIT-1", "objectPHID": ""}),
            "No \"objectPHID\" in task data.",
        ),
        (
            json!({"commitPHID": "PHID-CMIT-1", "objectPHID": "PHID-DREV-9"}),
            "Unable to load object \"PHID-DREV-9\".",
        ),
    ] {
        let id = schedule(&test_db, &data).await;
        match run(&test_db, id).await {
            Some(Executed::FailedPermanently { message, .. }) => assert_eq!(message, expected),
            other => panic!("{data}: {other:?}"),
        }
    }
    test_db.drop_databases().await;
}

#[tokio::test]
async fn leaves_what_is_not_ported_to_php() {
    let Some(test_db) = setup(None).await else {
        return;
    };
    // A commit without a working copy, an object which isn't a revision.
    for data in [
        close_task(),
        json!({"commitPHID": "PHID-CMIT-1", "objectPHID": "PHID-CMIT-1"}),
    ] {
        let id = schedule(&test_db, &data).await;
        assert!(run(&test_db, id).await.is_none(), "{data}");
    }
    test_db.drop_databases().await;
}

#[tokio::test]
async fn closes_revisions_with_commits() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let copy = directory.path().join("2");
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/seed-dev-git-repo.sh");
    let output = std::process::Command::new("sh")
        .arg(script)
        .arg(&copy)
        .output()
        .expect("running seed-dev-git-repo.sh");
    assert!(output.status.success());
    let Some(test_db) = setup(Some(&copy)).await else {
        return;
    };
    if mime_command().is_none() {
        test_db.drop_databases().await;
        return;
    }
    // Builds of the active diff: one concerning, one passed.
    test_db
        .execute(
            "INSERT INTO `{ns}_harbormaster`.harbormaster_buildable (id, phid, buildablePHID, \
               containerPHID, buildableStatus, dateCreated, dateModified, isManualBuildable) \
             VALUES (1, 'PHID-HMBB-1', 'PHID-DIFF-1', 'PHID-DREV-1', 'building', 1, 1, 0); \
             INSERT INTO `{ns}_harbormaster`.harbormaster_buildplan (id, phid, name, planStatus, \
               dateCreated, dateModified, planAutoKey, viewPolicy, editPolicy, properties) VALUES \
             (1, 'PHID-HMCP-1', 'Try', 'active', 1, 1, NULL, 'users', 'admin', '[]'), \
             (2, 'PHID-HMCP-2', 'Lint', 'active', 1, 1, NULL, 'users', 'admin', \
               '{\"behavior.arc-land\":\"never\"}'); \
             INSERT INTO `{ns}_harbormaster`.harbormaster_build (id, phid, buildablePHID, \
               buildPlanPHID, buildStatus, dateCreated, dateModified, buildGeneration, \
               planAutoKey, buildParameters, initiatorPHID) VALUES \
             (1, 'PHID-HMBD-1', 'PHID-HMBB-1', 'PHID-HMCP-1', 'building', 1, 1, 0, NULL, '[]', \
               NULL), \
             (2, 'PHID-HMBD-2', 'PHID-HMBB-1', 'PHID-HMCP-1', 'passed', 1, 1, 0, NULL, '[]', \
               NULL), \
             (3, 'PHID-HMBD-3', 'PHID-HMBB-1', 'PHID-HMCP-2', 'failed', 1, 1, 0, NULL, '[]', \
               NULL)",
        )
        .await;
    let id = schedule(&test_db, &close_task()).await;
    match run(&test_db, id).await {
        Some(Executed::Succeeded { .. }) => {}
        other => panic!("{other:?}"),
    }
    // The warnings, the update, the edge and the close, acting as alice.
    let transactions = values(
        &test_db,
        "SELECT CONCAT_WS(' | ', authorPHID, transactionType, oldValue, newValue) AS value \
         FROM `{ns}_differential`.differential_transaction ORDER BY id",
    )
    .await;
    assert_eq!(transactions.len(), 5, "{transactions:?}");
    assert_eq!(
        transactions[0],
        "PHID-USER-alice | differential.revision.wrong | null | \"needs-review\""
    );
    assert_eq!(
        transactions[1],
        "PHID-USER-alice | differential.builds.wrong | null | \
         [{\"phid\":\"PHID-HMBD-1\",\"status\":\"building\"}]"
    );
    assert!(
        transactions[2]
            .starts_with("PHID-USER-alice | differential:update | \"PHID-DIFF-1\" | \"PHID-DIFF-"),
        "{transactions:?}"
    );
    assert_eq!(
        transactions[3],
        "PHID-USER-alice | core:edge | [] | [\"PHID-CMIT-1\"]"
    );
    assert_eq!(
        transactions[4],
        "PHID-USER-alice | differential.revision.close | false | true"
    );
    let metadata = values(
        &test_db,
        "SELECT metadata AS value FROM `{ns}_differential`.differential_transaction \
         WHERE transactionType IN ('differential:update', 'differential.revision.close') \
         ORDER BY id",
    )
    .await;
    assert!(
        metadata[0].starts_with("{\"isCommitUpdate\":true,\"commitPHIDs\":[\"PHID-CMIT-1\"],"),
        "{metadata:?}"
    );
    assert!(
        metadata[1].starts_with(
            "{\"isCommitClose\":true,\"revisionMatchData\":{\"usedURI\":false},\"commitPHID\":\
             \"PHID-CMIT-1\","
        ),
        "{metadata:?}"
    );
    let revision = values(
        &test_db,
        "SELECT CONCAT_WS(' | ', status, properties, activeDiffPHID = 'PHID-DIFF-1') AS value \
         FROM `{ns}_differential`.differential_revision",
    )
    .await;
    assert_eq!(
        revision,
        [
            "published | {\"draft.broadcast\":true,\"lines.added\":5,\"lines.removed\":0,\
             \"wrong.builds\":true,\"wasAcceptedBeforeClose\":false} | 0"
        ]
    );
    // The commit's diff, now the revision's; the edges both ways and the
    // commit's inverse edit.
    let diff = values(
        &test_db,
        "SELECT CONCAT_WS(' | ', id, revisionID, creationMethod, commitPHID, authorPHID) AS \
         value FROM `{ns}_differential`.differential_diff ORDER BY id",
    )
    .await;
    assert_eq!(
        diff,
        [
            "1 | 1 | PHID-USER-alice",
            "2 | 1 | commit | PHID-CMIT-1 | PHID-USER-alice"
        ]
    );
    let base = values(
        &test_db,
        "SELECT sourceControlBaseRevision AS value FROM `{ns}_differential`.differential_diff \
         WHERE id = 2",
    )
    .await;
    assert_eq!(base, [C1]);
    let edges = values(
        &test_db,
        "SELECT CONCAT_WS(' ', src, type, dst) AS value FROM `{ns}_differential`.edge \
         UNION ALL SELECT CONCAT_WS(' ', src, type, dst) AS value FROM \
         `{ns}_repository`.edge",
    )
    .await;
    assert_eq!(
        edges,
        ["PHID-DREV-1 31 PHID-CMIT-1", "PHID-CMIT-1 32 PHID-DREV-1"]
    );
    let inverse = values(
        &test_db,
        "SELECT CONCAT_WS(' | ', transactionType, oldValue, newValue) AS value FROM \
         `{ns}_audit`.audit_transaction",
    )
    .await;
    assert_eq!(inverse, ["core:edge | [] | [\"PHID-DREV-1\"]"]);
    // The diff changed before landing: the publish task says where.
    let state = values(
        &test_db,
        "SELECT d.data AS value FROM `{ns}_worker`.worker_activetask t JOIN \
         `{ns}_worker`.worker_taskdata d ON d.id = t.dataID WHERE t.objectPHID = \
         'PHID-DREV-1' AND t.taskClass = 'PhabricatorApplicationTransactionPublishWorker'",
    )
    .await;
    assert_eq!(state.len(), 1);
    assert!(
        state[0].contains(
            "\"changedPriorToCommitURI\":\"http:\\/\\/phabricator.test\\/D1?vs=1&id=2#toc\""
        ),
        "{state:?}"
    );

    // Again, now that the revision is published: the edge is there, the
    // update and the close have no effect. The editor continues on no
    // effect: the revision is saved and published with no transaction.
    let count = "SELECT COUNT(*) AS value FROM `{ns}_differential`.differential_transaction";
    let before = values(&test_db, count).await;
    let id = schedule(&test_db, &close_task()).await;
    assert!(run(&test_db, id).await.is_some());
    assert_eq!(values(&test_db, count).await, before);
    let publish = values(
        &test_db,
        "SELECT COUNT(*) AS value FROM `{ns}_worker`.worker_activetask WHERE objectPHID = \
         'PHID-DREV-1' AND taskClass = 'PhabricatorApplicationTransactionPublishWorker'",
    )
    .await;
    assert_eq!(publish, ["2"]);
    test_db.drop_databases().await;
}
