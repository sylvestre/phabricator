//! The administration dialogs of a user's "Manage" page, made as PHP's
//! controllers make them: disabling and enabling
//! (`/people/disable/<id>/`) and disapproving (`/people/disapprove/<id>/`,
//! `PhabricatorPeopleDisableController`), approving
//! (`/people/approve/<id>/[via/<via>/]`, `PhabricatorPeopleApproveController`),
//! making and removing administrators (`/people/empower/<id>/`,
//! `PhabricatorPeopleEmpowerController`), renaming
//! (`/people/rename/<id>/`, `PhabricatorPeopleRenameController`) and the
//! profile form (`/people/editprofile/<id>/`,
//! `PhabricatorPeopleProfileEditController`).
//!
//! The writes go through the Rust user editor with a web content source
//! ([`phab_app_people::web`]); the forms post PHP's fields, so a post Rust
//! leaves to PHP is PHP's own.
//!
//! Security checks, in PHP's order: the People application; the
//! administrator requirement of `shouldRequireAdmin()` (approving,
//! empowering), which PHP answers with a 403; "Can Disable Users" for
//! disabling, administrators for disapproving and renaming; the refusal to
//! disable oneself (a dialog) and to change one's own administrator status
//! (a validation error); the CSRF token, form and workflow checks of
//! [`web_edit::check_form_post()`]; and the multi-factor requirement of
//! the transactions which try MFA (`shouldTryMFA()`: empowering and
//! renaming), which is left to PHP whenever PHP would prompt or sign the
//! edit.
//!
//! Left to PHP (`421`, before writing): approvals and renames (they send
//! mail), profile edits (custom field transactions, which the editor
//! doesn't port), multi-factor prompts and edits signed with MFA,
//! validation errors PHP raises as exceptions, policy exceptions, hisec
//! and workflow posts, invalid CSRF tokens, read-only installs and every
//! edit the editor leaves to PHP.

use std::sync::Arc;

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::{IntoResponse, Response};
use axum::{Router, routing};
use phab_app_people::web::{self as people, Edit, User};
use phab_policy::application;
use serde_json::Map;

use phab_auth::mail::{SERVER_NAME, Setter};

use crate::diff_html::escape;
use crate::error::PageError;
use crate::login::request::LoginRequest;
use crate::phui::Resources;
use crate::phui::form::{self, Control};
use crate::phui::views::{Crumb, Dialog as PhuiDialog, LazyHtml};
use crate::project_edit::method_error;
use crate::response::Page;
use crate::shell::Shell;
use crate::state::WebState;
use crate::style::Style;
use crate::viewer::{UsersOnly, WebUser};
use crate::{web_edit, workflow};

/// `PhabricatorAuthChangeUsernameMessageType::MESSAGEKEY`.
const CHANGE_USERNAME_MESSAGE: &str = "auth.change-username";

fn current(uri: &Uri) -> &str {
    uri.path_and_query().map_or("/", |path| path.as_str())
}

/// `AphrontDialogView` as these controllers fill it.
#[derive(Template)]
#[template(path = "people_dialog.html")]
pub(crate) struct DialogPage {
    shell: Shell,
    title: String,
    /// The validation errors of a post.
    errors: Vec<String>,
    paragraphs_html: Vec<String>,
    remarkup_html: Option<String>,
    /// The old username and the new one of the rename form.
    rename: Option<(String, String)>,
    action: String,
    submit: Option<&'static str>,
    cancel: String,
    cancel_label: &'static str,
}

/// A dialog posting to the page itself, with a "Cancel" button: the
/// modern page, or PHP's `AphrontDialogView` ([`Dialog::answer()`]).
struct Dialog {
    title: &'static str,
    /// `setShortTitle()`: the crumb of PHP's page.
    short_title: Option<&'static str>,
    errors: Vec<String>,
    paragraphs_html: Vec<String>,
    remarkup_html: Option<String>,
    rename: Option<(String, String)>,
    submit: Option<&'static str>,
    cancel: String,
    cancel_label: &'static str,
    /// PHP's children, in order, as HTML (`appendParagraph()`,
    /// `appendChild()`, `appendCommand()`); the rename form comes after
    /// them.
    php_children: Vec<String>,
}

/// `appendParagraph()` of HTML.
fn paragraph_tag(html: &str) -> String {
    format!("<p class=\"aphront-dialog-view-paragraph\">{html}</p>")
}

impl Dialog {
    fn new(title: &'static str, cancel: String) -> Self {
        Self {
            title,
            short_title: None,
            errors: Vec::new(),
            paragraphs_html: Vec::new(),
            remarkup_html: None,
            rename: None,
            submit: None,
            cancel,
            cancel_label: "Cancel",
            php_children: Vec::new(),
        }
    }

    /// `appendParagraph()` of plain text.
    fn text(self, text: &str) -> Self {
        self.paragraph_html(escape(text))
    }

    /// `appendParagraph()` of HTML.
    fn paragraph_html(mut self, html: String) -> Self {
        self.php_children.push(paragraph_tag(&html));
        self.paragraphs_html.push(html);
        self
    }

    /// `appendChild()` of plain text, without a paragraph in PHP.
    fn child_text(mut self, text: &str) -> Self {
        self.php_children.push(escape(text));
        self.paragraphs_html.push(escape(text));
        self
    }

    /// `appendCommand()`.
    fn command(mut self, command: &str) -> Self {
        let html = format!("<tt>{}</tt>", escape(command));
        self.php_children.push(format!(
            "<p class=\"aphront-dialog-view-paragraph aphront-dialog-view-command\">{html}</p>"
        ));
        self.paragraphs_html.push(html);
        self
    }

    /// Text with the username in bold: `before` `<strong>name</strong>`
    /// `after`.
    fn naming_html(before: &str, user: &User, after: &str) -> String {
        format!(
            "{}<strong>{}</strong>{}",
            escape(before),
            escape(user.user_name()),
            escape(after)
        )
    }

    /// `appendParagraph()` of [`Dialog::naming_html()`].
    fn naming(self, before: &str, user: &User, after: &str) -> Self {
        self.paragraph_html(Self::naming_html(before, user, after))
    }

    /// `appendChild()` of [`Dialog::naming_html()`].
    fn child_naming(mut self, before: &str, user: &User, after: &str) -> Self {
        let html = Self::naming_html(before, user, after);
        self.php_children.push(html.clone());
        self.paragraphs_html.push(html);
        self
    }

    fn short_title(mut self, short_title: &'static str) -> Self {
        self.short_title = Some(short_title);
        self
    }

    fn submit(mut self, submit: &'static str) -> Self {
        self.submit = Some(submit);
        self
    }

    fn cancel_label(mut self, label: &'static str) -> Self {
        self.cancel_label = label;
        self
    }

    fn errors(mut self, errors: Vec<String>) -> Self {
        self.errors = errors;
        self
    }

