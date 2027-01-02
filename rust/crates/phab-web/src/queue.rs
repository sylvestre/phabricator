//! The review queue, on `/` and `/differential/`: the open revisions the
//! viewer is responsible for, grouped by required action
//! (`DifferentialRevisionSearchEngine`'s "active" query with a bucket, W5),
//! and the engine's builtin queries on `/differential/query/<key>/`.

use std::collections::HashSet;
use std::sync::Arc;

use askama::Template;
use axum::extract::{Path, Query, RawQuery, State};
use axum::http::{HeaderMap, Uri};
use axum::response::{IntoResponse, Response};
use phab_app_differential::buckets::{self, Bucket};
use phab_app_differential::merge_conflict;
use phab_app_differential::storage::{self, Revision};
use phab_app_project as project;
use phab_core::Phid;
use phab_policy::application;

use crate::error::PageError;
use crate::response::Page;
use crate::shell::Shell;
use crate::state::WebState;
use crate::style::Style;
use crate::time;
use crate::viewer::WebUser;

/// The buckets the page offers.
const BUCKETS: [Bucket; 3] = [
    Bucket::RequiredAction,
    Bucket::WithNeedsChanges,
    Bucket::NotAccepted,
];

/// A revision in a group.
pub(crate) struct Item {
    pub(crate) monogram: String,
    pub(crate) title: String,
    pub(crate) author: String,
    pub(crate) status: &'static str,
    pub(crate) updated: String,
    /// Mozilla's "Merge Conflict" attribute (Bug 2094527), which only the
    /// search engine's lists set (`setMergeConflicts()`).
    pub(crate) merge_conflict: bool,
}

/// A group of the queue.
pub(crate) struct GroupView {
    pub(crate) name: &'static str,
    pub(crate) no_data: Option<&'static str>,
    pub(crate) items: Vec<Item>,
}

#[derive(Template)]
#[template(path = "queue.html")]
pub(crate) struct QueuePage {
    shell: Shell,
    groups: Vec<GroupView>,
    bucket: Bucket,
    buckets: [Bucket; 3],
}

/// The query string of the page.
#[derive(Debug, Default, serde::Deserialize)]
pub(crate) struct Params {
    pub(crate) bucket: Option<String>,
}

/// `DifferentialResponsibleDatasource::expandResponsibleUsers()`: the user
/// and the projects they are a member of which the viewer can see
/// (`withMemberPHIDs()`: materialized members, so milestones and parents).
async fn responsible<S: WebState>(state: &S, viewer: &WebUser) -> Result<HashSet<Phid>, PageError> {
    let projects =
        project::storage::load_materialized_member_projects(state.database(), &viewer.user.phid)
            .await?;
    let (projects, _) = project::policy::visible_projects(
        state.database(),
        state.config(),
        &viewer.user.viewer(),
        projects,
        state.now(),
    )
    .await
    .map_err(|error| PageError::Internal(Box::new(error)))?;
    let mut phids: HashSet<Phid> = projects.into_iter().map(|project| project.phid).collect();
    phids.insert(viewer.user.phid.clone());
    Ok(phids)
}

/// `getEvaluatedParameter('responsiblePHIDs')` of a saved query's
/// tokens (`DifferentialResponsibleDatasource`): `viewer()` and users are
/// the user and the projects they are members of which the viewer sees
/// (`expandResponsibleUsers()`), projects themselves.
pub(crate) async fn evaluated_responsibles<S: WebState>(
    state: &S,
    viewer: &WebUser,
    tokens: &[String],
) -> Result<Vec<Phid>, PageError> {
    let mut phids = Vec::new();
    for token in tokens {
        let phid = if token == "viewer()" {
            viewer.user.phid.clone()
        } else {
            Phid::new(token)
        };
        if phid.phid_type() == phab_core::PhidType::USER {
            let projects =
                project::storage::load_materialized_member_projects(state.database(), &phid)
                    .await?;
            let (projects, _) = project::policy::visible_projects(
                state.database(),
                state.config(),
                &viewer.user.viewer(),
                projects,
                state.now(),
            )
            .await
            .map_err(|error| PageError::Internal(Box::new(error)))?;
            phids.push(phid);
            phids.extend(projects.into_iter().map(|project| project.phid));
        } else {
            phids.push(phid);
        }
    }
    Ok(phids)
}

