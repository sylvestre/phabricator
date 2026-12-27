//! `PhabricatorApplicationTransactionCommentView`, the comment form of an
//! object's page, as `PhabricatorEditEngine::buildEditEngineCommentView()`
//! builds it for a logged-in viewer who can interact with the object: the
//! remarkup control with its assist bar and the viewer's draft, the submit
//! button, the preview panel, and, when the edit engine offers comment
//! actions, the "Add Action..." menu (`comment-actions`); without them the
//! form is `phabricator-transaction-comment-form`'s.
//!
//! The callers load the draft ([`load_draft()`]) and build the actions
//! their edit engine offers ([`tokenizer_action()`] for tokenizer fields);
//! the revision page's are in `crate::revision_view::comment`.

use phab_core::Phid;
use phab_db::{DbError, rows};
use serde_json::{Map, Value, json};

use super::views::{Button, Icon, ObjectBox};
use super::{A, Attrs, Resources, div, javelin_tag, phutil_tag};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::state::WebState;

/// The viewer's draft of a comment (`PhabricatorVersionedDraft`) and the
/// form's version (`loadDraftVersion()`).
#[derive(Debug, Clone, Default)]
pub(crate) struct Draft {
    /// The ID of the viewer's latest transaction on the object.
    pub(crate) version: Option<i64>,
    /// The draft's comment.
    pub(crate) comment: String,
}

/// Loads the viewer's draft of a comment on `object`, whose transactions
/// are in `transactions` (database and table): one with remarkup metadata
/// or actions goes to PHP.
pub(crate) async fn load_draft<S: WebState>(
    state: &S,
    transactions: (&str, &str),
    object: &Phid,
    viewer: &Phid,
) -> Result<Draft, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT id AS version FROM {} WHERE objectPHID = ? AND authorPHID = ? \
         ORDER BY id DESC LIMIT 1",
        database.table(transactions.0, transactions.1)
    );
    let version = phab_db::sqlx::query(&sql)
        .bind(object.as_str())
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
        .bind(object.as_str())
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

/// The comment actions of the form, in the edit engine's order: each
/// action's key and its `comment-actions` specification.
pub(crate) struct CommentActions<'a> {
    pub(crate) actions: Vec<(String, Value)>,
    /// `newCommentActionGroups()`: the groups' keys and labels, in order.
    pub(crate) groups: &'a [(&'a str, &'a str)],
    /// The timeline's `viewData`.
    pub(crate) view_data: &'a Value,
    /// `setInfoView()`: a warning after the action bar (text).
    pub(crate) warning: Option<&'a str>,
}

/// What the form needs.
pub(crate) struct CommentForm<'a> {
    pub(crate) object_phid: &'a Phid,
    /// `getEditURI($object, 'comment/')`.
    pub(crate) action_uri: String,
    /// The textarea's ID, which `setTransactionTimeline()` asked for.
    pub(crate) comment_id: &'a str,
    pub(crate) csrf: &'a str,
    /// The viewer's profile image.
    pub(crate) viewer_image: &'a str,
    pub(crate) draft: &'a Draft,
    /// The storage engines' chunk threshold.
    pub(crate) chunk_threshold: Option<i64>,
    /// `getCommentViewButtonText()`.
    pub(crate) submit: &'a str,
    /// The comment actions; `None` when the edit engine offers none.
    pub(crate) actions: Option<CommentActions<'a>>,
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

