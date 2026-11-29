//! `RevisionMergeConflictWorker` against a throwaway `MySQL` database and
//! the working copy `scripts/seed-dev-git-repo.sh` builds (R2 of the dev
//! stack: `master` is C5, where `README` is "Hello\nWorld\n" and
//! `dir/a.txt`, which C2 added, is deleted): the verdicts and reasons
//! `RevisionMergeConflictEngine` stores for the stacks of the tests, in
//! the merge conflict field's row.

use std::path::Path;
use std::process::Command;

use phab_core::Config;
use phab_db::testing::TestDatabase;
use phab_db::worker::{Task, schedule_task};
use phab_worker::handlers::merge_conflict::MergeConflictWorker;
use phab_worker::{Executed, LeaseOwner, Registry, Worker};
use serde_json::{Map, Value, json};

const C2: &str = "85948bd7ad4beca2df6fabad0d7f08b90365eff5";
const C5: &str = "81bcc2f65c2b5d5a68333fc3df1f7dfe77482aa4";
const REPOSITORY: &str = "PHID-REPO-git";
const DATABASES: &[&str] = &["worker", "repository", "differential"];
/// `PhabricatorHash::digestForIndex('differential:merge-conflict-status')`.
const FIELD: &str = "differential:merge-conflict-status";

/// `README` on C2, changed: applies on C5.
const README_EARTH: &str = " Hello\\n-World\\n+Earth\\n";
/// `dir/a.txt` changed, which C4 deleted: a conflict.
const A_TXT: &str = " one\\n-two\\n+2\\n three\\n";
/// A `README` C2 doesn't have.
const README_GOODBYE: &str = " Hello\\n-Goodbye\\n+Earth\\n";
/// `README` changed again on top of [`README_EARTH`].
const README_MARS: &str = " Hello\\n-Earth\\n+Mars\\n";

struct Fixture {
    test_db: TestDatabase,
    _directory: tempfile::TempDir,
}

