//! The routes `PhabricatorProfileMenuEngine` gives the applications with
//! profile menus: portals (`/portal/view/<id>/`), projects
//! (`/project/<id>/item/`), the home menu (`/home/menu/`) and the
//! favorites menu (`/favorites/menu/`). Each application plugs its menu
//! in as an [`Owner`]: its profile object, its builtin items and whether
//! users personalize it; the engine loads the items
//! (`phab_app_dashboard::menu`), resolves them as their
//! `PhabricatorProfileMenuItem` classes do ([`resolve()`]) and serves:
//!
//! - `view/<item>/` ([`view`]): the menu with the content of an item;
//! - `configure/` and `configure/{global|custom}/` ([`configure`]): the
//!   edit modes and the list of items of one;
//! - `hide/<item>/`, `default/<item>/` and `reorder/{global|custom}/`
//!   ([`writes`]): the dialogs and posts which change items, written as
//!   `PhabricatorProfileMenuEditor` writes them;
//! - `new/{global|custom}/<type>/`, `builtin/<item>/` and `edit/<id>/`
//!   ([`forms`]): the item forms of the simple item types.
//!
//! Workflow (Ajax) requests of the configure page get PHP's JSON
//! (`crate::workflow`), on every menu.
//!
//! Left to PHP: the forms of the other item types, items of
//! types not ported (user profile items, forms other than the builtin
//! `default` ones, saved builtin forms without a name) and the item
//! forms' dialogs.

mod configure;
mod form_page;
mod forms;
mod motivator;
pub(crate) mod phabricator;
mod view;
mod writes;

use std::collections::{HashMap, HashSet};

use phab_app_dashboard::menu::{self, Builtin, MenuItem, Mode};
use phab_app_dashboard::storage::{self as dashboards, Dashboard, Portal};
use phab_app_project::{Project, policy as project_policy, storage as projects};
use phab_core::Phid;
use phab_policy::{Capability, POLICY_ADMIN, application};
use serde_json::Value;

pub(crate) use configure::{
    favorites as configure_favorites, favorites_mode as configure_favorites_mode,
    home as configure_home, home_mode as configure_home_mode, portal as configure_portal,
    portal_mode as configure_portal_mode, project as configure_project,
    project_mode as configure_project_mode,
};
pub(crate) use forms::{
    builtin_favorites, builtin_home, builtin_portal, builtin_project, dashboard_tokens,
    edit_favorites, edit_home, edit_portal, edit_project, new_favorites, new_home, new_portal,
    new_project,
};
pub(crate) use view::{
    customized_home, favorites_home, favorites_item, home_item, portal as portal_page, portal_item,
    project_item,
};
pub(crate) use writes::{
    default_favorites, default_home, default_portal, default_project, hide_favorites, hide_home,
    hide_portal, hide_project, reorder_favorites, reorder_home, reorder_portal, reorder_project,
};

use crate::error::PageError;
use crate::state::WebState;
use crate::system::catalog;
use crate::viewer::WebUser;
use crate::{favorites, harbormaster, project_edit};

/// `PhabricatorHomeApplication`.
const HOME: &str = application::HOME;
/// `PhabricatorFavoritesApplication`.
const FAVORITES: &str = "PhabricatorFavoritesApplication";

/// The object whose menu it is.
pub(crate) enum Owner {
    /// A portal (`PhabricatorDashboardPortalProfileMenuEngine`).
    Portal(Portal),
    /// A project (`PhabricatorProjectProfileMenuEngine`).
    Project(Project),
    /// The home menu (`PhabricatorHomeProfileMenuEngine`).
    Home,
    /// The favorites menu (`PhabricatorFavoritesProfileMenuEngine`).
    Favorites,
}

