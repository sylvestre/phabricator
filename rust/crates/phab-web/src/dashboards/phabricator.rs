//! The lists of dashboards, panels and portals in the Phabricator style:
//! `PhabricatorDashboardSearchEngine`, `PhabricatorDashboardPanelSearchEngine`
//! and `PhabricatorDashboardPortalSearchEngine` on [`crate::search_page`],
//! their results as each engine's `renderResultList()` lists them.
//!
//! Left to PHP (`421`), on top of what [`crate::search_page`] leaves it:
//! any query string but the pager's cursor, portal lists of more than a
//! page, dashboard and panel lists of more than ten, configured forms of
//! the edit engines (the crumbs' create actions), tags of projects Rust
//! can't show (hidden, archived, subprojects), and authors who aren't
//! users.

use std::collections::HashMap;

use axum::http::HeaderMap;
use axum::response::Response;
use phab_app_dashboard::storage::{self, Dashboard, ListFilter, Panel, Portal};
use phab_core::Phid;

use super::lists::{visible_page, visible_page_of, visible_paged};
use crate::error::PageError;
use crate::hovercard::Handle;
use crate::phui::form::{CheckboxLabel, Control, Token};
use crate::phui::page::Application;
use crate::phui::views::{
    Attribute, CrumbAction, DeferredPiece, Icon, ObjectItem, ObjectList, Tag,
};
use crate::phui::{Resources, TagView};
use crate::search_page::{self, Engine, Frame};
use crate::state::WebState;
use crate::viewer::WebUser;

/// Dashboards as the chrome of its dialogs' pages, whose titles name no
/// application.
pub(crate) const DASHBOARDS_DIALOG: Application = Application {
    name: "",
    ..DASHBOARDS
};

/// `PhabricatorDashboardApplication`.
pub(super) const DASHBOARDS: Application = Application {
    class: super::APPLICATION,
    name: "Dashboards",
    icon: "fa-dashboard",
    glyph: "",
    searchable: false,
    help: &[],
};

/// `PhabricatorDashboardSearchEngine`, under the dashboard list
/// controller's navigation (the engine's).
const DASHBOARD_ENGINE: Engine = Engine {
    class: "PhabricatorDashboardSearchEngine",
    base: "/dashboard/",
    application_uri: "/dashboard/",
    parent_crumbs: &[],
    application: &DASHBOARDS,
    builtins: crate::search_engines::DASHBOARDS,
    can_export: false,
    can_use_in_panel: false,
    menu_crumb_actions: false,
    application_crumb: None,
    more_navigation: &[],
};

/// `PhabricatorDashboardPanelSearchEngine`, whose controller adds the
/// "Panels" crumb.
const PANEL_ENGINE: Engine = Engine {
    class: "PhabricatorDashboardPanelSearchEngine",
    base: "/dashboard/panel/",
    application_uri: "/dashboard/",
    parent_crumbs: &[("Panels", "/dashboard/panel/")],
    application: &DASHBOARDS,
    builtins: crate::search_engines::PANELS,
    can_export: false,
    can_use_in_panel: false,
    menu_crumb_actions: false,
    application_crumb: None,
    more_navigation: &[],
};

/// `PhabricatorDashboardPortalSearchEngine`, whose controller starts the
/// crumbs with its own "Portals" one.
const PORTAL_ENGINE: Engine = Engine {
    class: "PhabricatorDashboardPortalSearchEngine",
    base: "/portal/",
    application_uri: "/dashboard/",
    parent_crumbs: &[],
    application: &DASHBOARDS,
    builtins: &[("all", "All Portals")],
    can_export: false,
    can_use_in_panel: true,
    menu_crumb_actions: false,
    application_crumb: Some(("Portals", "/portal/", "fa-compass")),
    more_navigation: &[],
};

/// The page size of `PhabricatorApplicationSearchEngine`.
const PAGE_SIZE: usize = 100;

/// The "Query" field of the Ferret engines.
fn fulltext() -> Control {
    Control::Text {
        label: "Query".to_owned(),
        name: "query".to_owned(),
        value: Some(String::new()),
        placeholder: None,
    }
}