    /// The answer PHP's controller gives: the dialog to a workflow
    /// request ([`crate::workflow`]), PHP's page of the dialog in the
    /// Phabricator style (`willSendResponse()`, under the People crumb),
    /// the Rust dialog in the modern style. Nothing was written before it.
    async fn answer<S: WebState>(
        self,
        state: &S,
        viewer: &WebUser,
        request: &LoginRequest,
    ) -> Result<Response, PageError> {
        let is_workflow = workflow::is_workflow(request);
        if !is_workflow && Style::from_headers(request.headers()) != Style::Phabricator {
            return Ok(self.render(state, viewer, &request.uri));
        }
        if self.remarkup_html.is_some() {
            return Err(PageError::Fallback("dialogs with remarkup in PHP's markup"));
        }
        let dialog = self.phui(request, viewer);
        answer_php(state, viewer, request, &dialog).await
    }

    /// PHP's `AphrontDialogView` of the dialog (`newDialog()`: posted to
    /// the request's path).
    fn phui(self, request: &LoginRequest, viewer: &WebUser) -> PhuiDialog {
        let html = self.php_children.concat();
        let rename = self.rename;
        let user_name = viewer.user.user_name.clone();
        let children = LazyHtml(Arc::new(move |resources: &mut Resources| {
            let mut html = html.clone();
            if let Some((old, new)) = &rename {
                // `appendForm()`: the form's layout view.
                html.push_str(&form::layout_view(
                    resources,
                    &user_name,
                    &[
                        Control::Static {
                            label: "Old Username".to_owned(),
                            html: escape(old),
                        },
                        Control::Text {
                            label: "New Username".to_owned(),
                            name: "username".to_owned(),
                            value: Some(new.clone()),
                            placeholder: None,
                        },
                    ],
                ));
            }
            html
        }));
        PhuiDialog {
            title: self.title.to_owned(),
            short_title: self.short_title.map(str::to_owned),
            submit_uri: Some(request.uri.path().to_owned()),
            children: Some(children),
            submit: self.submit.map(str::to_owned),
            cancel_uri: self.cancel,
            cancel_text: self.cancel_label.to_owned(),
            errors: self.errors,
            ..PhuiDialog::default()
        }
    }

    /// The dialog as a page; nothing was written before it, so a viewer in
    /// the Phabricator style gets PHP's.
    fn render<S: WebState>(self, state: &S, viewer: &WebUser, uri: &Uri) -> Response {
        crate::style::unwritten(self.render_modern(state, viewer, uri))
    }

    fn render_modern<S: WebState>(self, state: &S, viewer: &WebUser, uri: &Uri) -> Response {
        Page(DialogPage {
            shell: Shell::for_user(state.config(), viewer, self.title, current(uri)),
            title: self.title.to_owned(),
            errors: self.errors,
            paragraphs_html: self.paragraphs_html,
            remarkup_html: self.remarkup_html,
            rename: self.rename,
            action: uri.path().to_owned(),
            submit: self.submit,
            cancel: self.cancel,
            cancel_label: self.cancel_label,
        })
        .into_response()
    }
}

/// PHP's answer with `dialog`: the dialog to a workflow request
/// ([`crate::workflow`]), else PHP's page of the dialog
/// (`willSendResponse()`, under the People crumb).
async fn answer_php<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
    dialog: &PhuiDialog,
) -> Result<Response, PageError> {
    if workflow::is_workflow(request) {
        return workflow::dialog(state, viewer, request, dialog).await;
    }
    crate::revision_edit_page::application_dialog_page_in(
        state,
        viewer,
        request.headers(),
        (Resources::new(0), dialog),
        (
            &crate::people_search::PEOPLE_DIALOG,
            vec![Crumb {
                name: crate::people_search::PEOPLE.name.to_owned(),
                href: Some("/people/".to_owned()),
                icon: Some(crate::people_search::PEOPLE.icon.to_owned()),
            }],
        ),
        None,
    )
    .await
}

/// `PhabricatorPeopleQuery::withIDs(...)->executeOne()`: users are
/// public, a missing one is a 404.
async fn load_user<S: WebState>(state: &S, id: i64) -> Result<User, PageError> {
    people::load(state.database(), id)
        .await
        .map_err(method_error)?
        .ok_or(PageError::NotFound)
}

/// `shouldRequireAdmin()` of `PhabricatorPeopleController`: PHP answers
/// other viewers with a 403.
fn require_admin(viewer: &WebUser) -> Result<(), PageError> {
    if viewer.user.is_admin {
        Ok(())
    } else {
        Err(PageError::Forbidden)
    }
}

fn is_self(viewer: &WebUser, user: &User) -> bool {
    viewer.user.phid.as_str() == user.phid()
}

/// `requireMFA()` of the transactions which try MFA: PHP prompts viewers
/// with factors, and marks the edits of sessions in high security as
/// signed (`core.mfa`); without factors, it issues an unchallenged token
/// and the edit goes on. Call it after validation, as PHP does.
async fn require_no_mfa<S: WebState>(state: &S, viewer: &WebUser) -> Result<(), PageError> {
    // `PhabricatorAuthSession::isHighSecuritySession()`.
    if viewer
        .session
        .high_security_until
        .is_some_and(|until| until >= state.now())
    {
        return Err(PageError::Fallback("edits signed with MFA"));
    }
    if phab_auth::user::is_enrolled_in_multi_factor(state.database(), &viewer.user.phid).await? {
        return Err(PageError::Fallback("a multi-factor prompt"));
    }
    Ok(())
}

/// Plans `edit` as the viewer: the plan, or the validation errors.
async fn plan<S: WebState>(
    state: &S,
    viewer: &WebUser,
    user: User,
    edit: Edit,
) -> Result<Result<people::Plan, Vec<String>>, PageError> {
    let context = web_edit::context(state);
    let request = web_edit::request(state, &context, viewer, Map::new());
    people::plan(&request, user, edit)
        .await
        .map_err(method_error)
}

/// Writes a planned edit as the viewer.
async fn write<S: WebState>(
    state: &S,
    viewer: &WebUser,
    plan: &people::Plan,
) -> Result<(), PageError> {
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    let context = web_edit::context(state);
    let request = web_edit::request(state, &context, viewer, Map::new());
    people::write(&request, plan).await.map_err(method_error)
}

/// "Can Disable Users" (`requireApplicationCapability()`), whose policy
/// exception PHP explains.
async fn require_disable_capability<S: WebState>(
    state: &S,
    viewer: &WebUser,
) -> Result<(), PageError> {
    let context = web_edit::context(state);
    let request = web_edit::request(state, &context, viewer, Map::new());
    if phab_app_people::can_disable_users(&request)
        .await
        .map_err(method_error)?
    {
        Ok(())
    } else {
        Err(crate::error_pages::application_rejection(
            state,
            viewer,
            (application::PEOPLE, "People"),
            ("people.disable.users", phab_policy::POLICY_ADMIN),
            (
                "Can Disable Users",
                "You do not have permission to disable or enable users.",
            ),
            crate::error_pages::Controller::new(&crate::people_search::PEOPLE_DIALOG, "/people/"),
        )
        .await)
    }
}

