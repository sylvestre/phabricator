//! `/search/?query=...` (`PhabricatorSearchController`), the header's
//! search box, as far as it works without the fulltext engine: the jumps
//! of `PhabricatorDatasourceEngine::newJumpURI()` to applications and to
//! revisions by monogram. A query which isn't a jump is a fulltext search,
//! and goes to PHP.
//!
//! `/search/handle/<phid>/` (`PhabricatorSearchHandleController`), the
//! properties of an object's handle, for users, projects and revisions the
//! viewer can see; PHP shows the other handles, and the dialog its pages
//! open as a workflow. The handle's icon and tag, which PHP renders with
//! its own views, are left out.

use std::sync::Arc;

use axum::extract::{Path, RawQuery, State};
use axum::http::Uri;
use axum::response::{IntoResponse, Redirect, Response};
use phab_core::{Phid, PhidType};

use super::{Body, Link, PageBuilder, Property, Section};
use crate::error::PageError;
use crate::harbormaster::{self, Scope};
use crate::state::WebState;
use crate::viewer::WebUser;

/// `PhabricatorSearchApplication`.
pub(crate) const APPLICATION: &str = "PhabricatorSearchApplication";

/// The jumps of `PhabricatorMonogramDatasourceEngineExtension` and
/// `DiffusionDatasourceEngineExtension` to applications.
fn application_jump(query: &str) -> Option<&'static str> {
    Some(match query.to_ascii_lowercase().as_str() {
        "f" => "/feed/",
        "d" => "/differential/",
        "r" => "/diffusion/",
        "a" => "/diffusion/commit/",
        _ => return None,
    })
}

/// `D123` (`DifferentialRevisionPHIDType::canLoadNamedObject()`).
fn revision_id(query: &str) -> Option<i64> {
    let digits = query.strip_prefix(['D', 'd'])?;
    if digits.is_empty() || digits.starts_with('0') || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// `GET /search/`.
pub(crate) async fn search<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    RawQuery(raw): RawQuery,
) -> Result<Redirect, PageError> {
    viewer.require_application(&*state, APPLICATION).await?;
    let mut query = None;
    for (name, value) in form_urlencoded::parse(raw.unwrap_or_default().as_bytes()) {
        match name.as_ref() {
            "query" => query = Some(value.into_owned()),
            _ => return Err(PageError::Fallback("a search with options")),
        }
    }
    let query = query
        .filter(|query| !query.is_empty())
        .ok_or(PageError::Fallback("the search page"))?;
    if let Some(uri) = application_jump(&query) {
        return Ok(Redirect::to(uri));
    }
    if let Some(id) = revision_id(&query) {
        let state = state.as_ref();
        let revisions =
            phab_app_differential::storage::load_revisions_by_id(state.database(), &[id]).await?;
        if let Some(revision) = revisions.first() {
            let phid: Phid = revision.phid.clone();
            let handles = harbormaster::load_handles(
                state,
                &Scope::new(state, &viewer),
                std::slice::from_ref(&phid),
            )
            .await?;
            if let Some(uri) = harbormaster::handle(&handles, &phid).uri.clone() {
                return Ok(Redirect::to(&uri));
            }
        }
    }
    Err(PageError::Fallback("a fulltext search"))
}

/// The names of a handle (`PhabricatorObjectHandle`).
#[derive(Debug, PartialEq, Eq)]
struct Names {
    name: String,
    full_name: String,
    /// `getObjectName()`: the name, unless the type sets one.
    object_name: String,
    uri: String,
    closed: bool,
}

/// `getFullName()` of a user: the username, with the real name.
fn user_full_name(user_name: &str, real_name: &str) -> String {
    if real_name.is_empty() {
        user_name.to_owned()
    } else {
        format!("{user_name} ({real_name})")
    }
}

