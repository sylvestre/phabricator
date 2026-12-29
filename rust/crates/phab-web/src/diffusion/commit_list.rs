//! `/diffusion/commit/` and `/diffusion/commit/query/<key>/`
//! (`DiffusionCommitListController`): the builtin queries of
//! `PhabricatorCommitSearchEngine` (Active Audits, grouped by
//! `DiffusionCommitRequiredActionResultBucket`, Authored, Audited and All
//! Commits), listed as `DiffusionCommitGraphView` does with their
//! auditors. Saved queries, viewers with saved or reordered queries,
//! filters and query actions are PHP's.
//!
//! In the Phabricator style ([`phabricator()`]), the builtin queries'
//! pages are `PhabricatorApplicationSearchController`'s
//! ([`crate::search_page`]): the items with their fuel menus, auditors,
//! authors (users, identities, raw names with their address as a
//! tooltip) and revisions. More than a page of commits, auditors who
//! aren't users and users PHP marks as away are PHP's.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::Arc;

use askama::Template;
use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, Uri};
use axum::response::{IntoResponse, Response};
use phab_app_diffusion::commit_search::{self, ListQuery, ListedCommit};
use phab_core::{Phid, PhidType};
use phab_db::{edges, rows};
use serde_json::json;

use super::APPLICATION;
use super::commits::{self, Commit, Identifiers, Person};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::harbormaster::{self, Scope, method_error, status};
use crate::phui::Resources;
use crate::phui::form::{CheckboxLabel, Control, Token};
use crate::phui::fuel::{HandleItem, MapItem, MapValue, MenuItem};
use crate::phui::views::{Icon, ObjectItem, ObjectList};
use crate::response::Page;
use crate::search_page::{self, Engine, Frame};
use crate::shell::Shell;
use crate::state::WebState;
use crate::style::Style;
use crate::viewer::WebUser;

/// `PhabricatorRepositoryIdentityPHIDType`.
const IDENTITY: PhidType = PhidType::new(*b"RIDT");

/// The builtin queries of a logged-in viewer (`getBuiltinQueryNames()`).
const BUILTIN_QUERIES: &[(&str, &str)] = crate::search_engines::COMMITS;

/// `PhabricatorApplicationSearchEngine` shows this many results a page.
const PAGE_SIZE: usize = 100;

/// `PhabricatorSearchResultBucket::getDefaultPageSize()`.
const BUCKET_PAGE_SIZE: usize = 1000;

