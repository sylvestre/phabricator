//! The garbage collectors (`phab-worker garbage collect`, the trigger
//! daemon's) against a throwaway `MySQL` database: old rows deleted a batch
//! at a time, retention policies, the collectors' locks, and the objects
//! destroyed with the destruction engine.

use phab_core::Config;
use phab_db::testing::TestDatabase;
use phab_worker::gc::{self, GcError};
use phab_worker::global_lock::lock_name;
use serde_json::{Value, json};

const DATABASES: &[&str] = &[
    "conduit", "user", "feed", "herald", "metamta", "system", "worker", "file", "flag", "search",
    "auth",
];

/// Now, for rows which must look old or fresh.
fn now() -> i64 {
    i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs(),
    )
    .unwrap()
}

async fn count(test_db: &TestDatabase, sql: &str) -> i64 {
    let sql = sql.replace("{ns}", test_db.database().namespace());
    phab_db::sqlx::query_scalar(&sql)
        .fetch_one(test_db.database().pool())
        .await
        .unwrap()
}

async fn collect(test_db: &TestDatabase, config: &Config, key: &str) -> Result<bool, GcError> {
    gc::find(key).unwrap().run(test_db.database(), config).await
}

fn policies(policies: Value) -> Config {
    let mut config = Config::default();
    let mut layer = serde_json::Map::new();
    layer.insert("phd.garbage-collection".to_owned(), policies);
    config.push_layer("test", layer);
    config
}

#[tokio::test]
async fn deletes_old_rows_a_batch_at_a_time() {
    let Some(test_db) = TestDatabase::create(DATABASES).await else {
        return;
    };
    let old = now() - 200 * 86_400;
    let fresh = now() - 86_400;
    // 150 old conduit logs and 3 fresh ones.
    let mut values = Vec::new();
    for _ in 0..150 {
        values.push(format!("('m', '', 1, {old}, {old})"));
    }
    for _ in 0..3 {
        values.push(format!("('m', '', 1, {fresh}, {fresh})"));
    }
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_conduit`.conduit_methodcalllog (method, error, duration, \
             dateCreated, dateModified) VALUES {}",
            values.join(", ")
        ))
        .await;
    let config = Config::default();
    let logs = "SELECT COUNT(*) FROM `{ns}_conduit`.conduit_methodcalllog";
    assert!(collect(&test_db, &config, "conduit.logs").await.unwrap());
    assert_eq!(count(&test_db, logs).await, 53);
    assert!(!collect(&test_db, &config, "conduit.logs").await.unwrap());
    assert_eq!(count(&test_db, logs).await, 3);

    // Kept forever, or for longer than their age.
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_user`.user_log (userPHID, action, oldValue, newValue, details, \
             dateCreated, dateModified, remoteAddr) VALUES \
             ('PHID-USER-a', 'login', '', '', '', {old}, {old}, '')"
        ))
        .await;
    let user_logs = "SELECT COUNT(*) FROM `{ns}_user`.user_log";
    let forever = policies(json!({"user.logs": null}));
    assert!(!collect(&test_db, &forever, "user.logs").await.unwrap());
    let longer = policies(json!({"user.logs": 365 * 86_400}));
    assert!(!collect(&test_db, &longer, "user.logs").await.unwrap());
    assert_eq!(count(&test_db, user_logs).await, 1);
    assert!(!collect(&test_db, &config, "user.logs").await.unwrap());
    assert_eq!(count(&test_db, user_logs).await, 0);

    // Notifications: by the epoch in their chronological key.
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_feed`.feed_storynotification (userPHID, primaryObjectPHID, \
             chronologicalKey, hasViewed) VALUES ('PHID-USER-a', 'PHID-X', {}, 0), \
             ('PHID-USER-a', 'PHID-Y', {}, 0)",
            old << 32,
            (fresh << 32) + 5
        ))
        .await;
    assert!(
        !collect(&test_db, &config, "feed.notifications")
            .await
            .unwrap()
    );
    assert_eq!(
        count(
            &test_db,
            "SELECT COUNT(*) FROM `{ns}_feed`.feed_storynotification"
        )
        .await,
        1
    );

    // Sessions which expired, by MySQL's clock.
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_user`.phabricator_session (phid, userPHID, type, \
             sessionKey, sessionStart, sessionExpires, isPartial, signedLegalpadDocuments) \
             VALUES ('PHID-SSSN-a', 'PHID-USER-a', 'web', 'a', 1, {old}, 0, 0), \
             ('PHID-SSSN-b', 'PHID-USER-a', 'web', 'b', 1, {}, 0, 0)",
            now() + 3600
        ))
        .await;
    assert!(!collect(&test_db, &config, "auth.sessions").await.unwrap());
    assert_eq!(
        count(
            &test_db,
            "SELECT COUNT(*) FROM `{ns}_user`.phabricator_session"
        )
        .await,
        1
    );

    test_db.drop_databases().await;
}

