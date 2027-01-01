//! `/spaces/` (`PhabricatorSpacesListController` with the builtin queries
//! of `PhabricatorSpacesNamespaceSearchEngine`) and `/S<id>`
//! (`PhabricatorSpacesViewController`). A space with a history (every
//! space created from the web has one) shows its timeline, which is PHP's.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::{HeaderMap, Uri};
use axum::response::{IntoResponse, Response};
use phab_app_harbormaster::web::has_named_queries;
use phab_core::Phid;
use phab_db::sqlx::mysql::MySqlRow;
use phab_db::{Database, DbError, rows};
use phab_policy::loader::{self, NoExtendedObjects};
use phab_policy::{Capability, ObjectKind, PolicySubject};

use super::{Body, Item, Link, List, PageBuilder, Property, Section, SystemPage, no_query};
use crate::error::PageError;
use crate::response::Page;
use crate::state::WebState;
use crate::style::Style;
use crate::viewer::WebUser;

/// `PhabricatorSpacesApplication`.
pub(crate) const APPLICATION: &str = "PhabricatorSpacesApplication";

/// `PhabricatorSpacesNamespaceSearchEngine`.
const ENGINE: &str = "PhabricatorSpacesNamespaceSearchEngine";

/// A `spaces_namespace` row.
#[derive(Clone)]
pub(super) struct Space {
    pub(super) id: i64,
    pub(super) phid: Phid,
    pub(super) name: String,
    pub(super) view_policy: String,
    pub(super) edit_policy: String,
    pub(super) is_default: bool,
    pub(super) description: String,
    pub(super) is_archived: bool,
}

impl Space {
    fn from_row(row: &MySqlRow) -> Result<Self, DbError> {
        Ok(Self {
            id: rows::int(row, "id")?,
            phid: Phid::new(rows::text(row, "phid")?),
            name: rows::text(row, "namespaceName")?,
            view_policy: rows::text(row, "viewPolicy")?,
            edit_policy: rows::text(row, "editPolicy")?,
            is_default: rows::opt_int(row, "isDefaultNamespace")?.unwrap_or(0) != 0,
            description: rows::text(row, "description")?,
            is_archived: rows::flag(row, "isArchived")?,
        })
    }

    fn subject(&self) -> PolicySubject {
        PolicySubject::new(Some(self.phid.clone()), ObjectKind::Other)
            .with_policy(Capability::VIEW, self.view_policy.clone())
            .with_policy(Capability::EDIT, self.edit_policy.clone())
    }
}

pub(super) async fn load(database: &Database, condition: &str) -> Result<Vec<Space>, DbError> {
    let sql = format!(
        "SELECT id, phid, namespaceName, viewPolicy, editPolicy, isDefaultNamespace, \
         description, isArchived FROM {} {condition}",
        database.table("spaces", "spaces_namespace")
    );
    phab_db::sqlx::query(&sql)
        .fetch_all(database.pool())
        .await?
        .iter()
        .map(Space::from_row)
        .collect()
}

/// Which of `spaces` the viewer has `capability` on.
pub(super) async fn allowed<S: WebState>(
    state: &S,
    viewer: &WebUser,
    spaces: &[Space],
    capability: Capability,
) -> Result<Vec<bool>, PageError> {
    allowed_for(state, &viewer.user.viewer(), spaces, capability).await
}

async fn allowed_for<S: WebState>(
    state: &S,
    as_viewer: &phab_policy::Viewer,
    spaces: &[Space],
    capability: Capability,
) -> Result<Vec<bool>, PageError> {
    let as_viewer = as_viewer.clone();
    let subjects: Vec<PolicySubject> = spaces.iter().map(Space::subject).collect();
    let refs: Vec<&PolicySubject> = subjects.iter().collect();
    let facts = loader::load_facts(
        state.database(),
        state.config(),
        &as_viewer,
        &refs,
        &NoExtendedObjects,
        state.now(),
    )
    .await
    .map_err(|error| PageError::Internal(Box::new(error)))?;
    phab_policy::filter(&as_viewer, &refs, &[capability], &facts)
        .map_err(|error| PageError::Internal(Box::new(error)))
}

/// The spaces as a viewer's searches see them: every space, and those the
/// viewer can see (`PhabricatorSpacesNamespaceQuery::getViewerSpaces()`).
pub(crate) struct ViewerSpaces {
    /// The spaces the viewer can see, archived ones included.
    visible: Vec<Space>,
    /// Whether any space exists (`getSpacesExist()`).
    exist: bool,
}

