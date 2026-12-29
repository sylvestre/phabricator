//! The repository writes of the management pages, made as PHP's make
//! them: activating or deactivating (`edit/activate/`,
//! `DiffusionRepositoryEditActivateController`), scheduling an update
//! (`edit/update/`, `DiffusionRepositoryEditUpdateController`), enabling
//! or disabling publishing (`edit/publish/`,
//! `DiffusionRepositoryEditPublishingController`), enabling or disabling a
//! URI (`uri/disable/<id>/`, `DiffusionRepositoryURIDisableController`),
//! editing a URI (`uri/edit/<id>/`, the form of `DiffusionURIEditEngine`),
//! and the dialog of deleting, which doesn't write (`edit/delete/`, a
//! command to run). The rows of the builtin URIs repository hosting left
//! are unknown URIs (`PhabricatorRepositoryURIQuery` ignores them).
//!
//! The posts run the Rust editors of `diffusion.repository.edit`,
//! `diffusion.uri.edit` and `diffusion.looksoon` with a web content source;
//! the GET pages are PHP's dialogs. The forms post what PHP's dialogs post
//! (nothing but the CSRF token), so the replay of a post Rust leaves to
//! PHP is PHP's own.
//!
//! Repositories the viewer can't edit get PHP's policy exception. The
//! dialogs' posts as workflow (Ajax) requests are answered in JSON. Left to
//! PHP (`421`, before writing): other workflow requests, invalid CSRF
//! tokens (but Ajax ones), read-only installs, and every edit the editors leave to
//! PHP (cluster repositories, URIs `PhutilURI` may read differently...).
//!
//! In the Phabricator style, the URI form is PHP's page byte for byte
//! ([`render_uri_form()`]), and a post the URI editor refuses shows it
//! again with the posted values, the errors and their fields' "Invalid",
//! nothing written; in the modern style, PHP shows
//! those errors.

use axum::body::Bytes;
use axum::http::{HeaderMap, Method, Uri};
use axum::response::{IntoResponse, Response};
use phab_app_differential::repository;
use phab_app_diffusion::look_soon::LookSoon;
use phab_conduit::Method as _;
use phab_db::editor::WEB_SOURCE;
use serde_json::{Map, Value, json};

use super::Context;
use super::manage::doclink;
use crate::error::PageError;
use crate::harbormaster::internal;
use crate::login::request::LoginRequest;
use crate::project_edit::{self, dialog_page};
use crate::state::WebState;
use crate::viewer::WebUser;
use crate::web_edit;

/// A write page's request: its method, URI, headers and body.
pub(crate) struct Post {
    pub(crate) uri: Uri,
    pub(crate) headers: HeaderMap,
    pub(crate) body: Option<Bytes>,
}

impl Post {
    fn request(&self) -> LoginRequest {
        let method = if self.body.is_some() {
            Method::POST
        } else {
            Method::GET
        };
        LoginRequest::new(
            method,
            self.uri.clone(),
            self.headers.clone(),
            &self.body.clone().unwrap_or_default(),
        )
    }
}

/// `loadDiffusionContextForEdit()`: PHP's query requires `CAN_EDIT` and
/// raises a policy exception without it.
async fn require_edit<S: WebState>(
    state: &S,
    viewer: &WebUser,
    context: &Context,
) -> Result<(), PageError> {
    let can_edit = repository::can_edit(
        state.database(),
        state.config(),
        &viewer.user.viewer(),
        &context.repository,
        state.now(),
    )
    .await
    .map_err(internal)?;
    if can_edit {
        Ok(())
    } else {
        // Raised as the context loads, before the controller knows the
        // repository: Diffusion's crumb alone.
        Err(super::edit_rejection(state, viewer, &context.repository, context_controller()).await)
    }
}

/// Runs `apply` (an editor's entry point) as the viewer with `params`:
/// the messages of PHP's validation errors when it refuses the edit
/// (nothing is written).
async fn run_editor_or_refuse<S: WebState>(
    state: &S,
    viewer: &WebUser,
    params: Value,
    method: Editor,
) -> Result<Result<(), Vec<String>>, PageError> {
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    let Value::Object(params) = params else {
        return Err(internal(std::io::Error::other(
            "parameters which are not a map",
        )));
    };
    let context = web_edit::context(state);
    let request = web_edit::request(state, &context, viewer, params);
    let result = match method {
        Editor::Repository => {
            phab_app_diffusion::repository_edit::apply(&request, WEB_SOURCE).await
        }
        Editor::Uri => phab_app_diffusion::uri_edit::apply(&request, WEB_SOURCE).await,
        Editor::LookSoon => LookSoon.execute(&request).await,
    };
    match result {
        Ok(_) => Ok(Ok(())),
        Err(error) => match phab_conduit::edit::validation_messages(&error) {
            Some(messages) => Ok(Err(messages)),
            None => Err(project_edit::method_error(error)),
        },
    }
}