#[tokio::test]
async fn empties_transcripts_and_deletes_archived_tasks() {
    let Some(test_db) = TestDatabase::create(DATABASES).await else {
        return;
    };
    let old = now() - 200 * 86_400;
    let fresh = now() - 86_400;
    let config = Config::default();
    // Herald transcripts are emptied, not deleted.
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_herald`.herald_transcript (phid, time, host, duration, \
             objectPHID, dryRun, objectTranscript, ruleTranscripts, conditionTranscripts, \
             applyTranscripts, garbageCollected) VALUES \
             ('PHID-HLXS-1', {old}, 'h', 1, 'PHID-X', 0, 'o', 'r', 'c', 'a', 0), \
             ('PHID-HLXS-2', {fresh}, 'h', 1, 'PHID-X', 0, 'o', 'r', 'c', 'a', 0)"
        ))
        .await;
    assert!(
        !collect(&test_db, &config, "herald.transcripts")
            .await
            .unwrap()
    );
    assert_eq!(
        count(
            &test_db,
            "SELECT COUNT(*) FROM `{ns}_herald`.herald_transcript WHERE garbageCollected = 1 \
             AND objectTranscript = '' AND applyTranscripts = ''"
        )
        .await,
        1
    );

    // Archived tasks go with their data.
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_worker`.worker_taskdata (id, data) VALUES (7, '{{}}'), \
             (8, '{{}}'); \
             INSERT INTO `{{ns}}_worker`.worker_archivetask (id, taskClass, failureCount, \
             dataID, result, duration, dateCreated, dateModified, priority) VALUES \
             (1, 'X', 0, 7, 0, 1, {old}, {old}, 2000), (2, 'X', 0, 8, 0, 1, {fresh}, {fresh}, \
             2000)"
        ))
        .await;
    assert!(!collect(&test_db, &config, "worker.tasks").await.unwrap());
    assert_eq!(
        count(
            &test_db,
            "SELECT COUNT(*) FROM `{ns}_worker`.worker_archivetask WHERE id = 2"
        )
        .await
            + count(
                &test_db,
                "SELECT COUNT(*) FROM `{ns}_worker`.worker_taskdata WHERE id = 8"
            )
            .await,
        2
    );
    assert_eq!(
        count(
            &test_db,
            "SELECT COUNT(*) FROM `{ns}_worker`.worker_taskdata"
        )
        .await,
        1
    );
    test_db.drop_databases().await;
}

