//! The tabs of tab panels (`/dashboard/panel/tabs/<id>/{add|move|remove|rename}/`,
//! `PhabricatorDashboardPanelTabsController`): each operation rewrites the
//! panel's `config` property, a `tabs.tabs` transaction of the Rust panel
//! editor with a web content source.
//!
//! The configuration is a PHP array: its keys are integers or strings
//! (`PhpArray`), as PHP decodes the stored JSON, and it is encoded again
//! as PHP encodes it (a list when its keys are `0..n`). The operations
//! port PHP's array manipulations exactly, including their odd cases
//! (moving a tab after itself drops it, the first tab can't move).
//!
//! The dialogs post PHP's fields (`target`, `after`, `move`, `name`,
//! `contextPHID` and the add dialog's `panelPHID[]`). The tab menus open
//! them with `JX.Workflow`: the dialogs (adding, with PHP's panel
//! tokenizer, removing, moving, renaming, the
//! notices of tabs not found and impossible moves) and the posts are
//! answered with PHP's JSON ([`super::dialogs`]), a move link with a valid
//! token writing at once (`hasCSRF()`), and the dialogs are PHP's pages in
//! the Phabricator style. Left to PHP (`421`, before writing): panels the
//! viewer can see but not edit, contexts which are neither dashboards nor
//! panels, workflow requests which end in a
//! 404, invalid CSRF tokens, Quicksand requests, the add dialog's errors,
//! operations without their target or on tabs which aren't maps,
//! configurations with negative keys, and every edit the editor leaves to
//! PHP. Edits without effect are saved all the same, as PHP's editor
//! continues on no effect.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::{IntoResponse, Response};
use axum::{Router, routing};
use phab_app_dashboard::edit::{Change, Target};
use phab_app_dashboard::storage::{self, DASHBOARD, PANEL, Panel};
use phab_core::Phid;
use serde_json::{Map, Value, json};

use super::adjust::{Chooser, choose_dialog, has_valid_csrf, panel_chooser, posted_panel};
use super::edit::{apply, visible};
use super::{dialogs, parse_id};
use crate::error::PageError;
use crate::login::request::LoginRequest;
use crate::modern_dialog::{DialogField, ModernDialog};
use crate::phui::form::Control;
use crate::phui::views::{Dialog, LazyHtml};
use crate::state::WebState;
use crate::viewer::WebUser;
use crate::{project_edit, workflow};

/// A key of a PHP array.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Key {
    Int(i64),
    Str(String),
}

impl Key {
    /// A string used as a key: PHP stores decimal integers as integers.
    fn of(text: &str) -> Self {
        let digits = text.strip_prefix('-').unwrap_or(text);
        let canonical = !digits.is_empty()
            && digits.bytes().all(|byte| byte.is_ascii_digit())
            && (digits == "0" || !digits.starts_with('0'))
            && text != "-0";
        match text.parse::<i64>() {
            Ok(number) if canonical => Self::Int(number),
            _ => Self::Str(text.to_owned()),
        }
    }

    /// `(string)$key`.
    fn text(&self) -> String {
        match self {
            Self::Int(number) => number.to_string(),
            Self::Str(text) => text.clone(),
        }
    }
}

/// A PHP array: its entries in order.
type PhpArray = Vec<(Key, Value)>;

/// `getPanelConfiguration()`: the `config` property as an array.
fn configuration(panel: &Panel) -> PhpArray {
    let decoded;
    let config = match panel.property("config") {
        Some(Value::String(text)) => {
            // `phutil_json_decode()`, which only takes arrays.
            decoded = serde_json::from_str::<Value>(text).unwrap_or(Value::Null);
            &decoded
        }
        Some(config) => config,
        None => &Value::Null,
    };
    match config {
        Value::Array(list) => list
            .iter()
            .enumerate()
            .map(|(index, value)| {
                (
                    Key::Int(i64::try_from(index).unwrap_or(i64::MAX)),
                    value.clone(),
                )
            })
            .collect(),
        Value::Object(map) => map
            .iter()
            .map(|(key, value)| (Key::of(key), value.clone()))
            .collect(),
        _ => Vec::new(),
    }
}

