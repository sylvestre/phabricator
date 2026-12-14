//! PHP's answers to Ajax and workflow requests
//! (`PhabricatorController::willSendResponse()`): a dialog becomes an
//! `AphrontAjaxResponse` with the standalone dialog's markup
//! (`{"dialog": ...}`), a redirect one with its URI (`{"redirect": ...,
//! "close": null}`). `JX.Workflow` makes these requests when a link or
//! a form with the workflow sigil is followed (`__wflow__`), and adds
//! `__ajax__`, `__metablock__` and the CSRF token as a header
//! (`X-Phabricator-Csrf`), as every `JX.Request` does.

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

/// `validateCSRF()`: the `__csrf__` parameter, or else (when it is
/// empty, as PHP's `empty()` reads it) the header Ajax requests carry.
/// An invalid token is PHP's exception page: left to PHP.
pub(crate) fn validate_csrf<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
) -> Result<(), PageError> {
    let token = request
        .str("__csrf__")
        .filter(|token| !token.is_empty() && *token != "0")
        .or_else(|| {
            request
                .headers()
                .get(CSRF_HEADER)
                .and_then(|value| value.to_str().ok())
        })
        .unwrap_or_default();
    if !viewer.is_valid_csrf_token(token, state.now())? {
        return Err(PageError::Fallback("invalid CSRF tokens"));
    }
    Ok(())
}

/// The `for (;;);`-shielded JSON of an `AphrontAjaxResponse` whose
/// payload is `payload`, with the resources `resources` required.
fn ajax<S: WebState>(
    state: &S,
    headers: &HeaderMap,
    resources: &Resources,
    payload: Value,
) -> Result<Response, PageError> {
    let map =
        crate::celerity::load().ok_or(PageError::Fallback("a Celerity map Rust can't read"))?;
    let answer = resources
        .ajax_answer(&map, state.config(), "default", payload)
        .ok_or(PageError::Fallback("resources Rust can't find"))?;
    let body = format!(
        "for (;;);{}",
        phab_conduit::json::encode(&Value::Object(answer))
    );
    let mut response = crate::datasource::ajax_response(state, headers, body);
    // PHP's markup, which the parity scripts compare.
    response.headers_mut().insert(
        HeaderName::from_static("x-phab-style"),
        HeaderValue::from_static("phabricator"),
    );
    Ok(response)
}

/// The metadata block `JX.Request` allocated (`__metablock__`).
fn metablock(request: &LoginRequest) -> i64 {
    request
        .str("__metablock__")
        .and_then(|block| block.parse().ok())
        .unwrap_or(0)
}

/// The resources of an answer to `request`, in its metadata block, for
/// what the controller requires before it answers.
pub(crate) fn resources(request: &LoginRequest) -> Resources {
    Resources::new(metablock(request))
}

/// A dialog answered to an Ajax request: standalone, in the payload's
/// `dialog`, with `resources` ([`resources()`]).
pub(crate) fn dialog<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    mut resources: Resources,
    dialog: &Dialog,
) -> Result<Response, PageError> {
    let standalone = Dialog {
        standalone: true,
        ..dialog.clone()
    };
    let markup = standalone.render(&mut resources, &viewer.csrf_token);
    ajax(state, headers, &resources, json!({ "dialog": markup }))
}

/// A redirect to the local `path` answered to an Ajax request, with
/// `resources` ([`resources()`]).
pub(crate) fn redirect<S: WebState>(
    state: &S,
    headers: &HeaderMap,
    resources: &Resources,
    path: &str,
) -> Result<Response, PageError> {
    let uri = state
        .config()
        .uri(path)
        .map_err(|_| PageError::Fallback("a redirect Rust can't make absolute"))?;
    ajax(
        state,
        headers,
        resources,
        json!({ "redirect": uri, "close": Value::Null }),
    )
}

#[cfg(test)]
mod tests {
    use axum::body::Bytes;
    use axum::http::{Method, Uri, header};

    use super::*;

    fn request(body: &'static str) -> LoginRequest {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/x-www-form-urlencoded"),
        );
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
        assert!(!is_form_post(&opened));
        assert_eq!(metablock(&opened), 3);
        let submitted = request("__form__=1&__dialog__=1&__wflow__=true&__ajax__=true");
        assert!(is_form_post(&submitted));
        assert!(!is_form_post(&request("__form__=1&__hisec__=1")));
        assert!(is_quicksand(&request("__quicksand__=1")));
    }
}