#[tokio::test]
async fn waits_for_the_collectors_lock() {
    let Some(test_db) = TestDatabase::create(DATABASES).await else {
        return;
    };
    let old = now() - 200 * 86_400;
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_system`.system_actionlog (actorHash, actorIdentity, action, \
             score, epoch) VALUES ('h', 'i', 'a', 1, {old})"
        ))
        .await;
    let database = test_db.database();
    let mut other = database.pool().acquire().await.unwrap();
    let name = lock_name(
        database.namespace(),
        "gc",
        &[("collector", "system.actions")],
    );
    let _: Option<i64> = phab_db::sqlx::query_scalar("SELECT GET_LOCK(?, 0)")
        .bind(&name)
        .fetch_one(&mut *other)
        .await
        .unwrap();
    // Another process collects: nothing done, no more garbage.
    let config = Config::default();
    assert!(!collect(&test_db, &config, "system.actions").await.unwrap());
    let actions = "SELECT COUNT(*) FROM `{ns}_system`.system_actionlog";
    assert_eq!(count(&test_db, actions).await, 1);
    let _: Option<i64> = phab_db::sqlx::query_scalar("SELECT RELEASE_LOCK(?)")
        .bind(&name)
        .fetch_one(&mut *other)
        .await
        .unwrap();
    drop(other);
    assert!(!collect(&test_db, &config, "system.actions").await.unwrap());
    assert_eq!(count(&test_db, actions).await, 0);
    test_db.drop_databases().await;
}

#[tokio::test]
async fn collects_the_ngrams_of_common_ngrams() {
    let databases = [
        "differential",
        "calendar",
        "dashboard",
        "project",
        "repository",
        "user",
    ];
    let Some(test_db) = TestDatabase::create(&databases).await else {
        return;
    };
    test_db
        .execute(
            "INSERT INTO `{ns}_user`.user_user_fngrams_common (ngram, needsCollection) VALUES \
             ('abc', 1), ('xyz', 0); \
             INSERT INTO `{ns}_user`.user_user_fngrams (documentID, ngram) VALUES \
             (1, 'abc'), (2, 'abc'), (1, 'xyz'), (1, 'def')",
        )
        .await;
    let config = Config::default();
    assert!(
        collect(&test_db, &config, "search.ferret.ngram")
            .await
            .unwrap()
    );
    assert_eq!(
        count(
            &test_db,
            "SELECT COUNT(*) FROM `{ns}_user`.user_user_fngrams WHERE ngram = 'abc'"
        )
        .await,
        0
    );
    assert_eq!(
        count(
            &test_db,
            "SELECT COUNT(*) FROM `{ns}_user`.user_user_fngrams"
        )
        .await,
        2
    );
    assert!(
        !collect(&test_db, &config, "search.ferret.ngram")
            .await
            .unwrap()
    );
    test_db.drop_databases().await;
}

/// File 1 (F1, blob 11), expired, subscribed to by alice, flagged, with a
/// commented transaction, a notification, ngrams, an index version and
/// mail properties; file 2 shares blob 11 and expires too; file 3 (blob 12)
/// lives on.
async fn files(test_db: &TestDatabase) {
    let old = now() - 3600;
    let file = |id: i64, blob: i64, ttl: &str| {
        format!(
            "({id}, 'PHID-FILE-{id}', 'f', 1, 'blob', 'raw', '{blob}', 1, 1, '{{}}', {ttl}, 'k', \
             'public')"
        )
    };
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_file`.file (id, phid, name, byteSize, storageEngine, \
             storageFormat, storageHandle, dateCreated, dateModified, metadata, ttl, mailKey, \
             viewPolicy) VALUES {}, {}, {}; \
             INSERT INTO `{{ns}}_file`.file_storageblob (id, data, dateCreated, dateModified) \
             VALUES (11, 'a', 1, 1), (12, 'b', 1, 1); \
             INSERT INTO `{{ns}}_file`.edge (src, type, dst, dateCreated, seq) VALUES \
             ('PHID-FILE-1', 21, 'PHID-USER-alice', 1, 0); \
             INSERT INTO `{{ns}}_user`.edge (src, type, dst, dateCreated, seq) VALUES \
             ('PHID-USER-alice', 22, 'PHID-FILE-1', 1, 0); \
             INSERT INTO `{{ns}}_flag`.flag (ownerPHID, type, objectPHID, reasonPHID, color, \
             note, dateCreated, dateModified) VALUES \
             ('PHID-USER-alice', 'FILE', 'PHID-FILE-1', 'PHID-USER-alice', 0, '', 1, 1); \
             INSERT INTO `{{ns}}_file`.file_transaction (id, phid, authorPHID, objectPHID, \
             viewPolicy, editPolicy, commentPHID, commentVersion, transactionType, oldValue, \
             newValue, contentSource, metadata, dateCreated, dateModified) VALUES \
             (5, 'PHID-XACT-FILE-5', 'PHID-USER-alice', 'PHID-FILE-1', 'public', 'public', \
             'PHID-XCMT-FILE-6', 1, 'core:comment', 'null', 'null', '{{}}', '{{}}', 1, 1); \
             INSERT INTO `{{ns}}_file`.file_transaction_comment (id, phid, transactionPHID, \
             authorPHID, viewPolicy, editPolicy, commentVersion, content, contentSource, \
             isDeleted, dateCreated, dateModified) VALUES (6, 'PHID-XCMT-FILE-6', \
             'PHID-XACT-FILE-5', 'PHID-USER-alice', 'public', 'public', 1, 'hi', '{{}}', 0, 1, \
             1); \
             INSERT INTO `{{ns}}_file`.file_filename_ngrams (objectID, ngram) VALUES (1, 'f'), \
             (3, 'f'); \
             INSERT INTO `{{ns}}_feed`.feed_storynotification (userPHID, primaryObjectPHID, \
             chronologicalKey, hasViewed) VALUES ('PHID-USER-alice', 'PHID-FILE-1', 1, 0); \
             INSERT INTO `{{ns}}_search`.search_indexversion (objectPHID, extensionKey, version, \
             indexVersion, indexEpoch) VALUES ('PHID-FILE-1', 'fulltext', 'v', 'i', 1); \
             INSERT INTO `{{ns}}_metamta`.metamta_mailproperties (objectPHID, mailProperties, \
             dateCreated, dateModified) VALUES ('PHID-FILE-1', '{{}}', 1, 1)",
            file(1, 11, &old.to_string()),
            file(2, 11, &old.to_string()),
            file(3, 12, "NULL"),
        ))
        .await;
}

