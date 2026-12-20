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
//! The dialogs, which don't write, are PHP's markup too: the workflow
//! menu ("Add Dashboard to Menu", for no workflow or one PHP doesn't know),
//! the mode menu of `home` and `favorites` (no mode or one it doesn't
//! know), their confirmations (gets), the "No Permission" dialog of the
//! global menus, and the selection of a project or portal (with PHP's
//! errors: none picked, one which doesn't exist or which the viewer can't
//! see, one they can't edit) and its confirmation. Dashboards which don't
//! exist get PHP's 404, those the viewer can't see its policy exception.
//! Pages in the Phabricator style, JSON to workflow requests.
//!
//! Left to PHP (`421`, before writing): the modern style's dialogs,
//! Quicksand requests, invalid CSRF tokens and read-only installs.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::{IntoResponse, Response};
use phab_app_dashboard::menu::{self, MenuItem};
use phab_app_dashboard::storage::{self, Dashboard};
use phab_core::Phid;
use phab_db::editor::WEB_SOURCE;
use serde_json::{Map, json};

use super::dialogs;
use super::edit::visible;
use crate::diff_html::escape;
use crate::error::PageError;
use crate::login::request::LoginRequest;
use crate::phui::form::{Control, Token};
use crate::phui::views::{Attribute, Dialog, Icon, LazyHtml, ObjectItem, ObjectList};
use crate::phui::{Attrs, phutil_tag};
use crate::profile_menu::{Engine, MenuRef, Owner};
use crate::project_edit;
use crate::state::WebState;
use crate::viewer::WebUser;

/// The request parts the routes read.
type Parts = (Method, Uri, HeaderMap, Bytes);

/// `GET|POST /dashboard/install/{id}/`: the workflow menu.
pub(crate) async fn menu<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path(id): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let parts = (method, uri, headers, body);
    install(state.as_ref(), &viewer, (&id, None, None), parts).await
}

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
    install(state.as_ref(), &viewer, (&id, Some(&workflow), None), parts).await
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
        (&id, Some(&workflow), Some(&mode)),
        parts,
    )
    .await
}

/// The application menus' workflows (`PhabricatorDashboardHomeInstallWorkflow`,
/// `PhabricatorDashboardFavoritesInstallWorkflow`): key, the menu, and the
/// texts of their dialogs and items.
struct ApplicationWorkflow {
    menu: MenuRef<'static>,
    mode_title: &'static str,
    personal_header: &'static str,
    personal_text: &'static str,
    global_header: &'static str,
    global_text: &'static str,
    no_permission: &'static str,
    global_title: &'static str,
    global_question: &'static str,
    personal_title: &'static str,
    personal_question: &'static str,
    submit: &'static str,
}

const HOME_WORKFLOW: ApplicationWorkflow = ApplicationWorkflow {
    menu: MenuRef::Home,
    mode_title: "Add Dashboard to Home Menu",
    personal_header: "Add to Personal Home Menu",
    personal_text: "Add this dashboard to your list of personal home menu items, visible to \
                    only you.",
    global_header: "Add to Global Home Menu",
    global_text: "Add this dashboard to the global home menu, visible to all users.",
    no_permission: "You do not have permission to install items on the global home menu.",
    global_title: "Add Dashboard to Global Home Page",
    global_question: "Add dashboard %s as a global menu item on the home page?",
    personal_title: "Add Dashboard to Personal Home Page",
    personal_question: "Add dashboard %s as a personal menu item on your home page?",
    submit: "Add to Home",
};

const FAVORITES_WORKFLOW: ApplicationWorkflow = ApplicationWorkflow {
    menu: MenuRef::Favorites,
    mode_title: "Add Dashboard to Favorites Menu",
    personal_header: "Add to Personal Favorites",
    personal_text: "Add this dashboard to your list of personal favorite menu items, visible \
                    to only you.",
    global_header: "Add to Global Favorites",
    global_text: "Add this dashboard to the global favorites menu, visible to all users.",
    no_permission: "You do not have permission to install items on the global favorites menu.",
    global_title: "Add Dashboard to Global Favorites",
    global_question: "Add dashboard %s as a global menu item in the favorites menu?",
    personal_title: "Add Dashboard to Personal Favorites",
    personal_question: "Add dashboard %s as a personal menu item in the favorites menu?",
    submit: "Add to Favorites",
};

