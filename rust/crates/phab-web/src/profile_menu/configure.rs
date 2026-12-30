//! The `configure` action: `configure/` lists the edit modes the viewer
//! may use (`buildMenuEditModeContent()`), or redirects to the only one;
//! `configure/{global|custom}/` lists the items of a mode
//! (`buildItemConfigureContent()`), with their actions and the item types
//! the menu takes. A mode the viewer may not use shows the modes page, as
//! PHP does.
//!
//! PHP reorders the items by dragging them; the Rust list moves an item
//! up or down with a form posting the new order to `reorder/<mode>/`.

use std::sync::Arc;

use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use phab_app_dashboard::menu::{self, MenuItem, Mode};
use phab_core::Config;

use super::{Engine, MenuRef, Owner, resolve};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::state::WebState;
use crate::style::Style;
use crate::system::{Body, Item, Link, List, PageBuilder, Section};
use crate::viewer::WebUser;

/// `AphrontRedirectResponse` to a local path.
pub(crate) fn redirect(config: &Config, path: &str) -> Response {
    let location = config.uri(path).unwrap_or_else(|_| path.to_owned());
    let mut response = StatusCode::FOUND.into_response();
    if let Ok(value) = HeaderValue::from_str(&location) {
        response.headers_mut().insert(header::LOCATION, value);
    }
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// The `{global|custom}` part of a route: other values match no route.
pub(crate) fn custom_or_global(key: &str) -> Result<Mode, PageError> {
    Mode::from_key(key).ok_or(PageError::NotFound)
}

/// `buildMenuEditModeContent()`.
fn modes_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    engine: &Engine,
    uri: &Uri,
) -> Result<Response, PageError> {
    let modes = engine.modes();
    match modes.as_slice() {
        [] => return Err(PageError::NotFound),
        [mode] => {
            return Ok(redirect(
                state.config(),
                &engine.item_uri(&format!("configure/{}/", mode.key())),
            ));
        }
        _ => {}
    }
    let item = |name: &str, path: &str, icon: &str, text: &str| Item {
        name: name.to_owned(),
        uri: Some(engine.item_uri(path)),
        icon: Some(icon.to_owned()),
        attributes_html: vec![escape(text)],
        ..Item::default()
    };
    let items = vec![
        item(
            "Personal Menu Items",
            "configure/custom/",
            "fa-user",
            "Edit the menu for your personal account.",
        ),
        item(
            "Global Menu Items",
            "configure/global/",
            "fa-globe",
            "Edit the global default menu for all users.",
        ),
    ];
    Ok(PageBuilder::new("Manage Menu")
        .title("Configure Menu")
        .icon("fa-list")
        .section(Section::untitled(Body::List(List {
            items,
            empty: String::new(),
        })))
        .build(state, viewer, uri)
        .into_response())
}

/// The item types the menu takes (`canAddToObject()`), in class order:
/// their keys, names and icons.
pub(super) fn addable_types(engine: &Engine) -> Vec<(&'static str, &'static str, &'static str)> {
    let mut types = vec![
        ("application", "Application", "fa-globe"),
        (menu::DASHBOARD, "Dashboard", "fa-dashboard"),
        (menu::DIVIDER, "Divider", "fa-minus"),
        ("editengine", "Form", "fa-plus"),
        (menu::LABEL, "Label", "fa-tag"),
        (menu::LINK, "Link", "fa-link"),
    ];
    if matches!(engine.owner, Owner::Home) {
        types.push(("motivator", "Motivator", "fa-coffee"));
    }
    types.push(("project", "Project", "fa-briefcase"));
    types
}

/// The key the reorder route knows an item by (`nonempty($id,
/// $builtin_key)`).
fn order_key(item: &MenuItem) -> String {
    item.identifier()
}

/// A form posting `order` to the reorder route.
fn move_form(
    engine: &Engine,
    viewer: &WebUser,
    mode: Mode,
    order: &[String],
    text: &str,
) -> String {
    format!(
        "<form class=\"hm-inline\" method=\"post\" action=\"{}\"><input type=\"hidden\" \
         name=\"__csrf__\" value=\"{}\"><input type=\"hidden\" name=\"__form__\" value=\"1\">\
         <input type=\"hidden\" name=\"order\" value=\"{}\"><button type=\"submit\" \
         class=\"hm-button\">{}</button></form>",
        escape(&engine.item_uri(&format!("reorder/{}/", mode.key()))),
        escape(&viewer.csrf_token),
        escape(&order.join(",")),
        escape(text)
    )
}

/// An action link of an item, or its disabled text.
fn action(uri: &str, icon: &str, text: &str, disabled: bool) -> String {
    if disabled {
        format!(
            "<span class=\"hm-disabled\" aria-disabled=\"true\"><span class=\"fa {icon}\" \
             aria-hidden=\"true\"></span> {}</span>",
            escape(text)
        )
    } else {
        format!(
            "<a href=\"{}\"><span class=\"fa {icon}\" aria-hidden=\"true\"></span> {}</a>",
            escape(uri),
            escape(text)
        )
    }
}

