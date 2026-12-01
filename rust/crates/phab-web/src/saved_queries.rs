//! The saved queries of the search engines (`PhabricatorNamedQuery`, the
//! `search_namedquery` rows) and the pinned default query of an engine
//! (`PhabricatorNamedQueryConfig`): saving a query (`/search/edit/key/
//! <key>/`, `PhabricatorSearchEditController`), renaming one
//! (`/search/edit/id/<id>/`), deleting it or, for a builtin query's row,
//! disabling or enabling it (`/search/delete/id/<id>/`,
//! `PhabricatorSearchDeleteController`), and pinning one as the default
//! (`/search/default/<key>/<engine>/`, `PhabricatorSearchDefaultController`).
//! The forms and dialogs are Rust pages; the rows are written as Lisk
//! saves them.
//!
//! Only the engines of the pages Rust has, whose URIs Rust knows, are
//! ported. Left to PHP (`421`): other engines, what needs an engine's list
//! of builtin queries (pinning or deleting a builtin query by key, and
//! `/search/order/<engine>/`, which saves the order of every query), empty
//! names (PHP shows the form again), queries saved twice (PHP fails on the
//! unique key), workflow requests and invalid CSRF tokens.

use std::sync::Arc;

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::{IntoResponse, Response};
use axum::{Router, routing};
use phab_core::php;
use phab_db::{Database, rows};
use serde_json::{Map, Value};

use crate::error::PageError;
use crate::login::request::LoginRequest;
use crate::response::Page;
use crate::shell::Shell;
use crate::state::WebState;
use crate::viewer::WebUser;
use crate::{project_edit, web_edit};

/// `PhabricatorNamedQuery::SCOPE_GLOBAL`.
const SCOPE_GLOBAL: &str = "scope.global";

/// `PhabricatorNamedQueryConfig::PROPERTY_PINNED`.
const PROPERTY_PINNED: &str = "pinned";

/// The engines of Rust's pages and the base of their URIs (`getURI()`).
const ENGINES: [(&str, &str); 19] = [
    ("DifferentialRevisionSearchEngine", "/differential/"),
    ("PhabricatorFeedSearchEngine", "/feed/"),
    ("PhabricatorNotificationSearchEngine", "/notification/"),
    ("PhabricatorFlagSearchEngine", "/flag/"),
    ("PhabricatorDashboardSearchEngine", "/dashboard/"),
    ("PhabricatorDashboardPanelSearchEngine", "/dashboard/panel/"),
    ("PhabricatorDashboardPortalSearchEngine", "/portal/"),
    ("PhabricatorPeopleSearchEngine", "/people/"),
    ("PhabricatorProjectSearchEngine", "/project/"),
    ("HarbormasterBuildableSearchEngine", "/harbormaster/"),
    ("HarbormasterBuildPlanSearchEngine", "/harbormaster/plan/"),
    ("HeraldRuleSearchEngine", "/herald/"),
    ("HeraldTranscriptSearchEngine", "/herald/transcript/"),
    ("HeraldWebhookSearchEngine", "/herald/webhook/"),
    ("PhabricatorRepositorySearchEngine", "/diffusion/"),
    ("PhabricatorCommitSearchEngine", "/diffusion/commit/"),
    ("PhabricatorFileSearchEngine", "/file/"),
    ("PhabricatorPeopleLogSearchEngine", "/people/logs/"),
    (
        "DiffusionRepositoryIdentitySearchEngine",
        "/diffusion/identity/",
    ),
];

/// The base of the URIs of an engine Rust knows.
fn engine_uri(class: &str) -> Result<&'static str, PageError> {
    ENGINES
        .iter()
        .find(|(known, _)| *known == class)
        .map(|(_, uri)| *uri)
        .ok_or(PageError::Fallback("queries of search engines not ported"))
}

/// `getQueryManagementURI()`.
fn management_uri(class: &str) -> Result<String, PageError> {
    Ok(format!("{}query/edit/", engine_uri(class)?))
}

/// A `search_namedquery` row.
struct NamedQuery {
    id: i64,
    user_phid: String,
    engine_class: String,
    query_key: String,
    query_name: String,
    is_builtin: bool,
    is_disabled: bool,
}

impl NamedQuery {
    /// `isGlobal()`.
    fn is_global(&self) -> bool {
        self.is_builtin || self.user_phid == SCOPE_GLOBAL
    }

    /// `hasAutomaticCapability()` of `CAN_VIEW`: the policy is "no one"
    /// otherwise.
    fn can_view(&self, viewer: &WebUser) -> bool {
        self.user_phid == viewer.user.phid.as_str() || self.is_global()
    }

