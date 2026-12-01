//! `PhabricatorTriggerDaemon`: schedules and runs the event triggers
//! (`worker_trigger`, `worker_triggerevent`), collects garbage
//! ([`crate::gc`]) and sends Calendar's reminders, in a loop.
//!
//! Each iteration takes PHP's `trigger` lock (waiting 5 seconds; another
//! daemon holding it is an error, as in PHP), schedules the triggers
//! updated since the cursor (`trigger.cursor` and `trigger.version`
//! counters), runs at most 100 due events, releases the lock, then spends
//! the time until the next event (3 minutes at most) collecting garbage,
//! one batch of one collector at a time (every collector in turn, a cycle
//! starting at once and then every 4 hours), and checks Calendar's
//! reminders under PHP's `calendar.notify` lock. Every phase takes the
//! lock PHP's takes, so the PHP and Rust daemons never run one at once.
//!
//! Ported clocks: `PhabricatorMetronomicTriggerClock`,
//! `PhabricatorOneTimeTriggerClock`, `PhabricatorNeverTriggerClock` and
//! `PhabricatorDailyRoutineTriggerClock`; action:
//! `PhabricatorScheduleTaskTriggerAction` (what Calendar's imports use).
//! Triggers whose classes PHP doesn't have, or whose properties PHP's
//! checks reject, are skipped as PHP's query skips them.
//!
//! Left to PHP, the daemon stopping before writing
//! ([`DaemonError::Unsupported`]): triggers with the subscription clock
//! (Phortune) or the log action, task options PHP would reject or
//! `delayUntil`, properties which aren't dictionaries, Calendar reminders
//! to send (an installed Calendar with an attended event in the window),
//! and global lock logs (`daemon.lock-log`). A garbage collection batch
//! Rust can't do is skipped, with a warning, until the next cycle: PHP's
//! `bin/garbage collect --collector <key>` collects it.

use std::time::Duration;

use phab_core::{Config, php};
use phab_db::sqlx::{self, MySqlConnection};
use phab_db::worker::{Task, schedule_contained_task};
use phab_db::{Database, DbError, rows};
use phab_policy::application::ApplicationPolicies;
use serde_json::{Map, Value};
use tokio::sync::watch;

use crate::gc::{self, COLLECTORS, Collector, GcError};
use crate::global_lock::GlobalLock;

/// `PhabricatorTriggerDaemon::COUNTER_VERSION`.
const COUNTER_VERSION: &str = "trigger.version";
/// `PhabricatorTriggerDaemon::COUNTER_CURSOR`.
const COUNTER_CURSOR: &str = "trigger.cursor";
/// Triggers per page of the scheduling and execution phases.
const PAGE: usize = 100;
/// The longest sleep between iterations (`3 minutes in seconds`).
const MAX_SLEEP: i64 = 180;
/// Between two garbage collection cycles (`4 hours in seconds`).
const GC_INTERVAL: i64 = 4 * 3600;
/// `phutil_units('16 hours in seconds')`.
const SIXTEEN_HOURS: i64 = 16 * 3600;
/// `phutil_units('1 day in seconds')`.
const DAY: i64 = 86_400;
/// `PhabricatorWorker::PRIORITY_DEFAULT`.
const PRIORITY_DEFAULT: i64 = 2000;

/// Why the daemon stopped.
#[derive(Debug, thiserror::Error)]
pub enum DaemonError {
    /// PHP's daemon must take over: something not ported.
    #[error("left to PHP: {0}")]
    Unsupported(String),
    /// What PHP's daemon throws (and exits on).
    #[error("{0}")]
    Failed(String),
    /// A query failed.
    #[error(transparent)]
    Db(#[from] DbError),
}

impl From<sqlx::Error> for DaemonError {
    fn from(error: sqlx::Error) -> Self {
        Self::Db(error.into())
    }
}

fn unsupported(reason: &str) -> DaemonError {
    DaemonError::Unsupported(reason.to_owned())
}

/// `PhabricatorTriggerClock` subclasses.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Clock {
    /// `PhabricatorMetronomicTriggerClock`: every `period` seconds.
    Metronomic { period: i64 },
    /// `PhabricatorOneTimeTriggerClock`: once, at `epoch`.
    OneTime { epoch: i64 },
    /// `PhabricatorNeverTriggerClock`.
    Never,
    /// `PhabricatorDailyRoutineTriggerClock`: every day, at the time of day
    /// of `start` (UTC).
    DailyRoutine { start: i64 },
    /// `PhabricatorSubscriptionTriggerClock`, not ported.
    Subscription,
}

