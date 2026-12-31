//! `/harbormaster/log/view/<id>/` (`HarbormasterBuildLogViewController`):
//! a build log, with links to its build. PHP's view loads the lines as
//! they are scrolled to and highlights ranges (`$12-14`); this page shows
//! the log, or its last lines with `?l=`, like the build page does.
//!
//! `/harbormaster/log/download/<id>/`
//! (`HarbormasterBuildLogDownloadController`) redirects to the file the
//! log was archived to (`newDownloadResponse()`; PHP writes nothing), or
//! explains why it can't, in a dialog (a workflow request's JSON, as the
//! "Download Log" link of a log without its file asks it; the redirect's
//! JSON once it has its file). Files attached to other objects than the
//! log are left to PHP.

use std::collections::HashSet;
use std::sync::Arc;

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::{IntoResponse, Response};
use phab_app_files as files;
use phab_app_harbormaster::web::{self as harbormaster, Lookup};
use phab_core::Phid;

use super::build::{LogView, line_limit, log_view};
use super::{Scope, method_error};
use crate::error::PageError;
use crate::login::request::LoginRequest;
use crate::phui::views::Dialog;
use crate::project_edit::DialogPage;
use crate::response::Page;
use crate::shell::Shell;
use crate::state::WebState;
use crate::style::Style;
use crate::viewer::WebUser;

/// Logs longer than this show their last lines unless `?l=0` asks for
/// all of them.
const WHOLE_LOG_BYTES: u64 = 1024 * 1024;

/// The lines shown of a longer log.
const LONG_LOG_LINES: i64 = 1000;

#[derive(Template)]
#[template(path = "hm_log_page.html")]
pub(crate) struct LogPage {
    shell: Shell,
    id: i64,
    build_id: Option<i64>,
    log: LogView,
}

/// `GET /harbormaster/log/view/<id>/`.
pub(crate) async fn show<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    style: Style,
    Path(id): Path<i64>,
    (uri, headers): (Uri, HeaderMap),
    RawQuery(query): RawQuery,
) -> Result<Response, PageError> {
    // A logged-out visitor (`shouldAllowPublic()`): the Phabricator style.
    if viewer.is_anonymous() && style != Style::Phabricator {
        viewer.require_logged_in()?;
    }
    if style == Style::Phabricator {
        return crate::error_pages::shown_to_visitors(
            super::phabricator::log_page(
                state.as_ref(),
                &viewer,
                &headers,
                (id, None),
                query.as_deref(),
            )
            .await,
        );
    }
    viewer
        .require_application(&*state, super::APPLICATION)
        .await?;
    let scope = Scope::new(state.as_ref(), &viewer);
    let request = scope.request();
    let log = match harbormaster::log(&request, id)
        .await
        .map_err(method_error)?
    {
        Lookup::Visible(log) => log,
        Lookup::Missing | Lookup::Denied => return Err(PageError::NotFound),
    };
    let has_limit = form_urlencoded::parse(query.as_deref().unwrap_or("").as_bytes())
        .any(|(key, _)| key == "l");
    let limit = if has_limit {
        line_limit(query.as_deref())?
    } else if log.byte_length > WHOLE_LOG_BYTES {
        LONG_LOG_LINES
    } else {
        0
    };
    let base_uri = format!("/harbormaster/log/view/{id}/");
    let (view, _) = log_view(state.as_ref(), &log, limit, &base_uri).await?;
    let target = harbormaster::targets_by_phid(&request, std::slice::from_ref(&log.target_phid))
        .await
        .map_err(method_error)?
        .into_iter()
        .next();
    let build_id = match target {
        Some(target) => harbormaster::builds_by_phid(&request, &[target.build_phid])
            .await
            .map_err(method_error)?
            .first()
            .map(|build| build.id),
        None => None,
    };
    let title = format!("Build Log {id}");
    let current = uri.path_and_query().map_or("/", |path| path.as_str());
    Ok(Page(LogPage {
        shell: Shell::for_user(state.config(), &viewer, &title, current),
        id,
        build_id,
        log: view,
    })
    .into_response())
}

/// `GET /harbormaster/log/view/<id>/$<lines>`: the log's page, whose
/// view loads the line range first (each line number of a log links
/// there). Other segments are the route's 404; the modern style's page
/// has no line range and stays PHP's.
pub(crate) async fn show_lines<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    style: Style,
    Path((id, lines)): Path<(i64, String)>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Result<Response, PageError> {
    // `(?:\$(?P<lines>\d+(?:-\d+)?))?`.
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    let range = lines
        .strip_prefix('$')
        .filter(|range| match range.split_once('-') {
            Some((first, last)) => digits(first) && digits(last),
            None => digits(range),
        })
        .ok_or(PageError::NotFound)?;
    if style != Style::Phabricator {
        if viewer.is_anonymous() {
            viewer.require_logged_in()?;
        }
        return Err(PageError::Fallback(
            "log views with a line range in the modern style",
        ));
    }
    crate::error_pages::shown_to_visitors(
        super::phabricator::log_page(
            state.as_ref(),
            &viewer,
            &headers,
            (id, Some(range)),
            query.as_deref(),
        )
        .await,
    )
}

