//! Search indexing (`PhabricatorSearchWorker`): the Ferret fulltext index
//! (`PhabricatorFerretFulltextEngineExtension`) of Differential revisions,
//! users and projects, their `search_indexversion` rows, the datasource
//! tokens of projects and their materialized members, and the name ngrams
//! of files ([`files`]).
//!
//! [`inspect`] reads what a task needs and builds every row without
//! writing, so what Rust can't build as PHP does is [`Error::Unsupported`]
//! before the task is leased; [`run`] is `doWork()`. `cluster.search`
//! only knows the `mysql` engine, which is Ferret's and stores nothing
//! itself: the `search_document*` tables are gone.

pub mod compiler;
pub mod ferret;
pub mod files;
pub mod fulltext;
pub mod index;
pub mod object;
mod php_sort;
pub mod porter;
pub mod text;

use phab_core::Config;
use phab_db::{Database, DbError};
use serde_json::Value;

/// Why a task could not be run.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The database failed.
    #[error(transparent)]
    Db(#[from] DbError),
    /// The task needs code which is not ported.
    #[error("not ported: {0}")]
    Unsupported(String),
}

impl Error {
    /// An [`Error::Unsupported`].
    pub(crate) fn unsupported(reason: impl Into<String>) -> Self {
        Self::Unsupported(reason.into())
    }
}

impl From<text::Unsupported> for Error {
    fn from(error: text::Unsupported) -> Self {
        Self::Unsupported(error.0.to_owned())
    }
}

impl From<phab_db::sqlx::Error> for Error {
    fn from(error: phab_db::sqlx::Error) -> Self {
        Self::Db(error.into())
    }
}

/// How `doWork()` ended, when Rust ran it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// It returned.
    Done,
    /// `PhabricatorWorkerYieldException`: another process holds the lock.
    Yield(i64),
    /// `PhabricatorWorkerPermanentFailureException`, thrown in strict mode.
    Failed(String),
}

/// Reads and builds what [`run`] would write for this task, without the
/// lock.
pub async fn inspect(database: &Database, config: &Config, data: &Value) -> Result<(), Error> {
    if is_file_task(data) {
        let (phid, force, _) = index::parse_data(data)?;
        if let Some(file) = files::load(database, &phid).await? {
            if file_needs_index(database, &file, force).await? {
                files::ngrams(&file)?;
            }
        }
        return Ok(());
    }
    let task = index::parse_task(data)?;
    let Some(object) = index::load_object(database, config, &task).await? else {
        return Ok(());
    };
    let indexing = index::plan(database, config, &task, &object).await?;
    if indexing.fulltext || indexing.members {
        index::prepare(database, config, &indexing, object).await?;
    }
    Ok(())
}

/// `PhabricatorSearchWorker::doWork()`.
pub async fn run(
    database: &Database,
    config: &Config,
    data: &Value,
    now: i64,
) -> Result<Outcome, Error> {
    if is_file_task(data) {
        return run_file(database, data, now).await;
    }
    let task = index::parse_task(data)?;
    let Some(object) = index::load_object(database, config, &task).await? else {
        return Ok(missing(&task.phid, task.strict));
    };
    let indexing = index::plan(database, config, &task, &object).await?;
    if !indexing.fulltext && !indexing.members {
        return Ok(Outcome::Done);
    }
    let Some(lock) = index::Lock::acquire(database, &task.phid).await? else {
        return Ok(Outcome::Yield(index::LOCKED_YIELD));
    };
    let result = run_locked(database, config, &task, &indexing, now).await;
    // PHP ignores a failed unlock.
    if let Err(error) = lock.release().await {
        tracing::warn!(%error, phid = task.phid, "releasing the index lock failed");
    }
    result
}

/// The object doesn't load: an error only in strict mode.
fn missing(phid: &str, strict: bool) -> Outcome {
    if strict {
        Outcome::Failed(format!(
            "Unable to load object \"{phid}\" to rebuild indexes."
        ))
    } else {
        Outcome::Done
    }
}

/// Whether a task indexes a file.
fn is_file_task(data: &Value) -> bool {
    index::document_phid(data)
        .is_some_and(|phid| phab_core::phid::phid_type_of(phid).as_str() == "FILE")
}

/// `shouldIndexObject()` of a file: whether its `ngrams` version changed
/// (or the task forces it).
async fn file_needs_index(
    database: &Database,
    file: &files::File,
    force: bool,
) -> Result<bool, Error> {
    if force {
        return Ok(true);
    }
    let version = files::version(file);
    let current = index::load_versions(database, &file.phid, &[files::NGRAMS]).await?;
    Ok(!current
        .iter()
        .any(|(key, stored)| key == files::NGRAMS && *stored == version))
}

/// `doWork()` for a file: its name's ngrams, then the version computed
/// before the lock.
async fn run_file(database: &Database, data: &Value, now: i64) -> Result<Outcome, Error> {
    let (phid, force, strict) = index::parse_data(data)?;
    let Some(file) = files::load(database, &phid).await? else {
        return Ok(missing(&phid, strict));
    };
    if !file_needs_index(database, &file, force).await? {
        return Ok(Outcome::Done);
    }
    let version = files::version(&file);
    let Some(lock) = index::Lock::acquire(database, &phid).await? else {
        return Ok(Outcome::Yield(index::LOCKED_YIELD));
    };
    let written = async {
        let Some(file) = files::load(database, &phid).await? else {
            return Ok(Some(missing(&phid, strict)));
        };
        let ngrams = files::ngrams(&file)?;
        files::write(database, file.id, &ngrams).await?;
        index::save_versions(database, &file.phid, &[(files::NGRAMS, version)], now).await?;
        Ok::<_, Error>(None)
    }
    .await;
    if let Err(error) = lock.release().await {
        tracing::warn!(%error, phid, "releasing the index lock failed");
    }
    match written {
        Ok(Some(outcome)) => Ok(outcome),
        Ok(None) => Ok(Outcome::Done),
        Err(error @ Error::Unsupported(_)) => Err(error),
        Err(Error::Db(error)) => Ok(db_failure(&phid, strict, &error)),
    }
}

/// A failed write under the lock: silent, unless the task is strict.
fn db_failure(phid: &str, strict: bool, error: &DbError) -> Outcome {
    tracing::warn!(%error, phid, "indexing failed");
    if strict {
        Outcome::Failed(format!(
            "Failed to update search index for document \"{phid}\": {error}"
        ))
    } else {
        Outcome::Done
    }
}

/// Reloads the object under the lock and indexes it. Failures end the
/// task as PHP's `catch` does: silently, unless it is strict.
async fn run_locked(
    database: &Database,
    config: &Config,
    task: &index::Task,
    indexing: &index::Indexing,
    now: i64,
) -> Result<Outcome, Error> {
    let written = async {
        let Some(object) = index::load_object(database, config, task).await? else {
            return Ok(Some(missing(&task.phid, task.strict)));
        };
        let prepared = index::prepare(database, config, indexing, object).await?;
        index::write(database, indexing, &prepared, now).await?;
        Ok::<_, Error>(None)
    }
    .await;
    match written {
        Ok(Some(outcome)) => Ok(outcome),
        Ok(None) => Ok(Outcome::Done),
        Err(error @ Error::Unsupported(_)) => Err(error),
        Err(Error::Db(error)) => Ok(db_failure(&task.phid, task.strict, &error)),
    }
}