/// Runs `apply` (an editor's entry point) as the viewer with `params`;
/// PHP explains its validation errors.
async fn run_editor<S: WebState>(
    state: &S,
    viewer: &WebUser,
    params: Value,
    method: Editor,
) -> Result<(), PageError> {
    run_editor_or_refuse(state, viewer, params, method)
        .await?
        .map_err(|_| PageError::Fallback("edits PHP refuses"))
}

/// The editors the pages run.
#[derive(Debug, Clone, Copy)]
enum Editor {
    Repository,
    Uri,
    LookSoon,
}

/// One repository transaction, as `objectIdentifier` and `transactions`.
fn transaction(id: i64, kind: &str, value: &Value) -> Value {
    json!({
        "objectIdentifier": id,
        "transactions": [{"type": kind, "value": value}],
    })
}

/// A dialog: its title, paragraphs, submit button and documentation link.
struct Dialog {
    title: &'static str,
    paragraphs: Vec<String>,
    submit: Option<&'static str>,
    link: Option<&'static str>,
}

impl Dialog {
    fn new(title: &'static str, paragraphs: &[&str], submit: Option<&'static str>) -> Self {
        Self {
            title,
            paragraphs: paragraphs.iter().map(|text| (*text).to_owned()).collect(),
            submit,
            link: None,
        }
    }
}

/// The dialog of `edit/<action>/` which only explains: deleting.
fn explaining_dialog(repository: &repository::Repository, action: &str) -> Option<Dialog> {
    Some(match action {
        "delete" => Dialog {
            title: "Delete Repository",
            paragraphs: vec![
                "To permanently destroy this repository, run this command from the command line:"
                    .to_owned(),
                format!(
                    "phabricator/ $ ./bin/remove destroy {}",
                    super::uris::readable_argument(&repository.monogram())
                ),
                "Repositories can not be permanently destroyed from the web interface. See \
                 Permanently Destroying Data in the documentation for more information."
                    .to_owned(),
            ],
            submit: None,
            link: Some("Permanently Destroying Data"),
        },
        _ => return None,
    })
}

/// The confirmation dialog of `edit/<action>/` before its post.
fn confirmation(repository: &repository::Repository, action: &str) -> Dialog {
    match action {
        "activate" if repository.is_tracked() => Dialog::new(
            "Deactivate Repository",
            &[
                "If you deactivate this repository, it will no longer be updated. Observation and \
               mirroring will cease, and pushing and pulling will be disabled. You can \
               reactivate the repository later.",
            ],
            Some("Deactivate Repository"),
        ),
        "activate" => {
            let is_new = repository
                .detail("newly-initialized")
                .is_some_and(phab_core::php::is_truthy);
            let body = if is_new {
                "This repository will observe an existing remote repository. It will begin \
                 fetching changes from the remote."
            } else {
                "This repository will resume updates, observation, mirroring, and serving any \
                 configured read and write traffic."
            };
            Dialog::new("Activate Repository", &[body], Some("Activate Repository"))
        }
        "publish" if !is_publishing_disabled(repository.detail("herald-disabled")) => Dialog::new(
            "Disable Publishing",
            &[
                "If you disable publishing for this repository, new commits will not: send \
                 email, publish feed stories, trigger audits, or trigger Herald.",
                "This option is most commonly used to temporarily allow a major repository \
                 maintenance operation (like a history rewrite) to occur with minimal \
                 disruption to users.",
            ],
            Some("Disable Publishing"),
        ),
        "publish" => Dialog::new(
            "Reactivate Publishing",
            &[
                "If you reactivate publishing for this repository, new commits that become \
                 reachable from permanent refs will: send email, publish feed stories, trigger \
                 audits, and trigger Herald.",
                "Commits which became reachable from a permanent ref while publishing was \
                 disabled will not trigger these actions retroactively.",
            ],
            Some("Reactivate Publishing"),
        ),
        _ => {
            let name = "Diffusion User Guide: Repository Updates";
            let mut dialog = Dialog::new(
                "Update Repository Now",
                &[
                    "Normally, repositories are automatically updated based on how much time \
                     has elapsed since the last commit. This helps reduce load if you have a \
                     large number of mostly inactive repositories, which is common.",
                    "You can manually schedule an update for this repository. The daemons will \
                     perform the update as soon as possible. This may be helpful if you have \
                     just made a commit to a rarely used repository.",
                ],
                Some("Schedule Update"),
            );
            dialog.paragraphs.push(format!(
                "To learn more about how repositories are updated, read {name} in the \
                 documentation."
            ));
            dialog.link = Some(name);
            dialog
        }
    }
}

