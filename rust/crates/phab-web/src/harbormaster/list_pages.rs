//! Harbormaster's lists in the Phabricator style, on
//! [`crate::search_page`]: the buildables (`/harbormaster/`,
//! `HarbormasterBuildableSearchEngine` with the navigation
//! `HarbormasterBuildableListController` adds), the builds
//! (`/harbormaster/build/`, `HarbormasterBuildSearchEngine`, listed by
//! `HarbormasterBuildView`) and the build plans (`/harbormaster/plan/`,
//! `HarbormasterBuildPlanSearchEngine`, with the "Create Build Plan"
//! crumb), and their builtin queries.
//!
//! Left to PHP (`421`), on top of what [`crate::search_page`] leaves it
//! (any query string but the pager's cursor, which the build plans,
//! sorted by name, leave to PHP too): objects the viewer
//! can't see (their handles), initiators other than users, plans with
//! tags, and configured plan forms for viewers who may create plans
//! (whose crumb lists the edit engine's forms).

use axum::http::HeaderMap;
use axum::response::Response;
use phab_app_harbormaster::web as harbormaster;
use phab_core::Phid;

use super::phabricator::HARBORMASTER;
use super::{Scope, method_error, status};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::page_handles::PageHandles;
use crate::phui::Resources;
use crate::phui::form::{CheckboxLabel, Control, Token};
use crate::phui::views::{Attribute, ObjectItem, ObjectList};
use crate::search_page::{self, Engine, Pager};
use crate::state::WebState;
use crate::viewer::WebUser;

/// `PhabricatorApplicationSearchEngine`'s page size.
const PAGE_SIZE: usize = 100;

/// `HarbormasterBuildableSearchEngine`, with the navigation of
/// `HarbormasterBuildableListController`.
const BUILDABLES: Engine = Engine {
    class: "HarbormasterBuildableSearchEngine",
    base: "/harbormaster/",
    application_uri: "/harbormaster/",
    parent_crumbs: &[],
    application: &HARBORMASTER,
    builtins: &[("all", "All Buildables")],
    can_export: false,
    can_use_in_panel: true,
    menu_crumb_actions: false,
    application_crumb: None,
    more_navigation: &[
        ("Builds", &[("Browse Builds", "/harbormaster/build/")]),
        (
            "Build Plans",
            &[("Manage Build Plans", "/harbormaster/plan/")],
        ),
    ],
};

/// `HarbormasterBuildSearchEngine`.
const BUILDS: Engine = Engine {
    class: "HarbormasterBuildSearchEngine",
    base: "/harbormaster/build/",
    application_uri: "/harbormaster/",
    parent_crumbs: &[],
    application: &HARBORMASTER,
    builtins: &[
        ("initiated", "My Builds"),
        ("all", "All Builds"),
        ("waiting", "Waiting"),
        ("active", "Active"),
        ("completed", "Completed"),
    ],
    can_export: false,
    can_use_in_panel: true,
    menu_crumb_actions: false,
    application_crumb: None,
    more_navigation: &[],
};

/// `HarbormasterBuildPlanSearchEngine`, whose list controller adds the
/// edit engine's "Create Build Plan" crumb.
const PLANS: Engine = Engine {
    menu_crumb_actions: true,
    application_crumb: None,
    ..super::phabricator::PLAN_ENGINE
};

/// The statuses of the builtin build queries
/// (`HarbormasterBuildStatus::get*StatusConstants()`).
fn build_statuses(key: &str) -> &'static [&'static str] {
    match key {
        "waiting" => &["inactive", "pending"],
        "active" => &["building", "paused"],
        "completed" => &["passed", "failed", "aborted", "error", "deadlocked"],
        _ => &[],
    }
}

/// The "Order By" select of engines ordering by creation.
fn order_control(extra: &[(&str, &str)]) -> Control {
    let mut options: Vec<(String, String)> = extra
        .iter()
        .map(|(key, name)| ((*key).to_owned(), (*name).to_owned()))
        .collect();
    options.push(("newest".to_owned(), "Creation (Newest First)".to_owned()));
    options.push(("oldest".to_owned(), "Creation (Oldest First)".to_owned()));
    Control::Select {
        label: "Order By".to_owned(),
        name: "order".to_owned(),
        value: None,
        options,
    }
}

