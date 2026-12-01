//! `phab-worker trigger-daemon` against a throwaway `MySQL` database:
//! triggers scheduled and run as PHP's daemon does, the trigger lock,
//! garbage collection during the iteration, and what is left to PHP.

use phab_core::Config;
use phab_db::testing::TestDatabase;
use phab_worker::global_lock::lock_name;
use phab_worker::trigger_daemon::{DaemonError, TriggerDaemon};
use serde_json::{Value, json};

/// Every database a garbage collection cycle reads.
const DATABASES: &[&str] = &[
    "worker",
    "conduit",
    "differential",
    "repository",
    "feed",
    "herald",
    "metamta",
    "user",
    "auth",
    "cache",
    "daemon",
    "file",
    "system",
    "search",
    "flag",
    "passphrase",
    "calendar",
    "dashboard",
    "project",
];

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

/// Adds a trigger, as `PhabricatorWorkerTrigger::save()` numbers it.
async fn trigger(test_db: &TestDatabase, id: i64, clock: (&str, Value), action: (&str, Value)) {
    let quote = |value: &Value| value.to_string().replace('\'', "''");
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_worker`.lisk_counter (counterName, counterValue) VALUES \
             ('trigger.version', 1) ON DUPLICATE KEY UPDATE counterValue = counterValue + 1; \
             INSERT INTO `{{ns}}_worker`.worker_trigger (id, phid, triggerVersion, clockClass, \
             clockProperties, actionClass, actionProperties) SELECT {id}, \
             'PHID-TRIG-{id}', counterValue, '{}', '{}', '{}', '{}' FROM \
             `{{ns}}_worker`.lisk_counter WHERE counterName = 'trigger.version'",
            clock.0,
            quote(&clock.1),
            action.0,
            quote(&action.1),
        ))
        .await;
}

/// The events: trigger, last and next epochs.
async fn events(test_db: &TestDatabase) -> Vec<(i64, Option<i64>, Option<i64>)> {
    let sql = format!(
        "SELECT triggerID, lastEventEpoch, nextEventEpoch FROM {} ORDER BY triggerID",
        test_db.database().table("worker", "worker_triggerevent")
    );
    phab_db::sqlx::query(&sql)
        .fetch_all(test_db.database().pool())
        .await
        .unwrap()
        .iter()
        .map(|row| {
            (
                phab_db::rows::int(row, "triggerID").unwrap(),
                phab_db::rows::opt_int(row, "lastEventEpoch").unwrap(),
                phab_db::rows::opt_int(row, "nextEventEpoch").unwrap(),
            )
        })
        .collect()
}

/// The queued tasks: class, priority, object and data.
async fn queued(test_db: &TestDatabase) -> Vec<(String, i64, String, String)> {
    let sql = format!(
        "SELECT t.taskClass, t.priority, t.objectPHID, d.data FROM {} t JOIN {} d ON \
         d.id = t.dataID ORDER BY t.id",
        test_db.database().table("worker", "worker_activetask"),
        test_db.database().table("worker", "worker_taskdata"),
    );
    phab_db::sqlx::query(&sql)
        .fetch_all(test_db.database().pool())
        .await
        .unwrap()
        .iter()
        .map(|task| {
            (
                phab_db::rows::text(task, "taskClass").unwrap(),
                phab_db::rows::int(task, "priority").unwrap(),
                phab_db::rows::text(task, "objectPHID").unwrap(),
                phab_db::rows::text(task, "data").unwrap(),
            )
        })
        .collect()
}

fn schedule_task() -> (&'static str, Value) {
    (
        "PhabricatorScheduleTaskTriggerAction",
        json!({
            "class": "PhabricatorCalendarImportReloadWorker",
            "data": {"importPHID": "PHID-CIMP-1", "via": "trigger"},
            "options": {"objectPHID": "PHID-CIMP-1", "priority": 4000},
        }),
    )
}

#[tokio::test]
async fn schedules_and_runs_triggers() {
    let Some(test_db) = TestDatabase::create(DATABASES).await else {
        return;
    };
    trigger(
        &test_db,
        1,
        ("PhabricatorMetronomicTriggerClock", json!({"period": 3600})),
        schedule_task(),
    )
    .await;
    // PHP's query skips classes it doesn't have and rejected properties.
    trigger(
        &test_db,
        2,
        ("PhabricatorNoSuchClock", json!({})),
        schedule_task(),
    )
    .await;
    trigger(
        &test_db,
        3,
        ("PhabricatorOneTimeTriggerClock", json!({"epoch": "soon"})),
        schedule_task(),
    )
    .await;
    // A trigger which never fires keeps an event without a next epoch.
    trigger(
        &test_db,
        4,
        ("PhabricatorNeverTriggerClock", json!([])),
        schedule_task(),
    )
    .await;
    // Old garbage goes in the same iteration.
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_system`.system_actionlog (actorHash, actorIdentity, action, \
             score, epoch) VALUES ('h', 'i', 'a', 1, {})",
            now() - 10 * 86_400
        ))
        .await;
    let mut daemon = TriggerDaemon::new(test_db.database().clone(), Config::default());
    let before = now();
    let sleep = daemon.iteration().await.unwrap();
    assert!((0..=180).contains(&sleep), "{sleep}");
    let scheduled = events(&test_db).await;
    assert_eq!(scheduled.len(), 2, "{scheduled:?}");
    let (trigger, last, next) = scheduled[0];
    assert_eq!((trigger, last), (1, None));
    assert!((before + 3600..=now() + 3600).contains(&next.unwrap()));
    assert_eq!(scheduled[1], (4, None, None));
    assert_eq!(
        count(
            &test_db,
            "SELECT CAST(counterValue AS SIGNED) FROM `{ns}_worker`.lisk_counter WHERE counterName = \
             'trigger.cursor'"
        )
        .await,
        5
    );
    assert_eq!(
        count(
            &test_db,
            "SELECT COUNT(*) FROM `{ns}_system`.system_actionlog"
        )
        .await,
        0
    );
    assert_eq!(queued(&test_db).await, []);

    // Due: the task is queued and the trigger rescheduled.
    let due = now() - 10;
    test_db
        .execute(&format!(
            "UPDATE `{{ns}}_worker`.worker_triggerevent SET lastEventEpoch = 100, \
             nextEventEpoch = {due} WHERE triggerID = 1"
        ))
        .await;
    daemon.iteration().await.unwrap();
    assert_eq!(events(&test_db).await[0], (1, Some(due), Some(due + 3600)));
    assert_eq!(
        queued(&test_db).await,
        [(
            "PhabricatorCalendarImportReloadWorker".to_owned(),
            4000,
            "PHID-CIMP-1".to_owned(),
            format!(
                "{{\"importPHID\":\"PHID-CIMP-1\",\"via\":\"trigger\",\
                 \"trigger.last-epoch\":\"100\",\"trigger.this-epoch\":\"{due}\"}}"
            ),
        )]
    );
    test_db.drop_databases().await;
}