/// The destruction log: class, root, PHID and monogram, in order.
async fn destruction_log(
    test_db: &TestDatabase,
) -> Vec<(String, Option<i64>, Option<String>, Option<String>)> {
    let sql = format!(
        "SELECT CAST(id AS SIGNED) id, objectClass, CAST(rootLogID AS SIGNED) rootLogID, \
         objectPHID, objectMonogram FROM {} ORDER BY id",
        test_db.database().table("system", "system_destructionlog")
    );
    let found = phab_db::sqlx::query(&sql)
        .fetch_all(test_db.database().pool())
        .await
        .unwrap();
    let first = found
        .first()
        .map(|row| phab_db::rows::int(row, "id").unwrap());
    found
        .iter()
        .map(|row| {
            (
                phab_db::rows::text(row, "objectClass").unwrap(),
                phab_db::rows::opt_int(row, "rootLogID")
                    .unwrap()
                    .map(|root| root - first.unwrap() + 1),
                phab_db::rows::opt_text(row, "objectPHID").unwrap(),
                phab_db::rows::opt_text(row, "objectMonogram").unwrap(),
            )
        })
        .collect()
}

#[tokio::test]
async fn destroys_expired_files() {
    let Some(test_db) = TestDatabase::create(DATABASES).await else {
        return;
    };
    files(&test_db).await;
    let config = Config::default();
    assert!(!collect(&test_db, &config, "files.ttl").await.unwrap());
    let phid = |text: &str| Some(text.to_owned());
    assert_eq!(
        destruction_log(&test_db).await,
        [
            (
                "PhabricatorFile".to_owned(),
                None,
                phid("PHID-FILE-1"),
                phid("F1")
            ),
            (
                "PhabricatorFileTransaction".to_owned(),
                Some(1),
                phid("PHID-XACT-FILE-5"),
                None
            ),
            (
                "PhabricatorFileTransactionComment".to_owned(),
                Some(1),
                phid("PHID-XCMT-FILE-6"),
                None
            ),
            // The engine's first row stays the root of the batch.
            (
                "PhabricatorFile".to_owned(),
                Some(1),
                phid("PHID-FILE-2"),
                phid("F2")
            ),
        ]
    );
    for (sql, expected) in [
        ("SELECT COUNT(*) FROM `{ns}_file`.file", 1),
        // The blob went with the last file using it.
        (
            "SELECT COUNT(*) FROM `{ns}_file`.file_storageblob WHERE id = 11",
            0,
        ),
        (
            "SELECT COUNT(*) FROM `{ns}_file`.file_storageblob WHERE id = 12",
            1,
        ),
        ("SELECT COUNT(*) FROM `{ns}_file`.edge", 0),
        ("SELECT COUNT(*) FROM `{ns}_user`.edge", 0),
        ("SELECT COUNT(*) FROM `{ns}_flag`.flag", 0),
        ("SELECT COUNT(*) FROM `{ns}_file`.file_transaction", 0),
        (
            "SELECT COUNT(*) FROM `{ns}_file`.file_transaction_comment",
            0,
        ),
        ("SELECT COUNT(*) FROM `{ns}_file`.file_filename_ngrams", 1),
        ("SELECT COUNT(*) FROM `{ns}_feed`.feed_storynotification", 0),
        ("SELECT COUNT(*) FROM `{ns}_search`.search_indexversion", 0),
        (
            "SELECT COUNT(*) FROM `{ns}_metamta`.metamta_mailproperties",
            0,
        ),
    ] {
        assert_eq!(count(&test_db, sql).await, expected, "{sql}");
    }
    test_db.drop_databases().await;
}

