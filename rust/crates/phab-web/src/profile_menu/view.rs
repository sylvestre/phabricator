//! The `view` action (`buildResponse()` with `itemAction` `view`): the
//! menu, with the content of the item the route names or, without one,
//! of the default item. `/portal/view/<id>/` is a portal's default page;
//! `/portal/view/<id>/view/<item>/`, `/project/<id>/item/view/<item>/`,
//! `/home/menu/view/<item>/` and `/favorites/menu/view/<item>/` show an
//! item. Dashboards show their panels and the builtin home item the home
//! page; items with no page of their own (links, labels, the project's
//! items) show that there is nothing here, as PHP does. The "Manage
//! Portal" page stays with PHP.

use std::sync::Arc;

use askama::Template;
use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, Uri};
use axum::response::{IntoResponse, Response};
use phab_app_dashboard::menu::Mode;
use phab_app_differential::buckets::Bucket;

use super::{Engine, ItemContent, MenuRef, MenuView, Owner, default_candidates, resolve};
use crate::dashboards::{ColumnView, render_dashboard};
use crate::error::PageError;
use crate::response::Page;
use crate::shell::Shell;
use crate::state::WebState;
use crate::style::Style;
use crate::system::{Body, Section};
use crate::viewer::WebUser;

/// What the page shows next to the menu.
pub(crate) enum Content {
    /// A dashboard.
    Dashboard(Vec<ColumnView>),
    /// An empty state: its title and message.
    Empty(&'static str, &'static str),
    /// Nothing: the home menu adds its upload target to every item's
    /// content (`PhabricatorHomeProfileMenuEngine::buildItemViewContent()`),
    /// which is then never empty.
    Nothing,
    /// The sections of the home page.
    Sections(Vec<Section>),
}

#[derive(Template)]
#[template(path = "profile_menu.html")]
pub(crate) struct MenuPage {
    shell: Shell,
    icon: &'static str,
    name: String,
    archived: bool,
    heading: String,
    menu: Vec<MenuView>,
    content: Content,
}

/// The page of `menu` with the content of `item_id`, or of the default
/// item.
async fn render<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (menu, item_id): (MenuRef<'_>, Option<&str>),
    uri: &Uri,
) -> Result<Page<MenuPage>, PageError> {
    let engine = Engine::load(state, viewer, menu).await?;
    let items = engine.load_items(state, Mode::Combined).await?;
    // Disabled items build no views.
    let items: Vec<_> = items.iter().filter(|item| !item.is_disabled()).collect();
    let resolved = resolve(state, viewer, &engine, &items).await?;

    let selected = match item_id {
        // `getViewsWithItemIdentifier()`: the first view whose item matches.
        Some(identifier) => (0..items.len()).find(|&index| {
            resolved[index].view.is_some() && items[index].matches_identifier(identifier)
        }),
        None => default_candidates(&engine, &items, &resolved)
            .first()
            .copied(),
    };

    // `getHighlightedItemKey()`: a link to the page itself wins over the
    // selected item.
    let current = uri.path_and_query().map_or("/", |path| path.as_str());
    let matching: Vec<usize> = (0..items.len())
        .filter(|&index| {
            resolved[index]
                .view
                .as_ref()
                .and_then(MenuView::uri)
                .is_some_and(|view_uri| view_uri == current)
        })
        .collect();
    let highlighted = match selected {
        Some(index) if matching.contains(&index) || matching.is_empty() => Some(index),
        _ => matching.first().copied(),
    };

    let (heading, content) = match selected {
        Some(index) => {
            let content = match &resolved[index].content {
                ItemContent::Nothing if matches!(engine.owner, Owner::Home) => Content::Nothing,
                ItemContent::Nothing => Content::Empty("Empty", "There is nothing here."),
                // `PhabricatorDashboardProfileMenuItem::newPageContent()`.
                ItemContent::Dashboard(None) => Content::Empty(
                    "Invalid Dashboard",
                    "This dashboard is invalid and could not be loaded.",
                ),
                ItemContent::Dashboard(Some(dashboard)) if dashboard.is_archived() => {
                    Content::Empty("Archived Dashboard", "This dashboard has been archived.")
                }
                ItemContent::Dashboard(Some(dashboard)) => Content::Dashboard(
                    render_dashboard(state, &viewer.user.viewer(), dashboard, false).await?,
                ),
                ItemContent::Home => Content::Sections(
                    crate::system::home::sections(state, viewer, Bucket::RequiredAction).await?,
                ),
                ItemContent::ManagePortal => {
                    return Err(PageError::Fallback("the \"Manage Portal\" page"));
                }
            };
            (resolved[index].name.clone(), content)
        }
        None => (
            "Empty".to_owned(),
            Content::Empty("No Content", "No visible menu items can render content."),
        ),
    };

    let mut views = Vec::new();
    for (index, resolved) in resolved.into_iter().enumerate() {
        if let Some(mut view) = resolved.view {
            if highlighted == Some(index) {
                view.select();
            }
            views.push(view);
        }
    }
    let (icon, archived) = match &engine.owner {
        Owner::Portal(portal) => ("fa-compass", portal.status == "archived"),
        Owner::Project(project) => ("fa-briefcase", project.is_archived()),
        Owner::Home => ("fa-home", false),
        Owner::Favorites => ("fa-star", false),
    };
    Ok(Page(MenuPage {
        shell: Shell::for_user(state.config(), viewer, &heading, current),
        icon,
        name: engine.name(),
        archived,
        heading,
        menu: views,
        content,
    }))
}

