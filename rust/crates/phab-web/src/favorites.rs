//! `/favorites/` (`PhabricatorFavoritesMenuItemController`), read-only:
//! the viewer's favorites menu (`PhabricatorFavoritesProfileMenuEngine`),
//! its builtin "Create Project" and "Create Repository" forms and the
//! items stored for everyone or the viewer. Configuring the menu
//! (`/favorites/menu/...`) stays with PHP, and so do items of types not
//! ported and installs with configured project or repository forms.

use std::sync::Arc;

use askama::Template;
use axum::extract::State;
use axum::http::Uri;
use phab_app_dashboard::menu::{self, Builtin, MenuItem};
use phab_app_dashboard::storage as dashboard;
use phab_core::{Phid, hash};
use phab_policy::{Capability, ObjectKind, POLICY_ADMIN, PolicySubject, Viewer, loader};
use serde_json::Value;

use crate::error::PageError;
use crate::harbormaster;
use crate::response::Page;
use crate::shell::Shell;
use crate::state::WebState;
use crate::viewer::WebUser;

/// `PhabricatorFavoritesApplication`.
const APPLICATION: &str = "PhabricatorFavoritesApplication";
/// `PhabricatorEditEngineProfileMenuItem::MENUITEMKEY`.
pub(crate) const EDIT_FORM: &str = "editengine";
/// `PhabricatorProjectProfileMenuItem::MENUITEMKEY`.
const PROJECT: &str = "project";

/// A builtin quick-create form: its engine, application, create
/// capability and its default, form name and URI (its icon is
/// [`BUILTIN_FORMS`]').
pub(crate) struct QuickCreate {
    pub(crate) engine: &'static str,
    pub(crate) application: &'static str,
    pub(crate) capability: (&'static str, &'static str),
    pub(crate) name: &'static str,
    pub(crate) uri: &'static str,
}

/// The engines whose default form is a quick-create item
/// (`isDefaultQuickCreateEngine()`), by `getQuickCreateOrderVector()`.
pub(crate) const QUICK_CREATE: &[QuickCreate] = &[
    QuickCreate {
        engine: "projects.project",
        application: "PhabricatorProjectApplication",
        capability: ("project.create", phab_policy::POLICY_USER),
        name: "Create Project",
        uri: "/project/edit/form/default/",
    },
    QuickCreate {
        engine: "diffusion.repository",
        application: "PhabricatorDiffusionApplication",
        capability: ("diffusion.create", POLICY_ADMIN),
        name: "Create Repository",
        uri: "/diffusion/edit/form/default/",
    },
];

/// The builtin form of an edit engine (see [`BUILTIN_FORMS`]).
pub(crate) struct BuiltinForm {
    pub(crate) engine: &'static str,
    pub(crate) application: &'static str,
    pub(crate) name: &'static str,
    pub(crate) icon: &'static str,
    pub(crate) uri: Option<&'static str>,
}

