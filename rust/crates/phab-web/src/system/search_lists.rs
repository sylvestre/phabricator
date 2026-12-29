//! The lists of spaces and bulk jobs in the Phabricator style:
//! `PhabricatorSpacesNamespaceSearchEngine` and
//! `PhabricatorWorkerBulkJobSearchEngine` on [`crate::search_page`], for
//! installs without them: the engines' new user view (spaces) or their
//! empty lists; the spaces the viewer sees.
//!
//! Left to PHP (`421`), on top of what [`crate::search_page`] leaves it:
//! bulk jobs the viewer can see (their items aren't ported), and cursors
//! of spaces outside the list.

use axum::http::HeaderMap;
use axum::response::Response;
use phab_db::DbError;
use phab_policy::Capability;

use crate::error::PageError;
use crate::phui::form::{Control, Token};
use crate::phui::page::Application;
use crate::phui::views::{Button, CrumbAction, Icon, ObjectItem, ObjectList};
use crate::phui::{Attrs, Resources, TagView, div};
use crate::search_page::{self, Engine, Frame};
use crate::state::WebState;
use crate::viewer::WebUser;

/// `PhabricatorSpacesApplication`.
pub(super) const SPACES: Application = Application {
    class: super::spaces::APPLICATION,
    name: "Spaces",
    icon: "fa-th-large",
    glyph: "\u{25cb}",
    searchable: false,
    help: &[(
        "Spaces User Guide",
        "https://secure.phabricator.com/diviner/find/?name=Spaces%20User%20Guide&type=article&jump=1",
    )],
};

/// `PhabricatorDaemonsApplication`.
pub(super) const DAEMONS: Application = Application {
    class: "PhabricatorDaemonsApplication",
    name: "Daemons",
    icon: "fa-pied-piper-alt",
    glyph: "\u{262f}",
    searchable: false,
    help: &[],
};

/// `PhabricatorSpacesNamespaceSearchEngine`.
const SPACE_ENGINE: Engine = Engine {
    class: "PhabricatorSpacesNamespaceSearchEngine",
    base: "/spaces/",
    application_uri: "/spaces/",
    parent_crumbs: &[],
    application: &SPACES,
    builtins: &[("active", "Active Spaces"), ("all", "All Spaces")],
    can_export: false,
    can_use_in_panel: true,
    menu_crumb_actions: false,
    application_crumb: None,
    more_navigation: &[],
};

/// `PhabricatorWorkerBulkJobSearchEngine`, whose controller adds the
/// "Bulk Jobs" crumb.
const BULK_ENGINE: Engine = Engine {
    class: "PhabricatorWorkerBulkJobSearchEngine",
    base: "/daemon/bulk/",
    application_uri: "/daemon/",
    parent_crumbs: &[("Bulk Jobs", "/daemon/bulk/")],
    application: &DAEMONS,
    builtins: &[("authored", "Authored Jobs"), ("all", "All Jobs")],
    can_export: false,
    can_use_in_panel: false,
    menu_crumb_actions: false,
    application_crumb: None,
    more_navigation: &[],
};

fn options(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(key, name)| ((*key).to_owned(), (*name).to_owned()))
        .collect()
}

fn order() -> Control {
    Control::Select {
        label: "Order By".to_owned(),
        name: "order".to_owned(),
        value: None,
        options: options(&[
            ("newest", "Creation (Newest First)"),
            ("oldest", "Creation (Oldest First)"),
        ]),
    }
}

fn submit() -> Control {
    Control::Submit {
        value: "Search".to_owned(),
    }
}

/// `PHUIBigInfoView` of an engine's new user view: its icon, title,
/// description and green button.
fn big_info(
    resources: &mut Resources,
    (icon, title, description): (&str, &str, &str),
    (button_text, button_href): (&str, &str),
) -> String {
    resources.require("phui-big-info-view-css");
    let icon = Icon::new(icon)
        .class("phui-big-info-icon")
        .render(resources);
    let icon = div("phui-big-info-icon-container", &icon);
    let title = div("phui-big-info-title", &crate::diff_html::escape(title));
    let description = div(
        "phui-big-info-description",
        &crate::diff_html::escape(description),
    );
    let button = Button {
        text: Some(button_text.to_owned()),
        color: Some("green"),
        icon_last: true,
        ..Button::link(button_href)
    }
    .render(resources);
    let actions = div(
        "phui-big-info-actions",
        &div("phui-big-info-button", &button),
    );
    TagView::default().render(
        resources,
        "div",
        Attrs::new().with("class", "phui-big-info-view"),
        Some(&format!("{icon}{title}{description}{actions}")),
    )
}