/// The array encoded as JSON; the editor encodes it as PHP does (a list
/// when its keys are `0..n`).
fn encode(array: &PhpArray) -> Value {
    Value::Object(
        array
            .iter()
            .map(|(key, value)| (key.text(), value.clone()))
            .collect::<Map<String, Value>>(),
    )
}

/// `$array[$key] = $value`: replaces the value in place, or appends it.
fn set(array: &mut PhpArray, key: Key, value: Value) {
    match array.iter_mut().find(|(known, _)| *known == key) {
        Some(entry) => entry.1 = value,
        None => array.push((key, value)),
    }
}

/// `$array[$key]`.
fn get<'a>(array: &'a PhpArray, key: &Key) -> Option<&'a Value> {
    array
        .iter()
        .find(|(known, _)| known == key)
        .map(|(_, value)| value)
}

/// Whether the array has a key whose `(string)` is `text`.
fn has(array: &PhpArray, text: &str) -> bool {
    array.iter().any(|(key, _)| key.text() == text)
}

/// The add operation: `$config[] = $tab`, or the tab under a new random
/// key after the tab `after`.
fn add_tab(
    config: &PhpArray,
    after: Option<&str>,
    tab: Value,
    key: &str,
) -> Result<PhpArray, PageError> {
    let Some(after) = after else {
        if config
            .iter()
            .any(|(key, _)| matches!(key, Key::Int(number) if *number < 0))
        {
            return Err(PageError::Fallback("tab configurations with negative keys"));
        }
        let next = config
            .iter()
            .filter_map(|(key, _)| match key {
                Key::Int(number) => Some(number + 1),
                Key::Str(_) => None,
            })
            .max()
            .unwrap_or(0);
        let mut new = config.clone();
        new.push((Key::Int(next), tab));
        return Ok(new);
    };
    let mut new = PhpArray::new();
    for (old_key, value) in config {
        set(&mut new, old_key.clone(), value.clone());
        if old_key.text() == after {
            set(&mut new, Key::of(key), tab.clone());
        }
    }
    Ok(new)
}

/// `removePanel()`.
fn remove_tab(config: &PhpArray, target: &str) -> PhpArray {
    config
        .iter()
        .filter(|(key, _)| key.text() != target)
        .cloned()
        .collect()
}

/// `renamePanel()`: `$config[$target]['name'] = $name`.
fn rename_tab(config: &PhpArray, target: &str, name: &str) -> Result<PhpArray, PageError> {
    let key = Key::of(target);
    let mut spec = match get(config, &key) {
        Some(Value::Object(spec)) => spec.clone(),
        Some(Value::Array(list)) if list.is_empty() => Map::new(),
        _ => return Err(PageError::Fallback("tabs which aren't maps")),
    };
    spec.insert("name".to_owned(), json!(name));
    let mut new = config.clone();
    set(&mut new, key, Value::Object(spec));
    Ok(new)
}

/// The move operation's loop: the target before (`prev`) or after
/// (`next`) the tab `after`.
fn move_tab(config: &PhpArray, target: &str, after: Option<&str>, is_next: bool) -> PhpArray {
    let target_key = Key::of(target);
    let target_value = get(config, &target_key).cloned().unwrap_or(Value::Null);
    let mut new = PhpArray::new();
    for (old_key, old_spec) in config {
        let text = old_key.text();
        let is_after = after == Some(text.as_str());
        if !is_after && text == target {
            continue;
        }
        if is_after && !is_next {
            set(&mut new, target_key.clone(), target_value.clone());
        }
        set(&mut new, old_key.clone(), old_spec.clone());
        if is_after && is_next {
            set(&mut new, target_key.clone(), target_value.clone());
        }
    }
    new
}