fn tokenizer(label: &str, name: &str, datasource: &str, placeholder: &str) -> Control {
    Control::Tokenizer {
        label: label.to_owned(),
        name: name.to_owned(),
        datasource: datasource.to_owned(),
        placeholder: placeholder.to_owned(),
        tokens: Vec::new(),
    }
}

fn options(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(key, name)| ((*key).to_owned(), (*name).to_owned()))
        .collect()
}

/// The order control of the Ferret engines.
fn order() -> Control {
    Control::Select {
        label: "Order By".to_owned(),
        name: "order".to_owned(),
        value: None,
        options: options(&[
            ("newest", "Creation (Newest First)"),
            ("oldest", "Creation (Oldest First)"),
            ("relevance", "Relevance"),
        ]),
    }
}

fn tags() -> Control {
    tokenizer(
        "Tags",
        "projectPHIDs",
        "PhabricatorProjectLogicalDatasource",
        "Type a project name or function...",
    )
}

fn authors(viewer: &WebUser, key: &str) -> Control {
    let mut control = tokenizer(
        "Authored By",
        "authorPHIDs",
        "PhabricatorPeopleUserFunctionDatasource",
        "Type a username or function...",
    );
    if key == "authored"
        && let Control::Tokenizer { tokens, .. } = &mut control
    {
        let user = &viewer.user;
        tokens.push(Token {
            key: user.phid.as_str().to_owned(),
            value: if user.real_name.is_empty() {
                user.user_name.clone()
            } else {
                format!("{} ({})", user.user_name, user.real_name)
            },
            icon: Some("fa-user".to_owned()),
            color: Some("blue".to_owned()),
            kind: "object",
        });
    }
    control
}

fn submit() -> Control {
    Control::Submit {
        value: "Search".to_owned(),
    }
}

/// Whether forms of the edit engine `engine` were configured, which
/// changes the crumb's create action (`addActionToCrumbs()`).
async fn has_form_configurations<S: WebState>(state: &S, engine: &str) -> Result<bool, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT id FROM {} WHERE engineKey = ? LIMIT 1",
        database.table("search", "search_editengineconfiguration")
    );
    Ok(phab_db::sqlx::query(&sql)
        .bind(engine)
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?
        .is_some())
}

/// The create action of an edit engine's default form.
fn create_action(name: &str, href: &str, icon: &str) -> CrumbAction {
    CrumbAction {
        name: name.to_owned(),
        href: href.to_owned(),
        icon: Some(icon.to_owned()),
        workflow: false,
        disabled: false,
    }
}

/// The handles of the authors, as `renderLink()` links them: users only.
async fn author_handles<S: WebState>(
    state: &S,
    phids: &[Phid],
) -> Result<HashMap<Phid, Handle>, PageError> {
    let users = phab_auth::user::load_users_by_phid(state.database(), phids).await?;
    // Users who are away: `crate::hovercard::load_handles()`'s.
    if phab_auth::user::any_away(state.database(), phids, state.now()).await? != Some(false) {
        return Err(PageError::Fallback("users who are away"));
    }
    let handles: HashMap<Phid, Handle> = users
        .into_iter()
        .map(|user| {
            // A user's handle is never closed: PHP marks a disabled
            // author by its availability.
            let handle = Handle {
                phid: user.phid.clone(),
                name: user.user_name.clone(),
                uri: format!("/p/{}/", user.user_name),
                closed: false,
                is_user: true,
                availability: crate::hovercard::Availability::of(&user),
            };
            (user.phid, handle)
        })
        .collect();
    if phids.iter().any(|phid| !handles.contains_key(phid)) {
        return Err(PageError::Fallback("an author who isn't a user"));
    }
    Ok(handles)
}

/// The tags of `objects`, newest first, as the list's edge query reads
/// them (one query of every shown object).
async fn object_tags<S: WebState>(
    state: &S,
    objects: &[Phid],
) -> Result<HashMap<Phid, Vec<Phid>>, PageError> {
    let mut tags: HashMap<Phid, Vec<Phid>> = HashMap::new();
    for edge in phab_db::edges::load_edges(
        state.database(),
        objects,
        &[phab_db::edges::OBJECT_HAS_PROJECT],
        None,
    )
    .await?
    {
        let list = tags.entry(edge.src).or_default();
        if !list.contains(&edge.dst) {
            list.push(edge.dst);
        }
    }
    Ok(tags)
}

