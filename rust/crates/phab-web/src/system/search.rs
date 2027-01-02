//! `/search/?query=...` (`PhabricatorSearchController`), the header's
//! search box: the jumps of `PhabricatorDatasourceEngine::newJumpURI()`
//! to applications and to revisions by monogram. A query which isn't a
//! jump is a fulltext search: its query is saved and its results shown at
//! `/search/` (`fulltext::from_request()`); queries which might be jumps
//! Rust doesn't make go to PHP first, as for the posts below.
//!
//! The header's form posts the query with `search:primary`: Rust jumps as
//! above, or saves the query of the scope the viewer picked (a
//! `search_savedquery` row of `PhabricatorSearchApplicationSearchEngine`)
//! and redirects to its results, which PHP shows. Queries which might be
//! jumps Rust doesn't make (other monograms, `s` with an argument, object
//! names, URIs of the install) go to PHP before anything
//! is written, as do posts which aren't the header's (without
//! `search:primary`, with `jump=no`) and invalid CSRF tokens (PHP saves
//! the query without checking one).
//!
//! `/search/handle/<phid>/` (`PhabricatorSearchHandleController`), the
//! properties of an object's handle, for users, projects, revisions,
//! diffs, files, Herald rules, commits and repositories the viewer can see; PHP shows the other handles, and the dialog its pages
//! open as a workflow. The handle's icon and tag, which PHP renders with
//! its own views, are left out.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::{IntoResponse, Response};
use phab_core::{Phid, PhidType};
use phab_db::{DbError, rows};
use serde_json::{Map, Value, json};

use super::{Body, Link, PageBuilder, Property, Section};
use crate::error::PageError;
use crate::harbormaster::{self, Scope};
use crate::login::request::LoginRequest;
use crate::state::WebState;
use crate::viewer::WebUser;

/// `PhabricatorSearchApplication`.
pub(crate) const APPLICATION: &str = "PhabricatorSearchApplication";

/// The jumps of `PhabricatorMonogramDatasourceEngineExtension` and
/// `DiffusionDatasourceEngineExtension` to applications.
fn application_jump(query: &str) -> Option<&'static str> {
    Some(match query.to_ascii_lowercase().as_str() {
        "f" => "/feed/",
        "d" => "/differential/",
        "r" => "/diffusion/",
        "a" => "/diffusion/commit/",
        _ => return None,
    })
}

/// `D123` (`DifferentialRevisionPHIDType::canLoadNamedObject()`).
pub(crate) fn revision_id(query: &str) -> Option<i64> {
    let digits = query.strip_prefix(['D', 'd'])?;
    if digits.is_empty() || digits.starts_with('0') || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// What a revision's monogram jumps to.
enum RevisionJump {
    /// The revision's page.
    To(String),
    /// No revision has this ID: the query is a fulltext search.
    Missing,
    /// A revision whose handle has no URI.
    Unknown,
}

/// The jump of a revision's monogram, if the viewer sees it.
async fn revision_jump<S: WebState>(
    state: &S,
    viewer: &WebUser,
    id: i64,
) -> Result<RevisionJump, PageError> {
    let revisions =
        phab_app_differential::storage::load_revisions_by_id(state.database(), &[id]).await?;
    // `PhabricatorObjectQuery` loads the revisions the viewer sees: the
    // others are no jump, a fulltext search.
    let visible = phab_app_differential::storage::visible_revisions(
        state.database(),
        state.config(),
        &viewer.user.viewer(),
        revisions,
        state.now(),
    )
    .await
    .map_err(|error| PageError::Internal(Box::new(error)))?;
    let Some(revision) = visible.first() else {
        return Ok(RevisionJump::Missing);
    };
    let phid: Phid = revision.phid.clone();
    let handles = harbormaster::load_handles(
        state,
        &Scope::new(state, viewer),
        std::slice::from_ref(&phid),
    )
    .await?;
    Ok(match harbormaster::handle(&handles, &phid).uri.clone() {
        Some(uri) => RevisionJump::To(uri),
        None => RevisionJump::Unknown,
    })
}

/// `GET /search/`: its jumps, as PHP's `AphrontRedirectResponse`.
pub(crate) async fn search<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    style: crate::style::Style,
    uri: Uri,
    headers: HeaderMap,
) -> Result<Response, PageError> {
    viewer.require_application(&*state, APPLICATION).await?;
    let raw = uri.query().map(str::to_owned);
    // No query data at all: the default query's results
    // (`processSearchRequest()` without a query key).
    if raw.is_none() && style == crate::style::Style::Phabricator {
        return super::fulltext::default_page(state.as_ref(), &viewer, &headers).await;
    }
    let request = LoginRequest::new(Method::GET, uri, headers.clone(), &Bytes::new());
    let config = state.config();
    // The request's parameters, decoded, in order (`getRequestURI()`'s,
    // which the results' pager keeps): the query, the pager's offset and
    // the results form's `jump`, each once.
    let mut parameters: Vec<(String, String)> = Vec::new();
    for (name, value) in form_urlencoded::parse(raw.unwrap_or_default().as_bytes()) {
        if !matches!(name.as_ref(), "query" | "offset" | "jump")
            || parameters.iter().any(|(seen, _)| *seen == name)
        {
            return Err(PageError::Fallback("a search with options"));
        }
        if value.contains('\u{fffd}') {
            return Err(PageError::Fallback("parameters which aren't UTF-8"));
        }
        parameters.push((name.into_owned(), value.into_owned()));
    }
    let find = |key: &str| {
        parameters
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.as_str())
    };
    // Query data without a query (`?offset=`, `?jump=`) saves a query
    // whose text is `null`: PHP's.
    let query = find("query")
        .ok_or(PageError::Fallback("the search page"))?
        .to_owned();
    // `getStr()` folds CR and CRLF into LF; control characters are odd.
    if query.bytes().any(|byte| byte < 0x20 || byte == 0x7f) {
        return Err(PageError::Fallback("unusual search parameters"));
    }
    if find("jump") != Some("no") && !query.is_empty() {
        if let Some(uri) = application_jump(&query) {
            return Ok(request.redirect(config, uri));
        }
        if let Some(id) = revision_id(&query) {
            match revision_jump(state.as_ref(), &viewer, id).await? {
                RevisionJump::To(uri) => return Ok(request.redirect(config, &uri)),
                RevisionJump::Missing => {}
                RevisionJump::Unknown => {
                    return Err(PageError::Fallback(
                        "monograms of objects Rust doesn't jump to",
                    ));
                }
            }
        } else if is_object_name(&query) {
            if let Some(uri) =
                crate::datasource::object_jump(state.as_ref(), &viewer, &query).await?
            {
                return Ok(request.redirect(config, &uri));
            }
        } else if let Some(uri) = extension_jump(state.as_ref(), &viewer, &query).await? {
            return Ok(request.redirect(config, &uri));
        } else if let Some(jump) = commit_jump(state.as_ref(), &viewer, &query).await? {
            if let Some(uri) = jump {
                return Ok(request.redirect(config, &uri));
            }
        } else if phid_without_object(state.as_ref(), &query).await? {
            // A PHID no object has: no jump, a fulltext search.
        } else if might_jump(&query) {
            return Err(PageError::Fallback("searches which might be jumps"));
        }
    }
    if style != crate::style::Style::Phabricator {
        return Err(PageError::Fallback("a fulltext search"));
    }
    super::fulltext::from_request(state.as_ref(), &viewer, &headers, &query, &parameters).await
}