#[tokio::test]
async fn leaves_files_it_cannot_destroy_to_php() {
    let Some(test_db) = TestDatabase::create(DATABASES).await else {
        return;
    };
    files(&test_db).await;
    let config = Config::default();
    for (statement, reason, undo) in [
        (
            "UPDATE `{ns}_file`.file SET storageEngine = 'amazon-s3' WHERE id = 2",
            "storage engines",
            "UPDATE `{ns}_file`.file SET storageEngine = 'blob' WHERE id = 2",
        ),
        (
            "INSERT INTO `{ns}_file`.file_transformedfile (originalPHID, transform, \
             transformedPHID, dateCreated, dateModified) VALUES ('PHID-FILE-2', 'thumb', \
             'PHID-FILE-3', 1, 1), ('PHID-FILE-3', 'thumb', 'PHID-FILE-9', 1, 1)",
            "thumbnails of thumbnails",
            "DELETE FROM `{ns}_file`.file_transformedfile",
        ),
        (
            "INSERT INTO `{ns}_worker`.worker_activetask (id, taskClass, failureCount, \
             dataID, priority, objectPHID, dateCreated, dateModified) VALUES \
             (1, 'X', 0, 1, 2000, 'PHID-FILE-2', 1, 1)",
            "queued tasks",
            "DELETE FROM `{ns}_worker`.worker_activetask",
        ),
        (
            "INSERT INTO `{ns}_file`.edge (src, type, dst, dateCreated, seq) VALUES \
             ('PHID-FILE-2', 9999, 'PHID-USER-alice', 1, 0)",
            "inverse",
            "DELETE FROM `{ns}_file`.edge WHERE type = 9999",
        ),
    ] {
        test_db.execute(statement).await;
        let Err(GcError::Unsupported(message)) = collect(&test_db, &config, "files.ttl").await
        else {
            panic!("{statement} was collected");
        };
        assert!(message.contains(reason), "{message}");
        // Nothing written, not even for file 1.
        assert_eq!(
            count(&test_db, "SELECT COUNT(*) FROM `{ns}_file`.file").await,
            3
        );
        assert_eq!(
            count(
                &test_db,
                "SELECT COUNT(*) FROM `{ns}_system`.system_destructionlog"
            )
            .await,
            0
        );
        test_db.execute(undo).await;
    }
    test_db.drop_databases().await;
}

