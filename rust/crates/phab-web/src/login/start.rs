//! The login page, `PhabricatorAuthStartController`: `/auth/start/`,
//! `/login/` and, after a logout, `/auth/loggedout/`.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::Response;
use phab_auth::oauth;
use phab_auth::provider::{self, ProviderConfig, ProviderKind};
use phab_auth::session::{self, SESSION_COOKIE, SessionKind};
use phab_core::{Config, php, random};
use phab_policy::Viewer;

use super::page::{LoginButton, LoginPage, PasswordForm};
use super::request::LoginRequest;
use super::{
    CLIENT_ID_COOKIE, Context, INVITE_COOKIE, NEXT_URI_COOKIE, USERNAME_COOKIE, Visitor, respond,
};
use crate::error::PageError;
use crate::state::WebState;
use crate::style::Style;

/// `PhabricatorAuthLoginMessageType::MESSAGEKEY`.
const LOGIN_MESSAGE: &str = "auth.login";
/// Length of the `phcid` cookie (`setClientIDCookie()`).
const CLIENT_ID_LENGTH: usize = 16;
/// A next URI cookie younger than this is kept (`setNextURICookie()`).
const NEXT_URI_GRACE: i64 = 120;

/// `GET /auth/start/` and `GET /login/`.
pub async fn start<S: WebState>(
    State(state): State<Arc<S>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    respond(show(state.as_ref(), method, uri, headers, &body, Entry::Start).await)
}

/// `GET /auth/loggedout/`: the login page without automatic login, so a
/// user who just logged out is not logged back in.
pub async fn logged_out<S: WebState>(
    State(state): State<Arc<S>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    respond(
        show(
            state.as_ref(),
            method,
            uri,
            headers,
            &body,
            Entry::LoggedOut,
        )
        .await,
    )
}

/// How the login page was reached.
enum Entry {
    /// `/auth/start/` or `/login/`.
    Start,
    /// `/auth/loggedout/`: no automatic login.
    LoggedOut,
    /// A page whose object a logged-out visitor can't see:
    /// `PhabricatorPolicyRequestExceptionHandler` hands the request to
    /// the controller, not delegated (no `next_uri` cookie from the path).
    /// `pending` is the anonymous session token the page's answer sets
    /// (`willBeginExecution()` set it before the exception), when the
    /// request had no session cookie. `required` are the resources the
    /// page's controller required before raising the exception.
    /// `delegated` for a page PHP shows only to users, which
    /// `willBeginExecution()` delegates to the login page: its path is the
    /// `next_uri` cookie.
    PolicyException {
        pending: Option<String>,
        required: &'static [&'static str],
        delegated: bool,
    },
}

/// The login page a logged-out visitor of a public install gets for a page
/// whose object they can't see (`PhabricatorPolicyRequestExceptionHandler`),
/// or (`delegated`) for a page PHP shows only to users
/// (`willBeginExecution()`), when Rust login is on: what `/auth/start/`
/// shows at the page's URI. `pending` is the anonymous session token the
/// answer sets, if the request had no session cookie; `required` the
/// resources the page's controller required before raising the exception.
pub(crate) async fn policy_exception<S: WebState>(
    state: &S,
    (method, uri, headers): (Method, Uri, HeaderMap),
    pending: Option<String>,
    (required, delegated): (&'static [&'static str], bool),
) -> Result<Response, PageError> {
    show(
        state,
        method,
        uri,
        headers,
        &Bytes::new(),
        Entry::PolicyException {
            pending,
            required,
            delegated,
        },
    )
    .await
}

/// `parseNextURICookie()`: when the cookie was set, `0` for old cookies.
fn next_uri_cookie_time(cookie: &str) -> i64 {
    match cookie.split_once(',') {
        Some((timestamp, _)) => timestamp.trim().parse().unwrap_or(0),
        None => 0,
    }
}

/// A delegating controller's request URI, the next URI when the request
/// has no `next` (`getRequestURI()`: Rust writes the paths without a query
/// string or characters to escape).
fn delegated_next(request: &LoginRequest, delegated: bool) -> Result<Option<String>, PageError> {
    if !delegated || request.nonempty_str("next").is_some() {
        return Ok(None);
    }
    let uri = &request.uri;
    if uri.query().is_some_and(|query| !query.is_empty())
        || !uri
            .path()
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"/-_.".contains(&byte))
    {
        return Err(PageError::Fallback("a next URI Rust can't write"));
    }
    Ok(Some(uri.path().to_owned()))
}