/// The file of `log`, if the viewer sees it (`PhabricatorFileQuery`): the
/// log grants it, as the object it is attached to.
async fn log_file<S: WebState>(
    state: &S,
    viewer: &WebUser,
    log: &harbormaster::Log,
    file_phid: &str,
) -> Result<Option<files::File>, PageError> {
    let database = state.database();
    let found = files::load_by_phids(database, &[Phid::new(file_phid)]).await?;
    if found.is_empty() {
        return Ok(None);
    }
    if !files::originals(database, &found).await?.is_empty() {
        return Err(PageError::Fallback("log files which are thumbnails"));
    }
    let attachments = files::attached_objects(database, &found).await?;
    let mut granted = HashSet::new();
    match attachments.get(&Phid::new(file_phid)) {
        Some(objects) if objects.contains(&log.phid) => {
            granted.insert(Phid::new(file_phid));
        }
        Some(objects) if !objects.is_empty() => {
            return Err(PageError::Fallback("log files attached to other objects"));
        }
        _ => {}
    }
    let visible = files::visible(
        database,
        state.config(),
        &viewer.user.viewer(),
        found,
        &granted,
        state.now(),
    )
    .await
    .map_err(super::internal)?;
    Ok(visible.into_iter().next())
}

/// `GET|POST /harbormaster/log/download/<id>/`. Logged-out visitors'
/// posts too (the "Download Log" workflow): PHP checks no CSRF token here
/// and nothing is written.
pub(crate) async fn download<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicPostViewer(viewer): crate::viewer::PublicPostViewer,
    Path(id): Path<i64>,
    method: Method,
    (uri, headers): (Uri, HeaderMap),
    body: Bytes,
) -> Result<Response, PageError> {
    // PHP's 404 of a log a logged-out visitor can't see is theirs too.
    crate::error_pages::shown_to_visitors(
        download_log(state.as_ref(), viewer, id, method, (uri, headers), &body).await,
    )
}

async fn download_log<S: WebState>(
    state: &S,
    viewer: WebUser,
    id: i64,
    method: Method,
    (uri, headers): (Uri, HeaderMap),
    body: &Bytes,
) -> Result<Response, PageError> {
    viewer
        .require_application(state, super::APPLICATION)
        .await?;
    let scope = Scope::new(state, &viewer);
    let log = match harbormaster::log(&scope.request(), id)
        .await
        .map_err(method_error)?
    {
        Lookup::Visible(log) => log,
        Lookup::Missing | Lookup::Denied => return Err(PageError::NotFound),
    };
    // `executeOne()` raises the policy exception of the plan of the log's
    // build, which the visitor's login page answers.
    let request = scope.request();
    let target = harbormaster::targets_by_phid(&request, std::slice::from_ref(&log.target_phid))
        .await
        .map_err(method_error)?
        .pop()
        .ok_or(PageError::Fallback("a visible log without its target"))?;
    let build = harbormaster::builds_by_phid(&request, &[target.build_phid])
        .await
        .map_err(method_error)?
        .pop()
        .ok_or(PageError::Fallback("a visible target without its build"))?;
    super::plan::hidden_plans_check(state, &request, std::slice::from_ref(&build.plan_phid))
        .await?;
    let request = LoginRequest::new(method, uri.clone(), headers, body);
    let cancel = format!("/harbormaster/log/view/{id}/");
    // `newDialog()`: a workflow request's JSON (the "Download Log" link
    // is a workflow link while the log has no file), PHP's page in the
    // Phabricator style, the Rust dialog in the modern style.
    let dialog = async |title: &'static str, body: &'static str, cancel_text: &str| {
        let current = uri.path_and_query().map_or("/", |path| path.as_str());
        let modern = Page(DialogPage::new(
            Shell::for_user(state.config(), &viewer, title, current),
            title,
            vec![body],
            uri.path().to_owned(),
            None,
            cancel.clone(),
        ))
        .into_response();
        let dialog = Dialog {
            paragraphs: vec![crate::diff_html::escape(body)],
            cancel_text: cancel_text.to_owned(),
            ..super::dialogs::new_dialog(&request, title, cancel.clone())
        };
        super::dialogs::answer(
            state,
            &viewer,
            &request,
            (super::dialogs::Controller::Harbormaster, &dialog),
            || modern,
        )
        .await
    };
    let Some(file_phid) = log.file_phid.as_deref().filter(|phid| !phid.is_empty()) else {
        return dialog(
            "Log Not Finalized",
            "Logs must be fully written and processed before they can be downloaded. This log \
             is still being written or processed.",
            "Wait Patiently",
        )
        .await;
    };
    let Some(file) = log_file(state, &viewer, &log, file_phid).await? else {
        return dialog(
            "Unable to Load File",
            "Unable to load the file for this log. The file may have been destroyed.",
            "Cancel",
        )
        .await;
    };
    // `newDownloadResponse()`: an external redirect which closes the
    // dialog first (`setCloseDialogBeforeRedirect()`), `{"redirect": ...,
    // "close": true}` to a workflow request.
    let download = file.download_uri(state.config());
    if crate::workflow::is_workflow(&request) {
        let payload = serde_json::json!({ "redirect": download, "close": true });
        return crate::workflow::payload(state, &viewer, &request, payload).await;
    }
    Ok(request.redirect_external(&download))
}
