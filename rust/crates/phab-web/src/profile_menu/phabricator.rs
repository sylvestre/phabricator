//! The `view` action of profile menus in the Phabricator style
//! (`PhabricatorProfileMenuEngine::buildResponse()`): a portal's default
//! page (`/portal/view/<id>/`) and the pages of the items of portals,
//! projects, the home menu and favorites, when the item is a dashboard
//! (`PhabricatorDashboardProfileMenuItem::newPageContent()`), rendered by
//! `PhabricatorDashboardRenderingEngine` without arrange mode.
//!
//! Menus without an item to show (none, or none matching the URI) show
//! `newNoContentView()`'s "No Content" in the "Empty" page.
//!
//! Items without page content (links, labels, applications...) show the
//! item's empty view ("Empty"; nothing on the home menu, whose content is
//! its upload target), archived and invalid dashboards theirs.
//!
//! The home menu's builtin home page item shows `PHUIHomeView`, as `/`.
//!
//! A portal's "Manage Portal" item shows its page (the portal's curtain
//! and timeline).
//!
//! Left to PHP (`421`): menus without any item, on top of what the dashboard, the
//! navigation and the chrome leave it (projects' pictures, subprojects).

use axum::http::{HeaderMap, Uri};
use axum::response::Response;
use phab_app_dashboard::menu::{self, MenuItem, Mode};

use super::{Engine, ItemContent, MenuRef, MenuView, Owner, Resolved, default_candidates, resolve};
use crate::error::PageError;
use crate::phui::page::{self, Application, Chrome, Page, SideNav};
use crate::phui::views::{
    Action, Crumb, Header, Icon, ListItem, ObjectBox, ObjectItem, ObjectList,
};
use crate::phui::{Resources, TagView};
use crate::state::WebState;
use crate::viewer::WebUser;

/// `PhabricatorFavoritesApplication`.
const FAVORITES: Application = Application {
    class: "PhabricatorFavoritesApplication",
    name: "Favorites",
    icon: "fa-bookmark",
    glyph: "",
    searchable: false,
    help: &[],
};

/// `PhabricatorDashboardApplication`, the portals'.
const PORTALS: Application = Application {
    class: "PhabricatorDashboardApplication",
    name: "Dashboards",
    icon: "fa-dashboard",
    glyph: "",
    searchable: false,
    help: &[],
};

fn crumb(name: &str, href: Option<String>, icon: Option<&str>) -> Crumb {
    Crumb {
        name: name.to_owned(),
        href,
        icon: icon.map(str::to_owned),
    }
}

/// The page of `menu` with the content of the item `item_id`, or of the
/// default item.
pub(crate) async fn item_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    menu: (MenuRef<'_>, Option<&str>),
    request: (&Uri, Option<&str>),
) -> Result<Response, PageError> {
    item_page_with_classes(state, viewer, headers, menu, request, Vec::new()).await
}

/// [`item_page()`] with the page classes of `addContentPageClass()` (the
/// home page's `phabricator-home` at `/`).
pub(crate) async fn item_page_with_classes<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    (menu, item_id): (MenuRef<'_>, Option<&str>),
    request: (&Uri, Option<&str>),
    classes: Vec<String>,
) -> Result<Response, PageError> {
    respond(
        state,
        viewer,
        headers,
        (menu, Act::View(item_id)),
        request,
        classes,
    )
    .await
}

/// The `configure` action of `menu` in the Phabricator style, in `mode`
/// if the route names one the viewer may use: the edit modes
/// (`buildMenuEditModeContent()`) or the items of the mode
/// (`buildItemConfigureContent()`).
pub(crate) async fn configure_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    (menu, mode): (MenuRef<'_>, Option<Mode>),
    request: (&Uri, Option<&str>),
) -> Result<Response, PageError> {
    respond(
        state,
        viewer,
        headers,
        (menu, Act::Configure(mode)),
        request,
        Vec::new(),
    )
    .await
}

/// The action of `buildResponse()`.
#[derive(Clone, Copy)]
enum Act<'a> {
    /// `view`, of the item the URI names or of the default one.
    View(Option<&'a str>),
    /// `configure`, of the edit mode the URI names.
    Configure(Option<Mode>),
}

