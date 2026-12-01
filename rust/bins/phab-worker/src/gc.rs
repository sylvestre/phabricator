//! `PhabricatorGarbageCollector` and its subclasses: what the trigger
//! daemon collects, and `bin/garbage collect`.
//!
//! Each collector deletes (or, for Herald transcripts, empties) at most one
//! batch of old rows per run, under PHP's `gc(collector=...)` lock, and
//! says whether a full batch went (there may be more). Its retention comes
//! from `phd.garbage-collection` (`bin/garbage set-policy`), or its
//! default; collectors with an automatic policy delete what has expired.
//! The SQL is PHP's, word for word, so MySQL picks the same rows.
//!
//! The collectors which destroy objects (`files.ttl`, `metamta.sent`,
//! `files.externalttl`) go through [`crate::destruction`]: a batch with an
//! object it can't destroy is left to PHP before anything is written
//! ([`GcError::Unsupported`]).

use std::collections::BTreeSet;

use phab_core::{Config, php};
use phab_db::sqlx::{self};
use phab_db::{Database, DbError, rows};
use serde_json::Value;

use crate::destruction::{self, DestructionError, Engine};
use crate::global_lock::GlobalLock;

/// `phutil_units('1 day in seconds')`.
const DAY: i64 = 86_400;

/// How long a collector waits for its lock (`lock(5)`).
const LOCK_WAIT: i64 = 5;

/// Why a collection didn't run.
#[derive(Debug, thiserror::Error)]
pub enum GcError {
    /// PHP must collect this batch: something not ported.
    #[error("left to PHP: {0}")]
    Unsupported(String),
    /// A query failed.
    #[error(transparent)]
    Db(#[from] DbError),
}

impl From<sqlx::Error> for GcError {
    fn from(error: sqlx::Error) -> Self {
        Self::Db(error.into())
    }
}

impl From<DestructionError> for GcError {
    fn from(error: DestructionError) -> Self {
        match error {
            DestructionError::Unsupported(reason) => Self::Unsupported(reason),
            DestructionError::Db(error) => Self::Db(error),
        }
    }
}

/// `getRetentionPolicy()`'s default, or an automatic policy
/// (`hasAutomaticPolicy()`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Policy {
    /// The collector deletes what has expired, whatever the configuration.
    Automatic,
    /// `getDefaultRetentionPolicy()`, in seconds.
    Retention(i64),
}

/// What `collectGarbage()` does.
#[derive(Debug, Clone, Copy)]
enum Work {
    /// `DELETE FROM <table> WHERE <condition> <order> LIMIT <limit>`, the
    /// condition's placeholder bound to the garbage epoch, or to the
    /// current time for automatic policies (unless the condition uses
    /// MySQL's `UNIX_TIMESTAMP()`).
    Delete {
        database: &'static str,
        table: &'static str,
        condition: &'static str,
        order: &'static str,
        limit: u64,
    },
    /// `HeraldTranscriptGarbageCollector`: empties the transcripts.
    HeraldTranscripts,
    /// `PhabricatorDaemonTaskGarbageCollector`: archived tasks and their
    /// data.
    ArchivedTasks,
    /// `MetaMTAMailSentGarbageCollector`: destroys mail.
    Mail,
    /// `PhabricatorFileTemporaryGarbageCollector`: destroys expired files.
    TemporaryFiles,
    /// `PhabricatorFileExternalRequestGarbageCollector`: destroys expired
    /// external requests.
    ExternalRequests,
    /// `PhabricatorSearchFerretNgramGarbageCollector`: the ngrams of one
    /// common ngram.
    FerretNgrams,
}

/// A garbage collector.
#[derive(Debug, Clone, Copy)]
pub struct Collector {
    /// `COLLECTORCONST`.
    pub key: &'static str,
    /// `getCollectorName()`.
    pub name: &'static str,
    policy: Policy,
    work: Work,
}