impl ViewerSpaces {
    /// Loads the spaces and which of them the viewer can see.
    pub(crate) async fn load<S: WebState>(state: &S, viewer: &WebUser) -> Result<Self, PageError> {
        Self::load_for(state, &viewer.user.viewer()).await
    }

    /// [`ViewerSpaces::load`] for a policy viewer.
    pub(crate) async fn load_for<S: WebState>(
        state: &S,
        viewer: &phab_policy::Viewer,
    ) -> Result<Self, PageError> {
        let spaces = load(state.database(), "ORDER BY id").await?;
        let exist = !spaces.is_empty();
        let allowed = allowed_for(state, viewer, &spaces, Capability::VIEW).await?;
        let visible = spaces
            .into_iter()
            .zip(allowed)
            .filter_map(|(space, allowed)| allowed.then_some(space))
            .collect();
        Ok(Self { visible, exist })
    }

    /// Whether the viewer sees the space of an object whose `spacePHID` is
    /// `space` (`None`: the default space), archived or not.
    fn sees(&self, space: Option<&Phid>) -> bool {
        if !self.exist {
            return space.is_none();
        }
        self.visible.iter().any(|candidate| match space {
            Some(phid) => &candidate.phid == phid,
            None => candidate.is_default,
        })
    }

    /// `getSpacesExist()`: the search engines then have a "Spaces" field.
    pub(crate) fn exist(&self) -> bool {
        self.exist
    }

    /// Whether the viewer has an active space to search
    /// (`buildSpacesWhereClause()` with `withSpaceIsArchived(false)`
    /// raises "You do not have access to any spaces." otherwise).
    pub(crate) fn any_active(&self) -> bool {
        !self.exist || self.visible.iter().any(|space| !space.is_archived)
    }

    /// Whether an object in `space` (`None`: no space, the default one)
    /// is in a space the viewer sees and which is not archived, as
    /// `PhabricatorSpacesSearchEngineExtension` constrains the searches
    /// which name no space (`withSpaceIsArchived(false)`).
    pub(crate) fn in_active_space(&self, space: Option<&Phid>) -> bool {
        if !self.exist {
            return space.is_none();
        }
        self.visible
            .iter()
            .find(|candidate| match space {
                Some(phid) => &candidate.phid == phid,
                None => candidate.is_default,
            })
            .is_some_and(|found| !found.is_archived)
    }

    /// `PHUISpacesNamespaceContextView`: the short handle of an object's
    /// space and a bar, before the name of a list item, unless the object
    /// is in no space or the default one, or the viewer sees no space.
    pub(crate) fn context(&self, space: Option<&Phid>) -> Option<String> {
        let space = space?;
        if !self.viewer_spaces_exist() {
            return None;
        }
        if self
            .visible
            .iter()
            .any(|candidate| candidate.is_default && &candidate.phid == space)
        {
            return None;
        }
        // A space the viewer can't see would be an unknown handle; its
        // objects are hidden from the lists anyway.
        let link = self.handle(space, false)?;
        Some(crate::phui::phutil_tag(
            "span",
            &crate::phui::Attrs::new().with("class", "spaces-name"),
            Some(&format!("{link} | ")),
        ))
    }

    /// `getViewerSpacesExist()`: the viewer sees more than one space (with
    /// one, PHP pretends spaces don't exist).
    pub(crate) fn viewer_spaces_exist(&self) -> bool {
        self.visible.len() > 1
    }

    /// `getObjectSpacePHID()`: the object's space, or the default one for
    /// an object in none.
    pub(crate) fn object_space<'a>(&'a self, space: Option<&'a Phid>) -> Option<&'a Phid> {
        space.or_else(|| self.default_space())
    }

    /// The default space, if the viewer sees it (`getDefaultSpace()`, as
    /// the objects the viewer sees are only in spaces they see).
    fn default_space(&self) -> Option<&Phid> {
        self.visible
            .iter()
            .find(|space| space.is_default)
            .map(|space| &space.phid)
    }

    /// `PhabricatorUser::getDefaultSpacePHID()`: the default space if the
    /// viewer sees it and it is active, else the active space with the
    /// lowest ID the viewer sees.
    pub(crate) fn viewer_default_space(&self) -> Option<&Phid> {
        let active = || self.visible.iter().filter(|space| !space.is_archived);
        active()
            .find(|space| space.is_default)
            .or_else(|| active().min_by_key(|space| space.id))
            .map(|space| &space.phid)
    }

