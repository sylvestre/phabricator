//! `/project/` and its builtin queries in the Phabricator style:
//! `PhabricatorProjectSearchEngine` on [`crate::search_page`], with the
//! projects listed by `PhabricatorProjectListView`.
//!
//! Left to PHP (`421`), on top of what [`crate::search_page`] leaves it:
//! query strings but the pager's cursor, viewers without an active
//! space when spaces exist, configured subtypes or project forms, viewers
//! who can't create projects (whose crumb action is disabled), and icon
//! or color specifications Rust can't read. With Spaces, the form has
//! their field and the list leaves out the projects of archived spaces
//! (`PhabricatorSpacesSearchEngineExtension`).

use std::collections::HashSet;

use axum::http::HeaderMap;
use axum::response::Response;
use phab_app_project::typeahead::Icons;
use phab_core::Phid;
use serde_json::Value;

use crate::diff_html::escape;
use crate::error::PageError;
use crate::phui::Resources;
use crate::phui::form::{CheckboxLabel, Control, Token};
use crate::phui::page::Application;
use crate::phui::views::{Attribute, CrumbAction, DeferredPiece, Icon, ObjectItem, ObjectList};
use crate::search_page::{self, Engine};
use crate::state::WebState;
use crate::viewer::WebUser;

/// `PhabricatorProjectApplication`.
pub(crate) const PROJECTS: Application = Application {
    class: "PhabricatorProjectApplication",
    name: "Projects",
    icon: "fa-briefcase",
    glyph: "",
    searchable: true,
    help: &[(
        "Projects User Guide",
        "https://secure.phabricator.com/diviner/find/?name=Projects%20User%20Guide&type=article&jump=1",
    )],
};

/// `PhabricatorProjectSearchEngine`.
const ENGINE: Engine = Engine {
    class: "PhabricatorProjectSearchEngine",
    base: "/project/",
    application_uri: "/project/",
    parent_crumbs: &[],
    application: &PROJECTS,
    builtins: crate::search_engines::PROJECTS,
    can_export: false,
    can_use_in_panel: true,
    menu_crumb_actions: false,
    application_crumb: None,
    more_navigation: &[],
};

/// `PhabricatorProjectMaterializedMemberEdgeType::EDGECONST`.
const MATERIALIZED_MEMBER: i64 = phab_db::edges::PROJECT_MATERIALIZED_MEMBER;

