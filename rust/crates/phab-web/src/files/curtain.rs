//! The dialogs of the "Referenced Files" curtain box of PHP's object
//! pages, shown as pages: the list (`/file/ui/curtain/list/<phid>/`,
//! `PhabricatorFileUICurtainListController`), and the dialogs which attach
//! a file an object references (`/file/ui/curtain/attach/<object>/<file>/`)
//! and detach an attached one (`/file/ui/detach/<object>/<file>/`). Their
//! final posts apply a `core:file` transaction with the object's own
//! editor.
//!
//! The object is loaded as `PhabricatorObjectQuery` would through its
//! handle: objects of types Rust doesn't load go to PHP, objects which
//! don't exist get PHP's 404, and objects the viewer can't see the policy
//! exception `executeOne()` raises: the "You Shall Not Pass" dialog of
//! revisions, diffs and projects (a logged-out visitor's login page, also
//! for repositories), a 404 for build logs, which their query drops
//! without rejecting them. The list has every attachment of the
//! object, newest first (`PhabricatorFileAttachmentQuery`), with the
//! handles of its files, restricted when the viewer can't see them, and
//! "Unknown Object (File)" for files which no longer exist (temporary
//! files the collector deleted). The detach and attach dialogs of such a
//! file are the policy exception of the attachment the query rejects,
//! which has no PHID ("Unknown Object (VOID)").
//!
//! The detach and attach dialogs are also answered to workflow (Ajax)
//! requests, PHP's dialog byte for byte, and drawn in the Phabricator
//! style as PHP draws a dialog outside a workflow (a page under the Files
//! crumb); the list too, in the Phabricator style.
//!
//! The final posts which attach or detach apply the `core:file`
//! transaction with the revision editor, for revisions, and the project
//! editor, for projects.
//!
//! Left to PHP (`421`): the list's workflow requests, objects of types
//! Rust doesn't load, the policy exceptions of other objects for users,
//! files visible only through the objects they are attached to, and the
//! final posts on objects other than revisions and projects.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::{IntoResponse, Response};
use phab_core::{Phid, PhidType};
use phab_db::{DbError, rows};

use super::{APPLICATION, FileDialog};
use crate::error::PageError;
use crate::harbormaster::{self, Handle, Scope};
use crate::login::request::LoginRequest;
use crate::phui::views::{Dialog, LazyHtml, ObjectBox, ObjectItem, ObjectList};
use crate::response::Page;
use crate::shell::Shell;
use crate::state::WebState;
use crate::style::Style;
use crate::system::{Body, Item, Link, List, PageBuilder, Section};
use crate::transactions;
use crate::viewer::WebUser;

/// A `file_attachment` row.
pub(super) struct Attachment {
    pub(super) file_phid: Phid,
    pub(super) mode: String,
}

/// The attachments of `object` (`PhabricatorFileAttachmentQuery`, newest
/// first), of `file` only when given.
pub(super) async fn attachments(
    database: &phab_db::Database,
    object: &Phid,
    file: Option<&Phid>,
) -> Result<Vec<Attachment>, DbError> {
    let mut sql = format!(
        "SELECT filePHID, attachmentMode FROM {} WHERE objectPHID = ?",
        database.table("file", "file_attachment"),
    );
    if file.is_some() {
        sql.push_str(" AND filePHID = ?");
    }
    sql.push_str(" ORDER BY id DESC");
    let mut query = phab_db::sqlx::query(&sql).bind(object.as_str());
    if let Some(file) = file {
        query = query.bind(file.as_str());
    }
    query
        .fetch_all(database.pool())
        .await?
        .iter()
        .map(|row| {
            Ok(Attachment {
                file_phid: Phid::new(rows::text(row, "filePHID")?),
                mode: rows::text(row, "attachmentMode")?,
            })
        })
        .collect()
}

