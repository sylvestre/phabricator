//! `phab-worker pull-daemon`: `PhabricatorRepositoryPullLocalDaemon`,
//! which keeps the working copies of the repositories up to date by
//! running `bin/repository update` for each, here
//! `phab-worker repository update` ([`crate::repository_command`]).
//!
//! It picks the repositories PHP's daemon picks (every tracked one, or
//! those named, but those after `--not`; not those served by a cluster),
//! updates at once those `diffusion.looksoon` asked for (their
//! `needs-update` status messages, each seen once), and else waits for
//! each the interval of `loadUpdateInterval()`: one 15 second period per
//! failure in a row, 15 seconds while importing, then longer the older the
//! last commit is, up to 6 hours. At most 4 updates run at once, each in
//! a process of its own, killed after 15 minutes (4 hours while
//! importing). An update which `phab-worker repository` leaves to PHP
//! (exit status 3, before writing anything) is logged and tried again
//! after the interval: PHP's daemon must update those repositories.
//!
//! On SIGTERM it starts no new update and exits once the running ones are
//! done; a second SIGTERM kills them. The repository locks the updates
//! take (`repo.pull`, `repo.look`, `repo.ref`) are PHP's, so an update
//! never runs while PHP's is running on the same repository: the second
//! one skips its pull. Left to PHP: cluster devices (`conf/keys/device.id`
//! exists), whose out-of-sync repositories it would update first, and the
//! daemon's hibernation.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::time::Duration;

use phab_app_diffusion::import::repository::{
    CODE_ERROR, ImportRepository, STATUS_FETCH, STATUS_INIT, STATUS_NEEDS_UPDATE,
};
use phab_db::{Database, DbError};
use tokio::sync::watch;
use tokio::task::JoinSet;

/// The usage of the subcommand.
pub const USAGE: &str = "usage: phab-worker pull-daemon [--no-discovery] [--not <repository>]... \
                         [<repository>...]

Keeps the working copies of the repositories up to date, as phd's
PhabricatorRepositoryPullLocalDaemon does: runs `phab-worker repository
update` for every tracked repository (or the ones given, but those after
--not) when it is due, until SIGTERM. Updates Rust leaves to PHP are logged
and skipped: run PHP's daemon for those repositories.";

/// `$min_sleep`: the shortest interval, and how often running updates are
/// checked for new update messages.
pub const MIN_SLEEP: i64 = 15;
/// `$max_sleep`: the longest sleep without updates.
pub const MAX_SLEEP: i64 = 5 * 60;
/// `$max_futures`: updates at once.
pub const MAX_UPDATES: usize = 4;
/// The longest interval: 6 hours.
const LONGEST_WAIT: i64 = 6 * 60 * 60;
/// Updates of importing repositories are killed after 4 hours.
const IMPORTING_TIMEOUT: Duration = Duration::from_secs(4 * 60 * 60);
/// Other updates are killed after 15 minutes.
const TIMEOUT: Duration = Duration::from_secs(15 * 60);

/// The daemon's arguments.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Options {
    /// `--no-discovery`: pull only.
    pub no_discovery: bool,
    /// The repositories to pull; every one if empty.
    pub include: Vec<String>,
    /// `--not`: repositories not to pull.
    pub exclude: Vec<String>,
}

/// Parses the arguments after `pull-daemon`.
pub fn parse(arguments: impl Iterator<Item = String>) -> Result<Options, String> {
    let mut options = Options::default();
    let mut arguments = arguments.peekable();
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--no-discovery" => options.no_discovery = true,
            "--not" => options
                .exclude
                .push(arguments.next().ok_or("--not needs a repository")?),
            "--help" | "-h" => return Err(String::new()),
            "--" => options.include.extend(arguments.by_ref()),
            flag if flag.starts_with("--") => return Err(format!("unknown argument: {flag}")),
            _ => options.include.push(argument),
        }
    }
    Ok(options)
}

