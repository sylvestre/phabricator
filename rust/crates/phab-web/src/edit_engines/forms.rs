//! The pages which manage the forms of an edit engine
//! (`PhabricatorEditEngineConfiguration*Controller`), for the engines of
//! [`ENGINES`]: the edit form of a form (`edit/[<id>/]`, the name, the
//! preamble and an unchanged view policy, through
//! `PhabricatorEditEngineConfigurationEditEngine`), the dialogs which
//! toggle a flag (`disable/`, `defaultcreate/`, `defaultedit/`), make the
//! builtin form editable (`save/`) or save the order of the forms
//! (`sort/{create|edit}/`), and the posts saving the order of the fields
//! (`reorder/`) and their locks (`lock/`), and the subtype of project
//! forms (`subtype/`, its dialog in the Phabricator style). The posts
//! write as PHP's
//! controllers make the editor write ([`editor`]), with a web content
//! source.
//!
//! Left to PHP (`421`, before writing): the dialogs of `reorder/` and
//! `lock/` and the whole of `defaults/`, which build every field of the
//! engine, configured project subtypes, engines not ported (and the edit
//! forms of engines whose create policy isn't the application's or the
//! users'), workflow (Ajax) requests, invalid CSRF tokens, forms of the
//! form engine configured in the database, view policy changes, preambles
//! which may mention objects or embed files, PHP's validation errors and
//! forms PHP would read otherwise.

use std::sync::Arc;

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::{IntoResponse, Response};
use phab_db::editor::WEB_SOURCE;
use serde_json::Value;

use super::editor::{self, Change};
use super::{APPLICATION, ENGINES, Engine, FORM_COLUMNS, Form, load_forms};
use crate::error::PageError;
use crate::login::request::LoginRequest;
use crate::phui::Resources;
use crate::phui::form::Control;
use crate::phui::views::{self, Crumb, LazyHtml};
use crate::project_edit::{self, PolicyField};
use crate::response::Page;
use crate::shell::Shell;
use crate::state::WebState;
use crate::style::Style;
use crate::viewer::WebUser;
use crate::{harbormaster, system, web_edit};

/// `PhabricatorEditEngineConfigurationEditEngine::ENGINECONST`.
const CONFIG_ENGINE: &str = "transactions.editengine.config";
/// `PhabricatorCookies::COOKIE_SUBMIT`.
const SUBMIT_COOKIE: &str = "phfrm";

/// The request parts the routes read.
type Parts = (Method, Uri, HeaderMap, Bytes);

/// The engine a route names, if the viewer may use its application
/// (`PhabricatorEditEngineQuery`): PHP finds no form of the others.
async fn engine<S: WebState>(
    state: &S,
    viewer: &WebUser,
    key: &str,
) -> Result<&'static Engine, PageError> {
    viewer.require_application(state, APPLICATION).await?;
    let engine = ENGINES
        .iter()
        .find(|engine| engine.key == key)
        .ok_or(PageError::Fallback("an edit engine not ported"))?;
    if !harbormaster::can_use(state, viewer, engine.application).await? {
        return Err(PageError::NotFound);
    }
    Ok(engine)
}

/// Whether the viewer may edit the forms of `engine`: its application's
/// `CAN_EDIT`.
async fn can_edit<S: WebState>(
    state: &S,
    viewer: &WebUser,
    engine: &Engine,
) -> Result<bool, PageError> {
    let application = system::catalog::application(engine.application)
        .ok_or(PageError::Fallback("an application not ported"))?;
    system::policy::can_edit_application(state, viewer, application).await
}