/// `isFormPost()` (`isFormOrHisecPost()` for the edits which try MFA,
/// whose high security posts go to PHP): whether the request writes. A
/// workflow request writes when it submits the dialog's form, everything
/// its answer needs checked before; other requests when they are form
/// posts, which must have a valid CSRF token. Other posts show the dialog,
/// as gets do.
async fn is_form_post<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
) -> Result<bool, PageError> {
    if request.is_post() && request.exists("__hisec__") {
        return Err(PageError::Fallback("high security posts"));
    }
    if !workflow::is_workflow(request) && !workflow::is_form_post(request) {
        return Ok(false);
    }
    crate::project_edit_page::is_form_post_in(state, viewer, request, || {
        crate::error_pages::Controller::new(&crate::people_search::PEOPLE_DIALOG, "/people/")
    })
    .await
}

/// The redirect after a write: PHP's JSON to a workflow request.
async fn done<S: WebState>(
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

/// `GET|POST /people/disable/{id}/` and `/people/disapprove/{id}/`.
async fn disable<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (id, is_disapprove): (i64, bool),
    request: LoginRequest,
) -> Result<Response, PageError> {
    viewer
        .require_application(state, application::PEOPLE)
        .await?;
    let user = load_user(state, id).await?;
    let (done_uri, edit, should_disable) = if is_disapprove {
        let done_uri = "/people/query/approval/".to_owned();
        if !viewer.user.is_admin {
            return Dialog::new("No Permission", done_uri)
                .text("Only administrators can disapprove users.")
                .answer(state, viewer, &request)
                .await;
        }
        if user.is_approved() {
            return Dialog::new("Already Approved", done_uri)
                .text("This user has already been approved.")
                .answer(state, viewer, &request)
                .await;
        }
        // The omnipotent actor bypasses "Can Disable Users".
        (done_uri, Edit::Disapprove, true)
    } else {
        require_disable_capability(state, viewer).await?;
        let should_disable = !user.is_disabled();
        (
            format!("/people/manage/{id}/"),
            Edit::Disable(should_disable),
            should_disable,
        )
    };
    if is_self(viewer, &user) {
        return Dialog::new("Something Stays Your Hand", done_uri)
            .text("Try as you might, you find you can not disable your own account.")
            .cancel_label("Curses!")
            .answer(state, viewer, &request)
            .await;
    }
    if is_form_post(state, viewer, &request).await? {
        // PHP doesn't catch the editor's validation exceptions here.
        let Ok(plan) = plan(state, viewer, user, edit).await? else {
            return Err(PageError::Fallback("validation errors PHP raises"));
        };
        write(state, viewer, &plan).await?;
        return done(state, viewer, request, &done_uri).await;
    }
    let dialog = if should_disable {
        Dialog::new("Disable User?", done_uri)
            .short_title("Disable User")
            .naming(
                "Disable ",
                &user,
                "? They will no longer be able to access this server or receive email.",
            )
            .submit("Disable User")
    } else {
        Dialog::new("Enable User?", done_uri)
            .short_title("Enable User")
            .naming(
                "Enable ",
                &user,
                "? They will be able to access this server and receive email again.",
            )
            .submit("Enable User")
    };
    dialog.answer(state, viewer, &request).await
}

/// [`disable()`], whose errors PHP answers to workflow requests.
async fn disable_or_disapprove<S: WebState>(
    state: &S,
    viewer: &WebUser,
    target: (i64, bool),
    (method, uri, headers, body): (Method, Uri, HeaderMap, Bytes),
) -> Result<Response, PageError> {
    let request = LoginRequest::new(method, uri, headers, &body);
    let workflow = crate::error_pages::workflow_style(&request);
    workflow_result(workflow, disable(state, viewer, target, request).await)
}

/// [`crate::error_pages::workflow_result()`], the request's style read
/// before the request is consumed.
fn workflow_result(
    workflow: Option<crate::style::Style>,
    result: Result<Response, PageError>,
) -> Result<Response, PageError> {
    crate::error_pages::workflow_result(workflow, result)
}

/// `/people/disable/{id}/`.
pub(crate) async fn disable_user<S: WebState>(
    State(state): State<Arc<S>>,
    UsersOnly(viewer): UsersOnly,
    Path(id): Path<i64>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    disable_or_disapprove(
        state.as_ref(),
        &viewer,
        (id, false),
        (method, uri, headers, body),
    )
    .await
}

/// `/people/disapprove/{id}/`.
pub(crate) async fn disapprove_user<S: WebState>(
    State(state): State<Arc<S>>,
    UsersOnly(viewer): UsersOnly,
    Path(id): Path<i64>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    disable_or_disapprove(
        state.as_ref(),
        &viewer,
        (id, true),
        (method, uri, headers, body),
    )
    .await
}

/// `GET|POST /people/approve/{id}/[via/{via}/]`.
async fn approve<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (id, via): (i64, Option<&str>),
    request: LoginRequest,
) -> Result<Response, PageError> {
    viewer
        .require_application(state, application::PEOPLE)
        .await?;
    require_admin(viewer)?;
    let user = load_user(state, id).await?;
    let done_uri = if via == Some("profile") {
        format!("/people/manage/{id}/")
    } else {
        "/people/query/approval/".to_owned()
    };
    if user.is_approved() {
        return Dialog::new("Already Approved", done_uri)
            .child_text("This user has already been approved.")
            .answer(state, viewer, &request)
            .await;
    }
    if is_form_post(state, viewer, &request).await? {
        // PHP doesn't catch the editor's validation exceptions here.
        let Ok(plan) = plan(state, viewer, user, Edit::Approve).await? else {
            return Err(PageError::Fallback("validation errors PHP raises"));
        };
        write(state, viewer, &plan).await?;
        return done(state, viewer, request, &done_uri).await;
    }
    Dialog::new("Confirm Approval", done_uri)
        .child_naming("Allow ", &user, " to access this server?")
        .submit("Approve Account")
        .answer(state, viewer, &request)
        .await
}

/// [`approve()`], whose errors PHP answers to workflow requests.
async fn approve_via<S: WebState>(
    state: &S,
    viewer: &WebUser,
    target: (i64, Option<&str>),
    (method, uri, headers, body): (Method, Uri, HeaderMap, Bytes),
) -> Result<Response, PageError> {
    let request = LoginRequest::new(method, uri, headers, &body);
    let workflow = crate::error_pages::workflow_style(&request);
    workflow_result(workflow, approve(state, viewer, target, request).await)
}

/// `/people/approve/{id}/`.
pub(crate) async fn approve_user<S: WebState>(
    State(state): State<Arc<S>>,
    UsersOnly(viewer): UsersOnly,
    Path(id): Path<i64>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    approve_via(
        state.as_ref(),
        &viewer,
        (id, None),
        (method, uri, headers, body),
    )
    .await
}