/// `PhabricatorTriggerAction` subclasses.
#[derive(Debug, Clone, PartialEq)]
enum Action {
    /// `PhabricatorScheduleTaskTriggerAction`: the class, data and
    /// options of `PhabricatorWorker::scheduleTask()`.
    ScheduleTask {
        class: String,
        data: Map<String, Value>,
        options: Map<String, Value>,
    },
    /// `PhabricatorLogTriggerAction`, not ported.
    Log,
}

/// A `worker_triggerevent` row.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Event {
    id: i64,
    last: Option<i64>,
    next: Option<i64>,
}

/// A trigger, as `PhabricatorWorkerTriggerQuery` loads it.
#[derive(Debug, Clone)]
struct Trigger {
    id: i64,
    version: i64,
    clock: Clock,
    action: Action,
    event: Option<Event>,
}

/// Whether a PHP array key is an integer (`json_decode()` turns such
/// object keys into integers).
fn is_integer_key(key: &str) -> bool {
    let digits = key.strip_prefix('-').unwrap_or(key);
    let canonical = digits.bytes().all(|byte| byte.is_ascii_digit())
        && !digits.starts_with('0')
        && !digits.is_empty();
    key == "0" || (canonical && key.parse::<i64>().is_ok())
}

/// The properties as the PHP array the constructor gets: `None` when
/// `PhutilTypeSpec::checkMap()` would reject them for keys alone (a
/// non-empty list); an error when they aren't an array (PHP's type error).
fn properties(value: &Value) -> Result<Option<Map<String, Value>>, DaemonError> {
    match value {
        Value::Object(map) => Ok(Some(map.clone())),
        Value::Array(list) if list.is_empty() => Ok(Some(Map::new())),
        Value::Array(_) => Ok(None),
        _ => Err(unsupported("trigger properties which aren't dictionaries")),
    }
}

/// A `PhutilTypeSpec` type check.
type TypeCheck = fn(&Value) -> bool;

/// `PhutilTypeSpec::checkMap()` of a map of required keys: each present
/// with the type, nothing else.
fn check_map(map: &Map<String, Value>, spec: &[(&str, TypeCheck)]) -> bool {
    map.len() == spec.len()
        && spec
            .iter()
            .all(|(key, check)| map.get(*key).is_some_and(check))
}

/// `int`.
fn is_int(value: &Value) -> bool {
    value.is_i64()
}

/// `string`.
fn is_string(value: &Value) -> bool {
    value.is_string()
}

/// `map<string, wild>`.
fn is_string_map(value: &Value) -> bool {
    match value {
        Value::Object(map) => map.keys().all(|key| !is_integer_key(key)),
        Value::Array(list) => list.is_empty(),
        _ => false,
    }
}