/// The controls of the search form (`buildSearchForm()`) of a builtin
/// query.
#[expect(
    clippy::too_many_lines,
    reason = "the fields of `buildSearchForm()`, in order"
)]
fn controls(
    viewer: &WebUser,
    key: &str,
    icons: &Icons,
    spaces: bool,
) -> Result<Vec<Control>, PageError> {
    let user = &viewer.user;
    let viewer_token = || Token {
        key: user.phid.as_str().to_owned(),
        value: if user.real_name.is_empty() {
            user.user_name.clone()
        } else {
            format!("{} ({})", user.user_name, user.real_name)
        },
        icon: Some("fa-user".to_owned()),
        color: Some("blue".to_owned()),
        kind: "object",
    };
    let users = |label: &str, name: &str, tokens: Vec<Token>| Control::Tokenizer {
        label: label.to_owned(),
        name: name.to_owned(),
        datasource: "PhabricatorPeopleUserFunctionDatasource".to_owned(),
        placeholder: "Type a username or function...".to_owned(),
        tokens,
    };
    let text = |label: &str, name: &str| Control::Text {
        label: label.to_owned(),
        name: name.to_owned(),
        value: Some(String::new()),
        placeholder: None,
    };
    let options = |list: &[(&str, &str)]| -> Vec<(String, String)> {
        list.iter()
            .map(|(key, label)| ((*key).to_owned(), (*label).to_owned()))
            .collect()
    };
    let three_state = |label: &str, name: &str, value: &str, labels: [&str; 3]| Control::Select {
        label: label.to_owned(),
        name: name.to_owned(),
        value: Some(value.to_owned()),
        options: options(&[("", labels[0]), ("true", labels[1]), ("false", labels[2])]),
    };
    let icon_boxes = icons
        .search_icons()
        .ok_or(PageError::Fallback("unusual project icons"))?
        .into_iter()
        .map(|(key, icon, text)| (key, CheckboxLabel::Icon { icon, text }, false))
        .collect();
    let color_boxes = icons
        .color_map()
        .ok_or(PageError::Fallback("unusual project colors"))?
        .into_iter()
        .map(|(color, name)| (color.clone(), CheckboxLabel::Shade { color, name }, false))
        .collect();
    let mut controls = vec![
        text("Query", "query"),
        text("Name", "name"),
        users(
            "Members",
            "memberPHIDs",
            if key == "joined" {
                vec![viewer_token()]
            } else {
                Vec::new()
            },
        ),
        users(
            "Watchers",
            "watcherPHIDs",
            if key == "watching" {
                vec![viewer_token()]
            } else {
                Vec::new()
            },
        ),
        Control::Select {
            label: "Status".to_owned(),
            name: "status".to_owned(),
            value: Some(if key == "all" { "" } else { "active" }.to_owned()),
            options: options(&[
                ("active", "Show Only Active Projects"),
                ("archived", "Show Only Archived Projects"),
                ("all", "Show All Projects"),
            ]),
        },
        three_state(
            "Milestones",
            "isMilestone",
            "false",
            ["(Show All)", "Show Only Milestones", "Hide Milestones"],
        ),
        three_state(
            "Root Projects",
            "isRoot",
            "",
            [
                "(Show All)",
                "Show Only Root Projects",
                "Hide Root Projects",
            ],
        ),
        Control::Checkboxes {
            label: "Icons".to_owned(),
            name: "icons[]".to_owned(),
            boxes: icon_boxes,
        },
        Control::Checkboxes {
            label: "Colors".to_owned(),
            name: "colors[]".to_owned(),
            boxes: color_boxes,
        },
    ];
    if spaces {
        controls.push(crate::search_form::spaces_control());
    }
    controls.extend([
        Control::Select {
            label: "Order By".to_owned(),
            name: "order".to_owned(),
            value: None,
            options: options(&[
                ("name", "Name"),
                ("newest", "Creation (Newest First)"),
                ("oldest", "Creation (Oldest First)"),
                ("relevance", "Relevance"),
            ]),
        },
        Control::Submit {
            value: "Search".to_owned(),
        },
    ]);
    Ok(controls)
}

