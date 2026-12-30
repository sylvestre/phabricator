//! `/transactions/editengine/[query/<key>/]` (`PhabricatorEditEngineListController`,
//! the builtin "All Edit Engines" query) and
//! `/transactions/editengine/<engineKey>/[query/<key>/]`
//! (`PhabricatorEditEngineConfigurationListController`, the builtin
//! queries of the forms of an engine): the configurable edit engines and
//! their forms, read-only. The form previews of
//! `/transactions/editengine/<engineKey>/view/<key>/`, which build every
//! field of an engine, saved queries, filters, query actions and forms
//! with a subtype are PHP's.
//!
//! The writes of the forms ([`forms`]) go through the Rust
//! `PhabricatorEditEngineConfigurationEditor` ([`editor`]).

mod editor;
mod fields;
mod forms;

pub(crate) use forms::{
    default_create, default_edit, defaults, disable, edit_create, edit_create_with, edit_form,
    form_transaction, lock, reorder, save, sort, subtype, view,
};

use std::sync::Arc;

use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, Uri};
use axum::response::{IntoResponse, Response};
use phab_core::{Config, Phid};
use phab_db::rows;
use phab_db::sqlx::mysql::MySqlRow;
use phab_policy::loader::{self, NoExtendedObjects};
use phab_policy::{Capability, ObjectKind, PolicySubject};
use serde_json::{Map, Value, json};

use crate::error::PageError;
use crate::harbormaster;
use crate::response::Page;
use crate::state::WebState;
use crate::system::{self, Body, Item, Link, List, PageBuilder, Section, SystemPage};
use crate::viewer::WebUser;

/// `PhabricatorTransactionsApplication`.
const APPLICATION: &str = "PhabricatorTransactionsApplication";

/// A configurable `PhabricatorEditEngine` (`isEngineConfigurable()`).
pub(crate) struct Engine {
    pub(crate) key: &'static str,
    /// `getEngineName()`.
    pub(crate) name: &'static str,
    /// `getSummaryHeader()`.
    header: &'static str,
    /// `getSummaryText()`.
    text: &'static str,
    /// `getEngineApplicationClass()`.
    pub(crate) application: &'static str,
    /// `getObjectCreateShortText()`, the name of the builtin form.
    create_text: &'static str,
    /// `getIcon()`: the application's.
    pub(crate) icon: &'static str,
}

/// The configurable engines, in the order of their class names
/// (`PhutilClassMapQuery`).
pub(crate) const ENGINES: [Engine; 5] = [
    // DifferentialRevisionEditEngine
    Engine {
        key: "differential.revision",
        name: "Revisions",
        header: "Configure Revision Forms",
        text: "Configure creation and editing revision forms in Differential.",
        application: "PhabricatorDifferentialApplication",
        create_text: "Create Revision",
        icon: "fa-cog",
    },
    // PhabricatorCalendarEventEditEngine
    Engine {
        key: "calendar.event",
        name: "Calendar Events",
        header: "Configure Calendar Event Forms",
        text: "Configure how users create and edit events.",
        application: "PhabricatorCalendarApplication",
        create_text: "Create Event",
        icon: "fa-calendar",
    },
    // PhabricatorEditEngineConfigurationEditEngine
    Engine {
        key: "transactions.editengine.config",
        name: "Edit Configurations",
        header: "Configure Forms for Configuring Forms",
        text: "Change how forms in other applications are created and edited. Advanced!",
        application: APPLICATION,
        create_text: "Create Form",
        icon: "fa-puzzle-piece",
    },
    // PhabricatorFileEditEngine
    Engine {
        key: "files.file",
        name: "Files",
        header: "Configure Files Forms",
        text: "Configure creation and editing forms in Files.",
        application: "PhabricatorFilesApplication",
        create_text: "Create File",
        icon: "fa-file",
    },
    // PhabricatorProjectEditEngine
    Engine {
        key: "projects.project",
        name: "Projects",
        header: "Configure Project Forms",
        text: "Configure forms for creating projects.",
        application: "PhabricatorProjectApplication",
        create_text: "Create Project",
        icon: "fa-briefcase",
    },
];

/// Engines which aren't configurable (`isEngineConfigurable()` is false:
/// no form pages), whose builtin forms the forms' datasource and the
/// `editengine` menu items still find: `DiffusionRepositoryEditEngine`.
const MENU_ENGINES: [Engine; 1] = [Engine {
    key: "diffusion.repository",
    name: "Repositories",
    header: "Edit Repositories",
    text: "Creates and edits repositories.",
    application: "PhabricatorDiffusionApplication",
    create_text: "Create Repository",
    icon: "fa-code",
}];

/// The engine of `key` whose forms menu items and the forms' datasource
/// find: a configurable one, or one of [`MENU_ENGINES`].
fn menu_engine(key: &str) -> Option<&'static Engine> {
    ENGINES
        .iter()
        .chain(MENU_ENGINES.iter())
        .find(|engine| engine.key == key)
}

