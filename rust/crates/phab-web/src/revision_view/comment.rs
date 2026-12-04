//! The comment form of the revision page
//! (`PhabricatorApplicationTransactionCommentView` from
//! `DifferentialRevisionEditEngine::buildEditEngineCommentView()`): the
//! comment actions (`comment-actions`), the remarkup control and the
//! preview panel ([`crate::phui::comment`]). The revision actions are the
//! ones
//! `DifferentialRevisionActionTransaction::isActionAvailable()` offers
//! the viewer: the author's (plan changes, request review, close, abandon,
//! reclaim, "Foist Upon"), a reviewer's (accept, request changes, resign)
//! and everyone else's (accept, request changes, commandeer).

use phab_app_differential::storage::Revision;
use phab_core::{Phid, PhidType};
use serde_json::{Value, json};

use super::{Handles, ReviewerRow};
use crate::error::PageError;
use crate::phui::Resources;
pub(super) use crate::phui::comment::Draft;
use crate::phui::comment::{self as comment_view, CommentActions, CommentForm, tokenizer_action};
use crate::state::WebState;

/// What the form needs.
pub(super) struct Facts<'a> {
    pub(super) revision: &'a Revision,
    pub(super) reviewers: &'a [ReviewerRow],
    /// The viewer, and the reviewers they have authority over
    /// (`needReviewerAuthority()`).
    pub(super) viewer: &'a Phid,
    pub(super) authority: &'a [Phid],
    /// `CAN_EDIT`: without it, only the review actions are offered.
    pub(super) can_edit: bool,
    /// The diff shown, the revision's active diff.
    pub(super) active_diff: &'a Phid,
    pub(super) settings: Settings,
    pub(super) draft: &'a Draft,
    /// The revision's projects and subscribers, as the edges list them
    /// (newest first).
    pub(super) projects: &'a [Phid],
    pub(super) subscribers: &'a [Phid],
    pub(super) handles: &'a Handles,
    pub(super) comment_id: &'a str,
    pub(super) csrf: &'a str,
    pub(super) viewer_image: &'a str,
    pub(super) view_data: &'a Value,
    pub(super) chunk_threshold: Option<i64>,
}

/// Loads the viewer's draft of a comment on the revision.
pub(super) async fn load_draft<S: WebState>(
    state: &S,
    revision: &Phid,
    viewer: &Phid,
) -> Result<Draft, PageError> {
    comment_view::load_draft(
        state,
        ("differential", "differential_transaction"),
        revision,
        viewer,
    )
    .await
}

/// The configuration the revision actions read.
#[derive(Debug, Clone, Copy, Default)]
#[expect(clippy::struct_excessive_bools, reason = "PHP's configuration flags")]
pub(super) struct Settings {
    /// `differential.allow-self-accept`.
    pub(super) allow_self_accept: bool,
    /// `differential.always-allow-abandon`.
    pub(super) always_allow_abandon: bool,
    /// `differential.always-allow-close`.
    pub(super) always_allow_close: bool,
    /// `differential.allow-reopen`.
    pub(super) allow_reopen: bool,
    /// `differential.sticky-accept`.
    pub(super) sticky_accept: bool,
}

impl Settings {
    pub(super) fn load(config: &phab_core::config::Config) -> Self {
        let flag = |key: &str| config.value(key).is_some_and(phab_core::php::is_truthy);
        Self {
            allow_self_accept: flag("differential.allow-self-accept"),
            always_allow_abandon: flag("differential.always-allow-abandon"),
            always_allow_close: flag("differential.always-allow-close"),
            allow_reopen: flag("differential.allow-reopen"),
            sticky_accept: config
                .value("differential.sticky-accept")
                .is_none_or(phab_core::php::is_truthy),
        }
    }
}

/// `DifferentialReviewer::isCurrentAction()`.
fn is_current_action(reviewer: &ReviewerRow, diff: &Phid) -> bool {
    reviewer
        .last_action_diff
        .as_deref()
        .is_none_or(|action| action == diff.as_str())
}

/// `DifferentialReviewer::isAccepted()` and `isRejected()`.
fn has_status(reviewer: &ReviewerRow, status: &str, diff: &Phid, sticky_accept: bool) -> bool {
    reviewer.status == status
        && reviewer.voided.is_none()
        && (is_current_action(reviewer, diff) || (status == "accepted" && sticky_accept))
}

/// `isViewerReviewerStatusFully()`: the viewer is a reviewer, and every
/// reviewer they have authority over is in `status` on the active diff.
fn is_viewer_fully(facts: &Facts<'_>, status: &str) -> bool {
    if !facts
        .reviewers
        .iter()
        .any(|reviewer| reviewer.phid == *facts.viewer)
    {
        return false;
    }
    let diff = facts.active_diff;
    facts
        .reviewers
        .iter()
        .filter(|reviewer| facts.authority.contains(&reviewer.phid))
        .all(|reviewer| {
            has_status(reviewer, status, diff, facts.settings.sticky_accept)
                && reviewer.last_action_diff.as_deref() == Some(diff.as_str())
        })
}