const fn delete(
    database: &'static str,
    table: &'static str,
    condition: &'static str,
    order: &'static str,
    limit: u64,
) -> Work {
    Work::Delete {
        database,
        table,
        condition,
        order,
        limit,
    }
}

const fn collector(key: &'static str, name: &'static str, policy: Policy, work: Work) -> Collector {
    Collector {
        key,
        name,
        policy,
        work,
    }
}

/// `getAllCollectors()`, in PHP's order (the class names'): the trigger
/// daemon runs them in turn.
pub const COLLECTORS: &[Collector] = &[
    // ConduitLogGarbageCollector
    collector(
        "conduit.logs",
        "Conduit Logs",
        Policy::Retention(180 * DAY),
        delete(
            "conduit",
            "conduit_methodcalllog",
            "dateCreated < ?",
            "ORDER BY dateCreated ASC",
            100,
        ),
    ),
    // ConduitTokenGarbageCollector
    collector(
        "conduit.tokens",
        "Conduit Tokens",
        Policy::Automatic,
        delete(
            "conduit",
            "conduit_token",
            "expires <= ?",
            "ORDER BY dateCreated ASC",
            100,
        ),
    ),
    // DifferentialParseCacheGarbageCollector
    collector(
        "differential.parse",
        "Differential Parse Cache",
        Policy::Retention(14 * DAY),
        delete(
            "differential",
            "differential_changeset_parse_cache",
            "dateCreated < ?",
            "",
            5000,
        ),
    ),
    // DifferentialViewStateGarbageCollector
    collector(
        "differential.viewstate",
        "Differential View States",
        Policy::Retention(180 * DAY),
        delete(
            "differential",
            "differential_viewstate",
            "dateModified < ?",
            "",
            100,
        ),
    ),
    // DiffusionPullEventGarbageCollector
    collector(
        "diffusion.pull",
        "Repository Pull Events",
        Policy::Retention(30 * DAY),
        delete("repository", "repository_pullevent", "epoch < ?", "", 100),
    ),
    // FeedStoryNotificationGarbageCollector
    collector(
        "feed.notifications",
        "Notifications",
        Policy::Retention(90 * DAY),
        delete(
            "feed",
            "feed_storynotification",
            "chronologicalKey < (? << 32)",
            "ORDER BY chronologicalKey ASC",
            100,
        ),
    ),
    // HeraldTranscriptGarbageCollector
    collector(
        "herald.transcripts",
        "Herald Transcripts",
        Policy::Retention(30 * DAY),
        Work::HeraldTranscripts,
    ),
    // HeraldWebhookRequestGarbageCollector
    collector(
        "herald.webhooks",
        "Herald Webhooks",
        Policy::Retention(7 * DAY),
        delete(
            "herald",
            "herald_webhookrequest",
            "dateCreated < ?",
            "",
            100,
        ),
    ),
    // MetaMTAMailSentGarbageCollector
    collector(
        "metamta.sent",
        "Mail (Sent)",
        Policy::Retention(90 * DAY),
        Work::Mail,
    ),
    // PeopleUserLogGarbageCollector
    collector(
        "user.logs",
        "User Activity Logs",
        Policy::Retention(180 * DAY),
        delete("user", "user_log", "dateCreated < ?", "", 100),
    ),
    // PhabricatorAuthChallengeGarbageCollector
    collector(
        "auth.challenges",
        "Authentication Challenges",
        Policy::Automatic,
        delete(
            "auth",
            "auth_challenge",
            "challengeTTL < UNIX_TIMESTAMP()",
            "",
            100,
        ),
    ),
    // PhabricatorAuthSessionGarbageCollector
    collector(
        "auth.sessions",
        "Authentication Sessions",
        Policy::Automatic,
        delete(
            "user",
            "phabricator_session",
            "sessionExpires <= UNIX_TIMESTAMP()",
            "",
            100,
        ),
    ),
    // PhabricatorAuthTemporaryTokenGarbageCollector
    collector(
        "auth.tokens",
        "Authentication Tokens",
        Policy::Automatic,
        delete(
            "auth",
            "auth_temporarytoken",
            "tokenExpires <= UNIX_TIMESTAMP()",
            "",
            100,
        ),
    ),
    // PhabricatorCacheGeneralGarbageCollector
    collector(
        "cache.general",
        "General Cache",
        Policy::Retention(30 * DAY),
        delete(
            "cache",
            "cache_general",
            "cacheCreated < ?",
            "ORDER BY cacheCreated ASC",
            100,
        ),
    ),
    // PhabricatorCacheMarkupGarbageCollector
    collector(
        "cache.markup",
        "Markup Cache",
        Policy::Retention(30 * DAY),
        delete("cache", "cache_markupcache", "dateCreated < ?", "", 100),
    ),
    // PhabricatorCacheTTLGarbageCollector
    collector(
        "cache.general.ttl",
        "General Cache (TTL)",
        Policy::Automatic,
        delete(
            "cache",
            "cache_general",
            "cacheExpires < ?",
            "ORDER BY cacheExpires ASC",
            100,
        ),
    ),
    // PhabricatorDaemonLockLogGarbageCollector
    collector(
        "daemon.lock-log",
        "Lock Logs",
        Policy::Retention(0),
        delete("daemon", "daemon_locklog", "dateCreated < ?", "", 100),
    ),
    // PhabricatorDaemonLogEventGarbageCollector
    collector(
        "daemon.processes",
        "Daemon Processes",
        Policy::Retention(7 * DAY),
        delete("daemon", "daemon_logevent", "epoch < ?", "", 100),
    ),
    // PhabricatorDaemonLogGarbageCollector
    collector(
        "daemon.logs",
        "Daemon Logs",
        Policy::Retention(7 * DAY),
        delete("daemon", "daemon_log", "dateModified < ?", "", 100),
    ),
    // PhabricatorDaemonTaskGarbageCollector
    collector(
        "worker.tasks",
        "Archived Tasks",
        Policy::Retention(14 * DAY),
        Work::ArchivedTasks,
    ),
    // PhabricatorFileExternalRequestGarbageCollector
    collector(
        "files.externalttl",
        "External Requests (TTL)",
        Policy::Automatic,
        Work::ExternalRequests,
    ),
    // PhabricatorFileTemporaryGarbageCollector
    collector(
        "files.ttl",
        "Files (TTL)",
        Policy::Automatic,
        Work::TemporaryFiles,
    ),
    // PhabricatorSearchFerretNgramGarbageCollector
    collector(
        "search.ferret.ngram",
        "Ferret Engine Ngrams",
        Policy::Automatic,
        Work::FerretNgrams,
    ),
    // PhabricatorSystemActionGarbageCollector
    collector(
        "system.actions",
        "Rate Limiting Actions",
        Policy::Retention(3 * DAY),
        delete("system", "system_actionlog", "epoch < ?", "", 100),
    ),
    // PhabricatorSystemDestructionGarbageCollector
    collector(
        "system.destruction.logs",
        "Destruction Logs",
        Policy::Retention(90 * DAY),
        delete("system", "system_destructionlog", "epoch < ?", "", 100),
    ),
];

