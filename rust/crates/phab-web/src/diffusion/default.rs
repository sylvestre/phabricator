//! The catch-all of repository URIs (`DiffusionRepositoryDefaultController`):
//! every path under `/source/<short name>`, `/diffusion/<callsign>` or
//! `/diffusion/<ID>` which no other route of `PhabricatorDiffusionApplication`
//! takes, such as a clone URI pasted into a browser (`/source/x.git`), a
//! path without its trailing slash (`/diffusion/2`, `/diffusion/2/manage`)
//! or the pages removed with repository hosting (`edit/dangerous/`,
//! `uri/credential/1/`). PHP loads the repository as every Diffusion page
//! does (404, policy exception, the redirect to the canonical path), then
//! redirects to the repository's URI.

use std::sync::Arc;

use axum::http::{HeaderName, HeaderValue};
use axum::response::Response;

use super::{Prefix, RepositoryRequest, load_repository, redirect};
use crate::error::PageError;
use crate::state::WebState;
use crate::viewer::WebUser;

/// The actions whose routes take any rest of the path
/// (`'<action>/(?P<dblob>.*)'`).
const BLOB_ACTIONS: [&str; 12] = [
    "repository",
    "change",
    "history",
    "browse",
    "document",
    "blame",
    "lastmodified",
    "tags",
    "branches",
    "refs",
    "lint",
    "pathtree",
];

/// The routes which are a fixed path.
const EXACT: [&str; 7] = [
    "clone/",
    "diff/",
    "compare/",
    "edit/activate/",
    "edit/delete/",
    "edit/update/",
    "edit/publish/",
];

/// `getEditRoutePattern()`'s edit actions.
const EDIT_ACTIONS: [&str; 5] = ["parameters", "nodefault", "nocreate", "nomanage", "comment"];

/// Whether PHP's router sends a repository URI to
/// `DiffusionRepositoryDefaultController`: `rest` is what follows the
/// identifier after its slash, `None` when nothing follows it (the
/// `'/'` submap needs the slash, `'(?:/.*)?'` takes the rest).
pub(super) fn is_catch_all(rest: Option<&str>) -> bool {
    let Some(rest) = rest else {
        return true;
    };
    !routed(rest)
}

/// Whether `rest` matches a route of the `'/'` submap, as
/// `AphrontRoutingMap::tryRoute()` matches them (each leaf anchored at both
/// ends).
fn routed(rest: &str) -> bool {
    if rest.is_empty() || EXACT.contains(&rest) {
        return true;
    }
    if let Some((action, _)) = rest.split_once('/')
        && BLOB_ACTIONS.contains(&action)
    {
        // `.*`, which a newline would stop: paths never have one here.
        return !rest.contains('\n');
    }
    if let Some(commit) = rest.strip_prefix("commit/") {
        // `commit/(?P<commit>[a-z0-9]+)` then `/?`, `/branches/` or `/tags/`.
        let end = commit
            .find(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit()))
            .unwrap_or(commit.len());
        return end > 0 && matches!(&commit[end..], "" | "/" | "/branches/" | "/tags/");
    }
    if let Some(panel) = rest.strip_prefix("manage/") {
        // `manage/(?:(?P<panel>[^/]+)/)?`.
        return panel.is_empty()
            || panel
                .strip_suffix('/')
                .is_some_and(|name| !name.is_empty() && !name.contains('/'));
    }
    if let Some(id) = rest
        .strip_prefix("uri/view/")
        .or_else(|| rest.strip_prefix("uri/disable/"))
    {
        // `(?P<id>[0-9]\d*)/`.
        return id
            .strip_suffix('/')
            .is_some_and(|id| !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit()));
    }
    if let Some(edit) = rest.strip_prefix("uri/edit/") {
        return edit_route(edit);
    }
    false
}

/// What follows `edit/` in `getEditRoutePattern('edit/')`:
/// `(?:(?P<id>[0-9]\d*)/)?(?:(?P<editAction>...)/|(?:form/[^/]+/)?(?:page/[^/]+/)?)?`.
fn edit_route(text: &str) -> bool {
    let without_id = text.split_once('/').and_then(|(id, after)| {
        (!id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit())).then_some(after)
    });
    [Some(text), without_id]
        .into_iter()
        .flatten()
        .any(edit_action_or_form)
}

