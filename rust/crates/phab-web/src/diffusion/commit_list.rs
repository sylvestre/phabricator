//! `/diffusion/commit/` and `/diffusion/commit/query/<key>/`
//! (`DiffusionCommitListController`): the builtin queries of
//! `PhabricatorCommitSearchEngine` (Active Audits, grouped by
//! `DiffusionCommitRequiredActionResultBucket`, Authored, Audited and All
//! Commits), listed as `DiffusionCommitGraphView` does with their
//! auditors. Saved queries, viewers with saved or reordered queries,
//! filters and query actions are PHP's.

use std::collections::HashMap;
use std::sync::Arc;

use askama::Template;
use axum::extract::{Path, RawQuery, State};
use axum::http::Uri;
use phab_app_diffusion::commit_search::{self, ListQuery, ListedCommit};
use phab_core::Phid;
use phab_db::{edges, rows};

use super::APPLICATION;
use super::commits::{self, Commit, Identifiers};
use crate::error::PageError;
use crate::harbormaster::{self, Scope, method_error, status};
use crate::response::Page;
use crate::shell::Shell;
use crate::state::WebState;
use crate::viewer::WebUser;

/// The builtin queries of a logged-in viewer (`getBuiltinQueryNames()`).
const BUILTIN_QUERIES: [(&str, &str); 4] = [
    ("active", "Active Audits"),
    ("authored", "Authored"),
    ("audited", "Audited"),
    ("all", "All Commits"),
];

/// `PhabricatorApplicationSearchEngine` shows this many results a page.
const PAGE_SIZE: usize = 100;

/// `PhabricatorSearchResultBucket::getDefaultPageSize()`.
const BUCKET_PAGE_SIZE: usize = 1000;