/// The workflows of the workflow menu, by `getOrder()`: key, header, icon
/// and text (`newWorkflowMenuItem()`).
const WORKFLOWS: [(&str, &str, &str, &str); 4] = [
    (
        "home",
        "Add to Home Page Menu",
        "fa-home",
        "Add this dashboard to the menu on the home page.",
    ),
    (
        "portal",
        "Add to Portal Menu",
        "fa-compass",
        "Add this dashboard to the menu on a portal.",
    ),
    (
        "project",
        "Add to Project Menu",
        "fa-briefcase",
        "Add this dashboard to the menu for a project.",
    ),
    (
        "favorites",
        "Add to Favorites Menu",
        "fa-bookmark",
        "Add this dashboard to the favorites menu in the main menu bar.",
    ),
];

/// What a request of a workflow answers: a dialog, or the menu to install
/// the dashboard on (and the item's user, for a personal item).
enum Outcome {
    Dialog(Dialog),
    Install(Engine, Option<Phid>),
}

/// `getDashboardDisplayName()`: the dashboard's name in bold.
fn display_name(dashboard: &Dashboard) -> String {
    format!("<strong>{}</strong>", escape(&dashboard.name))
}

/// The workflow's `newDialog()`: no submit URI, canceling to the
/// dashboard.
fn workflow_dialog(dashboard: &Dashboard, title: &str) -> Dialog {
    Dialog {
        title: title.to_owned(),
        cancel_uri: dashboard.uri(),
        cancel_text: "Cancel".to_owned(),
        width_form: true,
        ..Dialog::default()
    }
}

/// A big flush list of menu items (`newMenuFromItemMap()`, the
/// controller's workflow menu): header, icon, text, link and whether it
/// is disabled.
fn item_list(items: Vec<(String, &str, &str, String, bool)>) -> LazyHtml {
    let items: Vec<ObjectItem> = items
        .into_iter()
        .map(|(href, header, icon, text, disabled)| ObjectItem {
            header: header.to_owned(),
            image_icon: Some(Icon::new(icon)),
            attributes: vec![Attribute::Html(escape(&text))],
            clickable: true,
            disabled,
            href: Some(href),
            ..ObjectItem::default()
        })
        .collect();
    let list = ObjectList {
        items,
        flush: true,
        big: true,
        ..ObjectList::default()
    };
    LazyHtml(Arc::new(move |resources| list.render(resources)))
}

/// The controller's `newWorkflowDialog()`: the workflows, posted to the
/// request's path.
fn workflow_menu(dashboard: &Dashboard, request: &LoginRequest) -> Dialog {
    let items = WORKFLOWS
        .iter()
        .map(|(key, header, icon, text)| {
            (
                format!("/dashboard/install/{}/{key}/", dashboard.id),
                *header,
                *icon,
                (*text).to_owned(),
                false,
            )
        })
        .collect();
    Dialog {
        submit_uri: Some(request.uri.path().to_owned()),
        children: Some(item_list(items)),
        ..workflow_dialog(dashboard, "Add Dashboard to Menu")
    }
}

/// `PhabricatorDashboardApplicationInstallWorkflow::handleRequest()`.
async fn application_workflow<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (dashboard, workflow, mode): (&Dashboard, &ApplicationWorkflow, Option<&str>),
    request: &LoginRequest,
) -> Result<Outcome, PageError> {
    let engine = Engine::load(state, viewer, workflow.menu)
        .await
        .map_err(|_| PageError::Fallback("menus which don't load"))?;
    let can_global = engine.can_edit;
    let key = if matches!(workflow.menu, MenuRef::Home) {
        "home"
    } else {
        "favorites"
    };
    let confirm = |title: &str, question: &str| {
        let mut dialog = workflow_dialog(dashboard, title);
        dialog.paragraphs = vec![escape(question).replace("%s", &display_name(dashboard))];
        dialog.submit = Some(workflow.submit.to_owned());
        dialog
    };
    Ok(match mode {
        Some("global") if !can_global => {
            let mut dialog = workflow_dialog(dashboard, "No Permission");
            dialog.paragraphs = vec![escape(workflow.no_permission)];
            Outcome::Dialog(dialog)
        }
        Some("global") => {
            if dialogs::is_form_post(state, viewer, request).await? {
                Outcome::Install(engine, None)
            } else {
                Outcome::Dialog(confirm(workflow.global_title, workflow.global_question))
            }
        }
        Some("personal") => {
            if dialogs::is_form_post(state, viewer, request).await? {
                Outcome::Install(engine, Some(viewer.user.phid.clone()))
            } else {
                Outcome::Dialog(confirm(workflow.personal_title, workflow.personal_question))
            }
        }
        _ => {
            let href = |mode: &str| format!("/dashboard/install/{}/{key}/{mode}/", dashboard.id);
            let items = vec![
                (
                    href("personal"),
                    workflow.personal_header,
                    "fa-user",
                    workflow.personal_text.to_owned(),
                    false,
                ),
                (
                    href("global"),
                    workflow.global_header,
                    "fa-globe",
                    workflow.global_text.to_owned(),
                    !can_global,
                ),
            ];
            Outcome::Dialog(Dialog {
                children: Some(item_list(items)),
                ..workflow_dialog(dashboard, workflow.mode_title)
            })
        }
    })
}