/// The clock, or `None` when PHP's query skips the trigger.
fn clock(class: &str, properties: &Value) -> Result<Option<Clock>, DaemonError> {
    let known = [
        "PhabricatorDailyRoutineTriggerClock",
        "PhabricatorMetronomicTriggerClock",
        "PhabricatorNeverTriggerClock",
        "PhabricatorOneTimeTriggerClock",
        "PhabricatorSubscriptionTriggerClock",
    ];
    if !known.contains(&class) {
        return Ok(None);
    }
    let Some(map) = self::properties(properties)? else {
        return Ok(None);
    };
    let int = |key: &str| map.get(key).and_then(Value::as_i64).unwrap_or_default();
    let clock = match class {
        "PhabricatorMetronomicTriggerClock" => {
            check_map(&map, &[("period", is_int)]).then(|| Clock::Metronomic {
                period: int("period"),
            })
        }
        "PhabricatorOneTimeTriggerClock" => {
            check_map(&map, &[("epoch", is_int)]).then(|| Clock::OneTime {
                epoch: int("epoch"),
            })
        }
        "PhabricatorNeverTriggerClock" => check_map(&map, &[]).then_some(Clock::Never),
        "PhabricatorDailyRoutineTriggerClock" => {
            check_map(&map, &[("start", is_int)]).then(|| Clock::DailyRoutine {
                start: int("start"),
            })
        }
        _ => check_map(&map, &[("start", is_int)]).then_some(Clock::Subscription),
    };
    Ok(clock)
}

/// The action, or `None` when PHP's query skips the trigger.
fn action(class: &str, properties: &Value) -> Result<Option<Action>, DaemonError> {
    let known = [
        "PhabricatorLogTriggerAction",
        "PhabricatorScheduleTaskTriggerAction",
    ];
    if !known.contains(&class) {
        return Ok(None);
    }
    let Some(map) = self::properties(properties)? else {
        return Ok(None);
    };
    if class == "PhabricatorLogTriggerAction" {
        return Ok(check_map(&map, &[("message", is_string)]).then_some(Action::Log));
    }
    let valid = check_map(
        &map,
        &[
            ("class", is_string),
            ("data", is_string_map),
            ("options", is_string_map),
        ],
    );
    if !valid {
        return Ok(None);
    }
    let as_map = |key: &str| match map.get(key) {
        Some(Value::Object(map)) => map.clone(),
        _ => Map::new(),
    };
    Ok(Some(Action::ScheduleTask {
        class: map
            .get("class")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        data: as_map("data"),
        options: as_map("options"),
    }))
}

impl Clock {
    /// `getNextEventEpoch($last_epoch, $is_reschedule)`.
    fn next(&self, last: Option<i64>, now: i64) -> Result<Option<i64>, DaemonError> {
        // `if ($last_epoch)`: 0 is no epoch.
        let last = last.filter(|epoch| *epoch != 0);
        Ok(match self {
            Self::Metronomic { period } => Some(match last {
                Some(last) => (last + period).max(last + 1),
                None => now + period,
            }),
            Self::OneTime { epoch } => last.is_none().then_some(*epoch),
            Self::Never => None,
            Self::DailyRoutine { start } => {
                // The date of the last event, at the start's time of day,
                // a day later (UTC has no daylight saving time).
                let last = last.unwrap_or(*start);
                Some(last.div_euclid(DAY) * DAY + start.rem_euclid(DAY) + DAY)
            }
            Self::Subscription => return Err(unsupported("subscription trigger clocks")),
        })
    }
}

impl Action {
    /// Checks the action can run, before anything is written.
    fn check(&self) -> Result<(), DaemonError> {
        match self {
            Self::Log => Err(unsupported("log trigger actions")),
            Self::ScheduleTask { options, .. } => {
                for (key, value) in options {
                    let valid = match key.as_str() {
                        "priority" => value.is_null() || value.is_i64(),
                        "objectPHID" | "containerPHID" => value.is_null() || value.is_string(),
                        "delayUntil" => {
                            if php::is_truthy(value) {
                                return Err(unsupported("tasks delayed by triggers"));
                            }
                            value.is_null() || value.is_i64()
                        }
                        _ => false,
                    };
                    if !valid {
                        return Err(unsupported("task options PHP rejects"));
                    }
                }
                Ok(())
            }
        }
    }