/// `DifferentialRevisionStatus` names, shortened like the list views.
fn status_name(status: &str) -> &'static str {
    match status {
        "needs-review" => "Needs Review",
        "needs-revision" => "Needs Revision",
        "changes-planned" => "Changes Planned",
        "accepted" => "Accepted",
        "draft" => "Draft",
        _ => "Closed",
    }
}

pub(crate) async fn items<S: WebState>(
    state: &S,
    revisions: &[Revision],
) -> Result<Vec<Item>, PageError> {
    let authors: Vec<Phid> = revisions
        .iter()
        .filter_map(|revision| revision.author_phid.clone())
        .collect();
    let users = phab_auth::user::load_users_by_phid(state.database(), &authors).await?;
    Ok(revisions
        .iter()
        .map(|revision| Item {
            monogram: format!("D{}", revision.id),
            title: revision.title.clone(),
            author: revision
                .author_phid
                .as_ref()
                .and_then(|author| users.iter().find(|user| user.phid == *author))
                .map_or_else(String::new, |user| user.user_name.clone()),
            status: status_name(&revision.status),
            updated: time::format_utc(revision.date_modified),
            merge_conflict: false,
        })
        .collect())
}

/// The "active" query of `DifferentialRevisionSearchEngine` for the
/// viewer, grouped by `bucket`.
pub(crate) async fn active_groups<S: WebState>(
    state: &S,
    viewer: &WebUser,
    bucket: Bucket,
) -> Result<Vec<GroupView>, PageError> {
    let phids: Vec<Phid> = responsible(state, viewer).await?.into_iter().collect();
    let mut revisions = storage::load_responsible_revisions(state.database(), &phids).await?;
    // The search engine's first builtin order, "newest" (`buildQueryFromSavedQuery()`).
    revisions.sort_by_key(|revision| std::cmp::Reverse(revision.id));
    let revisions = storage::visible_revisions(
        state.database(),
        state.config(),
        &viewer.user.viewer(),
        revisions,
        state.now(),
    )
    .await
    .map_err(|error| PageError::Internal(Box::new(error)))?;
    // `differential.sticky-accept` defaults to true.
    let sticky_accept = state
        .config()
        .value("differential.sticky-accept")
        .is_none_or(phab_core::php::is_truthy);
    // `renderResultList()`: `loadConflictedRevisionPHIDs()` of the results.
    let scope = crate::harbormaster::Scope::new(state, viewer);
    let conflicts = merge_conflict::conflicted_revision_phids(&scope.request(), &revisions)
        .await
        .map_err(crate::harbormaster::method_error)?;
    let mut groups = Vec::new();
    for group in buckets::group(revisions, &phids, &viewer.user.phid, bucket, sticky_accept) {
        let mut items = items(state, &group.revisions).await?;
        for (item, revision) in items.iter_mut().zip(&group.revisions) {
            item.merge_conflict = conflicts.contains(&revision.phid);
        }
        groups.push(GroupView {
            name: group.name,
            no_data: group.no_data,
            items,
        });
    }
    Ok(groups)
}

/// A group of a bucket: its name, what it says without revisions, and
/// its revisions.
pub(crate) type BucketGroup = (&'static str, Option<&'static str>, Vec<Revision>);

/// The "active" query's revisions for the viewer, grouped by `bucket`.
pub(crate) async fn bucket_groups<S: WebState>(
    state: &S,
    viewer: &WebUser,
    bucket: Bucket,
) -> Result<Vec<BucketGroup>, PageError> {
    let (groups, next, previous) = bucket_groups_paged(state, viewer, bucket, None).await?;
    if next.is_some() || previous.is_some() {
        return Err(PageError::Fallback(
            "more than a page of bucketed revisions",
        ));
    }
    Ok(groups)
}