/// `PhabricatorSpacesController::buildApplicationCrumbs()`: "Create
/// Space", a workflow (the capability's dialog) for those who can't.
async fn space_create_action<S: WebState>(
    state: &S,
    viewer: &WebUser,
) -> Result<CrumbAction, PageError> {
    let can_create = crate::favorites::has_application_capability(
        state,
        &viewer.user.viewer(),
        super::spaces::APPLICATION,
        ("spaces.create", "admin"),
    )
    .await?;
    Ok(CrumbAction {
        name: "Create Space".to_owned(),
        href: "/spaces/create/".to_owned(),
        icon: Some("fa-plus-square".to_owned()),
        workflow: !can_create,
        disabled: !can_create,
    })
}

/// `/spaces/` (`key` is `None`) or `/spaces/query/<key>/` in the
/// Phabricator style, when the viewer sees no space: the new user view on
/// the default page, an empty list otherwise.
#[expect(
    clippy::too_many_lines,
    reason = "one page, as PHP's controller draws it"
)]
pub(crate) async fn spaces<S: WebState>(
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
            &SPACE_ENGINE,
            (query, vec![space_create_action(state, viewer).await?]),
        )
        .await;
    }
    if key == Some("advanced") {
        return crate::diffusion::search::empty_advanced(
            state,
            viewer,
            (headers, path, query),
            &SPACE_ENGINE,
            crate::diffusion::search::Advanced {
                empty: crate::diffusion::search::parameters(serde_json::json!({
                    "active": null, "ids": [], "phids": [], "order": null,
                })),
                controls: space_controls(""),
                builtin_controls: Some(&space_controls),
                crumb_actions: vec![space_create_action(state, viewer).await?],
                navigation: Vec::new(),
            },
        )
        .await;
    }
    let default_page = key.is_none();
    // `?after=` and `?before=`: the pager's pages.
    let (cursor, base) = search_page::PageCursor::parse_on(path, key, query)?;
    let (key, title) = SPACE_ENGINE.check(state, viewer, key, None).await?;
    let errors = search_page::invalid_cursor(
        state,
        cursor,
        ("spaces", "spaces_namespace"),
        "PhabricatorSpacesNamespaceQuery",
    )
    .await?;
    let condition = if key == "active" {
        "WHERE isArchived = 0 ORDER BY id DESC"
    } else {
        "ORDER BY id DESC"
    };
    let found = super::spaces::load(state.database(), condition).await?;
    let visible = super::spaces::allowed(state, viewer, &found, Capability::VIEW).await?;
    let found: Vec<super::spaces::Space> = found
        .into_iter()
        .zip(visible)
        .filter_map(|(space, visible)| visible.then_some(space))
        .collect();
    let (shown, pager) = if errors.is_empty() {
        let sliced = search_page::page_list(
            &found,
            |space| space.id,
            cursor,
            crate::search_form::PAGE_SIZE,
        )?;
        let pager = search_page::Pager::from_paged(&base, cursor, &sliced, |space| space.id);
        (sliced.items, pager)
    } else {
        (Vec::new(), None)
    };
    // `renderNewUserView()`: the default page without results.
    let new_user = default_page && shown.is_empty();
    let items: Vec<ObjectItem> = shown
        .iter()
        .map(|space| ObjectItem {
            object_name: Some(format!("S{}", space.id)),
            header: space.name.clone(),
            href: Some(format!("/S{}", space.id)),
            icons: if space.is_default {
                vec![("fa-certificate".to_owned(), "Default Space".to_owned())]
            } else {
                Vec::new()
            },
            disabled: space.is_archived,
            ..ObjectItem::default()
        })
        .collect();
    let frame = Frame::load(state, viewer, headers).await?;
    let resources = Resources::new(0);
    let query = search_page::Query {
        key,
        title,
        controls: space_controls(key),
        crumb_actions: vec![space_create_action(state, viewer).await?],
        result_actions: Vec::new(),
        table: false,
        new_user,
        application_menu: None,
        pager,
        results: Box::new(move |resources: &mut Resources| {
            if new_user {
                big_info(
                    resources,
                    (
                        "fa-th-large",
                        "Welcome to Spaces",
                        "Policy namespaces to segment object visibility throughout your \
                         instance.",
                    ),
                    ("Create a Space", "/spaces/create/"),
                )
            } else {
                ObjectList {
                    items,
                    no_data: Some("No spaces found.".to_owned()),
                    ..ObjectList::default()
                }
                .render(resources)
            }
        }),
    };
    search_page::render_errors(
        state,
        viewer,
        headers,
        path,
        &SPACE_ENGINE,
        &frame,
        resources,
        query,
        errors,
    )
}

