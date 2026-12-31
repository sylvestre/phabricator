//! The saved queries of the search engines (`PhabricatorNamedQuery`, the
//! `search_namedquery` rows) and the pinned default query of an engine
//! (`PhabricatorNamedQueryConfig`): saving a query (`/search/edit/key/
//! <key>/`, `PhabricatorSearchEditController`), renaming one
//! (`/search/edit/id/<id>/`), deleting it or, for a builtin query's row,
//! disabling or enabling it (`/search/delete/id/<id>/`,
//! `PhabricatorSearchDeleteController`), disabling a builtin query which
//! has no row yet (`/search/delete/key/<key>/<engine>/`), pinning one as
//! the default (`/search/default/<key>/<engine>/`,
//! `PhabricatorSearchDefaultController`), and saving the order of every
//! query (`/search/order/<engine>/`, `PhabricatorSearchOrderController`,
//! which stores the builtin queries without rows as new rows). The forms
//! and dialogs are Rust pages; the rows are written as Lisk saves them.
//!
//! Only the engines of the pages Rust has, whose URIs and builtin queries
//! Rust knows ([`crate::search_engines`]), are ported. An empty name shows
//! the form again with PHP's error (in the Phabricator style); builtin
//! keys longer than their column and builtin queries disabled twice get
//! PHP's query exceptions, after the rows PHP saves before. Left to PHP
//! (`421`): other engines, queries saved twice, global queries the viewer can't edit (PHP's policy exception),
//! workflow requests (but the order's, which PHP's drag and drop posts and
//! which is answered as PHP answers it) and invalid CSRF tokens.
//! Logged-out visitors of a public install get what PHP's
//! `willBeginExecution()` delegates to on these users-only controllers
//! ([`crate::viewer::UsersOnly`]): the login page, or the "Login Required"
//! dialog of a workflow request.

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
use crate::search_engines::{self, Builtin, SearchEngine};
use crate::shell::Shell;
use crate::state::WebState;
use crate::style::Style;
use crate::viewer::WebUser;
use crate::{project_edit, saved_query_pages as pages, web_edit, workflow};

/// `PhabricatorNamedQuery::SCOPE_GLOBAL`.
const SCOPE_GLOBAL: &str = "scope.global";

/// `PhabricatorNamedQueryConfig::PROPERTY_PINNED`.
const PROPERTY_PINNED: &str = "pinned";

/// The engine `class` Rust knows.
fn find_engine(class: &str) -> Result<&'static SearchEngine, PageError> {
    search_engines::find(class).ok_or(PageError::Fallback("queries of search engines not ported"))
}

/// The base of the URIs of an engine Rust knows.
fn engine_uri(class: &str) -> Result<&'static str, PageError> {
    Ok(find_engine(class)?.uri)
}

/// `getQueryManagementURI()`.
fn management_uri(class: &str) -> Result<String, PageError> {
    Ok(find_engine(class)?.management_uri())
}

/// `getBuiltinQueries()`: the builtin `(key, name)` of `key`, and its
/// sequence (`(1 << 24) + n`).
fn builtin_query(engine: &SearchEngine, viewer: &WebUser, key: &str) -> Option<(Builtin, i64)> {
    engine
        .builtin_queries(viewer.user.is_admin)
        .into_iter()
        .zip(BUILTIN_SEQUENCE..)
        .find(|((builtin, _), _)| *builtin == key)
}

/// The byte length of `queryKey` (`text12`).
const QUERY_KEY_LENGTH: usize = 12;

/// The sequence of the first builtin query.
const BUILTIN_SEQUENCE: i64 = 1 << 24;

/// A `search_namedquery` row.
struct NamedQuery {
    id: i64,
    user_phid: String,
    engine_class: String,
    query_key: String,
    query_name: String,
    is_builtin: bool,
    is_disabled: bool,
    sequence: i64,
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
        "SELECT id, userPHID, engineClassName, queryKey, queryName, isBuiltin, isDisabled, \
         sequence FROM {} WHERE {condition}",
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
                sequence: rows::int(row, "sequence")?,
            })
        })
        .collect::<Result<_, phab_db::DbError>>()?;
    Ok(queries)
}

