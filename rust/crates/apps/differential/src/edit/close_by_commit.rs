//! `DifferentialDiffExtractionEngine::updateRevisionWithCommit()`: a
//! commit closes the revision its message names, as
//! `DiffusionUpdateObjectAfterCommitWorker` asks, with
//! `DifferentialTransactionEditor` as the omnipotent viewer acting as the
//! commit's committer, author or Diffusion, a daemon content source,
//! `setIsCloseByCommit(true)` and `setContinueOnNoEffect(true)`.
//!
//! The transactions, in order: `differential.revision.wrong` when the
//! revision is neither closed nor accepted (its status), then
//! `differential.builds.wrong` with the concerning builds (which sets the
//! `wrong.builds` property), the `differential:update` of the commit's
//! diff (`isCommitUpdate`, `commitPHIDs`; no effect on a closed revision,
//! T13290; no void: reviewers are never downgraded), the inline state it
//! expands, the "has commit" `core:edge` (with the commit's inverse edit,
//! `PhabricatorAuditEditor`'s, and its publish task), and
//! `differential.revision.close` (`isCommitClose`, `revisionMatchData`,
//! `commitPHID`), which PHP doesn't validate and which has no effect on a
//! closed revision. Transactions without effect are dropped. Herald runs
//! on the revision with the commit's diff, which may not be saved yet
//! ([`CommitUpdate::Unsaved`]), and the publish task carries
//! `changedPriorToCommitURI`.
//!
//! A close of nothing with an effect (a closed revision which has the
//! commit already) saves the revision, runs Herald and queues the publish
//! task with no transaction, as the editor continues on no effect.
//!
//! Closing a draft broadcasts it (`setShouldBroadcast(true)`, T13300):
//! its first broadcast, which the publish task and Herald see.
//!
//! Left to PHP, besides what the editor leaves to it:
//! `differential.close-on-accept` (accepted revisions are closed then), and
//! commits whose inverse edit isn't ported ([`super::commits`]).

use phab_conduit::{Context, MethodError};
use phab_core::php;
use phab_db::edges;
use phab_diff::Changeset;
use serde_json::{Value, json};

use super::{Action, Editor, Facts, Link, Plan, Source, Wanted, commits, update};
use crate::commit_diff::CommitDiff;
use crate::storage::Revision;

/// The diff a commit's update attaches.
pub enum CommitUpdate<'a> {
    /// An unattached diff of the commit, saved by an earlier attempt
    /// (T10968): its ID and PHID.
    Stored(i64, &'a str),
    /// The new diff of the commit, saved before the edit is written.
    Unsaved(&'a CommitDiff),
}

/// What `updateRevisionWithCommit()` applies to a revision.
pub struct CommitClose<'a> {
    /// The revision's ID.
    pub revision_id: i64,
    /// The commit.
    pub commit_phid: &'a str,
    /// What the omnipotent actor acts as (`getActingPHID()`).
    pub acting_phid: &'a str,
    /// The task's `revisionMatchData` property.
    pub match_data: &'a Value,
    /// The commit's diff.
    pub diff: CommitUpdate<'a>,
    /// The concerning builds of the revision's active diff
    /// (`loadConcerningBuilds()`): their PHIDs and statuses.
    pub builds: Vec<(String, String)>,
    /// The ID of the revision's active diff when the commit's differs from
    /// it (`isDiffChangedBeforeCommit()`), which `changedPriorToCommitURI`
    /// compares to the commit's diff.
    pub changed_from: Option<i64>,
}

/// The commit of an edit closing the revision.
pub(super) struct Commit {
    phid: String,
    match_data: Value,
    /// Whether the revision was closed before the edit.
    pub(super) was_closed: bool,
    /// The diff, when it isn't saved yet.
    given: Option<update::Given>,
    /// Its changesets with their paths, for Herald.
    changesets: Option<Vec<(String, Changeset)>>,
}

impl Commit {
    /// The metadata of the close transaction.
    pub(super) fn close_metadata(&self) -> Value {
        json!({
            "isCommitClose": true,
            "revisionMatchData": self.match_data,
            "commitPHID": self.phid,
        })
    }

    /// The changesets of a diff not saved yet.
    pub(super) fn changesets(&self) -> Option<&[(String, Changeset)]> {
        self.changesets.as_deref()
    }
}

