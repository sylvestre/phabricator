//! The choosers of PHP's pages: `/services/encoding/`
//! (`PhabricatorSystemSelectEncodingController`), `/services/highlight/`
//! (`PhabricatorSystemSelectHighlightController`) and `/services/viewas/`
//! (`PhabricatorSystemSelectViewAsController`).
//!
//! Their form posts answer the choice as `AphrontAjaxResponse` JSON, which
//! Rust sends byte for byte. The dialogs themselves (any other request)
//! are PHP's form markup, and go to PHP, as do posts with an invalid CSRF
//! token (PHP's error page) and values PHP's `getStr()` would rewrite
//! (arrays, carriage returns).

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Method, Uri};
use axum::response::Response;
use serde_json::{Map, Value};

use super::object::APPLICATION;
use crate::error::PageError;
use crate::login::request::LoginRequest;
use crate::state::WebState;
use crate::viewer::WebUser;

/// `isFormPost()`, which validates the CSRF token.
fn is_form_post<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
) -> Result<bool, PageError> {
    if !(request.is_post() && request.exists("__form__") && !request.exists("__hisec__")) {
        return Ok(false);
    }
    let token = request.str("__csrf__").unwrap_or_default();
    if !viewer.is_valid_csrf_token(token, state.now())? {
        return Err(PageError::Fallback("an invalid CSRF token"));
    }
    Ok(true)
}

/// Answers the form post of a chooser with `{"<key>": getStr(<key>)}`.
async fn choose<S: WebState>(
    state: &S,
    viewer: &WebUser,
    key: &'static str,
    request: &LoginRequest,
    headers: &HeaderMap,
) -> Result<Response, PageError> {
    viewer.require_application(state, APPLICATION).await?;
    if !is_form_post(state, viewer, request)? {
        return Err(PageError::Fallback("the chooser dialog"));
    }
    let value = match request.str(key) {
        Some(value) if value.contains('\r') => {
            return Err(PageError::Fallback("a value with carriage returns"));
        }
        Some(value) => Value::String(value.to_owned()),
        None => Value::Null,
    };
    let mut payload = Map::new();
    payload.insert(key.to_owned(), value);
    let answer = serde_json::json!({"error": null, "payload": Value::Object(payload)});
    let body = format!("for (;;);{}", phab_conduit::json::encode(&answer));
    Ok(crate::datasource::ajax_response(state, headers, body))
}

/// The request, refusing array fields named like the key (`key[]=...`),
/// which `getStr()` turns into `"Array"`.
fn request_for(
    key: &str,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: &Bytes,
) -> Result<LoginRequest, PageError> {
    let is_array = |data: &[u8]| {
        form_urlencoded::parse(data).any(|(name, _)| name.starts_with(&format!("{key}[")))
    };
    if is_array(body) || is_array(uri.query().unwrap_or_default().as_bytes()) {
        return Err(PageError::Fallback("an array parameter"));
    }
    Ok(LoginRequest::new(method, uri, headers, body))
}

/// `/services/encoding/`.
pub(crate) async fn encoding<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let request = request_for("encoding", method, uri, headers.clone(), &body)?;
    choose(state.as_ref(), &viewer, "encoding", &request, &headers).await
}

/// `/services/highlight/`.
pub(crate) async fn highlight<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let request = request_for("highlight", method, uri, headers.clone(), &body)?;
    choose(state.as_ref(), &viewer, "highlight", &request, &headers).await
}

/// `/services/viewas/`.
pub(crate) async fn view_as<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let request = request_for("engine", method, uri, headers.clone(), &body)?;
    choose(state.as_ref(), &viewer, "engine", &request, &headers).await
}