/// A commit of the list (`PHUIObjectItemView`).
pub(crate) struct Item {
    name: String,
    href: String,
    description_html: String,
    disabled: bool,
    /// The buildable status, and the buildable's link.
    build: (status::Status, Option<String>),
    /// The audit status, its icon and color; `None` without audits.
    audit: Option<(&'static str, &'static str, &'static str)>,
    /// The auditors, `None` when the commit has no audit requests.
    auditors_html: Option<String>,
    author_html: Option<String>,
    revisions_html: Vec<String>,
}

/// A list of commits: its header, and what it says without commits.
pub(crate) struct Group {
    name: Option<&'static str>,
    no_data: &'static str,
    items: Vec<Item>,
}

#[derive(Template)]
#[template(path = "diffusion_commit_list.html")]
pub(crate) struct ListPage {
    shell: Shell,
    key: &'static str,
    title: &'static str,
    queries: [(&'static str, &'static str); 4],
    groups: Vec<Group>,
    next: Option<i64>,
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

/// An audit request (`PhabricatorRepositoryAuditRequest`).
struct Audit {
    auditor: Phid,
    status: String,
}

/// The audit requests of these commits, by commit, in the order MySQL
/// reads them (`needAuditRequests()`).
async fn audits<S: WebState>(
    state: &S,
    commits: &[ListedCommit],
) -> Result<HashMap<Phid, Vec<Audit>>, PageError> {
    if commits.is_empty() {
        return Ok(HashMap::new());
    }
    let database = state.database();
    let sql = format!(
        "SELECT commitPHID, auditorPHID, auditStatus FROM {} WHERE commitPHID IN ({}) \
         ORDER BY id",
        database.table("repository", "repository_auditrequest"),
        phab_db::placeholders(commits.len())
    );
    let found = phab_db::bind_all(
        phab_db::sqlx::query(&sql),
        commits.iter().map(|commit| commit.phid.as_str()),
    )
    .fetch_all(database.pool())
    .await
    .map_err(phab_db::DbError::from)?;
    let mut audits: HashMap<Phid, Vec<Audit>> = HashMap::new();
    for row in &found {
        audits
            .entry(Phid::new(rows::text(row, "commitPHID")?))
            .or_default()
            .push(Audit {
                auditor: Phid::new(rows::text(row, "auditorPHID")?),
                status: rows::text(row, "auditStatus")?,
            });
    }
    Ok(audits)
}

/// The commits with their data and identities (`needCommitData()`,
/// `needIdentities()`), by PHID.
async fn load_commits<S: WebState>(
    state: &S,
    listed: &[ListedCommit],
) -> Result<HashMap<Phid, Commit>, PageError> {
    let mut by_repository: HashMap<i64, Vec<String>> = HashMap::new();
    for commit in listed {
        by_repository
            .entry(commit.repository.id)
            .or_default()
            .push(commit.identifier.clone());
    }
    let mut loaded = HashMap::new();
    for (repository, hashes) in by_repository {
        for commit in
            commits::load(state.database(), repository, Identifiers::Exact(&hashes)).await?
        {
            loaded.insert(commit.phid.clone(), commit);
        }
    }
    Ok(loaded)
}

/// Whether a commit, by its index, belongs to a group.
type Filter<'a> = Box<dyn Fn(usize) -> bool + 'a>;

/// `DiffusionCommitRequiredActionResultBucket::buildResultGroups()` for
/// the viewer: the name, the no-data string and the commits (indexes of
/// `listed`) of each group.
fn bucket_groups(
    listed: &[ListedCommit],
    audits: &HashMap<Phid, Vec<Audit>>,
    viewer: &Phid,
) -> Vec<(&'static str, &'static str, Vec<usize>)> {
    let by_viewer = |index: usize| listed[index].author_phid.as_deref() == Some(viewer.as_str());
    let status = |index: usize| listed[index].audit_status.as_str();
    // `hasAuditorsWithStatus()`.
    let has_auditor = |index: usize, statuses: &[&str]| {
        audits.get(&listed[index].phid).is_some_and(|audits| {
            audits
                .iter()
                .any(|audit| &audit.auditor == viewer && statuses.contains(&audit.status.as_str()))
        })
    };
    let filters: [(&'static str, &'static str, Filter); 5] = [
        (
            "Needs Attention",
            "None of your commits have active concerns.",
            Box::new(|index| by_viewer(index) && status(index) == "concern-raised"),
        ),
        (
            "Needs Verification",
            "No commits are awaiting your verification.",
            Box::new(|index| {
                !by_viewer(index)
                    && status(index) == "needs-verification"
                    && has_auditor(index, &["concerned"])
            }),
        ),
        (
            "Ready to Audit",
            "No commits are waiting for you to audit them.",
            Box::new(|index| {
                !by_viewer(index) && has_auditor(index, &["audit-required", "requested"])
            }),
        ),
        (
            "Waiting on Authors",
            "None of your audits are waiting on authors.",
            Box::new(|index| status(index) == "concern-raised" && !by_viewer(index)),
        ),
        (
            "Waiting on Auditors",
            "None of your commits are waiting on audit.",
            Box::new(|index| {
                matches!(
                    status(index),
                    "needs-audit" | "needs-verification" | "partially-audited"
                )
            }),
        ),
    ];
    let mut left: Vec<usize> = (0..listed.len()).collect();
    let mut groups = Vec::new();
    for (name, no_data, keep) in filters {
        let (taken, rest) = left.iter().partition(|&&index| keep(index));
        left = rest;
        groups.push((name, no_data, taken));
    }
    // Commits of closed audits the query may include.
    if !left.is_empty() {
        groups.push(("Other Commits", "", left));
    }
    groups
}

/// What the items of a page need beyond the commits.
struct Context {
    commits: HashMap<Phid, Commit>,
    audits: HashMap<Phid, Vec<Audit>>,
    revision_edges: Vec<edges::Edge>,
    handles: HashMap<Phid, harbormaster::Handle>,
    builds: Option<HashMap<Phid, (String, i64)>>,
}

impl Context {
    async fn load<S: WebState>(
        state: &S,
        viewer: &WebUser,
        listed: &[ListedCommit],
    ) -> Result<Self, PageError> {
        let commits = load_commits(state, listed).await?;
        let audits = audits(state, listed).await?;
        let commit_phids: Vec<Phid> = listed.iter().map(|commit| commit.phid.clone()).collect();
        let show_revisions =
            harbormaster::can_use(state, viewer, phab_policy::application::DIFFERENTIAL).await?;
        let revision_edges = if show_revisions {
            edges::load_edges(
                state.database(),
                &commit_phids,
                &[edges::COMMIT_HAS_REVISION],
                None,
            )
            .await?
        } else {
            Vec::new()
        };
        let mut phids: Vec<Phid> = revision_edges.iter().map(|edge| edge.dst.clone()).collect();
        for commit in commits.values() {
            phids.extend(commit.user_phids());
        }
        for audits in audits.values() {
            phids.extend(audits.iter().map(|audit| audit.auditor.clone()));
        }
        let scope = Scope::new(state, viewer);
        let handles = harbormaster::load_handles(state, &scope, &phids).await?;
        let found: Vec<&Commit> = commits.values().collect();
        let builds = super::history::buildables(state, viewer, &scope, &found).await?;
        Ok(Self {
            commits,
            audits,
            revision_edges,
            handles,
            builds,
        })
    }