/// The new diff of `commit` which Herald reads before it is saved, when
/// the edit `updates` the revision to it.
pub(super) fn herald_diff(
    commit: Option<&Commit>,
    updates: bool,
) -> Option<&[(String, Changeset)]> {
    commit.filter(|_| updates).and_then(Commit::changesets)
}

/// The planned close, which writes once the commit's diff is saved.
pub struct PlannedClose {
    plan: Plan,
    revision_id: i64,
    now: i64,
    /// The ID of the commit's diff, when it was saved before.
    stored_id: Option<i64>,
    /// The active diff the commit's differs from.
    changed_from: Option<i64>,
}

/// The update of a revision the diff doesn't need to be saved for, and
/// its changesets with their paths (`getAbsoluteRepositoryPath()` of a
/// diff at the repository's root).
fn given(diff: &CommitDiff) -> Result<(update::Given, Vec<(String, Changeset)>), MethodError> {
    let local_commits = serde_json::from_str(&diff.fields.local_commits)
        .map_err(|_| MethodError::internal("local commits which are not JSON"))?;
    let given = update::Given {
        diff: update::Diff {
            id: 0,
            phid: diff.phid.clone(),
            line_count: diff.line_count,
            repository_phid: Some(diff.fields.repository_phid.clone()),
        },
        filenames: diff.filenames(),
        lines: diff.line_counts(),
        local_commits,
    };
    let changesets = diff
        .as_changesets()
        .into_iter()
        .map(|changeset| {
            let path = format!("/{}", changeset.filename.trim_start_matches('/'));
            (path, changeset)
        })
        .collect();
    Ok((given, changesets))
}

impl PlannedClose {
    /// Plans the close: everything is checked and read, nothing is
    /// written.
    ///
    /// # Errors
    ///
    /// [`MethodError::Unsupported`] for what is left to PHP.
    pub async fn plan(
        context: &Context,
        close: &CommitClose<'_>,
        now: i64,
    ) -> Result<Self, MethodError> {
        plan(context, close, now).await
    }

    /// Writes the close; `diff_id` is the ID the commit's new diff got
    /// once saved, which `changedPriorToCommitURI` names
    /// (`/D<id>?vs=<old>&id=<new>#toc`, a production URI).
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn write(
        mut self,
        context: &Context,
        diff_id: Option<i64>,
    ) -> Result<(), MethodError> {
        let diff_id = self
            .stored_id
            .or(diff_id)
            .ok_or_else(|| MethodError::internal("a commit's diff not saved"))?;
        if let Some(update) = self.plan.actions.update.as_mut() {
            update.diff.id = diff_id;
        }
        let request = super::daemon_request(context, self.revision_id, self.now);
        let changed_uri = match self.changed_from {
            Some(old) => {
                let path = format!("/D{}?vs={old}&id={diff_id}#toc", self.revision_id);
                Some(crate::commit_message::get::production_uri(&request, &path)?)
            }
            None => None,
        };
        self.plan.worker_data["state"]["custom"]["changedPriorToCommitURI"] = json!(changed_uri);
        super::write(&request, &mut self.plan).await
    }
}

async fn plan(
    context: &Context,
    close: &CommitClose<'_>,
    now: i64,
) -> Result<PlannedClose, MethodError> {
    let request = super::daemon_request(context, close.revision_id, now);
    if context.config.truthy("differential.close-on-accept") {
        return Err(MethodError::Unsupported(
            "accepted revisions closed by differential.close-on-accept",
        ));
    }
    let revision = super::load_revision(&request).await?;
    let was_closed = revision.is_closed();
    // `!isClosed() && !isAccepted()`: the status it landed in.
    let wrong = (!was_closed && revision.status != "accepted").then(|| revision.status.clone());
    let wrong_builds = (!close.builds.is_empty()).then(|| {
        Value::Array(
            close
                .builds
                .iter()
                .map(|(phid, status)| json!({"phid": phid, "status": status}))
                .collect(),
        )
    });
    let (diff_phid, given, changesets) = match &close.diff {
        CommitUpdate::Stored(_, phid) => ((*phid).to_owned(), None, None),
        CommitUpdate::Unsaved(diff) => {
            let (given, changesets) = given(diff)?;
            (diff.phid.clone(), Some(given), Some(changesets))
        }
    };
    let mut order = Vec::new();
    if wrong.is_some() {
        order.push(Action::Wrong);
    }
    if wrong_builds.is_some() {
        order.push(Action::WrongBuilds);
    }
    order.push(Action::Update);
    // The update expands the inline state, right after it.
    let trigger = order.len();
    order.extend([Action::CommitEdge, Action::Close]);
    let wanted = Wanted {
        order,
        close: true,
        update: Some(diff_phid),
        state_trigger: Some(trigger),
        wrong,
        wrong_builds,
        ..Wanted::default()
    };
    let editor = Editor {
        source: Source::Daemon,
        drafts: false,
        acting_as: Some(close.acting_phid.to_owned()),
        commit: Some(Commit {
            phid: close.commit_phid.to_owned(),
            match_data: close.match_data.clone(),
            was_closed,
            given,
            changesets,
        }),
        reports_no_effect: false,
        reports_excluded: false,
    };
    let plan = super::plan_wanted(&request, None, editor, (wanted, false)).await?;
    let stored_id = match close.diff {
        CommitUpdate::Stored(id, _) => Some(id),
        CommitUpdate::Unsaved(_) => None,
    };
    Ok(PlannedClose {
        plan,
        revision_id: close.revision_id,
        now,
        stored_id,
        changed_from: close.changed_from,
    })
}