/// `/people/approve/{id}/via/{via}/`.
pub(crate) async fn approve_user_via<S: WebState>(
    State(state): State<Arc<S>>,
    UsersOnly(viewer): UsersOnly,
    Path((id, via)): Path<(i64, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    approve_via(
        state.as_ref(),
        &viewer,
        (id, Some(&via)),
        (method, uri, headers, body),
    )
    .await
}

/// `GET|POST /people/empower/{id}/`.
pub(crate) async fn empower<S: WebState>(
    State(state): State<Arc<S>>,
    UsersOnly(viewer): UsersOnly,
    Path(id): Path<i64>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let request = LoginRequest::new(method, uri, headers, &body);
    let workflow = crate::error_pages::workflow_style(&request);
    workflow_result(
        workflow,
        empower_user(state.as_ref(), &viewer, id, request).await,
    )
}

async fn empower_user<S: WebState>(
    state: &S,
    viewer: &WebUser,
    id: i64,
    request: LoginRequest,
) -> Result<Response, PageError> {
    viewer
        .require_application(state, application::PEOPLE)
        .await?;
    require_admin(viewer)?;
    let user = load_user(state, id).await?;
    let done_uri = format!("/people/manage/{id}/");
    let is_admin = user.is_admin();
    let mut errors = Vec::new();
    if is_form_post(state, viewer, &request).await? {
        match plan(state, viewer, user.clone(), Edit::Empower(!is_admin)).await? {
            Ok(plan) => {
                require_no_mfa(state, viewer).await?;
                write(state, viewer, &plan).await?;
                return done(state, viewer, request, &done_uri).await;
            }
            Err(validation) => errors = validation,
        }
    }
    let dialog = if is_admin {
        Dialog::new("Remove as Administrator?", done_uri)
            .short_title("Remove Administrator")
            .naming(
                "Remove ",
                &user,
                " as an administrator? They will no longer be able to perform administrative \
                 functions on this server.",
            )
            .submit("Remove Administrator")
    } else {
        Dialog::new("Make Administrator?", done_uri)
            .short_title("Make Administrator")
            .naming(
                "Empower ",
                &user,
                " as an administrator? They will be able to create users, approve users, make \
                 and remove administrators, delete accounts, and perform other administrative \
                 functions on this server.",
            )
            .submit("Make Administrator")
    };
    dialog.errors(errors).answer(state, viewer, &request).await
}

/// `GET|POST /people/rename/{id}/`.
pub(crate) async fn rename<S: WebState>(
    State(state): State<Arc<S>>,
    UsersOnly(viewer): UsersOnly,
    Path(id): Path<i64>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let request = LoginRequest::new(method, uri, headers, &body);
    let workflow = crate::error_pages::workflow_style(&request);
    workflow_result(
        workflow,
        rename_user(state.as_ref(), &viewer, id, request).await,
    )
}

async fn rename_user<S: WebState>(
    state: &S,
    viewer: &WebUser,
    id: i64,
    request: LoginRequest,
) -> Result<Response, PageError> {
    viewer
        .require_application(state, application::PEOPLE)
        .await?;
    let user = load_user(state, id).await?;
    let done_uri = format!("/people/manage/{id}/");
    if !viewer.user.is_admin {
        let mut dialog = Dialog::new("Change Username", done_uri)
            .text(
                "You can not change usernames because you are not an administrator. Only \
                 administrators can change usernames.",
            )
            .cancel_label("Okay");
        let message =
            phab_auth::user::load_message_text(state.database(), CHANGE_USERNAME_MESSAGE).await?;
        if let Some(text) = message.filter(|text| !text.is_empty()) {
            let markup = crate::remarkup::render(
                state,
                &viewer.user.viewer(),
                &text,
                phab_remarkup::Mode::Html,
            )
            .await?;
            dialog.remarkup_html = Some(String::from_utf8_lossy(markup.as_bytes()).into_owned());
        }
        return dialog.answer(state, viewer, &request).await;
    }
    let mut username = user.user_name().to_owned();
    let mut errors = Vec::new();
    if is_form_post(state, viewer, &request).await? {
        let new = request.str("username").unwrap_or_default().to_owned();
        if new == user.user_name() {
            // No effect, which passes the validation: the editor's
            // exception, which PHP doesn't handle.
            return Err(PageError::Unhandled(Box::new(
                crate::error_pages::Unhandled {
                    class: "PhabricatorApplicationTransactionNoEffectException",
                    message:
                        "Transactions have no effect:\n  - Transaction (of type \"user.rename\") \
                          has no effect."
                            .to_owned(),
                    controller: crate::error_pages::Controller::new(
                        &crate::people_search::PEOPLE_DIALOG,
                        "/people/",
                    ),
                    node_ids: 0,
                    metadata: Vec::new(),
                },
            )));
        }
        match plan(state, viewer, user.clone(), Edit::Rename(new.clone())).await? {
            Ok(plan) => {
                require_no_mfa(state, viewer).await?;
                write(state, viewer, &plan).await?;
                return done(state, viewer, request, &done_uri).await;
            }
            Err(validation) => errors = validation,
        }
        username = new;
    }
    let mut dialog = Dialog::new("Change Username", done_uri)
        .text(
            "If you rename this user, the old username will no longer be tied to the user \
             account. Anything which uses the old username in raw text (like old commit \
             messages) may no longer associate correctly.",
        )
        .text(
            "It is generally safe to rename users, but changing usernames may create \
             occasional minor complications or confusion with text that contains the old \
             username.",
        )
        .text("The user will receive an email notifying them that you changed their username.")
        .submit("Rename User");
    // The `null` instruction: an empty paragraph.
    dialog.php_children.push(paragraph_tag(""));
    dialog.errors = errors;
    dialog.rename = Some((user.user_name().to_owned(), username));
    dialog.answer(state, viewer, &request).await
}

/// `GET|POST /people/delete/{id}/`: PHP's dialog, which only says how to
/// destroy the user from the command line; nothing is written.
pub(crate) async fn delete<S: WebState>(
    State(state): State<Arc<S>>,
    UsersOnly(viewer): UsersOnly,
    Path(id): Path<i64>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let request = LoginRequest::new(method, uri, headers, &body);
    let workflow = crate::error_pages::workflow_style(&request);
    workflow_result(
        workflow,
        delete_user(state.as_ref(), &viewer, id, request).await,
    )
}

async fn delete_user<S: WebState>(
    state: &S,
    viewer: &WebUser,
    id: i64,
    request: LoginRequest,
) -> Result<Response, PageError> {
    viewer
        .require_application(state, application::PEOPLE)
        .await?;
    require_admin(viewer)?;
    let user = load_user(state, id).await?;
    let command = format!(
        "phabricator/ $ ./bin/remove destroy {}",
        crate::diffusion::uris::readable_argument(&format!("@{}", user.user_name()))
    );
    let doc_uri = "https://secure.phabricator.com/diviner/find/?name=Permanently%20Destroying%20Data&type=article&jump=1";
    Dialog::new("Delete User", format!("/people/manage/{id}/"))
        .text("To permanently destroy this user, run this command from the command line:")
        .command(&command)
        .text(
            "Unless you have a very good reason to delete this user, consider disabling them \
             instead.",
        )
        .paragraph_html(format!(
            "Users can not be permanently destroyed from the web interface. See <a href=\"{}\" \
             target=\"_blank\">Permanently Destroying Data</a> in the documentation for more \
             information.",
            escape(doc_uri)
        ))
        .cancel_label("Close")
        .answer(state, viewer, &request)
        .await
}

/// `PhabricatorAuthWelcomeMailMessageType::MESSAGEKEY`.
const WELCOME_MAIL_MESSAGE: &str = "mail.welcome";

/// The recipient of a welcome mail, as `PhabricatorPeopleWelcomeMailEngine`
/// reads it.
struct WelcomeRecipient {
    phid: String,
    user_name: String,
    is_disabled: bool,
    /// `canEstablishWebSessions()`: neither a bot nor a mailing list.
    is_normal: bool,
    account_secret: String,
}

async fn welcome_recipient<S: WebState>(
    state: &S,
    id: i64,
) -> Result<Option<WelcomeRecipient>, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT phid, userName, isDisabled, isSystemAgent, isMailingList, accountSecret \
         FROM {} WHERE id = ?",
        database.table("user", "user")
    );
    let Some(row) = phab_db::sqlx::query(&sql)
        .bind(id)
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?
    else {
        return Ok(None);
    };
    Ok(Some(WelcomeRecipient {
        phid: phab_db::rows::text(&row, "phid")?,
        user_name: phab_db::rows::text(&row, "userName")?,
        is_disabled: phab_db::rows::flag(&row, "isDisabled")?,
        is_normal: !phab_db::rows::flag(&row, "isSystemAgent")?
            && !phab_db::rows::flag(&row, "isMailingList")?,
        account_secret: phab_db::rows::text(&row, "accountSecret")?,
    }))
}