/// The names `loadHandles()` of the PHID type gives the object `phid`,
/// when the viewer can see it.
async fn names<S: WebState>(state: &S, viewer: &WebUser, phid: &Phid) -> Result<Names, PageError> {
    let database = state.database();
    let as_viewer = viewer.user.viewer();
    let phids = std::slice::from_ref(phid);
    let internal = |error| PageError::Internal(Box::new(error));
    let names = match phid.phid_type() {
        PhidType::USER => phab_auth::user::load_users_by_phid(database, phids)
            .await?
            .pop()
            .map(|user| Names {
                name: user.user_name.clone(),
                full_name: user_full_name(&user.user_name, &user.real_name),
                object_name: user.user_name.clone(),
                uri: format!("/p/{}/", user.user_name),
                closed: user.is_disabled,
            }),
        PhidType::PROJECT => {
            let projects = phab_app_project::storage::load_by_phid(database, phids).await?;
            let (projects, graph) = phab_app_project::policy::visible_projects(
                database,
                state.config(),
                &as_viewer,
                projects,
                state.now(),
            )
            .await
            .map_err(internal)?;
            projects.first().map(|project| {
                let name = project.display_name(graph.parent(project));
                Names {
                    object_name: project
                        .primary_slug
                        .as_ref()
                        .filter(|slug| !slug.is_empty())
                        .map_or_else(|| name.clone(), |slug| format!("#{slug}")),
                    full_name: name.clone(),
                    name,
                    uri: project.uri(),
                    closed: project.is_archived(),
                }
            })
        }
        PhidType::REVISION => {
            let storage = phab_app_differential::storage::load_revisions(database, phids).await?;
            phab_app_differential::storage::visible_revisions(
                database,
                state.config(),
                &as_viewer,
                storage,
                state.now(),
            )
            .await
            .map_err(|error| PageError::Internal(Box::new(error)))?
            .pop()
            .map(|revision| Names {
                name: format!("D{}", revision.id),
                full_name: format!("D{}: {}", revision.id, revision.title),
                object_name: format!("D{}", revision.id),
                uri: format!("/D{}", revision.id),
                closed: revision.is_closed(),
            })
        }
        _ => return Err(PageError::Fallback("handles of other objects")),
    };
    // PHP names the others "Restricted" or "Unknown Object".
    names.ok_or(PageError::Fallback(
        "handles of objects the viewer can't see",
    ))
}

/// `GET /search/handle/{phid}/`.
pub(crate) async fn handle<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path(phid): Path<String>,
    uri: Uri,
) -> Result<Response, PageError> {
    if crate::transactions::is_ajax(uri.query()) {
        return Err(PageError::Fallback("a workflow request"));
    }
    let state = state.as_ref();
    viewer.require_application(state, APPLICATION).await?;
    let phid = Phid::new(phid.as_str());
    let names = names(state, &viewer, &phid).await?;
    let link = harbormaster::link_html(&names.full_name, Some(&names.uri), names.closed);
    let properties = vec![
        Property::text("PHID", phid.as_str()),
        Property::text("PHID Type", phid.as_str().get(5..9).unwrap_or_default()),
        Property::text("URI", &names.uri),
        Property::text("Object Name", &names.object_name),
        Property::text("Name", &names.name),
        Property::text("Full Name", &names.full_name),
        Property::html("Link", link),
    ];
    Ok(PageBuilder::new(format!("Handle: {phid}"))
        .section(Section::untitled(Body::Properties(properties)))
        .side(Link::new("Done", names.uri))
        .build(state, &viewer, &uri)
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jumps() {
        assert_eq!(application_jump("F"), Some("/feed/"));
        assert_eq!(application_jump("x"), None);
        assert_eq!(revision_id("D12"), Some(12));
        assert_eq!(revision_id("d3"), Some(3));
        assert_eq!(revision_id("D0"), None);
        assert_eq!(revision_id("D1a"), None);
    }

    #[test]
    fn users_are_named_with_their_real_name() {
        assert_eq!(user_full_name("alice", "Alice"), "alice (Alice)");
        assert_eq!(user_full_name("bot", ""), "bot");
    }
}