/// `/project/` (`key` is `None`) or `/project/query/<key>/` in the
/// Phabricator style.
#[expect(
    clippy::too_many_lines,
    reason = "one page, as PHP's controller draws it"
)]
pub(crate) async fn render<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    path: &str,
    key: Option<&str>,
    query: Option<&str>,
) -> Result<Response, PageError> {
    if key == Some("edit") {
        return search_page::manage_page(
            state,
            viewer,
            headers,
            &ENGINE,
            (query, crumb_actions(viewer)),
        )
        .await;
    }
    // A logged-out visitor: the builtin queries PHP gives them ("Active",
    // "All") and their pages, queries built from the parameters (which
    // PHP saves for them too) and the advanced search of the empty query;
    // saved queries are PHP's.
    let plain_advanced = key == Some("advanced")
        && (query.is_none_or(str::is_empty)
            || crate::search_form::edited_key(query)
                .ok()
                .flatten()
                .is_some_and(|edited| {
                    ENGINE
                        .builtins_of(true)
                        .iter()
                        .any(|(builtin, _)| *builtin == edited)
                }));
    if viewer.is_anonymous()
        && !plain_advanced
        && key.is_some_and(|key| ENGINE.builtin(Some(key)).is_none())
    {
        return Err(PageError::Fallback("logged out"));
    }
    if key.is_none() && search_page::has_query_data(query) {
        // PHP builds and saves a query from the parameters, then shows
        // it; what Rust leaves to PHP is checked before writing.
        ENGINE.check_saved(state, viewer, None).await?;
        search_page::request_cursor(path, query)?;
        let spaces = page_checks(state, viewer).await?;
        let saved = save_from_get(state, viewer, query, &spaces).await?;
        return render_saved(state, viewer, headers, (path, &saved, true), query).await;
    }
    if key == Some("advanced") {
        return render_advanced(state, viewer, headers, query).await;
    }
    if let Some(saved) = key
        .filter(|key| !matches!(*key, "advanced" | "edit") && ENGINE.builtin(Some(key)).is_none())
    {
        return render_saved(state, viewer, headers, (path, saved, false), query).await;
    }
    // The default query is one the viewer saved (pinned, or first).
    if let Some(saved) = ENGINE.saved_default(state, viewer, key).await? {
        search_page::require_objects(state, ("project", "project")).await?;
        return render_saved(state, viewer, headers, (path, &saved, false), query).await;
    }
    // `?after=` and `?before=`: the pager's pages.
    let (cursor, base) = search_page::PageCursor::parse_on(path, key, query)?;
    let (key, title) = ENGINE.check(state, viewer, key, None).await?;
    let spaces = page_checks(state, viewer).await?;
    let config = state.config();
    let scope = crate::harbormaster::Scope::new(state, viewer);
    let viewer_phid = viewer.user.phid.as_str().to_owned();
    let list_query = phab_app_project::web::ListQuery {
        member: (key == "joined").then(|| viewer_phid.clone()),
        watcher: (key == "watching").then(|| viewer_phid.clone()),
        active_only: key != "all",
    };
    let errors = search_page::invalid_cursor(
        state,
        cursor,
        ("project", "project"),
        "PhabricatorProjectQuery",
    )
    .await?;
    let sliced = if errors.is_empty() {
        phab_app_project::web::list_paged(
            &scope.request(),
            &list_query,
            &search_page::PageCursor::paging(cursor, crate::search_form::PAGE_SIZE),
        )
        .await
        .map_err(|error| match error {
            // PHP's exception for a cursor the viewer can't load.
            phab_conduit::MethodError::Conduit { .. } if cursor.is_some() => {
                PageError::Fallback("an invalid cursor")
            }
            other => crate::harbormaster::method_error(other),
        })?
    } else {
        phab_conduit::pager::Paged {
            items: Vec::new(),
            next: None,
            previous: None,
        }
    };
    let pager = search_page::Pager::from_paged(&base, cursor, &sliced, |project| project.id);
    let icons = Icons::load(config);
    let items = list_items(
        state,
        viewer,
        &spaces,
        &icons,
        sliced.items,
        pager.is_some(),
    )
    .await?;
    // The viewer's own token, which PHP renders from their handle.
    crate::hovercard::load_handles(state, viewer, std::slice::from_ref(&viewer.user.phid)).await?;
    let controls = controls(viewer, key, &icons, spaces.exist())?;
    let frame = search_page::Frame::load(state, viewer, headers).await?;
    let resources = Resources::new(0);
    let query = search_page::Query {
        result_actions: Vec::new(),
        key,
        title,
        controls,
        crumb_actions: crumb_actions(viewer),
        table: false,
        new_user: false,
        application_menu: None,
        pager,
        results: Box::new(move |resources: &mut Resources| {
            ObjectList {
                items,
                no_data: Some("No projects found.".to_owned()),
                ..ObjectList::default()
            }
            .render(resources)
        }),
    };
    search_page::render_errors(
        state, viewer, headers, path, &ENGINE, &frame, resources, query, errors,
    )
}