async fn fixture() -> Option<Fixture> {
    let test_db = TestDatabase::create(DATABASES).await?;
    let directory = tempfile::tempdir().expect("a temporary directory");
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/seed-dev-git-repo.sh");
    let origin = directory.path().join("2");
    let output = Command::new("sh")
        .arg(script)
        .arg(&origin)
        .output()
        .expect("running seed-dev-git-repo.sh");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_repository`.repository (id, phid, name, callsign, \
               versionControlSystem, details, dateCreated, dateModified, viewPolicy, editPolicy, \
               pushPolicy, localPath) VALUES \
             (2, '{REPOSITORY}', 'Parity', NULL, 'git', '{{}}', 1, 1, 'users', 'admin', \
               'users', '{}/'); \
             INSERT INTO `{{ns}}_repository`.repository_commit (id, repositoryID, phid, \
               commitIdentifier, epoch, auditStatus, summary, importStatus) VALUES \
             (1, 2, 'PHID-CMIT-c2', '{C2}', 1794600100, 'none', 'C2', 15), \
             (2, 2, 'PHID-CMIT-gone', 'ffffffffffffffffffffffffffffffffffffffff', 1794600900, \
               'none', 'Gone', 15)",
            origin.display()
        ))
        .await;
    Some(Fixture {
        test_db,
        _directory: directory,
    })
}

fn enabled() -> Config {
    let mut config = Config::default();
    let mut layer = Map::new();
    layer.insert("merge.conflict.enabled".to_owned(), json!(true));
    layer.insert(
        "merge.conflict.repository-phids".to_owned(),
        json!([REPOSITORY]),
    );
    config.push_layer("test", layer);
    config
}

impl Fixture {
    /// Revision `id` (`PHID-DREV-<id>`) with `status`, and its diff `id`
    /// (`PHID-DIFF-<id>`) based on `base`, changing `path` with `hunk`.
    async fn revision(&self, id: i64, status: &str, base: Option<&str>, path: &str, hunk: &str) {
        let base = base.map_or_else(|| "NULL".to_owned(), |base| format!("'{base}'"));
        self.test_db
            .execute(&format!(
                "INSERT INTO `{{ns}}_differential`.differential_revision (id, title, phid, \
                   status, summary, testPlan, authorPHID, dateCreated, dateModified, attached, \
                   mailKey, viewPolicy, editPolicy, repositoryPHID, properties, activeDiffPHID) \
                 VALUES ({id}, 'R{id}', 'PHID-DREV-{id}', '{status}', '', '', \
                   'PHID-USER-alice', 1, {id}, '{{}}', 'k', 'users', 'users', '{REPOSITORY}', \
                   '{{}}', 'PHID-DIFF-{id}'); \
                 INSERT INTO `{{ns}}_differential`.differential_diff (id, phid, revisionID, \
                   authorPHID, repositoryPHID, sourceControlBaseRevision, sourceControlSystem, \
                   creationMethod, lintStatus, unitStatus, lineCount, dateCreated, dateModified, \
                   viewPolicy) VALUES ({id}, 'PHID-DIFF-{id}', {id}, 'PHID-USER-alice', \
                   '{REPOSITORY}', {base}, 'git', 'moz-phab-git', 0, 0, 1, 1, 1, 'users'); \
                 INSERT INTO `{{ns}}_differential`.differential_changeset (id, phid, diffID, \
                   oldFile, filename, awayPaths, changeType, fileType, metadata, oldProperties, \
                   newProperties, addLines, delLines, dateCreated, dateModified) VALUES \
                 ({id}, 'PHID-DCHG-{id}', {id}, '{path}', '{path}', '[]', 2, 1, '{{}}', '[]', \
                   '[]', 1, 1, 1, 1); \
                 INSERT INTO `{{ns}}_differential`.differential_hunk (changesetID, oldOffset, \
                   oldLen, newOffset, newLen, dataType, dataEncoding, dataFormat, data, \
                   dateCreated, dateModified) VALUES \
                 ({id}, 1, {lines}, 1, {lines}, 'text', 'utf8', 'byte', '{hunk}', 1, 1)",
                lines = hunk.matches("\\n").count() - 1,
            ))
            .await;
    }

    /// Revision `child` depends on `parent`.
    async fn depends_on(&self, child: i64, parent: i64) {
        self.test_db
            .execute(&format!(
                "INSERT INTO `{{ns}}_differential`.edge (src, type, dst, dateCreated, seq) \
                 VALUES ('PHID-DREV-{child}', 5, 'PHID-DREV-{parent}', 1, 0), \
                 ('PHID-DREV-{parent}', 6, 'PHID-DREV-{child}', 1, 0)"
            ))
            .await;
    }

    async fn schedule(&self, data: &Value) -> i64 {
        let data = phab_core::php::json_encode(data);
        let database = self.test_db.database();
        let mut connection = database.pool().acquire().await.unwrap();
        let task = Task {
            class: "RevisionMergeConflictWorker",
            data: &data,
            priority: 3000,
            object_phid: None,
        };
        let id = schedule_task(&mut connection, database, task, 1_600_000_000)
            .await
            .unwrap();
        i64::try_from(id).unwrap()
    }

    /// Runs a check of revision `id` against its diff; `None` when it was
    /// left to PHP.
    async fn check(&self, id: i64, config: Config) -> Option<Executed> {
        let task = self
            .schedule(&json!({"revisionPHID": format!("PHID-DREV-{id}"), "diffPHID": format!("PHID-DIFF-{id}")}))
            .await;
        let mut registry = Registry::default();
        registry.register(MergeConflictWorker);
        let worker = Worker::new(
            self.test_db.database().clone(),
            config,
            registry,
            LeaseOwner::new("rust-test"),
        );
        let ran = worker.work_on(Some(&[task])).await.unwrap()?;
        Some(ran.outcome.unwrap())
    }

    /// Runs a check of revision `id`, which must succeed.
    async fn check_succeeds(&self, id: i64, config: Config) {
        let outcome = self.check(id, config).await;
        assert!(
            matches!(outcome, Some(Executed::Succeeded(_))),
            "{outcome:?}"
        );
    }

    /// The stored value of revision `id`'s field, without its epoch.
    async fn stored(&self, id: i64) -> Option<Value> {
        let sql = format!(
            "SELECT fieldValue FROM {} WHERE objectPHID = 'PHID-DREV-{id}' AND fieldIndex = ?",
            self.test_db
                .database()
                .table("differential", "differential_customfieldstorage")
        );
        let value: Option<Vec<u8>> = phab_db::sqlx::query_scalar(&sql)
            .bind(phab_core::hash::digest_for_index(FIELD.as_bytes()))
            .fetch_optional(self.test_db.database().pool())
            .await
            .unwrap();
        let mut value: Value = serde_json::from_slice(&value?).unwrap();
        assert!(value["epoch"].as_i64().unwrap() > 1_700_000_000);
        value["epoch"] = json!("<epoch>");
        Some(value)
    }

    async fn finish(self) {
        self.test_db.drop_databases().await;
    }
}

/// The value `newStatusValue()` stores for a check of diff `id`.
fn value(
    id: i64,
    status: &str,
    reason: &str,
    code: Option<&str>,
    commits: Option<(&str, &str)>,
    stack: &[String],
) -> Value {
    json!({
        "status": status,
        "reason": reason,
        "reasonCode": code,
        "baseDiffCreationMethod": "moz-phab-git",
        "baseDiffSourceControlSystem": "git",
        "checkedAgainstCommit": commits.map(|(_, tip)| tip),
        "checkedAgainstBaseCommit": commits.map(|(base, _)| base),
        "checkedAgainstBaseRevisionPHID": null,
        "checkedAgainstDiffPHID": format!("PHID-DIFF-{id}"),
        "checkedAgainstDiffID": id,
        "checkedAgainstStackDiffPHIDs": stack,
        "epoch": "<epoch>",
    })
}

fn diffs(ids: &[i64]) -> Vec<String> {
    ids.iter().map(|id| format!("PHID-DIFF-{id}")).collect()
}

#[tokio::test]
async fn stores_the_verdicts_of_standalone_revisions() {
    let Some(fixture) = fixture().await else {
        return;
    };
    fixture
        .revision(1, "needs-review", Some(C2), "README", README_EARTH)
        .await;
    fixture
        .revision(2, "needs-review", Some(C2), "dir/a.txt", A_TXT)
        .await;
    fixture
        .revision(3, "needs-review", Some(C2), "README", README_GOODBYE)
        .await;
    fixture
        .revision(
            4,
            "needs-review",
            Some("0000000000000000000000000000000000000001"),
            "README",
            README_EARTH,
        )
        .await;
    fixture
        .revision(5, "needs-review", None, "README", README_EARTH)
        .await;

    fixture.check_succeeds(1, enabled()).await;
    assert_eq!(
        fixture.stored(1).await.unwrap(),
        value(
            1,
            "clean",
            "Merges cleanly when merged against target branch tip 81bcc2f65c2b, starting from \
             85948bd7ad4b.",
            None,
            Some((C2, C5)),
            &diffs(&[1])
        )
    );
    fixture.check_succeeds(2, enabled()).await;
    assert_eq!(
        fixture.stored(2).await.unwrap(),
        value(
            2,
            "conflict",
            "Conflicts when merged against target branch tip 81bcc2f65c2b, starting from \
             85948bd7ad4b.",
            None,
            Some((C2, C5)),
            &diffs(&[2])
        )
    );
    fixture.check_succeeds(3, enabled()).await;
    assert_eq!(
        fixture.stored(3).await.unwrap(),
        value(
            3,
            "unknown",
            "The patch for this revision does not apply on top of the stack base.",
            Some("patch-does-not-apply"),
            None,
            &diffs(&[3])
        )
    );
    fixture.check_succeeds(4, enabled()).await;
    assert_eq!(
        fixture.stored(4).await.unwrap(),
        value(
            4,
            "unknown",
            "The stack is based on commit \"0000000000000000000000000000000000000001\", which \
             is not present in the repository.",
            Some("base-missing"),
            None,
            &diffs(&[4])
        )
    );
    fixture.check_succeeds(5, enabled()).await;
    assert_eq!(
        fixture.stored(5).await.unwrap(),
        value(
            5,
            "unknown",
            "The patch for this revision has no recorded base revision.",
            Some("no-recorded-base"),
            None,
            &diffs(&[5])
        )
    );
    fixture.finish().await;
}

#[tokio::test]
async fn falls_back_to_the_first_public_parent() {
    let Some(fixture) = fixture().await else {
        return;
    };
    let missing = "0000000000000000000000000000000000000001";
    fixture
        .revision(1, "needs-review", Some(missing), "README", README_EARTH)
        .await;
    fixture
        .test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_differential`.differential_diffproperty (diffID, name, data, \
               dateCreated, dateModified) VALUES (1, 'local:commits', \
               '{{\"{missing}\":{{\"firstPublicParent\":\"{C2}\"}}}}', 1, 1)"
        ))
        .await;
    fixture.check_succeeds(1, enabled()).await;
    assert_eq!(
        fixture.stored(1).await.unwrap()["reason"],
        "Merges cleanly when merged against target branch tip 81bcc2f65c2b, starting from \
         85948bd7ad4b, the first public ancestor of the stack, since its recorded base \
         000000000000 is not in the repository."
    );
    fixture.finish().await;
}