    /// `execute($last_epoch, $this_epoch)`: queues the task, its data with
    /// the epochs (as PHP reads them from the database: strings).
    async fn execute(
        &self,
        connection: &mut MySqlConnection,
        database: &Database,
        (last, this): (Option<i64>, Option<i64>),
        now: i64,
    ) -> Result<(), DaemonError> {
        self.check()?;
        let Self::ScheduleTask {
            class,
            data,
            options,
        } = self
        else {
            return Err(unsupported("log trigger actions"));
        };
        let epoch =
            |epoch: Option<i64>| epoch.map_or(Value::Null, |epoch| epoch.to_string().into());
        let mut data = data.clone();
        // `$data + array(...)`: the data's own keys win.
        data.entry("trigger.last-epoch")
            .or_insert_with(|| epoch(last));
        data.entry("trigger.this-epoch")
            .or_insert_with(|| epoch(this));
        let data = php::json_encode(&php::round_trip(&Value::Object(data)));
        let option = |key: &str| options.get(key).and_then(Value::as_str);
        let priority = options
            .get("priority")
            .and_then(Value::as_i64)
            .unwrap_or(PRIORITY_DEFAULT);
        schedule_contained_task(
            connection,
            database,
            Task {
                class,
                data: &data,
                priority,
                object_phid: option("objectPHID"),
            },
            option("containerPHID"),
            now,
        )
        .await?;
        Ok(())
    }
}

/// `LiskDAO::loadCurrentCounterValue()`, cast to an integer.
async fn counter(database: &Database, name: &str) -> Result<i64, DaemonError> {
    let value: Option<i64> = sqlx::query_scalar(&format!(
        "SELECT CAST(counterValue AS SIGNED) FROM {} WHERE counterName = ?",
        database.table("worker", "lisk_counter")
    ))
    .bind(name)
    .fetch_optional(database.pool())
    .await?;
    Ok(value.unwrap_or(0))
}

/// `PhabricatorWorkerTriggerQuery` with `needEvents(true)`: the triggers of
/// `sql` (a `SELECT t.* ...`), without those PHP's query skips.
async fn load_triggers(
    database: &Database,
    sql: &str,
    binds: &[i64],
) -> Result<Vec<Trigger>, DaemonError> {
    let mut query = sqlx::query(sql);
    for bind in binds {
        query = query.bind(bind);
    }
    let found = query.fetch_all(database.pool()).await?;
    let ids: Vec<String> = found
        .iter()
        .map(|row| rows::int(row, "id").map(|id| id.to_string()))
        .collect::<Result<_, _>>()?;
    let mut events = Vec::new();
    if !ids.is_empty() {
        let sql = format!(
            "SELECT * FROM {} WHERE triggerID IN ({})",
            database.table("worker", "worker_triggerevent"),
            ids.join(", ")
        );
        for row in sqlx::query(&sql).fetch_all(database.pool()).await? {
            events.push((
                rows::int(&row, "triggerID")?,
                Event {
                    id: rows::int(&row, "id")?,
                    last: rows::opt_int(&row, "lastEventEpoch")?,
                    next: rows::opt_int(&row, "nextEventEpoch")?,
                },
            ));
        }
    }
    let mut triggers = Vec::new();
    for row in &found {
        let decode = |column: &str| {
            rows::json(row, column).map_err(|_| unsupported("trigger properties which aren't JSON"))
        };
        let Some(clock) = clock(&rows::text(row, "clockClass")?, &decode("clockProperties")?)?
        else {
            continue;
        };
        let Some(action) = action(
            &rows::text(row, "actionClass")?,
            &decode("actionProperties")?,
        )?
        else {
            continue;
        };
        let id = rows::int(row, "id")?;
        triggers.push(Trigger {
            id,
            version: rows::int(row, "triggerVersion")?,
            clock,
            action,
            event: events
                .iter()
                .find(|(trigger, _)| *trigger == id)
                .map(|(_, event)| event.clone()),
        });
    }
    Ok(triggers)
}