/// The results of a query panel of the builtin query `key`: the first
/// page of `limit` projects (the pager's page size otherwise), as the list
/// shows them, and whether there are more.
pub(crate) async fn panel_results<S: WebState>(
    state: &S,
    viewer: &WebUser,
    key: &str,
    limit: Option<usize>,
) -> Result<(Vec<ObjectItem>, bool), PageError> {
    // A logged-out visitor's panels: the builtin queries they have
    // ("Active", "All").
    if viewer.is_anonymous() && !matches!(key, "active" | "all") {
        return Err(PageError::Fallback("logged out"));
    }
    if ENGINE.builtin(Some(key)).is_none() {
        return Err(PageError::Fallback("the results of saved queries"));
    }
    let spaces = crate::system::spaces::ViewerSpaces::load(state, viewer).await?;
    if !spaces.any_active() {
        return Err(PageError::Fallback("a viewer without an active space"));
    }
    let scope = crate::harbormaster::Scope::new(state, viewer);
    let viewer_phid = viewer.user.phid.as_str().to_owned();
    let list_query = phab_app_project::web::ListQuery {
        member: (key == "joined").then(|| viewer_phid.clone()),
        watcher: (key == "watching").then(|| viewer_phid.clone()),
        active_only: key != "all",
    };
    let sliced = phab_app_project::web::list_paged(
        &scope.request(),
        &list_query,
        &search_page::PageCursor::paging(None, limit.unwrap_or(crate::search_form::PAGE_SIZE)),
    )
    .await
    .map_err(crate::harbormaster::method_error)?;
    let has_more = sliced.next.is_some();
    let icons = Icons::load(state.config());
    let items = list_items(state, viewer, &spaces, &icons, sliced.items, has_more).await?;
    Ok((items, has_more))
}

/// The checks of every page of the engine: the viewer's spaces (with an
/// active one when spaces exist), no subtypes or configured forms, and a
/// viewer who can create projects (whose crumb action is the builtin
/// form's).
async fn page_checks<S: WebState>(
    state: &S,
    viewer: &WebUser,
) -> Result<crate::system::spaces::ViewerSpaces, PageError> {
    let spaces = crate::system::spaces::ViewerSpaces::load(state, viewer).await?;
    if !spaces.any_active() {
        return Err(PageError::Fallback("a viewer without an active space"));
    }
    if state
        .config()
        .value("projects.subtypes")
        .is_some_and(|value| !value.is_null())
    {
        return Err(PageError::Fallback("project subtypes"));
    }
    if crate::favorites::has_stored_forms(state).await? {
        return Err(PageError::Fallback("configured project forms"));
    }
    let form = &crate::favorites::QUICK_CREATE[0];
    if !crate::favorites::has_application_capability(
        state,
        &viewer.user.viewer(),
        form.application,
        form.capability,
    )
    .await?
        && !viewer.is_anonymous()
    {
        return Err(PageError::Fallback("a viewer who can't create projects"));
    }
    Ok(spaces)
}

/// `buildApplicationCrumbs()`: the builtin create form; for a logged-out
/// visitor, who can't create projects, the `nocreate/` workflow, enabled
/// as PHP leaves it for them (`newCreateActionSpecifications()`).
fn crumb_actions(viewer: &WebUser) -> Vec<CrumbAction> {
    if viewer.is_anonymous() {
        return vec![CrumbAction {
            name: "Create Project".to_owned(),
            href: "/project/edit/nocreate/".to_owned(),
            icon: Some("fa-plus-square".to_owned()),
            workflow: true,
            disabled: false,
        }];
    }
    let form = &crate::favorites::QUICK_CREATE[0];
    vec![CrumbAction {
        name: form.name.to_owned(),
        href: form.uri.to_owned(),
        icon: Some("fa-plus".to_owned()),
        workflow: false,
        disabled: false,
    }]
}

