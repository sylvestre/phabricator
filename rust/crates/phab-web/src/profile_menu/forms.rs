//! The item forms (`PhabricatorProfileMenuEditEngine`): `new/<mode>/<type>/`
//! creates an item (`buildItemNewContent()`), `builtin/<item>/` saves a
//! builtin item for the first time (`buildItemBuiltinContent()`, which
//! sends stored builtin items to `edit/`), and `edit/<id>/` edits a stored
//! item (`buildItemEditContent()`). The GET pages are the Rust forms
//! (PHP's, byte for byte, in the Phabricator style: [`form_page`]); the
//! posts write as `PhabricatorEditEngine::buildEditResponse()` makes
//! `PhabricatorProfileMenuEditor` write ([`menu::save_form()`]): one
//! `profilepanel.property` transaction per field of the item type
//! (`buildEditEngineFields()`), with a web content source.
//!
//! Ported item types: links, dividers, labels, dashboards, projects,
//! applications and motivators (home menus), and the builtin items whose
//! only field is their name.
//! Posts of the form as PHP's dialog (workflow requests, which the
//! configure page's "Add New Menu Item..." actions make) are answered
//! with PHP's JSON ([`workflow`]); the dialog itself is PHP's.
//!
//! Form items (`editengine`) show their form, and PHP's errors for a form
//! left empty or whose engine this install lacks ("Unknown Object (????)"
//! tokens); they save forms of the configurable engines (the revision,
//! event, form, file and project forms the viewer sees). Tokens of real
//! forms, and forms of the other engines, are PHP's.
//!
//! Left to PHP (`421`, before writing): other item types (user profile
//! items), form items naming forms of engines which aren't configurable, the
//! form of an item naming a real form (its token), the form's dialog, Quicksand
//! requests, posts
//! without a valid CSRF token or which aren't edit form posts, forms with
//! parameters, read-only installs, installs with configured menu item
//! forms, the Phabricator form of item types with datasource fields, and
//! the validation errors PHP shows on the form in the modern style or in
//! its dialog, or about objects (a dashboard, project or application left
//! empty or which the viewer can't see). In the Phabricator style, the
//! errors of links and labels (a name or URI left empty, a URI PHP
//! doesn't take) show the form again, as PHP does.

use std::sync::Arc;

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::{IntoResponse, Response};
use phab_app_dashboard::menu::{self, MenuItem, Mode};
use phab_app_dashboard::storage as dashboards;
use phab_app_project::{policy as project_policy, storage as projects};
use phab_core::{Phid, php};
use phab_db::editor::WEB_SOURCE;
use serde_json::Value;

use super::configure::{custom_or_global, redirect};
use super::writes::{navigation_resources, not_found_loading_navigation, require_writes, select};
use super::{Engine, MenuRef, Owner, form_page, resolve};
use crate::error::PageError;
use crate::login::request::{LoginRequest, is_valid_uri_for_link};
use crate::phui::form::Token;
use crate::response::Page;
use crate::shell::Shell;
use crate::state::WebState;
use crate::style::Style;
use crate::system::catalog;
use crate::viewer::WebUser;
use crate::{edit_engines, harbormaster, project_edit, workflow};

/// `PhabricatorProfileMenuEditEngine::ENGINECONST`.
const ENGINE_KEY: &str = "search.profilemenu";
/// `PhabricatorProfileMenuItemIconSet`: keys and labels.
const ICONS: [(&str, &str); 9] = [
    ("link", "Link"),
    ("maniphest", "Maniphest"),
    ("feed", "Feed"),
    ("phriction", "Phriction"),
    ("conpherence", "Conpherence"),
    ("differential", "Differential"),
    ("diffusion", "Diffusion"),
    ("calendar", "Calendar"),
    ("create", "Create"),
];

/// What a field holds and how PHP reads it from the post.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    /// `PhabricatorTextEditField`: a string.
    Text,
    /// `PhabricatorIconSetEditField`: a string.
    Icon,
    /// `PhabricatorDatasourceEditField` with `setSingleValue()` of
    /// dashboards, projects or applications: a list of PHIDs, of which the
    /// first is the value.
    Dashboard,
    Project,
    Application,
    /// `PhabricatorDatasourceEditField` of forms
    /// (`PhabricatorEditEngineDatasource`): a list of full form keys
    /// (`<engine>/<form>`), of which the first is the value.
    Form,
    /// `PhabricatorSelectEditField` without a value (the motivator's
    /// source): a string, whose default is null.
    Select,
}

/// A field of an item type (`buildEditEngineFields()`).
#[derive(Debug, Clone, Copy)]
pub(super) struct Field {
    pub(super) key: &'static str,
    pub(super) label: &'static str,
    pub(super) kind: Kind,
    pub(super) required: bool,
    pub(super) placeholder: Option<&'static str>,
}

const fn field(key: &'static str, label: &'static str, kind: Kind) -> Field {
    Field {
        key,
        label,
        kind,
        required: false,
        placeholder: None,
    }
}

const fn required(key: &'static str, label: &'static str, kind: Kind) -> Field {
    Field {
        required: true,
        ..field(key, label, kind)
    }
}

/// The name field of builtin items, with their default name.
const fn name(default: &'static str) -> Field {
    Field {
        placeholder: Some(default),
        ..field("name", "Name", Kind::Text)
    }
}

/// The text of the divider's instructions (`PhabricatorInstructionsEditField`).
pub(super) const DIVIDER_INSTRUCTIONS: &str = "This is a visual divider which you can use to separate \
                                    sections in the menu. It does not have any configurable \
                                    options.";

/// The text of the motivator's instructions.
pub(super) const MOTIVATOR_INSTRUCTIONS: &str = "Motivate your team with inspirational quotes from great \
                                      minds. This menu item shows a new quote every day.";

