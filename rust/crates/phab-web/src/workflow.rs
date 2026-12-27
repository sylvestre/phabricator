//! The answers of PHP's controllers to workflow requests, the Ajax
//! requests `JX.Workflow` makes when a link or a dialog's form has the
//! `workflow` sigil (`__wflow__`, `__ajax__` and `__metablock__`, the CSRF
//! token in the `X-Phabricator-Csrf` header, as every `JX.Request` sends
//! it, when the form has none).
//! `PhabricatorController::willSendResponse()` turns a dialog into an
//! `AphrontAjaxResponse` of `{"dialog": ...}`, the dialog standalone, and
//! a redirect into `{"redirect": ..., "close": null}`;
//! `AphrontAjaxResponse` adds the metadata of the views' sigils and the
//! resources they required.
//!
//! Quicksand requests, workflow requests without Ajax (PHP renders them as
//! pages), viewers with another language or postprocessor, unusual
//! metadata blocks and invalid CSRF tokens go to PHP.
//!
//! Two kinds of callers: [`check_post()`], [`dialog()`] and [`redirect()`]
//! answer with the resources the dialog requires; [`resources()`],
//! [`dialog_in()`] and [`redirect_in()`] let the controller require its
//! own first (the profile menus' navigation).

use axum::http::{HeaderMap, HeaderName, HeaderValue};
use axum::response::Response;
use serde_json::{Value, json};

use crate::error::PageError;
use crate::login::request::LoginRequest;
use crate::phui::Resources;
use crate::phui::views::Dialog;
use crate::state::WebState;
use crate::viewer::WebUser;

/// `AphrontRequest::getCSRFHeaderName()`.
const CSRF_HEADER: &str = "x-phabricator-csrf";

/// Whether PHP answers the request as a workflow (Ajax or Quicksand):
/// `isAjax() || isQuicksand()`, or a workflow request without Ajax.
pub(crate) fn is_workflow(request: &LoginRequest) -> bool {
    is_ajax(request) || request.exists("__wflow__") || is_quicksand(request)
}

/// `isAjax()`, without Quicksand (whose requests are left to PHP: the
/// callers check [`is_quicksand()`] first).
pub(crate) fn is_ajax(request: &LoginRequest) -> bool {
    request.exists("__ajax__")
}

/// `isQuicksand()`.
pub(crate) fn is_quicksand(request: &LoginRequest) -> bool {
    request.exists("__quicksand__")
}

/// `isFormPost()` before its CSRF check: a post with `__form__` and
/// without `__hisec__`.
pub(crate) fn is_form_post(request: &LoginRequest) -> bool {
    request.is_post() && request.exists("__form__") && !request.exists("__hisec__")
}

/// The token `validateCSRF()` checks: the `__csrf__` parameter, or else
/// (when it is empty, as PHP's `empty()` reads it: `""` or `"0"`) the
/// header Ajax requests carry.
///
/// The only reader of the token: every handler which checks one reads it
/// here (or through [`csrf_token_of()`] when the request isn't a
/// [`LoginRequest`]), so none reads only the field while browsers send
/// only the header (`JX.Request`, links with the `workflow` sigil).
pub(crate) fn csrf_token(request: &LoginRequest) -> &str {
    csrf_token_of(request.str("__csrf__"), request.headers())
}

/// [`csrf_token()`] of a request parsed otherwise (a multipart form, a
/// repository request): `field` is `getStr('__csrf__')`, the post's value,
/// else the query's.
pub(crate) fn csrf_token_of<'a>(field: Option<&'a str>, headers: &'a HeaderMap) -> &'a str {
    field
        .filter(|token| phab_core::php::is_truthy_str(token))
        .or_else(|| {
            headers
                .get(CSRF_HEADER)
                .and_then(|value| value.to_str().ok())
        })
        .unwrap_or_default()
}

/// Whether the request carries a token `validateCSRF()` would read, valid
/// or not: the decisions PHP leaves to `hasCSRF()` or to its write guard
/// (a link which writes) are PHP's when there is one.
pub(crate) fn has_csrf_token(request: &LoginRequest) -> bool {
    !csrf_token(request).is_empty()
}

/// `validateCSRF()`: whether the request's token ([`csrf_token()`]) is
/// the viewer's.
pub(crate) fn has_valid_csrf<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
) -> Result<bool, PageError> {
    viewer.is_valid_csrf_token(csrf_token(request), state.now())
}