/// The query string must be empty: anything else is a search PHP builds.
fn no_query(query: Option<&str>) -> Result<(), PageError> {
    match query {
        None | Some("") => Ok(()),
        Some(_) => Err(PageError::Fallback("a search query")),
    }
}

async fn require_builtin_queries<S: WebState>(
    state: &S,
    viewer: &WebUser,
    engine: &str,
) -> Result<(), PageError> {
    if phab_app_harbormaster::web::has_named_queries(state.database(), &viewer.user.phid, engine)
        .await?
    {
        return Err(PageError::Fallback("saved search queries"));
    }
    Ok(())
}

async fn engines_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    query: Option<&str>,
    uri: &Uri,
) -> Result<Page<SystemPage>, PageError> {
    no_query(query)?;
    require_builtin_queries(state, viewer, "PhabricatorEditEngineSearchEngine").await?;
    let mut items = Vec::new();
    for engine in &ENGINES {
        // `willFilterPage()`.
        if !harbormaster::can_use(state, viewer, engine.application).await? {
            continue;
        }
        items.push(Item {
            name: engine.header.to_owned(),
            uri: Some(format!("/transactions/editengine/{}/", engine.key)),
            icon: system::catalog::application(engine.application)
                .and_then(|application| application.icon.clone()),
            attributes_html: vec![crate::diff_html::escape(engine.text)],
            ..Item::default()
        });
    }
    Ok(PageBuilder::new("All Edit Engines")
        .title("Query: All Edit Engines")
        .nav(vec![
            Link::new("All Edit Engines", "/transactions/editengine/query/all/").inactive(true),
        ])
        .section(Section::untitled(Body::List(List {
            items,
            empty: "No results found for this query.".to_owned(),
        })))
        .build(state, viewer, uri))
}

/// `GET /transactions/editengine/`.
pub(crate) async fn engines<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    style: crate::style::Style,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
    uri: Uri,
) -> Result<Response, PageError> {
    if style == crate::style::Style::Phabricator {
        return engines_phabricator(state.as_ref(), &viewer, &headers, None, query.as_deref())
            .await;
    }
    // A logged-out visitor: the Phabricator style only.
    viewer.require_logged_in()?;
    viewer.require_application(&*state, APPLICATION).await?;
    engines_page(state.as_ref(), &viewer, query.as_deref(), &uri)
        .await
        .map(IntoResponse::into_response)
}

/// `PhabricatorTransactionsApplication`, which has no URI: its crumb is a
/// `span`.
const TRANSACTIONS: crate::phui::page::Application = crate::phui::page::Application {
    name: "Transactions",
    ..crate::transactions::TRANSACTIONS_DIALOG
};

/// `PhabricatorEditEngineSearchEngine`, whose controller adds the "Edit
/// Engines" crumb (`PhabricatorEditEngineController`).
const ENGINE_SEARCH: crate::search_page::Engine = crate::search_page::Engine {
    class: "PhabricatorEditEngineSearchEngine",
    base: "/transactions/editengine/",
    application_uri: "",
    parent_crumbs: &[("Edit Engines", "/transactions/editengine/")],
    application: &TRANSACTIONS,
    builtins: &[("all", "All Edit Engines")],
    can_export: false,
    can_use_in_panel: false,
    menu_crumb_actions: false,
    application_crumb: None,
    more_navigation: &[],
};

/// `/transactions/editengine/` (`key` is `None`) or
/// `/transactions/editengine/query/<key>/` in the Phabricator style: the
/// configurable engines of applications the viewer can use, with their
/// application's icon (`renderResultList()`).
async fn engines_phabricator<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    key: Option<&str>,
    query: Option<&str>,
) -> Result<Response, PageError> {
    use crate::phui::Resources;
    use crate::phui::views::{Attribute, ObjectItem, ObjectList};
    use crate::search_page::{self, Frame};

    let path = match key {
        None => "/transactions/editengine/".to_owned(),
        Some(key) => format!("/transactions/editengine/query/{key}/"),
    };
    match key {
        Some("edit") => {
            search_page::check_manage_request(query)?;
            return search_page::manage(state, viewer, headers, &ENGINE_SEARCH, Vec::new()).await;
        }
        Some("advanced") => {
            return crate::diffusion::search::empty_advanced(
                state,
                viewer,
                (headers, &path, query),
                &ENGINE_SEARCH,
                crate::diffusion::search::Advanced {
                    builtin_controls: None,
                    empty: engines_empty_query(),
                    controls: engines_controls(),
                    crumb_actions: Vec::new(),
                    navigation: Vec::new(),
                },
            )
            .await;
        }
        _ => {}
    }
    let (key, title) = ENGINE_SEARCH.check(state, viewer, key, query).await?;
    let mut items = Vec::new();
    for engine in &ENGINES {
        // `willFilterPage()`.
        if !harbormaster::can_use(state, viewer, engine.application).await? {
            continue;
        }
        let icon = system::catalog::application(engine.application)
            .and_then(|application| application.icon.clone())
            .unwrap_or_else(|| "application".to_owned());
        items.push(ObjectItem {
            header: engine.header.to_owned(),
            href: Some(format!("/transactions/editengine/{}/", engine.key)),
            status_icon: Some((icon, String::new())),
            attributes: vec![Attribute::Html(crate::diff_html::escape(engine.text))],
            ..ObjectItem::default()
        });
    }
    if items.is_empty() {
        return Err(PageError::Fallback("no edit engine the viewer can use"));
    }
    let list = ObjectList {
        items,
        ..ObjectList::default()
    };
    let frame = Frame::load(state, viewer, headers).await?;
    let query = search_page::Query {
        key,
        title,
        controls: engines_controls(),
        crumb_actions: Vec::new(),
        result_actions: Vec::new(),
        table: false,
        new_user: false,
        application_menu: None,
        pager: None,
        results: Box::new(move |resources: &mut Resources| list.render(resources)),
    };
    search_page::render(
        state,
        viewer,
        headers,
        &path,
        &ENGINE_SEARCH,
        &frame,
        Resources::new(0),
        query,
    )
}