/// `PhabricatorProjectListView::renderList()` of a page of `projects`
/// (`paged` when the pager shows).
async fn list_items<S: WebState>(
    state: &S,
    viewer: &WebUser,
    spaces: &crate::system::spaces::ViewerSpaces,
    icons: &Icons,
    projects: Vec<phab_app_project::storage::Project>,
    paged: bool,
) -> Result<Vec<ObjectItem>, PageError> {
    // `withSpaceIsArchived(false)`; the list has no milestones, whose
    // space is their parent's.
    let shown = projects.len();
    let projects: Vec<_> = projects
        .into_iter()
        .filter(|project| spaces.in_active_space(project.space_phid.as_ref()))
        .collect();
    if projects.len() != shown && paged {
        // PHP's query pages past them.
        return Err(PageError::Fallback(
            "projects of archived spaces on sliced lists",
        ));
    }
    let database = state.database();
    let phids: Vec<Phid> = projects
        .iter()
        .map(|project| project.phid.clone())
        .collect();
    let edges = phab_db::edges::load_edges(
        database,
        &phids,
        &[
            MATERIALIZED_MEMBER,
            phab_app_project::storage::OBJECT_HAS_WATCHER,
        ],
        Some(std::slice::from_ref(&viewer.user.phid)),
    )
    .await?;
    let member: HashSet<&Phid> = edges
        .iter()
        .filter(|edge| edge.edge_type == MATERIALIZED_MEMBER)
        .map(|edge| &edge.src)
        .collect();
    let watching: HashSet<&Phid> = edges
        .iter()
        .filter(|edge| edge.edge_type == phab_app_project::storage::OBJECT_HAS_WATCHER)
        .map(|edge| &edge.src)
        .collect();
    let images = crate::datasource::project_images(state, viewer, &projects).await?;

    // `PhabricatorProjectListView::renderList()`.
    let mut items = Vec::new();
    for project in &projects {
        let (Some(Value::String(icon)), Some(Value::String(icon_name))) =
            (icons.display_icon(project), icons.display_name(project))
        else {
            return Err(PageError::Fallback("unusual project icons"));
        };
        let image = images
            .get(&project.phid)
            .ok_or(PageError::Fallback("a project image Rust can't find"))?;
        let mut item = ObjectItem {
            space: spaces.context(project.space_phid.as_ref()),
            header: project.name.clone(),
            href: Some(format!("/project/view/{}/", project.id)),
            image_uri: Some(image.clone()),
            ..ObjectItem::default()
        };
        item.attributes.push(Attribute::Deferred(vec![
            DeferredPiece::Icon(Box::new(Icon::new(icon))),
            DeferredPiece::Html(format!(" {}", escape(&icon_name))),
        ]));
        if project.is_archived() {
            item.icons
                .push(("fa-ban".to_owned(), "Archived".to_owned()));
            item.disabled = true;
        }
        if member.contains(&project.phid) {
            item.icons.push(("fa-user".to_owned(), "Member".to_owned()));
        }
        if watching.contains(&project.phid) {
            item.icons
                .push(("fa-eye".to_owned(), "Watching".to_owned()));
        }
        items.push(item);
    }
    Ok(items)
}

/// The keys and aliases of the fields which read lists with
/// `getListFromRequest()` (users, subtypes, icons and colors).
const REQUEST_LISTS: &[&str] = &[
    "memberPHIDs",
    "member",
    "members",
    "watcherPHIDs",
    "watcher",
    "watchers",
    "subtypes",
    "subtype",
    "icons",
    "colors",
];