/// Which menu a route names.
#[derive(Clone, Copy)]
pub(crate) enum MenuRef<'a> {
    Portal(&'a str),
    Project(&'a str),
    Home,
    Favorites,
}

/// A profile menu engine, set up for the viewer.
pub(crate) struct Engine {
    pub(crate) owner: Owner,
    /// The profile object's PHID.
    pub(crate) profile: Phid,
    /// `getItemURI('')`.
    base: String,
    /// `getCustomPHID()`: the viewer, on personalizable menus.
    custom: Option<Phid>,
    /// `$viewer->isLoggedIn()`: logged-out visitors of public installs
    /// have no personal edit mode.
    logged_in: bool,
    /// `CAN_EDIT` on the profile object.
    pub(crate) can_edit: bool,
    builtins: Vec<Builtin>,
    /// The item types `shouldEnableForObject()` turns off.
    disabled: &'static [&'static str],
    /// A project's ancestors, the root first (none for other menus).
    pub(crate) ancestors: Vec<Project>,
}

/// A page ID from the route: digits, or the page doesn't exist.
fn parse_id(id: &str) -> Result<i64, PageError> {
    (!id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit()))
        .then(|| id.parse().ok())
        .flatten()
        .ok_or(PageError::NotFound)
}

impl Engine {
    /// The engine of `menu`, with the checks of its controller: the
    /// application, and the profile object the viewer must see.
    #[allow(clippy::too_many_lines)]
    pub(crate) async fn load<S: WebState>(
        state: &S,
        viewer: &WebUser,
        menu: MenuRef<'_>,
    ) -> Result<Self, PageError> {
        let database = state.database();
        let as_viewer = viewer.user.viewer();
        Ok(match menu {
            MenuRef::Portal(id) => {
                viewer
                    .require_application(state, phab_app_dashboard::APPLICATION.class)
                    .await?;
                let id = parse_id(id)?;
                let portal = dashboards::load_portals_by_ids(database, &[id])
                    .await?
                    .pop()
                    .ok_or(PageError::NotFound)?;
                let portal = dashboards::visible(
                    database,
                    state.config(),
                    &as_viewer,
                    vec![portal],
                    state.now(),
                )
                .await
                .map_err(harbormaster::internal)?
                .pop()
                .ok_or(PageError::PolicyDenied)?;
                let can_edit = dashboards::can_edit(
                    database,
                    state.config(),
                    &as_viewer,
                    &portal,
                    state.now(),
                )
                .await
                .map_err(harbormaster::internal)?;
                Self {
                    profile: portal.phid.clone(),
                    base: portal.uri(),
                    custom: None,
                    logged_in: !viewer.is_anonymous(),
                    can_edit,
                    builtins: menu::portal_builtins(),
                    disabled: &[],
                    ancestors: Vec::new(),
                    owner: Owner::Portal(portal),
                }
            }
            MenuRef::Project(id) => {
                viewer
                    .require_application(state, application::PROJECT)
                    .await?;
                let id = parse_id(id)?;
                let project = projects::load_by_id(database, id)
                    .await?
                    .ok_or(PageError::NotFound)?;
                let (mut visible, graph) = project_policy::visible_projects(
                    database,
                    state.config(),
                    &as_viewer,
                    vec![project.clone()],
                    state.now(),
                )
                .await
                .map_err(harbormaster::internal)?;
                let Some(project) = visible.pop() else {
                    return Err(crate::projects::view_rejection(state, &as_viewer, &project).await);
                };
                // The ancestors, the root first, for the crumbs
                // (`buildApplicationCrumbs()`).
                let mut ancestors: Vec<Project> = graph
                    .ancestors(&project)
                    .ok_or(PageError::Fallback("projects whose ancestors don't exist"))?
                    .into_iter()
                    .cloned()
                    .collect();
                ancestors.reverse();
                let can_edit = project_edit::has(state, viewer, &project, Capability::EDIT).await?;
                let milestone = project.is_milestone();
                let mut builtins = vec![
                    Builtin::new("project.picture", "project.picture").head(),
                    Builtin::new("project.profile", "project.details"),
                    Builtin::new("project.members", "project.members"),
                ];
                if !milestone {
                    builtins.push(Builtin::new("project.subprojects", "project.subprojects"));
                }
                builtins.push(Builtin::new("project.manage", "project.manage").tail());
                Self {
                    profile: project.phid.clone(),
                    base: format!("/project/{}/item/", project.id),
                    custom: None,
                    logged_in: !viewer.is_anonymous(),
                    can_edit,
                    builtins,
                    disabled: if milestone {
                        &["project.subprojects"]
                    } else {
                        &[]
                    },
                    ancestors,
                    owner: Owner::Project(project),
                }
            }
            MenuRef::Home => {
                viewer.require_application(state, HOME).await?;
                let can_edit = favorites::has_application_capability(
                    state,
                    &as_viewer,
                    HOME,
                    ("edit", POLICY_ADMIN),
                )
                .await?;
                let mut builtins = vec![
                    Builtin::new("home.dashboard", "home.dashboard"),
                    Builtin::new("home.apps.label", menu::LABEL)
                        .property("name", Value::String("Favorites".to_owned())),
                ];
                for application in crate::system::home::pinned_applications(state, viewer).await? {
                    builtins.push(
                        Builtin::new(application.phid(), "application")
                            .property("name", Value::String(String::new()))
                            .property("application", Value::String(application.phid())),
                    );
                }
                builtins.push(Builtin::new("home.launcher", "home.launcher.menu"));
                builtins.push(Builtin::divider("tail"));
                builtins.push(Builtin::manage());
                Self {
                    owner: Owner::Home,
                    profile: Phid::new(format!("PHID-APPS-{HOME}")),
                    base: "/home/menu/".to_owned(),
                    custom: Some(viewer.user.phid.clone()),
                    logged_in: !viewer.is_anonymous(),
                    can_edit,
                    builtins,
                    disabled: &[],
                    ancestors: Vec::new(),
                }
            }
            MenuRef::Favorites => {
                viewer.require_application(state, FAVORITES).await?;
                let can_edit = favorites::has_application_capability(
                    state,
                    &as_viewer,
                    FAVORITES,
                    ("edit", POLICY_ADMIN),
                )
                .await?;
                Self {
                    owner: Owner::Favorites,
                    profile: Phid::new(format!("PHID-APPS-{FAVORITES}")),
                    base: "/favorites/menu/".to_owned(),
                    custom: Some(viewer.user.phid.clone()),
                    logged_in: !viewer.is_anonymous(),
                    can_edit,
                    builtins: favorites::builtins(),
                    disabled: &[],
                    ancestors: Vec::new(),
                }
            }
        })
    }

