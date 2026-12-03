//! The comment form of the revision page
//! (`PhabricatorApplicationTransactionCommentView` from
//! `DifferentialRevisionEditEngine::buildEditEngineCommentView()`): the
//! comment actions (`comment-actions`), the remarkup control and the
//! preview panel. The revision actions are the ones
//! `DifferentialRevisionActionTransaction::isActionAvailable()` offers the
//! viewer: the author's (plan changes, request review, close, abandon,
//! reclaim, "Foist Upon"), a reviewer's (accept, request changes, resign)
//! and everyone else's (accept, request changes, commandeer).

use phab_app_differential::storage::Revision;
use phab_core::{Phid, PhidType};
use phab_db::{DbError, rows};
use serde_json::{Map, Value, json};

use super::{Handles, ReviewerRow};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::phui::views::{Button, Icon, ObjectBox};
use crate::phui::{A, Attrs, Resources, div, javelin_tag, phutil_tag};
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

/// The viewer's draft of a comment (`PhabricatorVersionedDraft`) and the
/// form's version (`loadDraftVersion()`).
#[derive(Debug, Clone, Default)]
pub(super) struct Draft {
    /// The ID of the viewer's latest transaction on the revision.
    pub(super) version: Option<i64>,
    /// The draft's comment.
    pub(super) comment: String,
}

/// Loads the viewer's draft: one with remarkup metadata or actions goes to
/// PHP.
pub(super) async fn load_draft<S: WebState>(
    state: &S,
    revision: &Phid,
    viewer: &Phid,
) -> Result<Draft, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT id AS version FROM {} WHERE objectPHID = ? AND authorPHID = ? \
         ORDER BY id DESC LIMIT 1",
        database.table("differential", "differential_transaction")
    );
    let version = phab_db::sqlx::query(&sql)
        .bind(revision.as_str())
        .bind(viewer.as_str())
        .fetch_optional(database.pool())
        .await
        .map_err(DbError::from)?
        .map(|row| rows::int(&row, "version"))
        .transpose()?;
    let sql = format!(
        "SELECT properties FROM {} WHERE objectPHID = ? AND authorPHID = ? \
         ORDER BY version DESC LIMIT 1",
        database.table("draft", "draft_versioneddraft")
    );
    let properties = phab_db::sqlx::query(&sql)
        .bind(revision.as_str())
        .bind(viewer.as_str())
        .fetch_optional(database.pool())
        .await
        .map_err(DbError::from)?
        .map(|row| rows::json(&row, "properties"))
        .transpose()?;
    let mut comment = String::new();
    if let Some(properties) = properties {
        let empty = |key: &str| match properties.get(key) {
            None | Some(Value::Null) => true,
            Some(Value::Array(items)) => items.is_empty(),
            Some(Value::Object(items)) => items.is_empty(),
            Some(_) => false,
        };
        if !empty("metadata") || !empty("actions") {
            return Err(PageError::Fallback("drafts with actions or attachments"));
        }
        match properties.get("comment") {
            None | Some(Value::Null) => {}
            Some(Value::String(text)) => text.clone_into(&mut comment),
            Some(_) => return Err(PageError::Fallback("drafts Rust can't read")),
        }
    }
    Ok(Draft { version, comment })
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

/// The markup of a `PHUIXFormControl` tokenizer
/// (`AphrontTokenizerTemplateView` without tokens).
fn tokenizer_markup(resources: &mut Resources) -> String {
    resources.require("aphront-tokenizer-control-css");
    let input = javelin_tag(
        resources,
        "input",
        Attrs::new()
            .with("mustcapture", true)
            .with("class", "jx-tokenizer-input")
            .with("sigil", "tokenizer-input")
            .with("style", "width: 0px;")
            .with("disabled", "disabled")
            .with("type", "text"),
        None,
    );
    let clear = phutil_tag("div", &Attrs::new().with("style", "clear: both;"), Some(""));
    let container = javelin_tag(
        resources,
        "div",
        Attrs::new()
            .with("id", A::Null)
            .with("class", "jx-tokenizer-container")
            .with("sigil", "tokenizer-container"),
        Some(&format!("{input}{clear}")),
    );
    let mut button = Button {
        tag: "a",
        icon: Some(Icon::new("fa-search")),
        color: Some("grey"),
        ..Button::default()
    };
    button
        .view
        .classes
        .push("tokenizer-browse-button".to_owned());
    button.view.sigils.push("tokenizer-browse".to_owned());
    let browse = button.render(resources);
    javelin_tag(
        resources,
        "div",
        Attrs::new()
            .with("class", "jx-tokenizer-frame")
            .with("sigil", "tokenizer-frame"),
        Some(&format!("{container}{browse}")),
    )
}

