//! `FileDeletionWorker` against a throwaway `MySQL` database: a deleted
//! file destroyed with its data, transactions and edges, the task data PHP
//! fails for good, and the files left to PHP.

use phab_core::Config;
use phab_db::testing::TestDatabase;
use phab_db::worker::{Task, schedule_task};
use phab_worker::handlers::file_deletion::FileDeletionWorker;
use phab_worker::{Executed, LeaseOwner, Registry, Worker};
use serde_json::{Value, json};

const DATABASES: &[&str] = &[
    "worker", "file", "user", "feed", "flag", "search", "metamta", "system", "auth", "herald",
];

/// F1 (blob 11, deleted by its author, subscribed to by alice, with its
/// delete transaction) and F2 (in S3).
async fn setup() -> Option<TestDatabase> {
    let test_db = TestDatabase::create(DATABASES).await?;
    test_db
        .execute(
            "INSERT INTO `{ns}_file`.file (id, phid, name, byteSize, storageEngine, \
             storageFormat, storageHandle, dateCreated, dateModified, metadata, mailKey, \
             viewPolicy, isDeleted) VALUES \
             (1, 'PHID-FILE-1', 'a.txt', 1, 'blob', 'raw', '11', 1, 1, '{}', 'k', 'public', 1), \
             (2, 'PHID-FILE-2', 'b.txt', 1, 'amazon-s3', 'raw', 'x/y', 1, 1, '{}', 'k', \
             'public', 1); \
             INSERT INTO `{ns}_file`.file_storageblob (id, data, dateCreated, dateModified) \
             VALUES (11, 'a', 1, 1); \
             INSERT INTO `{ns}_file`.edge (src, type, dst, dateCreated, seq) VALUES \
             ('PHID-FILE-1', 21, 'PHID-USER-alice', 1, 0); \
             INSERT INTO `{ns}_user`.edge (src, type, dst, dateCreated, seq) VALUES \
             ('PHID-USER-alice', 22, 'PHID-FILE-1', 1, 0); \
             INSERT INTO `{ns}_file`.file_transaction (id, phid, authorPHID, objectPHID, \
             viewPolicy, editPolicy, commentPHID, commentVersion, transactionType, oldValue, \
             newValue, contentSource, metadata, dateCreated, dateModified) VALUES \
             (5, 'PHID-XACT-FILE-5', 'PHID-USER-alice', 'PHID-FILE-1', 'public', 'public', \
             NULL, 0, 'file:delete', '\"active\"', '\"deleted\"', '{}', '{}', 1, 1); \
             INSERT INTO `{ns}_file`.file_filename_ngrams (objectID, ngram) VALUES (1, 'a.t')",
        )
        .await;
    Some(test_db)
}