/// `loadPrimaryEmail()`: the ID and verification code of the user's
/// primary address, if any.
async fn primary_email<S: WebState>(
    state: &S,
    phid: &str,
) -> Result<Option<(i64, String)>, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT id, verificationCode FROM {} WHERE userPHID = ? AND isPrimary = 1",
        database.table("user", "user_email")
    );
    let found = phab_db::sqlx::query(&sql)
        .bind(phid)
        .fetch_all(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    match found.as_slice() {
        [] => Ok(None),
        [row] => Ok(Some((
            phab_db::rows::int(row, "id")?,
            phab_db::rows::opt_text(row, "verificationCode")?.unwrap_or_default(),
        ))),
        _ => Err(PageError::Fallback("users with several primary addresses")),
    }
}

/// `validateMail()`: the dialog which refuses the mail, if any.
fn welcome_refusal(
    viewer: &WebUser,
    recipient: &WelcomeRecipient,
) -> Option<(&'static str, &'static str)> {
    if !viewer.user.is_admin {
        Some((
            "Not an Administrator",
            "You can not send welcome mail because you are not an administrator. Only \
         administrators may send welcome mail.",
        ))
    } else if recipient.is_disabled {
        Some((
            "User is Disabled",
            "You can not send welcome mail to this user because their account is disabled.",
        ))
    } else if !recipient.is_normal {
        Some((
            "Not a Normal User",
            "You can not send this user welcome mail because they are not a normal user and \
         can not log in to the web interface. Special users (like bots and mailing lists) \
         are unable to establish web sessions.",
        ))
    } else {
        None
    }
}

/// The welcome mail's body (`newMail()`, without a custom message).
fn welcome_body(
    viewer: &WebUser,
    user_name: &str,
    use_passwords: bool,
    (login_uri, base_uri): (&str, &str),
    ending: Option<String>,
) -> String {
    let mut message = vec![
        format!("Welcome to {SERVER_NAME}!"),
        format!(
            "{} ({}) has created an account for you.",
            viewer.user.user_name, viewer.user.real_name
        ),
        format!("    Username: {}", user_name),
    ];
    if use_passwords {
        message.push("To log in, follow this link and set a password:".to_owned());
        message.push(format!("  {login_uri}"));
        message.push(
            "After you have set a password, you can log in again in the future by going here:"
                .to_owned(),
        );
    } else {
        message.push("To log in to your account for the first time, follow this link:".to_owned());
        message.push(format!("  {login_uri}"));
        message.push(
            "After you set up your account, you can log in again in the future by going here:"
                .to_owned(),
        );
    }
    message.push(format!("  {base_uri}"));
    message.extend(ending);
    message.join("\n\n")
}

/// `newRemarkupText()`: a welcome message rendered as text for mail, for
/// the recipient, without its final newlines. Messages which mention or
/// reference objects (which depend on what the recipient may see) are
/// left to PHP.
fn welcome_text(
    config: &phab_core::Config,
    base_uri: &str,
    text: &str,
) -> Result<String, PageError> {
    let engine = phab_remarkup::phabricator::engine(phab_remarkup::Config {
        uri_base: Some(base_uri.to_owned()),
        ..phab_app_differential::markup::engine_config(config)
    });
    let prepared = engine.prepare(text.as_bytes(), phab_remarkup::Mode::Text);
    if !prepared.object_references().is_empty()
        || !prepared.mentioned_usernames().is_empty()
        || !prepared.handle_phids().is_empty()
        || !prepared.repository_identifiers().is_empty()
    {
        return Err(PageError::Fallback(
            "welcome messages which mention or reference objects",
        ));
    }
    let output = engine
        .finish(prepared, phab_remarkup::Resolved::default())
        .output;
    let rendered = String::from_utf8(output.into_bytes())
        .map_err(|_| PageError::Fallback("welcome messages rendering to invalid UTF-8"))?;
    Ok(rendered.trim_end_matches('\n').to_owned())
}

/// `getOneTimeLoginURI()` for a welcome: a fresh key's hash, the token's
/// code, and the login link.
fn one_time_login(
    config: &phab_core::Config,
    id: i64,
    account_secret: &str,
    email: Option<&(i64, String)>,
    hmac_key: &str,
) -> Result<(String, String), PageError> {
    let key = phab_core::random::random_characters(32);
    let mut parts = vec![key.clone(), account_secret.to_owned()];
    if let Some((_, code)) = email {
        parts.push(code.clone());
    }
    let code = phab_core::hash::weak_digest(parts.join(":").as_bytes(), hmac_key.as_bytes())
        .map_err(internal)?;
    let mut path = format!("/login/once/welcome/{id}/{key}/");
    if let Some((email_id, _)) = email {
        path = format!("{path}{email_id}/");
    }
    let login_uri = phab_auth::register::production_uri(config, &path).unwrap_or(path);
    Ok((code, login_uri))
}

