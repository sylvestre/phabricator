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

use crate::diff_html::escape;
use crate::error::PageError;
use crate::login::request::LoginRequest;
use crate::project_edit::method_error;
use crate::response::Page;
use crate::shell::Shell;
use crate::state::WebState;
use crate::viewer::WebUser;
use crate::web_edit;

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

/// A dialog posting to the page itself, with a "Cancel" button.
struct Dialog {
    title: &'static str,
    errors: Vec<String>,
    paragraphs_html: Vec<String>,
    remarkup_html: Option<String>,
    rename: Option<(String, String)>,
    submit: Option<&'static str>,
    cancel: String,
    cancel_label: &'static str,
}

impl Dialog {
    fn new(title: &'static str, cancel: String) -> Self {
        Self {
            title,
            errors: Vec::new(),
            paragraphs_html: Vec::new(),
            remarkup_html: None,
            rename: None,
            submit: None,
            cancel,
            cancel_label: "Cancel",
        }
    }

    /// `appendParagraph()` of plain text.
    fn text(mut self, text: &str) -> Self {
        self.paragraphs_html.push(escape(text));
        self
    }

    /// `appendParagraph()` of text with the username in bold: `before`
    /// `<strong>name</strong>` `after`.
    fn naming(mut self, before: &str, user: &User, after: &str) -> Self {
        self.paragraphs_html.push(format!(
            "{}<strong>{}</strong>{}",
            escape(before),
            escape(user.user_name()),
            escape(after)
        ));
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

    fn errors(mut self, errors: Vec<&'static str>) -> Self {
        self.errors = errors.into_iter().map(str::to_owned).collect();
        self
    }

    fn render<S: WebState>(self, state: &S, viewer: &WebUser, uri: &Uri) -> Response {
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
) -> Result<Result<people::Plan, Vec<&'static str>>, PageError> {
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

/// `GET|POST /people/disable/{id}/` and `/people/disapprove/{id}/`.
async fn disable<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (id, is_disapprove): (i64, bool),
    method: Method,
    (uri, headers, body): (Uri, HeaderMap, Bytes),
) -> Result<Response, PageError> {
    viewer
        .require_application(state, application::PEOPLE)
        .await?;
    let user = load_user(state, id).await?;
    let (done, edit, should_disable) = if is_disapprove {
        let done = "/people/query/approval/".to_owned();
        if !viewer.user.is_admin {
            return Ok(Dialog::new("No Permission", done)
                .text("Only administrators can disapprove users.")
                .render(state, viewer, &uri));
        }
        if user.is_approved() {
            return Ok(Dialog::new("Already Approved", done)
                .text("This user has already been approved.")
                .render(state, viewer, &uri));
        }
        // The omnipotent actor bypasses "Can Disable Users".
        (done, Edit::Disapprove, true)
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
        return Ok(Dialog::new("Something Stays Your Hand", done)
            .text("Try as you might, you find you can not disable your own account.")
            .cancel_label("Curses!")
            .render(state, viewer, &uri));
    }
    let request = LoginRequest::new(method, uri.clone(), headers, &body);
    if request.is_post() {
        web_edit::check_form_post(state, viewer, &request)?;
        // PHP doesn't catch the editor's validation exceptions here.
        let Ok(plan) = plan(state, viewer, user, edit).await? else {
            return Err(PageError::Fallback("validation errors PHP raises"));
        };
        write(state, viewer, &plan).await?;
        return Ok(request.redirect(state.config(), &done));
    }
    let dialog = if should_disable {
        Dialog::new("Disable User?", done)
            .naming(
                "Disable ",
                &user,
                "? They will no longer be able to access this server or receive email.",
            )
            .submit("Disable User")
    } else {
        Dialog::new("Enable User?", done)
            .naming(
                "Enable ",
                &user,
                "? They will be able to access this server and receive email again.",
            )
            .submit("Enable User")
    };
    Ok(dialog.render(state, viewer, &uri))
}

/// `/people/disable/{id}/`.
pub(crate) async fn disable_user<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path(id): Path<i64>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    disable(
        state.as_ref(),
        &viewer,
        (id, false),
        method,
        (uri, headers, body),
    )
    .await
}

/// `/people/disapprove/{id}/`.
pub(crate) async fn disapprove_user<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path(id): Path<i64>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    disable(
        state.as_ref(),
        &viewer,
        (id, true),
        method,
        (uri, headers, body),
    )
    .await
}

/// `GET|POST /people/approve/{id}/[via/{via}/]`.
async fn approve<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (id, via): (i64, Option<&str>),
    method: Method,
    (uri, headers, body): (Uri, HeaderMap, Bytes),
) -> Result<Response, PageError> {
    viewer
        .require_application(state, application::PEOPLE)
        .await?;
    require_admin(viewer)?;
    let user = load_user(state, id).await?;
    let done = if via == Some("profile") {
        format!("/people/manage/{id}/")
    } else {
        "/people/query/approval/".to_owned()
    };
    if user.is_approved() {
        return Ok(Dialog::new("Already Approved", done)
            .text("This user has already been approved.")
            .render(state, viewer, &uri));
    }
    let request = LoginRequest::new(method, uri.clone(), headers, &body);
    if request.is_post() {
        web_edit::check_form_post(state, viewer, &request)?;
        return Err(PageError::Fallback("approvals, which send mail"));
    }
    Ok(Dialog::new("Confirm Approval", done)
        .naming("Allow ", &user, " to access this server?")
        .submit("Approve Account")
        .render(state, viewer, &uri))
}