/// The search form of `PhabricatorEditEngineSearchEngine`: the order
/// alone.
fn engines_controls() -> Vec<crate::phui::form::Control> {
    use crate::phui::form::Control;
    vec![
        Control::Select {
            label: "Order By".to_owned(),
            name: "order".to_owned(),
            value: None,
            options: vec![
                ("newest".to_owned(), "Creation (Newest First)".to_owned()),
                ("oldest".to_owned(), "Creation (Oldest First)".to_owned()),
            ],
        },
        Control::Submit {
            value: "Search".to_owned(),
        },
    ]
}

/// The query `PhabricatorEditEngineSearchEngine::buildSavedQueryFromRequest()`
/// builds from a request without parameters, which the advanced search
/// saves.
fn engines_empty_query() -> Map<String, Value> {
    let mut parameters = Map::new();
    parameters.insert("order".to_owned(), Value::Null);
    parameters
}

/// The query of `PhabricatorEditEngineConfigurationSearchEngine` built
/// from a request without parameters, in the order of its fields: the
/// same for every engine (the engine key isn't a parameter).
fn forms_empty_query() -> Map<String, Value> {
    let mut parameters = Map::new();
    for (key, value) in [
        ("isCreate", Value::Null),
        ("isEdit", Value::Null),
        ("ids", json!([])),
        ("phids", json!([])),
        ("order", Value::Null),
    ] {
        parameters.insert(key.to_owned(), value);
    }
    parameters
}

/// `addActionToCrumbs()` of the engine which edits forms ("Create Form"):
/// its create policy is the application's edit policy.
async fn create_form_action<S: WebState>(
    state: &S,
    viewer: &WebUser,
    base: &str,
    can_edit: bool,
) -> Result<crate::phui::views::CrumbAction, PageError> {
    use crate::phui::views::CrumbAction;
    Ok(if can_edit {
        let database = state.database();
        let sql = format!(
            "SELECT id FROM {} WHERE engineKey = ? LIMIT 1",
            database.table("search", "search_editengineconfiguration")
        );
        if phab_db::sqlx::query(&sql)
            .bind("transactions.editengine.config")
            .fetch_optional(database.pool())
            .await
            .map_err(phab_db::DbError::from)?
            .is_some()
        {
            return Err(PageError::Fallback("configured create forms"));
        }
        CrumbAction {
            name: "Create Form".to_owned(),
            href: format!("{base}edit/form/default/"),
            icon: Some("fa-plus".to_owned()),
            workflow: false,
            disabled: false,
        }
    } else {
        CrumbAction {
            name: "Create Form".to_owned(),
            href: format!("{base}edit/nocreate/"),
            icon: Some("fa-plus-square".to_owned()),
            workflow: true,
            disabled: !viewer.is_anonymous(),
        }
    })
}

/// The controller's navigation: the "Form Order" links, disabled for
/// viewers who can't edit the forms.
fn form_navigation(base: &str, can_edit: bool) -> Vec<crate::phui::views::ListItem> {
    use crate::phui::views::ListItem;
    let mut navigation = vec![ListItem::label("Form Order")];
    for (name, kind) in [
        ("Reorder Create Forms", "create"),
        ("Reorder Edit Forms", "edit"),
    ] {
        let mut item = ListItem::link(name, format!("{base}sort/{kind}/"));
        item.view.sigils.push("workflow".to_owned());
        item.disabled = !can_edit;
        navigation.push(item);
    }
    navigation
}