/// The `next_uri` cookie of a `next` parameter (unless one was set within
/// the grace period) and the client ID cookie, if there is none; returns
/// the client ID.
fn set_login_cookies(
    request: &mut LoginRequest,
    config: &Config,
    now: i64,
    delegated_next: Option<String>,
) -> String {
    if let Some(next) = request
        .nonempty_str("next")
        .map(str::to_owned)
        .or(delegated_next)
    {
        let set_at = request
            .nonempty_cookie(NEXT_URI_COOKIE)
            .map_or(0, next_uri_cookie_time);
        if set_at <= now - NEXT_URI_GRACE {
            request.set_temporary_cookie(config, NEXT_URI_COOKIE, &format!("{now},{next}"), now);
        }
    }
    if request.nonempty_cookie(CLIENT_ID_COOKIE).is_none() {
        let client_id = random::random_characters(CLIENT_ID_LENGTH);
        request.set_temporary_cookie(config, CLIENT_ID_COOKIE, &client_id, now);
    }
    request
        .nonempty_cookie(CLIENT_ID_COOKIE)
        .unwrap_or_default()
        .to_owned()
}

async fn show<S: WebState>(
    state: &S,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: &Bytes,
    entry: Entry,
) -> Result<Response, PageError> {
    let logged_out = matches!(entry, Entry::LoggedOut);
    let (required, delegated) = match &entry {
        Entry::PolicyException {
            required,
            delegated,
            ..
        } => (*required, *delegated),
        _ => (&[][..], false),
    };
    let mut context = Context::new(state, method, uri, headers, body).await?;
    if let Entry::PolicyException { pending, .. } = entry {
        match (&context.visitor, pending) {
            // The token the page's answer sets.
            (Visitor::New, Some(token)) => context.visitor = Visitor::LoggedOut { token },
            (Visitor::LoggedOut { .. }, None) => {}
            _ => return Err(PageError::Fallback("a policy exception of this visitor")),
        }
    }
    context.refuse_restricted_parameters()?;
    if let Visitor::LoggedIn { found } = &context.visitor {
        // `willBeginExecution()` sends partial sessions, disabled users and
        // users who must enroll in MFA elsewhere first; the others go home.
        if found.session.is_partial
            || found.user.is_disabled
            || context
                .config()
                .truthy("security.require-multi-factor-auth")
        {
            return Err(PageError::Fallback("a visitor PHP sends elsewhere first"));
        }
        let config = context.config();
        return Ok(context.request.redirect(config, "/"));
    }
    let request = &context.request;
    if request.is_post() {
        return Err(PageError::Fallback("a form post to the login page"));
    }
    if request.exists("__ajax__") || request.exists("__conduit__") {
        return Err(PageError::Fallback("an Ajax or Conduit request"));
    }
    if request.nonempty_cookie(INVITE_COOKIE).is_some() {
        return Err(PageError::Fallback("an invite"));
    }
    let providers = match provider::load_providers(state.database()).await? {
        phab_auth::Outcome::Done(providers) => providers,
        phab_auth::Outcome::Unsupported(reason) => return Err(PageError::Fallback(reason)),
    };
    let mut providers: Vec<_> = providers
        .into_iter()
        .filter(|provider| provider.is_enabled && provider.allow_login)
        .collect();
    if providers.is_empty() {
        // First-time setup, or the "no providers" error.
        return Err(PageError::Fallback("no login provider"));
    }
    providers.sort_by_key(|provider| provider.kind.login_order());
    let config = state.config();
    let now = state.now();
    let did_clear = request.str("cleared").is_some_and(php::is_truthy_str);

    context.issue_anonymous_session();
    // A session cookie which loaded no user is stale: clear it.
    if let Visitor::LoggedOut { token } = &context.visitor
        && session::session_kind(token) != SessionKind::Anonymous
    {
        context.request.clear_cookie(config, USERNAME_COOKIE, now);
        context.request.clear_cookie(config, SESSION_COOKIE, now);
        if did_clear {
            let page = LoginPage::error(
                "Authentication Failure",
                "Your login session is invalid, and clearing the session cookie was \
                 unsuccessful. Try clearing your browser cookies.",
            );
            return Ok(context.request.finish(page.render(StatusCode::OK)));
        }
        let target = context.request.uri_with_cleared(true);
        return Ok(context.request.redirect(config, &target));
    }
    if did_clear {
        let target = context.request.uri_with_cleared(false);
        return Ok(context.request.redirect(config, &target));
    }

    let delegated_next = delegated_next(&context.request, delegated)?;
    let client_id = set_login_cookies(&mut context.request, config, now, delegated_next);
    let client_state = oauth::client_state(config, &client_id)?;

    // `tryAutoLogin()`.
    if let [only] = providers.as_slice()
        && !logged_out
        && only.kind == ProviderKind::Bmo
        && only.auto_login
    {
        let app = super::provider::bmo_app(config, only)?;
        let target = app.authenticate_uri(oauth::SCOPE, &client_state);
        return Ok(context.request.redirect_external(&target));
    }

    let page = if Style::from_headers(context.request.headers()) == Style::Phabricator {
        render_phabricator(&context, &providers, &client_state, required).await?
    } else {
        render(&context, &providers, &client_state).await?
    };
    Ok(context.request.finish(page))
}

