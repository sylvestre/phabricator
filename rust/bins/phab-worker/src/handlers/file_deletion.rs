//! `FileDeletionWorker`, which deleting a file queues
//! (`PhabricatorFileDeleteTransaction`): the file is destroyed with
//! `PhabricatorDestructionEngine` ([`crate::destruction`]): its row and
//! its stored data when no other file uses it, then its edges,
//! notifications, flags, search index version, mail properties, file name
//! ngrams and transactions, with the destruction log rows.
//!
//! Left to PHP, before the lease: what [`crate::destruction`] leaves to
//! PHP (transforms, storage engines other than MySQL and local disk,
//! objects with queued tasks, passwords or Herald transcripts, unknown
//! edges), and task data whose `objectPHID` isn't a string.

use phab_core::php;
use serde_json::Value;

use crate::destruction::{self, DestructionError, Engine, FilePlan};
use crate::handler::{Claim, ClaimFuture, Failure, Handler, Unleased, Work, WorkFuture};

/// The task class.
pub const WORKER: &str = "FileDeletionWorker";

/// `FileDeletionWorker`.
#[derive(Debug, Clone, Copy, Default)]
pub struct FileDeletionWorker;

fn failure(error: DestructionError) -> Failure {
    match error {
        DestructionError::Unsupported(reason) => Failure::Decline(reason),
        DestructionError::Db(error) => Failure::Temporary(error.to_string()),
    }
}

/// `loadFile()`, planned for destruction.
async fn load(
    database: &phab_db::Database,
    config: &phab_core::Config,
    data: &Value,
) -> Result<FilePlan, Failure> {
    let phid = data.get("objectPHID").unwrap_or(&Value::Null);
    if !php::is_truthy(phid) {
        return Err(Failure::Permanent(
            "No \"objectPHID\" in task data.".to_owned(),
        ));
    }
    let Value::String(phid) = phid else {
        return Err(Failure::Decline(
            "file PHIDs which aren't strings".to_owned(),
        ));
    };
    destruction::plan_file(database, config, phid, destruction::Loaded::ThroughQuery)
        .await
        .map_err(failure)?
        .ok_or_else(|| Failure::Permanent(format!("File \"{phid}\" does not exist.")))
}

impl Handler for FileDeletionWorker {
    fn class(&self) -> &'static str {
        WORKER
    }

    fn inspect<'a>(&'a self, task: &'a Unleased<'a>) -> ClaimFuture<'a> {
        Box::pin(async move {
            match load(task.database, task.config, task.data).await {
                Err(Failure::Decline(reason)) => Claim::Decline(reason),
                _ => Claim::Take,
            }
        })
    }

    fn do_work<'a>(&'a self, work: &'a Work<'a>) -> WorkFuture<'a> {
        Box::pin(async move {
            let plan = load(work.database, work.config, work.data()).await?;
            Engine::default()
                .destroy_file(work.database, work.config, &plan, crate::time())
                .await
                .map_err(failure)
        })
    }
}