/// The search form of `PhabricatorEditEngineConfigurationSearchEngine`.
fn form_controls(
    is_create: Option<bool>,
    is_edit: Option<bool>,
) -> Vec<crate::phui::form::Control> {
    use crate::phui::form::Control;
    let three_state =
        |label: &str, name: &str, value: Option<bool>, options: [&str; 2]| Control::Select {
            label: label.to_owned(),
            name: name.to_owned(),
            value: Some(
                match value {
                    None => "",
                    Some(true) => "true",
                    Some(false) => "false",
                }
                .to_owned(),
            ),
            options: vec![
                (String::new(), "Show All".to_owned()),
                ("true".to_owned(), options[0].to_owned()),
                ("false".to_owned(), options[1].to_owned()),
            ],
        };
    vec![
        three_state(
            "Create",
            "isCreate",
            is_create,
            ["Hide Create Forms", "Show Only Create Forms"],
        ),
        three_state(
            "Edit",
            "isEdit",
            is_edit,
            ["Hide Edit Forms", "Show Only Edit Forms"],
        ),
        Control::Select {
            label: "Order By".to_owned(),
            name: "order".to_owned(),
            value: None,
            options: vec![
                ("newest".to_owned(), "Creation (Newest First)".to_owned()),
                ("oldest".to_owned(), "Creation (Oldest First)".to_owned()),
            ],
        },
        Control::Submit {
            value: "Search".to_owned(),
        },
    ]
}

/// `GET /transactions/editengine/{engineKey}/`: the forms of an engine.
pub(crate) async fn forms<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    style: crate::style::Style,
    headers: HeaderMap,
    Path(engine): Path<String>,
    RawQuery(query): RawQuery,
    uri: Uri,
) -> Result<Response, PageError> {
    forms_route(
        state.as_ref(),
        &viewer,
        (style, &headers),
        (&engine, None),
        query.as_deref(),
        &uri,
    )
    .await
}

/// `GET /transactions/editengine/{engineKey}/query/{key}/`: a builtin
/// query of its forms.
pub(crate) async fn forms_query<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    style: crate::style::Style,
    headers: HeaderMap,
    Path((engine, key)): Path<(String, String)>,
    RawQuery(query): RawQuery,
    uri: Uri,
) -> Result<Response, PageError> {
    forms_route(
        state.as_ref(),
        &viewer,
        (style, &headers),
        (&engine, Some(&key)),
        query.as_deref(),
        &uri,
    )
    .await
}

/// The forms of an engine in the viewer's style: the Phabricator style
/// for anyone (logged-out visitors of a public install included), the
/// modern one for users.
async fn forms_route<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (style, headers): (crate::style::Style, &HeaderMap),
    (engine, key): (&str, Option<&str>),
    query: Option<&str>,
    uri: &Uri,
) -> Result<Response, PageError> {
    if style == crate::style::Style::Phabricator {
        return forms_phabricator(state, viewer, headers, (engine, key), query).await;
    }
    viewer.require_logged_in()?;
    viewer.require_application(state, APPLICATION).await?;
    forms_page(state, viewer, engine, key.unwrap_or("all"), query, uri)
        .await
        .map(IntoResponse::into_response)
}

/// `GET /transactions/editengine/query/{key}/`.
pub(crate) async fn engines_query<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    style: crate::style::Style,
    headers: HeaderMap,
    Path(key): Path<String>,
    RawQuery(query): RawQuery,
    uri: Uri,
) -> Result<Response, PageError> {
    if style == crate::style::Style::Phabricator {
        return engines_phabricator(
            state.as_ref(),
            &viewer,
            &headers,
            Some(&key),
            query.as_deref(),
        )
        .await;
    }
    // A logged-out visitor: the Phabricator style only.
    viewer.require_logged_in()?;
    viewer.require_application(&*state, APPLICATION).await?;
    if key != "all" {
        return Err(PageError::Fallback("a saved search query"));
    }
    engines_page(state.as_ref(), &viewer, query.as_deref(), &uri)
        .await
        .map(IntoResponse::into_response)
}

/// The columns of `search_editengineconfiguration` the forms read.
const FORM_COLUMNS: &str = "id, phid, engineKey, builtinKey, name, viewPolicy, properties, \
                            isDisabled, isDefault, isEdit, createOrder, editOrder, subtype";

/// A `search_editengineconfiguration` (`PhabricatorEditEngineConfiguration`),
/// or the engine's builtin form.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Form {
    pub(crate) id: Option<i64>,
    pub(crate) phid: Option<Phid>,
    pub(crate) engine_key: String,
    pub(crate) builtin_key: Option<String>,
    pub(crate) name: String,
    pub(crate) view_policy: String,
    /// `properties`, decoded (`[]` when empty).
    pub(crate) properties: Value,
    pub(crate) is_disabled: bool,
    pub(crate) is_default: bool,
    pub(crate) is_edit: bool,
    pub(crate) create_order: i64,
    pub(crate) edit_order: i64,
    pub(crate) subtype: String,
}