/// The Ferret engines' ngram tables (database, `<application>_<scope>`),
/// in the order of the classes implementing `PhabricatorFerretInterface`.
const FERRET_TABLES: &[(&str, &str)] = &[
    ("differential", "differential_revision"),
    ("passphrase", "passphrase_credential"),
    ("calendar", "calendar_event"),
    ("dashboard", "dashboard_dashboard"),
    ("dashboard", "dashboard_panel"),
    ("dashboard", "dashboard_portal"),
    ("project", "project_project"),
    ("repository", "repository_repository"),
    ("repository", "repository_commit"),
    ("user", "user_user"),
];

/// The collector with this constant.
pub fn find(key: &str) -> Option<&'static Collector> {
    COLLECTORS.iter().find(|collector| collector.key == key)
}

/// Whether PHP logs its global locks (`daemon.lock-log` has a retention
/// policy), which Rust doesn't do: the daemon and the collectors leave
/// everything to PHP then.
pub fn lock_log_enabled(config: &Config) -> bool {
    config
        .object("phd.garbage-collection")
        .and_then(|policies| policies.get("daemon.lock-log"))
        .is_some_and(php::is_truthy)
}

impl Collector {
    /// `getRetentionPolicy()`, `None` for indefinite retention (a falsy
    /// value): the collector does nothing. A policy which isn't a number
    /// is left to PHP.
    pub fn retention(&self, config: &Config) -> Result<Option<i64>, GcError> {
        let Policy::Retention(default) = self.policy else {
            return Err(GcError::Unsupported(
                "the retention of a collector with an automatic policy".to_owned(),
            ));
        };
        let configured = config
            .object("phd.garbage-collection")
            .and_then(|policies| policies.get(self.key));
        let policy = match configured {
            // `idx()`: a key set to null is null.
            Some(Value::Null) => return Ok(None),
            Some(value) if !php::is_truthy(value) => return Ok(None),
            Some(value) => value.as_i64().ok_or_else(|| {
                GcError::Unsupported("retention policies which aren't integers".to_owned())
            })?,
            None => default,
        };
        Ok((policy != 0).then_some(policy))
    }