/// `PhabricatorNamedQueryQuery::withIDs()` requiring `CAN_VIEW` and
/// `CAN_EDIT`: 404 for queries the viewer can't see; a query the viewer
/// sees but can't edit (a global one, for others than administrators)
/// raises PHP's policy exception ([`edit_rejection()`]).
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
        return Err(edit_rejection(state, viewer).await);
    }
    Ok(query)
}

/// The policy exception of a named query the viewer sees but can't edit
/// (`rejectObject()` for `CAN_EDIT`): a named query has no PHID, so its
/// handle is `PHID-VOID`'s; its policy is "no one", and its special rule
/// `describeAutomaticCapability()`'s.
async fn edit_rejection<S: WebState>(state: &S, viewer: &WebUser) -> PageError {
    crate::error_pages::edit_rejection(
        state,
        viewer,
        ("Unknown Object (VOID)", phab_policy::POLICY_NOONE),
        &["The queries you have saved are private. Only you can view or edit them."],
        crate::saved_query_pages::controller(),
    )
    .await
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

/// The name a post gives a query (`getStr('name')`); none for an empty one,
/// for which PHP shows the form again with an error.
fn posted_name(request: &LoginRequest) -> Option<String> {
    let name = request.str("name").unwrap_or_default();
    (!name.is_empty()).then(|| name.to_owned())
}

/// The form again after a post without a name ("You must name the
/// query."), in the Phabricator style; the modern style and workflow
/// requests are left to PHP.
async fn unnamed<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
    form: pages::EditForm<'_>,
) -> Result<Response, PageError> {
    if workflow::is_workflow(request)
        || Style::from_headers(request.headers()) != Style::Phabricator
    {
        return Err(PageError::Fallback("queries without a name"));
    }
    pages::edit_page(state, viewer, request.headers(), form).await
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
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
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
        let global = can_global && request.bool("global");
        let Some(name) = posted_name(&request) else {
            let form = pages::EditForm {
                title: "Save Query",
                icon: "fa-search",
                name: Some(""),
                can_global,
                cancel_uri: format!("{base}query/{key}/"),
                unnamed: true,
                global,
            };
            return unnamed(state, &viewer, &request, form).await;
        };
        let owner = if global {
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
    if workflow::is_workflow(&request) {
        return Err(PageError::Fallback("a workflow request"));
    }
    if Style::from_headers(request.headers()) == Style::Phabricator {
        return pages::edit_page(
            state,
            &viewer,
            request.headers(),
            pages::EditForm {
                title: "Save Query",
                icon: "fa-search",
                name: None,
                can_global,
                cancel_uri: format!("{base}query/{key}/"),
                unnamed: false,
                global: false,
            },
        )
        .await;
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
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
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
        let Some(name) = posted_name(&request) else {
            let form = pages::EditForm {
                title: "Edit Saved Query",
                icon: "fa-pencil",
                name: Some(""),
                can_global: false,
                cancel_uri: manage,
                unnamed: true,
                global: false,
            };
            return unnamed(state, &viewer, &request, form).await;
        };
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
    if workflow::is_workflow(&request) {
        return Err(PageError::Fallback("a workflow request"));
    }
    if Style::from_headers(request.headers()) == Style::Phabricator {
        return pages::edit_page(
            state,
            &viewer,
            request.headers(),
            pages::EditForm {
                title: "Edit Saved Query",
                icon: "fa-pencil",
                name: Some(&query.query_name),
                can_global: false,
                cancel_uri: manage,
                unnamed: false,
                global: false,
            },
        )
        .await;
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
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path(id): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    let request = LoginRequest::new(method, uri, headers, &body);
    let result = delete_query(state, &viewer, &id, &request).await;
    pages::workflow_result(&request, result)
}

async fn delete_query<S: WebState>(
    state: &S,
    viewer: &WebUser,
    id: &str,
    request: &LoginRequest,
) -> Result<Response, PageError> {
    start(state, viewer).await?;
    let query = editable_by_id(state, viewer, id).await?;
    let manage = management_uri(&query.engine_class)?;
    let php = pages::is_php_markup(request);
    let writes = if php {
        pages::is_dialog_form_post(state, viewer, request).await?
    } else if request.is_post() && request.exists("__form__") && request.exists("__dialog__") {
        web_edit::check_form_post(state, viewer, request)?;
        true
    } else {
        false
    };
    let database = state.database();
    let table = database.table("search", "search_namedquery");
    if writes {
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
        return pages::redirect(state, viewer, request, &manage).await;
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
        (true, false) => disable_text(&query.query_name),
        (false, _) => format!(
            "Really delete the query \"{}\"? You can not undo this. Remember all the great \
             times you had filtering results together?",
            query.query_name
        ),
    };
    if php {
        // A bare `AphrontDialogView`: no submit URI.
        let dialog = pages::text_dialog(title, &text, button, None, manage);
        return pages::answer(state, viewer, request, &dialog).await;
    }
    Ok(project_edit::dialog_page(
        state,
        viewer,
        &request.uri,
        (title, vec![text], Some(button)),
        vec![("__dialog__", "1".to_owned())],
        manage,
    )
    .into_response())
}

/// The text of the dialog disabling a builtin query.
fn disable_text(name: &str) -> String {
    format!(
        "This built-in query can not be deleted, but you can disable it so it does not appear \
         in your query menu. You can enable it again later. Disable built-in query \"{name}\"?"
    )
}

/// `GET|POST /search/default/<key>/<engine>/`: pins a saved query as the
/// viewer's default query of the engine.
pub(crate) async fn pin<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path((key, class)): Path<(String, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    let request = LoginRequest::new(method, uri, headers, &body);
    let result = pin_query(state, &viewer, (&key, &class), &request).await;
    pages::workflow_result(&request, result)
}

async fn pin_query<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (key, class): (&str, &str),
    request: &LoginRequest,
) -> Result<Response, PageError> {
    start(state, viewer).await?;
    let engine = find_engine(class)?;
    let manage = engine.management_uri();
    let database = state.database();
    let found = load_named_queries(
        database,
        "engineClassName = ? AND queryKey = ? AND userPHID IN (?, ?)",
        &[class, key, viewer.user.phid.as_str(), SCOPE_GLOBAL],
    )
    .await?;
    if found.is_empty() && builtin_query(engine, viewer, key).is_none() {
        return Err(PageError::NotFound);
    }
    if found.len() > 1 {
        // executeOne() fails.
        return Err(PageError::Fallback("queries saved twice"));
    }
    let php = pages::is_php_markup(request);
    let writes = if php {
        pages::is_form_post(state, viewer, request).await?
    } else if request.is_post() && request.exists("__form__") {
        web_edit::check_form_post(state, viewer, request)?;
        true
    } else {
        false
    };
    if writes {
        let table = database.table("search", "search_namedqueryconfig");
        let sql = format!(
            "SELECT id, properties FROM {table} WHERE engineClassName = ? AND scopePHID = ?"
        );
        let existing = phab_db::sqlx::query(&sql)
            .bind(class)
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
            properties.insert(PROPERTY_PINNED.to_owned(), Value::String(key.to_owned()));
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
            properties.insert(PROPERTY_PINNED.to_owned(), Value::String(key.to_owned()));
            let sql = format!(
                "INSERT INTO {table} (engineClassName, scopePHID, properties, dateCreated, \
                 dateModified) VALUES (?, ?, ?, ?, ?)"
            );
            phab_db::sqlx::query(&sql)
                .bind(class)
                .bind(viewer.user.phid.as_str())
                .bind(php::json_encode(&Value::Object(properties)))
                .bind(state.now())
                .bind(state.now())
                .execute(database.pool())
                .await
                .map_err(phab_db::DbError::from)?;
        }
        return pages::redirect(state, viewer, request, &manage).await;
    }
    let title = "Set Default Query";
    let text = "This query will become your default query in the current application.";
    if php {
        // `newDialog()`: posted to the request's path.
        let dialog = pages::text_dialog(
            title,
            text,
            title,
            Some(request.uri.path().to_owned()),
            manage,
        );
        return pages::answer(state, viewer, request, &dialog).await;
    }
    Ok(project_edit::dialog(
        state,
        viewer,
        &request.uri,
        (title, vec![text], Some(title)),
        Vec::new(),
        manage,
    ))
}

/// `GET|POST /search/delete/key/<key>/<engine>/`: disables a builtin
/// query which has no row, by saving it as a disabled row.
pub(crate) async fn delete_builtin<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path((key, class)): Path<(String, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    let request = LoginRequest::new(method, uri, headers, &body);
    let result = disable_builtin(state, &viewer, (&key, &class), &request).await;
    pages::workflow_result(&request, result)
}

async fn disable_builtin<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (key, class): (&str, &str),
    request: &LoginRequest,
) -> Result<Response, PageError> {
    start(state, viewer).await?;
    let engine = find_engine(class)?;
    let ((key, name), sequence) = builtin_query(engine, viewer, key).ok_or(PageError::NotFound)?;
    // A builtin query is global: only administrators may edit it
    // (`requireCapability()` of `CAN_EDIT`; every viewer sees it).
    if !viewer.user.is_admin {
        return Err(edit_rejection(state, viewer).await);
    }
    let manage = engine.management_uri();
    let php = pages::is_php_markup(request);
    let writes = if php {
        pages::is_dialog_form_post(state, viewer, request).await?
    } else if request.is_post() && request.exists("__form__") && request.exists("__dialog__") {
        web_edit::check_form_post(state, viewer, request)?;
        true
    } else {
        false
    };
    if writes {
        if key.len() > QUERY_KEY_LENGTH {
            // The column refuses the key (strict mode).
            return Err(too_long_key());
        }
        let database = state.database();
        let existing = load_named_queries(
            database,
            "userPHID = ? AND engineClassName = ? AND queryKey = ?",
            &[SCOPE_GLOBAL, engine.class, key],
        )
        .await?;
        if !existing.is_empty() {
            // The new row breaks the unique key.
            return Err(PageError::Unhandled(Box::new(
                crate::error_pages::Unhandled {
                    class: "AphrontDuplicateKeyQueryException",
                    message: format!(
                        "#1062: Duplicate entry '{SCOPE_GLOBAL}-{}-{key}' for key 'key_userquery'",
                        engine.class
                    ),
                    controller: crate::saved_query_pages::controller(),
                    node_ids: 0,
                    metadata: Vec::new(),
                },
            )));
        }
        let query = NewQuery {
            engine_class: engine.class,
            query_key: key,
            query_name: name,
            is_disabled: true,
            sequence,
        };
        insert_builtin(state, &query).await?;
        return pages::redirect(state, viewer, request, &manage).await;
    }
    let text = disable_text(name);
    if php {
        let dialog = pages::text_dialog("Disable Query?", &text, "Disable Query", None, manage);
        return pages::answer(state, viewer, request, &dialog).await;
    }
    Ok(project_edit::dialog_page(
        state,
        viewer,
        &request.uri,
        ("Disable Query?", vec![text], Some("Disable Query")),
        vec![("__dialog__", "1".to_owned())],
        manage,
    )
    .into_response())
}

