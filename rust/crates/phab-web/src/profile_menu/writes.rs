//! The actions which change items: `hide/<item>/` deletes a stored item
//! or disables (enables) a builtin one (`buildItemHideContent()`),
//! `default/<item>/` pins an item on menus which pin
//! (`buildItemDefaultContent()`, `adjustDefault()`), and
//! `reorder/{global|custom}/` saves the order of the items
//! (`buildItemReorderContent()`). The dialogs are PHP's; the posts write
//! as `PhabricatorProfileMenuEditor` does, with a web content source
//! ([`menu::apply()`]).
//!
//! Left to PHP (`421`, before writing): workflow (Ajax) requests, which
//! PHP's drag-and-drop reordering makes, posts without a valid CSRF token,
//! read-only installs, and menus with items of types not ported.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::Response;
use phab_app_dashboard::menu::{self, Change, MenuItem, Mode};
use phab_db::editor::WEB_SOURCE;

use super::configure::custom_or_global;
use super::{Engine, MenuRef, resolve, select_edit_item};
use crate::error::PageError;
use crate::login::request::LoginRequest;
use crate::state::WebState;
use crate::viewer::WebUser;
use crate::{project_edit, web_edit};

/// A dialog's title, paragraph and submit button.
type Dialog = (&'static str, &'static str, Option<&'static str>);

/// The item an item route names, with what PHP checks first: the item
/// must exist (404), and its edit mode must be one the viewer may use
/// when they may use any (404). Returns the engine, the combined items,
/// the index of the item and the edit mode.
pub(super) async fn select<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (menu, identifier): (MenuRef<'_>, &str),
) -> Result<(Engine, Vec<MenuItem>, usize, Option<Mode>), PageError> {
    // `if (!$item_id)`: "0" names no item, so the route edits the menu.
    let identifier = if identifier == "0" {
        menu::ITEM_MANAGE
    } else {
        identifier
    };
    let engine = Engine::load(state, viewer, menu).await?;
    let items = engine.load_items(state, Mode::Combined).await?;
    let refs: Vec<&MenuItem> = items.iter().collect();
    let resolved = resolve(state, viewer, &engine, &refs).await?;
    let index = select_edit_item(&items, &resolved, identifier).ok_or(PageError::NotFound)?;
    let mode = Engine::item_mode(&items[index]);
    let modes = engine.modes();
    let mode = if modes.is_empty() {
        None
    } else if mode.is_some_and(|mode| modes.contains(&mode)) {
        mode
    } else {
        return Err(PageError::NotFound);
    };
    Ok((engine, items, index, mode))
}

/// Writes are PHP's on read-only installs.
pub(super) fn require_writes<S: WebState>(state: &S) -> Result<(), PageError> {
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    Ok(())
}

/// Runs the editor on `item`.
async fn apply<S: WebState>(
    state: &S,
    viewer: &WebUser,
    item: &MenuItem,
    change: Change,
) -> Result<(), PageError> {
    menu::apply(
        state.database(),
        item,
        change,
        (viewer.user.phid.as_str(), WEB_SOURCE),
        state.now(),
    )
    .await
    .map_err(project_edit::method_error)?;
    Ok(())
}

/// Shows `dialog`, which posts to the page and cancels to `cancel`. Nothing
/// is written before it: viewers in the Phabricator style get PHP's.
fn dialog<S: WebState>(
    state: &S,
    viewer: &WebUser,
    uri: &Uri,
    (title, paragraph, submit): Dialog,
    cancel: String,
) -> Response {
    let mut response = project_edit::dialog(
        state,
        viewer,
        uri,
        (title, vec![paragraph], submit),
        Vec::new(),
        cancel,
    );
    response.extensions_mut().insert(crate::style::Unwritten);
    response
}

/// `hide/<item>/`.
async fn hide<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (menu, identifier): (MenuRef<'_>, &str),
    (method, uri, headers, body): (Method, Uri, HeaderMap, Bytes),
) -> Result<Response, PageError> {
    let (engine, items, index, mode) = select(state, viewer, (menu, identifier)).await?;
    let item = &items[index];
    if !engine.can_edit_item(viewer, item) {
        return Err(PageError::PolicyDenied);
    }
    let done = engine.configure_uri(mode);
    if !item.can_hide() {
        let mandatory = (
            "Mandatory Item",
            "This menu item is very important, and can not be disabled.",
            None,
        );
        return Ok(dialog(state, viewer, &uri, mandatory, done));
    }
    let (change, content) = if item.builtin_key.is_none() {
        (
            None,
            (
                "Delete Menu Item",
                "Delete this menu item?",
                Some("Delete Menu Item"),
            ),
        )
    } else if item.is_disabled() {
        (
            Some(Change::Visibility(menu::VISIBLE)),
            (
                "Enable Menu Item",
                "Enable this menu item? It will appear in the menu again.",
                Some("Enable Menu Item"),
            ),
        )
    } else {
        (
            Some(Change::Visibility(menu::DISABLED)),
            (
                "Disable Menu Item",
                "Disable this menu item? It will no longer appear in the menu, but you can \
                 re-enable it later.",
                Some("Disable Menu Item"),
            ),
        )
    };
    let request = LoginRequest::new(method, uri.clone(), headers, &body);
    if !request.is_post() {
        return Ok(dialog(state, viewer, &uri, content, done));
    }
    web_edit::check_form_post(state, viewer, &request)?;
    require_writes(state)?;
    match (change, item.id) {
        (Some(change), _) => apply(state, viewer, item, change).await?,
        (None, Some(id)) => menu::delete(state.database(), id).await?,
        // Only stored items have no builtin key.
        (None, None) => return Err(PageError::NotFound),
    }
    Ok(request.redirect(state.config(), &done))
}

/// `(int)` of a string: its leading digits.
fn php_int(text: &str) -> i64 {
    let digits: String = text
        .trim_start()
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits
        .parse()
        .unwrap_or(if digits.is_empty() { 0 } else { i64::MAX })
}

/// `adjustDefault()`: the current default items become visible, then
/// the item `key` names becomes the default.
async fn adjust_default<S: WebState>(
    state: &S,
    viewer: &WebUser,
    engine: &Engine,
    key: &str,
) -> Result<(), PageError> {
    let items = engine.load_items(state, Mode::Combined).await?;
    let mut defaults = Vec::new();
    let mut visible = Vec::new();
    for item in &items {
        let is_target = item.builtin_key.as_deref() == Some(key)
            || item.id.is_some_and(|id| id == php_int(key));
        if is_target {
            if !item.is_default() {
                defaults.push(item);
            }
        } else if item.is_default() {
            visible.push(item);
        }
    }
    for item in visible {
        apply(state, viewer, item, Change::Visibility(menu::VISIBLE)).await?;
    }
    for item in defaults {
        apply(state, viewer, item, Change::Visibility(menu::DEFAULT)).await?;
    }
    Ok(())
}

/// `default/<item>/`.
async fn make_default<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (menu, identifier): (MenuRef<'_>, &str),
    (method, uri, headers, body): (Method, Uri, HeaderMap, Bytes),
) -> Result<Response, PageError> {
    let (engine, items, index, mode) = select(state, viewer, (menu, identifier)).await?;
    if !engine.is_pinnable() {
        return Err(PageError::NotFound);
    }
    let item = &items[index];
    if !engine.can_edit_item(viewer, item) {
        return Err(PageError::PolicyDenied);
    }
    let done = engine.configure_uri(mode);
    let resolved = resolve(state, viewer, &engine, &[item]).await?;
    if !resolved[0].can_make_default {
        let refused = (
            "Not Defaultable",
            "This item can not be set as the default item. This is usually because the item \
             has no page of its own, or links to an external page.",
            None,
        );
        return Ok(dialog(state, viewer, &uri, refused, done));
    }
    if item.is_default() {
        let already = (
            "Already Default",
            "This item is already set as the default item for this menu.",
            None,
        );
        return Ok(dialog(state, viewer, &uri, already, done));
    }
    let request = LoginRequest::new(method, uri.clone(), headers, &body);
    if !request.is_post() {
        let content = (
            "Make Default",
            "Set this item as the default for this menu? Users arriving on this page will be \
             shown the content of this item by default.",
            Some("Make Default"),
        );
        return Ok(dialog(state, viewer, &uri, content, done));
    }
    web_edit::check_form_post(state, viewer, &request)?;
    require_writes(state)?;
    adjust_default(state, viewer, &engine, &item.identifier()).await?;
    Ok(request.redirect(state.config(), &done))
}

/// The items in the order `order` asks (`array_select_keys($items,
/// $key_order) + $items`): the listed ones first, each once, by ID or
/// builtin key, then the others.
fn reordered<'a>(items: &'a [MenuItem], order: &[String]) -> Vec<&'a MenuItem> {
    let mut picked: Vec<usize> = Vec::new();
    for key in order {
        let found = items.iter().position(|item| match item.id {
            Some(id) => id.to_string() == *key,
            None => item.builtin_key.as_deref() == Some(key.as_str()),
        });
        if let Some(index) = found
            && !picked.contains(&index)
        {
            picked.push(index);
        }
    }
    let rest = (0..items.len()).filter(|index| !picked.contains(index));
    let all: Vec<usize> = picked.iter().copied().chain(rest).collect();
    all.into_iter().map(|index| &items[index]).collect()
}