async fn run(test_db: &TestDatabase, data: &Value) -> Option<Executed> {
    let data = phab_core::php::json_encode(data);
    let database = test_db.database();
    let mut connection = database.pool().acquire().await.unwrap();
    let task = Task {
        class: "FileDeletionWorker",
        data: &data,
        priority: 4000,
        object_phid: None,
    };
    let id = schedule_task(&mut connection, database, task, 1_600_000_000)
        .await
        .unwrap();
    drop(connection);
    let mut registry = Registry::default();
    registry.register(FileDeletionWorker);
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

async fn count(test_db: &TestDatabase, sql: &str) -> i64 {
    let sql = sql.replace("{ns}", test_db.database().namespace());
    phab_db::sqlx::query_scalar(&sql)
        .fetch_one(test_db.database().pool())
        .await
        .unwrap()
}

#[tokio::test]
async fn destroys_the_file() {
    let Some(test_db) = setup().await else {
        return;
    };
    let outcome = run(&test_db, &json!({"objectPHID": "PHID-FILE-1"})).await;
    assert!(
        matches!(outcome, Some(Executed::Succeeded(_))),
        "{outcome:?}"
    );
    for (sql, expected) in [
        ("SELECT COUNT(*) FROM `{ns}_file`.file", 1),
        ("SELECT COUNT(*) FROM `{ns}_file`.file_storageblob", 0),
        ("SELECT COUNT(*) FROM `{ns}_file`.edge", 0),
        ("SELECT COUNT(*) FROM `{ns}_user`.edge", 0),
        ("SELECT COUNT(*) FROM `{ns}_file`.file_transaction", 0),
        ("SELECT COUNT(*) FROM `{ns}_file`.file_filename_ngrams", 0),
        (
            "SELECT COUNT(*) FROM `{ns}_system`.system_destructionlog WHERE \
             objectClass = 'PhabricatorFile' AND objectPHID = 'PHID-FILE-1' AND \
             objectMonogram = 'F1' AND rootLogID IS NULL",
            1,
        ),
        (
            "SELECT COUNT(*) FROM `{ns}_system`.system_destructionlog l JOIN \
             `{ns}_system`.system_destructionlog r ON l.rootLogID = r.id WHERE \
             l.objectClass = 'PhabricatorFileTransaction' AND \
             l.objectPHID = 'PHID-XACT-FILE-5' AND r.objectPHID = 'PHID-FILE-1'",
            1,
        ),
    ] {
        assert_eq!(count(&test_db, sql).await, expected, "{sql}");
    }
    // Gone now: PHP fails the task for good.
    let outcome = run(&test_db, &json!({"objectPHID": "PHID-FILE-1"})).await;
    let Some(Executed::FailedPermanently { message, .. }) = outcome else {
        panic!("{outcome:?}");
    };
    assert_eq!(message, "File \"PHID-FILE-1\" does not exist.");
    test_db.drop_databases().await;
}

#[tokio::test]
async fn fails_or_declines_like_php() {
    let Some(test_db) = setup().await else {
        return;
    };
    for data in [json!({}), json!({"objectPHID": ""}), json!([])] {
        let outcome = run(&test_db, &data).await;
        let Some(Executed::FailedPermanently { message, .. }) = outcome else {
            panic!("{data}: {outcome:?}");
        };
        assert_eq!(message, "No \"objectPHID\" in task data.");
    }
    // S3, and a PHID which isn't a string: left to PHP.
    assert!(
        run(&test_db, &json!({"objectPHID": "PHID-FILE-2"}))
            .await
            .is_none()
    );
    assert!(
        run(&test_db, &json!({"objectPHID": ["PHID-FILE-1"]}))
            .await
            .is_none()
    );
    assert_eq!(
        count(&test_db, "SELECT COUNT(*) FROM `{ns}_file`.file").await,
        2
    );
    assert_eq!(
        count(
            &test_db,
            "SELECT COUNT(*) FROM `{ns}_system`.system_destructionlog"
        )
        .await,
        0
    );
    test_db.drop_databases().await;
}

/// `PhabricatorFile::delete()` deletes the file's transforms with it
/// (rows, marks and data, without log rows or extensions) and the rows
/// marking it as a transform; a transform whose original is gone doesn't
/// load; thumbnails of thumbnails are left to PHP.
#[tokio::test]
async fn destroys_transforms_with_the_file() {
    let Some(test_db) = setup().await else {
        return;
    };
    let file = |id: i64, blob: i64| {
        format!(
            "({id}, 'PHID-FILE-{id}', 't.png', 1, 'blob', 'raw', '{blob}', 1, 1, '{{}}', 'k', \
             'public', 0)"
        )
    };
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_file`.file (id, phid, name, byteSize, storageEngine, \
             storageFormat, storageHandle, dateCreated, dateModified, metadata, mailKey, \
             viewPolicy, isDeleted) VALUES {}, {}, {}, {}, {}, {}, {}, {}; \
             INSERT INTO `{{ns}}_file`.file_storageblob (id, data, dateCreated, dateModified) \
             VALUES (13, 'c', 1, 1), (16, 'f', 1, 1), (17, 'g', 1, 1), (18, 'h', 1, 1); \
             INSERT INTO `{{ns}}_file`.file_transformedfile (id, originalPHID, transform, \
             transformedPHID, dateCreated, dateModified) VALUES \
             (1, 'PHID-FILE-1', 'preview', 'PHID-FILE-3', 1, 1), \
             (2, 'PHID-FILE-1', 'thumbgrid', 'PHID-FILE-4', 1, 1), \
             (3, 'PHID-FILE-1', 'profile', 'PHID-FILE-404', 1, 1), \
             (4, 'PHID-FILE-7', 'preview', 'PHID-FILE-6', 1, 1), \
             (5, 'PHID-FILE-gone', 'preview', 'PHID-FILE-8', 1, 1), \
             (6, 'PHID-FILE-9', 'preview', 'PHID-FILE-10', 1, 1), \
             (7, 'PHID-FILE-10', 'preview', 'PHID-FILE-11', 1, 1)",
            // F3 and F4, thumbnails of F1, F4 with F1's data.
            file(3, 13),
            file(4, 11),
            // F6, a thumbnail of F7.
            file(6, 16),
            file(7, 17),
            // F8, a thumbnail of a file which is gone.
            file(8, 18),
            // F10 and F11: a thumbnail of F9, and its thumbnail.
            file(9, 18),
            file(10, 18),
            file(11, 18),
        ))
        .await;
    let outcome = run(&test_db, &json!({"objectPHID": "PHID-FILE-1"})).await;
    assert!(
        matches!(outcome, Some(Executed::Succeeded(_))),
        "{outcome:?}"
    );
    for (sql, expected) in [
        (
            "SELECT COUNT(*) FROM `{ns}_file`.file WHERE id IN (1, 3, 4)",
            0,
        ),
        (
            "SELECT COUNT(*) FROM `{ns}_file`.file_storageblob WHERE id IN (11, 13)",
            0,
        ),
        // The row naming a file which is gone stays.
        (
            "SELECT COUNT(*) FROM `{ns}_file`.file_transformedfile \
             WHERE originalPHID = 'PHID-FILE-1' AND id = 3",
            1,
        ),
        (
            "SELECT COUNT(*) FROM `{ns}_file`.file_transformedfile \
             WHERE originalPHID = 'PHID-FILE-1'",
            1,
        ),
        (
            "SELECT COUNT(*) FROM `{ns}_system`.system_destructionlog",
            2,
        ),
    ] {
        assert_eq!(count(&test_db, sql).await, expected, "{sql}");
    }
    // A transform: its mark goes with it, its original stays.
    let outcome = run(&test_db, &json!({"objectPHID": "PHID-FILE-6"})).await;
    assert!(
        matches!(outcome, Some(Executed::Succeeded(_))),
        "{outcome:?}"
    );
    assert_eq!(
        count(
            &test_db,
            "SELECT COUNT(*) FROM `{ns}_file`.file_transformedfile WHERE id = 4"
        )
        .await,
        0
    );
    assert_eq!(
        count(
            &test_db,
            "SELECT COUNT(*) FROM `{ns}_file`.file WHERE id IN (6, 7)"
        )
        .await,
        1
    );
    // A transform whose original is gone doesn't load.
    let outcome = run(&test_db, &json!({"objectPHID": "PHID-FILE-8"})).await;
    let Some(Executed::FailedPermanently { message, .. }) = outcome else {
        panic!("{outcome:?}");
    };
    assert_eq!(message, "File \"PHID-FILE-8\" does not exist.");
    // Thumbnails of thumbnails, either way: PHP's.
    for phid in ["PHID-FILE-9", "PHID-FILE-10", "PHID-FILE-11"] {
        assert!(
            run(&test_db, &json!({"objectPHID": phid})).await.is_none(),
            "{phid}"
        );
    }
    test_db.drop_databases().await;
}