/// The fields of an item type; `None` for types not ported. The
/// divider's instructions field makes a transaction without key nor
/// value, which never has an effect.
fn fields_of(menu_item_key: &str) -> Option<Vec<Field>> {
    Some(match menu_item_key {
        menu::LINK => vec![
            required("name", "Name", Kind::Text),
            required("uri", "URI", Kind::Text),
            field("tooltip", "Tooltip", Kind::Text),
            field("icon", "Icon", Kind::Icon),
        ],
        menu::DIVIDER | "project.picture" => Vec::new(),
        menu::LABEL => vec![required("name", "Name", Kind::Text)],
        "motivator" => vec![field("source", "Source", Kind::Select)],
        menu::DASHBOARD => vec![
            required("dashboardPHID", "Dashboard", Kind::Dashboard),
            field("name", "Name", Kind::Text),
        ],
        "project" => vec![
            required("project", "Project", Kind::Project),
            field("name", "Name", Kind::Text),
        ],
        "application" => vec![
            required("application", "Application", Kind::Application),
            field("name", "Name", Kind::Text),
        ],
        "editengine" => vec![
            required("formKey", "Form", Kind::Form),
            field("name", "Name", Kind::Text),
        ],
        "home.dashboard" => vec![name("Home")],
        "home.launcher.menu" => vec![name("More Applications")],
        menu::MANAGE_MENU => vec![name("Edit Menu")],
        menu::MANAGE_PORTAL => vec![name("Manage Portal")],
        "project.details" => vec![name("Project Details")],
        "project.members" => vec![name("Members")],
        "project.subprojects" => vec![name("Subprojects")],
        "project.manage" => vec![name("Manage")],
        _ => return None,
    })
}

/// `getMenuItemProperty()` as the form shows it: a string, or the first
/// PHID of a datasource field.
fn shown_value(item: &MenuItem, field: &Field) -> String {
    match item.properties.get(field.key) {
        Some(Value::String(value)) => value.clone(),
        Some(Value::Number(number)) => number.to_string(),
        // `getLinkIcon()`.
        _ if field.kind == Kind::Icon => "link".to_owned(),
        _ => String::new(),
    }
}

/// The value `getValueForTransaction()` gives before the form is read:
/// the stored property, the icon's default (`getLinkIcon()`), or null
/// (always, for the select fields which take no value).
fn initial_value(item: &MenuItem, field: &Field) -> Value {
    if field.kind == Kind::Select {
        return Value::Null;
    }
    match item.properties.get(field.key) {
        Some(value) if !value.is_null() => value.clone(),
        _ if field.kind == Kind::Icon => Value::String("link".to_owned()),
        _ => Value::Null,
    }
}

/// A field as the template shows it.
pub(crate) struct ShownField {
    key: &'static str,
    label: &'static str,
    value: String,
    /// PHP's short message of the field's error.
    error: Option<&'static str>,
    placeholder: Option<&'static str>,
    required: bool,
    /// The icons of an icon field; empty for text inputs.
    icons: Vec<(&'static str, &'static str)>,
    hint: Option<&'static str>,
}

#[derive(Template)]
#[template(path = "profile_menu_item_edit.html")]
pub(crate) struct ItemFormPage {
    shell: Shell,
    title: String,
    action: String,
    instructions: Option<&'static str>,
    fields: Vec<ShownField>,
    /// PHP's validation errors of a refused post.
    errors: Vec<String>,
    submit: &'static str,
    cancel: String,
}

/// What a form edits.
enum Target {
    /// `new/`: a new item of the mode.
    New,
    /// `builtin/`: a builtin item, saved for the first time.
    Builtin,
    /// `edit/`: a stored item, with its display name.
    Edit(String),
}

impl Target {
    /// What the Phabricator form edits.
    fn kept(&self) -> form_page::Kept<'_> {
        match self {
            Self::New => form_page::Kept::New,
            Self::Builtin => form_page::Kept::Builtin,
            Self::Edit(name) => form_page::Kept::Edit(name),
        }
    }
}

/// The PHIDs `readValueFromSubmit()` reads for a datasource field
/// (`AphrontPHIDListHTTPParameterType`: `getArr()`, else `getStrList()`).
fn posted_list(request: &LoginRequest, key: &str) -> Vec<String> {
    let array = request.array(key);
    if array.is_empty() {
        request
            .str(key)
            .map(project_edit::str_list)
            .unwrap_or_default()
    } else {
        array.into_iter().map(|(_, value)| value).collect()
    }
}

/// The value `readValueFromSubmit()` reads for a field.
fn posted(request: &LoginRequest, field: &Field) -> Value {
    match field.kind {
        Kind::Text | Kind::Icon | Kind::Select => request
            .str(field.key)
            .map_or(Value::Null, |value| Value::String(value.to_owned())),
        Kind::Dashboard | Kind::Project | Kind::Application | Kind::Form => {
            // `getValueForTransaction()` takes the first.
            posted_list(request, field.key)
                .into_iter()
                .next()
                .map_or(Value::Null, Value::String)
        }
    }
}

/// The token of an object of a datasource field
/// (`PhabricatorTypeaheadTokenView::newFromHandle()`): its handle's full
/// name, token icon and tag color.
fn object_token(key: &str, name: String, icon: &str, color: &str) -> Token {
    Token {
        key: key.to_owned(),
        value: name,
        icon: Some(icon.to_owned()),
        color: Some(color.to_owned()),
        kind: "object",
    }
}

/// The token of an object the viewer can't see (a policy filtered handle:
/// "Restricted <type>", `fa-lock`, the `disabled` color), or one which
/// doesn't exist ("Unknown Object (<type>)", the type's icon, blue).
fn hidden_token(key: &str, type_name: &str, type_icon: &str, exists: bool) -> Token {
    if exists {
        object_token(
            key,
            format!("Restricted {type_name}"),
            "fa-lock",
            "disabled",
        )
    } else {
        object_token(
            key,
            format!("Unknown Object ({type_name})"),
            type_icon,
            "blue",
        )
    }
}

