//! `/favorites/` (`PhabricatorFavoritesMenuItemController`), read-only:
//! the viewer's favorites menu (`PhabricatorFavoritesProfileMenuEngine`),
//! its builtin "Create Project" and "Create Repository" forms and the
//! items stored for everyone or the viewer, the builtin forms as they
//! were saved (renamed, disabled, with another view policy). Configuring
//! the menu (`/favorites/menu/...`) stays with PHP, and so do items of
//! types not ported and saved forms without a name.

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

/// What an `editengine` item finds of the `default` form of a builtin
/// engine (`willGetMenuItemViewList()`): nothing (a disabled form, or
/// one the viewer can't see), or the form's name and create URI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum MenuForm {
    Hidden,
    Shown { name: String, uri: Option<String> },
}

/// The `default` forms of `engines` as `editengine` items find them for
/// `viewer` (`PhabricatorEditEngineConfigurationQuery` with
/// `withIsDisabled(false)`): the builtin form, unless it was saved; a
/// saved one is attached under its builtin key, with its own name, and
/// creates from its ID (`getCreateURI()`). Forms of applications the
/// viewer can't use are hidden; saved forms follow their view policy,
/// which the application's editors pass (`hasAutomaticCapability()`).
/// Saved forms without a name are PHP's.
pub(crate) async fn menu_forms<S: WebState>(
    state: &S,
    viewer: &WebUser,
    engines: &[&str],
) -> Result<std::collections::HashMap<String, MenuForm>, PageError> {
    let mut found = std::collections::HashMap::new();
    let database = state.database();
    for engine in engines {
        if found.contains_key(*engine) {
            continue;
        }
        let Some(form) = BUILTIN_FORMS.iter().find(|form| form.engine == *engine) else {
            continue;
        };
        if !harbormaster::can_use(state, viewer, form.application).await? {
            found.insert((*engine).to_owned(), MenuForm::Hidden);
            continue;
        }
        let sql = format!(
            "SELECT id, phid, name, isDisabled, viewPolicy FROM {} WHERE engineKey = ? \
             AND builtinKey = 'default'",
            database.table("search", "search_editengineconfiguration")
        );
        let row = phab_db::sqlx::query(&sql)
            .bind(*engine)
            .fetch_optional(database.pool())
            .await
            .map_err(phab_db::DbError::from)?;
        let Some(row) = row else {
            found.insert(
                (*engine).to_owned(),
                MenuForm::Shown {
                    name: form.name.to_owned(),
                    uri: form.uri.map(str::to_owned),
                },
            );
            continue;
        };
        let id = phab_db::rows::int(&row, "id")?;
        let phid = Phid::new(phab_db::rows::text(&row, "phid")?);
        let name = phab_db::rows::opt_text(&row, "name")?.unwrap_or_default();
        let disabled = phab_db::rows::int(&row, "isDisabled")? != 0;
        let view_policy = phab_db::rows::text(&row, "viewPolicy")?;
        if disabled {
            found.insert((*engine).to_owned(), MenuForm::Hidden);
            continue;
        }
        let application = crate::system::catalog::application(form.application)
            .ok_or(PageError::Fallback("an application not ported"))?;
        let visible = crate::system::policy::can_edit_application(state, viewer, application)
            .await?
            || {
                let as_viewer = viewer.user.viewer();
                let subject = PolicySubject::new(Some(phid), ObjectKind::Other)
                    .with_policy(Capability::VIEW, view_policy);
                let facts = loader::load_facts(
                    database,
                    state.config(),
                    &as_viewer,
                    &[&subject],
                    &loader::NoExtendedObjects,
                    state.now(),
                )
                .await
                .map_err(harbormaster::internal)?;
                phab_policy::filter::has_capability(
                    &as_viewer,
                    &subject,
                    Capability::VIEW,
                    &facts,
                )
                .map_err(harbormaster::internal)?
            };
        if !visible {
            found.insert((*engine).to_owned(), MenuForm::Hidden);
            continue;
        }
        if name.is_empty() {
            return Err(PageError::Fallback("saved quick-create forms without a name"));
        }
        // `getEditURI(null, "form/<id>/")`; engines whose create URI
        // ignores the form (`DifferentialRevisionEditEngine`) keep theirs.
        let uri = form.uri.map(|uri| match uri.strip_suffix("form/default/") {
            Some(base) => format!("{base}form/{id}/"),
            None => uri.to_owned(),
        });
        found.insert((*engine).to_owned(), MenuForm::Shown { name, uri });
    }
    Ok(found)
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
                match menu_forms(state, viewer, &[form.engine])
                    .await?
                    .remove(form.engine)
                {
                    Some(MenuForm::Shown { name, uri }) => uri.map(|uri| Entry::Link {
                        name: named(item, &name),
                        icon: form.icon.to_owned(),
                        uri,
                    }),
                    _ => None,
                }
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
