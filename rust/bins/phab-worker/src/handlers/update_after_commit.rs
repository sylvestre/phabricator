//! `DiffusionUpdateObjectAfterCommitWorker`, which the publishing of a
//! commit queues for the revision its message names
//! (`crates/apps/diffusion/src/import/publish/close.rs`): it closes the
//! revision with the commit (`DifferentialDiffExtractionEngine::
//! updateRevisionWithCommit()`).
//!
//! The task's checks fail it for good (no commit or object PHID, a commit
//! or an object which doesn't load), as PHP does. Then, as the omnipotent
//! viewer acting as the commit's committer, author or Diffusion
//! (`getActingPHID()`: the identity's user, else the identity):
//!
//! 1. `newDiffFromCommit()`: the unattached diff of the commit an earlier
//!    attempt made, else a new one from Git, with its temporary files
//!    (`phab_app_diffusion::extraction`);
//! 2. `isDiffChangedBeforeCommit()` against the revision's active diff
//!    (its diff with the highest ID): the paths, the binary files' contents
//!    (`diffusion.filecontentquery` of the commit, stored as a temporary
//!    file until the first change) and the changes with their context,
//!    which give `changedPriorToCommitURI` (`/D<id>?vs=<old>&id=<new>#toc`);
//! 3. `loadConcerningBuilds()` of the active diff
//!    (`phab_app_differential::commit_diff::concerning_builds()`);
//! 4. the editor (`phab_app_differential::edit::PlannedClose`): the
//!    warnings (`differential.revision.wrong`, `differential.builds.wrong`),
//!    the update, the "has commit" edge with the commit's inverse edit and
//!    the close, Herald, and the publish tasks.
//!
//! Everything is planned before the lease and again before writing, and
//! written in PHP's order: the files and the diff, the comparison's files,
//! then the edit.
//!
//! Left to PHP: objects of other types (PHP loads them but leaves them as
//! they are), commits without their data row and revisions without a diff
//! (PHP fails on them), unusual task properties, and what the extraction,
//! the comparison and the editor leave to PHP.

use phab_app_differential::commit_diff;
use phab_app_differential::edit::{CommitClose, CommitUpdate, PlannedClose};
use phab_app_diffusion::extraction::{self, Planned, Source};
use phab_app_diffusion::import::commit::{Commit, CommitData};
use phab_app_diffusion::import::repository::ImportRepository;
use phab_app_files::mime::MimeCommand;
use phab_conduit::{Context, MethodError};
use phab_core::{Config, php};
use phab_db::{Database, DbError, rows};
use serde_json::Value;

use crate::handler::{Claim, ClaimFuture, Failure, Handler, Unleased, Work, WorkFuture};

/// `PhabricatorDiffusionApplication`'s PHID, which acts when the commit
/// has no identity.
const DIFFUSION_APP: &str = "PHID-APPS-PhabricatorDiffusionApplication";

/// `DiffusionUpdateObjectAfterCommitWorker`, which detects the MIME type
/// of the files it stores with its command (without one, closing is left
/// to PHP).
#[derive(Debug, Clone, Default)]
pub struct UpdateObjectAfterCommitWorker {
    mime: Option<MimeCommand>,
}

impl UpdateObjectAfterCommitWorker {
    /// The worker, detecting MIME types with `PHAB_MIME_COMMAND`.
    pub fn from_env() -> Self {
        Self::with_mime(MimeCommand::from_env())
    }

    /// The worker, detecting MIME types with `mime`.
    pub fn with_mime(mime: Option<MimeCommand>) -> Self {
        Self { mime }
    }
}

/// `idx($data, $key)` when PHP finds it truthy.
fn truthy<'a>(data: &'a Value, key: &str) -> Option<&'a Value> {
    data.get(key).filter(|value| php::is_truthy(value))
}

/// Whether `DiffusionCommitQuery` loads the commit: it exists, with its
/// repository.
async fn commit_exists(database: &Database, phid: &str) -> Result<bool, DbError> {
    let sql = format!(
        "SELECT 1 FROM {} c JOIN {} r ON r.id = c.repositoryID WHERE c.phid = ?",
        database.table("repository", "repository_commit"),
        database.table("repository", "repository")
    );
    Ok(phab_db::sqlx::query(&sql)
        .bind(phid)
        .fetch_optional(database.pool())
        .await?
        .is_some())
}