/// The tables of the PHID types whose objects [`phid_without_object()`]
/// looks up, by type.
const PHID_TABLES: &[(&str, &str, &str)] = &[
    ("USER", "user", "user"),
    ("DREV", "differential", "differential_revision"),
    ("PROJ", "project", "project"),
    ("FILE", "file", "file"),
    ("HRUL", "herald", "herald_rule"),
];

/// Whether `query` is a PHID (`PhabricatorObjectQuery::withNames()` takes
/// any name starting with `PHID-` as one) of a type PHP has whose table
/// has no row with it: `PhabricatorMonogramDatasourceEngineExtension`
/// finds no object and no other extension's rule matches, so PHP searches
/// the text. PHIDs of objects which exist (the viewer may or may not see
/// them) and of other types stay PHP's ([`might_jump()`]).
async fn phid_without_object<S: WebState>(state: &S, query: &str) -> Result<bool, PageError> {
    let Some(kind) = query
        .strip_prefix("PHID-")
        .and_then(|rest| rest.get(..5))
        .and_then(|kind| kind.strip_suffix('-'))
    else {
        return Ok(false);
    };
    let Some((_, database, table)) = PHID_TABLES.iter().find(|(known, _, _)| *known == kind) else {
        return Ok(false);
    };
    let database_handle = state.database();
    let sql = format!(
        "SELECT 1 FROM {} WHERE phid = ? LIMIT 1",
        database_handle.table(database, table)
    );
    let found = phab_db::sqlx::query(&sql)
        .bind(query)
        .fetch_optional(database_handle.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    Ok(found.is_none())
}

/// Whether only `PhabricatorMonogramDatasourceEngineExtension` might jump
/// for `query`, to the object it names, and Rust looks the name up:
/// `@user`, `#project`, `rCALLSIGN`, `R12`, and the monograms of spaces,
/// events, buildables, Herald rules, files and panels (`S1`, `E1`, `B1`,
/// `H1`, `F1`, `W1`). No other extension's rule matches these (they don't
/// start with `p`, `r`, `s` or `u` and a space, and aren't URIs).
fn is_object_name(query: &str) -> bool {
    let bytes = query.as_bytes();
    if bytes.iter().any(|byte| *byte < 0x20 || *byte == 0x7f)
        || query.contains("://")
        || query.starts_with("//")
    {
        return false;
    }
    match bytes {
        [b'@' | b'#', rest @ ..] => !rest.is_empty(),
        [b'r', rest @ ..] => !rest.is_empty() && rest.iter().all(u8::is_ascii_uppercase),
        [b'R' | b'S' | b's' | b'E' | b'e', b'1'..=b'9', rest @ ..] => {
            rest.iter().all(u8::is_ascii_digit)
        }
        [b'B' | b'b' | b'H' | b'h' | b'W' | b'w' | b'F', rest @ ..] => {
            rest.iter().all(u8::is_ascii_digit) && rest.iter().any(|byte| *byte != b'0')
        }
        _ => false,
    }
}

/// `PhabricatorSearchApplicationSearchEngine`.
const SEARCH_ENGINE: &str = "PhabricatorSearchApplicationSearchEngine";

/// `PhabricatorSearchController::SCOPE_CURRENT_APPLICATION`.
const SCOPE_CURRENT_APPLICATION: &str = "application";

/// Whether PCRE's `\s` matches `byte`.
fn is_pcre_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r')
}

/// `^<letter>\s+(.+)\z` (case-insensitive) of a query without control
/// characters: the text after the letter and its spaces (the last space
/// when nothing else follows, as the regular expression backtracks).
fn after_prefix(query: &str, letter: u8) -> Option<&str> {
    let bytes = query.as_bytes();
    if !bytes.first()?.eq_ignore_ascii_case(&letter) {
        return None;
    }
    let spaces = bytes[1..]
        .iter()
        .take_while(|byte| is_pcre_space(**byte))
        .count();
    match (spaces, &query[1 + spaces..]) {
        (0, _) => None,
        (_, rest) if !rest.is_empty() => Some(rest),
        (1, _) => None,
        (_, _) => Some(&query[spaces..]),
    }
}

/// What a project search of the jump (`p <text>`) finds: the project's
/// page when it finds one project, else the project search
/// (`ProjectDatasourceEngineExtension`), through `project.search`'s
/// Ferret constraint.
async fn project_jump<S: WebState>(
    state: &S,
    viewer: &WebUser,
    raw: &str,
) -> Result<String, PageError> {
    use phab_conduit::Method as _;

    let search = format!(
        "/project/?order=relevance&query={}#R",
        crate::diffusion::uri::escape(raw)
    );
    // `PhabricatorProjectQuery` finds nothing for a viewer who can't use
    // Projects (`canViewerUseQueryApplication()`): the search, not a
    // project's page, even if the project itself is public.
    if !viewer
        .can_see_applications(state, &["PhabricatorProjectApplication"])
        .await?[0]
    {
        return Ok(search);
    }
    let context = crate::web_edit::context(state);
    let mut params = Map::new();
    params.insert("constraints".to_owned(), json!({"query": raw}));
    params.insert("limit".to_owned(), json!(2));
    let request = crate::web_edit::request(state, &context, viewer, params);
    let found = phab_app_project::search::ProjectSearch
        .execute(&request)
        .await
        .map_err(|_| PageError::Fallback("project searches Rust doesn't run"))?;
    let data = found
        .get("data")
        .and_then(Value::as_array)
        .ok_or(PageError::Fallback("project searches Rust doesn't run"))?;
    if let [project] = data.as_slice() {
        let id = project
            .get("id")
            .and_then(Value::as_i64)
            .ok_or(PageError::Fallback("project searches Rust doesn't run"))?;
        return Ok(format!("/project/view/{id}/"));
    }
    Ok(search)
}