/// The URI of the `contextPHID` object, if one is given: a dashboard or a
/// panel the viewer sees.
async fn context_uri<S: WebState>(
    state: &S,
    viewer: &WebUser,
    phid: &str,
) -> Result<String, PageError> {
    let phid = Phid::new(phid);
    let database = state.database();
    match phid.phid_type() {
        DASHBOARD => {
            let found = storage::load_dashboards(database, std::slice::from_ref(&phid)).await?;
            let (dashboard, _) = visible(state, viewer, found)
                .await?
                .ok_or(PageError::NotFound)?;
            Ok(dashboard.uri())
        }
        PANEL => {
            let found = storage::load_panels(database, std::slice::from_ref(&phid)).await?;
            let (panel, _) = visible(state, viewer, found)
                .await?
                .ok_or(PageError::NotFound)?;
            Ok(format!("/{}", panel.monogram()))
        }
        // PHP's "Context Object Unsupported" dialog, or a 404.
        _ => Err(PageError::Fallback(
            "contexts which aren't dashboards or panels",
        )),
    }
}

/// A dialog of `newDialog()` without a submit button.
async fn notice<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
    (title, paragraph): (&'static str, String),
    cancel: String,
) -> Result<Response, PageError> {
    let dialog = Dialog {
        paragraphs: vec![dialogs::paragraph(&paragraph)],
        ..dialogs::new_dialog(request, title, cancel.clone())
    };
    dialogs::answer(state, viewer, request, &dialog, || {
        project_edit::dialog_page(
            state,
            viewer,
            &request.uri,
            (title, vec![paragraph], None),
            Vec::new(),
            cancel,
        )
        .into_response()
    })
    .await
}