/// The handle of an object the viewer can see (`PhabricatorObjectQuery`
/// with the viewer, `executeOne()`): PHP's 404 when it doesn't exist, its
/// policy exception when the viewer can't see it (a revision, a diff
/// without a revision or a project: their "You Shall Not Pass" dialog, or
/// for a logged-out visitor the login page); the policy exceptions of
/// other types are PHP's.
pub(super) async fn visible_object<S: WebState>(
    state: &S,
    (scope, viewer): (&Scope, &WebUser),
    phid: &Phid,
) -> Result<Handle, PageError> {
    if !harbormaster::is_supported(phid) {
        return Err(PageError::Fallback("objects of a type Rust doesn't load"));
    }
    let mut handles = harbormaster::load_handles(state, scope, std::slice::from_ref(phid)).await?;
    match handles.remove(phid) {
        Some(handle) if handle.uri.is_some() => Ok(handle),
        _ => Err(hidden_object(state, viewer, phid).await),
    }
}

/// The error of `executeOne()` for an object the handles don't show.
async fn hidden_object<S: WebState>(state: &S, viewer: &WebUser, phid: &Phid) -> PageError {
    let unexplained = PageError::Fallback("policy exceptions of objects Rust doesn't explain");
    // A log of a build target the viewer can't see is dropped by
    // `willFilterPage()`, not rejected: no policy exception, a 404 as for
    // a log which doesn't exist.
    if phid.phid_type() == BUILD_LOG {
        return PageError::NotFound;
    }
    let database = state.database();
    // An object in a space the viewer can't see isn't loaded at all
    // (`buildSpacesWhereClause()`): a 404, as for one which doesn't exist.
    match phab_app_harbormaster::web::existing(database, std::slice::from_ref(phid)).await {
        Ok(Some(mut found)) => {
            if let Err(error) = crate::system::spaces::drop_hidden_by_space(
                state,
                &viewer.user.viewer(),
                &mut found,
            )
            .await
            {
                return error;
            }
            if !found.contains(phid) {
                return PageError::NotFound;
            }
        }
        Ok(None) => return unexplained,
        Err(error) => return error.into(),
    }
    let controller = || crate::error_pages::Controller::new(&super::FILES_DIALOG, "/file/");
    match phid.phid_type() {
        PhidType::REVISION => {
            let revision = match phab_app_differential::storage::load_revisions(
                database,
                std::slice::from_ref(phid),
            )
            .await
            {
                Ok(mut found) => match found.pop() {
                    Some(revision) => revision,
                    None => return PageError::NotFound,
                },
                Err(error) => return error.into(),
            };
            match crate::revision::visible_or_rejected(state, viewer, revision, controller).await {
                Err(error) => error,
                // Visible, without a handle: not what the page expects.
                Ok(_) => unexplained,
            }
        }
        PhidType::DIFF => {
            let scope = Scope::new(state, viewer);
            let request = scope.request();
            let id = match phab_app_differential::diff_search::id_of(&request, phid).await {
                Ok(Some(id)) => id,
                Ok(None) => return PageError::NotFound,
                Err(error) => return harbormaster::method_error(error),
            };
            match phab_app_differential::diff_search::lookup(&request, id).await {
                Ok(phab_app_differential::diff_search::DiffLookup::NotFound) => PageError::NotFound,
                Ok(phab_app_differential::diff_search::DiffLookup::Denied { policy }) => {
                    crate::error_pages::view_rejection(
                        state,
                        "Differential Diff",
                        &policy,
                        &["The author of a diff can see it."],
                        controller(),
                    )
                    .await
                }
                Ok(phab_app_differential::diff_search::DiffLookup::Visible(_)) => unexplained,
                Err(error) => harbormaster::method_error(error),
            }
        }
        PhidType::PROJECT => {
            let project =
                match phab_app_project::storage::load_by_phid(database, std::slice::from_ref(phid))
                    .await
                {
                    Ok(mut found) => match found.pop() {
                        Some(project) => project,
                        None => return PageError::NotFound,
                    },
                    Err(error) => return error.into(),
                };
            crate::projects::view_rejection_by(state, &viewer.user.viewer(), &project, controller())
                .await
        }
        // A repository is rejected by its own policies: a logged-out
        // visitor's exception is the login page; users get PHP's dialog.
        PhidType::REPOSITORY if viewer.is_anonymous() => PageError::PolicyDenied,
        _ => unexplained,
    }
}