/// The builtin `default` form of every edit engine
/// (`newBuiltinEngineConfigurations()`), as an `editengine` menu item shows
/// it: its engine, application, name (`getObjectCreateShortText()`), icon
/// (the application's) and create URI (none when `getCreateURI()` fails),
/// by engine key.
pub(crate) const BUILTIN_FORMS: &[BuiltinForm] = &[
    // AlmanacBindingEditEngine
    BuiltinForm {
        engine: "almanac.binding",
        application: "PhabricatorAlmanacApplication",
        name: "Create Binding",
        icon: "fa-server",
        uri: Some("/almanac/binding/edit/form/default/"),
    },
    // AlmanacBindingPropertyEditEngine
    BuiltinForm {
        engine: "almanac.binding.property",
        application: "PhabricatorAlmanacApplication",
        name: "Create Property",
        icon: "fa-server",
        uri: Some("/almanac/edit/form/default/"),
    },
    // AlmanacDeviceEditEngine
    BuiltinForm {
        engine: "almanac.device",
        application: "PhabricatorAlmanacApplication",
        name: "Create Device",
        icon: "fa-server",
        uri: Some("/almanac/device/edit/form/default/"),
    },
    // AlmanacDevicePropertyEditEngine
    BuiltinForm {
        engine: "almanac.device.property",
        application: "PhabricatorAlmanacApplication",
        name: "Create Property",
        icon: "fa-server",
        uri: Some("/almanac/edit/form/default/"),
    },
    // AlmanacInterfaceEditEngine
    BuiltinForm {
        engine: "almanac.interface",
        application: "PhabricatorAlmanacApplication",
        name: "Create Interface",
        icon: "fa-server",
        uri: Some("/almanac/interface/edit/form/default/"),
    },
    // AlmanacNamespaceEditEngine
    BuiltinForm {
        engine: "almanac.namespace",
        application: "PhabricatorAlmanacApplication",
        name: "Create Namespace",
        icon: "fa-server",
        uri: Some("/almanac/namespace/edit/form/default/"),
    },
    // AlmanacNetworkEditEngine
    BuiltinForm {
        engine: "almanac.network",
        application: "PhabricatorAlmanacApplication",
        name: "Create Network",
        icon: "fa-server",
        uri: Some("/almanac/network/edit/form/default/"),
    },
    // AlmanacServiceEditEngine
    BuiltinForm {
        engine: "almanac.service",
        application: "PhabricatorAlmanacApplication",
        name: "Create Service",
        icon: "fa-server",
        uri: Some("/almanac/service/edit/form/default/"),
    },
    // AlmanacServicePropertyEditEngine
    BuiltinForm {
        engine: "almanac.service.property",
        application: "PhabricatorAlmanacApplication",
        name: "Create Property",
        icon: "fa-server",
        uri: Some("/almanac/edit/form/default/"),
    },
    // PhabricatorApplicationEditEngine
    BuiltinForm {
        engine: "application.application",
        application: "PhabricatorApplicationsApplication",
        name: "Create Application",
        icon: "fa-globe",
        uri: Some("/applications/edit/form/default/"),
    },
    // PhabricatorAuthFactorProviderEditEngine
    BuiltinForm {
        engine: "auth.factor.provider",
        application: "PhabricatorAuthApplication",
        name: "Create MFA Provider",
        icon: "fa-key",
        uri: Some("/auth/mfa/edit/form/default/"),
    },
    // PhabricatorAuthMessageEditEngine
    BuiltinForm {
        engine: "auth.message",
        application: "PhabricatorAuthApplication",
        name: "Create Auth Message",
        icon: "fa-key",
        uri: Some("/auth/message/edit/form/default/"),
    },
    // PhabricatorCalendarEventEditEngine
    BuiltinForm {
        engine: "calendar.event",
        application: "PhabricatorCalendarApplication",
        name: "Create Event",
        icon: "fa-calendar",
        uri: Some("/calendar/event/edit/form/default/"),
    },
    // PhabricatorCalendarExportEditEngine
    BuiltinForm {
        engine: "calendar.export",
        application: "PhabricatorCalendarApplication",
        name: "Create Export",
        icon: "fa-calendar",
        uri: Some("/calendar/export/edit/form/default/"),
    },
    // PhabricatorCalendarImportEditEngine
    BuiltinForm {
        engine: "calendar.import",
        application: "PhabricatorCalendarApplication",
        name: "Create Import",
        icon: "fa-calendar",
        uri: Some("/calendar/import/edit/form/default/"),
    },
    // PhabricatorDashboardPanelEditEngine
    BuiltinForm {
        engine: "dashboard.panel",
        application: "PhabricatorDashboardApplication",
        name: "Edit Panel",
        icon: "fa-dashboard",
        uri: Some("/dashboard/edit/form/default/"),
    },
    // PhabricatorDashboardEditEngine
    BuiltinForm {
        engine: "dashboard",
        application: "PhabricatorDashboardApplication",
        name: "Create Dashboard",
        icon: "fa-dashboard",
        uri: Some("/dashboard/edit/form/default/"),
    },
    // DifferentialRevisionEditEngine
    BuiltinForm {
        engine: "differential.revision",
        application: "PhabricatorDifferentialApplication",
        name: "Create Revision",
        icon: "fa-cog",
        uri: Some("/differential/diff/create/"),
    },
    // DiffusionCommitEditEngine
    BuiltinForm {
        engine: "diffusion.commit",
        application: "PhabricatorDiffusionApplication",
        name: "Create Commit",
        icon: "fa-code",
        uri: Some("/diffusion/commit/edit/form/default/"),
    },
    // DiffusionRepositoryEditEngine
    BuiltinForm {
        engine: "diffusion.repository",
        application: "PhabricatorDiffusionApplication",
        name: "Create Repository",
        icon: "fa-code",
        uri: Some("/diffusion/edit/form/default/"),
    },
    // DiffusionURIEditEngine
    BuiltinForm {
        engine: "diffusion.uri",
        application: "PhabricatorDiffusionApplication",
        name: "Create Repository URI",
        icon: "fa-code",
        uri: Some("/diffusion/edit/form/default/"),
    },
    // PhabricatorFileEditEngine
    BuiltinForm {
        engine: "files.file",
        application: "PhabricatorFilesApplication",
        name: "Create File",
        icon: "fa-file",
        uri: Some("/file/edit/form/default/"),
    },
    // HarbormasterBuildableEditEngine
    BuiltinForm {
        engine: "harbormaster.buildable",
        application: "PhabricatorHarbormasterApplication",
        name: "Create Buildable",
        icon: "fa-ship",
        uri: Some("/harbormaster/buildable/edit/form/default/"),
    },
    // HarbormasterBuildEditEngine
    BuiltinForm {
        engine: "harbormaster.build",
        application: "PhabricatorHarbormasterApplication",
        name: "Create Build",
        icon: "fa-ship",
        uri: Some("/harbormaster/build/edit/form/default/"),
    },
    // HarbormasterBuildPlanEditEngine
    BuiltinForm {
        engine: "harbormaster.buildplan",
        application: "PhabricatorHarbormasterApplication",
        name: "Create Build Plan",
        icon: "fa-ship",
        uri: Some("/harbormaster/plan/edit/form/default/"),
    },
    // HarbormasterBuildStepEditEngine
    BuiltinForm {
        engine: "harbormaster.buildstep",
        application: "PhabricatorHarbormasterApplication",
        name: "Create Build Step",
        icon: "fa-ship",
        uri: Some("/harbormaster/step/edit/form/default/"),
    },
    // HeraldWebhookEditEngine
    BuiltinForm {
        engine: "herald.webhook",
        application: "PhabricatorHeraldApplication",
        name: "Create Webhook",
        icon: "fa-bullhorn",
        uri: Some("/herald/webhook/edit/form/default/"),
    },
    // PhabricatorUserEditEngine
    BuiltinForm {
        engine: "people.user",
        application: "PhabricatorPeopleApplication",
        name: "Create User",
        icon: "fa-users",
        uri: Some("/people/edit/form/default/"),
    },
    // PhabricatorDashboardPortalEditEngine
    BuiltinForm {
        engine: "portal",
        application: "PhabricatorDashboardApplication",
        name: "Create Portal",
        icon: "fa-dashboard",
        uri: Some("/portal/edit/form/default/"),
    },
    // PhabricatorProjectEditEngine
    BuiltinForm {
        engine: "projects.project",
        application: "PhabricatorProjectApplication",
        name: "Create Project",
        icon: "fa-briefcase",
        uri: Some("/project/edit/form/default/"),
    },
    // PhabricatorRepositoryIdentityEditEngine
    BuiltinForm {
        engine: "repository.identity",
        application: "PhabricatorDiffusionApplication",
        name: "Create Identity",
        icon: "fa-code",
        uri: Some("/diffusion/identity/edit/form/default/"),
    },
    // PhabricatorProfileMenuEditEngine
    BuiltinForm {
        engine: "search.profilemenu",
        application: "PhabricatorSearchApplication",
        name: "Edit Menu Item",
        icon: "fa-search",
        uri: Some("/search/edit/form/default/"),
    },
    // PhabricatorSettingsEditEngine
    BuiltinForm {
        engine: "settings.settings",
        application: "PhabricatorSettingsApplication",
        name: "Create Settings",
        icon: "fa-wrench",
        uri: None,
    },
    // PhabricatorEditEngineConfigurationEditEngine
    BuiltinForm {
        engine: "transactions.editengine.config",
        application: "PhabricatorTransactionsApplication",
        name: "Create Form",
        icon: "fa-puzzle-piece",
        uri: Some("/transactions/editengine/transactions.editengine.config/edit/form/default/"),
    },
];

