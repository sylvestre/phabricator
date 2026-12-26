//! The logged-in user of a page, from the `phsid` session cookie
//! (`PhabricatorAuthSessionEngine::loadUserForSession()`, as called by
//! `AphrontApplicationConfiguration` for every web request).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use axum::extract::{FromRequestParts, Request};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::Response;
use phab_auth::csrf::{CsrfKey, CsrfSecret};
use phab_auth::session::{self, SESSION_COOKIE, Session, SessionType, SessionUser};
use phab_auth::{Outcome, User, Writes, csrf};
use phab_core::{Phid, PhidType};
use phab_policy::loader::{self, NoExtendedObjects};
use phab_policy::{ApplicationPolicies, Capability};

use crate::error::{PageError, Roadblock};
use crate::php::SessionToken;
use crate::state::WebState;

/// `PhabricatorAuthWaitForApprovalMessageType::MESSAGEKEY`.
const WAIT_FOR_APPROVAL: &str = "auth.wait-for-approval";

/// The viewer of a page: a logged-in, activated user with a full session,
/// enrolled in multi-factor authentication if the install requires it.
/// Unfinished logins and unverified email addresses still go to PHP, which
/// shows them the login or verification pages; Rust has none of these yet
/// (W7, W12).
///
/// On a public install (`policy.allow-public`), the pages which take a
/// [`PublicViewer`] also accept a logged-out visitor: an anonymous
/// [`WebUser`] ([`Self::is_anonymous()`]), whose user has no PHID and whose
/// policy viewer is [`phab_policy::Viewer::anonymous()`]. Every other page
/// (the [`WebUser`] extractor, [`WebUser::from_headers()`]) still hands
/// logged-out visitors to PHP.
#[derive(Debug, Clone)]
pub struct WebUser {
    /// The user.
    pub user: User,
    /// Their session.
    pub session: Session,
    /// A fresh CSRF token for the forms of the page.
    pub csrf_token: String,
    csrf_secret: CsrfSecret,
    csrf_key: CsrfKey,
    session_token: SessionToken,
    /// A logged-out visitor of a public install.
    anonymous: bool,
    /// The path of a logged-out visitor's page, the `next` of the chrome's
    /// login link, when PHP's encoding of it is Rust's (see
    /// [`Self::login_next()`]).
    login_next: Option<String>,
}

/// The anonymous session token of a request without a `phsid` cookie,
/// which [`anonymous_session()`] gives the request and sets as a cookie on
/// the answer once a page used it, as `PhabricatorController` does for
/// logged-out visitors (`establishSession()` without a user).
#[derive(Debug, Clone)]
pub(crate) struct PendingAnonymousSession {
    token: String,
    used: Arc<AtomicBool>,
}

impl PendingAnonymousSession {
    /// The token, once a page served the visitor with it (the answer sets
    /// it as the session cookie).
    pub(crate) fn used_token(&self) -> Option<&str> {
        self.used
            .load(Ordering::SeqCst)
            .then_some(self.token.as_str())
    }
}

/// The middleware of [`PendingAnonymousSession`]: on a public install, a
/// request without a session cookie gets a fresh anonymous token; when a
/// page served the visitor anonymously with it (any answer but a `421`,
/// which PHP replays and answers with its own token), the answer sets the
/// cookie, before the other cookies the page set, as
/// `willBeginExecution()` sets it before the controller runs.
pub async fn anonymous_session<S: WebState>(mut request: Request, next: Next) -> Response {
    let Some(state) = request.extensions().get::<Arc<S>>().cloned() else {
        return next.run(request).await;
    };
    let config = state.config();
    if !config.allow_public()
        || crate::cookies::request_cookie(request.headers(), SESSION_COOKIE)
            .is_some_and(|token| !token.is_empty())
    {
        return next.run(request).await;
    }
    let Some((domain, secure)) = crate::cookies::cookie_domain(request.headers(), config) else {
        return next.run(request).await;
    };
    let pending = PendingAnonymousSession {
        token: session::anonymous_token(),
        used: Arc::new(AtomicBool::new(false)),
    };
    request.extensions_mut().insert(pending.clone());
    let mut response = next.run(request).await;
    if !pending.used.load(Ordering::SeqCst) || response.status() == StatusCode::MISDIRECTED_REQUEST
    {
        return response;
    }
    // `setCookie()`: five years.
    let now = state.now();
    let line = crate::cookies::set_cookie_line(
        (SESSION_COOKIE, &pending.token),
        Some(now + 60 * 60 * 24 * 365 * 5),
        now,
        (&domain, secure),
    );
    let Ok(line) = HeaderValue::from_str(&line) else {
        return crate::fallback_response("an anonymous session cookie");
    };
    let headers = response.headers_mut();
    let later: Vec<HeaderValue> = headers
        .get_all(header::SET_COOKIE)
        .iter()
        .cloned()
        .collect();
    headers.remove(header::SET_COOKIE);
    headers.append(header::SET_COOKIE, line);
    for value in later {
        headers.append(header::SET_COOKIE, value);
    }
    response
}

