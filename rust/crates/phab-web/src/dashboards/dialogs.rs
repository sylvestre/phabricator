//! The dialogs of the dashboard controllers (archiving, the panels of a
//! dashboard, the tabs of a tab panel) as PHP answers them: to a
//! workflow request (`JX.Workflow`, which the dashboard's arrange mode,
//! the panels' menus and the curtains' actions make), the standalone
//! dialog as JSON ([`crate::workflow`]); in the Phabricator style, PHP's
//! page of the dialog (`PhabricatorController::willSendResponse()`, under
//! the "Dashboards" crumb of `PhabricatorDashboardController`, which
//! doesn't override `buildApplicationCrumbs()`); in the modern style,
//! the Rust dialog.

use std::sync::Arc;

use axum::response::Response;

use super::phabricator::{DASHBOARDS, DASHBOARDS_DIALOG};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::login::request::LoginRequest;
use crate::phui::Resources;
use crate::phui::views::{Crumb, Dialog, LazyHtml};
use crate::state::WebState;
use crate::style::Style;
use crate::viewer::WebUser;
use crate::workflow;

/// Whether the request is answered with PHP's markup: a workflow
/// request, or a viewer in the Phabricator style.
pub(super) fn is_php_markup(request: &LoginRequest) -> bool {
    workflow::is_workflow(request) || Style::from_headers(request.headers()) == Style::Phabricator
}

/// Answers with `dialog` in PHP's markup ([`is_php_markup()`]), or with
/// `modern` in the modern style.
pub(super) async fn answer<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
    dialog: &Dialog,
    modern: impl FnOnce() -> Response,
) -> Result<Response, PageError> {
    if workflow::is_workflow(request) {
        return workflow::dialog(state, viewer, request, dialog).await;
    }
    if Style::from_headers(request.headers()) == Style::Phabricator {
        return crate::revision_edit_page::application_dialog_page_in(
            state,
            viewer,
            request.headers(),
            (Resources::new(0), dialog),
            (&DASHBOARDS_DIALOG, vec![application_crumb()]),
            None,
        )
        .await;
    }
    Ok(modern())
}

/// `buildApplicationCrumbs()`: the application's crumb, to its URI.
fn application_crumb() -> Crumb {
    Crumb {
        name: DASHBOARDS.name.to_owned(),
        href: Some("/dashboard/".to_owned()),
        icon: Some(DASHBOARDS.icon.to_owned()),
    }
}

/// `isFormPost()`: whether the request writes. A workflow request writes
/// when it submits the dialog's form (everything its answer needs checked
/// before); other requests when they are form posts, which must have a
/// valid CSRF token. Other posts show the dialog, as gets do.
pub(super) async fn is_form_post<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
) -> Result<bool, PageError> {
    if !workflow::is_workflow(request) && !workflow::is_form_post(request) {
        return Ok(false);
    }
    crate::project_edit_page::is_form_post(state, viewer, request).await
}

/// [`is_form_post()`] of a dialog whose post always ends in
/// [`redirect()`] (the archive dialogs): Quicksand form posts write too,
/// and get the redirect as JSON.
pub(super) async fn is_form_post_or_quicksand<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
) -> Result<bool, PageError> {
    if workflow::is_quicksand(request) && workflow::is_form_post(request) {
        workflow::check_quicksand_post(state, viewer, request).await?;
        return Ok(true);
    }
    is_form_post(state, viewer, request).await
}

/// The `AphrontRedirectResponse` to `path` after a write: PHP's JSON to
/// a workflow request.
pub(super) async fn redirect<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
    path: &str,
) -> Result<Response, PageError> {
    if workflow::is_quicksand(request) {
        return workflow::quicksand_redirect(state, viewer, request, path).await;
    }
    crate::project_edit_page::redirect(state, viewer, request, path).await
}

/// `newDialog()`: posted to the request's path, with a cancel button.
pub(super) fn new_dialog(request: &LoginRequest, title: &str, cancel_uri: String) -> Dialog {
    Dialog {
        title: title.to_owned(),
        submit_uri: Some(request.uri.path().to_owned()),
        cancel_uri,
        cancel_text: "Cancel".to_owned(),
        ..Dialog::default()
    }
}

/// `appendParagraph()` of text.
pub(super) fn paragraph(text: &str) -> String {
    escape(text)
}

/// `appendChild()` of text.
pub(super) fn text_child(text: &str) -> LazyHtml {
    let html = escape(text);
    LazyHtml(Arc::new(move |_| html.clone()))
}

/// `addHiddenInput()`, `null` rendering no value.
pub(super) fn hidden(name: &str, value: Option<&str>) -> (String, Option<String>) {
    (name.to_owned(), value.map(str::to_owned))
}