/// The builtin form an `editengine` item's `formKey` names
/// (`<engineKey>/default`): other forms (stored ones, by ID) are PHP's.
pub(crate) fn builtin_form(form_key: &str) -> Option<&'static BuiltinForm> {
    let engine = form_key.strip_suffix("/default")?;
    BUILTIN_FORMS.iter().find(|form| form.engine == engine)
}

/// Whether a builtin form of `engines` is configured (stored with its
/// builtin key) in a way the menus would show `viewer`: renamed, disabled
/// or with a view policy which doesn't show it to them as the builtin's
/// (`getMostOpenPolicy()`: "public" when `policy.allow-public` is on,
/// "users" otherwise) does. A logged-in viewer sees a form visible to
/// "users" as one visible to "public": on a public install, the copy of
/// a builtin form saved before `policy.allow-public` was turned on (with
/// "users", as the dump's `differential.revision` form) is the builtin
/// form for them, not for visitors.
pub(crate) async fn has_configured_defaults<S: WebState>(
    state: &S,
    viewer: &WebUser,
    engines: &[&str],
) -> Result<bool, PageError> {
    if engines.is_empty() {
        return Ok(false);
    }
    let database = state.database();
    let sql = format!(
        "SELECT engineKey, name, isDisabled, viewPolicy FROM {} WHERE engineKey IN ({}) \
         AND builtinKey = 'default'",
        database.table("search", "search_editengineconfiguration"),
        phab_db::placeholders(engines.len())
    );
    let most_open = if state
        .config()
        .value("policy.allow-public")
        .is_some_and(phab_core::php::is_truthy)
    {
        "public"
    } else {
        "users"
    };
    let rows = phab_db::bind_all(phab_db::sqlx::query(&sql), engines.iter().copied())
        .fetch_all(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    for row in &rows {
        let engine = phab_db::rows::text(row, "engineKey")?;
        let name = phab_db::rows::text(row, "name")?;
        let disabled = phab_db::rows::int(row, "isDisabled")?;
        let view_policy = phab_db::rows::text(row, "viewPolicy")?;
        // A saved copy of the builtin form which changed nothing the menu
        // shows: its name, whether it is enabled and who may see it.
        let same = BUILTIN_FORMS
            .iter()
            .find(|form| form.engine == engine)
            .is_some_and(|form| form.name == name)
            && disabled == 0
            && (view_policy == most_open
                || (view_policy == phab_policy::POLICY_USER && !viewer.is_anonymous()));
        if !same {
            return Ok(true);
        }
    }
    Ok(false)
}

/// An entry of the menu.
pub(crate) enum Entry {
    Link {
        name: String,
        icon: String,
        uri: String,
    },
    Label(String),
    Divider,
}

#[derive(Template)]
#[template(path = "favorites.html")]
pub(crate) struct FavoritesPage {
    shell: Shell,
    entries: Vec<Entry>,
}

/// Whether `viewer` has the application capability `capability` of
/// `class`, whose default is `default`.
pub(crate) async fn has_application_capability<S: WebState>(
    state: &S,
    viewer: &Viewer,
    class: &str,
    (capability, default): (&'static str, &'static str),
) -> Result<bool, PageError> {
    let capability = Capability(capability);
    let applications = phab_policy::ApplicationPolicies::from_config(state.config());
    let policy = applications.custom_policy(class, capability, default);
    let mut subject = PolicySubject::new(
        Some(Phid::new(format!("PHID-APPS-{class}"))),
        ObjectKind::Other,
    )
    .with_policy(capability, policy);
    subject.capabilities.push(capability);
    let facts = loader::load_facts(
        state.database(),
        state.config(),
        viewer,
        &[&subject],
        &loader::NoExtendedObjects,
        state.now(),
    )
    .await
    .map_err(harbormaster::internal)?;
    phab_policy::has_capability(viewer, &subject, capability, &facts)
        .map_err(harbormaster::internal)
}

/// Whether any form of these engines is stored, builtin or not: a search
/// page's create menu may then list other forms.
pub(crate) async fn has_stored_forms<S: WebState>(state: &S) -> Result<bool, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT id FROM {} WHERE engineKey IN (?, ?) LIMIT 1",
        database.table("search", "search_editengineconfiguration")
    );
    Ok(phab_db::sqlx::query(&sql)
        .bind(QUICK_CREATE[0].engine)
        .bind(QUICK_CREATE[1].engine)
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?
        .is_some())
}