/// `buildItemConfigureContent()` of the items of `mode`.
#[allow(clippy::too_many_lines)]
async fn list_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    engine: &Engine,
    mode: Mode,
    uri: &Uri,
) -> Result<Response, PageError> {
    let items = engine.load_items(state, mode).await?;
    let refs: Vec<&MenuItem> = items.iter().collect();
    let resolved = resolve(state, viewer, engine, &refs).await?;
    // The items which move: neither head nor tail, editable.
    let movable: Vec<usize> = (0..items.len())
        .filter(|&index| {
            let item = &items[index];
            engine.can_edit_item(viewer, item) && !item.is_head && !item.is_tail
        })
        .collect();
    let order: Vec<String> = movable
        .iter()
        .map(|&index| order_key(&items[index]))
        .collect();

    let mut list = Vec::new();
    for (index, (item, resolved)) in items.iter().zip(&resolved).enumerate() {
        let mut name = resolved.name.clone();
        if name.trim().is_empty() {
            name = format!("Untitled \"{}\" Item", resolved.type_name);
        }
        let mut attributes = vec![escape(resolved.type_name)];
        let mut href = None;
        if engine.can_edit_item(viewer, item) {
            let key = order_key(item);
            if engine.is_pinnable() {
                let default_uri = engine.item_uri(&format!("default/{key}/"));
                if item.is_default() {
                    attributes.push(action(
                        &default_uri,
                        "fa-thumb-tack green",
                        "Current Default",
                        false,
                    ));
                } else if resolved.can_make_default {
                    attributes.push(action(&default_uri, "fa-thumb-tack", "Make Default", false));
                }
            }
            href = Some(if item.id.is_some() {
                engine.item_uri(&format!("edit/{key}/"))
            } else {
                engine.item_uri(&format!("builtin/{key}/"))
            });
            let (icon, text) = if item.is_disabled() {
                ("fa-plus", "Enable")
            } else if item.builtin_key.is_some() {
                ("fa-times", "Disable")
            } else {
                ("fa-times", "Delete")
            };
            attributes.push(action(
                &engine.item_uri(&format!("hide/{key}/")),
                icon,
                text,
                !item.can_hide(),
            ));
            if let Some(position) = movable.iter().position(|&moving| moving == index) {
                if position > 0 {
                    let mut moved = order.clone();
                    moved.swap(position - 1, position);
                    attributes.push(move_form(engine, viewer, mode, &moved, "Move Up"));
                }
                if position + 1 < movable.len() {
                    let mut moved = order.clone();
                    moved.swap(position, position + 1);
                    attributes.push(move_form(engine, viewer, mode, &moved, "Move Down"));
                }
            }
        }
        list.push(Item {
            name,
            uri: href,
            icon: resolved.type_icon.map(str::to_owned),
            attributes_html: attributes,
            disabled: item.is_disabled(),
            ..Item::default()
        });
    }

    let mut page = PageBuilder::new("Menu Items")
        .title("Configure Menu")
        .icon("fa-list");
    if engine.modes().len() > 1 {
        page = page.tag(match mode {
            Mode::Custom => "Personal",
            _ => "Global",
        });
    }
    if movable.len() > 1 {
        page = page.section(Section::untitled(Body::Notice(
            "Move items up or down to reorder them.".to_owned(),
        )));
    }
    page = page.section(Section::new(
        "Current Menu Items",
        Body::List(List {
            items: list,
            empty: "This menu currently has no items.".to_owned(),
        }),
    ));
    page = page.side(Link::new("Add New Menu Item...", "").inactive(true));
    for (key, name, icon) in addable_types(engine) {
        page = page.side(
            Link::new(name, engine.item_uri(&format!("new/{}/{key}/", mode.key()))).icon(icon),
        );
    }
    page = page.side(Link::new("Documentation", "").inactive(true));
    page = page.side(
        Link::new(
            "Profile Menu User Guide",
            crate::diffusion::manage::doclink("Profile Menu User Guide"),
        )
        .icon("fa-book"),
    );
    Ok(page.build(state, viewer, uri).into_response())
}

/// The configure action of `menu`, in `mode` if the route names one.
async fn configure<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (menu, mode): (MenuRef<'_>, Option<&str>),
    (uri, query, style, headers): (&Uri, Option<&str>, Style, &HeaderMap),
) -> Result<Response, PageError> {
    let mode = mode.map(custom_or_global).transpose()?;
    if style == Style::Phabricator {
        return super::phabricator::configure_page(
            state,
            viewer,
            headers,
            (menu, mode),
            (uri, query),
        )
        .await;
    }
    let engine = Engine::load(state, viewer, menu).await?;
    match mode {
        Some(mode) if engine.modes().contains(&mode) => {
            list_page(state, viewer, &engine, mode, uri).await
        }
        _ => modes_page(state, viewer, &engine, uri),
    }
}