/// `reorder/<mode>/`.
async fn reorder_items<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (menu, mode): (MenuRef<'_>, &str),
    (method, uri, headers, body): (Method, Uri, HeaderMap, Bytes),
) -> Result<Response, PageError> {
    // The route names the mode: "Edit Menu", which PHP selects, takes it,
    // and menus without one (projects) select nothing.
    let mode = custom_or_global(mode)?;
    let engine = Engine::load(state, viewer, menu).await?;
    let modes = engine.modes();
    if modes.is_empty() {
        // Without an edit mode, PHP requires editing the object, which the
        // viewer can't (or they would have the global mode).
        return Err(PageError::PolicyDenied);
    }
    if !modes.contains(&mode) {
        return Err(PageError::NotFound);
    }
    let request = LoginRequest::new(method, uri, headers, &body);
    // `validateCSRF()`: PHP's own page posts with Ajax.
    if !request.is_post() {
        return Err(PageError::Fallback("reorder requests which aren't posts"));
    }
    if request.exists("__ajax__") || request.exists("__wflow__") {
        return Err(PageError::Fallback("a workflow request"));
    }
    let token = request.str("__csrf__").unwrap_or_default();
    if !viewer.is_valid_csrf_token(token, state.now())? {
        return Err(PageError::Fallback("invalid CSRF tokens"));
    }
    require_writes(state)?;
    let order = request
        .str("order")
        .map(project_edit::str_list)
        .unwrap_or_default();
    let items = engine.load_items(state, mode).await?;
    for (position, item) in reordered(&items, &order).into_iter().enumerate() {
        let position = i64::try_from(position).unwrap_or(i64::MAX - 1) + 1;
        apply(state, viewer, item, Change::Order(position)).await?;
    }
    Ok(request.redirect(state.config(), &engine.configure_uri(Some(mode))))
}