/// `newOverflowingView()`'s message.
pub(crate) const OVERFLOWING: &str = "The query matched more than one page of results. Results are \
                           paginated before bucketing, so later pages may contain additional \
                           results in any bucket.";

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
    queries: &'static [(&'static str, &'static str)],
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
    // `needAuditRequests()`'s query, without an order: MySQL reads the
    // rows by the unique key, by commit then auditor.
    let sql = format!(
        "SELECT * FROM {} WHERE commitPHID IN ({})",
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
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path(id): Path<i64>,
    (uri, style, headers): (Uri, Style, HeaderMap),
) -> Result<Response, PageError> {
    let state = state.as_ref();
    if style == Style::Phabricator {
        return crate::people_profile::commits(state, &viewer, &headers, id, uri.query()).await;
    }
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
    })
    .into_response())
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
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    (style, headers): (Style, HeaderMap),
    RawQuery(query): RawQuery,
    uri: Uri,
) -> Result<Response, PageError> {
    // A logged-out visitor sees the lists in the Phabricator style.
    if style != Style::Phabricator {
        viewer.require_logged_in()?;
    }
    if style == Style::Phabricator {
        return phabricator(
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
    query_page(state.as_ref(), &viewer, "active", query.as_deref(), &uri)
        .await
        .map(IntoResponse::into_response)
}

/// `GET /diffusion/commit/query/{key}/`: a builtin query.
pub(crate) async fn query<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    (style, headers): (Style, HeaderMap),
    Path(key): Path<String>,
    RawQuery(query): RawQuery,
    uri: Uri,
) -> Result<Response, PageError> {
    // A logged-out visitor sees the lists in the Phabricator style.
    if style != Style::Phabricator {
        viewer.require_logged_in()?;
    }
    if style == Style::Phabricator {
        // The 404 of a query a logged-out visitor doesn't have is the
        // same page as for users.
        return crate::error_pages::shown_to_visitors(
            phabricator(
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
    viewer.require_application(&*state, APPLICATION).await?;
    let &(key, _) = BUILTIN_QUERIES
        .iter()
        .find(|(builtin, _)| *builtin == key)
        .ok_or(PageError::Fallback("a saved search query"))?;
    query_page(state.as_ref(), &viewer, key, query.as_deref(), &uri)
        .await
        .map(IntoResponse::into_response)
}

/// `PhabricatorCommitSearchEngine`, under Diffusion's crumbs.
const ENGINE: Engine = Engine {
    class: "PhabricatorCommitSearchEngine",
    base: "/diffusion/commit/",
    application_uri: "/diffusion/",
    parent_crumbs: &[("Commits", "/diffusion/commit/")],
    application: &super::search::DIFFUSION,
    builtins: BUILTIN_QUERIES,
    can_export: false,
    can_use_in_panel: true,
    menu_crumb_actions: false,
    application_crumb: None,
    more_navigation: &[],
};

/// `DiffusionCommitAuditStatus`: the options of the "Audit Status"
/// field, and whether each is open.
const AUDIT_STATUSES: [(&str, &str, bool); 6] = [
    ("none", "No Audits", false),
    ("needs-audit", "Audit Required", true),
    ("concern-raised", "Concern Raised", true),
    ("partially-audited", "Partially Audited", true),
    ("audited", "Audited", false),
    ("needs-verification", "Needs Verification", true),
];

/// `PhabricatorRepositoryIdentityPHIDType`'s handles show this image.
const IDENTITY_AVATAR: &str = "rsrc/image/avatar.png";

/// `buildSearchForm()` of the builtin query `key`, for the viewer.
#[expect(clippy::too_many_lines, reason = "the engine's fields, in order")]
fn controls(viewer: &WebUser, key: &str) -> Vec<Control> {
    let text = |label: &str, name: &str| Control::Text {
        label: label.to_owned(),
        name: name.to_owned(),
        value: Some(String::new()),
        placeholder: None,
    };
    let viewer_token = || {
        let user = &viewer.user;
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
    };
    let tokenizer = |label: &str, name: &str, datasource: &str, placeholder: &str, mine: bool| {
        Control::Tokenizer {
            label: label.to_owned(),
            name: name.to_owned(),
            datasource: datasource.to_owned(),
            placeholder: placeholder.to_owned(),
            tokens: if mine { viewer_token() } else { Vec::new() },
        }
    };
    let options = |pairs: &[(&str, &str)]| -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(key, name)| ((*key).to_owned(), (*name).to_owned()))
            .collect()
    };
    let active = key == "active";
    let three_state = |label: &str, name: &str, value: &str, names: [&str; 3]| Control::Select {
        label: label.to_owned(),
        name: name.to_owned(),
        value: Some(value.to_owned()),
        options: options(&[("", names[0]), ("true", names[1]), ("false", names[2])]),
    };
    vec![
        text("Query", "query"),
        tokenizer(
            "Responsible Users",
            "responsiblePHIDs",
            "DifferentialResponsibleDatasource",
            "Type a user or project name, or function...",
            active,
        ),
        tokenizer(
            "Authors",
            "authorPHIDs",
            "PhabricatorPeopleUserFunctionDatasource",
            "Type a username or function...",
            key == "authored",
        ),
        tokenizer(
            "Auditors",
            "auditorPHIDs",
            "DiffusionAuditorFunctionDatasource",
            "Type a user, project, package name or function...",
            key == "audited",
        ),
        Control::Checkboxes {
            label: "Audit Status".to_owned(),
            name: "statuses[]".to_owned(),
            boxes: AUDIT_STATUSES
                .iter()
                .map(|(status, name, open)| {
                    (
                        (*status).to_owned(),
                        CheckboxLabel::Text((*name).to_owned()),
                        active && *open,
                    )
                })
                .collect(),
        },
        tokenizer(
            "Repositories",
            "repositoryPHIDs",
            "DiffusionRepositoryFunctionDatasource",
            "Type a repository name or function...",
            false,
        ),
        three_state(
            "Unreachable",
            "unreachable",
            if active { "false" } else { "" },
            [
                "(Show All)",
                "Show Only Unreachable Commits",
                "Hide Unreachable Commits",
            ],
        ),
        three_state(
            "Permanent",
            "permanent",
            "",
            [
                "(Show All)",
                "Show Only Permanent Commits",
                "Hide Permanent Commits",
            ],
        ),
        text("Ancestors Of", "ancestorsOf"),
        text("Identifiers", "identifiers"),
        tokenizer(
            "Subscribers",
            "subscriberPHIDs",
            "PhabricatorMetaMTAMailableFunctionDatasource",
            "Type a username, project, mailing list, package, or function...",
            false,
        ),
        tokenizer(
            "Tags",
            "projectPHIDs",
            "PhabricatorProjectLogicalDatasource",
            "Type a project name or function...",
            false,
        ),
        Control::Select {
            label: "Order By".to_owned(),
            name: "order".to_owned(),
            value: None,
            options: options(&[
                ("newest", "Commit Date (Newest First)"),
                ("oldest", "Commit Date (Oldest First)"),
                ("relevance", "Relevance"),
                ("importnew", "Import Date (Newest First)"),
                ("importold", "Import Date (Oldest First)"),
            ]),
        },
        Control::Select {
            label: "Bucket".to_owned(),
            name: "bucket".to_owned(),
            value: active.then(|| "action".to_owned()),
            options: options(&[
                ("none", "No Bucketing"),
                ("action", "Bucket by Required Action"),
            ]),
        },
        Control::Submit {
            value: "Search".to_owned(),
        },
    ]
}

/// The handles of the authors, auditors and revisions of the commits, as
/// `FuelHandleListView` shows them.
struct FuelHandles {
    items: HashMap<Phid, HandleItem>,
}

impl FuelHandles {
    async fn load<S: WebState>(
        state: &S,
        viewer: &WebUser,
        context: &Context,
        listed: &[ListedCommit],
    ) -> Result<Self, PageError> {
        let database = state.database();
        let mut users = Vec::new();
        let mut identities = Vec::new();
        for commit in context.commits.values() {
            if let Some(author) = commit.author_display_phid() {
                match author.phid_type() {
                    PhidType::USER => users.push(author),
                    phid_type if phid_type == IDENTITY => identities.push(author),
                    _ => return Err(PageError::Fallback("commit authors of other objects")),
                }
            }
        }
        for audits in context.audits.values() {
            for audit in audits {
                if audit.auditor.phid_type() != PhidType::USER {
                    return Err(PageError::Fallback("auditors who aren't users"));
                }
                users.push(audit.auditor.clone());
            }
        }
        users.sort();
        users.dedup();
        let mut items = HashMap::new();
        if phab_auth::user::any_away(database, &users, state.now()).await? != Some(false) {
            return Err(PageError::Fallback("users PHP marks as away"));
        }
        let refs = crate::object_curtain::load_user_refs(state, viewer, &users).await?;
        for user_ref in refs {
            // A disabled user's link has its availability, not a status.
            let handle = user_ref.handle.clone();
            items.insert(
                handle.phid.clone(),
                HandleItem {
                    icon: Some(Icon::image(user_ref.image.clone(), None)),
                    link: handle_html(&handle),
                },
            );
        }
        identities.sort();
        identities.dedup();
        items.extend(identity_items(state, &identities).await?);
        // The revisions the viewer sees (`loadRevisionMapForCommits()`):
        // their handle's icon, which the list colors.
        let listed_phids: Vec<&Phid> = listed.iter().map(|commit| &commit.phid).collect();
        for edge in &context.revision_edges {
            if !listed_phids.contains(&&edge.src) {
                continue;
            }
            let Some(handle) = context
                .handles
                .get(&edge.dst)
                .filter(|handle| handle.uri.is_some())
            else {
                continue;
            };
            let handle = crate::hovercard::Handle {
                phid: edge.dst.clone(),
                name: handle.full_name.clone(),
                uri: handle.uri.clone().unwrap_or_default(),
                closed: handle.closed,
                is_user: false,
                availability: crate::hovercard::Availability::Full,
            };
            items.insert(
                edge.dst.clone(),
                HandleItem {
                    icon: Some(Icon::new("fa-cog bluegrey")),
                    link: handle_html(&handle),
                },
            );
        }
        Ok(Self { items })
    }

    fn get(&self, phid: &Phid) -> Result<HandleItem, PageError> {
        self.items
            .get(phid)
            .cloned()
            .ok_or(PageError::Fallback("handles Rust can't render"))
    }
}

/// The handle items of identities (`PhabricatorRepositoryIdentityPHIDType`):
/// the identity's avatar and its raw name, linking to it.
pub(super) async fn identity_items<S: WebState>(
    state: &S,
    identities: &[Phid],
) -> Result<HashMap<Phid, HandleItem>, PageError> {
    let mut items = HashMap::new();
    if identities.is_empty() {
        return Ok(items);
    }
    let database = state.database();
    let map =
        crate::celerity::load().ok_or(PageError::Fallback("a Celerity map Rust can't read"))?;
    let avatar = map
        .uri_for_name(IDENTITY_AVATAR)
        .ok_or(PageError::Fallback(
            "resources missing from the Celerity map",
        ))?;
    let avatar = state
        .config()
        .cdn_uri(&avatar)
        .map_err(|error| PageError::Internal(Box::new(error)))?;
    let sql = format!(
        "SELECT id, phid, identityNameRaw FROM {} WHERE phid IN ({})",
        database.table("repository", "repository_identity"),
        phab_db::placeholders(identities.len())
    );
    let found = phab_db::bind_all(
        phab_db::sqlx::query(&sql),
        identities.iter().map(Phid::as_str),
    )
    .fetch_all(database.pool())
    .await
    .map_err(phab_db::DbError::from)?;
    for row in &found {
        let phid = Phid::new(rows::text(row, "phid")?);
        let handle = crate::hovercard::Handle {
            phid: phid.clone(),
            name: rows::text(row, "identityNameRaw")?,
            uri: format!("/diffusion/identity/view/{}/", rows::int(row, "id")?),
            closed: false,
            is_user: false,
            availability: crate::hovercard::Availability::Full,
        };
        items.insert(
            phid,
            HandleItem {
                icon: Some(Icon::image(avatar.clone(), None)),
                link: handle_html(&handle),
            },
        );
    }
    Ok(items)
}

/// The revisions of the commits `commit_phids` the viewer sees
/// (`DiffusionCommitRevisionQuery::loadRevisionMapForCommits()`), by
/// commit in the order of their edges, as `FuelHandleListView` shows them
/// (the revision's icon, which the list colors); none when the viewer
/// can't use Differential (`shouldShowRevisions()`).
pub(super) async fn revision_items<S: WebState>(
    state: &S,
    viewer: &WebUser,
    commit_phids: &[Phid],
) -> Result<HashMap<Phid, Vec<HandleItem>>, PageError> {
    let mut by_commit: HashMap<Phid, Vec<HandleItem>> = HashMap::new();
    if commit_phids.is_empty()
        || !harbormaster::can_use(state, viewer, phab_policy::application::DIFFERENTIAL).await?
    {
        return Ok(by_commit);
    }
    let edges = edges::load_edges(
        state.database(),
        commit_phids,
        &[edges::COMMIT_HAS_REVISION],
        None,
    )
    .await?;
    if edges.is_empty() {
        return Ok(by_commit);
    }
    let revisions: Vec<Phid> = edges.iter().map(|edge| edge.dst.clone()).collect();
    let handles = harbormaster::load_handles(state, &Scope::new(state, viewer), &revisions).await?;
    for edge in &edges {
        let Some(handle) = handles.get(&edge.dst).filter(|handle| handle.uri.is_some()) else {
            continue;
        };
        let handle = crate::hovercard::Handle {
            phid: edge.dst.clone(),
            name: handle.full_name.clone(),
            uri: handle.uri.clone().unwrap_or_default(),
            closed: handle.closed,
            is_user: false,
            availability: crate::hovercard::Availability::Full,
        };
        by_commit
            .entry(edge.src.clone())
            .or_default()
            .push(HandleItem {
                icon: Some(Icon::new("fa-cog bluegrey")),
                link: handle_html(&handle),
            });
    }
    Ok(by_commit)
}

/// `renderLink()` of a handle, which renders no metadata.
fn handle_html(handle: &crate::hovercard::Handle) -> String {
    let mut resources = Resources::new(0);
    crate::hovercard::handle_link(&mut resources, handle, false)
}

/// `DiffusionView::renderName()`: the display name of an email address
/// with the address as its tooltip, rendered now, or the name as it is.
pub(crate) fn render_name(resources: &mut Resources, name: &str) -> String {
    let trimmed = name.trim();
    if let Some(open) = trimmed.rfind('<').filter(|_| trimmed.ends_with('>')) {
        let display = trimmed[..open].trim_matches(['\'', '"', ' ']);
        let address = &trimmed[open + 1..trimmed.len() - 1];
        if !display.is_empty() && address.contains('@') {
            resources.init_behavior("phabricator-tooltips");
            resources.require("aphront-tooltip-css");
            return crate::phui::javelin_tag(
                resources,
                "span",
                crate::phui::Attrs::new().with("sigil", "has-tooltip").with(
                    "meta",
                    json!({ "tip": address, "align": "S", "size": "auto" }),
                ),
                Some(&escape(display)),
            );
        }
    }
    escape(name)
}

/// The commits of a user's profile
/// (`PhabricatorPeopleProfileCommitsController::buildCommitsView()`): a
/// `DiffusionCommitGraphView` of their newest commits, without a
/// repository nor auditors, loaded.
pub(crate) struct UserCommitGraph {
    listed: Vec<ListedCommit>,
    context: Context,
    handles: FuelHandles,
}

impl UserCommitGraph {
    /// The newest commits `author` wrote, as the viewer sees them.
    pub(crate) async fn load<S: WebState>(
        state: &S,
        viewer: &WebUser,
        author: &Phid,
    ) -> Result<Self, PageError> {
        let scope = Scope::new(state, viewer);
        let query = ListQuery::ByAuthor(author.clone());
        let (listed, _) =
            commit_search::list_page(&scope.request(), &query, USER_COMMIT_LIMIT, None)
                .await
                .map_err(method_error)?;
        let context = Context::load(state, viewer, &listed).await?;
        let handles = FuelHandles::load(state, viewer, &context, &listed).await?;
        Ok(Self {
            listed,
            context,
            handles,
        })
    }

    /// `DiffusionCommitGraphView::render()` without parents: a row per
    /// commit, its item in a flush list, with the date's header on the
    /// first commit of each day (`newObjectItemRows()`).
    pub(crate) fn render(
        &self,
        resources: &mut Resources,
        chrome: &crate::phui::page::Chrome,
    ) -> Result<String, PageError> {
        resources.require("diffusion-css");
        let commits: Vec<&ListedCommit> = self.listed.iter().collect();
        let items = phui_items(resources, &self.context, &self.handles, &commits, false)?;
        let mut epochs = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for listed in &self.listed {
            if seen.insert(listed.identifier.as_str()) {
                let commit = self
                    .context
                    .commits
                    .get(&listed.phid)
                    .ok_or(PageError::Fallback("a commit which vanished"))?;
                epochs.push(commit.epoch);
            }
        }
        let mut last_date = None;
        let mut rows = String::new();
        for (epoch, item) in epochs.into_iter().zip(items) {
            let date = chrome.date(epoch);
            let header = (last_date.as_ref() != Some(&date)).then(|| date.clone());
            last_date = Some(date);
            let list = ObjectList {
                items: vec![item],
                flush: true,
                header,
                ..ObjectList::default()
            }
            .render(resources);
            let _ = write!(
                rows,
                "<tr><td class=\"diffusion-commit-graph-content-cell\">{list}</td></tr>"
            );
        }
        Ok(format!(
            "<table class=\"diffusion-commit-graph-table\">{rows}</table>"
        ))
    }
}

/// `DiffusionCommitGraphView::newObjectItemViews()` of a list's commits,
/// without a repository: the items, whose raw author names render now,
/// with their auditors (`setShowAuditors()`) or not.
#[expect(
    clippy::too_many_lines,
    reason = "the item's actions, then its maps, as PHP builds them"
)]
fn phui_items(
    resources: &mut Resources,
    context: &Context,
    handles: &FuelHandles,
    listed: &[&ListedCommit],
    show_auditors: bool,
) -> Result<Vec<ObjectItem>, PageError> {
    let mut order: Vec<&str> = Vec::new();
    let mut by_hash: HashMap<&str, &ListedCommit> = HashMap::new();
    for commit in listed {
        if by_hash.insert(&commit.identifier, commit).is_none() {
            order.push(&commit.identifier);
        }
    }
    let mut items = Vec::new();
    for hash in order {
        let listed = by_hash[hash];
        let commit = context
            .commits
            .get(&listed.phid)
            .ok_or(PageError::Fallback("a commit which vanished"))?;
        let (status, uri) = context
            .builds
            .as_ref()
            .and_then(|builds| builds.get(&commit.phid))
            .map_or_else(
                || (status::no_builds(), None),
                |(status, id)| (status::buildable(status), Some(format!("/B{id}"))),
            );
        let mut menu = Vec::new();
        if context.builds.is_some() {
            menu.push(MenuItem {
                name: status.name,
                disabled: uri.is_none(),
                uri,
                icon: Some(Icon::new(format!("{} {}", status.icon, status.color))),
                background: None,
            });
        }
        let (name, icon, color) = commits::audit_status(&commit.audit_status);
        let none = commit.audit_status == "none";
        let color = if none { "grey" } else { color };
        menu.push(MenuItem {
            name: name.to_owned(),
            uri: (!none).then(|| listed.repository.commit_uri(&listed.identifier)),
            icon: Some(Icon::new(format!("{icon} {color}"))),
            disabled: none,
            background: Some(color),
        });
        // `newAuditorList()`.
        let auditors = match context.audits.get(&commit.phid) {
            Some(audits) if !audits.is_empty() => MapValue::Handles(
                audits
                    .iter()
                    .map(|audit| handles.get(&audit.auditor))
                    .collect::<Result<_, _>>()?,
            ),
            _ => MapValue::Html("<em>None</em>".to_owned()),
        };
        let mut properties = Vec::new();
        let author = match commit.author_display_phid() {
            Some(phid) => Some(MapValue::Handles(vec![handles.get(&phid)?])),
            None => commit
                .author()
                .and_then(|person| match person {
                    Person::Raw(name) => Some(name),
                    Person::Phid(_) => None,
                })
                .filter(|name| !name.is_empty())
                .map(|name| MapValue::Html(render_name(resources, &name))),
        };
        if let Some(author) = author {
            properties.push(MapItem {
                name: "Author".to_owned(),
                value: author,
            });
        }
        let revisions: Vec<HandleItem> = context
            .revision_edges
            .iter()
            .filter(|edge| edge.src == commit.phid)
            .filter_map(|edge| handles.items.get(&edge.dst).cloned())
            .collect();
        if !revisions.is_empty() {
            properties.push(MapItem {
                name: "Revisions".to_owned(),
                value: MapValue::Handles(revisions),
            });
        }
        // `getCommitDescription()`: the summary, once imported.
        let imported = commit.has_flags(commits::IMPORTED_PARTIAL);
        items.push(ObjectItem {
            object_name: Some(listed.repository.format_commit_name(&listed.identifier)),
            header: commit.summary.clone(),
            header_html: (!imported).then(|| commit.description_html()),
            href: Some(listed.repository.commit_uri(&listed.identifier)),
            disabled: commit.has_flags(commits::IMPORTED_UNREACHABLE),
            map_views: if show_auditors {
                vec![
                    vec![MapItem {
                        name: "Auditors".to_owned(),
                        value: auditors,
                    }],
                    properties,
                ]
            } else {
                vec![properties]
            },
            menu,
            ..ObjectItem::default()
        });
    }
    Ok(items)
}