/// `/people/approve/{id}/`.
pub(crate) async fn approve_user<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path(id): Path<i64>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    approve(
        state.as_ref(),
        &viewer,
        (id, None),
        method,
        (uri, headers, body),
    )
    .await
}

/// `/people/approve/{id}/via/{via}/`.
pub(crate) async fn approve_user_via<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path((id, via)): Path<(i64, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    approve(
        state.as_ref(),
        &viewer,
        (id, Some(&via)),
        method,
        (uri, headers, body),
    )
    .await
}

/// `GET|POST /people/empower/{id}/`.
pub(crate) async fn empower<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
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
    require_admin(&viewer)?;
    let user = load_user(state, id).await?;
    let done = format!("/people/manage/{id}/");
    let is_admin = user.is_admin();
    let request = LoginRequest::new(method, uri.clone(), headers, &body);
    let mut errors = Vec::new();
    if request.is_post() {
        web_edit::check_form_post(state, &viewer, &request)?;
        match plan(state, &viewer, user.clone(), Edit::Empower(!is_admin)).await? {
            Ok(plan) => {
                require_no_mfa(state, &viewer).await?;
                write(state, &viewer, &plan).await?;
                return Ok(request.redirect(state.config(), &done));
            }
            Err(validation) => errors = validation,
        }
    }
    let dialog = if is_admin {
        Dialog::new("Remove as Administrator?", done)
            .naming(
                "Remove ",
                &user,
                " as an administrator? They will no longer be able to perform administrative \
                 functions on this server.",
            )
            .submit("Remove Administrator")
    } else {
        Dialog::new("Make Administrator?", done)
            .naming(
                "Empower ",
                &user,
                " as an administrator? They will be able to create users, approve users, make \
                 and remove administrators, delete accounts, and perform other administrative \
                 functions on this server.",
            )
            .submit("Make Administrator")
    };
    Ok(dialog.errors(errors).render(state, &viewer, &uri))
}

/// `PhabricatorUserUsernameTransaction::validateTransactions()` of a rename
/// to `new` by an administrator.
async fn rename_errors<S: WebState>(
    state: &S,
    user: &User,
    new: Option<&str>,
) -> Result<Vec<String>, PageError> {
    let new = new.unwrap_or_default();
    let mut errors = Vec::new();
    if new.is_empty() {
        errors.push("New username is required.".to_owned());
    } else if !phab_auth::register::is_valid_username(new) {
        errors.push(phab_auth::register::VALID_USERNAME.to_owned());
    }
    let found = phab_auth::user::load_users_by_username(state.database(), &[new]).await?;
    // Changing the letter case of one's own username is fine.
    if found.iter().any(|other| other.phid.as_str() != user.phid()) {
        errors.push(format!("Another user already has the username \"{new}\"."));
    }
    Ok(errors)
}

/// `GET|POST /people/rename/{id}/`.
pub(crate) async fn rename<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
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
    let user = load_user(state, id).await?;
    let done = format!("/people/manage/{id}/");
    if !viewer.user.is_admin {
        let mut dialog = Dialog::new("Change Username", done)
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
        return Ok(dialog.render(state, &viewer, &uri));
    }
    let request = LoginRequest::new(method, uri.clone(), headers, &body);
    let mut username = user.user_name().to_owned();
    let mut errors = Vec::new();
    if request.is_post() {
        web_edit::check_form_post(state, &viewer, &request)?;
        let new = request.str("username");
        if new == Some(user.user_name()) {
            // No effect: PHP explains it in its own dialog.
            return Err(PageError::Fallback("edits without effect"));
        }
        errors = rename_errors(state, &user, new).await?;
        if errors.is_empty() {
            return Err(PageError::Fallback("renames, which send mail"));
        }
        username = new.unwrap_or_default().to_owned();
    }
    let mut dialog = Dialog::new("Change Username", done)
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
    dialog.errors = errors;
    dialog.rename = Some((user.user_name().to_owned(), username));
    Ok(dialog.render(state, &viewer, &uri))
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
    viewer: WebUser,
    Path(id): Path<i64>,
    method: Method,
    uri: Uri,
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
    if method == Method::POST {
        return Err(PageError::Fallback("profile edits"));
    }
    if config.value("user.fields").is_some()
        || config
            .value("user.custom-field-definitions")
            .is_some_and(phab_core::php::is_truthy)
    {
        return Err(PageError::Fallback("configured user fields"));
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
        real_name_editable: config
            .value("account.editable")
            .is_none_or(phab_core::php::is_truthy),
        title: profile.title,
        icon: profile.icon,
        icons: phab_app_people::profile::icons().collect(),
        blurb: profile.blurb,
    })
    .into_response())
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
            "/people/rename/{id}/",
            routing::get(rename::<S>).post(rename::<S>),
        )
        .route(
            "/people/editprofile/{id}/",
            routing::get(edit_profile::<S>).post(edit_profile::<S>),
        )
}