/// The tokens of the values of a datasource field (`renderTokens()`).
/// Values which aren't PHIDs of the field's type (functions, other
/// objects) are left to PHP.
async fn field_tokens<S: WebState>(
    state: &S,
    viewer: &WebUser,
    kind: Kind,
    values: &[String],
) -> Result<Vec<Token>, PageError> {
    let prefix = match kind {
        Kind::Dashboard => "PHID-DSHB-",
        Kind::Project => "PHID-PROJ-",
        Kind::Application => "PHID-APPS-",
        Kind::Form => return form_tokens(state, viewer, values).await,
        Kind::Text | Kind::Icon | Kind::Select => return Ok(Vec::new()),
    };
    if values
        .iter()
        .any(|value| value.len() <= prefix.len() || !value.starts_with(prefix))
    {
        return Err(PageError::Fallback("tokens Rust can't describe"));
    }
    let database = state.database();
    let as_viewer = viewer.user.viewer();
    let phids: Vec<Phid> = values.iter().map(Phid::new).collect();
    let mut tokens = Vec::new();
    match kind {
        Kind::Dashboard => {
            let found = dashboards::load_dashboards(database, &phids).await?;
            let exists: Vec<Phid> = found.iter().map(|row| row.phid.clone()).collect();
            let visible =
                dashboards::visible(database, state.config(), &as_viewer, found, state.now())
                    .await
                    .map_err(harbormaster::internal)?;
            for (value, phid) in values.iter().zip(&phids) {
                tokens.push(match visible.iter().find(|row| row.phid == *phid) {
                    // The dashboard's handle has its name and the type's
                    // icon (the application's).
                    Some(row) => object_token(value, row.name.clone(), "fa-dashboard", "blue"),
                    None => hidden_token(value, "Dashboard", "fa-dashboard", exists.contains(phid)),
                });
            }
        }
        Kind::Project => {
            let found = projects::load_by_phid(database, &phids).await?;
            let exists: Vec<Phid> = found.iter().map(|row| row.phid.clone()).collect();
            let (visible, _) = project_policy::visible_projects(
                database,
                state.config(),
                &as_viewer,
                found,
                state.now(),
            )
            .await
            .map_err(harbormaster::internal)?;
            for (value, phid) in values.iter().zip(&phids) {
                tokens.push(if visible.iter().any(|row| row.phid == *phid) {
                    let mut token = crate::revision_edit_page::tokens(
                        state,
                        viewer,
                        std::slice::from_ref(value),
                    )
                    .await?;
                    token.pop().ok_or(PageError::Fallback("project tokens"))?
                } else {
                    hidden_token(
                        value,
                        "Project",
                        "fa-briefcase bluegrey",
                        exists.contains(phid),
                    )
                });
            }
        }
        Kind::Application => {
            for value in values {
                let Some(application) = value.strip_prefix(prefix).and_then(catalog::application)
                else {
                    // A class PHP doesn't have (Mozilla's install lacks
                    // Diviner and Pholio, which the dump's home menu
                    // names): its handle is unknown.
                    tokens.push(object_token(
                        value,
                        "Unknown Object (Application)".to_owned(),
                        "fa-globe",
                        "blue",
                    ));
                    continue;
                };
                let visible = viewer
                    .can_view_applications(state, &[application.class.as_str()])
                    .await?
                    .first()
                    .copied()
                    .unwrap_or(false);
                if !visible {
                    return Err(PageError::Fallback(
                        "tokens of applications the viewer can't see",
                    ));
                }
                let icon = application.icon.as_deref().unwrap_or("fa-globe");
                tokens.push(object_token(value, application.name.clone(), icon, "blue"));
            }
        }
        Kind::Form | Kind::Text | Kind::Icon | Kind::Select => {}
    }
    Ok(tokens)
}

/// The engine keys of every `PhabricatorEditEngine` (`ENGINECONST`), in
/// this install's code (`getAllEditEngines()`), configurable or not.
const EDIT_ENGINE_KEYS: [&str; 34] = [
    "almanac.binding",
    "almanac.binding.property",
    "almanac.device",
    "almanac.device.property",
    "almanac.interface",
    "almanac.namespace",
    "almanac.network",
    "almanac.service",
    "almanac.service.property",
    "application.application",
    "auth.factor.provider",
    "auth.message",
    "calendar.event",
    "calendar.export",
    "calendar.import",
    "dashboard",
    "dashboard.panel",
    "differential.revision",
    "diffusion.commit",
    "diffusion.repository",
    "diffusion.uri",
    "files.file",
    "harbormaster.build",
    "harbormaster.buildable",
    "harbormaster.buildplan",
    "harbormaster.buildstep",
    "herald.webhook",
    "people.user",
    "portal",
    "projects.project",
    "repository.identity",
    "search.profilemenu",
    "settings.settings",
    "transactions.editengine.config",
];

/// Whether the full form key `value` names a form the viewer sees
/// (`PhabricatorEditEngineConfigurationQuery` with the key's engine and
/// identifier). Keys of engines this install doesn't have name no form;
/// the forms of the configurable engines are loaded as PHP's query loads
/// them (builtin and stored forms, the applications installed for the
/// viewer, the forms' view policies: [`edit_engines::viewer_sees_form()`]).
/// The forms of other real engines are PHP's. A key without `/` is PHP's
/// warning (`splitFullKey()`'s missing form key), and PHIDs and functions
/// render as other tokens.
async fn has_form<S: WebState>(
    state: &S,
    viewer: &WebUser,
    value: &str,
) -> Result<bool, PageError> {
    let Some((engine_key, identifier)) = split_form_key(value)? else {
        return Ok(false);
    };
    edit_engines::viewer_sees_form(state, viewer, engine_key, identifier)
        .await?
        .ok_or(PageError::Fallback("forms of edit engines"))
}

/// The engine and form identifier of a form key, `None` for an engine
/// which doesn't exist (no form). See [`has_form()`].
fn split_form_key(value: &str) -> Result<Option<(&str, &str)>, PageError> {
    let Some((engine_key, identifier)) = value.split_once('/') else {
        return Err(PageError::Fallback("form keys without a form"));
    };
    if value.starts_with("PHID-") || value.contains('(') {
        return Err(PageError::Fallback("tokens Rust can't describe"));
    }
    Ok(EDIT_ENGINE_KEYS
        .contains(&engine_key)
        .then_some((engine_key, identifier)))
}

/// The tokens of form keys (`PhabricatorEditEngineDatasource`): a form
/// the viewer sees is its result's (`buildResults()`: the form's name, the
/// engine's icon, disabled once archived); a key no form has is rendered
/// from its handle, "Unknown Object (????)" without an icon
/// (`renderTokens()`, once `renderSpecialTokens()` found no form).
async fn form_tokens<S: WebState>(
    state: &S,
    viewer: &WebUser,
    values: &[String],
) -> Result<Vec<Token>, PageError> {
    let mut tokens = Vec::new();
    for value in values {
        // `renderSpecialTokens()`: the datasource's results, keyed by the
        // forms' IDs (builtin keys for builtin forms never saved).
        let Some((engine_key, identifier)) = split_form_key(value)? else {
            tokens.push(unknown_form_token(value));
            continue;
        };
        match edit_engines::form_result(state, viewer, engine_key, identifier)
            .await?
            .ok_or(PageError::Fallback("forms of edit engines"))?
        {
            Some((engine, form)) => tokens.push(Token {
                key: value.clone(),
                value: form.name,
                icon: Some(engine.icon.to_owned()),
                color: None,
                kind: if form.is_disabled { "disabled" } else { "" },
            }),
            None => tokens.push(unknown_form_token(value)),
        }
    }
    Ok(tokens)
}