/// The ID and text of the configured default welcome message, if it has
/// text (`PhabricatorAuthMessage::loadMessage()`).
async fn default_welcome_message<S: WebState>(
    state: &S,
) -> Result<Option<(i64, String)>, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT id, messageText FROM {} WHERE messageKey = ?",
        database.table("auth", "auth_message")
    );
    let row = phab_db::sqlx::query(&sql)
        .bind(WELCOME_MAIL_MESSAGE)
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    let Some(row) = row else {
        return Ok(None);
    };
    let text = phab_db::rows::text(&row, "messageText")?;
    if text.is_empty() {
        return Ok(None);
    }
    Ok(Some((phab_db::rows::int(&row, "id")?, text)))
}

/// The welcome mail's form, in PHP's markup: the instructions, the
/// custom message's remarkup control; in the modern style, a
/// [`crate::modern_dialog::ModernDialog`] with the same texts and field.
/// A configured default message changes the last instruction, which links
/// to it.
async fn welcome_form<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
    recipient: &WelcomeRecipient,
    profile_uri: String,
) -> Result<Response, PageError> {
    // A configured default message: the last instruction links to it.
    let default_message = default_welcome_message(state).await?;
    let message_instructions = match &default_message {
        Some((id, _)) => format!(
            "The email will identify you as the sender. You may optionally replace the [[ \
             /auth/message/{id}/ | default custom mail body ]] with different text by providing \
             a message below."
        ),
        None => "The email will identify you as the sender. You may optionally include \
                 additional text in the mail body by specifying it below."
            .to_owned(),
    };
    if !workflow::is_workflow(request)
        && Style::from_headers(request.headers()) != Style::Phabricator
    {
        let message = request.str("message").unwrap_or_default().to_owned();
        let dialog = crate::modern_dialog::ModernDialog::new(
            state,
            viewer,
            &request.uri,
            "Send Welcome Email".to_owned(),
            profile_uri,
        )
        .action(request.uri.path())
        .paragraph(format!(
            "This workflow will send this user (\"{}\") a copy of the \"Welcome to \
             {SERVER_NAME}\" email that users normally receive when their accounts are created \
             by an administrator.",
            recipient.user_name
        ))
        .paragraph(
            "The email will contain a link that the user may use to log in to their account. \
             This link bypasses authentication requirements and allows them to log in without \
             credentials. Sending a copy of this email can be useful if the original was lost \
             or never sent.",
        )
        .paragraph(if default_message.is_some() {
            "The email will identify you as the sender. You may optionally replace the default \
             custom mail body with different text by providing a message below."
        } else {
            "The email will identify you as the sender. You may optionally include additional \
             text in the mail body by specifying it below."
        })
        .field(crate::modern_dialog::DialogField::textarea(
            "Custom Message",
            "message",
            message,
        ))
        .submit("Send Email");
        return Ok(dialog.response());
    }
    let chunk_threshold = phab_app_files::storage::Engines::from_config(state.config())
        .map_err(|_| PageError::Fallback("file storage Rust can't describe"))?
        .chunk_threshold();
    let instructions = crate::remarkup::render_instructions(
        state,
        &viewer.user.viewer(),
        &[
            &format!(
                "This workflow will send this user (\"{}\") a copy of the \"Welcome to \
                 {SERVER_NAME}\" email that users normally receive when their accounts are \
                 created by an administrator.",
                recipient.user_name
            ),
            "The email will contain a link that the user may use to log in to their account. \
             This link bypasses authentication requirements and allows them to log in without \
             credentials. Sending a copy of this email can be useful if the original was lost \
             or never sent.",
            &message_instructions,
        ],
    )
    .await?;
    let mut controls: Vec<Control> = instructions
        .iter()
        .map(|html| Control::Instructions(String::from_utf8_lossy(html.as_bytes()).into_owned()))
        .collect();
    controls.push(Control::Remarkup {
        label: "Custom Message".to_owned(),
        name: "message".to_owned(),
        value: request.str("message").unwrap_or_default().to_owned(),
        required: false,
        chunk_threshold,
    });
    let user_name = viewer.user.user_name.clone();
    let dialog = PhuiDialog {
        title: "Send Welcome Email".to_owned(),
        submit_uri: Some(request.uri.path().to_owned()),
        width_form: true,
        children: Some(LazyHtml(Arc::new(move |resources| {
            form::layout_view(resources, &user_name, &controls)
        }))),
        submit: Some("Send Email".to_owned()),
        cancel_uri: profile_uri,
        cancel_text: "Cancel".to_owned(),
        ..PhuiDialog::default()
    };
    answer_php(state, viewer, request, &dialog).await
}

/// `GET|POST /people/welcome/{id}/`: `PhabricatorPeopleWelcomeController`.
/// The post saves a one-time login link
/// (`PhabricatorAuthSessionEngine::getOneTimeLoginURI()`, type `welcome`)
/// and mails it to the user (`PhabricatorPeopleWelcomeMailEngine`); custom
/// messages and a configured default message (remarkup rendered as text)
/// are left to PHP, before anything is written.
pub(crate) async fn welcome<S: WebState>(
    State(state): State<Arc<S>>,
    UsersOnly(viewer): UsersOnly,
    Path(id): Path<i64>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let request = LoginRequest::new(method, uri, headers, &body);
    let workflow = crate::error_pages::workflow_style(&request);
    workflow_result(
        workflow,
        welcome_user(state.as_ref(), &viewer, id, request).await,
    )
}

