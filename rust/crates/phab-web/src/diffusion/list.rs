//! `/diffusion/` and `/diffusion/query/<key>/`
//! (`DiffusionRepositoryListController`): the builtin queries of
//! `PhabricatorRepositorySearchEngine` (Active Repositories, All
//! Repositories), by the date of their latest commit. Other queries,
//! filters and saved queries are PHP's.

use std::collections::HashMap;
use std::sync::Arc;

use askama::Template;
use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, Uri};
use axum::response::{IntoResponse, Response};
use phab_app_differential::repository::{self, Repository};
use phab_core::Phid;
use phab_db::{edges, rows};

use super::APPLICATION;
use crate::error::PageError;
use crate::harbormaster::{self, Scope, internal};
use crate::response::Page;
use crate::shell::Shell;
use crate::state::WebState;
use crate::style::Style;
use crate::time;
use crate::viewer::WebUser;

/// `PhabricatorApplicationSearchEngine` shows this many results a page.
const PAGE_SIZE: usize = 100;

/// A repository of the list (`PHUIObjectItemView`).
pub(crate) struct Item {
    monogram: String,
    name: String,
    href: String,
    /// The latest commit: its link and text, and its date.
    commit: Option<(String, String, String)>,
    vcs: &'static str,
    /// The "N Commits" link, or `None` for "No Commits".
    size: Option<(String, String)>,
    projects_html: Vec<String>,
    disabled: bool,
    importing: bool,
}

#[derive(Template)]
#[template(path = "diffusion_list.html")]
pub(crate) struct ListPage {
    shell: Shell,
    query: &'static str,
    title: &'static str,
    items: Vec<Item>,
    next: Option<i64>,
}

/// `PhabricatorRepositoryType::getNameForRepositoryType()`.
pub(crate) fn vcs_name(vcs: &str) -> &'static str {
    match vcs {
        "git" => "Git",
        "hg" => "Mercurial",
        _ => "Unknown",
    }
}

/// `PhutilNumber`: digits grouped by thousands.
pub(crate) fn thousands(number: i64) -> String {
    let digits = number.unsigned_abs().to_string();
    let mut grouped = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    if number < 0 {
        format!("-{grouped}")
    } else {
        grouped
    }
}

/// The `after` cursor of the query string; any other parameter is a query
/// PHP builds.
fn cursor(query: Option<&str>) -> Result<Option<i64>, PageError> {
    let mut after = None;
    for (key, value) in form_urlencoded::parse(query.unwrap_or("").as_bytes()) {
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

/// A `repository_summary` row.
#[derive(Clone, Copy)]
struct Summary {
    size: i64,
    last_commit: Option<i64>,
    epoch: Option<i64>,
}

/// The repositories in the `committed` order (latest commit first, those
/// without commits last, then by ID), with their summaries.
async fn ordered<S: WebState>(state: &S) -> Result<Vec<(i64, Summary)>, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT r.id, s.size, s.lastCommitID, s.epoch FROM {} r LEFT JOIN {} s \
         ON r.id = s.repositoryID",
        database.table("repository", "repository"),
        database.table("repository", "repository_summary"),
    );
    let found = phab_db::sqlx::query(&sql)
        .fetch_all(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    let mut ordered = Vec::new();
    for row in &found {
        ordered.push((
            rows::int(row, "id")?,
            Summary {
                size: rows::opt_int(row, "size")?.unwrap_or(0),
                last_commit: rows::opt_int(row, "lastCommitID")?.filter(|id| *id != 0),
                epoch: rows::opt_int(row, "epoch")?,
            },
        ));
    }
    ordered.sort_by_key(|(id, summary)| {
        (
            summary.epoch.is_none(),
            std::cmp::Reverse(summary.epoch),
            std::cmp::Reverse(*id),
        )
    });
    Ok(ordered)
}

/// The latest commits: hash, summary and repository, by ID.
async fn latest_commits<S: WebState>(
    state: &S,
    ids: &[i64],
) -> Result<HashMap<i64, (i64, String, String)>, PageError> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let database = state.database();
    let sql = format!(
        "SELECT id, repositoryID, commitIdentifier, summary FROM {} WHERE id IN ({})",
        database.table("repository", "repository_commit"),
        phab_db::placeholders(ids.len())
    );
    let found = phab_db::bind_all(phab_db::sqlx::query(&sql), ids.iter().copied())
        .fetch_all(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    let mut commits = HashMap::new();
    for row in &found {
        commits.insert(
            rows::int(row, "id")?,
            (
                rows::int(row, "repositoryID")?,
                rows::text(row, "commitIdentifier")?,
                rows::text(row, "summary")?,
            ),
        );
    }
    Ok(commits)
}

/// `renderResultList()` of the `active` query (the "Active Repositories"
/// panel of the home page), or of the `all` query when `include_inactive`:
/// the `limit` repositories of the page the pager's `cursor` names (the
/// first one for `None`) as `PHUIObjectItemView`s, and the IDs the
/// pager's next and previous links name. Repositories with projects or a
/// custom image, or still importing, go to PHP.
/// The IDs a cursor pager's next and previous links name.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct PageIds {
    pub(crate) next: Option<i64>,
    pub(crate) previous: Option<i64>,
}