/// A builtin query saved as a row (`getBuiltinQueries()` then `save()`).
struct NewQuery<'a> {
    engine_class: &'a str,
    query_key: &'a str,
    query_name: &'a str,
    is_disabled: bool,
    sequence: i64,
}

/// Inserts a builtin query's row, global.
async fn insert_builtin<S: WebState>(state: &S, query: &NewQuery<'_>) -> Result<(), PageError> {
    let database = state.database();
    let sql = format!(
        "INSERT INTO {} (userPHID, engineClassName, queryName, queryKey, dateCreated, \
         dateModified, isBuiltin, isDisabled, sequence) VALUES (?, ?, ?, ?, ?, ?, 1, ?, ?)",
        database.table("search", "search_namedquery")
    );
    phab_db::sqlx::query(&sql)
        .bind(SCOPE_GLOBAL)
        .bind(query.engine_class)
        .bind(query.query_name)
        .bind(query.query_key)
        .bind(state.now())
        .bind(state.now())
        .bind(i64::from(query.is_disabled))
        .bind(query.sequence)
        .execute(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    Ok(())
}

/// A query of `loadAllNamedQueries()`: a row, or a builtin query without
/// one.
enum Listed {
    Row(NamedQuery),
    Builtin(Builtin),
}

/// `loadAllNamedQueries()`: the viewer's and the global rows of the
/// engine, builtin rows named as their builtin query (or left out when it
/// is gone), by scope (the viewer's first), sequence and ID; then the
/// builtin queries without rows. Rows of the same key in both scopes are
/// left to PHP (`mpull()` keeps one of them by the query's order).
async fn all_named_queries<S: WebState>(
    state: &S,
    viewer: &WebUser,
    engine: &SearchEngine,
) -> Result<Vec<Listed>, PageError> {
    let builtins = engine.builtin_queries(viewer.user.is_admin);
    let mut rows = load_named_queries(
        state.database(),
        "engineClassName = ? AND userPHID IN (?, ?)",
        &[engine.class, viewer.user.phid.as_str(), SCOPE_GLOBAL],
    )
    .await?;
    for (index, row) in rows.iter().enumerate() {
        if rows[index + 1..]
            .iter()
            .any(|other| other.query_key == row.query_key)
        {
            return Err(PageError::Fallback("queries saved in both scopes"));
        }
    }
    let mut remaining = builtins;
    rows.retain_mut(|row| {
        let builtin = remaining.iter().position(|(key, _)| *key == row.query_key);
        let keep = match (row.is_builtin, builtin) {
            (true, Some(index)) => {
                remaining[index].1.clone_into(&mut row.query_name);
                true
            }
            (true, None) => false,
            (false, _) => true,
        };
        if let Some(index) = builtin {
            remaining.remove(index);
        }
        keep
    });
    rows.sort_by_key(|row| (i64::from(row.is_global()), row.sequence, row.id));
    let mut listed: Vec<Listed> = rows.into_iter().map(Listed::Row).collect();
    listed.extend(remaining.into_iter().map(Listed::Builtin));
    Ok(listed)
}

impl Listed {
    fn key(&self) -> &str {
        match self {
            Self::Row(row) => &row.query_key,
            Self::Builtin((key, _)) => key,
        }
    }
}

/// `getStrList()`: the items between commas and whitespace.
fn str_list(text: &str) -> Vec<&str> {
    text.split(|character: char| character == ',' || character.is_ascii_whitespace())
        .filter(|item| !item.is_empty())
        .collect()
}

/// `GET /search/order/<engine>/`, which the saved query pages only name
/// for their sortable list's posts: `validateCSRF()` raises PHP's exception
/// (`AphrontMalformedRequestException`) on a load without a token, before
/// the engine is checked; logged-out visitors get the login page first
/// (`shouldRequireLogin()`). A load with a valid token, which would save
/// the order, is PHP's.
pub(crate) async fn order_page<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    uri: Uri,
    headers: HeaderMap,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    viewer
        .require_application(state, crate::system::search::APPLICATION)
        .await?;
    let request = LoginRequest::new(Method::GET, uri, headers, &Bytes::new());
    if crate::workflow::has_valid_csrf(state, &viewer, &request)? {
        return Err(PageError::Fallback("orders which aren't posts"));
    }
    Err(PageError::InvalidCsrf(Some(Box::new(pages::controller()))))
}