/// Replaces a trigger's event (`$event->delete()`, `$new_event->save()`).
async fn replace_event(
    connection: &mut MySqlConnection,
    database: &Database,
    trigger: &Trigger,
    (last, next): (Option<i64>, Option<i64>),
) -> Result<(), DaemonError> {
    let table = database.table("worker", "worker_triggerevent");
    if let Some(event) = &trigger.event {
        sqlx::query(&format!("DELETE FROM {table} WHERE id = ?"))
            .bind(event.id)
            .execute(&mut *connection)
            .await?;
    }
    sqlx::query(&format!(
        "INSERT INTO {table} (triggerID, lastEventEpoch, nextEventEpoch) VALUES (?, ?, ?)"
    ))
    .bind(trigger.id)
    .bind(last)
    .bind(next)
    .execute(&mut *connection)
    .await?;
    Ok(())
}

/// The trigger daemon's state between iterations.
pub struct TriggerDaemon {
    database: Database,
    config: Config,
    /// When the next garbage collection cycle starts.
    next_collection: Option<i64>,
    /// The collectors left in the current cycle.
    collectors: Vec<&'static Collector>,
    /// `PhabricatorCalendarNotificationEngine`'s cursor.
    calendar_cursor: Option<i64>,
}

impl TriggerDaemon {
    /// A daemon whose first garbage collection cycle starts at once.
    pub fn new(database: Database, config: Config) -> Self {
        Self {
            database,
            config,
            next_collection: Some(crate::time()),
            collectors: Vec::new(),
            calendar_cursor: None,
        }
    }

    /// Checks what PHP does and Rust doesn't, for the whole daemon.
    pub fn check(&self) -> Result<(), DaemonError> {
        if gc::lock_log_enabled(&self.config) {
            return Err(unsupported("global lock logs (daemon.lock-log)"));
        }
        Ok(())
    }

    /// One iteration of `run()`: returns how long to sleep.
    pub async fn iteration(&mut self) -> Result<i64, DaemonError> {
        self.check()?;
        let Some(lock) = GlobalLock::lock(&self.database, "trigger", &[], 5).await? else {
            return Err(DaemonError::Failed(
                "Another process is holding the trigger lock. Usually, this means another copy \
                 of the trigger daemon is running elsewhere. Multiple processes are not \
                 permitted to update triggers simultaneously."
                    .to_owned(),
            ));
        };
        let phases = self.run_triggers().await;
        lock.unlock().await?;
        phases?;
        let sleep = self.sleep_duration().await?;
        let sleep = self.run_garbage_collection(sleep).await?;
        self.run_calendar_notifier(sleep).await
    }

    /// The scheduling phase, then the execution phase.
    async fn run_triggers(&self) -> Result<(), DaemonError> {
        let cursor = counter(&self.database, COUNTER_CURSOR).await?;
        let head = counter(&self.database, COUNTER_VERSION).await?;
        if cursor <= head {
            self.schedule_triggers(cursor).await?;
        }
        self.execute_triggers().await
    }

    /// `scheduleTriggers()`: gives the triggers updated since `cursor` their
    /// next event, a page of 100 at a time.
    async fn schedule_triggers(&self, cursor: i64) -> Result<(), DaemonError> {
        let sql = format!(
            "SELECT t.* FROM {} t WHERE t.triggerVersion >= ? ORDER BY t.triggerVersion ASC \
             LIMIT {PAGE}",
            self.database.table("worker", "worker_trigger")
        );
        let mut min = cursor;
        loop {
            let triggers = load_triggers(&self.database, &sql, &[min]).await?;
            let now = crate::time();
            let mut planned = Vec::new();
            for trigger in &triggers {
                let last = trigger.event.as_ref().and_then(|event| event.last);
                planned.push((last, trigger.clock.next(last, now)?));
            }
            for (trigger, epochs) in triggers.iter().zip(planned) {
                let mut transaction = self.database.pool().begin().await?;
                replace_event(&mut transaction, &self.database, trigger, epochs).await?;
                sqlx::query(&format!(
                    "INSERT INTO {} (counterName, counterValue) VALUES (?, ?) ON DUPLICATE KEY \
                     UPDATE counterValue = VALUES(counterValue)",
                    self.database.table("worker", "lisk_counter")
                ))
                .bind(COUNTER_CURSOR)
                .bind(trigger.version + 1)
                .execute(&mut *transaction)
                .await?;
                transaction.commit().await?;
            }
            // Fewer than a page (once PHP's query skipped what it skips):
            // caught up.
            let Some(last) = triggers.last().filter(|_| triggers.len() >= PAGE) else {
                return Ok(());
            };
            min = last.version + 1;
        }
    }