impl Form {
    pub(crate) fn from_row(row: &MySqlRow) -> Result<Self, PageError> {
        Ok(Self {
            id: Some(rows::int(row, "id")?),
            phid: Some(Phid::new(rows::text(row, "phid")?)),
            engine_key: rows::text(row, "engineKey")?,
            builtin_key: rows::opt_text(row, "builtinKey")?,
            name: rows::opt_text(row, "name")?.unwrap_or_default(),
            view_policy: rows::text(row, "viewPolicy")?,
            properties: rows::json(row, "properties")?,
            is_disabled: rows::flag(row, "isDisabled")?,
            is_default: rows::flag(row, "isDefault")?,
            is_edit: rows::flag(row, "isEdit")?,
            create_order: rows::int(row, "createOrder")?,
            edit_order: rows::int(row, "editOrder")?,
            subtype: rows::text(row, "subtype")?,
        })
    }

    /// `initializeNewConfiguration()`: a new form of `engine`, with the
    /// most open view policy.
    pub(crate) fn new(config: &Config, engine: &Engine) -> Self {
        Self {
            id: None,
            phid: None,
            engine_key: engine.key.to_owned(),
            builtin_key: None,
            name: String::new(),
            view_policy: if config.allow_public() {
                "public"
            } else {
                "users"
            }
            .to_owned(),
            properties: Value::Array(Vec::new()),
            is_disabled: false,
            is_default: false,
            is_edit: false,
            create_order: 0,
            edit_order: 0,
            subtype: "default".to_owned(),
        }
    }

    /// `getBuiltinEngineConfigurations()`: the engine's builtin form
    /// (`newBuiltinEngineConfigurations()`), named after its create text.
    fn builtin(config: &Config, engine: &Engine) -> Self {
        let mut properties = Map::new();
        if engine.key == "projects.project" {
            // `PhabricatorProjectEditEngine::newBuiltinEngineConfigurations()`.
            properties.insert(
                "order".to_owned(),
                json!([
                    "parent",
                    "milestone",
                    "milestone.previous",
                    "name",
                    "std:project:internal:description",
                    "icon",
                    "color",
                    "slugs"
                ]),
            );
        }
        Self {
            builtin_key: Some("default".to_owned()),
            name: engine.create_text.to_owned(),
            properties: if properties.is_empty() {
                Value::Array(Vec::new())
            } else {
                Value::Object(properties)
            },
            is_default: true,
            is_edit: true,
            ..Self::new(config, engine)
        }
    }

    /// `getIdentifier()`: the ID, or the builtin key.
    pub(crate) fn identifier(&self) -> String {
        match self.id {
            Some(id) => id.to_string(),
            None => self.builtin_key.clone().unwrap_or_default(),
        }
    }

    /// `getProperty()`.
    pub(crate) fn property(&self, key: &str) -> Option<&Value> {
        match &self.properties {
            Value::Object(map) => map.get(key),
            _ => None,
        }
    }

    /// `getDisplayName()`.
    fn display_name(&self) -> String {
        if !self.name.is_empty() {
            return self.name.clone();
        }
        match &self.builtin_key {
            Some(key) => format!("Builtin Form \"{key}\""),
            None => "Untitled Form".to_owned(),
        }
    }

    /// `getSortKey()` of the create or edit order: forms never reordered
    /// come last, then by name and ID.
    pub(crate) fn sort_key(&self, order: i64) -> (bool, i64, String, i64) {
        (order == 0, order, self.name.clone(), self.id.unwrap_or(0))
    }
}

/// The forms of `engine` the viewer can see: the saved ones, newest
/// first, then the builtin one unless it was saved
/// (`PhabricatorEditEngineConfigurationQuery`). Forms follow their view
/// policy, and the application's editors see them all.
pub(crate) async fn load_forms<S: WebState>(
    state: &S,
    viewer: &WebUser,
    engine: &Engine,
    can_edit: bool,
) -> Result<Vec<Form>, PageError> {
    load_forms_with(state, viewer, engine, (can_edit, false)).await
}

/// [`load_forms()`], which also loads forms with a subtype when
/// `with_subtypes` (the subtype dialog's post, which repairs them).
pub(crate) async fn load_forms_with<S: WebState>(
    state: &S,
    viewer: &WebUser,
    engine: &Engine,
    (can_edit, with_subtypes): (bool, bool),
) -> Result<Vec<Form>, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT {FORM_COLUMNS} FROM {} WHERE engineKey = ? ORDER BY id DESC",
        database.table("search", "search_editengineconfiguration")
    );
    let found = phab_db::sqlx::query(&sql)
        .bind(engine.key)
        .fetch_all(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    let mut subjects = Vec::new();
    let mut forms = Vec::new();
    for row in &found {
        let form = Form::from_row(row)?;
        if form.subtype != "default" && !with_subtypes {
            return Err(PageError::Fallback("a form with a subtype"));
        }
        subjects.push(
            PolicySubject::new(form.phid.clone(), ObjectKind::Other)
                .with_policy(Capability::VIEW, form.view_policy.clone()),
        );
        forms.push(form);
    }
    let mut visible = vec![true; forms.len()];
    if !can_edit && !subjects.is_empty() {
        let as_viewer = viewer.user.viewer();
        let refs: Vec<&PolicySubject> = subjects.iter().collect();
        let facts = loader::load_facts(
            database,
            state.config(),
            &as_viewer,
            &refs,
            &NoExtendedObjects,
            state.now(),
        )
        .await
        .map_err(|error| PageError::Internal(Box::new(error)))?;
        for (shown, subject) in visible.iter_mut().zip(&subjects) {
            *shown =
                phab_policy::filter::has_capability(&as_viewer, subject, Capability::VIEW, &facts)
                    .map_err(|error| PageError::Internal(Box::new(error)))?;
        }
    }
    let saved_default = forms
        .iter()
        .any(|form| form.builtin_key.as_deref() == Some("default"));
    let mut forms: Vec<Form> = forms
        .into_iter()
        .zip(visible)
        .filter_map(|(form, visible)| visible.then_some(form))
        .collect();
    // The builtin form has the most open view policy.
    if !saved_default {
        forms.push(Form::builtin(state.config(), engine));
    }
    Ok(forms)
}