/// `PHUIHandleTagListView::setLimit()` of the dashboard list.
const TAG_LIMIT: usize = 4;

/// The slim `PHUIHandleTagListView` of an object's tags (limited to
/// [`TAG_LIMIT`], then a placeholder "…" whose tooltip names them all), or
/// its "No Tags" placeholder, rendered with the list (its icons have
/// metadata). Tags of projects Rust can't show (archived, subprojects and
/// milestones) are PHP's; those the viewer can't see are "Restricted
/// Project", as PHP's handles name them.
fn slim_tag_list(
    handles: &crate::revision_view::Handles,
    projects: &[Phid],
) -> Result<Attribute, PageError> {
    if projects.is_empty() {
        return Ok(Attribute::Html(NO_TAGS.to_owned()));
    }
    let item_open = "<li class=\"phabricator-handle-tag-list-item\">";
    let mut pieces = Vec::new();
    // `getTagContent()` initializes the tooltips before its tags render.
    if projects.len() > TAG_LIMIT {
        pieces.push(DeferredPiece::Behavior("phabricator-tooltips"));
    }
    pieces.push(DeferredPiece::Html(
        "<ul class=\"phabricator-handle-tag-list \">".to_owned(),
    ));
    for project in projects.iter().take(TAG_LIMIT) {
        let (name, href, icon, color) = handles.project_tag(project)?;
        pieces.push(DeferredPiece::Html(item_open.to_owned()));
        pieces.push(DeferredPiece::Tag(Box::new(Tag {
            name,
            icon: Some(icon),
            color: Some(color),
            slim: true,
            href,
            ..Tag::default()
        })));
        pieces.push(DeferredPiece::Html("</li>".to_owned()));
    }
    if projects.len() > TAG_LIMIT {
        let mut names = Vec::new();
        for project in projects {
            names.push(handles.project_tag(project)?.0);
        }
        pieces.push(DeferredPiece::Html(item_open.to_owned()));
        pieces.push(DeferredPiece::Tag(Box::new(Tag {
            name: "\u{2026}".to_owned(),
            color: Some("placeholder".to_owned()),
            slim: true,
            view: TagView {
                metadata: Some(serde_json::json!({"tip": names.join(", "), "size": 200})),
                sigils: vec!["has-tooltip".to_owned()],
                ..TagView::default()
            },
            ..Tag::default()
        })));
        pieces.push(DeferredPiece::Html("</li>".to_owned()));
    }
    pieces.push(DeferredPiece::Html("</ul>".to_owned()));
    Ok(Attribute::Deferred(pieces))
}

/// `PHUIHandleTagListView` of an object without tags: its slim
/// placeholder tag.
const NO_TAGS: &str = "<ul class=\"phabricator-handle-tag-list \"><li \
     class=\"phabricator-handle-tag-list-item\"><span class=\"phui-tag-view phui-tag-type-shade \
     phui-tag-placeholder phui-tag-slim phui-tag-shade \"><span class=\"phui-tag-core \">No \
     Tags</span></span></li></ul>";

/// The filter of a builtin query of dashboards or panels.
fn filter(viewer: &WebUser, key: &str) -> ListFilter {
    ListFilter {
        author: (key == "authored").then(|| viewer.user.phid.clone()),
        active_only: matches!(key, "open" | "active"),
    }
}

