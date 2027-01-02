//! The results of fulltext searches (`/search/query/<key>/`,
//! `PhabricatorApplicationSearchController` with
//! `PhabricatorSearchApplicationSearchEngine`), in the Phabricator style.
//!
//! [`execute_search()`] is `PhabricatorFerretFulltextStorageEngine::executeSearch()`:
//! for each document type, in PHP's order, the type's query with the
//! omnipotent viewer, the Ferret constraint of the query
//! ([`phab_app_search::fulltext`]) and the `relevance` order; then the
//! results of every type ordered by the type's relevance and each
//! document's rank, paged in memory from [`type_lists()`] (each type's
//! query runs once per request). [`document_query()`] is `PhabricatorSearchDocumentQuery`:
//! pages of those PHIDs, kept when the viewer's handle of the object is
//! complete and not filtered by its policy, as many as the offset pager
//! asks for. The page then lists them as `PhabricatorSearchResultView`
//! renders them, with the terms of the query in bold.
//!
//! Ported types: revisions, users, projects, repositories and commits,
//! whose queries with an empty saved query add no constraint but the
//! spaces of projects and repositories (`spacePHID IS NULL`, without
//! spaces) and the repository of commits. The other types (calendar
//! events, dashboards, panels, portals) are searched in their Ferret
//! tables first: a match among them goes to PHP.
//!
//! Left to PHP (`421`): queries PHP's compiler rejects (the page shows
//! the error), queries with authors, owners, subscribers or tags, spaces,
//! damaged project graphs, results of types Rust can't name (commits'
//! handles), profile images PHP must create, overheated queries and query
//! strings other than `offset`.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::sync::Arc;

use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, Uri};
use axum::response::{IntoResponse, Response};
use phab_app_dashboard::storage as dashboards;
use phab_app_phid::handles::Handle;
use phab_app_search::compiler::{Operator, Token};
use phab_app_search::ferret::Engine;
use phab_app_search::fulltext::{self, Constraint, DocumentFilter, Ranked};
use phab_core::{Phid, PhidType};
use phab_db::{DbError, rows};

use crate::diff_html::escape;
use crate::error::PageError;
use crate::harbormaster::{self, Scope};
use crate::phui::form::{Control, Token as FormToken};
use crate::phui::page::Application;
use crate::phui::views::{Attribute, Button, Icon, ObjectItem, ObjectList, Tag};
use crate::phui::{Attrs, Resources, div, phutil_tag};
use crate::search_form::SavedQuery;
use crate::search_page::{self, Engine as SearchEngine};
use crate::state::WebState;
use crate::style::Style;
use crate::system::{Body, Link, PageBuilder, Section};
use crate::viewer::WebUser;

/// `PhabricatorSearchApplicationSearchEngine`.
const ENGINE_CLASS: &str = "PhabricatorSearchApplicationSearchEngine";

/// `PhabricatorSearchApplication`, as its pages' chrome shows it.
pub(crate) const SEARCH: Application = Application {
    class: super::search::APPLICATION,
    name: "Search",
    icon: "fa-search",
    glyph: "",
    searchable: false,
    help: &[],
};

/// The engine's pages.
const ENGINE: SearchEngine = SearchEngine {
    class: ENGINE_CLASS,
    base: "/search/",
    application_uri: "/search/",
    parent_crumbs: &[],
    application: &SEARCH,
    builtins: crate::search_engines::FULLTEXT,
    can_export: false,
    can_use_in_panel: true,
    menu_crumb_actions: false,
    application_crumb: None,
    more_navigation: &[],
};

/// The saved query parameters the page reads.
const PARAMETERS: &[&str] = &[
    "query",
    "statuses",
    "types",
    "authorPHIDs",
    "ownerPHIDs",
    "subscriberPHIDs",
    "projectPHIDs",
    "withUnowned",
    "limit",
];

/// How a document type's query is ported.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Revision,
    User,
    Project,
    Repository,
    Commit,
    Dashboard,
    Panel,
    Portal,
    /// A type whose query isn't ported: any match goes to PHP.
    Other,
}

/// A class implementing `PhabricatorFerretInterface`.
#[derive(Debug, Clone, Copy)]
struct DocumentType {
    /// The PHID type, the key of the `types` parameter.
    phid_type: &'static str,
    /// `getTypeName()` and `getTypeIcon()`, for the "Document Types"
    /// tokens.
    name: &'static str,
    icon: &'static str,
    engine: Engine,
    /// The object's table, in the engine's database.
    table: &'static str,
    /// `getObjectTypeRelevance()`.
    relevance: i64,
    kind: Kind,
}