#[tokio::test]
async fn leaves_what_is_not_ported_to_php() {
    let Some(test_db) = TestDatabase::create(DATABASES).await else {
        return;
    };
    trigger(
        &test_db,
        1,
        ("PhabricatorMetronomicTriggerClock", json!({"period": 3600})),
        schedule_task(),
    )
    .await;
    trigger(
        &test_db,
        2,
        ("PhabricatorSubscriptionTriggerClock", json!({"start": 5})),
        schedule_task(),
    )
    .await;
    let mut daemon = TriggerDaemon::new(test_db.database().clone(), Config::default());
    let outcome = daemon.iteration().await;
    assert!(
        matches!(outcome, Err(DaemonError::Unsupported(_))),
        "{outcome:?}"
    );
    // Nothing scheduled, even for the first trigger of the page.
    assert_eq!(events(&test_db).await, []);
    assert_eq!(
        count(
            &test_db,
            "SELECT COUNT(*) FROM `{ns}_worker`.lisk_counter WHERE counterName = \
             'trigger.cursor'"
        )
        .await,
        0
    );
    test_db
        .execute("DELETE FROM `{ns}_worker`.worker_trigger WHERE id = 2")
        .await;

    // Calendar's reminders, when Calendar is installed (it is a prototype).
    let start = now() + 300;
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_calendar`.calendar_event (phid, hostPHID, dateCreated, \
             dateModified, description, isCancelled, name, viewPolicy, editPolicy, isAllDay, \
             icon, isRecurring, isStub, utcInitialEpoch, utcUntilEpoch, utcInstanceEpoch, \
             parameters) VALUES ('PHID-CEVT-1', 'PHID-USER-a', 1, 1, '', 0, 'Standup', \
             'public', 'public', 0, 'fa-calendar', 0, 0, {start}, {}, NULL, '{{}}'); \
             INSERT INTO `{{ns}}_calendar`.calendar_eventinvitee (eventPHID, inviteePHID, \
             inviterPHID, status, dateCreated, dateModified, availability) VALUES \
             ('PHID-CEVT-1', 'PHID-USER-a', 'PHID-USER-a', 'attending', 1, 1, 'default')",
            start + 900
        ))
        .await;
    let mut daemon = TriggerDaemon::new(test_db.database().clone(), Config::default());
    daemon.iteration().await.unwrap();
    let mut config = Config::default();
    let mut layer = serde_json::Map::new();
    layer.insert("phabricator.show-prototypes".to_owned(), json!(true));
    config.push_layer("test", layer);
    let mut daemon = TriggerDaemon::new(test_db.database().clone(), config);
    let outcome = daemon.iteration().await;
    assert!(
        matches!(outcome, Err(DaemonError::Unsupported(_))),
        "{outcome:?}"
    );

    // PHP's lock logs.
    let mut config = Config::default();
    let mut layer = serde_json::Map::new();
    layer.insert(
        "phd.garbage-collection".to_owned(),
        json!({"daemon.lock-log": 86400}),
    );
    config.push_layer("test", layer);
    let daemon = TriggerDaemon::new(test_db.database().clone(), config);
    assert!(matches!(daemon.check(), Err(DaemonError::Unsupported(_))));
    test_db.drop_databases().await;
}

#[tokio::test]
async fn never_runs_with_another_trigger_daemon() {
    let Some(test_db) = TestDatabase::create(DATABASES).await else {
        return;
    };
    let database = test_db.database();
    let mut other = database.pool().acquire().await.unwrap();
    let name = lock_name(database.namespace(), "trigger", &[]);
    let _: Option<i64> = phab_db::sqlx::query_scalar("SELECT GET_LOCK(?, 0)")
        .bind(&name)
        .fetch_one(&mut *other)
        .await
        .unwrap();
    let mut daemon = TriggerDaemon::new(database.clone(), Config::default());
    let outcome = daemon.iteration().await;
    let Err(DaemonError::Failed(message)) = outcome else {
        panic!("{outcome:?}");
    };
    assert!(message.starts_with("Another process is holding the trigger lock."));
    drop(other);
    test_db.drop_databases().await;
}