/// `GET|POST /file/ui/curtain/list/{phid}/`: a post shows the list again,
/// as PHP's controller does, in either style.
#[expect(
    clippy::too_many_arguments,
    reason = "the request's parts and the viewer's style, as axum extracts them"
)]
pub(crate) async fn list<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicPostViewer(viewer): crate::viewer::PublicPostViewer,
    style: Style,
    Path(phid): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    let request = LoginRequest::new(method, uri.clone(), headers.clone(), &body);
    let workflow = crate::workflow::is_workflow(&request);
    // A logged-out visitor (`shouldAllowPublic()`): the dialog, as a page
    // in the Phabricator style or as a workflow's answer; PHP's controller
    // reads no token and writes nothing.
    if viewer.is_anonymous() && !workflow && style != Style::Phabricator {
        viewer.require_logged_in()?;
    }
    if !workflow && transactions::is_ajax(uri.query()) {
        return Err(PageError::Fallback("a workflow request"));
    }
    let result = list_page(state, &viewer, style, &request, phid).await;
    // `shouldAllowPublic()`: the 404 of an object a logged-out visitor
    // can't see (or which doesn't exist) is the page users get.
    crate::error_pages::shown_to_visitors(crate::project_edit_page::workflow_result(
        &request, result,
    ))
}

/// [`list()`], errors not yet turned into PHP's workflow answers.
async fn list_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    style: Style,
    request: &LoginRequest,
    phid: String,
) -> Result<Response, PageError> {
    let uri = &request.uri;
    let headers = request.headers();
    let workflow = crate::workflow::is_workflow(request);
    viewer.require_application(state, APPLICATION).await?;
    let scope = Scope::new(state, viewer);
    let object_phid = Phid::new(phid);
    let object = visible_object(state, (&scope, viewer), &object_phid).await?;
    let attachments = attachments(state.database(), &object_phid, None).await?;
    let file_phids: Vec<Phid> = attachments
        .iter()
        .map(|attachment| attachment.file_phid.clone())
        .collect();
    let handles = harbormaster::load_handles(state, &scope, &file_phids).await?;
    let items = attachments
        .iter()
        .map(|attachment| {
            let handle = harbormaster::handle(&handles, &attachment.file_phid);
            Item {
                name: handle.full_name.clone(),
                uri: handle.uri.clone(),
                icon: None,
                tags: Vec::new(),
                attributes_html: Vec::new(),
                disabled: handle.closed,
            }
        })
        .collect();
    let close = object.uri.clone().unwrap_or_default();
    if workflow || style == Style::Phabricator {
        if !workflow && uri.query().is_some() {
            return Err(PageError::Fallback("query parameters"));
        }
        // PHP's files are visible through the objects they are attached
        // to, which Rust's handles don't always know (a repository's
        // temporary files).
        if attachments.iter().any(|attachment| {
            let handle = harbormaster::handle(&handles, &attachment.file_phid);
            handle.uri.is_none() && handle.full_name.starts_with("Restricted ")
        }) {
            return Err(PageError::Fallback("files visible through their objects"));
        }
        // The dialog as a page, its object list in a box.
        let list = ObjectList {
            items: attachments
                .iter()
                .map(|attachment| {
                    let handle = harbormaster::handle(&handles, &attachment.file_phid);
                    ObjectItem {
                        header: handle.full_name.clone(),
                        href: handle.uri.clone(),
                        disabled: handle.closed,
                        ..ObjectItem::default()
                    }
                })
                .collect(),
            ..ObjectList::default()
        };
        let dialog = Dialog {
            title: "Referenced Files".to_owned(),
            submit_uri: Some(uri.path().to_owned()),
            width_form: true,
            object_list: true,
            children: Some(LazyHtml(Arc::new(move |resources| {
                let mut view = ObjectBox::new();
                view.object_list = Some(list.clone());
                view.render(resources)
            }))),
            cancel_uri: close,
            cancel_text: "Close".to_owned(),
            ..Dialog::default()
        };
        if workflow {
            return crate::workflow::dialog(state, viewer, request, &dialog).await;
        }
        return crate::revision_edit_page::application_dialog_page(
            state,
            viewer,
            headers,
            &dialog,
            (&super::FILES_DIALOG, super::files_crumbs()),
        )
        .await;
    }
    Ok(PageBuilder::new("Referenced Files")
        .section(Section::untitled(Body::List(List {
            items,
            empty: "No data.".to_owned(),
        })))
        .side(Link::new("Close", close).icon("fa-times"))
        .build(state, viewer, uri)
        .into_response())
}