#[tokio::test]
async fn applies_the_open_parents_first() {
    let Some(fixture) = fixture().await else {
        return;
    };
    fixture
        .revision(1, "needs-review", Some(C2), "README", README_EARTH)
        .await;
    fixture
        .revision(
            2,
            "needs-review",
            Some("1111111111111111111111111111111111111111"),
            "README",
            README_MARS,
        )
        .await;
    fixture.depends_on(2, 1).await;
    fixture.check_succeeds(2, enabled()).await;
    let stored = fixture.stored(2).await.unwrap();
    assert_eq!(
        stored,
        value(
            2,
            "clean",
            "Merges cleanly when merged against target branch tip 81bcc2f65c2b, starting from \
             85948bd7ad4b, with 1 parent revision(s) applied first.",
            None,
            Some((C2, C5)),
            &diffs(&[1, 2])
        )
    );

    // The same inputs: the stored result is current, and kept.
    let sql = "UPDATE `{ns}_differential`.differential_customfieldstorage SET fieldValue = \
         REPLACE(fieldValue, 'Merges cleanly', 'Kept')";
    fixture.test_db.execute(sql).await;
    fixture.check_succeeds(2, enabled()).await;
    assert!(
        fixture.stored(2).await.unwrap()["reason"]
            .as_str()
            .unwrap()
            .starts_with("Kept")
    );
    fixture.finish().await;
}

