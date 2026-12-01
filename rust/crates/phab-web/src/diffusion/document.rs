//! The endpoints of a file's browse page which PHP's scripts load:
//! `document/<blob>` (`DiffusionDocumentController` with
//! `DiffusionDocumentRenderingEngine`), the file rendered by the engine
//! the viewer picks ("View as..."), and `diff/` (`DiffusionDiffController`),
//! the inline diff of a path of PHP's commit page.
//!
//! `document/` answers the Ajax requests of the engines Rust renders as
//! PHP does (`hexdump`, `void` and `image`, see [`crate::files`]), with
//! the Diffusion stylesheet. `diff/` answers its non-Ajax requests (the
//! "View Standalone" and "View Raw File" links), which redirect.
//!
//! Left to PHP (`421`): the standalone document page, the other engines
//! (`source` with Pygments, `json`, `remarkup`, `jupyter`, `pdf`, `audio`,
//! `video`), engines chosen by priority (no `as`), the `encode` and
//! `highlight` settings, PHP's errors, and the Ajax inline diffs, which
//! PHP highlights with Pygments and never caches (an ephemeral changeset).

use std::collections::HashMap;

use axum::http::HeaderMap;
use axum::response::Response;
use serde_json::json;

use super::{Context, Link};
use crate::error::PageError;
use crate::state::WebState;
use crate::viewer::WebUser;

/// `document/<blob>?as=<engine>&filePHID=<phid>`.
pub(crate) async fn document<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (parameters, headers): (&HashMap<String, String>, &HeaderMap),
) -> Result<Response, PageError> {
    let present = |name: &str| parameters.contains_key(name);
    let nonempty = |name: &str| parameters.get(name).is_some_and(|value| !value.is_empty());
    if !present("__ajax__") || present("__quicksand__") {
        return Err(PageError::Fallback("the standalone document page"));
    }
    if nonempty("encode") || nonempty("highlight") {
        return Err(PageError::Fallback("encoding and highlighting settings"));
    }
    let key = parameters.get("as").map_or("", String::as_str);
    if !matches!(key, "hexdump" | "void" | "image") {
        return Err(PageError::Fallback("a document engine Rust doesn't run"));
    }
    let phid = parameters.get("filePHID").map_or("", String::as_str);
    let markup = crate::files::document_ajax_markup(state, viewer, phid, key).await?;
    super::services::php_answer(
        state,
        viewer,
        (headers, parameters.get("__metablock__")),
        json!({"markup": markup}),
    )
    .await
}

/// `diff/?ref=<blob>`: the "View Standalone" and "View Raw File" links
/// redirect to the change and the raw file.
pub(crate) fn diff(
    config: &phab_core::Config,
    context: &Context,
    parameters: &HashMap<String, String>,
) -> Result<Response, PageError> {
    if parameters.contains_key("__ajax__") {
        return Err(PageError::Fallback(
            "inline diffs, which PHP highlights with Pygments",
        ));
    }
    let uri = if parameters.get("view").map(String::as_str) == Some("r") {
        format!("{}?view=raw", context.uri("browse", Link::default()))
    } else {
        context.uri("change", Link::default())
    };
    Ok(super::redirect(config, &uri))
}