const fn document_type(
    (phid_type, name, icon): (&'static str, &'static str, &'static str),
    (database, application, scope): (&'static str, &'static str, &'static str),
    table: &'static str,
    kind: Kind,
) -> DocumentType {
    DocumentType {
        phid_type,
        name,
        icon,
        engine: Engine {
            database,
            application,
            scope,
        },
        table,
        relevance: if matches!(kind, Kind::User) {
            500
        } else {
            1000
        },
        kind,
    }
}

/// The classes of `PhutilClassMapQuery`, in its order (by class name):
/// `DifferentialRevision`, `PhabricatorCalendarEvent`,
/// `PhabricatorDashboard`, `PhabricatorDashboardPanel`,
/// `PhabricatorDashboardPortal`, `PhabricatorProject`,
/// `PhabricatorRepository`, `PhabricatorRepositoryCommit`,
/// `PhabricatorUser`.
const TYPES: &[DocumentType] = &[
    document_type(
        ("DREV", "Differential Revision", "fa-cog"),
        ("differential", "differential", "revision"),
        "differential_revision",
        Kind::Revision,
    ),
    document_type(
        ("CEVT", "Event", "fa-calendar"),
        ("calendar", "calendar", "event"),
        "calendar_event",
        Kind::Other,
    ),
    document_type(
        ("DSHB", "Dashboard", "fa-dashboard"),
        ("dashboard", "dashboard", "dashboard"),
        "dashboard",
        Kind::Dashboard,
    ),
    document_type(
        ("DSHP", "Panel", "fa-dashboard"),
        ("dashboard", "dashboard", "panel"),
        "dashboard_panel",
        Kind::Panel,
    ),
    document_type(
        ("PRTL", "Portal", "fa-dashboard"),
        ("dashboard", "dashboard", "portal"),
        "dashboard_portal",
        Kind::Portal,
    ),
    document_type(
        ("PROJ", "Project", "fa-briefcase bluegrey"),
        ("project", "project", "project"),
        "project",
        Kind::Project,
    ),
    document_type(
        ("REPO", "Repository", "fa-code"),
        ("repository", "repository", "repository"),
        "repository",
        Kind::Repository,
    ),
    document_type(
        ("CMIT", "Diffusion Commit", "fa-code"),
        ("repository", "repository", "commit"),
        "repository_commit",
        Kind::Commit,
    ),
    document_type(
        ("USER", "User", "fa-user bluegrey"),
        ("user", "user", "user"),
        "user",
        Kind::User,
    ),
];

fn db_error(error: phab_db::sqlx::Error) -> PageError {
    PageError::from(DbError::from(error))
}

/// What the page runs: the compiled query and the saved query's other
/// constraints.
struct Search {
    /// `None` without a query, which lists every document.
    constraint: Option<Constraint>,
    /// The message of the `PhutilSearchQueryCompilerSyntaxException` PHP's
    /// compiler raises for the query, which the results page shows as its
    /// "Query Errors" (the query doesn't run).
    syntax_error: Option<String>,
    filter: DocumentFilter,
    /// The `types` parameter, in its order.
    types: Vec<String>,
    /// `excludePHIDs`: the object selector's own object, which
    /// `willFilterPage()` drops.
    exclude: Option<String>,
}

impl Search {
    /// The search of a saved query, with PHP's compiler error of its
    /// query; constraints Rust doesn't run are fallbacks.
    fn from_saved(saved: &SavedQuery) -> Result<Self, PageError> {
        saved.only(PARAMETERS)?;
        for key in [
            "authorPHIDs",
            "ownerPHIDs",
            "subscriberPHIDs",
            "projectPHIDs",
        ] {
            if !saved.list(key)?.is_empty() {
                return Err(PageError::Fallback(
                    "fulltext searches by author, owner, subscriber or tag",
                ));
            }
        }
        if saved.three_state("withUnowned")?.unwrap_or(false) {
            return Err(PageError::Fallback(
                "fulltext searches of unowned documents",
            ));
        }
        let (constraint, syntax_error) = match Constraint::compile(&saved.text("query")?) {
            Ok(constraint) => (constraint, None),
            Err(fulltext::Error::Syntax(error)) => (None, Some(error.0)),
            Err(fulltext::Error::Unsupported(_)) => {
                return Err(PageError::Fallback("a query with text Rust can't fold"));
            }
            Err(fulltext::Error::Db(error)) => return Err(error.into()),
        };
        let mut statuses = saved.list("statuses")?;
        statuses.sort();
        statuses.dedup();
        let is_closed = match statuses.as_slice() {
            [status] => Some(status != "open"),
            _ => None,
        };
        Ok(Self {
            constraint,
            syntax_error,
            filter: DocumentFilter {
                is_closed,
                ..DocumentFilter::default()
            },
            types: saved.list("types")?,
            exclude: None,
        })
    }

    /// The types to search, in PHP's order (`array_select_keys()` follows
    /// the `types` parameter's).
    fn document_types(&self) -> Vec<DocumentType> {
        if self.types.is_empty() {
            return TYPES.to_vec();
        }
        let mut selected: Vec<DocumentType> = Vec::new();
        for key in &self.types {
            if let Some(found) = TYPES.iter().find(|found| found.phid_type == key)
                && !selected
                    .iter()
                    .any(|known| known.phid_type == found.phid_type)
            {
                selected.push(*found);
            }
        }
        selected
    }
}

/// A result of a type's query: its PHID, relevance and the type's.
#[derive(Debug, Clone)]
struct TypeResult {
    phid: String,
    rank: i64,
    type_relevance: i64,
}

/// Whether any space exists, which changes the space constraint.
async fn spaces_exist<S: WebState>(state: &S) -> Result<bool, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT 1 FROM {} LIMIT 1",
        database.table("spaces", "spaces_namespace")
    );
    Ok(phab_db::sqlx::query(&sql)
        .fetch_optional(database.pool())
        .await
        .map_err(db_error)?
        .is_some())
}

/// The objects of `found` the type's query returns with the omnipotent
/// viewer, ordered as the `relevance` order orders them
/// (`_ft_rank DESC, _ft_epochModified DESC, id DESC`); without tokens, the
/// order's columns which require them are dropped (`id DESC`).
async fn type_results<S: WebState>(
    state: &S,
    document_type: &DocumentType,
    found: Vec<Ranked>,
    has_spaces: bool,
    has_tokens: bool,
) -> Result<Vec<TypeResult>, PageError> {
    if found.is_empty() {
        return Ok(Vec::new());
    }
    if document_type.kind == Kind::Other {
        return Err(PageError::Fallback("fulltext results of types not ported"));
    }
    let database = state.database();
    let table = database.table(document_type.engine.database, document_type.table);
    let mut conditions = vec![format!(
        "o.phid IN ({})",
        phab_db::placeholders(found.len())
    )];
    let mut columns = "o.id, o.phid".to_owned();
    match document_type.kind {
        Kind::Project | Kind::Repository => {
            // `withSpaceIsArchived(false)`: without spaces, the default
            // space only.
            if has_spaces {
                return Err(PageError::Fallback("fulltext searches with spaces"));
            }
            conditions.push("o.spacePHID IS NULL".to_owned());
            if document_type.kind == Kind::Project {
                columns.push_str(", o.projectPath, o.projectDepth");
            }
        }
        // `willFilterPage()`: the commit's repository must load.
        Kind::Commit => conditions.push(format!(
            "o.repositoryID IN (SELECT id FROM {})",
            database.table("repository", "repository")
        )),
        Kind::Revision
        | Kind::User
        | Kind::Dashboard
        | Kind::Panel
        | Kind::Portal
        | Kind::Other => {}
    }
    let sql = format!(
        "SELECT {columns} FROM {table} o WHERE {}",
        conditions.join(" AND ")
    );
    let rows = phab_db::bind_all(
        phab_db::sqlx::query(&sql),
        found.iter().map(|found| found.phid.as_str()),
    )
    .fetch_all(database.pool())
    .await
    .map_err(db_error)?;
    let mut ids: HashMap<String, i64> = HashMap::new();
    let mut paths: Vec<(String, i64)> = Vec::new();
    for row in &rows {
        ids.insert(rows::text(row, "phid")?, rows::int(row, "id")?);
        if document_type.kind == Kind::Project {
            paths.push((
                rows::text(row, "projectPath")?,
                rows::int(row, "projectDepth")?,
            ));
        }
    }
    if paths.iter().any(|(_, depth)| *depth > 0) {
        check_project_graph(state, &paths).await?;
    }
    let mut results: Vec<(Ranked, i64)> = found
        .into_iter()
        .filter_map(|found| ids.get(&found.phid).map(|id| (found.clone(), *id)))
        .collect();
    if has_tokens {
        results.sort_by(|(a, a_id), (b, b_id)| {
            (b.rank, b.modified, *b_id).cmp(&(a.rank, a.modified, *a_id))
        });
    } else {
        results.sort_by(|(_, a_id), (_, b_id)| b_id.cmp(a_id));
    }
    Ok(results
        .into_iter()
        .map(|(found, _)| TypeResult {
            phid: found.phid,
            rank: found.rank,
            type_relevance: document_type.relevance,
        })
        .collect())
}

