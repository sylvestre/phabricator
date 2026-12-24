//! `/` in the Phabricator style (`PhabricatorHomeMenuItemController`):
//! the home menu (`PhabricatorHomeProfileMenuEngine`) and its default
//! item, the builtin home page (`PHUIHomeView`): the dashboard panels of
//! the viewer's active revisions, the active repositories and the recent
//! activity, and the global drop target for uploads.
//!
//! Left to PHP (`421`), on top of what the chrome, the menu, the panels'
//! lists and the feed builder can't draw: query strings, a default item
//! other than the builtin home page or a dashboard, and installs whose
//! file storage Rust can't describe. [`home_view()`] also draws the home
//! menu's builtin item (`/home/menu/view/<id>/`).

use axum::http::HeaderMap;
use axum::response::Response;
use phab_app_dashboard::menu::Mode;
use serde_json::json;

use crate::error::PageError;
use crate::phui::page::{self, Application, Chrome, Page, SideNav};
use crate::phui::views::{Button, Header, Icon, ObjectBox, ObjectList};
use crate::phui::{Attrs, Resources, TagView, div, javelin_tag, phutil_tag};
use crate::profile_menu::{Engine, ItemContent, MenuRef, default_candidates, resolve};
use crate::state::WebState;
use crate::viewer::WebUser;

/// `PhabricatorHomeApplication`.
pub(crate) const HOME: Application = Application {
    class: "PhabricatorHomeApplication",
    name: "Home",
    icon: "fa-home",
    glyph: "",
    searchable: false,
    help: &[],
};

/// How many stories the feed panel shows.
const FEED_LIMIT: usize = 40;
/// How many repositories the repository panel shows.
const REPOSITORY_LIMIT: usize = 5;

/// A query panel (`PhabricatorDashboardQueryPanelType`) rendered by
/// `PhabricatorDashboardPanelRenderingEngine::renderNormalPanel()`: its
/// box, with the "View All" link of its header.
struct Panel<'a> {
    name: &'static str,
    href: &'static str,
    id: String,
    children: Box<dyn FnOnce(&mut Resources) -> String + 'a>,
    object_list: Option<ObjectList>,
}

impl Panel<'_> {
    fn render(self, resources: &mut Resources) -> String {
        resources.require("phabricator-dashboard-css");
        let mut panel = ObjectBox::new();
        panel.header = Some(Header {
            action_links: vec![Button {
                text: Some("View All".to_owned()),
                icon: Some(Icon::new("fa-search")),
                color: Some("grey"),
                ..Button::link(self.href)
            }],
            ..Header::new(self.name)
        });
        panel.classes.push("dashboard-box".to_owned());
        panel.view.id = Some(self.id);
        panel.view.sigils.push("dashboard-panel".to_owned());
        panel.view.metadata = Some(json!({ "panelKey": null }));
        panel.children = self.children;
        panel.object_list = self.object_list;
        panel.render(resources)
    }
}