/// The form `key` names (an ID or a builtin key) with the capabilities
/// the query requires: 404 when there is none, PHP's policy exception
/// when the viewer can't see it or, with `need_edit`, edit it.
async fn load_form<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (engine, key): (&Engine, &str),
    need_edit: bool,
) -> Result<Form, PageError> {
    let can_edit = can_edit(state, viewer, engine).await?;
    let matches = |form: &Form| {
        form.builtin_key.as_deref() == Some(key) || form.id.is_some_and(|id| id.to_string() == key)
    };
    let all = load_forms(state, viewer, engine, true).await?;
    let mut found: Vec<Form> = all.into_iter().filter(matches).collect();
    if found.len() > 1 {
        return Err(PageError::Fallback("several forms of one key"));
    }
    let form = found.pop().ok_or(PageError::NotFound)?;
    let visible = load_forms(state, viewer, engine, can_edit)
        .await?
        .iter()
        .any(|visible| visible.identifier() == form.identifier());
    if !visible || (need_edit && !can_edit) {
        return Err(PageError::PolicyDenied);
    }
    Ok(form)
}

/// A transaction of a saved form, for its change details.
pub(crate) struct FormTransaction {
    pub(crate) transaction_type: String,
    pub(crate) old_value: Value,
    pub(crate) new_value: Value,
    /// The form's page and name (its handle's).
    pub(crate) form_uri: String,
    pub(crate) form_name: String,
}

/// The transaction `phid` of a form the viewer sees
/// (`PhabricatorEditEngineConfigurationTransactionQuery`): 404 when there
/// is none; forms or transactions the viewer can't see go to PHP.
pub(crate) async fn form_transaction<S: WebState>(
    state: &S,
    viewer: &WebUser,
    phid: &str,
) -> Result<FormTransaction, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT objectPHID, viewPolicy, transactionType, oldValue, newValue FROM {} \
         WHERE phid = ?",
        database.table("search", "search_editengineconfigurationtransaction")
    );
    let row = phab_db::sqlx::query(&sql)
        .bind(phid)
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?
        .ok_or(PageError::NotFound)?;
    let object = phab_db::rows::text(&row, "objectPHID")?;
    let sql = format!(
        "SELECT {FORM_COLUMNS} FROM {} WHERE phid = ?",
        database.table("search", "search_editengineconfiguration")
    );
    let found = phab_db::sqlx::query(&sql)
        .bind(&object)
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?
        .ok_or(PageError::NotFound)?;
    let found = Form::from_row(&found)?;
    let refused = |error: PageError| match error {
        PageError::NotFound | PageError::PolicyDenied => {
            PageError::Fallback("forms the viewer can't see")
        }
        other => other,
    };
    let engine = engine(state, viewer, &found.engine_key)
        .await
        .map_err(refused)?;
    let form = load_form(state, viewer, (engine, &found.identifier()), false)
        .await
        .map_err(refused)?;
    if !crate::transactions::can_view_transaction(
        state,
        viewer,
        phid,
        &phab_db::rows::text(&row, "viewPolicy")?,
    )
    .await?
    {
        return Err(PageError::Fallback("transactions the viewer can't see"));
    }
    Ok(FormTransaction {
        transaction_type: phab_db::rows::text(&row, "transactionType")?,
        old_value: phab_db::rows::json(&row, "oldValue")?,
        new_value: phab_db::rows::json(&row, "newValue")?,
        form_uri: view_uri(engine, &form.identifier()),
        form_name: form.name,
    })
}

/// Writes are PHP's on read-only installs.
fn require_writes<S: WebState>(state: &S) -> Result<(), PageError> {
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    Ok(())
}

/// Runs the editor on `form`.
async fn apply<S: WebState>(
    state: &S,
    viewer: &WebUser,
    form: &Form,
    (changes, create): (&[Change], bool),
) -> Result<i64, PageError> {
    require_writes(state)?;
    editor::apply(
        state.database(),
        form,
        (changes, create),
        (viewer.user.phid.as_str(), WEB_SOURCE),
        state.now(),
    )
    .await
    .map_err(project_edit::method_error)
}

/// `isFormPost()` with a valid CSRF token, which PHP's dialogs make;
/// workflow requests are PHP's.
fn check_post<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
) -> Result<(), PageError> {
    web_edit::check_form_post(state, viewer, request)
}

/// The page of a form (`getURI()`).
fn view_uri(engine: &Engine, key: &str) -> String {
    format!("/transactions/editengine/{}/view/{key}/", engine.key)
}