    /// `hasAutomaticCapability()` of `CAN_EDIT`: the policy is "no one"
    /// otherwise.
    fn can_edit(&self, viewer: &WebUser) -> bool {
        self.user_phid == viewer.user.phid.as_str() || (self.is_global() && viewer.user.is_admin)
    }
}

async fn load_named_queries(
    database: &Database,
    condition: &str,
    values: &[&str],
) -> Result<Vec<NamedQuery>, PageError> {
    let sql = format!(
        "SELECT id, userPHID, engineClassName, queryKey, queryName, isBuiltin, isDisabled \
         FROM {} WHERE {condition}",
        database.table("search", "search_namedquery")
    );
    let found = phab_db::bind_all(phab_db::sqlx::query(&sql), values.iter().copied())
        .fetch_all(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    let queries = found
        .iter()
        .map(|row| {
            Ok(NamedQuery {
                id: rows::int(row, "id")?,
                user_phid: rows::text(row, "userPHID")?,
                engine_class: rows::text(row, "engineClassName")?,
                query_key: rows::text(row, "queryKey")?,
                query_name: rows::text(row, "queryName")?,
                is_builtin: rows::flag(row, "isBuiltin")?,
                is_disabled: rows::flag(row, "isDisabled")?,
            })
        })
        .collect::<Result<_, phab_db::DbError>>()?;
    Ok(queries)
}

/// `PhabricatorNamedQueryQuery::withIDs()` requiring `CAN_VIEW` and
/// `CAN_EDIT`: 404 for queries the viewer can't see; a query the viewer
/// sees but can't edit (a global one, for others than administrators)
/// raises PHP's policy exception, left to PHP.
async fn editable_by_id<S: WebState>(
    state: &S,
    viewer: &WebUser,
    id: &str,
) -> Result<NamedQuery, PageError> {
    if id.is_empty() || id.len() > 9 || !id.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(PageError::NotFound);
    }
    let query = load_named_queries(state.database(), "id = ?", &[id])
        .await?
        .pop()
        .filter(|query| query.can_view(viewer))
        .ok_or(PageError::NotFound)?;
    if !query.can_edit(viewer) {
        return Err(PageError::Fallback("policy exceptions"));
    }
    Ok(query)
}

/// What every action needs: the Search application, and an install which
/// may write.
async fn start<S: WebState>(state: &S, viewer: &WebUser) -> Result<(), PageError> {
    viewer
        .require_application(state, crate::system::search::APPLICATION)
        .await?;
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    Ok(())
}

/// The name a post gives a query (`getStr('name')`); PHP shows the form
/// again with an error for an empty one.
fn posted_name(request: &LoginRequest) -> Result<String, PageError> {
    let name = request.str("name").unwrap_or_default();
    if name.is_empty() {
        return Err(PageError::Fallback("queries without a name"));
    }
    Ok(name.to_owned())
}

#[derive(Template)]
#[template(path = "saved_query_edit.html")]
pub(crate) struct EditPage {
    shell: Shell,
    title: &'static str,
    action: String,
    name: String,
    /// Whether the viewer may save the query for every user.
    can_global: bool,
    cancel: String,
}

/// `GET|POST /search/edit/key/<key>/`: saves a query under a name.
pub(crate) async fn save<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path(key): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    start(state, &viewer).await?;
    let database = state.database();
    // PhabricatorSavedQueryQuery: saved queries are public.
    let sql = format!(
        "SELECT engineClassName FROM {} WHERE queryKey = ?",
        database.table("search", "search_savedquery")
    );
    let class = phab_db::sqlx::query(&sql)
        .bind(&key)
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?
        .map(|row| rows::text(&row, "engineClassName"))
        .transpose()?
        .ok_or(PageError::NotFound)?;
    let base = engine_uri(&class)?;
    let request = LoginRequest::new(method, uri.clone(), headers, &body);
    let can_global = viewer.user.is_admin;
    if request.is_post() && request.exists("__form__") {
        web_edit::check_form_post(state, &viewer, &request)?;
        let name = posted_name(&request)?;
        let owner = if can_global && request.bool("global") {
            SCOPE_GLOBAL
        } else {
            viewer.user.phid.as_str()
        };
        let existing = load_named_queries(
            database,
            "userPHID = ? AND engineClassName = ? AND queryKey = ?",
            &[owner, &class, &key],
        )
        .await?;
        if !existing.is_empty() {
            return Err(PageError::Fallback("queries saved twice"));
        }
        let sql = format!(
            "INSERT INTO {} (userPHID, engineClassName, queryName, queryKey, dateCreated, \
             dateModified, isBuiltin, isDisabled, sequence) VALUES (?, ?, ?, ?, ?, ?, 0, 0, 0)",
            database.table("search", "search_namedquery")
        );
        phab_db::sqlx::query(&sql)
            .bind(owner)
            .bind(&class)
            .bind(&name)
            .bind(&key)
            .bind(state.now())
            .bind(state.now())
            .execute(database.pool())
            .await
            .map_err(phab_db::DbError::from)?;
        return Ok(request.redirect(state.config(), &management_uri(&class)?));
    }
    let current = uri.path_and_query().map_or("/", |path| path.as_str());
    Ok(Page(EditPage {
        shell: Shell::for_user(state.config(), &viewer, "Save Query", current),
        title: "Save Query",
        action: uri.path().to_owned(),
        name: String::new(),
        can_global,
        // getQueryResultsPageURI().
        cancel: format!("{base}query/{key}/"),
    })
    .into_response())
}