/// [`has_valid_csrf()`], an invalid token being PHP's exception
/// ([`PageError::InvalidCsrf`]), which only Ajax requests get from Rust
/// (the controller's page is PHP's): see [`validate_csrf_in()`].
pub(crate) fn validate_csrf<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
) -> Result<(), PageError> {
    if !has_valid_csrf(state, viewer, request)? {
        return Err(PageError::InvalidCsrf(None));
    }
    Ok(())
}

/// [`validate_csrf()`] in `controller`, whose page PHP's exception is.
pub(crate) fn validate_csrf_in<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
    controller: impl FnOnce() -> crate::error_pages::Controller,
) -> Result<(), PageError> {
    if !has_valid_csrf(state, viewer, request)? {
        return Err(PageError::InvalidCsrf(Some(Box::new(controller()))));
    }
    Ok(())
}

/// The resources of the answer to an Ajax request, in the block
/// `JX.Request` allocated (`__metablock__`), once the request is one Rust
/// answers as PHP does. Everything the answer needs is checked here, so
/// callers which write call it first: the answer can't fall back to PHP
/// afterwards.
pub(crate) async fn resources<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
) -> Result<Resources, PageError> {
    if is_quicksand(request) {
        return Err(PageError::Fallback("Quicksand requests"));
    }
    ajax_resources(state, viewer, request).await
}

/// [`resources()`] of a dialog: `willSendResponse()` answers Quicksand
/// requests' dialogs as it answers Ajax ones (the standalone dialog in an
/// `AphrontAjaxResponse`), only their pages differ.
pub(crate) async fn dialog_resources<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
) -> Result<Resources, PageError> {
    if is_quicksand(request) {
        return common_resources(state, viewer, request).await;
    }
    ajax_resources(state, viewer, request).await
}

/// [`resources()`] of a redirect: `willSendResponse()` answers Quicksand
/// requests' redirects as it answers Ajax ones (`redirect` and `close` in
/// an `AphrontAjaxResponse`; an `AphrontReloadResponse` keeps its URI, as
/// `isAjax()` is false).
pub(crate) async fn redirect_resources<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
) -> Result<Resources, PageError> {
    dialog_resources(state, viewer, request).await
}

/// A Quicksand form post PHP writes on, whose answer is a redirect
/// ([`redirect_resources()`]): `isFormPost()` with a valid CSRF token.
/// Invalid tokens (PHP's exception, which Quicksand draws differently) go
/// to PHP.
pub(crate) async fn check_quicksand_post<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
) -> Result<Resources, PageError> {
    if !is_form_post(request) || !has_valid_csrf(state, viewer, request)? {
        return Err(PageError::Fallback(
            "Quicksand requests which aren't form posts",
        ));
    }
    redirect_resources(state, viewer, request).await
}

/// [`redirect()`] to a Quicksand request: PHP's JSON, with the URI.
pub(crate) async fn quicksand_redirect<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
    path: &str,
) -> Result<Response, PageError> {
    let resources = redirect_resources(state, viewer, request).await?;
    redirect_in(state, request, &resources, Some(path))
}

async fn ajax_resources<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
) -> Result<Resources, PageError> {
    if !is_ajax(request) {
        return Err(PageError::Fallback("workflow requests without Ajax"));
    }
    common_resources(state, viewer, request).await
}

async fn common_resources<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
) -> Result<Resources, PageError> {
    // The viewer's language and postprocessor.
    crate::hovercard::viewer_time_zone(state, viewer).await?;
    let block =
        crate::hovercard::metadata_block(request.str("__metablock__").map(str::to_owned).as_ref())?;
    crate::celerity::load().ok_or(PageError::Fallback("a Celerity map Rust can't read"))?;
    state
        .config()
        .uri("/")
        .map_err(|_| PageError::Fallback("installs without a base URI"))?;
    Ok(Resources::new(block))
}

/// A workflow request PHP writes on: an Ajax post with a valid CSRF token
/// (the write guard's check); `form` also requires `isFormPost()`'s
/// `__form__` (dialog forms post it, links don't). Everything the answer
/// needs is checked here, before the caller writes.
pub(crate) async fn check_post<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
    form: bool,
) -> Result<(), PageError> {
    if !request.is_post() || request.exists("__hisec__") || (form && !request.exists("__form__")) {
        return Err(PageError::Fallback(
            "workflow requests which aren't form posts",
        ));
    }
    if is_quicksand(request) || !is_ajax(request) {
        return Err(PageError::Fallback("workflow requests without Ajax"));
    }
    validate_csrf(state, viewer, request)?;
    resources(state, viewer, request).await?;
    Ok(())
}