/// The token of a form key no result has: its handle's,
/// "Unknown Object (????)" without an icon.
fn unknown_form_token(value: &str) -> Token {
    Token {
        key: value.to_owned(),
        value: "Unknown Object (????)".to_owned(),
        icon: None,
        color: Some("blue".to_owned()),
        kind: "object",
    }
}

/// The tokens of dashboards (`PhabricatorDashboardDatasource`), as
/// [`field_tokens()`] renders them.
pub(crate) async fn dashboard_tokens<S: WebState>(
    state: &S,
    viewer: &WebUser,
    values: &[String],
) -> Result<Vec<Token>, PageError> {
    field_tokens(state, viewer, Kind::Dashboard, values).await
}

/// The tokenizers of the datasource fields of `fields`, from the value
/// and initial value of each (`None` for the other fields).
async fn tokenizers<S: WebState>(
    state: &S,
    viewer: &WebUser,
    fields: &[Field],
    lists: Vec<(Vec<String>, Vec<String>)>,
) -> Result<Vec<Option<form_page::Tokenizer>>, PageError> {
    let mut tokenizers = Vec::new();
    for (field, (values, initial)) in fields.iter().zip(lists) {
        tokenizers.push(if form_page::datasource(field.kind).is_some() {
            let tokens = field_tokens(state, viewer, field.kind, &values).await?;
            Some(form_page::Tokenizer { tokens, initial })
        } else {
            None
        });
    }
    Ok(tokenizers)
}

/// `PhabricatorEnv::isValidURIForLink()`.
fn is_valid_link<S: WebState>(state: &S, uri: &str) -> bool {
    is_valid_uri_for_link(state.config(), uri)
}

/// Whether the viewer sees the object a datasource field names
/// (`validateTransactions()` of the item types).
async fn can_see<S: WebState>(
    state: &S,
    viewer: &WebUser,
    kind: Kind,
    phid: &str,
) -> Result<bool, PageError> {
    let database = state.database();
    let as_viewer = viewer.user.viewer();
    let wanted = [Phid::new(phid)];
    Ok(match kind {
        Kind::Dashboard => {
            let found = dashboards::load_dashboards(database, &wanted).await?;
            !dashboards::visible(database, state.config(), &as_viewer, found, state.now())
                .await
                .map_err(harbormaster::internal)?
                .is_empty()
        }
        Kind::Project => {
            let found = projects::load_by_phid(database, &wanted).await?;
            !project_policy::visible_projects(
                database,
                state.config(),
                &as_viewer,
                found,
                state.now(),
            )
            .await
            .map_err(harbormaster::internal)?
            .0
            .is_empty()
        }
        Kind::Application => {
            // Applications Rust doesn't know are PHP's to judge.
            let Some(application) = phid
                .strip_prefix("PHID-APPS-")
                .and_then(catalog::application)
            else {
                return Err(PageError::Fallback("applications not ported"));
            };
            viewer
                .can_view_applications(state, &[application.class.as_str()])
                .await?
                .first()
                .copied()
                .unwrap_or(false)
        }
        Kind::Form => has_form(state, viewer, phid).await?,
        Kind::Text | Kind::Icon | Kind::Select => true,
    })
}

/// One of PHP's validation errors: the field's key, its short message
/// and the message.
type Refusal = (&'static str, &'static str, String);

/// `validateTransactions()` of the item types: what PHP refuses, which
/// PHP explains on the form. The errors of fields which name objects are
/// PHP's to show.
async fn validate<S: WebState>(
    state: &S,
    viewer: &WebUser,
    item: &MenuItem,
    values: &[(Field, Value)],
) -> Result<Vec<Refusal>, PageError> {
    let refused = PageError::Fallback("edits PHP refuses");
    let is_link = item.menu_item_key == menu::LINK;
    let mut errors = Vec::new();
    for (field, new) in values {
        let current = item.properties.get(field.key).unwrap_or(&Value::Null);
        // `isEmptyTransaction()`.
        if field.required && !matches!(new, Value::String(text) if !text.is_empty()) {
            let message = match (item.menu_item_key.as_str(), field.key) {
                (menu::LINK, "name") => "You must choose a link name.",
                (menu::LINK, "uri") => "You must choose a URI to link to.",
                (menu::LABEL, "name") => "You must choose a label name.",
                (menu::DASHBOARD, "dashboardPHID") => "You must choose a dashboard.",
                ("project", "project") => "You must choose a project.",
                ("application", "application") => "You must choose an application.",
                ("editengine", "formKey") => "You must choose a form.",
                _ => return Err(refused),
            };
            errors.push((field.key, "Required", message.to_owned()));
        }
        let Value::String(text) = new else {
            continue;
        };
        // Form keys PHP's query can't read are PHP's, even unchanged.
        if field.kind == Kind::Form && !text.is_empty() {
            has_form(state, viewer, text).await?;
        }
        if !php::is_truthy_str(text) || new == current {
            continue;
        }
        if is_link && field.key == "uri" {
            if !is_valid_link(state, text) {
                errors.push((
                    field.key,
                    "Invalid",
                    format!(
                        "URI \"{text}\" is not a valid link URI. It should be a full, valid URI \
                         beginning with a protocol like \"https://\"."
                    ),
                ));
            }
            continue;
        }
        if let kind @ (Kind::Dashboard | Kind::Project | Kind::Application | Kind::Form) =
            field.kind
            && !can_see(state, viewer, kind, text).await?
        {
            let (type_name, noun) = match kind {
                Kind::Dashboard => ("Dashboard", "dashboard"),
                Kind::Project => ("Project", "project"),
                Kind::Form => ("Form", "form"),
                _ => ("Application", "application"),
            };
            errors.push((
                field.key,
                "Invalid",
                format!(
                    "{type_name} \"{text}\" is not a valid {noun} which you have permission \
                     to see."
                ),
            ));
        }
    }
    Ok(errors)
}

