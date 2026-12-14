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

    fn errors(mut self, errors: Vec<String>) -> Self {
        self.errors = errors;
        self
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
        // PHP doesn't catch the editor's validation exceptions here.
        let Ok(plan) = plan(state, viewer, user, Edit::Approve).await? else {
            return Err(PageError::Fallback("validation errors PHP raises"));
        };
        write(state, viewer, &plan).await?;
        return Ok(request.redirect(state.config(), &done));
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
        let new = request.str("username").unwrap_or_default().to_owned();
        if new == user.user_name() {
            // No effect: PHP explains it in its own dialog.
            return Err(PageError::Fallback("edits without effect"));
        }
        match plan(state, &viewer, user.clone(), Edit::Rename(new.clone())).await? {
            Ok(plan) => {
                require_no_mfa(state, &viewer).await?;
                write(state, &viewer, &plan).await?;
                return Ok(request.redirect(state.config(), &done));
            }
            Err(validation) => errors = validation,
        }
        username = new;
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

/// `GET|POST /people/delete/{id}/`: PHP's dialog, which only says how to
/// destroy the user from the command line; nothing is written.
pub(crate) async fn delete<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path(id): Path<i64>,
    uri: Uri,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    viewer
        .require_application(state, application::PEOPLE)
        .await?;
    require_admin(&viewer)?;
    let user = load_user(state, id).await?;
    let command = format!(
        "phabricator/ $ ./bin/remove destroy {}",
        crate::diffusion::uris::readable_argument(&format!("@{}", user.user_name()))
    );
    let mut dialog = Dialog::new("Delete User", format!("/people/manage/{id}/"))
        .text("To permanently destroy this user, run this command from the command line:")
        .cancel_label("Close");
    // `appendCommand()`.
    dialog
        .paragraphs_html
        .push(format!("<tt>{}</tt>", escape(&command)));
    let doc_uri = "https://secure.phabricator.com/diviner/find/?name=Permanently%20Destroying%20Data&type=article&jump=1";
    dialog = dialog.text(
        "Unless you have a very good reason to delete this user, consider disabling them \
         instead.",
    );
    dialog.paragraphs_html.push(format!(
        "Users can not be permanently destroyed from the web interface. See <a href=\"{}\" \
         target=\"_blank\">Permanently Destroying Data</a> in the documentation for more \
         information.",
        escape(doc_uri)
    ));
    Ok(dialog.render(state, &viewer, &uri))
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
    login_uri: &str,
    base_uri: &str,
    serious_business: bool,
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
    if !serious_business {
        message.push(format!("Love,\n{SERVER_NAME}"));
    }
    message.join("\n\n")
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

/// `GET|POST /people/welcome/{id}/`: `PhabricatorPeopleWelcomeController`.
/// The post saves a one-time login link
/// (`PhabricatorAuthSessionEngine::getOneTimeLoginURI()`, type `welcome`)
/// and mails it to the user (`PhabricatorPeopleWelcomeMailEngine`); custom
/// messages and a configured default message (remarkup rendered as text)
/// are left to PHP, before anything is written.
pub(crate) async fn welcome<S: WebState>(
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
    let Some(recipient) = welcome_recipient(state, id).await? else {
        return Err(PageError::NotFound);
    };
    let profile_uri = format!("/people/manage/{id}/");
    let refusal = welcome_refusal(&viewer, &recipient);
    if let Some((title, text)) = refusal {
        return Ok(Dialog::new(title, profile_uri)
            .text(text)
            .cancel_label("Done")
            .render(state, &viewer, &uri));
    }
    let request = LoginRequest::new(method, uri.clone(), headers, &body);
    if !request.is_post() || !request.exists("__form__") {
        // The form, with its remarkup instructions: PHP's.
        return Err(PageError::Fallback("the welcome mail's form"));
    }
    web_edit::check_form_post(state, &viewer, &request)?;
    if request
        .str("message")
        .is_some_and(|message| !message.is_empty())
    {
        return Err(PageError::Fallback("custom welcome messages"));
    }
    let database = state.database();
    let default_message =
        phab_auth::user::load_message_text(database, WELCOME_MAIL_MESSAGE).await?;
    if default_message.is_some_and(|text| !text.is_empty()) {
        return Err(PageError::Fallback("a default welcome message"));
    }
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    let config = state.config();
    let base_uri = phab_auth::register::production_uri(config, "/").ok_or(PageError::Fallback(
        "mail with a phabricator.production-uri",
    ))?;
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
        &viewer,
        &recipient.user_name,
        use_passwords,
        &login_uri,
        &base_uri,
        config.truthy("phabricator.serious-business"),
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
    Ok(request.redirect(config, &profile_uri))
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
                // A missing field is a null value, which PHP fails to save.
                let value = request
                    .str(key)
                    .ok_or(PageError::Fallback("profile posts without every field"))?;
                fields.push((key, value.to_owned()));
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

/// `POST /people/picture/{id}/`: `PhabricatorPeopleProfilePictureController`.
/// Only the choice of the default picture is Rust's: it saves the user
/// without a picture (`PhabricatorUser::save()`, no transaction). Every
/// other choice makes a thumbnail with PHP's image library
/// (`PhabricatorFileThumbnailTransform`), and the form is PHP's page.
pub(crate) async fn picture<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path(id): Path<i64>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    let request = LoginRequest::new(method, uri, headers, &body);
    // `isFormPost()`: PHP shows the form after other requests.
    if !request.is_post() || !request.exists("__form__") {
        return Err(PageError::Fallback("the profile picture form"));
    }
    viewer
        .require_application(state, application::PEOPLE)
        .await?;
    let database = state.database();
    let user = phab_auth::user::load_user_by_id(database, id)
        .await?
        .ok_or(PageError::NotFound)?;
    // `requireCapabilities(CAN_EDIT)`: the user themself, or
    // administrators for bots and mailing lists.
    let can_edit = viewer.user.phid == user.phid
        || (viewer.user.is_admin && (user.is_system_agent || user.is_mailing_list));
    if !can_edit {
        return Err(PageError::Fallback(
            "pictures of users the viewer may not edit",
        ));
    }
    web_edit::check_form_post(state, &viewer, &request)?;
    if request.str("phid") != Some(PHID_VOID) {
        return Err(PageError::Fallback("profile pictures (image transforms)"));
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
    if !phab_auth::user::is_plain(&user.user_name) || !phab_auth::user::is_plain(&user.real_name) {
        return Err(PageError::Fallback(
            "users whose names aren't printable ASCII",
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