/// The dialogs which flip a flag of a form.
#[derive(Clone, Copy)]
enum Toggle {
    /// `PhabricatorEditEngineConfigurationDisableController`.
    Disable,
    /// `PhabricatorEditEngineConfigurationDefaultCreateController`.
    DefaultCreate,
    /// `PhabricatorEditEngineConfigurationIsEditController`.
    IsEdit,
}

type Dialog = (&'static str, &'static str, &'static str);

impl Toggle {
    /// The flag and the dialog when it is set, then unset.
    fn flag(self, form: &Form) -> (bool, Dialog, Dialog) {
        match self {
            Self::Disable => (
                form.is_disabled,
                (
                    "Enable Form",
                    "Enable this form? Users who can see it will be able to use it to create \
                     objects.",
                    "Enable Form",
                ),
                (
                    "Disable Form",
                    "Disable this form? Users will no longer be able to use it.",
                    "Disable Form",
                ),
            ),
            Self::DefaultCreate => (
                form.is_default,
                (
                    "Unmark as Create Form",
                    "Unmark this form as a create form? It will still function properly, but no \
                     longer be reachable directly from the application \"Create\" menu.",
                    "Unmark Form",
                ),
                (
                    "Mark as Create Form",
                    "Mark this form as a create form? It will appear in the application \
                     \"Create\" menus by default.",
                    "Mark Form",
                ),
            ),
            Self::IsEdit => (
                form.is_edit,
                (
                    "Unmark as Edit Form",
                    "Unmark this form as an edit form? It will no longer be able to be used to \
                     edit objects.",
                    "Unmark Form",
                ),
                (
                    "Mark as Edit Form",
                    "Mark this form as an edit form? Users who can view it will be able to use \
                     it to edit objects.",
                    "Mark Form",
                ),
            ),
        }
    }

    fn change(self, value: bool) -> Change {
        match self {
            Self::Disable => Change::Disable(value),
            Self::DefaultCreate => Change::DefaultCreate(value),
            Self::IsEdit => Change::IsEdit(value),
        }
    }
}

async fn toggle<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (engine_key, key, toggle): (&str, &str, Toggle),
    (method, uri, headers, body): Parts,
) -> Result<Response, PageError> {
    let engine = engine(state, viewer, engine_key).await?;
    let form = load_form(state, viewer, (engine, key), true).await?;
    let cancel = view_uri(engine, &form.identifier());
    let (set, when_set, when_unset) = toggle.flag(&form);
    let request = LoginRequest::new(method, uri.clone(), headers, &body);
    if !request.is_post() {
        let (title, paragraph, submit) = if set { when_set } else { when_unset };
        return Ok(project_edit::dialog(
            state,
            viewer,
            &uri,
            (title, vec![paragraph], Some(submit)),
            Vec::new(),
            cancel,
        ));
    }
    check_post(state, viewer, &request)?;
    apply(state, viewer, &form, (&[toggle.change(!set)], false)).await?;
    Ok(request.redirect(state.config(), &cancel))
}

/// `/transactions/editengine/{engineKey}/disable/{key}/`.
pub(crate) async fn disable<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path((engine, key)): Path<(String, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let parts = (method, uri, headers, body);
    toggle(
        state.as_ref(),
        &viewer,
        (&engine, &key, Toggle::Disable),
        parts,
    )
    .await
}

/// `/transactions/editengine/{engineKey}/defaultcreate/{key}/`.
pub(crate) async fn default_create<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path((engine, key)): Path<(String, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let parts = (method, uri, headers, body);
    toggle(
        state.as_ref(),
        &viewer,
        (&engine, &key, Toggle::DefaultCreate),
        parts,
    )
    .await
}

/// `/transactions/editengine/{engineKey}/defaultedit/{key}/`.
pub(crate) async fn default_edit<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path((engine, key)): Path<(String, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let parts = (method, uri, headers, body);
    toggle(
        state.as_ref(),
        &viewer,
        (&engine, &key, Toggle::IsEdit),
        parts,
    )
    .await
}