/// An empty tokenizer of the search form.
fn tokenizer(label: &str, name: &str, datasource: &str, placeholder: &str) -> Control {
    Control::Tokenizer {
        label: label.to_owned(),
        name: name.to_owned(),
        datasource: datasource.to_owned(),
        placeholder: placeholder.to_owned(),
        tokens: Vec::new(),
    }
}

fn submit() -> Control {
    Control::Submit {
        value: "Search".to_owned(),
    }
}

/// `/harbormaster/` (`key` is `None`) or `/harbormaster/query/<key>/`.
pub(crate) async fn buildables<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    path: &str,
    (key, query): (Option<&str>, Option<&str>),
) -> Result<Response, PageError> {
    if key == Some("advanced") {
        return crate::diffusion::search::empty_advanced(
            state,
            viewer,
            (headers, path, query),
            &BUILDABLES,
            crate::diffusion::search::Advanced {
                empty: crate::diffusion::search::parameters(serde_json::json!({
                    "objectPHIDs": [], "containerPHIDs": [], "statuses": [], "manual": null,
                    "ids": [], "phids": [], "order": null,
                })),
                controls: buildable_controls(),
                builtin_controls: Some(&|_| buildable_controls()),
                crumb_actions: Vec::new(),
                navigation: Vec::new(),
            },
        )
        .await;
    }
    // `?after=` and `?before=`: the pager's pages.
    let (cursor, base) = search_page::PageCursor::parse_on(path, key, query)?;
    let (key, title) = BUILDABLES.check(state, viewer, key, None).await?;
    let errors = search_page::invalid_cursor(
        state,
        cursor,
        ("harbormaster", "harbormaster_buildable"),
        "HarbormasterBuildableQuery",
    )
    .await?;
    let (items, page) = if errors.is_empty() {
        buildable_items(
            state,
            viewer,
            &search_page::PageCursor::paging(cursor, PAGE_SIZE),
        )
        .await
        .map_err(|error| match error {
            ItemsError::Query(error) => cursor_error(error, cursor),
            ItemsError::Page(error) => error,
        })?
    } else {
        (Vec::new(), empty_page())
    };
    let frame = search_page::Frame::load(state, viewer, headers).await?;
    let controls = buildable_controls();
    let query = search_page::Query {
        key,
        title,
        controls,
        crumb_actions: Vec::new(),
        result_actions: Vec::new(),
        table: false,
        new_user: false,
        application_menu: None,
        pager: Pager::from_cursor(
            &base,
            cursor,
            page.next.map(|id| id.to_string()),
            page.previous.map(|id| id.to_string()),
        ),
        results: Box::new(move |resources: &mut Resources| {
            ObjectList {
                items,
                no_data: Some("No buildables found.".to_owned()),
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
        &BUILDABLES,
        &frame,
        Resources::new(0),
        query,
        errors,
    )
}

/// Why a list's items failed: its query (whose cursor errors are
/// PHP's), or the page.
pub(crate) enum ItemsError {
    Query(phab_conduit::MethodError),
    Page(PageError),
}

impl From<ItemsError> for PageError {
    fn from(error: ItemsError) -> Self {
        match error {
            ItemsError::Query(error) => method_error(error),
            ItemsError::Page(error) => error,
        }
    }
}

/// The buildables of a page of `HarbormasterBuildableSearchEngine`'s
/// "All Buildables", as `renderResultList()` lists them, with the page.
pub(crate) async fn buildable_items<S: WebState>(
    state: &S,
    viewer: &WebUser,
    paging: &phab_conduit::pager::Paging,
) -> Result<(Vec<ObjectItem>, harbormaster::Page<harbormaster::Buildable>), ItemsError> {
    let scope = Scope::new(state, viewer);
    let page = harbormaster::buildables_page(&scope.request(), paging)
        .await
        .map_err(ItemsError::Query)?;
    // `getHarbormasterBuildableDisplayPHID()`: a diff shows its revision.
    let objects: Vec<Phid> = page
        .items
        .iter()
        .map(|buildable| buildable.object_phid.clone())
        .collect();
    let revisions = harbormaster::diff_revisions(state.database(), &objects)
        .await
        .map_err(|error| ItemsError::Page(error.into()))?;
    let mut phids = Vec::new();
    let mut displays = Vec::new();
    for buildable in &page.items {
        let display = revisions
            .get(&buildable.object_phid)
            .cloned()
            .unwrap_or_else(|| buildable.object_phid.clone());
        phids.push(display.clone());
        phids.push(buildable.object_phid.clone());
        if let Some(container) = buildable
            .container_phid
            .as_deref()
            .filter(|container| !container.is_empty())
        {
            phids.push(Phid::new(container));
        }
        displays.push(display);
    }
    let handles = super::load_handles(state, &scope, &phids)
        .await
        .map_err(ItemsError::Page)?;
    let name = |phid: &Phid, full: bool| -> Result<String, PageError> {
        let handle = super::handle(&handles, phid);
        if handle.uri.is_none() {
            return Err(PageError::Fallback("objects the viewer can't see"));
        }
        Ok(if full {
            handle.full_name.clone()
        } else {
            handle.name.clone()
        })
    };
    let mut items = Vec::new();
    for (buildable, display) in page.items.iter().zip(&displays) {
        let mut attributes = Vec::new();
        if let Some(container) = buildable
            .container_phid
            .as_deref()
            .filter(|container| !container.is_empty() && *container != display.as_str())
        {
            attributes.push(Attribute::Html(escape(
                &name(&Phid::new(container), false).map_err(ItemsError::Page)?,
            )));
        }
        if buildable.object_phid != *display {
            attributes.push(Attribute::Html(escape(
                &name(&buildable.object_phid, true).map_err(ItemsError::Page)?,
            )));
        }
        let mut icons = Vec::new();
        if buildable.is_manual {
            icons.push(("fa-wrench grey".to_owned(), "Manual".to_owned()));
        }
        let status = status::buildable(&buildable.status);
        items.push(ObjectItem {
            object_name: Some(format!("Buildable {}", buildable.id)),
            header: name(display, true).map_err(ItemsError::Page)?,
            href: Some(format!("/B{}", buildable.id)),
            attributes,
            icons,
            status_icon: Some((format!("{} {}", status.icon, status.color), status.name)),
            ..ObjectItem::default()
        });
    }
    Ok((items, page))
}

/// The builds of a page of the builtin query `key` of
/// `HarbormasterBuildSearchEngine`, as `renderResultList()` lists them
/// (their dates and initiators render now), with the page.
pub(crate) async fn build_items<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (chrome, resources): (&crate::phui::page::Chrome, &mut Resources),
    key: &str,
    paging: &phab_conduit::pager::Paging,
) -> Result<(Vec<ObjectItem>, harbormaster::Page<harbormaster::Build>), ItemsError> {
    let scope = Scope::new(state, viewer);
    let request = scope.request();
    let statuses: Vec<String> = build_statuses(key)
        .iter()
        .map(|status| (*status).to_owned())
        .collect();
    // A logged-out visitor's "My Builds": `initiatorPHID IN ('')`, which
    // no build matches.
    let initiators = [viewer.user.phid.as_str().to_owned()];
    let page = harbormaster::builds_page(
        &request,
        (!statuses.is_empty()).then_some(&statuses[..]),
        (key == "initiated").then_some(&initiators[..]),
        paging,
    )
    .await
    .map_err(ItemsError::Query)?;
    // `HarbormasterBuildView`: the buildables' objects and the
    // initiators, by their handles.
    let buildables = harbormaster::buildables_by_phid(
        &request,
        &page
            .items
            .iter()
            .map(|build| build.buildable_phid.clone())
            .collect::<Vec<_>>(),
    )
    .await
    .map_err(ItemsError::Query)?;
    let plans = harbormaster::plans_by_phid(
        &request,
        &page
            .items
            .iter()
            .map(|build| build.plan_phid.clone())
            .collect::<Vec<_>>(),
    )
    .await
    .map_err(ItemsError::Query)?;
    let objects: Vec<Phid> = buildables
        .iter()
        .map(|buildable| buildable.object_phid.clone())
        .collect();
    let object_handles = super::load_handles(state, &scope, &objects)
        .await
        .map_err(ItemsError::Page)?;
    let initiator_of = |build: &harbormaster::Build| {
        build
            .initiator_phid
            .as_deref()
            .filter(|phid| phab_core::php::is_truthy_str(phid))
            .map(Phid::new)
    };
    let initiators: Vec<Phid> = page.items.iter().filter_map(initiator_of).collect();
    let initiator_handles = PageHandles::load(state, viewer, &initiators)
        .await
        .map_err(ItemsError::Page)?;
    let mut items = Vec::new();
    for build in &page.items {
        let buildable = buildables
            .iter()
            .find(|buildable| buildable.phid == build.buildable_phid)
            .ok_or(ItemsError::Page(PageError::Fallback(
                "a visible build without its buildable",
            )))?;
        let object = super::handle(&object_handles, &buildable.object_phid);
        if object.uri.is_none() {
            return Err(ItemsError::Page(PageError::Fallback(
                "objects the viewer can't see",
            )));
        }
        let status = status::build(&build.status);
        let mut item = ObjectItem {
            object_name: Some(format!("Build {}", build.id)),
            header: super::build_name(build, &plans),
            href: Some(format!("/harbormaster/build/{}/", build.id)),
            icons: vec![(
                "none".to_owned(),
                chrome.dual_datetime(resources, build.dates.0),
            )],
            attributes: vec![Attribute::Html(escape(&object.name))],
            status_icon: Some((format!("{} {}", status.icon, status.color), status.name)),
            ..ObjectItem::default()
        };
        if let Some(initiator) = initiator_of(build) {
            item.bylines.push(
                initiator_handles
                    .link(resources, &initiator, false)
                    .map_err(ItemsError::Page)?,
            );
        }
        items.push(item);
    }
    Ok((items, page))
}

/// The plans of a page of the builtin query `key` of
/// `HarbormasterBuildPlanSearchEngine` (from `cursor`, `size` a page), as
/// `renderResultList()` lists them, with the page's IDs.
pub(crate) async fn plan_items<S: WebState>(
    state: &S,
    viewer: &WebUser,
    key: &str,
    (cursor, size): (Option<search_page::PageCursor>, usize),
) -> Result<(Vec<ObjectItem>, phab_conduit::pager::Paged<i64>), PageError> {
    let scope = Scope::new(state, viewer);
    let active = ["active".to_owned()];
    let mut plans =
        harbormaster::all_plans(&scope.request(), (key == "active").then_some(&active[..]))
            .await
            .map_err(method_error)?;
    // The query's default order (`getBuiltinOrders()`): by name, then the
    // newest first, as MySQL collates the names; it pages by the cursor
    // plan's name and ID, so the list is paged in that order.
    if !plans.is_empty() {
        let database = state.database();
        let sql = format!(
            "SELECT id FROM {} WHERE id IN ({}) ORDER BY name ASC, id DESC",
            database.table("harbormaster", "harbormaster_buildplan"),
            phab_db::placeholders(plans.len())
        );
        let order = phab_db::bind_all(phab_db::sqlx::query(&sql), plans.iter().map(|plan| plan.id))
            .fetch_all(database.pool())
            .await
            .map_err(phab_db::DbError::from)?
            .iter()
            .map(|row| phab_db::rows::int(row, "id"))
            .collect::<Result<Vec<i64>, _>>()?;
        plans.sort_by_key(|plan| order.iter().position(|id| *id == plan.id));
    }
    let sliced = search_page::page_list(&plans, |plan| plan.id, cursor, size)?;
    let ids = phab_conduit::pager::Paged {
        items: sliced.items.iter().map(|plan| plan.id).collect(),
        next: sliced.next.as_ref().map(|plan| plan.id),
        previous: sliced.previous.as_ref().map(|plan| plan.id),
    };
    let plans = sliced.items;
    let plan_phids: Vec<Phid> = plans.iter().map(|plan| plan.phid.clone()).collect();
    if !phab_db::edges::load_edges(
        state.database(),
        &plan_phids,
        &[phab_db::edges::OBJECT_HAS_PROJECT],
        None,
    )
    .await?
    .is_empty()
    {
        return Err(PageError::Fallback("plans with tags"));
    }
    let items: Vec<ObjectItem> = plans
        .iter()
        .map(|plan| {
            let mut icons = Vec::new();
            if plan.auto_key.is_some() {
                icons.push(("fa-lock grey".to_owned(), "Autoplan".to_owned()));
            }
            ObjectItem {
                object_name: Some(format!("Plan {}", plan.id)),
                header: harbormaster::plan_name(plan),
                href: Some(format!("/harbormaster/plan/{}/", plan.id)),
                disabled: plan.status == "disabled",
                icons,
                attributes: vec![Attribute::Html(NO_PROJECTS.to_owned())],
                ..ObjectItem::default()
            }
        })
        .collect();
    Ok((items, ids))
}

/// The page of a query which raised an exception: nothing.
fn empty_page<T>() -> harbormaster::Page<T> {
    harbormaster::Page {
        items: Vec::new(),
        next: None,
        previous: None,
    }
}

/// `buildSearchForm()` of the buildables' builtin query.
fn buildable_controls() -> Vec<Control> {
    let boxes = [
        ("preparing", "Preparing"),
        ("building", "Building"),
        ("passed", "Passed"),
        ("failed", "Failed"),
    ]
    .iter()
    .map(|(value, label)| {
        (
            (*value).to_owned(),
            CheckboxLabel::Text((*label).to_owned()),
            false,
        )
    })
    .collect();
    let text = |label: &str, name: &str, placeholder: &str| Control::Text {
        label: label.to_owned(),
        name: name.to_owned(),
        value: Some(String::new()),
        placeholder: Some(placeholder.to_owned()),
    };
    vec![
        text("Objects", "objectPHIDs", "rXabcdef, PHID-DIFF-1234, ..."),
        text("Containers", "containerPHIDs", "rXYZ, R123, D456, ..."),
        Control::Checkboxes {
            label: "Statuses".to_owned(),
            name: "statuses[]".to_owned(),
            boxes,
        },
        Control::Select {
            label: "Manual".to_owned(),
            name: "manual".to_owned(),
            value: Some(String::new()),
            options: [
                ("", "(Show All)"),
                ("true", "Show Only Manual Builds"),
                ("false", "Show Only Automated Builds"),
            ]
            .iter()
            .map(|(key, name)| ((*key).to_owned(), (*name).to_owned()))
            .collect(),
        },
        order_control(&[]),
        submit(),
    ]
}

/// A query's error: PHP's exception for a cursor which names no object
/// is left to PHP.
fn cursor_error(
    error: phab_conduit::MethodError,
    cursor: Option<search_page::PageCursor>,
) -> PageError {
    match error {
        phab_conduit::MethodError::Conduit { .. } if cursor.is_some() => {
            PageError::Fallback("an invalid cursor")
        }
        other => method_error(other),
    }
}

/// `/harbormaster/build/` or `/harbormaster/build/query/<key>/`.
pub(crate) async fn builds<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    path: &str,
    (key, query): (Option<&str>, Option<&str>),
) -> Result<Response, PageError> {
    if key == Some("advanced") {
        return crate::diffusion::search::empty_advanced(
            state,
            viewer,
            (headers, path, query),
            &BUILDS,
            crate::diffusion::search::Advanced {
                empty: crate::diffusion::search::parameters(serde_json::json!({
                    "plans": [], "buildables": [], "statuses": [], "initiators": [],
                    "ids": [], "phids": [], "order": null,
                })),
                controls: build_controls(viewer, ""),
                builtin_controls: Some(&|key| build_controls(viewer, key)),
                crumb_actions: Vec::new(),
                navigation: Vec::new(),
            },
        )
        .await;
    }
    // `?after=` and `?before=`: the pager's pages.
    let (cursor, base) = search_page::PageCursor::parse_on(path, key, query)?;
    let (key, title) = BUILDS.check(state, viewer, key, None).await?;
    let errors = search_page::invalid_cursor(
        state,
        cursor,
        ("harbormaster", "harbormaster_build"),
        "HarbormasterBuildQuery",
    )
    .await?;
    if let (Some(cursor), true) = (cursor, errors.is_empty()) {
        // `newInternalCursorFromExternalCursor()` loads the cursor's build
        // with `executeOne()`, whose `didFilterPage()` raises the policy
        // exception of a plan the viewer can't see.
        let scope = Scope::new(state, viewer);
        let request = scope.request();
        let id =
            i64::try_from(cursor.id()).map_err(|_| PageError::Fallback("an invalid cursor"))?;
        if let harbormaster::Lookup::Visible(build) = harbormaster::build(&request, id)
            .await
            .map_err(method_error)?
        {
            super::plan::hidden_plans_check(
                state,
                &request,
                std::slice::from_ref(&build.plan_phid),
            )
            .await?;
        }
    }
    let frame = search_page::Frame::load(state, viewer, headers).await?;
    let mut resources = Resources::new(0);
    let (items, page) = if errors.is_empty() {
        build_items(
            state,
            viewer,
            (&frame.chrome, &mut resources),
            key,
            &search_page::PageCursor::paging(cursor, PAGE_SIZE),
        )
        .await
        .map_err(|error| match error {
            ItemsError::Query(error) => cursor_error(error, cursor),
            ItemsError::Page(error) => error,
        })?
    } else {
        (Vec::new(), empty_page())
    };
    let controls = build_controls(viewer, key);
    let query = search_page::Query {
        key,
        title,
        controls,
        crumb_actions: Vec::new(),
        result_actions: Vec::new(),
        table: false,
        new_user: false,
        application_menu: None,
        pager: Pager::from_cursor(
            &base,
            cursor,
            page.next.map(|id| id.to_string()),
            page.previous.map(|id| id.to_string()),
        ),
        results: Box::new(move |resources: &mut Resources| {
            ObjectList {
                items,
                no_data: Some("No builds found.".to_owned()),
                ..ObjectList::default()
            }
            .render(resources)
        }),
    };
    search_page::render_errors(
        state, viewer, headers, path, &BUILDS, &frame, resources, query, errors,
    )
}

/// `buildSearchForm()` of a builtin build query: its statuses, and the
/// viewer as the initiator of "My Builds".
fn build_controls(viewer: &WebUser, key: &str) -> Vec<Control> {
    let status_tokens = build_statuses(key)
        .iter()
        .map(|key| {
            let status = status::build(key);
            Token {
                key: (*key).to_owned(),
                value: status.name,
                icon: Some(status.icon.to_owned()),
                color: Some(status.color.to_owned()),
                kind: "",
            }
        })
        .collect();
    let initiator_tokens = if key == "initiated" && viewer.is_anonymous() {
        // `buildSavedQueryFromBuiltin()` constrains the initiators to the
        // visitor's null PHID, which no build has: its token is the
        // handle of no object.
        vec![Token {
            key: String::new(),
            value: "Unknown Object (????)".to_owned(),
            icon: None,
            color: Some("blue".to_owned()),
            kind: "object",
        }]
    } else if key == "initiated" {
        vec![Token {
            key: viewer.user.phid.as_str().to_owned(),
            value: format!("{} ({})", viewer.user.user_name, viewer.user.real_name),
            icon: Some("fa-user".to_owned()),
            color: Some("blue".to_owned()),
            kind: "object",
        }]
    } else {
        Vec::new()
    };
    vec![
        tokenizer(
            "Build Plans",
            "plans",
            "HarbormasterBuildPlanDatasource",
            "Type a build plan name...",
        ),
        Control::Tokenizer {
            label: "Statuses".to_owned(),
            name: "statuses".to_owned(),
            datasource: "HarbormasterBuildStatusDatasource".to_owned(),
            placeholder: "Type a build status name...".to_owned(),
            tokens: status_tokens,
        },
        Control::Tokenizer {
            label: "Initiators".to_owned(),
            name: "initiators".to_owned(),
            datasource: "HarbormasterBuildInitiatorDatasource".to_owned(),
            placeholder: "Type the name of a user, application or Herald rule...".to_owned(),
            tokens: initiator_tokens,
        },
        order_control(&[]),
        submit(),
    ]
}

/// `/harbormaster/plan/` or `/harbormaster/plan/query/<key>/`.
pub(crate) async fn plans<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    path: &str,
    (key, query): (Option<&str>, Option<&str>),
) -> Result<Response, PageError> {
    if key == Some("advanced") {
        // `projectPHIDs` comes from `PhabricatorProjectsSearchEngineExtension`,
        // enabled only while Projects is installed.
        if !phab_policy::ApplicationPolicies::from_config(state.config())
            .is_installed("PhabricatorProjectApplication")
        {
            return Err(PageError::Fallback(
                "the advanced search of an install without Projects",
            ));
        }
        viewer
            .require_application(state, PLANS.application.class)
            .await?;
        let create = plan_create_action(state, viewer).await?;
        return crate::diffusion::search::empty_advanced(
            state,
            viewer,
            (headers, path, query),
            &PLANS,
            crate::diffusion::search::Advanced {
                empty: crate::diffusion::search::parameters(serde_json::json!({
                    "match": "", "status": [], "ids": [], "phids": [],
                    "subscriberPHIDs": [], "projectPHIDs": [], "order": null,
                })),
                controls: plan_controls(""),
                builtin_controls: Some(&plan_controls),
                crumb_actions: vec![create],
                navigation: Vec::new(),
            },
        )
        .await;
    }
    // `?after=` and `?before=`: the pager's pages.
    let (cursor, base) = search_page::PageCursor::parse_on(path, key, query)?;
    let (key, title) = PLANS.check(state, viewer, key, None).await?;
    let create = plan_create_action(state, viewer).await?;
    let errors = search_page::invalid_cursor(
        state,
        cursor,
        ("harbormaster", "harbormaster_buildplan"),
        "HarbormasterBuildPlanQuery",
    )
    .await?;
    let (items, pager) = if errors.is_empty() {
        let (items, sliced) = plan_items(state, viewer, key, (cursor, PAGE_SIZE)).await?;
        let pager = Pager::from_paged(&base, cursor, &sliced, |id| *id);
        (items, pager)
    } else {
        (Vec::new(), None)
    };
    let frame = search_page::Frame::load(state, viewer, headers).await?;
    let controls = plan_controls(key);
    let query = search_page::Query {
        key,
        title,
        controls,
        crumb_actions: vec![create],
        result_actions: Vec::new(),
        table: false,
        new_user: false,
        application_menu: None,
        pager,
        results: Box::new(move |resources: &mut Resources| {
            ObjectList {
                items,
                no_data: Some("No build plans found.".to_owned()),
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
        &PLANS,
        &frame,
        Resources::new(0),
        query,
        errors,
    )
}

/// `addActionToCrumbs()`: viewers who may create plans get the edit
/// engine's forms.
async fn plan_create_action<S: WebState>(
    state: &S,
    viewer: &WebUser,
) -> Result<crate::phui::views::CrumbAction, PageError> {
    search_page::CreateForm {
        engine: "harbormaster.buildplan",
        application: super::APPLICATION,
        capability: ("harbormaster.plans", "admin"),
        name: "Create Build Plan",
        edit_uri: "/harbormaster/plan/edit/",
    }
    .crumb_action(state, viewer)
    .await
}

/// `buildSearchForm()` of a builtin plan query: "Active Plans" checks
/// the active status.
fn plan_controls(key: &str) -> Vec<Control> {
    let boxes = [("active", "Active"), ("disabled", "Disabled")]
        .iter()
        .map(|(value, label)| {
            (
                (*value).to_owned(),
                CheckboxLabel::Text((*label).to_owned()),
                key == "active" && *value == "active",
            )
        })
        .collect();
    vec![
        Control::Text {
            label: "Name Contains".to_owned(),
            name: "match".to_owned(),
            value: Some(String::new()),
            placeholder: None,
        },
        Control::Checkboxes {
            label: "Status".to_owned(),
            name: "status[]".to_owned(),
            boxes,
        },
        tokenizer(
            "Subscribers",
            "subscriberPHIDs",
            "PhabricatorMetaMTAMailableFunctionDatasource",
            "Type a username, project, mailing list, package, or function...",
        ),
        tokenizer(
            "Tags",
            "projectPHIDs",
            "PhabricatorProjectLogicalDatasource",
            "Type a project name or function...",
        ),
        order_control(&[("name", "Name")]),
        submit(),
    ]
}

/// `PHUIHandleTagListView` of a plan without projects: its slim
/// placeholder tag.
const NO_PROJECTS: &str = "<ul class=\"phabricator-handle-tag-list \"><li \
     class=\"phabricator-handle-tag-list-item\"><span class=\"phui-tag-view phui-tag-type-shade \
     phui-tag-placeholder phui-tag-slim phui-tag-shade \"><span class=\"phui-tag-core \">No \
     Projects</span></span></li></ul>";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_build_queries_constrain_statuses() {
        assert_eq!(build_statuses("waiting"), &["inactive", "pending"]);
        assert_eq!(build_statuses("all"), &[] as &[&str]);
    }
}