/// The value a field shows: `None` for null.
fn shown(value: Option<&Value>) -> Option<String> {
    match value {
        Some(Value::String(value)) => Some(value.clone()),
        Some(Value::Number(number)) => Some(number.to_string()),
        _ => None,
    }
}

/// Whether forms of this engine are configured in the database: PHP would
/// pick its form among them.
async fn has_configured_forms<S: WebState>(state: &S) -> Result<bool, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT id FROM {} WHERE engineKey = ? LIMIT 1",
        database.table("search", "search_editengineconfiguration")
    );
    Ok(phab_db::sqlx::query(&sql)
        .bind(ENGINE_KEY)
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?
        .is_some())
}

/// The checks of a post of the form: a form post with a valid CSRF
/// token. Workflow posts (the form as PHP's dialog) are answered with
/// JSON; what their answer needs is checked before the
/// form writes.
async fn check_post<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
) -> Result<(), PageError> {
    if !workflow::is_form_post(request) {
        return Err(PageError::Fallback("requests which aren't form posts"));
    }
    if workflow::is_quicksand(request) {
        return Err(PageError::Fallback("a workflow request"));
    }
    workflow::validate_csrf(state, viewer, request)?;
    if workflow::is_ajax(request) {
        workflow::resources(state, viewer, request).await?;
    }
    Ok(())
}

/// The modern form of `item`, which posts to its path: its values, or
/// once posted, the posted values and PHP's errors (each field's short
/// message on its label, the messages above the form).
fn modern_form<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (item, target): (&MenuItem, &Target),
    uri: &Uri,
    fields: &[Field],
    done: String,
    posted: Option<Posted<'_>>,
) -> Response {
    let (posted_values, refusals) = match posted {
        Some((values, refusals)) => (Some(values), refusals),
        None => (None, Vec::new()),
    };
    let (title, submit) = match target {
        Target::New => ("Create Menu Item".to_owned(), "Create Menu Item"),
        Target::Builtin => ("Edit Builtin Item".to_owned(), "Save Changes"),
        Target::Edit(name) => (format!("Edit Menu Item: {name}"), "Save Changes"),
    };
    let shown = fields
        .iter()
        .enumerate()
        .map(|(index, field)| ShownField {
            key: field.key,
            label: field.label,
            value: match posted_values {
                Some(values) => values
                    .get(index)
                    .and_then(|(_, value)| shown(Some(value)))
                    .unwrap_or_default(),
                None => shown_value(item, field),
            },
            error: refusals
                .iter()
                .find_map(|(key, short, _)| (*key == field.key).then_some(*short)),
            placeholder: field.placeholder,
            required: field.required,
            icons: match field.kind {
                Kind::Icon => ICONS.to_vec(),
                Kind::Select => super::motivator::SOURCES.to_vec(),
                _ => Vec::new(),
            },
            hint: match field.kind {
                Kind::Dashboard => Some("The dashboard's PHID (PHID-DSHB-...)."),
                Kind::Project => Some("The project's PHID (PHID-PROJ-...)."),
                Kind::Application => Some("The application's PHID (PHID-APPS-...)."),
                Kind::Form => Some("The form's key (<engine>/<form>)."),
                Kind::Text | Kind::Icon | Kind::Select => None,
            },
        })
        .collect();
    let current = uri.path_and_query().map_or("/", |path| path.as_str());
    Page(ItemFormPage {
        shell: Shell::for_user(state.config(), viewer, &title, current),
        title,
        action: uri.path().to_owned(),
        instructions: match item.menu_item_key.as_str() {
            menu::DIVIDER => Some(DIVIDER_INSTRUCTIONS),
            "motivator" => Some(MOTIVATOR_INSTRUCTIONS),
            _ => None,
        },
        fields: shown,
        errors: refusals
            .into_iter()
            .map(|(_, _, message)| message)
            .collect(),
        submit,
        cancel: done,
    })
    .into_response()
}

/// The posted values of the fields, and PHP's errors about them.
type Posted<'a> = (&'a [(Field, Value)], Vec<Refusal>);

/// The Phabricator form of `item` ([`form_page`]): its values, or once
/// posted, the posted values and PHP's errors.
async fn phabricator_form<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (engine, item, target, mode): (&Engine, &MenuItem, &Target, Option<Mode>),
    (request, action): (&LoginRequest, &str),
    fields: &[Field],
    posted: Option<Posted<'_>>,
) -> Result<Response, PageError> {
    let (values, lists, errors) = match posted {
        None => {
            let values = fields
                .iter()
                .map(|field| match shown(item.properties.get(field.key)) {
                    // `getLinkIcon()`.
                    None if field.kind == Kind::Icon => Some("link".to_owned()),
                    value => value,
                })
                .collect();
            // `setSingleValue()`: the stored PHID, which is also the
            // initial value.
            let mut lists = Vec::new();
            for field in fields {
                let list = match item.properties.get(field.key) {
                    None | Some(Value::Null) => Vec::new(),
                    Some(Value::String(phid)) => vec![phid.clone()],
                    Some(_) if form_page::datasource(field.kind).is_none() => Vec::new(),
                    Some(_) => return Err(PageError::Fallback("unusual menu item properties")),
                };
                lists.push((list.clone(), list));
            }
            (values, lists, None)
        }
        Some((values, errors)) => {
            // The form again with the errors, or PHP's dialog with them
            // (a workflow request); the modern style's are drawn by
            // `modern_form()`, before.
            let icon_missing = values
                .iter()
                .any(|(field, value)| field.kind == Kind::Icon && !value.is_string());
            if icon_missing {
                return Err(PageError::Fallback("edits PHP refuses"));
            }
            let shown = values.iter().map(|(_, value)| shown(Some(value))).collect();
            // The tokenizers show every posted PHID, and the posted
            // initial value (`getInitialValueFromSubmit()`).
            let lists = fields
                .iter()
                .map(|field| {
                    let initial = request
                        .array(&format!("{}.initial", field.key))
                        .into_iter()
                        .map(|(_, value)| value)
                        .collect();
                    (posted_list(request, field.key), initial)
                })
                .collect();
            (shown, lists, Some(errors))
        }
    };
    let shown = form_page::Shown {
        fields,
        values,
        tokenizers: tokenizers(state, viewer, fields, lists).await?,
        instructions: form_page::instructions(&item.menu_item_key),
        errors,
    };
    let form = (engine, mode, target.kept());
    if workflow::is_ajax(request) {
        return form_page::render_dialog(state, viewer, request, form, action, shown).await;
    }
    form_page::render(state, viewer, request.headers(), form, action, shown).await
}