/// The request parts the write routes read.
type Parts = (Method, Uri, HeaderMap, Bytes);

/// `/portal/view/{id}/hide/{item}/`, and the same of other menus.
pub(crate) async fn hide_portal<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path((id, item)): Path<(String, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let parts: Parts = (method, uri, headers, body);
    hide(
        state.as_ref(),
        &viewer,
        (MenuRef::Portal(&id), &item),
        parts,
    )
    .await
}

/// `/project/{id}/item/hide/{item}/`.
pub(crate) async fn hide_project<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path((id, item)): Path<(String, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let parts: Parts = (method, uri, headers, body);
    hide(
        state.as_ref(),
        &viewer,
        (MenuRef::Project(&id), &item),
        parts,
    )
    .await
}

/// `/home/menu/hide/{item}/`.
pub(crate) async fn hide_home<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path(item): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let parts: Parts = (method, uri, headers, body);
    hide(state.as_ref(), &viewer, (MenuRef::Home, &item), parts).await
}

/// `/favorites/menu/hide/{item}/`.
pub(crate) async fn hide_favorites<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path(item): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let parts: Parts = (method, uri, headers, body);
    hide(state.as_ref(), &viewer, (MenuRef::Favorites, &item), parts).await
}

/// `/portal/view/{id}/default/{item}/`.
pub(crate) async fn default_portal<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path((id, item)): Path<(String, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let parts: Parts = (method, uri, headers, body);
    make_default(
        state.as_ref(),
        &viewer,
        (MenuRef::Portal(&id), &item),
        parts,
    )
    .await
}