#[tokio::test]
async fn destroys_sent_mail_and_external_requests() {
    let Some(test_db) = TestDatabase::create(DATABASES).await else {
        return;
    };
    files(&test_db).await;
    let old = now() - 100 * 86_400;
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_metamta`.metamta_mail (id, phid, parameters, status, \
             dateCreated, dateModified) VALUES (1, 'PHID-MTAM-1', '{{\"subject\":\"s\"}}', \
             'sent', {old}, {old}), (2, 'PHID-MTAM-2', '{{}}', 'sent', {now}, {now}); \
             INSERT INTO `{{ns}}_metamta`.edge (src, type, dst, dateCreated, seq) VALUES \
             ('PHID-MTAM-1', 57, 'PHID-USER-alice', 1, 0), \
             ('PHID-MTAM-2', 57, 'PHID-USER-alice', 1, 0); \
             INSERT INTO `{{ns}}_file`.file_externalrequest (filePHID, ttl, uri, uriIndex, \
             isSuccessful, dateCreated, dateModified) VALUES \
             ('PHID-FILE-3', {old}, 'http://a', 'aaaaaaaaaaaa', 1, 1, 1), \
             ('PHID-FILE-gone', {old}, 'http://b', 'bbbbbbbbbbbb', 1, 1, 1)",
            now = now()
        ))
        .await;
    let config = Config::default();
    assert!(!collect(&test_db, &config, "metamta.sent").await.unwrap());
    assert_eq!(
        count(&test_db, "SELECT COUNT(*) FROM `{ns}_metamta`.metamta_mail").await,
        1
    );
    assert_eq!(
        count(&test_db, "SELECT COUNT(*) FROM `{ns}_metamta`.edge").await,
        1
    );
    assert!(
        !collect(&test_db, &config, "files.externalttl")
            .await
            .unwrap()
    );
    let phid = |text: &str| Some(text.to_owned());
    assert_eq!(
        destruction_log(&test_db).await,
        [
            (
                "PhabricatorMetaMTAMail".to_owned(),
                None,
                phid("PHID-MTAM-1"),
                None
            ),
            (
                "PhabricatorFileExternalRequest".to_owned(),
                None,
                None,
                None
            ),
            (
                "PhabricatorFile".to_owned(),
                Some(2),
                phid("PHID-FILE-3"),
                phid("F3")
            ),
            (
                "PhabricatorFileExternalRequest".to_owned(),
                Some(2),
                None,
                None
            ),
        ]
    );
    assert_eq!(
        count(
            &test_db,
            "SELECT COUNT(*) FROM `{ns}_file`.file_externalrequest"
        )
        .await,
        0
    );
    assert_eq!(
        count(
            &test_db,
            "SELECT COUNT(*) FROM `{ns}_file`.file_storageblob"
        )
        .await,
        1
    );

    // Mail with attachments: left to PHP.
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_metamta`.metamta_mail (id, phid, parameters, status, \
             dateCreated, dateModified) VALUES (3, 'PHID-MTAM-3', \
             '{{\"attachments\":[{{\"filePHID\":\"PHID-FILE-1\"}}]}}', 'sent', {old}, {old})"
        ))
        .await;
    assert!(matches!(
        collect(&test_db, &config, "metamta.sent").await,
        Err(GcError::Unsupported(_))
    ));
    test_db.drop_databases().await;
}