/// `/dashboard/` (`key` is `None`) or `/dashboard/query/<key>/` in the
/// Phabricator style.
#[expect(
    clippy::too_many_lines,
    reason = "the query, then the items and the form, in PHP's order"
)]
pub(crate) async fn dashboards<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    path: &str,
    key: Option<&str>,
    query: Option<&str>,
) -> Result<Response, PageError> {
    if let Some(response) = search_forms(
        state,
        viewer,
        (headers, path, query),
        key,
        (&DASHBOARD_ENGINE, SearchForms::Dashboards),
    )
    .await?
    {
        return Ok(response);
    }
    // `?after=` and `?before=`: the pager's pages.
    let (cursor, base) = search_page::PageCursor::parse_on(path, key, query)?;
    let (key, title) = DASHBOARD_ENGINE.check(state, viewer, key, None).await?;
    if has_form_configurations(state, "dashboard").await? {
        return Err(PageError::Fallback("configured dashboard forms"));
    }
    let database = state.database();
    let list_filter = filter(viewer, key);
    let id: fn(&Dashboard) -> i64 = |dashboard| dashboard.id;
    let errors = search_page::invalid_cursor(
        state,
        cursor,
        ("dashboard", "dashboard"),
        "PhabricatorDashboardQuery",
    )
    .await?;
    let sliced = if errors.is_empty() {
        visible_paged(
            state,
            &viewer.user.viewer(),
            (cursor, id),
            |before, limit| storage::dashboard_page(database, &list_filter, (before, limit)),
        )
        .await?
    } else {
        phab_conduit::pager::Paged {
            items: Vec::new(),
            next: None,
            previous: None,
        }
    };
    let pager = search_page::Pager::from_paged(&base, cursor, &sliced, id);
    let shown = sliced.items;
    let phids: Vec<Phid> = shown
        .iter()
        .map(|dashboard| dashboard.phid.clone())
        .collect();
    let tags = object_tags(state, &phids).await?;
    let tag_phids: Vec<Phid> = tags.values().flatten().cloned().collect();
    let tag_handles = crate::revision_view::load_handles(state, viewer, &tag_phids).await?;
    let author_phids: Vec<Phid> = shown
        .iter()
        .map(|dashboard| dashboard.author_phid.clone())
        .collect();
    let handles = author_handles(state, &author_phids).await?;
    let frame = Frame::load(state, viewer, headers).await?;
    let mut resources = Resources::new(0);
    let items = shown
        .iter()
        .map(|dashboard| -> Result<ObjectItem, PageError> {
            let archived = dashboard.is_archived();
            let background = if archived { "bg-grey" } else { "bg-dark" };
            let author = &handles[&dashboard.author_phid];
            Ok(ObjectItem {
                object_name: Some(format!("Dashboard {}", dashboard.id)),
                header: dashboard.name.clone(),
                href: Some(dashboard.uri()),
                disabled: archived,
                image_icon: Some(Icon::new(format!(
                    "{} phui-icon-square {background}",
                    dashboard.icon
                ))),
                // `setEpoch()`.
                icons: vec![(
                    "none".to_owned(),
                    frame
                        .chrome
                        .dual_datetime(&mut resources, dashboard.date_modified),
                )],
                bylines: vec![format!(
                    "Author: {}",
                    crate::hovercard::handle_link(&mut resources, author, false)
                )],
                attributes: vec![slim_tag_list(
                    &tag_handles,
                    tags.get(&dashboard.phid).map_or(&[][..], Vec::as_slice),
                )?],
                ..ObjectItem::default()
            })
        })
        .collect::<Result<Vec<ObjectItem>, PageError>>()?;
    let query = search_page::Query {
        key,
        title,
        controls: dashboard_controls(viewer, key),
        crumb_actions: vec![dashboard_create(viewer)],
        result_actions: Vec::new(),
        table: false,
        new_user: false,
        application_menu: None,
        pager,
        results: Box::new(move |resources: &mut Resources| {
            ObjectList {
                items,
                no_data: Some("No dashboards found.".to_owned()),
                ..ObjectList::default()
            }
            .render(resources)
        }),
    };
    search_page::render_errors(
        state,
        viewer,
        headers,
        path,
        &DASHBOARD_ENGINE,
        &frame,
        resources,
        query,
        errors,
    )
}

/// The engines whose "Advanced Search" and "Saved Queries" pages
/// [`search_forms()`] draws.
#[derive(Clone, Copy)]
enum SearchForms {
    Dashboards,
    Panels,
    Portals,
}