/// `AphrontDialogResponse` to a workflow request: the dialog, standalone,
/// in an `AphrontAjaxResponse`.
pub(crate) async fn dialog<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
    dialog: &Dialog,
) -> Result<Response, PageError> {
    let resources = dialog_resources(state, viewer, request).await?;
    dialog_in(state, viewer, request, resources, dialog)
}

/// [`dialog()`] of a dialog whose title is HTML (`title_html`, a
/// `PhutilSafeHTML`), or text without one.
pub(crate) async fn dialog_titled<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
    dialog: &Dialog,
    title_html: Option<&str>,
) -> Result<Response, PageError> {
    let Some(title_html) = title_html else {
        return self::dialog(state, viewer, request, dialog).await;
    };
    let mut resources = dialog_resources(state, viewer, request).await?;
    let dialog = Dialog {
        title: crate::revision_edit_page::TITLE_HTML.to_owned(),
        standalone: true,
        ..dialog.clone()
    };
    let html = dialog
        .render(&mut resources, &viewer.csrf_token)
        .replace(crate::revision_edit_page::TITLE_HTML, title_html);
    answer(state, request, &resources, json!({ "dialog": html }))
}

/// [`dialog()`] with the resources the controller required
/// ([`resources()`]).
pub(crate) fn dialog_in<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
    mut resources: Resources,
    dialog: &Dialog,
) -> Result<Response, PageError> {
    let dialog = Dialog {
        standalone: true,
        ..dialog.clone()
    };
    let html = dialog.render(&mut resources, &viewer.csrf_token);
    answer(state, request, &resources, json!({ "dialog": html }))
}

/// [`dialog_in()`], then `after` on the resources before the answer is
/// made: what PHP renders only when it encodes the behaviors (views in
/// their configurations), after the dialog.
pub(crate) fn dialog_then<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
    mut resources: Resources,
    (dialog, after): (&Dialog, impl FnOnce(&mut Resources)),
) -> Result<Response, PageError> {
    let dialog = Dialog {
        standalone: true,
        ..dialog.clone()
    };
    let html = dialog.render(&mut resources, &viewer.csrf_token);
    after(&mut resources);
    answer(state, request, &resources, json!({ "dialog": html }))
}

/// `AphrontRedirectResponse` to `path` (or `AphrontReloadResponse`, whose
/// URI is null in Ajax) to a workflow request, without
/// `setCloseDialogBeforeRedirect()`: the URI `getURIForRedirect()` makes.
pub(crate) async fn redirect<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
    path: Option<&str>,
) -> Result<Response, PageError> {
    let resources = resources(state, viewer, request).await?;
    redirect_in(state, request, &resources, path)
}

/// [`redirect()`] with the resources the controller required
/// ([`resources()`]).
pub(crate) fn redirect_in<S: WebState>(
    state: &S,
    request: &LoginRequest,
    resources: &Resources,
    path: Option<&str>,
) -> Result<Response, PageError> {
    let uri = path
        .map(|path| state.config().uri(path))
        .transpose()
        .map_err(|_| PageError::Fallback("installs without a base URI"))?;
    answer(
        state,
        request,
        resources,
        json!({ "redirect": uri, "close": Value::Null }),
    )
}

/// An `AphrontAjaxResponse` of `payload` to a workflow request, without
/// views (the comment editors' `array()` once they saved).
pub(crate) async fn payload<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
    payload: Value,
) -> Result<Response, PageError> {
    let resources = resources(state, viewer, request).await?;
    answer(state, request, &resources, payload)
}

/// The resources of an `AphrontAjaxResponse` to an Ajax request, with or
/// without a workflow (the metadata block it names).
pub(crate) async fn payload_resources<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
) -> Result<Resources, PageError> {
    resources(state, viewer, request).await
}

/// An `AphrontAjaxResponse` of `payload` with the resources the views
/// required ([`payload_resources()`]).
pub(crate) fn payload_in<S: WebState>(
    state: &S,
    request: &LoginRequest,
    resources: &Resources,
    payload: Value,
) -> Result<Response, PageError> {
    answer(state, request, resources, payload)
}

/// `AphrontDialogResponse` of a dialog Rust rendered itself (`html`,
/// standalone) to a workflow request, with the resources it required.
pub(crate) fn dialog_html<S: WebState>(
    state: &S,
    request: &LoginRequest,
    resources: &Resources,
    html: &str,
) -> Result<Response, PageError> {
    answer(state, request, resources, json!({ "dialog": html }))
}

