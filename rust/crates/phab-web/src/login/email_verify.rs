//! `PhabricatorEmailVerificationController` (`/emailverify/<code>/`): the
//! link of a verification mail, a dialog page which verifies the address
//! on its form post.
//!
//! It logs nobody in, so Rust serves it whether Rust login is on or not,
//! in the Phabricator style, to users whose account is email verified
//! already (a new address added in the settings). Left to PHP (`421`),
//! before anything is written: logged-out visitors (PHP's login page),
//! disabled, unapproved or unverified users (PHP lets them in and saves
//! the user when the address is the primary one), partial sessions,
//! invalid CSRF tokens, workflow and Quicksand requests, and the modern
//! style.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::Response;
use phab_auth::Outcome;
use phab_auth::email::{self, Actor};

use super::phabricator::{AUTH, LoggedOutPage, crumbs, render_page, user_chrome};
use super::{Context, respond};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::phui::views::{Crumb, Dialog, LazyHtml};
use crate::state::WebState;
use crate::style::Style;
use crate::viewer::WebUser;
use crate::workflow;

/// `GET|POST /emailverify/<code>/`.
pub async fn email_verify<S: WebState>(
    State(state): State<Arc<S>>,
    Path(code): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    respond(handle(state.as_ref(), &code, method, uri, headers, &body).await)
}

/// The dialog of `handleRequest()`: its title, content (HTML), cancel
/// text and submit text.
fn dialog(title: &str, content: String, cancel: &str, submit: Option<String>) -> Dialog {
    Dialog {
        title: title.to_owned(),
        children: Some(LazyHtml(Arc::new(move |_| content.clone()))),
        submit,
        cancel_uri: "/".to_owned(),
        cancel_text: cancel.to_owned(),
        ..Dialog::default()
    }
}

/// The dialog of `handleRequest()`, and whether the post verified the
/// address (which it does before answering).
async fn answer<S: WebState>(
    state: &S,
    viewer: &WebUser,
    code: &str,
    is_post: Result<bool, PageError>,
    info: &phab_auth::user_log::RequestInfo,
) -> Result<(Dialog, bool), PageError> {
    let database = state.database();
    let found = email::load_by_code(database, &viewer.user.phid, code).await?;
    let mut written = false;
    let dialog = match found {
        None => dialog(
            "Unable to Verify Email",
            escape(
                "The verification code you provided is incorrect, or the email address has \
                 been removed, or the email address is owned by another user. Make sure you \
                 followed the link in the email correctly and are logged in with the user \
                 account associated with the email address.",
            ),
            "Rats!",
            None,
        ),
        Some(found) if found.is_verified => dialog(
            "Address Already Verified",
            escape("This email address has already been verified."),
            "Continue",
            None,
        ),
        Some(found) if !matches!(is_post, Ok(false)) => {
            // An invalid CSRF token: `PhabricatorAuthController`'s
            // exception.
            is_post?;
            let actor = Actor {
                phid: &viewer.user.phid,
                session_digest: &viewer.session.key_digest,
            };
            let verified = email::verify(
                database,
                actor,
                &viewer.user.phid,
                &found,
                info,
                state.now(),
            )
            .await?;
            if let Outcome::Unsupported(reason) = verified {
                return Err(PageError::Fallback(reason));
            }
            written = true;
            dialog(
                "Address Verified",
                format!(
                    "The email address <strong>{}</strong> is now verified.",
                    escape(&found.address)
                ),
                "Continue",
                None,
            )
        }
        Some(found) => dialog(
            "Verify Email Address",
            format!(
                "Verify this email address (<strong>{}</strong>) and attach it to your account?",
                escape(&found.address)
            ),
            "Cancel",
            Some(format!("Verify {}", found.address)),
        ),
    };
    Ok((dialog, written))
}

async fn handle<S: WebState>(
    state: &S,
    code: &str,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: &Bytes,
) -> Result<Response, PageError> {
    if Style::from_headers(&headers) != Style::Phabricator {
        return Err(PageError::Fallback(
            "email verification in the modern style",
        ));
    }
    let context = Context::without_login(state, method, uri, headers, body).await?;
    context.refuse_restricted_parameters()?;
    if workflow::is_quicksand(&context.request) || workflow::is_ajax(&context.request) {
        return Err(PageError::Fallback("a workflow request"));
    }
    // Logged-out visitors, roadblocks and partial sessions are PHP's.
    let viewer = WebUser::from_headers(state, context.request.headers())
        .await
        .map_err(|_| PageError::Fallback("a visitor who isn't a full user"))?;
    if !viewer.user.is_email_verified {
        return Err(PageError::Fallback("an account which isn't email verified"));
    }
    // `isFormPost()`, which PHP only asks of an address to verify.
    let is_post = context
        .is_form_post_in(super::phabricator::auth_controller)
        .await;
    let chrome = user_chrome(state, &viewer, context.request.headers()).await?;
    let info = context.request.info(state.hostname().unwrap_or_default());
    let (dialog, written) = answer(state, &viewer, code, is_post, &info).await?;

    let mut page_crumbs = crumbs();
    page_crumbs.push(Crumb {
        name: "Verify Email".to_owned(),
        href: None,
        icon: None,
    });
    let headers = context.request.headers();
    let html = render_page(
        &chrome,
        state.config(),
        headers,
        LoggedOutPage {
            title: "Verify Email".to_owned(),
            application: &AUTH,
            crumbs: page_crumbs,
            crumbs_border: true,
        },
        |resources| dialog.render(resources, &viewer.csrf_token),
    )?;
    let response = crate::phui::page::html_response(state.config(), headers, state.now(), html);
    let response = context.request.finish(response);
    Ok(if written {
        response
    } else {
        crate::style::unwritten(response)
    })
}