/// `PhabricatorProjectQuery::willFilterPage()` rejects projects whose
/// ancestors don't all load (a damaged graph): Rust leaves them to PHP.
async fn check_project_graph<S: WebState>(
    state: &S,
    paths: &[(String, i64)],
) -> Result<(), PageError> {
    // `getAncestorProjectPaths()`: the path's prefixes, 4 bytes a level.
    let mut ancestors: Vec<String> = Vec::new();
    for (path, depth) in paths {
        for level in 0..usize::try_from(*depth).unwrap_or_default() {
            match path.get(..(level + 1) * 4) {
                Some(prefix) => ancestors.push(prefix.to_owned()),
                None => return Err(PageError::Fallback("a damaged project graph")),
            }
        }
    }
    ancestors.sort();
    ancestors.dedup();
    let database = state.database();
    let sql = format!(
        "SELECT projectPath FROM {} WHERE projectPath IN ({})",
        database.table("project", "project"),
        phab_db::placeholders(ancestors.len())
    );
    let rows = phab_db::bind_all(phab_db::sqlx::query(&sql), ancestors.iter())
        .fetch_all(database.pool())
        .await
        .map_err(db_error)?;
    let present: HashSet<String> = rows
        .iter()
        .map(|row| rows::text(row, "projectPath"))
        .collect::<Result<_, _>>()?;
    if ancestors.iter().any(|path| !present.contains(path)) {
        return Err(PageError::Fallback("a damaged project graph"));
    }
    Ok(())
}

/// The results of each document type of `search`, in the type's order
/// (`relevance`), with the omnipotent viewer: what every page of
/// [`execute_search()`] reads. PHP runs the types' queries again for each
/// page, with `LIMIT offset + limit`; their rows don't change within a
/// request, so Rust runs them once and pages them in memory, which bounds
/// the statements of a request however many results the viewer can't see.
async fn type_lists<S: WebState>(
    state: &S,
    search: &Search,
) -> Result<Vec<Vec<TypeResult>>, PageError> {
    let database = state.database();
    let has_spaces = spaces_exist(state).await?;
    let mut lists = Vec::new();
    for document_type in search.document_types() {
        let sql = fulltext::build(
            database,
            document_type.engine,
            search.constraint.as_ref(),
            Some(&search.filter),
        )
        .await
        .map_err(fulltext_error)?;
        let Some(sql) = sql else {
            // `PhabricatorEmptyQueryException`.
            continue;
        };
        let found = fulltext::ranked(database, &sql)
            .await
            .map_err(fulltext_error)?;
        lists.push(
            type_results(
                state,
                &document_type,
                found,
                has_spaces,
                search.constraint.is_some(),
            )
            .await?,
        );
    }
    Ok(lists)
}

/// `PhabricatorFerretFulltextStorageEngine::executeSearch()`: the PHIDs
/// of results `offset` to `offset + limit` of the types' results
/// ([`type_lists()`]).
fn execute_search(lists: &[Vec<TypeResult>], offset: usize, limit: usize) -> Vec<String> {
    let mut list: Vec<&TypeResult> = Vec::new();
    for results in lists {
        // `setLimit($offset + $limit)`.
        list.extend(results.iter().take(offset.saturating_add(limit)));
    }
    // `msortv()` of the metadata: the type's relevance, then the rank,
    // stable.
    list.sort_by_key(|result| (result.type_relevance, -result.rank));
    list.into_iter()
        .skip(offset)
        .take(limit)
        .map(|result| result.phid.clone())
        .collect()
}

fn fulltext_error(error: fulltext::Error) -> PageError {
    match error {
        fulltext::Error::Syntax(_) => PageError::Fallback("a query PHP's compiler rejects"),
        fulltext::Error::Unsupported(_) => PageError::Fallback("a query Rust can't compile"),
        fulltext::Error::Db(error) => error.into(),
    }
}

/// A result the viewer sees, as `PhabricatorSearchResultView` renders it.
#[derive(Debug, Clone)]
struct Item {
    phid: String,
    type_name: &'static str,
    full_name: String,
    uri: String,
    image_uri: Option<String>,
    closed: bool,
}

/// The handles of `phids` the viewer sees, complete (`isComplete()`) and
/// not filtered by their policy, with their image.
async fn visible_items<S: WebState>(
    state: &S,
    viewer: &WebUser,
    phids: &[String],
) -> Result<HashMap<String, Item>, PageError> {
    let phids: Vec<Phid> = phids.iter().map(|phid| Phid::new(phid.as_str())).collect();
    let (supported, others): (Vec<Phid>, Vec<Phid>) = phids
        .into_iter()
        .partition(phab_app_phid::handles::is_supported);
    let scope = Scope::new(state, viewer);
    let mut handles = phab_app_phid::handles::load(&scope.request(), &supported)
        .await
        .map_err(harbormaster::method_error)?;
    let mut type_names: HashMap<Phid, &'static str> = HashMap::new();
    for (phid, handle, type_name) in other_handles(state, viewer, &others).await? {
        type_names.insert(phid.clone(), type_name);
        handles.insert(phid, handle);
    }

    let database = state.database();
    let mut images: HashMap<Phid, String> = HashMap::new();
    let users: Vec<Phid> = handles
        .keys()
        .filter(|phid| phid.phid_type() == PhidType::USER)
        .cloned()
        .collect();
    for user in phab_auth::user::load_users_by_phid(database, &users).await? {
        let image = crate::profile_images::uri(database, state.config(), &user)
            .await?
            .ok_or(PageError::Fallback("profile images PHP must cache"))?;
        images.insert(user.phid.clone(), image);
    }
    let projects: Vec<Phid> = handles
        .keys()
        .filter(|phid| phid.phid_type() == PhidType::PROJECT)
        .cloned()
        .collect();
    let projects = phab_app_project::storage::load_by_phid(database, &projects).await?;
    images.extend(crate::datasource::project_images(state, viewer, &projects).await?);

    let mut items = HashMap::new();
    for (phid, handle) in handles {
        let type_name = type_names
            .get(&phid)
            .copied()
            .or_else(|| phab_app_phid::handles::type_name(phid.phid_type()))
            .unwrap_or("Document");
        items.insert(
            phid.to_string(),
            Item {
                phid: phid.to_string(),
                type_name,
                full_name: handle.full_name,
                uri: handle.uri,
                image_uri: images.get(&phid).cloned(),
                closed: handle.closed,
            },
        );
    }
    Ok(items)
}