async fn welcome_user<S: WebState>(
    state: &S,
    viewer: &WebUser,
    id: i64,
    request: LoginRequest,
) -> Result<Response, PageError> {
    viewer
        .require_application(state, application::PEOPLE)
        .await?;
    let Some(recipient) = welcome_recipient(state, id).await? else {
        return Err(PageError::NotFound);
    };
    let profile_uri = format!("/people/manage/{id}/");
    let refusal = welcome_refusal(viewer, &recipient);
    if let Some((title, text)) = refusal {
        return Dialog::new(title, profile_uri)
            .text(text)
            .cancel_label("Done")
            .answer(state, viewer, &request)
            .await;
    }
    if !is_form_post(state, viewer, &request).await? {
        return welcome_form(state, viewer, &request, &recipient, profile_uri).await;
    }
    let database = state.database();
    // `newBody()`: the custom message, else the default one.
    let message = match request.str("message").filter(|message| !message.is_empty()) {
        Some(message) => Some(message.to_owned()),
        None => phab_auth::user::load_message_text(database, WELCOME_MAIL_MESSAGE)
            .await?
            .filter(|text| !text.is_empty()),
    };
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    let config = state.config();
    let base_uri = phab_auth::register::production_uri(config, "/").ok_or(PageError::Fallback(
        "mail with a phabricator.production-uri",
    ))?;
    let message = message
        .map(|text| welcome_text(config, &base_uri, &text))
        .transpose()?;
    let use_passwords = match phab_auth::provider::load_providers(database).await? {
        phab_auth::Outcome::Done(providers) => providers.iter().any(|provider| {
            provider.is_enabled && provider.kind == phab_auth::provider::ProviderKind::Password
        }),
        phab_auth::Outcome::Unsupported(reason) => return Err(PageError::Fallback(reason)),
    };
    let email = primary_email(state, &recipient.phid).await?;
    let hmac_key = config
        .hmac_key()
        .map_err(|_| PageError::Fallback("installs without security.hmac-key"))?
        .to_owned();

    let (code, login_uri) = one_time_login(
        config,
        id,
        &recipient.account_secret,
        email.as_ref(),
        &hmac_key,
    )?;

    let body = welcome_body(
        viewer,
        &recipient.user_name,
        use_passwords,
        (&login_uri, &base_uri),
        message.or_else(|| {
            (!config.truthy("phabricator.serious-business"))
                .then(|| format!("Love,\n{SERVER_NAME}"))
        }),
    );

    let now = state.now();
    let mut transaction = database
        .pool()
        .begin()
        .await
        .map_err(phab_db::DbError::from)?;
    // The token, saved with unguarded writes.
    let sql = format!(
        "INSERT INTO {} (tokenResource, tokenType, tokenExpires, tokenCode, userPHID, \
           properties) VALUES (?, ?, ?, ?, NULL, ?)",
        database.table("auth", "auth_temporarytoken")
    );
    phab_db::sqlx::query(&sql)
        .bind(&recipient.phid)
        .bind("login:onetime")
        .bind(now + 86_400)
        .bind(&code)
        .bind(r#"{"force-full-session":false}"#)
        .execute(&mut *transaction)
        .await
        .map_err(phab_db::DbError::from)?;
    // newMail(), then sendMail(): the recipient and forced delivery.
    let setters = [
        Setter::Subject(format!("[{SERVER_NAME}] Welcome to {SERVER_NAME}")),
        Setter::Body(body),
        Setter::To(vec![phab_core::Phid::new(recipient.phid.as_str())]),
        Setter::Force(true),
    ];
    phab_auth::mail::queue(&mut transaction, database, &setters, now)
        .await
        .map_err(internal)?;
    transaction.commit().await.map_err(phab_db::DbError::from)?;
    done(state, viewer, request, &profile_uri).await
}

fn internal(error: impl std::error::Error + Send + Sync + 'static) -> PageError {
    PageError::Internal(Box::new(error))
}

#[derive(Template)]
#[template(path = "people_edit_profile.html")]
pub(crate) struct EditProfilePage {
    shell: Shell,
    full_name: String,
    allow_public: bool,
    action: String,
    cancel: String,
    real_name: String,
    real_name_editable: bool,
    title: String,
    icon: String,
    icons: Vec<(&'static str, &'static str)>,
    blurb: String,
}

/// `GET|POST /people/editprofile/{id}/`: the form of the user's custom
/// fields (Real Name, Title, Icon and Blurb), for the users who may edit
/// them; its post goes to PHP.
pub(crate) async fn edit_profile<S: WebState>(
    State(state): State<Arc<S>>,
    UsersOnly(viewer): UsersOnly,
    Path(id): Path<i64>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    viewer
        .require_application(state, application::PEOPLE)
        .await?;
    let config = state.config();
    let user = phab_auth::user::load_user_by_id(state.database(), id)
        .await?
        .ok_or(PageError::NotFound)?;
    // `requireCapabilities(CAN_EDIT)`: the user themself, or
    // administrators for bots and mailing lists; `executeOne()` raises a
    // policy exception for the others.
    let can_edit = viewer.user.phid == user.phid
        || (viewer.user.is_admin && (user.is_system_agent || user.is_mailing_list));
    if !can_edit {
        // `PhabricatorUser::getPolicy()`.
        let policy = if user.is_system_agent || user.is_mailing_list {
            phab_policy::POLICY_ADMIN
        } else {
            phab_policy::POLICY_NOONE
        };
        return Err(crate::error_pages::edit_rejection(
            state,
            &viewer,
            (&user.user_name, policy),
            &["Only you can edit your information."],
            crate::error_pages::Controller::new(&crate::people_search::PEOPLE_DIALOG, "/people/"),
        )
        .await);
    }
    if config.value("user.fields").is_some()
        || config
            .value("user.custom-field-definitions")
            .is_some_and(phab_core::php::is_truthy)
    {
        return Err(PageError::Fallback("configured user fields"));
    }
    let real_name_editable = config
        .value("account.editable")
        .is_none_or(phab_core::php::is_truthy);
    if method != Method::POST && Style::from_headers(&headers) == Style::Phabricator {
        if !real_name_editable {
            // PHP disables the Real Name's control.
            return Err(PageError::Fallback("a real name the user can't edit"));
        }
        // The controller reads no parameter.
        crate::phui::page::ignored_parameters(uri.query(), "a query string")?;
        return crate::people_profile::edit_profile_form(state, &viewer, &headers, user).await;
    }
    if method == Method::POST {
        let request = LoginRequest::new(method, uri.clone(), headers, &body);
        // `isFormPost()`: PHP shows the form after other posts.
        if !request.exists("__form__") {
            return Err(PageError::Fallback("posts which aren't forms"));
        }
        {
            web_edit::check_form_post(state, &viewer, &request)?;
            // `buildFieldTransactionsFromRequest()`, in the fields' order.
            let mut keys = vec!["user:title", "user:icon", "user:blurb"];
            if real_name_editable {
                keys.insert(0, "user:realname");
            }
            let mut fields = Vec::new();
            for key in keys {
                // A missing field is a null value, which PHP fails to save:
                // the blurb, the last column the profile saves, is the
                // only one whose failure Rust draws.
                let Some(value) = request.str(key) else {
                    if key == "user:blurb" {
                        return Err(crate::error_pages::Unhandled::null_column(
                            "blurb",
                            profile_controller(&user.user_name),
                        ));
                    }
                    return Err(PageError::Fallback("profile posts without every field"));
                };
                // `getStr()` normalizes a browser's line breaks.
                fields.push((key, value.replace("\r\n", "\n").replace('\r', "\n")));
            }
            let edited = load_user(state, id).await?;
            // The custom fields raise no validation error.
            let Ok(plan) = plan(state, &viewer, edited, Edit::Profile(fields)).await? else {
                return Err(PageError::Fallback("validation errors PHP raises"));
            };
            write(state, &viewer, &plan).await?;
            return Ok(request.redirect(config, &format!("/people/manage/{id}/")));
        }
    }
    let profile = phab_app_people::profile::load_profile(state.database(), &user.phid).await?;
    let full_name = if user.real_name.is_empty() {
        user.user_name.clone()
    } else {
        format!("{} ({})", user.user_name, user.real_name)
    };
    Ok(Page(EditProfilePage {
        shell: Shell::for_user(config, &viewer, "Edit Profile", current(&uri)),
        full_name,
        allow_public: config.allow_public(),
        action: uri.path().to_owned(),
        cancel: format!("/people/manage/{id}/"),
        real_name: user.real_name,
        real_name_editable,
        title: profile.title,
        icon: profile.icon,
        icons: phab_app_people::profile::icons().collect(),
        blurb: profile.blurb,
    })
    .into_response())
}

/// `PhabricatorPHIDConstants::PHID_VOID`: the picture form's choice of
/// the default picture.
const PHID_VOID: &str = "PHID-VOID-00000000000000000000";

/// `GET|POST /people/picture/{id}/`: `PhabricatorPeopleProfilePictureController`.
/// The form is [`crate::people_picture::form()`]'s. Of the posts, only the
/// choice of the default picture is Rust's: it saves the user without a
/// picture (`PhabricatorUser::save()`, no transaction). Every other choice
/// makes a thumbnail with PHP's image library
/// (`PhabricatorFileThumbnailTransform`).
pub(crate) async fn picture<S: WebState>(
    State(state): State<Arc<S>>,
    UsersOnly(viewer): UsersOnly,
    Path(id): Path<i64>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    let style = Style::from_headers(&headers);
    let request = LoginRequest::new(method, uri, headers, &body);
    // `isFormPost()`: PHP shows the form after other requests; Rust draws
    // it for `GET` requests in the Phabricator style.
    let is_form_post = request.is_post() && request.exists("__form__");
    if !is_form_post && (request.is_post() || style != Style::Phabricator) {
        return Err(PageError::Fallback("the profile picture form"));
    }
    viewer
        .require_application(state, application::PEOPLE)
        .await?;
    let database = state.database();
    let user = picture_user(state, &viewer, id).await?;
    if !is_form_post {
        // The controller reads no parameter.
        crate::phui::page::ignored_parameters(request.uri.query(), "the profile picture form")?;
        return crate::people_picture::form(state, &viewer, request.headers(), user).await;
    }
    web_edit::check_form_post(state, &viewer, &request)?;
    match request.str("phid") {
        Some(PHID_VOID) => {}
        // A file which doesn't exist: PHP calls `isTransformableImage()`
        // on the null its query gives.
        Some(phid) if !phid.is_empty() && !file_exists(state, phid).await? => {
            return Err(crate::error_pages::Unhandled::raised(
                "Error",
                "Call to a member function isTransformableImage() on null",
                profile_controller(&user.user_name),
            ));
        }
        _ => return Err(PageError::Fallback("profile pictures (image transforms)")),
    }
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    // `save()` fills a missing certificate or secret first.
    let sql = format!(
        "SELECT conduitCertificate, accountSecret FROM {} WHERE id = ?",
        database.table("user", "user")
    );
    let row = phab_db::sqlx::query(&sql)
        .bind(id)
        .fetch_one(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    let has = |column: &str| -> Result<bool, PageError> {
        Ok(phab_db::rows::opt_text(&row, column)?.is_some_and(|value| !value.is_empty()))
    };
    if !has("conduitCertificate")? || !has("accountSecret")? {
        return Err(PageError::Fallback(
            "users without a conduit certificate or account secret",
        ));
    }
    if !phab_auth::user::is_plain(&user.user_name)
        || !phab_auth::user::is_tokenizable(&user.real_name)
    {
        return Err(PageError::Fallback(
            "users whose names Rust doesn't tokenize as PHP",
        ));
    }
    let now = state.now();
    let mut transaction = database
        .pool()
        .begin()
        .await
        .map_err(phab_db::DbError::from)?;
    let sql = format!(
        "UPDATE {} SET profileImagePHID = NULL, dateModified = ? WHERE id = ?",
        database.table("user", "user")
    );
    phab_db::sqlx::query(&sql)
        .bind(now)
        .bind(id)
        .execute(&mut *transaction)
        .await
        .map_err(phab_db::DbError::from)?;
    let names = (user.user_name.as_str(), user.real_name.as_str());
    phab_auth::register::index_user(
        &mut transaction,
        database,
        (id, user.phid.as_str()),
        names,
        now,
    )
    .await?;
    transaction.commit().await.map_err(phab_db::DbError::from)?;
    Ok(request.redirect(state.config(), &format!("/p/{}/", user.user_name)))
}

/// The user of a picture form, whom the viewer must be able to edit
/// (`requireCapabilities(CAN_EDIT)`): the user themself, or administrators
/// for bots and mailing lists; PHP's policy exception for the others.
async fn picture_user<S: WebState>(
    state: &S,
    viewer: &WebUser,
    id: i64,
) -> Result<phab_auth::User, PageError> {
    let user = phab_auth::user::load_user_by_id(state.database(), id)
        .await?
        .ok_or(PageError::NotFound)?;
    let can_edit = viewer.user.phid == user.phid
        || (viewer.user.is_admin && (user.is_system_agent || user.is_mailing_list));
    if can_edit {
        return Ok(user);
    }
    // `PhabricatorUser::getPolicy()`, as the profile form's.
    let policy = if user.is_system_agent || user.is_mailing_list {
        phab_policy::POLICY_ADMIN
    } else {
        phab_policy::POLICY_NOONE
    };
    Err(crate::error_pages::edit_rejection(
        state,
        viewer,
        (&user.user_name, policy),
        &["Only you can edit your information."],
        crate::error_pages::Controller::new(&crate::people_search::PEOPLE_DIALOG, "/people/"),
    )
    .await)
}

/// The controller of the profile pages once `setUser()` gave it the user:
/// the People crumb, then the user's.
fn profile_controller(user_name: &str) -> crate::error_pages::Controller {
    crate::error_pages::Controller::new(&crate::people_search::PEOPLE_DIALOG, "/people/")
        .with_crumb(user_name, Some(&format!("/p/{user_name}/")))
}

/// Whether a file row has this PHID, whoever may see it.
async fn file_exists<S: WebState>(state: &S, phid: &str) -> Result<bool, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT 1 FROM {} WHERE phid = ?",
        database.table("file", "file")
    );
    Ok(phab_db::sqlx::query(&sql)
        .bind(phid)
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?
        .is_some())
}