/// The search form of spaces for the builtin query `key` (`""`: the
/// empty query).
fn space_controls(key: &str) -> Vec<Control> {
    let active = if key == "active" { "true" } else { "" };
    vec![
        Control::Select {
            label: "Active".to_owned(),
            name: "active".to_owned(),
            value: Some(active.to_owned()),
            options: options(&[
                ("", "(Show All)"),
                ("true", "Show Only Active Spaces"),
                ("false", "Hide Active Spaces"),
            ]),
        },
        order(),
        submit(),
    ]
}

/// The search form of bulk jobs for the builtin query `key` (`""`: the
/// empty query) of `viewer`.
fn bulk_controls(viewer: &WebUser, key: &str) -> Vec<Control> {
    let user = &viewer.user;
    let tokens = if key == "authored" {
        vec![Token {
            key: user.phid.as_str().to_owned(),
            value: if user.real_name.is_empty() {
                user.user_name.clone()
            } else {
                format!("{} ({})", user.user_name, user.real_name)
            },
            icon: Some("fa-user".to_owned()),
            color: Some("blue".to_owned()),
            kind: "object",
        }]
    } else {
        Vec::new()
    };
    vec![
        Control::Tokenizer {
            label: "Authors".to_owned(),
            name: "authorPHIDs".to_owned(),
            datasource: "PhabricatorPeopleUserFunctionDatasource".to_owned(),
            placeholder: "Type a username or function...".to_owned(),
            tokens,
        },
        Control::Tokenizer {
            label: "Subscribers".to_owned(),
            name: "subscriberPHIDs".to_owned(),
            datasource: "PhabricatorMetaMTAMailableFunctionDatasource".to_owned(),
            placeholder: "Type a username, project, mailing list, package, or function..."
                .to_owned(),
            tokens: Vec::new(),
        },
        order(),
        submit(),
    ]
}

/// `/daemon/bulk/` (`key` is `None`) or `/daemon/bulk/query/<key>/` in
/// the Phabricator style, when the query finds no job.
pub(crate) async fn bulk_jobs<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    path: &str,
    key: Option<&str>,
    query: Option<&str>,
) -> Result<Response, PageError> {
    if key == Some("edit") {
        return search_page::manage_page(state, viewer, headers, &BULK_ENGINE, (query, Vec::new()))
            .await;
    }
    if key == Some("advanced") {
        return crate::diffusion::search::empty_advanced(
            state,
            viewer,
            (headers, path, query),
            &BULK_ENGINE,
            crate::diffusion::search::Advanced {
                empty: crate::diffusion::search::parameters(serde_json::json!({
                    "authorPHIDs": [], "ids": [], "phids": [], "subscriberPHIDs": [],
                    "order": null,
                })),
                controls: bulk_controls(viewer, ""),
                builtin_controls: Some(&|key| bulk_controls(viewer, key)),
                crumb_actions: Vec::new(),
                navigation: Vec::new(),
            },
        )
        .await;
    }
    let (key, title) = BULK_ENGINE.check(state, viewer, key, query).await?;
    let database = state.database();
    let author = if key == "authored" {
        "WHERE authorPHID = ?"
    } else {
        ""
    };
    let sql = format!(
        "SELECT 1 FROM {} {author} LIMIT 1",
        database.table("worker", "worker_bulkjob")
    );
    let mut found = phab_db::sqlx::query(&sql);
    if key == "authored" {
        found = found.bind(viewer.user.phid.as_str());
    }
    if found
        .fetch_optional(database.pool())
        .await
        .map_err(DbError::from)?
        .is_some()
    {
        return Err(PageError::Fallback("bulk jobs"));
    }
    let frame = Frame::load(state, viewer, headers).await?;
    let resources = Resources::new(0);
    let query = search_page::Query {
        key,
        title,
        controls: bulk_controls(viewer, key),
        crumb_actions: Vec::new(),
        result_actions: Vec::new(),
        table: false,
        new_user: false,
        application_menu: None,
        pager: None,
        results: Box::new(|resources: &mut Resources| ObjectList::default().render(resources)),
    };
    search_page::render(
        state,
        viewer,
        headers,
        path,
        &BULK_ENGINE,
        &frame,
        resources,
        query,
    )
}