#[expect(
    clippy::too_many_lines,
    reason = "PHP builds the response in one method, whose order the metadata follows"
)]
async fn respond<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    (menu, act): (MenuRef<'_>, Act<'_>),
    (uri, query): (&Uri, Option<&str>),
    classes: Vec<String>,
) -> Result<Response, PageError> {
    if let Some(reason) = page::unsupported_request(query) {
        return Err(PageError::Fallback(reason));
    }
    if query.is_some_and(|query| !query.is_empty()) {
        return Err(PageError::Fallback("a query string"));
    }
    let engine = Engine::load(state, viewer, menu).await?;
    let image = match &engine.owner {
        Owner::Project(project) => {
            if project.parent_phid.is_some() {
                return Err(PageError::Fallback("subprojects and milestones"));
            }
            if project.space_phid.is_some() {
                return Err(PageError::Fallback("projects in spaces"));
            }
            Some(
                crate::datasource::project_images(state, viewer, std::slice::from_ref(project))
                    .await?
                    .remove(&project.phid)
                    .ok_or(PageError::Fallback("a project image Rust can't find"))?,
            )
        }
        _ => None,
    };
    let items = engine.load_items(state, Mode::Combined).await?;
    // Disabled items build no views.
    let items: Vec<_> = items.iter().filter(|item| !item.is_disabled()).collect();
    let resolved = resolve(state, viewer, &engine, &items).await?;
    // `selectEditItem()` selects the "Edit Menu" item, which is
    // highlighted when it has a view.
    let item_id = match act {
        Act::View(item_id) => item_id,
        Act::Configure(_) => Some(menu::ITEM_MANAGE),
    };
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
        Some(selected) if matching.contains(&selected) || matching.is_empty() => Some(selected),
        _ => matching.first().copied(),
    };
    if resolved.iter().all(|resolved| resolved.view.is_none()) {
        // PHP adds an empty label to draw the menu.
        return Err(PageError::Fallback("a menu without items"));
    }
    if let Act::Configure(mode) = act {
        let modes = engine.modes();
        let mode = mode.filter(|mode| modes.contains(mode));
        if mode.is_none() {
            match modes.as_slice() {
                [] => return Err(PageError::NotFound),
                [only] => {
                    return Ok(super::configure::redirect(
                        state.config(),
                        &engine.item_uri(&format!("configure/{}/", only.key())),
                    ));
                }
                _ => {}
            }
        }
        let edit_items = match mode {
            Some(mode) => {
                let edit_items = engine.load_items(state, mode).await?;
                let refs: Vec<&MenuItem> = edit_items.iter().collect();
                let edit_resolved = resolve(state, viewer, &engine, &refs).await?;
                Some((mode, edit_items, edit_resolved))
            }
            None => None,
        };
        let chrome = Chrome::load(state, viewer, headers).await?;
        let mut resources = Resources::new(0);
        if image.is_some() {
            resources.require("people-picture-menu-item-css");
        }
        let body = match &edit_items {
            None => modes_content(&mut resources, &engine, &chrome),
            Some((mode, edit_items, edit_resolved)) => items_content(
                &mut resources,
                viewer,
                &engine,
                *mode,
                edit_items,
                edit_resolved,
            ),
        };
        let nav = crate::project_profile::menu_list_items(resolved, highlighted, image.as_deref())?;
        let (application, mut crumbs) = application_crumbs(&engine.owner);
        match &edit_items {
            Some((mode, _, _)) if modes.len() > 1 => {
                crumbs.push(crumb(
                    "Configure Menu",
                    Some(engine.item_uri("configure/")),
                    None,
                ));
                crumbs.push(crumb(
                    match mode {
                        Mode::Custom => "Personal",
                        _ => "Global",
                    },
                    None,
                    None,
                ));
            }
            _ => crumbs.push(crumb("Configure Menu", None, None)),
        }
        let page = Page {
            title: "Configure Menu".to_owned(),
            application,
            crumb_actions: Vec::new(),
            crumbs,
            crumbs_border: true,
            nav: Some(SideNav {
                items: nav.clone(),
                profile_menu: true,
            }),
            application_menu: nav,
            classes: Vec::new(),
        };
        let html = chrome.render(&mut resources, state.config(), &page, &body, headers)?;
        return Ok(page::html_response(
            state.config(),
            headers,
            state.now(),
            html,
        ));
    }
    // `newPageContent()`: a dashboard, the item's empty view, or nothing.
    let mut empty = None;
    let mut home_view = false;
    let mut manage_portal = false;
    let dashboard = match selected {
        None => None,
        Some(selected) => match &resolved[selected].content {
            ItemContent::Dashboard(Some(dashboard)) if !dashboard.is_archived() => {
                Some(dashboard.clone())
            }
            ItemContent::Dashboard(Some(_)) => {
                empty = Some(("Archived Dashboard", "This dashboard has been archived."));
                None
            }
            ItemContent::Dashboard(None) => {
                empty = Some((
                    "Invalid Dashboard",
                    "This dashboard is invalid and could not be loaded.",
                ));
                None
            }
            ItemContent::Nothing => None,
            // `PhabricatorHomeProfileMenuItem::newPageContent()`, which
            // only the home menu has.
            ItemContent::Home if matches!(engine.owner, Owner::Home) => {
                home_view = true;
                None
            }
            // `PhabricatorDashboardPortalMenuItem::newPageContent()`.
            ItemContent::ManagePortal if matches!(engine.owner, Owner::Portal(_)) => {
                manage_portal = true;
                None
            }
            ItemContent::Home | ItemContent::ManagePortal => {
                return Err(PageError::Fallback("menu items other than dashboards"));
            }
        },
    };
    let title = selected.map(|selected| resolved[selected].name.clone());
    let storage = match engine.owner {
        Owner::Home => Some(
            phab_app_files::storage::Engines::from_config(state.config())
                .map_err(|_| PageError::Fallback("file storage Rust can't describe"))?,
        ),
        _ => None,
    };
    let chrome = Chrome::load(state, viewer, headers).await?;

    // The item's content, then the page around it. A project's picture
    // item requires its CSS as the menu builds its views.
    let mut resources = Resources::new(0);
    if image.is_some() {
        resources.require("people-picture-menu-item-css");
    }
    let is_home = matches!(engine.owner, Owner::Home);
    let mut body = match (&dashboard, selected, empty) {
        (None, Some(_), None) if manage_portal => {
            let Owner::Portal(portal) = &engine.owner else {
                return Err(PageError::Fallback("menu items other than dashboards"));
            };
            crate::dashboards::phui_pages::manage_portal(
                state,
                viewer,
                &mut resources,
                &chrome,
                portal,
            )
            .await?
        }
        (Some(dashboard), _, _) => {
            crate::dashboards::render_phabricator_dashboard(
                state,
                viewer,
                &mut resources,
                dashboard,
            )
            .await?
        }
        (None, Some(_), Some((title, message))) => {
            crate::phui::views::info_view(&mut resources, "nodata", Some(title), message)
        }
        // The home menu's content is never empty: it holds the upload
        // target.
        (None, Some(_), None) if home_view => {
            crate::home_page::home_view(state, viewer, &mut resources, &chrome).await?
        }
        (None, Some(_), None) if is_home => String::new(),
        (None, Some(_), None) => crate::phui::views::info_view(
            &mut resources,
            "nodata",
            Some("Empty"),
            "There is nothing here.",
        ),
        (None, None, _) => crate::phui::views::info_view(
            &mut resources,
            "nodata",
            Some("No Content"),
            "No visible menu items can render content.",
        ),
    };
    if let (Some(storage), Some(_)) = (storage, selected) {
        // `PhabricatorHomeProfileMenuEngine::buildItemViewContent()`.
        body.push_str(&crate::home_page::global_upload_target(
            &mut resources,
            state.config(),
            storage,
            viewer.is_anonymous(),
        ));
    }
    let nav = crate::project_profile::menu_list_items(resolved, highlighted, image.as_deref())?;
    // `buildApplicationCrumbsForEditEngine()`, then the item's name; the
    // home menu shows no crumbs on its pages.
    let (application, mut crumbs) = application_crumbs(&engine.owner);
    if matches!(engine.owner, Owner::Home) {
        crumbs.clear();
    }
    if let (Some(title), false) = (&title, matches!(engine.owner, Owner::Home)) {
        crumbs.push(crumb(title, None, None));
    }
    let page = Page {
        title: title.unwrap_or_else(|| "Empty".to_owned()),
        application,
        crumb_actions: Vec::new(),
        crumbs,
        crumbs_border: true,
        nav: Some(SideNav {
            items: nav.clone(),
            profile_menu: true,
        }),
        application_menu: nav,
        classes,
    };
    let html = chrome.render(&mut resources, state.config(), &page, &body, headers)?;
    Ok(page::html_response(
        state.config(),
        headers,
        state.now(),
        html,
    ))
}