/// The viewer of a page which logged-out visitors of a public install may
/// see (PHP's `shouldAllowPublic()`): a [`WebUser`], anonymous or not.
/// Only GET and HEAD requests may be anonymous; a logged-out post, and any
/// logged-out request on an install which isn't public, goes to PHP.
#[derive(Debug, Clone)]
pub struct PublicViewer(pub WebUser);

impl<S: WebState> FromRequestParts<Arc<S>> for PublicViewer {
    type Rejection = PageError;

    async fn from_request_parts(parts: &mut Parts, state: &Arc<S>) -> Result<Self, PageError> {
        WebUser::public_from_parts(state.as_ref(), parts)
            .await
            .map(Self)
    }
}

/// [`PublicViewer`] for a route whose posts a logged-out visitor may
/// make too (Diffusion's file page Ajax): the handler gives the posts it
/// doesn't serve them to PHP.
#[derive(Debug, Clone)]
pub struct PublicPostViewer(pub WebUser);

impl<S: WebState> FromRequestParts<Arc<S>> for PublicPostViewer {
    type Rejection = PageError;

    async fn from_request_parts(parts: &mut Parts, state: &Arc<S>) -> Result<Self, PageError> {
        WebUser::public_from_parts_with(state.as_ref(), parts, true)
            .await
            .map(Self)
    }
}

/// The viewer of a page PHP shows only to logged-in users
/// (`shouldAllowPublic()` false): a logged-out visitor of a public install
/// gets what `willBeginExecution()` delegates to before anything else
/// ([`PageError::LoginRequired`]), as [`WebUser::require_login()`] gives
/// it, whatever the method: the login page for a `GET` or `HEAD`, the
/// "Login Required" dialog for an Ajax request
/// ([`crate::login::ajax_login_required()`]); PHP answers the
/// other logged-out requests (form posts), as with [`WebUser`]. The
/// handler only ever sees users.
#[derive(Debug, Clone)]
pub struct UsersOnly(pub WebUser);

impl<S: WebState> FromRequestParts<Arc<S>> for UsersOnly {
    type Rejection = PageError;

    async fn from_request_parts(parts: &mut Parts, state: &Arc<S>) -> Result<Self, PageError> {
        // A visitor's post reaches `require_login()` too: the handler
        // never runs for them.
        let viewer = WebUser::public_from_parts_with(state.as_ref(), parts, true).await?;
        viewer.require_login()?;
        Ok(Self(viewer))
    }
}

impl WebUser {
    /// Whether the viewer is a logged-out visitor of a public install.
    pub fn is_anonymous(&self) -> bool {
        self.anonymous
    }

    /// A logged-out visitor goes to PHP: the branches of a public page
    /// Rust draws only for users.
    pub(crate) fn require_logged_in(&self) -> Result<(), PageError> {
        if self.anonymous {
            return Err(PageError::Fallback("logged out"));
        }
        Ok(())
    }

    /// A page PHP shows only to logged-in users (`shouldAllowPublic()`
    /// false): a logged-out visitor gets the login page
    /// `willBeginExecution()` delegates to ([`PageError::LoginRequired`]).
    pub(crate) fn require_login(&self) -> Result<(), PageError> {
        if self.anonymous {
            return Err(PageError::LoginRequired);
        }
        Ok(())
    }

    /// A public page of application `class` which Rust draws only for
    /// users: a logged-out visitor who can't see the application gets its
    /// policy exception (the login page), PHP's page otherwise.
    pub(crate) async fn require_logged_in_for<S: WebState>(
        &self,
        state: &S,
        class: &'static str,
    ) -> Result<(), PageError> {
        if self.anonymous {
            self.require_application(state, class).await?;
            return Err(PageError::Fallback("logged out"));
        }
        Ok(())
    }

    /// The viewer of a page which allows logged-out visitors
    /// ([`PublicViewer`]).
    pub(crate) async fn public_from_parts<S: WebState>(
        state: &S,
        parts: &Parts,
    ) -> Result<Self, PageError> {
        Self::public_from_parts_with(state, parts, false).await
    }