/// `PhabricatorEditEngineConfigurationQuery` with one engine key and one
/// identifier, as the viewer: whether a form of the engine `engine_key`
/// whose ID or builtin key is `identifier` is visible (the query's
/// application and the engine's installed for the viewer, the forms' view
/// policies, which the application's editors pass). `None` for engines
/// which aren't configurable here, whose builtin forms Rust doesn't list.
pub(crate) async fn viewer_sees_form<S: WebState>(
    state: &S,
    viewer: &WebUser,
    engine_key: &str,
    identifier: &str,
) -> Result<Option<bool>, PageError> {
    let Some(engine) = menu_engine(engine_key) else {
        return Ok(None);
    };
    // `getQueryApplicationClass()`, then `PhabricatorEditEngineQuery`'s
    // `willFilterPage()`.
    if !harbormaster::can_use(state, viewer, APPLICATION).await?
        || !harbormaster::can_use(state, viewer, engine.application).await?
    {
        return Ok(Some(false));
    }
    let can_edit = forms::can_edit(state, viewer, engine).await?;
    let forms = load_forms(state, viewer, engine, can_edit).await?;
    // `loadPage()`'s identifier filter: the builtin key, or the ID.
    Ok(Some(forms.iter().any(|form| {
        form.builtin_key.as_deref() == Some(identifier)
            || form.id.is_some_and(|id| id.to_string() == identifier)
    })))
}

/// The form the viewer sees of the engine `engine_key` which is the result
/// of `PhabricatorEditEngineDatasource` under the key `identifier`: its ID
/// when the form is stored, its builtin key otherwise (`buildResults()`).
/// `None` for engines which aren't configurable here. A builtin form which
/// was saved is listed under its ID, so its builtin key names no result.
/// `Some(None)` when no form the viewer sees is that result; the form
/// comes with its engine.
pub(crate) async fn form_result<S: WebState>(
    state: &S,
    viewer: &WebUser,
    engine_key: &str,
    identifier: &str,
) -> Result<Option<Option<(&'static Engine, Form)>>, PageError> {
    let Some(engine) = menu_engine(engine_key) else {
        return Ok(None);
    };
    if !harbormaster::can_use(state, viewer, APPLICATION).await?
        || !harbormaster::can_use(state, viewer, engine.application).await?
    {
        return Ok(Some(None));
    }
    let can_edit = forms::can_edit(state, viewer, engine).await?;
    let forms = load_forms(state, viewer, engine, can_edit).await?;
    Ok(Some(
        forms
            .into_iter()
            .find(|form| match form.id {
                Some(id) => id.to_string() == identifier,
                None => form.builtin_key.as_deref() == Some(identifier),
            })
            .map(|form| (engine, form)),
    ))
}

/// `loadDefaultCreateConfiguration()` of the engine `engine_key`: the
/// first enabled default create form by `getCreateSortKey()`, among those
/// the viewer sees (`None` when none is). Engines which aren't
/// configurable here go to PHP.
pub(crate) async fn default_create_form<S: WebState>(
    state: &S,
    viewer: &WebUser,
    engine_key: &str,
) -> Result<Option<Form>, PageError> {
    let engine = ENGINES
        .iter()
        .find(|engine| engine.key == engine_key)
        .ok_or(PageError::Fallback("forms of edit engines"))?;
    let can_edit = forms::can_edit(state, viewer, engine).await?;
    let forms = load_forms(state, viewer, engine, can_edit).await?;
    // `msort()` keeps the query's order between equal keys: `min_by_key()`
    // gives the first.
    Ok(forms
        .into_iter()
        .filter(|form| form.is_default && !form.is_disabled)
        .min_by_key(|form| form.sort_key(form.create_order)))
}

/// The builtin queries of the forms of an engine.
const FORM_QUERIES: [(&str, &str); 3] = [
    ("all", "All Forms"),
    ("create", "Create Forms"),
    ("modify", "Edit Forms"),
];

