//! `RevisionMergeConflictWorker` (moz-extensions): whether a revision's
//! active diff, on top of the open revisions below it, still merges into
//! the default branch of its repository, as a real Git merge says
//! ([`engine`]), stored in `DifferentialMergeConflictStatusField`'s
//! custom field row, which `phab_app_differential::merge_conflict`
//! reads.
//!
//! The commit publisher queues the task for open revisions touching a
//! file a landed commit changed (`crate::import::publish::rechecks`), and
//! Differential's editor when a revision gets a diff, closes, reopens or
//! changes parents (left to PHP).
//!
//! Left to PHP, before anything is written: task data which is not a
//! dictionary or names a revision with something else than a string,
//! a repository whose working copy this host doesn't have, a stack with
//! binary changes, multicopies or hunks Rust can't read (whose patches
//! [`phab_diff::git_patch`] doesn't build), a Git command which fails in a
//! way PHP would not see (Git missing, a working copy Git won't read as
//! this user), and an unusual `default-branch` detail.
//!
//! PHP's engine also turns a database error during the check into an
//! `unknown` verdict ("Mergeability could not be determined"); Rust fails
//! the task instead, which is retried.

pub mod engine;
pub mod stack;

use phab_core::{Config, Phid, php};
use phab_db::{Database, DbError, rows};
use serde_json::{Value, json};

use crate::import::repository::ImportRepository;
use engine::{CheckResult, Engine};
use stack::{StackDiff, StackRevision};

/// The task class.
pub const WORKER: &str = "RevisionMergeConflictWorker";

/// `DifferentialMergeConflictStatusField::getFieldKey()`.
const FIELD_KEY: &str = phab_app_differential::merge_conflict::FIELD_KEY;

/// `getMaximumRetryCount()`.
pub const MAXIMUM_RETRY_COUNT: i64 = 2;

/// `RevisionMergeConflictReasonException::CODE_*`.
pub mod reason {
    /// `CODE_UNSPECIFIED`.
    pub const UNSPECIFIED: &str = "unspecified";
    /// `CODE_BASE_MISSING`.
    pub const BASE_MISSING: &str = "base-missing";
    /// `CODE_BASE_NOT_ANCESTOR`.
    pub const BASE_NOT_ANCESTOR: &str = "base-not-ancestor";
    /// `CODE_NO_RECORDED_BASE`.
    pub const NO_RECORDED_BASE: &str = "no-recorded-base";
    /// `CODE_PATCH_TOO_LARGE`.
    pub const PATCH_TOO_LARGE: &str = "patch-too-large";
    /// `CODE_PATCH_EMPTY`.
    pub const PATCH_EMPTY: &str = "patch-empty";
    /// `CODE_PATCH_DOES_NOT_APPLY`.
    pub const PATCH_DOES_NOT_APPLY: &str = "patch-does-not-apply";
    /// `CODE_STACK_NOT_LINEAR`.
    pub const STACK_NOT_LINEAR: &str = "stack-not-linear";
    /// `CODE_STACK_CYCLE`.
    pub const STACK_CYCLE: &str = "stack-cycle";
    /// `CODE_PARENT_ABANDONED`.
    pub const PARENT_ABANDONED: &str = "parent-abandoned";
    /// `CODE_PARENT_LANDED`.
    pub const PARENT_LANDED: &str = "parent-landed";
    /// `CODE_PARENT_OTHER_REPOSITORY`.
    pub const PARENT_OTHER_REPOSITORY: &str = "parent-other-repository";
    /// `CODE_PARENT_NO_ACTIVE_DIFF`.
    pub const PARENT_NO_ACTIVE_DIFF: &str = "parent-no-active-diff";
    /// `CODE_PARENT_LOAD_FAILED`.
    pub const PARENT_LOAD_FAILED: &str = "parent-load-failed";
    /// `CODE_NOT_GIT`.
    pub const NOT_GIT: &str = "not-git";
    /// `CODE_GIT_TOO_OLD`.
    pub const GIT_TOO_OLD: &str = "git-too-old";
    /// `CODE_GIT_TIMEOUT`.
    pub const GIT_TIMEOUT: &str = "git-timeout";
    /// `CODE_MERGE_TREE_EXIT`.
    pub const MERGE_TREE_EXIT: &str = "merge-tree-exit";
    /// `CODE_COMMAND_FAILED`.
    pub const COMMAND_FAILED: &str = "command-failed";
    /// `CODE_INTERNAL_ERROR`.
    pub const INTERNAL_ERROR: &str = "internal-error";
}