    /// `DiffusionCommitGraphView::newObjectItemViews()`: one item per
    /// hash, as PHP keys them, the later commit of a hash in the place of
    /// the first.
    fn items(&self, listed: &[&ListedCommit]) -> Result<Vec<Item>, PageError> {
        let mut order: Vec<&str> = Vec::new();
        let mut by_hash: HashMap<&str, &ListedCommit> = HashMap::new();
        for commit in listed {
            if by_hash.insert(&commit.identifier, commit).is_none() {
                order.push(&commit.identifier);
            }
        }
        order.iter().map(|hash| self.item(by_hash[hash])).collect()
    }

    fn item(&self, listed: &ListedCommit) -> Result<Item, PageError> {
        let commit = self
            .commits
            .get(&listed.phid)
            .ok_or(PageError::Fallback("a commit which vanished"))?;
        let build = self
            .builds
            .as_ref()
            .and_then(|builds| builds.get(&commit.phid))
            .map_or_else(
                || (status::no_builds(), None),
                |(status, id)| (status::buildable(status), Some(format!("/B{id}"))),
            );
        // `newAuditorList()`.
        let auditors_html = self.audits.get(&commit.phid).map(|audits| {
            audits
                .iter()
                .map(|audit| harbormaster::handle(&self.handles, &audit.auditor).link_html())
                .collect::<Vec<_>>()
                .join(", ")
        });
        let revisions_html = self
            .revision_edges
            .iter()
            .filter(|edge| edge.src == commit.phid)
            .filter_map(|edge| self.handles.get(&edge.dst))
            .filter(|handle| handle.uri.is_some())
            .map(harbormaster::Handle::link_html)
            .collect();
        Ok(Item {
            name: listed.repository.format_commit_name(&listed.identifier),
            href: listed.repository.commit_uri(&listed.identifier),
            description_html: commit.description_html(),
            disabled: commit.has_flags(commits::IMPORTED_UNREACHABLE),
            build,
            audit: (commit.audit_status != "none")
                .then(|| commits::audit_status(&commit.audit_status)),
            auditors_html,
            author_html: commit
                .author()
                .map(|person| commit.person_html(&person, &self.handles)),
            revisions_html,
        })
    }
}

/// `buildCommitsView()` of the profile shows this many commits.
const USER_COMMIT_LIMIT: usize = 100;

#[derive(Template)]
#[template(path = "user_commits.html")]
pub(crate) struct UserCommits {
    shell: Shell,
    user_name: String,
    real_name: String,
    items: Vec<Item>,
}

/// `GET /people/commits/{id}/` (`PhabricatorPeopleProfileCommitsController`):
/// the last commits the user wrote, by import (`DiffusionCommitQuery`'s
/// default order), as `DiffusionCommitGraphView` shows them.
pub(crate) async fn user_commits<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path(id): Path<i64>,
    uri: Uri,
) -> Result<Page<UserCommits>, PageError> {
    let state = state.as_ref();
    viewer
        .require_application(state, phab_policy::application::PEOPLE)
        .await?;
    let user = phab_auth::user::load_user_by_id(state.database(), id)
        .await?
        .ok_or(PageError::NotFound)?;
    // `isClassInstalledForViewer()`, or a 404.
    viewer.require_application(state, APPLICATION).await?;
    let scope = Scope::new(state, &viewer);
    let query = ListQuery::ByAuthor(user.phid.clone());
    let (listed, _) = commit_search::list_page(&scope.request(), &query, USER_COMMIT_LIMIT, None)
        .await
        .map_err(method_error)?;
    let context = Context::load(state, &viewer, &listed).await?;
    let commits: Vec<&ListedCommit> = listed.iter().collect();
    let items = context.items(&commits)?;
    let current = uri.path_and_query().map_or("/", |path| path.as_str());
    Ok(Page(UserCommits {
        shell: Shell::for_user(
            state.config(),
            &viewer,
            &format!("Recent Commits · {}", user.user_name),
            current,
        ),
        user_name: user.user_name,
        real_name: user.real_name,
        items,
    }))
}

async fn query_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    key: &'static str,
    query: Option<&str>,
    uri: &Uri,
) -> Result<Page<ListPage>, PageError> {
    let after = cursor(query)?;
    if phab_app_harbormaster::web::has_named_queries(
        state.database(),
        &viewer.user.phid,
        "PhabricatorCommitSearchEngine",
    )
    .await?
    {
        return Err(PageError::Fallback("saved search queries"));
    }
    let me = viewer.user.phid.clone();
    let (list_query, size) = match key {
        "active" => (ListQuery::Active(me), BUCKET_PAGE_SIZE),
        "authored" => (ListQuery::Authored(me), PAGE_SIZE),
        "audited" => (ListQuery::Audited(me), PAGE_SIZE),
        _ => (ListQuery::All, PAGE_SIZE),
    };
    let scope = Scope::new(state, viewer);
    let (listed, next) = commit_search::list_page(&scope.request(), &list_query, size, after)
        .await
        .map_err(method_error)?;
    let context = Context::load(state, viewer, &listed).await?;
    let groups = if key == "active" {
        bucket_groups(&listed, &context.audits, &viewer.user.phid)
            .into_iter()
            .map(|(name, no_data, indexes)| {
                let commits: Vec<&ListedCommit> =
                    indexes.iter().map(|&index| &listed[index]).collect();
                Ok(Group {
                    name: Some(name),
                    no_data,
                    items: context.items(&commits)?,
                })
            })
            .collect::<Result<_, PageError>>()?
    } else {
        let commits: Vec<&ListedCommit> = listed.iter().collect();
        vec![Group {
            name: None,
            no_data: "No commits found.",
            items: context.items(&commits)?,
        }]
    };
    let title = BUILTIN_QUERIES
        .iter()
        .find(|(builtin, _)| *builtin == key)
        .map_or("All Commits", |(_, name)| name);
    let current = uri.path_and_query().map_or("/", |path| path.as_str());
    Ok(Page(ListPage {
        shell: Shell::for_user(state.config(), viewer, title, current),
        key,
        title,
        queries: BUILTIN_QUERIES,
        groups,
        next,
    }))
}

/// `GET /diffusion/commit/`: the viewer's default query, "Active Audits".
pub(crate) async fn list<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    RawQuery(query): RawQuery,
    uri: Uri,
) -> Result<Page<ListPage>, PageError> {
    viewer.require_application(&*state, APPLICATION).await?;
    query_page(state.as_ref(), &viewer, "active", query.as_deref(), &uri).await
}

/// `GET /diffusion/commit/query/{key}/`: a builtin query.
pub(crate) async fn query<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path(key): Path<String>,
    RawQuery(query): RawQuery,
    uri: Uri,
) -> Result<Page<ListPage>, PageError> {
    viewer.require_application(&*state, APPLICATION).await?;
    let &(key, _) = BUILTIN_QUERIES
        .iter()
        .find(|(builtin, _)| *builtin == key)
        .ok_or(PageError::Fallback("a saved search query"))?;
    query_page(state.as_ref(), &viewer, key, query.as_deref(), &uri).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_cursor_is_ported() {
        assert_eq!(cursor(Some("after=5")).unwrap(), Some(5));
        assert!(cursor(Some("statuses[]=audited")).is_err());
    }
}