/// A project or portal to install on: its menu, PHID and name.
struct Target {
    engine: Engine,
    phid: Phid,
    name: String,
}

/// The project or portal `identifier` names, which the viewer sees
/// (`newQuery()`, by ID when it is digits, else by PHID).
async fn find_target<S: WebState>(
    state: &S,
    viewer: &WebUser,
    workflow: &str,
    identifier: &str,
) -> Result<Option<Target>, PageError> {
    let Some(id) = target_id(state, workflow, identifier).await? else {
        return Ok(None);
    };
    let id = id.to_string();
    let menu = if workflow == "project" {
        MenuRef::Project(&id)
    } else {
        MenuRef::Portal(&id)
    };
    let engine = match Engine::load(state, viewer, menu).await {
        Ok(engine) => engine,
        // The query doesn't find what the viewer can't see.
        Err(PageError::PolicyDenied | PageError::Rejected(_) | PageError::NotFound) => {
            return Ok(None);
        }
        Err(PageError::Fallback(reason)) => return Err(PageError::Fallback(reason)),
        Err(_) => return Err(PageError::Fallback("objects the viewer can't see")),
    };
    let (phid, name) = match &engine.owner {
        Owner::Project(project) => (project.phid.clone(), project.name.clone()),
        Owner::Portal(portal) => (portal.phid.clone(), portal.name.clone()),
        Owner::Home | Owner::Favorites => return Ok(None),
    };
    Ok(Some(Target { engine, phid, name }))
}

/// The tokenizer's token of the selected object (`setValue()`).
async fn target_tokens<S: WebState>(
    state: &S,
    viewer: &WebUser,
    target: Option<&Target>,
) -> Result<Vec<Token>, PageError> {
    let Some(target) = target else {
        return Ok(Vec::new());
    };
    Ok(match &target.engine.owner {
        Owner::Project(_) => {
            crate::revision_edit_page::tokens(
                state,
                viewer,
                std::slice::from_ref(&target.phid.as_str().to_owned()),
            )
            .await?
        }
        // The portal's handle: its name and `fa-compass`.
        _ => vec![Token {
            key: target.phid.as_str().to_owned(),
            value: target.name.clone(),
            icon: Some("fa-compass".to_owned()),
            color: Some("blue".to_owned()),
            kind: "object",
        }],
    })
}

