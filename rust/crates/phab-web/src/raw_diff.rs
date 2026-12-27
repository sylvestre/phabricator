//! "Download Raw Diff" (`/D<id>?download=true`,
//! `DifferentialRevisionViewController::buildRawDiffResponse()`): the
//! shown diff as a patch, stored as a temporary file attached to the
//! revision, and a redirect to the file.
//!
//! The patch is `ArcanistBundle::toGitPatch()` for revisions of Git and
//! Mercurial repositories, `toUnifiedDiff()` for the others (no
//! repository, or one the viewer doesn't see). A diff without changesets
//! is `DifferentialHunkQuery`'s exception, PHP's page of an unhandled
//! exception. Left to PHP (`421`, before
//! writing): comparisons
//! between two diffs, binary changes and multicopies, patches large
//! enough to be stored in chunks, and the files `file.upload` leaves to
//! PHP (other storage engines, encryption).

use axum::body::Body;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use phab_app_differential::diff_search::VisibleDiff;
use phab_app_differential::{Revision, repository};
use phab_app_files::storage::{self, Engines, Properties};
use phab_conduit::MethodError;
use phab_core::Phid;
use serde_json::Map;

use crate::error::PageError;
use crate::php_headers::{self, Options};
use crate::state::WebState;
use crate::viewer::WebUser;
use crate::web_edit;

/// The file is gone after 24 hours (`ttl.relative`), which its name says.
const RELATIVE_TTL: i64 = 24 * 60 * 60;

/// `PhabricatorFileAttachment::MODE_ATTACH`.
const MODE_ATTACH: &str = "attach";

pub(crate) fn method_error(error: MethodError) -> PageError {
    match error {
        MethodError::Unsupported(reason) => PageError::Fallback(reason),
        MethodError::Conduit { .. } => PageError::Fallback("files PHP refuses to store"),
        MethodError::Internal(error) => PageError::Internal(Box::new(std::io::Error::other(error))),
    }
}

pub(crate) fn internal(error: impl std::error::Error + Send + Sync + 'static) -> PageError {
    PageError::Internal(Box::new(error))
}

/// The version control system of the diff's repository, if the viewer
/// sees it (`$repository`).
async fn repository_vcs<S: WebState>(
    state: &S,
    viewer: &WebUser,
    diff: &VisibleDiff,
) -> Result<Option<String>, PageError> {
    let Some(phid) = &diff.repository_phid else {
        return Ok(None);
    };
    let database = state.database();
    let found = repository::load(database, &[Phid::new(phid.as_str())]).await?;
    let visible = repository::visible(
        database,
        state.config(),
        &viewer.user.viewer(),
        found,
        state.now(),
    )
    .await
    .map_err(internal)?;
    Ok(visible.into_iter().next().map(|repository| repository.vcs))
}

/// The patch of the diff's changesets, in the order the page shows them.
async fn patch<S: WebState>(
    state: &S,
    viewer: &WebUser,
    diff: &VisibleDiff,
) -> Result<String, PageError> {
    let git = matches!(
        repository_vcs(state, viewer, diff).await?.as_deref(),
        Some("git" | "hg")
    );
    let mut changesets = phab_diff::storage::load_changesets(state.database(), diff.id)
        .await
        .map_err(|error| match error {
            phab_diff::storage::StorageError::Database(error) => internal(error),
            _ => PageError::Fallback("hunks Rust can't read"),
        })?;
    if changesets.is_empty() {
        // `DifferentialHunkQuery` refuses an empty list of changesets:
        // PHP's page of the unhandled exception, before any write.
        return Err(crate::error_pages::Unhandled::raised(
            "Exception",
            "You must load hunks via changesets, with withChangesets()!",
            crate::error_pages::Controller::new(
                &crate::phui::page::DIFFERENTIAL_DIALOG,
                "/differential/",
            ),
        ));
    }
    phab_diff::sort_for_display(&mut changesets);
    let built = if git {
        phab_diff::git_patch::to_git_patch(&changesets)
    } else {
        phab_diff::git_patch::to_unified_diff(&changesets)
    };
    built.map_err(|_| PageError::Fallback("raw diffs with binary changes or multicopies"))
}

