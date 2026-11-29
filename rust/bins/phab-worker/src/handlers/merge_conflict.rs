//! `RevisionMergeConflictWorker` (moz-extensions), which checks whether a
//! revision still merges into its repository's default branch with Git
//! and stores the verdict in the revision's merge conflict field
//! ([`phab_app_diffusion::merge_check`]).
//!
//! The working copy and the patches of the stack are checked before the
//! lease: a task Rust would leave to PHP is never leased.

use phab_app_diffusion::merge_check::{self, CheckError};

use crate::handler::{Claim, ClaimFuture, Failure, Handler, Unleased, Work, WorkFuture};
use crate::task::ActiveTask;

/// `RevisionMergeConflictWorker`.
#[derive(Debug, Clone, Copy, Default)]
pub struct MergeConflictWorker;

fn failure(error: CheckError) -> Failure {
    match error {
        CheckError::Unsupported(reason) => Failure::Decline(reason),
        CheckError::Database(error) => Failure::Temporary(error.to_string()),
    }
}

impl Handler for MergeConflictWorker {
    fn class(&self) -> &'static str {
        merge_check::WORKER
    }

    fn maximum_retry_count(&self, _task: &ActiveTask) -> Result<Option<i64>, Failure> {
        Ok(Some(merge_check::MAXIMUM_RETRY_COUNT))
    }

    fn inspect<'a>(&'a self, task: &'a Unleased<'a>) -> ClaimFuture<'a> {
        Box::pin(async move {
            match merge_check::inspect(task.database, task.config, task.data).await {
                Ok(()) | Err(CheckError::Database(_)) => Claim::Take,
                Err(CheckError::Unsupported(reason)) => Claim::Decline(reason),
            }
        })
    }

    fn do_work<'a>(&'a self, work: &'a Work<'a>) -> WorkFuture<'a> {
        Box::pin(async move {
            merge_check::run(work.database, work.config, work.data(), crate::time())
                .await
                .map_err(failure)
        })
    }
}