/// A dialog of `newEditDialog()` (`WIDTH_FORM`, the context's hidden
/// input first) with `hidden` inputs, a paragraph and a submit button.
async fn edit_dialog<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
    (title, paragraph, submit): (&'static str, &'static str, &'static str),
    (hidden, cancel): (Vec<(&'static str, Option<String>)>, String),
) -> Result<Response, PageError> {
    let dialog = Dialog {
        width_form: true,
        hidden: hidden
            .iter()
            .map(|(name, value)| dialogs::hidden(name, value.as_deref()))
            .collect(),
        paragraphs: vec![dialogs::paragraph(paragraph)],
        submit: Some(submit.to_owned()),
        ..dialogs::new_dialog(request, title, cancel.clone())
    };
    dialogs::answer(state, viewer, request, &dialog, || {
        let hidden = hidden
            .into_iter()
            .map(|(name, value)| (name, value.unwrap_or_default()))
            .collect();
        project_edit::dialog_page(
            state,
            viewer,
            &request.uri,
            (title, vec![paragraph.to_owned()], Some(submit)),
            hidden,
            cancel,
        )
        .into_response()
    })
    .await
}

/// The dialog of a tab `after` or `target` names which isn't there.
fn missing_tab(
    config: &PhpArray,
    after: Option<&str>,
    target: Option<&str>,
) -> Option<(&'static str, String)> {
    if let Some(after) = after
        && !has(config, after)
    {
        return Some((
            "Adjacent Tab Not Found",
            format!(
                "Adjacent tab (\"{after}\") was not found on this panel. It may have been \
                 removed."
            ),
        ));
    }
    if let Some(target) = target
        && !has(config, target)
    {
        return Some((
            "Target Tab Not Found",
            format!(
                "Target tab (\"{target}\") was not found on this panel. It may have been \
                 removed."
            ),
        ));
    }
    None
}

/// What an operation ends with: the new configuration, or the answer
/// shown instead.
type Outcome = Result<PhpArray, Response>;

/// `handleMoveOperation()`: the new configuration, or the dialog shown
/// instead.
async fn move_operation<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (request, context, cancel): (&LoginRequest, Option<&str>, String),
    (config, target, after): (&PhpArray, Option<&str>, Option<&str>),
) -> Result<Outcome, PageError> {
    let is_next = request.str("move") == Some("next");
    let last = config.last().map(|(key, _)| key.text()).unwrap_or_default();
    let first = config
        .first()
        .map(|(key, _)| key.text())
        .unwrap_or_default();
    let impossible = if target == after {
        Some("You can not move a tab relative to itself.")
    } else if is_next && target == Some(last.as_str()) {
        Some("This is already the last tab. It can not move any farther to the right.")
    } else if target == Some(first.as_str()) {
        Some("This is already the first tab. It can not move any farther to the left.")
    } else {
        None
    };
    if let Some(paragraph) = impossible {
        let shown = ("Impossible!", paragraph.to_owned());
        return Ok(Err(notice(state, viewer, request, shown, cancel).await?));
    }
    let target = target.ok_or(PageError::Fallback("moves without a target"))?;
    // `hasCSRF()`: a workflow link carries the token in its header.
    if !has_valid_csrf(state, viewer, request)? {
        let prompt = if is_next {
            "Move this tab to the right?"
        } else {
            "Move this tab to the left?"
        };
        let mut hidden = context_input(context);
        hidden.push(("target", Some(target.to_owned())));
        hidden.push(("after", after.map(str::to_owned)));
        hidden.push(("move", request.str("move").map(str::to_owned)));
        let shown = ("Move Tab", prompt, "Move Tab");
        return Ok(Err(edit_dialog(
            state,
            viewer,
            request,
            shown,
            (hidden, cancel),
        )
        .await?));
    }
    if workflow::is_workflow(request) {
        // What the answer needs, before writing.
        workflow::resources(state, viewer, request).await?;
    }
    Ok(Ok(move_tab(config, target, after, is_next)))
}

/// `newEditDialog()`'s hidden input of the context object.
fn context_input(context: Option<&str>) -> Vec<(&'static str, Option<String>)> {
    context
        .map(|context| ("contextPHID", Some(context.to_owned())))
        .into_iter()
        .collect()
}

/// `handleRenameOperation()`'s dialog: the tab's name in a text control.
async fn rename_dialog<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
    (config, target, context, cancel): (&PhpArray, &str, Option<&str>, String),
) -> Result<Response, PageError> {
    // `idx($spec, 'name')`.
    let name = match get(config, &Key::of(target)) {
        Some(Value::Object(spec)) => match spec.get("name") {
            None | Some(Value::Null) => None,
            Some(Value::String(name)) => Some(name.clone()),
            Some(_) => return Err(PageError::Fallback("tab names which aren't strings")),
        },
        Some(Value::Array(list)) if list.is_empty() => None,
        _ => return Err(PageError::Fallback("tabs which aren't maps")),
    };
    let mut hidden = context_input(context);
    hidden.push(("target", Some(target.to_owned())));
    if !dialogs::is_php_markup(request) {
        // The modern style's dialog, posting the same fields.
        let hidden = hidden
            .into_iter()
            .filter_map(|(name, value)| value.map(|value| (name.to_owned(), value)))
            .collect();
        let title = "Rename Panel".to_owned();
        let dialog = ModernDialog::new(state, viewer, &request.uri, title, cancel)
            .action(request.uri.path())
            .hidden(hidden)
            .field(DialogField::text(
                "Tab Name",
                "name",
                name.unwrap_or_default(),
            ))
            .submit("Rename Tab");
        return Ok(dialog.response());
    }
    let user_name = viewer.user.user_name.clone();
    let control = Control::Text {
        label: "Tab Name".to_owned(),
        name: "name".to_owned(),
        value: name,
        placeholder: None,
    };
    let dialog = Dialog {
        width_form: true,
        hidden: hidden
            .iter()
            .map(|(name, value)| dialogs::hidden(name, value.as_deref()))
            .collect(),
        children: Some(LazyHtml(Arc::new(move |resources| {
            crate::phui::form::layout_view(resources, &user_name, std::slice::from_ref(&control))
        }))),
        submit: Some("Rename Tab".to_owned()),
        ..dialogs::new_dialog(request, "Rename Panel", cancel)
    };
    // Only PHP's markup gets here.
    dialogs::answer(state, viewer, request, &dialog, || {
        crate::fallback_response("the rename dialog")
    })
    .await
}

/// `GET|POST /dashboard/panel/tabs/{id}/{op}/`.
pub(crate) async fn tabs<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path((id, op)): Path<(String, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let request = LoginRequest::new(method, uri, headers, &body);
    let result = tabs_as(state.as_ref(), &viewer, (&id, &op), &request).await;
    crate::project_edit_page::workflow_result(&request, result)
}