/// The form of `item` (`buildEditResponse()`): the page on GET, the
/// edit on a post, which redirects to the configuration of `mode`.
async fn respond<S: WebState>(
    state: &S,
    viewer: &WebUser,
    engine: &Engine,
    (item, target, mode): (&MenuItem, Target, Option<Mode>),
    (method, uri, headers, body): (Method, Uri, HeaderMap, Bytes),
) -> Result<Response, PageError> {
    let Some(fields) = fields_of(&item.menu_item_key) else {
        return Err(PageError::Fallback("menu item types not ported"));
    };
    if has_configured_forms(state).await? {
        return Err(PageError::Fallback("configured menu item forms"));
    }
    let done = engine.configure_uri(mode);
    let request = LoginRequest::new(method, uri.clone(), headers, &body);
    if !request.is_post() {
        // New objects take their values from the query (`?name=`).
        if uri.query().is_some_and(|query| !query.is_empty()) {
            return Err(PageError::Fallback("edit forms with parameters"));
        }
        if Style::from_headers(request.headers()) == Style::Phabricator {
            let form = (engine, item, &target, mode);
            return phabricator_form(state, viewer, form, (&request, uri.path()), &fields, None)
                .await;
        }
        return Ok(modern_form(
            state,
            viewer,
            (item, &target),
            &uri,
            &fields,
            done,
            None,
        ));
    }
    if workflow::is_ajax(&request) && !workflow::is_form_post(&request) {
        // A workflow request which doesn't submit the form opens it as
        // PHP's dialog; new objects would take their values from its
        // parameters.
        if workflow::is_quicksand(&request) {
            return Err(PageError::Fallback("edit forms with parameters"));
        }
        // `readValueFromRequest()` of a new item's text fields: the
        // parameter's string, when it exists.
        let mut item = item.clone();
        for (key, value) in request.passthrough_parameters() {
            if key == "editEngine" {
                continue;
            }
            let is_text = fields
                .iter()
                .any(|field| field.key == key && field.kind == Kind::Text);
            if !is_text || !matches!(target, Target::New) {
                return Err(PageError::Fallback("edit forms with parameters"));
            }
            item.properties.insert(key, Value::String(value));
        }
        let form = (engine, &item, &target, mode);
        return phabricator_form(state, viewer, form, (&request, uri.path()), &fields, None).await;
    }
    super::writes::in_menu_controller(state, engine, check_post(state, viewer, &request).await)
        .await?;
    if !request.bool("editEngine") {
        // PHP shows the form again.
        return Err(PageError::Fallback("posts which aren't edit form posts"));
    }
    require_writes(state)?;
    let values: Vec<(Field, Value)> = fields
        .iter()
        .map(|field| (*field, posted(&request, field)))
        .collect();
    let errors = validate(state, viewer, item, &values).await?;
    if !errors.is_empty() {
        let posted = Some((values.as_slice(), errors));
        // The modern form again, with the posted values and the errors;
        // nothing was written.
        if Style::from_headers(request.headers()) != Style::Phabricator
            && !workflow::is_ajax(&request)
        {
            let target = (item, &target);
            let response = modern_form(state, viewer, target, &uri, &fields, done, posted);
            return Ok(crate::style::unwritten(response));
        }
        let form = (engine, item, &target, mode);
        return phabricator_form(state, viewer, form, (&request, uri.path()), &fields, posted)
            .await;
    }
    // `core.default`: the posted value is the one the form started with
    // (`$default === getValueForTransaction()`).
    let properties: Vec<(String, Value, bool)> = values
        .into_iter()
        .map(|(field, value)| {
            let is_default = initial_value(item, &field) == value;
            (field.key.to_owned(), value, is_default)
        })
        .collect();
    menu::save_form(
        state.database(),
        item,
        &properties,
        (viewer.user.phid.as_str(), WEB_SOURCE),
        state.now(),
    )
    .await
    .map_err(project_edit::method_error)?;
    let mut request = request;
    request.set_submit_cookie(state.config(), ENGINE_KEY, state.now());
    if workflow::is_ajax(&request) {
        let items = engine.load_items(state, Mode::Combined).await?;
        let resources = workflow::resources(state, viewer, &request).await?;
        let resources = navigation_resources(resources, engine, &items);
        let response = workflow::redirect_in(state, &request, &resources, Some(&done))?;
        return Ok(request.finish(response));
    }
    Ok(request.redirect(state.config(), &done))
}

/// The request parts the form routes read.
type Parts = (Method, Uri, HeaderMap, Bytes);

/// `new/<mode>/<type>/`.
async fn new_item<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (menu, mode, menu_item_key): (MenuRef<'_>, &str, &str),
    parts: Parts,
) -> Result<Response, PageError> {
    let engine = Engine::load(state, viewer, menu).await?;
    let modes = engine.modes();
    // The edit mode and the item's type are checked once the navigation
    // is built.
    let mode = match custom_or_global(mode) {
        Ok(mode) if modes.is_empty() || modes.contains(&mode) => mode,
        Err(error) if modes.is_empty() => return Err(error),
        _ => return Err(not_found_loading_navigation(state, &engine).await),
    };
    // `getAllMenuItems()` and `canAddToObject()`.
    match menu_item_key {
        menu::LINK
        | menu::DIVIDER
        | menu::LABEL
        | menu::DASHBOARD
        | "project"
        | "application"
        | "editengine" => {}
        "motivator" if matches!(engine.owner, Owner::Home) => {}
        _ => return Err(not_found_loading_navigation(state, &engine).await),
    }
    // Without an edit mode, the item is global, and the viewer must edit
    // the object (`requireCapability()`), which they can't.
    if modes.is_empty() {
        return Err(PageError::PolicyDenied);
    }
    // `initializeNewItem()`.
    let item = MenuItem {
        id: None,
        phid: None,
        profile_phid: engine.profile.clone(),
        menu_item_key: menu_item_key.to_owned(),
        builtin_key: None,
        order: None,
        visibility: menu::VISIBLE.to_owned(),
        properties: serde_json::Map::new(),
        custom_phid: (mode == Mode::Custom).then(|| viewer.user.phid.clone()),
        is_head: false,
        is_tail: false,
    };
    respond(
        state,
        viewer,
        &engine,
        (&item, Target::New, Some(mode)),
        parts,
    )
    .await
}