impl SearchForms {
    /// The parameters `buildSavedQueryFromRequest()` reads from a request
    /// without any, in the order of the engine's fields (the custom
    /// fields, the fulltext query, IDs and PHIDs, tags, the order).
    fn empty_parameters(self) -> serde_json::Map<String, serde_json::Value> {
        use serde_json::{Value, json};
        let parameters: &[(&str, Value)] = match self {
            Self::Dashboards => &[
                ("authorPHIDs", json!([])),
                ("statuses", json!([])),
                ("editable", json!([])),
                ("query", json!("")),
                ("ids", json!([])),
                ("phids", json!([])),
                ("projectPHIDs", json!([])),
                ("order", Value::Null),
            ],
            Self::Panels => &[
                ("authorPHIDs", json!([])),
                ("status", Value::Null),
                ("paneltype", Value::Null),
                ("query", json!("")),
                ("ids", json!([])),
                ("phids", json!([])),
                ("order", Value::Null),
            ],
            Self::Portals => &[
                ("query", json!("")),
                ("ids", json!([])),
                ("phids", json!([])),
                ("projectPHIDs", json!([])),
                ("order", Value::Null),
            ],
        };
        parameters
            .iter()
            .map(|(key, value)| ((*key).to_owned(), value.clone()))
            .collect()
    }

    /// Whether the engine's objects have tags (the `projectPHIDs` field
    /// of `PhabricatorProjectsSearchEngineExtension`).
    fn has_tags(self) -> bool {
        !matches!(self, Self::Panels)
    }
}

/// `query/advanced/` (the form of the empty query, which PHP saves, as
/// [`crate::diffusion::search::empty_advanced()`] draws it) and
/// `query/edit/` (`processEditRequest()`, the "Saved Queries" page) of the
/// dashboard, panel and portal engines, for users and logged-out
/// visitors; `None` for other keys. Installs without Projects are PHP's
/// for the engines with tags (whose empty query has other parameters).
async fn search_forms<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (headers, path, query): (&HeaderMap, &str, Option<&str>),
    key: Option<&str>,
    (engine, forms): (&Engine<'_>, SearchForms),
) -> Result<Option<Response>, PageError> {
    if !matches!(key, Some("advanced" | "edit")) {
        return Ok(None);
    }
    viewer
        .require_application(state, engine.application.class)
        .await?;
    let create = match forms {
        SearchForms::Dashboards => dashboard_create(viewer),
        SearchForms::Panels => panel_create(),
        SearchForms::Portals => portal_create(viewer),
    };
    if key == Some("edit") {
        search_page::check_manage_request(query)?;
        return search_page::manage(state, viewer, headers, engine, vec![create])
            .await
            .map(Some);
    }
    if forms.has_tags()
        && !phab_policy::ApplicationPolicies::from_config(state.config())
            .is_installed("PhabricatorProjectApplication")
    {
        return Err(PageError::Fallback(
            "the advanced search of an install without Projects",
        ));
    }
    // The form of the builtin "all" query: every field empty.
    let controls = match forms {
        SearchForms::Dashboards => dashboard_controls(viewer, "all"),
        SearchForms::Panels => panel_controls(viewer, "all"),
        SearchForms::Portals => portal_controls(),
    };
    // `?query=<builtin>`: the form of that builtin query.
    let dashboard_builtin = |key: &str| dashboard_controls(viewer, key);
    let panel_builtin = |key: &str| panel_controls(viewer, key);
    let portal_builtin = |_: &str| portal_controls();
    let builtin_controls: &crate::diffusion::search::BuiltinControls<'_> = match forms {
        SearchForms::Dashboards => &dashboard_builtin,
        SearchForms::Panels => &panel_builtin,
        SearchForms::Portals => &portal_builtin,
    };
    crate::diffusion::search::empty_advanced(
        state,
        viewer,
        (headers, path, query),
        engine,
        crate::diffusion::search::Advanced {
            builtin_controls: Some(builtin_controls),
            empty: forms.empty_parameters(),
            controls,
            crumb_actions: vec![create],
            navigation: Vec::new(),
        },
    )
    .await
    .map(Some)
}

/// The search form of dashboards for the builtin query `key`.
fn dashboard_controls(viewer: &WebUser, key: &str) -> Vec<Control> {
    vec![
        fulltext(),
        authors(viewer, key),
        Control::Checkboxes {
            label: "Status".to_owned(),
            name: "statuses[]".to_owned(),
            boxes: vec![
                (
                    "active".to_owned(),
                    CheckboxLabel::Text("Active".to_owned()),
                    key == "open",
                ),
                (
                    "archived".to_owned(),
                    CheckboxLabel::Text("Archived".to_owned()),
                    false,
                ),
            ],
        },
        Control::Checkboxes {
            label: "Editable".to_owned(),
            name: "editable[]".to_owned(),
            boxes: vec![(
                "editable".to_owned(),
                CheckboxLabel::Text(String::new()),
                false,
            )],
        },
        tags(),
        order(),
        submit(),
    ]
}