/// A comment action of a tokenizer field
/// (`PhabricatorEditEngineTokenizerCommentAction`), with its tokens'
/// wire format.
pub(crate) fn tokenizer_action(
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

/// A `PhabricatorRemarkupControl`: its name, its ID, its value, the
/// storage engines' chunk threshold and whether the form can be pinned
/// (`setCanPin()`, the comment form's).
pub(crate) struct RemarkupInput<'a> {
    /// `setName()`: none for the inline comment editor's.
    pub(crate) name: Option<&'a str>,
    pub(crate) id: &'a str,
    pub(crate) value: &'a str,
    pub(crate) chunk_threshold: Option<i64>,
    pub(crate) can_pin: bool,
    /// `setSigil()` of the text area.
    pub(crate) sigil: Option<&'a str>,
    /// `setDisableFullScreen()`: no "Fullscreen Mode" button.
    pub(crate) disable_full_screen: bool,
    /// The viewer's "Monospaced Textareas" setting is `enabled`.
    pub(crate) monospaced: bool,
    /// `setDisabled(true)`: no drag and drop, no tooltips, the text area
    /// disabled.
    /// `false` when set (`setDisabled(false)`), `None` when not.
    pub(crate) disabled: Option<bool>,
}

/// `PhabricatorRemarkupControl::renderInput()`.
#[expect(
    clippy::too_many_lines,
    reason = "PHP renders the control in one method, whose order the IDs follow"
)]
pub(crate) fn remarkup_input(resources: &mut Resources, input: &RemarkupInput<'_>) -> String {
    let metadata_id = resources.unique_id();
    let metadata_input = phutil_tag(
        "input",
        &Attrs::new()
            .with("type", "hidden")
            .with("id", &metadata_id)
            .with(
                "name",
                format!("{}_metadata", input.name.unwrap_or_default()),
            )
            .with("value", "{}"),
        None,
    );
    resources.require("phui-lightbox-css");
    if input.disabled != Some(true) {
        resources.init_behavior_with(
            "aphront-drag-and-drop-textarea",
            json!({
                "target": input.id,
                "remarkupMetadataID": metadata_id,
                "remarkupMetadataValue": {},
                "activatedClass": "aphront-textarea-drag-and-drop",
                "uri": "/file/dropupload/",
                "chunkThreshold": input.chunk_threshold,
            }),
        );
    }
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
            "canPin": if input.can_pin { json!(true) } else { Value::Null },
            "disabled": input.disabled,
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
    if input.disable_full_screen {
        assist.retain(|(action, _, _)| *action != "fa-arrows-alt");
    }
    if input.can_pin {
        assist.push(("fa-thumb-tack", "Pin Form On Screen", "right"));
    }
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
                .with(
                    "sigil",
                    if input.disabled == Some(true) {
                        "remarkup-assist"
                    } else {
                        "remarkup-assist has-tooltip"
                    },
                )
                .with("meta", meta)
                .with("mustcapture", mustcapture)
                .with("target", target)
                .with("tabindex", "-1"),
            Some(&icon),
        ));
    }
    let bar = div("remarkup-assist-bar", &buttons);
    let textarea = javelin_tag(
        resources,
        "textarea",
        Attrs::new()
            .with("name", input.name)
            .with(
                "disabled",
                (input.disabled == Some(true)).then_some("disabled"),
            )
            .with(
                "class",
                if input.monospaced {
                    "remarkup-assist-textarea PhabricatorMonospaced"
                } else {
                    "remarkup-assist-textarea"
                },
            )
            .with("id", input.id)
            .with("sigil", input.sigil),
        // `AphrontFormTextAreaControl` starts the value with a newline,
        // which browsers drop.
        Some(&format!("\n{}", escape(input.value))),
    );
    javelin_tag(
        resources,
        "div",
        Attrs::new()
            .with("sigil", "remarkup-assist-control")
            .with(
                "class",
                (input.disabled == Some(true)).then_some("disabled-control"),
            )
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

/// `newCommentActionOptions()`: the groups in order, then the actions
/// without a group.
fn action_options(actions: &[(String, Value)], groups: &[(&str, &str)]) -> String {
    let option = |key: &str, action: &Value| {
        phutil_tag(
            "option",
            &Attrs::new().with("value", key),
            Some(&escape(action["label"].as_str().unwrap_or_default())),
        )
    };
    let mut options = phutil_tag(
        "option",
        &Attrs::new().with("value", "+"),
        Some("Add Action..."),
    );
    for (group, label) in groups {
        let items: String = actions
            .iter()
            .filter(|(_, action)| action["groupKey"] == *group)
            .map(|(key, action)| option(key, action))
            .collect();
        if !items.is_empty() {
            options.push_str(&phutil_tag(
                "optgroup",
                &Attrs::new().with("label", *label),
                Some(&items),
            ));
        }
    }
    for (key, action) in actions {
        if action["groupKey"].is_null() {
            options.push_str(&option(key, action));
        }
    }
    options
}

/// `render()`: the comment box and its preview panel.
#[expect(
    clippy::too_many_lines,
    reason = "render() and renderCommentPanel(), as PHP renders them"
)]
pub(crate) fn render(resources: &mut Resources, form: &CommentForm<'_>) -> String {
    let form_id = resources.unique_id();
    let action_uri = form.action_uri.as_str();

    // `AphrontFormView`'s hidden inputs (`draft.version`, when the viewer
    // acted on the object), then, with actions, theirs.
    let mut hidden = form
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
    let mut action_bar = None;
    let (panel_id, timeline_id) = if let Some(actions) = &form.actions {
        let options = action_options(&actions.actions, actions.groups);
        let action_id = resources.unique_id();
        let input_id = resources.unique_id();
        let place_id = resources.unique_id();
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
        let action_map: Map<String, Value> = actions.actions.iter().cloned().collect();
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
                "defaultButtonText": form.submit,
                "viewData": actions.view_data,
            }),
        );
        action_bar = Some((action_id, options, invisi_bar, actions.warning));
        (panel_id, timeline_id)
    } else {
        // `renderPreviewPanel()` asks for the timeline's ID first.
        let timeline_id = resources.unique_id();
        let panel_id = resources.unique_id();
        (panel_id, timeline_id)
    };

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
    if action_bar.is_none() {
        resources.init_behavior_with(
            "phabricator-transaction-comment-form",
            json!({
                "formID": form_id,
                "timelineID": timeline_id,
                "panelID": panel_id,
                "showPreview": true,
                "actionURI": action_uri,
            }),
        );
    }
    resources.require("phui-comment-form-css");
    let image = javelin_tag(
        resources,
        "div",
        Attrs::new()
            .with(
                "style",
                format!("background-image: url({})", form.viewer_image),
            )
            .with("class", "phui-comment-image")
            .with("aural", false),
        None,
    );
    let wedge = div("phui-timeline-wedge", "");
    let anchor = super::layout::anchor(resources, "reply", false);

    // The box renders the form: its controls, then the form's tag.
    let mut comment_box = ObjectBox::new();
    comment_box.flush = true;
    comment_box
        .classes
        .push("phui-comment-form-view".to_owned());
    comment_box.view.sigils.push("phui-comment-form".to_owned());
    let has_actions = action_bar.is_some();
    comment_box.children = Box::new(move |resources: &mut Resources| {
        resources.require("phui-form-view-css");
        let (action_bar, invisi_bar) = match &action_bar {
            Some((action_id, options, invisi_bar, warning)) => {
                let select = javelin_tag(
                    resources,
                    "select",
                    Attrs::new()
                        .with("name", A::Null)
                        .with("disabled", A::Null)
                        .with("id", action_id),
                    Some(options),
                );
                let bar = div(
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
                // The info view renders with the form, after the bar.
                let info = warning.map(|warning| {
                    super::layout::info_view_icon(
                        resources,
                        "warning",
                        None,
                        Some(&escape(warning)),
                    )
                });
                (
                    format!("{bar}{}", info.unwrap_or_default()),
                    invisi_bar.as_str(),
                )
            }
            None => (String::new(), ""),
        };
        let remarkup = control(
            "textarea",
            &[
                "phui-comment-fullwidth-control",
                "phui-comment-textarea-control",
            ],
            &remarkup_input(
                resources,
                &RemarkupInput {
                    name: Some("comment"),
                    id: form.comment_id,
                    value: &form.draft.comment,
                    chunk_threshold: form.chunk_threshold,
                    can_pin: true,
                    sigil: None,
                    disable_full_screen: false,
                    monospaced: false,
                    disabled: None,
                },
            ),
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
                Some(&escape(form.submit)),
            ),
        );
        let layout = div(
            "phui-form-view",
            &format!("{hidden}{action_bar}{invisi_bar}{remarkup}{submit}"),
        );
        let html_form = super::page::form(
            resources,
            form.csrf,
            Attrs::new()
                .with(
                    "class",
                    if has_actions {
                        "phui-comment-has-actions"
                    } else {
                        ""
                    },
                )
                .with("action", action_uri)
                .with("method", "POST")
                .with("sigil", "transaction-append workflow")
                .with("meta", json!({ "objectPHID": form.object_phid.as_str() }))
                .with("id", form_id.as_str()),
            &layout,
        );
        format!(
            "{anchor}{}{image}{wedge}{html_form}",
            phutil_tag(
                "h3",
                &Attrs::new().with("class", "aural-only"),
                Some("Add Comment")
            )
        )
    });
    let html = comment_box.render(resources);
    format!("{html}{preview}")
}

