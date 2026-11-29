//! `PhabricatorRepositoryIdentityChangeWorker` against a throwaway `MySQL`
//! database: the identities related to a user or an address resolved
//! again, a destroyed manual user forgotten.

use phab_core::Config;
use phab_db::testing::TestDatabase;
use phab_db::worker::{Task, schedule_task};
use phab_worker::handlers::identity::IdentityChangeWorker;
use phab_worker::{Executed, LeaseOwner, Registry, Worker};
use serde_json::{Value, json};

const DATABASES: &[&str] = &["worker", "repository", "user"];

/// Alice, with `alice@example.com`; identity 1 "Alice <alice@example.com>"
/// guessed as nobody yet, identity 2 "bob <bob@example.com>" manually set
/// to a destroyed user, identity 3 "carol <carol@example.com>" unrelated.
async fn setup() -> Option<TestDatabase> {
    let test_db = TestDatabase::create(DATABASES).await?;
    let identity = |id: i64, name: &str, manual: &str, email: &str| {
        let hash = phab_core::hash::digest_for_index(name.as_bytes());
        format!(
            "({id}, 'PHID-RIDT-{id}', 1, 1, NULL, {manual}, {manual}, '{hash}', '{name}', \
             'utf8', 'PHID-CMIT-1', '{email}')"
        )
    };
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_user`.user (id, phid, userName, realName, dateCreated, \
               dateModified, conduitCertificate, isSystemAgent, isDisabled, isAdmin, \
               isEmailVerified, isApproved, accountSecret, isEnrolledInMultiFactor, \
               isMailingList) VALUES \
             (5, 'PHID-USER-alice', 'alice', 'Alice', 1, 1, 'c', 0, 0, 0, 1, 1, 's', 0, 0); \
             INSERT INTO `{{ns}}_user`.user_email (phid, userPHID, address, isVerified, \
               isPrimary, dateCreated, dateModified) VALUES \
             ('PHID-EADR-alice', 'PHID-USER-alice', 'alice@example.com', 1, 1, 1, 1); \
             INSERT INTO `{{ns}}_repository`.repository_identity (id, phid, dateCreated, \
               dateModified, automaticGuessedUserPHID, manuallySetUserPHID, \
               currentEffectiveUserPHID, identityNameHash, identityNameRaw, \
               identityNameEncoding, authorPHID, emailAddress) VALUES {}, {}, {}",
            identity(1, "Alice <alice@example.com>", "NULL", "alice@example.com"),
            identity(
                2,
                "bob <bob@example.com>",
                "'PHID-USER-gone'",
                "bob@example.com"
            ),
            identity(3, "carol <carol@example.com>", "NULL", "carol@example.com"),
        ))
        .await;
    Some(test_db)
}

async fn run(test_db: &TestDatabase, data: &Value) -> Option<Executed> {
    let data = phab_core::php::json_encode(data);
    let database = test_db.database();
    let mut connection = database.pool().acquire().await.unwrap();
    let task = Task {
        class: "PhabricatorRepositoryIdentityChangeWorker",
        data: &data,
        priority: 2000,
        object_phid: None,
    };
    let id = schedule_task(&mut connection, database, task, 1_600_000_000)
        .await
        .unwrap();
    let mut registry = Registry::default();
    registry.register(IdentityChangeWorker);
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

/// Each identity: its automatic, manual and effective users, and whether
/// it was saved again.
async fn identities(
    test_db: &TestDatabase,
) -> Vec<(Option<String>, Option<String>, Option<String>, bool)> {
    let sql = format!(
        "SELECT automaticGuessedUserPHID a, manuallySetUserPHID m, currentEffectiveUserPHID e, \
         dateModified FROM {} ORDER BY id",
        test_db
            .database()
            .table("repository", "repository_identity")
    );
    phab_db::sqlx::query(&sql)
        .fetch_all(test_db.database().pool())
        .await
        .unwrap()
        .iter()
        .map(|row| {
            (
                phab_db::rows::opt_text(row, "a").unwrap(),
                phab_db::rows::opt_text(row, "m").unwrap(),
                phab_db::rows::opt_text(row, "e").unwrap(),
                phab_db::rows::int(row, "dateModified").unwrap() > 1,
            )
        })
        .collect()
}

#[tokio::test]
async fn updates_the_related_identities() {
    let Some(test_db) = setup().await else {
        return;
    };
    // The address of identity 1, and the destroyed user of identity 2 (as
    // an old task's `userPHID`).
    let outcome = run(
        &test_db,
        &json!({"emailAddresses": ["alice@example.com"], "userPHID": "PHID-USER-gone"}),
    )
    .await;
    assert!(
        matches!(outcome, Some(Executed::Succeeded(_))),
        "{outcome:?}"
    );
    let alice = Some("PHID-USER-alice".to_owned());
    assert_eq!(
        identities(&test_db).await,
        [
            (alice.clone(), None, alice, true),
            (None, None, None, true),
            (None, None, None, false),
        ]
    );
    // Nothing related: nothing to do. Not a list: left to PHP.
    let outcome = run(&test_db, &json!({"relatedPHIDs": ["PHID-USER-none"]})).await;
    assert!(
        matches!(outcome, Some(Executed::Succeeded(_))),
        "{outcome:?}"
    );
    assert!(
        run(&test_db, &json!({"emailAddresses": "x@y"}))
            .await
            .is_none()
    );
    test_db.drop_databases().await;
}