/// The "Create Dashboard" crumb (`newCreateActionSpecifications()`): a
/// logged-out visitor can't create (the policy is "users"), and gets the
/// enabled `nocreate/` workflow (the login dialog).
fn dashboard_create(viewer: &WebUser) -> CrumbAction {
    if viewer.is_anonymous() {
        CrumbAction {
            workflow: true,
            ..create_action(
                "Create Dashboard",
                "/dashboard/edit/nocreate/",
                "fa-plus-square",
            )
        }
    } else {
        create_action(
            "Create Dashboard",
            "/dashboard/edit/form/default/",
            "fa-plus",
        )
    }
}

/// The search form of panels for the builtin query `key`.
fn panel_controls(viewer: &WebUser, key: &str) -> Vec<Control> {
    vec![
        fulltext(),
        authors(viewer, key),
        Control::Select {
            label: "Status".to_owned(),
            name: "status".to_owned(),
            value: Some(if key == "active" { "active" } else { "" }.to_owned()),
            options: options(&[
                ("", "(All Panels)"),
                ("active", "Active Panels"),
                ("archived", "Archived Panels"),
            ]),
        },
        Control::Select {
            label: "Panel Type".to_owned(),
            name: "paneltype".to_owned(),
            value: Some(String::new()),
            options: options(&[
                ("", "(All Types)"),
                ("query", "Query Panel"),
                ("tabs", "Tab Panel"),
                ("text", "Text Panel"),
            ]),
        },
        order(),
        submit(),
    ]
}

/// The "Create Panel" crumb.
fn panel_create() -> CrumbAction {
    create_action("Create Panel", "/dashboard/panel/edit/", "fa-plus-square")
}

/// The search form of portals.
fn portal_controls() -> Vec<Control> {
    vec![fulltext(), tags(), order(), submit()]
}

/// The "Create Portal" crumb: a logged-out visitor can't create (the edit
/// engine's policy is "users"): the `nocreate/` workflow, as for
/// dashboards.
fn portal_create(viewer: &WebUser) -> CrumbAction {
    if viewer.is_anonymous() {
        CrumbAction {
            workflow: true,
            ..create_action("Create Portal", "/portal/edit/nocreate/", "fa-plus-square")
        }
    } else {
        create_action("Create Portal", "/portal/edit/form/default/", "fa-plus")
    }
}

/// `getPanelTypeName()`, or the type's key when it isn't known.
fn panel_type_name(panel: &Panel) -> String {
    match panel.panel_type.as_str() {
        "text" => "Text Panel".to_owned(),
        "query" => "Query Panel".to_owned(),
        "tabs" => "Tab Panel".to_owned(),
        "" => "Unknown Type".to_owned(),
        other => other.to_owned(),
    }
}