/// `POST /search/order/<engine>/`: saves the order of every query of the
/// engine, the posted keys first, then the others as they were; each row
/// saved again (with every column and a new `dateModified`), the builtin
/// queries without rows as new global rows.
pub(crate) async fn order<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path(class): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    start(state, &viewer).await?;
    let request = LoginRequest::new(method, uri, headers.clone(), &body);
    if !request.is_post() {
        return Err(PageError::Fallback("orders which aren't posts"));
    }
    // `validateCSRF()`: the field, or the header of Ajax requests.
    if !crate::workflow::has_valid_csrf(state, &viewer, &request)? {
        return Err(PageError::Fallback("invalid CSRF tokens"));
    }
    let engine = find_engine(&class)?;
    let mut queries = all_named_queries(state, &viewer, engine).await?;
    // `array_select_keys($queries, $order) + $queries`.
    let mut ordered: Vec<Listed> = Vec::new();
    for key in request.str("order").map(str_list).unwrap_or_default() {
        if let Some(index) = queries.iter().position(|query| query.key() == key) {
            ordered.push(queries.remove(index));
        }
    }
    ordered.append(&mut queries);
    // PHP saves the queries one after the other; a builtin key longer than
    // the column fails (strict mode) after the queries saved before it.
    let too_long =
        |query: &Listed| matches!(query, Listed::Builtin((key, _)) if key.len() > QUERY_KEY_LENGTH);
    let failing = ordered.iter().position(too_long);
    if let Some(index) = failing {
        ordered.truncate(index);
    }
    let database = state.database();
    let table = database.table("search", "search_namedquery");
    let mut transaction = database
        .pool()
        .begin()
        .await
        .map_err(phab_db::DbError::from)?;
    for (sequence, query) in (1_i64..).zip(&ordered) {
        match query {
            Listed::Row(row) => {
                let sql = format!(
                    "UPDATE {table} SET queryName = ?, sequence = ?, dateModified = ? WHERE id = ?"
                );
                phab_db::sqlx::query(&sql)
                    .bind(&row.query_name)
                    .bind(sequence)
                    .bind(state.now())
                    .bind(row.id)
                    .execute(&mut *transaction)
                    .await
                    .map_err(phab_db::DbError::from)?;
            }
            Listed::Builtin((key, name)) => {
                let sql = format!(
                    "INSERT INTO {table} (userPHID, engineClassName, queryName, queryKey, \
                     dateCreated, dateModified, isBuiltin, isDisabled, sequence) VALUES (?, ?, \
                     ?, ?, ?, ?, 1, 0, ?)"
                );
                phab_db::sqlx::query(&sql)
                    .bind(SCOPE_GLOBAL)
                    .bind(engine.class)
                    .bind(*name)
                    .bind(*key)
                    .bind(state.now())
                    .bind(state.now())
                    .bind(sequence)
                    .execute(&mut *transaction)
                    .await
                    .map_err(phab_db::DbError::from)?;
            }
        }
    }
    transaction.commit().await.map_err(phab_db::DbError::from)?;
    if failing.is_some() {
        return Err(too_long_key());
    }
    // `AphrontAjaxResponse` without content.
    let body = "for (;;);{\"error\":null,\"payload\":null}".to_owned();
    Ok(crate::datasource::ajax_response(state, &headers, body))
}

/// The `AphrontQueryException` of a builtin key longer than the `queryKey`
/// column (MySQL's error 1406, in strict mode).
fn too_long_key() -> PageError {
    PageError::Unhandled(Box::new(crate::error_pages::Unhandled {
        class: "AphrontQueryException",
        message: "#1406: Data too long for column 'queryKey' at row 1".to_owned(),
        controller: crate::saved_query_pages::controller(),
        node_ids: 0,
        metadata: Vec::new(),
    }))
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
        .route(
            "/search/delete/key/{key}/{engine}/",
            routing::get(delete_builtin::<S>).post(delete_builtin::<S>),
        )
        .route(
            "/search/order/{engine}/",
            routing::get(order_page::<S>).post(order::<S>),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_are_split_like_php() {
        assert_eq!(str_list(" a,b  c,,\nd "), ["a", "b", "c", "d"]);
        assert_eq!(str_list(""), Vec::<&str>::new());
    }

    #[test]
    fn engines_have_their_uris() {
        assert_eq!(
            management_uri("DifferentialRevisionSearchEngine").unwrap(),
            "/differential/query/edit/"
        );
        assert!(management_uri("ManiphestTaskSearchEngine").is_err());
    }
}