/// `/diffusion/commit/` (`key` is `None`) or `/diffusion/commit/query/<key>/`
/// in the Phabricator style: the builtin query's commits, in the groups
/// of the required action bucket for "Active Audits".
pub(crate) async fn phabricator<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    path: &str,
    key: Option<&str>,
    query: Option<&str>,
) -> Result<Response, PageError> {
    // A logged-out visitor: the builtin query PHP gives them ("All
    // Commits") and its pages; saved queries and queries built from the
    // parameters are PHP's; so is the advanced search, but without a query
    // to edit: PHP saves its empty query for them as for users.
    let plain_advanced = key == Some("advanced") && query.is_none_or(str::is_empty);
    // The "Saved Queries" page is theirs too ([`search_page::manage()`]).
    if viewer.is_anonymous()
        && !plain_advanced
        && key != Some("edit")
        && ((key.is_none() && search_page::has_query_data(query))
            || key.is_some_and(|key| ENGINE.builtin(Some(key)).is_none()))
    {
        return Err(PageError::Fallback("logged out"));
    }
    // `/diffusion/commit/query/edit/` (`processEditRequest()`): the
    // "Saved Queries" page.
    if key == Some("edit") {
        search_page::check_manage_request(query)?;
        return search_page::manage(state, viewer, headers, &ENGINE, Vec::new()).await;
    }
    if key == Some("advanced") {
        return render_advanced(state, viewer, headers, path, query).await;
    }
    if key.is_none() && search_page::has_query_data(query) {
        // PHP builds and saves a query from the parameters, then shows
        // it; what Rust leaves to PHP is checked before writing.
        ENGINE.check_saved(state, viewer, None).await?;
        search_page::request_cursor(path, query)?;
        let saved = save_from_get(state, viewer, query).await?;
        return render_saved(state, viewer, headers, (path, &saved, true), query).await;
    }
    if let Some(saved) = key
        .filter(|key| !matches!(*key, "advanced" | "edit") && ENGINE.builtin(Some(key)).is_none())
    {
        return render_saved(state, viewer, headers, (path, saved, false), query).await;
    }
    // The default query is one the viewer saved (pinned, or first).
    if let Some(saved) = ENGINE.saved_default(state, viewer, key).await? {
        search_page::require_objects(state, ("repository", "repository_commit")).await?;
        return render_saved(state, viewer, headers, (path, &saved, false), query).await;
    }
    // `?after=` and `?before=`: the pager's pages.
    let (cursor, base) = search_page::PageCursor::parse_on(path, key, query)?;
    let (key, title) = ENGINE.check(state, viewer, key, None).await?;
    let me = viewer.user.phid.clone();
    let (list_query, size) = match key {
        "active" => (ListQuery::Active(me), BUCKET_PAGE_SIZE),
        "authored" => (ListQuery::Authored(me), PAGE_SIZE),
        "audited" => (ListQuery::Audited(me), PAGE_SIZE),
        _ => (ListQuery::All, PAGE_SIZE),
    };
    render_commits(
        state,
        viewer,
        headers,
        (path, &base, cursor),
        (&list_query, size, key == "active"),
        (key, title, controls(viewer, key)),
        search_page::Saved::default(),
    )
    .await
}