/// `/` in the modern style when the home menu has stored items (the
/// administrators' or the viewer's): the menu and its default item, as
/// `/home/menu/view/` draws them.
pub(crate) async fn customized_home<S: WebState>(
    state: &S,
    viewer: &WebUser,
    uri: &Uri,
) -> Result<Response, PageError> {
    render(state, viewer, (MenuRef::Home, None), uri)
        .await
        .map(IntoResponse::into_response)
}

/// The page of `menu` in either style.
async fn page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (style, headers): (Style, &HeaderMap),
    menu: (MenuRef<'_>, Option<&str>),
    (uri, query): (&Uri, Option<&str>),
) -> Result<Response, PageError> {
    if style == Style::Phabricator {
        return super::phabricator::item_page(state, viewer, headers, menu, (uri, query)).await;
    }
    render(state, viewer, menu, uri)
        .await
        .map(IntoResponse::into_response)
}

/// `GET /portal/view/{id}/`: public (`PhabricatorDashboardPortalViewController`),
/// for logged-out visitors in the Phabricator style.
pub(crate) async fn portal<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    (style, headers): (Style, HeaderMap),
    Path(id): Path<String>,
    RawQuery(query): RawQuery,
    uri: Uri,
) -> Result<Response, PageError> {
    if style != Style::Phabricator {
        viewer.require_logged_in()?;
    }
    let menu = (MenuRef::Portal(&id), None);
    page(
        state.as_ref(),
        &viewer,
        (style, &headers),
        menu,
        (&uri, query.as_deref()),
    )
    .await
}

/// `GET /portal/view/{id}/view/{item}/`: public, as the portal's page.
pub(crate) async fn portal_item<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    (style, headers): (Style, HeaderMap),
    Path((id, item)): Path<(String, String)>,
    RawQuery(query): RawQuery,
    uri: Uri,
) -> Result<Response, PageError> {
    if style != Style::Phabricator {
        viewer.require_logged_in()?;
    }
    let menu = (MenuRef::Portal(&id), Some(item.as_str()));
    page(
        state.as_ref(),
        &viewer,
        (style, &headers),
        menu,
        (&uri, query.as_deref()),
    )
    .await
}

/// `GET /project/{id}/item/view/{item}/`.
pub(crate) async fn project_item<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    (style, headers): (Style, HeaderMap),
    Path((id, item)): Path<(String, String)>,
    RawQuery(query): RawQuery,
    uri: Uri,
) -> Result<Response, PageError> {
    let menu = (MenuRef::Project(&id), Some(item.as_str()));
    page(
        state.as_ref(),
        &viewer,
        (style, &headers),
        menu,
        (&uri, query.as_deref()),
    )
    .await
}

/// `GET /home/menu/view/{item}/`: public (`PhabricatorHomeMenuItemController`),
/// for logged-out visitors in the Phabricator style, as the home page.
pub(crate) async fn home_item<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    (style, headers): (Style, HeaderMap),
    Path(item): Path<String>,
    RawQuery(query): RawQuery,
    uri: Uri,
) -> Result<Response, PageError> {
    if style != Style::Phabricator {
        viewer.require_logged_in()?;
    }
    let menu = (MenuRef::Home, Some(item.as_str()));
    page(
        state.as_ref(),
        &viewer,
        (style, &headers),
        menu,
        (&uri, query.as_deref()),
    )
    .await
}

/// `GET /favorites/`: the default item of the favorites menu in the
/// Phabricator style, the list of favorites in the modern one.
pub(crate) async fn favorites_home<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    (style, headers): (Style, HeaderMap),
    RawQuery(query): RawQuery,
    uri: Uri,
) -> Result<Response, PageError> {
    if style == Style::Phabricator {
        let menu = (MenuRef::Favorites, None);
        return super::phabricator::item_page(
            state.as_ref(),
            &viewer,
            &headers,
            menu,
            (&uri, query.as_deref()),
        )
        .await;
    }
    crate::favorites::show(State(state), viewer, uri)
        .await
        .map(IntoResponse::into_response)
}

/// `GET /favorites/menu/view/{item}/`.
pub(crate) async fn favorites_item<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    (style, headers): (Style, HeaderMap),
    Path(item): Path<String>,
    RawQuery(query): RawQuery,
    uri: Uri,
) -> Result<Response, PageError> {
    let menu = (MenuRef::Favorites, Some(item.as_str()));
    page(
        state.as_ref(),
        &viewer,
        (style, &headers),
        menu,
        (&uri, query.as_deref()),
    )
    .await
}
