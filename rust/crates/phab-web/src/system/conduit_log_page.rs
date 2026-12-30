//! `/conduit/log/` in the Phabricator style: the builtin queries of
//! `PhabricatorConduitLogSearchEngine` on [`crate::search_page`], as PHP
//! renders them: the search form, the table of calls (the method's status
//! icon, the caller's handle, the error, the duration and the date) and
//! the cursor pager (`?after=`), with Conduit's queries and call logs as
//! the application menu.
//!
//! `wip/search-tail-6`: the advanced search (`query/advanced/`, the empty
//! query PHP saves, and the builtin queries' forms) and the "Saved
//! Queries" page (`query/edit/`), with Conduit's application menu, while
//! Conduit has no saved query.
//!
//! Left to PHP (`421`), on top of what [`crate::search_page`] leaves it:
//! empty results (the engine's empty list), queries no method matches
//! (`PhabricatorEmptyQueryException`), previous pages (`?before=`),
//! cursors which don't exist, and callers who aren't users Rust links
//! (disabled or away users, other objects).

use std::collections::HashMap;

use axum::http::HeaderMap;
use axum::response::Response;
use phab_core::Phid;
use phab_db::{DbError, rows};

use super::catalog::Method;
use super::conduit::methods_where;
use super::phabricator_lists::{CONDUIT, CONDUIT_ENGINE};
use super::thousands;
use crate::diff_html::escape;
use crate::error::PageError;
use crate::phui::Resources;
use crate::phui::form::{CheckboxLabel, Control, Token};
use crate::phui::layout::Table;
use crate::phui::views::Icon;
use crate::search_page::{self, Engine, Frame};
use crate::state::WebState;
use crate::viewer::WebUser;

/// `PhabricatorConduitLogSearchEngine`, whose "Edit Query" link is the
/// controller's application URI (Conduit's).
const ENGINE: Engine = Engine {
    class: "PhabricatorConduitLogSearchEngine",
    base: "/conduit/log/",
    application_uri: "/conduit/",
    parent_crumbs: &[],
    application: &CONDUIT,
    builtins: &[
        ("viewer", "My Calls"),
        ("viewerdeprecated", "My Deprecated Calls"),
        ("all", "All Call Logs"),
        ("deprecated", "Deprecated Call Logs"),
    ],
    can_export: true,
    can_use_in_panel: false,
    menu_crumb_actions: false,
    application_crumb: None,
    more_navigation: &[],
};

/// The calls of a page.
const PAGE_SIZE: usize = 100;

/// A call of the log.
struct Call {
    id: i64,
    caller: Option<String>,
    method: String,
    error: String,
    duration: i64,
    date: i64,
}

/// `?after=<id>`: the next pages of the cursor pager.
fn cursor(query: Option<&str>) -> Result<Option<i64>, PageError> {
    let mut after = None;
    for (key, value) in form_urlencoded::parse(query.unwrap_or_default().as_bytes()) {
        match key.as_ref() {
            "after" if !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()) => {
                after = Some(
                    value
                        .parse()
                        .map_err(|_| PageError::Fallback("an unusual cursor"))?,
                );
            }
            _ => return Err(PageError::Fallback("a search query")),
        }
    }
    Ok(after)
}

/// The calls of the builtin query `key` before the cursor `after`, newest
/// first, a page and one more.
async fn load_calls<S: WebState>(
    state: &S,
    viewer: &WebUser,
    key: &str,
    methods: &[&Method],
    after: Option<i64>,
) -> Result<Vec<Call>, PageError> {
    let database = state.database();
    let mut conditions = Vec::new();
    let mut binds: Vec<String> = Vec::new();
    if let Some(after) = after {
        // `newInternalCursorFromExternalCursor()` loads the cursor's call.
        let sql = format!(
            "SELECT 1 FROM {} WHERE id = ?",
            database.table("conduit", "conduit_methodcalllog")
        );
        if phab_db::sqlx::query(&sql)
            .bind(after)
            .fetch_optional(database.pool())
            .await
            .map_err(DbError::from)?
            .is_none()
        {
            return Err(PageError::Fallback("a cursor which doesn't exist"));
        }
        conditions.push("id < ?".to_owned());
        binds.push(after.to_string());
    }
    if matches!(key, "viewer" | "viewerdeprecated") {
        conditions.push("callerPHID IN (?)".to_owned());
        binds.push(viewer.user.phid.as_str().to_owned());
    }
    if matches!(key, "viewerdeprecated" | "deprecated") {
        let names: Vec<String> = methods
            .iter()
            .filter(|method| method.status == "deprecated")
            .map(|method| method.name.clone())
            .collect();
        if names.is_empty() {
            return Err(PageError::Fallback("a query no method matches"));
        }
        conditions.push(format!(
            "method IN ({})",
            phab_db::placeholders(names.len())
        ));
        binds.extend(names);
    }
    let where_clause = if conditions.is_empty() {
        String::new()
    } else {
        format!("WHERE {}", conditions.join(" AND "))
    };
    let sql = format!(
        "SELECT id, callerPHID, method, error, duration, dateCreated FROM {} {where_clause} \
         ORDER BY id DESC LIMIT {}",
        database.table("conduit", "conduit_methodcalllog"),
        PAGE_SIZE + 1
    );
    let found = phab_db::bind_all(phab_db::sqlx::query(&sql), binds.iter().map(String::as_str))
        .fetch_all(database.pool())
        .await
        .map_err(DbError::from)?;
    found
        .iter()
        .map(|row| {
            Ok(Call {
                id: rows::int(row, "id")?,
                caller: rows::opt_text(row, "callerPHID")?.filter(|phid| !phid.is_empty()),
                method: rows::text(row, "method")?,
                error: rows::opt_text(row, "error")?.unwrap_or_default(),
                duration: rows::int(row, "duration")?,
                date: rows::int(row, "dateCreated")?,
            })
        })
        .collect::<Result<_, DbError>>()
        .map_err(PageError::from)
}