/// A comment action of a tokenizer field.
fn tokenizer_action(
    resources: &mut Resources,
    key: &str,
    label: &str,
    datasource: &str,
    placeholder: &str,
    limit: Option<i64>,
    values: &[(String, Value)],
) -> Value {
    let markup = tokenizer_markup(resources);
    let initial: Vec<&String> = values.iter().map(|(key, _)| key).collect();
    let value: Map<String, Value> = values.iter().cloned().collect();
    json!({
        "key": key,
        "label": label,
        "type": "tokenizer",
        "spec": {
            "markup": markup,
            "config": {
                "src": format!("/typeahead/class/{datasource}/"),
                "browseURI": format!("/typeahead/browse/{datasource}/"),
                "placeholder": placeholder,
                "limit": limit,
            },
            "value": if value.is_empty() { json!([]) } else { Value::Object(value) },
        },
        "initialValue": initial,
        "groupKey": null,
        "conflictKey": null,
        "auralLabel": format!("Remove Action: {label}"),
        "buttonText": null,
    })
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

/// The remarkup control's buttons (`PhabricatorRemarkupControl`).
const ASSIST: [(&str, &str, &str); 14] = [
    ("fa-bold", "Bold", "nodevice"),
    ("fa-italic", "Italics", "nodevice"),
    ("fa-text-width", "Monospaced", "nodevice"),
    ("fa-link", "Link", "nodevice"),
    ("", "", "spacer"),
    ("fa-list-ul", "Bulleted List", "nodevice"),
    ("fa-list-ol", "Numbered List", "nodevice"),
    ("fa-code", "Code Block", "nodevice"),
    ("fa-quote-right", "Quote", "nodevice"),
    ("fa-table", "Table", "nodevice"),
    ("fa-cloud-upload", "Upload File", ""),
    ("fa-eye", "Preview", "right"),
    ("fa-book", "Help", "right"),
    ("fa-arrows-alt", "Fullscreen Mode", "right"),
];

/// `PhabricatorRemarkupControl::renderInput()`.
#[expect(
    clippy::too_many_lines,
    reason = "PHP renders the control in one method, whose order the IDs follow"
)]
fn remarkup_input(resources: &mut Resources, facts: &Facts<'_>) -> String {
    let metadata_id = resources.unique_id();
    let metadata_input = phutil_tag(
        "input",
        &Attrs::new()
            .with("type", "hidden")
            .with("id", &metadata_id)
            .with("name", "comment_metadata")
            .with("value", "{}"),
        None,
    );
    resources.require("phui-lightbox-css");
    resources.init_behavior_with(
        "aphront-drag-and-drop-textarea",
        json!({
            "target": facts.comment_id,
            "remarkupMetadataID": metadata_id,
            "remarkupMetadataValue": {},
            "activatedClass": "aphront-textarea-drag-and-drop",
            "uri": "/file/dropupload/",
            "chunkThreshold": facts.chunk_threshold,
        }),
    );
    let root_id = resources.unique_id();
    resources.init_behavior_with(
        "phabricator-remarkup-assist",
        json!({
            "pht": {
                "bold text": "bold text",
                "italic text": "italic text",
                "monospaced text": "monospaced text",
                "List Item": "List Item",
                "Quoted Text": "Quoted Text",
                "data": "data",
                "name": "name",
                "URL": "URL",
                "key-help": "Pin or unpin the comment form.",
            },
            "canPin": true,
            "disabled": null,
            "sendOnEnter": false,
            "rootID": root_id,
            "autocompleteMap": {
                "64": {
                    "datasourceURI": "/typeahead/class/PhabricatorPeopleDatasource/",
                    "headerIcon": "fa-user",
                    "headerText": "Find User:",
                    "hintText": "Type a username...",
                },
                "35": {
                    "datasourceURI": "/typeahead/class/PhabricatorProjectDatasource/?parameters=%7B%22autocomplete%22%3A1%7D",
                    "headerIcon": "fa-briefcase",
                    "headerText": "Find Project:",
                    "hintText": "Type a project name...",
                },
                "58": {
                    "datasourceURI": "/typeahead/class/PhabricatorEmojiDatasource/",
                    "headerIcon": "fa-smile-o",
                    "headerText": "Find Emoji:",
                    "hintText": "Type an emoji name...",
                    "ignore": ["3", ")", "(", "-", "/"],
                },
            },
        }),
    );
    resources.init_behavior("phabricator-tooltips");
    let mut buttons = String::new();
    let mut assist: Vec<(&str, &str, &str)> = ASSIST.to_vec();
    assist.push(("fa-thumb-tack", "Pin Form On Screen", "right"));
    for (action, tip, kind) in assist {
        let mut classes = Vec::new();
        if kind == "right" {
            classes.push("remarkup-assist-right");
        }
        if kind == "nodevice" || kind == "spacer" {
            classes.push("remarkup-assist-nodevice");
        }
        if kind == "spacer" {
            classes.push("remarkup-assist-separator");
            buttons.push_str(&phutil_tag(
                "span",
                &Attrs::new().with("class", classes.join(" ")),
                Some(""),
            ));
            continue;
        }
        classes.push("remarkup-assist-button");
        if action == "fa-cloud-upload" {
            classes.push("remarkup-assist-upload");
        }
        let (href, meta, mustcapture, target) = if action == "fa-book" {
            (
                "https://secure.phabricator.com/diviner/find/?name=Remarkup%20Reference&type=article&jump=1",
                json!({ "tip": tip }),
                A::Null,
                A::from("_blank"),
            )
        } else {
            (
                "#",
                json!({ "action": action, "tip": tip }),
                A::Flag(true),
                A::Null,
            )
        };
        let content = javelin_tag(
            resources,
            "span",
            Attrs::new().with("aural", true),
            Some(&escape(tip)),
        );
        let icon = phutil_tag(
            "div",
            &Attrs::new().with(
                "class",
                format!("remarkup-assist phui-icon-view phui-font-fa bluegrey {action}"),
            ),
            Some(&content),
        );
        buttons.push_str(&javelin_tag(
            resources,
            "a",
            Attrs::new()
                .with("class", classes.join(" "))
                .with("href", href)
                .with("sigil", "remarkup-assist has-tooltip")
                .with("meta", meta)
                .with("mustcapture", mustcapture)
                .with("target", target)
                .with("tabindex", "-1"),
            Some(&icon),
        ));
    }
    let bar = div("remarkup-assist-bar", &buttons);
    let textarea = phutil_tag(
        "textarea",
        &Attrs::new()
            .with("name", "comment")
            .with("class", "remarkup-assist-textarea")
            .with("id", facts.comment_id),
        // `AphrontFormTextAreaControl` starts the value with a newline,
        // which browsers drop.
        Some(&format!("\n{}", escape(&facts.draft.comment))),
    );
    javelin_tag(
        resources,
        "div",
        Attrs::new()
            .with("sigil", "remarkup-assist-control")
            .with("class", A::Null)
            .with("id", root_id),
        Some(&format!("{bar}{textarea}{metadata_input}")),
    )
}

