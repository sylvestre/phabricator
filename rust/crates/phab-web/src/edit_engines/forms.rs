//! The pages which manage the forms of an edit engine
//! (`PhabricatorEditEngineConfiguration*Controller`), for the engines of
//! [`ENGINES`]: the edit form of a form (`edit/[<id>/]`, the name, the
//! preamble and an unchanged view policy, through
//! `PhabricatorEditEngineConfigurationEditEngine`), the dialogs which
//! toggle a flag (`disable/`, `defaultcreate/`, `defaultedit/`), make the
//! builtin form editable (`save/`), order the forms (`sort/{create|edit}/`)
//! or their fields (`reorder/`), lock or hide the fields (`lock/`) and
//! change the subtype of project forms (`subtype/`), with their posts. The
//! dialogs answer the workflow requests of PHP's pages (`JX.Workflow`,
//! through [`crate::workflow`]) and render as pages in the Phabricator
//! style; the fields of a form are [`fields::for_form()`]'s. The posts
//! write as PHP's controllers make the editor write ([`editor`]), with a
//! web content source.
//!
//! Left to PHP (`421`, before writing): the whole of `defaults/`, which
//! reads every field of the engine, the field and subtype dialogs in the
//! modern style, configured project subtypes, configuration the catalog
//! of fields doesn't describe, engines not ported (and the edit forms of
//! engines whose create policy isn't the application's or the users'), the
//! refusals of workflow requests, invalid CSRF tokens, forms of the form
//! engine configured in the database, view policy changes, preambles
//! which may mention objects or embed files, PHP's validation errors in
//! the modern style and forms PHP would read otherwise.
//!
//! In the Phabricator style, the form of a form is PHP's page byte for
//! byte ([`render_phabricator()`]), and a name left empty (PHP's only
//! validation error there) shows it again with the posted values and the
//! error, nothing written.

use std::sync::Arc;

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::{IntoResponse, Response};
use phab_db::editor::WEB_SOURCE;
use serde_json::{Value, json};

use super::editor::{self, Change};
use super::{
    APPLICATION, ENGINES, Engine, FORM_COLUMNS, Form, fields, load_forms, load_forms_with,
};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::login::request::LoginRequest;
use crate::modern_dialog::{DialogField, ModernDialog};
use crate::phui::form::Control;
use crate::phui::views::{self, Crumb, LazyHtml};
use crate::phui::{Attrs, Resources, TagView, edit_page, phutil_tag};
use crate::policy_control::Policies;
use crate::project_edit::{self, PolicyField};
use crate::response::Page;
use crate::shell::Shell;
use crate::state::WebState;
use crate::style::Style;
use crate::viewer::WebUser;
use crate::{harbormaster, system, web_edit, workflow};

mod view;
pub(crate) use view::view;

/// `PhabricatorEditEngineConfigurationEditEngine::ENGINECONST`.
const CONFIG_ENGINE: &str = "transactions.editengine.config";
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
pub(super) async fn can_edit<S: WebState>(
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
    load_form_with(state, viewer, (engine, key), (need_edit, false)).await
}

/// [`load_form()`], which also loads forms with a subtype when
/// `with_subtypes`.
async fn load_form_with<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (engine, key): (&Engine, &str),
    (need_edit, with_subtypes): (bool, bool),
) -> Result<Form, PageError> {
    let can_edit = can_edit(state, viewer, engine).await?;
    let matches = |form: &Form| {
        form.builtin_key.as_deref() == Some(key) || form.id.is_some_and(|id| id.to_string() == key)
    };
    let all = load_forms_with(state, viewer, engine, (true, with_subtypes)).await?;
    let mut found: Vec<Form> = all.into_iter().filter(matches).collect();
    if found.len() > 1 {
        return Err(PageError::Fallback("several forms of one key"));
    }
    let form = found.pop().ok_or(PageError::NotFound)?;
    let visible = load_forms_with(state, viewer, engine, (can_edit, with_subtypes))
        .await?
        .iter()
        .any(|visible| visible.identifier() == form.identifier());
    // The handle's object name of a form the viewer sees: a saved form's
    // name (`PhabricatorEditEngineConfigurationPHIDType`), or the builtin
    // form's `PHID-VOID`, as it has no PHID.
    let object_name = match &form.phid {
        None => Some("Unknown Object (VOID)"),
        Some(_) if !form.name.is_empty() => Some(form.name.as_str()),
        Some(_) => None,
    };
    if let (true, true, false, Some(object_name)) = (visible, need_edit, can_edit, object_name) {
        // The query's policy exception for `CAN_EDIT`: the application's
        // edit policy (`PhabricatorEditEngineConfiguration::getPolicy()`),
        // without special rules.
        let config = state.config();
        let policy = phab_policy::ApplicationPolicies::from_config(config)
            .policy(
                engine.application,
                phab_policy::Capability::EDIT,
                config.allow_public(),
            )
            .to_owned();
        return Err(crate::error_pages::edit_rejection(
            state,
            viewer,
            (object_name, &policy),
            &[],
            controller(engine),
        )
        .await);
    }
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

/// `isFormPost()` with a valid CSRF token, which PHP's dialogs make,
/// outside workflow requests.
fn check_post<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
    engine: &Engine,
) -> Result<(), PageError> {
    web_edit::check_form_post_in(state, viewer, request, || controller(engine))
}

/// Whether the request posts the dialog's form (`isFormPost()`), checked
/// before anything is written: a workflow request posts it with its
/// `__form__` (opening the dialog posts without), a page with any post;
/// invalid CSRF tokens are PHP's.
async fn posts_form<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
    engine: &Engine,
) -> Result<bool, PageError> {
    if workflow::is_workflow(request) {
        if !workflow::is_form_post(request) {
            return Ok(false);
        }
        workflow::check_post(state, viewer, request, true).await?;
        return Ok(true);
    }
    if !request.is_post() {
        return Ok(false);
    }
    check_post(state, viewer, request, engine)?;
    Ok(true)
}

/// `AphrontRedirectResponse` to `path` once the post saved: the workflow
/// answer's, or the page's.
async fn redirect<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: LoginRequest,
    path: &str,
) -> Result<Response, PageError> {
    if workflow::is_workflow(&request) {
        return workflow::redirect(state, viewer, &request, Some(path)).await;
    }
    Ok(request.redirect(state.config(), path))
}

