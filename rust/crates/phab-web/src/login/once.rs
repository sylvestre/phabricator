//! `PhabricatorAuthOneTimeLoginController`
//! (`/login/once/<type>/<id>/<key>/[<emailID>/]`): the links of welcome,
//! recovery and password reset mails.
//!
//! Rust answers the dialogs of logged-out visitors in the Phabricator
//! style, which write nothing: the invalid or spent link, the account
//! which can't log in on the web, and the confirmation whose form post
//! logs in. The post itself (which revokes the links, may verify the
//! address and issues a session), logged-in visitors (PHP's "already
//! logged in" error, or the "set password" flow which writes), unknown
//! users or addresses (PHP's 404), workflow requests and the modern style
//! are PHP's (`421`).

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::Response;
use phab_auth::mail::SERVER_NAME;
use phab_db::rows;

use super::phabricator::logged_out_dialog_page;
use super::{Context, Visitor, respond};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::phui::page::Chrome;
use crate::phui::views::Dialog;
use crate::state::WebState;
use crate::style::Style;
use crate::workflow;

/// `PhabricatorAuthOneTimeLoginTemporaryTokenType::TOKENTYPE`.
const ONE_TIME_TOKEN: &str = "login:onetime";

/// The path's parts: the link type, the user ID, the key and the address
/// ID, if any.
type LinkPath = (String, String, String, Option<String>);