/// The results of a query panel of the builtin query `key`
/// (`renderResultList()` in the panel context): the lists of the groups
/// which have commits (all the page's commits in one list when none has),
/// built now, from the first page of `limit` commits (the query's page
/// size otherwise), and whether there are more.
pub(crate) async fn panel_results<S: WebState>(
    state: &S,
    viewer: &WebUser,
    resources: &mut Resources,
    key: &str,
    limit: Option<usize>,
) -> Result<(Vec<ObjectList>, bool), PageError> {
    // A logged-out visitor's panels: the builtin query they have ("All
    // Commits") and saved queries (without `viewer()`, `saved_filters()`).
    if viewer.is_anonymous() && key != "all" && ENGINE.builtin(Some(key)).is_some() {
        return Err(PageError::Fallback("logged out"));
    }
    let me = viewer.user.phid.clone();
    let (list_query, size) = match key {
        "active" => (ListQuery::Active(me), BUCKET_PAGE_SIZE),
        "authored" => (ListQuery::Authored(me), PAGE_SIZE),
        "audited" => (ListQuery::Audited(me), PAGE_SIZE),
        "all" => (ListQuery::All, PAGE_SIZE),
        // `PhabricatorSavedQueryQuery`: a query PHP doesn't find is the
        // panel's exception.
        _ => {
            let saved =
                match crate::search_form::SavedQuery::load_any(state, ENGINE.class, key).await {
                    Err(PageError::NotFound) => {
                        return Err(PageError::Fallback("query panels of unknown queries"));
                    }
                    other => other?,
                };
            (ListQuery::Saved(saved_filters(&saved, viewer)?), PAGE_SIZE)
        }
    };
    let scope = Scope::new(state, viewer);
    let sliced = commit_search::list_paged(
        &scope.request(),
        &list_query,
        &search_page::PageCursor::paging(None, limit.unwrap_or(size)),
    )
    .await
    .map_err(method_error)?;
    let has_more = sliced.next.is_some();
    let listed = sliced.items;
    let context = Context::load(state, viewer, &listed).await?;
    let handles = FuelHandles::load(state, viewer, &context, &listed).await?;
    resources.require("diffusion-css");
    let mut lists = Vec::new();
    if key == "active" {
        for (name, no_data, indexes) in bucket_groups(&listed, &context.audits, &viewer.user.phid) {
            // Panels show no empty group.
            if indexes.is_empty() {
                continue;
            }
            let commits: Vec<&ListedCommit> = indexes.iter().map(|&index| &listed[index]).collect();
            lists.push(ObjectList {
                items: phui_items(resources, &context, &handles, &commits, true)?,
                header: Some(name.to_owned()),
                no_data: Some(no_data.to_owned()),
                ..ObjectList::default()
            });
        }
    }
    if lists.is_empty() {
        let commits: Vec<&ListedCommit> = listed.iter().collect();
        lists.push(ObjectList {
            items: phui_items(resources, &context, &handles, &commits, true)?,
            no_data: Some("No commits found.".to_owned()),
            ..ObjectList::default()
        });
    }
    Ok((lists, has_more))
}