/// The handles of commits, dashboards, panels and portals the viewer
/// sees, with their type's name (`loadHandles()` of their PHID types).
async fn other_handles<S: WebState>(
    state: &S,
    viewer: &WebUser,
    phids: &[Phid],
) -> Result<Vec<(Phid, Handle, &'static str)>, PageError> {
    let of_type = |phid_type: &str| -> Vec<Phid> {
        phids
            .iter()
            .filter(|phid| phid.phid_type().as_str() == phid_type)
            .cloned()
            .collect()
    };
    if phids
        .iter()
        .any(|phid| !matches!(phid.phid_type().as_str(), "CMIT" | "DSHB" | "DSHP" | "PRTL"))
    {
        return Err(PageError::Fallback("fulltext results Rust can't name"));
    }
    let database = state.database();
    let config = state.config();
    let policy_viewer = viewer.user.viewer();
    let now = state.now();
    let mut handles = Vec::new();

    let commits = phab_app_differential::commit::load_visible_by_phids(
        database,
        config,
        &policy_viewer,
        &of_type("CMIT"),
        now,
    )
    .await
    .map_err(harbormaster::internal)?;
    let rewritten = phab_app_differential::commit::rewritten_to(database, commits.values()).await?;
    for (phid, commit) in &commits {
        let (name, full_name) = commit.handle_names(rewritten.get(phid).map(String::as_str));
        handles.push((
            phid.clone(),
            Handle {
                phid: phid.clone(),
                uri: commit.uri(),
                name,
                full_name,
                closed: commit.is_unreachable,
            },
            "Diffusion Commit",
        ));
    }

    let found = dashboards::load_dashboards(database, &of_type("DSHB")).await?;
    for dashboard in dashboards::visible(database, config, &policy_viewer, found, now)
        .await
        .map_err(harbormaster::internal)?
    {
        handles.push((
            dashboard.phid.clone(),
            Handle {
                phid: dashboard.phid.clone(),
                uri: format!("/dashboard/view/{}/", dashboard.id),
                name: dashboard.name.clone(),
                full_name: dashboard.name.clone(),
                closed: false,
            },
            "Dashboard",
        ));
    }
    let found = dashboards::load_panels(database, &of_type("DSHP")).await?;
    for panel in dashboards::visible(database, config, &policy_viewer, found, now)
        .await
        .map_err(harbormaster::internal)?
    {
        handles.push((
            panel.phid.clone(),
            Handle {
                phid: panel.phid.clone(),
                uri: format!("/{}", panel.monogram()),
                name: panel.name.clone(),
                full_name: format!("{} {}", panel.monogram(), panel.name),
                closed: panel.is_archived,
            },
            "Panel",
        ));
    }
    let found = dashboards::load_portals(database, &of_type("PRTL")).await?;
    for portal in dashboards::visible(database, config, &policy_viewer, found, now)
        .await
        .map_err(harbormaster::internal)?
    {
        handles.push((
            portal.phid.clone(),
            Handle {
                phid: portal.phid.clone(),
                uri: portal.uri(),
                name: portal.name.clone(),
                full_name: portal.name.clone(),
                closed: false,
            },
            "Portal",
        ));
    }
    Ok(handles)
}

/// `PhabricatorSearchDocumentQuery` with an offset pager: the visible
/// results from `offset`, `limit` at most.
async fn document_query<S: WebState>(
    state: &S,
    viewer: &WebUser,
    search: &Search,
    offset: usize,
    limit: usize,
) -> Result<Vec<Item>, PageError> {
    let need = offset + limit;
    let overheat_limit = need * 10;
    let mut unfiltered_offset = 0;
    let mut total_seen = 0;
    let mut count = 0;
    let mut results = Vec::new();
    let lists = type_lists(state, search).await?;
    // The handles already loaded, `None` for those the viewer can't use.
    // PHP loads the handles of each page; past a few hidden results the
    // pages are one or two results each, so Rust loads ahead, the window
    // doubling up to the overheat limit: a bounded number of loads.
    let mut known: HashMap<String, Option<Item>> = HashMap::new();
    let mut window = 0;
    loop {
        let raw_limit = (need - count).min(1024);
        let phids = execute_search(&lists, unfiltered_offset, raw_limit);
        if phids.iter().any(|phid| !known.contains_key(phid)) {
            window = (window * 2)
                .max(raw_limit)
                .min(overheat_limit.saturating_sub(total_seen).max(raw_limit));
            let mut ahead = execute_search(&lists, unfiltered_offset, window);
            ahead.extend(phids.iter().cloned());
            ahead.retain(|phid| !known.contains_key(phid));
            ahead.sort();
            ahead.dedup();
            let mut visible = visible_items(state, viewer, &ahead).await?;
            for phid in ahead {
                let item = visible.remove(&phid);
                known.insert(phid, item);
            }
        }
        unfiltered_offset += phids.len();
        total_seen += phids.len();
        for phid in &phids {
            let Some(item) = known.get(phid).cloned().flatten() else {
                continue;
            };
            if search.exclude.as_ref() == Some(phid) {
                continue;
            }
            count += 1;
            if count > offset {
                results.push(item);
            }
            if count >= need {
                return Ok(results);
            }
        }
        if phids.len() < raw_limit {
            return Ok(results);
        }
        if total_seen >= overheat_limit {
            return Err(PageError::Fallback("an overheated fulltext search"));
        }
    }
}

/// The results of the object selector's source with a query
/// (`PhabricatorSearchRelationshipSourceController`): the objects of
/// `types` the Ferret engine finds for `query` and `filter`, as
/// `PhabricatorSearchDocumentQuery` pages them (offset 0, `limit`), but
/// `exclude`; `(phid, full name, uri)` of each handle. A query PHP's
/// compiler rejects, or text Rust can't fold, is PHP's.
pub(crate) async fn selector_results<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (query, filter): (&str, DocumentFilter),
    types: &[&str],
    exclude: Option<&str>,
    limit: usize,
) -> Result<Vec<(String, String, String)>, PageError> {
    let constraint = Constraint::compile(query).map_err(fulltext_error)?;
    let search = Search {
        constraint,
        syntax_error: None,
        filter,
        types: types.iter().map(|key| (*key).to_owned()).collect(),
        exclude: exclude.map(str::to_owned),
    };
    Ok(document_query(state, viewer, &search, 0, limit)
        .await?
        .into_iter()
        .map(|item| (item.phid, item.full_name, item.uri))
        .collect())
}

/// `preg_quote()`, without a delimiter.
fn preg_quote(value: &str) -> String {
    let mut quoted = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '.' | '\\' | '+' | '*' | '?' | '[' | '^' | ']' | '$' | '(' | ')' | '{' | '}' | '='
            | '!' | '<' | '>' | '|' | ':' | '-' | '#' | '/' => {
                quoted.push('\\');
                quoted.push(character);
            }
            '\0' => quoted.push_str("\\000"),
            _ => quoted.push(character),
        }
    }
    quoted
}

/// `phutil_utf8_is_combining_character()`.
fn is_combining(character: char) -> bool {
    matches!(
        u32::from(character),
        0x0300..=0x036f | 0x1dc0..=0x1dff | 0x20d0..=0x20ff | 0xfe20..=0xfe2f
    )
}