/// Why a task is not run as PHP would run it.
#[derive(Debug, thiserror::Error)]
pub enum CheckError {
    /// Left to PHP, for this reason.
    #[error("{0}")]
    Unsupported(String),
    /// A query failed.
    #[error(transparent)]
    Database(#[from] DbError),
}

impl CheckError {
    fn unsupported(reason: impl Into<String>) -> Self {
        Self::Unsupported(reason.into())
    }
}

impl From<phab_conduit::MethodError> for CheckError {
    fn from(error: phab_conduit::MethodError) -> Self {
        match error {
            phab_conduit::MethodError::Unsupported(reason) => Self::unsupported(reason),
            phab_conduit::MethodError::Conduit { code, .. } => Self::Unsupported(code),
            phab_conduit::MethodError::Internal(error) => Self::Unsupported(error),
        }
    }
}

/// How the check stopped before a verdict: the exceptions
/// `executeCheck()` turns into an `unknown` result, or what is not PHP's.
#[derive(Debug)]
pub enum Stop {
    /// `RevisionMergeConflictReasonException`.
    Reason {
        /// `getReasonCode()`.
        code: &'static str,
        /// `getMessage()`.
        message: String,
    },
    /// A `CommandException`.
    CommandFailed,
    /// Any other exception.
    Internal,
    /// Not run as PHP would run it.
    Leave(CheckError),
}

impl Stop {
    fn reason(code: &'static str, message: String) -> Self {
        Self::Reason { code, message }
    }
}

impl From<CheckError> for Stop {
    fn from(error: CheckError) -> Self {
        Self::Leave(error)
    }
}

impl From<DbError> for Stop {
    fn from(error: DbError) -> Self {
        Self::Leave(error.into())
    }
}

/// `PhutilNumber` as `pht()` prints it: with thousands separators.
pub fn number(value: u64) -> String {
    let digits = value.to_string();
    let mut grouped = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    grouped
}

/// What `doWork()` checks before the engine runs.
pub struct Prepared {
    /// The revision.
    pub revision: StackRevision,
    /// Its active diff.
    pub diff: StackDiff,
    /// Its repository.
    pub repository: ImportRepository,
}

/// `doWork()` up to the engine: `None` when the task has nothing to do.
pub async fn prepare(
    database: &Database,
    config: &Config,
    data: &Value,
) -> Result<Option<Prepared>, CheckError> {
    // getTaskDataValue(): a list is a dictionary without these keys.
    let revision_phid = match data {
        Value::Object(data) => data.get("revisionPHID"),
        Value::Array(_) => None,
        _ => {
            return Err(CheckError::unsupported(
                "task data which is not a dictionary",
            ));
        }
    };
    let Some(revision_phid) = revision_phid.filter(|phid| php::is_truthy(phid)) else {
        return Ok(None);
    };
    let Value::String(revision_phid) = revision_phid else {
        return Err(CheckError::unsupported(
            "revision PHIDs which are not strings",
        ));
    };
    let Some(revision) = stack::load_revisions(database, std::slice::from_ref(revision_phid))
        .await?
        .into_iter()
        .next()
    else {
        return Ok(None);
    };
    // Closed and abandoned revisions won't land.
    if revision.is_closed() || revision.is_abandoned() {
        return Ok(None);
    }
    let Some(diff) = revision.active_diff.clone() else {
        return Ok(None);
    };
    // A task for an earlier diff is stale.
    if let Some(scheduled) = data.get("diffPHID").filter(|phid| php::is_truthy(phid))
        && scheduled.as_str() != Some(diff.phid.as_str())
    {
        return Ok(None);
    }
    let Some(repository_phid) = revision
        .repository_phid
        .clone()
        .filter(|phid| !phid.is_empty())
    else {
        return Ok(None);
    };
    let Some(found) =
        phab_app_differential::repository::load(database, &[Phid::new(repository_phid.as_str())])
            .await?
            .into_iter()
            .next()
    else {
        return Ok(None);
    };
    if !phab_app_differential::merge_conflict::is_enabled_for_repository(config, &found)? {
        return Ok(None);
    }
    let Some(repository) = ImportRepository::load(database, found.id).await? else {
        return Ok(None);
    };
    Ok(Some(Prepared {
        revision,
        diff,
        repository,
    }))
}

/// Whether to lease the task: what [`run`] would leave to PHP before
/// running Git (the working copy, the patches of the stack).
pub async fn inspect(database: &Database, config: &Config, data: &Value) -> Result<(), CheckError> {
    let Some(prepared) = prepare(database, config, data).await? else {
        return Ok(());
    };
    let mut engine = Engine::new(database, &prepared)?;
    engine.check_patches().await
}

/// `doWork()`.
pub async fn run(
    database: &Database,
    config: &Config,
    data: &Value,
    now: i64,
) -> Result<(), CheckError> {
    let Some(prepared) = prepare(database, config, data).await? else {
        return Ok(());
    };
    let mut engine = Engine::new(database, &prepared)?;
    engine.check_patches().await?;
    // A result computed from the same inputs is not computed again.
    if is_result_current(database, &prepared, &mut engine).await? {
        return Ok(());
    }
    let result = engine.execute_check().await?;
    let stack_diff_phids = match engine.stack_diff_phids().await {
        Ok(phids) => Some(phids),
        Err(Stop::Leave(error)) => return Err(error),
        Err(_) => None,
    };
    let value = status_value(&result, &prepared.diff, stack_diff_phids.as_deref(), now);
    write_status(database, &prepared.revision.phid, &value).await?;
    Ok(())
}

/// `isResultCurrent()`.
async fn is_result_current(
    database: &Database,
    prepared: &Prepared,
    engine: &mut Engine<'_>,
) -> Result<bool, CheckError> {
    let Some(stored) = read_stored_value(database, &prepared.revision.phid).await? else {
        return Ok(false);
    };
    let current_stack = match engine.stack_diff_phids().await {
        Ok(phids) => phids,
        Err(Stop::Leave(error)) => return Err(error),
        Err(_) => return Ok(false),
    };
    let current_tip = match engine.resolve_target_tip().await {
        Ok(tip) => tip,
        Err(Stop::Leave(error)) => return Err(error),
        Err(_) => return Ok(false),
    };
    Ok(is_stored_result_current(
        &stored,
        &prepared.diff.phid,
        &current_stack,
        &current_tip,
    ))
}

/// `isStoredResultCurrent()`: the stored verdict is for this diff, this
/// stack and this tip of the target branch, and definitive.
pub fn is_stored_result_current(
    stored: &Value,
    diff_phid: &str,
    current_stack: &[String],
    current_tip: &str,
) -> bool {
    let Value::Object(stored) = stored else {
        // A list has none of the keys.
        return false;
    };
    if stored.get("checkedAgainstDiffPHID").and_then(Value::as_str) != Some(diff_phid) {
        return false;
    }
    let Some(stored_tip) = stored
        .get("checkedAgainstCommit")
        .filter(|tip| php::is_truthy(tip))
    else {
        return false;
    };
    // `===` on arrays: the same keys, in the same order, with the same
    // values of the same types.
    let same_stack = match stored.get("checkedAgainstStackDiffPHIDs") {
        Some(Value::Array(list)) => {
            list.len() == current_stack.len()
                && list
                    .iter()
                    .zip(current_stack)
                    .all(|(stored, current)| stored.as_str() == Some(current.as_str()))
        }
        Some(Value::Object(map)) => {
            map.len() == current_stack.len()
                && map.iter().zip(current_stack).enumerate().all(
                    |(index, ((key, stored), current))| {
                        *key == index.to_string() && stored.as_str() == Some(current.as_str())
                    },
                )
        }
        _ => false,
    };
    same_stack && stored_tip.as_str() == Some(current_tip)
}

/// `readStoredValueForObject()`: the decoded value, when it is an array.
pub async fn read_stored_value(database: &Database, phid: &str) -> Result<Option<Value>, DbError> {
    let sql = format!(
        "SELECT fieldValue FROM {} WHERE objectPHID = ? AND fieldIndex = ?",
        database.table("differential", "differential_customfieldstorage")
    );
    let row = phab_db::sqlx::query(&sql)
        .bind(phid)
        .bind(phab_core::hash::digest_for_index(FIELD_KEY.as_bytes()))
        .fetch_optional(database.pool())
        .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let value = rows::text(&row, "fieldValue")?;
    Ok(serde_json::from_str::<Value>(&value)
        .ok()
        .filter(|value| value.is_object() || value.is_array()))
}

/// `DifferentialMergeConflictStatusField::newStatusValue()`.
pub fn status_value(
    result: &CheckResult,
    diff: &StackDiff,
    stack_diff_phids: Option<&[String]>,
    epoch: i64,
) -> Value {
    json!({
        "status": result.status,
        "reason": result.reason,
        "reasonCode": result.reason_code,
        "baseDiffCreationMethod": result.base_diff_creation_method,
        "baseDiffSourceControlSystem": result.base_diff_source_control_system,
        "checkedAgainstCommit": result.target_commit,
        "checkedAgainstBaseCommit": result.base_commit,
        "checkedAgainstBaseRevisionPHID": result.base_revision_phid,
        "checkedAgainstDiffPHID": diff.phid,
        "checkedAgainstDiffID": diff.id,
        "checkedAgainstStackDiffPHIDs": stack_diff_phids,
        "epoch": epoch,
    })
}

/// `writeStatusForObject()`: the field's row, inserted or replaced.
pub async fn write_status(database: &Database, phid: &str, value: &Value) -> Result<(), DbError> {
    let sql = format!(
        "INSERT INTO {} (objectPHID, fieldIndex, fieldValue) VALUES (?, ?, ?) ON DUPLICATE KEY \
         UPDATE fieldValue = VALUES(fieldValue)",
        database.table("differential", "differential_customfieldstorage")
    );
    phab_db::sqlx::query(&sql)
        .bind(phid)
        .bind(phab_core::hash::digest_for_index(FIELD_KEY.as_bytes()))
        .bind(php::json_encode(value))
        .execute(database.pool())
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stored() -> Value {
        json!({
            "status": "clean",
            "checkedAgainstDiffPHID": "PHID-DIFF-2",
            "checkedAgainstCommit": "aaaa",
            "checkedAgainstStackDiffPHIDs": ["PHID-DIFF-1", "PHID-DIFF-2"],
        })
    }

    fn stack() -> Vec<String> {
        vec!["PHID-DIFF-1".to_owned(), "PHID-DIFF-2".to_owned()]
    }

    #[test]
    fn a_stored_result_is_current_for_the_same_inputs() {
        assert!(is_stored_result_current(
            &stored(),
            "PHID-DIFF-2",
            &stack(),
            "aaaa"
        ));
        assert!(!is_stored_result_current(
            &stored(),
            "PHID-DIFF-3",
            &stack(),
            "aaaa"
        ));
        assert!(!is_stored_result_current(
            &stored(),
            "PHID-DIFF-2",
            &stack(),
            "bbbb"
        ));
        assert!(!is_stored_result_current(
            &stored(),
            "PHID-DIFF-2",
            &stack()[1..],
            "aaaa"
        ));
        let mut unknown = stored();
        unknown["checkedAgainstCommit"] = Value::Null;
        assert!(!is_stored_result_current(
            &unknown,
            "PHID-DIFF-2",
            &stack(),
            "aaaa"
        ));
        let mut keyed = stored();
        keyed["checkedAgainstStackDiffPHIDs"] = json!({"0": "PHID-DIFF-1", "1": "PHID-DIFF-2"});
        assert!(is_stored_result_current(
            &keyed,
            "PHID-DIFF-2",
            &stack(),
            "aaaa"
        ));
        keyed["checkedAgainstStackDiffPHIDs"] = json!({"1": "PHID-DIFF-2", "0": "PHID-DIFF-1"});
        assert!(!is_stored_result_current(
            &keyed,
            "PHID-DIFF-2",
            &stack(),
            "aaaa"
        ));
        assert!(!is_stored_result_current(
            &json!([]),
            "PHID-DIFF-2",
            &stack(),
            "aaaa"
        ));
    }

    #[test]
    fn numbers_have_separators() {
        assert_eq!(number(64 * 1024 * 1024), "67,108,864");
        assert_eq!(number(300), "300");
        assert_eq!(number(1000), "1,000");
        assert_eq!(number(2), "2");
    }
}