/// `GET /portal/view/{id}/configure/`.
pub(crate) async fn portal<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    Path(id): Path<String>,
    uri: Uri,
    style: Style,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Result<Response, PageError> {
    if viewer.is_anonymous() {
        return visitor_configure(state.as_ref(), &viewer, style, MenuRef::Portal(&id)).await;
    }
    configure(
        state.as_ref(),
        &viewer,
        (MenuRef::Portal(&id), None),
        (&uri, query.as_deref(), style, &headers),
    )
    .await
}

/// `GET /portal/view/{id}/configure/{mode}/`.
pub(crate) async fn portal_mode<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    Path((id, mode)): Path<(String, String)>,
    uri: Uri,
    style: Style,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Result<Response, PageError> {
    if viewer.is_anonymous() {
        custom_or_global(&mode)?;
        return visitor_configure(state.as_ref(), &viewer, style, MenuRef::Portal(&id)).await;
    }
    configure(
        state.as_ref(),
        &viewer,
        (MenuRef::Portal(&id), Some(&mode)),
        (&uri, query.as_deref(), style, &headers),
    )
    .await
}

/// `GET /project/{id}/item/configure/`.
pub(crate) async fn project<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path(id): Path<String>,
    uri: Uri,
    style: Style,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Result<Response, PageError> {
    configure(
        state.as_ref(),
        &viewer,
        (MenuRef::Project(&id), None),
        (&uri, query.as_deref(), style, &headers),
    )
    .await
}

/// `GET /project/{id}/item/configure/{mode}/`.
pub(crate) async fn project_mode<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path((id, mode)): Path<(String, String)>,
    uri: Uri,
    style: Style,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Result<Response, PageError> {
    configure(
        state.as_ref(),
        &viewer,
        (MenuRef::Project(&id), Some(&mode)),
        (&uri, query.as_deref(), style, &headers),
    )
    .await
}

/// `GET /home/menu/configure/`.
pub(crate) async fn home<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    uri: Uri,
    style: Style,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Result<Response, PageError> {
    if viewer.is_anonymous() {
        return visitor_configure(state.as_ref(), &viewer, style, MenuRef::Home).await;
    }
    configure(
        state.as_ref(),
        &viewer,
        (MenuRef::Home, None),
        (&uri, query.as_deref(), style, &headers),
    )
    .await
}

/// `GET /home/menu/configure/{mode}/`.
pub(crate) async fn home_mode<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    Path(mode): Path<String>,
    uri: Uri,
    style: Style,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Result<Response, PageError> {
    if viewer.is_anonymous() {
        custom_or_global(&mode)?;
        return visitor_configure(state.as_ref(), &viewer, style, MenuRef::Home).await;
    }
    configure(
        state.as_ref(),
        &viewer,
        (MenuRef::Home, Some(&mode)),
        (&uri, query.as_deref(), style, &headers),
    )
    .await
}

/// The "Configure Menu" of Home (`wip/logged-out-8`) or a portal
/// (`wip/dashboards-tail-3`) for a logged-out visitor of a public
/// install, who has no edit mode (`getViewerEditModes()`):
/// `buildMenuEditModeContent()`'s 404, whatever the route's mode, which
/// PHP shows visitors as users. The modern style's is the login page.
async fn visitor_configure<S: WebState>(
    state: &S,
    viewer: &WebUser,
    style: Style,
    menu: MenuRef<'_>,
) -> Result<Response, PageError> {
    if style != Style::Phabricator {
        viewer.require_logged_in()?;
    }
    // A portal no one has: its 404, which PHP shows visitors too.
    match Engine::load(state, viewer, menu).await {
        Ok(_) | Err(PageError::NotFound) => {}
        Err(error) => return Err(error),
    }
    crate::error_pages::shown_to_visitors(Err(PageError::NotFound))
}

/// `GET /favorites/menu/configure/`.
pub(crate) async fn favorites<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    uri: Uri,
    style: Style,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Result<Response, PageError> {
    configure(
        state.as_ref(),
        &viewer,
        (MenuRef::Favorites, None),
        (&uri, query.as_deref(), style, &headers),
    )
    .await
}

/// `GET /favorites/menu/configure/{mode}/`.
pub(crate) async fn favorites_mode<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path(mode): Path<String>,
    uri: Uri,
    style: Style,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Result<Response, PageError> {
    configure(
        state.as_ref(),
        &viewer,
        (MenuRef::Favorites, Some(&mode)),
        (&uri, query.as_deref(), style, &headers),
    )
    .await
}