    /// `isMenuEnginePersonalizable()`.
    pub(crate) fn is_personalizable(&self) -> bool {
        matches!(self.owner, Owner::Home | Owner::Favorites)
    }

    /// `isMenuEnginePinnable()`.
    pub(crate) fn is_pinnable(&self) -> bool {
        !self.is_personalizable()
    }

    /// `getItemURI()`.
    pub(crate) fn item_uri(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }

    /// `getViewerEditModes()`: personal items for logged-in viewers, global
    /// items for editors of the object.
    pub(crate) fn modes(&self) -> Vec<Mode> {
        let mut modes = Vec::new();
        if self.logged_in && self.is_personalizable() {
            modes.push(Mode::Custom);
        }
        if self.can_edit {
            modes.push(Mode::Global);
        }
        modes
    }

    /// `getConfigureURI()`.
    pub(crate) fn configure_uri(&self, mode: Option<Mode>) -> String {
        match mode {
            Some(Mode::Custom) => self.item_uri("configure/custom/"),
            Some(Mode::Global) => self.item_uri("configure/global/"),
            _ => self.item_uri("configure/"),
        }
    }

    /// `loadItems($mode)`.
    pub(crate) async fn load_items<S: WebState>(
        &self,
        state: &S,
        mode: Mode,
    ) -> Result<Vec<MenuItem>, PageError> {
        Ok(menu::load_items(
            state.database(),
            &self.profile,
            self.builtins.clone(),
            (mode, self.custom.as_ref()),
            self.disabled,
        )
        .await?)
    }