/// A revision action: key, label, group and description.
type RevisionAction = (&'static str, &'static str, &'static str, &'static str);

/// The revision actions the viewer may take, in the edit engine's order
/// (`getRevisionActionOrderVector()`, then the class names), for a
/// revision which isn't a draft and broadcasts.
fn revision_actions(facts: &Facts<'_>) -> Vec<RevisionAction> {
    let revision = facts.revision;
    let status = revision.status.as_str();
    let closed = revision.is_closed();
    let author = revision.author_phid.as_ref() == Some(facts.viewer);
    let settings = facts.settings;
    let viewer_status = facts
        .reviewers
        .iter()
        .find(|reviewer| reviewer.phid == *facts.viewer)
        .map(|reviewer| reviewer.status.as_str());
    let mut actions = Vec::new();
    if author && status != "changes-planned" && !closed {
        actions.push((
            "plan-changes",
            "Plan Changes",
            "revision",
            "This revision will be removed from review queues until it is revised.",
        ));
    }
    // Others may request review of drafts only.
    if author && status != "needs-review" && !closed {
        actions.push((
            "request-review",
            "Request Review",
            "revision",
            "This revision will be returned to reviewers for feedback.",
        ));
    }
    if !closed && status == "accepted" && (settings.always_allow_close || author) {
        actions.push((
            "close",
            "Close Revision",
            "revision",
            "This revision will be closed.",
        ));
    }
    if status == "published" && settings.allow_reopen {
        actions.push((
            "reopen",
            "Reopen Revision",
            "revision",
            "This revision will be reopened for review.",
        ));
    }
    if !closed && (settings.always_allow_abandon || author) {
        actions.push((
            "abandon",
            "Abandon Revision",
            "revision",
            "This revision will be abandoned and closed.",
        ));
    }
    if !closed && (settings.allow_self_accept || !author) && !is_viewer_fully(facts, "accepted") {
        actions.push((
            "accept",
            "Accept Revision",
            "review",
            "These changes will be approved.",
        ));
    }
    if status == "abandoned" && author {
        actions.push((
            "reclaim",
            "Reclaim Revision",
            "revision",
            "This revision will be reclaimed and reopened.",
        ));
    }
    if !closed && !author && !is_viewer_fully(facts, "rejected") {
        actions.push((
            "reject",
            "Request Changes",
            "review",
            "This revision will be returned to the author for updates.",
        ));
    }
    if (!closed || status == "abandoned") && !author {
        actions.push((
            "commandeer",
            "Commandeer Revision",
            "revision",
            "You will take control of this revision and become its author.",
        ));
    }
    if !closed && viewer_status != Some("resigned") && !facts.authority.is_empty() {
        actions.push((
            "resign",
            "Resign as Reviewer",
            "review",
            "You will resign as a reviewer for this change.",
        ));
    }
    actions
}

/// `DifferentialRevisionAcceptTransaction::getActionOptions()`: whether
/// "Accept" offers checkboxes (the viewer may accept for a reviewer other
/// than themselves, or for several).
fn accept_has_options(facts: &Facts<'_>) -> bool {
    let mut options: Vec<&Phid> = Vec::new();
    if !facts
        .reviewers
        .iter()
        .any(|reviewer| reviewer.phid == *facts.viewer)
    {
        options.push(facts.viewer);
    }
    let (users, others): (Vec<&ReviewerRow>, Vec<&ReviewerRow>) = facts
        .reviewers
        .iter()
        .partition(|reviewer| reviewer.phid.phid_type() == PhidType::USER);
    for reviewer in users.into_iter().chain(others) {
        if facts.authority.contains(&reviewer.phid)
            && !has_status(
                reviewer,
                "accepted",
                facts.active_diff,
                facts.settings.sticky_accept,
            )
        {
            options.push(&reviewer.phid);
        }
    }
    options.len() > 1 || options.first().is_some_and(|first| *first != facts.viewer)
}

/// `PhabricatorTypeaheadTokenView::getWireFormat()` of an object's token
/// (`newFromHandle()`).
fn token(handles: &Handles, phid: &Phid) -> Result<Value, PageError> {
    let unsupported = || PageError::Fallback("tokens Rust can't render");
    let (name, icon, color) = match phid.phid_type() {
        PhidType::USER => {
            let user = handles.users.get(phid).ok_or_else(unsupported)?;
            let name = if user.real_name.is_empty() {
                user.user_name.clone()
            } else {
                format!("{} ({})", user.user_name, user.real_name)
            };
            (name, "fa-user".to_owned(), "blue".to_owned())
        }
        PhidType::PROJECT => {
            let handle = handles.link(phid)?;
            let (icon, color) = handles.projects.get(phid).ok_or_else(unsupported)?;
            (handle.name.clone(), icon.clone(), color.clone())
        }
        _ => return Err(unsupported()),
    };
    Ok(json!([
        null,
        null,
        phid.as_str(),
        null,
        name,
        null,
        null,
        null,
        icon,
        null,
        null,
        color,
        "object"
    ]))
}