/// `builtin/<item>/`.
async fn builtin_item<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (menu, identifier): (MenuRef<'_>, &str),
    parts: Parts,
) -> Result<Response, PageError> {
    let (engine, items, index, mode) = select(state, viewer, (menu, identifier)).await?;
    let item = &items[index];
    if let Some(id) = item.id {
        return Ok(redirect(
            state.config(),
            &engine.item_uri(&format!("edit/{id}/")),
        ));
    }
    if !engine.can_edit_item(viewer, item) {
        return Err(PageError::PolicyDenied);
    }
    respond(state, viewer, &engine, (item, Target::Builtin, mode), parts).await
}

/// `edit/<id>/`.
async fn edit_item<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (menu, id): (MenuRef<'_>, &str),
    parts: Parts,
) -> Result<Response, PageError> {
    // The route takes digits; `0` names no item, and PHP refuses to edit
    // without an ID (or finds no item 0).
    if id.is_empty() || !id.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(PageError::NotFound);
    }
    if id.bytes().all(|byte| byte == b'0') {
        Engine::load(state, viewer, menu).await?;
        return Err(PageError::NotFound);
    }
    let (engine, items, index, mode) = match select(state, viewer, (menu, id)).await {
        Ok(selected) => selected,
        // An item of another menu, which PHP loads when the viewer has no
        // edit mode.
        Err(PageError::NotFound) => {
            let engine = Engine::load(state, viewer, menu).await?;
            if engine.modes().is_empty() {
                return Err(PageError::Fallback("items of other menus"));
            }
            // The edit engine's, after the navigation.
            return Err(not_found_loading_navigation(state, &engine).await);
        }
        Err(error) => return Err(error),
    };
    let item = &items[index];
    if item.id.map(|item_id| item_id.to_string()) != Some(id.trim_start_matches('0').to_owned()) {
        return Err(PageError::Fallback("items of other menus"));
    }
    if !engine.can_edit_item(viewer, item) {
        return Err(PageError::PolicyDenied);
    }
    let name = resolve(state, viewer, &engine, &[item])
        .await?
        .remove(0)
        .name;
    respond(
        state,
        viewer,
        &engine,
        (item, Target::Edit(name), mode),
        parts,
    )
    .await
}

/// `/portal/view/{id}/new/{mode}/{type}/`.
pub(crate) async fn new_portal<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path((id, mode, key)): Path<(String, String, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let parts = (method, uri, headers, body);
    new_item(
        state.as_ref(),
        &viewer,
        (MenuRef::Portal(&id), &mode, &key),
        parts,
    )
    .await
}

/// `/project/{id}/item/new/{mode}/{type}/`.
pub(crate) async fn new_project<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path((id, mode, key)): Path<(String, String, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let parts = (method, uri, headers, body);
    new_item(
        state.as_ref(),
        &viewer,
        (MenuRef::Project(&id), &mode, &key),
        parts,
    )
    .await
}

/// `/home/menu/new/{mode}/{type}/`.
#[expect(
    clippy::too_many_arguments,
    reason = "the request's parts and the viewer's style, as axum extracts them"
)]
pub(crate) async fn new_home<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    Path((mode, key)): Path<(String, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    style: Style,
    body: Bytes,
) -> Result<Response, PageError> {
    if viewer.is_anonymous() {
        return visitor_new(state.as_ref(), &viewer, style, (&mode, &key)).await;
    }
    let parts = (method, uri, headers, body);
    new_item(state.as_ref(), &viewer, (MenuRef::Home, &mode, &key), parts).await
}

/// What PHP answers a logged-out visitor of a public install
/// (`wip/logged-out-8`) on the forms of Home's menu and of portals
/// (`wip/dashboards-tail-3`): without an edit mode
/// (`getViewerEditModes()` is empty for them), `getEditModeCustomPHID()`
/// reads an undefined variable, which PHP 8 raises as a `RuntimeException`
/// PHP shows visitors as users, under the menu controller's crumbs. The
/// modern style's is the login page.
fn visitor_exception(
    viewer: &WebUser,
    style: Style,
    engine: &Engine,
) -> Result<Response, PageError> {
    if style != Style::Phabricator {
        viewer.require_logged_in()?;
    }
    let (application, crumbs) = super::writes::chrome_and_crumbs(engine);
    let controller = crate::error_pages::Controller {
        application,
        crumbs,
        required: &[],
        crumb_actions: Vec::new(),
        crumbs_border: false,
    };
    // Raised by the page, whatever the token
    // ([`crate::error_pages::RaisedOnPage`]).
    let mut response = crate::error_pages::Unhandled::raised(
        "RuntimeException",
        "Undefined variable $custom_phid",
        controller,
    )
    .into_response();
    response
        .extensions_mut()
        .insert(crate::error_pages::RaisedOnPage);
    crate::error_pages::shown_to_visitors(Ok(response))
}

/// `new/{mode}/{type}/` of Home's menu for a visitor: the 404 of types
/// `getAllMenuItems()` doesn't have or Home can't take
/// (`canAddToObject()`), otherwise the exception.
async fn visitor_new<S: WebState>(
    state: &S,
    viewer: &WebUser,
    style: Style,
    (mode, menu_item_key): (&str, &str),
) -> Result<Response, PageError> {
    custom_or_global(mode)?;
    if style != Style::Phabricator {
        viewer.require_logged_in()?;
    }
    let engine = Engine::load(state, viewer, MenuRef::Home).await?;
    match menu_item_key {
        menu::LINK
        | menu::DIVIDER
        | menu::LABEL
        | menu::DASHBOARD
        | "project"
        | "application"
        | "editengine"
        | "motivator" => visitor_exception(viewer, style, &engine),
        _ => crate::error_pages::shown_to_visitors(Err(PageError::NotFound)),
    }
}