/// How an update ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Updated {
    /// It ran; what it printed on stderr.
    Done {
        /// Its standard error.
        stderr: String,
    },
    /// It was left to PHP, for this reason.
    LeftToPhp(String),
    /// It failed (`resolvex()` threw).
    Failed(String),
}

/// A running update.
pub type UpdateFuture = Pin<Box<dyn Future<Output = Updated> + Send>>;

/// Runs one update (`buildUpdateFuture()`).
pub trait Runner: Send + Sync + 'static {
    /// The update of `repository`.
    fn update(&self, repository: &ImportRepository, no_discovery: bool) -> UpdateFuture;
}

/// `phab-worker repository update [--no-discovery] -- <monogram>`, in a
/// process of its own.
#[derive(Debug, Clone)]
pub struct ProcessRunner {
    /// The `phab-worker` binary.
    pub program: PathBuf,
}

impl Runner for ProcessRunner {
    fn update(&self, repository: &ImportRepository, no_discovery: bool) -> UpdateFuture {
        let mut command = tokio::process::Command::new(&self.program);
        command.arg("repository").arg("update");
        if no_discovery {
            command.arg("--no-discovery");
        }
        command
            .arg("--")
            .arg(repository.monogram())
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            // A timed out update is killed with its future.
            .kill_on_drop(true);
        let timeout = if repository.is_importing() {
            IMPORTING_TIMEOUT
        } else {
            TIMEOUT
        };
        Box::pin(async move {
            let child = match command.spawn() {
                Ok(child) => child,
                Err(error) => return Updated::Failed(error.to_string()),
            };
            match tokio::time::timeout(timeout, child.wait_with_output()).await {
                Err(_) => Updated::Failed(format!(
                    "Command killed by timeout after {} seconds.",
                    timeout.as_secs()
                )),
                Ok(Err(error)) => Updated::Failed(error.to_string()),
                Ok(Ok(output)) => {
                    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
                    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
                    match output.status.code() {
                        Some(0) => Updated::Done { stderr },
                        Some(code)
                            if code == i32::from(crate::repository_command::EXIT_DECLINED) =>
                        {
                            Updated::LeftToPhp(
                                stdout
                                    .strip_prefix("left to PHP: ")
                                    .unwrap_or(&stdout)
                                    .to_owned(),
                            )
                        }
                        code => Updated::Failed(format!(
                            "Command failed with error #{}!\n{stdout}\n{stderr}",
                            code.map_or_else(|| "signal".to_owned(), |code| code.to_string())
                        )),
                    }
                }
            }
        })
    }
}

/// `loadUpdateInterval($minimum)`: how long to wait before the next
/// update of `repository`, at `now`.
pub async fn load_update_interval(
    database: &Database,
    repository: &ImportRepository,
    minimum: i64,
    now: i64,
) -> Result<i64, DbError> {
    let messages = database.table("repository", "repository_statusmessage");
    let error_count: Option<i64> = sqlx::query_scalar(&format!(
        "SELECT CAST(MAX(messageCount) AS SIGNED) FROM {messages} WHERE repositoryID = ? AND \
         statusType IN (?, ?) AND statusCode IN (?)"
    ))
    .bind(repository.id)
    .bind(STATUS_INIT)
    .bind(STATUS_FETCH)
    .bind(CODE_ERROR)
    .fetch_one(database.pool())
    .await?;
    let error_count = error_count.unwrap_or(0);
    if error_count > 0 {
        return Ok(minimum.saturating_mul(error_count));
    }
    if repository.is_importing() {
        return Ok(minimum);
    }
    let window_start = now + minimum;
    let last_commit: Option<i64> = sqlx::query_scalar(&format!(
        "SELECT CAST(epoch AS SIGNED) FROM {} WHERE repositoryID = ? AND epoch <= ? ORDER BY \
         epoch DESC LIMIT 1",
        database.table("repository", "repository_commit")
    ))
    .bind(repository.id)
    .bind(window_start)
    .fetch_optional(database.pool())
    .await?;
    Ok(smart_wait(
        window_start - last_commit.unwrap_or(repository.date_created),
        minimum,
    ))
}

