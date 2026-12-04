//! `DifferentialDiffExtractionEngine::newDiffFromCommit()` against a test
//! database and the working copy `scripts/seed-dev-git-repo.sh` builds,
//! with a commit of a binary file on top.

// One fixture, many scenarios: creating schemas is slow.
#![allow(clippy::too_many_lines)]

use std::path::Path;

use phab_app_diffusion::extraction::{self, Planned, Source};
use phab_app_diffusion::import::commit::{Commit, CommitData};
use phab_app_diffusion::import::repository::ImportRepository;
use phab_app_files::mime::MimeCommand;
use phab_conduit::Context;
use phab_core::Config;
use phab_db::testing::TestDatabase;
use serde_json::{Value, json};

const NOW: i64 = 1_700_000_000;
/// The `file.integrity` key, in hex.
const KEY: &str = "00112233445566778899aabbccddeeff";

const C1: &str = "d61f24fe3e14bb3307532a9bc02968d7462cb336";
const C2: &str = "85948bd7ad4beca2df6fabad0d7f08b90365eff5";

/// The command PHP's answers come from, if this machine has it.
fn mime_command() -> Option<MimeCommand> {
    Path::new("/usr/bin/file")
        .exists()
        .then(|| MimeCommand::parse("/usr/bin/file --brief --mime"))
        .flatten()
}

async fn rows(test_db: &TestDatabase, sql: &str) -> Vec<String> {
    let sql = sql.replace("{ns}", test_db.database().namespace());
    phab_db::sqlx::query(&sql)
        .fetch_all(test_db.database().pool())
        .await
        .expect("rows")
        .iter()
        .map(|row| {
            phab_db::rows::text(row, "value")
                .or_else(|_| phab_db::rows::int(row, "value").map(|value| value.to_string()))
                .expect("value")
        })
        .collect()
}

fn git(directory: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .args(args)
        .current_dir(directory)
        .env("GIT_AUTHOR_NAME", "alice")
        .env("GIT_AUTHOR_EMAIL", "alice@example.com")
        .env("GIT_COMMITTER_NAME", "alice")
        .env("GIT_COMMITTER_EMAIL", "alice@example.com")
        .env("GIT_AUTHOR_DATE", "1794600500 +0000")
        .env("GIT_COMMITTER_DATE", "1794600500 +0000")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("HOME", "/nonexistent")
        .output()
        .expect("running git");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("UTF-8")
}