/// [`tabs()`] once the request is read.
async fn tabs_as<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (id, op): (&str, &str),
    request: &LoginRequest,
) -> Result<Response, PageError> {
    let id = parse_id(id)?;
    if !matches!(op, "add" | "move" | "remove" | "rename") {
        return Err(PageError::NotFound);
    }
    let panels = storage::load_panels_by_ids(state.database(), &[id]).await?;
    let panel = match visible(state, viewer, panels).await? {
        Some((panel, true)) => panel,
        Some((_, false)) => return Err(PageError::Fallback("panels the viewer can't edit")),
        None => return Err(PageError::NotFound),
    };
    if panel.panel_type != "tabs" {
        return Err(PageError::NotFound);
    }
    let optional = |name: &str| request.str(name).filter(|value| !value.is_empty());
    let (after, target) = (optional("after"), optional("target"));
    let config = configuration(&panel);
    let mut cancel = format!("/{}", panel.monogram());
    if let Some(missing) = missing_tab(&config, after, target) {
        return notice(state, viewer, request, missing, cancel).await;
    }
    let context = optional("contextPHID");
    let mut hidden = Vec::new();
    if let Some(context) = context {
        cancel = context_uri(state, viewer, context).await?;
        hidden.push(("contextPHID", context.to_owned()));
    }
    let write = |config: PhpArray| Change::PanelTabs(encode(&config));
    let new_config = match op {
        "add" => {
            let typed = request
                .str("rust.panel")
                .is_some_and(|typed| !typed.trim().is_empty());
            if typed && workflow::is_workflow(request) {
                return Err(PageError::Fallback("workflow posts with Rust's own input"));
            }
            if typed || !dialogs::is_form_post(state, viewer, request).await? {
                if dialogs::is_php_markup(request) && !typed {
                    return add_dialog(state, viewer, request, (context, after), cancel).await;
                }
                if dialogs::is_php_markup(request) {
                    return Err(PageError::Fallback("the dialog choosing a panel"));
                }
                hidden.push(("after", after.unwrap_or_default().to_owned()));
                let chooser = Chooser {
                    title: "Choose Dashboard Panel",
                    paragraphs: Vec::new(),
                    field: "panelPHID",
                    submit: "Add Panel",
                };
                return choose_dialog(state, viewer, (request, chooser), hidden, cancel).await;
            }
            let added = posted_panel(state, viewer, request, "panelPHID").await?;
            // `getID()` of a loaded panel: Lisk gives a string.
            let tab = json!({"name": null, "panelID": added.id.to_string()});
            let key = phab_core::random::random_characters(12);
            add_tab(&config, after, tab, &key)?
        }
        "remove" => {
            let target = target.ok_or(PageError::Fallback("removals without a target"))?;
            if !dialogs::is_form_post(state, viewer, request).await? {
                let mut hidden = context_input(context);
                hidden.push(("target", Some(target.to_owned())));
                let shown = ("Remove tab?", "Really remove this tab?", "Remove Tab");
                return edit_dialog(state, viewer, request, shown, (hidden, cancel)).await;
            }
            remove_tab(&config, target)
        }
        "rename" => {
            let target = target.ok_or(PageError::Fallback("renames without a target"))?;
            if !dialogs::is_form_post(state, viewer, request).await? {
                let dialog = (&config, target, context, cancel);
                return rename_dialog(state, viewer, request, dialog).await;
            }
            let name = request
                .str("name")
                .ok_or(PageError::Fallback("renames without a name"))?;
            rename_tab(&config, target, name)?
        }
        _ => {
            let page = (request, context, cancel.clone());
            match move_operation(state, viewer, page, (&config, target, after)).await? {
                Ok(config) => config,
                Err(dialog) => return Ok(dialog),
            }
        }
    };
    apply(state, viewer, (Target::Panel, id), write(new_config)).await?;
    dialogs::redirect(state, viewer, request, &cancel).await
}