/// The bucket's page size (`getDefaultPageSize()`).
pub(crate) const BUCKET_PAGE_SIZE: usize = 1000;

/// [`bucket_groups()`] of the page the pager's cursor names (the query
/// pages by ID, newest first, `BUCKET_PAGE_SIZE` at a time, before
/// bucketing), with the IDs the pager's next and previous links name. A
/// cursor which isn't one of the listed revisions is left to PHP.
pub(crate) async fn bucket_groups_paged<S: WebState>(
    state: &S,
    viewer: &WebUser,
    bucket: Bucket,
    cursor: Option<crate::search_page::PageCursor>,
) -> Result<(Vec<BucketGroup>, Option<i64>, Option<i64>), PageError> {
    bucket_groups_sized(state, viewer, bucket, cursor, BUCKET_PAGE_SIZE).await
}

/// [`bucket_groups_paged()`] with pages of `size` revisions (a query
/// panel's limit, `setPageSize()`).
pub(crate) async fn bucket_groups_sized<S: WebState>(
    state: &S,
    viewer: &WebUser,
    bucket: Bucket,
    cursor: Option<crate::search_page::PageCursor>,
    size: usize,
) -> Result<(Vec<BucketGroup>, Option<i64>, Option<i64>), PageError> {
    let phids: Vec<Phid> = responsible(state, viewer).await?.into_iter().collect();
    let mut revisions = storage::load_responsible_revisions(state.database(), &phids).await?;
    // The search engine's first builtin order, "newest" (`buildQueryFromSavedQuery()`).
    revisions.sort_by_key(|revision| std::cmp::Reverse(revision.id));
    let revisions = storage::visible_revisions(
        state.database(),
        state.config(),
        &viewer.user.viewer(),
        revisions,
        state.now(),
    )
    .await
    .map_err(|error| PageError::Internal(Box::new(error)))?;
    let sticky_accept = state
        .config()
        .value("differential.sticky-accept")
        .is_none_or(phab_core::php::is_truthy);
    let sliced = crate::search_page::page_list(&revisions, |revision| revision.id, cursor, size)?;
    let next = sliced.next.as_ref().map(|revision| revision.id);
    let previous = sliced.previous.as_ref().map(|revision| revision.id);
    Ok((
        buckets::group(
            sliced.items,
            &phids,
            &viewer.user.phid,
            bucket,
            sticky_accept,
        )
        .into_iter()
        .map(|group| (group.name, group.no_data, group.revisions))
        .collect(),
        next,
        previous,
    ))
}

/// The builtin queries of `DifferentialRevisionSearchEngine` for a
/// logged-in viewer (`getBuiltinQueryNames()`): key, name and the bucket
/// of those grouped by required action.
const BUILTIN_QUERIES: [(&str, &str, Option<Bucket>); 5] = [
    ("active", "Active Revisions", Some(Bucket::RequiredAction)),
    (
        "action-with-needs-changes",
        "Active With Needs Changes",
        Some(Bucket::WithNeedsChanges),
    ),
    (
        "action-not-accepted",
        "Active Not Yet Accepted",
        Some(Bucket::NotAccepted),
    ),
    ("authored", "Authored", None),
    ("all", "All Revisions", None),
];

/// `PhabricatorApplicationSearchEngine` shows this many results a page.
const PAGE_SIZE: usize = 100;

#[derive(Template)]
#[template(path = "revision_query.html")]
pub(crate) struct QueryPage {
    shell: Shell,
    key: &'static str,
    title: &'static str,
    queries: [(&'static str, &'static str, Option<Bucket>); 5],
    groups: Vec<GroupView>,
    /// The revisions of a list without buckets, with the cursor to the
    /// next page.
    list: Option<(Vec<Item>, Option<i64>)>,
}