/// `buildApplicationCrumbsForEditEngine()` of the menu's controller, and
/// its application.
fn application_crumbs(owner: &Owner) -> (&'static Application, Vec<Crumb>) {
    match owner {
        Owner::Home => (
            &crate::home_page::HOME,
            vec![crumb(
                crate::home_page::HOME.name,
                Some("/home/".to_owned()),
                Some(crate::home_page::HOME.icon),
            )],
        ),
        Owner::Favorites => (
            &FAVORITES,
            vec![crumb(
                FAVORITES.name,
                Some("/favorites/".to_owned()),
                Some(FAVORITES.icon),
            )],
        ),
        Owner::Portal(portal) => (
            &PORTALS,
            vec![
                crumb("Portals", Some("/portal/".to_owned()), Some("fa-compass")),
                crumb(&portal.name, Some(portal.uri()), None),
            ],
        ),
        Owner::Project(project) => (
            &crate::project_search::PROJECTS,
            vec![
                crumb(
                    crate::project_search::PROJECTS.name,
                    Some("/project/".to_owned()),
                    Some(crate::project_search::PROJECTS.icon),
                ),
                crumb(
                    &project.name,
                    Some(format!("/project/profile/{}/", project.id)),
                    None,
                ),
            ],
        ),
    }
}

