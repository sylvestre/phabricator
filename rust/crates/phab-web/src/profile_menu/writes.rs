//! The actions which change items: `hide/<item>/` deletes a stored item
//! or disables (enables) a builtin one (`buildItemHideContent()`),
//! `default/<item>/` pins an item on menus which pin
//! (`buildItemDefaultContent()`, `adjustDefault()`), and
//! `reorder/{global|custom}/` saves the order of the items
//! (`buildItemReorderContent()`). The dialogs are PHP's; the posts write
//! as `PhabricatorProfileMenuEditor` does, with a web content source
//! ([`menu::apply()`]).
//!
//! Workflow (Ajax) requests, which PHP's configure page makes (its
//! actions are workflow links, its drag-and-drop reordering a
//! `JX.Workflow` post), get PHP's JSON ([`workflow`]), and the dialogs
//! of other requests in the Phabricator style PHP's page.
//!
//! Left to PHP (`421`, before writing): posts without a valid CSRF token,
//! Quicksand requests, read-only installs, and menus with items of types
//! not ported.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::Response;
use phab_app_dashboard::menu::{self, Change, MenuItem, Mode};
use phab_db::editor::WEB_SOURCE;

use super::configure::custom_or_global;
use super::{Engine, MenuRef, Owner, resolve, select_edit_item};
use crate::error::PageError;
use crate::login::request::LoginRequest;
use crate::phui::Resources;
use crate::phui::page::Application;
use crate::phui::views::{Crumb, Dialog as PhuiDialog};
use crate::state::WebState;
use crate::style::Style;
use crate::viewer::WebUser;
use crate::{project_edit, workflow};

/// Home as the chrome of its controller's dialog pages, whose titles
/// name no application.
pub(super) const HOME_DIALOG: Application = Application {
    name: "",
    glyph: "",
    ..crate::home_page::HOME
};

/// `PhabricatorFavoritesApplication`.
const FAVORITES_APPLICATION: Application = Application {
    class: "PhabricatorFavoritesApplication",
    name: "Favorites",
    icon: "fa-bookmark",
    glyph: "",
    searchable: false,
    help: &[],
};

/// Favorites as the chrome of its controller's dialog pages.
const FAVORITES_DIALOG: Application = Application {
    name: "",
    ..FAVORITES_APPLICATION
};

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
        // After the navigation, like the checks of the actions.
        return Err(not_found_after_navigation(&engine, &items));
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

/// Shows `dialog`, which posts to the page and cancels to `cancel`.
/// Nothing is written before it. Ajax (workflow) requests get PHP's
/// standalone dialog as JSON, other requests in the Phabricator style
/// PHP's page with the controller's crumbs, and the modern style its own
/// dialog.
async fn dialog<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (engine, items, request): (&Engine, &[MenuItem], &LoginRequest),
    (title, paragraph, submit): Dialog,
    cancel: String,
) -> Result<Response, PageError> {
    let uri = request.uri.clone();
    let headers = request.headers();
    let style = Style::from_headers(headers);
    if workflow::is_quicksand(request) {
        return Err(PageError::Fallback("Quicksand requests"));
    }
    let phui_dialog = || {
        crate::project_edit_page::new_dialog(
            title,
            uri.path(),
            vec![paragraph.to_owned()],
            submit,
            cancel.clone(),
        )
    };
    if workflow::is_ajax(request) {
        let resources = workflow::resources(state, viewer, request).await?;
        let resources = navigation_resources(resources, engine, items);
        return workflow::dialog_in(state, viewer, request, resources, &phui_dialog());
    }
    if style == Style::Phabricator {
        let resources = navigation_resources(Resources::new(0), engine, items);
        return controller_dialog_page(state, viewer, headers, (engine, resources), &phui_dialog())
            .await;
    }
    Ok(crate::style::unwritten(project_edit::dialog(
        state,
        viewer,
        &uri,
        (title, vec![paragraph], submit),
        Vec::new(),
        cancel,
    )))
}

/// A dialog as the page of the menu's controller
/// (`PhabricatorController::willSendResponse()`): its crumbs
/// (`buildApplicationCrumbs()`) then the dialog's title.
async fn controller_dialog_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    (engine, resources): (&Engine, Resources),
    dialog: &PhuiDialog,
) -> Result<Response, PageError> {
    let (chrome, crumbs) = chrome_and_crumbs(engine)?;
    crate::revision_edit_page::application_dialog_page_in(
        state,
        viewer,
        headers,
        (resources, dialog),
        (chrome, crumbs),
        None,
    )
    .await
}