/// `/transactions/editengine/{engineKey}/save/{key}/`: makes the builtin
/// form editable, saving it without transactions. The query requires
/// only `CAN_VIEW`.
pub(crate) async fn save<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path((engine_key, key)): Path<(String, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    let engine = engine(state, &viewer, &engine_key).await?;
    let form = load_form(state, &viewer, (engine, &key), false).await?;
    let view = view_uri(engine, &form.identifier());
    if form.id.is_some() {
        let already = (
            "Already Editable",
            vec!["This form configuration is already editable.".to_owned()],
            None,
        );
        // Nothing is written: viewers in the Phabricator style get PHP's.
        return Ok(crate::style::unwritten(
            project_edit::dialog_page(state, &viewer, &uri, already, Vec::new(), view)
                .into_response(),
        ));
    }
    let request = LoginRequest::new(method, uri.clone(), headers, &body);
    if !request.is_post() {
        let content = (
            "Make Builtin Editable",
            vec!["Make this builtin form editable?".to_owned()],
            Some("Make Editable"),
        );
        return Ok(
            project_edit::dialog_page(state, &viewer, &uri, content, Vec::new(), view)
                .into_response(),
        );
    }
    check_post(state, &viewer, &request)?;
    let id = apply(state, &viewer, &form, (&[], false)).await?;
    Ok(request.redirect(state.config(), &view_uri(engine, &id.to_string())))
}

/// `getCreateNewObjectPolicy()` of an engine, which `sort/` requires the
/// viewer to satisfy: the users for revisions, the application's edit
/// policy for the forms of forms; the others are PHP's.
async fn can_edit_engine<S: WebState>(
    state: &S,
    viewer: &WebUser,
    engine: &Engine,
) -> Result<bool, PageError> {
    match engine.key {
        "differential.revision" => Ok(true),
        CONFIG_ENGINE => can_edit(state, viewer, engine).await,
        _ => Err(PageError::Fallback(
            "edit engines with other create policies",
        )),
    }
}

/// `/transactions/editengine/{engineKey}/sort/{edit|create}/`: the
/// create or edit forms in their order; the post saves the posted order
/// (`formOrder`) on every form, each with its own edit, which saves the
/// builtin form too.
pub(crate) async fn sort<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path((engine_key, kind)): Path<(String, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    let is_create = match kind.as_str() {
        "create" => true,
        "edit" => false,
        _ => return Err(PageError::NotFound),
    };
    let engine = engine(state, &viewer, &engine_key).await?;
    if !can_edit_engine(state, &viewer, engine).await? {
        return Err(PageError::PolicyDenied);
    }
    let can_edit = can_edit(state, &viewer, engine).await?;
    let mut forms: Vec<Form> = load_forms(state, &viewer, engine, can_edit)
        .await?
        .into_iter()
        .filter(|form| {
            if is_create {
                form.is_default
            } else {
                form.is_edit
            }
        })
        .collect();
    if !forms.is_empty() && !can_edit {
        return Err(PageError::PolicyDenied);
    }
    // `msort()` is stable.
    forms.sort_by_key(|form| {
        form.sort_key(if is_create {
            form.create_order
        } else {
            form.edit_order
        })
    });
    let cancel = format!("/transactions/editengine/{}/", engine.key);
    let request = LoginRequest::new(method, uri.clone(), headers, &body);
    if !request.is_post() {
        let (title, note) = if is_create {
            (
                "Reorder Create Forms",
                "Drag and drop fields to change the order in which they appear in the \
                 application \"Create\" menu.",
            )
        } else {
            (
                "Reorder Edit Forms",
                "Drag and drop fields to change their priority for edits. When a user edits an \
                 object, they will be shown the first form in this list that they have \
                 permission to see.",
            )
        };
        let mut paragraphs = vec![note.to_owned()];
        paragraphs.extend(forms.iter().map(|form| form.name.clone()));
        let order: Vec<String> = forms.iter().map(Form::identifier).collect();
        return Ok(project_edit::dialog_page(
            state,
            &viewer,
            &uri,
            (title, paragraphs, Some("Save Changes")),
            vec![("formOrder", order.join(", "))],
            cancel,
        )
        .into_response());
    }
    check_post(state, &viewer, &request)?;
    require_writes(state)?;
    let posted = request
        .str("formOrder")
        .map(project_edit::str_list)
        .unwrap_or_default();
    // `array_select_keys($configs, $form_order) + $configs`.
    let mut ordered: Vec<usize> = Vec::new();
    for key in &posted {
        if let Some(index) = forms.iter().position(|form| form.identifier() == *key)
            && !ordered.contains(&index)
        {
            ordered.push(index);
        }
    }
    let rest: Vec<usize> = (0..forms.len())
        .filter(|index| !ordered.contains(index))
        .collect();
    ordered.extend(rest);
    for (position, index) in ordered.into_iter().enumerate() {
        let order = i64::try_from(position).unwrap_or(i64::MAX - 1) + 1;
        let change = if is_create {
            Change::CreateOrder(order)
        } else {
            Change::EditOrder(order)
        };
        apply(state, &viewer, &forms[index], (&[change], false)).await?;
    }
    Ok(request.redirect(state.config(), &cancel))
}