/// The seeded history, then a commit changing README and adding a binary
/// file on master. Returns that commit's hash.
fn seed_repository(directory: &Path) -> String {
    let script =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../scripts/seed-dev-git-repo.sh");
    let output = std::process::Command::new("sh")
        .arg(script)
        .arg(directory)
        .output()
        .expect("running seed-dev-git-repo.sh");
    assert!(
        output.status.success(),
        "seed-dev-git-repo.sh: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    std::fs::write(directory.join("blob.bin"), b"\x00\x01\x02binary\xff").unwrap();
    std::fs::write(directory.join("README"), b"Hello\nWorld\nAgain\n").unwrap();
    git(directory, &["add", "blob.bin", "README"]);
    git(
        directory,
        &["commit", "--quiet", "--no-gpg-sign", "-m", "Add a binary"],
    );
    git(directory, &["rev-parse", "HEAD"]).trim().to_owned()
}

async fn setup(directory: &Path) -> Option<(TestDatabase, Context, String)> {
    let test_db =
        TestDatabase::create(&["repository", "differential", "file", "worker", "auth"]).await?;
    let copy = directory.join("2");
    let binary = seed_repository(&copy);
    let copy = format!("{}/", copy.display());
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_auth`.auth_hmackey (keyName, keyValue, dateCreated, \
               dateModified) VALUES ('file.integrity', '{KEY}', 1, 1); \
             INSERT INTO `{{ns}}_repository`.repository (id, phid, name, callsign, \
               repositorySlug, versionControlSystem, details, dateCreated, dateModified, \
               viewPolicy, editPolicy, pushPolicy, localPath, almanacServicePHID) VALUES \
             (2, 'PHID-REPO-git', 'Git', NULL, NULL, 'git', '{{}}', 1, 1, 'users', 'admin', \
               'admin', '{copy}', NULL); \
             INSERT INTO `{{ns}}_repository`.repository_commit (id, repositoryID, phid, \
               commitIdentifier, epoch, auditStatus, summary, importStatus) VALUES \
             (1, 2, 'PHID-CMIT-c1', '{C1}', 1794600000, 'none', 'Add the README', 1035), \
             (2, 2, 'PHID-CMIT-c2', '{C2}', 1794600100, 'none', 'Add a.txt', 1035), \
             (3, 2, 'PHID-CMIT-c3', '{binary}', 1794600500, 'none', 'Add a binary', 1035); \
             INSERT INTO `{{ns}}_repository`.repository_commitdata (commitID, authorName, \
               commitMessage, commitDetails) VALUES \
             (1, 'alice <alice@example.com>', 'Add the README', '{{}}'), \
             (2, 'alice <alice@example.com>', 'Add a.txt and a link\n\nWith a body.', \
               '{{\"authorName\":\"alice\",\"authorEmail\":\"alice@example.com\",\"ref\":{{\
                 \"hashes\":[{{\"type\":\"gtcm\",\"value\":\"{C2}\"}},{{\"type\":\"gttr\",\
                 \"value\":\"tree2\"}}]}}}}'), \
             (3, 'alice <alice@example.com>', 'Add a binary', '{{}}')"
        ))
        .await;
    let mut config = Config::default();
    if let Value::Object(map) = json!({
        "phabricator.base-uri": "http://phabricator.test/",
        "security.hmac-key": "hmac",
        "storage.mysql-engine.max-size": 8_388_608,
    }) {
        config.push_layer("test", map);
    }
    let context = Context {
        database: test_db.database().clone(),
        config,
        hostname: "web1".to_owned(),
    };
    Some((test_db, context, binary))
}

/// Plans and writes the diff of commit `id`; returns the diff's ID.
async fn extract(context: &Context, id: i64, mime: Option<&MimeCommand>) -> Planned {
    let database = &context.database;
    let commit = Commit::load_by_id(database, id).await.unwrap().unwrap();
    let repository = ImportRepository::load(database, 2).await.unwrap().unwrap();
    let data = CommitData::load_existing(database, id)
        .await
        .unwrap()
        .unwrap();
    let source = Source {
        repository: &repository,
        commit: &commit,
        data: &data,
    };
    extraction::plan(context, &source, ("PHID-USER-alice", mime), NOW)
        .await
        .unwrap()
}

#[tokio::test]
async fn makes_diffs_of_commits() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let Some((test_db, context, _)) = setup(directory.path()).await else {
        return;
    };
    let Some(mime) = mime_command() else {
        test_db.drop_databases().await;
        return;
    };
    let Planned::New(planned) = extract(&context, 2, Some(&mime)).await else {
        panic!("a new diff");
    };
    let id = planned.write(&context, "PHID-REPO-git", NOW).await.unwrap();
    let diff = rows(
        &test_db,
        &format!(
            "SELECT CONCAT_WS(' | ', phid = '{}', IFNULL(revisionID, 'NULL'), authorPHID, \
               repositoryPHID, commitPHID, sourceControlSystem, sourceControlBaseRevision, \
               lintStatus, unitStatus, lineCount, creationMethod, description, viewPolicy, \
               dateCreated, dateModified) AS value FROM `{{ns}}_differential`.differential_diff \
             WHERE id = {id}",
            planned.diff.phid
        ),
    )
    .await;
    assert_eq!(
        diff,
        [format!(
            "1 | NULL | PHID-USER-alice | PHID-REPO-git | PHID-CMIT-c2 | git | {C1} | 6 | 6 | 5 | \
             commit | R2:{C2} | users | 1794600100 | {NOW}"
        )]
    );
    let changesets = rows(
        &test_db,
        &format!(
            "SELECT CONCAT_WS(' | ', CAST(filename AS CHAR), changeType, fileType, addLines, \
               delLines) AS value FROM `{{ns}}_differential`.differential_changeset \
             WHERE diffID = {id} ORDER BY id"
        ),
    )
    .await;
    assert_eq!(
        changesets,
        [
            "README | 2 | 1 | 1 | 0",
            "dir/a.txt | 1 | 1 | 3 | 0",
            "link | 1 | 1 | 1 | 0",
        ]
    );
    let property = rows(
        &test_db,
        &format!(
            "SELECT CONCAT_WS(' | ', name, data, dateCreated) AS value FROM \
             `{{ns}}_differential`.differential_diffproperty WHERE diffID = {id}"
        ),
    )
    .await;
    assert_eq!(
        property,
        [format!(
            "local:commits | {{\"{C2}\":{{\"author\":\"alice\",\"commit\":\"{C2}\",\"rev\":\
             \"{C2}\",\"tree\":\"tree2\",\"authorEmail\":\"alice@example.com\",\"summary\":\
             \"Add a.txt and a link\",\"message\":\"Add a.txt and a link\\n\\nWith a \
             body.\"}}}} | {NOW}"
        )]
    );
    // The raw diff's file, attached to the repository, then indexed.
    let files = rows(
        &test_db,
        "SELECT CONCAT_WS(' | ', IFNULL(name, 'NULL'), mimeType, ttl, viewPolicy, \
           a.objectPHID) AS value FROM `{ns}_file`.file f JOIN `{ns}_file`.file_attachment a \
           ON a.filePHID = f.phid ORDER BY f.id",
    )
    .await;
    assert_eq!(
        files,
        [format!(
            " | text/x-diff | {} | no-one | PHID-REPO-git",
            NOW + 48 * 3600
        )]
    );
    // An unattached diff of the commit is reused.
    match extract(&context, 2, Some(&mime)).await {
        Planned::Existing(found, phid) => {
            assert_eq!(found, id);
            assert_eq!(phid, planned.diff.phid);
        }
        Planned::New(_) => panic!("the diff is reused"),
    }

    // A binary file: both sides of no binary (it is new), stored, attached
    // to the diff and kept.
    let Planned::New(planned) = extract(&context, 3, Some(&mime)).await else {
        panic!("a new diff");
    };
    let id = planned.write(&context, "PHID-REPO-git", NOW).await.unwrap();
    let changesets = rows(
        &test_db,
        &format!(
            "SELECT CONCAT_WS(' | ', CAST(filename AS CHAR), changeType, fileType, metadata) AS \
             value FROM `{{ns}}_differential`.differential_changeset WHERE diffID = {id} \
             ORDER BY id"
        ),
    )
    .await;
    let file_phid = rows(
        &test_db,
        "SELECT phid AS value FROM `{ns}_file`.file WHERE name = 'blob.bin'",
    )
    .await
    .pop()
    .expect("the binary file");
    assert_eq!(changesets.len(), 2, "{changesets:?}");
    // The effect hash is the file's (`file-hash:<content hash>`).
    assert!(
        changesets[1].starts_with(&format!(
            "blob.bin | 1 | 3 | {{\"new:binary-phid\":\"{file_phid}\",\"new:file:size\":10,\
             \"new:file:mime-type\":\"application\\/octet-stream\",\"hash.effect\":\""
        )),
        "{changesets:?}"
    );
    let attached = rows(
        &test_db,
        &format!(
            "SELECT CONCAT_WS(' | ', IFNULL(f.ttl, 'NULL'), a.objectPHID) AS value FROM \
             `{{ns}}_file`.file f JOIN `{{ns}}_file`.file_attachment a ON a.filePHID = f.phid \
             WHERE f.phid = '{file_phid}'"
        ),
    )
    .await;
    assert_eq!(attached, [format!("NULL | {}", planned.diff.phid)]);
    let base = rows(
        &test_db,
        &format!(
            "SELECT sourceControlBaseRevision AS value FROM \
             `{{ns}}_differential`.differential_diff WHERE id = {id}"
        ),
    )
    .await;
    assert_eq!(base, ["81bcc2f65c2b5d5a68333fc3df1f7dfe77482aa4"]);
    test_db.drop_databases().await;
}
