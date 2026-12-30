//! The curtain's "Subscribe", "Unsubscribe" and "Mute Notifications"
//! actions (`PhabricatorSubscriptionsEditController`,
//! `PhabricatorSubscriptionsMuteController`) on files, Herald rules, Git
//! commits and build plans: the viewer's `core:subscribers` or `core:edge`
//! transaction through the object's own editor ([`phab_app_files::editor`],
//! [`phab_app_herald::editor`], `PhabricatorAuditEditor` as
//! [`phab_app_diffusion::commit_edit`] ports it,
//! [`phab_app_harbormaster::plan_edit::follow_plan()`]) with a web content
//! source, as revisions do through theirs ([`crate::web_edit::subscription`],
//! [`crate::mute`]). A commit's author is subscribed automatically
//! (`isAutomaticallySubscribed()`); commits of Mercurial and Subversion
//! repositories are left to PHP.
//!
//! The object is the one `PhabricatorObjectQuery` loads for the viewer.
//! Muting a file posts what PHP's file editor refuses: its post gets PHP's
//! exception, before anything is written. Left to PHP (`421`, before writing):
//! objects the viewer can't see or
//! whose application they can't use (PHP's policy exception or its "Bad
//! Object" dialog), deleted files, object rules, mutes without effect and
//! what the editors leave to PHP. Subscriptions without effect (subscribing
//! again, unsubscribing from an object the viewer doesn't follow) are
//! Rust's: the editors save the object and queue a publish task without a
//! transaction, as PHP's continue on no effect. Objects which don't
//! exist get PHP's answer: the 400 of the mute dialog, the "Bad Object"
//! dialog of the subscribe action (left to PHP).

use phab_app_diffusion::commit_edit;
use phab_app_files::editor::{self as file_editor, Change as FileChange};
use phab_app_harbormaster::plan_edit::{self, Follow};
use phab_app_herald::editor::{Change as RuleChange, Target};
use phab_app_herald::web::{RuleFilter, RuleRow};
use phab_core::{Phid, PhidType};

use crate::error::PageError;
use crate::harbormaster::{self, Scope};
use crate::state::WebState;
use crate::viewer::WebUser;

/// The PHID type of build plans.
const BUILD_PLAN: PhidType = PhidType::new(*b"HMCP");

/// The PHID types whose subscriptions this module writes.
pub(crate) fn is_handled(phid: &Phid) -> bool {
    matches!(
        phid.phid_type(),
        PhidType::FILE | PhidType::HERALD_RULE | PhidType::COMMIT | BUILD_PLAN
    )
}

/// Which object [`Followed`] is, for its editor.
#[derive(Debug, Clone, Copy)]
enum Kind {
    File,
    Rule(i64),
    Commit(i64),
    Plan(i64),
}

/// A file or a Herald rule the viewer sees.
pub(crate) struct Followed {
    phid: Phid,
    kind: Kind,
    /// The handle's URI.
    pub(crate) uri: String,
    /// `isAutomaticallySubscribed()` for the viewer: a file's author, the
    /// author of a personal rule.
    pub(crate) automatic: bool,
}

/// What the edit does.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Edit {
    /// Subscribes (`true`) or unsubscribes the viewer.
    Subscribe(bool),
    /// Mutes (`true`) or unmutes the object for the viewer.
    Mute(bool),
}