/// The alternatives after the ID: nothing, an edit action, or a form key
/// and a page key, each optional.
fn edit_action_or_form(text: &str) -> bool {
    if text
        .strip_suffix('/')
        .is_some_and(|action| EDIT_ACTIONS.contains(&action))
    {
        return true;
    }
    let after_form = keyed(text, "form/").unwrap_or(text);
    after_form.is_empty() || keyed(after_form, "page/") == Some("")
}

/// `<prefix>[^/]+/` at the start of `text`: what follows it.
fn keyed<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let (key, after) = text.strip_prefix(prefix)?.split_once('/')?;
    (!key.is_empty()).then_some(after)
}

/// `DiffusionRepositoryDefaultController::handleRequest()`.
pub(super) async fn redirect_to_repository<S: WebState>(
    state: Arc<S>,
    viewer: WebUser,
    prefix: Prefix,
    identifier: &str,
    request: &RepositoryRequest,
) -> Result<Response, PageError> {
    if request.body.is_some() {
        return Err(PageError::Fallback("a form post"));
    }
    // PHP routes the path nginx normalized (decoded, slashes merged, dot
    // segments resolved), which Rust doesn't see.
    let path = request.uri.path();
    if path.contains('%')
        || path.contains("//")
        || path
            .split('/')
            .any(|segment| segment == "." || segment == "..")
        || path.bytes().any(|byte| !byte.is_ascii_graphic())
    {
        return Err(PageError::Fallback("a path nginx normalizes"));
    }
    // Ajax and Quicksand requests get the redirect as JSON
    // (`willSendResponse()`).
    let query = request.query.as_deref().unwrap_or_default();
    if form_urlencoded::parse(query.as_bytes()).any(|(key, _)| key.starts_with("__")) {
        return Err(PageError::Fallback("an Ajax request"));
    }
    let mut response =
        match load_repository(&*state, &viewer, prefix, identifier, &request.uri).await {
            Ok(repository) => redirect(state.config(), &repository.uri()),
            Err(response) => *response,
        };
    // PHP's answer in either style, which the parity scripts compare (the
    // error pages carry the header already).
    if response.status().is_redirection() {
        response.headers_mut().insert(
            HeaderName::from_static("x-phab-style"),
            HeaderValue::from_static("phabricator"),
        );
    }
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::is_catch_all;

    #[test]
    fn routes_of_the_submap() {
        for rest in [
            "",
            "repository/",
            "repository/master/",
            "browse/master/a/b.c",
            "history/",
            "lastmodified/x",
            "pathtree/",
            "clone/",
            "diff/",
            "compare/",
            "commit/abc",
            "commit/abc/",
            "commit/abc/branches/",
            "commit/abc/tags/",
            "manage/",
            "manage/basics/",
            "uri/view/1/",
            "uri/disable/12/",
            "uri/edit/",
            "uri/edit/3/",
            "uri/edit/3/comment/",
            "uri/edit/nodefault/",
            "uri/edit/form/default/",
            "uri/edit/3/form/default/page/io/",
            "uri/edit/page/io/",
            "edit/activate/",
            "edit/publish/",
        ] {
            assert!(!is_catch_all(Some(rest)), "{rest}");
        }
    }

    #[test]
    fn catch_all() {
        assert!(is_catch_all(None));
        for rest in [
            "foo",
            "info/refs",
            "manage",
            "manage/basics",
            "manage/a/b/",
            "browse",
            "clone",
            "clone/x",
            "compare/x/",
            "commit/",
            "commit/ABC/",
            "commit/abc/x/",
            "commit/abc/branches",
            "uri/",
            "uri/view/x/",
            "uri/view/1",
            "uri/credential/1/",
            "uri/edit/3",
            "uri/edit/3/comment/x/",
            "uri/edit/form/",
            "uri/edit/page/io/form/x/",
            "edit/",
            "edit/dangerous/",
            "edit/enormous/",
            "edit/activate",
        ] {
            assert!(is_catch_all(Some(rest)), "{rest}");
        }
    }
}