/// The interval for a last commit (or creation) `time_since_commit`
/// seconds before the window starts: a second per 10 minutes within the
/// last 3 days, else per 4 minutes, at most 6 hours, at least `minimum`.
/// PHP divides as floats then truncates, which is integer division for
/// these values.
pub fn smart_wait(time_since_commit: i64, minimum: i64) -> i64 {
    let last_few_days = 3 * 24 * 60 * 60;
    let wait = if time_since_commit <= last_few_days {
        time_since_commit / 600
    } else {
        time_since_commit / 240
    };
    wait.min(LONGEST_WAIT).max(minimum)
}

/// `loadLastUpdate()`: the newest `init` or `fetch` status message, 0
/// without any.
async fn load_last_update(database: &Database, repository_id: i64) -> Result<i64, DbError> {
    let epoch: Option<i64> = sqlx::query_scalar(&format!(
        "SELECT CAST(MAX(epoch) AS SIGNED) FROM {} WHERE repositoryID = ? AND statusType IN \
         (?, ?)",
        database.table("repository", "repository_statusmessage")
    ))
    .bind(repository_id)
    .bind(STATUS_INIT)
    .bind(STATUS_FETCH)
    .fetch_one(database.pool())
    .await?;
    Ok(epoch.unwrap_or(0))
}

/// What can stop the daemon from loading its repositories.
#[derive(Debug, thiserror::Error)]
pub enum LoadError {
    /// `No repository "%s" exists!`.
    #[error("No repository \"{0}\" exists!")]
    NoRepository(String),
    /// A query failed.
    #[error(transparent)]
    Database(#[from] DbError),
}

impl From<sqlx::Error> for LoadError {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error.into())
    }
}

/// The repository IDs `identifiers` name; an identifier naming none is
/// an error.
async fn identified(
    database: &Database,
    identifiers: &[String],
) -> Result<HashSet<i64>, LoadError> {
    let found =
        phab_app_differential::repository::load_by_identifiers(database, identifiers).await?;
    identifiers
        .iter()
        .map(|identifier| {
            found
                .get(identifier)
                .map(|repository| repository.id)
                .ok_or_else(|| LoadError::NoRepository(identifier.clone()))
        })
        .collect()
}

/// `loadPullableRepositories()` without a device: the tracked
/// repositories, named or not excluded, without those served by a cluster,
/// in random order; and the rejection reasons to log.
pub async fn load_pullable(
    database: &Database,
    options: &Options,
) -> Result<(Vec<ImportRepository>, Vec<String>), LoadError> {
    let include = if options.include.is_empty() {
        None
    } else {
        Some(identified(database, &options.include).await?)
    };
    let exclude = identified(database, &options.exclude).await?;
    let mut reasons = Vec::new();
    let mut repositories: Vec<ImportRepository> = ImportRepository::load_all(database)
        .await?
        .into_iter()
        .filter(|repository| {
            include
                .as_ref()
                .is_none_or(|ids| ids.contains(&repository.id))
        })
        .filter(|repository| !exclude.contains(&repository.id))
        .filter(ImportRepository::is_tracked)
        .filter(|repository| {
            // DiffusionLocalRepositoryFilter, on a host which is not a
            // cluster device.
            let clustered = repository
                .almanac_service_phid
                .as_deref()
                .is_some_and(phab_core::php::is_truthy_str);
            if clustered {
                reasons.push(format!(
                    "Repository \"{}\" is a cluster repository, but the current host is not a \
                     cluster device (it has no device ID), so the repository will not be \
                     updated on this host.",
                    repository.display_name()
                ));
            }
            !clustered
        })
        .collect();
    rand::seq::SliceRandom::shuffle(repositories.as_mut_slice(), &mut rand::rng());
    Ok((repositories, reasons))
}

