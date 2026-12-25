//! Object handles as PHP's pages render them in the Phabricator style
//! (`PhabricatorObjectHandle::renderLink()` and `renderHovercardLink()`,
//! `PHUIHandleView` and `PHUIHandleListView`): users, projects and
//! repositories, and the objects the viewer can't see ("Restricted
//! Project", with its lock icon); disabled users and users who can't be
//! reached with their availability (`handle-availability-*` and its dot).
//!
//! Left to PHP (`421`): users who are away (from calendar events),
//! objects which don't exist ("Unknown Object") and objects of other
//! types.

use std::collections::HashMap;

use phab_app_differential::repository;
use phab_core::{Phid, PhidType};
use serde_json::json;

use crate::error::PageError;
use crate::hovercard::{self, Handle};
use crate::phui::views::Icon;
use crate::phui::{Attrs, Resources, javelin_tag_lazy, phutil_tag};
use crate::state::WebState;
use crate::viewer::WebUser;

/// A handle of a page.
#[derive(Debug, Clone, PartialEq, Eq)]
enum PageHandle {
    /// An object the viewer sees, with its link.
    Visible(Handle),
    /// An object the viewer can't see (`getPolicyFiltered()`): "Restricted
    /// Project".
    Restricted(String),
}

/// The handles of the objects a page names.
#[derive(Debug, Clone, Default)]
pub(crate) struct PageHandles(HashMap<Phid, PageHandle>);

/// `renderLink()` (`hovercard` false) or `renderHovercardLink()` of an
/// object the viewer can't see, named `name`: its lock icon and name.
pub(crate) fn restricted_link(
    resources: &mut Resources,
    phid: &Phid,
    name: &str,
    hovercard: bool,
) -> String {
    let mut attributes = Attrs::new();
    if hovercard {
        resources.init_behavior("phui-hovercards");
        attributes.set("sigil", "hovercard");
        attributes.set(
            "meta",
            json!({"hovercardSpec": {"objectPHID": phid.as_str()}}),
        );
    }
    attributes.set("class", "phui-handle");
    javelin_tag_lazy(resources, "span", attributes, |resources| {
        let icon = Icon::new("fa-lock lightgreytext").render(resources);
        Some(format!("{icon}{}", crate::diff_html::escape(name)))
    })
}

/// `getTypeName()` of the PHID types [`PageHandles`] loads.
fn type_name(phid: &Phid) -> Option<&'static str> {
    Some(match phid.phid_type() {
        PhidType::USER => "User",
        PhidType::PROJECT => "Project",
        PhidType::REPOSITORY => "Repository",
        _ => return None,
    })
}

impl PageHandles {
    /// `PhabricatorHandleQuery` of `phids` as the viewer.
    pub(crate) async fn load<S: WebState>(
        state: &S,
        viewer: &WebUser,
        phids: &[Phid],
    ) -> Result<Self, PageError> {
        let mut phids = phids.to_vec();
        phids.sort();
        phids.dedup();
        if phids.iter().any(|phid| type_name(phid).is_none()) {
            return Err(PageError::Fallback("a handle of an object not ported"));
        }
        let mut handles: HashMap<Phid, PageHandle> = hovercard::load_handles(state, viewer, &phids)
            .await?
            .into_iter()
            .map(|(phid, handle)| (phid, PageHandle::Visible(handle)))
            .collect();
        let repositories: Vec<Phid> = phids
            .iter()
            .filter(|phid| phid.phid_type() == PhidType::REPOSITORY)
            .cloned()
            .collect();
        if !repositories.is_empty() {
            let database = state.database();
            let loaded = repository::load(database, &repositories).await?;
            let visible = repository::visible(
                database,
                state.config(),
                &viewer.user.viewer(),
                loaded,
                state.now(),
            )
            .await
            .map_err(|error| PageError::Internal(Box::new(error)))?;
            for repository in visible {
                let monogram = repository.monogram();
                handles.insert(
                    repository.phid.clone(),
                    PageHandle::Visible(Handle {
                        phid: repository.phid.clone(),
                        name: format!("{monogram} {}", repository.name),
                        uri: repository.uri(),
                        closed: !repository.is_tracked(),
                        is_user: false,
                        availability: crate::hovercard::Availability::Full,
                    }),
                );
            }
        }
        let missing: Vec<Phid> = phids
            .iter()
            .filter(|phid| !handles.contains_key(*phid))
            .cloned()
            .collect();
        if !missing.is_empty() {
            let mut existing = phab_app_harbormaster::web::existing(state.database(), &missing)
                .await?
                .unwrap_or_default();
            crate::system::spaces::drop_hidden_by_space(
                state,
                &viewer.user.viewer(),
                &mut existing,
            )
            .await?;
            for phid in missing {
                if !existing.contains(&phid) {
                    return Err(PageError::Fallback("handles of objects which don't exist"));
                }
                // Users are always visible and loaded: one missing here
                // was read in between.
                if phid.phid_type() == PhidType::USER {
                    return Err(PageError::Fallback("users who can't be reached"));
                }
                let name = format!("Restricted {}", type_name(&phid).unwrap_or("Object"));
                handles.insert(phid, PageHandle::Restricted(name));
            }
        }
        Ok(Self(handles))
    }