/// The refusals of a workflow request: PHP's 404 page is Rust's in the
/// Phabricator style ([`crate::transactions::in_workflow()`]); policy
/// exceptions Rust doesn't explain are PHP's.
fn in_workflow<T>(request: &LoginRequest, result: Result<T, PageError>) -> Result<T, PageError> {
    match result {
        Err(PageError::PolicyDenied) if workflow::is_workflow(request) => {
            Err(PageError::Fallback("the refusals of an edit engine dialog"))
        }
        Err(error @ PageError::NotFound) if workflow::is_workflow(request) => {
            Err(crate::transactions::in_workflow(request, error))
        }
        result => result,
    }
}

/// Where a dialog of these controllers renders: the resources of the
/// answer to a workflow request, of a page in the Phabricator style, or
/// none for the modern style's own pages.
async fn dialog_resources<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (request, uri): (&LoginRequest, &Uri),
    style: Style,
) -> Result<Option<Resources>, PageError> {
    if workflow::is_workflow(request) {
        return workflow::resources(state, viewer, request).await.map(Some);
    }
    if style != Style::Phabricator {
        return Ok(None);
    }
    if let Some(reason) = crate::phui::page::unsupported_request(uri.query()) {
        return Err(PageError::Fallback(reason));
    }
    Ok(Some(Resources::new(0)))
}

/// `PhabricatorEditEngineController::buildApplicationCrumbs()`, with the
/// engine's.
fn crumbs(engine: &Engine) -> Vec<Crumb> {
    vec![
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
            name: engine.name.to_owned(),
            href: Some(format!("/transactions/editengine/{}/", engine.key)),
            icon: None,
        },
    ]
}

/// The controller of the engine's pages, as its exceptions show it.
fn controller(engine: &Engine) -> crate::error_pages::Controller {
    crate::error_pages::Controller {
        application: &crate::transactions::TRANSACTIONS_DIALOG,
        crumbs: crumbs(engine),
        required: &[],
        crumb_actions: Vec::new(),
        crumbs_border: false,
    }
}

/// The dialog in the answer to a workflow request, or as a page under
/// `PhabricatorEditEngineController::buildApplicationCrumbs()`, with the
/// engine's.
async fn send_dialog<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
    (engine, resources): (&Engine, Resources),
    dialog: &views::Dialog,
) -> Result<Response, PageError> {
    if workflow::is_workflow(request) {
        return workflow::dialog_in(state, viewer, request, resources, dialog);
    }
    let crumbs = crumbs(engine);
    crate::revision_edit_page::application_dialog_page_in(
        state,
        viewer,
        request.headers(),
        (resources, dialog),
        (&crate::transactions::TRANSACTIONS_DIALOG, crumbs),
        None,
    )
    .await
}

/// `newDialog()` with a title, paragraphs of text, a submit button and a
/// cancel button, posting to the request's path.
fn simple_dialog(
    path: &str,
    (title, paragraphs, submit): (&str, &[&str], Option<&str>),
    cancel: String,
) -> views::Dialog {
    views::Dialog {
        title: title.to_owned(),
        submit_uri: Some(path.to_owned()),
        paragraphs: paragraphs.iter().map(|text| escape(text)).collect(),
        submit: submit.map(str::to_owned),
        cancel_uri: cancel,
        cancel_text: "Cancel".to_owned(),
        ..views::Dialog::default()
    }
}

/// A dialog of grippable items reordered by `behavior`
/// (`PhabricatorEditEngineConfigurationReorderController` and
/// `...SortController`): a notice, the flush list and the hidden input of
/// the order, which the behavior updates.
struct ReorderDialog<'a> {
    title: &'a str,
    note: &'a str,
    behavior: &'static str,
    reorder_uri: String,
    sigil: &'static str,
    metadata_key: &'static str,
    input: &'static str,
    /// Headers and keys.
    items: Vec<(String, String)>,
}

impl ReorderDialog<'_> {
    fn build(self, path: &str, resources: &mut Resources, cancel: String) -> views::Dialog {
        let list_id = resources.unique_id();
        let input_id = resources.unique_id();
        resources.init_behavior_with(
            self.behavior,
            json!({
                "listID": list_id,
                "inputID": input_id,
                "reorderURI": self.reorder_uri,
            }),
        );
        let order: Vec<&str> = self.items.iter().map(|(_, key)| key.as_str()).collect();
        let order = order.join(", ");
        let items: Vec<views::ObjectItem> = self
            .items
            .iter()
            .map(|(header, key)| views::ObjectItem {
                header: header.clone(),
                grippable: Some(true),
                sigils: vec![self.sigil.to_owned()],
                metadata: Some(json!({ self.metadata_key: key })),
                ..views::ObjectItem::default()
            })
            .collect();
        let list = views::ObjectList {
            items,
            flush: true,
            view: TagView {
                id: Some(list_id),
                ..TagView::default()
            },
            ..views::ObjectList::default()
        };
        let note = escape(self.note);
        let input = self.input;
        views::Dialog {
            title: self.title.to_owned(),
            submit_uri: Some(path.to_owned()),
            width_form: true,
            children: Some(LazyHtml(Arc::new(move |resources| {
                let note =
                    crate::phui::layout::info_view_icon(resources, "notice", None, Some(&note));
                let list = list.render(resources);
                let input = phutil_tag(
                    "input",
                    &Attrs::new()
                        .with("type", "hidden")
                        .with("name", input)
                        .with("value", order.clone())
                        .with("id", input_id.clone()),
                    None,
                );
                format!("{note}{list}{input}")
            }))),
            submit: Some("Save Changes".to_owned()),
            cancel_uri: cancel,
            cancel_text: "Cancel".to_owned(),
            ..views::Dialog::default()
        }
    }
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
    ((method, uri, headers, body), style): (Parts, Style),
) -> Result<Response, PageError> {
    let request = LoginRequest::new(method, uri.clone(), headers, &body);
    let engine = in_workflow(&request, engine(state, viewer, engine_key).await)?;
    let form = in_workflow(
        &request,
        load_form(state, viewer, (engine, key), true).await,
    )?;
    let cancel = view_uri(engine, &form.identifier());
    let (set, when_set, when_unset) = toggle.flag(&form);
    if posts_form(state, viewer, &request, engine).await? {
        apply(state, viewer, &form, (&[toggle.change(!set)], false)).await?;
        return redirect(state, viewer, request, &cancel).await;
    }
    let (title, paragraph, submit) = if set { when_set } else { when_unset };
    let Some(resources) = dialog_resources(state, viewer, (&request, &uri), style).await? else {
        return Ok(project_edit::dialog(
            state,
            viewer,
            &uri,
            (title, vec![paragraph], Some(submit)),
            Vec::new(),
            cancel,
        ));
    };
    let dialog = simple_dialog(uri.path(), (title, &[paragraph], Some(submit)), cancel);
    send_dialog(state, viewer, &request, (engine, resources), &dialog).await
}