/// `/dashboard/panel/` (`key` is `None`) or
/// `/dashboard/panel/query/<key>/` in the Phabricator style.
pub(crate) async fn panels<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    path: &str,
    key: Option<&str>,
    query: Option<&str>,
) -> Result<Response, PageError> {
    if let Some(response) = search_forms(
        state,
        viewer,
        (headers, path, query),
        key,
        (&PANEL_ENGINE, SearchForms::Panels),
    )
    .await?
    {
        return Ok(response);
    }
    // `?after=` and `?before=`: the pager's pages.
    let (cursor, base) = search_page::PageCursor::parse_on(path, key, query)?;
    let (key, title) = PANEL_ENGINE.check(state, viewer, key, None).await?;
    let database = state.database();
    let list_filter = filter(viewer, key);
    let id: fn(&Panel) -> i64 = |panel| panel.id;
    let errors = search_page::invalid_cursor(
        state,
        cursor,
        ("dashboard", "dashboard_panel"),
        "PhabricatorDashboardPanelQuery",
    )
    .await?;
    let sliced = if errors.is_empty() {
        visible_paged(
            state,
            &viewer.user.viewer(),
            (cursor, id),
            |before, limit| storage::panel_page(database, &list_filter, (before, limit)),
        )
        .await?
    } else {
        phab_conduit::pager::Paged {
            items: Vec::new(),
            next: None,
            previous: None,
        }
    };
    let pager = search_page::Pager::from_paged(&base, cursor, &sliced, id);
    let shown = sliced.items;
    let frame = Frame::load(state, viewer, headers).await?;
    let resources = Resources::new(0);
    let mut items = Vec::new();
    for panel in &shown {
        let mut attributes = vec![Attribute::Html(crate::diff_html::escape(&panel_type_name(
            panel,
        )))];
        // `addAttribute(idx($properties, 'class'))`: a null attribute
        // isn't one.
        match panel.property("class") {
            None | Some(serde_json::Value::Null) => {}
            Some(serde_json::Value::String(class)) => {
                attributes.push(Attribute::Html(crate::diff_html::escape(class)));
            }
            Some(_) => return Err(PageError::Fallback("a panel class which isn't a string")),
        }
        items.push(ObjectItem {
            object_name: Some(panel.monogram()),
            header: panel.name.clone(),
            href: Some(format!("/{}", panel.monogram())),
            disabled: panel.is_archived,
            attributes,
            ..ObjectItem::default()
        });
    }
    let query = search_page::Query {
        key,
        title,
        controls: panel_controls(viewer, key),
        crumb_actions: vec![panel_create()],
        result_actions: Vec::new(),
        table: false,
        new_user: false,
        application_menu: None,
        pager,
        results: Box::new(move |resources: &mut Resources| {
            ObjectList {
                items,
                no_data: Some("No panels found.".to_owned()),
                ..ObjectList::default()
            }
            .render(resources)
        }),
    };
    search_page::render_errors(
        state,
        viewer,
        headers,
        path,
        &PANEL_ENGINE,
        &frame,
        resources,
        query,
        errors,
    )
}

/// `/portal/` (`key` is `None`) or `/portal/query/<key>/` in the
/// Phabricator style.
pub(crate) async fn portals<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    path: &str,
    key: Option<&str>,
    query: Option<&str>,
) -> Result<Response, PageError> {
    if let Some(response) = search_forms(
        state,
        viewer,
        (headers, path, query),
        key,
        (&PORTAL_ENGINE, SearchForms::Portals),
    )
    .await?
    {
        return Ok(response);
    }
    let (key, title) = PORTAL_ENGINE.check(state, viewer, key, query).await?;
    if has_form_configurations(state, "portal").await? {
        return Err(PageError::Fallback("configured portal forms"));
    }
    let database = state.database();
    let id: fn(&Portal) -> i64 = |portal| portal.id;
    let (shown, next) = visible_page(state, &viewer.user.viewer(), (None, id), |before, limit| {
        storage::portal_page(database, (before, limit))
    })
    .await?;
    if next.is_some() || shown.len() > PAGE_SIZE {
        return Err(PageError::Fallback("more than a page of portals"));
    }
    let frame = Frame::load(state, viewer, headers).await?;
    let resources = Resources::new(0);
    let items = portal_items(&shown);
    let query = search_page::Query {
        key,
        title,
        controls: portal_controls(),
        crumb_actions: vec![portal_create(viewer)],
        result_actions: Vec::new(),
        table: false,
        new_user: false,
        application_menu: None,
        pager: None,
        results: Box::new(move |resources: &mut Resources| {
            ObjectList {
                items,
                no_data: Some("No portals found.".to_owned()),
                ..ObjectList::default()
            }
            .render(resources)
        }),
    };
    search_page::render(
        state,
        viewer,
        headers,
        path,
        &PORTAL_ENGINE,
        &frame,
        resources,
        query,
    )
}

/// The portals of `renderResultList()`.
fn portal_items(portals: &[Portal]) -> Vec<ObjectItem> {
    portals
        .iter()
        .map(|portal| ObjectItem {
            object_name: Some(format!("Portal {}", portal.id)),
            header: portal.name.clone(),
            href: Some(portal.uri()),
            ..ObjectItem::default()
        })
        .collect()
}

