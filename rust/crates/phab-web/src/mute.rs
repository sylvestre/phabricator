//! `/subscriptions/mute/<phid>/` (`PhabricatorSubscriptionsMuteController`):
//! the dialog which offers to mute or unmute a revision, and its post, a
//! `core:edge` transaction of the viewer's "muted by" edge through the
//! revision's editor ([`phab_app_differential::edit::mute`]), with its
//! Herald run, mail and feed decisions.
//!
//! Left to PHP (`421`, before writing): other objects (PHP answers 400 for
//! those which can't be subscribed to), revisions the viewer can't see,
//! workflow requests (PHP's pages open the dialog with one), posts which
//! aren't form posts or whose CSRF token is invalid, read-only installs and
//! what the editor leaves to PHP.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::{IntoResponse, Response};
use axum::{Router, routing};
use phab_app_differential::{edit, storage};
use phab_core::{Phid, PhidType};
use phab_db::edges;
use serde_json::{Map, json};

use crate::error::PageError;
use crate::login::request::LoginRequest;
use crate::state::WebState;
use crate::viewer::WebUser;
use crate::{project_edit, web_edit};

/// Whether the viewer muted the revision: the edge query of the controller.
async fn is_muted<S: WebState>(
    state: &S,
    revision: &Phid,
    viewer: &Phid,
) -> Result<bool, PageError> {
    let found = edges::load_edges(
        state.database(),
        std::slice::from_ref(revision),
        &[edges::MUTED_BY],
        Some(std::slice::from_ref(viewer)),
    )
    .await?;
    Ok(!found.is_empty())
}

/// `GET|POST /subscriptions/mute/<phid>/`.
pub(crate) async fn mute<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path(phid): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    viewer
        .require_application(state, web_edit::SUBSCRIPTIONS)
        .await?;
    let phid = Phid::new(phid.as_str());
    if phid.phid_type() != PhidType::REVISION {
        return Err(PageError::Fallback("muting other objects"));
    }
    let request = LoginRequest::new(method, uri.clone(), headers, &body);
    if request.exists("__ajax__") || request.exists("__wflow__") {
        return Err(PageError::Fallback("a workflow request"));
    }
    let found = storage::load_revisions(state.database(), std::slice::from_ref(&phid))
        .await?
        .pop();
    let revision = web_edit::load_revision(state, &viewer, found).await?;
    let object_uri = format!("/D{}", revision.id);
    // `$is_mute`: the viewer hasn't muted it yet.
    let is_mute = !is_muted(state, &revision.phid, &viewer.user.phid).await?;
    if request.is_post() {
        web_edit::check_form_post(state, &viewer, &request)?;
        if state.config().is_read_only() {
            return Err(PageError::Fallback("writes on a read-only install"));
        }
        let context = web_edit::context(state);
        let mut params = Map::new();
        params.insert("objectIdentifier".to_owned(), json!(revision.id));
        let edit_request = web_edit::request(state, &context, &viewer, params);
        edit::mute::apply(&edit_request, is_mute)
            .await
            .map_err(web_edit::editor_error)?;
        // AphrontReloadResponse, to the handle's URI.
        return Ok(request.redirect(state.config(), &object_uri));
    }
    let dialog = if is_mute {
        (
            "Mute Notifications",
            "Mute this object? You will no longer receive notifications or email about it.",
            "Mute",
        )
    } else {
        (
            "Unmute Notifications",
            "Unmute this object? You will receive notifications and email again.",
            "Unmute",
        )
    };
    let (title, paragraph, submit) = dialog;
    Ok(project_edit::dialog_page(
        state,
        &viewer,
        &uri,
        (title, vec![paragraph.to_owned()], Some(submit)),
        Vec::new(),
        object_uri,
    )
    .into_response())
}

/// PHP's route of the mute dialog.
pub(crate) fn routes<S: WebState>() -> Router<Arc<S>> {
    Router::new().route(
        "/subscriptions/mute/{phid}/",
        routing::get(mute::<S>).post(mute::<S>),
    )
}