/// `/transactions/editengine/{engineKey}/disable/{key}/`.
#[expect(
    clippy::too_many_arguments,
    reason = "the request's parts, as axum hands them"
)]
pub(crate) async fn disable<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path((engine, key)): Path<(String, String)>,
    method: Method,
    style: Style,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let parts = ((method, uri, headers, body), style);
    toggle(
        state.as_ref(),
        &viewer,
        (&engine, &key, Toggle::Disable),
        parts,
    )
    .await
}

/// `/transactions/editengine/{engineKey}/defaultcreate/{key}/`.
#[expect(
    clippy::too_many_arguments,
    reason = "the request's parts, as axum hands them"
)]
pub(crate) async fn default_create<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path((engine, key)): Path<(String, String)>,
    method: Method,
    style: Style,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let parts = ((method, uri, headers, body), style);
    toggle(
        state.as_ref(),
        &viewer,
        (&engine, &key, Toggle::DefaultCreate),
        parts,
    )
    .await
}

/// `/transactions/editengine/{engineKey}/defaultedit/{key}/`.
#[expect(
    clippy::too_many_arguments,
    reason = "the request's parts, as axum hands them"
)]
pub(crate) async fn default_edit<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path((engine, key)): Path<(String, String)>,
    method: Method,
    style: Style,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let parts = ((method, uri, headers, body), style);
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
#[expect(
    clippy::too_many_arguments,
    reason = "the request's parts, as axum hands them"
)]
pub(crate) async fn save<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path((engine_key, key)): Path<(String, String)>,
    method: Method,
    style: Style,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    let request = LoginRequest::new(method, uri.clone(), headers, &body);
    let engine = in_workflow(&request, engine(state, &viewer, &engine_key).await)?;
    let form = in_workflow(
        &request,
        load_form(state, &viewer, (engine, &key), false).await,
    )?;
    let view = view_uri(engine, &form.identifier());
    if form.id.is_some() {
        let already = (
            "Already Editable",
            "This form configuration is already editable.",
        );
        let Some(resources) = dialog_resources(state, &viewer, (&request, &uri), style).await?
        else {
            let content = (already.0, vec![already.1.to_owned()], None);
            // Nothing is written: viewers in the Phabricator style get PHP's.
            return Ok(crate::style::unwritten(
                project_edit::dialog_page(state, &viewer, &uri, content, Vec::new(), view)
                    .into_response(),
            ));
        };
        let dialog = simple_dialog(uri.path(), (already.0, &[already.1], None), view);
        return send_dialog(state, &viewer, &request, (engine, resources), &dialog).await;
    }
    if posts_form(state, &viewer, &request, engine).await? {
        let id = apply(state, &viewer, &form, (&[], false)).await?;
        return redirect(state, &viewer, request, &view_uri(engine, &id.to_string())).await;
    }
    let content = (
        "Make Builtin Editable",
        "Make this builtin form editable?",
        "Make Editable",
    );
    let Some(resources) = dialog_resources(state, &viewer, (&request, &uri), style).await? else {
        let content = (content.0, vec![content.1.to_owned()], Some(content.2));
        return Ok(
            project_edit::dialog_page(state, &viewer, &uri, content, Vec::new(), view)
                .into_response(),
        );
    };
    let dialog = simple_dialog(uri.path(), (content.0, &[content.1], Some(content.2)), view);
    send_dialog(state, &viewer, &request, (engine, resources), &dialog).await
}

/// `getCreateNewObjectPolicy()` of an engine, which `sort/` requires the
/// viewer to satisfy (`PhabricatorEditEngineQuery` with `CAN_EDIT`): the
/// users for revisions and events, the application's edit policy for the
/// forms of forms, the "Can Create Projects" capability for projects, no
/// one for files.
fn engine_create_policy<S: WebState>(state: &S, engine: &Engine) -> String {
    let config = state.config();
    let applications = phab_policy::ApplicationPolicies::from_config(config);
    match engine.key {
        CONFIG_ENGINE => applications
            .policy(
                engine.application,
                phab_policy::Capability::EDIT,
                config.allow_public(),
            )
            .to_owned(),
        "projects.project" => applications
            .custom_policy(
                engine.application,
                phab_policy::Capability("project.create"),
                "users",
            )
            .to_owned(),
        "files.file" => "no-one".to_owned(),
        _ => "users".to_owned(),
    }
}

/// Whether the viewer satisfies [`engine_create_policy()`]; otherwise
/// the query's policy exception, on the engine, whose PHID is its class
/// name: its handle is an unknown object's.
async fn require_engine_edit<S: WebState>(
    state: &S,
    viewer: &WebUser,
    engine: &Engine,
) -> Result<(), PageError> {
    let allowed = match engine.key {
        CONFIG_ENGINE => can_edit(state, viewer, engine).await?,
        "projects.project" => {
            crate::favorites::has_application_capability(
                state,
                &viewer.user.viewer(),
                engine.application,
                ("project.create", "users"),
            )
            .await?
        }
        "files.file" => false,
        // The users: every logged-in viewer.
        _ => true,
    };
    if allowed {
        return Ok(());
    }
    let policy = engine_create_policy(state, engine);
    Err(crate::error_pages::edit_rejection(
        state,
        viewer,
        ("Unknown Object (????)", &policy),
        &[],
        controller(engine),
    )
    .await)
}

/// The create or edit forms of `engine` in their order, for `sort/`: the
/// policy exception of the first form (in the query's order) the viewer
/// can't edit, as PHP requires `CAN_EDIT` on each.
async fn sorted_forms<S: WebState>(
    state: &S,
    viewer: &WebUser,
    engine: &Engine,
    is_create: bool,
) -> Result<Vec<Form>, PageError> {
    require_engine_edit(state, viewer, engine).await?;
    let can_edit = can_edit(state, viewer, engine).await?;
    let mut forms: Vec<Form> = load_forms(state, viewer, engine, can_edit)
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
    if let (Some(first), false) = (forms.first(), can_edit) {
        let object_name = match &first.phid {
            None => "Unknown Object (VOID)",
            Some(_) if !first.name.is_empty() => first.name.as_str(),
            Some(_) => return Err(PageError::PolicyDenied),
        };
        let config = state.config();
        let policy = phab_policy::ApplicationPolicies::from_config(config)
            .policy(
                engine.application,
                phab_policy::Capability::EDIT,
                config.allow_public(),
            )
            .to_owned();
        return Err(crate::error_pages::edit_rejection(
            state,
            viewer,
            (object_name, &policy),
            &[],
            controller(engine),
        )
        .await);
    }
    // `msort()` is stable.
    forms.sort_by_key(|form| {
        form.sort_key(if is_create {
            form.create_order
        } else {
            form.edit_order
        })
    });
    Ok(forms)
}