    /// `CAN_EDIT` on an item: personal items need the custom object (the
    /// user, who edits only themselves), global ones the profile object.
    pub(crate) fn can_edit_item(&self, viewer: &WebUser, item: &MenuItem) -> bool {
        match &item.custom_phid {
            Some(custom) => *custom == viewer.user.phid,
            None => self.can_edit,
        }
    }

    /// The edit mode of the item an item route selected (`buildResponse()`):
    /// the item's own, except for "Edit Menu", whose mode would be the
    /// route's, which item routes don't have.
    pub(crate) fn item_mode(item: &MenuItem) -> Option<Mode> {
        if item.builtin_key.as_deref() == Some(menu::ITEM_MANAGE) {
            return None;
        }
        Some(if item.custom_phid.is_some() {
            Mode::Custom
        } else {
            Mode::Global
        })
    }

    /// The profile object's name, for the page header.
    pub(crate) fn name(&self) -> String {
        match &self.owner {
            Owner::Portal(portal) => portal.name.clone(),
            Owner::Project(project) => project.name.clone(),
            Owner::Home => "Home".to_owned(),
            Owner::Favorites => "Favorites".to_owned(),
        }
    }
}

/// An entry of the menu (`PhabricatorProfileMenuItemView`).
pub(crate) enum MenuView {
    Divider,
    Label(String),
    /// A profile image (`newProfileImage()`).
    Picture {
        disabled: bool,
    },
    Link {
        name: String,
        uri: String,
        icon: String,
        tooltip: Option<String>,
        /// `setIsExternalLink()`: links of link items.
        external: bool,
        disabled: bool,
        selected: bool,
        /// `newAction()`: the pencil's link, of dashboard items.
        action: Option<String>,
    },
}

impl MenuView {
    fn link(name: impl Into<String>, uri: impl Into<String>, icon: impl Into<String>) -> Self {
        Self::Link {
            name: name.into(),
            uri: uri.into(),
            icon: icon.into(),
            tooltip: None,
            external: false,
            disabled: false,
            selected: false,
            action: None,
        }
    }

    /// The URI, for `getHighlightedItemKey()`.
    pub(crate) fn uri(&self) -> Option<&str> {
        match self {
            Self::Link { uri, .. } => Some(uri),
            _ => None,
        }
    }

    /// `getDisabled()`.
    fn is_disabled(&self) -> bool {
        match self {
            Self::Link { disabled, .. } | Self::Picture { disabled } => *disabled,
            _ => false,
        }
    }

    pub(crate) fn select(&mut self) {
        if let Self::Link { selected, .. } = self {
            *selected = true;
        }
    }
}

/// What an item shows as its page (`newPageContent()`).
pub(crate) enum ItemContent {
    /// Nothing: the page says so.
    Nothing,
    /// A dashboard item's dashboard, if the viewer can see it.
    Dashboard(Option<Box<Dashboard>>),
    /// The builtin home page (`PHUIHomeView`).
    Home,
    /// The "Manage Portal" page, which stays with PHP.
    ManagePortal,
}

/// An item as its `PhabricatorProfileMenuItem` class sees it, once
/// `willGetMenuItemViewList()` loaded what it needs.
pub(crate) struct Resolved {
    /// `getDisplayName()`.
    pub(crate) name: String,
    /// `getMenuItemTypeName()`.
    pub(crate) type_name: &'static str,
    /// `getMenuItemTypeIcon()`.
    pub(crate) type_icon: Option<&'static str>,
    /// `canMakeDefault()`.
    pub(crate) can_make_default: bool,
    /// `getMenuItemViewList()`: none or one view.
    pub(crate) view: Option<MenuView>,
    /// `newPageContent()`.
    pub(crate) content: ItemContent,
}