/// `PhabricatorSearchResultView::emboldenQuery()`: the title as HTML, with
/// the words of the query in bold.
fn embolden(title: &str, tokens: &[Token]) -> Result<String, PageError> {
    if tokens.is_empty() || tokens.len() > 16 || title.is_empty() || title.len() > 2048 {
        return Ok(escape(title));
    }
    let mut patterns = Vec::new();
    for token in tokens {
        let value = preg_quote(token.value_str());
        match token.operator {
            Operator::Substring | Operator::Exact => patterns.push(format!("({value})")),
            Operator::And => patterns.push(format!("(?<=\\W|^)({value})(?=\\W|\\z)")),
            // Nothing else, particularly "not".
            Operator::Not | Operator::Absent | Operator::Present => {}
        }
    }
    // The longest match at each byte offset.
    let mut matches: HashMap<usize, usize> = HashMap::new();
    for pattern in patterns {
        let regex = pcre2::bytes::RegexBuilder::new()
            .utf(true)
            .ucp(true)
            .caseless(true)
            .build(&pattern)
            .map_err(|_| PageError::Fallback("a query PCRE doesn't compile"))?;
        for captures in regex.captures_iter(title.as_bytes()) {
            let captures = captures.map_err(|_| PageError::Fallback("a title PCRE can't match"))?;
            if let Some(found) = captures.get(1) {
                let longest = matches.entry(found.start()).or_insert(0);
                *longest = (*longest).max(found.end() - found.start());
            }
        }
    }
    if title.chars().next().is_some_and(is_combining) {
        return Err(PageError::Fallback(
            "a title starting with a combining mark",
        ));
    }
    // One display glyph at a time: a glyph starting where a match starts
    // turns the highlighting on for the match's length.
    let mut parts: Vec<(String, bool)> = Vec::new();
    let mut highlight: i64 = 0;
    let mut glyph = String::new();
    let mut glyph_start = 0;
    let mut glyphs: Vec<(usize, String)> = Vec::new();
    for (index, character) in title.char_indices() {
        if !glyph.is_empty() && (character.len_utf8() == 1 || !is_combining(character)) {
            glyphs.push((glyph_start, std::mem::take(&mut glyph)));
        }
        if glyph.is_empty() {
            glyph_start = index;
        }
        glyph.push(character);
    }
    glyphs.push((glyph_start, glyph));
    for (offset, glyph) in glyphs {
        if let Some(length) = matches.get(&offset) {
            highlight = i64::try_from(*length).unwrap_or(i64::MAX);
        }
        let highlighted = highlight > 0;
        if highlighted {
            highlight -= i64::try_from(glyph.len()).unwrap_or(i64::MAX);
        }
        match parts.last_mut() {
            Some((text, last)) if *last == highlighted => text.push_str(&glyph),
            _ => parts.push((glyph, highlighted)),
        }
    }
    Ok(parts
        .into_iter()
        .map(|(text, highlighted)| {
            if highlighted {
                phutil_tag("strong", &Attrs::new(), Some(&escape(&text)))
            } else {
                escape(&text)
            }
        })
        .collect())
}

/// `PhabricatorFulltextToken::newTag()`.
fn token_tag(token: &Token) -> Tag {
    let mut name = token.value_str().to_owned();
    if let Some(function) = &token.function {
        name = format!("{function}: {name}");
    }
    let (color, tip, icon) = match token.operator {
        Operator::Not => ("red", None, Some("fa-minus")),
        Operator::Substring => ("violet", Some("Substring Search"), None),
        Operator::Exact => ("green", Some("Exact Search"), None),
        Operator::Present => {
            name = format!(
                "Field Present: {}",
                token.function.as_deref().unwrap_or_default()
            );
            ("green", None, None)
        }
        Operator::Absent => {
            name = format!(
                "Field Absent: {}",
                token.function.as_deref().unwrap_or_default()
            );
            ("red", None, None)
        }
        Operator::And => ("blue", None, None),
    };
    let mut tag = Tag {
        name,
        color: Some(color.to_owned()),
        icon: icon.map(str::to_owned),
        ..Tag::default()
    };
    if let Some(tip) = tip {
        tag.view.sigils.push("has-tooltip".to_owned());
        tag.view.metadata = Some(serde_json::json!({ "tip": tip }));
    }
    tag
}

/// The form of `buildSearchForm()`, filled with the saved query.
fn controls(saved: &SavedQuery, key: &str, save: bool) -> Result<Vec<Control>, PageError> {
    let statuses = saved.list("statuses")?;
    let type_tokens = saved
        .list("types")?
        .into_iter()
        .map(|phid_type| {
            let found = TYPES
                .iter()
                .find(|found| found.phid_type == phid_type)
                .ok_or(PageError::Fallback("a document type PHP doesn't index"))?;
            Ok(FormToken {
                key: phid_type,
                value: found.name.to_owned(),
                icon: Some(found.icon.to_owned()),
                color: None,
                kind: "",
            })
        })
        .collect::<Result<Vec<_>, PageError>>()?;
    let mut controls = vec![
        Control::Html(phutil_tag(
            "input",
            &Attrs::new()
                .with("type", "hidden")
                .with("name", "jump")
                .with("value", "no"),
            None,
        )),
        Control::Text {
            label: "Query".to_owned(),
            name: "query".to_owned(),
            // `getParameter('query')`: null without one, no `value`.
            value: match saved.parameters.get("query") {
                None | Some(serde_json::Value::Null) => None,
                Some(_) => Some(saved.text("query")?),
            },
            placeholder: None,
        },
        Control::Checkboxes {
            label: "Document Status".to_owned(),
            name: "statuses[]".to_owned(),
            boxes: [("open", "Open"), ("clos", "Closed")]
                .into_iter()
                .map(|(value, label)| {
                    (
                        value.to_owned(),
                        crate::phui::form::CheckboxLabel::Text(label.to_owned()),
                        statuses.iter().any(|status| status == value),
                    )
                })
                .collect(),
        },
        Control::Tokenizer {
            label: "Document Types".to_owned(),
            name: "types".to_owned(),
            datasource: "PhabricatorSearchDocumentTypeDatasource".to_owned(),
            placeholder: "Select a document type...".to_owned(),
            tokens: type_tokens,
        },
    ];
    controls.extend(people_tokenizers());
    controls.push(if save {
        Control::SubmitButton {
            value: "Search".to_owned(),
            button: Box::new(Button {
                text: Some("Save Query".to_owned()),
                icon: Some(Icon::new("fa-bookmark")),
                color: Some("grey"),
                ..Button::link(format!("/search/edit/key/{key}/"))
            }),
        }
    } else {
        Control::Submit {
            value: "Search".to_owned(),
        }
    });
    Ok(controls)
}

/// The empty tokenizers of the people and projects constraints (a saved
/// query with values goes to PHP).
fn people_tokenizers() -> impl Iterator<Item = Control> {
    [
        (
            "Authors",
            "authorPHIDs",
            "PhabricatorPeopleUserFunctionDatasource",
            "Type a username or function...",
        ),
        (
            "Owners",
            "ownerPHIDs",
            "PhabricatorPeopleOwnerDatasource",
            "Type a username or function...",
        ),
        (
            "Subscribers",
            "subscriberPHIDs",
            "PhabricatorMetaMTAMailableFunctionDatasource",
            "Type a username, project, mailing list, package, or function...",
        ),
        (
            "Tags",
            "projectPHIDs",
            "PhabricatorProjectDatasource",
            "Type a project name...",
        ),
    ]
    .into_iter()
    .map(
        |(label, name, datasource, placeholder)| Control::Tokenizer {
            label: label.to_owned(),
            name: name.to_owned(),
            datasource: datasource.to_owned(),
            placeholder: placeholder.to_owned(),
            tokens: Vec::new(),
        },
    )
}

/// The `offset` of a query string, the only parameter the page reads.
fn offset(query: Option<&str>) -> Result<usize, PageError> {
    let Some(query) = query.filter(|query| !query.is_empty()) else {
        return Ok(0);
    };
    let mut offset = None;
    for (name, value) in form_urlencoded::parse(query.as_bytes()) {
        match name.as_ref() {
            "offset" if offset.is_none() => offset = Some(value.into_owned()),
            _ => return Err(PageError::Fallback("a search query string")),
        }
    }
    let offset = offset.unwrap_or_default();
    // `getInt()`, of the digits PHP accepts as is.
    if offset.is_empty() || !offset.bytes().all(|byte| byte.is_ascii_digit()) || offset.len() > 9 {
        return Err(PageError::Fallback("an unusual search offset"));
    }
    offset
        .parse()
        .map_err(|_| PageError::Fallback("an unusual search offset"))
}

