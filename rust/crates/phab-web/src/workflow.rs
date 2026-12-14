//! The answers of PHP's controllers to workflow requests, the Ajax
//! requests `JX.Workflow` makes when a link or a dialog's form has the
//! `workflow` sigil (`__wflow__`, `__ajax__` and `__metablock__`, the CSRF
//! token in the `X-Phabricator-Csrf` header when the form has none).
//! `PhabricatorController::willSendResponse()` turns a dialog into an
//! `AphrontAjaxResponse` of `{"dialog": ...}`, the dialog standalone, and
//! a redirect into `{"redirect": ..., "close": ...}`; `AphrontAjaxResponse`
//! adds the metadata of the views' sigils and the resources they required.
//!
//! Quicksand requests, workflow requests without Ajax (PHP renders them as
//! pages), viewers with another language or postprocessor, and invalid
//! CSRF tokens go to PHP.

use axum::http::{HeaderName, HeaderValue};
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
    request.exists("__ajax__") || request.exists("__wflow__") || request.exists("__quicksand__")
}

/// The block the views' metadata goes in, once the request is one Rust
/// answers as PHP does.
async fn setup<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
) -> Result<Resources, PageError> {
    if request.exists("__quicksand__") {
        return Err(PageError::Fallback("Quicksand requests"));
    }
    if !request.exists("__ajax__") {
        return Err(PageError::Fallback("workflow requests without Ajax"));
    }
    // The viewer's language and postprocessor.
    crate::hovercard::viewer_time_zone(state, viewer).await?;
    let block =
        crate::hovercard::metadata_block(request.str("__metablock__").map(str::to_owned).as_ref())?;
    Ok(Resources::new(block))
}

/// `validateCSRF()`: the `__csrf__` parameter, or the header Ajax requests
/// carry when it is empty.
pub(crate) fn has_valid_csrf<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
) -> Result<bool, PageError> {
    let token = request
        .str("__csrf__")
        .filter(|token| !token.is_empty())
        .or_else(|| {
            request
                .headers()
                .get(CSRF_HEADER)
                .and_then(|value| value.to_str().ok())
        })
        .unwrap_or_default();
    viewer.is_valid_csrf_token(token, state.now())
}

/// A workflow request PHP writes on: an Ajax post with a valid CSRF token
/// (the write guard's check); `form` also requires `isFormPost()`'s
/// `__form__` (dialog forms post it, links don't). Everything the answer
/// needs is checked here, before the caller writes: the answer can't fall
/// back to PHP afterwards.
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
    if request.exists("__quicksand__") || !request.exists("__ajax__") {
        return Err(PageError::Fallback("workflow requests without Ajax"));
    }
    if !has_valid_csrf(state, viewer, request)? {
        return Err(PageError::Fallback("invalid CSRF tokens"));
    }
    setup(state, viewer, request).await?;
    crate::celerity::load().ok_or(PageError::Fallback("a Celerity map Rust can't read"))?;
    state
        .config()
        .uri("/")
        .map_err(|_| PageError::Fallback("installs without a base URI"))?;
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
    let mut resources = setup(state, viewer, request).await?;
    let dialog = Dialog {
        standalone: true,
        ..dialog.clone()
    };
    let html = dialog.render(&mut resources, &viewer.csrf_token);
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
    let resources = setup(state, viewer, request).await?;
    let uri = path
        .map(|path| state.config().uri(path))
        .transpose()
        .map_err(|_| PageError::Fallback("installs without a base URI"))?;
    answer(
        state,
        request,
        &resources,
        json!({ "redirect": uri, "close": Value::Null }),
    )
}

/// An `AphrontAjaxResponse` of `payload` with the resources the views
/// required.
fn answer<S: WebState>(
    state: &S,
    request: &LoginRequest,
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
    let mut response = crate::datasource::ajax_response(state, request.headers(), body);
    // PHP's markup, which the parity scripts compare.
    response.headers_mut().insert(
        HeaderName::from_static("x-phab-style"),
        HeaderValue::from_static("phabricator"),
    );
    Ok(response)
}