/// `PhabricatorFile::getRedirectResponse()`: a redirect to the file, with
/// the headers of PHP's `AphrontRedirectResponse`.
pub(crate) fn redirect<S: WebState>(state: &S, request: &HeaderMap, location: &str) -> Response {
    let mut response = Response::new(Body::empty());
    *response.status_mut() = StatusCode::FOUND;
    let headers = response.headers_mut();
    php_headers::base_headers(headers, state.config(), request);
    if let Ok(value) = HeaderValue::from_str(location) {
        headers.insert(header::LOCATION, value);
    }
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=UTF-8"),
    );
    php_headers::cache_headers(headers, &Options::default(), state.now());
    response
}

/// Stores the patch of `diff` as PHP does and redirects to it; `path` is
/// the request's path, which names the file.
pub(crate) async fn download<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (revision, diff): (&Revision, &VisibleDiff),
    path: &str,
    request_headers: &HeaderMap,
) -> Result<Response, PageError> {
    let text = match patch(state, viewer, diff).await {
        // The revision page raised it, whatever the token.
        Err(error @ PageError::Unhandled(_)) => {
            let mut response = error.into_response();
            response
                .extensions_mut()
                .insert(crate::error_pages::RaisedOnPage);
            return Ok(response);
        }
        text => text?,
    };
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    if text.is_empty() {
        return Err(PageError::Fallback("empty raw diffs"));
    }
    let config = state.config();
    let now = state.now();
    let length = i64::try_from(text.len()).map_err(internal)?;
    let engines = Engines::from_config(config).map_err(method_error)?;
    if engines
        .chunk_threshold()
        .is_some_and(|threshold| length > threshold)
    {
        return Err(PageError::Fallback("raw diffs stored in chunks"));
    }
    // "D123.1692295858.diff": the path, then when the file expires.
    let name = format!(
        "{}.{}.diff",
        path.trim_start_matches('/'),
        now + RELATIVE_TTL
    );
    let properties = Properties {
        name: Some(&name),
        ttl: Some(now + RELATIVE_TTL),
        view_policy: Some("no-one"),
        mime_type: Some("text/plain"),
        ..Properties::default()
    };
    let context = web_edit::context(state);
    let request = web_edit::request(state, &context, viewer, Map::new());
    let prepared = storage::from_data(&request, text.as_bytes(), &properties, None)
        .await
        .map_err(method_error)?;

    let database = state.database();
    let mut connection = database
        .pool()
        .acquire()
        .await
        .map_err(phab_db::DbError::from)?;
    let phid = prepared
        .write(&mut connection, database, now)
        .await
        .map_err(method_error)?;
    phab_db::sqlx::query(&format!(
        "INSERT INTO {} (objectPHID, filePHID, attachmentMode, attacherPHID, dateCreated, \
         dateModified) VALUES (?, ?, ?, NULL, ?, ?) ON DUPLICATE KEY UPDATE attachmentMode = \
         VALUES(attachmentMode), attacherPHID = VALUES(attacherPHID), dateModified = \
         VALUES(dateModified)",
        database.table("file", "file_attachment")
    ))
    .bind(revision.phid.as_str())
    .bind(phid.as_str())
    .bind(MODE_ATTACH)
    .bind(now)
    .bind(now)
    .execute(&mut *connection)
    .await
    .map_err(phab_db::DbError::from)?;

    let file = phab_app_files::load_by_phids(database, std::slice::from_ref(&phid))
        .await?
        .pop()
        .ok_or_else(|| internal(std::io::Error::other("the new file did not load")))?;
    Ok(redirect_to_file(state, request_headers, &file))
}

/// `PhabricatorFile::getRedirectResponse()`: a redirect to the file's best
/// URI; a local one (the file's page) is made absolute.
pub(crate) fn redirect_to_file<S: WebState>(
    state: &S,
    request: &HeaderMap,
    file: &phab_app_files::File,
) -> Response {
    let config = state.config();
    let uri = file.best_uri(config);
    let location = if uri.starts_with('/') {
        config.uri(&uri).unwrap_or(uri)
    } else {
        uri
    };
    redirect(state, request, &location)
}