/// The daemon's state across iterations.
pub struct PullDaemon<R: Runner> {
    database: Database,
    options: Options,
    runner: R,
    /// `$statusMessageCursor`.
    cursor: i64,
    /// `$retry_after`: when each repository is due.
    retry_after: HashMap<i64, i64>,
    /// `$queue`: due repositories, with when they became due, in order.
    queue: Vec<(i64, i64)>,
    /// The repositories updating.
    running: JoinSet<(i64, Updated)>,
    running_ids: HashSet<i64>,
    /// The repository of each running task.
    tasks: HashMap<tokio::task::Id, i64>,
    /// The last repositories loaded, in order.
    pullable: Vec<ImportRepository>,
}

impl<R: Runner> PullDaemon<R> {
    /// A daemon which hasn't looked at anything yet.
    pub fn new(database: Database, options: Options, runner: R) -> Self {
        Self {
            database,
            options,
            runner,
            cursor: 0,
            retry_after: HashMap::new(),
            queue: Vec::new(),
            running: JoinSet::new(),
            running_ids: HashSet::new(),
            tasks: HashMap::new(),
            pullable: Vec::new(),
        }
    }

    /// The repositories updating.
    pub fn running(&self) -> usize {
        self.running.len()
    }

    /// The repositories due but waiting for a slot.
    pub fn queued(&self) -> Vec<i64> {
        self.queue.iter().map(|(id, _)| *id).collect()
    }

    /// When a repository is due next.
    pub fn retry_after(&self, id: i64) -> Option<i64> {
        self.retry_after.get(&id).copied()
    }

    /// `loadRepositoryUpdateMessages($consume)`: the IDs of the
    /// repositories of the `needs-update` messages newer than the cursor.
    async fn update_messages(&mut self, consume: bool) -> Result<Vec<i64>, DbError> {
        let found: Vec<(u32, u32)> = sqlx::query_as(&format!(
            "SELECT id, repositoryID FROM {} WHERE statusType = ? AND id > ?",
            self.database
                .table("repository", "repository_statusmessage")
        ))
        .bind(STATUS_NEEDS_UPDATE)
        .bind(self.cursor)
        .fetch_all(self.database.pool())
        .await?;
        if consume {
            for (id, _) in &found {
                self.cursor = self.cursor.max(i64::from(*id));
            }
        }
        Ok(found
            .into_iter()
            .map(|(_, repository)| i64::from(repository))
            .collect())
    }

    /// Whether `diffusion.looksoon` asked for an update since the last
    /// look, without consuming it; a query error counts as no.
    async fn has_pending_messages(&mut self) -> bool {
        match self.update_messages(false).await {
            Ok(found) => !found.is_empty(),
            Err(error) => {
                tracing::error!(%error, "cannot load the update messages");
                false
            }
        }
    }

