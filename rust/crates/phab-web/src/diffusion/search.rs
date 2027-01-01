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
/// page of repository queries; any query string is PHP's.
pub(crate) async fn manage<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    query: Option<&str>,
) -> Result<Response, PageError> {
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

/// The parameters `buildSavedQueryFromRequest()` reads from a request
/// without any (no Spaces), in the order of the engine's fields.
fn empty_parameters() -> serde_json::Map<String, serde_json::Value> {
    use serde_json::{Value, json};
    let mut parameters = serde_json::Map::new();
    for (key, value) in [
        ("callsigns", json!([])),
        ("shortNames", json!([])),
        ("status", Value::Null),
        ("types", json!([])),
        ("uris", json!([])),
        ("almanacServicePHIDs", json!([])),
        ("query", json!("")),
        ("ids", json!([])),
        ("phids", json!([])),
        ("projectPHIDs", json!([])),
        ("order", Value::Null),
    ] {
        parameters.insert(key.to_owned(), value);
    }
    parameters
}

/// The parameters of an empty query, from a JSON object (its keys in
/// the order of the engine's fields: the key PHP gives the query depends
/// on it).
pub(crate) fn parameters(value: serde_json::Value) -> serde_json::Map<String, serde_json::Value> {
    match value {
        serde_json::Value::Object(map) => map,
        _ => serde_json::Map::new(),
    }
}

/// `/diffusion/query/advanced/[?query=<key>]` for users, in the
/// Phabricator style ([`empty_advanced()`]); installs with Spaces (whose
/// field the empty query has) are PHP's.
pub(crate) async fn render_advanced<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    path: &str,
    query: Option<&str>,
) -> Result<Response, PageError> {
    // A logged-out visitor's: PHP's form for them as for users (the engine
    // lists builtin queries for visitors).
    if viewer.is_anonymous() {
        viewer
            .require_application(state, ENGINE.application.class)
            .await?;
        if ENGINE.logged_in_builtins().is_none() {
            return Err(PageError::Fallback("logged out"));
        }
    }
    if crate::hovercard::spaces_exist(state).await? {
        return Err(PageError::Fallback(
            "the advanced search of an install with Spaces",
        ));
    }
    // `projectPHIDs` comes from `PhabricatorProjectsSearchEngineExtension`,
    // enabled only while Projects is installed: without it PHP's empty
    // query has other parameters and another key.
    if !phab_policy::ApplicationPolicies::from_config(state.config())
        .is_installed("PhabricatorProjectApplication")
    {
        return Err(PageError::Fallback(
            "the advanced search of an install without Projects",
        ));
    }
    empty_advanced(
        state,
        viewer,
        (headers, path, query),
        &ENGINE,
        Advanced {
            empty: empty_parameters(),
            // The builtin "all" query's form: every field empty, the
            // status `null` (its first option).
            controls: controls("", false),
            builtin_controls: Some(&|key| controls(key, false)),
            crumb_actions: vec![create_action(state, viewer).await?],
            navigation: Vec::new(),
        },
    )
    .await
}

/// The controls of a builtin query's form, by key.
pub(crate) type BuiltinControls<'a> = dyn Fn(&str) -> Vec<Control> + Sync + 'a;

/// What [`empty_advanced()`] shows of an engine.
pub(crate) struct Advanced<'a> {
    /// The parameters `buildSavedQueryFromRequest()` reads from a request
    /// without any, in the order of the engine's fields.
    pub(crate) empty: serde_json::Map<String, serde_json::Value>,
    /// The form of that query, its button "Search" alone.
    pub(crate) controls: Vec<Control>,
    /// The form of a builtin query (`?query=<builtin>`), when Rust draws
    /// the engine's: the page of the named query, its form hidden. `None`
    /// leaves those to PHP.
    pub(crate) builtin_controls: Option<&'a BuiltinControls<'a>>,
    pub(crate) crumb_actions: Vec<crate::phui::views::CrumbAction>,
    /// The controller's navigation items (`setNavigationItems()`).
    pub(crate) navigation: Vec<crate::phui::views::ListItem>,
}