/// `PhabricatorApplicationTransactionCommentView::render()` for a
/// logged-out visitor: the "Log In to Comment" button, to the login page
/// with the request URI `uri` (empty when the controller set none) as
/// `next`, encoded as `PhutilURI` encodes it (`rawurlencode()`).
pub(crate) fn login_to_comment(resources: &mut Resources, uri: &str) -> String {
    let next = phab_auth::oauth::rawurlencode(uri);
    let button = javelin_tag(
        resources,
        "a",
        Attrs::new()
            .with("class", "login-to-comment button")
            .with("href", format!("/login/?next={next}")),
        Some("Log In to Comment"),
    );
    let mut object_box = ObjectBox::new();
    object_box.flush = true;
    object_box.children = Box::new(move |_| button);
    object_box.render(resources)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_remarkup_controls_have_no_drag_and_drop_nor_tooltips() {
        let mut input = RemarkupInput {
            name: Some("summary"),
            id: "UQ0_0",
            value: "",
            chunk_threshold: None,
            can_pin: false,
            sigil: None,
            disable_full_screen: false,
            monospaced: false,
            disabled: Some(true),
        };
        let mut resources = Resources::new(0);
        let html = remarkup_input(&mut resources, &input);
        assert!(
            html.starts_with("<div class=\"disabled-control\" id=\"UQ0_1\" data-sigil=\"remarkup-assist-control\">"),
            "{html}"
        );
        assert!(
            html.contains("<textarea name=\"summary\" disabled=\"disabled\" class="),
            "{html}"
        );
        assert!(!html.contains("has-tooltip"), "{html}");
        let behaviors = format!("{resources:?}");
        assert!(
            !behaviors.contains("aphront-drag-and-drop-textarea"),
            "{behaviors}"
        );
        assert!(
            behaviors.contains("\"disabled\": Bool(true)"),
            "{behaviors}"
        );
        input.disabled = None;
        let mut resources = Resources::new(0);
        let html = remarkup_input(&mut resources, &input);
        assert!(!html.contains("disabled"), "{html}");
        assert!(html.contains("has-tooltip"), "{html}");
    }

    #[test]
    fn actions_without_a_group_come_last() {
        let actions = vec![
            ("a".to_owned(), json!({"label": "A <1>", "groupKey": null})),
            ("b".to_owned(), json!({"label": "B", "groupKey": "review"})),
        ];
        assert_eq!(
            action_options(&actions, &[("review", "Review Actions")]),
            "<option value=\"+\">Add Action...</option><optgroup label=\"Review Actions\">\
             <option value=\"b\">B</option></optgroup><option value=\"a\">A &lt;1&gt;</option>"
        );
    }
}