/// The jump of `DiffusionDatasourceEngineExtension` for `r <text>`: the
/// one repository whose Ferret index matches the text (`getURI()`), or
/// the repository search when none or several do, or when the viewer
/// can't use Diffusion (`PhabricatorRepositoryQuery` then finds nothing).
/// Texts PHP's compiler rejects (an exception page) are PHP's.
async fn repository_jump<S: WebState>(
    state: &S,
    viewer: &WebUser,
    raw: &str,
) -> Result<String, PageError> {
    use phab_conduit::Method as _;

    let search = format!(
        "/diffusion/?order=relevance&query={}#R",
        crate::diffusion::uri::escape(raw)
    );
    if !viewer
        .can_see_applications(state, &["PhabricatorDiffusionApplication"])
        .await?[0]
    {
        return Ok(search);
    }
    let context = crate::web_edit::context(state);
    let mut params = Map::new();
    params.insert("constraints".to_owned(), json!({"query": raw}));
    params.insert("limit".to_owned(), json!(2));
    let request = crate::web_edit::request(state, &context, viewer, params);
    let unsupported = || PageError::Fallback("repository searches Rust doesn't run");
    let found = phab_app_diffusion::repository_search::RepositorySearch
        .execute(&request)
        .await
        .map_err(|_| unsupported())?;
    let data = found
        .get("data")
        .and_then(Value::as_array)
        .ok_or_else(unsupported)?;
    if let [repository] = data.as_slice() {
        let fields = repository.get("fields").ok_or_else(unsupported)?;
        let text = |key: &str| {
            fields
                .get(key)
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
        };
        // `PhabricatorRepository::getURI()`.
        if let Some(short_name) = text("shortName") {
            return Ok(format!("/source/{short_name}/"));
        }
        if let Some(callsign) = text("callsign") {
            return Ok(format!("/diffusion/{callsign}/"));
        }
        let id = repository
            .get("id")
            .and_then(Value::as_i64)
            .ok_or_else(unsupported)?;
        return Ok(format!("/diffusion/{id}/"));
    }
    Ok(search)
}

/// The jumps of `PhabricatorPeopleDatasourceEngineExtension` (`u`, `u
/// <name>`), `ProjectDatasourceEngineExtension` (`p`, which PHP sends
/// to Diffusion, `p <text>`) and `DiffusionDatasourceEngineExtension`
/// (`r <text>`), for queries without control characters; no other
/// extension's rule matches them.
async fn extension_jump<S: WebState>(
    state: &S,
    viewer: &WebUser,
    query: &str,
) -> Result<Option<String>, PageError> {
    if query.bytes().any(|byte| byte < 0x20 || byte == 0x7f) {
        return Ok(None);
    }
    match query.to_ascii_lowercase().as_str() {
        "u" => return Ok(Some("/people/".to_owned())),
        "p" => return Ok(Some("/diffusion/".to_owned())),
        _ => {}
    }
    if let Some(name) = after_prefix(query, b'u') {
        return Ok(Some(format!("/p/{}/", crate::diffusion::uri::escape(name))));
    }
    if let Some(raw) = after_prefix(query, b'p') {
        return Ok(Some(project_jump(state, viewer, raw).await?));
    }
    if let Some(raw) = after_prefix(query, b'r') {
        return Ok(Some(repository_jump(state, viewer, raw).await?));
    }
    Ok(None)
}

/// The jump of an unqualified commit hash (`[a-f0-9]{7,40}`,
/// `PhabricatorMonogramDatasourceEngineExtension` through
/// `PhabricatorObjectQuery::withNames()`): `None` for other queries;
/// otherwise the URI of the one commit whose identifier starts with it
/// among those of repositories the viewer sees (`DiffusionCommitQuery`'s
/// identifier map, which drops the ambiguous names), or no jump when
/// there are none or several, or when the viewer can't use Diffusion.
async fn commit_jump<S: WebState>(
    state: &S,
    viewer: &WebUser,
    query: &str,
) -> Result<Option<Option<String>>, PageError> {
    let bytes = query.as_bytes();
    if !(7..=40).contains(&bytes.len())
        || !bytes
            .iter()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(byte))
    {
        return Ok(None);
    }
    if !harbormaster::can_use(state, viewer, "PhabricatorDiffusionApplication").await? {
        return Ok(Some(None));
    }
    let database = state.database();
    let sql = format!(
        "SELECT phid FROM {} WHERE commitIdentifier LIKE ? AND LENGTH(commitIdentifier) = 40",
        database.table("repository", "repository_commit")
    );
    let phids: Vec<Phid> = phab_db::sqlx::query(&sql)
        .bind(format!("{query}%"))
        .fetch_all(database.pool())
        .await
        .map_err(DbError::from)?
        .iter()
        .map(|row| rows::text(row, "phid").map(Phid::new))
        .collect::<Result<_, _>>()?;
    let visible = phab_app_differential::commit::load_visible_by_phids(
        database,
        state.config(),
        &viewer.user.viewer(),
        &phids,
        state.now(),
    )
    .await
    .map_err(|error| PageError::Internal(Box::new(error)))?;
    let mut found = visible.into_values();
    let (Some(commit), None) = (found.next(), found.next()) else {
        return Ok(Some(None));
    };
    // The handle's URI (`PhabricatorRepository::getCommitURI()`).
    Ok(Some(Some(commit.uri())))
}

/// Whether `newJumpURI()` might jump for `query` where Rust doesn't
/// ([`application_jump()`] and [`revision_id()`] aside): the other
/// extensions' rules (`p`, `u`, and `p`, `r`, `s`, `u` followed by a
/// space), object names (`PhabricatorObjectQuery::withNames()`: the
/// monograms of every PHID type, commits, `@user`, `#project`, PHIDs) and
/// URIs of the install (`PhabricatorDatasourceURIEngineExtension`).
fn might_jump(query: &str) -> bool {
    let bytes = query.as_bytes();
    let lower = query.to_ascii_lowercase();
    // `$` matches before a final newline; control characters are odd.
    if bytes.iter().any(|byte| *byte < 0x20 || *byte == 0x7f) {
        return true;
    }
    if matches!(lower.as_str(), "p" | "u") {
        return true;
    }
    if let [first, second, ..] = lower.as_bytes()
        && matches!(first, b'p' | b'r' | b's' | b'u')
        && is_pcre_space(*second)
    {
        return true;
    }
    if query.contains("://") || query.starts_with("//") {
        return true;
    }
    if query.starts_with(['@', '#']) || query.starts_with("PHID-") {
        return true;
    }
    // `S1`, `B12`, `H3`, `F4`, `W5`, `E6`, `R7`, `D0`: the monograms of
    // the PHID types Mozilla's applications have (`F` is case-sensitive);
    // other letters name nothing.
    if let [first, rest @ ..] = bytes
        && (b"BbDdEeHhRrSsWwF".contains(first))
        && !rest.is_empty()
        && rest.iter().all(u8::is_ascii_digit)
    {
        return true;
    }
    // `rXYZ`, `rXYZ123`, `rXYZ:abcdef`, `R12:123`.
    let hex_tail = |tail: &[u8]| {
        let tail = tail.strip_prefix(b":").unwrap_or(tail);
        tail.iter()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(byte))
    };
    if let [b'r', rest @ ..] = bytes {
        let letters = rest
            .iter()
            .take_while(|byte| byte.is_ascii_uppercase())
            .count();
        if letters > 0 && hex_tail(&rest[letters..]) {
            return true;
        }
    }
    if let [b'R', rest @ ..] = bytes {
        let digits = rest.iter().take_while(|byte| byte.is_ascii_digit()).count();
        if digits > 0 && hex_tail(&rest[digits..]) {
            return true;
        }
    }
    // An unqualified commit hash.
    (7..=40).contains(&bytes.len())
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(byte))
}