/// `PhabricatorFileAttachment::MODE_ATTACH`.
const MODE_ATTACH: &str = "attach";

/// `PhabricatorFileAttachment::MODE_REFERENCE`.
const MODE_REFERENCE: &str = "reference";

/// The object, the file's attachment to it when the viewer can see the
/// file (`withVisibleFiles(true)`), and the handles of both.
pub(super) struct Context {
    pub(super) object: Handle,
    pub(super) file: Handle,
    pub(super) attachment: Option<Attachment>,
}

impl Context {
    /// The links of the file and of the object, in `<strong>`.
    fn links(&self) -> (String, String) {
        (
            format!("<strong>{}</strong>", self.file.link_html()),
            format!("<strong>{}</strong>", self.object.link_html()),
        )
    }
}

pub(super) async fn load_context<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (object_phid, file_phid): (&Phid, &Phid),
) -> Result<Context, PageError> {
    viewer.require_application(state, APPLICATION).await?;
    let scope = Scope::new(state, viewer);
    let object = visible_object(state, (&scope, viewer), object_phid).await?;
    if !harbormaster::is_supported(file_phid) {
        return Err(PageError::Fallback("handles of objects Rust doesn't load"));
    }
    let handles =
        harbormaster::load_handles(state, &scope, std::slice::from_ref(file_phid)).await?;
    let file = harbormaster::handle(&handles, file_phid).clone();
    let attachment = if file_phid.phid_type() == PhidType::FILE {
        attachments(state.database(), object_phid, Some(file_phid))
            .await?
            .into_iter()
            .next()
    } else {
        None
    };
    // `withVisibleFiles(true)` and `executeOne()`: an attachment whose
    // file doesn't load is rejected (`didRejectResult()`), a policy
    // exception about the attachment, which has no PHID. A file Rust
    // doesn't show may be visible to PHP through the objects it is
    // attached to: PHP's.
    let attachment = match attachment {
        Some(_) if file.uri.is_none() && file.full_name == UNKNOWN_FILE => {
            return Err(attachment_rejection(state).await);
        }
        Some(_) if file.uri.is_none() => {
            return Err(PageError::Fallback("files visible through their objects"));
        }
        attachment => attachment,
    };
    Ok(Context {
        object,
        file,
        attachment,
    })
}

/// The policy exception of an attachment `PhabricatorFileAttachmentQuery`
/// rejects: titled after the handle of no PHID, "Unknown Object (VOID)",
/// with the opaque explanation of its view policy, the most open one
/// (`getMostOpenPolicy()`), and no special rules.
async fn attachment_rejection<S: WebState>(state: &S) -> PageError {
    let policy = if state.config().allow_public() {
        "public"
    } else {
        "users"
    };
    crate::error_pages::view_rejection_named(
        state,
        "Unknown Object (VOID)",
        policy,
        &[],
        crate::error_pages::Controller::new(&super::FILES_DIALOG, "/file/"),
    )
    .await
}