/// The callers' handles as `renderHandle()` links them: users who are
/// neither disabled nor away.
async fn caller_links<S: WebState>(
    state: &S,
    calls: &[Call],
) -> Result<HashMap<String, String>, PageError> {
    let mut phids: Vec<Phid> = calls
        .iter()
        .filter_map(|call| call.caller.as_deref())
        .map(Phid::new)
        .collect();
    phids.sort_unstable_by(|left, right| left.as_str().cmp(right.as_str()));
    phids.dedup();
    if phids
        .iter()
        .any(|phid| !phid.as_str().starts_with("PHID-USER-"))
    {
        return Err(PageError::Fallback("callers which aren't users"));
    }
    let database = state.database();
    let users = phab_auth::user::load_users_by_phid(database, &phids).await?;
    if users.len() != phids.len() {
        return Err(PageError::Fallback("callers PHP marks"));
    }
    // Disabled callers and callers who can't be reached have their
    // availability (`renderLink()`); callers who are away are PHP's.
    if phab_auth::user::any_away(database, &phids, state.now()).await? != Some(false) {
        return Err(PageError::Fallback("callers PHP marks"));
    }
    Ok(users
        .into_iter()
        .map(|user| {
            let link = crate::hovercard::Handle {
                phid: user.phid.clone(),
                uri: format!("/p/{}/", user.user_name),
                availability: crate::hovercard::Availability::of(&user),
                name: user.user_name.clone(),
                closed: false,
                is_user: true,
            }
            .plain_link();
            (user.phid.as_str().to_owned(), link)
        })
        .collect())
}

/// The status icon of a call's method (`renderResultList()`): none for
/// stable methods, a tooltip otherwise.
fn status_icon(resources: &mut Resources, status: Option<&str>) -> Option<String> {
    let (icon, tip) = match status {
        Some("stable") => return None,
        Some("unstable") => ("fa-exclamation-triangle yellow", "Unstable".to_owned()),
        Some("deprecated") => ("fa-exclamation-triangle red", "Deprecated".to_owned()),
        other => (
            "fa-question-circle",
            format!("Unknown (\"{}\")", other.unwrap_or_default()),
        ),
    };
    Some(
        Icon::new(icon)
            .sigil("has-tooltip")
            .metadata(serde_json::json!({ "tip": tip }))
            .render(resources),
    )
}