#[tokio::test]
async fn starts_from_the_commit_of_a_landed_parent() {
    let Some(fixture) = fixture().await else {
        return;
    };
    fixture
        .revision(1, "published", Some(C2), "README", README_EARTH)
        .await;
    fixture
        .revision(
            2,
            "needs-review",
            Some("1111111111111111111111111111111111111111"),
            "README",
            README_EARTH,
        )
        .await;
    fixture.depends_on(2, 1).await;
    // The newest commit Git doesn't have, then C2.
    fixture
        .test_db
        .execute(
            "INSERT INTO `{ns}_differential`.edge (src, type, dst, dateCreated, seq) VALUES \
             ('PHID-DREV-1', 31, 'PHID-CMIT-c2', 1, 0), ('PHID-DREV-1', 31, 'PHID-CMIT-gone', \
             2, 0)",
        )
        .await;
    fixture.check_succeeds(2, enabled()).await;
    let stored = fixture.stored(2).await.unwrap();
    assert_eq!(
        stored["reason"],
        "Merges cleanly when merged against target branch tip 81bcc2f65c2b, starting from \
         85948bd7ad4b, the commit that landed D1."
    );
    assert_eq!(stored["checkedAgainstBaseRevisionPHID"], "PHID-DREV-1");
    assert_eq!(
        stored["checkedAgainstStackDiffPHIDs"],
        json!(["PHID-DIFF-2"])
    );

    // Abandoned instead: the walk's reason. The stored verdict, for the
    // same stack and tip, would be current.
    fixture
        .test_db
        .execute(
            "UPDATE `{ns}_differential`.differential_revision SET status = 'abandoned' WHERE id \
             = 1; DELETE FROM `{ns}_differential`.differential_customfieldstorage",
        )
        .await;
    fixture.check_succeeds(2, enabled()).await;
    let stored = fixture.stored(2).await.unwrap();
    assert_eq!(stored["reasonCode"], "parent-abandoned");
    assert_eq!(
        stored["reason"],
        "Parent revision D1 was abandoned, so its changes will never reach the target branch."
    );
    fixture.finish().await;
}

#[tokio::test]
async fn does_nothing_for_stale_or_unchecked_tasks() {
    let Some(fixture) = fixture().await else {
        return;
    };
    fixture
        .revision(1, "needs-review", Some(C2), "README", README_EARTH)
        .await;
    fixture
        .revision(2, "published", Some(C2), "README", README_EARTH)
        .await;
    fixture.check_succeeds(1, Config::default()).await;
    assert_eq!(fixture.stored(1).await, None);
    fixture.check_succeeds(2, enabled()).await;
    assert_eq!(fixture.stored(2).await, None);
    let task = fixture
        .schedule(&json!({"revisionPHID": "PHID-DREV-1", "diffPHID": "PHID-DIFF-9"}))
        .await;
    let mut registry = Registry::default();
    registry.register(MergeConflictWorker);
    let worker = Worker::new(
        fixture.test_db.database().clone(),
        enabled(),
        registry,
        LeaseOwner::new("rust-test"),
    );
    let ran = worker.work_on(Some(&[task])).await.unwrap().unwrap();
    assert!(matches!(ran.outcome, Ok(Executed::Succeeded(_))));
    assert_eq!(fixture.stored(1).await, None);
    fixture.finish().await;
}

#[tokio::test]
async fn leaves_binary_changes_to_php() {
    let Some(fixture) = fixture().await else {
        return;
    };
    fixture
        .revision(1, "needs-review", Some(C2), "README", README_EARTH)
        .await;
    fixture
        .test_db
        .execute("UPDATE `{ns}_differential`.differential_changeset SET fileType = 3")
        .await;
    assert!(fixture.check(1, enabled()).await.is_none());
    assert_eq!(fixture.stored(1).await, None);
    fixture.finish().await;
}
