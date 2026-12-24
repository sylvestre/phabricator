//! `/conduit/log/` (`PhabricatorConduitLogController`): the builtin
//! queries of `PhabricatorConduitLogSearchEngine` over the Conduit call
//! log, which every user may see. `/conduit/log/view/<view>/` routes to
//! the same controller, which ignores `<view>`: it shows the default query.
//! Saved queries, searches and pages beyond the first go to PHP. The
//! Phabricator style's pages are `conduit_log_page.rs`.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::{HeaderMap, Uri};
use axum::response::{IntoResponse, Response};
use phab_app_harbormaster::web::has_named_queries;
use phab_core::Phid;
use phab_db::{DbError, rows};

use super::conduit::{APPLICATION, methods_where};
use super::{Body, Link, PageBuilder, Section, SystemPage, Table, no_query, thousands};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::harbormaster::{self, Scope};
use crate::response::Page;
use crate::state::WebState;
use crate::style::Style;
use crate::time;
use crate::viewer::WebUser;

/// `PhabricatorConduitLogSearchEngine`.
const ENGINE: &str = "PhabricatorConduitLogSearchEngine";

/// The builtin queries, in order, with their names.
const QUERIES: [(&str, &str); 4] = [
    ("viewer", "My Calls"),
    ("viewerdeprecated", "My Deprecated Calls"),
    ("all", "All Call Logs"),
    ("deprecated", "Deprecated Call Logs"),
];

/// `GET /conduit/log/` and `/conduit/log/view/<view>/`: the first builtin
/// query, unless the viewer saved or reordered queries.
pub(crate) async fn default_query<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    style: Style,
    headers: HeaderMap,
    uri: Uri,
) -> Result<Response, PageError> {
    if style == Style::Phabricator {
        return super::conduit_log_page::render(
            state.as_ref(),
            &viewer,
            &headers,
            uri.path(),
            None,
            uri.query(),
        )
        .await;
    }
    viewer.require_application(&*state, APPLICATION).await?;
    if has_named_queries(state.database(), &viewer.user.phid, ENGINE).await? {
        return Err(PageError::Fallback("saved call log queries"));
    }
    render(state.as_ref(), &viewer, "viewer", &uri)
        .await
        .map(IntoResponse::into_response)
}

/// `GET /conduit/log/view/<view>/`.
pub(crate) async fn view<S: WebState>(
    state: State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    style: Style,
    headers: HeaderMap,
    Path(_view): Path<String>,
    uri: Uri,
) -> Result<Response, PageError> {
    default_query(state, crate::viewer::UsersOnly(viewer), style, headers, uri).await
}

/// `GET /conduit/log/query/<key>/`.
pub(crate) async fn query<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    style: Style,
    headers: HeaderMap,
    Path(key): Path<String>,
    uri: Uri,
) -> Result<Response, PageError> {
    if style == Style::Phabricator {
        return super::conduit_log_page::render(
            state.as_ref(),
            &viewer,
            &headers,
            uri.path(),
            Some(&key),
            uri.query(),
        )
        .await;
    }
    viewer.require_application(&*state, APPLICATION).await?;
    let key = QUERIES
        .iter()
        .find(|(known, _)| *known == key)
        .map(|(known, _)| *known)
        .ok_or(PageError::Fallback("a saved call log query"))?;
    render(state.as_ref(), &viewer, key, &uri)
        .await
        .map(IntoResponse::into_response)
}

/// The status icon of a method (`renderResultList()`): none for stable
/// methods, a tooltip otherwise.
fn status_icon(status: Option<&str>) -> String {
    let (icon, tip) = match status {
        Some("stable") => return String::new(),
        Some("unstable") => (
            "fa-exclamation-triangle remarkup-icon-yellow",
            "Unstable".to_owned(),
        ),
        Some("deprecated") => (
            "fa-exclamation-triangle remarkup-icon-red",
            "Deprecated".to_owned(),
        ),
        other => (
            "fa-question-circle",
            format!("Unknown (\"{}\")", other.unwrap_or_default()),
        ),
    };
    format!(
        "<span class=\"fa {icon}\" title=\"{}\" aria-label=\"{}\"></span>",
        escape(&tip),
        escape(&tip)
    )
}