/// The `differential:update` of the commit's diff: none for a revision
/// closed already (T13290; the editor drops it, as it continues on no
/// effect).
pub(super) async fn plan_update(
    request: &phab_conduit::ApiRequest<'_>,
    diff_phid: &str,
    (revision, facts): (&mut Revision, &Facts),
    commit: &Commit,
) -> Result<Option<update::Planned>, MethodError> {
    if commit.was_closed {
        return Ok(None);
    }
    let phid = commit.phid.as_str();
    let planned = if let Some(given) = &commit.given {
        update::plan_given(request, given, revision, facts, phid).await?
    } else {
        update::plan(request, diff_phid, revision, facts, (false, Some(phid))).await?
    };
    Ok(Some(planned))
}

/// The "has commit" edge, unless the revision has it already.
pub(super) async fn plan_link(
    request: &phab_conduit::ApiRequest<'_>,
    revision: &Revision,
    commit: Option<&Commit>,
) -> Result<Option<Link>, MethodError> {
    let Some(commit) = commit else {
        return Ok(None);
    };
    let Some(linked) = commits::load_phid(request, &commit.phid).await? else {
        return Err(MethodError::Unsupported("commits which don't load"));
    };
    super::commit_link(
        request,
        &revision.phid,
        edges::REVISION_HAS_COMMIT,
        vec![linked],
    )
    .await
}

/// The transaction of a warning or of the "has commit" edge.
pub(super) async fn write_action(
    request: &phab_conduit::ApiRequest<'_>,
    plan: &Plan,
    action: Action,
    connection: &mut phab_db::sqlx::MySqlConnection,
) -> Result<(), MethodError> {
    let actions = &plan.actions;
    let (phid, kind, new) = match (action, &actions.wrong, &actions.wrong_builds) {
        (Action::Wrong, Some((phid, status)), _) => {
            (phid, "differential.revision.wrong", json!(status))
        }
        (Action::WrongBuilds, _, Some((phid, builds))) => {
            (phid, "differential.builds.wrong", builds.clone())
        }
        (Action::CommitEdge, ..) => {
            if let Some((link, _)) = &plan.commit_link {
                super::write_link_transaction(request, plan, link, connection).await?;
            }
            return Ok(());
        }
        _ => return Ok(()),
    };
    let new = php::json_encode(&new);
    let metadata = super::group_metadata(plan, json!({}));
    let row = (phid.as_str(), kind, "null", &*new, &*metadata);
    super::insert_transaction(request, plan, connection, row).await
}

/// The planned warning transactions.
type Warnings = (Option<(String, String)>, Option<(String, Value)>);

/// The `differential.revision.wrong` and `differential.builds.wrong`
/// transactions.
pub(super) fn plan_warnings(wanted: &Wanted) -> Warnings {
    let wrong = wanted
        .wrong
        .clone()
        .map(|status| (super::transaction_phid(), status));
    let builds = wanted
        .wrong_builds
        .clone()
        .map(|builds| (super::transaction_phid(), builds));
    (wrong, builds)
}

/// The properties set before the update: `wrong.builds`.
pub(super) fn early_properties(wanted: &Wanted) -> Vec<(String, Value)> {
    if wanted.wrong_builds.is_some() {
        vec![("wrong.builds".to_owned(), json!(true))]
    } else {
        Vec::new()
    }
}
