//! The curtain's "Subscribe", "Unsubscribe" and "Mute Notifications"
//! actions (`PhabricatorSubscriptionsEditController`,
//! `PhabricatorSubscriptionsMuteController`) on files and Herald rules: the
//! viewer's `core:subscribers` or `core:edge` transaction through the
//! object's own editor ([`phab_app_files::editor`],
//! [`phab_app_herald::editor`]) with a web content source, as revisions do
//! through theirs ([`crate::web_edit::subscription`], [`crate::mute`]).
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

use phab_app_files::editor::{self as file_editor, Change as FileChange};
use phab_app_herald::editor::{Change as RuleChange, Target};
use phab_app_herald::web::{RuleFilter, RuleRow};
use phab_core::{Phid, PhidType};

use crate::error::PageError;
use crate::harbormaster::{self, Scope};
use crate::state::WebState;
use crate::viewer::WebUser;

/// The PHID types whose subscriptions this module writes.
pub(crate) fn is_handled(phid: &Phid) -> bool {
    matches!(phid.phid_type(), PhidType::FILE | PhidType::HERALD_RULE)
}

/// A file or a Herald rule the viewer sees.
pub(crate) struct Followed {
    phid: Phid,
    /// A rule's ID.
    rule: Option<i64>,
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
                rule: None,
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
                rule: Some(rule.id),
            }))
        }
        _ => Err(PageError::Fallback("subscriptions to other objects")),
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
    if let Some(id) = followed.rule {
        let change = match edit {
            Edit::Subscribe(subscribe) => RuleChange::Subscribe(subscribe),
            Edit::Mute(mute) => RuleChange::Mute(mute),
        };
        crate::herald::edit::apply(state, viewer, Target::Rule(id), change).await?;
        return Ok(());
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