/// `PhabricatorProfileMenuItemIconSet`.
pub(crate) fn link_icon(key: &str) -> &'static str {
    match key {
        "maniphest" => "fa-anchor",
        "feed" => "fa-newspaper-o",
        "phriction" => "fa-book",
        "conpherence" => "fa-comments",
        "differential" => "fa-cog",
        "diffusion" => "fa-code",
        "calendar" => "fa-calendar",
        "create" => "fa-plus",
        _ => "fa-link",
    }
}

/// Whether a link item's URI is one PHP accepts as a link
/// (`isValidURIForLink()`), so it can go in an `href`.
fn is_link_uri(uri: &str) -> bool {
    let lower = uri.to_ascii_lowercase();
    lower.starts_with("http://")
        || lower.starts_with("https://")
        || (uri.starts_with('/') && !uri.starts_with("//"))
}

/// A dashboard's icon as a class: only Font Awesome names.
fn dashboard_icon(icon: &str) -> &str {
    if icon.starts_with("fa-")
        && icon
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    {
        icon
    } else {
        "fa-dashboard"
    }
}

/// The `name` property, if it isn't empty (`phutil_nonempty_string()`).
fn custom_name(item: &MenuItem) -> Option<&str> {
    item.property("name").filter(|name| !name.is_empty())
}

/// What the items of `items` need, loaded once (`willGetMenuItemViewList()`
/// of each type).
struct Loaded {
    dashboards: HashMap<Phid, Dashboard>,
    existing_dashboards: HashSet<Phid>,
    projects: HashMap<Phid, Project>,
    /// The applications the viewer sees (`PhabricatorApplicationQuery`),
    /// and those installed for them.
    applications: HashMap<String, bool>,
    /// The builtin forms of `editengine` items, as the viewer finds them,
    /// by form key.
    forms: HashMap<String, favorites::MenuForm>,
    /// The motivators' fact of the day.
    fact: &'static str,
    /// A logged-out visitor, whose menus have no "Edit Menu"
    /// (`PhabricatorManageProfileMenuItem` builds no view for them).
    logged_out: bool,
}

impl Loaded {
    async fn load<S: WebState>(
        state: &S,
        viewer: &WebUser,
        items: &[&MenuItem],
    ) -> Result<Self, PageError> {
        let database = state.database();
        let as_viewer = viewer.user.viewer();
        let of_type = |key: &str, property: &str| -> Vec<Phid> {
            items
                .iter()
                .filter(|item| item.menu_item_key == key)
                .filter_map(|item| item.property(property))
                .map(Phid::new)
                .collect()
        };

        let wanted = of_type(menu::DASHBOARD, "dashboardPHID");
        let found = dashboards::load_dashboards(database, &wanted).await?;
        let existing_dashboards = found.iter().map(|found| found.phid.clone()).collect();
        let dashboards =
            dashboards::visible(database, state.config(), &as_viewer, found, state.now())
                .await
                .map_err(harbormaster::internal)?
                .into_iter()
                .map(|found| (found.phid.clone(), found))
                .collect();

        let wanted = of_type("project", "project");
        let found = projects::load_by_phid(database, &wanted).await?;
        let projects = project_policy::visible_projects(
            database,
            state.config(),
            &as_viewer,
            found,
            state.now(),
        )
        .await
        .map_err(harbormaster::internal)?
        .0
        .into_iter()
        .map(|found| (found.phid.clone(), found))
        .collect();

        let classes: Vec<&str> = of_type("application", "application")
            .iter()
            .filter_map(|phid| phid.as_str().strip_prefix("PHID-APPS-"))
            .filter_map(|class| catalog::application(class).map(|app| app.class.as_str()))
            .collect();
        let visible = viewer.can_view_applications(state, &classes).await?;
        let installed = viewer.can_see_applications(state, &classes).await?;
        let applications = classes
            .iter()
            .zip(visible.iter().zip(installed))
            .filter(|(_, (visible, _))| **visible)
            .map(|(class, (_, installed))| ((*class).to_owned(), installed))
            .collect();

        let mut forms = HashMap::new();
        if items
            .iter()
            .any(|item| item.menu_item_key == favorites::EDIT_FORM)
        {
            let engines: Vec<&str> = items
                .iter()
                .filter(|item| item.menu_item_key == favorites::EDIT_FORM)
                .filter_map(|item| item.property("formKey"))
                .filter_map(favorites::builtin_form)
                .map(|form| form.engine)
                .collect();
            for (engine, form) in favorites::menu_forms(state, viewer, &engines).await? {
                forms.insert(format!("{engine}/default"), form);
            }
        }
        Ok(Self {
            dashboards,
            existing_dashboards,
            projects,
            applications,
            forms,
            fact: motivator::fact_of_the_day(state.config(), state.now()),
            logged_out: viewer.is_anonymous(),
        })
    }
}