/// `GET /` in the Phabricator style.
#[expect(
    clippy::too_many_lines,
    reason = "the menu, then the three panels, in the order PHP renders them"
)]
pub(crate) async fn render<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    path: &str,
    query: Option<&str>,
) -> Result<Response, PageError> {
    if let Some(reason) = page::unsupported_request(query) {
        return Err(PageError::Fallback(reason));
    }
    if query.is_some_and(|query| !query.is_empty()) {
        return Err(PageError::Fallback("a query string"));
    }
    let config = state.config();
    let engine = Engine::load(state, viewer, MenuRef::Home).await?;
    let items = engine.load_items(state, Mode::Combined).await?;
    // Disabled items build no views.
    let items: Vec<_> = items.iter().filter(|item| !item.is_disabled()).collect();
    let resolved = resolve(state, viewer, &engine, &items).await?;
    let selected = default_candidates(&engine, &items, &resolved)
        .first()
        .copied()
        .ok_or(PageError::Fallback("a home menu without a default item"))?;
    match &resolved[selected].content {
        ItemContent::Home => {}
        // A pinned dashboard: the page of its item, as the menu's.
        ItemContent::Dashboard(_) => {
            let uri: axum::http::Uri = match query {
                Some(query) => format!("{path}?{query}"),
                None => path.to_owned(),
            }
            .parse()
            .map_err(|_| PageError::Fallback("an unusual home URI"))?;
            // `/home/` shows the content to mobile users; `/` the menu.
            let classes = if path == "/home/" {
                Vec::new()
            } else {
                vec!["phabricator-home".to_owned()]
            };
            return crate::profile_menu::phabricator::item_page_with_classes(
                state,
                viewer,
                headers,
                (MenuRef::Home, None),
                (&uri, query),
                classes,
            )
            .await;
        }
        _ => {
            return Err(PageError::Fallback(
                "a home page other than the builtin one or a dashboard",
            ));
        }
    }
    let title = resolved[selected].name.clone();
    let nav = crate::project_profile::menu_list_items(resolved, Some(selected), None)?;

    let storage = phab_app_files::storage::Engines::from_config(config)
        .map_err(|_| PageError::Fallback("file storage Rust can't describe"))?;
    let chrome = Chrome::load(state, viewer, headers).await?;

    let mut resources = Resources::new(0);
    let mut body = home_view(state, viewer, &mut resources, &chrome).await?;
    body.push_str(&global_upload_target(
        &mut resources,
        config,
        storage,
        viewer.is_anonymous(),
    ));

    let page = Page {
        title,
        application: &HOME,
        crumb_actions: Vec::new(),
        crumbs: Vec::new(),
        crumbs_border: false,
        nav: Some(SideNav {
            items: nav.clone(),
            profile_menu: true,
        }),
        application_menu: nav,
        // `/home/` shows the content to mobile users; `/` the menu.
        classes: if path == "/home/" {
            Vec::new()
        } else {
            vec!["phabricator-home".to_owned()]
        },
    };
    let html = chrome.render(&mut resources, config, &page, &body, headers)?;
    Ok(page::html_response(config, headers, state.now(), html))
}

/// `PhabricatorGlobalUploadTargetView`: the behavior which uploads the
/// files dropped on the page, and its hidden instructions; nothing for a
/// logged-out visitor.
pub(crate) fn global_upload_target(
    resources: &mut Resources,
    config: &phab_core::Config,
    storage: phab_app_files::storage::Engines,
    logged_out: bool,
) -> String {
    if logged_out {
        return String::new();
    }
    let instructions = "phabricator-global-drag-and-drop-upload-instructions";
    resources.require("global-drag-and-drop-css");
    resources.init_behavior_with(
        "global-drag-and-drop",
        json!({
            "ifSupported": null,
            "instructions": instructions,
            "uploadURI": "/file/dropupload/",
            "submitURI": null,
            "browseURI": "/file/query/authored/",
            "viewPolicy": phab_app_files::storage::default_view_policy(config),
            "chunkThreshold": storage.chunk_threshold(),
        }),
    );
    phutil_tag(
        "div",
        &Attrs::new()
            .with("id", instructions)
            .with("class", "phabricator-global-upload-instructions")
            .with("style", "display: none;"),
        Some("\u{21ea} Drop Files to Upload"),
    )
}

