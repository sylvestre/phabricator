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
//! `contextPHID` and the add dialog's `panelPHID[]`). Left to PHP (`421`,
//! before writing): panels the viewer can see but not edit, contexts which
//! are neither dashboards nor panels, workflow (Ajax) requests, invalid
//! CSRF tokens, the add dialog's errors, operations without their target
//! or on tabs which aren't maps, configurations with negative keys, and
//! every edit the editor leaves to PHP (edits without effect...).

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

use super::adjust::{Chooser, choose_dialog, has_valid_csrf, posted_panel};
use super::edit::{apply, visible};
use super::parse_id;
use crate::error::PageError;
use crate::login::request::LoginRequest;
use crate::state::WebState;
use crate::viewer::WebUser;
use crate::{project_edit, web_edit};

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

/// A dialog without a submit button.
fn notice<S: WebState>(
    state: &S,
    viewer: &WebUser,
    uri: &Uri,
    (title, paragraph): (&'static str, String),
    cancel: String,
) -> Response {
    project_edit::dialog_page(
        state,
        viewer,
        uri,
        (title, vec![paragraph], None),
        Vec::new(),
        cancel,
    )
    .into_response()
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

/// `handleMoveOperation()`: the new configuration, or the dialog shown
/// instead.
fn move_operation<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (request, uri, mut hidden, cancel): (&LoginRequest, &Uri, Vec<(&'static str, String)>, String),
    (config, target, after): (&PhpArray, Option<&str>, Option<&str>),
) -> Result<Result<PhpArray, Response>, PageError> {
    let is_next = request.str("move") == Some("next");
    let impossible = |paragraph: &str| {
        Ok(Err(notice(
            state,
            viewer,
            uri,
            ("Impossible!", paragraph.to_owned()),
            cancel.clone(),
        )))
    };
    let last = config.last().map(|(key, _)| key.text()).unwrap_or_default();
    let first = config
        .first()
        .map(|(key, _)| key.text())
        .unwrap_or_default();
    if target == after {
        return impossible("You can not move a tab relative to itself.");
    } else if is_next && target == Some(last.as_str()) {
        return impossible(
            "This is already the last tab. It can not move any farther to the right.",
        );
    } else if target == Some(first.as_str()) {
        return impossible(
            "This is already the first tab. It can not move any farther to the left.",
        );
    }
    let target = target.ok_or(PageError::Fallback("moves without a target"))?;
    // `hasCSRF()`.
    if !has_valid_csrf(state, viewer, request)? {
        let prompt = if is_next {
            "Move this tab to the right?"
        } else {
            "Move this tab to the left?"
        };
        hidden.push(("target", target.to_owned()));
        hidden.push(("after", after.unwrap_or_default().to_owned()));
        hidden.push(("move", request.str("move").unwrap_or_default().to_owned()));
        return Ok(Err(project_edit::dialog_page(
            state,
            viewer,
            uri,
            ("Move Tab", vec![prompt.to_owned()], Some("Move Tab")),
            hidden,
            cancel,
        )
        .into_response()));
    }
    if request.exists("__ajax__") || request.exists("__wflow__") {
        return Err(PageError::Fallback("a workflow request"));
    }
    Ok(Ok(move_tab(config, target, after, is_next)))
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
    let state = state.as_ref();
    let id = parse_id(&id)?;
    if !matches!(op.as_str(), "add" | "move" | "remove" | "rename") {
        return Err(PageError::NotFound);
    }
    let panels = storage::load_panels_by_ids(state.database(), &[id]).await?;
    let panel = match visible(state, &viewer, panels).await? {
        Some((panel, true)) => panel,
        Some((_, false)) => return Err(PageError::Fallback("panels the viewer can't edit")),
        None => return Err(PageError::NotFound),
    };
    if panel.panel_type != "tabs" {
        return Err(PageError::NotFound);
    }
    let request = LoginRequest::new(method, uri.clone(), headers, &body);
    let optional = |name: &str| request.str(name).filter(|value| !value.is_empty());
    let (after, target) = (optional("after"), optional("target"));
    let config = configuration(&panel);
    let mut cancel = format!("/{}", panel.monogram());
    if let Some(missing) = missing_tab(&config, after, target) {
        return Ok(notice(state, &viewer, &uri, missing, cancel));
    }
    let mut hidden = Vec::new();
    if let Some(context) = optional("contextPHID") {
        cancel = context_uri(state, &viewer, context).await?;
        hidden.push(("contextPHID", context.to_owned()));
    }
    let write = |config: PhpArray| Change::PanelTabs(encode(&config));
    let new_config = match op.as_str() {
        "add" => {
            if !request.is_post()
                || request
                    .str("rust.panel")
                    .is_some_and(|typed| !typed.trim().is_empty())
            {
                hidden.push(("after", after.unwrap_or_default().to_owned()));
                let chooser = Chooser {
                    title: "Choose Dashboard Panel",
                    paragraphs: Vec::new(),
                    field: "panelPHID",
                    submit: "Add Panel",
                };
                return choose_dialog(state, &viewer, (&request, chooser), hidden, cancel).await;
            }
            web_edit::check_form_post(state, &viewer, &request)?;
            let added = posted_panel(state, &viewer, &request, "panelPHID").await?;
            // `getID()` of a loaded panel: Lisk gives a string.
            let tab = json!({"name": null, "panelID": added.id.to_string()});
            let key = phab_core::random::random_characters(12);
            add_tab(&config, after, tab, &key)?
        }
        "remove" => {
            let target = target.ok_or(PageError::Fallback("removals without a target"))?;
            if !request.is_post() {
                hidden.push(("target", target.to_owned()));
                return Ok(project_edit::dialog_page(
                    state,
                    &viewer,
                    &uri,
                    (
                        "Remove tab?",
                        vec!["Really remove this tab?".to_owned()],
                        Some("Remove Tab"),
                    ),
                    hidden,
                    cancel,
                )
                .into_response());
            }
            web_edit::check_form_post(state, &viewer, &request)?;
            remove_tab(&config, target)
        }
        "rename" => {
            let target = target.ok_or(PageError::Fallback("renames without a target"))?;
            if !request.is_post() {
                // PHP's dialog, whose form posts here.
                return Err(PageError::Fallback("the rename dialog"));
            }
            web_edit::check_form_post(state, &viewer, &request)?;
            let name = request
                .str("name")
                .ok_or(PageError::Fallback("renames without a name"))?;
            rename_tab(&config, target, name)?
        }
        _ => {
            let page = (&request, &uri, hidden, cancel.clone());
            match move_operation(state, &viewer, page, (&config, target, after))? {
                Ok(config) => config,
                Err(dialog) => return Ok(dialog),
            }
        }
    };
    apply(state, &viewer, (Target::Panel, id), write(new_config)).await?;
    Ok(request.redirect(state.config(), &cancel))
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
