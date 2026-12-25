//! The endpoints of a file's browse page which PHP's scripts load:
//! `document/<blob>` (`DiffusionDocumentController` with
//! `DiffusionDocumentRenderingEngine`), the file rendered by the engine
//! the viewer picks in "View Options", and `diff/` (`DiffusionDiffController`),
//! the inline diff of a path of PHP's commit page.
//!
//! `document/` answers the Ajax requests of every engine Rust renders
//! ([`crate::files::render_response()`]: source with Pygments, blame
//! placeholders, the `highlight` setting and the repository's symbols,
//! JSON, Remarkup, notebooks, PDF links, images, media, hexdumps and the
//! void engine) and PHP's errors (an unknown engine, a file which doesn't
//! exist), with the Diffusion stylesheet. `diff/` answers its non-Ajax
//! requests (the "View Standalone" and "View Raw File" links), which
//! redirect.
//!
//! Left to PHP (`421`): the standalone document page, the `encode`
//! setting and text which isn't UTF-8, coverage, files the viewer can't
//! see, what the engines leave to PHP, and the Ajax inline diffs, which
//! PHP highlights with Pygments and never caches (an ephemeral changeset).

use std::collections::HashMap;

use axum::http::HeaderMap;
use axum::response::Response;
use serde_json::json;

use super::{Context, Link};
use crate::error::PageError;
use crate::files::engines::RenderingEngine;
use crate::phui::Resources;
use crate::state::WebState;
use crate::viewer::WebUser;

/// `document/<blob>?as=<engine>&filePHID=<phid>`: the Ajax answer of
/// `newRenderResponse()` with `DiffusionDocumentRenderingEngine`, whose
/// blame URI is the blob's and whose symbols are the repository's.
pub(crate) async fn document<S: WebState>(
    state: &S,
    viewer: &WebUser,
    context: &Context,
    (parameters, headers): (&HashMap<String, String>, &HeaderMap),
) -> Result<Response, PageError> {
    let present = |name: &str| parameters.contains_key(name);
    if !present("__ajax__") || present("__quicksand__") {
        return Err(PageError::Fallback("the standalone document page"));
    }
    let key = parameters.get("as").map_or("", String::as_str);
    let phid = parameters
        .get("filePHID")
        .filter(|phid| !phid.is_empty())
        .ok_or(PageError::Fallback("document requests without a file"))?;
    crate::hovercard::viewer_time_zone(state, viewer).await?;
    let block = crate::hovercard::metadata_block(parameters.get("__metablock__"))?;
    // A file the viewer can't see: `executeOne()`'s policy exception,
    // which an Ajax request without a workflow gets as PHP's Ajax error;
    // the dialog of a workflow request (Diffusion's controller) is PHP's.
    let file = match crate::files::load_for_render(state, viewer, phid).await {
        Err(PageError::Rejected(_)) if present("__wflow__") => {
            return Err(PageError::Fallback("files the viewer can't see"));
        }
        file => file?,
    };
    // `willRenderRef()`: the symbols, and coverage, which the source view
    // would show.
    let symbols = super::file_page::symbols(context)?;
    if super::file_page::has_coverage(state, context).await? {
        return Err(PageError::Fallback("coverage of the file"));
    }
    let stable = context.stable().await?;
    let mut resources = Resources::new(block);
    resources.require("diffusion-repository-css");
    let markup = match &file {
        None => crate::files::engines::error_markup(
            &mut resources,
            &format!("This file (\"{phid}\") does not exist or could not be loaded."),
        ),
        Some(file) => {
            let target = |action: &str, key: &str| {
                let base = super::uri::generate(
                    &context.repository,
                    action,
                    super::uri::Target {
                        path: &context.path,
                        branch: &context.branch,
                        commit: &stable.hash,
                        line: "",
                    },
                );
                format!("{base}?as={key}")
            };
            let engine_uri = |key: &str| target("document", key);
            let view_uri = |key: &str| target("browse", key);
            let rendering = RenderingEngine {
                engine_uri: &engine_uri,
                view_uri: &view_uri,
                blame_uri: Some(context.uri(
                    "blame",
                    Link {
                        commit: Some(&stable.hash),
                        ..Link::default()
                    },
                )),
                blame: parameters.get("blame").map(String::as_str) != Some("off"),
                encode: parameters.get("encode").cloned(),
                highlight: parameters.get("highlight").cloned(),
                symbols,
            };
            crate::files::render_response(state, viewer, (file, key), &rendering, &mut resources)
                .await?
        }
    };
    super::services::resources_answer(state, headers, &resources, json!({"markup": markup}))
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