/// The ID of the revision `phid`, if it exists.
async fn revision_id(database: &Database, phid: &str) -> Result<Option<i64>, DbError> {
    let sql = format!(
        "SELECT id FROM {} WHERE phid = ?",
        database.table("differential", "differential_revision")
    );
    phab_db::sqlx::query(&sql)
        .bind(phid)
        .fetch_optional(database.pool())
        .await?
        .map(|row| rows::int(&row, "id"))
        .transpose()
}

/// `getActingPHID()`: the display PHID of the committer's identity, else of
/// the author's (`getIdentityDisplayPHID()`: its user, else itself), else
/// Diffusion.
async fn acting_phid(database: &Database, commit: &Commit) -> Result<String, DbError> {
    let sql = format!(
        "SELECT phid, currentEffectiveUserPHID FROM {} WHERE phid = ?",
        database.table("repository", "repository_identity")
    );
    let identities = [
        &commit.committer_identity_phid,
        &commit.author_identity_phid,
    ];
    for phid in identities.into_iter().flatten() {
        let Some(row) = phab_db::sqlx::query(&sql)
            .bind(phid)
            .fetch_optional(database.pool())
            .await?
        else {
            continue;
        };
        // `!= null`: an empty string is no user.
        return Ok(match rows::opt_text(&row, "currentEffectiveUserPHID")? {
            Some(user) if !user.is_empty() => user,
            _ => rows::text(&row, "phid")?,
        });
    }
    Ok(DIFFUSION_APP.to_owned())
}

/// What a planning error means for the task: what isn't ported is left to
/// PHP, other errors are PHP's exceptions too.
fn failure(error: MethodError) -> Failure {
    match error {
        MethodError::Unsupported(reason) => Failure::Decline(reason.to_owned()),
        other => Failure::Temporary(message(other)),
    }
}

/// The message of an error, as a failure records it.
fn message(error: MethodError) -> String {
    match error {
        MethodError::Conduit { code, info } => info.unwrap_or(code),
        MethodError::Unsupported(reason) => reason.to_owned(),
        MethodError::Internal(message) => message,
    }
}

/// Whether the planning only checks, or writes too.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Inspect,
    Run,
}

/// `doWork()`.
async fn run(
    (database, config): (&Database, &Config),
    data: &Value,
    mime: Option<&MimeCommand>,
    mode: Mode,
) -> Result<(), Failure> {
    let temporary = |error: DbError| Failure::Temporary(error.to_string());
    if !data.is_object() {
        return Err(Failure::Decline(
            "task data which is not a dictionary".to_owned(),
        ));
    }
    let Some(commit) = truthy(data, "commitPHID") else {
        return Err(Failure::Permanent(
            "No \"commitPHID\" in task data.".to_owned(),
        ));
    };
    let Value::String(commit) = commit else {
        return Err(Failure::Decline(
            "commit PHIDs which are not strings".to_owned(),
        ));
    };
    if !commit_exists(database, commit).await.map_err(temporary)? {
        return Err(Failure::Permanent(format!(
            "Unable to load commit \"{commit}\"."
        )));
    }
    let Some(object) = truthy(data, "objectPHID") else {
        return Err(Failure::Permanent(
            "No \"objectPHID\" in task data.".to_owned(),
        ));
    };
    let Value::String(object) = object else {
        return Err(Failure::Decline(
            "object PHIDs which are not strings".to_owned(),
        ));
    };
    if !object.starts_with("PHID-DREV-") {
        return Err(Failure::Decline("objects other than revisions".to_owned()));
    }
    let Some(revision_id) = revision_id(database, object).await.map_err(temporary)? else {
        return Err(Failure::Permanent(format!(
            "Unable to load object \"{object}\"."
        )));
    };
    // `idx($data, 'properties', array())`, read with `idx()`.
    let match_data = match data.get("properties") {
        None | Some(Value::Null) => Value::Null,
        Some(Value::Object(properties)) => properties
            .get("revisionMatchData")
            .cloned()
            .unwrap_or(Value::Null),
        Some(Value::Array(list)) if list.is_empty() => Value::Null,
        Some(_) => {
            return Err(Failure::Decline(
                "task properties which are not a dictionary".to_owned(),
            ));
        }
    };
    let context = crate::context(database, config);
    close(&context, (commit, revision_id), &match_data, mime, mode).await
}