    /// [`Self::public_from_parts()`], for a visitor's posts too when
    /// `posts` (the handler decides which it serves them).
    async fn public_from_parts_with<S: WebState>(
        state: &S,
        parts: &Parts,
        posts: bool,
    ) -> Result<Self, PageError> {
        Self::public_from_with(
            state,
            (&parts.method, &parts.uri, &parts.headers),
            parts.extensions.get::<PendingAnonymousSession>(),
            posts,
        )
        .await
    }

    /// [`Self::public_from_parts()`] of a request's method, URI and
    /// headers, and the anonymous session [`anonymous_session()`] gave it.
    pub(crate) async fn public_from<S: WebState>(
        state: &S,
        (method, uri, headers): (&Method, &axum::http::Uri, &HeaderMap),
        pending: Option<&PendingAnonymousSession>,
    ) -> Result<Self, PageError> {
        Self::public_from_with(state, (method, uri, headers), pending, false).await
    }

    /// [`Self::public_from()`] for a visitor's posts too: the answers
    /// which don't depend on the method (the "Login Required" dialog).
    pub(crate) async fn public_posting_from<S: WebState>(
        state: &S,
        (method, uri, headers): (&Method, &axum::http::Uri, &HeaderMap),
        pending: Option<&PendingAnonymousSession>,
    ) -> Result<Self, PageError> {
        Self::public_from_with(state, (method, uri, headers), pending, true).await
    }