/// `/transactions/editengine/{engineKey}/sort/{edit|create}/`: the
/// create or edit forms in their order; the post saves the posted order
/// (`formOrder`) on every form, each with its own edit, which saves the
/// builtin form too.
#[expect(
    clippy::too_many_arguments,
    reason = "the request's parts, as axum hands them"
)]
pub(crate) async fn sort<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path((engine_key, kind)): Path<(String, String)>,
    method: Method,
    style: Style,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    let request = LoginRequest::new(method, uri.clone(), headers, &body);
    let is_create = match kind.as_str() {
        "create" => true,
        "edit" => false,
        _ => return in_workflow(&request, Err(PageError::NotFound)),
    };
    let engine = in_workflow(&request, engine(state, &viewer, &engine_key).await)?;
    let forms = in_workflow(
        &request,
        sorted_forms(state, &viewer, engine, is_create).await,
    )?;
    let cancel = format!("/transactions/editengine/{}/", engine.key);
    if posts_form(state, &viewer, &request, engine).await? {
        save_sort(state, &viewer, (&request, is_create), &forms).await?;
        return redirect(state, &viewer, request, &cancel).await;
    }
    let (title, note) = if is_create {
        (
            "Reorder Create Forms",
            "Drag and drop fields to change the order in which they appear in the application \
             \"Create\" menu.",
        )
    } else {
        (
            "Reorder Edit Forms",
            "Drag and drop fields to change their priority for edits. When a user edits an \
             object, they will be shown the first form in this list that they have permission \
             to see.",
        )
    };
    let Some(mut resources) = dialog_resources(state, &viewer, (&request, &uri), style).await?
    else {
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
    };
    let dialog = ReorderDialog {
        title,
        note,
        behavior: "editengine-reorder-configs",
        reorder_uri: format!("/transactions/editengine/{engine_key}/sort/{kind}/"),
        sigil: "editengine-form-config",
        metadata_key: "formIdentifier",
        input: "formOrder",
        items: forms
            .iter()
            .map(|form| (form.name.clone(), form.identifier()))
            .collect(),
    }
    .build(uri.path(), &mut resources, cancel);
    send_dialog(state, &viewer, &request, (engine, resources), &dialog).await
}

/// The post of `sort/`: the posted order (`formOrder`) saved on every
/// form.
async fn save_sort<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (request, is_create): (&LoginRequest, bool),
    forms: &[Form],
) -> Result<(), PageError> {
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
        apply(state, viewer, &forms[index], (&[change], false)).await?;
    }
    Ok(())
}

/// What `reorder/` and `lock/` load: the engine, the form (both
/// capabilities), the request, the view URI of the route's key (not the
/// form's) and whether the request posts the dialog.
struct FieldRequest {
    engine: &'static Engine,
    form: Form,
    request: LoginRequest,
    cancel: String,
    posts: bool,
}

async fn field_request<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (engine_key, key): (&str, &str),
    (method, uri, headers, body): Parts,
) -> Result<FieldRequest, PageError> {
    let request = LoginRequest::new(method, uri, headers, &body);
    let engine = in_workflow(&request, engine(state, viewer, engine_key).await)?;
    let form = in_workflow(
        &request,
        load_form(state, viewer, (engine, key), true).await,
    )?;
    let posts = posts_form(state, viewer, &request, engine).await?;
    Ok(FieldRequest {
        engine,
        form,
        request,
        cancel: view_uri(engine, key),
        posts,
    })
}

/// `/transactions/editengine/{engineKey}/reorder/{key}/`: the dialog
/// lists the reorderable fields of the form ([`fields::for_form()`]); the
/// post saves their order (`keyOrder`).
#[expect(
    clippy::too_many_arguments,
    reason = "the request's parts, as axum hands them"
)]
pub(crate) async fn reorder<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path((engine_key, key)): Path<(String, String)>,
    method: Method,
    style: Style,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    let parts = (method, uri.clone(), headers, body);
    let FieldRequest {
        engine,
        form,
        request,
        cancel,
        posts,
    } = field_request(state, &viewer, (&engine_key, &key), parts).await?;
    if posts {
        let order = request
            .str("keyOrder")
            .map(project_edit::str_list)
            .unwrap_or_default();
        apply(state, &viewer, &form, (&[Change::FieldOrder(order)], false)).await?;
        return redirect(state, &viewer, request, &cancel).await;
    }
    let fields = fields::for_form(state.config(), &form)?;
    let Some(mut resources) = dialog_resources(state, &viewer, (&request, &uri), style).await?
    else {
        // The modern style has no dragging: the keys, in order.
        let keys: Vec<&str> = fields
            .iter()
            .filter(|field| field.form && field.reorderable)
            .map(|field| field.key.as_str())
            .collect();
        let dialog = ModernDialog::new(state, &viewer, &uri, "Reorder Fields".to_owned(), cancel)
            .action(uri.path())
            .paragraph("List the keys of the fields in the order the form shows them.")
            .field(DialogField::text(
                "Field Order",
                "keyOrder",
                keys.join(", "),
            ))
            .submit("Save Changes");
        return Ok(dialog.response());
    };
    let dialog = ReorderDialog {
        title: "Reorder Fields",
        note: "Drag and drop fields to reorder them.",
        behavior: "editengine-reorder-fields",
        reorder_uri: format!("/transactions/editengine/{engine_key}/reorder/{key}/"),
        sigil: "editengine-form-field",
        metadata_key: "fieldKey",
        input: "keyOrder",
        items: fields
            .iter()
            .filter(|field| field.form && field.reorderable)
            .map(|field| (field.reorder_header().to_owned(), field.key.clone()))
            .collect(),
    }
    .build(uri.path(), &mut resources, cancel);
    send_dialog(state, &viewer, &request, (engine, resources), &dialog).await
}

/// `PhabricatorEditEngineConfigurationLockController`'s instructions.
const LOCK_HELP: &str = "**Locked** fields are visible in the form, but their values can not be \
                         changed\nby the user.\n\n**Hidden** fields are not visible in the \
                         form.\n\nAny assigned default values are still respected, even if the \
                         field is locked\nor hidden.";