/// `getApplicationSearchDocumentTypes()` of the applications which have
/// some.
fn application_document_types(class: &str) -> Option<&'static str> {
    Some(match class {
        "PhabricatorDifferentialApplication" => "DREV",
        "PhabricatorDiffusionApplication" => "CMIT",
        "PhabricatorPeopleApplication" => "USER",
        "PhabricatorProjectApplication" => "PROJ",
        _ => return None,
    })
}

/// A `search_savedquery` row loaded by key: its engine, decoded
/// parameters and creation date.
async fn load_saved_query(
    database: &phab_db::Database,
    key: &str,
) -> Result<Option<(String, Map<String, Value>, i64)>, PageError> {
    let sql = format!(
        "SELECT engineClassName, parameters, dateCreated FROM {} WHERE queryKey = ?",
        database.table("search", "search_savedquery")
    );
    let Some(row) = phab_db::sqlx::query(&sql)
        .bind(key)
        .fetch_optional(database.pool())
        .await
        .map_err(DbError::from)?
    else {
        return Ok(None);
    };
    let parameters = match serde_json::from_str(&rows::text(&row, "parameters")?) {
        Ok(Value::Object(map)) => map,
        // PHP decodes an empty list as an empty array.
        Ok(Value::Array(list)) if list.is_empty() => Map::new(),
        _ => return Err(PageError::Fallback("unusual saved query parameters")),
    };
    Ok(Some((
        rows::text(&row, "engineClassName")?,
        parameters,
        rows::int(&row, "dateCreated")?,
    )))
}

/// The query a search from the header starts from (`search:scope`): the
/// current application's documents, a saved query, or a builtin one; its
/// engine, its parameters and the creation date of the row it copies.
async fn search_template<S: WebState>(
    state: &S,
    viewer: &WebUser,
    form: &LoginRequest,
    scope: &str,
) -> Result<(String, Map<String, Value>, Option<i64>), PageError> {
    // The template of the search: the current application's documents,
    // a saved query, or a builtin one.
    let mut saved: Option<(String, Map<String, Value>, Option<i64>)> = None;
    if scope == SCOPE_CURRENT_APPLICATION
        && let Some(class) = form.str("search:application")
        && let Some(kind) = application_document_types(class)
        && viewer
            .can_see_applications(state, &[class])
            .await?
            .first()
            .copied()
            .unwrap_or(false)
    {
        let mut parameters = Map::new();
        parameters.insert("types".to_owned(), json!([kind]));
        parameters.insert("statuses".to_owned(), json!(["open"]));
        saved = Some((SEARCH_ENGINE.to_owned(), parameters, None));
    }
    let is_builtin = matches!(scope, "all" | "open");
    if saved.is_none()
        && !is_builtin
        && let Some((engine, parameters, created)) =
            load_saved_query(state.database(), scope).await?
    {
        // A saved query of another engine is copied as it is: PHP's
        // results page then shows it with the search engine.
        saved = Some((engine, parameters, Some(created)));
    }
    Ok(saved.unwrap_or_else(|| {
        let mut parameters = Map::new();
        if scope == "open" {
            parameters.insert("statuses".to_owned(), json!(["open"]));
        }
        (SEARCH_ENGINE.to_owned(), parameters, None)
    }))
}

/// `POST /search/`: the header's search form.
pub(crate) async fn search_post<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicPostViewer(viewer): crate::viewer::PublicPostViewer,
    method: Method,
    (uri, headers): (Uri, HeaderMap),
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    viewer.require_application(state, APPLICATION).await?;
    let form = LoginRequest::new(method, uri.clone(), headers, &body);
    // `PhabricatorSearchController` reads the post without
    // `isFormPost()`: the header's search is saved whatever its CSRF
    // token. Only the search page's post (below) checks it.
    if !form.is_post() || form.exists("__hisec__") {
        return Err(PageError::Fallback("requests which aren't form posts"));
    }
    if form.exists("__ajax__") || form.exists("__wflow__") {
        return Err(PageError::Fallback("a workflow request"));
    }
    let names = [
        "query",
        "search:primary",
        "search:scope",
        "search:application",
        "jump",
    ];
    for (key, value) in form_urlencoded::parse(&body).chain(form_urlencoded::parse(
        uri.query().unwrap_or_default().as_bytes(),
    )) {
        // Arrays, and what PHP decodes differently.
        if names
            .iter()
            .any(|name| key.starts_with(&format!("{name}[")))
        {
            return Err(PageError::Fallback("unusual search parameters"));
        }
        if value.contains('\u{fffd}') || key.contains('\u{fffd}') {
            return Err(PageError::Fallback("parameters which aren't UTF-8"));
        }
    }
    let query = form.str("query").unwrap_or_default().to_owned();
    if form.str("jump") != Some("no") && !query.is_empty() {
        if let Some(uri) = application_jump(&query) {
            return Ok(form.redirect(state.config(), uri));
        }
        if let Some(id) = revision_id(&query) {
            match revision_jump(state, &viewer, id).await? {
                RevisionJump::To(uri) => return Ok(form.redirect(state.config(), &uri)),
                RevisionJump::Missing => {}
                RevisionJump::Unknown => {
                    return Err(PageError::Fallback(
                        "monograms of objects Rust doesn't jump to",
                    ));
                }
            }
        } else if is_object_name(&query) {
            let jump = crate::datasource::object_jump(state, &viewer, &query).await?;
            if let Some(uri) = jump {
                return Ok(form.redirect(state.config(), &uri));
            }
        } else if let Some(uri) = extension_jump(state, &viewer, &query).await? {
            return Ok(form.redirect(state.config(), &uri));
        } else if let Some(jump) = commit_jump(state, &viewer, &query).await? {
            if let Some(uri) = jump {
                return Ok(form.redirect(state.config(), &uri));
            }
        } else if phid_without_object(state, &query).await? {
            // A PHID no object has: no jump, a fulltext search.
        } else if might_jump(&query) {
            return Err(PageError::Fallback("searches which might be jumps"));
        }
    }
    if !form.bool("search:primary") {
        return search_page_post(state, &viewer, form, query).await;
    }
    if query.is_empty() {
        return Ok(form.redirect(state.config(), "/search/query/advanced/"));
    }
    // A scope which isn't a builtin query nor a saved one is "all".
    let scope = form.str("search:scope").unwrap_or_default();
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }

    let (engine, mut parameters, created) = search_template(state, &viewer, &form, scope).await?;
    parameters.insert("query".to_owned(), Value::String(query));
    let key = crate::saved_query_store::save(
        state.database(),
        &engine,
        &parameters,
        created,
        state.now(),
    )
    .await?;
    Ok(form.redirect(state.config(), &format!("/search/query/{key}/#R")))
}