/// `PHUIHomeView`: the panels of the viewer's active revisions, the active
/// repositories and the recent activity, in a dashboard's two columns.
#[expect(
    clippy::too_many_lines,
    reason = "the three panels, in the order PHP renders them"
)]
pub(crate) async fn home_view<S: WebState>(
    state: &S,
    viewer: &WebUser,
    resources: &mut Resources,
    chrome: &Chrome,
) -> Result<String, PageError> {
    // `PHUIHomeView`'s panels.
    let has_differential =
        crate::harbormaster::can_use(state, viewer, "PhabricatorDifferentialApplication").await?;
    let has_diffusion =
        crate::harbormaster::can_use(state, viewer, "PhabricatorDiffusionApplication").await?;
    // `buildRevisionPanel()`: none for a logged-out visitor.
    let revisions = if has_differential && !viewer.is_anonymous() {
        Some(crate::revision_list::Panel::load(state, viewer).await?)
    } else {
        None
    };
    let mut feed = crate::feed_builder::load(
        state,
        viewer,
        crate::feed_builder::Query {
            keys: None,
            references: None,
            after: None,
            before: None,
            limit: FEED_LIMIT,
            pager: true,
        },
    )
    .await?;
    resources.require("phabricator-dashboard-css");
    // The repositories' items render no metadata or IDs: load them before
    // the panels, whose boxes hold the rendering.
    let repositories = if has_diffusion {
        Some(
            crate::diffusion::list::panel_items(
                state,
                viewer,
                resources,
                chrome,
                (REPOSITORY_LIMIT, None),
                false,
            )
            .await?,
        )
    } else {
        None
    };
    let revision_panel = revisions.map(|panel| {
        let children = panel.render_results(resources, chrome);
        Panel {
            name: "Active Revisions",
            href: "/differential/query/active/",
            id: resources.unique_id(),
            children,
            object_list: None,
        }
    });
    let repository_panel = repositories.map(|(items, ids)| Panel {
        name: "Active Repositories",
        href: "/diffusion/query/active/",
        id: resources.unique_id(),
        children: Box::new(|_| String::new()),
        object_list: Some(ObjectList {
            items,
            no_data: Some("No repositories found for this query.".to_owned()),
            tail: if ids.next.is_some() {
                vec![(
                    "View All Results".to_owned(),
                    "/diffusion/query/active/".to_owned(),
                )]
            } else {
                Vec::new()
            },
            ..ObjectList::default()
        }),
    });
    // The feed's query renders its comments, its result list the stories.
    feed.render_markup(resources);
    let feed_box = feed.build_view(resources, chrome, "No Stories.")?;
    let frame = div("phabricator-feed-frame", &feed_box.render(resources));
    let has_more = feed.has_more;
    let feed_panel = Panel {
        name: "Recent Activity",
        href: "/feed/query/all/",
        id: resources.unique_id(),
        children: Box::new(move |resources: &mut Resources| {
            let mut html = frame;
            if has_more {
                // A list for the "View All Results" button.
                html.push_str(
                    &ObjectList {
                        allow_empty: true,
                        tail: vec![("View All Results".to_owned(), "/feed/query/all/".to_owned())],
                        ..ObjectList::default()
                    }
                    .render(resources),
                );
            }
            html
        }),
        object_list: None,
    };
    let mut main = String::new();
    if let Some(panel) = revision_panel {
        main.push_str(&panel.render(resources));
    }
    if let Some(panel) = repository_panel {
        main.push_str(&panel.render(resources));
    }
    let main = div("homepage-panel", &main);
    let side = div("homepage-side-panel", &feed_panel.render(resources));

    // `AphrontMultiColumnView`, fluid, with large gutters.
    resources.require("aphront-multi-column-view-css");
    let column = |resources: &mut Resources, content: &str, outer: &str, inner: &str| {
        let inner = javelin_tag(
            resources,
            "div",
            Attrs::new().with("class", inner),
            Some(content),
        );
        div(outer, &inner)
    };
    let columns = format!(
        "{}{}",
        column(
            resources,
            &main,
            "aphront-multi-column-column-outer thirds",
            "aphront-multi-column-column mlr",
        ),
        column(
            resources,
            &side,
            "aphront-multi-column-column-outer aphront-multi-colum-column-outer-last third",
            "aphront-multi-column-column mlr aphront-multi-column-column-last",
        ),
    );
    let board = div(
        "aphront-multi-column-outer aphront-multi-column-fluid",
        &div(
            "aphront-multi-column-inner grouped aphront-multi-column-2-up",
            &columns,
        ),
    );
    let dashboard = javelin_tag(
        resources,
        "div",
        Attrs::new()
            .with("class", "aphront-multi-column-view")
            .with("id", crate::phui::A::Null)
            .with("sigil", "aphront-multi-column-view"),
        Some(&board),
    );
    resources.require("phui-box-css");
    let body = TagView {
        classes: vec!["dashboard-view".to_owned()],
        ..TagView::default()
    }
    .render(
        resources,
        "div",
        Attrs::new().with("class", "phui-box"),
        Some(&dashboard),
    );
    Ok(body)
}