    /// [`Self::public_from()`], for a visitor's posts too when `posts`.
    async fn public_from_with<S: WebState>(
        state: &S,
        (method, uri, headers): (&Method, &axum::http::Uri, &HeaderMap),
        pending: Option<&PendingAnonymousSession>,
        posts: bool,
    ) -> Result<Self, PageError> {
        match Self::from_headers(state, headers).await {
            Err(PageError::Fallback("logged out")) => {}
            other => return other,
        }
        let config = state.config();
        // PHP shows the login page to logged-out visitors of private
        // installs, and to logged-out posts Rust doesn't port.
        if !config.allow_public() || !(posts || matches!(*method, Method::GET | Method::HEAD)) {
            return Err(PageError::Fallback("logged out"));
        }
        // A cookie which loads no session (stale, or an anonymous one) is
        // the visitor's token; without one, the token the answer sets.
        // `getCookie()`: the value decoded, a deleted cookie missing.
        let token = if let Some(token) = crate::cookies::request_cookie(headers, SESSION_COOKIE)
            .filter(|token| !token.is_empty())
        {
            token
        } else {
            let pending = pending.ok_or(PageError::Fallback("logged out"))?;
            pending.used.store(true, Ordering::SeqCst);
            pending.token.clone()
        };
        let mut viewer = Self::anonymous(state, token).await?;
        let path = uri.path();
        // `getPath()`, which `replaceQueryParam()` encodes: Rust writes
        // the paths whose only escaped characters are the slash, the colon
        // (of commit monograms, `/R2:<hash>`) and the semicolon (of
        // Diffusion's commits, `/diffusion/2/browse/master/;<hash>`),
        // which nginx passes to PHP as they are.
        viewer.login_next = path
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"/-_.:;".contains(&byte))
            .then(|| path.to_owned());
        Ok(viewer)
    }

    /// The path of the page of a logged-out visitor, for the login link of
    /// the chrome, if Rust encodes it as PHP does.
    pub(crate) fn login_next(&self) -> Option<&str> {
        self.login_next.as_deref()
    }

    /// A logged-out visitor with the session token `token`: the CSRF
    /// tokens of their forms come from it (`attachAlternateCSRFString()`).
    async fn anonymous<S: WebState>(state: &S, token: String) -> Result<Self, PageError> {
        let database = state.database();
        let csrf_secret = match CsrfSecret::for_logged_out(database, &token).await? {
            Outcome::Done(secret) => secret,
            Outcome::Unsupported(reason) => return Err(PageError::Fallback(reason)),
        };
        let csrf_key = match csrf::load_key(database).await? {
            Outcome::Done(key) => key,
            Outcome::Unsupported(reason) => return Err(PageError::Fallback(reason)),
        };
        let now = state.now();
        let csrf_token = csrf::new_token(&csrf_secret, &csrf_key, now)?;
        Ok(Self {
            user: User {
                id: 0,
                phid: Phid::new(""),
                user_name: String::new(),
                real_name: String::new(),
                profile_image_phid: None,
                is_system_agent: false,
                is_disabled: false,
                is_admin: false,
                is_email_verified: false,
                is_approved: false,
                is_mailing_list: false,
            },
            session: Session {
                id: 0,
                phid: Phid::new(""),
                session_type: SessionType::Web,
                session_start: 0,
                session_expires: 0,
                high_security_until: None,
                is_partial: false,
                key_digest: String::new(),
            },
            csrf_token,
            csrf_secret,
            csrf_key,
            session_token: SessionToken(token),
            anonymous: true,
            login_next: None,
        })
    }

    /// The session cookie, to call PHP as the user.
    pub fn session_token(&self) -> &SessionToken {
        &self.session_token
    }

    /// The user and their session, as the multi-factor prompt takes them.
    pub(crate) fn session_user(&self) -> SessionUser {
        SessionUser {
            user: self.user.clone(),
            session: self.session.clone(),
            csrf_secret: self.csrf_secret.clone(),
        }
    }

    /// The checks of `PhabricatorController::willBeginExecution()` which
    /// depend on the page's application: it must be installed, and the
    /// viewer must see it and, when Spaces exist, at least one of them.
    pub async fn require_application<S: WebState>(
        &self,
        state: &S,
        class: &'static str,
    ) -> Result<(), PageError> {
        let config = state.config();
        let applications = ApplicationPolicies::from_config(config);
        // PHP has no routes for an uninstalled application.
        if !applications.is_installed(class) {
            return Err(PageError::NotFound);
        }
        let viewer = self.user.viewer();
        let subject = applications.subject(class, config.allow_public());
        let facts = loader::load_facts(
            state.database(),
            config,
            &viewer,
            &[&subject],
            &NoExtendedObjects,
            state.now(),
        )
        .await
        .map_err(|error| PageError::Internal(Box::new(error)))?;
        let internal = |error: phab_policy::PolicyError| PageError::Internal(Box::new(error));

        // `PhabricatorSpacesNoAccessController`.
        if !facts.spaces.is_empty() {
            let spaces: Vec<_> = facts.spaces.values().map(|space| &space.subject).collect();
            let visible = phab_policy::filter(&viewer, &spaces, &[Capability::VIEW], &facts)
                .map_err(internal)?;
            if !visible.contains(&true) {
                return Err(PageError::Roadblock(Roadblock::NoSpaces));
            }
        }
        if !phab_policy::filter::can_see_application(&viewer, class, &facts).map_err(internal)? {
            return Err(PageError::PolicyDenied);
        }
        Ok(())
    }

    /// [`Self::require_application()`] of a controller whose policy
    /// exception Rust draws: an application the viewer can't see is the
    /// exception `willBeginExecution()` raises querying it, with the
    /// crumbs of `controller` (`willSendResponse()`).
    pub(crate) async fn require_application_or_reject<S: WebState>(
        &self,
        state: &S,
        class: &'static str,
        controller: impl FnOnce() -> crate::error_pages::Controller,
    ) -> Result<(), PageError> {
        match self.require_application(state, class).await {
            Err(PageError::PolicyDenied) => {
                Err(
                    crate::error_pages::application_view_rejection(state, class, controller())
                        .await,
                )
            }
            other => other,
        }
    }

    /// `PhabricatorApplication::isClassInstalledForViewer()` of each of
    /// `classes`.
    pub async fn can_see_applications<S: WebState>(
        &self,
        state: &S,
        classes: &[&str],
    ) -> Result<Vec<bool>, PageError> {
        let applications = ApplicationPolicies::from_config(state.config());
        let visible = self.can_view_applications(state, classes).await?;
        Ok(classes
            .iter()
            .zip(visible)
            .map(|(class, visible)| visible && applications.is_installed(class))
            .collect())
    }

    /// Whether the viewer passes the view policy of each of `classes`,
    /// installed or not (the policy filter of `PhabricatorApplicationQuery`).
    pub async fn can_view_applications<S: WebState>(
        &self,
        state: &S,
        classes: &[&str],
    ) -> Result<Vec<bool>, PageError> {
        can_view_applications(state, &self.user.viewer(), classes).await
    }

    /// `PhabricatorUser::validateCSRFToken()`.
    pub fn is_valid_csrf_token(&self, token: &str, now: i64) -> Result<bool, PageError> {
        Ok(csrf::is_valid_token(
            &self.csrf_secret,
            &self.csrf_key,
            token,
            now,
        )?)
    }
}

/// The value of a cookie, if the request has it.
pub(crate) fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(key, _)| *key == name)
        .map(|(_, value)| value)
}

impl<S: WebState> FromRequestParts<Arc<S>> for WebUser {
    type Rejection = PageError;

    async fn from_request_parts(parts: &mut Parts, state: &Arc<S>) -> Result<Self, PageError> {
        Self::from_headers(state.as_ref(), &parts.headers).await
    }
}

