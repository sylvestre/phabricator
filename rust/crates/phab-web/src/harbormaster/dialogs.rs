//! The dialogs of the Harbormaster controllers as PHP answers them: to a
//! workflow request (`JX.Workflow`, which the curtains' actions make),
//! the standalone dialog as JSON ([`crate::workflow`]); in the Phabricator
//! style, PHP's page of the dialog (`PhabricatorController::willSendResponse()`,
//! under the crumbs of `buildApplicationCrumbs()`: "Harbormaster", then
//! "Build Plans" in the plan controllers); in the modern style, the Rust
//! dialog.

use std::sync::Arc;

use axum::response::Response;

use super::phabricator::{HARBORMASTER, HARBORMASTER_DIALOG};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::login::request::LoginRequest;
use crate::phui::Resources;
use crate::phui::views::{Crumb, Dialog, LazyHtml};
use crate::state::WebState;
use crate::style::Style;
use crate::viewer::WebUser;
use crate::workflow;

/// The controller whose crumbs head the dialog's page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Controller {
    /// `HarbormasterController`: the application's crumb.
    Harbormaster,
    /// `HarbormasterPlanController`: then "Build Plans".
    Plan,
}

impl Controller {
    /// `buildApplicationCrumbs()`.
    fn crumbs(self) -> Vec<Crumb> {
        let mut crumbs = vec![Crumb {
            name: HARBORMASTER.name.to_owned(),
            href: Some("/harbormaster/".to_owned()),
            icon: Some(HARBORMASTER.icon.to_owned()),
        }];
        if self == Self::Plan {
            crumbs.push(Crumb {
                name: "Build Plans".to_owned(),
                href: Some("/harbormaster/plan/".to_owned()),
                icon: None,
            });
        }
        crumbs
    }
}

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
    (controller, dialog): (Controller, &Dialog),
    modern: impl FnOnce() -> Response,
) -> Result<Response, PageError> {
    let resources = resources(state, viewer, request).await?;
    answer_in(
        state,
        viewer,
        request,
        resources,
        (controller, dialog),
        modern,
    )
    .await
}

/// The resources of the answer, in which the controller renders the
/// views it builds before the dialog: the Ajax block of a workflow
/// request ([`workflow::resources()`]), the page's otherwise.
pub(super) async fn resources<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
) -> Result<Resources, PageError> {
    if workflow::is_workflow(request) {
        return workflow::resources(state, viewer, request).await;
    }
    Ok(Resources::new(0))
}

/// [`answer()`] with the controller's `resources` ([`resources()`]).
pub(super) async fn answer_in<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
    resources: Resources,
    (controller, dialog): (Controller, &Dialog),
    modern: impl FnOnce() -> Response,
) -> Result<Response, PageError> {
    if workflow::is_workflow(request) {
        return workflow::dialog_in(state, viewer, request, resources, dialog);
    }
    if Style::from_headers(request.headers()) == Style::Phabricator {
        return crate::revision_edit_page::application_dialog_page_in(
            state,
            viewer,
            request.headers(),
            (resources, dialog),
            (&HARBORMASTER_DIALOG, controller.crumbs()),
            None,
        )
        .await;
    }
    Ok(modern())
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

/// `isDialogFormPost()`: [`is_form_post()`] with a `__dialog__`.
pub(super) async fn is_dialog_form_post<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
) -> Result<bool, PageError> {
    Ok(is_form_post(state, viewer, request).await?
        && !matches!(request.str("__dialog__"), None | Some("" | "0")))
}

/// The `AphrontRedirectResponse` to `path` after a write: PHP's JSON to
/// a workflow request.
pub(super) async fn redirect<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: LoginRequest,
    path: &str,
) -> Result<Response, PageError> {
    if workflow::is_workflow(&request) {
        return workflow::redirect(state, viewer, &request, Some(path)).await;
    }
    Ok(request.redirect(state.config(), path))
}

/// [`redirect()`] with the controller's `resources`.
pub(super) fn redirect_in<S: WebState>(
    state: &S,
    request: LoginRequest,
    resources: &Resources,
    path: &str,
) -> Result<Response, PageError> {
    if workflow::is_workflow(&request) {
        return workflow::redirect_in(state, &request, resources, Some(path));
    }
    Ok(request.redirect(state.config(), path))
}

/// The answer to a workflow request which ends in an error (a 404, a
/// policy exception): PHP's JSON, which Rust doesn't draw, so PHP
/// answers. Other requests keep their error pages.
pub(super) fn workflow_result(
    is_workflow: bool,
    result: Result<Response, PageError>,
) -> Result<Response, PageError> {
    match result {
        Err(error)
            if is_workflow && !matches!(error, PageError::Fallback(_) | PageError::Internal(_)) =>
        {
            Err(PageError::Fallback(
                "workflow requests PHP answers with an error",
            ))
        }
        other => other,
    }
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

/// `appendChild()` of HTML rendered before the dialog.
pub(super) fn html_child(html: String) -> LazyHtml {
    LazyHtml(Arc::new(move |_| html.clone()))
}

/// `appendChild()` of text.
pub(super) fn text_child(text: &str) -> LazyHtml {
    html_child(escape(text))
}
