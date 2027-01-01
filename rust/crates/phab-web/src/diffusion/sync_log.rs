//! Diffusion's sync logs (`DiffusionSyncLogListController`,
//! `DiffusionSyncLogSearchEngine`) in the Phabricator style: the builtin
//! "All Sync Logs" query (`/diffusion/synclog/`, `query/all/`), the
//! empty advanced search (`query/advanced/`) and "Edit Queries..."
//! (`query/edit/`), for users (`willBeginExecution()` gives logged-out
//! visitors the login page).
//!
//! Sync events are written by cluster devices, which this install has
//! none of: Rust draws the empty list ("No data available."). Left to PHP
//! (`421`): any sync event (its device handles, PHP's dates), posts, query
//! strings, saved and named queries other than the empty advanced search,
//! the export dialog (`query/<key>/export/`, which nginx sends to PHP) and
//! the modern style.

use std::sync::Arc;

use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, Method};
use axum::response::Response;

use crate::error::PageError;
use crate::phui::Resources;
use crate::phui::form::Control;
use crate::phui::layout::Table;
use crate::search_page::{self, Engine};
use crate::state::WebState;
use crate::style::Style;
use crate::viewer::WebUser;

/// `DiffusionSyncLogSearchEngine`.
pub(crate) const ENGINE: Engine = Engine {
    class: "DiffusionSyncLogSearchEngine",
    base: "/diffusion/synclog/",
    // The controller's `getApplicationURI()`: "Edit Query" links to
    // Diffusion's advanced search, as PHP's does.
    application_uri: "/diffusion/",
    parent_crumbs: &[("Sync Logs", "/diffusion/synclog/")],
    application: &super::search::DIFFUSION,
    builtins: &[("all", "All Sync Logs")],
    can_export: true,
    can_use_in_panel: true,
    menu_crumb_actions: false,
    application_crumb: None,
    more_navigation: &[],
};

/// `buildSearchForm()`: the engine's fields, then the order.
fn controls() -> Vec<Control> {
    let date = "\"2022-12-25\" or \"7 days ago\"...".to_owned();
    let text = |label: &str, name: &str| Control::Text {
        label: label.to_owned(),
        name: name.to_owned(),
        value: None,
        placeholder: Some(date.clone()),
    };
    vec![
        Control::Tokenizer {
            label: "Repositories".to_owned(),
            name: "repositoryPHIDs".to_owned(),
            datasource: "DiffusionRepositoryDatasource".to_owned(),
            placeholder: "Type a repository name...".to_owned(),
            tokens: Vec::new(),
        },
        text("Created After", "createdStart"),
        text("Created Before", "createdEnd"),
        Control::Select {
            label: "Order By".to_owned(),
            name: "order".to_owned(),
            value: None,
            options: vec![
                ("newest".to_owned(), "Creation (Newest First)".to_owned()),
                ("oldest".to_owned(), "Creation (Oldest First)".to_owned()),
            ],
        },
        Control::Submit {
            value: "Search".to_owned(),
        },
    ]
}

/// Whether the install has any sync event (`repository_syncevent`).
async fn has_events<S: WebState>(state: &S) -> Result<bool, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT 1 FROM {} LIMIT 1",
        database.table("repository", "repository_syncevent")
    );
    Ok(phab_db::sqlx::query(&sql)
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?
        .is_some())
}

/// `GET /diffusion/synclog/`.
pub(super) async fn list<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    (style, method, headers): (Style, Method, HeaderMap),
    RawQuery(query): RawQuery,
    body: axum::body::Bytes,
) -> Result<Response, PageError> {
    page(
        state.as_ref(),
        &viewer,
        (style, &method, &headers, &body),
        None,
        query.as_deref(),
    )
    .await
}

/// `GET /diffusion/synclog/query/<key>/`.
pub(super) async fn query<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    (style, method, headers): (Style, Method, HeaderMap),
    Path(key): Path<String>,
    RawQuery(query): RawQuery,
    body: axum::body::Bytes,
) -> Result<Response, PageError> {
    page(
        state.as_ref(),
        &viewer,
        (style, &method, &headers, &body),
        Some(&key),
        query.as_deref(),
    )
    .await
}

#[expect(
    clippy::too_many_lines,
    reason = "the search engine's checks, then the empty table, in PHP's order"
)]
async fn page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (style, method, headers, body): (Style, &Method, &HeaderMap, &[u8]),
    key: Option<&str>,
    query: Option<&str>,
) -> Result<Response, PageError> {
    viewer.require_login()?;
    if style != Style::Phabricator {
        return Err(PageError::Fallback("the modern style's sync logs"));
    }
    if method != Method::GET || !body.is_empty() {
        return Err(PageError::Fallback("posts to the sync logs"));
    }
    let path = match key {
        None => "/diffusion/synclog/".to_owned(),
        Some(key) => format!("/diffusion/synclog/query/{key}/"),
    };
    match key {
        Some("edit") => {
            viewer
                .require_application(state, ENGINE.application.class)
                .await?;
            return search_page::manage_page(state, viewer, headers, &ENGINE, (query, Vec::new()))
                .await;
        }
        Some("advanced") => {
            viewer
                .require_application(state, ENGINE.application.class)
                .await?;
            return super::search::empty_advanced(
                state,
                viewer,
                (headers, &path, query),
                &ENGINE,
                super::search::Advanced {
                    empty: super::search::parameters(serde_json::json!({
                        "repositoryPHIDs": [], "createdStart": null, "createdEnd": null,
                        "ids": [], "phids": [], "order": null,
                    })),
                    controls: controls(),
                    builtin_controls: None,
                    crumb_actions: Vec::new(),
                    navigation: Vec::new(),
                },
            )
            .await;
        }
        _ => {}
    }
    let (key, title) = ENGINE.check(state, viewer, key, query).await?;
    if has_events(state).await? {
        return Err(PageError::Fallback("sync events"));
    }
    let frame = search_page::Frame::load(state, viewer, headers).await?;
    let query = search_page::Query {
        key,
        title,
        controls: controls(),
        crumb_actions: Vec::new(),
        result_actions: Vec::new(),
        table: true,
        new_user: false,
        application_menu: None,
        pager: None,
        results: Box::new(|resources: &mut Resources| {
            // `DiffusionSyncLogListView`.
            Table {
                headers: [
                    "Sync",
                    "Repository",
                    "Device",
                    "From Device",
                    "Version",
                    "From Version",
                    "Result",
                    "Code",
                    "Date",
                    "Sync Wait",
                ]
                .map(str::to_owned)
                .to_vec(),
                column_classes: vec![
                    "n",
                    "",
                    "",
                    "",
                    "n",
                    "n",
                    "wide right",
                    "n",
                    "right",
                    "n right",
                ],
                ..Table::default()
            }
            .render(resources)
        }),
    };
    search_page::render(
        state,
        viewer,
        headers,
        &path,
        &ENGINE,
        &frame,
        Resources::new(0),
        query,
    )
}