/// The object `phid` of a type [`is_handled()`] accepts, as the viewer
/// loads it; `None` when no such object exists.
pub(crate) async fn load<S: WebState>(
    state: &S,
    viewer: &WebUser,
    phid: &Phid,
) -> Result<Option<Followed>, PageError> {
    let database = state.database();
    match phid.phid_type() {
        PhidType::FILE => {
            let candidates =
                phab_app_files::load_by_phids(database, std::slice::from_ref(phid)).await?;
            if candidates.is_empty() {
                return Ok(None);
            }
            let details = phab_app_files::details(database, std::slice::from_ref(phid)).await?;
            if details.get(phid).is_none_or(|details| details.is_deleted) {
                return Err(PageError::Fallback("subscriptions to deleted files"));
            }
            if !harbormaster::can_use(state, viewer, "PhabricatorFilesApplication").await? {
                return Err(PageError::Fallback(
                    "subscriptions to objects of applications the viewer can't use",
                ));
            }
            let file = crate::files::visible_with_logs(state, viewer, candidates)
                .await?
                .ok_or(PageError::Fallback(
                    "subscriptions to objects the viewer can't see",
                ))?;
            Ok(Some(Followed {
                uri: format!("/{}", file.monogram()),
                automatic: file.author_phid.as_ref() == Some(&viewer.user.phid),
                phid: file.phid,
                kind: Kind::File,
            }))
        }
        PhidType::HERALD_RULE => {
            let rules = phab_app_herald::web::load_rules(
                database,
                &RuleFilter {
                    phids: Some(std::slice::from_ref(phid)),
                    ..RuleFilter::default()
                },
            )
            .await?;
            let Some(rule) = rules.first() else {
                return Ok(None);
            };
            if rule.is_object_rule() {
                return Err(PageError::Fallback("object Herald rules"));
            }
            if !harbormaster::can_use(state, viewer, "PhabricatorHeraldApplication").await? {
                return Err(PageError::Fallback(
                    "subscriptions to objects of applications the viewer can't use",
                ));
            }
            let scope = Scope::new(state, viewer);
            let rule: RuleRow = crate::herald::rule::visible_rules(state, &scope, rules)
                .await?
                .pop()
                .ok_or(PageError::Fallback(
                    "subscriptions to objects the viewer can't see",
                ))?;
            Ok(Some(Followed {
                uri: format!("/H{}", rule.id),
                automatic: rule.rule_type == "personal" && rule.author_phid == viewer.user.phid,
                phid: rule.phid,
                kind: Kind::Rule(rule.id),
            }))
        }
        PhidType::COMMIT => load_commit(state, viewer, phid).await,
        BUILD_PLAN => load_plan(state, viewer, phid).await,
        _ => Err(PageError::Fallback("subscriptions to other objects")),
    }
}

/// The Git commit `phid` the viewer sees, with its ID and `authorPHID`.
async fn load_commit<S: WebState>(
    state: &S,
    viewer: &WebUser,
    phid: &Phid,
) -> Result<Option<Followed>, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT id, authorPHID FROM {} WHERE phid = ?",
        database.table("repository", "repository_commit")
    );
    let Some(row) = phab_db::sqlx::query(&sql)
        .bind(phid.as_str())
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?
    else {
        return Ok(None);
    };
    let id = phab_db::rows::int(&row, "id")?;
    let author = phab_db::rows::opt_text(&row, "authorPHID")?;
    if !harbormaster::can_use(state, viewer, "PhabricatorDiffusionApplication").await? {
        return Err(PageError::Fallback(
            "subscriptions to objects of applications the viewer can't use",
        ));
    }
    let commit = phab_app_differential::commit::load_visible_by_phids(
        database,
        state.config(),
        &viewer.user.viewer(),
        std::slice::from_ref(phid),
        state.now(),
    )
    .await
    .map_err(crate::project_edit::internal)?
    .remove(phid)
    .ok_or(PageError::Fallback(
        "subscriptions to objects the viewer can't see",
    ))?;
    if commit.repository.vcs != "git" {
        return Err(PageError::Fallback("commits of other repositories"));
    }
    Ok(Some(Followed {
        uri: commit.uri(),
        automatic: author.as_deref() == Some(viewer.user.phid.as_str()),
        phid: commit.phid,
        kind: Kind::Commit(id),
    }))
}

/// The build plan `phid` the viewer sees.
async fn load_plan<S: WebState>(
    state: &S,
    viewer: &WebUser,
    phid: &Phid,
) -> Result<Option<Followed>, PageError> {
    use phab_app_harbormaster::web::Lookup;

    if !harbormaster::can_use(state, viewer, "PhabricatorHarbormasterApplication").await? {
        return Err(PageError::Fallback(
            "subscriptions to objects of applications the viewer can't use",
        ));
    }
    let scope = Scope::new(state, viewer);
    match phab_app_harbormaster::web::plan_by_phid(&scope.request(), phid)
        .await
        .map_err(harbormaster::method_error)?
    {
        Lookup::Missing => Ok(None),
        Lookup::Denied => Err(PageError::Fallback(
            "subscriptions to objects the viewer can't see",
        )),
        Lookup::Visible(plan) => Ok(Some(Followed {
            uri: format!("/harbormaster/plan/{}/", plan.id),
            // `isAutomaticallySubscribed()` is false for plans.
            automatic: false,
            phid: plan.phid,
            kind: Kind::Plan(plan.id),
        })),
    }
}

