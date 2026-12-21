//! `/diffusion/picture/<id>/` (`DiffusionRepositoryProfilePictureController`):
//! the repository's picture. Rust saves the choice of the default picture
//! (`PHID-VOID`: the repository saved without a picture, no transaction),
//! after PHP's checks (the repository's 404, the policy exceptions of its
//! view and edit capabilities, the CSRF token).
//!
//! Left to PHP (`421`): the form (it loads the builtin images with
//! `PhabricatorFile::loadBuiltin()`, which writes the files it lacks),
//! uploads and every other picture (a thumbnail made with PHP's image
//! library), files the viewer can't see (PHP's unhandled exception), and
//! workflow requests. A file which doesn't exist is PHP's unhandled
//! exception, drawn by Rust.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::Response;

use crate::error::PageError;
use crate::login::request::LoginRequest;
use crate::state::WebState;
use crate::viewer::WebUser;

/// `PhabricatorPHIDConstants::PHID_VOID`: the form's choice of the default
/// picture.
const PHID_VOID: &str = "PHID-VOID-00000000000000000000";

/// The fields of requests PHP answers otherwise.
const UNSUPPORTED_FIELDS: &[&str] = &[
    "__quicksand__",
    "__ajax__",
    "__wflow__",
    "__metablock__",
    "__hisec__",
    "__dialog__",
];

/// `GET|POST /diffusion/picture/{id}/`.
pub(crate) async fn picture<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path(id): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    let request = LoginRequest::new(method, uri, headers, &body);
    if UNSUPPORTED_FIELDS.iter().any(|field| request.exists(field)) {
        return Err(PageError::Fallback("Ajax and workflow requests"));
    }
    let repository = super::repository_form::editable(state, &viewer, &id).await?;
    let is_form_post = crate::project_edit_page::is_form_post_in(state, &viewer, &request, || {
        crate::error_pages::Controller::new(&super::dialogs::DIFFUSION_DIALOG, "/diffusion/")
    })
    .await?;
    if !is_form_post {
        return Err(PageError::Fallback(
            "the repository picture form (builtin images)",
        ));
    }
    if request.str("phid") != Some(PHID_VOID) {
        let phid = request.str("phid").unwrap_or_default();
        let missing = crate::error_pages::missing_picture_file(state, phid, || {
            crate::error_pages::Controller::new(&super::dialogs::DIFFUSION_DIALOG, "/diffusion/")
        })
        .await?;
        return Err(missing.unwrap_or(PageError::Fallback(
            "repository pictures (image transforms)",
        )));
    }
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    let database = state.database();
    let table = database.table("repository", "repository");
    // `setProfileImagePHID(null)` and `save()`: Lisk saves every column,
    // `details` serialized again by `json_encode()`.
    let row = phab_db::sqlx::query(&format!("SELECT details FROM {table} WHERE id = ?"))
        .bind(repository.id)
        .fetch_one(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    let details = phab_db::rows::opt_text(&row, "details")?.unwrap_or_default();
    let details = match serde_json::from_str::<serde_json::Value>(&details) {
        Ok(value) => phab_core::php::json_encode(&phab_core::php::round_trip(&value)),
        Err(_) => return Err(PageError::Fallback("repository details which aren't JSON")),
    };
    let sql = format!(
        "UPDATE {table} SET profileImagePHID = NULL, details = ?, dateModified = ? WHERE id = ?"
    );
    phab_db::sqlx::query(&sql)
        .bind(details)
        .bind(state.now())
        .bind(repository.id)
        .execute(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    Ok(request.redirect(state.config(), &repository.uri()))
}