/// `PhabricatorFileDetachController::MODE_DETACH`.
const MODE_DETACH: &str = "detach";

/// The final post of the attach and detach dialogs: the object's editor
/// applies a `core:file` transaction of the file in `mode`
/// (`setContinueOnNoEffect(true)`), then the dialog redirects to
/// `redirect`. Attaching lets anyone who can see the object see the file;
/// the viewer sees both (`load_context()`), and the transaction needs no
/// capability. Only revisions' and projects' editors are ported.
async fn apply_change<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
    (context, (object, file)): (&Context, (&Phid, &Phid)),
    (mode, redirect): (&str, &str),
) -> Result<Response, PageError> {
    let unported = PageError::Fallback(if mode == MODE_DETACH {
        "detaching files through the object's editor"
    } else {
        "attaching files through the object's editor"
    });
    if !matches!(object.phid_type(), PhidType::REVISION | PhidType::PROJECT) {
        return Err(unported);
    }
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    if object.phid_type() == PhidType::PROJECT {
        let project =
            phab_app_project::storage::load_by_phid(state.database(), std::slice::from_ref(object))
                .await?
                .pop()
                .ok_or(PageError::NotFound)?;
        let api_context = crate::web_edit::context(state);
        let api = crate::web_edit::request(state, &api_context, viewer, serde_json::Map::new());
        // Without effect, PHP continues on no effect: left to it.
        phab_app_project::web::apply_file_change(&api, project, (file.as_str(), mode))
            .await
            .map_err(crate::project_edit::method_error)?
            .ok_or(PageError::Fallback("attachments without effect"))?;
        return crate::project_edit_page::redirect(state, viewer, request, redirect).await;
    }
    // The handle's URI is the revision's monogram (`/D1`).
    let monogram = context
        .object
        .uri
        .as_deref()
        .and_then(|uri| uri.strip_prefix('/'))
        .ok_or(PageError::NotFound)?;
    let api_context = crate::web_edit::context(state);
    let mut params = serde_json::Map::new();
    params.insert("objectIdentifier".to_owned(), serde_json::json!(monogram));
    params.insert("transactions".to_owned(), serde_json::json!([]));
    let api = crate::web_edit::request(state, &api_context, viewer, params);
    phab_app_differential::edit::apply_file_change(&api, (file.as_str(), mode))
        .await
        .map_err(crate::web_edit::editor_error)?;
    crate::project_edit_page::redirect(state, viewer, request, redirect).await
}

/// What a dialog's request is.
pub(super) struct DialogRequest {
    /// `isDialogFormPost()`.
    pub(super) dialog_post: bool,
    /// `getBool('confirm')`.
    pub(super) confirm: bool,
}

/// The request of a dialog: `isFormPost()` checks the CSRF token, and
/// PHP's error dialog answers an invalid one. Workflow requests are
/// refused unless `workflow` (the dialogs Rust answers them).
pub(super) fn dialog_request<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
    workflow: bool,
) -> Result<DialogRequest, PageError> {
    if !workflow && crate::workflow::is_workflow(request) {
        return Err(PageError::Fallback("a workflow request"));
    }
    let form_post =
        request.is_post() && request.exists("__form__") && !request.exists("__getmethod__");
    if form_post && !crate::workflow::has_valid_csrf(state, viewer, request)? {
        return Err(PageError::Fallback("invalid CSRF tokens"));
    }
    Ok(DialogRequest {
        dialog_post: form_post && request.nonempty_str("__dialog__").is_some(),
        confirm: request.bool("confirm"),
    })
}