/// `GET|POST /login/once/<type>/<id>/<key>/`.
pub async fn once<S: WebState>(
    State(state): State<Arc<S>>,
    Path((link_type, id, key)): Path<(String, String, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let path = (link_type, id, key, None);
    respond(handle(state.as_ref(), path, method, uri, headers, &body).await)
}

/// `GET|POST /login/once/<type>/<id>/<key>/<emailID>/`.
pub async fn once_with_email<S: WebState>(
    State(state): State<Arc<S>>,
    Path((link_type, id, key, email_id)): Path<(String, String, String, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let path = (link_type, id, key, Some(email_id));
    respond(handle(state.as_ref(), path, method, uri, headers, &body).await)
}

/// The link's user, loaded with the omnipotent viewer.
struct TargetUser {
    phid: String,
    user_name: String,
    account_secret: String,
    /// `canEstablishWebSessions()`: neither a mailing list nor a bot.
    can_establish_web_sessions: bool,
}

async fn load_user(database: &phab_db::Database, id: i64) -> Result<Option<TargetUser>, PageError> {
    let sql = format!(
        "SELECT phid, userName, accountSecret, isMailingList, isSystemAgent FROM {} WHERE id = ?",
        database.table("user", "user")
    );
    let row = phab_db::sqlx::query(&sql)
        .bind(id)
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    let Some(row) = row else {
        return Ok(None);
    };
    Ok(Some(TargetUser {
        phid: rows::text(&row, "phid")?,
        user_name: rows::text(&row, "userName")?,
        account_secret: rows::text(&row, "accountSecret")?,
        can_establish_web_sessions: !rows::flag(&row, "isMailingList")?
            && !rows::flag(&row, "isSystemAgent")?,
    }))
}

/// The address of the link: its verification code and whether it is
/// verified.
async fn load_email(
    database: &phab_db::Database,
    user: &str,
    id: i64,
) -> Result<Option<(String, String, bool)>, PageError> {
    let sql = format!(
        "SELECT address, verificationCode, isVerified FROM {} WHERE userPHID = ? AND id = ?",
        database.table("user", "user_email")
    );
    let row = phab_db::sqlx::query(&sql)
        .bind(user)
        .bind(id)
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    let Some(row) = row else {
        return Ok(None);
    };
    Ok(Some((
        rows::text(&row, "address")?,
        rows::opt_text(&row, "verificationCode")?.unwrap_or_default(),
        rows::flag(&row, "isVerified")?,
    )))
}

/// `loadOneTimeLoginKey()`: whether a live one-time token of the user has
/// the key's hash. Several would make PHP's `executeOne()` throw.
async fn has_live_token(
    database: &phab_db::Database,
    user: &str,
    code: &str,
    now: i64,
) -> Result<bool, PageError> {
    let sql = format!(
        "SELECT COUNT(*) AS n FROM {} WHERE tokenResource = ? AND tokenType = ? \
           AND tokenExpires > ? AND tokenCode = ?",
        database.table("auth", "auth_temporarytoken")
    );
    let row = phab_db::sqlx::query(&sql)
        .bind(user)
        .bind(ONE_TIME_TOKEN)
        .bind(now)
        .bind(code)
        .fetch_one(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    match phab_db::rows::int(&row, "n")? {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(PageError::Fallback("several tokens with the same code")),
    }
}

/// `newDialog()`: posting back to the request's path.
fn new_dialog(path: &str, title: &str) -> Dialog {
    Dialog {
        title: title.to_owned(),
        submit_uri: Some(path.to_owned()),
        cancel_uri: "/".to_owned(),
        cancel_text: "Cancel".to_owned(),
        ..Dialog::default()
    }
}

/// The dialog of a logged-out visitor, and its short title: the invalid
/// link, the account which can't log in on the web, or the confirmation.
fn link_dialog(
    path: &str,
    link_type: &str,
    target: &TargetUser,
    email: Option<&(String, String, bool)>,
    has_token: bool,
) -> (Dialog, Option<&'static str>) {
    if !has_token {
        let mut dialog = new_dialog(path, "Unable to Log In");
        dialog.paragraphs = vec![
            escape("The login link you clicked is invalid, out of date, or has already been used."),
            escape(
                "Make sure you are copy-and-pasting the entire link into your browser. Login \
                 links are only valid for 24 hours, and can only be used once.",
            ),
            escape("You can try again, or request a new link via email."),
        ];
        "/login/email/".clone_into(&mut dialog.cancel_uri);
        "Send Another Email".clone_into(&mut dialog.cancel_text);
        (dialog, Some("Login Failure"))
    } else if !target.can_establish_web_sessions {
        let mut dialog = new_dialog(path, "Unable to Establish Web Session");
        dialog.paragraphs = vec![
            escape(&format!(
                "You are trying to gain access to an account (\"{}\") that can not establish a \
                 web session.",
                target.user_name
            )),
            escape(
                "Special users like daemons and mailing lists are not permitted to log in via \
                 the web. Log in as a normal user instead.",
            ),
        ];
        (dialog, Some("Login Failure"))
    } else {
        let title = match link_type {
            "welcome" => format!("Welcome to {SERVER_NAME}"),
            "recover" => "Account Recovery".to_owned(),
            _ => format!("Log in to {SERVER_NAME}"),
        };
        let mut dialog = new_dialog(path, &title);
        dialog.submit = Some(format!("Log In ({})", target.user_name));
        dialog.paragraphs.push(format!(
            "Use the button below to log in as: <strong>{}</strong>",
            escape(&target.user_name)
        ));
        if let Some((address, _, false)) = email {
            dialog.paragraphs.push(format!(
                "Logging in will verify <strong>{}</strong> as an email address you own.",
                escape(address)
            ));
        }
        dialog.paragraphs.push(escape(
            "After logging in you should set a password for your account, or link your account \
             to an external account that you can use to authenticate in the future.",
        ));
        (dialog, None)
    }
}

async fn handle<S: WebState>(
    state: &S,
    (link_type, id, key, email_id): LinkPath,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: &Bytes,
) -> Result<Response, PageError> {
    let mut context = Context::new(state, method, uri, headers, body).await?;
    if Style::from_headers(context.request.headers()) != Style::Phabricator {
        return Err(PageError::Fallback(
            "one-time login links in the modern style",
        ));
    }
    context.refuse_restricted_parameters()?;
    if workflow::is_quicksand(&context.request) || workflow::is_ajax(&context.request) {
        return Err(PageError::Fallback("a workflow request"));
    }
    if context.request.is_post() {
        return Err(PageError::Fallback("a one-time login post"));
    }
    // PHP's routes take digits only.
    let id: i64 = id
        .parse()
        .map_err(|_| PageError::Fallback("a user ID which isn't a number"))?;
    let email_id: Option<i64> = email_id
        .map(|email_id| email_id.parse())
        .transpose()
        .map_err(|_| PageError::Fallback("an address ID which isn't a number"))?;
    let database = state.database();
    let Some(target) = load_user(database, id).await? else {
        return Err(PageError::Fallback("an unknown user (PHP's 404)"));
    };
    if matches!(context.visitor, Visitor::LoggedIn { .. }) {
        return Err(PageError::Fallback("a logged-in visitor"));
    }
    // `$email_id` is truthy: "0" is no address.
    let email = match email_id.filter(|id| *id != 0) {
        None => None,
        Some(email_id) => Some(
            load_email(database, &target.phid, email_id)
                .await?
                .ok_or(PageError::Fallback("an unknown address (PHP's 404)"))?,
        ),
    };
    let hmac_key = state
        .config()
        .hmac_key()
        .map_err(|_| PageError::Fallback("installs without security.hmac-key"))?;
    let mut parts = vec![key.as_str(), target.account_secret.as_str()];
    if let Some((_, code, _)) = &email {
        parts.push(code);
    }
    let code = phab_core::hash::weak_digest(parts.join(":").as_bytes(), hmac_key.as_bytes())
        .map_err(|_| PageError::Fallback("a key PHP's digest refuses"))?;
    let now = state.now();
    let has_token = has_live_token(database, &target.phid, &code, now).await?;

    let path = context.request.uri.path().to_owned();
    let (dialog, short_title) = link_dialog(&path, &link_type, &target, email.as_ref(), has_token);

    context.issue_anonymous_session();
    let csrf_token = context.csrf_token().await?;
    let headers = context.request.headers();
    let chrome = Chrome::logged_out(state, headers, csrf_token.clone()).await?;
    let html = logged_out_dialog_page(
        &chrome,
        state.config(),
        headers,
        &csrf_token,
        &dialog,
        short_title,
    )?;
    let response = crate::phui::page::html_response(state.config(), headers, now, html);
    Ok(crate::style::unwritten(context.request.finish(response)))
}