/// `builtin/<item>/` of Home's menu for a visitor: the 404 of items the
/// menu doesn't have, the redirect to the edit form of a stored one
/// (whose exception is the edit form's). A builtin item not stored yet
/// needs `CAN_EDIT` (a policy exception, PHP's login page): PHP's.
async fn visitor_builtin<S: WebState>(
    state: &S,
    viewer: &WebUser,
    style: Style,
    identifier: &str,
) -> Result<Response, PageError> {
    if style != Style::Phabricator {
        viewer.require_logged_in()?;
    }
    let (engine, items, index, _) = match select(state, viewer, (MenuRef::Home, identifier)).await {
        Ok(selected) => selected,
        Err(PageError::NotFound) => {
            return crate::error_pages::shown_to_visitors(Err(PageError::NotFound));
        }
        Err(error) => return Err(error),
    };
    let Some(id) = items[index].id else {
        return Err(PageError::Fallback("builtin items visitors can't edit"));
    };
    Ok(redirect(
        state.config(),
        &engine.item_uri(&format!("edit/{id}/")),
    ))
}

/// `edit/<id>/` of Home's menu or a portal's for a visitor: the 404 of
/// `0` (`if (!$request->getURIData('id'))`), otherwise the exception,
/// whether an item has the ID or not.
async fn visitor_edit<S: WebState>(
    state: &S,
    viewer: &WebUser,
    style: Style,
    (menu, id): (MenuRef<'_>, &str),
) -> Result<Response, PageError> {
    if id.is_empty() || !id.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(PageError::NotFound);
    }
    if style != Style::Phabricator {
        viewer.require_logged_in()?;
    }
    // A portal no one has: its 404, which PHP shows visitors too.
    let engine = match Engine::load(state, viewer, menu).await {
        Ok(engine) => engine,
        Err(PageError::NotFound) => {
            return crate::error_pages::shown_to_visitors(Err(PageError::NotFound));
        }
        Err(error) => return Err(error),
    };
    if id == "0" {
        return crate::error_pages::shown_to_visitors(Err(PageError::NotFound));
    }
    visitor_exception(viewer, style, &engine)
}

/// `/favorites/menu/new/{mode}/{type}/`.
pub(crate) async fn new_favorites<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path((mode, key)): Path<(String, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let parts = (method, uri, headers, body);
    new_item(
        state.as_ref(),
        &viewer,
        (MenuRef::Favorites, &mode, &key),
        parts,
    )
    .await
}

/// `/portal/view/{id}/builtin/{item}/`.
pub(crate) async fn builtin_portal<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path((id, item)): Path<(String, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let parts = (method, uri, headers, body);
    builtin_item(
        state.as_ref(),
        &viewer,
        (MenuRef::Portal(&id), &item),
        parts,
    )
    .await
}

/// `/project/{id}/item/builtin/{item}/`.
pub(crate) async fn builtin_project<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path((id, item)): Path<(String, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let parts = (method, uri, headers, body);
    builtin_item(
        state.as_ref(),
        &viewer,
        (MenuRef::Project(&id), &item),
        parts,
    )
    .await
}

/// `/home/menu/builtin/{item}/`.
#[expect(
    clippy::too_many_arguments,
    reason = "the request's parts and the viewer's style, as axum extracts them"
)]
pub(crate) async fn builtin_home<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    Path(item): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    style: Style,
    body: Bytes,
) -> Result<Response, PageError> {
    if viewer.is_anonymous() {
        return visitor_builtin(state.as_ref(), &viewer, style, &item).await;
    }
    let parts = (method, uri, headers, body);
    builtin_item(state.as_ref(), &viewer, (MenuRef::Home, &item), parts).await
}

/// `/favorites/menu/builtin/{item}/`.
pub(crate) async fn builtin_favorites<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path(item): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let parts = (method, uri, headers, body);
    builtin_item(state.as_ref(), &viewer, (MenuRef::Favorites, &item), parts).await
}

/// `/portal/view/{id}/edit/{item}/`.
#[expect(
    clippy::too_many_arguments,
    reason = "the request's parts and the viewer's style, as axum extracts them"
)]
pub(crate) async fn edit_portal<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    Path((id, item)): Path<(String, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    style: Style,
    body: Bytes,
) -> Result<Response, PageError> {
    if viewer.is_anonymous() {
        return visitor_edit(
            state.as_ref(),
            &viewer,
            style,
            (MenuRef::Portal(&id), &item),
        )
        .await;
    }
    let parts = (method, uri, headers, body);
    edit_item(
        state.as_ref(),
        &viewer,
        (MenuRef::Portal(&id), &item),
        parts,
    )
    .await
}

/// `/project/{id}/item/edit/{item}/`.
pub(crate) async fn edit_project<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path((id, item)): Path<(String, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let parts = (method, uri, headers, body);
    edit_item(
        state.as_ref(),
        &viewer,
        (MenuRef::Project(&id), &item),
        parts,
    )
    .await
}

/// `/home/menu/edit/{item}/`.
#[expect(
    clippy::too_many_arguments,
    reason = "the request's parts and the viewer's style, as axum extracts them"
)]
pub(crate) async fn edit_home<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    Path(item): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    style: Style,
    body: Bytes,
) -> Result<Response, PageError> {
    if viewer.is_anonymous() {
        return visitor_edit(state.as_ref(), &viewer, style, (MenuRef::Home, &item)).await;
    }
    let parts = (method, uri, headers, body);
    edit_item(state.as_ref(), &viewer, (MenuRef::Home, &item), parts).await
}

/// `/favorites/menu/edit/{item}/`.
pub(crate) async fn edit_favorites<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path(item): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let parts = (method, uri, headers, body);
    edit_item(state.as_ref(), &viewer, (MenuRef::Favorites, &item), parts).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ported_types_have_fields() {
        let keys = |key: &str| -> Vec<&str> {
            fields_of(key)
                .unwrap()
                .iter()
                .map(|field| field.key)
                .collect()
        };
        assert_eq!(keys(menu::LINK), ["name", "uri", "tooltip", "icon"]);
        assert_eq!(keys(menu::DASHBOARD), ["dashboardPHID", "name"]);
        assert_eq!(keys(menu::DIVIDER), [] as [&str; 0]);
        assert_eq!(keys("editengine"), ["formKey", "name"]);
        assert_eq!(keys("motivator"), ["source"]);
    }

    #[test]
    fn only_forms_of_missing_engines_are_judged() {
        assert_eq!(split_form_key("maniphest.task/default").unwrap(), None);
        assert_eq!(
            split_form_key("differential.revision/default").unwrap(),
            Some(("differential.revision", "default"))
        );
        assert!(split_form_key("nothing").is_err());
        assert!(split_form_key("PHID-XXXX-a/b").is_err());
    }
}