/// An `AphrontAjaxResponse` of `payload` with the resources the views
/// required.
fn answer<S: WebState>(
    state: &S,
    request: &LoginRequest,
    resources: &Resources,
    payload: Value,
) -> Result<Response, PageError> {
    answer_with(state, request, resources, payload, Value::Null)
}

/// An `AphrontAjaxResponse` whose error is `error` (`setError()`), without
/// payload: `PhabricatorAjaxRequestExceptionHandler`'s answer to an Ajax
/// request without a workflow.
pub(crate) fn error_in<S: WebState>(
    state: &S,
    request: &LoginRequest,
    resources: &Resources,
    error: Value,
) -> Result<Response, PageError> {
    answer_with(state, request, resources, Value::Null, error)
}

fn answer_with<S: WebState>(
    state: &S,
    request: &LoginRequest,
    resources: &Resources,
    payload: Value,
    error: Value,
) -> Result<Response, PageError> {
    let map =
        crate::celerity::load().ok_or(PageError::Fallback("a Celerity map Rust can't read"))?;
    let mut answer = resources
        .ajax_answer(&map, state.config(), "default", payload)
        .ok_or(PageError::Fallback("resources Rust can't find"))?;
    answer.insert("error".to_owned(), error);
    let body = format!(
        "for (;;);{}",
        phab_conduit::json::encode(&Value::Object(answer))
    );
    let mut response = crate::datasource::ajax_response(state, request.headers(), body);
    // PHP's markup, which the parity scripts compare.
    response.headers_mut().insert(
        HeaderName::from_static("x-phab-style"),
        HeaderValue::from_static("phabricator"),
    );
    Ok(response)
}

#[cfg(test)]
mod tests {
    use axum::body::Bytes;
    use axum::http::{HeaderMap, Method, Uri, header};

    use super::*;

    fn request(body: &'static str) -> LoginRequest {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/x-www-form-urlencoded"),
        );
        headers.insert(CSRF_HEADER, HeaderValue::from_static("header-token"));
        LoginRequest::new(
            Method::POST,
            Uri::from_static("/home/menu/hide/5/"),
            headers,
            &Bytes::from_static(body.as_bytes()),
        )
    }

    #[test]
    fn workflow_requests_are_ajax_and_not_form_posts() {
        let opened = request("__wflow__=true&__ajax__=true&__metablock__=3");
        assert!(is_ajax(&opened));
        assert!(is_workflow(&opened));
        assert!(!is_form_post(&opened));
        let submitted = request("__form__=1&__dialog__=1&__wflow__=true&__ajax__=true");
        assert!(is_form_post(&submitted));
        assert!(!is_form_post(&request("__form__=1&__hisec__=1")));
        assert!(is_quicksand(&request("__quicksand__=1")));
        assert!(is_workflow(&request("__quicksand__=1")));
        assert!(!is_workflow(&request("__form__=1")));
    }

    #[test]
    fn empty_csrf_parameters_read_the_header() {
        assert_eq!(csrf_token(&request("__csrf__=body-token")), "body-token");
        assert_eq!(csrf_token(&request("__csrf__=")), "header-token");
        assert_eq!(csrf_token(&request("__csrf__=0")), "header-token");
        assert_eq!(csrf_token(&request("order=1")), "header-token");
    }

    #[test]
    fn tokens_of_other_requests_are_read_the_same_way() {
        let mut headers = HeaderMap::new();
        assert_eq!(csrf_token_of(Some("field"), &headers), "field");
        assert_eq!(csrf_token_of(Some("0"), &headers), "");
        assert_eq!(csrf_token_of(None, &headers), "");
        headers.insert(CSRF_HEADER, HeaderValue::from_static("header-token"));
        assert_eq!(csrf_token_of(Some("field"), &headers), "field");
        assert_eq!(csrf_token_of(Some(""), &headers), "header-token");
        assert_eq!(csrf_token_of(None, &headers), "header-token");
        // A token, valid or not, in either place.
        assert!(has_csrf_token(&request("order=1")));
        let mut bare = HeaderMap::new();
        bare.insert(
            axum::http::header::CONTENT_TYPE,
            HeaderValue::from_static("application/x-www-form-urlencoded"),
        );
        let without = |body: &'static str| {
            LoginRequest::new(
                axum::http::Method::POST,
                axum::http::Uri::from_static("/flag/delete/1/"),
                bare.clone(),
                &axum::body::Bytes::from_static(body.as_bytes()),
            )
        };
        assert!(has_csrf_token(&without("__csrf__=B@x")));
        assert!(!has_csrf_token(&without("__csrf__=0")));
        assert!(!has_csrf_token(&without("order=1")));
    }
}
