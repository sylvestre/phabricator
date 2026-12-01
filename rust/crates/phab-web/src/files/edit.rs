//! `/file/edit/<id>/` (`PhabricatorFileEditController` with
//! `PhabricatorFileEditEngine`): the edit form of a file, and its post,
//! which Rust's `PhabricatorFileEditor` writes with a web content source.
//!
//! The form posts PHP's fields (`name`, `alt`, `policy.view` and
//! `subscriberPHIDs` with their `.initial` values), so the replay of a post
//! Rust leaves to PHP is PHP's own form post. Rust writes the name and the
//! alternate text; PHP's other transactions have no effect when their
//! values didn't change, and are dropped as `setContinueOnNoEffect()` does.
//!
//! Left to PHP (`421`, before writing): changes to the view policy or the
//! subscribers, a missing field, edits without effect (PHP still saves the
//! file), deleted files (which PHP's form edits), the form of new files (`/file/edit/`) and edit actions, workflow
//! (Ajax) requests, invalid CSRF tokens, files the viewer can't edit, and
//! what the editor leaves to PHP, which includes the validation errors PHP
//! shows on the form.

use std::sync::Arc;

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::{IntoResponse, Response};
use phab_app_files::File;
use phab_app_files::editor::Change;
use phab_core::Phid;
use phab_db::edges;
use serde_json::Value;

use super::delete::{apply, load_editable};
use crate::error::PageError;
use crate::harbormaster::{self, Scope};
use crate::login::request::LoginRequest;
use crate::project_edit::{self, PolicyField};
use crate::response::Page;
use crate::shell::Shell;
use crate::state::WebState;
use crate::viewer::WebUser;
use crate::web_edit;

/// `PhabricatorCookies::COOKIE_SUBMIT`.
const SUBMIT_COOKIE: &str = "phfrm";

#[derive(Template)]
#[template(path = "file_edit.html")]
pub(crate) struct EditPage {
    shell: Shell,
    title: String,
    action: String,
    name: String,
    alt: String,
    policies: Vec<PolicyField>,
    /// The subscribers' names, which the form posts unchanged.
    subscribers: Vec<String>,
    subscriber_phids: Vec<String>,
    cancel: String,
}

/// A field of the post, which PHP's form always has.
fn field<'a>(request: &'a LoginRequest, key: &str) -> Result<&'a str, PageError> {
    request
        .str(key)
        .ok_or(PageError::Fallback("form posts without every field"))
}

/// `getArr()`, else `getStrList()`, of a tokenizer, sorted.
fn token_set(request: &LoginRequest, key: &str) -> Vec<String> {
    let array = request.array(key);
    let mut tokens: Vec<String> = if array.is_empty() {
        request
            .str(key)
            .map(|text| {
                text.split(|character: char| character == ',' || character.is_ascii_whitespace())
                    .filter(|item| !item.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    } else {
        array.into_iter().map(|(_, value)| value).collect()
    };
    tokens.sort();
    tokens.dedup();
    tokens
}

/// The file's subscribers, as the form starts with them.
async fn subscribers<S: WebState>(state: &S, file: &File) -> Result<Vec<Phid>, PageError> {
    Ok(edges::load_destination_phids(
        state.database(),
        std::slice::from_ref(&file.phid),
        &[edges::OBJECT_HAS_SUBSCRIBER],
        None,
    )
    .await?)
}

/// The transactions of the post which have an effect, the name and the
/// alternate text, once the other fields are checked unchanged.
fn changes(
    request: &LoginRequest,
    file: &File,
    subscriber_phids: &[String],
) -> Result<Vec<Change>, PageError> {
    if !request.bool("editEngine") {
        // PHP shows the form again.
        return Err(PageError::Fallback("posts which aren't edit form posts"));
    }
    let name = field(request, "name")?;
    let alt = field(request, "alt")?;
    if field(request, "policy.view")? != file.view_policy {
        return Err(PageError::Fallback("view policy changes"));
    }
    let mut current: Vec<String> = subscriber_phids.to_vec();
    current.sort();
    if token_set(request, "subscriberPHIDs") != current
        || token_set(request, "subscriberPHIDs.initial") != current
    {
        return Err(PageError::Fallback("subscriber changes"));
    }
    let mut changes = Vec::new();
    if name != file.name {
        changes.push(Change::Name(name.to_owned()));
    }
    let old_alt = file.custom_alt_text().cloned().unwrap_or(Value::Null);
    let new_alt = (!alt.is_empty()).then(|| alt.to_owned());
    if old_alt != new_alt.clone().map_or(Value::Null, Value::String) {
        changes.push(Change::AltText(new_alt));
    }
    if changes.is_empty() {
        return Err(PageError::Fallback("edits without effect"));
    }
    Ok(changes)
}

/// `GET|POST /file/edit/{id}/`.
pub(crate) async fn edit<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path(id): Path<i64>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    let request = LoginRequest::new(method, uri.clone(), headers, &body);
    if request.exists("__ajax__") || request.exists("__wflow__") {
        return Err(PageError::Fallback("a workflow request"));
    }
    // The engine's query doesn't skip deleted files, which PHP edits.
    if let Some(file) = phab_app_files::load_by_ids(state.database(), &[id])
        .await?
        .first()
        && phab_app_files::details(state.database(), std::slice::from_ref(&file.phid))
            .await?
            .get(&file.phid)
            .is_some_and(|details| details.is_deleted)
    {
        return Err(PageError::Fallback("deleted files"));
    }
    let file = load_editable(state, &viewer, id).await?;
    let subscriber_phids: Vec<String> = subscribers(state, &file)
        .await?
        .iter()
        .map(ToString::to_string)
        .collect();
    let monogram = format!("/{}", file.monogram());
    if !request.is_post() {
        let title = format!("Edit File: {}", file.name);
        let values = vec![("policy.view", "Visible To", file.view_policy.clone())];
        let scope = Scope::new(state, &viewer);
        let phids: Vec<Phid> = subscriber_phids.iter().map(Phid::new).collect();
        if !phids.iter().all(harbormaster::is_supported) {
            return Err(PageError::Fallback("subscribers Rust doesn't name"));
        }
        let handles = harbormaster::load_handles(state, &scope, &phids).await?;
        let current = uri.path_and_query().map_or("/", |path| path.as_str());
        return Ok(Page(EditPage {
            shell: Shell::for_user(state.config(), &viewer, &title, current),
            title,
            action: format!("/file/edit/{id}/"),
            name: file.name.clone(),
            alt: file
                .custom_alt_text()
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            policies: project_edit::policy_controls(state, &viewer, None, values).await?,
            subscribers: phids
                .iter()
                .map(|phid| harbormaster::handle(&handles, phid).name.clone())
                .collect(),
            subscriber_phids,
            cancel: monogram,
        })
        .into_response());
    }
    web_edit::check_form_post(state, &viewer, &request)?;
    let changes = changes(&request, &file, &subscriber_phids)?;
    apply(state, &viewer, &file, &changes).await?;
    // `newEditResponse()`: the file's page, with the submit cookie.
    let mut request = request;
    request.set_temporary_cookie(
        state.config(),
        SUBMIT_COOKIE,
        "edit-engine/files.file",
        state.now(),
    );
    Ok(request.redirect(state.config(), &monogram))
}