/// The login page: the custom message, then the password form and the
/// provider buttons in login order.
async fn render<S: WebState>(
    context: &Context<'_, S>,
    providers: &[ProviderConfig],
    client_state: &str,
) -> Result<Response, PageError> {
    let state = context.state;
    let config = context.config();
    let mut page = LoginPage::new("Login");
    if let Some(text) = phab_auth::user::load_message_text(state.database(), LOGIN_MESSAGE).await? {
        page.custom_message = Some(
            crate::remarkup::render(
                state,
                &Viewer::anonymous(),
                &text,
                phab_remarkup::Mode::Html,
            )
            .await?,
        );
    }
    // `renderLoginForm()` passes the request's `scope` to the adapter,
    // but `PhutilBMOAuthAdapter::getScope()` ignores it: always
    // `user:read`.
    let scope = oauth::SCOPE;
    for provider in providers {
        match provider.kind {
            ProviderKind::Password => {
                let username = context
                    .request
                    .nonempty_str("username")
                    .or_else(|| context.request.nonempty_cookie(USERNAME_COOKIE))
                    .unwrap_or_default()
                    .to_owned();
                page.password = Some(PasswordForm {
                    action: provider.kind.login_uri(),
                    csrf_token: context.csrf_token().await?,
                    username,
                    allows_registration: provider.allows_registration(),
                });
            }
            ProviderKind::Bmo => {
                let app = super::provider::bmo_app(config, provider)?;
                page.buttons.push(LoginButton {
                    label: if provider.allows_registration() {
                        "Log In or Register"
                    } else {
                        "Log In"
                    },
                    provider: provider.kind.name(),
                    href: app.authenticate_uri(scope, client_state),
                });
            }
        }
    }
    page.email_login = page.password.is_none();
    Ok(page.render(StatusCode::OK))
}

/// The login page in the Phabricator style: PHP's markup, the password
/// dialog and the provider buttons (`PhabricatorAuthStartController`).
/// A custom login message (remarkup) is PHP's.
async fn render_phabricator<S: WebState>(
    context: &Context<'_, S>,
    providers: &[ProviderConfig],
    client_state: &str,
    required: &[&str],
) -> Result<Response, PageError> {
    use super::phabricator::{self as phab, LoggedOutPage, LoginButtonForm, PasswordDialog};

    let state = context.state;
    let config = context.config();
    if phab_auth::user::load_message_text(state.database(), LOGIN_MESSAGE)
        .await?
        .is_some()
    {
        return Err(PageError::Fallback("a custom login message"));
    }
    // `renderLoginForm()` passes the request's `scope` to the adapter,
    // but `PhutilBMOAuthAdapter::getScope()` ignores it: always
    // `user:read`.
    let scope = oauth::SCOPE;
    let mut password = None;
    let mut buttons = Vec::new();
    let mut form_actions = Vec::new();
    for provider in providers {
        match provider.kind {
            ProviderKind::Password => {
                let username = context
                    .request
                    .nonempty_str("username")
                    .or_else(|| context.request.nonempty_cookie(USERNAME_COOKIE))
                    .unwrap_or_default()
                    .to_owned();
                password = Some(PasswordDialog {
                    submit_uri: provider.kind.login_uri(),
                    username,
                    allows_registration: provider.allows_registration(),
                });
            }
            ProviderKind::Bmo => {
                let app = super::provider::bmo_app(config, provider)?;
                let uri = app.authenticate_uri(scope, client_state);
                let (action, query) = uri.split_once('?').unwrap_or((uri.as_str(), ""));
                form_actions.push(action.to_owned());
                buttons.push(LoginButtonForm {
                    label: if provider.allows_registration() {
                        "Log In or Register"
                    } else {
                        "Log In"
                    },
                    provider_name: provider.kind.name(),
                    action: action.to_owned(),
                    params: form_urlencoded::parse(query.as_bytes())
                        .map(|(key, value)| (key.into_owned(), value.into_owned()))
                        .collect(),
                });
            }
        }
    }
    let csrf_token = context.csrf_token().await?;
    let mut crumbs = phab::crumbs();
    crumbs.push(crate::phui::views::Crumb {
        name: "Login".to_owned(),
        href: None,
        icon: None,
    });
    let token = csrf_token.clone();
    let html = phab::logged_out_page(
        state,
        context.request.headers(),
        csrf_token,
        LoggedOutPage {
            title: "Login".to_owned(),
            application: &phab::AUTH,
            crumbs,
            crumbs_border: true,
        },
        |resources| {
            // The page's controller required these first.
            for name in required {
                resources.require(name);
            }
            phab::login_body(resources, &token, password.as_ref(), &buttons)
        },
    )
    .await?;
    let mut response =
        crate::phui::page::html_response(config, context.request.headers(), state.now(), html);
    for action in &form_actions {
        if !crate::php_headers::add_form_action(response.headers_mut(), action) {
            return Err(PageError::Fallback("an unsafe form action"));
        }
    }
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn next_uri_cookies() {
        assert_eq!(next_uri_cookie_time("1700000000,/D1"), 1_700_000_000);
        assert_eq!(next_uri_cookie_time("/D1"), 0);
        assert_eq!(next_uri_cookie_time("x,/D1"), 0);
    }
}