/// A form of the list (`renderResultList()`).
fn form_item(engine: &Engine, form: &Form) -> Item {
    let mut attributes_html = Vec::new();
    if form.is_default {
        attributes_html.push("Default Create Form".to_owned());
    }
    if form.is_edit {
        attributes_html.push("Edit Form".to_owned());
    }
    let (name, identifier) = match (form.id, &form.builtin_key) {
        (Some(id), _) => (
            format!("Form {id}: {}", form.display_name()),
            id.to_string(),
        ),
        (None, builtin) => {
            attributes_html.push(
                "<span class=\"fa fa-file-text\" aria-hidden=\"true\"></span> Builtin".to_owned(),
            );
            (form.display_name(), builtin.clone().unwrap_or_default())
        }
    };
    Item {
        name,
        uri: Some(format!(
            "/transactions/editengine/{}/view/{identifier}/",
            engine.key
        )),
        icon: Some(
            if form.is_disabled {
                "fa-ban grey"
            } else {
                "fa-file-text-o green"
            }
            .to_owned(),
        ),
        tags: if form.is_disabled {
            vec!["Disabled".to_owned()]
        } else {
            Vec::new()
        },
        attributes_html,
        disabled: form.is_disabled,
    }
}

/// `/transactions/editengine/<engineKey>/[query/<key>/]` in the
/// Phabricator style (`PhabricatorEditEngineConfigurationListController`):
/// the search page of `PhabricatorEditEngineConfigurationSearchEngine`,
/// with the "Form Order" links after the engine's navigation and the
/// "Create Form" crumb of `PhabricatorEditEngineConfigurationEditEngine`.
#[allow(clippy::too_many_lines)]
async fn forms_phabricator<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    (engine_key, key): (&str, Option<&str>),
    query: Option<&str>,
) -> Result<Response, PageError> {
    use crate::phui::Resources;
    use crate::phui::views::{ObjectItem, ObjectList};
    use crate::search_page::{self, Frame};

    // `getByKey()`: PHP fails on engines the viewer can't use.
    let engine = ENGINES
        .iter()
        .find(|engine| engine.key == engine_key)
        .ok_or(PageError::Fallback("an edit engine not ported"))?;
    let base = format!("/transactions/editengine/{}/", engine.key);
    let parent_crumbs = [
        ("Edit Engines", "/transactions/editengine/"),
        (engine.name, base.as_str()),
    ];
    let search = search_page::Engine {
        class: "PhabricatorEditEngineConfigurationSearchEngine",
        base: &base,
        application_uri: "",
        parent_crumbs: &parent_crumbs,
        application: &TRANSACTIONS,
        builtins: &FORM_QUERIES,
        can_export: false,
        can_use_in_panel: false,
        menu_crumb_actions: false,
        more_navigation: &[],
        application_crumb: None,
    };
    let path = match key {
        None => base.clone(),
        Some(key) => format!("{base}query/{key}/"),
    };
    if let Some(page @ ("edit" | "advanced")) = key {
        // `getByKey()` of an engine the viewer can't use fails.
        viewer.require_application(state, APPLICATION).await?;
        if !harbormaster::can_use(state, viewer, engine.application).await? {
            return Err(PageError::Fallback("an edit engine the viewer can't use"));
        }
        let can_edit = forms::can_edit(state, viewer, engine).await?;
        let crumb_action = create_form_action(state, viewer, &base, can_edit).await?;
        let navigation = form_navigation(&base, can_edit);
        if page == "edit" {
            search_page::check_manage_request(query)?;
            return search_page::manage_with(
                state,
                viewer,
                headers,
                &search,
                (vec![crumb_action], navigation),
            )
            .await;
        }
        return crate::diffusion::search::empty_advanced(
            state,
            viewer,
            (headers, &path, query),
            &search,
            crate::diffusion::search::Advanced {
                builtin_controls: None,
                empty: forms_empty_query(),
                controls: form_controls(None, None),
                crumb_actions: vec![crumb_action],
                navigation,
            },
        )
        .await;
    }
    let (key, title) = search.check(state, viewer, key, query).await?;
    if !harbormaster::can_use(state, viewer, engine.application).await? {
        return Err(PageError::Fallback("an edit engine the viewer can't use"));
    }
    let can_edit = forms::can_edit(state, viewer, engine).await?;
    let forms = load_forms(state, viewer, engine, can_edit).await?;
    // `buildSavedQueryFromBuiltin()`.
    let (is_create, is_edit) = match key {
        "create" => (Some(true), None),
        "modify" => (None, Some(true)),
        _ => (None, None),
    };
    let items: Vec<ObjectItem> = forms
        .iter()
        .filter(|form| {
            is_create.is_none_or(|wanted| form.is_default == wanted)
                && is_edit.is_none_or(|wanted| form.is_edit == wanted)
        })
        .map(|form| form_object_item(engine, form))
        .collect();
    let crumb_action = create_form_action(state, viewer, &base, can_edit).await?;
    let navigation = form_navigation(&base, can_edit);
    let list = ObjectList {
        items,
        no_data: Some("No results found for this query.".to_owned()),
        ..ObjectList::default()
    };
    let frame = Frame::load(state, viewer, headers).await?;
    let page_query = search_page::Query {
        key,
        title,
        controls: form_controls(is_create, is_edit),
        crumb_actions: vec![crumb_action],
        result_actions: Vec::new(),
        table: false,
        new_user: false,
        application_menu: None,
        pager: None,
        results: Box::new(move |resources: &mut Resources| list.render(resources)),
    };
    search_page::render_saved(
        state,
        viewer,
        headers,
        &path,
        &search,
        &frame,
        Resources::new(0),
        page_query,
        search_page::Saved {
            navigation,
            ..search_page::Saved::default()
        },
    )
}

