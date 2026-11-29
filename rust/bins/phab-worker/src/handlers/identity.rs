//! `PhabricatorRepositoryIdentityChangeWorker`, which an address or a user
//! change queues: the repository identities related to the users
//! (`relatedPHIDs`, or the older tasks' `userPHID`) or with the addresses
//! (`emailAddresses`) are updated again
//! (`DiffusionRepositoryIdentityEngine::newUpdatedIdentity()`,
//! [`phab_app_diffusion::import::identity`]).
//!
//! Left to PHP, before anything is written: task data which is not a
//! dictionary, lists which are not lists of strings, and identities whose
//! name is not stored as UTF-8.

use phab_app_diffusion::import::ImportError;
use phab_app_diffusion::import::identity::Identity;
use phab_core::php;
use phab_db::Database;
use serde_json::Value;

use crate::handler::{Claim, ClaimFuture, Failure, Handler, Unleased, Work, WorkFuture};

/// The task class.
pub const WORKER: &str = "PhabricatorRepositoryIdentityChangeWorker";

/// `PhabricatorRepositoryIdentityChangeWorker`.
#[derive(Debug, Clone, Copy, Default)]
pub struct IdentityChangeWorker;

fn decline(reason: &str) -> Failure {
    Failure::Decline(reason.to_owned())
}

fn failure(error: ImportError) -> Failure {
    match error {
        ImportError::Permanent(message) => Failure::Permanent(message),
        ImportError::Unsupported(reason) => Failure::Decline(reason),
        other => Failure::Temporary(other.to_string()),
    }
}

/// The strings of a PHP array (`%Ls` of its values).
fn strings(value: &Value) -> Result<Vec<String>, Failure> {
    let items: Vec<&Value> = match value {
        Value::Array(list) => list.iter().collect(),
        Value::Object(map) => map.values().collect(),
        _ => return Err(decline("identity task lists which are not arrays")),
    };
    items
        .into_iter()
        .map(|item| {
            item.as_str()
                .map(str::to_owned)
                .ok_or_else(|| decline("identity task lists of values other than strings"))
        })
        .collect()
}

/// `doWork()` up to the updates: the identities to update.
async fn load(database: &Database, data: &Value) -> Result<Vec<Identity>, Failure> {
    let value = |key: &str| match data {
        Value::Object(map) => map.get(key).cloned().unwrap_or(Value::Null),
        _ => Value::Null,
    };
    if !data.is_object() && !data.is_array() {
        return Err(decline("task data which is not a dictionary"));
    }
    let related = value("relatedPHIDs");
    let mut related = if php::is_truthy(&related) {
        Some(strings(&related)?)
    } else {
        None
    };
    // Older tasks name one user.
    let legacy = value("userPHID");
    if php::is_truthy(&legacy) {
        let Value::String(legacy) = legacy else {
            return Err(decline("user PHIDs which are not strings"));
        };
        if !value("relatedPHIDs").is_array() && !value("relatedPHIDs").is_object() {
            related = Some(Vec::new());
        }
        related.get_or_insert_with(Vec::new).push(legacy);
    }
    let addresses = value("emailAddresses");
    let addresses = if php::is_truthy(&addresses) {
        strings(&addresses)?
    } else {
        Vec::new()
    };
    Identity::related(database, &related.unwrap_or_default(), &addresses)
        .await
        .map_err(failure)
}

impl Handler for IdentityChangeWorker {
    fn class(&self) -> &'static str {
        WORKER
    }

    fn inspect<'a>(&'a self, task: &'a Unleased<'a>) -> ClaimFuture<'a> {
        Box::pin(async move {
            match load(task.database, task.data).await {
                Ok(_) | Err(Failure::Temporary(_)) => Claim::Take,
                Err(failure) => Claim::Decline(failure.to_string()),
            }
        })
    }

    fn do_work<'a>(&'a self, work: &'a Work<'a>) -> WorkFuture<'a> {
        Box::pin(async move {
            for mut identity in load(work.database, work.data()).await? {
                identity.update(work.database).await.map_err(failure)?;
            }
            Ok(())
        })
    }
}