/// The page of a query's commits (`list_query`, `size` a page, in the
/// groups of the required action bucket when `bucketed`), paged from
/// `cursor` (`base` is the URI the pager's links alter), with the form's
/// `controls`; `saved` says what differs on a saved query's page.
async fn render_commits<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    (path, base, cursor): (&str, &str, Option<search_page::PageCursor>),
    (list_query, size, bucketed): (&ListQuery, usize, bool),
    (key, title, controls): (&'static str, &'static str, Vec<Control>),
    mut saved: search_page::Saved,
) -> Result<Response, PageError> {
    let scope = Scope::new(state, viewer);
    let errors = search_page::invalid_cursor(
        state,
        cursor,
        ("repository", "repository_commit"),
        "DiffusionCommitQuery",
    )
    .await?;
    let sliced = if errors.is_empty() {
        commit_search::list_paged(
            &scope.request(),
            list_query,
            &search_page::PageCursor::paging(cursor, size),
        )
        .await
        .map_err(method_error)?
    } else {
        phab_conduit::pager::Paged {
            items: Vec::new(),
            next: None,
            previous: None,
        }
    };
    let pager = search_page::Pager::from_paged(base, cursor, &sliced, |commit| commit.id);
    if pager.is_some() && base.is_empty() {
        return Err(PageError::Fallback("pager links Rust can't write"));
    }
    // A bucketed query pages before bucketing (the bucket's page size):
    // with paging controls, PHP warns that the buckets overflow.
    let overflowing = bucketed && pager.is_some();
    let listed = sliced.items;
    let context = Context::load(state, viewer, &listed).await?;
    let handles = FuelHandles::load(state, viewer, &context, &listed).await?;
    let frame = Frame::load(state, viewer, headers).await?;

    // `renderResultList()`: the lists of the groups, built now.
    let mut resources = Resources::new(0);
    // `newObjectItemViews()` requires its CSS first (the results PHP
    // renders only when the query ran).
    if errors.is_empty() {
        resources.require("diffusion-css");
    }
    let mut lists = Vec::new();
    if bucketed {
        for (name, no_data, indexes) in bucket_groups(&listed, &context.audits, &viewer.user.phid) {
            let commits: Vec<&ListedCommit> = indexes.iter().map(|&index| &listed[index]).collect();
            lists.push(ObjectList {
                items: phui_items(&mut resources, &context, &handles, &commits, true)?,
                header: Some(name.to_owned()),
                no_data: Some(no_data.to_owned()),
                ..ObjectList::default()
            });
        }
    } else {
        let commits: Vec<&ListedCommit> = listed.iter().collect();
        lists.push(ObjectList {
            items: phui_items(&mut resources, &context, &handles, &commits, true)?,
            no_data: Some("No commits found.".to_owned()),
            ..ObjectList::default()
        });
    }
    let query = search_page::Query {
        key,
        title,
        controls,
        crumb_actions: Vec::new(),
        result_actions: Vec::new(),
        table: false,
        new_user: false,
        application_menu: None,
        pager,
        results: Box::new(move |resources: &mut Resources| {
            let mut html = String::new();
            if overflowing {
                html.push_str(&crate::phui::layout::info_list_flush(
                    resources,
                    "warning",
                    Some("Buckets Overflowing"),
                    &[OVERFLOWING.to_owned()],
                ));
            }
            for list in lists {
                html.push_str(&list.render(resources));
            }
            html
        }),
    };
    saved.query_errors = errors;
    search_page::render_saved(
        state, viewer, headers, path, &ENGINE, &frame, resources, query, saved,
    )
}