/// `GET /project/` with parameters: PHP builds the query from them
/// (`buildSavedQueryFromRequest()`, every field of the engine, in its
/// order), saves it (`saveQuery()`) and shows its results. Saves the query
/// Rust runs like PHP and returns its key; what Rust doesn't run (a
/// fulltext query, depths, subtypes, ancestors, IDs, user functions, the
/// relevance order, spaces) is PHP's, before anything is written.
async fn save_from_get<S: WebState>(
    state: &S,
    viewer: &WebUser,
    query: Option<&str>,
    spaces: &crate::system::spaces::ViewerSpaces,
) -> Result<String, PageError> {
    if spaces.exist() {
        // Their field joins the engine's.
        return Err(PageError::Fallback("saved queries of projects in spaces"));
    }
    let request = crate::search_form::RequestQuery::parse_with_lists(query, REQUEST_LISTS)?;
    if request.text(&["minDepth"], Value::Null) != Value::Null
        || request.text(&["maxDepth"], Value::Null) != Value::Null
    {
        return Err(PageError::Fallback("saved query parameters not ported"));
    }
    let list = |values: Vec<String>| Value::Array(values.into_iter().map(Value::String).collect());
    let mut parameters = serde_json::Map::new();
    let mut put = |key: &str, value: Value| {
        parameters.insert(key.to_owned(), value);
    };
    put(
        "name",
        request.text(&["name"], Value::String(String::new())),
    );
    put("slugs", request.list(&["slugs"]));
    put(
        "memberPHIDs",
        request
            .users(state, &["memberPHIDs", "member", "members"], false)
            .await?,
    );
    put(
        "watcherPHIDs",
        request
            .users(state, &["watcherPHIDs", "watcher", "watchers"], false)
            .await?,
    );
    put("status", request.text(&["status"], Value::Null));
    put("isMilestone", request.three_state(&["isMilestone"]));
    put("isRoot", request.three_state(&["isRoot"]));
    put("minDepth", Value::Null);
    put("maxDepth", Value::Null);
    put("subtypes", list(request.list_of(&["subtypes", "subtype"])));
    put("icons", list(request.list_of(&["icons"])));
    put("colors", list(request.list_of(&["colors"])));
    put(
        "parentPHIDs",
        request.list(&["parentPHIDs", "parent", "parents", "parentPHID"]),
    );
    put(
        "ancestorPHIDs",
        request.list(&["ancestorPHIDs", "ancestor", "ancestors", "ancestorPHID"]),
    );
    put(
        "query",
        request.text(&["query"], Value::String(String::new())),
    );
    put("ids", request.list(&["ids"]));
    put("phids", request.list(&["phids"]));
    put("order", request.text(&["order"], Value::Null));
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    // What Rust runs and shows like PHP, before saving.
    let saved = crate::search_form::SavedQuery {
        key: String::new(),
        parameters: parameters.clone(),
    };
    saved_query(state, viewer, &saved).await?;
    crate::saved_query_store::save(
        state.database(),
        ENGINE.class,
        &parameters,
        None,
        state.now(),
    )
    .await
}

/// The query of a saved query Rust runs, as `buildQueryFromParameters()`
/// reads it (see `projects::saved_filters()`); the PHID fields, which
/// the form shows only once they have a value, are PHP's.
async fn saved_query<S: WebState>(
    state: &S,
    viewer: &WebUser,
    saved: &crate::search_form::SavedQuery,
) -> Result<phab_app_project::web::SavedQuery, PageError> {
    // A logged-out visitor's `viewer()` (no PHID in PHP) stays a function,
    // which is PHP's.
    let filters = crate::projects::saved_filters_for(
        saved,
        (!viewer.is_anonymous()).then_some(viewer.user.phid.as_str()),
    )?;
    if filters
        .members
        .iter()
        .chain(&filters.watchers)
        .any(|token| crate::search_form::php_function_token(token))
    {
        return Err(PageError::Fallback("functions in saved queries"));
    }
    if !filters.parents.is_empty() {
        return Err(PageError::Fallback("saved query parameters not ported"));
    }
    if filters.order.as_deref() == Some("relevance") {
        return Err(PageError::Fallback("the relevance order"));
    }
    let scope = crate::harbormaster::Scope::new(state, viewer);
    if let Some(reason) = phab_app_project::web::unported_search(&scope.request())
        .await
        .map_err(crate::harbormaster::method_error)?
    {
        return Err(PageError::Fallback(reason));
    }
    Ok(filters)
}