/// Whether the builtin forms of these engines are configured: they may
/// then be renamed, disabled or replaced. Other forms of the engines
/// (`builtinKey` null) leave the builtin forms the menus list as they
/// are (`PhabricatorEditEngineConfigurationQuery` adds the builtin forms
/// no stored form overrides).
pub(crate) async fn has_configured_forms<S: WebState>(state: &S) -> Result<bool, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT id FROM {} WHERE engineKey IN (?, ?) AND builtinKey = 'default' LIMIT 1",
        database.table("search", "search_editengineconfiguration")
    );
    Ok(phab_db::sqlx::query(&sql)
        .bind(QUICK_CREATE[0].engine)
        .bind(QUICK_CREATE[1].engine)
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?
        .is_some())
}

/// The name a stored item gives itself, or `default`.
fn named(item: &MenuItem, default: &str) -> String {
    item.property("name")
        .filter(|name| !name.is_empty())
        .unwrap_or(default)
        .to_owned()
}

/// The entries of the menu, as the viewer sees them.
async fn entries<S: WebState>(
    state: &S,
    viewer: &WebUser,
    items: &[MenuItem],
) -> Result<Vec<Entry>, PageError> {
    let database = state.database();
    let as_viewer = viewer.user.viewer();
    let mut entries = Vec::new();
    for item in items.iter().filter(|item| !item.is_disabled()) {
        let entry = match item.menu_item_key.as_str() {
            menu::DIVIDER => Some(Entry::Divider),
            menu::LABEL => Some(Entry::Label(named(item, ""))),
            menu::LINK => {
                let uri = item.property("uri").unwrap_or_default();
                // `PhabricatorLinkProfileMenuItem::isValidLinkURI()`.
                let valid = ["http://", "https://", "/"]
                    .iter()
                    .any(|prefix| uri.starts_with(prefix))
                    && !uri.starts_with("//");
                valid.then(|| Entry::Link {
                    name: named(item, ""),
                    icon: "fa-link".to_owned(),
                    uri: uri.to_owned(),
                })
            }
            menu::MANAGE_MENU => Some(Entry::Link {
                name: named(item, "Edit Favorites"),
                icon: "fa-pencil".to_owned(),
                uri: "/favorites/menu/configure/".to_owned(),
            }),
            menu::DASHBOARD => {
                let phid = Phid::new(item.property("dashboardPHID").unwrap_or_default());
                let found =
                    dashboard::load_dashboards(database, std::slice::from_ref(&phid)).await?;
                let exists = !found.is_empty();
                let visible =
                    dashboard::visible(database, state.config(), &as_viewer, found, state.now())
                        .await
                        .map_err(harbormaster::internal)?;
                // `newMenuItemViewList()`: the item's own page, whatever
                // the dashboard's state.
                let (name, icon) = match visible.first() {
                    Some(found) if found.is_archived() => {
                        ("Archived Dashboard".to_owned(), "fa-ban".to_owned())
                    }
                    Some(found) => (named(item, &found.name), found.icon.clone()),
                    None if exists => ("Restricted Dashboard".to_owned(), "fa-ban".to_owned()),
                    None => ("Invalid Dashboard".to_owned(), "fa-ban".to_owned()),
                };
                Some(Entry::Link {
                    name,
                    icon,
                    uri: format!("/favorites/menu/view/{}/", item.identifier()),
                })
            }
            PROJECT => {
                let phid = Phid::new(item.property("project").unwrap_or_default());
                let found =
                    phab_app_project::storage::load_by_phid(database, std::slice::from_ref(&phid))
                        .await?;
                let (visible, graph) = phab_app_project::policy::visible_projects(
                    database,
                    state.config(),
                    &as_viewer,
                    found,
                    state.now(),
                )
                .await
                .map_err(harbormaster::internal)?;
                visible.first().map(|found| Entry::Link {
                    name: named(item, &found.display_name(graph.parent(found))),
                    icon: "fa-briefcase".to_owned(),
                    uri: found.uri(),
                })
            }
            EDIT_FORM => {
                let form_key = item.property("formKey").unwrap_or_default();
                let Some(form) = builtin_form(form_key) else {
                    return Err(PageError::Fallback("favorites with other forms"));
                };
                if has_configured_defaults(state, viewer, &[form.engine]).await? {
                    return Err(PageError::Fallback("configured quick-create forms"));
                }
                // The builtin forms are visible to everyone who can use
                // their application (`initializeNewConfiguration()`), whether
                // or not they may create objects.
                let usable = harbormaster::can_use(state, viewer, form.application).await?;
                form.uri.filter(|_| usable).map(|uri| Entry::Link {
                    name: named(item, form.name),
                    icon: form.icon.to_owned(),
                    uri: uri.to_owned(),
                })
            }
            _ => return Err(PageError::Fallback("favorites of types not ported")),
        };
        entries.extend(entry);
    }
    Ok(entries)
}