/// The controllers of the repository's management actions, as their
/// exceptions show them: Diffusion's crumbs, once
/// `loadDiffusionContextForEdit()` required the repository's CSS.
fn context_controller() -> crate::error_pages::Controller {
    crate::error_pages::Controller::new(&super::dialogs::DIFFUSION_DIALOG, "/diffusion/")
        .requiring(super::CONTEXT_RESOURCES)
}

/// The controllers of `edit/<action>/` (`DiffusionRepositoryManageController`):
/// [`context_controller()`], whose crumbs name the repository and its
/// management.
fn manage_controller(repository: &repository::Repository) -> crate::error_pages::Controller {
    let uri = repository.uri();
    context_controller()
        .with_crumb(&repository.display_name(), Some(&uri))
        .with_crumb("Manage", Some(&format!("{uri}manage/")))
}

/// `GET|POST <repository>/edit/<action>/`.
pub(crate) async fn repository<S: WebState>(
    state: &S,
    viewer: &WebUser,
    context: Context,
    (action, post): (&str, Post),
) -> Result<Response, PageError> {
    require_edit(state, viewer, &context).await?;
    let repository = &context.repository;
    let panel = format!("{}manage/basics/", repository.uri());
    let request = post.request();
    // The delete dialog only explains, and its post shows it again.
    let explaining = explaining_dialog(repository, action);
    if request.is_post() && explaining.is_none() {
        // The dialogs' forms, which `JX.Workflow` posts with Ajax from
        // PHP's pages: answered in JSON.
        let workflow = crate::workflow::is_workflow(&request);
        if workflow {
            crate::workflow::check_post(state, viewer, &request, true).await?;
        } else {
            web_edit::check_form_post_in(state, viewer, &request, || {
                manage_controller(repository)
            })?;
        }
        let (params, editor) = match action {
            "activate" => {
                let status = if repository.is_tracked() {
                    "inactive"
                } else {
                    "active"
                };
                (
                    transaction(repository.id, "status", &json!(status)),
                    Editor::Repository,
                )
            }
            "publish" => {
                let disabled = is_publishing_disabled(repository.detail("herald-disabled"));
                (
                    transaction(repository.id, "publish", &json!(disabled)),
                    Editor::Repository,
                )
            }
            _ => (
                json!({"repositories": [repository.phid.as_str()]}),
                Editor::LookSoon,
            ),
        };
        run_editor(state, viewer, params, editor).await?;
        if workflow {
            // `AphrontReloadResponse` (no URI in Ajax) but for updates,
            // which redirect.
            let path = (action == "update").then_some(panel.as_str());
            // `loadDiffusionContextForEdit()` required the repository's
            // CSS first.
            let mut resources = crate::workflow::resources(state, viewer, &request).await?;
            for name in super::CONTEXT_RESOURCES {
                resources.require(name);
            }
            return crate::workflow::redirect_in(state, &request, &resources, path);
        }
        return Ok(request.redirect(state.config(), &panel));
    }
    let phabricator_page = crate::style::Style::from_headers(&post.headers)
        == crate::style::Style::Phabricator
        && !crate::workflow::is_workflow(&request)
        && crate::phui::page::unsupported_request(post.uri.query()).is_none();
    if action == "delete" && phabricator_page {
        return delete_dialog_page(state, viewer, (repository, &request), panel).await;
    }
    let dialog = explaining.unwrap_or_else(|| confirmation(repository, action));
    if phabricator_page && !request.is_post() {
        return confirmation_page(
            state,
            viewer,
            (repository, &request),
            (action, &dialog),
            panel,
        )
        .await;
    }
    let page = dialog_page(
        state,
        viewer,
        &post.uri,
        (dialog.title, dialog.paragraphs, dialog.submit),
        Vec::new(),
        panel,
    );
    let response = match dialog.link {
        Some(name) => page.with_link(name, doclink(name)).into_response(),
        None => page.into_response(),
    };
    // Nothing is written: viewers in the Phabricator style get PHP's.
    Ok(crate::style::unwritten(response))
}