/// `buildMenuEditModeContent()`, for a viewer with both modes.
fn modes_content(resources: &mut Resources, engine: &Engine, chrome: &Chrome) -> String {
    let attribute =
        |text: &str| crate::phui::views::Attribute::Html(crate::diff_html::escape(text));
    let items = vec![
        ObjectItem {
            header: "Personal Menu Items".to_owned(),
            href: Some(engine.item_uri("configure/custom/")),
            image_uri: Some(chrome.profile_image().to_owned()),
            attributes: vec![attribute("Edit the menu for your personal account.")],
            ..ObjectItem::default()
        },
        ObjectItem {
            header: "Global Menu Items".to_owned(),
            href: Some(engine.item_uri("configure/global/")),
            // `setBackground()` adds the square.
            image_icon: Some(Icon::new("fa-globe phui-icon-square bg-blue")),
            attributes: vec![attribute("Edit the global default menu for all users.")],
            ..ObjectItem::default()
        },
    ];
    let mut object_box = ObjectBox::new();
    object_box.object_list = Some(ObjectList {
        items,
        ..ObjectList::default()
    });
    let footer = object_box.render(resources);
    let header = Header {
        icon: Some("fa-list".to_owned()),
        ..Header::new("Manage Menu".to_owned())
    }
    .render(resources);
    crate::phui::views::two_column_footer(resources, &header, &footer)
}