/// The search form filled with a saved query's values, with "Save Query".
async fn saved_controls<S: WebState>(
    state: &S,
    viewer: &WebUser,
    saved: &crate::search_form::SavedQuery,
    icons: &Icons,
) -> Result<Vec<Control>, PageError> {
    let mut controls = controls(viewer, "", icons, false)?;
    for control in &mut controls {
        match control {
            Control::Text { name, value, .. } => *value = Some(saved.text(name)?),
            Control::Tokenizer { name, tokens, .. } => {
                *tokens =
                    crate::search_form::user_tokens(state, viewer, &saved.list(name)?).await?;
            }
            Control::Select { name, value, .. } => {
                *value = match name.as_str() {
                    "status" => Some(saved.text("status")?).filter(|status| !status.is_empty()),
                    "order" => saved.order()?,
                    other => Some(match saved.three_state(other)? {
                        None => String::new(),
                        Some(true) => "true".to_owned(),
                        Some(false) => "false".to_owned(),
                    }),
                };
            }
            Control::Checkboxes { name, boxes, .. } => {
                let checked = saved.list(name.trim_end_matches("[]"))?;
                for (key, _, on) in boxes.iter_mut() {
                    *on = checked.contains(key);
                }
            }
            _ => {}
        }
    }
    // `$user->isLoggedIn()`: visitors get no "Save Query".
    if let Some(last) = controls.last_mut()
        && !viewer.is_anonymous()
    {
        *last = crate::search_form::save_query_button(&saved.key);
    }
    Ok(controls)
}

/// `/project/query/advanced/[?query=<key>]`: the form alone, of the
/// saved query `key`, or of the empty query PHP builds from the request
/// and saves (`saveQuery()`, a GET write); no results, no "Save Query";
/// of a builtin query, the page of the named query with its form hidden.
/// The forms of named queries are PHP's.
async fn render_advanced<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    query: Option<&str>,
) -> Result<Response, PageError> {
    let edited = crate::search_form::edited_key(query)?;
    let spaces = page_checks(state, viewer).await?;
    if spaces.exist() {
        return Err(PageError::Fallback("saved queries of projects in spaces"));
    }
    let key = match edited {
        Some(key) if ENGINE.builtin(Some(&key)).is_some() => {
            // The builtin query as the viewer's named query, its form
            // hidden behind "Edit Query" (`wip/projects-tail-6`).
            let builtin = ENGINE
                .builtin(Some(&key))
                .map_or(key.as_str(), |builtin| builtin.0);
            let icons = Icons::load(state.config());
            // The viewer's own token, which PHP renders from their handle.
            crate::hovercard::load_handles(
                state,
                viewer,
                std::slice::from_ref(&viewer.user.phid),
            )
            .await?;
            let built = controls(viewer, builtin, &icons, false)?;
            let builtin_controls = move |_: &str| built.clone();
            return crate::diffusion::search::builtin_advanced(
                state,
                viewer,
                (headers, "/project/query/advanced/"),
                &ENGINE,
                builtin,
                crate::diffusion::search::Advanced {
                    empty: serde_json::Map::new(),
                    controls: Vec::new(),
                    builtin_controls: Some(&builtin_controls),
                    crumb_actions: crumb_actions(viewer),
                    navigation: Vec::new(),
                },
            )
            .await;
        }
        Some(key) => {
            if ENGINE
                .check_saved(state, viewer, Some(&key))
                .await?
                .is_some()
            {
                return Err(PageError::Fallback("the advanced search of a named query"));
            }
            key
        }
        None => {
            ENGINE.check_saved(state, viewer, None).await?;
            save_from_get(state, viewer, None, &spaces).await?
        }
    };
    let saved = crate::search_form::SavedQuery::load_any(state, ENGINE.class, &key).await?;
    let icons = Icons::load(state.config());
    let mut controls = saved_controls(state, viewer, &saved, &icons).await?;
    // `$run_query` is false: the form's button is "Search" alone.
    if let Some(last) = controls.last_mut() {
        *last = Control::Submit {
            value: "Search".to_owned(),
        };
    }
    let frame = search_page::Frame::load(state, viewer, headers).await?;
    let query = search_page::Query {
        result_actions: Vec::new(),
        key: "advanced",
        title: "Advanced Search",
        controls,
        crumb_actions: crumb_actions(viewer),
        table: false,
        new_user: false,
        application_menu: None,
        pager: None,
        results: Box::new(|_: &mut Resources| String::new()),
    };
    search_page::render_saved(
        state,
        viewer,
        headers,
        "/project/query/advanced/",
        &ENGINE,
        &frame,
        Resources::new(0),
        query,
        search_page::Saved {
            advanced: true,
            ..search_page::Saved::default()
        },
    )
}

