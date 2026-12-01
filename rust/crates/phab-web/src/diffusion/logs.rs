//! The logs of hosted repositories: push logs
//! (`/diffusion/pushlog/[query/<key>/]`, `DiffusionPushLogListController`
//! with `PhabricatorRepositoryPushLogSearchEngine`), a push
//! (`/diffusion/pushlog/view/<id>/`, `DiffusionPushEventViewController`)
//! and pull logs (`/diffusion/pulllog/[query/<key>/]`,
//! `DiffusionPullLogListController` with `DiffusionPullLogSearchEngine`).
//!
//! Mozilla hosts no repository, so these logs are empty: Rust shows the
//! builtin queries while the tables are, and the pushes which don't exist.
//! Left to PHP (`421`): logs (as soon as a table has a row), saved queries,
//! viewers with saved queries, filters, pagers and query actions.

use std::sync::Arc;

use axum::extract::{Path, RawQuery, State};
use axum::http::Uri;
use axum::response::{IntoResponse, Response};

use super::APPLICATION;
use crate::error::PageError;
use crate::state::WebState;
use crate::system::{Body, Link, PageBuilder, Section, Table};
use crate::viewer::WebUser;

/// A log list: its search engine, table and builtin query.
struct Log {
    engine: &'static str,
    table: &'static str,
    base: &'static str,
    name: &'static str,
    headers: Vec<&'static str>,
}

fn push_log() -> Log {
    Log {
        engine: "PhabricatorRepositoryPushLogSearchEngine",
        table: "repository_pushlog",
        base: "/diffusion/pushlog/",
        name: "All Push Logs",
        headers: vec![
            "Push",
            "Repository",
            "Pusher",
            "From",
            "Via",
            "Host",
            "Type",
            "Name",
            "Old",
            "New",
            "Flags",
            "Result",
            "Date",
            "Host Wait",
            "Write Wait",
            "Read Wait",
            "Hook Wait",
        ],
    }
}

fn pull_log() -> Log {
    Log {
        engine: "DiffusionPullLogSearchEngine",
        table: "repository_pullevent",
        base: "/diffusion/pulllog/",
        name: "All Pull Logs",
        headers: vec![
            "Pull",
            "Repository",
            "Puller",
            "From",
            "Via",
            "",
            "Code",
            "Date",
        ],
    }
}

/// Whether `table` of the repository database has a row.
async fn has_rows<S: WebState>(state: &S, table: &str) -> Result<bool, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT 1 FROM {} LIMIT 1",
        database.table("repository", table)
    );
    Ok(phab_db::sqlx::query(&sql)
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?
        .is_some())
}

/// The builtin query of `log`, while its table is empty.
async fn list<S: WebState>(
    state: &S,
    viewer: &WebUser,
    log: Log,
    (key, query, uri): (Option<&str>, Option<&str>, &Uri),
) -> Result<Response, PageError> {
    viewer.require_application(state, APPLICATION).await?;
    if key.is_some_and(|key| key != "all") {
        return Err(PageError::Fallback("a saved search query"));
    }
    if query.is_some_and(|query| !query.is_empty()) {
        return Err(PageError::Fallback("a search query"));
    }
    if phab_app_harbormaster::web::has_named_queries(
        state.database(),
        &viewer.user.phid,
        log.engine,
    )
    .await?
    {
        return Err(PageError::Fallback("saved search queries"));
    }
    if has_rows(state, log.table).await? {
        return Err(PageError::Fallback("logs of hosted repositories"));
    }
    Ok(PageBuilder::new(log.name)
        .title(format!("Query: {}", log.name))
        .nav(vec![
            Link::new(log.name, format!("{}query/all/", log.base)).inactive(true),
        ])
        .section(Section::untitled(Body::Table(Table {
            headers: log.headers,
            rows: Vec::new(),
            empty: "No data available.".to_owned(),
        })))
        .build(state, viewer, uri)
        .into_response())
}

/// `GET /diffusion/pushlog/`.
pub(crate) async fn push_logs<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    RawQuery(query): RawQuery,
    uri: Uri,
) -> Result<Response, PageError> {
    list(&*state, &viewer, push_log(), (None, query.as_deref(), &uri)).await
}

/// `GET /diffusion/pushlog/query/{key}/`.
pub(crate) async fn push_log_query<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path(key): Path<String>,
    RawQuery(query): RawQuery,
    uri: Uri,
) -> Result<Response, PageError> {
    list(
        &*state,
        &viewer,
        push_log(),
        (Some(&key), query.as_deref(), &uri),
    )
    .await
}

/// `GET /diffusion/pulllog/`.
pub(crate) async fn pull_logs<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    RawQuery(query): RawQuery,
    uri: Uri,
) -> Result<Response, PageError> {
    list(&*state, &viewer, pull_log(), (None, query.as_deref(), &uri)).await
}

/// `GET /diffusion/pulllog/query/{key}/`.
pub(crate) async fn pull_log_query<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path(key): Path<String>,
    RawQuery(query): RawQuery,
    uri: Uri,
) -> Result<Response, PageError> {
    list(
        &*state,
        &viewer,
        pull_log(),
        (Some(&key), query.as_deref(), &uri),
    )
    .await
}

/// `GET /diffusion/pushlog/view/{id}/`: PHP's 404 for a push which
/// doesn't exist; the others are PHP's.
pub(crate) async fn push_event<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path(id): Path<String>,
    uri: Uri,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    viewer.require_application(state, APPLICATION).await?;
    crate::system::no_query(&uri)?;
    let id = crate::system::parse_id(&id)?;
    let database = state.database();
    let sql = format!(
        "SELECT 1 FROM {} WHERE id = ?",
        database.table("repository", "repository_pushevent")
    );
    let found = phab_db::sqlx::query(&sql)
        .bind(id)
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    if found.is_some() {
        return Err(PageError::Fallback("pushes to hosted repositories"));
    }
    Err(PageError::NotFound)
}
