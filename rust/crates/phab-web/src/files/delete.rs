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
//! The dialog answers PHP's workflow requests (the file page's "Delete
//! File" action) with PHP's JSON, and the post's redirect too
//! ([`crate::workflow`]); in the Phabricator style it is PHP's page of
//! the dialog, under the Files crumb. Posts which aren't form posts show
//! the dialog, as PHP's `isFormPost()` reads them.
//!
//! Left to PHP (`421`, before writing): invalid CSRF tokens, read-only
//! installs, files the viewer can't see or edit (PHP's policy page, and
//! its error to a workflow request) and what the editor leaves to PHP.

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
use crate::phui::views::{Dialog, LazyHtml};
use crate::response::Page;
use crate::shell::Shell;
use crate::state::WebState;
use crate::style::Style;
use crate::viewer::WebUser;

/// An editor's error as a page error.
pub(crate) fn edit_error(error: EditError) -> PageError {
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
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path(id): Path<i64>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    let request = LoginRequest::new(method, uri.clone(), headers, &body);
    let result = answer(state, &viewer, &request, id).await;
    crate::project_edit_page::workflow_result(&request, result)
}

/// [`delete()`], errors not yet turned into PHP's workflow answers.
async fn answer<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
    id: i64,
) -> Result<Response, PageError> {
    let workflow = crate::workflow::is_workflow(request);
    let file = load_editable(state, viewer, id).await?;
    // `isFormPost()`: other posts show the dialog.
    if crate::workflow::is_form_post(request) {
        crate::project_edit_page::is_form_post_in(state, viewer, request, || {
            crate::error_pages::Controller::new(&super::FILES_DIALOG, "/file/")
        })
        .await?;
        apply(state, viewer, &file, &[Change::Delete]).await?;
        return crate::project_edit_page::redirect(state, viewer, request, "/file/").await;
    }
    let uri = &request.uri;
    let cancel = format!("/{}", file.monogram());
    let message = format!(
        "Permanently delete \"{}\"? This action can not be undone.",
        escape(&file.name)
    );
    let phabricator = workflow || Style::from_headers(request.headers()) == Style::Phabricator;
    if phabricator {
        // `appendChild(hsprintf('<p>%s</p>', pht(...)))`: not a
        // paragraph tag, and the whole sentence escaped.
        let child = format!(
            "<p>{}</p>",
            escape(&format!(
                "Permanently delete \"{}\"? This action can not be undone.",
                file.name
            ))
        );
        let dialog = Dialog {
            title: "Really delete file?".to_owned(),
            submit_uri: Some(uri.path().to_owned()),
            children: Some(LazyHtml(Arc::new(move |_| child.clone()))),
            submit: Some("Delete".to_owned()),
            cancel_uri: cancel,
            cancel_text: "Cancel".to_owned(),
            ..Dialog::default()
        };
        if workflow {
            return crate::workflow::dialog(state, viewer, request, &dialog).await;
        }
        if uri.query().is_some() {
            return Err(PageError::Fallback("query parameters"));
        }
        return crate::revision_edit_page::application_dialog_page(
            state,
            viewer,
            request.headers(),
            &dialog,
            (&super::FILES_DIALOG, super::files_crumbs()),
        )
        .await;
    }
    let current = uri.path_and_query().map_or("/", |path| path.as_str());
    let shell = Shell::for_user(state.config(), viewer, "Really delete file?", current);
    let dialog = FileDialog::new(
        shell,
        "Really delete file?",
        uri.path(),
        ("Cancel", &cancel),
    )
    .paragraph(message)
    .submit("Delete");
    Ok(Page(dialog).into_response())
}
