//! `/file/delete/<id>/` (`PhabricatorFileDeleteController`): the "Really
//! delete file?" dialog, shown as a page, and its post, which
//! `PhabricatorFileEditor` writes (`file:delete`, see
//! [`phab_app_files::editor`]) with a web content source before the
//! redirect to `/file/`.
//!
//! Only the file's author may edit it (`CAN_EDIT` is "no one" but for the
//! author), so the controller's 403 for other viewers never shows: they
//! get PHP's policy page.
//!
//! Left to PHP (`421`, before writing): workflow (Ajax) requests, invalid
//! CSRF tokens, read-only installs, files the viewer can't see or edit
//! (PHP's policy page) and what the editor leaves to PHP.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::{IntoResponse, Response};
use phab_app_files::editor::{self, Change, EditError};
use phab_app_files::{self as files, File};

use super::{APPLICATION, FileDialog, load_visible};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::login::request::LoginRequest;
use crate::response::Page;
use crate::shell::Shell;
use crate::state::WebState;
use crate::viewer::WebUser;
use crate::web_edit;

/// An editor's error as a page error.
pub(super) fn edit_error(error: EditError) -> PageError {
    match error {
        EditError::Db(error) => PageError::from(error),
        // The form shows PHP's errors.
        EditError::Invalid(_) => PageError::Fallback("edits PHP refuses"),
        EditError::Unsupported(reason) => PageError::Fallback(reason),
    }
}

/// The file `id` the viewer can see and edit, unless it was deleted
/// (`withIsDeleted(false)`, `requireCapabilities()`).
pub(super) async fn load_editable<S: WebState>(
    state: &S,
    viewer: &WebUser,
    id: i64,
) -> Result<File, PageError> {
    viewer.require_application(state, APPLICATION).await?;
    let phid = files::load_by_ids(state.database(), &[id])
        .await?
        .into_iter()
        .next()
        .ok_or(PageError::NotFound)?
        .phid;
    let file = load_visible(state, viewer, &phid).await?;
    if file.author_phid.as_ref() != Some(&viewer.user.phid) {
        // `PhabricatorFile::getPolicy()`: no one but the author edits.
        return Err(crate::error_pages::edit_rejection(
            state,
            viewer,
            (&file.monogram(), phab_policy::POLICY_NOONE),
            &["The user who uploaded a file can always view and edit it."],
            crate::error_pages::Controller::new(&super::FILES_DIALOG, "/file/"),
        )
        .await);
    }
    Ok(file)
}

/// Writes `changes` of `file` as the viewer.
pub(super) async fn apply<S: WebState>(
    state: &S,
    viewer: &WebUser,
    file: &File,
    changes: &[Change],
) -> Result<(), PageError> {
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    let database = state.database();
    let plan = editor::plan(database, &file.phid, viewer.user.phid.as_str(), changes)
        .await
        .map_err(edit_error)?;
    editor::write(database, &plan, state.now())
        .await
        .map_err(edit_error)
}

/// `GET|POST /file/delete/{id}/`.
pub(crate) async fn delete<S: WebState>(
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
    let file = load_editable(state, &viewer, id).await?;
    if request.is_post() && request.exists("__form__") {
        web_edit::check_form_post(state, &viewer, &request)?;
        apply(state, &viewer, &file, &[Change::Delete]).await?;
        return Ok(request.redirect(state.config(), "/file/"));
    }
    let current = uri.path_and_query().map_or("/", |path| path.as_str());
    let shell = Shell::for_user(state.config(), &viewer, "Really delete file?", current);
    let cancel = format!("/{}", file.monogram());
    let dialog = FileDialog::new(
        shell,
        "Really delete file?",
        uri.path(),
        ("Cancel", &cancel),
    )
    .paragraph(format!(
        "Permanently delete \"{}\"? This action can not be undone.",
        escape(&file.name)
    ))
    .submit("Delete");
    Ok(Page(dialog).into_response())
}