/// `query/advanced/[?query=<key>]` of `engine`: the form alone
/// (`$run_query` is false: no results, "Search" alone), of the empty
/// query PHP builds from a request without parameters and saves
/// (`saveQuery()`, a `GET` write; a repeated search keeps its row), or of
/// a saved query with those parameters; a key no query has is PHP's 404
/// page. Builtin and named queries (titled with their names), other saved
/// queries and other parameters are PHP's.
pub(crate) async fn empty_advanced<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (headers, path, query): (&HeaderMap, &str, Option<&str>),
    engine: &Engine<'_>,
    advanced: Advanced<'_>,
) -> Result<Response, PageError> {
    if let Some(reason) = crate::phui::page::unsupported_request(query) {
        return Err(PageError::Fallback(reason));
    }
    let key = crate::search_form::edited_key(query)?;
    if let Some(builtin) = key.as_deref().and_then(|key| engine.builtin(Some(key))) {
        return builtin_advanced(state, viewer, (headers, path), engine, builtin.0, advanced).await;
    }
    if engine
        .check_saved(state, viewer, key.as_deref())
        .await?
        .is_some()
    {
        return Err(PageError::Fallback("the advanced search of a named query"));
    }
    match key {
        Some(key) => {
            let saved = crate::search_form::SavedQuery::load_any(state, engine.class, &key).await?;
            if saved.parameters != advanced.empty {
                return Err(PageError::Fallback("the advanced search of a saved query"));
            }
        }
        None => {
            crate::saved_query_store::save(
                state.database(),
                engine.class,
                &advanced.empty,
                None,
                state.now(),
            )
            .await?;
        }
    }
    let frame = search_page::Frame::load(state, viewer, headers).await?;
    let query = search_page::Query {
        key: "advanced",
        title: "Advanced Search",
        controls: advanced.controls,
        crumb_actions: advanced.crumb_actions,
        result_actions: Vec::new(),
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
        path,
        engine,
        &frame,
        Resources::new(0),
        query,
        search_page::Saved {
            advanced: true,
            navigation: advanced.navigation,
            ..search_page::Saved::default()
        },
    )
}

/// `query/advanced/?query=<builtin>`: the builtin query
/// (`buildSavedQueryFromBuiltin()`, nothing saved) as the viewer's named
/// query (`loadEnabledNamedQueries()`: titled with its name, renamed or
/// not, its item selected), the form hidden behind "Edit Query" and no
/// results (`$run_query` is false). Builtins a visitor doesn't have,
/// builtins the viewer disabled and engines whose builtin forms Rust
/// doesn't draw are PHP's.
pub(crate) async fn builtin_advanced<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (headers, path): (&HeaderMap, &str),
    engine: &Engine<'_>,
    key: &str,
    advanced: Advanced<'_>,
) -> Result<Response, PageError> {
    let Some(builtin_controls) = advanced.builtin_controls else {
        return Err(PageError::Fallback(
            "the advanced search of a builtin query",
        ));
    };
    if !engine
        .builtins_of(viewer.is_anonymous())
        .iter()
        .any(|(builtin, _)| *builtin == key)
    {
        return Err(PageError::Fallback(
            "the advanced search of a builtin query visitors don't have",
        ));
    }
    let Some(name) = engine.check_saved(state, viewer, Some(key)).await? else {
        return Err(PageError::Fallback(
            "the advanced search of a disabled builtin query",
        ));
    };
    let frame = search_page::Frame::load(state, viewer, headers).await?;
    let query = search_page::Query {
        key: "advanced",
        title: "Advanced Search",
        controls: builtin_controls(key),
        crumb_actions: advanced.crumb_actions,
        result_actions: Vec::new(),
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
        path,
        engine,
        &frame,
        Resources::new(0),
        query,
        search_page::Saved {
            key: Some(key.to_owned()),
            name: Some(name),
            advanced: true,
            navigation: advanced.navigation,
            ..search_page::Saved::default()
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The key PHP gives the empty query (`rDRa0Sb8AFen` on the copies).
    #[test]
    fn the_empty_query_has_phps_key() {
        assert_eq!(
            crate::saved_query_store::query_key(ENGINE.class, &empty_parameters()).as_deref(),
            Some("rDRa0Sb8AFen")
        );
    }
}