/// The fields of `PhabricatorSearchApplicationSearchEngine`'s form after
/// the query, in order, which `buildSavedQueryFromRequest()` saves.
const SEARCH_PAGE_LISTS: [&str; 6] = [
    "statuses",
    "types",
    "authorPHIDs",
    "ownerPHIDs",
    "subscriberPHIDs",
    "projectPHIDs",
];

/// The search page's post to `/search/` (`PhabricatorApplicationSearchController`
/// after `isFormPost()`): the query built from the form's fields, saved,
/// and its results. Only a query with the other fields empty is Rust's;
/// posts which aren't forms (the results page) are left to PHP.
async fn search_page_post<S: WebState>(
    state: &S,
    viewer: &WebUser,
    form: LoginRequest,
    query: String,
) -> Result<Response, PageError> {
    crate::web_edit::check_form_post(state, viewer, &form)?;
    if form.str("query").is_none() {
        return Err(PageError::Fallback("search page posts without a query"));
    }
    for key in SEARCH_PAGE_LISTS {
        if !crate::revision_edit::list(&form, key).is_empty() {
            return Err(PageError::Fallback("search page posts with constraints"));
        }
    }
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    let mut parameters = Map::new();
    parameters.insert("query".to_owned(), Value::String(query));
    for key in SEARCH_PAGE_LISTS {
        parameters.insert(key.to_owned(), json!([]));
    }
    let key = crate::saved_query_store::save(
        state.database(),
        SEARCH_ENGINE,
        &parameters,
        None,
        state.now(),
    )
    .await?;
    Ok(form.redirect(state.config(), &format!("/search/query/{key}/#R")))
}

/// The names of a handle (`PhabricatorObjectHandle`).
#[derive(Debug, PartialEq, Eq)]
struct Names {
    name: String,
    full_name: String,
    /// `getObjectName()`: the name, unless the type sets one.
    object_name: String,
    uri: String,
    closed: bool,
}

/// `getFullName()` of a user: the username, with the real name.
fn user_full_name(user_name: &str, real_name: &str) -> String {
    if real_name.is_empty() {
        user_name.to_owned()
    } else {
        format!("{user_name} ({real_name})")
    }
}

/// The names `loadHandles()` of the PHID type gives the object `phid`,
/// when the viewer can see it.
async fn names<S: WebState>(state: &S, viewer: &WebUser, phid: &Phid) -> Result<Names, PageError> {
    let database = state.database();
    let as_viewer = viewer.user.viewer();
    let phids = std::slice::from_ref(phid);
    let internal = |error| PageError::Internal(Box::new(error));
    // A type whose application the viewer can't use loads nothing in PHP
    // (`canViewerUseQueryApplication()`: "Unknown Object" whether it
    // exists or not): PHP's, as in [`other_names()`]. People, which can't
    // be uninstalled, has no editable view policy: everyone uses it.
    let application = match phid.phid_type() {
        PhidType::PROJECT => Some("PhabricatorProjectApplication"),
        PhidType::REVISION => Some("PhabricatorDifferentialApplication"),
        _ => None,
    };
    if let Some(application) = application
        && !harbormaster::can_use(state, viewer, application).await?
    {
        return Err(PageError::Fallback(
            "handles of applications the viewer can't use",
        ));
    }
    let names = match phid.phid_type() {
        PhidType::USER => phab_auth::user::load_users_by_phid(database, phids)
            .await?
            .pop()
            .map(|user| Names {
                name: user.user_name.clone(),
                full_name: user_full_name(&user.user_name, &user.real_name),
                object_name: user.user_name.clone(),
                uri: format!("/p/{}/", user.user_name),
                closed: user.is_disabled,
            }),
        PhidType::PROJECT => {
            let projects = phab_app_project::storage::load_by_phid(database, phids).await?;
            let (projects, graph) = phab_app_project::policy::visible_projects(
                database,
                state.config(),
                &as_viewer,
                projects,
                state.now(),
            )
            .await
            .map_err(internal)?;
            projects.first().map(|project| {
                let name = project.display_name(graph.parent(project));
                Names {
                    object_name: project
                        .primary_slug
                        .as_ref()
                        .filter(|slug| !slug.is_empty())
                        .map_or_else(|| name.clone(), |slug| format!("#{slug}")),
                    full_name: name.clone(),
                    name,
                    uri: project.uri(),
                    closed: project.is_archived(),
                }
            })
        }
        PhidType::REVISION => {
            let storage = phab_app_differential::storage::load_revisions(database, phids).await?;
            phab_app_differential::storage::visible_revisions(
                database,
                state.config(),
                &as_viewer,
                storage,
                state.now(),
            )
            .await
            .map_err(|error| PageError::Internal(Box::new(error)))?
            .pop()
            .map(|revision| Names {
                name: format!("D{}", revision.id),
                full_name: format!("D{}: {}", revision.id, revision.title),
                object_name: format!("D{}", revision.id),
                uri: format!("/D{}", revision.id),
                closed: revision.is_closed(),
            })
        }
        PhidType::FILE
        | PhidType::DIFF
        | PhidType::HERALD_RULE
        | PhidType::COMMIT
        | PhidType::REPOSITORY => other_names(state, viewer, phid).await?,
        _ => return Err(PageError::Fallback("handles of other objects")),
    };
    // PHP names the others "Restricted" or "Unknown Object".
    names.ok_or(PageError::Fallback(
        "handles of objects the viewer can't see",
    ))
}