/// The post of a dialog listing the fields of the engine, whose GET PHP
/// shows (the fields of every engine aren't ported).
async fn field_post<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (engine_key, key): (&str, &str),
    (method, uri, headers, body): Parts,
) -> Result<(Form, String, LoginRequest), PageError> {
    let engine = engine(state, viewer, engine_key).await?;
    let form = load_form(state, viewer, (engine, key), true).await?;
    let request = LoginRequest::new(method, uri, headers, &body);
    if !request.is_post() {
        return Err(PageError::Fallback("the fields of the engine"));
    }
    check_post(state, viewer, &request)?;
    // The route's key, not the form's.
    Ok((form, view_uri(engine, key), request))
}

/// `/transactions/editengine/{engineKey}/reorder/{key}/`: the post saves
/// the order of the fields (`keyOrder`).
pub(crate) async fn reorder<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path((engine_key, key)): Path<(String, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    let parts = (method, uri, headers, body);
    let (form, cancel, request) = field_post(state, &viewer, (&engine_key, &key), parts).await?;
    let order = request
        .str("keyOrder")
        .map(project_edit::str_list)
        .unwrap_or_default();
    apply(state, &viewer, &form, (&[Change::FieldOrder(order)], false)).await?;
    Ok(request.redirect(state.config(), &cancel))
}

/// `/transactions/editengine/{engineKey}/lock/{key}/`: the post saves the
/// locks of the fields (`locks[<field>]`).
pub(crate) async fn lock<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path((engine_key, key)): Path<(String, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    let parts = (method, uri, headers, body);
    let (form, cancel, request) = field_post(state, &viewer, (&engine_key, &key), parts).await?;
    let locks = request.array("locks");
    // PHP's arrays make integer keys of digits, and nest brackets.
    let nested = request
        .passthrough_parameters()
        .iter()
        .filter(|(name, _)| name.starts_with("locks["))
        .count();
    if nested != locks.len()
        || locks
            .iter()
            .any(|(field, _)| field.is_empty() || field.bytes().all(|byte| byte.is_ascii_digit()))
        || locks
            .iter()
            .enumerate()
            .any(|(index, (field, _))| locks[..index].iter().any(|(other, _)| other == field))
    {
        return Err(PageError::Fallback("unusual field locks"));
    }
    apply(state, &viewer, &form, (&[Change::Locks(locks)], false)).await?;
    Ok(request.redirect(state.config(), &cancel))
}

/// `/transactions/editengine/{engineKey}/defaults/{key}/`: its form reads
/// every defaultable field of the engine.
pub(crate) async fn defaults<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path((engine_key, key)): Path<(String, String)>,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    let engine = engine(state, &viewer, &engine_key).await?;
    load_form(state, &viewer, (engine, &key), true).await?;
    Err(PageError::Fallback("the fields of the engine"))
}