#[expect(
    clippy::too_many_lines,
    reason = "the query, then `renderResultList()`, in PHP's order"
)]
pub(crate) async fn panel_items<S: WebState>(
    state: &S,
    viewer: &WebUser,
    resources: &mut crate::phui::Resources,
    chrome: &crate::phui::page::Chrome,
    (limit, cursor): (usize, Option<crate::search_page::PageCursor>),
    include_inactive: bool,
) -> Result<(Vec<crate::phui::views::ObjectItem>, PageIds), PageError> {
    use crate::phui::views::{Attribute, ObjectItem};

    let database = state.database();
    let spaces = crate::system::spaces::ViewerSpaces::load(state, viewer).await?;
    if !spaces.any_active() {
        return Err(PageError::Fallback("a viewer without an active space"));
    }
    let ordered = ordered(state).await?;
    let ids: Vec<i64> = ordered.iter().map(|(id, _)| *id).collect();
    let loaded = repository::load_by_ids(database, &ids).await?;
    let visible = repository::visible(
        database,
        state.config(),
        &viewer.user.viewer(),
        loaded,
        state.now(),
    )
    .await
    .map_err(internal)?;
    let mut visible: HashMap<i64, Repository> = visible
        .into_iter()
        .map(|repository| (repository.id, repository))
        .collect();
    let shown: Vec<(Repository, Summary)> = ordered
        .iter()
        .filter_map(|(id, summary)| Some((visible.remove(id)?, *summary)))
        .filter(|(repository, _)| include_inactive || repository.is_tracked())
        // `withSpaceIsArchived(false)`.
        .filter(|(repository, _)| {
            spaces.in_active_space(repository.subject().space.clone().flatten().as_ref())
        })
        .collect();
    let paged =
        crate::search_page::page_list(&shown, |(repository, _)| repository.id, cursor, limit)?;
    let ids = PageIds {
        next: paged.next.as_ref().map(|(repository, _)| repository.id),
        previous: paged.previous.as_ref().map(|(repository, _)| repository.id),
    };
    let shown = paged.items;
    let phids: Vec<Phid> = shown
        .iter()
        .map(|(repository, _)| repository.phid.clone())
        .collect();
    if !edges::load_edges(database, &phids, &[edges::OBJECT_HAS_PROJECT], None)
        .await?
        .is_empty()
    {
        return Err(PageError::Fallback("repositories with projects"));
    }
    // An inactive repository shows "Inactive", whether importing or not.
    if shown.iter().any(|(repository, _)| {
        repository.is_tracked()
            && repository
                .detail("importing")
                .is_some_and(phab_core::php::is_truthy)
    }) {
        return Err(PageError::Fallback("repositories still importing"));
    }
    if !phids.is_empty() {
        let sql = format!(
            "SELECT 1 FROM {} WHERE profileImagePHID IS NOT NULL AND id IN ({}) LIMIT 1",
            database.table("repository", "repository"),
            phab_db::placeholders(shown.len())
        );
        if phab_db::bind_all(
            phab_db::sqlx::query(&sql),
            shown.iter().map(|(repository, _)| repository.id),
        )
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?
        .is_some()
        {
            return Err(PageError::Fallback("repository images"));
        }
    }
    if shown.is_empty() {
        return Ok((Vec::new(), ids));
    }
    let key = phab_app_project::typeahead::builtin_file_key("repo/code.png").map_err(internal)?;
    let image = phab_app_files::load_builtins(database, std::slice::from_ref(&key))
        .await?
        .get(&key)
        .map(|file| file.best_uri(state.config()))
        .ok_or(PageError::Fallback("a builtin image PHP would create"))?;
    let commit_ids: Vec<i64> = shown
        .iter()
        .filter_map(|(_, summary)| summary.last_commit)
        .collect();
    let commits = latest_commits(state, &commit_ids).await?;
    let mut items = Vec::new();
    for (repository, summary) in &shown {
        let mut item = ObjectItem {
            space: spaces.context(repository.subject().space.clone().flatten().as_ref()),
            header: repository.name.clone(),
            object_name: Some(repository.monogram()),
            href: Some(repository.uri()),
            image_uri: Some(image.clone()),
            ..ObjectItem::default()
        };
        let commit = summary
            .last_commit
            .and_then(|id| commits.get(&id))
            .filter(|(repository_id, ..)| *repository_id == repository.id);
        if let Some((_, identifier, summary_text)) = commit {
            let epoch = summary
                .epoch
                .ok_or(PageError::Fallback("a commit without a date"))?;
            item.subhead = Some(crate::phui::phutil_tag(
                "a",
                &crate::phui::Attrs::new().with("href", repository.commit_uri(identifier)),
                Some(&crate::diff_html::escape(&format!(
                    "{}: {summary_text}",
                    super::local_name(repository, identifier)
                ))),
            ));
            item.icons
                .push(("none".to_owned(), chrome.dual_datetime(resources, epoch)));
        }
        item.icons
            .push(("none".to_owned(), vcs_name(&repository.vcs).to_owned()));
        if !repository.is_tracked() {
            item.disabled = true;
            item.icons
                .push(("disable-grey".to_owned(), "Inactive".to_owned()));
        }
        if summary.size > 0 {
            let label = if summary.size == 1 {
                "1 Commit".to_owned()
            } else {
                format!("{} Commits", thousands(summary.size))
            };
            item.attributes
                .push(Attribute::Html(crate::phui::phutil_tag(
                    "a",
                    &crate::phui::Attrs::new().with(
                        "href",
                        super::uri::generate(repository, "history", super::uri::Target::default()),
                    ),
                    Some(&label),
                )));
        } else {
            item.attributes
                .push(Attribute::Html("No Commits".to_owned()));
        }
        items.push(item);
    }
    Ok((items, ids))
}