/// `buildItemConfigureContent()` of the items of `mode`.
#[expect(
    clippy::too_many_lines,
    reason = "PHP builds the list in one method, whose order the IDs follow"
)]
fn items_content(
    resources: &mut Resources,
    viewer: &WebUser,
    engine: &Engine,
    mode: Mode,
    items: &[MenuItem],
    resolved: &[Resolved],
) -> String {
    let list_id = resources.unique_id();
    resources.init_behavior_with(
        "reorder-profile-menu-items",
        serde_json::json!({
            "listID": list_id,
            "orderURI": engine.item_uri(&format!("reorder/{}/", mode.key())),
        }),
    );
    let mut any_draggable = false;
    let mut list_items = Vec::new();
    for (item, resolved) in items.iter().zip(resolved) {
        let mut name = resolved.name.clone();
        if name.trim().is_empty() {
            name = format!("Untitled \"{}\" Item", resolved.type_name);
        }
        let mut view = ObjectItem {
            header: name,
            attributes: vec![crate::phui::views::Attribute::Html(
                crate::diff_html::escape(resolved.type_name),
            )],
            status_icon: resolved
                .type_icon
                .map(|icon| (icon.to_owned(), String::new())),
            disabled: item.is_disabled(),
            ..ObjectItem::default()
        };
        if engine.can_edit_item(viewer, item) {
            let key = item.identifier();
            if !item.is_head && !item.is_tail {
                view.grippable = Some(true);
                view.sigils.push("profile-menu-item".to_owned());
                // `nonempty($id, $builtin_key)`: the ID as the database
                // returns it, a string.
                view.metadata = Some(serde_json::json!({ "key": key }));
                any_draggable = true;
            } else {
                view.grippable = Some(false);
            }
            let workflow_item = |name: &str, icon: &str, href: String, disabled: bool| ListItem {
                view: TagView {
                    workflow: true,
                    ..TagView::default()
                },
                icon: Some(icon.to_owned()),
                disabled,
                ..ListItem::link(name, href)
            };
            if engine.is_pinnable() {
                let default_uri = engine.item_uri(&format!("default/{key}/"));
                if item.is_default() {
                    view.actions.push(workflow_item(
                        "Current Default",
                        "fa-thumb-tack green",
                        default_uri,
                        false,
                    ));
                } else if resolved.can_make_default {
                    view.actions.push(workflow_item(
                        "Make Default",
                        "fa-thumb-tack",
                        default_uri,
                        false,
                    ));
                }
            }
            view.href = Some(if item.id.is_some() {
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
            view.actions.push(workflow_item(
                text,
                icon,
                engine.item_uri(&format!("hide/{key}/")),
                !item.can_hide(),
            ));
        }
        list_items.push(view);
    }
    let action_list_id = resources.unique_id();
    let mut actions = vec![Action {
        name: "Add New Menu Item...".to_owned(),
        kind: Some("label"),
        ..Action::default()
    }];
    for (key, name, icon) in super::configure::addable_types(engine) {
        actions.push(Action {
            icon: Some(icon.to_owned()),
            workflow: true,
            ..Action::link(name, engine.item_uri(&format!("new/{}/{key}/", mode.key())))
        });
    }
    actions.push(Action {
        name: "Documentation".to_owned(),
        kind: Some("label"),
        ..Action::default()
    });
    actions.push(Action {
        icon: Some("fa-book".to_owned()),
        ..Action::link(
            "Profile Menu User Guide",
            "https://secure.phabricator.com/diviner/find/?name=Profile%20Menu%20User%20Guide\
             &type=article&jump=1",
        )
    });
    let mut list_box = ObjectBox::new();
    list_box.header = Some(Header {
        subheader: any_draggable.then(|| "Drag items in this list to reorder them.".to_owned()),
        ..Header::new("Current Menu Items".to_owned())
    });
    list_box.background = Some("phui-box-blue-property".to_owned());
    list_box.object_list = Some(ObjectList {
        items: list_items,
        no_data: Some("This menu currently has no items.".to_owned()),
        view: TagView {
            id: Some(list_id),
            ..TagView::default()
        },
        ..ObjectList::default()
    });
    let main = list_box.render(resources);
    let side = crate::phui::views::curtain(resources, &action_list_id, &actions, &[]);
    let header = Header {
        icon: Some("fa-list".to_owned()),
        action_list_id: Some(action_list_id),
        ..Header::new("Menu Items".to_owned())
    }
    .render(resources);
    crate::phui::views::two_column(resources, &[], &main, &side, &header)
}