/// The menu controller's chrome and crumbs (`buildApplicationCrumbs()`).
pub(super) fn chrome_and_crumbs(
    engine: &Engine,
) -> Result<(&'static Application, Vec<Crumb>), PageError> {
    // The application's crumb, to its base URI.
    let crumb = |application: &Application, href: &str| Crumb {
        name: application.name.to_owned(),
        href: Some(href.to_owned()),
        icon: Some(application.icon.to_owned()),
    };
    let (chrome, crumbs) = match &engine.owner {
        Owner::Project(project) => {
            if project.parent_phid.is_some() {
                return Err(PageError::Fallback("the crumbs of subprojects"));
            }
            let crumbs = vec![
                crumb(&crate::project_search::PROJECTS, "/project/"),
                Crumb {
                    name: project.name.clone(),
                    href: Some(format!("/project/profile/{}/", project.id)),
                    icon: None,
                },
            ];
            (&crate::project_edit_page::PROJECTS_DIALOG, crumbs)
        }
        Owner::Home => (&HOME_DIALOG, vec![crumb(&crate::home_page::HOME, "/home/")]),
        Owner::Favorites => (
            &FAVORITES_DIALOG,
            vec![crumb(&FAVORITES_APPLICATION, "/favorites/")],
        ),
        // `PhabricatorDashboardPortalController`'s "Portals" crumb, then
        // the portal's (`PhabricatorDashboardPortalViewController`).
        Owner::Portal(portal) => (
            &crate::dashboards::phabricator::DASHBOARDS_DIALOG,
            vec![
                Crumb {
                    name: "Portals".to_owned(),
                    href: Some("/portal/".to_owned()),
                    icon: Some("fa-compass".to_owned()),
                },
                Crumb {
                    name: portal.name.clone(),
                    href: Some(portal.uri()),
                    icon: None,
                },
            ],
        ),
    };
    Ok((chrome, crumbs))
}

/// `result`, an invalid CSRF token being the exception of the menu's
/// controller, once `buildResponse()` built the navigation (its
/// resources). The crumbs Rust doesn't draw leave the page to PHP.
pub(super) async fn in_menu_controller<S: WebState, T>(
    state: &S,
    engine: &Engine,
    result: Result<T, PageError>,
) -> Result<T, PageError> {
    let Err(PageError::InvalidCsrf(None)) = result else {
        return result;
    };
    let Ok((application, crumbs)) = chrome_and_crumbs(engine) else {
        return Err(PageError::InvalidCsrf(None));
    };
    let required = if matches!(engine.owner, Owner::Project(_)) {
        navigation_required(engine, &engine.load_items(state, Mode::Combined).await?)
    } else {
        &[]
    };
    Err(PageError::InvalidCsrf(Some(Box::new(
        crate::error_pages::Controller {
            application,
            crumbs,
            required,
            crumb_actions: Vec::new(),
        },
    ))))
}

/// What building the menu's navigation (`newNavigationView()`, which
/// `buildResponse()` does before any action) requires: the CSS of
/// profile pictures, for a project menu whose picture shows.
pub(super) fn navigation_resources(
    mut resources: Resources,
    engine: &Engine,
    items: &[MenuItem],
) -> Resources {
    for name in navigation_required(engine, items) {
        resources.require(name);
    }
    resources
}

/// The resources the navigation of `items` requires
/// (`newNavigationView()`): a project's picture.
fn navigation_required(engine: &Engine, items: &[MenuItem]) -> &'static [&'static str] {
    let has_picture = items
        .iter()
        .any(|item| item.menu_item_key == "project.picture" && !item.is_disabled());
    if matches!(engine.owner, Owner::Project(_)) && has_picture {
        &["people-picture-menu-item-css"]
    } else {
        &[]
    }
}

/// PHP's 404 once `buildResponse()` built the navigation of the menu's
/// combined items, which required their resources.
pub(super) fn not_found_after_navigation(engine: &Engine, items: &[MenuItem]) -> PageError {
    match navigation_required(engine, items) {
        [] => PageError::NotFound,
        required => PageError::NotFoundRequiring(required),
    }
}

/// [`not_found_after_navigation()`], loading the combined items.
pub(super) async fn not_found_loading_navigation<S: WebState>(
    state: &S,
    engine: &Engine,
) -> PageError {
    if !matches!(engine.owner, Owner::Project(_)) {
        return PageError::NotFound;
    }
    match engine.load_items(state, Mode::Combined).await {
        Ok(items) => not_found_after_navigation(engine, &items),
        Err(error) => error,
    }
}

/// The answer to a post which wrote: a redirect to `done`, as JSON to
/// Ajax requests.
async fn written<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (engine, items, request): (&Engine, &[MenuItem], LoginRequest),
    done: &str,
) -> Result<Response, PageError> {
    if workflow::is_ajax(&request) || workflow::is_quicksand(&request) {
        let resources = workflow::redirect_resources(state, viewer, &request).await?;
        let resources = navigation_resources(resources, engine, items);
        return workflow::redirect_in(state, &request, &resources, Some(done));
    }
    Ok(request.redirect(state.config(), done))
}