    /// One pass of the loop before it waits: loads the repositories and the
    /// update messages, queues the repositories which are due and starts
    /// updates up to [`MAX_UPDATES`].
    pub async fn schedule(&mut self) -> Result<(), LoadError> {
        let (pullable, reasons) = load_pullable(&self.database, &self.options).await?;
        for reason in reasons {
            tracing::info!("{reason}");
        }
        self.pullable = pullable;
        let ids: HashSet<i64> = self
            .pullable
            .iter()
            .map(|repository| repository.id)
            .collect();
        for id in self.update_messages(true).await? {
            let Some(repository) = self.pullable.iter().find(|repository| repository.id == id)
            else {
                continue;
            };
            tracing::info!(
                "Got an update message for repository \"{}\"!",
                repository.monogram()
            );
            self.retry_after
                .insert(id, phab_app_diffusion::import::now());
        }
        self.retry_after.retain(|id, _| ids.contains(id));
        for index in 0..self.pullable.len() {
            let repository = &self.pullable[index];
            let (id, display_name) = (repository.id, repository.display_name());
            let now = phab_app_diffusion::import::now();
            if self.running_ids.contains(&id) {
                tracing::debug!("Repository \"{display_name}\" is currently updating.");
                continue;
            }
            if self.queue.iter().any(|(queued, _)| *queued == id) {
                tracing::debug!("Repository \"{display_name}\" is already queued.");
                continue;
            }
            let mut after = self.retry_after.get(&id).copied().unwrap_or(0);
            if after == 0 {
                let smart_wait = self.update_interval(&self.pullable[index], now).await;
                let last_update = load_last_update(&self.database, id).await?;
                after = last_update + smart_wait;
                self.retry_after.insert(id, after);
                tracing::info!(
                    "Scheduling repository \"{display_name}\" with an update window of \
                     {smart_wait} second(s). Last update was {} second(s) ago.",
                    now - last_update
                );
            }
            if after > phab_app_diffusion::import::now() {
                tracing::debug!(
                    "Repository \"{display_name}\" is not due for an update for {} second(s).",
                    after - now
                );
                continue;
            }
            tracing::info!(
                "Scheduling repository \"{display_name}\" for an update ({} seconds overdue).",
                now - after
            );
            self.queue.push((id, after));
        }
        // asort(): by time, stable.
        self.queue.sort_by_key(|(_, after)| *after);
        while !self.queue.is_empty() && self.running.len() < MAX_UPDATES {
            let (id, _) = self.queue.remove(0);
            let Some(repository) = self.pullable.iter().find(|repository| repository.id == id)
            else {
                tracing::info!("Repository {id} is no longer pullable; skipping.");
                continue;
            };
            tracing::info!(
                "Starting update for repository \"{}\".",
                repository.display_name()
            );
            let update = self.runner.update(repository, self.options.no_discovery);
            self.running_ids.insert(id);
            let task = self.running.spawn(async move { (id, update.await) });
            self.tasks.insert(task.id(), id);
        }
        if !self.queue.is_empty() {
            tracing::info!(
                "Not enough process slots to schedule the other {} repository(s) for updates yet.",
                self.queue.len()
            );
        }
        Ok(())
    }

    /// `loadUpdateInterval()`, [`MIN_SLEEP`] if it can't be read.
    async fn update_interval(&self, repository: &ImportRepository, now: i64) -> i64 {
        load_update_interval(&self.database, repository, MIN_SLEEP, now)
            .await
            .unwrap_or_else(|error| {
                tracing::error!(%error, "cannot load the update interval");
                MIN_SLEEP
            })
    }

    /// Waits until an update ends, or [`MIN_SLEEP`] seconds pass with an
    /// update message pending, or `shutdown`; returns whether an update
    /// ended.
    pub async fn wait_for_update(&mut self, shutdown: &mut watch::Receiver<bool>) -> bool {
        loop {
            let ended = tokio::select! {
                ended = self.running.join_next_with_id() => ended,
                () = tokio::time::sleep(Duration::from_secs(MIN_SLEEP.unsigned_abs())) => {
                    tracing::info!("Waiting for updates to complete...");
                    if self.has_pending_messages().await {
                        tracing::info!("Interrupted by pending updates!");
                        return false;
                    }
                    continue;
                }
                _ = shutdown.changed() => return false,
            };
            match ended {
                Some(Ok((task, (id, updated)))) => {
                    self.tasks.remove(&task);
                    self.resolve(id, updated).await;
                    return true;
                }
                Some(Err(error)) => {
                    tracing::error!(%error, "an update task panicked");
                    if let Some(id) = self.tasks.remove(&error.id()) {
                        self.running_ids.remove(&id);
                    }
                    return true;
                }
                None => return false,
            }
        }
    }

    /// `resolveUpdateFuture()`: logs how the update went; the repository is
    /// due again after its interval.
    async fn resolve(&mut self, id: i64, updated: Updated) {
        self.running_ids.remove(&id);
        let Some(repository) = self
            .pullable
            .iter()
            .find(|repository| repository.id == id)
            .cloned()
        else {
            return;
        };
        let display_name = repository.display_name();
        tracing::info!("Resolving update for \"{display_name}\".");
        match &updated {
            Updated::Failed(message) => {
                tracing::error!(
                    message,
                    "Error while updating the \"{display_name}\" repository."
                );
            }
            Updated::LeftToPhp(reason) => {
                tracing::info!(
                    reason,
                    "Update of repository \"{display_name}\" left to PHP: {reason}"
                );
            }
            Updated::Done { stderr } => {
                if !stderr.is_empty() {
                    tracing::warn!(
                        "Unexpected output while updating repository \"{display_name}\": {stderr}"
                    );
                }
            }
        }
        let now = phab_app_diffusion::import::now();
        let smart_wait = self.update_interval(&repository, now).await;
        if matches!(updated, Updated::Done { .. }) {
            tracing::info!(
                "Based on activity in repository \"{display_name}\", considering a wait of \
                 {smart_wait} seconds before update."
            );
        }
        self.retry_after.insert(id, now + smart_wait);
    }