    /// Adds the handle of an object the caller loaded: its link name, URI
    /// and whether it is closed, or `None` for an object the viewer can't
    /// see, named `restricted_name`.
    pub(crate) fn insert(
        &mut self,
        phid: Phid,
        link: Option<(String, String, bool)>,
        restricted_name: &str,
    ) {
        let handle = match link {
            Some((name, uri, closed)) => PageHandle::Visible(Handle {
                phid: phid.clone(),
                name,
                uri,
                closed,
                is_user: false,
                availability: crate::hovercard::Availability::Full,
            }),
            None => PageHandle::Restricted(restricted_name.to_owned()),
        };
        self.0.insert(phid, handle);
    }

    fn get(&self, phid: &Phid) -> Result<&PageHandle, PageError> {
        self.0
            .get(phid)
            .ok_or(PageError::Fallback("handles Rust can't render"))
    }

    /// `renderLink()` (`hovercard` false) or `renderHovercardLink()`.
    pub(crate) fn link(
        &self,
        resources: &mut Resources,
        phid: &Phid,
        hovercard: bool,
    ) -> Result<String, PageError> {
        Ok(match self.get(phid)? {
            PageHandle::Visible(handle) => hovercard::handle_link(resources, handle, hovercard),
            PageHandle::Restricted(name) => restricted_link(resources, phid, name, hovercard),
        })
    }

    /// The handle of an object the viewer sees, if it is one.
    pub(crate) fn visible(&self, phid: &Phid) -> Option<&Handle> {
        match self.0.get(phid) {
            Some(PageHandle::Visible(handle)) => Some(handle),
            _ => None,
        }
    }

    /// The name of an object the viewer can't see ("Restricted Project"),
    /// if it is one.
    pub(crate) fn restricted_name(&self, phid: &Phid) -> Option<&str> {
        match self.0.get(phid) {
            Some(PageHandle::Restricted(name)) => Some(name),
            _ => None,
        }
    }

    /// `PHUIHandleListView` of `phids` with hovercards, inline (separated
    /// by commas) or one per line.
    pub(crate) fn list(
        &self,
        resources: &mut Resources,
        phids: &[Phid],
        inline: bool,
    ) -> Result<String, PageError> {
        let mut items = Vec::new();
        for phid in phids {
            items.push(self.link(resources, phid, true)?);
        }
        let separator = if inline { ", " } else { "<br />" };
        Ok(phutil_tag(
            "span",
            &Attrs::new().with("class", ""),
            Some(&items.join(separator)),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restricted_objects_show_a_lock() {
        let phid = Phid::new("PHID-PROJ-secret0000000001");
        let handles = PageHandles(HashMap::from([(
            phid.clone(),
            PageHandle::Restricted("Restricted Project".to_owned()),
        )]));
        let mut resources = Resources::new(0);
        assert_eq!(
            handles.list(&mut resources, &[phid], true).unwrap(),
            "<span class=\"\"><span class=\"phui-handle\" data-sigil=\"hovercard\" \
             data-meta=\"0_0\"><span class=\"visual-only phui-icon-view phui-font-fa fa-lock \
             lightgreytext\" data-meta=\"0_1\" aria-hidden=\"true\"></span>Restricted \
             Project</span></span>"
        );
    }

    #[test]
    fn missing_handles_fall_back() {
        let handles = PageHandles::default();
        let mut resources = Resources::new(0);
        assert!(
            handles
                .link(
                    &mut resources,
                    &Phid::new("PHID-USER-nobody00000000001"),
                    true
                )
                .is_err()
        );
    }
}