/// `PHUIPagerView::render()`'s links: label, URI and whether it is the
/// current page.
pub(crate) fn pager_links(
    path: &str,
    offset: usize,
    page_size: usize,
    has_more: bool,
) -> Vec<(String, String, bool)> {
    pager_links_on((path, &[]), offset, page_size, has_more)
}

/// [`pager_links()`] of a page whose request URI has other parameters
/// (`getRequestURI()`, decoded): each link removes `offset` and appends
/// it again but on the first page (`replaceQueryParam()`,
/// `removeQueryParam()`), and `PhutilURI` writes them back with
/// `rawurlencode()`.
fn pager_links_on(
    (path, parameters): (&str, &[(String, String)]),
    offset: usize,
    page_size: usize,
    has_more: bool,
) -> Vec<(String, String, bool)> {
    let page = offset / page_size;
    let count = offset + page_size + usize::from(has_more);
    let last = count.div_ceil(page_size).saturating_sub(1);
    let near = 2;
    let page_i = i64::try_from(page).unwrap_or_default();
    let last_i = i64::try_from(last).unwrap_or_default();
    let mut min = page_i - near;
    let mut max = page_i + near;
    if max - min > last_i {
        max = min + last_i;
        if max == min {
            return Vec::new();
        }
    }
    if min < 0 {
        max -= min;
        min = 0;
    }
    if max > last_i {
        min -= max - last_i;
        max = last_i;
    }
    let uri = |index: i64| {
        let mut pairs: Vec<String> = parameters
            .iter()
            .filter(|(key, _)| key != "offset")
            .map(|(key, value)| {
                format!(
                    "{}={}",
                    phab_auth::oauth::rawurlencode(key),
                    phab_auth::oauth::rawurlencode(value)
                )
            })
            .collect();
        if index != 0 {
            pairs.push(format!(
                "offset={}",
                index * i64::try_from(page_size).unwrap_or_default()
            ));
        }
        if pairs.is_empty() {
            path.to_owned()
        } else {
            format!("{path}?{}", pairs.join("&"))
        }
    };
    let mut links = Vec::new();
    if min > 0 {
        links.push(("First".to_owned(), uri(0), false));
    }
    if page_i > 0 {
        links.push(("Prev".to_owned(), uri(page_i - 1), false));
    }
    for index in min..=max {
        links.push(((index + 1).to_string(), uri(index), index == page_i));
    }
    if page_i < last_i && last_i > 0 {
        links.push(("Next".to_owned(), uri(page_i + 1), false));
    }
    if max < last_i - 1 {
        links.push(("Last".to_owned(), uri(last_i), false));
    }
    links
}

/// `GET /search/query/<key>/`.
pub(crate) async fn query<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    style: Style,
    headers: HeaderMap,
    Path(key): Path<String>,
    RawQuery(raw): RawQuery,
    uri: Uri,
) -> Result<Response, PageError> {
    // A logged-out visitor: the Phabricator style only.
    if style != Style::Phabricator {
        viewer.require_logged_in()?;
    }
    if key == "advanced" {
        if style != Style::Phabricator {
            return Err(PageError::Fallback("the fulltext search form"));
        }
        // A key no saved query has is PHP's 404, which a logged-out
        // visitor gets as users do (`wip/system-tail-5`).
        return crate::error_pages::shown_to_visitors(
            render_advanced(state.as_ref(), &viewer, &headers, raw.as_deref()).await,
        );
    }
    // `wip/search-tail-6`: the "Saved Queries" page (`processEditRequest()`),
    // which Rust answered as a saved query no one has (a 404).
    if key == "edit" {
        if style != Style::Phabricator {
            return Err(PageError::Fallback("the fulltext search's saved queries"));
        }
        return search_page::manage_page(
            state.as_ref(),
            &viewer,
            &headers,
            &ENGINE,
            (raw.as_deref(), Vec::new()),
        )
        .await;
    }
    if style != Style::Phabricator {
        return render_modern(state.as_ref(), &viewer, (&key, raw.as_deref()), &uri).await;
    }
    crate::error_pages::shown_to_visitors(
        render(
            state.as_ref(),
            &viewer,
            &headers,
            uri.path(),
            &key,
            raw.as_deref(),
        )
        .await,
    )
}

/// `renderResultList()`: the results and the rendered "Searched For"
/// tags, which `pht()` renders before the page.
fn result_list(
    items: &[Item],
    tokens: &[Token],
    resources: &mut Resources,
) -> Result<(ObjectList, Option<String>), PageError> {
    let mut list_items = Vec::new();
    for item in items {
        resources.require("phabricator-search-results-css");
        let mut object = ObjectItem {
            header: item.full_name.clone(),
            header_html: Some(embolden(&item.full_name, tokens)?),
            href: Some(item.uri.clone()),
            image_uri: item.image_uri.clone(),
            ..ObjectItem::default()
        };
        object
            .attributes
            .push(Attribute::Html(escape(item.type_name)));
        if item.closed {
            object.disabled = true;
            object.attributes.push(Attribute::Html("Closed".to_owned()));
        }
        list_items.push(object);
    }
    let mut tags = Vec::new();
    if !tokens.is_empty() {
        resources.require("phabricator-search-results-css");
        for token in tokens {
            let tag = token_tag(token);
            if !tag.view.sigils.is_empty() {
                resources.init_behavior("phabricator-tooltips");
            }
            tags.push(tag);
        }
    }
    let tags_html: Option<String> =
        (!tags.is_empty()).then(|| tags.iter().map(|tag| tag.render(resources)).collect());
    let list = ObjectList {
        items: list_items,
        no_data: Some("No results found for this query.".to_owned()),
        ..ObjectList::default()
    };
    Ok((list, tags_html))
}

/// What a results page shows, in either style: the query, its results
/// and the terms searched for.
struct Results {
    saved: SavedQuery,
    /// The builtin query's title.
    builtin: Option<&'static str>,
    items: Vec<Item>,
    has_more: bool,
    tokens: Vec<Token>,
    offset: usize,
    page_size: usize,
    /// PHP's "Query Errors": the compiler's message of a query it rejects,
    /// which runs nothing.
    errors: Vec<String>,
}

impl Results {
    /// Runs the query `key`, a builtin or a saved query, at the offset
    /// of the query string.
    async fn load<S: WebState>(
        state: &S,
        viewer: &WebUser,
        key: &str,
        raw: Option<&str>,
    ) -> Result<Self, PageError> {
        let offset = offset(raw)?;
        Self::check(state, viewer).await?;
        let (saved, builtin) = match ENGINE.builtin(Some(key)) {
            Some((builtin_key, title)) => (builtin_saved(builtin_key), Some(title)),
            None => (
                SavedQuery::load(state, viewer, ENGINE_CLASS, key).await?,
                None,
            ),
        };
        Self::run(state, viewer, saved, builtin, offset).await
    }