/// `/transactions/editengine/{engineKey}/subtype/{key}/`
/// (`PhabricatorEditEngineConfigurationSubtypeController`): only projects
/// have subtypes among the engines ported, and without `projects.subtypes`
/// their map is the builtin one, `default` ("Project"). The post saves
/// the form with its `editengine.config.subtype` transaction, as PHP's
/// editor does (`setContinueOnNoEffect()`: a form saved without
/// transaction when the subtype doesn't change); the dialog renders in the
/// Phabricator style as PHP's, as a page.
///
/// Left to PHP (`421`, before writing): configured subtypes, subtypes
/// which aren't valid (PHP's validation exception, which the controller
/// doesn't catch), workflow (Ajax) requests, invalid CSRF tokens and the
/// dialog in the modern style.
#[expect(
    clippy::too_many_arguments,
    reason = "the request's parts, as axum hands them"
)]
pub(crate) async fn subtype<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path((engine_key, key)): Path<(String, String)>,
    method: Method,
    style: Style,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    let engine = engine(state, &viewer, &engine_key).await?;
    let form = load_form(state, &viewer, (engine, &key), true).await?;
    if engine.key != "projects.project" {
        return Err(PageError::NotFound);
    }
    if state
        .config()
        .value("projects.subtypes")
        .is_some_and(|value| !value.is_null())
    {
        return Err(PageError::Fallback("project subtypes"));
    }
    // `$cancel_uri`: the key of the route, as it is.
    let cancel = format!("/transactions/editengine/{engine_key}/view/{key}/");
    let request = LoginRequest::new(method, uri.clone(), headers.clone(), &body);
    if !request.is_post() {
        if style != Style::Phabricator {
            return Err(PageError::Fallback(
                "the subtype dialog in the modern style",
            ));
        }
        return subtype_dialog(state, &viewer, &headers, (&uri, &form, cancel)).await;
    }
    check_post(state, &viewer, &request)?;
    // `isValidSubtype()` of the builtin map.
    let subtype = request.str("subtype");
    if subtype != Some(DEFAULT_SUBTYPE.0) {
        return Err(PageError::Fallback("subtypes which aren't valid"));
    }
    apply(
        state,
        &viewer,
        &form,
        (&[Change::Subtype(DEFAULT_SUBTYPE.0.to_owned())], false),
    )
    .await?;
    Ok(request.redirect(state.config(), &cancel))
}

/// `PhabricatorProjectEditEngine::newSubtypeMap()` without
/// `projects.subtypes`: its key and name.
const DEFAULT_SUBTYPE: (&str, &str) = ("default", "Project");

/// The dialog of the subtype route, as a page.
async fn subtype_dialog<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    (uri, form, cancel): (&Uri, &Form, String),
) -> Result<Response, PageError> {
    let mut resources = Resources::new(0);
    let instructions = crate::remarkup::render_phui_instructions(
        state,
        &viewer.user.viewer(),
        &mut resources,
        "Choose the object **subtype** that this form should create and edit.",
    )
    .await?;
    let controls = vec![
        Control::Html(crate::phui::div("aphront-form-instructions", &instructions)),
        Control::Select {
            label: "Subtype".to_owned(),
            name: "subtype".to_owned(),
            value: Some(form.subtype.clone()),
            options: vec![(DEFAULT_SUBTYPE.0.to_owned(), DEFAULT_SUBTYPE.1.to_owned())],
        },
    ];
    let user_name = viewer.user.user_name.clone();
    let dialog = views::Dialog {
        title: "Change Form Subtype".to_owned(),
        submit_uri: Some(uri.path().to_owned()),
        width_form: true,
        // `appendForm()`: the form's controls without the form.
        children: Some(LazyHtml(Arc::new(move |resources| {
            crate::phui::form::layout_view(resources, &user_name, &controls)
        }))),
        submit: Some("Save Changes".to_owned()),
        cancel_uri: cancel,
        cancel_text: "Cancel".to_owned(),
        ..views::Dialog::default()
    };
    // `PhabricatorEditEngineController::buildApplicationCrumbs()`, with
    // the engine's.
    let crumbs = vec![
        Crumb {
            name: "Transactions".to_owned(),
            href: Some(String::new()),
            icon: Some(crate::transactions::TRANSACTIONS_DIALOG.icon.to_owned()),
        },
        Crumb {
            name: "Edit Engines".to_owned(),
            href: Some("/transactions/editengine/".to_owned()),
            icon: None,
        },
        Crumb {
            name: "Projects".to_owned(),
            href: Some("/transactions/editengine/projects.project/".to_owned()),
            icon: None,
        },
    ];
    crate::revision_edit_page::application_dialog_page_in(
        state,
        viewer,
        headers,
        (resources, &dialog),
        (&crate::transactions::TRANSACTIONS_DIALOG, crumbs),
        None,
    )
    .await
}

