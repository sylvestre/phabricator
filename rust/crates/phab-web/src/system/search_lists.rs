//! The lists of spaces and bulk jobs in the Phabricator style:
//! `PhabricatorSpacesNamespaceSearchEngine` and
//! `PhabricatorWorkerBulkJobSearchEngine` on [`crate::search_page`], for
//! installs without them: the engines' new user view (spaces) or their
//! empty lists.
//!
//! Left to PHP (`421`), on top of what [`crate::search_page`] leaves it:
//! spaces or bulk jobs the viewer can see (their items aren't ported).

use axum::http::HeaderMap;
use axum::response::Response;
use phab_db::DbError;
use phab_policy::Capability;

use crate::error::PageError;
use crate::phui::form::{Control, Token};
use crate::phui::page::Application;
use crate::phui::views::{Button, CrumbAction, Icon, ObjectList};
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

/// `/spaces/` (`key` is `None`) or `/spaces/query/<key>/` in the
/// Phabricator style, when the viewer sees no space: the new user view on
/// the default page, an empty list otherwise.
pub(crate) async fn spaces<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    path: &str,
    key: Option<&str>,
    query: Option<&str>,
) -> Result<Response, PageError> {
    let default_page = key.is_none();
    let (key, title) = SPACE_ENGINE.check(state, viewer, key, query).await?;
    let condition = if key == "active" {
        "WHERE isArchived = 0"
    } else {
        ""
    };
    let found = super::spaces::load(state.database(), condition).await?;
    let visible = super::spaces::allowed(state, viewer, &found, Capability::VIEW).await?;
    if visible.into_iter().any(|visible| visible) {
        return Err(PageError::Fallback("spaces the viewer can see"));
    }
    let can_create = crate::favorites::has_application_capability(
        state,
        &viewer.user.viewer(),
        super::spaces::APPLICATION,
        ("spaces.create", "admin"),
    )
    .await?;
    let frame = Frame::load(state, viewer, headers).await?;
    let resources = Resources::new(0);
    let active = if key == "active" { "true" } else { "" };
    let query = search_page::Query {
        key,
        title,
        controls: vec![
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
        ],
        // `PhabricatorSpacesController::buildApplicationCrumbs()`.
        crumb_actions: vec![CrumbAction {
            name: "Create Space".to_owned(),
            href: "/spaces/create/".to_owned(),
            icon: Some("fa-plus-square".to_owned()),
            workflow: !can_create,
            disabled: !can_create,
        }],
        result_actions: Vec::new(),
        table: false,
        new_user: default_page,
        application_menu: None,
        pager: None,
        results: Box::new(move |resources: &mut Resources| {
            if default_page {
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
                    no_data: Some("No spaces found.".to_owned()),
                    ..ObjectList::default()
                }
                .render(resources)
            }
        }),
    };
    search_page::render(
        state,
        viewer,
        headers,
        path,
        &SPACE_ENGINE,
        &frame,
        resources,
        query,
    )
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
    let frame = Frame::load(state, viewer, headers).await?;
    let resources = Resources::new(0);
    let query = search_page::Query {
        key,
        title,
        controls: vec![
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
        ],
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