/// `GET|POST /file/ui/detach/{objectPHID}/{filePHID}/`
/// (`PhabricatorFileDetachController`).
#[expect(
    clippy::too_many_arguments,
    reason = "the request's parts and the viewer's style, as axum extracts them"
)]
pub(crate) async fn detach<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    style: Style,
    Path((object_phid, file_phid)): Path<(String, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    let request = LoginRequest::new(method, uri.clone(), headers.clone(), &body);
    let workflow = crate::workflow::is_workflow(&request);
    let kind = dialog_request(state, &viewer, &request, true)?;
    let phids = (&Phid::new(object_phid), &Phid::new(file_phid));
    let context = load_context(state, &viewer, phids).await?;
    let phabricator = workflow || style == Style::Phabricator;
    let (file_link, object_link) = if phabricator {
        (
            format!(
                "<strong>{}</strong>",
                phabricator_link(&context.file, phids.1)?
            ),
            format!(
                "<strong>{}</strong>",
                phabricator_link(&context.object, phids.0)?
            ),
        )
    } else {
        context.links()
    };
    let cancel = context.file.uri.clone().unwrap_or_default();
    // The paragraph, and whether the dialog asks to detach.
    let (paragraph, asks) = match &context.attachment {
        None => (
            format!("The file {file_link} is not attached to the object {object_link}."),
            false,
        ),
        Some(attachment) if attachment.mode == MODE_REFERENCE => (
            format!(
                "The file {file_link} is referenced by the object {object_link}, but not \
                 attached to it, so it can not be detached."
            ),
            false,
        ),
        Some(attachment) if attachment.mode != MODE_ATTACH => (
            format!("The file {file_link} can not be detached from the object {object_link}."),
            false,
        ),
        Some(_) if !kind.dialog_post => (
            format!("Detach the file {file_link} from the object {object_link}?"),
            true,
        ),
        Some(_) => {
            let redirect = context.file.uri.clone().unwrap_or_default();
            let change = (MODE_DETACH, redirect.as_str());
            return apply_change(state, &viewer, &request, (&context, phids), change).await;
        }
    };
    if phabricator {
        if !workflow && uri.query().is_some() {
            return Err(PageError::Fallback("query parameters"));
        }
        // `newDialog()`: the request's path as the submit URI.
        let dialog = Dialog {
            title: "Detach File".to_owned(),
            submit_uri: Some(uri.path().to_owned()),
            paragraphs: vec![paragraph],
            submit: asks.then(|| "Detach File".to_owned()),
            cancel_uri: cancel,
            cancel_text: "Close".to_owned(),
            ..Dialog::default()
        };
        if workflow {
            return crate::workflow::dialog(state, &viewer, &request, &dialog).await;
        }
        return crate::revision_edit_page::application_dialog_page(
            state,
            &viewer,
            &headers,
            &dialog,
            (&super::FILES_DIALOG, super::files_crumbs()),
        )
        .await;
    }
    let current = uri.path_and_query().map_or("/", |path| path.as_str());
    let shell = Shell::for_user(state.config(), &viewer, "Detach File", current);
    let dialog =
        FileDialog::new(shell, "Detach File", uri.path(), ("Close", &cancel)).paragraph(paragraph);
    let dialog = if asks {
        dialog.hidden("__dialog__", "1").submit("Detach File")
    } else {
        dialog
    };
    Ok(Page(dialog).into_response())
}

/// `HarbormasterBuildLogPHIDType`.
const BUILD_LOG: PhidType = PhidType::new(*b"HMCL");

/// The name of the handle of a file which doesn't exist
/// (`PhabricatorObjectHandle::getName()`), as
/// [`harbormaster::load_handles()`] names it only when the row is missing.
const UNKNOWN_FILE: &str = "Unknown Object (File)";