/// PHP's dialog adding a tab: the panel tokenizer, `contextPHID` and
/// `after` hidden.
async fn add_dialog<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
    (context, after): (Option<&str>, Option<&str>),
    cancel: String,
) -> Result<Response, PageError> {
    let mut hidden = context_input(context);
    hidden.push(("after", after.map(str::to_owned)));
    let dialog = Dialog {
        hidden: hidden
            .into_iter()
            .map(|(name, value)| (name.to_owned(), value))
            .collect(),
        width_form: true,
        children: Some(panel_chooser(viewer, "panelPHID", None)),
        submit: Some("Add Panel".to_owned()),
        ..dialogs::new_dialog(request, "Choose Dashboard Panel", cancel)
    };
    dialogs::answer(state, viewer, request, &dialog, || {
        crate::fallback_response("the dialog choosing a panel")
    })
    .await
}

/// PHP's routes of the tab operations.
pub(crate) fn routes<S: WebState>() -> Router<Arc<S>> {
    Router::new().route(
        "/dashboard/panel/tabs/{id}/{op}/",
        routing::get(tabs::<S>).post(tabs::<S>),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn array(entries: &[(&str, i64)]) -> PhpArray {
        entries
            .iter()
            .map(|(key, value)| (Key::of(key), json!(value)))
            .collect()
    }

    fn keys(array: &PhpArray) -> Vec<String> {
        array.iter().map(|(key, _)| key.text()).collect()
    }

    #[test]
    fn keys_are_numbers_like_php() {
        assert_eq!(Key::of("12"), Key::Int(12));
        assert_eq!(Key::of("-3"), Key::Int(-3));
        assert_eq!(Key::of("012"), Key::Str("012".to_owned()));
        assert_eq!(Key::of("-0"), Key::Str("-0".to_owned()));
        assert_eq!(Key::of("abc"), Key::Str("abc".to_owned()));
    }

    #[test]
    fn adds_tabs_like_php() {
        let config = array(&[("0", 1), ("abc", 2), ("4", 3)]);
        let added = add_tab(&config, None, json!(9), "k").unwrap();
        assert_eq!(keys(&added), ["0", "abc", "4", "5"]);
        let added = add_tab(&config, Some("abc"), json!(9), "newkey").unwrap();
        assert_eq!(keys(&added), ["0", "abc", "newkey", "4"]);
        assert_eq!(
            php_encoded(&add_tab(&array(&[("0", 1)]), None, json!(2), "k").unwrap()),
            "[1,2]"
        );
    }

    fn php_encoded(array: &PhpArray) -> String {
        phab_core::php::json_encode(&phab_core::php::round_trip(&encode(array)))
    }

    #[test]
    fn moves_tabs_like_php() {
        let config = array(&[("0", 1), ("1", 2), ("2", 3)]);
        assert_eq!(
            keys(&move_tab(&config, "0", Some("1"), true)),
            ["1", "0", "2"]
        );
        assert_eq!(
            keys(&move_tab(&config, "2", Some("1"), false)),
            ["0", "2", "1"]
        );
        // Without an adjacent tab, the target goes.
        assert_eq!(keys(&move_tab(&config, "2", None, false)), ["0", "1"]);
        assert_eq!(
            php_encoded(&move_tab(&config, "2", Some("1"), false)),
            r#"{"0":1,"2":3,"1":2}"#
        );
    }

    #[test]
    fn renames_and_removes_tabs_like_php() {
        let config: PhpArray = vec![
            (Key::Int(0), json!({"name": "A", "panelID": 1})),
            (Key::Int(1), json!({"panelID": 2})),
        ];
        let renamed = rename_tab(&config, "1", "B").unwrap();
        assert_eq!(
            php_encoded(&renamed),
            r#"[{"name":"A","panelID":1},{"panelID":2,"name":"B"}]"#
        );
        assert_eq!(keys(&remove_tab(&config, "0")), ["1"]);
        assert_eq!(
            php_encoded(&remove_tab(&config, "0")),
            r#"{"1":{"panelID":2}}"#
        );
    }
}