async fn render<S: WebState>(
    state: &S,
    viewer: &WebUser,
    key: &'static str,
    uri: &Uri,
) -> Result<Page<SystemPage>, PageError> {
    no_query(uri)?;
    let database = state.database();
    let methods = methods_where(state, viewer, |_| true).await?;
    let mut conditions = Vec::new();
    let mut binds: Vec<String> = Vec::new();
    if matches!(key, "viewer" | "viewerdeprecated") {
        conditions.push("callerPHID IN (?)".to_owned());
        binds.push(viewer.user.phid.as_str().to_owned());
    }
    let mut empty = false;
    if matches!(key, "viewerdeprecated" | "deprecated") {
        let names: Vec<String> = methods
            .iter()
            .filter(|method| method.status == "deprecated")
            .map(|method| method.name.clone())
            .collect();
        if names.is_empty() {
            // `PhabricatorEmptyQueryException`.
            empty = true;
        } else {
            conditions.push(format!(
                "method IN ({})",
                phab_db::placeholders(names.len())
            ));
            binds.extend(names);
        }
    }
    let found = if empty {
        Vec::new()
    } else {
        let where_clause = if conditions.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", conditions.join(" AND "))
        };
        let sql = format!(
            "SELECT id, callerPHID, method, error, duration, dateCreated FROM {} {where_clause} \
             ORDER BY id DESC LIMIT 101",
            database.table("conduit", "conduit_methodcalllog")
        );
        phab_db::bind_all(phab_db::sqlx::query(&sql), binds.iter().map(String::as_str))
            .fetch_all(database.pool())
            .await
            .map_err(DbError::from)?
    };
    if found.len() > 100 {
        return Err(PageError::Fallback("more than a page of calls"));
    }
    let callers: Vec<Phid> = found
        .iter()
        .filter_map(|row| rows::opt_text(row, "callerPHID").ok().flatten())
        .filter(|phid| !phid.is_empty())
        .map(Phid::new)
        .collect();
    let handles = harbormaster::load_handles(state, &Scope::new(state, viewer), &callers).await?;
    let mut table_rows = Vec::new();
    for row in &found {
        let method = rows::text(row, "method")?;
        let status = methods
            .iter()
            .find(|known| known.name == method)
            .map(|known| known.status.as_str());
        let caller = match rows::opt_text(row, "callerPHID")? {
            Some(phid) if !phid.is_empty() => {
                harbormaster::handle(&handles, &Phid::new(phid)).link_html()
            }
            _ => String::new(),
        };
        table_rows.push(vec![
            status_icon(status),
            escape(&method),
            caller,
            escape(&rows::opt_text(row, "error")?.unwrap_or_default()),
            format!("{} us", thousands(rows::int(row, "duration")?)),
            escape(&time::format_utc(rows::int(row, "dateCreated")?)),
        ]);
    }
    let title = QUERIES
        .iter()
        .find(|(known, _)| *known == key)
        .map_or("", |(_, name)| *name);
    Ok(PageBuilder::new("Conduit Logs")
        .title(title)
        .icon("fa-tty")
        .nav(
            QUERIES
                .iter()
                .map(|(query, name)| {
                    Link::new(*name, format!("/conduit/log/query/{query}/")).inactive(*query == key)
                })
                .collect(),
        )
        .section(Section::untitled(Body::Table(Table {
            headers: vec!["", "Method", "Caller", "Error", "Duration", "Date"],
            rows: table_rows,
            empty: "No matching calls in log.".to_owned(),
        })))
        .build(state, viewer, uri))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statuses_are_shown_as_php_does() {
        assert_eq!(status_icon(Some("stable")), "");
        assert!(status_icon(Some("frozen")).contains("Unknown (&quot;frozen&quot;)"));
        assert!(status_icon(None).contains("Unknown (&quot;&quot;)"));
        assert!(status_icon(Some("deprecated")).contains("Deprecated"));
    }
}