/// The names of a file (`PhabricatorFileFilePHIDType`), a diff
/// (`DifferentialDiffPHIDType`), a Herald rule (`HeraldRulePHIDType`), a
/// commit (`PhabricatorRepositoryCommitPHIDType`: an unreachable commit is
/// closed, with its rewrite hint) or a repository
/// (`PhabricatorRepositoryRepositoryPHIDType`: closed unless active) the
/// viewer sees, through the handle loaders of the pages which name them;
/// `None` for the others. A type whose application the viewer can't
/// use loads nothing in PHP ("Unknown Object" whether it exists or not):
/// PHP's.
async fn other_names<S: WebState>(
    state: &S,
    viewer: &WebUser,
    phid: &Phid,
) -> Result<Option<Names>, PageError> {
    let application = match phid.phid_type() {
        PhidType::FILE => "PhabricatorFilesApplication",
        PhidType::DIFF => "PhabricatorDifferentialApplication",
        PhidType::COMMIT | PhidType::REPOSITORY => "PhabricatorDiffusionApplication",
        _ => "PhabricatorHeraldApplication",
    };
    if !harbormaster::can_use(state, viewer, application).await? {
        return Err(PageError::Fallback(
            "handles of applications the viewer can't use",
        ));
    }
    let scope = harbormaster::Scope::new(state, viewer);
    if phid.phid_type() == PhidType::HERALD_RULE {
        let rules = phab_app_herald::web::load_rules(
            state.database(),
            &phab_app_herald::web::RuleFilter {
                phids: Some(std::slice::from_ref(phid)),
                ..phab_app_herald::web::RuleFilter::default()
            },
        )
        .await?;
        let visible = crate::herald::rule::visible_rules(state, &scope, rules).await?;
        return Ok(visible.first().map(|rule| {
            let monogram = format!("H{}", rule.id);
            Names {
                full_name: format!("{monogram} {}", rule.name),
                object_name: monogram.clone(),
                uri: format!("/{monogram}"),
                name: monogram,
                // `STATUS_CLOSED` of disabled rules.
                closed: rule.is_disabled,
            }
        }));
    }
    let handles = harbormaster::load_handles(state, &scope, std::slice::from_ref(phid)).await?;
    Ok(handles.get(phid).and_then(|handle| {
        handle.uri.as_ref().map(|uri| Names {
            name: handle.name.clone(),
            full_name: handle.full_name.clone(),
            object_name: handle.name.clone(),
            uri: uri.clone(),
            closed: handle.closed,
        })
    }))
}

/// `PhabricatorSearchApplication`, as the chrome of its dialogs' pages,
/// whose titles name no application.
pub(crate) const SEARCH_DIALOG: crate::phui::page::Application = crate::phui::page::Application {
    class: APPLICATION,
    name: "",
    icon: "fa-search",
    glyph: "",
    searchable: false,
    help: &[],
};

/// `PHUITagView::getShadeMap()`: the colors a handle's tag may have
/// (`setTagColor()` ignores the others).
const SHADES: [&str; 11] = [
    "red",
    "orange",
    "yellow",
    "blue",
    "indigo",
    "violet",
    "green",
    "grey",
    "pink",
    "checkered",
    "disabled",
];

/// The handle's icon and tag color (`getIcon()`, `getTagColor()`), as the
/// PHID types' `loadHandles()` set them.
async fn icon_and_color<S: WebState>(
    state: &S,
    phid: &Phid,
) -> Result<(String, &'static str), PageError> {
    let database = state.database();
    Ok(match phid.phid_type() {
        PhidType::USER => {
            let users =
                phab_auth::user::load_users_by_phid(database, std::slice::from_ref(phid)).await?;
            if users.iter().any(|user| user.is_mailing_list) {
                return Err(PageError::Fallback("handles of mailing lists"));
            }
            let profile = phab_app_people::profile::load_profile(database, phid).await?;
            let icon = profile
                .icon_class()
                .ok_or(PageError::Fallback("unusual profile icons"))?;
            (icon.to_owned(), "blue")
        }
        PhidType::PROJECT => {
            let project =
                phab_app_project::storage::load_by_phid(database, std::slice::from_ref(phid))
                    .await?
                    .pop()
                    .ok_or(PageError::NotFound)?;
            if project.is_milestone() {
                return Err(PageError::Fallback("handles of milestones"));
            }
            let icons = phab_app_project::typeahead::Icons::load(state.config());
            let icon = icons
                .display_icon(&project)
                .and_then(|icon| icon.as_str().map(str::to_owned))
                .ok_or(PageError::Fallback("unusual project icons"))?;
            let color = SHADES
                .iter()
                .find(|shade| **shade == project.color)
                .copied()
                .unwrap_or("blue");
            (icon, color)
        }
        // The application's icon (`getTypeIcon()`), but for files.
        PhidType::REVISION | PhidType::DIFF => ("fa-cog".to_owned(), "blue"),
        PhidType::HERALD_RULE => ("fa-bullhorn".to_owned(), "blue"),
        // The repository type's icon, and the Diffusion application's for
        // commits, whose type has none.
        PhidType::COMMIT | PhidType::REPOSITORY => ("fa-code".to_owned(), "blue"),
        PhidType::FILE => {
            let file = phab_app_files::load_by_phids(state.database(), std::slice::from_ref(phid))
                .await?
                .pop()
                .ok_or(PageError::NotFound)?;
            (
                crate::files::engines::file_type_icon(&file.name).to_owned(),
                "blue",
            )
        }
        _ => return Err(PageError::Fallback("handles of other objects")),
    })
}

/// `GET /search/handle/{phid}/` in the Phabricator style: the dialog as a
/// page, the handle's properties in a table, with its icon, tag and link.
async fn handle_phabricator<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &axum::http::HeaderMap,
    (phid, names, path): (&Phid, Names, &str),
    query: Option<&str>,
) -> Result<Response, PageError> {
    use crate::phui::views::Tag;
    no_handle_query(query)?;
    let (icon, color) = icon_and_color(state, phid).await?;
    let is_user = phid.phid_type() == PhidType::USER;
    let link = if is_user {
        let handles =
            crate::page_handles::PageHandles::load(state, viewer, std::slice::from_ref(phid))
                .await?;
        handles.link(&mut crate::phui::Resources::new(0), phid, false)?
    } else {
        crate::hovercard::handle_link(
            &mut crate::phui::Resources::new(0),
            &crate::hovercard::Handle {
                phid: phid.clone(),
                name: names.full_name.clone(),
                uri: names.uri.clone(),
                closed: names.closed,
                is_user: false,
                availability: crate::hovercard::Availability::Full,
            },
            false,
        )
    };
    let link_name = if is_user {
        names.name.clone()
    } else {
        names.full_name.clone()
    };
    let tag = Tag {
        name: link_name,
        icon: Some(icon.clone()),
        color: Some(color.to_owned()),
        href: Some(names.uri.clone()),
        ..Tag::default()
    };
    handle_dialog_page(
        state,
        viewer,
        headers,
        crate::phui::Resources::new(0),
        HandleRows {
            phid,
            path,
            uri: Some(names.uri.clone()),
            icon,
            names: [names.object_name, names.name, names.full_name],
            tag,
            link,
        },
    )
    .await
}