/// `/transactions/editengine/{engineKey}/lock/{key}/`: the dialog has a
/// select of the lock of each lockable field ([`fields::for_form()`]);
/// the post saves the locks (`locks[<field>]`).
#[expect(
    clippy::too_many_arguments,
    reason = "the request's parts, as axum hands them"
)]
pub(crate) async fn lock<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path((engine_key, key)): Path<(String, String)>,
    method: Method,
    style: Style,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    let parts = (method, uri.clone(), headers, body);
    let FieldRequest {
        engine,
        form,
        request,
        cancel,
        posts,
    } = field_request(state, &viewer, (&engine_key, &key), parts).await?;
    if posts {
        let locks = posted_locks(&request)?;
        apply(state, &viewer, &form, (&[Change::Locks(locks)], false)).await?;
        return redirect(state, &viewer, request, &cancel).await;
    }
    let fields = fields::for_form(state.config(), &form)?;
    let options: Vec<(String, String)> = [
        ("visible", "Visible"),
        ("locked", "\u{1f512} Locked"),
        ("hidden", "\u{2718} Hidden"),
    ]
    .iter()
    .map(|(value, text)| ((*value).to_owned(), (*text).to_owned()))
    .collect();
    let Some(mut resources) = dialog_resources(state, &viewer, (&request, &uri), style).await?
    else {
        let title = "Lock / Hide Fields".to_owned();
        let mut dialog = ModernDialog::new(state, &viewer, &uri, title, cancel)
            .action(uri.path())
            .paragraph(
                "Locked fields are visible in the form, but their values can not be changed by \
                 the user. Hidden fields are not visible in the form. Any assigned default \
                 values are still respected, even if the field is locked or hidden.",
            )
            .submit("Save Changes");
        for field in fields.iter().filter(|field| field.form && field.lockable) {
            dialog = dialog.field(DialogField::select(
                field.lock_label(),
                &format!("locks[{}]", field.key),
                field.lock().to_owned(),
                options.clone(),
            ));
        }
        return Ok(dialog.response());
    };
    let instructions = crate::remarkup::render_phui_instructions(
        state,
        &viewer.user.viewer(),
        &mut resources,
        LOCK_HELP,
    )
    .await?;
    let mut controls = vec![Control::Html(crate::phui::div(
        "aphront-form-instructions",
        &instructions,
    ))];
    controls.extend(
        fields
            .iter()
            .filter(|field| field.form && field.lockable)
            .map(|field| Control::Select {
                label: field.lock_label().to_owned(),
                name: format!("locks[{}]", field.key),
                value: Some(field.lock().to_owned()),
                options: options.clone(),
            }),
    );
    let user_name = viewer.user.user_name.clone();
    let dialog = views::Dialog {
        title: "Lock / Hide Fields".to_owned(),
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
    send_dialog(state, &viewer, &request, (engine, resources), &dialog).await
}

/// `getArr('locks')`, when PHP would read the same: no empty key, no
/// nested brackets, no repeated key. Numeric keys become integers in
/// PHP's array, which `json_encode()` writes back as the same strings (a
/// list when they are `0`, `1`, ... in order, as the editor's `locks_value()`
/// makes it).
fn posted_locks(request: &LoginRequest) -> Result<Vec<(String, String)>, PageError> {
    let locks = request.array("locks");
    let nested = request
        .passthrough_parameters()
        .iter()
        .filter(|(name, _)| name.starts_with("locks["))
        .count();
    if nested != locks.len()
        || locks.iter().any(|(field, _)| field.is_empty())
        || locks
            .iter()
            .enumerate()
            .any(|(index, (field, _))| locks[..index].iter().any(|(other, _)| other == field))
    {
        return Err(PageError::Fallback("unusual field locks"));
    }
    Ok(locks)
}

/// `/transactions/editengine/{engineKey}/defaults/{key}/`
/// (`PhabricatorEditEngineConfigurationDefaultsController`): its form
/// reads every defaultable field of the engine. Its post saves an
/// `editengine.config.default` transaction for each field
/// (`readValueFromSubmit()`, then `getValueForDefaults()`, the empty
/// string being null), those without effect dropped
/// (`setContinueOnNoEffect()`), then redirects to the form's page.
///
/// Rust saves the post of a stored form without defaults yet whose only
/// posted parameter is the text field `title`: the other fields read
/// their default values, as the catalog of fields records their classes. The
/// form itself, workflow requests, other fields and engines are left to
/// PHP.
pub(crate) async fn defaults<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path((engine_key, key)): Path<(String, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    let engine = engine(state, &viewer, &engine_key).await?;
    let form = load_form(state, &viewer, (engine, &key), true).await?;
    let request = LoginRequest::new(method, uri, headers, &body);
    if workflow::is_workflow(&request) {
        return Err(PageError::Fallback("the fields of the engine"));
    }
    if !request.is_post() {
        if Style::from_headers(request.headers()) != Style::Phabricator {
            return Err(PageError::Fallback("the fields of the engine"));
        }
        return view::defaults_page(state, &viewer, request.headers(), (engine, &form, &key)).await;
    }
    if !request.exists("__form__") {
        // PHP shows the form.
        return Err(PageError::Fallback("the fields of the engine"));
    }
    check_post(state, &viewer, &request, engine)?;
    if form.id.is_none() || form.property("defaults").is_some() {
        return Err(PageError::Fallback("forms with defaults"));
    }
    let fields = fields::for_form(state.config(), &form)?;
    // Only the title is read from the post.
    if request
        .passthrough_parameters()
        .iter()
        .any(|(name, _)| name != "title")
    {
        return Err(PageError::Fallback("defaults of other fields"));
    }
    let mut changes = Vec::new();
    for field in fields
        .iter()
        .filter(|field| field.form && field.defaultable)
    {
        let key = field.key.as_str();
        let value = match (field.class.as_str(), key) {
            ("PhabricatorTextEditField", "title") => match request.str("title") {
                Some(title) if !title.is_empty() => json!(title),
                // `getValueForDefaults()` of an empty string.
                Some(_) => Value::Null,
                None => return Err(PageError::Fallback("defaults without every field")),
            },
            (
                "PhabricatorDatasourceEditField"
                | "PhabricatorProjectsEditField"
                | "PhabricatorSubscribersEditField",
                _,
            ) => json!([]),
            (
                "PhabricatorRemarkupEditField"
                | "PhabricatorApplyEditField"
                | "DifferentialAIChangeApproveEditField"
                | "PhabricatorPolicyEditField",
                _,
            )
            | ("PhabricatorCustomFieldEditField", "differential:bugzilla-bug-id") => Value::Null,
            // `getValueForStorage()` of an empty map.
            ("PhabricatorCustomFieldEditField", "differential:uplift-request") => json!("[]"),
            _ => return Err(PageError::Fallback("defaults of other fields")),
        };
        if !value.is_null() {
            changes.push(Change::Default(key.to_owned(), value));
        }
    }
    apply(state, &viewer, &form, (&changes, false)).await?;
    let cancel = format!("/transactions/editengine/{engine_key}/view/{key}/");
    Ok(request.redirect(state.config(), &cancel))
}