/// `GET|POST /search/edit/id/<id>/`: renames a saved query.
pub(crate) async fn rename<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path(id): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    start(state, &viewer).await?;
    let query = editable_by_id(state, &viewer, &id).await?;
    // The saved query it names must still exist.
    let database = state.database();
    let sql = format!(
        "SELECT 1 FROM {} WHERE queryKey = ?",
        database.table("search", "search_savedquery")
    );
    if phab_db::sqlx::query(&sql)
        .bind(&query.query_key)
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?
        .is_none()
    {
        return Err(PageError::NotFound);
    }
    let manage = management_uri(&query.engine_class)?;
    let request = LoginRequest::new(method, uri.clone(), headers, &body);
    if request.is_post() && request.exists("__form__") {
        web_edit::check_form_post(state, &viewer, &request)?;
        let name = posted_name(&request)?;
        // Lisk saves every column; only these change.
        let sql = format!(
            "UPDATE {} SET queryName = ?, dateModified = ? WHERE id = ?",
            database.table("search", "search_namedquery")
        );
        phab_db::sqlx::query(&sql)
            .bind(&name)
            .bind(state.now())
            .bind(query.id)
            .execute(database.pool())
            .await
            .map_err(phab_db::DbError::from)?;
        return Ok(request.redirect(state.config(), &manage));
    }
    let current = uri.path_and_query().map_or("/", |path| path.as_str());
    Ok(Page(EditPage {
        shell: Shell::for_user(state.config(), &viewer, "Edit Saved Query", current),
        title: "Edit Saved Query",
        action: uri.path().to_owned(),
        name: query.query_name,
        can_global: false,
        cancel: manage,
    })
    .into_response())
}

/// `GET|POST /search/delete/id/<id>/`: deletes a saved query, or disables
/// (enables) a builtin query's row.
pub(crate) async fn delete<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path(id): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    start(state, &viewer).await?;
    let query = editable_by_id(state, &viewer, &id).await?;
    let manage = management_uri(&query.engine_class)?;
    let request = LoginRequest::new(method, uri.clone(), headers, &body);
    if request.exists("__ajax__") || request.exists("__wflow__") {
        return Err(PageError::Fallback("a workflow request"));
    }
    let database = state.database();
    let table = database.table("search", "search_namedquery");
    if request.is_post() && request.exists("__form__") && request.exists("__dialog__") {
        web_edit::check_form_post(state, &viewer, &request)?;
        if query.is_builtin {
            let sql = format!("UPDATE {table} SET isDisabled = ?, dateModified = ? WHERE id = ?");
            phab_db::sqlx::query(&sql)
                .bind(i64::from(!query.is_disabled))
                .bind(state.now())
                .bind(query.id)
                .execute(database.pool())
                .await
                .map_err(phab_db::DbError::from)?;
        } else {
            let sql = format!("DELETE FROM {table} WHERE id = ?");
            phab_db::sqlx::query(&sql)
                .bind(query.id)
                .execute(database.pool())
                .await
                .map_err(phab_db::DbError::from)?;
        }
        return Ok(request.redirect(state.config(), &manage));
    }
    let (title, button) = match (query.is_builtin, query.is_disabled) {
        (true, true) => ("Enable Query?", "Enable Query"),
        (true, false) => ("Disable Query?", "Disable Query"),
        (false, _) => ("Really Delete Query?", "Delete Query"),
    };
    let text = match (query.is_builtin, query.is_disabled) {
        (true, true) => format!(
            "Enable the built-in query \"{}\"? It will appear in your menu again.",
            query.query_name
        ),
        (true, false) => format!(
            "This built-in query can not be deleted, but you can disable it so it does not \
             appear in your query menu. You can enable it again later. Disable built-in query \
             \"{}\"?",
            query.query_name
        ),
        (false, _) => format!(
            "Really delete the query \"{}\"? You can not undo this. Remember all the great \
             times you had filtering results together?",
            query.query_name
        ),
    };
    Ok(project_edit::dialog_page(
        state,
        &viewer,
        &uri,
        (title, vec![text], Some(button)),
        vec![("__dialog__", "1".to_owned())],
        manage,
    )
    .into_response())
}