/// The handle page's refusals of query strings: PHP's page reads none.
fn no_handle_query(query: Option<&str>) -> Result<(), PageError> {
    if let Some(reason) = crate::phui::page::unsupported_request(query) {
        return Err(PageError::Fallback(reason));
    }
    if query.is_some_and(|query| !query.is_empty()) {
        return Err(PageError::Fallback("query parameters"));
    }
    Ok(())
}

/// What the handle page's table shows.
struct HandleRows<'a> {
    phid: &'a Phid,
    /// The page's path, which the dialog's form posts to.
    path: &'a str,
    /// `getURI()`; `None` for objects the viewer can't see ("Done" then
    /// goes to `/`).
    uri: Option<String>,
    icon: String,
    /// The object name, the name and the full name.
    names: [String; 3],
    tag: crate::phui::views::Tag,
    /// `renderLink()`, already rendered.
    link: String,
}

/// The handle dialog as a page, in `resources` (where the controller may
/// have rendered views already: `renderLink()` renders as the rows are
/// built, the icon and the tag as the dialog renders).
async fn handle_dialog_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &axum::http::HeaderMap,
    resources: crate::phui::Resources,
    rows: HandleRows<'_>,
) -> Result<Response, PageError> {
    use crate::phui::views::{Crumb, Dialog, Icon, LazyHtml};
    let escape = crate::diff_html::escape;
    let phid_text = rows.phid.as_str().to_owned();
    let cancel_uri = rows.uri.clone().unwrap_or_else(|| "/".to_owned());
    let HandleRows {
        uri,
        icon,
        names: [object_name, name, full_name],
        tag,
        link,
        ..
    } = rows;
    let table = LazyHtml(Arc::new(move |resources| {
        let icon_html = Icon::new(icon.clone()).render(resources);
        let tag = tag.render(resources);
        let rows = [
            ("PHID", escape(&phid_text)),
            ("PHID Type", escape(phid_text.get(5..9).unwrap_or_default())),
            ("URI", escape(uri.as_deref().unwrap_or_default())),
            ("Icon", icon_html),
            ("Object Name", escape(&object_name)),
            ("Name", escape(&name)),
            ("Full Name", escape(&full_name)),
            ("Tag", tag),
            ("Link", link.clone()),
        ];
        crate::phui::layout::Table {
            column_classes: vec!["header", "wide"],
            rows: rows
                .into_iter()
                .map(|(key, value)| vec![Some(key.to_owned()), Some(value)])
                .collect(),
            zebra: true,
            ..crate::phui::layout::Table::default()
        }
        .render(resources)
    }));
    let dialog = Dialog {
        title: format!("Handle: {}", rows.phid),
        submit_uri: Some(rows.path.to_owned()),
        width_form: true,
        children: Some(table),
        cancel_uri,
        cancel_text: "Done".to_owned(),
        ..Dialog::default()
    };
    let crumbs = vec![Crumb {
        name: "Search".to_owned(),
        href: Some("/search/".to_owned()),
        icon: Some(SEARCH_DIALOG.icon.to_owned()),
    }];
    crate::revision_edit_page::application_dialog_page_in(
        state,
        viewer,
        headers,
        (resources, &dialog),
        (&SEARCH_DIALOG, crumbs),
        None,
    )
    .await
}

/// `GET /search/handle/{phid}/` of a commit or a repository the viewer
/// can't see, in the Phabricator style: the handle the handle query loads
/// without the object, "Restricted <type>" when the object query filtered
/// it out (`setPolicyFiltered()`: the lock icon, the disabled tag, the
/// link a `span` with a grey lock, rendered first) or "Unknown Object
/// (<type>)" when it doesn't exist (the type's icon, a blue tag, a plain
/// `span`), without a URI. PHP draws the same page for users and visitors
/// (it has the same oracle). A viewer who can't use Diffusion (PHP loads
/// nothing of its types) is PHP's, as is the modern style.
/// The application, name and icon of the types of
/// [`hidden_handle_phabricator()`] (`getTypeIcon()`: the application's
/// unless the type has its own).
fn hidden_type(phid_type: PhidType) -> (&'static str, &'static str, &'static str) {
    match phid_type {
        PhidType::COMMIT => (
            "PhabricatorDiffusionApplication",
            "Diffusion Commit",
            "fa-code",
        ),
        PhidType::REPOSITORY => ("PhabricatorDiffusionApplication", "Repository", "fa-code"),
        PhidType::REVISION => (
            "PhabricatorDifferentialApplication",
            "Differential Revision",
            "fa-cog",
        ),
        PhidType::DIFF => (
            "PhabricatorDifferentialApplication",
            "Differential Diff",
            "fa-cog",
        ),
        _ => (
            "PhabricatorProjectApplication",
            "Project",
            "fa-briefcase bluegrey",
        ),
    }
}