/// `renderLink()` of a handle in PHP's markup: objects the viewer sees
/// (restricted files may be visible through the objects they are attached
/// to, which Rust's handles don't know) other than users (their
/// availability shows).
fn phabricator_link(handle: &Handle, phid: &Phid) -> Result<String, PageError> {
    // A file which doesn't exist (a temporary file the collector deleted,
    // whose attachment stays): `PhabricatorHandleQuery`'s handle of an
    // object which neither loads nor is policy filtered, a `<span>`
    // without the lock icon.
    if handle.uri.is_none()
        && phid.phid_type() == PhidType::FILE
        && handle.full_name == UNKNOWN_FILE
    {
        return Ok(format!("<span class=\"phui-handle\">{UNKNOWN_FILE}</span>"));
    }
    let uri = handle
        .uri
        .as_deref()
        .ok_or(PageError::Fallback("files visible through their objects"))?;
    if phid.phid_type() == PhidType::USER {
        return Err(PageError::Fallback("files attached to users"));
    }
    Ok(format!(
        "<a href=\"{}\" class=\"phui-handle{}\">{}</a>",
        crate::diff_html::escape(uri),
        if handle.closed {
            " handle-status-closed"
        } else {
            ""
        },
        crate::diff_html::escape(&handle.full_name)
    ))
}

/// `GET|POST /file/ui/curtain/attach/{objectPHID}/{filePHID}/`
/// (`PhabricatorFileUICurtainAttachController`).
#[expect(
    clippy::too_many_arguments,
    reason = "the request's parts and the viewer's style, as axum extracts them"
)]
pub(crate) async fn attach<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    style: Style,
    Path((object_phid, file_phid)): Path<(String, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    let request = LoginRequest::new(method, uri, headers, &body);
    let phids = (&Phid::new(object_phid), &Phid::new(file_phid));
    let result = attach_dialog(state, &viewer, style, &request, phids).await;
    crate::project_edit_page::workflow_result(&request, result)
}

/// The steps of the attach dialog.
enum AttachStep {
    /// The file is attached already.
    Attached,
    /// The first question.
    Ask,
    /// The confirmation.
    Confirm,
}

/// `(WARNING)` of the first question, as remarkup.
const ATTACH_WARNING: &str = "(WARNING) This file is referenced by this object, but not \
                              formally attached to it. Users who can see the object may not \
                              be able to see the file.";

/// `(IMPORTANT)` of the confirmation, as remarkup.
const ATTACH_IMPORTANT: &str = "(IMPORTANT) If you attach this file to this object, any user \
                                who has permission to view the object will be able to view \
                                and download the file!";

/// [`attach()`], errors not yet turned into PHP's workflow answers.
async fn attach_dialog<S: WebState>(
    state: &S,
    viewer: &WebUser,
    style: Style,
    request: &LoginRequest,
    phids: (&Phid, &Phid),
) -> Result<Response, PageError> {
    let uri = &request.uri;
    let workflow = crate::workflow::is_workflow(request);
    let kind = dialog_request(state, viewer, request, true)?;
    let context = load_context(state, viewer, phids).await?;
    let Some(attachment) = &context.attachment else {
        return Err(PageError::NotFound);
    };
    let step = if attachment.mode == MODE_ATTACH {
        AttachStep::Attached
    } else if !kind.dialog_post {
        AttachStep::Ask
    } else if !kind.confirm {
        AttachStep::Confirm
    } else {
        let redirect = context.object.uri.clone().unwrap_or_default();
        let change = (MODE_ATTACH, redirect.as_str());
        return apply_change(state, viewer, request, (&context, phids), change).await;
    };
    let cancel = context.object.uri.clone().unwrap_or_default();
    if workflow || style == Style::Phabricator {
        if !workflow && uri.query().is_some() {
            return Err(PageError::Fallback("query parameters"));
        }
        return attach_phabricator(state, viewer, request, (&context, phids), step, cancel).await;
    }
    let (file_link, object_link) = context.links();
    let current = uri.path_and_query().map_or("/", |path| path.as_str());
    let shell = Shell::for_user(state.config(), viewer, "Attach File", current);
    let dialog = FileDialog::new(shell, "Attach File", uri.path(), ("Close", &cancel));
    let dialog = match step {
        AttachStep::Attached => dialog.paragraph(format!(
            "The file {file_link} is already attached to the object {object_link}."
        )),
        AttachStep::Ask => dialog
            .paragraph(
                "WARNING: This file is referenced by this object, but not formally attached \
                 to it. Users who can see the object may not be able to see the file."
                    .to_owned(),
            )
            .paragraph(format!(
                "Do you want to attach the file {file_link} to the object {object_link}?"
            ))
            .hidden("__dialog__", "1")
            .submit("Attach File"),
        AttachStep::Confirm => dialog
            .title("Confirm File Attachment")
            .hidden("__dialog__", "1")
            .hidden("confirm", "1")
            .paragraph(
                "IMPORTANT: If you attach this file to this object, any user who has \
                 permission to view the object will be able to view and download the file!"
                    .to_owned(),
            )
            .paragraph(format!(
                "Really attach the file {file_link} to the object {object_link}, allowing \
                 any user who can view the object to view and download the file?"
            ))
            .submit("Grant Permission"),
    };
    Ok(Page(dialog).into_response())
}