impl WebUser {
    /// The viewer of a request with these headers, with the checks
    /// `PhabricatorController::willBeginExecution()` makes of controllers
    /// which require a login.
    pub async fn from_headers<S: WebState>(
        state: &S,
        headers: &HeaderMap,
    ) -> Result<Self, PageError> {
        let token = crate::cookies::request_cookie(headers, SESSION_COOKIE)
            .filter(|token| !token.is_empty())
            .ok_or(PageError::Fallback("logged out"))?;
        let token = token.as_str();
        let config = state.config();
        let now = state.now();
        let writes = if config.is_read_only() {
            Writes::Skipped
        } else {
            Writes::Allowed
        };
        let found = match session::load_user_for_session(
            state.database(),
            config,
            SessionType::Web,
            token,
            now,
            writes,
        )
        .await?
        {
            Outcome::Done(Some(found)) => found,
            Outcome::Done(None) => return Err(PageError::Fallback("logged out")),
            Outcome::Unsupported(reason) => return Err(PageError::Fallback(reason)),
        };
        // In the order of `PhabricatorController::willBeginExecution()`.
        if found.user.is_disabled {
            return Err(PageError::Roadblock(Roadblock::Disabled));
        }
        if found.session.is_partial {
            return Err(PageError::Fallback(
                "multi-factor authentication is pending",
            ));
        }
        // `PhabricatorController::shouldRequireMultiFactorEnrollment()`.
        if config.truthy("security.require-multi-factor-auth")
            && found.user.phid.phid_type() == PhidType::USER
            && !phab_auth::user::is_enrolled_in_multi_factor(state.database(), &found.user.phid)
                .await?
        {
            return Err(PageError::Roadblock(Roadblock::NeedsMultiFactor));
        }
        // Sending another verification email needs PHP's mail (W12).
        if found.user.must_verify_email(config) {
            return Err(PageError::Fallback("the email address is not verified"));
        }
        if !found.user.is_approved {
            let text =
                phab_auth::user::load_message_text(state.database(), WAIT_FOR_APPROVAL).await?;
            let instructions = match text {
                Some(text) => Some(
                    crate::remarkup::render(
                        state,
                        &found.user.viewer(),
                        &text,
                        phab_remarkup::Mode::Html,
                    )
                    .await?,
                ),
                None => None,
            };
            return Err(PageError::Roadblock(Roadblock::NeedsApproval(instructions)));
        }
        let csrf_key = match csrf::load_key(state.database()).await? {
            Outcome::Done(key) => key,
            Outcome::Unsupported(reason) => return Err(PageError::Fallback(reason)),
        };
        let csrf_token = csrf::new_token(&found.csrf_secret, &csrf_key, now)?;
        Ok(Self {
            user: found.user,
            session: found.session,
            csrf_token,
            csrf_secret: found.csrf_secret,
            csrf_key,
            session_token: SessionToken(token.to_owned()),
            anonymous: false,
            login_next: None,
        })
    }
}

/// Whether `viewer` passes the view policy of each of `classes`, installed
/// or not (the policy filter of `PhabricatorApplicationQuery`).
pub(crate) async fn can_view_applications<S: WebState>(
    state: &S,
    viewer: &phab_policy::Viewer,
    classes: &[&str],
) -> Result<Vec<bool>, PageError> {
    let config = state.config();
    let applications = ApplicationPolicies::from_config(config);
    let subjects: Vec<_> = classes
        .iter()
        .map(|class| applications.subject(class, config.allow_public()))
        .collect();
    let subject_refs: Vec<_> = subjects.iter().collect();
    let facts = loader::load_facts(
        state.database(),
        config,
        viewer,
        &subject_refs,
        &NoExtendedObjects,
        state.now(),
    )
    .await
    .map_err(|error| PageError::Internal(Box::new(error)))?;
    classes
        .iter()
        .map(|class| {
            phab_policy::filter::can_see_application(viewer, class, &facts)
                .map_err(|error| PageError::Internal(Box::new(error)))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use axum::http::HeaderValue;

    use super::*;

    #[test]
    fn cookies_are_found_in_any_header() {
        let mut headers = HeaderMap::new();
        headers.append(header::COOKIE, HeaderValue::from_static("a=1; phsid=abc"));
        headers.append(header::COOKIE, HeaderValue::from_static("phab_ui=rust"));
        assert_eq!(cookie(&headers, "phsid"), Some("abc"));
        assert_eq!(cookie(&headers, "phab_ui"), Some("rust"));
        assert_eq!(cookie(&headers, "b"), None);
    }
}