    /// `executeTriggers()`: runs at most 100 events which are due, and
    /// gives their triggers their next event.
    async fn execute_triggers(&self) -> Result<(), DaemonError> {
        let now = crate::time();
        let sql = format!(
            "SELECT t.* FROM {} t JOIN {} e ON e.triggerID = t.id WHERE e.nextEventEpoch <= ? \
             ORDER BY e.nextEventEpoch ASC, e.id ASC LIMIT {PAGE}",
            self.database.table("worker", "worker_trigger"),
            self.database.table("worker", "worker_triggerevent")
        );
        let triggers = load_triggers(&self.database, &sql, &[now]).await?;
        for trigger in &triggers {
            trigger.action.check()?;
            if let Clock::Subscription = trigger.clock {
                return Err(unsupported("subscription trigger clocks"));
            }
        }
        for trigger in &triggers {
            let Some(event) = &trigger.event else {
                continue;
            };
            let last = event.next;
            let reschedule = trigger.clock.next(last, crate::time())?;
            if let (Some(reschedule), Some(last)) = (reschedule, last)
                && reschedule <= last
            {
                return Err(DaemonError::Failed(format!(
                    "Trigger is attempting to perform a routine reschedule where the next \
                     event (at {reschedule}) does not occur after the previous event (at \
                     {last}). Routine reschedules must strictly move event triggers forward \
                     through time to avoid executing a trigger an infinite number of times \
                     instantaneously."
                )));
            }
            let mut transaction = self.database.pool().begin().await?;
            trigger
                .action
                .execute(
                    &mut transaction,
                    &self.database,
                    (event.last, event.next),
                    crate::time(),
                )
                .await?;
            replace_event(
                &mut transaction,
                &self.database,
                trigger,
                (last, reschedule),
            )
            .await?;
            transaction.commit().await?;
        }
        Ok(())
    }

    /// `getSleepDuration()`: until the next event, 3 minutes at most.
    async fn sleep_duration(&self) -> Result<i64, DaemonError> {
        let sql = format!(
            "SELECT t.* FROM {} t JOIN {} e ON e.triggerID = t.id WHERE e.nextEventEpoch >= ? \
             ORDER BY e.nextEventEpoch ASC, e.id ASC LIMIT 1",
            self.database.table("worker", "worker_trigger"),
            self.database.table("worker", "worker_triggerevent")
        );
        let next = load_triggers(&self.database, &sql, &[0]).await?;
        let mut sleep = MAX_SLEEP;
        if let Some(epoch) = next
            .first()
            .and_then(|trigger| trigger.event.as_ref())
            .and_then(|event| event.next)
        {
            sleep = sleep.min((epoch - crate::time()).max(0));
        }
        Ok(sleep)
    }

    /// `runGarbageCollection()`: collects for up to `duration` seconds (at
    /// least one batch), and returns what is left of it.
    async fn run_garbage_collection(&mut self, duration: i64) -> Result<i64, DaemonError> {
        let run_until = crate::time() + duration;
        loop {
            if !self.update_garbage_collection().await? || crate::time() > run_until {
                break;
            }
        }
        Ok((run_until - crate::time()).max(0))
    }