/// `DiffusionRepositoryEditDeleteController`'s dialog in the Phabricator
/// style, as the page of its controller, for a page load or a post
/// (which shows it again): the command which destroys the repository,
/// and the documentation's link.
async fn delete_dialog_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (repository, request): (&repository::Repository, &LoginRequest),
    panel: String,
) -> Result<Response, PageError> {
    use crate::diff_html::escape;
    let command = format!(
        "phabricator/ $ ./bin/remove destroy {}",
        super::uris::readable_argument(&repository.monogram())
    );
    // `PhabricatorEnv::getDoclink()`.
    let doc_uri = "https://secure.phabricator.com/diviner/find/?name=Permanently%20Destroying%20Data&type=article&jump=1";
    let children = format!(
        "<p class=\"aphront-dialog-view-paragraph\">To permanently destroy this repository, run \
         this command from the command line:</p><p class=\"aphront-dialog-view-paragraph \
         aphront-dialog-view-command\"><tt>{}</tt></p><p \
         class=\"aphront-dialog-view-paragraph\">Repositories can not be permanently destroyed \
         from the web interface. See <a href=\"{}\" target=\"_blank\">Permanently Destroying \
         Data</a> in the documentation for more information.</p>",
        escape(&command),
        escape(doc_uri)
    );
    let dialog = crate::phui::views::Dialog {
        title: "Delete Repository".to_owned(),
        submit_uri: Some(request.uri.path().to_owned()),
        children: Some(crate::phui::views::LazyHtml(std::sync::Arc::new(
            move |_| children.clone(),
        ))),
        cancel_uri: panel,
        cancel_text: "Close".to_owned(),
        ..crate::phui::views::Dialog::default()
    };
    let controller = manage_controller(repository);
    let mut resources = crate::phui::Resources::new(0);
    for name in controller.required {
        resources.require(name);
    }
    crate::revision_edit_page::application_dialog_page_in(
        state,
        viewer,
        request.headers(),
        (resources, &dialog),
        (controller.application, controller.crumbs),
        None,
    )
    .await
}

/// The confirmation dialog of `edit/<action>/` in the Phabricator style,
/// as the page of its controller: the activation's body is its text
/// (`appendChild()`), the others' are paragraphs (`appendParagraph()`),
/// the update's last one with the documentation's link.
async fn confirmation_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (repository, request): (&repository::Repository, &LoginRequest),
    (action, dialog): (&str, &Dialog),
    panel: String,
) -> Result<Response, PageError> {
    use crate::diff_html::escape;
    let children = if action == "activate" {
        dialog
            .paragraphs
            .iter()
            .map(|text| escape(text))
            .collect::<String>()
    } else {
        let mut html = String::new();
        for text in &dialog.paragraphs {
            let paragraph = match dialog.link {
                Some(name) if text.contains(name) => escape(text).replace(
                    &escape(name),
                    &format!(
                        "<a href=\"{}\" target=\"_blank\">{}</a>",
                        escape(&super::manage::phui_doclink(name)),
                        escape(name)
                    ),
                ),
                _ => escape(text),
            };
            html.push_str("<p class=\"aphront-dialog-view-paragraph\">");
            html.push_str(&paragraph);
            html.push_str("</p>");
        }
        html
    };
    let view = crate::phui::views::Dialog {
        title: dialog.title.to_owned(),
        submit_uri: Some(request.uri.path().to_owned()),
        children: Some(crate::phui::views::LazyHtml(std::sync::Arc::new(
            move |_| children.clone(),
        ))),
        submit: dialog.submit.map(str::to_owned),
        cancel_uri: panel,
        cancel_text: "Cancel".to_owned(),
        ..crate::phui::views::Dialog::default()
    };
    let controller = manage_controller(repository);
    let mut resources = crate::phui::Resources::new(0);
    for name in controller.required {
        resources.require(name);
    }
    crate::revision_edit_page::application_dialog_page_in(
        state,
        viewer,
        request.headers(),
        (resources, &view),
        (controller.application, controller.crumbs),
        None,
    )
    .await
}

/// `isPublishingDisabled()`, as a boolean.
fn is_publishing_disabled(value: Option<&Value>) -> bool {
    value.is_some_and(phab_core::php::is_truthy)
}

/// Whether the URI `id` of the repository is disabled; `None` when the
/// repository has no URI `id` (`PhabricatorRepositoryURIQuery` ignores
/// the rows of builtin URIs).
async fn uri_row<S: WebState>(
    state: &S,
    context: &Context,
    id: i64,
) -> Result<Option<bool>, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT isDisabled FROM {} WHERE id = ? AND repositoryPHID = ? AND \
         builtinProtocol IS NULL",
        database.table("repository", "repository_uri")
    );
    let row = phab_db::sqlx::query(&sql)
        .bind(id)
        .bind(context.repository.phid.as_str())
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    row.map(|row| Ok(phab_db::rows::int(&row, "isDisabled")? != 0))
        .transpose()
}