#[allow(clippy::too_many_lines)]
async fn list_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    key: &'static str,
    query: Option<&str>,
    uri: &Uri,
) -> Result<Page<ListPage>, PageError> {
    let after = cursor(query)?;
    let database = state.database();
    let mut ordered = ordered(state).await?;
    if let Some(after) = after {
        let Some(position) = ordered.iter().position(|(id, _)| *id == after) else {
            return Err(PageError::Fallback("a cursor which doesn't exist"));
        };
        ordered.drain(..=position);
    }
    let ids: Vec<i64> = ordered.iter().map(|(id, _)| *id).collect();
    let loaded: HashMap<i64, Repository> = repository::load_by_ids(database, &ids)
        .await?
        .into_iter()
        .map(|repository| (repository.id, repository))
        .collect();
    let visible = repository::visible(
        database,
        state.config(),
        &viewer.user.viewer(),
        loaded.into_values().collect(),
        state.now(),
    )
    .await
    .map_err(internal)?;
    let mut visible: HashMap<i64, Repository> = visible
        .into_iter()
        .map(|repository| (repository.id, repository))
        .collect();
    // willFilterPage(): the status of "active".
    let mut shown: Vec<(Repository, Summary)> = ordered
        .iter()
        .filter_map(|(id, summary)| Some((visible.remove(id)?, *summary)))
        .filter(|(repository, _)| key != "active" || repository.is_tracked())
        .collect();
    let next = (shown.len() > PAGE_SIZE).then(|| shown[PAGE_SIZE - 1].0.id);
    shown.truncate(PAGE_SIZE);

    let commit_ids: Vec<i64> = shown
        .iter()
        .filter_map(|(_, summary)| summary.last_commit)
        .collect();
    let commits = latest_commits(state, &commit_ids).await?;
    let phids: Vec<Phid> = shown
        .iter()
        .map(|(repository, _)| repository.phid.clone())
        .collect();
    let project_edges =
        edges::load_edges(database, &phids, &[edges::OBJECT_HAS_PROJECT], None).await?;
    let project_phids: Vec<Phid> = project_edges.iter().map(|edge| edge.dst.clone()).collect();
    let scope = Scope::new(state, viewer);
    let handles = harbormaster::load_handles(state, &scope, &project_phids).await?;

    let items = shown
        .iter()
        .map(|(repository, summary)| {
            let commit = summary
                .last_commit
                .and_then(|id| commits.get(&id))
                .filter(|(repository_id, ..)| *repository_id == repository.id)
                .map(|(_, identifier, summary_text)| {
                    (
                        repository.commit_uri(identifier),
                        format!(
                            "{}: {summary_text}",
                            super::local_name(repository, identifier)
                        ),
                        summary.epoch.map(time::format_utc).unwrap_or_default(),
                    )
                });
            let size = (summary.size > 0).then(|| {
                let label = if summary.size == 1 {
                    "1 Commit".to_owned()
                } else {
                    format!("{} Commits", thousands(summary.size))
                };
                (
                    super::uri::generate(repository, "history", super::uri::Target::default()),
                    label,
                )
            });
            let projects_html = project_edges
                .iter()
                .filter(|edge| edge.src == repository.phid)
                .filter_map(|edge| handles.get(&edge.dst))
                .map(harbormaster::Handle::short_link_html)
                .collect();
            Item {
                monogram: repository.monogram(),
                name: repository.name.clone(),
                href: repository.uri(),
                commit,
                vcs: vcs_name(&repository.vcs),
                size,
                projects_html,
                disabled: !repository.is_tracked(),
                importing: repository
                    .detail("importing")
                    .is_some_and(phab_core::php::is_truthy),
            }
        })
        .collect();
    let title = if key == "active" {
        "Active Repositories"
    } else {
        "All Repositories"
    };
    let current = uri.path_and_query().map_or("/", |path| path.as_str());
    Ok(Page(ListPage {
        shell: Shell::for_user(state.config(), viewer, &format!("Query: {title}"), current),
        query: key,
        title,
        items,
        next,
    }))
}