/// The keys and aliases of the fields which read lists with
/// `getListFromRequest()`.
const REQUEST_LISTS: &[&str] = &[
    "responsiblePHIDs",
    "responsible",
    "responsibles",
    "responsiblePHID",
    "authorPHIDs",
    "author",
    "authors",
    "authorPHID",
    "auditorPHIDs",
    "auditor",
    "auditors",
    "auditorPHID",
    "statuses",
    "status",
    "repositoryPHIDs",
    "repository",
    "repositories",
    "repositoryPHID",
    "subscriberPHIDs",
    "subscriber",
    "subscribers",
    "projectPHIDs",
    "project",
    "projects",
    "tag",
    "tags",
];

/// `GET /diffusion/commit/` with parameters: PHP builds the query from
/// them (`buildSavedQueryFromRequest()`, every field of the engine, in its
/// order), saves it and shows its results. Saves the query Rust runs like
/// PHP and returns its key; responsible users, ancestors, identifiers,
/// fulltext queries, IDs, PHIDs, subscribers, tags, buckets, tokens other
/// than PHIDs and `viewer()` and the relevance order are PHP's, before
/// anything is written.
#[expect(
    clippy::too_many_lines,
    reason = "every field of `buildSavedQueryFromRequest()`, in order"
)]
async fn save_from_get<S: WebState>(
    state: &S,
    viewer: &WebUser,
    query: Option<&str>,
) -> Result<String, PageError> {
    let request = crate::search_form::RequestQuery::parse_with_lists(query, REQUEST_LISTS)?;
    if !request
        .list_of(&["projectPHIDs", "project", "projects", "tag", "tags"])
        .is_empty()
    {
        // Slugs which `PhabricatorProjectSearchField` resolves.
        return Err(PageError::Fallback("saved query parameters not ported"));
    }
    let list = |values: Vec<String>| {
        serde_json::Value::Array(values.into_iter().map(serde_json::Value::String).collect())
    };
    // `getCanonicalValue()`: the legacy numbers of the statuses.
    let statuses = request
        .list_of(&["statuses", "status"])
        .into_iter()
        .map(|status| {
            match status.as_str() {
                "0" => "none",
                "1" => "needs-audit",
                "2" => "concern-raised",
                "3" => "partially-audited",
                "4" => "audited",
                "5" => "needs-verification",
                _ => return status,
            }
            .to_owned()
        })
        .collect();
    let mut parameters = serde_json::Map::new();
    let mut put = |key: &str, value: serde_json::Value| {
        parameters.insert(key.to_owned(), value);
    };
    put(
        "responsiblePHIDs",
        list(request.list_of(&[
            "responsiblePHIDs",
            "responsible",
            "responsibles",
            "responsiblePHID",
        ])),
    );
    put(
        "authorPHIDs",
        request
            .users(
                state,
                &["authorPHIDs", "author", "authors", "authorPHID"],
                false,
            )
            .await?,
    );
    put(
        "auditorPHIDs",
        list(request.list_of(&["auditorPHIDs", "auditor", "auditors", "auditorPHID"])),
    );
    put("statuses", list(statuses));
    put(
        "repositoryPHIDs",
        list(request.list_of(&[
            "repositoryPHIDs",
            "repository",
            "repositories",
            "repositoryPHID",
        ])),
    );
    put("unreachable", request.three_state(&["unreachable"]));
    put("permanent", request.three_state(&["permanent"]));
    put("ancestorsOf", request.list(&["ancestorsOf"]));
    put("identifiers", request.list(&["identifiers"]));
    put(
        "query",
        request.text(&["query"], serde_json::Value::String(String::new())),
    );
    put("ids", request.list(&["ids"]));
    put("phids", request.list(&["phids"]));
    put(
        "subscriberPHIDs",
        request
            .users(
                state,
                &["subscriberPHIDs", "subscriber", "subscribers"],
                true,
            )
            .await?,
    );
    put("projectPHIDs", serde_json::Value::Array(Vec::new()));
    put("order", request.text(&["order"], serde_json::Value::Null));
    put("bucket", request.text(&["bucket"], serde_json::Value::Null));
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    // What Rust runs and shows like PHP, before saving.
    let saved = crate::search_form::SavedQuery {
        key: String::new(),
        parameters: parameters.clone(),
    };
    saved_filters(&saved, viewer)?;
    crate::saved_query_store::save(
        state.database(),
        ENGINE.class,
        &parameters,
        None,
        state.now(),
    )
    .await
}