#[derive(Template)]
#[template(path = "edit_engine_form.html")]
pub(crate) struct EditFormPage {
    shell: Shell,
    title: String,
    action: String,
    name: String,
    preamble: String,
    policies: Vec<PolicyField>,
    submit: &'static str,
    cancel: String,
}

/// Whether remarkup may mention an object or embed a file, which the
/// editor turns into more transactions and edges: monograms, `@user`,
/// `#project`, `{F1}` and PHIDs.
fn may_reference(text: &str) -> bool {
    let bytes = text.as_bytes();
    text.contains(['{', '@', '#'])
        || text.contains("PHID-")
        || bytes
            .windows(2)
            .any(|pair| pair[0].is_ascii_alphabetic() && pair[1].is_ascii_digit())
}

/// The form the form of the forms edits: a new form of `engine` (the
/// application's editors may create them), or the stored form `id`.
async fn editable_form<S: WebState>(
    state: &S,
    viewer: &WebUser,
    engine: &Engine,
    id: Option<&str>,
) -> Result<Form, PageError> {
    // `edit/0/` creates, as `if ($id)` reads it.
    let Some(id) = id.filter(|id| *id != "0") else {
        // `requireCreateCapability()`: the application's edit policy.
        if !can_edit(state, viewer, engine).await? {
            return Err(PageError::PolicyDenied);
        }
        return Ok(Form::new(state.config(), engine));
    };
    let id: i64 = id
        .parse()
        .ok()
        .filter(|_| id.bytes().all(|byte| byte.is_ascii_digit()))
        .ok_or(PageError::NotFound)?;
    let database = state.database();
    let sql = format!(
        "SELECT {FORM_COLUMNS} FROM {} WHERE id = ?",
        database.table("search", "search_editengineconfiguration")
    );
    let row = phab_db::sqlx::query(&sql)
        .bind(id)
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?
        .ok_or(PageError::NotFound)?;
    let form = Form::from_row(&row)?;
    if form.engine_key != engine.key {
        return Err(PageError::Fallback("forms of other engines"));
    }
    load_form(state, viewer, (engine, &form.identifier()), true).await
}

/// The form of the forms (`PhabricatorEditEngineConfigurationEditEngine`):
/// a new form of `engine`, or the stored form `id`.
async fn edit_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (engine_key, id): (&str, Option<&str>),
    (method, uri, headers, body): Parts,
) -> Result<Response, PageError> {
    let engine = engine(state, viewer, engine_key).await?;
    let form = editable_form(state, viewer, engine, id).await?;
    // The forms of this engine's own forms.
    let database = state.database();
    let sql = format!(
        "SELECT id FROM {} WHERE engineKey = ? LIMIT 1",
        database.table("search", "search_editengineconfiguration")
    );
    if phab_db::sqlx::query(&sql)
        .bind(CONFIG_ENGINE)
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?
        .is_some()
    {
        return Err(PageError::Fallback("configured forms of forms"));
    }
    let preamble = match form.property("preamble") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => Some(text.clone()),
        Some(_) => return Err(PageError::Fallback("forms PHP would read otherwise")),
    };
    let request = LoginRequest::new(method, uri.clone(), headers, &body);
    if !request.is_post() {
        if uri.query().is_some_and(|query| !query.is_empty()) {
            return Err(PageError::Fallback("edit forms with parameters"));
        }
        let (title, submit, cancel) = match form.id {
            None => (
                "Create New Form".to_owned(),
                "Create Form",
                format!("/transactions/editengine/{}/", engine.key),
            ),
            Some(id) => (
                format!("Edit Form {id}: {}", form.display_name()),
                "Save Changes",
                view_uri(engine, &id.to_string()),
            ),
        };
        let values = vec![("policy.view", "View Policy", form.view_policy.clone())];
        return Ok(Page(EditFormPage {
            shell: Shell::for_user(
                state.config(),
                viewer,
                &title,
                uri.path_and_query().map_or("/", |path| path.as_str()),
            ),
            title,
            action: uri.path().to_owned(),
            name: form.name.clone(),
            preamble: preamble.unwrap_or_default(),
            policies: project_edit::policy_controls(state, viewer, None, values).await?,
            submit,
            cancel,
        })
        .into_response());
    }
    edit_post(state, viewer, (engine, &form, preamble), request).await
}

