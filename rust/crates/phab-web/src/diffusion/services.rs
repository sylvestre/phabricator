//! The Ajax endpoints Diffusion serves PHP's forms, which name the
//! repository with `repositoryPHID`: the path typeahead
//! (`/diffusion/services/path/complete/`, `DiffusionPathCompleteController`)
//! and the path check (`/diffusion/services/path/validate/`,
//! `DiffusionPathValidateController`) of the Owners and Herald forms.
//!
//! The answers are PHP's byte for byte: `AphrontAjaxResponse`, with the
//! stylesheet `loadDiffusionContext()` requires. Left to PHP (`421`):
//! repositories Rust doesn't serve or the viewer can't see (PHP answers
//! its 404 or policy pages), requests without a repository (PHP fails),
//! paths `dirname()` reads in ways Rust doesn't, viewers with another
//! language or resource postprocessor, and what the Diffusion pages leave
//! to PHP.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{RawQuery, State};
use axum::http::{HeaderMap, Uri};
use axum::response::Response;
use md5::{Digest as _, Md5};
use phab_app_diffusion::browse_query::BrowseQuery;
use phab_app_diffusion::query::Query;
use serde_json::{Value, json};

use super::{Context, Prefix};
use crate::celerity::{self, Resources};
use crate::error::PageError;
use crate::state::WebState;
use crate::viewer::WebUser;
use crate::{datasource, hovercard};

/// `DifferentialChangeType::FILE_DIRECTORY`.
const FILE_DIRECTORY: i64 = 4;

/// The answer of a Diffusion endpoint loaded by scripts:
/// `AphrontAjaxResponse` with the stylesheet every Diffusion controller
/// requires (`diffusion-repository-css`), for a viewer with PHP's default
/// language and postprocessor.
pub(crate) async fn php_answer<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (headers, block): (&HeaderMap, Option<&String>),
    payload: Value,
) -> Result<Response, PageError> {
    hovercard::viewer_time_zone(state, viewer).await?;
    let block = hovercard::metadata_block(block)?;
    let mut resources = Resources::new(block);
    resources.require("diffusion-repository-css");
    resources_answer(state, headers, &resources, payload)
}

/// [`php_answer()`] of a payload rendered with `resources` (made with the
/// request's metadata block, and which required the Diffusion
/// stylesheet first), whose metadata, behaviors and resources the answer
/// carries.
pub(crate) fn resources_answer<S: WebState>(
    state: &S,
    headers: &HeaderMap,
    resources: &Resources,
    payload: Value,
) -> Result<Response, PageError> {
    let map = celerity::load().ok_or(PageError::Fallback("a Celerity map Rust can't read"))?;
    let answer = resources
        .ajax_answer(&map, state.config(), "default", payload)
        .ok_or(PageError::Fallback(
            "resources missing from the Celerity map",
        ))?;
    let body = format!(
        "for (;;);{}",
        phab_conduit::json::encode(&Value::Object(answer))
    );
    Ok(datasource::ajax_response(state, headers, body))
}

/// PHP's `dirname()` of a path which doesn't end with a slash.
fn dirname(path: &str) -> Option<&str> {
    if path.is_empty() {
        return Some("");
    }
    let trimmed = path.trim_end_matches('/');
    match trimmed.rfind('/') {
        None => Some("."),
        Some(0) => Some("/"),
        // `dirname()` also drops the slashes before the last part.
        Some(slash) => {
            let parent = &trimmed[..slash];
            (!parent.ends_with('/')).then_some(parent)
        }
    }
}

/// The directory `complete/` lists for the typed text `q`.
fn query_directory(query: &str) -> Option<String> {
    let directory = if query.ends_with('/') {
        query.to_owned()
    } else {
        format!("{}/", dirname(query)?)
    };
    let directory = directory.trim_start_matches('/');
    // `.` (text without a slash) and unusual paths go to PHP.
    if directory.starts_with('.') || directory.contains("//") || directory.contains("/.") {
        return None;
    }
    Some(directory.to_owned())
}

/// The repository of `repositoryPHID`, as the Diffusion pages load it; any
/// page PHP would answer instead is a fallback here.
async fn context<S: WebState>(
    state: &S,
    viewer: &WebUser,
    identifier: Option<&String>,
    uri: &Uri,
) -> Result<Context, PageError> {
    let identifier = identifier
        .filter(|identifier| !identifier.is_empty())
        .ok_or(PageError::Fallback("a request without a repository"))?;
    Context::load(state, viewer, Prefix::Parameter, identifier, None, uri)
        .await
        .map_err(|_| PageError::Fallback("a repository the endpoint doesn't serve"))
}

/// `GET|POST /diffusion/services/path/complete/`: the paths of the
/// directory of `q`, at the default branch's head.
pub(crate) async fn complete<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    RawQuery(query): RawQuery,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    viewer
        .require_application(state, super::APPLICATION)
        .await?;
    let parameters = datasource::parameters(query.as_deref(), &body);
    let directory = query_directory(parameters.get("q").map_or("", String::as_str))
        .ok_or(PageError::Fallback("a path dirname() reads differently"))?;
    let context = context(state, &viewer, parameters.get("repositoryPHID"), &uri).await?;
    let commit = context.commit().await?;
    let result = context
        .call(
            &Query(BrowseQuery),
            json!({"path": directory, "commit": commit}),
        )
        .await?;
    let mut output = Vec::new();
    for path in result
        .get("paths")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let name = path.get("path").and_then(Value::as_str).unwrap_or_default();
        let mut full = format!("{directory}{name}");
        if path.get("fileType").and_then(Value::as_i64) == Some(FILE_DIRECTORY) {
            full.push('/');
        }
        let digest = hex::encode(Md5::digest(full.as_bytes()));
        output.push(json!([format!("/{full}"), null, &digest[..7]]));
    }
    php_answer(
        state,
        &viewer,
        (&headers, parameters.get("__metablock__")),
        Value::Array(output),
    )
    .await
}

/// `GET|POST /diffusion/services/path/validate/`: whether `path` exists
/// at the default branch's head.
pub(crate) async fn validate<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    RawQuery(query): RawQuery,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    viewer
        .require_application(state, super::APPLICATION)
        .await?;
    let parameters = datasource::parameters(query.as_deref(), &body);
    let path = parameters
        .get("path")
        .map_or("", String::as_str)
        .trim_start_matches('/')
        .to_owned();
    let context = context(state, &viewer, parameters.get("repositoryPHID"), &uri).await?;
    let commit = context.commit().await?;
    let result = context
        .call(
            &Query(BrowseQuery),
            json!({"path": path, "commit": commit, "needValidityOnly": true}),
        )
        .await?;
    let valid = result
        .get("isValidResults")
        .is_some_and(phab_core::php::is_truthy)
        || matches!(
            result
                .get("reasonForEmptyResultSet")
                .and_then(Value::as_str),
            Some("is-file" | "is-empty")
        );
    php_answer(
        state,
        &viewer,
        (&headers, parameters.get("__metablock__")),
        json!({"valid": valid}),
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_directories_like_php() {
        assert_eq!(query_directory("/dir/fi").as_deref(), Some("dir/"));
        assert_eq!(query_directory("/dir/").as_deref(), Some("dir/"));
        assert_eq!(query_directory("/fi").as_deref(), Some(""));
        assert_eq!(query_directory("").as_deref(), Some(""));
        assert_eq!(query_directory("fi"), None);
        assert_eq!(query_directory("/a//b"), None);
        assert_eq!(query_directory("/a/../b"), None);
    }
}