    /// The handle of a space the viewer sees (`renderHandle()`), with its
    /// short name (`setUseShortName(true)`) or its full name (`S1 Name`).
    pub(crate) fn handle(&self, space: &Phid, full: bool) -> Option<String> {
        let found = self
            .visible
            .iter()
            .find(|candidate| &candidate.phid == space)?;
        let mut class = "phui-handle".to_owned();
        if found.is_archived {
            class.push_str(" handle-status-closed");
        }
        let name = if full {
            format!("S{} {}", found.id, found.name)
        } else {
            found.name.clone()
        };
        Some(crate::phui::phutil_tag(
            "a",
            &crate::phui::Attrs::new()
                .with("href", format!("/S{}", found.id))
                .with("class", class),
            Some(&crate::diff_html::escape(&name)),
        ))
    }
}

/// Leaves out of `existing` the projects and repositories in a space the
/// viewer can't see: PHP's object queries never load them
/// (`buildSpacesWhereClause()` on the `spacePHID` column), so their handles
/// are "Unknown Object", not "Restricted". Revisions have no space in this
/// fork (`DifferentialRevision` isn't a `PhabricatorSpacesInterface`, and
/// `differential_revision` has no `spacePHID` column, which the query
/// failed on once a space existed).
pub(crate) async fn drop_hidden_by_space<S: WebState>(
    state: &S,
    viewer: &phab_policy::Viewer,
    existing: &mut std::collections::HashSet<Phid>,
) -> Result<(), PageError> {
    if viewer.is_omnipotent || !crate::hovercard::spaces_exist(state).await? {
        return Ok(());
    }
    let spaces = ViewerSpaces::load_for(state, viewer).await?;
    let database = state.database();
    for (prefix, application, table) in [
        ("PHID-PROJ-", "project", "project"),
        ("PHID-REPO-", "repository", "repository"),
    ] {
        let phids: Vec<&str> = existing
            .iter()
            .map(Phid::as_str)
            .filter(|phid| phid.starts_with(prefix))
            .collect();
        if phids.is_empty() {
            continue;
        }
        let sql = format!(
            "SELECT phid, spacePHID FROM {} WHERE phid IN ({})",
            database.table(application, table),
            phab_db::placeholders(phids.len())
        );
        let found = phab_db::bind_all(phab_db::sqlx::query(&sql), &phids)
            .fetch_all(database.pool())
            .await
            .map_err(DbError::from)?;
        for row in found {
            let space = rows::opt_text(&row, "spacePHID")?.map(Phid::new);
            if !spaces.sees(space.as_ref()) {
                existing.remove(&Phid::new(rows::text(&row, "phid")?));
            }
        }
    }
    Ok(())
}

/// `GET /spaces/`.
pub(crate) async fn list<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    style: Style,
    headers: HeaderMap,
    uri: Uri,
) -> Result<Response, PageError> {
    // A logged-out visitor: the Phabricator style only.
    if style != Style::Phabricator {
        viewer.require_logged_in()?;
    }
    if style == Style::Phabricator {
        return super::search_lists::spaces(
            state.as_ref(),
            &viewer,
            &headers,
            uri.path(),
            None,
            uri.query(),
        )
        .await;
    }
    viewer.require_application(&*state, APPLICATION).await?;
    if has_named_queries(state.database(), &viewer.user.phid, ENGINE).await? {
        return Err(PageError::Fallback("saved space queries"));
    }
    render_list(state.as_ref(), &viewer, "active", &uri)
        .await
        .map(IntoResponse::into_response)
}

/// `GET /spaces/query/<key>/`.
pub(crate) async fn query<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    style: Style,
    headers: HeaderMap,
    Path(key): Path<String>,
    uri: Uri,
) -> Result<Response, PageError> {
    // A logged-out visitor: the Phabricator style only.
    if style != Style::Phabricator {
        viewer.require_logged_in()?;
    }
    if style == Style::Phabricator {
        return super::search_lists::spaces(
            state.as_ref(),
            &viewer,
            &headers,
            uri.path(),
            Some(&key),
            uri.query(),
        )
        .await;
    }
    viewer.require_application(&*state, APPLICATION).await?;
    let key = match key.as_str() {
        "active" => "active",
        "all" => "all",
        _ => return Err(PageError::Fallback("a saved space query")),
    };
    render_list(state.as_ref(), &viewer, key, &uri)
        .await
        .map(IntoResponse::into_response)
}

