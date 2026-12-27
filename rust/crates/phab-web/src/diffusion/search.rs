//! `/diffusion/` and its builtin queries in the Phabricator style:
//! `PhabricatorRepositorySearchEngine` on [`crate::search_page`], with the
//! repositories as `renderResultList()` lists them
//! ([`super::list::panel_items`]).
//!
//! Left to PHP (`421`), on top of what [`crate::search_page`] and the
//! list's items leave it: any query string but the pager's cursor (read over the whole
//! list) and configured repository forms. With Spaces, the form
//! has their field and the list leaves out the repositories of archived
//! spaces. Viewers who can create
//! repositories get the builtin form's crumb.

use axum::http::HeaderMap;
use axum::response::Response;

use crate::error::PageError;
use crate::phui::Resources;
use crate::phui::form::{CheckboxLabel, Control};
use crate::phui::page::Application;
use crate::phui::views::ObjectList;
use crate::search_page::{self, Engine};
use crate::state::WebState;
use crate::viewer::WebUser;

/// `PhabricatorDiffusionApplication`.
pub(super) const DIFFUSION: Application = Application {
    class: super::APPLICATION,
    name: "Diffusion",
    icon: "fa-code",
    glyph: "",
    searchable: true,
    help: &[
        (
            "Diffusion User Guide",
            "https://secure.phabricator.com/diviner/find/?name=Diffusion%20User%20Guide&type=article&jump=1",
        ),
        (
            "Audit User Guide",
            "https://secure.phabricator.com/diviner/find/?name=Audit%20User%20Guide&type=article&jump=1",
        ),
    ],
};

/// `PhabricatorRepositorySearchEngine`, with the commits and identities
/// Diffusion lists after its queries.
const ENGINE: Engine = Engine {
    class: "PhabricatorRepositorySearchEngine",
    base: "/diffusion/",
    application_uri: "/diffusion/",
    parent_crumbs: &[],
    application: &DIFFUSION,
    builtins: crate::search_engines::REPOSITORIES,
    can_export: false,
    can_use_in_panel: true,
    menu_crumb_actions: false,
    application_crumb: None,
    more_navigation: &[
        ("Commits", &[("Browse Commits", "/diffusion/commit/")]),
        (
            "Identities",
            &[("Browse Identities", "/diffusion/identity/")],
        ),
    ],
};

/// The page size of `PhabricatorApplicationSearchEngine`.
const PAGE_SIZE: usize = 100;

/// `buildSearchForm()` of a builtin query, with the "Spaces" field when
/// spaces exist.
fn controls(key: &str, spaces: bool) -> Vec<Control> {
    let text = |label: &str, name: &str| Control::Text {
        label: label.to_owned(),
        name: name.to_owned(),
        value: Some(String::new()),
        placeholder: None,
    };
    let options = |pairs: &[(&str, &str)]| -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(key, name)| ((*key).to_owned(), (*name).to_owned()))
            .collect()
    };
    let mut controls = vec![
        text("Query", "query"),
        text("Callsigns", "callsigns"),
        text("Short Names", "shortNames"),
        Control::Select {
            label: "Status".to_owned(),
            name: "status".to_owned(),
            value: Some(if key == "active" { "open" } else { "" }.to_owned()),
            options: options(&[
                ("", "Active and Inactive Repositories"),
                ("open", "Active Repositories"),
                ("closed", "Inactive Repositories"),
            ]),
        },
        Control::Checkboxes {
            label: "Types".to_owned(),
            name: "types[]".to_owned(),
            boxes: vec![
                (
                    "git".to_owned(),
                    CheckboxLabel::Text("Git".to_owned()),
                    false,
                ),
                (
                    "hg".to_owned(),
                    CheckboxLabel::Text("Mercurial".to_owned()),
                    false,
                ),
            ],
        },
        text("URIs", "uris"),
        Control::Tokenizer {
            label: "Tags".to_owned(),
            name: "projectPHIDs".to_owned(),
            datasource: "PhabricatorProjectLogicalDatasource".to_owned(),
            placeholder: "Type a project name or function...".to_owned(),
            tokens: Vec::new(),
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
                ("committed", "Most Recent Commit"),
                ("name", "Name"),
                ("callsign", "Callsign"),
                ("size", "Size"),
                ("newest", "Creation (Newest First)"),
                ("oldest", "Creation (Oldest First)"),
                ("relevance", "Relevance"),
            ]),
        },
        Control::Submit {
            value: "Search".to_owned(),
        },
    ]);
    controls
}

/// The "Create Repository" crumb of the builtin repository form, for
/// viewers who can create repositories; configured forms are PHP's.
async fn create_action<S: WebState>(
    state: &S,
    viewer: &WebUser,
) -> Result<crate::phui::views::CrumbAction, PageError> {
    if crate::favorites::has_configured_forms(state).await? {
        return Err(PageError::Fallback("configured repository forms"));
    }
    let form = &crate::favorites::QUICK_CREATE[1];
    search_page::CreateForm {
        engine: form.engine,
        application: form.application,
        capability: form.capability,
        name: form.name,
        edit_uri: "/diffusion/edit/",
    }
    .crumb_action(state, viewer)
    .await
}

/// `/diffusion/query/edit/` (`processEditRequest()`): the "Saved Queries"
/// page of repository queries, for users; any query string is PHP's.
pub(crate) async fn manage<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    query: Option<&str>,
) -> Result<Response, PageError> {
    viewer.require_logged_in()?;
    search_page::check_manage_request(query)?;
    let create = create_action(state, viewer).await?;
    search_page::manage(state, viewer, headers, &ENGINE, vec![create]).await
}

/// `/diffusion/` (`key` is `None`) or `/diffusion/query/<key>/` in the
/// Phabricator style.
pub(crate) async fn render<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    path: &str,
    key: Option<&str>,
    query: Option<&str>,
) -> Result<Response, PageError> {
    // `?after=` and `?before=`: the pager's pages.
    let (cursor, base) = search_page::PageCursor::parse_on(path, key, query)?;
    let (key, title) = ENGINE.check(state, viewer, key, None).await?;
    let create = create_action(state, viewer).await?;
    let errors = search_page::invalid_cursor(
        state,
        cursor,
        ("repository", "repository"),
        "PhabricatorRepositoryQuery",
    )
    .await?;
    let frame = search_page::Frame::load(state, viewer, headers).await?;
    let mut resources = Resources::new(0);
    let (items, pager) = if errors.is_empty() {
        let (items, ids) = super::list::panel_items(
            state,
            viewer,
            &mut resources,
            &frame.chrome,
            (PAGE_SIZE, cursor),
            key == "all",
        )
        .await?;
        let pager = search_page::Pager::from_cursor(
            &base,
            cursor,
            ids.next.map(|id| id.to_string()),
            ids.previous.map(|id| id.to_string()),
        );
        (items, pager)
    } else {
        (Vec::new(), None)
    };
    let query = search_page::Query {
        key,
        title,
        controls: controls(key, crate::hovercard::spaces_exist(state).await?),
        crumb_actions: vec![create],
        result_actions: Vec::new(),
        table: false,
        new_user: false,
        application_menu: None,
        pager,
        results: Box::new(move |resources: &mut Resources| {
            ObjectList {
                items,
                no_data: Some("No repositories found for this query.".to_owned()),
                ..ObjectList::default()
            }
            .render(resources)
        }),
    };
    search_page::render_errors(
        state, viewer, headers, path, &ENGINE, &frame, resources, query, errors,
    )
}