/// The post of the form of the forms: the name, the preamble and an
/// unchanged view policy.
async fn edit_post<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (engine, form, preamble): (&Engine, &Form, Option<String>),
    request: LoginRequest,
) -> Result<Response, PageError> {
    web_edit::check_form_post(state, viewer, &request)?;
    if !request.bool("editEngine") {
        // PHP shows the form again.
        return Err(PageError::Fallback("posts which aren't edit form posts"));
    }
    let refused = PageError::Fallback("edits PHP refuses");
    let name = request.str("name").unwrap_or_default().to_owned();
    if name.is_empty() {
        return Err(refused);
    }
    let Some(posted_preamble) = request.str("preamble").map(str::to_owned) else {
        return Err(PageError::Fallback("form posts without every field"));
    };
    // `preamble_metadata`: the form's is `{}`; attached files are PHP's.
    let control = match request.str("preamble_metadata") {
        None | Some("{}" | "[]") => Value::Array(Vec::new()),
        Some(_) => return Err(PageError::Fallback("remarkup metadata")),
    };
    if preamble.as_deref() != Some(posted_preamble.as_str())
        && (may_reference(&posted_preamble) || preamble.as_deref().is_some_and(may_reference))
    {
        return Err(PageError::Fallback("preambles which may reference objects"));
    }
    if request.str("policy.view") != Some(form.view_policy.as_str()) {
        return Err(PageError::Fallback("policy changes"));
    }
    let create = form.id.is_none();
    // `core.default`: a posted value the form started with.
    let at_default = |change: Change, is_default: bool| {
        if is_default {
            Change::FromDefault(Box::new(change))
        } else {
            change
        }
    };
    let name_default = name == form.name;
    let preamble_default = preamble.as_deref() == Some(posted_preamble.as_str());
    let mut changes = vec![
        at_default(Change::Name(name), name_default),
        at_default(Change::Preamble(posted_preamble, control), preamble_default),
    ];
    if create {
        // The view policy is posted unchanged (others go to PHP).
        changes.push(at_default(
            Change::ViewPolicy(form.view_policy.clone()),
            true,
        ));
    }
    let id = apply(state, viewer, form, (&changes, create)).await?;
    let mut request = request;
    request.set_temporary_cookie(
        state.config(),
        SUBMIT_COOKIE,
        &format!("edit-engine/{CONFIG_ENGINE}"),
        state.now(),
    );
    Ok(request.redirect(state.config(), &view_uri(engine, &id.to_string())))
}

/// `/transactions/editengine/{engineKey}/edit/`: a new form.
pub(crate) async fn edit_create<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path(engine_key): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let parts = (method, uri, headers, body);
    edit_page(state.as_ref(), &viewer, (&engine_key, None), parts).await
}

/// `/transactions/editengine/{engineKey}/edit/{id}/`.
pub(crate) async fn edit_form<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path((engine_key, id)): Path<(String, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let parts = (method, uri, headers, body);
    edit_page(state.as_ref(), &viewer, (&engine_key, Some(&id)), parts).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_what_may_reference_objects() {
        assert!(!may_reference("Please describe the change."));
        assert!(may_reference("See D12."));
        assert!(may_reference("Ask @alice"));
        assert!(may_reference("{F3}"));
        assert!(may_reference("#build"));
    }
}
