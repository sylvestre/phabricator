//! Installing a dashboard on a menu (`/dashboard/install/<id>/<workflow>/
//! [<mode>/]`, `PhabricatorDashboardInstallController` and the workflows
//! of `PhabricatorDashboardInstallWorkflow`): the posts which install it,
//! as `installDashboard()` does: a new `dashboard` menu item with the
//! dashboard's PHID, saved by `PhabricatorProfileMenuEditor` without
//! transactions, then a redirect to the item (`getItemURI('view/<id>/')`).
//!
//! - `home` and `favorites` (`PhabricatorDashboardApplicationInstallWorkflow`):
//!   `personal` installs a personal item of the viewer, `global` a global
//!   item, for the viewers who can edit the application
//!   (`canInstallToGlobalMenu()`).
//! - `project` and `portal` (`PhabricatorDashboardObjectInstallWorkflow`):
//!   the target (`target[]`, `target`, or the mode), by ID or PHID, which
//!   the viewer must see and edit, once confirmed (`confirm`).
//!
//! Left to PHP (`421`, before writing): the dialogs, which don't write
//! (the workflow menu, the mode menu, the confirmations, the "No
//! Permission" dialog of the global menus, the selection of an object and
//! its errors), dashboards the viewer can't see, workflow (Ajax) requests,
//! invalid CSRF tokens and read-only installs.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::Response;
use phab_app_dashboard::menu::{self, MenuItem};
use phab_app_dashboard::storage;
use phab_core::Phid;
use phab_db::editor::WEB_SOURCE;
use serde_json::{Map, json};

use super::edit::visible;
use crate::error::PageError;
use crate::login::request::LoginRequest;
use crate::profile_menu::{Engine, MenuRef};
use crate::state::WebState;
use crate::viewer::WebUser;
use crate::{project_edit, web_edit};

/// The request parts the routes read.
type Parts = (Method, Uri, HeaderMap, Bytes);

/// `GET|POST /dashboard/install/{id}/{workflow}/`.
pub(crate) async fn workflow<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path((id, workflow)): Path<(String, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let parts = (method, uri, headers, body);
    install(state.as_ref(), &viewer, (&id, &workflow, None), parts).await
}

/// `GET|POST /dashboard/install/{id}/{workflow}/{mode}/`.
pub(crate) async fn workflow_mode<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path((id, workflow, mode)): Path<(String, String, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let parts = (method, uri, headers, body);
    install(
        state.as_ref(),
        &viewer,
        (&id, &workflow, Some(&mode)),
        parts,
    )
    .await
}

/// The menu a post installs the dashboard on, and the item's user for a
/// personal item.
async fn target<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (workflow, mode): (&str, Option<&str>),
    request: &LoginRequest,
) -> Result<(Engine, Option<Phid>), PageError> {
    let application = match workflow {
        "home" => Some(MenuRef::Home),
        "favorites" => Some(MenuRef::Favorites),
        "project" | "portal" => None,
        _ => {
            return Err(PageError::Fallback(
                "the workflow menu of installing dashboards",
            ));
        }
    };
    if let Some(menu) = application {
        let engine = Engine::load(state, viewer, menu)
            .await
            .map_err(|_| PageError::Fallback("menus which don't load"))?;
        return match mode {
            Some("personal") => Ok((engine, Some(viewer.user.phid.clone()))),
            Some("global") if engine.can_edit => Ok((engine, None)),
            Some("global") => Err(PageError::Fallback(
                "the dialog of viewers who can't install on global menus",
            )),
            _ => Err(PageError::Fallback(
                "the mode menu of installing dashboards",
            )),
        };
    }
    // `target[]`, then `target`, then the mode.
    let identifier = request
        .array("target")
        .into_iter()
        .map(|(_, value)| value)
        .next()
        .filter(|value| !value.is_empty())
        .or_else(|| {
            request
                .str("target")
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
        })
        .or_else(|| mode.filter(|mode| !mode.is_empty()).map(str::to_owned))
        .ok_or(PageError::Fallback(
            "the selection of an object to install on",
        ))?;
    let id = target_id(state, workflow, &identifier)
        .await?
        .ok_or(PageError::Fallback("objects which don't exist"))?
        .to_string();
    let menu = if workflow == "project" {
        MenuRef::Project(&id)
    } else {
        MenuRef::Portal(&id)
    };
    let engine = Engine::load(state, viewer, menu)
        .await
        .map_err(|_| PageError::Fallback("objects the viewer can't see"))?;
    if !engine.can_edit {
        return Err(PageError::Fallback("objects the viewer can't edit"));
    }
    if !request.bool("confirm") {
        return Err(PageError::Fallback(
            "the confirmation of installing dashboards",
        ));
    }
    Ok((engine, None))
}

/// The ID of the project or portal `identifier` names: an ID
/// (`ctype_digit()`), or else a PHID.
async fn target_id<S: WebState>(
    state: &S,
    workflow: &str,
    identifier: &str,
) -> Result<Option<i64>, PageError> {
    let database = state.database();
    if !identifier.is_empty() && identifier.bytes().all(|byte| byte.is_ascii_digit()) {
        let Ok(id) = identifier.parse::<i64>() else {
            return Err(PageError::Fallback("IDs out of range"));
        };
        let found = if workflow == "project" {
            phab_app_project::storage::load_by_id(database, id)
                .await?
                .is_some()
        } else {
            !storage::load_portals_by_ids(database, &[id])
                .await?
                .is_empty()
        };
        if found {
            return Ok(Some(id));
        }
    }
    let phids = [Phid::new(identifier)];
    Ok(if workflow == "project" {
        phab_app_project::storage::load_by_phid(database, &phids)
            .await?
            .first()
            .map(|project| project.id)
    } else {
        storage::load_portals(database, &phids)
            .await?
            .first()
            .map(|portal| portal.id)
    })
}

/// A post of a workflow.
async fn install<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (id, workflow, mode): (&str, &str, Option<&str>),
    (method, uri, headers, body): Parts,
) -> Result<Response, PageError> {
    let id = super::parse_id(id)?;
    let dashboards = storage::load_dashboards_by_ids(state.database(), &[id]).await?;
    let Some((dashboard, _)) = visible(state, viewer, dashboards).await? else {
        return Err(PageError::Fallback("dashboards the viewer can't see"));
    };
    let request = LoginRequest::new(method, uri, headers, &body);
    if !request.is_post() {
        return Err(PageError::Fallback("the dialogs of installing dashboards"));
    }
    web_edit::check_form_post(state, viewer, &request)?;
    let (engine, custom) = target(state, viewer, (workflow, mode), &request).await?;
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    // `initializeNewItem()`, then `setMenuItemProperty('dashboardPHID')`.
    let mut properties = Map::new();
    properties.insert("dashboardPHID".to_owned(), json!(dashboard.phid.as_str()));
    let item = MenuItem {
        id: None,
        phid: None,
        profile_phid: engine.profile.clone(),
        menu_item_key: menu::DASHBOARD.to_owned(),
        builtin_key: None,
        order: None,
        visibility: menu::VISIBLE.to_owned(),
        properties,
        custom_phid: custom,
        is_head: false,
        is_tail: false,
    };
    let item_id = menu::install(
        state.database(),
        &item,
        (viewer.user.phid.as_str(), WEB_SOURCE),
        state.now(),
    )
    .await
    .map_err(project_edit::method_error)?;
    Ok(request.redirect(
        state.config(),
        &engine.item_uri(&format!("view/{item_id}/")),
    ))
}