/// The query of a saved query Rust runs, as `buildQueryFromParameters()`
/// reads it; what it doesn't run is PHP's.
fn saved_filters(
    saved: &crate::search_form::SavedQuery,
    viewer: &WebUser,
) -> Result<commit_search::SavedFilters, PageError> {
    let lists_empty = [
        "responsiblePHIDs",
        "ancestorsOf",
        "identifiers",
        "ids",
        "phids",
        "subscriberPHIDs",
        "projectPHIDs",
    ];
    let mut known = vec![
        "authorPHIDs",
        "auditorPHIDs",
        "statuses",
        "repositoryPHIDs",
        "unreachable",
        "permanent",
        "query",
        "order",
        "bucket",
        "limit",
    ];
    known.extend(lists_empty);
    saved.only(&known)?;
    for key in lists_empty {
        if !saved.list(key)?.is_empty() {
            return Err(PageError::Fallback("saved query parameters not ported"));
        }
    }
    if !saved.text("query")?.is_empty() || !saved.text("bucket")?.is_empty() {
        return Err(PageError::Fallback("saved query parameters not ported"));
    }
    if saved.page_size() != PAGE_SIZE {
        return Err(PageError::Fallback("saved queries with a limit"));
    }
    let users = |key: &str| -> Result<Vec<String>, PageError> {
        saved
            .list(key)?
            .into_iter()
            .map(|token| {
                if token == "viewer()" && viewer.is_anonymous() {
                    // A visitor has no PHID for `viewer()`.
                    Err(PageError::Fallback("logged out"))
                } else if token == "viewer()" {
                    Ok(viewer.user.phid.as_str().to_owned())
                } else if Phid::new(token.as_str()).phid_type() == phab_core::PhidType::USER {
                    Ok(token)
                } else {
                    Err(PageError::Fallback("search tokens Rust doesn't evaluate"))
                }
            })
            .collect()
    };
    let statuses = saved.list("statuses")?;
    if statuses
        .iter()
        .any(|status| !AUDIT_STATUSES.iter().any(|(known, _, _)| known == status))
    {
        return Err(PageError::Fallback("unusual saved query parameters"));
    }
    let repositories = saved.list("repositoryPHIDs")?;
    if repositories
        .iter()
        .any(|token| Phid::new(token.as_str()).phid_type() != phab_core::PhidType::REPOSITORY)
    {
        return Err(PageError::Fallback("search tokens Rust doesn't evaluate"));
    }
    let order = match saved.order()?.as_deref() {
        None | Some("") => "newest".to_owned(),
        Some(order @ ("newest" | "oldest" | "importnew" | "importold")) => order.to_owned(),
        Some(_) => return Err(PageError::Fallback("orders Rust doesn't run")),
    };
    Ok(commit_search::SavedFilters {
        authors: users("authorPHIDs")?,
        auditors: users("auditorPHIDs")?,
        statuses,
        repositories,
        unreachable: saved.three_state("unreachable")?,
        permanent: saved.three_state("permanent")?,
        order,
    })
}