/// The attach dialog in PHP's markup: to a workflow request, or as PHP's
/// page of the dialog.
async fn attach_phabricator<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
    (context, phids): (&Context, (&Phid, &Phid)),
    step: AttachStep,
    cancel: String,
) -> Result<Response, PageError> {
    let uri = &request.uri;
    let workflow = crate::workflow::is_workflow(request);
    let file_link = format!(
        "<strong>{}</strong>",
        phabricator_link(&context.file, phids.1)?
    );
    let object_link = format!(
        "<strong>{}</strong>",
        phabricator_link(&context.object, phids.0)?
    );
    let remarkup = |text: &'static str| async move {
        // The view requires its stylesheet as the dialog renders it.
        let mut ignored = crate::phui::Resources::new(0);
        let html =
            crate::remarkup::render_phui_view(state, &viewer.user.viewer(), &mut ignored, text)
                .await?;
        Ok::<_, PageError>(format!(
            "<div class=\"aphront-dialog-view-paragraph\">{html}</div>"
        ))
    };
    let paragraph = |html: String| format!("<p class=\"aphront-dialog-view-paragraph\">{html}</p>");
    let mut dialog = Dialog {
        title: "Attach File".to_owned(),
        submit_uri: Some(uri.path().to_owned()),
        cancel_uri: cancel,
        cancel_text: "Close".to_owned(),
        ..Dialog::default()
    };
    // `appendRemarkup()` and `appendParagraph()` are children in
    // their order.
    let (children, remarkup_css) = match step {
        AttachStep::Attached => (
            paragraph(format!(
                "The file {file_link} is already attached to the object {object_link}."
            )),
            false,
        ),
        AttachStep::Ask => {
            dialog.submit = Some("Attach File".to_owned());
            (
                format!(
                    "{}{}",
                    remarkup(ATTACH_WARNING).await?,
                    paragraph(format!(
                        "Do you want to attach the file {file_link} to the object \
                         {object_link}?"
                    ))
                ),
                true,
            )
        }
        AttachStep::Confirm => {
            "Confirm File Attachment".clone_into(&mut dialog.title);
            dialog
                .hidden
                .push(("confirm".to_owned(), Some("1".to_owned())));
            dialog.submit = Some("Grant Permission".to_owned());
            (
                format!(
                    "{}{}",
                    remarkup(ATTACH_IMPORTANT).await?,
                    paragraph(format!(
                        "Really attach the file {file_link} to the object {object_link}, \
                         allowing any user who can view the object to view and download \
                         the file?"
                    ))
                ),
                true,
            )
        }
    };
    dialog.children = Some(LazyHtml(Arc::new(move |resources| {
        if remarkup_css {
            resources.require("phabricator-remarkup-css");
        }
        children.clone()
    })));
    if workflow {
        return crate::workflow::dialog(state, viewer, request, &dialog).await;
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