/// The `after` cursor of a list's query string; other parameters, and
/// any on a bucketed query, are PHP's.
fn cursor(query: Option<&str>, paged: bool) -> Result<Option<i64>, PageError> {
    let mut after = None;
    for (key, value) in form_urlencoded::parse(query.unwrap_or("").as_bytes()) {
        match key.as_ref() {
            "after" if paged && !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) => {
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

/// `GET /differential/query/<key>/`: the builtin queries. Saved queries,
/// and viewers who saved or reordered theirs (whose names may differ), go
/// to PHP.
pub(crate) async fn query<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    style: Style,
    headers: HeaderMap,
    Path(key): Path<String>,
    RawQuery(query): RawQuery,
    uri: Uri,
) -> Result<Response, PageError> {
    if style == Style::Phabricator {
        // The 404 of a query a logged-out visitor doesn't have is the
        // same page as for users.
        return crate::error_pages::shown_to_visitors(
            crate::revision_list::render(
                state.as_ref(),
                &viewer,
                &headers,
                uri.path(),
                Some(&key),
                query.as_deref(),
            )
            .await,
        );
    }
    viewer.require_logged_in()?;
    viewer
        .require_application(&*state, application::DIFFERENTIAL)
        .await?;
    let &(key, title, bucket) = BUILTIN_QUERIES
        .iter()
        .find(|(builtin, ..)| *builtin == key)
        .ok_or(PageError::Fallback("a saved revision query"))?;
    let after = cursor(query.as_deref(), bucket.is_none())?;
    if phab_app_harbormaster::web::has_named_queries(
        state.database(),
        &viewer.user.phid,
        "DifferentialRevisionSearchEngine",
    )
    .await?
    {
        return Err(PageError::Fallback("saved search queries"));
    }
    let (groups, list) = if let Some(bucket) = bucket {
        (active_groups(state.as_ref(), &viewer, bucket).await?, None)
    } else {
        let scope = crate::harbormaster::Scope::new(state.as_ref(), &viewer);
        let request = scope.request();
        let author = (key == "authored").then_some(&viewer.user.phid);
        let (revisions, next) =
            phab_app_differential::search::list_page(&request, author, PAGE_SIZE, after)
                .await
                .map_err(crate::harbormaster::method_error)?;
        // `renderResultList()`: `loadConflictedRevisionPHIDs()` of the page.
        let conflicts = merge_conflict::conflicted_revision_phids(&request, &revisions)
            .await
            .map_err(crate::harbormaster::method_error)?;
        let mut items = items(state.as_ref(), &revisions).await?;
        for (item, revision) in items.iter_mut().zip(&revisions) {
            item.merge_conflict = conflicts.contains(&revision.phid);
        }
        (Vec::new(), Some((items, next)))
    };
    let current = uri.path_and_query().map_or("/", |path| path.as_str());
    Ok(Page(QueryPage {
        shell: Shell::for_user(state.config(), &viewer, title, current),
        key,
        title,
        queries: BUILTIN_QUERIES,
        groups,
        list,
    })
    .into_response())
}

/// `GET /` and `GET /differential/`.
pub(crate) async fn show<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    style: Style,
    headers: HeaderMap,
    Query(params): Query<Params>,
    uri: Uri,
) -> Result<Response, PageError> {
    if style == Style::Phabricator {
        return crate::revision_list::render(
            state.as_ref(),
            &viewer,
            &headers,
            uri.path(),
            None,
            uri.query(),
        )
        .await;
    }
    viewer.require_logged_in()?;
    viewer
        .require_application(
            &*state,
            if uri.path() == "/" {
                application::HOME
            } else {
                application::DIFFERENTIAL
            },
        )
        .await?;
    let bucket = params
        .bucket
        .as_deref()
        .and_then(Bucket::from_key)
        .unwrap_or(Bucket::RequiredAction);
    let groups = active_groups(state.as_ref(), &viewer, bucket).await?;
    let current = uri.path_and_query().map_or("/", |path| path.as_str());
    Ok(Page(QueuePage {
        shell: Shell::for_user(state.config(), &viewer, "Active Revisions", current),
        groups,
        bucket,
        buckets: BUCKETS,
    })
    .into_response())
}