/// `/transactions/editengine/{engineKey}/subtype/{key}/`
/// (`PhabricatorEditEngineConfigurationSubtypeController`): only projects
/// have subtypes among the engines ported, and without `projects.subtypes`
/// their map is the builtin one, `default` ("Project"). The post saves
/// the form with its `editengine.config.subtype` transaction, as PHP's
/// editor does (`setContinueOnNoEffect()`: a form saved without
/// transaction when the subtype doesn't change); the dialog renders in the
/// answer to workflow requests and in the Phabricator style, as a page.
///
/// Left to PHP (`421`, before writing): configured subtypes, subtypes
/// which aren't valid (PHP's validation exception, which the controller
/// doesn't catch) and invalid CSRF tokens. The modern style draws the
/// dialog with its templates.
#[expect(
    clippy::too_many_arguments,
    reason = "the request's parts, as axum hands them"
)]
pub(crate) async fn subtype<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path((engine_key, key)): Path<(String, String)>,
    method: Method,
    style: Style,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    let request = LoginRequest::new(method, uri.clone(), headers, &body);
    let engine = in_workflow(&request, engine(state, &viewer, &engine_key).await)?;
    // A post may repair a form whose subtype isn't the builtin one.
    let form = in_workflow(
        &request,
        load_form_with(state, &viewer, (engine, &key), (true, request.is_post())).await,
    )?;
    if engine.key != "projects.project" {
        return in_workflow(&request, Err(PageError::NotFound));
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
    if posts_form(state, &viewer, &request, engine).await? {
        // `isValidSubtype()` of the builtin map.
        let subtype = request.str("subtype").unwrap_or_default();
        if subtype != DEFAULT_SUBTYPE.0 {
            // The editor's validation exception, which the controller
            // doesn't catch; in a workflow, PHP's answer is left to it.
            if workflow::is_workflow(&request) {
                return Err(PageError::Fallback("subtypes which aren't valid"));
            }
            return Err(PageError::Unhandled(Box::new(
                crate::error_pages::Unhandled {
                    class: "PhabricatorApplicationTransactionValidationException",
                    message: format!(
                        "Validation errors:\n  - Subtype \"{subtype}\" is not a valid subtype."
                    ),
                    controller: controller(engine),
                    node_ids: 0,
                    metadata: Vec::new(),
                },
            )));
        }
        apply(
            state,
            &viewer,
            &form,
            (&[Change::Subtype(DEFAULT_SUBTYPE.0.to_owned())], false),
        )
        .await?;
        return redirect(state, &viewer, request, &cancel).await;
    }
    if form.subtype != DEFAULT_SUBTYPE.0 {
        return Err(PageError::Fallback("a form with a subtype"));
    }
    let Some(mut resources) = dialog_resources(state, &viewer, (&request, &uri), style).await?
    else {
        let title = "Change Form Subtype".to_owned();
        let dialog = ModernDialog::new(state, &viewer, &uri, title, cancel)
            .action(uri.path())
            .paragraph("Choose the object subtype that this form should create and edit.")
            .field(DialogField::select(
                "Subtype",
                "subtype",
                form.subtype.clone(),
                vec![(DEFAULT_SUBTYPE.0.to_owned(), DEFAULT_SUBTYPE.1.to_owned())],
            ))
            .submit("Save Changes");
        return Ok(dialog.response());
    };
    let dialog = subtype_dialog(state, &viewer, &mut resources, (&uri, &form, cancel)).await?;
    send_dialog(state, &viewer, &request, (engine, resources), &dialog).await
}

/// `PhabricatorProjectEditEngine::newSubtypeMap()` without
/// `projects.subtypes`: its key and name.
const DEFAULT_SUBTYPE: (&str, &str) = ("default", "Project");

/// The dialog of the subtype route.
async fn subtype_dialog<S: WebState>(
    state: &S,
    viewer: &WebUser,
    resources: &mut Resources,
    (uri, form, cancel): (&Uri, &Form, String),
) -> Result<views::Dialog, PageError> {
    let instructions = crate::remarkup::render_phui_instructions(
        state,
        &viewer.user.viewer(),
        resources,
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
    Ok(views::Dialog {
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
    })
}

#[derive(Template)]
#[template(path = "edit_engine_form.html")]
pub(crate) struct EditFormPage {
    shell: Shell,
    title: String,
    action: String,
    name: String,
    /// The name's short error, and PHP's validation errors of a refused
    /// post.
    name_error: Option<&'static str>,
    errors: Vec<String>,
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
        // `requireCreateCapability()`: the application's edit policy, whose
        // exception names no object (`getCreateNewObjectPolicy()`).
        if !can_edit(state, viewer, engine).await? {
            let config = state.config();
            let policy = phab_policy::ApplicationPolicies::from_config(config)
                .policy(
                    engine.application,
                    phab_policy::Capability::EDIT,
                    config.allow_public(),
                )
                .to_owned();
            return Err(crate::error_pages::edit_rejection(
                state,
                viewer,
                ("Unknown Object (????)", &policy),
                &[],
                controller(engine),
            )
            .await);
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

/// Whether forms of the form engine itself are stored: its forms are
/// then PHP's (the builtin one is Rust's).
async fn has_forms_of_forms<S: WebState>(state: &S) -> Result<bool, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT id FROM {} WHERE engineKey = ? LIMIT 1",
        database.table("search", "search_editengineconfiguration")
    );
    Ok(phab_db::sqlx::query(&sql)
        .bind(CONFIG_ENGINE)
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?
        .is_some())
}

/// The form of the forms (`PhabricatorEditEngineConfigurationEditEngine`):
/// a new form of `engine`, or the stored form `id`; `form_key` is the
/// form of forms the URI names (`edit/form/<key>/`), which only the
/// builtin `default` is when none is stored.
async fn edit_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (engine_key, id, form_key): (&str, Option<&str>, Option<&str>),
    (method, uri, headers, body): Parts,
) -> Result<Response, PageError> {
    let engine = engine(state, viewer, engine_key).await?;
    let form = editable_form(state, viewer, engine, id).await?;
    // The forms of this engine's own forms.
    if has_forms_of_forms(state).await? {
        return Err(PageError::Fallback("configured forms of forms"));
    }
    // `loadEditEngineConfigurationWithIdentifier()`: only the builtin
    // form of forms exists.
    if form_key.is_some_and(|key| key != "default") {
        return Err(PageError::NotFound);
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
        if Style::from_headers(request.headers()) == Style::Phabricator {
            let shown = Shown {
                name: Some(form.name.clone()).filter(|name| form.id.is_some() || !name.is_empty()),
                preamble: preamble.unwrap_or_default(),
                view_policy: form.view_policy.clone(),
                errors: Vec::new(),
            };
            return render_phabricator(
                state,
                viewer,
                (&request, uri.path()),
                (engine, &form),
                shown,
            )
            .await;
        }
        let shown = Shown {
            name: Some(form.name.clone()),
            preamble: preamble.unwrap_or_default(),
            view_policy: form.view_policy.clone(),
            errors: Vec::new(),
        };
        return render_modern(state, viewer, &uri, (engine, &form), shown).await;
    }
    edit_post(state, viewer, (engine, &form, preamble), (request, &uri)).await
}