/// `AphrontFormControl::render()` without a label.
fn control(kind: &str, classes: &[&str], input: &str) -> String {
    let mut all = vec![
        "aphront-form-control".to_owned(),
        "grouped".to_owned(),
        format!("aphront-form-control-{kind} aphront-form-control-nolabel"),
    ];
    all.extend(classes.iter().map(|class| (*class).to_owned()));
    phutil_tag(
        "div",
        &Attrs::new().with("class", all.join(" ")),
        Some(&div("aphront-form-input", input)),
    )
}

/// The comment box and its preview panel.
#[expect(
    clippy::too_many_lines,
    reason = "renderCommentPanel(), then the box, as PHP renders them"
)]
pub(super) fn render(resources: &mut Resources, facts: &Facts<'_>) -> Result<String, PageError> {
    let revision = facts.revision;
    let id = revision.id;
    let form_id = resources.unique_id();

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

    // `newCommentActionOptions()`: the groups, then the other actions.
    let mut options = phutil_tag(
        "option",
        &Attrs::new().with("value", "+"),
        Some("Add Action..."),
    );
    for (group, label) in [
        ("review", "Review Actions"),
        ("revision", "Revision Actions"),
    ] {
        let items: String = actions
            .iter()
            .filter(|(_, action)| action["groupKey"] == group)
            .map(|(key, action)| {
                phutil_tag(
                    "option",
                    &Attrs::new().with("value", key.as_str()),
                    Some(&escape(action["label"].as_str().unwrap_or_default())),
                )
            })
            .collect();
        if !items.is_empty() {
            options.push_str(&phutil_tag(
                "optgroup",
                &Attrs::new().with("label", label),
                Some(&items),
            ));
        }
    }
    for (key, action) in &actions {
        if action["groupKey"].is_null() {
            options.push_str(&phutil_tag(
                "option",
                &Attrs::new().with("value", key.as_str()),
                Some(&escape(action["label"].as_str().unwrap_or_default())),
            ));
        }
    }
    let action_id = resources.unique_id();
    let input_id = resources.unique_id();
    let place_id = resources.unique_id();
    // `AphrontFormView`'s hidden inputs (`draft.version`, when the viewer
    // acted on the revision), then the actions' input.
    let mut hidden = facts
        .draft
        .version
        .map(|version| {
            phutil_tag(
                "input",
                &Attrs::new()
                    .with("type", "hidden")
                    .with("name", "draft.version")
                    .with("value", version.to_string()),
                None,
            )
        })
        .unwrap_or_default();
    hidden.push_str(&phutil_tag(
        "input",
        &Attrs::new()
            .with("type", "hidden")
            .with("name", "editengine.actions")
            .with("id", &input_id),
        None,
    ));
    let invisi_bar = phutil_tag(
        "div",
        &Attrs::new()
            .with("id", &place_id)
            .with("class", "phui-comment-control-stack"),
        None,
    );
    let panel_id = resources.unique_id();
    let timeline_id = resources.unique_id();
    let action_uri = format!("/differential/revision/edit/{id}/comment/");
    let action_map: Map<String, Value> = actions.into_iter().collect();
    resources.init_behavior_with(
        "comment-actions",
        json!({
            "actionID": action_id,
            "inputID": input_id,
            "formID": form_id,
            "placeID": place_id,
            "panelID": panel_id,
            "timelineID": timeline_id,
            "actions": action_map,
            "showPreview": true,
            "actionURI": action_uri,
            "drafts": [],
            "defaultButtonText": "Submit",
            "viewData": facts.view_data,
        }),
    );

    // `renderPreviewPanel()`: an empty timeline, rendered now.
    let preview = phutil_tag(
        "div",
        &Attrs::new()
            .with("id", &panel_id)
            .with("style", "display: none")
            .with("class", "phui-comment-preview-view"),
        Some(&phutil_tag(
            "div",
            &Attrs::new()
                .with("class", "phui-timeline-view")
                .with("id", &timeline_id),
            Some(&format!(
                "{}{}",
                phutil_tag(
                    "h3",
                    &Attrs::new().with("class", "aural-only"),
                    Some("Event Timeline")
                ),
                div("phui-timeline-event-view phui-timeline-spacer", "")
            )),
        )),
    );
    resources.require("phui-timeline-view-css");
    resources.require("phui-comment-form-css");
    let image = javelin_tag(
        resources,
        "div",
        Attrs::new()
            .with(
                "style",
                format!("background-image: url({})", facts.viewer_image),
            )
            .with("class", "phui-comment-image")
            .with("aural", false),
        None,
    );
    let wedge = div("phui-timeline-wedge", "");
    let anchor = crate::phui::layout::anchor(resources, "reply", false);

    // The box renders the form: its controls, then the form's tag.
    let mut comment_box = ObjectBox::new();
    comment_box.flush = true;
    comment_box
        .classes
        .push("phui-comment-form-view".to_owned());
    comment_box.view.sigils.push("phui-comment-form".to_owned());
    let csrf = facts.csrf.to_owned();
    let revision_phid = revision.phid.as_str().to_owned();
    comment_box.children = Box::new(move |resources: &mut Resources| {
        resources.require("phui-form-view-css");
        let select = javelin_tag(
            resources,
            "select",
            Attrs::new()
                .with("name", A::Null)
                .with("disabled", A::Null)
                .with("id", &action_id),
            Some(&options),
        );
        let action_bar = div(
            "phui-comment-action-bar grouped",
            &control(
                "select",
                &[
                    "phui-comment-fullwidth-control",
                    "phui-comment-action-control",
                ],
                &select,
            ),
        );
        let remarkup = control(
            "textarea",
            &[
                "phui-comment-fullwidth-control",
                "phui-comment-textarea-control",
            ],
            &remarkup_input(resources, facts),
        );
        // The submit control's ID, which it doesn't show.
        resources.unique_id();
        let submit = control(
            "submit",
            &[
                "phui-comment-fullwidth-control",
                "phui-comment-submit-control",
            ],
            &javelin_tag(
                resources,
                "button",
                Attrs::new()
                    .with("type", "submit")
                    .with("name", "__submit__")
                    .with("sigil", "submit-transactions"),
                Some("Submit"),
            ),
        );
        let layout = div(
            "phui-form-view",
            &format!("{hidden}{action_bar}{invisi_bar}{remarkup}{submit}"),
        );
        let form = crate::phui::page::form(
            resources,
            &csrf,
            Attrs::new()
                .with("class", "phui-comment-has-actions")
                .with("action", action_uri.as_str())
                .with("method", "POST")
                .with("sigil", "transaction-append workflow")
                .with("meta", json!({ "objectPHID": revision_phid }))
                .with("id", form_id.as_str()),
            &layout,
        );
        format!(
            "{anchor}{}{image}{wedge}{form}",
            phutil_tag(
                "h3",
                &Attrs::new().with("class", "aural-only"),
                Some("Add Comment")
            )
        )
    });
    let html = comment_box.render(resources);
    Ok(format!("{html}{preview}"))
}