    /// `updateGarbageCollection()`: one batch of the current collector;
    /// whether there is more to collect in this cycle.
    async fn update_garbage_collection(&mut self) -> Result<bool, DaemonError> {
        let now = crate::time();
        if self.next_collection.is_some_and(|next| now >= next) {
            self.next_collection = None;
            self.collectors = COLLECTORS.iter().collect();
        }
        let Some(collector) = self.collectors.first() else {
            return Ok(false);
        };
        let more = match collector.run(&self.database, &self.config).await {
            Ok(more) => more,
            Err(GcError::Unsupported(reason)) => {
                tracing::warn!(
                    collector = collector.key,
                    %reason,
                    "garbage collection left to PHP"
                );
                false
            }
            Err(GcError::Db(error)) => return Err(error.into()),
        };
        if !more {
            self.collectors.remove(0);
        }
        if !self.collectors.is_empty() {
            return Ok(true);
        }
        self.next_collection = Some(crate::time() + GC_INTERVAL);
        Ok(false)
    }

    /// `runCalendarNotifier()`:
    /// `PhabricatorCalendarNotificationEngine::publishNotifications()`.
    async fn run_calendar_notifier(&mut self, duration: i64) -> Result<i64, DaemonError> {
        let run_until = crate::time() + duration;
        self.publish_calendar_notifications().await?;
        Ok((run_until - crate::time()).max(0))
    }

    async fn publish_calendar_notifications(&mut self) -> Result<(), DaemonError> {
        let now = crate::time();
        let cursor = *self.calendar_cursor.get_or_insert(now - 600);
        if cursor > now {
            return Ok(());
        }
        let installed = ApplicationPolicies::from_config(&self.config)
            .is_installed("PhabricatorCalendarApplication");
        if !installed {
            return Ok(());
        }
        let Some(lock) = GlobalLock::lock(&self.database, "calendar.notify", &[], 5).await? else {
            return Ok(());
        };
        let pending = self.calendar_reminders_due(cursor).await;
        lock.unlock().await?;
        if pending? {
            return Err(unsupported("Calendar reminders to send"));
        }
        self.calendar_cursor = Some(cursor + 60);
        Ok(())
    }

    /// Whether `sendNotifications()` may send anything: an event of the
    /// window (`PhabricatorCalendarEventQuery`'s range, before it is
    /// narrowed), neither cancelled nor imported, which someone attends.
    /// Otherwise PHP returns before writing anything.
    async fn calendar_reminders_due(&self, cursor: i64) -> Result<bool, DaemonError> {
        let window_min = cursor - SIXTEEN_HOURS;
        let window_max = cursor + SIXTEEN_HOURS;
        let sql = format!(
            "SELECT 1 FROM {} event JOIN {} invitee ON invitee.eventPHID = event.phid \
             WHERE event.isCancelled = 0 AND event.importSourcePHID IS NULL \
             AND (event.utcUntilEpoch >= ? OR event.utcUntilEpoch IS NULL) \
             AND event.utcInitialEpoch <= ? AND invitee.status = 'attending' LIMIT 1",
            self.database.table("calendar", "calendar_event"),
            self.database.table("calendar", "calendar_eventinvitee")
        );
        let found: Option<i64> = sqlx::query_scalar(&sql)
            .bind(window_min - SIXTEEN_HOURS)
            .bind(window_max + SIXTEEN_HOURS)
            .fetch_optional(self.database.pool())
            .await?;
        Ok(found.is_some())
    }