    /// `runCollector()`: whether there may be more garbage. Does nothing
    /// (`false`) with an indefinite retention, or when another process
    /// holds the collector's lock for 5 seconds.
    pub async fn run(&self, database: &Database, config: &Config) -> Result<bool, GcError> {
        let retention = match self.policy {
            Policy::Automatic => None,
            Policy::Retention(_) => match self.retention(config)? {
                Some(retention) => Some(retention),
                None => return Ok(false),
            },
        };
        let Some(lock) =
            GlobalLock::lock(database, "gc", &[("collector", self.key)], LOCK_WAIT).await?
        else {
            return Ok(false);
        };
        let result = self.collect(database, config, retention).await;
        lock.unlock().await?;
        result
    }

    /// `collectGarbage()`.
    async fn collect(
        &self,
        database: &Database,
        config: &Config,
        retention: Option<i64>,
    ) -> Result<bool, GcError> {
        let now = crate::time();
        // `getGarbageEpoch()`, or the current time for the collectors
        // whose rows carry their expiry.
        let epoch = retention.map_or(now, |retention| now - retention);
        match self.work {
            Work::Delete {
                database: application,
                table,
                condition,
                order,
                limit,
            } => {
                let sql = format!(
                    "DELETE FROM {} WHERE {condition} {order} LIMIT {limit}",
                    database.table(application, table)
                );
                let mut query = sqlx::query(&sql);
                if condition.contains('?') {
                    query = query.bind(epoch);
                }
                let deleted = query.execute(database.pool()).await?.rows_affected();
                Ok(deleted == limit)
            }
            Work::HeraldTranscripts => {
                let sql = format!(
                    "UPDATE {} SET objectTranscript = '', ruleTranscripts = '', \
                     conditionTranscripts = '', applyTranscripts = '', garbageCollected = 1 \
                     WHERE garbageCollected = 0 AND time < ? LIMIT 100",
                    database.table("herald", "herald_transcript")
                );
                let updated = sqlx::query(&sql)
                    .bind(epoch)
                    .execute(database.pool())
                    .await?
                    .rows_affected();
                Ok(updated == 100)
            }
            Work::ArchivedTasks => collect_archived_tasks(database, epoch).await,
            Work::Mail => collect_mail(database, epoch).await,
            Work::TemporaryFiles => collect_files(database, config, now).await,
            Work::ExternalRequests => collect_external_requests(database, config, now).await,
            Work::FerretNgrams => collect_ferret_ngrams(database).await,
        }
    }
}