/// `/project/query/<key>/` of a query somebody saved without naming it,
/// which PHP shows as an "Advanced Search" with its form open, or the
/// default page of a query built from the request (`from_request`), whose
/// parameters stay in the pager's links.
async fn render_saved<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    (path, key, from_request): (&str, &str, bool),
    query: Option<&str>,
) -> Result<Response, PageError> {
    // The default page of a query the viewer saved reads only cursors.
    let is_default = !from_request && path == ENGINE.base;
    let (cursor, base) = if from_request {
        search_page::request_cursor(path, query)?
    } else {
        search_page::PageCursor::parse_on(path, (!is_default).then_some(key), query)?
    };
    let name = ENGINE.check_saved(state, viewer, Some(key)).await?;
    let spaces = page_checks(state, viewer).await?;
    if spaces.exist() {
        return Err(PageError::Fallback("saved queries of projects in spaces"));
    }
    let saved = crate::search_form::SavedQuery::load_any(state, ENGINE.class, key).await?;
    let filters = saved_query(state, viewer, &saved).await?;
    let errors = search_page::invalid_cursor(
        state,
        cursor,
        ("project", "project"),
        "PhabricatorProjectQuery",
    )
    .await?;
    let scope = crate::harbormaster::Scope::new(state, viewer);
    let sliced = if errors.is_empty() {
        phab_app_project::web::list_saved_paged(
            &scope.request(),
            &filters,
            &search_page::PageCursor::paging(cursor, saved.page_size()),
        )
        .await
        .map_err(|error| match error {
            phab_conduit::MethodError::Conduit { .. } if cursor.is_some() => {
                PageError::Fallback("an invalid cursor")
            }
            other => crate::search_form::query_error(other),
        })?
    } else {
        phab_conduit::pager::Paged {
            items: Vec::new(),
            next: None,
            previous: None,
        }
    };
    let pager = search_page::Pager::from_paged(&base, cursor, &sliced, |project| project.id);
    if pager.is_some() && base.is_empty() {
        return Err(PageError::Fallback("pager links Rust can't write"));
    }
    let icons = Icons::load(state.config());
    let items = list_items(
        state,
        viewer,
        &spaces,
        &icons,
        sliced.items,
        pager.is_some(),
    )
    .await?;
    let controls = saved_controls(state, viewer, &saved, &icons).await?;
    let frame = search_page::Frame::load(state, viewer, headers).await?;
    let resources = Resources::new(0);
    let query = search_page::Query {
        result_actions: Vec::new(),
        key: "advanced",
        title: "Advanced Search",
        controls,
        crumb_actions: crumb_actions(viewer),
        table: false,
        new_user: false,
        application_menu: None,
        pager,
        results: Box::new(move |resources: &mut Resources| {
            ObjectList {
                items,
                no_data: Some("No projects found.".to_owned()),
                ..ObjectList::default()
            }
            .render(resources)
        }),
    };
    search_page::render_saved(
        state,
        viewer,
        headers,
        path,
        &ENGINE,
        &frame,
        resources,
        query,
        search_page::Saved {
            key: Some(key.to_owned()),
            name,
            from_request,
            query_errors: errors,
            ..search_page::Saved::default()
        },
    )
}