/// `PhabricatorDashboardObjectInstallWorkflow::handleRequest()`.
#[allow(clippy::too_many_lines)]
async fn object_workflow<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (dashboard, workflow, mode): (&Dashboard, &str, Option<&str>),
    request: &LoginRequest,
) -> Result<Outcome, PageError> {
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
        .or_else(|| mode.filter(|mode| !mode.is_empty()).map(str::to_owned));
    let target = match &identifier {
        Some(identifier) => find_target(state, viewer, workflow, identifier).await?,
        None => None,
    };
    let can_edit = target.as_ref().is_some_and(|target| target.engine.can_edit);
    let is_project = workflow == "project";
    if dialogs::is_form_post(state, viewer, request).await? && can_edit {
        let Some(target) = target else {
            return Err(PageError::Fallback("objects which don't exist"));
        };
        if request.bool("confirm") {
            return Ok(Outcome::Install(target.engine, None));
        }
        let (title, question, submit) = if is_project {
            (
                "Add Dashboard to Project Menu",
                "Add the dashboard %s to the menu for project %o?",
                "Add to Project",
            )
        } else {
            (
                "Add Dashboard to Portal Menu",
                "Add the dashboard %s to portal %o?",
                "Add to Portal",
            )
        };
        let mut dialog = workflow_dialog(dashboard, title);
        dialog.paragraphs = vec![
            escape(question)
                .replace("%s", &display_name(dashboard))
                .replace("%o", &format!("<strong>{}</strong>", escape(&target.name))),
        ];
        dialog.submit = Some(submit.to_owned());
        dialog.hidden = vec![
            dialogs::hidden("confirm", Some("1")),
            dialogs::hidden("target", Some(target.phid.as_str())),
        ];
        return Ok(Outcome::Dialog(dialog));
    }
    let mut errors = Vec::new();
    if identifier.is_some() {
        if target.is_none() {
            errors.push("Choose a valid object.".to_owned());
        } else if !can_edit {
            errors.push(
                "You do not have permission to edit the selected object. You can only install \
                 dashboards on objects you can edit."
                    .to_owned(),
            );
        }
    } else if request.bool("pick") {
        errors.push("Choose an object to install this dashboard on.".to_owned());
    }
    let tokens = target_tokens(state, viewer, target.as_ref()).await?;
    let (instructions, label, datasource, placeholder) = if is_project {
        (
            "Select which project menu you want to add the dashboard %s to.",
            "Add to Project",
            "PhabricatorProjectDatasource",
            "Type a project name...",
        )
    } else {
        (
            "Select which portal you want to add the dashboard %s to.",
            "Add to Portal",
            "PhabricatorDashboardPortalDatasource",
            "Type a portal name...",
        )
    };
    let controls = vec![
        // The form's data inputs (`addHiddenInput()`), before its controls.
        Control::Html(phutil_tag(
            "input",
            &Attrs::new()
                .with("type", "hidden")
                .with("name", "pick")
                .with("value", "1"),
            None,
        )),
        Control::Html(format!(
            "<div class=\"aphront-form-instructions\">{}</div>",
            escape(instructions).replace("%s", &display_name(dashboard))
        )),
        Control::EditTokenizer {
            label: label.to_owned(),
            name: "target".to_owned(),
            datasource: datasource.to_owned(),
            placeholder: placeholder.to_owned(),
            tokens,
            limit: Some(1),
            initial: Vec::new(),
        },
    ];
    // PHP titles the portals' selection as the projects'.
    let mut dialog = workflow_dialog(dashboard, "Add Dashboard to Project Menu");
    dialog.errors = errors;
    let user_name = viewer.user.user_name.clone();
    dialog.children = Some(LazyHtml(Arc::new(move |resources| {
        crate::phui::form::layout_view(resources, &user_name, &controls)
    })));
    dialog.submit = Some("Continue".to_owned());
    Ok(Outcome::Dialog(dialog))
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

/// A request of a workflow (or of none: the workflow menu).
pub(super) async fn install<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (id, workflow, mode): (&str, Option<&str>, Option<&str>),
    (method, uri, headers, body): Parts,
) -> Result<Response, PageError> {
    let id = super::parse_id(id)?;
    let dashboards = storage::load_dashboards_by_ids(state.database(), &[id]).await?;
    let Some((dashboard, _)) = visible(state, viewer, dashboards.clone()).await? else {
        return Err(super::edit::view_rejection(state, &dashboards).await);
    };
    let request = LoginRequest::new(method, uri, headers, &body);
    if crate::workflow::is_quicksand(&request) {
        return Err(PageError::Fallback("a workflow request"));
    }
    let outcome = match workflow {
        Some("home") => {
            application_workflow(state, viewer, (&dashboard, &HOME_WORKFLOW, mode), &request)
                .await?
        }
        Some("favorites") => {
            application_workflow(
                state,
                viewer,
                (&dashboard, &FAVORITES_WORKFLOW, mode),
                &request,
            )
            .await?
        }
        Some(key @ ("project" | "portal")) => {
            object_workflow(state, viewer, (&dashboard, key, mode), &request).await?
        }
        _ => Outcome::Dialog(workflow_menu(&dashboard, &request)),
    };
    let (engine, custom) = match outcome {
        Outcome::Dialog(dialog) => {
            return dialogs::answer(state, viewer, &request, &dialog, || {
                PageError::Fallback("the dialogs of installing dashboards").into_response()
            })
            .await;
        }
        Outcome::Install(engine, custom) => (engine, custom),
    };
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
    let done = engine.item_uri(&format!("view/{item_id}/"));
    if crate::workflow::is_workflow(&request) {
        return dialogs::redirect(state, viewer, &request, &done).await;
    }
    Ok(request.redirect(state.config(), &done))
}