/// What a dialog route accepts as its post (`isFormPost()`): a post with
/// an invalid CSRF token is PHP's exception page. What the answer of an
/// Ajax or Quicksand post (the redirect as JSON) needs is checked before
/// the route writes.
async fn form_post<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
) -> Result<bool, PageError> {
    if !workflow::is_form_post(request) {
        return Ok(false);
    }
    if workflow::is_quicksand(request) && !workflow::has_valid_csrf(state, viewer, request)? {
        return Err(PageError::Fallback(
            "Quicksand requests with an invalid CSRF token",
        ));
    }
    workflow::validate_csrf(state, viewer, request)?;
    if workflow::is_ajax(request) || workflow::is_quicksand(request) {
        workflow::redirect_resources(state, viewer, request).await?;
    }
    Ok(true)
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
    let request = LoginRequest::new(method, uri, headers, &body);
    let done = engine.configure_uri(mode);
    if !item.can_hide() {
        let mandatory = (
            "Mandatory Item",
            "This menu item is very important, and can not be disabled.",
            None,
        );
        return dialog(state, viewer, (&engine, &items, &request), mandatory, done).await;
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
    if !in_menu_controller(state, &engine, form_post(state, viewer, &request).await).await? {
        return dialog(state, viewer, (&engine, &items, &request), content, done).await;
    }
    require_writes(state)?;
    match (change, item.id) {
        (Some(change), _) => apply(state, viewer, item, change).await?,
        (None, Some(id)) => menu::delete(state.database(), id).await?,
        // Only stored items have no builtin key.
        (None, None) => return Err(PageError::NotFound),
    }
    written(state, viewer, (&engine, &items, request), &done).await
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
        return Err(not_found_after_navigation(&engine, &items));
    }
    let item = &items[index];
    if !engine.can_edit_item(viewer, item) {
        return Err(PageError::PolicyDenied);
    }
    let request = LoginRequest::new(method, uri, headers, &body);
    let done = engine.configure_uri(mode);
    let resolved = resolve(state, viewer, &engine, &[item]).await?;
    if !resolved[0].can_make_default {
        let refused = (
            "Not Defaultable",
            "This item can not be set as the default item. This is usually because the item \
             has no page of its own, or links to an external page.",
            None,
        );
        return dialog(state, viewer, (&engine, &items, &request), refused, done).await;
    }
    if item.is_default() {
        let already = (
            "Already Default",
            "This item is already set as the default item for this menu.",
            None,
        );
        return dialog(state, viewer, (&engine, &items, &request), already, done).await;
    }
    if !in_menu_controller(state, &engine, form_post(state, viewer, &request).await).await? {
        let content = (
            "Make Default",
            "Set this item as the default for this menu? Users arriving on this page will be \
             shown the content of this item by default.",
            Some("Make Default"),
        );
        return dialog(state, viewer, (&engine, &items, &request), content, done).await;
    }
    require_writes(state)?;
    adjust_default(state, viewer, &engine, &item.identifier()).await?;
    written(state, viewer, (&engine, &items, request), &done).await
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
    let parsed = custom_or_global(mode);
    let engine = Engine::load(state, viewer, menu).await?;
    let modes = engine.modes();
    let mode = match parsed {
        // Without an edit mode, PHP requires editing the object, which
        // the viewer can't (or they would have the global mode).
        Ok(_) if modes.is_empty() => return Err(PageError::PolicyDenied),
        Err(error) if modes.is_empty() => return Err(error),
        Ok(mode) if modes.contains(&mode) => mode,
        // Checked once the navigation is built.
        _ => return Err(not_found_loading_navigation(state, &engine).await),
    };
    let request = LoginRequest::new(method, uri, headers, &body);
    // `validateCSRF()`: PHP's own page posts with `JX.Workflow`, the
    // token in a header.
    if !request.is_post() {
        return Err(PageError::Fallback("reorder requests which aren't posts"));
    }
    if workflow::is_quicksand(&request) {
        return Err(PageError::Fallback("a workflow request"));
    }
    workflow::validate_csrf(state, viewer, &request)?;
    if workflow::is_ajax(&request) {
        workflow::resources(state, viewer, &request).await?;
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
    let combined = engine.load_items(state, Mode::Combined).await?;
    written(
        state,
        viewer,
        (&engine, &combined, request),
        &engine.configure_uri(Some(mode)),
    )
    .await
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
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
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
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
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
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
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
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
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
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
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
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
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