/// `updateRevision()`: closes revision `revision_id` with the commit.
async fn close(
    context: &Context,
    (commit_phid, revision_id): (&str, i64),
    match_data: &Value,
    mime: Option<&MimeCommand>,
    mode: Mode,
) -> Result<(), Failure> {
    let database = &context.database;
    let temporary = |error: DbError| Failure::Temporary(error.to_string());
    let decline = |reason: &str| Failure::Decline(reason.to_owned());
    let now = crate::time();
    let commit = Commit::load_by_phid(database, commit_phid)
        .await
        .map_err(temporary)?
        .ok_or_else(|| decline("commits which don't load"))?;
    let repository = ImportRepository::load(database, commit.repository_id)
        .await
        .map_err(temporary)?
        .ok_or_else(|| decline("commits without their repository"))?;
    // `attachCommitData(loadCommitData())`: PHP fails without the row.
    let commit_data = CommitData::load_existing(database, commit.id)
        .await
        .map_err(|error| decline(&error.to_string()))?
        .ok_or_else(|| decline("commits without their data"))?;
    let acting = acting_phid(database, &commit).await.map_err(temporary)?;
    let source = Source {
        repository: &repository,
        commit: &commit,
        data: &commit_data,
    };
    let diff = extraction::plan(context, &source, (&acting, mime), now)
        .await
        .map_err(failure)?;
    // `loadConcerningBuilds()` fails on a revision without a diff.
    let (old_id, old_phid, old_path) = commit_diff::active_diff(database, revision_id)
        .await
        .map_err(failure)?
        .ok_or_else(|| decline("revisions without diffs"))?;
    let comparison = extraction::compare(
        context,
        &source,
        (old_id, old_path.as_deref()),
        &diff,
        (mime, now),
    )
    .await
    .map_err(failure)?;
    let builds = commit_diff::concerning_builds(database, &old_phid)
        .await
        .map_err(failure)?;
    let close = CommitClose {
        revision_id,
        commit_phid,
        acting_phid: &acting,
        match_data,
        diff: match &diff {
            Planned::Existing(id, phid) => CommitUpdate::Stored(*id, phid),
            Planned::New(new) => CommitUpdate::Unsaved(&new.diff),
        },
        builds,
        changed_from: comparison.changed.then_some(old_id),
    };
    let planned = Box::pin(PlannedClose::plan(context, &close, now))
        .await
        .map_err(failure)?;
    if mode == Mode::Inspect {
        return Ok(());
    }
    let written = |error: MethodError| Failure::Temporary(message(error));
    let diff_id = match &diff {
        Planned::Existing(..) => None,
        Planned::New(new) => Some(
            new.write(context, (&repository.phid, mime), now)
                .await
                .map_err(written)?,
        ),
    };
    comparison
        .write(context, (&repository.phid, mime), now)
        .await
        .map_err(written)?;
    Box::pin(planned.write(context, diff_id))
        .await
        .map_err(written)
}

impl Handler for UpdateObjectAfterCommitWorker {
    fn class(&self) -> &'static str {
        phab_app_diffusion::import::publish::close::UPDATE_WORKER
    }

    fn inspect<'a>(&'a self, task: &'a Unleased<'a>) -> ClaimFuture<'a> {
        Box::pin(async move {
            let checked = run(
                (task.database, task.config),
                task.data,
                self.mime.as_ref(),
                Mode::Inspect,
            )
            .await;
            match checked {
                Ok(()) | Err(Failure::Permanent(_)) => Claim::Take,
                Err(failure) => Claim::Decline(failure.to_string()),
            }
        })
    }

    fn do_work<'a>(&'a self, work: &'a Work<'a>) -> WorkFuture<'a> {
        Box::pin(async move {
            run(
                (work.database, work.config),
                work.data(),
                self.mime.as_ref(),
                Mode::Run,
            )
            .await
        })
    }
}