/// `/diffusion/commit/query/<key>/` of a query somebody saved without
/// naming it, which PHP shows as an "Advanced Search" with its form open,
/// or the default page of a query built from the request
/// (`from_request`), whose parameters stay in the pager's links.
async fn render_saved<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    (path, key, from_request): (&str, &str, bool),
    query: Option<&str>,
) -> Result<Response, PageError> {
    // The default page of a query the viewer saved reads only cursors.
    let is_default = !from_request && path == ENGINE.base;
    let (cursor, base) = if from_request {
        search_page::request_cursor(path, query)?
    } else {
        search_page::PageCursor::parse_on(path, (!is_default).then_some(key), query)?
    };
    let name = ENGINE.check_saved(state, viewer, Some(key)).await?;
    let saved = crate::search_form::SavedQuery::load_any(state, ENGINE.class, key).await?;
    let filters = saved_filters(&saved, viewer)?;
    let mut controls = saved_controls(state, viewer, &saved).await?;
    if let Some(last) = controls.last_mut() {
        *last = crate::search_form::save_query_button(key);
    }
    render_commits(
        state,
        viewer,
        headers,
        (path, &base, cursor),
        (&ListQuery::Saved(filters), PAGE_SIZE, false),
        ("advanced", "Advanced Search", controls),
        search_page::Saved {
            key: Some(key.to_owned()),
            name,
            from_request,
            ..search_page::Saved::default()
        },
    )
    .await
}

/// `/diffusion/commit/query/advanced/[?query=<key>]`: the form alone, of
/// the saved query `key`, or of the empty query PHP builds from the
/// request and saves (`saveQuery()`, a `GET` write); no results, no "Save
/// Query". The forms of builtin and named queries (titled with their
/// names) are PHP's.
async fn render_advanced<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    path: &str,
    query: Option<&str>,
) -> Result<Response, PageError> {
    if let Some(reason) = crate::phui::page::unsupported_request(query) {
        return Err(PageError::Fallback(reason));
    }
    let key = match crate::search_form::edited_key(query)? {
        Some(key) if ENGINE.builtin(Some(&key)).is_some() => {
            return Err(PageError::Fallback(
                "the advanced search of a builtin query",
            ));
        }
        Some(key) => {
            if ENGINE
                .check_saved(state, viewer, Some(&key))
                .await?
                .is_some()
            {
                return Err(PageError::Fallback("the advanced search of a named query"));
            }
            key
        }
        None => {
            ENGINE.check_saved(state, viewer, None).await?;
            save_from_get(state, viewer, None).await?
        }
    };
    let saved = crate::search_form::SavedQuery::load_any(state, ENGINE.class, &key).await?;
    // What Rust shows like PHP.
    saved_filters(&saved, viewer)?;
    let mut controls = saved_controls(state, viewer, &saved).await?;
    // `$run_query` is false: the form's button is "Search" alone.
    if let Some(last) = controls.last_mut() {
        *last = Control::Submit {
            value: "Search".to_owned(),
        };
    }
    let frame = Frame::load(state, viewer, headers).await?;
    let query = search_page::Query {
        key: "advanced",
        title: "Advanced Search",
        controls,
        crumb_actions: Vec::new(),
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
        &ENGINE,
        &frame,
        Resources::new(0),
        query,
        search_page::Saved {
            advanced: true,
            ..search_page::Saved::default()
        },
    )
}

/// `buildSearchForm()` of a saved query: the controls with its values.
async fn saved_controls<S: WebState>(
    state: &S,
    viewer: &WebUser,
    saved: &crate::search_form::SavedQuery,
) -> Result<Vec<Control>, PageError> {
    let mut controls = controls(viewer, "");
    for control in &mut controls {
        match control {
            Control::Text { name, value, .. } => {
                *value = Some(match name.as_str() {
                    // `PhabricatorSearchStringListField`'s control.
                    "ancestorsOf" | "identifiers" => saved.list(name)?.join(", "),
                    other => saved.text(other)?,
                });
            }
            Control::Tokenizer { name, tokens, .. } => {
                *tokens =
                    crate::search_form::user_tokens(state, viewer, &saved.list(name)?).await?;
            }
            Control::Checkboxes { boxes, .. } => {
                let checked = saved.list("statuses")?;
                for (value, _, on) in boxes.iter_mut() {
                    *on = checked.contains(value);
                }
            }
            Control::Select { name, value, .. } => {
                *value = match name.as_str() {
                    "order" => saved.order()?,
                    "bucket" => None,
                    other => Some(match saved.three_state(other)? {
                        None => String::new(),
                        Some(true) => "true".to_owned(),
                        Some(false) => "false".to_owned(),
                    }),
                };
            }
            _ => {}
        }
    }
    Ok(controls)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_names_show_their_address_as_a_tooltip() {
        let mut resources = Resources::new(0);
        assert_eq!(
            render_name(&mut resources, "nobody <nobody@example.com>"),
            r#"<span data-sigil="has-tooltip" data-meta="0_0">nobody</span>"#
        );
        assert_eq!(render_name(&mut resources, "just a name"), "just a name");
    }

    #[test]
    fn only_the_cursor_is_ported() {
        assert_eq!(cursor(Some("after=5")).unwrap(), Some(5));
        assert!(cursor(Some("statuses[]=audited")).is_err());
    }
}