/// `PhabricatorFavoritesProfileMenuEngine::getBuiltinProfileItems()`:
/// the quick-create forms, a divider and "Edit Favorites".
pub(crate) fn builtins() -> Vec<Builtin> {
    let mut builtins = Vec::new();
    for form in QUICK_CREATE {
        let form_key = format!("{}/default", form.engine);
        let builtin_key = format!(
            "editengine.form({})",
            hash::digest_for_index(form_key.as_bytes())
        );
        builtins.push(
            Builtin::new(builtin_key, EDIT_FORM)
                .property("name", Value::Null)
                .property("formKey", Value::String(form_key)),
        );
    }
    builtins.push(Builtin::divider("tail"));
    builtins.push(Builtin::manage().property("name", Value::String("Edit Favorites".to_owned())));
    builtins
}

/// The viewer's favorites menu, as the main menu's dropdown lists it
/// (`PhabricatorFavoritesMainMenuBarExtension`).
pub(crate) async fn menu_entries<S: WebState>(
    state: &S,
    viewer: &WebUser,
) -> Result<Vec<crate::phui::page::Favorite>, PageError> {
    use crate::phui::page::Favorite;

    if has_configured_forms(state).await? {
        return Err(PageError::Fallback("configured quick-create forms"));
    }
    let profile = Phid::new(format!("PHID-APPS-{APPLICATION}"));
    let items = menu::load_items(
        state.database(),
        &profile,
        builtins(),
        (menu::Mode::Combined, Some(&viewer.user.phid)),
        &[],
    )
    .await?;
    Ok(entries(state, viewer, &items)
        .await?
        .into_iter()
        .map(|entry| match entry {
            Entry::Link { name, icon, uri } => Favorite::Link { name, icon, uri },
            Entry::Label(name) => Favorite::Label(name),
            Entry::Divider => Favorite::Divider,
        })
        .collect())
}

/// `GET /favorites/`.
pub(crate) async fn show<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    uri: Uri,
) -> Result<Page<FavoritesPage>, PageError> {
    let state = state.as_ref();
    viewer.require_application(state, APPLICATION).await?;
    if has_configured_forms(state).await? {
        return Err(PageError::Fallback("configured quick-create forms"));
    }
    let profile = Phid::new(format!("PHID-APPS-{APPLICATION}"));
    let items = menu::load_items(
        state.database(),
        &profile,
        builtins(),
        (menu::Mode::Combined, Some(&viewer.user.phid)),
        &[],
    )
    .await?;
    let entries = entries(state, &viewer, &items).await?;
    let current = uri.path_and_query().map_or("/", |path| path.as_str());
    Ok(Page(FavoritesPage {
        shell: Shell::for_user(state.config(), &viewer, "Favorites", current),
        entries,
    }))
}