/// `GET|POST <repository>/uri/disable/<id>/`.
pub(crate) async fn disable_uri<S: WebState>(
    state: &S,
    viewer: &WebUser,
    context: Context,
    (id, post): (i64, Post),
) -> Result<Response, PageError> {
    require_edit(state, viewer, &context).await?;
    let disabled = uri_row(state, &context, id)
        .await?
        .ok_or(PageError::NotFoundRequiring(super::CONTEXT_RESOURCES))?;
    let view = format!("{}uri/view/{id}/", context.repository.uri());
    let uri = &post.uri;
    let request = post.request();
    if request.is_post() {
        web_edit::check_form_post_in(state, viewer, &request, context_controller)?;
        let mut params = Map::new();
        params.insert("objectIdentifier".to_owned(), json!(id));
        params.insert(
            "transactions".to_owned(),
            json!([{"type": "disable", "value": !disabled}]),
        );
        run_editor(state, viewer, Value::Object(params), Editor::Uri).await?;
        return Ok(request.redirect(state.config(), &view));
    }
    let (title, body) = if disabled {
        (
            "Enable URI",
            "Enable this URI? Any configured behaviors will begin working again.",
        )
    } else {
        (
            "Disable URI",
            "Disable this URI? It will no longer be observed, fetched, mirrored, served or \
             shown to users.",
        )
    };
    let phabricator_page = crate::style::Style::from_headers(&post.headers)
        == crate::style::Style::Phabricator
        && !crate::workflow::is_workflow(&request)
        && crate::phui::page::unsupported_request(post.uri.query()).is_none();
    if phabricator_page {
        // `newDialog()` as the controller's page: Diffusion's crumbs
        // (`buildApplicationCrumbs()`), the dialog's title, one paragraph.
        let children = format!(
            "<p class=\"aphront-dialog-view-paragraph\">{}</p>",
            crate::diff_html::escape(body)
        );
        let dialog = crate::phui::views::Dialog {
            title: title.to_owned(),
            submit_uri: Some(request.uri.path().to_owned()),
            children: Some(crate::phui::views::LazyHtml(std::sync::Arc::new(
                move |_| children.clone(),
            ))),
            submit: Some(title.to_owned()),
            cancel_uri: view,
            cancel_text: "Cancel".to_owned(),
            ..crate::phui::views::Dialog::default()
        };
        let controller = context_controller();
        let mut resources = crate::phui::Resources::new(0);
        for name in controller.required {
            resources.require(name);
        }
        return crate::revision_edit_page::application_dialog_page_in(
            state,
            viewer,
            request.headers(),
            (resources, &dialog),
            (controller.application, controller.crumbs),
            None,
        )
        .await;
    }
    Ok(dialog_page(
        state,
        viewer,
        uri,
        (title, vec![body.to_owned()], Some(title)),
        Vec::new(),
        view,
    )
    .into_response())
}