    /// `waitForUpdates()`: sleeps until the next repository is due, at most
    /// [`MAX_SLEEP`] seconds, waking up for update messages and `shutdown`.
    pub async fn wait_for_due(&mut self, shutdown: &mut watch::Receiver<bool>) {
        tracing::info!("No repositories need updates right now, sleeping...");
        let mut sleep_until = phab_app_diffusion::import::now() + MAX_SLEEP;
        if let Some(next) = self.retry_after.values().min() {
            sleep_until = sleep_until.min(*next);
        }
        while sleep_until - phab_app_diffusion::import::now() > 0 {
            tracing::debug!(
                "Sleeping for {} more second(s)...",
                sleep_until - phab_app_diffusion::import::now()
            );
            tokio::select! {
                () = tokio::time::sleep(Duration::from_secs(1)) => {}
                _ = shutdown.changed() => {}
            }
            if *shutdown.borrow() {
                tracing::info!("Awakened from sleep by graceful shutdown!");
                return;
            }
            if self.has_pending_messages().await {
                tracing::info!("Awakened from sleep by pending updates!");
                return;
            }
        }
    }

    /// The loop, until `shutdown` turns true; then waits for the running
    /// updates.
    pub async fn run(&mut self, mut shutdown: watch::Receiver<bool>) {
        while !*shutdown.borrow() {
            if let Err(error) = self.schedule().await {
                tracing::error!(%error, "cannot schedule updates");
                tokio::select! {
                    () = tokio::time::sleep(Duration::from_secs(MIN_SLEEP.unsigned_abs())) => {}
                    _ = shutdown.changed() => {}
                }
                continue;
            }
            if !self.running.is_empty() {
                self.wait_for_update(&mut shutdown).await;
                continue;
            }
            self.wait_for_due(&mut shutdown).await;
        }
        if !self.running.is_empty() {
            tracing::info!(
                "Waiting for {} running update(s) before exiting.",
                self.running.len()
            );
        }
        while let Some(ended) = self.running.join_next().await {
            if let Ok((id, updated)) = ended {
                self.resolve(id, updated).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arguments(text: &str) -> impl Iterator<Item = String> {
        text.split_whitespace()
            .map(str::to_owned)
            .collect::<Vec<_>>()
            .into_iter()
    }

    #[test]
    fn parses_the_daemon_arguments() {
        assert_eq!(parse(arguments("")), Ok(Options::default()));
        assert_eq!(
            parse(arguments("--no-discovery --not R1 --not FAB R2 -- --R3")),
            Ok(Options {
                no_discovery: true,
                include: vec!["R2".to_owned(), "--R3".to_owned()],
                exclude: vec!["R1".to_owned(), "FAB".to_owned()],
            })
        );
        assert!(parse(arguments("--not")).is_err());
        assert!(parse(arguments("--repair")).is_err());
    }

    #[test]
    fn waits_longer_for_older_commits() {
        assert_eq!(smart_wait(0, 15), 15);
        // A day: 144 seconds.
        assert_eq!(smart_wait(86_400, 15), 144);
        // Three days still count as recent: 432 seconds.
        assert_eq!(smart_wait(259_200, 15), 432);
        // Then a second per 4 minutes.
        assert_eq!(smart_wait(259_440, 15), 1081);
        // At most 6 hours.
        assert_eq!(smart_wait(100_000_000, 15), 21_600);
        assert_eq!(smart_wait(-50, 15), 15);
    }
}