/// `GET|POST /search/default/<key>/<engine>/`: pins a saved query as the
/// viewer's default query of the engine.
pub(crate) async fn pin<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path((key, class)): Path<(String, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    start(state, &viewer).await?;
    let manage = management_uri(&class)?;
    let database = state.database();
    let found = load_named_queries(
        database,
        "engineClassName = ? AND queryKey = ? AND userPHID IN (?, ?)",
        &[&class, &key, viewer.user.phid.as_str(), SCOPE_GLOBAL],
    )
    .await?;
    if found.is_empty() {
        // isBuiltinQuery() needs the engine's builtin queries.
        return Err(PageError::Fallback("pinning builtin queries"));
    }
    if found.len() > 1 {
        // executeOne() fails.
        return Err(PageError::Fallback("queries saved twice"));
    }
    let request = LoginRequest::new(method, uri.clone(), headers, &body);
    if request.exists("__ajax__") || request.exists("__wflow__") {
        return Err(PageError::Fallback("a workflow request"));
    }
    if request.is_post() && request.exists("__form__") {
        web_edit::check_form_post(state, &viewer, &request)?;
        let table = database.table("search", "search_namedqueryconfig");
        let sql = format!(
            "SELECT id, properties FROM {table} WHERE engineClassName = ? AND scopePHID = ?"
        );
        let existing = phab_db::sqlx::query(&sql)
            .bind(&class)
            .bind(viewer.user.phid.as_str())
            .fetch_optional(database.pool())
            .await
            .map_err(phab_db::DbError::from)?;
        if let Some(row) = existing {
            let id = rows::int(&row, "id")?;
            let mut properties = match serde_json::from_str(&rows::text(&row, "properties")?) {
                Ok(Value::Object(properties)) => properties,
                Ok(Value::Array(list)) if list.is_empty() => Map::new(),
                _ => return Err(PageError::Fallback("unusual query configurations")),
            };
            properties.insert(PROPERTY_PINNED.to_owned(), Value::String(key.clone()));
            let sql = format!("UPDATE {table} SET properties = ?, dateModified = ? WHERE id = ?");
            phab_db::sqlx::query(&sql)
                .bind(php::json_encode(&Value::Object(properties)))
                .bind(state.now())
                .bind(id)
                .execute(database.pool())
                .await
                .map_err(phab_db::DbError::from)?;
        } else {
            let mut properties = Map::new();
            properties.insert(PROPERTY_PINNED.to_owned(), Value::String(key.clone()));
            let sql = format!(
                "INSERT INTO {table} (engineClassName, scopePHID, properties, dateCreated, \
                 dateModified) VALUES (?, ?, ?, ?, ?)"
            );
            phab_db::sqlx::query(&sql)
                .bind(&class)
                .bind(viewer.user.phid.as_str())
                .bind(php::json_encode(&Value::Object(properties)))
                .bind(state.now())
                .bind(state.now())
                .execute(database.pool())
                .await
                .map_err(phab_db::DbError::from)?;
        }
        return Ok(request.redirect(state.config(), &manage));
    }
    Ok(project_edit::dialog(
        state,
        &viewer,
        &uri,
        (
            "Set Default Query",
            vec!["This query will become your default query in the current application."],
            Some("Set Default Query"),
        ),
        Vec::new(),
        manage,
    ))
}

/// The routes of the saved queries.
pub(crate) fn routes<S: WebState>() -> Router<Arc<S>> {
    Router::new()
        .route(
            "/search/edit/key/{key}/",
            routing::get(save::<S>).post(save::<S>),
        )
        .route(
            "/search/edit/id/{id}/",
            routing::get(rename::<S>).post(rename::<S>),
        )
        .route(
            "/search/delete/id/{id}/",
            routing::get(delete::<S>).post(delete::<S>),
        )
        .route(
            "/search/default/{key}/{engine}/",
            routing::get(pin::<S>).post(pin::<S>),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engines_have_their_uris() {
        assert_eq!(
            management_uri("DifferentialRevisionSearchEngine").unwrap(),
            "/differential/query/edit/"
        );
        assert!(management_uri("ManiphestTaskSearchEngine").is_err());
    }
}