/// Resolves `items` of `engine`'s menu for `viewer`; items of types not
/// ported send the page to PHP.
pub(crate) async fn resolve<S: WebState>(
    state: &S,
    viewer: &WebUser,
    engine: &Engine,
    items: &[&MenuItem],
) -> Result<Vec<Resolved>, PageError> {
    let loaded = Loaded::load(state, viewer, items).await?;
    let icons = phab_app_project::typeahead::Icons::load(state.config());
    let mut resolved = Vec::with_capacity(items.len());
    for item in items {
        resolved.push(resolve_item(engine, item, &loaded, &icons)?);
    }
    Ok(resolved)
}

/// One item of [`resolve()`].
#[allow(clippy::too_many_lines)]
fn resolve_item(
    engine: &Engine,
    item: &MenuItem,
    loaded: &Loaded,
    icons: &phab_app_project::typeahead::Icons,
) -> Result<Resolved, PageError> {
    let view_uri = engine.item_uri(&format!("view/{}/", item.identifier()));
    let simple = |type_name, type_icon, name: String, view| Resolved {
        name,
        type_name,
        type_icon,
        can_make_default: false,
        view,
        content: ItemContent::Nothing,
    };
    let project = match &engine.owner {
        Owner::Project(project) => Some(project),
        _ => None,
    };
    let named = |default: &str| custom_name(item).unwrap_or(default).to_owned();
    Ok(match item.menu_item_key.as_str() {
        menu::DIVIDER => simple(
            "Divider",
            Some("fa-minus"),
            "\u{2014}".to_owned(),
            Some(MenuView::Divider),
        ),
        menu::LABEL => {
            let name = item.property("name").unwrap_or_default().to_owned();
            simple(
                "Label",
                Some("fa-tag"),
                name.clone(),
                Some(MenuView::Label(name)),
            )
        }
        menu::LINK => {
            let name = item.property("name").unwrap_or_default().to_owned();
            let uri = item.property("uri").unwrap_or_default();
            if !is_link_uri(uri) {
                return Err(PageError::Fallback("an unusual menu link"));
            }
            let view = MenuView::Link {
                name: name.clone(),
                uri: uri.to_owned(),
                icon: link_icon(item.property("icon").unwrap_or("link")).to_owned(),
                tooltip: item
                    .property("tooltip")
                    .filter(|tooltip| !tooltip.is_empty())
                    .map(str::to_owned),
                external: true,
                disabled: false,
                selected: false,
                action: None,
            };
            simple("Link", Some("fa-link"), name, Some(view))
        }
        menu::MANAGE_MENU => simple(
            "Manage Menu",
            Some("fa-pencil"),
            named("Edit Menu"),
            (!loaded.logged_out).then(|| {
                MenuView::link(
                    named("Edit Menu"),
                    engine.item_uri("configure/"),
                    "fa-pencil",
                )
            }),
        ),
        menu::MANAGE_PORTAL => Resolved {
            content: ItemContent::ManagePortal,
            ..simple(
                "Manage Portal",
                Some("fa-pencil"),
                named("Manage Portal"),
                // `newMenuItemViewList()`: none for a logged-out visitor.
                (!loaded.logged_out)
                    .then(|| MenuView::link(named("Manage Portal"), view_uri, "fa-pencil")),
            )
        },
        menu::DASHBOARD => {
            let phid = item.property("dashboardPHID").map(Phid::new);
            let dashboard = phid.as_ref().and_then(|phid| loaded.dashboards.get(phid));
            let restricted = phid
                .as_ref()
                .is_some_and(|phid| loaded.existing_dashboards.contains(phid));
            let name = match dashboard {
                None if restricted => "Restricted Dashboard".to_owned(),
                None => "Invalid Dashboard".to_owned(),
                Some(dashboard) if dashboard.is_archived() => "Archived Dashboard".to_owned(),
                Some(dashboard) => named(&dashboard.name),
            };
            let (icon, disabled, action) = match dashboard {
                Some(dashboard) if !dashboard.is_archived() => (
                    dashboard_icon(&dashboard.icon).to_owned(),
                    false,
                    Some(format!("/dashboard/view/{}/", dashboard.id)),
                ),
                _ => ("fa-ban".to_owned(), true, None),
            };
            Resolved {
                name: name.clone(),
                type_name: "Dashboard",
                type_icon: Some("fa-dashboard"),
                can_make_default: true,
                view: Some(MenuView::Link {
                    name,
                    uri: view_uri,
                    icon,
                    tooltip: None,
                    external: false,
                    disabled,
                    selected: false,
                    action,
                }),
                content: ItemContent::Dashboard(dashboard.cloned().map(Box::new)),
            }
        }
        "application" => {
            let class = item
                .property("application")
                .and_then(|phid| phid.strip_prefix("PHID-APPS-"))
                .unwrap_or_default();
            let found = loaded
                .applications
                .get(class)
                .and_then(|installed| catalog::application(class).map(|app| (app, *installed)));
            let Some((application, installed)) = found else {
                return Ok(simple(
                    "Application",
                    Some("fa-globe"),
                    "(Restricted/Invalid Application)".to_owned(),
                    None,
                ));
            };
            let name = named(&application.name);
            let view = (installed && application.base_uri.is_some()).then(|| MenuView::Link {
                name: name.clone(),
                uri: application.base_uri.clone().unwrap_or_default(),
                icon: application
                    .icon
                    .clone()
                    .unwrap_or_else(|| "fa-globe".to_owned()),
                tooltip: if custom_name(item).is_none() {
                    application.short_description.clone()
                } else {
                    None
                },
                external: false,
                disabled: false,
                selected: false,
                action: None,
            });
            simple("Application", Some("fa-globe"), name, view)
        }
        "motivator" => {
            // Every source shows the cat facts.
            let view = MenuView::Link {
                name: "Cat Facts".to_owned(),
                uri: "#".to_owned(),
                icon: "fa-paw".to_owned(),
                tooltip: Some(loaded.fact.to_owned()),
                external: false,
                disabled: false,
                selected: false,
                action: None,
            };
            simple(
                "Motivator",
                Some("fa-coffee"),
                motivator::display_name(item.property("source")),
                Some(view),
            )
        }
        "home.dashboard" => Resolved {
            name: named("Home"),
            type_name: "Built-in Homepage",
            type_icon: Some("fa-home"),
            can_make_default: true,
            view: Some(MenuView::link(named("Home"), view_uri, "fa-home")),
            content: ItemContent::Home,
        },
        "home.launcher.menu" => simple(
            "More Applications",
            Some("fa-ellipsis-h"),
            named("More Applications"),
            Some(MenuView::link(
                named("More Applications"),
                "/applications/",
                "fa-ellipsis-h",
            )),
        ),
        favorites::EDIT_FORM => {
            let form_key = item.property("formKey").unwrap_or_default();
            let Some(form) = favorites::builtin_form(form_key) else {
                return Err(PageError::Fallback("menu items of other forms"));
            };
            // A form the viewer can't see isn't attached (`getForm()`).
            let (name, view) = match loaded.forms.get(form_key) {
                Some(favorites::MenuForm::Shown { name, uri }) => {
                    let name = named(name);
                    let view = uri
                        .as_deref()
                        .map(|uri| MenuView::link(name.clone(), uri, form.icon));
                    (name, view)
                }
                _ => ("(Restricted/Invalid Form)".to_owned(), None),
            };
            simple("Form", Some("fa-plus"), name, view)
        }
        "project" => {
            let found = item
                .property("project")
                .and_then(|phid| loaded.projects.get(&Phid::new(phid)));
            match found {
                None => simple(
                    "Project",
                    Some("fa-briefcase"),
                    "(Restricted/Invalid Project)".to_owned(),
                    None,
                ),
                Some(found) => {
                    let name = named(&found.name);
                    let view = MenuView::link(name.clone(), found.uri(), "fa-briefcase");
                    simple("Project", Some("fa-briefcase"), name, Some(view))
                }
            }
        }
        key @ ("project.picture"
        | "project.details"
        | "project.members"
        | "project.subprojects"
        | "project.manage") => {
            let Some(project) = project else {
                return Err(PageError::Fallback("project items of other menus"));
            };
            let id = project.id;
            match key {
                "project.picture" => simple(
                    "Project Picture",
                    Some("fa-image"),
                    "Project Picture".to_owned(),
                    Some(MenuView::Picture {
                        disabled: project.is_archived(),
                    }),
                ),
                "project.details" => {
                    let icon = icons
                        .display_icon(project)
                        .and_then(|icon| icon.as_str().map(str::to_owned))
                        .unwrap_or_default();
                    Resolved {
                        can_make_default: true,
                        ..simple(
                            "Project Details",
                            Some("fa-file-text-o"),
                            named("Project Details"),
                            Some(MenuView::link(
                                project.name.clone(),
                                format!("/project/profile/{id}/"),
                                icon,
                            )),
                        )
                    }
                }
                "project.members" => simple(
                    "Project Members",
                    Some("fa-users"),
                    named("Members"),
                    Some(MenuView::link(
                        named("Members"),
                        format!("/project/members/{id}/"),
                        "fa-group",
                    )),
                ),
                "project.subprojects" => simple(
                    "Project Subprojects",
                    Some("fa-sitemap"),
                    named("Subprojects"),
                    Some(MenuView::link(
                        named("Subprojects"),
                        format!("/project/subprojects/{id}/"),
                        "fa-sitemap",
                    )),
                ),
                _ => Resolved {
                    can_make_default: true,
                    ..simple(
                        "Manage Project",
                        Some("fa-cog"),
                        named("Manage"),
                        Some(MenuView::link(
                            named("Manage"),
                            format!("/project/manage/{id}/"),
                            "fa-gears",
                        )),
                    )
                },
            }
        }
        _ => return Err(PageError::Fallback("a menu item not ported")),
    })
}