/// The form of the forms in the modern style, with `shown`'s values and
/// errors.
async fn render_modern<S: WebState>(
    state: &S,
    viewer: &WebUser,
    uri: &Uri,
    (engine, form): (&Engine, &Form),
    shown: Shown,
) -> Result<Response, PageError> {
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
    let values = vec![("policy.view", "View Policy", shown.view_policy)];
    Ok(Page(EditFormPage {
        shell: Shell::for_user(
            state.config(),
            viewer,
            &title,
            uri.path_and_query().map_or("/", |path| path.as_str()),
        ),
        title,
        action: uri.path().to_owned(),
        name: shown.name.unwrap_or_default(),
        name_error: (!shown.errors.is_empty()).then_some("Required"),
        errors: shown.errors,
        preamble: shown.preamble,
        policies: project_edit::policy_controls(state, viewer, None, values).await?,
        submit,
        cancel,
    })
    .into_response())
}

/// The error of an empty form name (`newRequiredError()` of
/// `PhabricatorEditEngineNameTransaction`).
const NAME_REQUIRED: &str = "Form name is required.";

/// What the form of a form shows in the Phabricator style: the form's
/// values, or those posted with PHP's validation errors.
struct Shown {
    /// `None` for a new form's (no `value` attribute).
    name: Option<String>,
    preamble: String,
    view_policy: String,
    /// The errors of the name, the only field PHP may refuse here.
    errors: Vec<String>,
}

/// The form of the forms in the Phabricator style
/// (`buildEditResponse()` of `PhabricatorEditEngineConfigurationEditEngine`,
/// which is configurable): the name, the preamble and the view policy,
/// under the engine's crumbs and the form's ("Form N" and "Edit", or
/// "Create Form").
#[expect(
    clippy::too_many_lines,
    reason = "the engine's fields, in the order PHP renders them"
)]
async fn render_phabricator<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (request, path): (&LoginRequest, &str),
    (engine, form): (&Engine, &Form),
    shown: Shown,
) -> Result<Response, PageError> {
    let Shown {
        name,
        preamble,
        view_policy,
        errors,
    } = shown;
    let config_engine = ENGINES
        .iter()
        .find(|engine| engine.key == CONFIG_ENGINE)
        .ok_or(PageError::Fallback("an edit engine not ported"))?;
    // The configuration of the form of forms is the builtin one (the
    // configured ones are PHP's): its edit policy is the Transactions
    // application's.
    let can_manage = can_edit(state, viewer, config_engine).await?;
    let edit_base = format!("/transactions/editengine/{}/edit/", engine.key);
    let configure = crate::revision_edit_page::form_actions(
        CONFIG_ENGINE,
        &edit_base,
        form.id,
        can_manage.then_some("default"),
    );
    let mut crumbs = crumbs(engine);
    let (title, submit, cancel, policy_uri) = match (form.id, &form.phid) {
        (Some(id), Some(phid)) => {
            let view = view_uri(engine, &id.to_string());
            crumbs.push(Crumb {
                name: format!("Form {id}"),
                href: Some(view.clone()),
                icon: None,
            });
            crumbs.push(Crumb {
                name: "Edit".to_owned(),
                href: None,
                icon: None,
            });
            (
                format!("Edit Form {id}: {}", form.display_name()),
                "Save Changes",
                view,
                format!("/policy/edit/object/{phid}/"),
            )
        }
        (None, _) => {
            crumbs.push(Crumb {
                name: "Create Form".to_owned(),
                href: None,
                icon: None,
            });
            (
                "Create Form".to_owned(),
                "Create New Form",
                format!("/transactions/editengine/{}/", engine.key),
                "/policy/edit/type/FORM/".to_owned(),
            )
        }
        (Some(_), None) => return Err(PageError::Fallback("forms without a PHID")),
    };
    let policies = Policies::load(state, viewer, &[view_policy.as_str()], &[]).await?;
    let groups = policies.groups("view", &view_policy)?;
    let chunk_threshold = phab_app_files::storage::Engines::from_config(state.config())
        .map_err(|_| PageError::Fallback("file storage Rust can't describe"))?
        .chunk_threshold();
    let short = if errors.is_empty() {
        None
    } else {
        Some("Required")
    };
    let controls = vec![
        edit_page::with_error(
            Control::EditText {
                label: "Name".to_owned(),
                name: "name".to_owned(),
                value: name,
                required: false,
                caption: None,
            },
            short,
        ),
        Control::Remarkup {
            label: "Preamble".to_owned(),
            name: "preamble".to_owned(),
            value: preamble,
            required: false,
            chunk_threshold,
        },
        Control::Policy {
            label: "Visible To".to_owned(),
            name: "policy.view".to_owned(),
            value: view_policy,
            capability: "view".to_owned(),
            groups,
            edit_uri: policy_uri,
        },
        Control::SubmitCancel {
            value: submit.to_owned(),
            cancel_uri: cancel,
        },
    ];
    let edit = edit_page::EditPage {
        title,
        application: &crate::transactions::TRANSACTIONS_DIALOG,
        required: &[],
        crumbs,
        application_menu: Vec::new(),
        configure: Some(configure),
        action: path.to_owned(),
        hidden: Vec::new(),
        controls,
        errors,
    };
    edit_page::render(state, viewer, request.headers(), edit).await
}