async fn hidden_handle_phabricator<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &axum::http::HeaderMap,
    (phid, path): (&Phid, &str),
    query: Option<&str>,
) -> Result<Response, PageError> {
    use crate::phui::views::{Icon, Tag};
    no_handle_query(query)?;
    let (application, type_name, type_icon) = hidden_type(phid.phid_type());
    if !harbormaster::can_use(state, viewer, application).await? {
        return Err(PageError::Fallback(
            "handles of applications the viewer can't use",
        ));
    }
    let handle = if matches!(
        phid.phid_type(),
        PhidType::REVISION | PhidType::PROJECT | PhidType::DIFF
    ) {
        // A revision, a project or a diff without a revision the viewer
        // can't see: the handle `PhabricatorHandleQuery` filters
        // ("Restricted <type>", no URI); one which doesn't exist is an
        // "Unknown Object (<type>)", as is a diff whose revision the
        // viewer can't see (`willFilterPage()` drops it without a policy
        // rejection), with the type's icon (`wip/system-tail-5`).
        let name = if exists(state, phid).await? {
            format!("Restricted {type_name}")
        } else {
            format!("Unknown Object ({type_name})")
        };
        harbormaster::Handle {
            full_name: name.clone(),
            name,
            uri: None,
            closed: false,
        }
    } else {
        let scope = harbormaster::Scope::new(state, viewer);
        let handles = harbormaster::load_handles(state, &scope, std::slice::from_ref(phid)).await?;
        harbormaster::handle(&handles, phid).clone()
    };
    if handle.uri.is_some() {
        return Err(PageError::Fallback("handles Rust can't render"));
    }
    let restricted = handle.name == format!("Restricted {type_name}");
    let mut resources = crate::phui::Resources::new(0);
    let escape = crate::diff_html::escape;
    let (icon, color, link) = if restricted {
        let lock = Icon::new("fa-lock lightgreytext").render(&mut resources);
        (
            "fa-lock",
            "disabled",
            format!(
                "<span class=\"phui-handle\">{lock}{}</span>",
                escape(&handle.name)
            ),
        )
    } else {
        (
            type_icon,
            "blue",
            format!(
                "<span class=\"phui-handle\">{}</span>",
                escape(&handle.name)
            ),
        )
    };
    let tag = Tag {
        name: handle.name.clone(),
        icon: Some(icon.to_owned()),
        color: Some(color.to_owned()),
        ..Tag::default()
    };
    handle_dialog_page(
        state,
        viewer,
        headers,
        resources,
        HandleRows {
            phid,
            path,
            uri: None,
            icon: icon.to_owned(),
            names: [
                handle.name.clone(),
                handle.name.clone(),
                handle.name.clone(),
            ],
            tag,
            link,
        },
    )
    .await
}

/// Whether the revision, project or diff without a revision `phid`
/// exists, whoever may see it.
async fn exists<S: WebState>(state: &S, phid: &Phid) -> Result<bool, PageError> {
    let database = state.database();
    let sql = match phid.phid_type() {
        PhidType::REVISION => format!(
            "SELECT 1 FROM {} WHERE phid = ?",
            database.table("differential", "differential_revision")
        ),
        PhidType::DIFF => format!(
            "SELECT 1 FROM {} WHERE phid = ? AND (revisionID IS NULL OR revisionID = 0)",
            database.table("differential", "differential_diff")
        ),
        _ => format!(
            "SELECT 1 FROM {} WHERE phid = ?",
            database.table("project", "project")
        ),
    };
    Ok(phab_db::sqlx::query(&sql)
        .bind(phid.as_str())
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?
        .is_some())
}

/// `GET /search/handle/{phid}/`.
pub(crate) async fn handle<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    style: crate::style::Style,
    Path(phid): Path<String>,
    (uri, headers): (Uri, axum::http::HeaderMap),
) -> Result<Response, PageError> {
    if crate::transactions::is_ajax(uri.query()) {
        return Err(PageError::Fallback("a workflow request"));
    }
    let state = state.as_ref();
    viewer.require_application(state, APPLICATION).await?;
    let phid = Phid::new(phid.as_str());
    let names = match names(state, &viewer, &phid).await {
        Err(PageError::Fallback(reason @ "handles of objects the viewer can't see")) => {
            if style == crate::style::Style::Phabricator
                && matches!(
                    phid.phid_type(),
                    PhidType::COMMIT
                        | PhidType::REPOSITORY
                        | PhidType::REVISION
                        | PhidType::PROJECT
                        | PhidType::DIFF
                )
            {
                return hidden_handle_phabricator(
                    state,
                    &viewer,
                    &headers,
                    (&phid, uri.path()),
                    uri.query(),
                )
                .await;
            }
            return Err(PageError::Fallback(reason));
        }
        names => names?,
    };
    if style == crate::style::Style::Phabricator {
        return handle_phabricator(
            state,
            &viewer,
            &headers,
            (&phid, names, uri.path()),
            uri.query(),
        )
        .await;
    }
    let link = harbormaster::link_html(&names.full_name, Some(&names.uri), names.closed);
    let properties = vec![
        Property::text("PHID", phid.as_str()),
        Property::text("PHID Type", phid.as_str().get(5..9).unwrap_or_default()),
        Property::text("URI", &names.uri),
        Property::text("Object Name", &names.object_name),
        Property::text("Name", &names.name),
        Property::text("Full Name", &names.full_name),
        Property::html("Link", link),
    ];
    Ok(PageBuilder::new(format!("Handle: {phid}"))
        .section(Section::untitled(Body::Properties(properties)))
        .side(Link::new("Done", names.uri))
        .build(state, &viewer, &uri)
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jumps() {
        assert_eq!(application_jump("F"), Some("/feed/"));
        assert_eq!(application_jump("x"), None);
        assert_eq!(revision_id("D12"), Some(12));
        assert_eq!(revision_id("d3"), Some(3));
        assert_eq!(revision_id("D0"), None);
        assert_eq!(revision_id("D1a"), None);
    }

    #[test]
    fn object_names() {
        for query in ["@alice", "#tag", "rABC", "R12", "@", "#"] {
            assert_eq!(is_object_name(query), query.len() > 1, "{query}");
        }
        for query in ["F1", "H01", "b2", "W3", "S4", "e5"] {
            assert!(is_object_name(query), "{query}");
        }
        for query in [
            "rABC1", "R0", "R1a", "r", "@a\tb", "@x://y", "D12", "p foo", "f1", "F0", "S01", "s 1",
            "H", "W1a",
        ] {
            assert!(!is_object_name(query), "{query}");
        }
    }

    #[test]
    fn queries_which_might_jump() {
        for query in [
            "p",
            "U",
            "p foo",
            "R\tx",
            "s Foo::bar",
            "u alice",
            "@alice",
            "#project",
            "PHID-DREV-1",
            "B12",
            "H3",
            "F0",
            "W5",
            "S1",
            "R7",
            "rMOZ",
            "rMOZ123",
            "rMOZ:abcdef",
            "R12:123",
            "deadbeef",
            "1234567",
            "https://x/D1",
            "//x/",
            "crash\n",
        ] {
            assert!(might_jump(query), "{query}");
        }
        for query in [
            "crash",
            "crash reporter",
            "pine",
            "r",
            "abc",
            "123456",
            "rmoz",
            "R12x",
            "uxyz",
            "D1 crash",
            "Firefox 120",
            "T1",
            "P1",
            "Q12",
            "f5x",
        ] {
            assert!(!might_jump(query), "{query}");
        }
    }

    #[test]
    fn users_are_named_with_their_real_name() {
        assert_eq!(user_full_name("alice", "Alice"), "alice (Alice)");
        assert_eq!(user_full_name("bot", ""), "bot");
    }
}