async fn render_list<S: WebState>(
    state: &S,
    viewer: &WebUser,
    key: &'static str,
    uri: &Uri,
) -> Result<Page<SystemPage>, PageError> {
    no_query(uri)?;
    let condition = if key == "active" {
        "WHERE isArchived = 0 ORDER BY id DESC"
    } else {
        "ORDER BY id DESC"
    };
    let spaces = load(state.database(), condition).await?;
    let visible = allowed(state, viewer, &spaces, Capability::VIEW).await?;
    let spaces: Vec<Space> = spaces
        .into_iter()
        .zip(visible)
        .filter_map(|(space, visible)| visible.then_some(space))
        .collect();
    if spaces.len() > 100 {
        return Err(PageError::Fallback("more than a page of spaces"));
    }
    let items = spaces
        .iter()
        .map(|space| Item {
            name: format!("S{} {}", space.id, space.name),
            uri: Some(format!("/S{}", space.id)),
            icon: space.is_default.then(|| "fa-certificate".to_owned()),
            tags: if space.is_default {
                vec!["Default Space".to_owned()]
            } else {
                Vec::new()
            },
            attributes_html: Vec::new(),
            disabled: space.is_archived,
        })
        .collect();
    Ok(PageBuilder::new("Spaces")
        .title(if key == "active" {
            "Active Spaces"
        } else {
            "All Spaces"
        })
        .icon("fa-th-large")
        .nav(vec![
            Link::new("Active Spaces", "/spaces/query/active/").inactive(key == "active"),
            Link::new("All Spaces", "/spaces/query/all/").inactive(key == "all"),
            Link::new("Create Space", "/spaces/create/").icon("fa-plus"),
        ])
        .section(Section::untitled(Body::List(List {
            items,
            empty: "No spaces found.".to_owned(),
        })))
        .build(state, viewer, uri))
}

/// `GET /S<id>` for a logged-out visitor of a public install: PHP's 404
/// of a space which doesn't exist (`executeOne()` finds no row), after the
/// application's check; the pages of existing spaces stay PHP's.
pub(crate) async fn view_for_visitor<S: WebState>(
    state: &S,
    viewer: &WebUser,
    id: i64,
) -> Result<Response, PageError> {
    viewer.require_application(state, APPLICATION).await?;
    if load(state.database(), &format!("WHERE id = {id}"))
        .await?
        .is_empty()
    {
        return Err(PageError::NotFound);
    }
    Err(PageError::Fallback("logged out"))
}

/// `GET /S<id>`, reached through the monogram route.
pub(crate) async fn view<S: WebState>(
    state: &Arc<S>,
    viewer: WebUser,
    id: i64,
    uri: Uri,
) -> Result<Page<SystemPage>, PageError> {
    viewer.require_application(&**state, APPLICATION).await?;
    no_query(&uri)?;
    let state = state.as_ref();
    let database = state.database();
    let space = load(database, &format!("WHERE id = {id}"))
        .await?
        .pop()
        .ok_or(PageError::NotFound)?;
    let spaces = [space];
    if !allowed(state, &viewer, &spaces, Capability::VIEW).await?[0] {
        return Err(PageError::NotFound);
    }
    let [space] = spaces;
    let sql = format!(
        "SELECT 1 FROM {} WHERE objectPHID = ? LIMIT 1",
        database.table("spaces", "spaces_namespacetransaction")
    );
    if phab_db::sqlx::query(&sql)
        .bind(space.phid.as_str())
        .fetch_optional(database.pool())
        .await
        .map_err(DbError::from)?
        .is_some()
    {
        return Err(PageError::Fallback("the history of a space"));
    }
    let spaces = [space];
    let can_edit = allowed(state, &viewer, &spaces, Capability::EDIT).await?[0];
    let [space] = spaces;
    let mut page = PageBuilder::new(&space.name)
        .title(format!("S{} {}", space.id, space.name))
        .icon("fa-th-large")
        .tag(if space.is_archived {
            "Archived"
        } else {
            "Active"
        })
        .section(Section::new(
            "Details",
            Body::Properties(vec![Property::text(
                "Default Space",
                if space.is_default { "Yes" } else { "No" },
            )]),
        ));
    if !space.description.is_empty() {
        page = page.section(Section::new(
            "Description",
            Body::Html(super::remarkup_html(state, &viewer, &space.description).await?),
        ));
    }
    page = page.side(
        Link::new("Edit Space", format!("/spaces/edit/{}/", space.id))
            .icon("fa-pencil")
            .inactive(!can_edit),
    );
    page = if space.is_archived {
        page.side(
            Link::new("Activate Space", format!("/spaces/activate/{}/", space.id))
                .icon("fa-check")
                .inactive(!can_edit),
        )
    } else {
        page.side(
            Link::new("Archive Space", format!("/spaces/archive/{}/", space.id))
                .icon("fa-ban")
                .inactive(!can_edit),
        )
    };
    Ok(page.build(state, &viewer, &uri))
}