#[derive(askama::Template)]
#[template(path = "diffusion_uri_edit.html")]
pub(crate) struct UriEditPage {
    shell: crate::shell::Shell,
    title: String,
    action: String,
    uri: String,
    /// The options: value, label and whether it is selected.
    io: Vec<(&'static str, String, bool)>,
    display: Vec<(&'static str, String, bool)>,
    cancel: String,
    submit: &'static str,
    /// PHP's validation errors of a refused post, and the short message
    /// of each field they are about (URI, I/O, display).
    errors: Vec<String>,
    field_errors: [Option<&'static str>; 3],
}

/// The URI form in the modern style, with `form`'s values and errors.
fn modern_uri_form<S: WebState>(
    state: &S,
    viewer: &WebUser,
    post: &Post,
    form: UriForm,
    cancel: String,
) -> Response {
    let (title, submit) = match form.id {
        Some(id) => (format!("Edit Repository URI {id}"), "Save Changes"),
        None => ("Create Repository URI".to_owned(), "Create Repository URI"),
    };
    let mut field_errors = [None; 3];
    for error in &form.errors {
        let (index, short) = match error_field(error) {
            "io" => (1, "Invalid"),
            "display" => (2, "Invalid"),
            _ if form.uri.as_deref().is_none_or(str::is_empty) => (0, "Required"),
            _ => (0, "Invalid"),
        };
        field_errors[index] = Some(short);
    }
    let current = post.uri.path_and_query().map_or("/", |path| path.as_str());
    crate::response::Page(UriEditPage {
        shell: crate::shell::Shell::for_user(state.config(), viewer, &title, current),
        title,
        action: post.uri.path().to_owned(),
        uri: form.uri.unwrap_or_default(),
        io: options(&IO_OPTIONS, &form.io),
        display: options(&DISPLAY_OPTIONS, &form.display),
        cancel,
        submit,
        errors: form.errors,
        field_errors,
    })
    .into_response()
}

/// The URI columns the form edits: `uri`, `ioType` and `displayType`
/// (`PhabricatorRepositoryURIQuery` ignores the rows of builtin URIs).
async fn uri_columns<S: WebState>(
    state: &S,
    context: &Context,
    id: i64,
) -> Result<Option<(String, String, String)>, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT uri, ioType, displayType FROM {} WHERE id = ? AND repositoryPHID = ? AND \
         builtinProtocol IS NULL",
        database.table("repository", "repository_uri")
    );
    let row = phab_db::sqlx::query(&sql)
        .bind(id)
        .bind(context.repository.phid.as_str())
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    row.map(|row| {
        Ok((
            phab_db::rows::text(&row, "uri")?,
            phab_db::rows::text(&row, "ioType")?,
            phab_db::rows::text(&row, "displayType")?,
        ))
    })
    .transpose()
}

/// `getAvailableIOTypeOptions()`, with `getIOTypeMap()`'s labels.
const IO_OPTIONS: [(&str, &str, &str); 4] = [
    ("default", "Default", "Use default behavior."),
    ("none", "No I/O", "Do not perform any I/O."),
    ("observe", "Observe", "Copy from a remote."),
    ("mirror", "Mirror", "Push a copy to a remote."),
];

/// `getAvailableDisplayTypeOptions()`, with `getDisplayTypeMap()`'s labels.
const DISPLAY_OPTIONS: [(&str, &str, &str); 3] = [
    ("default", "Default", "Use default behavior."),
    ("always", "Visible", "Show as a clone URI."),
    ("never", "Hidden", "Do not show as a clone URI."),
];

fn options(
    choices: &[(&'static str, &str, &str)],
    current: &str,
) -> Vec<(&'static str, String, bool)> {
    choices
        .iter()
        .map(|(value, label, short)| (*value, format!("{label}: {short}"), *value == current))
        .collect()
}

/// `GET|POST <repository>/uri/edit/<id>/`: the form of
/// `DiffusionURIEditEngine`. Its post sends
/// every field to the Rust `diffusion.uri.edit` editor, which drops those
/// without effect, as PHP's form does (`setContinueOnNoEffect()`).
pub(crate) async fn edit_uri<S: WebState>(
    state: &S,
    viewer: &WebUser,
    context: Context,
    (id, post): (i64, Post),
) -> Result<Response, PageError> {
    require_edit(state, viewer, &context).await?;
    let (uri, io, display) = uri_columns(state, &context, id)
        .await?
        .ok_or(PageError::NotFoundRequiring(super::CONTEXT_RESOURCES))?;
    let view = format!("{}uri/view/{id}/", context.repository.uri());
    let request = post.request();
    let mut shown_as_get = false;
    if request.is_post() {
        web_edit::check_form_post(state, viewer, &request)?;
        // Without `editEngine`, PHP shows the form again, as a get does.
        // In either style.
        shown_as_get = !request.bool("editEngine");
    }
    if request.is_post() && !shown_as_get {
        let field = |name: &str| {
            request
                .str(name)
                .map(str::to_owned)
                .ok_or(PageError::Fallback("a form without one of its fields"))
        };
        let (uri, io, display) = (field("uri")?, field("io")?, field("display")?);
        let params = json!({
            "objectIdentifier": id,
            "transactions": [
                {"type": "uri", "value": uri},
                {"type": "io", "value": io},
                {"type": "display", "value": display},
            ],
        });
        if let Err(errors) = run_editor_or_refuse(state, viewer, params, Editor::Uri).await? {
            let form = UriForm {
                id: Some(id),
                uri: Some(uri),
                io,
                display,
                errors,
            };
            if crate::style::Style::from_headers(&post.headers) != crate::style::Style::Phabricator
            {
                let response = modern_uri_form(state, viewer, &post, form, view);
                return Ok(crate::style::unwritten(response));
            }
            let response = render_uri_form(state, viewer, (&context, &post), view, form).await?;
            return Ok(crate::style::unwritten(response));
        }
        // `newEditResponse()`.
        let mut request = request;
        request.set_submit_cookie(state.config(), "diffusion.uri", state.now());
        return Ok(request.redirect(state.config(), &view));
    }
    if crate::style::Style::from_headers(&post.headers) == crate::style::Style::Phabricator {
        if let Some(reason) = crate::phui::page::unsupported_request(post.uri.query()) {
            return Err(PageError::Fallback(reason));
        }
        if post.uri.query().is_some_and(|query| !query.is_empty()) {
            return Err(PageError::Fallback("edit forms with parameters"));
        }
        let form = UriForm {
            id: Some(id),
            uri: Some(uri),
            io,
            display,
            errors: Vec::new(),
        };
        return render_uri_form(state, viewer, (&context, &post), view, form).await;
    }
    let form = UriForm {
        id: Some(id),
        uri: Some(uri),
        io,
        display,
        errors: Vec::new(),
    };
    Ok(modern_uri_form(state, viewer, &post, form, view))
}

/// `GET|POST <repository>/uri/edit/`: the creation form of
/// `DiffusionURIEditEngine` in the Phabricator style, and its post, which
/// the Rust editor writes ([`phab_app_diffusion::uri_edit::create_from_web()`]);
/// PHP's validation error shows the form again, in either style.
/// Workflow requests, query strings (in the Phabricator style), posts
/// which aren't the edit form's or lack one of its fields, and what the
/// editor leaves to PHP go to PHP.
pub(crate) async fn create_uri<S: WebState>(
    state: &S,
    viewer: &WebUser,
    context: Context,
    post: Post,
) -> Result<Response, PageError> {
    require_edit(state, viewer, &context).await?;
    let phabricator =
        crate::style::Style::from_headers(&post.headers) == crate::style::Style::Phabricator;
    let request = post.request();
    if request.exists("__ajax__") || request.exists("__wflow__") {
        return Err(PageError::Fallback("a workflow request"));
    }
    // `getObjectCreateCancelURI()`: the application's.
    let cancel = "/diffusion/".to_owned();
    if !request.is_post() {
        if let Some(reason) = crate::phui::page::unsupported_request(post.uri.query()) {
            return Err(PageError::Fallback(reason));
        }
        if post.uri.query().is_some_and(|query| !query.is_empty()) {
            return Err(PageError::Fallback("edit forms with parameters"));
        }
        let form = UriForm {
            id: None,
            uri: None,
            io: "default".to_owned(),
            display: "default".to_owned(),
            errors: Vec::new(),
        };
        if !phabricator {
            return Ok(modern_uri_form(state, viewer, &post, form, cancel));
        }
        return render_uri_form(state, viewer, (&context, &post), cancel, form).await;
    }
    web_edit::check_form_post(state, viewer, &request)?;
    if !request.bool("editEngine") {
        return Err(PageError::Fallback("posts which aren't edit form posts"));
    }
    let field = |name: &str| {
        request
            .str(name)
            .map(str::to_owned)
            .ok_or(PageError::Fallback("a form without one of its fields"))
    };
    let (uri, io, display) = (field("uri")?, field("io")?, field("display")?);
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    let api_context = web_edit::context(state);
    let api = web_edit::request(state, &api_context, viewer, Map::new());
    let created = phab_app_diffusion::uri_edit::create_from_web(
        &api,
        context.repository.phid.as_str(),
        (uri.clone(), io.clone(), display.clone()),
    )
    .await
    .map_err(project_edit::method_error)?;
    match created {
        Ok(id) => {
            let mut request = request;
            request.set_submit_cookie(state.config(), "diffusion.uri", state.now());
            let view = format!("{}uri/view/{id}/", context.repository.uri());
            Ok(request.redirect(state.config(), &view))
        }
        Err(errors) => {
            let form = UriForm {
                id: None,
                uri: Some(uri),
                io,
                display,
                errors,
            };
            if !phabricator {
                let response = modern_uri_form(state, viewer, &post, form, cancel);
                return Ok(crate::style::unwritten(response));
            }
            let response = render_uri_form(state, viewer, (&context, &post), cancel, form).await?;
            Ok(crate::style::unwritten(response))
        }
    }
}

/// What the URI form shows in the Phabricator style: the URI's values,
/// or those posted with PHP's validation errors.
struct UriForm {
    /// The URI's ID, `None` for a new one.
    id: Option<i64>,
    /// The URI, `None` for a new URI's form (`initializeNewURI()`).
    uri: Option<String>,
    io: String,
    display: String,
    errors: Vec<String>,
}

/// The field of `DiffusionURIEditEngine` whose transaction an error of
/// `DiffusionURIEditor::validateTransaction()` is about: `io`, `display`
/// or `uri`.
fn error_field(message: &str) -> &'static str {
    if message.starts_with("You can not set this URI to use Observe IO")
        || (message.starts_with("Value \"") && message.contains("\" is not a valid IO setting"))
    {
        "io"
    } else if message.starts_with("Value \"")
        && message.contains("\" is not a valid display setting")
    {
        "display"
    } else {
        "uri"
    }
}

/// `getControlInstructions()` of the URI field.
fn uri_instructions(vcs: &str) -> Option<&'static str> {
    match vcs {
        "git" => Some(
            "Provide the URI of a Git repository. It should usually look like one of these \
             examples:\n\n| Example Git URIs\n| -----------------------\n| \
             `git@github.com:example/example.git`\n| `ssh://user@host.com/git/example.git`\n| \
             `https://example.com/repository.git`",
        ),
        "hg" => Some(
            "Provide the URI of a Mercurial repository. It should usually look like one of \
             these examples:\n\n| Example Mercurial URIs\n|-----------------------\n| \
             `ssh://hg@bitbucket.org/example/repository`\n| \
             `https://bitbucket.org/example/repository`",
        ),
        _ => None,
    }
}

/// The form of `DiffusionURIEditEngine` in the Phabricator style
/// (`buildEditResponse()`; the engine isn't configurable): the URI with
/// its instructions, the I/O and display types, under the Diffusion, "URI
/// N" and "Edit" crumbs. A submitted form marks each field with the short
/// message of its error, "Invalid", and the URI loses its "Required".
async fn render_uri_form<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (context, post): (&Context, &Post),
    view: String,
    form: UriForm,
) -> Result<Response, PageError> {
    use crate::phui::edit_page::{self, EditPage, with_error};
    use crate::phui::form::Control;
    use crate::phui::views::Crumb;

    let UriForm {
        id,
        uri,
        io,
        display,
        errors,
    } = form;
    let submitted = !errors.is_empty();
    let short = |field: &str| {
        let mut found = errors.iter().filter(|error| error_field(error) == field);
        found.next().map(|error| {
            if error == "A repository URI must have a nonempty URI." {
                "Required"
            } else {
                "Invalid"
            }
        })
    };
    let mut controls = Vec::new();
    if let Some(text) = uri_instructions(&context.repository.vcs) {
        let html = crate::remarkup::render_instructions(state, &viewer.user.viewer(), &[text])
            .await?
            .remove(0);
        controls.push(Control::Instructions(
            String::from_utf8_lossy(html.as_bytes()).into_owned(),
        ));
    }
    let select =
        |label: &str, name: &str, value: String, choices: &[(&str, &str, &str)]| Control::Select {
            label: label.to_owned(),
            name: name.to_owned(),
            value: Some(value),
            options: choices
                .iter()
                .map(|(value, label, text)| ((*value).to_owned(), format!("{label}: {text}")))
                .collect(),
        };
    controls.push(with_error(
        Control::EditText {
            label: "URI".to_owned(),
            name: "uri".to_owned(),
            value: uri,
            required: !submitted,
            caption: None,
        },
        short("uri"),
    ));
    controls.push(with_error(
        select("I/O Type", "io", io, &IO_OPTIONS),
        short("io"),
    ));
    controls.push(with_error(
        select("Display Type", "display", display, &DISPLAY_OPTIONS),
        short("display"),
    ));
    let diffusion = &super::search::DIFFUSION;
    let mut crumbs = vec![Crumb {
        name: diffusion.name.to_owned(),
        href: Some("/diffusion/".to_owned()),
        icon: Some(diffusion.icon.to_owned()),
    }];
    let crumb = |name: String, href: Option<String>| Crumb {
        name,
        href,
        icon: None,
    };
    let (title, submit) = if let Some(id) = id {
        crumbs.push(crumb(format!("URI {id}"), Some(view.clone())));
        crumbs.push(crumb("Edit".to_owned(), None));
        (format!("Edit Repository URI {id}"), "Save Changes")
    } else {
        crumbs.push(crumb("Create Repository URI".to_owned(), None));
        ("Create Repository URI".to_owned(), "Create Repository URI")
    };
    controls.push(Control::SubmitCancel {
        value: submit.to_owned(),
        cancel_uri: view,
    });
    let edit = EditPage {
        title,
        application: diffusion,
        required: &["diffusion-repository-css"],
        crumbs,
        application_menu: Vec::new(),
        configure: None,
        action: post.uri.path().to_owned(),
        hidden: Vec::new(),
        controls,
        errors,
    };
    edit_page::render(state, viewer, &post.headers, edit).await
}
