//! What clients poll: `/login/refresh/` (`PhabricatorRefreshCSRFController`),
//! which PHP's pages ask for a fresh CSRF token (the `refresh-csrf`
//! behavior), and `/status/` (`PhabricatorStatusController`), the load
//! balancers' health check.
//!
//! `/status/` is ported but not routed by nginx: PHP keeps it while it
//! serves pages, so that the check fails when PHP does. Rust doesn't set
//! the anonymous `phsid` cookie PHP gives visitors without one.

use std::sync::Arc;

use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::Response;
use serde_json::{Value, json};

use crate::error::PageError;
use crate::state::WebState;
use crate::viewer::WebUser;

/// `PhabricatorAuthApplication`.
const AUTH_APPLICATION: &str = "PhabricatorAuthApplication";

/// `GET|POST /login/refresh/`: `{"token": <a new CSRF token>}`, as an
/// `AphrontAjaxResponse`. Logged-out viewers, whom PHP sends to its login
/// page, go to PHP.
pub(crate) async fn refresh_csrf<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    headers: HeaderMap,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    viewer.require_application(state, AUTH_APPLICATION).await?;
    let map =
        crate::celerity::load().ok_or(PageError::Fallback("a Celerity map Rust can't read"))?;
    let answer = crate::phui::Resources::new(0)
        .ajax_answer(
            &map,
            state.config(),
            "default",
            json!({ "token": viewer.csrf_token }),
        )
        .ok_or(PageError::Fallback("resources Rust can't find"))?;
    let body = format!(
        "for (;;);{}",
        phab_conduit::json::encode(&Value::Object(answer))
    );
    Ok(crate::datasource::ajax_response(state, &headers, body))
}

/// `GET /status/`: `ALIVE`, as an `AphrontWebpageResponse`, for anyone.
pub(crate) async fn status<S: WebState>(
    State(state): State<Arc<S>>,
    headers: HeaderMap,
) -> Response {
    let state = state.as_ref();
    crate::phui::page::html_response(state.config(), &headers, state.now(), "ALIVE\n".to_owned())
}