/// The index of the item an edit route names (`selectEditItem()`): the
/// first matching item which shows in the menu, or else any matching
/// item.
pub(crate) fn select_edit_item(
    items: &[MenuItem],
    resolved: &[Resolved],
    identifier: &str,
) -> Option<usize> {
    let shown = items.iter().zip(resolved).position(|(item, resolved)| {
        !item.is_disabled() && resolved.view.is_some() && item.matches_identifier(identifier)
    });
    shown.or_else(|| {
        items
            .iter()
            .position(|item| item.matches_identifier(identifier))
    })
}

/// `getDefaultViews()`: of the items which may be the default and show
/// an enabled view, the pinned ones if the menu pins, or else all.
pub(crate) fn default_candidates(
    engine: &Engine,
    items: &[&MenuItem],
    resolved: &[Resolved],
) -> Vec<usize> {
    let candidates: Vec<usize> = (0..items.len())
        .filter(|&index| {
            resolved[index].can_make_default
                && resolved[index]
                    .view
                    .as_ref()
                    .is_some_and(|view| !view.is_disabled())
        })
        .collect();
    if engine.is_pinnable() {
        let pinned: Vec<usize> = candidates
            .iter()
            .copied()
            .filter(|&index| items[index].is_default())
            .collect();
        if !pinned.is_empty() {
            return pinned;
        }
    }
    candidates
}