/// The post of the form of the forms: the name, the preamble and an
/// unchanged view policy.
async fn edit_post<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (engine, form, preamble): (&Engine, &Form, Option<String>),
    (request, uri): (LoginRequest, &Uri),
) -> Result<Response, PageError> {
    check_post(state, viewer, &request, engine)?;
    if !request.bool("editEngine") {
        // PHP shows the form again.
        return Err(PageError::Fallback("posts which aren't edit form posts"));
    }
    let name = request.str("name").unwrap_or_default().to_owned();
    let Some(posted_preamble) = request.str("preamble").map(str::to_owned) else {
        return Err(PageError::Fallback("form posts without every field"));
    };
    // `preamble_metadata`: the form's is `{}`; attached files are PHP's.
    let control = match request.str("preamble_metadata") {
        None | Some("{}" | "[]") => Value::Array(Vec::new()),
        Some(_) => return Err(PageError::Fallback("remarkup metadata")),
    };
    // References to revisions and commits get mention edges; users,
    // projects and files (which `{` embeds) are left to PHP.
    let changes_preamble = preamble.as_deref() != Some(posted_preamble.as_str());
    if changes_preamble
        && may_reference(&posted_preamble)
        && posted_preamble.contains(['{', '@', '#'])
    {
        return Err(PageError::Fallback("preambles which may reference objects"));
    }
    // A missing policy is null, which PHP fails to save.
    let view_policy = request
        .str("policy.view")
        .ok_or(PageError::Fallback("a form post without its policies"))?
        .to_owned();
    let changes_policy = view_policy != form.view_policy;
    if changes_policy {
        // `validatePolicyTransaction()`: the viewer, who may edit the
        // engine's forms (the application's `CAN_EDIT`), keeps seeing the
        // form whatever its policy (`hasAutomaticCapability()`), but only
        // the policies Rust knows are taken.
        web_edit::check_known_policy(state, &view_policy).await?;
        if !can_edit(state, viewer, engine).await? {
            return Err(PageError::Fallback("policy changes"));
        }
        // `scrambleFileSecrets()` of a stored form's files.
        if let Some(phid) = &form.phid
            && web_edit::has_files_to_scramble(state, phid).await?
        {
            return Err(PageError::Fallback(
                "view policy changes scrambling file secrets",
            ));
        }
    }
    if name.is_empty() {
        let phabricator = Style::from_headers(request.headers()) == Style::Phabricator;
        if changes_policy && phabricator {
            // The form would show the posted policy.
            return Err(PageError::Fallback("policy changes with the form's errors"));
        }
        // `PhabricatorEditEngineNameTransaction`'s only error. The
        // modern form shows the posted policy, checked above.
        let shown = Shown {
            name: Some(name),
            preamble: posted_preamble,
            view_policy,
            errors: vec![NAME_REQUIRED.to_owned()],
        };
        if !phabricator {
            let response = render_modern(state, viewer, uri, (engine, form), shown).await?;
            return Ok(crate::style::unwritten(response));
        }
        let path = uri.path();
        let response =
            render_phabricator(state, viewer, (&request, path), (engine, form), shown).await?;
        return Ok(crate::style::unwritten(response));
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
    let posted_preamble_text = posted_preamble.clone();
    let mut changes = vec![
        at_default(Change::Name(name), name_default),
        at_default(Change::Preamble(posted_preamble, control), preamble_default),
    ];
    if create || changes_policy {
        // Unchanged, the policy of a stored form has no effect.
        changes.push(at_default(Change::ViewPolicy(view_policy), !changes_policy));
    }
    require_writes(state)?;
    let context = web_edit::context(state);
    let api_request = web_edit::request(state, &context, viewer, serde_json::Map::new());
    let texts = [posted_preamble_text.as_str()];
    let mentioning = (changes_preamble && may_reference(&posted_preamble_text))
        .then_some((&api_request, &texts[..]));
    let id = editor::apply_mentioning(
        state.database(),
        form,
        (&changes, create),
        (viewer.user.phid.as_str(), WEB_SOURCE),
        (state.now(), mentioning),
    )
    .await
    .map_err(project_edit::method_error)?;
    let mut request = request;
    request.set_submit_cookie(state.config(), CONFIG_ENGINE, state.now());
    Ok(request.redirect(state.config(), &view_uri(engine, &id.to_string())))
}

/// `/transactions/editengine/{engineKey}/edit/`: a new form.
pub(crate) async fn edit_create<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path(engine_key): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let parts = (method, uri, headers, body);
    edit_page(state.as_ref(), &viewer, (&engine_key, None, None), parts).await
}

/// `/transactions/editengine/{engineKey}/edit/form/{formKey}/`: a new
/// form, with the form of forms the URI names (the crumb "Create Form" of
/// the form lists links there).
pub(crate) async fn edit_create_with<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path((engine_key, form_key)): Path<(String, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let parts = (method, uri, headers, body);
    edit_page(
        state.as_ref(),
        &viewer,
        (&engine_key, None, Some(&form_key)),
        parts,
    )
    .await
}

/// `edit/nocreate/` (`buildNoCreateResponse()` of the form engine), which
/// the disabled "Create Form" crumb of the form lists opens: the "No
/// Create Permission" dialog, whoever asks, its cancel button to the
/// engine's forms. The default create form of forms is the builtin one
/// (stored forms of forms are PHP's).
async fn no_create<S: WebState>(
    state: &S,
    viewer: &WebUser,
    engine_key: &str,
    ((method, uri, headers, body), style): (Parts, Style),
) -> Result<Response, PageError> {
    let request = LoginRequest::new(method, uri.clone(), headers, &body);
    let engine = in_workflow(&request, engine(state, viewer, engine_key).await)?;
    if has_forms_of_forms(state).await? {
        return Err(PageError::Fallback("configured forms of forms"));
    }
    let title = "No Create Permission";
    let paragraph = "You do not have permission to create these objects.";
    let cancel = format!("/transactions/editengine/{}/", engine.key);
    let Some(resources) = dialog_resources(state, viewer, (&request, &uri), style).await? else {
        return Ok(project_edit::dialog(
            state,
            viewer,
            &uri,
            (title, vec![paragraph], None),
            Vec::new(),
            cancel,
        ));
    };
    let dialog = simple_dialog(uri.path(), (title, &[paragraph], None), cancel);
    send_dialog(state, viewer, &request, (engine, resources), &dialog).await
}

/// `/transactions/editengine/{engineKey}/edit/{id}/`, and the edit
/// action `nocreate` ([`no_create()`]); the other actions are PHP's.
#[expect(
    clippy::too_many_arguments,
    reason = "the request's parts, as axum hands them"
)]
pub(crate) async fn edit_form<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path((engine_key, id)): Path<(String, String)>,
    method: Method,
    style: Style,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let parts = (method, uri, headers, body);
    match id.as_str() {
        "nocreate" => no_create(state.as_ref(), &viewer, &engine_key, (parts, style)).await,
        "parameters" | "nodefault" | "nomanage" | "comment" => {
            Err(PageError::Fallback("the edit actions of the form engine"))
        }
        _ => {
            edit_page(
                state.as_ref(),
                &viewer,
                (&engine_key, Some(&id), None),
                parts,
            )
            .await
        }
    }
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