    /// What every results page leaves to PHP before running a query: the
    /// application, and viewers with named or pinned queries (whose
    /// navigation lists them).
    async fn check<S: WebState>(state: &S, viewer: &WebUser) -> Result<(), PageError> {
        viewer
            .require_application(state, ENGINE.application.class)
            .await?;
        if phab_app_harbormaster::web::has_named_queries(
            state.database(),
            &viewer.user.phid,
            ENGINE_CLASS,
        )
        .await?
            || ENGINE.has_pinned_queries(state, viewer).await?
        {
            return Err(PageError::Fallback("saved search queries"));
        }
        Ok(())
    }

    /// Runs `saved` at `offset`.
    async fn run<S: WebState>(
        state: &S,
        viewer: &WebUser,
        saved: SavedQuery,
        builtin: Option<&'static str>,
        offset: usize,
    ) -> Result<Self, PageError> {
        let search = Search::from_saved(&saved)?;
        let page_size = saved.page_size();
        if let Some(error) = search.syntax_error {
            // `newResultSet()` rethrows the compiler's exception, which the
            // controller catches: no results.
            return Ok(Self {
                saved,
                builtin,
                items: Vec::new(),
                has_more: false,
                tokens: Vec::new(),
                offset,
                page_size,
                errors: vec![error],
            });
        }
        let mut items = document_query(state, viewer, &search, offset, page_size + 1).await?;
        let has_more = items.len() > page_size;
        items.truncate(page_size);
        let tokens: Vec<Token> = search
            .constraint
            .as_ref()
            .map(|constraint| constraint.tokens().to_vec())
            .unwrap_or_default();
        Ok(Self {
            saved,
            builtin,
            items,
            has_more,
            tokens,
            offset,
            page_size,
            errors: Vec::new(),
        })
    }
}

/// The results page of the query `key` in the modern style: the same
/// query and results ([`Results::load()`]), the results as a list with
/// the terms of the query in bold, and the offset pager's links.
async fn render_modern<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (key, raw): (&str, Option<&str>),
    uri: &Uri,
) -> Result<Response, PageError> {
    let results = Results::load(state, viewer, key, raw).await?;
    if !results.errors.is_empty() {
        return Err(PageError::Fallback("a query PHP's compiler rejects"));
    }
    let mut html = String::new();
    if !results.tokens.is_empty() {
        html.push_str("<p class=\"fulltext-tokens\">Searched For:");
        for token in &results.tokens {
            let tag = token_tag(token);
            write!(html, " <span class=\"tag\">{}</span>", escape(&tag.name))
                .map_err(|error| PageError::Internal(Box::new(error)))?;
        }
        html.push_str("</p>");
    }
    if results.items.is_empty() {
        html.push_str("<p class=\"muted\">No results found for this query.</p>");
    } else {
        html.push_str("<ul class=\"hm-list\">");
        for item in &results.items {
            write!(
                html,
                "<li{}><p class=\"hm-item\"><a href=\"{}\">{}</a></p>\
                 <p class=\"hm-attribute muted\">{}{}</p></li>",
                if item.closed {
                    " class=\"hm-disabled\""
                } else {
                    ""
                },
                escape(&item.uri),
                embolden(&item.full_name, &results.tokens)?,
                escape(item.type_name),
                if item.closed { " \u{b7} Closed" } else { "" },
            )
            .map_err(|error| PageError::Internal(Box::new(error)))?;
        }
        html.push_str("</ul>");
    }
    if results.offset > 0 || results.has_more {
        let links = pager_links(
            uri.path(),
            results.offset,
            results.page_size,
            results.has_more,
        );
        if !links.is_empty() {
            html.push_str("<nav class=\"pager\" aria-label=\"Pages\">");
            for (label, href, current) in links {
                if current {
                    write!(
                        html,
                        " <strong aria-current=\"page\">{}</strong>",
                        escape(&label)
                    )
                } else {
                    write!(
                        html,
                        " <a href=\"{}\">{}</a>",
                        escape(&href),
                        escape(&label)
                    )
                }
                .map_err(|error| PageError::Internal(Box::new(error)))?;
            }
            html.push_str("</nav>");
        }
    }
    let title = results.builtin.unwrap_or("Search Results");
    let nav = crate::search_engines::FULLTEXT
        .iter()
        .map(|(builtin, name)| {
            Link::new(*name, format!("/search/query/{builtin}/"))
                .inactive(results.saved.key == *builtin)
        })
        .collect();
    Ok(PageBuilder::new(title)
        .icon("fa-search")
        .nav(nav)
        .section(Section::untitled(Body::Html(html)))
        .build(state, viewer, uri)
        .into_response())
}

/// `GET /search/` without a query string: the viewer's default query
/// (`getDefaultQueryKey()`), the first builtin one, "All Documents", for a
/// viewer without named or pinned queries ([`Results::load()`] leaves the
/// others to PHP), at `/search/`.
pub(crate) async fn default_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
) -> Result<Response, PageError> {
    let (key, _) = ENGINE
        .builtin(None)
        .ok_or(PageError::Fallback("the search page"))?;
    render(state, viewer, headers, ENGINE.base, key, None).await
}

/// `GET /search/?query=...` which isn't a jump: `processSearchRequest()`
/// without a query key and with query data builds the query from the
/// request (`buildSavedQueryFromRequest()`: the query, every list
/// empty), saves it (`saveQuery()`, a repeated search keeps its row) and
/// shows its results at `/search/`, the controller's own key unset ("Edit
/// Query" opens the empty advanced form) and the pager keeping the
/// request's parameters. `parameters` are the request's, decoded, in
/// order (`query`, `offset` and `jump` only, checked by the caller).
/// Everything Rust leaves to PHP is checked before the query is saved:
/// the query is run, and the page's frame loaded, first.
pub(crate) async fn from_request<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    query: &str,
    parameters: &[(String, String)],
) -> Result<Response, PageError> {
    let offset_raw = parameters
        .iter()
        .filter(|(key, _)| key == "offset")
        .map(|(key, value)| {
            form_urlencoded::Serializer::new(String::new())
                .append_pair(key, value)
                .finish()
        })
        .collect::<Vec<_>>()
        .join("&");
    let offset = offset((!offset_raw.is_empty()).then_some(offset_raw.as_str()))?;
    Results::check(state, viewer).await?;
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    let mut map = serde_json::Map::new();
    map.insert(
        "query".to_owned(),
        serde_json::Value::String(query.to_owned()),
    );
    for list in [
        "statuses",
        "types",
        "authorPHIDs",
        "ownerPHIDs",
        "subscriberPHIDs",
        "projectPHIDs",
    ] {
        map.insert(list.to_owned(), serde_json::json!([]));
    }
    let key = crate::saved_query_store::query_key(ENGINE_CLASS, &map).ok_or(
        PageError::Fallback("saved query parameters Rust doesn't serialize"),
    )?;
    let saved = SavedQuery {
        key,
        parameters: map,
    };
    let results = Results::run(state, viewer, saved, None, offset).await?;
    let frame = search_page::Frame::load(state, viewer, headers).await?;
    let saved_key = crate::saved_query_store::save(
        state.database(),
        ENGINE_CLASS,
        &results.saved.parameters,
        None,
        state.now(),
    )
    .await?;
    debug_assert_eq!(saved_key, results.saved.key);
    render_results(
        state,
        viewer,
        headers,
        (ENGINE.base, parameters),
        results,
        &frame,
        true,
    )
}