/// `GET /diffusion/`: the viewer's default query, "Active Repositories"
/// unless they saved or reordered queries.
pub(crate) async fn list<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    style: Style,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
    uri: Uri,
) -> Result<Response, PageError> {
    // A logged-out visitor sees the list in the Phabricator style.
    if style != Style::Phabricator {
        viewer.require_logged_in()?;
    }
    if style == Style::Phabricator {
        return super::search::render(
            state.as_ref(),
            &viewer,
            &headers,
            uri.path(),
            None,
            query.as_deref(),
        )
        .await;
    }
    viewer.require_application(&*state, APPLICATION).await?;
    if phab_app_harbormaster::web::has_named_queries(
        state.database(),
        &viewer.user.phid,
        "PhabricatorRepositorySearchEngine",
    )
    .await?
    {
        return Err(PageError::Fallback("saved search queries"));
    }
    Ok(
        list_page(state.as_ref(), &viewer, "active", query.as_deref(), &uri)
            .await?
            .into_response(),
    )
}

/// `GET /diffusion/query/{key}/`: a builtin query.
pub(crate) async fn list_query<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    style: Style,
    headers: HeaderMap,
    Path(key): Path<String>,
    RawQuery(query): RawQuery,
    uri: Uri,
) -> Result<Response, PageError> {
    // A logged-out visitor sees the list in the Phabricator style.
    if style != Style::Phabricator {
        viewer.require_logged_in()?;
    }
    if style == Style::Phabricator && key == "edit" {
        return super::search::manage(state.as_ref(), &viewer, &headers, query.as_deref()).await;
    }
    if style == Style::Phabricator && key == "advanced" && !viewer.is_anonymous() {
        return super::search::render_advanced(
            state.as_ref(),
            &viewer,
            &headers,
            uri.path(),
            query.as_deref(),
        )
        .await;
    }
    if style == Style::Phabricator && key != "advanced" {
        return super::search::render(
            state.as_ref(),
            &viewer,
            &headers,
            uri.path(),
            Some(&key),
            query.as_deref(),
        )
        .await;
    }
    viewer.require_application(&*state, APPLICATION).await?;
    let key = match key.as_str() {
        "active" => "active",
        "all" => "all",
        _ => return Err(PageError::Fallback("a saved search query")),
    };
    Ok(
        list_page(state.as_ref(), &viewer, key, query.as_deref(), &uri)
            .await?
            .into_response(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_numbers() {
        assert_eq!(thousands(12), "12");
        assert_eq!(thousands(1_234_567), "1,234,567");
    }

    #[test]
    fn only_the_cursor_is_ported() {
        assert_eq!(cursor(Some("after=5")).unwrap(), Some(5));
        assert!(cursor(Some("status=open")).is_err());
    }
}