/// A form of the list in the Phabricator style (`renderResultList()`).
fn form_object_item(engine: &Engine, form: &Form) -> crate::phui::views::ObjectItem {
    use crate::phui::views::{Attribute, ObjectItem};
    let mut attributes = Vec::new();
    if form.is_default {
        attributes.push(Attribute::Html("Default Create Form".to_owned()));
    }
    if form.is_edit {
        attributes.push(Attribute::Html("Edit Form".to_owned()));
    }
    let (status, label) = if form.is_disabled {
        ("fa-ban grey", "Disabled")
    } else {
        ("fa-file-text-o green", "Enabled")
    };
    let (object_name, icons, identifier) = match form.id {
        Some(id) => (Some(format!("Form {id}")), Vec::new(), id.to_string()),
        None => (
            None,
            vec![("fa-file-text bluegrey".to_owned(), "Builtin".to_owned())],
            form.builtin_key.clone().unwrap_or_default(),
        ),
    };
    ObjectItem {
        header: form.display_name(),
        object_name,
        href: Some(format!(
            "/transactions/editengine/{}/view/{identifier}/",
            engine.key
        )),
        disabled: form.is_disabled,
        attributes,
        icons,
        status_icon: Some((status.to_owned(), label.to_owned())),
        ..ObjectItem::default()
    }
}

async fn forms_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    engine_key: &str,
    key: &str,
    query: Option<&str>,
    uri: &Uri,
) -> Result<Page<SystemPage>, PageError> {
    no_query(query)?;
    let &(key, title) = FORM_QUERIES
        .iter()
        .find(|(builtin, _)| *builtin == key)
        .ok_or(PageError::Fallback("a saved search query"))?;
    // `getByKey()`: PHP fails on engines the viewer can't use.
    let engine = ENGINES
        .iter()
        .find(|engine| engine.key == engine_key)
        .ok_or(PageError::Fallback("an edit engine not ported"))?;
    if !harbormaster::can_use(state, viewer, engine.application).await? {
        return Err(PageError::Fallback("an edit engine the viewer can't use"));
    }
    require_builtin_queries(
        state,
        viewer,
        "PhabricatorEditEngineConfigurationSearchEngine",
    )
    .await?;
    let application = system::catalog::application(engine.application)
        .ok_or(PageError::Fallback("an application not ported"))?;
    let can_edit = system::policy::can_edit_application(state, viewer, application).await?;
    let forms = load_forms(state, viewer, engine, can_edit).await?;
    let items = forms
        .iter()
        .filter(|form| match key {
            "create" => form.is_default,
            "modify" => form.is_edit,
            _ => true,
        })
        .map(|form| form_item(engine, form))
        .collect();
    let base = format!("/transactions/editengine/{}", engine.key);
    let nav = FORM_QUERIES
        .iter()
        .map(|(query, name)| {
            Link::new(*name, format!("{base}/query/{query}/")).inactive(*query == key)
        })
        .collect();
    Ok(PageBuilder::new(format!("Forms: {title}"))
        .title(format!("Query: {title}"))
        .nav(nav)
        .section(Section::untitled(Body::List(List {
            items,
            empty: "No results found for this query.".to_owned(),
        })))
        .side(
            Link::new("Reorder Create Forms", format!("{base}/sort/create/"))
                .icon("fa-sort")
                .inactive(!can_edit),
        )
        .side(
            Link::new("Reorder Edit Forms", format!("{base}/sort/edit/"))
                .icon("fa-sort")
                .inactive(!can_edit),
        )
        .side(
            Link::new("Create Form", format!("{base}/edit/"))
                .icon("fa-plus-square")
                .inactive(!can_edit),
        )
        .build(state, viewer, uri))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The keys PHP gives the empty queries of the two engines, which
    /// their advanced searches save (`search_savedquery` on the copies).
    #[test]
    fn the_empty_queries_have_phps_keys() {
        assert_eq!(
            crate::saved_query_store::query_key(
                "PhabricatorEditEngineSearchEngine",
                &engines_empty_query()
            )
            .as_deref(),
            Some("2c8X5RNC..3A")
        );
        assert_eq!(
            crate::saved_query_store::query_key(
                "PhabricatorEditEngineConfigurationSearchEngine",
                &forms_empty_query()
            )
            .as_deref(),
            Some("ow25udinxzSE")
        );
    }
}