/// `PhabricatorDaemonTaskGarbageCollector`: the newest 100 archived tasks
/// created before `epoch` (`PhabricatorWorkerArchiveTaskQuery`'s order),
/// with their data.
async fn collect_archived_tasks(database: &Database, epoch: i64) -> Result<bool, GcError> {
    let sql = format!(
        "SELECT id, dataID FROM {} WHERE dateCreated < ? ORDER BY dateCreated DESC, id DESC \
         LIMIT 100",
        database.table("worker", "worker_archivetask")
    );
    let tasks = sqlx::query(&sql)
        .bind(epoch)
        .fetch_all(database.pool())
        .await?;
    if tasks.is_empty() {
        return Ok(false);
    }
    let mut task_ids = Vec::new();
    let mut data_ids = Vec::new();
    for task in &tasks {
        task_ids.push(rows::int(task, "id")?);
        if let Some(data_id) = rows::opt_int(task, "dataID")?.filter(|id| *id != 0) {
            data_ids.push(data_id);
        }
    }
    let list = |ids: &[i64]| {
        ids.iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut transaction = database.pool().begin().await?;
    if !data_ids.is_empty() {
        sqlx::query(&format!(
            "DELETE FROM {} WHERE id IN ({})",
            database.table("worker", "worker_taskdata"),
            list(&data_ids)
        ))
        .execute(&mut *transaction)
        .await?;
    }
    sqlx::query(&format!(
        "DELETE FROM {} WHERE id IN ({})",
        database.table("worker", "worker_archivetask"),
        list(&task_ids)
    ))
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    Ok(task_ids.len() == 100)
}

/// `MetaMTAMailSentGarbageCollector`: destroys 100 mails created before
/// `epoch`.
async fn collect_mail(database: &Database, epoch: i64) -> Result<bool, GcError> {
    let sql = format!(
        "SELECT * FROM {} WHERE dateCreated < ? LIMIT 100",
        database.table("metamta", "metamta_mail")
    );
    let mails = sqlx::query(&sql)
        .bind(epoch)
        .fetch_all(database.pool())
        .await?;
    let mut plans = Vec::new();
    for mail in &mails {
        let parameters = rows::json(mail, "parameters")
            .map_err(|_| GcError::Unsupported("mail parameters which aren't JSON".to_owned()))?;
        plans.push(
            destruction::plan_mail(
                database,
                rows::int(mail, "id")?,
                &rows::text(mail, "phid")?,
                &parameters,
            )
            .await?,
        );
    }
    let mut engine = Engine::default();
    for plan in &plans {
        engine.destroy_mail(database, plan, crate::time()).await?;
    }
    Ok(mails.len() == 100)
}

/// `PhabricatorFileTemporaryGarbageCollector`: destroys 100 files whose
/// time to live ended before `now`.
async fn collect_files(database: &Database, config: &Config, now: i64) -> Result<bool, GcError> {
    let sql = format!(
        "SELECT * FROM {} WHERE ttl < ? LIMIT 100",
        database.table("file", "file")
    );
    let files = sqlx::query(&sql)
        .bind(now)
        .fetch_all(database.pool())
        .await?;
    let mut plans = Vec::new();
    for file in &files {
        let phid = rows::text(file, "phid")?;
        if let Some(plan) = destruction::plan_file(database, config, &phid).await? {
            plans.push(plan);
        }
    }
    let mut engine = Engine::default();
    for plan in &plans {
        engine
            .destroy_file(database, config, plan, crate::time())
            .await?;
    }
    Ok(files.len() == 100)
}

/// `PhabricatorFileExternalRequestGarbageCollector`: destroys 100 external
/// requests whose time to live ended before `now`, with their files.
async fn collect_external_requests(
    database: &Database,
    config: &Config,
    now: i64,
) -> Result<bool, GcError> {
    let sql = format!(
        "SELECT * FROM {} WHERE ttl < ? LIMIT 100",
        database.table("file", "file_externalrequest")
    );
    let requests = sqlx::query(&sql)
        .bind(now)
        .fetch_all(database.pool())
        .await?;
    let mut destroyed = BTreeSet::new();
    let mut plans = Vec::new();
    for request in &requests {
        plans.push(
            destruction::plan_external_request(
                database,
                config,
                rows::int(request, "id")?,
                rows::opt_text(request, "filePHID")?.as_deref(),
                &mut destroyed,
            )
            .await?,
        );
    }
    let mut engine = Engine::default();
    for plan in &plans {
        engine
            .destroy_external_request(database, config, plan, crate::time())
            .await?;
    }
    Ok(requests.len() == 100)
}

/// `PhabricatorSearchFerretNgramGarbageCollector`: the ngrams of the first
/// common ngram which needs collection, in the first engine which has one.
async fn collect_ferret_ngrams(database: &Database) -> Result<bool, GcError> {
    for (application, prefix) in FERRET_TABLES {
        let common = database.table(application, &format!("{prefix}_fngrams_common"));
        let ngram: Option<Vec<u8>> = sqlx::query_scalar(&format!(
            "SELECT ngram FROM {common} WHERE needsCollection = 1 LIMIT 1"
        ))
        .fetch_optional(database.pool())
        .await?;
        let Some(ngram) = ngram else {
            continue;
        };
        sqlx::query(&format!(
            "DELETE FROM {} WHERE ngram = ?",
            database.table(application, &format!("{prefix}_fngrams"))
        ))
        .bind(&ngram)
        .execute(database.pool())
        .await?;
        sqlx::query(&format!(
            "UPDATE {common} SET needsCollection = 0 WHERE ngram = ?"
        ))
        .bind(&ngram)
        .execute(database.pool())
        .await?;
        return Ok(true);
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(policies: Value) -> Config {
        let mut config = Config::default();
        let mut layer = serde_json::Map::new();
        layer.insert("phd.garbage-collection".to_owned(), policies);
        config.push_layer("test", layer);
        config
    }

    #[test]
    fn lists_the_collectors_in_php_order() {
        let keys: Vec<&str> = COLLECTORS.iter().map(|collector| collector.key).collect();
        assert_eq!(keys.len(), 25);
        let unique: BTreeSet<&str> = keys.iter().copied().collect();
        assert_eq!(unique.len(), keys.len());
        assert_eq!(keys[0], "conduit.logs");
        assert_eq!(keys[24], "system.destruction.logs");
        assert!(find("files.ttl").is_some());
        assert!(find("nothing").is_none());
    }

    #[test]
    fn reads_retention_policies_like_php() {
        let logs = find("conduit.logs").unwrap();
        assert_eq!(logs.retention(&Config::default()).unwrap(), Some(180 * DAY));
        let configured = config(serde_json::json!({"conduit.logs": 60}));
        assert_eq!(logs.retention(&configured).unwrap(), Some(60));
        let forever = config(serde_json::json!({"conduit.logs": null}));
        assert_eq!(logs.retention(&forever).unwrap(), None);
        let zero = config(serde_json::json!({"conduit.logs": 0}));
        assert_eq!(logs.retention(&zero).unwrap(), None);
        let text = config(serde_json::json!({"conduit.logs": "60"}));
        assert!(matches!(
            logs.retention(&text),
            Err(GcError::Unsupported(_))
        ));
        // The lock log is off by default.
        let locks = find("daemon.lock-log").unwrap();
        assert_eq!(locks.retention(&Config::default()).unwrap(), None);
        assert!(!lock_log_enabled(&Config::default()));
        assert!(lock_log_enabled(&config(
            serde_json::json!({"daemon.lock-log": 86400})
        )));
    }
}
