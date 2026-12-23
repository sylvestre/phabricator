//! The change of a path in the Phabricator style
//! (`DiffusionChangeController`, `change/<branch>/<path>[;<commit>]`): the
//! header with the path's links, the repository's policy and the commit
//! which last changed the path (`diffusion.diffquery`'s effective
//! commit), then a `DifferentialChangesetListView` of that one change,
//! whose content `diff/` loads, under "Changes" with the "View History"
//! and "Browse Content" links.
//!
//! Left to PHP: what [`super::phabricator::check()`] leaves it (query
//! strings, repositories in spaces), paths without a change (PHP's 404), view policies Rust doesn't name,
//! and the diffs [`super::commit::changeset()`] leaves to PHP.

use axum::http::HeaderMap;
use axum::response::Response;

use super::phabricator::{self, Last};
use super::{Context, Link};
use crate::error::PageError;
use crate::phui::Resources;
use crate::phui::page::Chrome;
use crate::phui::views::Header;
use crate::revision_view::contents::{self, ListSource};
use crate::state::WebState;
use crate::viewer::WebUser;

/// The icon and short name of the repository's view policy, for the
/// header's policy tag; others go to PHP.
fn view_policy(context: &Context) -> Result<(&'static str, &'static str), PageError> {
    match context
        .repository
        .subject()
        .policies
        .get(&phab_policy::Capability::VIEW)
        .map(String::as_str)
    {
        Some("users") | None => Ok(("fa-users", "All Users")),
        Some("public") => Ok(("fa-globe", "Public")),
        _ => Err(PageError::Fallback("view policies Rust can't describe")),
    }
}

/// `GET /diffusion/<repo>/change/<branch>/<path>[;<commit>]`.
pub(super) async fn render<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    mut context: Context,
    query: Option<&str>,
) -> Result<Response, PageError> {
    phabricator::check(&context, query)?;
    // The repository's text encoding (`setTryEncoding()`) only converts
    // diffs which aren't UTF-8, which `commit::changeset()` leaves to PHP
    // (without one, their hunks make the change binary).
    let policy = view_policy(&context)?;
    let (effective, changeset) = super::change::effective_changeset(state, &context)
        .await
        .map_err(|error| match error {
            PageError::NotFound => PageError::Fallback("paths without a change"),
            error => error,
        })?;

    // `updateSymbolicCommit()`: the URIs name the effective commit.
    context.commit = Some(effective.clone());
    let repository = &context.repository;
    let reference =
        super::uri::rendering_ref(repository, &context.branch, &context.path, &effective);
    let right = format!("{}?view=raw", context.uri("browse", Link::default()));
    let left = format!("{right}&before={effective}");
    let source = ListSource::Change {
        reference,
        render_uri: format!("{}diff/", repository.uri()),
        raw_uris: (left, right),
        history_uri: context.uri("history", Link::default()),
        browse_uri: context.uri("browse", Link::default()),
    };
    let chrome = phabricator::chrome(state, viewer, headers).await?;

    let mut resources = Resources::new(0);
    // `loadDiffusionContext()`, then the controller.
    resources.require("diffusion-repository-css");
    resources.require("differential-core-view-css");
    Chrome::will_render(&mut resources);

    // The two-column view renders its footer (`buildFooter()`), then its
    // header.
    let footer = contents::changeset_list(
        &mut resources,
        &source,
        None,
        std::slice::from_ref(&changeset),
        &mut None,
        viewer.is_anonymous(),
    );
    let header = Header {
        text_html: Some(phabricator::path_links(&context, "browse")),
        policy: Some((
            repository.phid.as_str().to_owned(),
            policy.0.to_owned(),
            policy.1.to_owned(),
        )),
        tags: vec![phabricator::commit_hash_tag(&context, &effective)],
        ..Header::default()
    }
    .render(&mut resources);
    let body = crate::phui::views::two_column_footer(&mut resources, &header, &footer);
    let crumbs = phabricator::crumbs(&context, &Last::View("Change"));
    // `basename()` of the path.
    let name = context
        .path
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .to_owned();
    phabricator::render(
        state,
        headers,
        &chrome,
        &mut resources,
        (&context, &name, crumbs, Vec::new()),
        &body,
    )
}