/// PHP's routes of the dialogs.
pub(crate) fn routes<S: WebState>() -> Router<Arc<S>> {
    Router::new()
        .route(
            "/people/disable/{id}/",
            routing::get(disable_user::<S>).post(disable_user::<S>),
        )
        .route(
            "/people/disapprove/{id}/",
            routing::get(disapprove_user::<S>).post(disapprove_user::<S>),
        )
        .route(
            "/people/approve/{id}/",
            routing::get(approve_user::<S>).post(approve_user::<S>),
        )
        .route(
            "/people/approve/{id}/via/{via}/",
            routing::get(approve_user_via::<S>).post(approve_user_via::<S>),
        )
        .route(
            "/people/empower/{id}/",
            routing::get(empower::<S>).post(empower::<S>),
        )
        .route(
            "/people/welcome/{id}/",
            routing::get(welcome::<S>).post(welcome::<S>),
        )
        .route(
            "/people/delete/{id}/",
            routing::get(delete::<S>).post(delete::<S>),
        )
        .route(
            "/people/rename/{id}/",
            routing::get(rename::<S>).post(rename::<S>),
        )
        .route(
            "/people/picture/{id}/",
            routing::get(picture::<S>).post(picture::<S>),
        )
        .route(
            "/people/editprofile/{id}/",
            routing::get(edit_profile::<S>).post(edit_profile::<S>),
        )
}