/// `buildSearchForm()` for the builtin query `key`.
fn controls(viewer: &WebUser, key: &str) -> Vec<Control> {
    let tokens = if matches!(key, "viewer" | "viewerdeprecated") {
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
    let deprecated = matches!(key, "viewerdeprecated" | "deprecated");
    let date = |label: &str, name: &str| Control::Text {
        label: label.to_owned(),
        name: name.to_owned(),
        value: None,
        placeholder: Some("\"2022-12-25\" or \"7 days ago\"...".to_owned()),
    };
    vec![
        Control::Tokenizer {
            label: "Callers".to_owned(),
            name: "callerPHIDs".to_owned(),
            datasource: "PhabricatorPeopleUserFunctionDatasource".to_owned(),
            placeholder: "Type a username or function...".to_owned(),
            tokens,
        },
        Control::Text {
            label: "Methods".to_owned(),
            name: "methods".to_owned(),
            value: Some(String::new()),
            placeholder: None,
        },
        Control::Checkboxes {
            label: "Method Status".to_owned(),
            name: "statuses[]".to_owned(),
            boxes: vec![
                (
                    "stable".to_owned(),
                    CheckboxLabel::Text("Stable".to_owned()),
                    false,
                ),
                (
                    "unstable".to_owned(),
                    CheckboxLabel::Text("Unstable".to_owned()),
                    false,
                ),
                (
                    "deprecated".to_owned(),
                    CheckboxLabel::Text("Deprecated".to_owned()),
                    deprecated,
                ),
            ],
        },
        date("Called After", "epochMin"),
        date("Called Before", "epochMax"),
        Control::Select {
            label: "Order By".to_owned(),
            name: "order".to_owned(),
            // The builtin queries set no order: none is selected.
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

/// `query/edit/` (the "Saved Queries" page) or `query/advanced/`.
async fn saved_queries_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (headers, path, query): (&HeaderMap, &str, Option<&str>),
    page: &str,
) -> Result<Response, PageError> {
    check_conduit_queries(state, viewer).await?;
    if page == "edit" {
        return search_page::manage_page(state, viewer, headers, &ENGINE, (query, Vec::new()))
            .await;
    }
    crate::diffusion::search::empty_advanced(
        state,
        viewer,
        (headers, path, query),
        &ENGINE,
        crate::diffusion::search::Advanced {
            empty: crate::diffusion::search::parameters(serde_json::json!({
                "callerPHIDs": [], "methods": [], "statuses": [], "epochMin": null,
                "epochMax": null, "ids": [], "phids": [], "order": null,
            })),
            controls: controls(viewer, ""),
            builtin_controls: Some(&|key| controls(viewer, key)),
            crumb_actions: Vec::new(),
            navigation: Vec::new(),
        },
    )
    .await
}

/// The application menu lists Conduit's saved queries: PHP's.
async fn check_conduit_queries<S: WebState>(state: &S, viewer: &WebUser) -> Result<(), PageError> {
    if phab_app_harbormaster::web::has_named_queries(
        state.database(),
        &viewer.user.phid,
        CONDUIT_ENGINE.class,
    )
    .await?
        || CONDUIT_ENGINE.has_pinned_queries(state, viewer).await?
    {
        return Err(PageError::Fallback("saved Conduit queries"));
    }
    Ok(())
}

/// `/conduit/log/` (`key` is `None`), `/conduit/log/view/<view>/` (the
/// default query too) or `/conduit/log/query/<key>/` in the Phabricator
/// style, with its next pages.
pub(crate) async fn render<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    path: &str,
    key: Option<&str>,
    query: Option<&str>,
) -> Result<Response, PageError> {
    if let Some(reason) = crate::phui::page::unsupported_request(query) {
        return Err(PageError::Fallback(reason));
    }
    if let Some(page @ ("edit" | "advanced")) = key {
        return saved_queries_page(state, viewer, (headers, path, query), page).await;
    }
    let after = cursor(query)?;
    let (key, title) = ENGINE.check(state, viewer, key, None).await?;
    check_conduit_queries(state, viewer).await?;
    let methods = methods_where(state, viewer, |_| true).await?;
    // An empty log is the table's "No data available." (the engine has no
    // new user view).
    let mut calls = load_calls(state, viewer, key, &methods, after).await?;
    let next = (calls.len() > PAGE_SIZE).then(|| {
        calls.truncate(PAGE_SIZE);
        calls.last().map_or(0, |call| call.id)
    });
    let callers = caller_links(state, &calls).await?;
    let frame = Frame::load(state, viewer, headers).await?;

    let mut resources = Resources::new(0);
    // `renderResultList()` starts the tooltips before the page renders.
    resources.init_behavior("phabricator-tooltips");
    let statuses: HashMap<&str, &str> = methods
        .iter()
        .map(|method| (method.name.as_str(), method.status.as_str()))
        .collect();
    let chrome = &frame.chrome;
    let rows: Vec<(Option<&str>, [String; 5])> = calls
        .iter()
        .map(|call| {
            (
                statuses.get(call.method.as_str()).copied(),
                [
                    escape(&call.method),
                    call.caller
                        .as_deref()
                        .and_then(|phid| callers.get(phid))
                        .cloned()
                        .unwrap_or_default(),
                    escape(&call.error),
                    format!("{} us", thousands(call.duration)),
                    escape(&chrome.datetime(call.date)),
                ],
            )
        })
        .collect();
    let pager = (after.is_some() || next.is_some()).then(|| search_page::Pager {
        first: after.map(|_| path.to_owned()),
        prev: after
            .and_then(|_| calls.first())
            .map(|call| format!("{path}?before={}", call.id)),
        next: next.map(|next| format!("{path}?after={next}")),
    });
    let page_query = search_page::Query {
        key,
        title,
        controls: controls(viewer, key),
        crumb_actions: Vec::new(),
        result_actions: Vec::new(),
        table: true,
        new_user: false,
        // `PhabricatorConduitController::buildApplicationMenu()`.
        application_menu: Some(CONDUIT_ENGINE.navigation(None)),
        pager,
        results: Box::new(move |resources: &mut Resources| {
            let rows = rows
                .into_iter()
                .map(|(status, cells)| {
                    let mut row = vec![status_icon(resources, status)];
                    row.extend(cells.into_iter().map(Some));
                    row
                })
                .collect();
            Table {
                headers: ["", "Method", "Caller", "Error", "Duration", "Date"]
                    .map(str::to_owned)
                    .to_vec(),
                column_classes: vec!["", "pri", "", "wide right", "", ""],
                rows,
                zebra: true,
                ..Table::default()
            }
            .render(resources)
        }),
    };
    search_page::render(
        state, viewer, headers, path, &ENGINE, &frame, resources, page_query,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_next_pages_are_read() {
        assert_eq!(cursor(None).unwrap(), None);
        assert_eq!(cursor(Some("after=14137")).unwrap(), Some(14137));
        assert!(cursor(Some("before=3")).is_err());
        assert!(cursor(Some("after=x")).is_err());
    }
}
