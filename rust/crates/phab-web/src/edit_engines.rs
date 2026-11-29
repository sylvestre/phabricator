//! `/transactions/editengine/[query/<key>/]` (`PhabricatorEditEngineListController`,
//! the builtin "All Edit Engines" query) and
//! `/transactions/editengine/<engineKey>/[query/<key>/]`
//! (`PhabricatorEditEngineConfigurationListController`, the builtin
//! queries of the forms of an engine): the configurable edit engines and
//! their forms, read-only. The form previews of
//! `/transactions/editengine/<engineKey>/view/<key>/`, which build every
//! field of an engine, saved queries, filters, query actions and forms
//! with a subtype are PHP's.

use std::sync::Arc;

use axum::extract::{Path, RawQuery, State};
use axum::http::Uri;
use phab_core::Phid;
use phab_db::rows;
use phab_policy::loader::{self, NoExtendedObjects};
use phab_policy::{Capability, ObjectKind, PolicySubject};

use crate::error::PageError;
use crate::harbormaster;
use crate::response::Page;
use crate::state::WebState;
use crate::system::{self, Body, Item, Link, List, PageBuilder, Section, SystemPage};
use crate::viewer::WebUser;

/// `PhabricatorTransactionsApplication`.
const APPLICATION: &str = "PhabricatorTransactionsApplication";

/// A configurable `PhabricatorEditEngine` (`isEngineConfigurable()`).
struct Engine {
    key: &'static str,
    /// `getSummaryHeader()`.
    header: &'static str,
    /// `getSummaryText()`.
    text: &'static str,
    /// `getEngineApplicationClass()`.
    application: &'static str,
    /// `getObjectCreateShortText()`, the name of the builtin form.
    create_text: &'static str,
}

/// The configurable engines, in the order of their class names
/// (`PhutilClassMapQuery`).
const ENGINES: [Engine; 5] = [
    // DifferentialRevisionEditEngine
    Engine {
        key: "differential.revision",
        header: "Configure Revision Forms",
        text: "Configure creation and editing revision forms in Differential.",
        application: "PhabricatorDifferentialApplication",
        create_text: "Create Revision",
    },
    // PhabricatorCalendarEventEditEngine
    Engine {
        key: "calendar.event",
        header: "Configure Calendar Event Forms",
        text: "Configure how users create and edit events.",
        application: "PhabricatorCalendarApplication",
        create_text: "Create Event",
    },
    // PhabricatorEditEngineConfigurationEditEngine
    Engine {
        key: "transactions.editengine.config",
        header: "Configure Forms for Configuring Forms",
        text: "Change how forms in other applications are created and edited. Advanced!",
        application: APPLICATION,
        create_text: "Create Form",
    },
    // PhabricatorFileEditEngine
    Engine {
        key: "files.file",
        header: "Configure Files Forms",
        text: "Configure creation and editing forms in Files.",
        application: "PhabricatorFilesApplication",
        create_text: "Create File",
    },
    // PhabricatorProjectEditEngine
    Engine {
        key: "projects.project",
        header: "Configure Project Forms",
        text: "Configure forms for creating projects.",
        application: "PhabricatorProjectApplication",
        create_text: "Create Project",
    },
];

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
    viewer: WebUser,
    RawQuery(query): RawQuery,
    uri: Uri,
) -> Result<Page<SystemPage>, PageError> {
    viewer.require_application(&*state, APPLICATION).await?;
    engines_page(state.as_ref(), &viewer, query.as_deref(), &uri).await
}

/// `GET /transactions/editengine/{engineKey}/`: the forms of an engine.
pub(crate) async fn forms<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path(engine): Path<String>,
    RawQuery(query): RawQuery,
    uri: Uri,
) -> Result<Page<SystemPage>, PageError> {
    viewer.require_application(&*state, APPLICATION).await?;
    forms_page(
        state.as_ref(),
        &viewer,
        &engine,
        "all",
        query.as_deref(),
        &uri,
    )
    .await
}

/// `GET /transactions/editengine/{engineKey}/query/{key}/`: a builtin
/// query of its forms.
pub(crate) async fn forms_query<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path((engine, key)): Path<(String, String)>,
    RawQuery(query): RawQuery,
    uri: Uri,
) -> Result<Page<SystemPage>, PageError> {
    viewer.require_application(&*state, APPLICATION).await?;
    forms_page(
        state.as_ref(),
        &viewer,
        &engine,
        &key,
        query.as_deref(),
        &uri,
    )
    .await
}

/// `GET /transactions/editengine/query/{key}/`.
pub(crate) async fn engines_query<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path(key): Path<String>,
    RawQuery(query): RawQuery,
    uri: Uri,
) -> Result<Page<SystemPage>, PageError> {
    viewer.require_application(&*state, APPLICATION).await?;
    if key != "all" {
        return Err(PageError::Fallback("a saved search query"));
    }
    engines_page(state.as_ref(), &viewer, query.as_deref(), &uri).await
}

/// A `search_editengineconfiguration`, or the engine's builtin form.
struct Form {
    id: Option<i64>,
    builtin_key: Option<String>,
    name: String,
    is_default: bool,
    is_edit: bool,
    is_disabled: bool,
}

impl Form {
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
}

/// The forms of `engine` the viewer can see: the saved ones, newest
/// first, then the builtin one unless it was saved
/// (`PhabricatorEditEngineConfigurationQuery`). Forms follow their view
/// policy, and the application's editors see them all.
async fn load_forms<S: WebState>(
    state: &S,
    viewer: &WebUser,
    engine: &Engine,
    can_edit: bool,
) -> Result<Vec<Form>, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT id, phid, builtinKey, name, viewPolicy, isDefault, isEdit, isDisabled, subtype \
         FROM {} WHERE engineKey = ? ORDER BY id DESC",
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
        if rows::text(row, "subtype")? != "default" {
            return Err(PageError::Fallback("a form with a subtype"));
        }
        subjects.push(
            PolicySubject::new(Some(Phid::new(rows::text(row, "phid")?)), ObjectKind::Other)
                .with_policy(Capability::VIEW, rows::text(row, "viewPolicy")?),
        );
        forms.push(Form {
            id: Some(rows::int(row, "id")?),
            builtin_key: rows::opt_text(row, "builtinKey")?,
            name: rows::opt_text(row, "name")?.unwrap_or_default(),
            is_default: rows::flag(row, "isDefault")?,
            is_edit: rows::flag(row, "isEdit")?,
            is_disabled: rows::flag(row, "isDisabled")?,
        });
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
    // `getBuiltinEngineConfigurations()`: the most open view policy.
    if !saved_default {
        forms.push(Form {
            id: None,
            builtin_key: Some("default".to_owned()),
            name: engine.create_text.to_owned(),
            is_default: true,
            is_edit: true,
            is_disabled: false,
        });
    }
    Ok(forms)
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