/// The results of a query panel of `PhabricatorDashboardPortalSearchEngine`
/// (its builtin query, `all`): the first page of the panel's limit of the
/// portals the viewer can see, and whether there are more.
pub(crate) async fn portal_panel_results<S: WebState>(
    state: &S,
    viewer: &WebUser,
    limit: Option<usize>,
) -> Result<(Vec<ObjectItem>, bool), PageError> {
    let database = state.database();
    let id: fn(&Portal) -> i64 = |portal| portal.id;
    let (shown, next) = visible_page_of(
        state,
        &viewer.user.viewer(),
        (None, id),
        limit.unwrap_or(PAGE_SIZE),
        |before, limit| storage::portal_page(database, (before, limit)),
    )
    .await?;
    Ok((portal_items(&shown), next.is_some()))
}

/// `/dashboard/console/` in the Phabricator style
/// (`PhabricatorDashboardConsoleController`): the big list of portals,
/// dashboards and panels, in a launcher in the page's footer.
pub(crate) async fn console<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    query: Option<&str>,
) -> Result<Response, PageError> {
    use crate::phui::page::{self, Chrome};
    use crate::phui::views::{Crumb, ObjectBox};

    if let Some(reason) = page::unsupported_request(query) {
        return Err(PageError::Fallback(reason));
    }
    if query.is_some_and(|query| !query.is_empty()) {
        return Err(PageError::Fallback("a query string"));
    }
    let chrome = Chrome::load(state, viewer, headers).await?;
    let mut resources = Resources::new(0);
    let item = |name: &str, icon: &str, href: &str, text: &str| ObjectItem {
        header: name.to_owned(),
        image_icon: Some(Icon::new(icon)),
        href: Some(href.to_owned()),
        clickable: true,
        attributes: vec![Attribute::Html(crate::diff_html::escape(text))],
        ..ObjectItem::default()
    };
    let menu = ObjectList {
        big: true,
        items: vec![
            item(
                "Portals",
                "fa-compass",
                "/portal/",
                "Portals are collections of dashboards, links, and other resources that can \
                 provide a high-level overview of a project.",
            ),
            item(
                "Dashboards",
                "fa-dashboard",
                "/dashboard/",
                "Dashboards organize panels, creating a cohesive page for analysis or action.",
            ),
            item(
                "Panels",
                "fa-line-chart",
                "/dashboard/panel/",
                "Panels show queries, charts, and other information to provide insight on a \
                 particular topic.",
            ),
        ],
        ..ObjectList::default()
    };
    let title = "Dashboard Console";
    let mut menu_box = ObjectBox::new();
    menu_box.header_text = Some(title.to_owned());
    menu_box.background = Some("phui-box-white-config".to_owned());
    menu_box.object_list = Some(menu);
    let menu_box = menu_box.render(&mut resources);
    // `PHUILauncherView`.
    let launcher = crate::phui::TagView::default().render(
        &mut resources,
        "div",
        crate::phui::Attrs::new().with("class", "phui-launcher-view"),
        Some(&menu_box),
    );
    let body = crate::phui::views::two_column_without_header(&mut resources, &launcher);
    let page = page::Page {
        title: title.to_owned(),
        application: &DASHBOARDS,
        crumb_actions: Vec::new(),
        crumbs: vec![
            Crumb {
                name: DASHBOARDS.name.to_owned(),
                href: Some("/dashboard/".to_owned()),
                icon: Some(DASHBOARDS.icon.to_owned()),
            },
            Crumb {
                name: "Console".to_owned(),
                href: None,
                icon: None,
            },
        ],
        crumbs_border: true,
        nav: None,
        application_menu: Vec::new(),
        classes: Vec::new(),
    };
    let html = chrome.render(&mut resources, state.config(), &page, &body, headers)?;
    Ok(page::html_response(
        state.config(),
        headers,
        state.now(),
        html,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The keys PHP gives the empty queries of the three engines (on the
    /// copies).
    #[test]
    fn the_empty_queries_have_phps_keys() {
        for (engine, forms, key) in [
            (&DASHBOARD_ENGINE, SearchForms::Dashboards, "PuGOVh.zQ4Xd"),
            (&PANEL_ENGINE, SearchForms::Panels, "F1UhsYz_C8Pm"),
            (&PORTAL_ENGINE, SearchForms::Portals, "POYv51FkrkMe"),
        ] {
            assert_eq!(
                crate::saved_query_store::query_key(engine.class, &forms.empty_parameters())
                    .as_deref(),
                Some(key),
                "{}",
                engine.class
            );
        }
    }
}