/// A comment action of a review or revision action.
fn static_action(key: &str, label: &str, group: &str, value: &Value, description: &str) -> Value {
    json!({
        "key": key,
        "label": label,
        "type": "static",
        "spec": { "value": value, "description": description },
        "initialValue": null,
        "groupKey": group,
        "conflictKey": "revision.action",
        "auralLabel": format!("Remove Action: {label}"),
        "buttonText": null,
    })
}

/// The comment box and its preview panel.
#[expect(
    clippy::too_many_lines,
    reason = "the comment actions in the order of the edit engine's fields"
)]
pub(super) fn render(resources: &mut Resources, facts: &Facts<'_>) -> Result<String, PageError> {
    let revision = facts.revision;
    let id = revision.id;

    // The comment actions, in the order of the edit engine's fields.
    let mut actions: Vec<(String, Value)> = Vec::new();
    let mut reviewer_values = Vec::new();
    for reviewer in facts.reviewers {
        if reviewer.status == "blocking" {
            // `DifferentialBlockingReviewerDatasource::renderFunctionTokens()`.
            let base = token(facts.handles, &reviewer.phid)?;
            let name = base[4].as_str().unwrap_or_default().to_owned();
            let key = format!("blocking({})", reviewer.phid);
            reviewer_values.push((
                key.clone(),
                json!([
                    null,
                    null,
                    key,
                    null,
                    format!("Blocking: {name}"),
                    null,
                    null,
                    null,
                    "fa-asterisk",
                    null,
                    null,
                    "red",
                    "function"
                ]),
            ));
        } else {
            reviewer_values.push((
                reviewer.phid.as_str().to_owned(),
                token(facts.handles, &reviewer.phid)?,
            ));
        }
    }
    // Without `CAN_EDIT`, only the review actions are offered
    // (`getCanApplyWithoutEditCapability()`). "Foist Upon", the author
    // field's comment action, is the author's.
    let can_edit = facts.can_edit;
    if let Some(author) = revision
        .author_phid
        .as_ref()
        .filter(|author| can_edit && *author == facts.viewer)
    {
        actions.push((
            "author".to_owned(),
            tokenizer_action(
                resources,
                "author",
                "Foist Upon",
                "PhabricatorPeopleDatasource",
                "Type a username...",
                Some(1),
                &[(author.as_str().to_owned(), token(facts.handles, author)?)],
            ),
        ));
    }
    if can_edit {
        actions.push((
            "reviewers".to_owned(),
            tokenizer_action(
                resources,
                "reviewers",
                "Change Reviewers",
                "DifferentialReviewerDatasource",
                "Type a user, project, or package name...",
                None,
                &reviewer_values,
            ),
        ));
    }
    for (key, label, group, description) in revision_actions(facts) {
        if !can_edit && group != "review" {
            continue;
        }
        if key == "accept" && accept_has_options(facts) {
            return Err(PageError::Fallback("accepting for other reviewers"));
        }
        // Only "Accept" keeps its value: `newEditField()` gives the others
        // their empty options (`head_key()` of none isn't the viewer).
        let value = if key == "accept" {
            json!(true)
        } else {
            json!([])
        };
        actions.push((
            key.to_owned(),
            static_action(key, label, group, &value, description),
        ));
    }
    if can_edit {
        let mut project_values = Vec::new();
        for project in facts.projects.iter().rev() {
            project_values.push((project.as_str().to_owned(), token(facts.handles, project)?));
        }
        actions.push((
            "projectPHIDs".to_owned(),
            tokenizer_action(
                resources,
                "projectPHIDs",
                "Change Project Tags",
                "PhabricatorProjectDatasource",
                "Type a project name...",
                None,
                &project_values,
            ),
        ));
        let mut subscriber_values = Vec::new();
        for subscriber in facts.subscribers {
            subscriber_values.push((
                subscriber.as_str().to_owned(),
                token(facts.handles, subscriber)?,
            ));
        }
        actions.push((
            "subscriberPHIDs".to_owned(),
            tokenizer_action(
                resources,
                "subscriberPHIDs",
                "Change Subscribers",
                "PhabricatorMetaMTAMailableDatasource",
                "Type a user, project, package, or mailing list name...",
                None,
                &subscriber_values,
            ),
        ));
    }

    Ok(comment_view::render(
        resources,
        &CommentForm {
            object_phid: &revision.phid,
            action_uri: format!("/differential/revision/edit/{id}/comment/"),
            comment_id: facts.comment_id,
            csrf: facts.csrf,
            viewer_image: facts.viewer_image,
            draft: facts.draft,
            chunk_threshold: facts.chunk_threshold,
            submit: "Submit",
            actions: Some(CommentActions {
                actions,
                groups: &[
                    ("review", "Review Actions"),
                    ("revision", "Revision Actions"),
                ],
                view_data: facts.view_data,
            }),
        },
    ))
}