    /// `run()`: iterations until `stopped`, sleeping in between.
    pub async fn run(&mut self, mut stopped: watch::Receiver<bool>) -> Result<(), DaemonError> {
        while !*stopped.borrow() {
            let sleep = self.iteration().await?;
            let sleep = Duration::from_secs(u64::try_from(sleep).unwrap_or(0));
            tokio::select! {
                () = tokio::time::sleep(sleep) => {}
                _ = stopped.changed() => {}
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn computes_next_epochs_like_php() {
        let now = 1_700_000_000;
        let metronome = Clock::Metronomic { period: 60 };
        assert_eq!(metronome.next(None, now).unwrap(), Some(now + 60));
        assert_eq!(metronome.next(Some(0), now).unwrap(), Some(now + 60));
        assert_eq!(metronome.next(Some(100), now).unwrap(), Some(160));
        let backwards = Clock::Metronomic { period: -5 };
        assert_eq!(backwards.next(Some(100), now).unwrap(), Some(101));
        let once = Clock::OneTime { epoch: 42 };
        assert_eq!(once.next(None, now).unwrap(), Some(42));
        assert_eq!(once.next(Some(42), now).unwrap(), None);
        assert_eq!(Clock::Never.next(None, now).unwrap(), None);
        // 2023-11-14 22:13:20 UTC; the routine starts at 01:02:03.
        let start = 3723;
        let daily = Clock::DailyRoutine { start };
        assert_eq!(daily.next(None, now).unwrap(), Some(86_400 + 3723));
        assert_eq!(
            daily.next(Some(now), now).unwrap(),
            Some(1_699_920_000 + 86_400 + 3723)
        );
        assert!(Clock::Subscription.next(None, now).is_err());
    }

    #[test]
    fn skips_triggers_like_phps_query() {
        assert_eq!(
            clock("PhabricatorMetronomicTriggerClock", &json!({"period": 5})).unwrap(),
            Some(Clock::Metronomic { period: 5 })
        );
        // Missing, extra or mistyped properties, unknown classes.
        for (class, properties) in [
            ("PhabricatorMetronomicTriggerClock", json!({})),
            (
                "PhabricatorMetronomicTriggerClock",
                json!({"period": 5, "x": 1}),
            ),
            ("PhabricatorMetronomicTriggerClock", json!({"period": "5"})),
            ("PhabricatorMetronomicTriggerClock", json!({"period": 5.0})),
            ("PhabricatorNeverTriggerClock", json!([1])),
            ("PhabricatorTriggerClock", json!({})),
            ("Nothing", json!({})),
        ] {
            assert_eq!(clock(class, &properties).unwrap(), None, "{properties}");
        }
        assert_eq!(
            clock("PhabricatorNeverTriggerClock", &json!([])).unwrap(),
            Some(Clock::Never)
        );
        assert!(clock("PhabricatorNeverTriggerClock", &json!(null)).is_err());
        let schedule = json!({"class": "X", "data": {"a": 1}, "options": []});
        assert!(matches!(
            action("PhabricatorScheduleTaskTriggerAction", &schedule).unwrap(),
            Some(Action::ScheduleTask { .. })
        ));
        let numeric = json!({"class": "X", "data": {"5": 1}, "options": {}});
        assert_eq!(
            action("PhabricatorScheduleTaskTriggerAction", &numeric).unwrap(),
            None
        );
        assert_eq!(
            action("PhabricatorLogTriggerAction", &json!({"message": "m"})).unwrap(),
            Some(Action::Log)
        );
    }

    #[test]
    fn checks_task_options() {
        let action = |options: Value| Action::ScheduleTask {
            class: "X".to_owned(),
            data: Map::new(),
            options: match options {
                Value::Object(map) => map,
                _ => Map::new(),
            },
        };
        assert!(
            action(json!({"priority": 4000, "objectPHID": "PHID-X", "delayUntil": null}))
                .check()
                .is_ok()
        );
        assert!(action(json!({"delayUntil": 5})).check().is_err());
        assert!(action(json!({"priority": "high"})).check().is_err());
        assert!(action(json!({"other": 1})).check().is_err());
        assert!(Action::Log.check().is_err());
    }

    #[test]
    fn recognizes_integer_keys() {
        for key in ["0", "5", "-5", "123"] {
            assert!(is_integer_key(key), "{key}");
        }
        for key in ["", "05", "-0", "a", "1.5", "99999999999999999999"] {
            assert!(!is_integer_key(key), "{key}");
        }
    }
}