/// `/project/{id}/item/default/{item}/`.
pub(crate) async fn default_project<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path((id, item)): Path<(String, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let parts: Parts = (method, uri, headers, body);
    make_default(
        state.as_ref(),
        &viewer,
        (MenuRef::Project(&id), &item),
        parts,
    )
    .await
}

/// `/home/menu/default/{item}/`: the home menu doesn't pin (404).
pub(crate) async fn default_home<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path(item): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let parts: Parts = (method, uri, headers, body);
    make_default(state.as_ref(), &viewer, (MenuRef::Home, &item), parts).await
}

/// `/favorites/menu/default/{item}/`: the favorites menu doesn't pin.
pub(crate) async fn default_favorites<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path(item): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let parts: Parts = (method, uri, headers, body);
    make_default(state.as_ref(), &viewer, (MenuRef::Favorites, &item), parts).await
}

/// `/portal/view/{id}/reorder/{mode}/`.
pub(crate) async fn reorder_portal<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path((id, mode)): Path<(String, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let parts: Parts = (method, uri, headers, body);
    reorder_items(
        state.as_ref(),
        &viewer,
        (MenuRef::Portal(&id), &mode),
        parts,
    )
    .await
}

/// `/project/{id}/item/reorder/{mode}/`.
pub(crate) async fn reorder_project<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path((id, mode)): Path<(String, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let parts: Parts = (method, uri, headers, body);
    reorder_items(
        state.as_ref(),
        &viewer,
        (MenuRef::Project(&id), &mode),
        parts,
    )
    .await
}

/// `/home/menu/reorder/{mode}/`.
pub(crate) async fn reorder_home<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path(mode): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let parts: Parts = (method, uri, headers, body);
    reorder_items(state.as_ref(), &viewer, (MenuRef::Home, &mode), parts).await
}

/// `/favorites/menu/reorder/{mode}/`.
pub(crate) async fn reorder_favorites<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path(mode): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let parts: Parts = (method, uri, headers, body);
    reorder_items(state.as_ref(), &viewer, (MenuRef::Favorites, &mode), parts).await
}

#[cfg(test)]
mod tests {
    use phab_core::Phid;

    use super::*;

    fn item(id: Option<i64>, builtin: Option<&str>) -> MenuItem {
        MenuItem {
            id,
            phid: None,
            profile_phid: Phid::new("PHID-PRTL-1"),
            menu_item_key: menu::LINK.to_owned(),
            builtin_key: builtin.map(str::to_owned),
            order: None,
            visibility: menu::VISIBLE.to_owned(),
            properties: serde_json::Map::new(),
            custom_phid: None,
            is_head: false,
            is_tail: false,
        }
    }

    #[test]
    fn reorders_like_array_select_keys() {
        let items = [
            item(Some(3), None),
            item(None, Some("tail")),
            item(Some(7), Some("manage")),
            item(Some(9), None),
        ];
        let order: Vec<String> = ["9", "manage", "tail", "9", "x", "3"]
            .iter()
            .map(|key| (*key).to_owned())
            .collect();
        let ids: Vec<String> = reordered(&items, &order)
            .iter()
            .map(|item| item.identifier())
            .collect();
        // Stored builtins go by ID, not by builtin key.
        assert_eq!(ids, ["9", "tail", "3", "7"]);
    }

    #[test]
    fn casts_keys_like_php() {
        assert_eq!(php_int("12"), 12);
        assert_eq!(php_int("12abc"), 12);
        assert_eq!(php_int("manage"), 0);
    }
}
