//! `PhabricatorLogoutController` (`/logout/`): a confirmation dialog, then
//! a form post which ends the session.
//!
//! It logs nobody in, so Rust serves it whether Rust login is on or not:
//! the dialog in the Phabricator style (a page, or the workflow dialog the
//! account menu's "Log Out" item opens), and the post, which writes the
//! `logout` log row, deletes the session the cookie names and clears the
//! cookie, as PHP does. Everything is checked before writing; left to PHP
//! (`421`): invalid CSRF tokens, the dialogs of visitors PHP's chrome
//! draws otherwise (partial sessions, disabled, unapproved or unverified
//! users), installs without a login provider (PHP warns), Quicksand, and
//! the workflow answers to visitors who aren't full users.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::Response;
use phab_auth::session::{self, SESSION_COOKIE};

use super::page::LoginPage;
use super::{Context, Visitor, respond};
use crate::error::PageError;
use crate::phui::views::Dialog;
use crate::state::WebState;
use crate::style::Style;
use crate::viewer::WebUser;
use crate::workflow;

/// `GET|POST /logout/`.
pub async fn logout<S: WebState>(
    State(state): State<Arc<S>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    respond(handle(state.as_ref(), method, uri, headers, &body).await)
}

/// Whether any provider is configured; PHP warns before logging out of an
/// install without one, which is PHP's page.
async fn has_provider_configs(database: &phab_db::Database) -> Result<bool, PageError> {
    let sql = format!(
        "SELECT 1 FROM {} LIMIT 1",
        database.table("auth", "auth_providerconfig")
    );
    Ok(phab_db::sqlx::query(&sql)
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?
        .is_some())
}

/// The full user a workflow answer or a dialog page is drawn for: any
/// other visitor's (a roadblock, a partial session) is PHP's.
async fn full_user<S: WebState>(state: &S, headers: &HeaderMap) -> Result<WebUser, PageError> {
    WebUser::from_headers(state, headers)
        .await
        .map_err(|_| PageError::Fallback("a visitor who isn't a full user"))
}

/// The dialog of `handleRequest()` for an install with providers.
fn dialog() -> Dialog {
    Dialog {
        title: "Log Out?".to_owned(),
        submit_uri: Some("/logout/".to_owned()),
        paragraphs: vec!["Are you sure you want to log out?".to_owned()],
        submit: Some("Log Out".to_owned()),
        cancel_uri: "/".to_owned(),
        cancel_text: "Cancel".to_owned(),
        ..Dialog::default()
    }
}

async fn handle<S: WebState>(
    state: &S,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: &Bytes,
) -> Result<Response, PageError> {
    let style = Style::from_headers(&headers);
    let mut context = Context::without_login(state, method, uri, headers, body).await?;
    context.refuse_restricted_parameters()?;
    if workflow::is_quicksand(&context.request) {
        return Err(PageError::Fallback("Quicksand requests"));
    }
    let ajax = workflow::is_ajax(&context.request);
    // Disabled users and partial sessions may log out too.
    context.issue_anonymous_session();
    let config = context.config();
    let now = state.now();

    // An invalid CSRF token: `PhabricatorAuthController`'s exception.
    if context
        .is_form_post_in(super::phabricator::auth_controller)
        .await?
    {
        // A workflow answer needs the viewer's resources, checked before
        // anything is written.
        let resources = if ajax {
            let viewer = full_user(state, context.request.headers()).await?;
            Some(workflow::resources(state, &viewer, &context.request).await?)
        } else {
            None
        };
        // The session of the cookie, if it is the visitor's: a session is
        // visible to its owner only.
        if let Visitor::LoggedIn { found } = &context.visitor {
            let info = context.request.info(context.hostname());
            session::logout_session(state.database(), found, now, &info).await?;
        }
        context.request.clear_cookie(config, SESSION_COOKIE, now);
        if let Some(resources) = resources {
            let answer = workflow::redirect_in(
                state,
                &context.request,
                &resources,
                Some("/auth/loggedout/"),
            )?;
            return Ok(context.request.finish(answer));
        }
        return Ok(context.request.redirect(config, "/auth/loggedout/"));
    }

    if matches!(context.visitor, Visitor::LoggedIn { .. }) {
        if !has_provider_configs(state.database()).await? {
            return Err(PageError::Fallback("no login provider is configured"));
        }
        if ajax {
            let viewer = full_user(state, context.request.headers()).await?;
            let answer = workflow::dialog(state, &viewer, &context.request, &dialog()).await?;
            return Ok(context.request.finish(answer));
        }
        if style == Style::Phabricator {
            if context.request.exists("__wflow__") {
                return Err(PageError::Fallback("workflow requests without Ajax"));
            }
            let viewer = full_user(state, context.request.headers()).await?;
            let page = super::phabricator::user_dialog_page(
                state,
                &viewer,
                context.request.headers(),
                &dialog(),
            )
            .await?;
            return Ok(crate::style::unwritten(context.request.finish(page)));
        }
        let mut page = LoginPage::new("Log Out?");
        page.logout_csrf = Some(context.csrf_token().await?);
        return Ok(context.request.finish(page.render(StatusCode::OK)));
    }
    if ajax {
        return Err(PageError::Fallback(
            "a workflow request of a logged-out visitor",
        ));
    }
    Ok(context.request.redirect(config, "/"))
}
