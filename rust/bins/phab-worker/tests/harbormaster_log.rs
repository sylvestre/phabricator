//! `HarbormasterLogWorker` against a throwaway `MySQL` database: a closed
//! log's line map rebuilt, its text chunks compressed with `gzdeflate()`
//! and the log archived into a file attached to it.

use std::io::Read as _;

use phab_core::Config;
use phab_db::testing::TestDatabase;
use phab_db::worker::{Task, schedule_task};
use phab_worker::handlers::harbormaster::LogWorker;
use phab_worker::{Executed, LeaseOwner, Registry, Worker};
use serde_json::json;

const DATABASES: &[&str] = &["worker", "harbormaster", "differential", "file", "auth"];
/// The HMAC key of file integrity hashes, which PHP makes.
const INTEGRITY_KEY: &str = "00112233445566778899aabbccddeeff";

/// Log 1 of target 1 of build 1 of B1 (diff 1 of D1), closed, in two text
/// chunks, without line map; log 2, live.
async fn setup() -> Option<TestDatabase> {
    let test_db = TestDatabase::create(DATABASES).await?;
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_auth`.auth_hmackey (keyName, keyValue, dateCreated, \
               dateModified) VALUES ('file.integrity', '{INTEGRITY_KEY}', 1, 1); \
             INSERT INTO `{{ns}}_differential`.differential_revision (id, title, phid, status, \
               summary, testPlan, authorPHID, dateCreated, dateModified, attached, mailKey, \
               viewPolicy, editPolicy, repositoryPHID, properties, activeDiffPHID) VALUES \
             (1, 'Ships', 'PHID-DREV-1', 'needs-review', '', '', 'PHID-USER-alice', 1, 1, '{{}}', \
               'k', 'users', 'users', NULL, '{{}}', 'PHID-DIFF-1'); \
             INSERT INTO `{{ns}}_differential`.differential_diff (id, phid, revisionID, \
               authorPHID, lintStatus, unitStatus, lineCount, dateCreated, dateModified, \
               viewPolicy) VALUES (1, 'PHID-DIFF-1', 1, 'PHID-USER-alice', 0, 0, 1, 1, 1, \
               'users'); \
             INSERT INTO `{{ns}}_harbormaster`.harbormaster_buildable (id, phid, buildablePHID, \
               containerPHID, buildableStatus, dateCreated, dateModified, isManualBuildable) \
             VALUES (1, 'PHID-HMBB-1', 'PHID-DIFF-1', 'PHID-DREV-1', 'passed', 10, 11, 0); \
             INSERT INTO `{{ns}}_harbormaster`.harbormaster_build (id, phid, buildablePHID, \
               buildPlanPHID, buildStatus, dateCreated, dateModified, buildGeneration, \
               planAutoKey, buildParameters, initiatorPHID) VALUES \
             (1, 'PHID-HMBD-1', 'PHID-HMBB-1', 'PHID-HMCP-1', 'passed', 1000, 1001, 0, NULL, \
               '[]', 'PHID-USER-admin'); \
             INSERT INTO `{{ns}}_harbormaster`.harbormaster_buildtarget (id, phid, buildPHID, \
               buildStepPHID, className, details, variables, dateCreated, dateModified, \
               targetStatus, name, dateStarted, dateCompleted, buildGeneration) VALUES \
             (1, 'PHID-HMBT-1', 'PHID-HMBD-1', 'PHID-HMCS-1', \
               'HarbormasterHTTPRequestBuildStepImplementation', '{{}}', '{{}}', 2000, 2001, \
               'target/passed', 'Run', 2002, 2003, 0); \
             INSERT INTO `{{ns}}_harbormaster`.harbormaster_buildlog (id, phid, buildTargetPHID, \
               logSource, logType, duration, live, filePHID, byteLength, chunkFormat, lineMap, \
               dateCreated, dateModified) VALUES \
             (1, 'PHID-HMBL-1', 'PHID-HMBT-1', 'src', 'http-body', 1, 0, NULL, 0, 'text', '[]', \
               3000, 3001), \
             (2, 'PHID-HMBL-2', 'PHID-HMBT-1', 'src', 'http-body', NULL, 1, NULL, 0, 'text', \
               '[]', 3000, 3001); \
             INSERT INTO `{{ns}}_harbormaster`.harbormaster_buildlogchunk (id, logID, encoding, \
               headOffset, tailOffset, size, chunk) VALUES \
             (1, 1, 'text', 0, 12, 12, 'line one\\r\\nab'), \
             (2, 1, 'text', 12, 28, 16, 'c\\nline three\\nend')"
        ))
        .await;
    Some(test_db)
}

async fn run(test_db: &TestDatabase, log: &str, force: bool) -> Option<Executed> {
    let data = phab_core::php::json_encode(&json!({"logPHID": log, "force": force}));
    let database = test_db.database();
    let mut connection = database.pool().acquire().await.unwrap();
    let task = Task {
        class: "HarbormasterLogWorker",
        data: &data,
        priority: 2000,
        object_phid: Some(log),
    };
    let id = schedule_task(&mut connection, database, task, 1_600_000_000)
        .await
        .unwrap();
    let mut registry = Registry::default();
    registry.register(LogWorker);
    let worker = Worker::new(
        database.clone(),
        Config::default(),
        registry,
        LeaseOwner::new("rust-test"),
    );
    let ran = worker
        .work_on(Some(&[i64::try_from(id).unwrap()]))
        .await
        .unwrap()?;
    Some(ran.outcome.unwrap())
}

#[tokio::test]
async fn finalizes_a_closed_log() {
    let Some(test_db) = setup().await else {
        return;
    };
    let outcome = run(&test_db, "PHID-HMBL-1", false).await;
    assert!(
        matches!(outcome, Some(Executed::Succeeded(_))),
        "{outcome:?}"
    );
    let database = test_db.database();
    let text = b"line one\r\nabc\nline three\nend";

    let sql = format!(
        "SELECT byteLength, chunkFormat, lineMap, filePHID FROM {} WHERE id = 1",
        database.table("harbormaster", "harbormaster_buildlog")
    );
    let row = phab_db::sqlx::query(&sql)
        .fetch_one(database.pool())
        .await
        .unwrap();
    assert_eq!(phab_db::rows::int(&row, "byteLength").unwrap(), 28);
    assert_eq!(phab_db::rows::text(&row, "chunkFormat").unwrap(), "gzip");
    // The first chunk is held back whole (16 bytes or less), then all
    // but the last byte is counted: "\r\n" and two "\n".
    assert_eq!(
        phab_db::rows::text(&row, "lineMap").unwrap(),
        "[[],27,3,\"ZA==\"]"
    );
    let file = phab_db::rows::text(&row, "filePHID").unwrap();

    let sql = format!(
        "SELECT id, encoding, headOffset, tailOffset, size, chunk FROM {} WHERE logID = 1",
        database.table("harbormaster", "harbormaster_buildlogchunk")
    );
    let chunks = phab_db::sqlx::query(&sql)
        .fetch_all(database.pool())
        .await
        .unwrap();
    assert_eq!(chunks.len(), 1);
    let chunk = &chunks[0];
    assert_eq!(phab_db::rows::int(chunk, "id").unwrap(), 3);
    assert_eq!(phab_db::rows::text(chunk, "encoding").unwrap(), "gzip");
    assert_eq!(phab_db::rows::int(chunk, "tailOffset").unwrap(), 28);
    let data: Vec<u8> = phab_db::sqlx::Row::try_get(chunk, "chunk").unwrap();
    assert_eq!(data, phab_diff::deflate::gzdeflate(text));
    let mut inflated = Vec::new();
    flate2::read::DeflateDecoder::new(data.as_slice())
        .read_to_end(&mut inflated)
        .unwrap();
    assert_eq!(inflated, text);

    let sql = format!(
        "SELECT f.name, f.mimeType, f.viewPolicy, f.byteSize, b.data FROM {} f JOIN {} b ON \
         b.id = f.storageHandle WHERE f.phid = ?",
        database.table("file", "file"),
        database.table("file", "file_storageblob")
    );
    let row = phab_db::sqlx::query(&sql)
        .bind(&file)
        .fetch_one(database.pool())
        .await
        .unwrap();
    assert_eq!(
        phab_db::rows::text(&row, "name").unwrap(),
        "harbormaster-log-1.log"
    );
    assert_eq!(
        phab_db::rows::text(&row, "mimeType").unwrap(),
        "application/octet-stream"
    );
    assert_eq!(phab_db::rows::text(&row, "viewPolicy").unwrap(), "no-one");
    let blob: Vec<u8> = phab_db::sqlx::Row::try_get(&row, "data").unwrap();
    assert_eq!(blob, text);
    let sql = format!(
        "SELECT objectPHID, attachmentMode FROM {} WHERE filePHID = ?",
        database.table("file", "file_attachment")
    );
    let row = phab_db::sqlx::query(&sql)
        .bind(&file)
        .fetch_one(database.pool())
        .await
        .unwrap();
    assert_eq!(
        phab_db::rows::text(&row, "objectPHID").unwrap(),
        "PHID-HMBL-1"
    );
    assert_eq!(
        phab_db::rows::text(&row, "attachmentMode").unwrap(),
        "attach"
    );

    // Again: nothing left to do. Forced, with a file: left to PHP.
    let outcome = run(&test_db, "PHID-HMBL-1", false).await;
    assert!(
        matches!(outcome, Some(Executed::Succeeded(_))),
        "{outcome:?}"
    );
    assert!(run(&test_db, "PHID-HMBL-1", true).await.is_none());
    test_db.drop_databases().await;
}

#[tokio::test]
async fn fails_live_and_missing_logs() {
    let Some(test_db) = setup().await else {
        return;
    };
    for (log, expected) in [
        (
            "PHID-HMBL-2",
            "Log \"PHID-HMBL-2\" is still live. Logs can not be finalized until they have \
             closed.",
        ),
        ("PHID-HMBL-9", "Invalid build log PHID \"PHID-HMBL-9\"."),
    ] {
        match run(&test_db, log, false).await {
            Some(Executed::FailedPermanently { message, .. }) => assert_eq!(message, expected),
            other => panic!("{log}: {other:?}"),
        }
    }
    test_db.drop_databases().await;
}