/// Whether the viewer muted the object (`PhabricatorMutedByEdgeType`).
pub(crate) async fn is_muted<S: WebState>(
    state: &S,
    followed: &Followed,
    viewer: &WebUser,
) -> Result<bool, PageError> {
    let found = phab_db::edges::load_edges(
        state.database(),
        std::slice::from_ref(&followed.phid),
        &[phab_db::edges::MUTED_BY],
        Some(std::slice::from_ref(&viewer.user.phid)),
    )
    .await?;
    Ok(!found.is_empty())
}

/// The exception `PhabricatorFileEditor` raises for the `core:edge`
/// transaction of the mute dialog's post
/// (`PhabricatorApplicationTransactionStructureException`, from
/// `validateEditParameters()`, in the transaction it then kills: nothing
/// is written), as the mute controller lets it through.
fn file_mute_exception() -> PageError {
    crate::error_pages::Unhandled::raised(
        "PhabricatorApplicationTransactionStructureException",
        "Attempting to apply a transaction (of class \"PhabricatorFileTransaction\", with \
         type \"core:edge\") which has not been constructed correctly: Transaction has type \
         \"core:edge\", but that transaction type is not supported by this editor \
         (PhabricatorFileEditor).",
        crate::subscriptions::controller(),
    )
}

/// Writes `edit` of `followed` as the viewer, through the object's editor.
pub(crate) async fn apply<S: WebState>(
    state: &S,
    viewer: &WebUser,
    followed: &Followed,
    edit: Edit,
) -> Result<(), PageError> {
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    match followed.kind {
        Kind::File => {}
        Kind::Rule(id) => {
            let change = match edit {
                Edit::Subscribe(subscribe) => RuleChange::Subscribe(subscribe),
                Edit::Mute(mute) => RuleChange::Mute(mute),
            };
            crate::herald::edit::apply(state, viewer, Target::Rule(id), change).await?;
            return Ok(());
        }
        Kind::Commit(id) => {
            let transaction = match edit {
                Edit::Subscribe(true) => {
                    serde_json::json!({"type": "subscribers.add", "value": [viewer.user.phid]})
                }
                Edit::Subscribe(false) => {
                    serde_json::json!({"type": "subscribers.remove", "value": [viewer.user.phid]})
                }
                Edit::Mute(mute) => {
                    serde_json::json!({"type": commit_edit::MUTE_TYPE, "value": mute})
                }
            };
            let context = crate::web_edit::context(state);
            let mut params = serde_json::Map::new();
            params.insert("objectIdentifier".to_owned(), serde_json::json!(id));
            params.insert(
                "transactions".to_owned(),
                serde_json::json!([transaction]),
            );
            let request = crate::web_edit::request(state, &context, viewer, params);
            commit_edit::apply(&request, phab_db::editor::WEB_SOURCE)
                .await
                .map_err(crate::project_edit::method_error)?;
            return Ok(());
        }
        Kind::Plan(id) => {
            let follow = match edit {
                Edit::Subscribe(subscribe) => Follow::Subscribe(subscribe),
                Edit::Mute(mute) => Follow::Mute(mute),
            };
            let context = crate::web_edit::context(state);
            let request = crate::web_edit::request(state, &context, viewer, serde_json::Map::new());
            plan_edit::follow_plan(&request, id, follow)
                .await
                .map_err(crate::project_edit::method_error)?;
            return Ok(());
        }
    }
    let change = match edit {
        Edit::Subscribe(subscribe) => FileChange::Subscribe(subscribe),
        // `PhabricatorFileEditor` has no `core:edge`: PHP throws in
        // `validateEditParameters()`, before anything is written.
        Edit::Mute(_) => return Err(file_mute_exception()),
    };
    let database = state.database();
    let plan = file_editor::plan(
        database,
        &followed.phid,
        viewer.user.phid.as_str(),
        &[change],
    )
    .await
    .map_err(crate::files::edit_error)?;
    file_editor::write(database, &plan, state.now())
        .await
        .map_err(crate::files::edit_error)
}
