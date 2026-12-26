//! `/subscriptions/mute/<phid>/` (`PhabricatorSubscriptionsMuteController`):
//! the dialog which offers to mute or unmute a revision, and its post, a
//! `core:edge` transaction of the viewer's "muted by" edge through the
//! revision's editor ([`phab_app_differential::edit::mute`]), with its
//! Herald run, mail and feed decisions.
//!
//! Revisions which don't exist get PHP's 400, those the viewer can't see
//! its policy exception (as a page). Files and Herald rules are muted
//! through their own editors ([`crate::object_subscriptions`]). Left to PHP
//! (`421`, before writing): other objects (PHP answers 400 for those which
//! can't be subscribed to),
//! the policy exceptions of workflow requests, Quicksand requests and workflow requests without Ajax, posts which
//! aren't form posts or whose CSRF token is invalid (but Ajax ones: PHP's
//! exception), read-only installs and what the editor leaves to PHP. The
//! workflow requests of PHP's pages (the dialog, its post) are answered
//! as PHP does, in JSON.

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

/// The PHID types of the objects which are subscribable
/// (`PhabricatorSubscribableInterface`): revisions, calendar events, Herald
/// rules, commits, build plans and files.
const SUBSCRIBABLE: &[&str] = &["DREV", "CEVT", "HRUL", "CMIT", "HMCP", "FILE"];

/// The title, text and button of the mute (`is_mute`) or unmute dialog.
fn dialog_texts(is_mute: bool) -> (&'static str, &'static str, &'static str) {
    if is_mute {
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
    }
}

/// `GET|POST /subscriptions/mute/<phid>/`.
pub(crate) async fn mute<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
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
    let page_headers = headers.clone();
    let request = LoginRequest::new(method, uri.clone(), headers, &body);
    let workflow = crate::workflow::is_workflow(&request);
    if crate::object_subscriptions::is_handled(&phid) {
        return mute_other(state, &viewer, (request, &page_headers), &uri, &phid).await;
    }
    if phid.phid_type() != PhidType::REVISION {
        if SUBSCRIBABLE.contains(&phid.phid_type().as_str()) {
            return Err(PageError::Fallback("muting other objects"));
        }
        // No object of these types is subscribable: `Aphront400Response`,
        // whether it exists or not.
        if workflow {
            crate::workflow::resources(state, &viewer, &request).await?;
        }
        return Ok(crate::flags::bad_request(state, &page_headers));
    }
    if workflow {
        // The checks of the answer, before anything is written.
        crate::workflow::resources(state, &viewer, &request).await?;
    }
    let found = storage::load_revisions(state.database(), std::slice::from_ref(&phid))
        .await?
        .pop();
    // No object: `Aphront400Response`, whatever the request.
    let Some(found) = found else {
        return Ok(crate::flags::bad_request(state, &page_headers));
    };
    // One the viewer can't see: the object query's policy exception.
    let revision = if workflow {
        web_edit::load_revision(state, &viewer, Some(found)).await?
    } else {
        crate::revision::visible_or_rejected(
            state,
            &viewer,
            found,
            crate::subscriptions::controller,
        )
        .await?
    };
    let object_uri = format!("/D{}", revision.id);
    // `$is_mute`: the viewer hasn't muted it yet.
    let is_mute = !is_muted(state, &revision.phid, &viewer.user.phid).await?;
    let is_form_post = if workflow {
        // `isFormPost()`: the dialog's form posts `__form__`, the link
        // which opens it doesn't.
        let posted = crate::workflow::is_form_post(&request);
        if posted {
            crate::workflow::check_post(state, &viewer, &request, true).await?;
        }
        posted
    } else {
        request.is_post()
    };
    if is_form_post {
        if !workflow {
            web_edit::check_form_post(state, &viewer, &request)?;
        }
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
        // AphrontReloadResponse, to the handle's URI (none in Ajax).
        if workflow {
            return crate::workflow::redirect(state, &viewer, &request, None).await;
        }
        return Ok(request.redirect(state.config(), &object_uri));
    }
    let (title, paragraph, submit) = dialog_texts(is_mute);
    if workflow {
        let dialog = crate::phui::views::Dialog {
            title: title.to_owned(),
            submit_uri: Some(uri.path().to_owned()),
            paragraphs: vec![paragraph.to_owned()],
            submit: Some(submit.to_owned()),
            cancel_uri: object_uri,
            cancel_text: "Cancel".to_owned(),
            ..crate::phui::views::Dialog::default()
        };
        return crate::workflow::dialog(state, &viewer, &request, &dialog).await;
    }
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

/// [`mute()`] of a file or a Herald rule ([`crate::object_subscriptions`]):
/// the same dialog and post, through the object's editor. Objects which
/// don't exist get PHP's 400.
async fn mute_other<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (request, page_headers): (LoginRequest, &HeaderMap),
    uri: &Uri,
    phid: &Phid,
) -> Result<Response, PageError> {
    use crate::object_subscriptions::{self as objects, Edit};

    let workflow = crate::workflow::is_workflow(&request);
    if workflow {
        // The checks of the answer, before anything is written.
        crate::workflow::resources(state, viewer, &request).await?;
    }
    let Some(followed) = objects::load(state, viewer, phid).await? else {
        return Ok(crate::flags::bad_request(state, page_headers));
    };
    let is_mute = !objects::is_muted(state, &followed, viewer).await?;
    let is_form_post = if workflow {
        let posted = crate::workflow::is_form_post(&request);
        if posted {
            crate::workflow::check_post(state, viewer, &request, true).await?;
        }
        posted
    } else {
        request.is_post()
    };
    if is_form_post {
        if !workflow {
            web_edit::check_form_post(state, viewer, &request)?;
        }
        objects::apply(state, viewer, &followed, Edit::Mute(is_mute)).await?;
        // AphrontReloadResponse, to the handle's URI (none in Ajax).
        if workflow {
            return crate::workflow::redirect(state, viewer, &request, None).await;
        }
        return Ok(request.redirect(state.config(), &followed.uri));
    }
    let (title, paragraph, submit) = dialog_texts(is_mute);
    if workflow {
        let dialog = crate::phui::views::Dialog {
            title: title.to_owned(),
            submit_uri: Some(uri.path().to_owned()),
            paragraphs: vec![paragraph.to_owned()],
            submit: Some(submit.to_owned()),
            cancel_uri: followed.uri,
            cancel_text: "Cancel".to_owned(),
            ..crate::phui::views::Dialog::default()
        };
        return crate::workflow::dialog(state, viewer, &request, &dialog).await;
    }
    Ok(project_edit::dialog_page(
        state,
        viewer,
        uri,
        (title, vec![paragraph.to_owned()], Some(submit)),
        Vec::new(),
        followed.uri,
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