/// `buildSavedQueryFromBuiltin()`: the builtin query `key`'s parameters.
fn builtin_saved(key: &str) -> SavedQuery {
    let mut saved = SavedQuery::empty();
    key.clone_into(&mut saved.key);
    if key == "open" {
        saved
            .parameters
            .insert("statuses".to_owned(), serde_json::json!(["open"]));
    }
    saved
}

/// `/search/query/advanced/`: the form alone (`$run_query` is false), of
/// the saved query `?query=` names, or of the empty query, which PHP saves
/// first (`buildSavedQueryFromRequest()` of an empty request); of a
/// builtin query, the page of the named query with its form hidden. The
/// advanced search of named queries, viewers with named or pinned queries
/// (whose navigation lists them) and saved queries the results page leaves
/// to PHP are PHP's.
async fn render_advanced<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    query: Option<&str>,
) -> Result<Response, PageError> {
    let edited = crate::search_form::edited_key(query)?;
    viewer
        .require_application(state, ENGINE.application.class)
        .await?;
    if phab_app_harbormaster::web::has_named_queries(
        state.database(),
        &viewer.user.phid,
        ENGINE_CLASS,
    )
    .await?
        || ENGINE.has_pinned_queries(state, viewer).await?
    {
        return Err(PageError::Fallback("saved search queries"));
    }
    let key = match edited {
        Some(key) if ENGINE.builtin(Some(&key)).is_some() => {
            // The builtin query as the viewer's named query, its form
            // hidden behind "Edit Query" (`wip/system-tail-5`).
            let builtin = ENGINE
                .builtin(Some(&key))
                .map_or(key.as_str(), |builtin| builtin.0);
            let built = controls(&builtin_saved(builtin), builtin, false)?;
            let builtin_controls = move |_: &str| built.clone();
            return crate::diffusion::search::builtin_advanced(
                state,
                viewer,
                (headers, "/search/query/advanced/"),
                &ENGINE,
                builtin,
                crate::diffusion::search::Advanced {
                    empty: serde_json::Map::new(),
                    controls: Vec::new(),
                    builtin_controls: Some(&builtin_controls),
                    crumb_actions: Vec::new(),
                    navigation: Vec::new(),
                },
            )
            .await;
        }
        Some(key) => key,
        None => {
            if state.config().is_read_only() {
                return Err(PageError::Fallback("writes on a read-only install"));
            }
            let mut parameters = serde_json::Map::new();
            // `getStr('query')` of an empty request is `null`.
            parameters.insert("query".to_owned(), serde_json::Value::Null);
            for list in [
                "statuses",
                "types",
                "authorPHIDs",
                "ownerPHIDs",
                "subscriberPHIDs",
                "projectPHIDs",
            ] {
                parameters.insert(list.to_owned(), serde_json::json!([]));
            }
            crate::saved_query_store::save(
                state.database(),
                ENGINE_CLASS,
                &parameters,
                None,
                state.now(),
            )
            .await?
        }
    };
    let saved = SavedQuery::load_any(state, ENGINE_CLASS, &key).await?;
    // What the results page leaves to PHP (constraints the form can't
    // show), though the query doesn't run.
    Search::from_saved(&saved)?;
    let frame = search_page::Frame::load(state, viewer, headers).await?;
    let query = search_page::Query {
        key: "advanced",
        title: "Advanced Search",
        controls: controls(&saved, &key, false)?,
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
        "/search/query/advanced/",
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

/// The results page of the query `key`, a builtin or a saved query.
async fn render<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    path: &str,
    key: &str,
    raw: Option<&str>,
) -> Result<Response, PageError> {
    let results = Results::load(state, viewer, key, raw).await?;
    let frame = search_page::Frame::load(state, viewer, headers).await?;
    render_results(state, viewer, headers, (path, &[]), results, &frame, false)
}

/// The results page of `results` at `path`, whose request URI has the
/// other `parameters` (the pager keeps them); `from_request` for a query
/// built from the request, which the controller saved without a key.
fn render_results<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    (path, parameters): (&str, &[(String, String)]),
    results: Results,
    frame: &search_page::Frame,
    from_request: bool,
) -> Result<Response, PageError> {
    let Results {
        saved,
        builtin,
        items,
        has_more,
        tokens,
        offset,
        page_size,
        errors,
    } = results;
    let key = saved.key.clone();
    let key = key.as_str();
    // `renderResultList()`, before the page renders.
    let mut resources = Resources::new(0);
    let (list, tags_html) = result_list(&items, &tokens, &mut resources)?;
    let pager = (offset > 0 || has_more)
        .then(|| pager_links_on((path, parameters), offset, page_size, has_more));

    let query = search_page::Query {
        key: builtin.map_or("", |_| ENGINE.builtin(Some(key)).map_or("", |(key, _)| key)),
        title: builtin.unwrap_or("Advanced Search"),
        // `$user->isLoggedIn()`: visitors get no "Save Query".
        controls: controls(&saved, key, builtin.is_none() && !viewer.is_anonymous())?,
        crumb_actions: Vec::new(),
        result_actions: Vec::new(),
        table: false,
        new_user: false,
        application_menu: None,
        pager: None,
        results: Box::new(move |resources: &mut Resources| {
            let mut html = String::new();
            if let Some(rendered) = &tags_html {
                html.push_str(&div(
                    "phui-fulltext-tokens",
                    &format!("Searched For: {rendered}"),
                ));
            }
            html.push_str(&list.render(resources));
            html
        }),
    };
    search_page::render_saved(
        state,
        viewer,
        headers,
        path,
        &ENGINE,
        frame,
        resources,
        query,
        search_page::Saved {
            key: (builtin.is_none()).then(|| key.to_owned()),
            offset_pager: pager,
            from_request,
            query_errors: errors,
            ..search_page::Saved::default()
        },
    )
}

#[cfg(test)]
mod tests {
    use phab_app_search::compiler;

    use super::*;

    #[test]
    fn quotes_like_preg_quote() {
        assert_eq!(preg_quote("a.b-c#d/e:f"), "a\\.b\\-c\\#d\\/e\\:f");
    }

    #[test]
    fn emboldens_words_of_the_query() {
        let tokens = compiler::new_tokens("test ~ash", true).unwrap();
        assert_eq!(
            embolden("Conduit Test User & crashes", &tokens).unwrap(),
            "Conduit <strong>Test</strong> User &amp; cr<strong>ash</strong>es"
        );
        let tokens = compiler::new_tokens("-test", true).unwrap();
        assert_eq!(embolden("a test", &tokens).unwrap(), "a test");
    }

    #[test]
    fn pages_like_the_offset_pager() {
        let labels = |links: Vec<(String, String, bool)>| {
            links
                .into_iter()
                .map(|(label, uri, current)| format!("{label}:{uri}:{current}"))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            labels(pager_links("/s/", 0, 100, true)),
            [
                "1:/s/:true",
                "2:/s/?offset=100:false",
                "Next:/s/?offset=100:false"
            ]
        );
        assert_eq!(
            labels(pager_links("/s/", 100, 100, false)),
            ["Prev:/s/:false", "1:/s/:false", "2:/s/?offset=100:true"]
        );
    }
}
