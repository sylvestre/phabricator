//! Why a page could not be shown, and the answers that go with it.

use askama::Template;
use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};

use crate::error_pages::ErrorPage;
use crate::response;
use crate::shell::Shell;

/// Holds the reason of a `421` answer, which nginx replays against PHP.
pub const FALLBACK_HEADER: &str = "x-phab-fallback";

/// The `421 Misdirected Request` answer which sends the request to PHP.
pub fn fallback_response(reason: &'static str) -> Response {
    let mut response = StatusCode::MISDIRECTED_REQUEST.into_response();
    response
        .headers_mut()
        .insert(FALLBACK_HEADER, HeaderValue::from_static(reason));
    response
}

/// Why a page is not shown.
#[derive(Debug)]
pub enum PageError {
    /// PHP must answer: the request needs something Rust doesn't implement.
    Fallback(&'static str),
    /// The object or page does not exist (`Aphront404Response`).
    NotFound,
    /// [`Self::NotFound`] once the controller required these resources,
    /// which PHP's 404 page links.
    NotFoundRequiring(&'static [&'static str]),
    /// The page is for administrators (`shouldRequireAdmin()`:
    /// `Aphront403Response`).
    Forbidden,
    /// The viewer may not see the object
    /// (`PhabricatorPolicyException`), for a page whose policy exception
    /// Rust doesn't explain: PHP's in the Phabricator style.
    PolicyDenied,
    /// A policy exception, with what PHP's dialog explains
    /// ([`crate::error_pages`]).
    Rejected(Box<crate::error_pages::Rejection>),
    /// A page PHP shows only to logged-in users (`shouldAllowPublic()`
    /// false), asked by a logged-out visitor of a public install:
    /// `willBeginExecution()` delegates to the login page, which
    /// [`crate::error_pages::render`] draws when Rust login is on; PHP
    /// answers otherwise.
    LoginRequired,
    /// `validateCSRF()` threw `AphrontMalformedRequestException` (the
    /// request's CSRF token isn't the viewer's): PHP's "Invalid Request
    /// (CSRF)" exception, which [`crate::error_pages::render`] draws in
    /// the Phabricator style, as the page of the controller which raised
    /// it (its crumbs), or, without one, only for Ajax requests. Whatever
    /// can't be drawn goes to PHP, which checks the token again: nothing
    /// is written either way.
    InvalidCsrf(Option<Box<crate::error_pages::Controller>>),
    /// PHP fails with an exception it doesn't handle (a query MySQL
    /// refuses, after the checks Rust made the same): its "Unhandled
    /// Exception" dialog, which [`crate::error_pages::render`] draws in
    /// the Phabricator style, as the page of the controller which raised
    /// it; whatever can't be drawn goes to PHP, which fails the same way.
    /// Nothing is written either way.
    Unhandled(Box<crate::error_pages::Unhandled>),
    /// The request is wrong; the message says how.
    BadRequest(&'static str),
    /// What the user entered can't be saved; the message says why.
    Invalid(String),
    /// The viewer must do something before using any page.
    Roadblock(Roadblock),
    /// PHP refused a write; its message is meant for the user.
    Conduit(crate::php::ConduitError),
    /// Something failed; the details are logged, not shown.
    Internal(Box<dyn std::error::Error + Send + Sync>),
}

/// What the viewer must do before using any page, as the controllers
/// `PhabricatorController::willBeginExecution()` delegates to say.
#[derive(Debug, Clone)]
pub enum Roadblock {
    /// `PhabricatorDisabledUserController`.
    Disabled,
    /// `PhabricatorAuthNeedsApprovalController`, with the instructions an
    /// administrator wrote, if any.
    NeedsApproval(Option<phab_remarkup::Markup>),
    /// `PhabricatorAuthNeedsMultiFactorController`: the install requires
    /// multi-factor authentication and the viewer has no factor.
    NeedsMultiFactor,
    /// `PhabricatorSpacesNoAccessController`: Spaces exist, and the viewer
    /// can see none of them.
    NoSpaces,
}

impl From<phab_auth::AuthError> for PageError {
    fn from(error: phab_auth::AuthError) -> Self {
        Self::Internal(Box::new(error))
    }
}

impl From<phab_core::config::ConfigError> for PageError {
    fn from(error: phab_core::config::ConfigError) -> Self {
        Self::Internal(Box::new(error))
    }
}

impl From<phab_core::hash::HashError> for PageError {
    fn from(error: phab_core::hash::HashError) -> Self {
        Self::Internal(Box::new(error))
    }
}

impl From<phab_db::DbError> for PageError {
    fn from(error: phab_db::DbError) -> Self {
        Self::Internal(Box::new(error))
    }
}

#[derive(Template)]
#[template(path = "error.html")]
struct ErrorTemplate {
    shell: Shell,
    heading: String,
    message: String,
    /// Where to go from here, and the link's label.
    action: Option<(&'static str, &'static str)>,
    /// Remarkup an administrator wrote, shown above the message.
    instructions_html: Option<phab_remarkup::Markup>,
}

impl ErrorTemplate {
    fn instructions(&self) -> Option<&str> {
        self.instructions_html
            .as_ref()
            .map(|markup| std::str::from_utf8(markup.as_bytes()).unwrap_or_default())
    }
}

/// An error page in the modern style: `heading` and `message` (text,
/// escaped by the template) with a link home, answered with `status`.
pub(crate) fn modern_error_page(status: StatusCode, heading: String, message: String) -> Response {
    let page = ErrorTemplate {
        shell: Shell::bare(&heading),
        heading,
        message,
        action: Some(("/", "Return home")),
        instructions_html: None,
    };
    response::render(status, &page)
}

impl IntoResponse for PageError {
    #[expect(
        clippy::too_many_lines,
        reason = "one arm per error, with the page each answers"
    )]
    fn into_response(self) -> Response {
        let mut action = Some(("/", "Return home"));
        let mut instructions_html = None;
        // The page the Phabricator style draws instead
        // ([`crate::error_pages::render`]).
        let mut error_page = None;
        // A heading which isn't static (a policy exception's title).
        let mut title = None;
        let (status, heading, message) = match self {
            Self::Fallback(reason) => return fallback_response(reason),
            // PHP's answer, or PHP itself: never the handler's.
            Self::InvalidCsrf(controller) => {
                let mut response = fallback_response("invalid CSRF tokens");
                response
                    .extensions_mut()
                    .insert(ErrorPage::InvalidCsrf(controller.map(std::sync::Arc::from)));
                return response;
            }
            Self::Unhandled(exception) => {
                let mut response = fallback_response("PHP's unhandled exceptions");
                response
                    .extensions_mut()
                    .insert(ErrorPage::Unhandled(std::sync::Arc::from(exception)));
                return response;
            }
            Self::NotFound | Self::NotFoundRequiring(_) => {
                error_page = Some(ErrorPage::NotFound(match self {
                    Self::NotFoundRequiring(resources) => resources,
                    _ => &[],
                }));
                (
                    StatusCode::NOT_FOUND,
                    "404 Not Found",
                    "The page you requested was not found.".to_owned(),
                )
            }
            Self::Forbidden => {
                error_page = Some(ErrorPage::Forbidden);
                (
                    StatusCode::FORBIDDEN,
                    "403 Forbidden",
                    "You do not have privileges to access the requested page.".to_owned(),
                )
            }
            // PHP explains which policy stops the viewer, in a dialog named
            // after the object ("You Shall Not Pass: …"); the modern style
            // says it shortly.
            Self::PolicyDenied => {
                // A logged-out visitor's is the login page; PHP's
                // otherwise, in the Phabricator style.
                error_page = Some(ErrorPage::Denied);
                (
                    StatusCode::FORBIDDEN,
                    "Access Denied",
                    "You do not have permission to see this page.".to_owned(),
                )
            }
            Self::LoginRequired => {
                let mut response = fallback_response("logged out");
                response.extensions_mut().insert(ErrorPage::LoginRequired);
                return response;
            }
            Self::Rejected(rejection) => {
                let message = rejection.reason.clone();
                title = Some(rejection.title.clone());
                error_page = Some(ErrorPage::Rejected(std::sync::Arc::from(rejection)));
                (StatusCode::FORBIDDEN, "Access Denied", message)
            }
            Self::Roadblock(Roadblock::NeedsMultiFactor) => {
                action = Some(("/auth/enroll/", "Add Multi-Factor Auth"));
                (
                    StatusCode::FORBIDDEN,
                    "Add Multi-Factor Auth",
                    "Before you can use Phabricator, you need to add multi-factor \
                     authentication to your account."
                        .to_owned(),
                )
            }
            Self::Roadblock(Roadblock::Disabled) => {
                action = Some(("/logout/", "Okay"));
                (
                    StatusCode::FORBIDDEN,
                    "Account Disabled",
                    "Your account has been disabled.".to_owned(),
                )
            }
            Self::Roadblock(Roadblock::NeedsApproval(instructions)) => {
                action = None;
                instructions_html = instructions;
                (
                    StatusCode::FORBIDDEN,
                    "Wait for Approval",
                    "Your account has been created, but needs to be approved by an \
                     administrator. You'll receive an email once your account is approved."
                        .to_owned(),
                )
            }
            Self::Roadblock(Roadblock::NoSpaces) => {
                action = None;
                (
                    StatusCode::FORBIDDEN,
                    "No Access to Spaces",
                    "This install uses spaces to organize objects, but your account does \
                 not have access to any spaces. Ask someone to add you to a space."
                        .to_owned(),
                )
            }
            Self::Invalid(message) => (StatusCode::BAD_REQUEST, "Unable to Save", message),
            Self::BadRequest(message) => {
                (StatusCode::BAD_REQUEST, "Bad Request", message.to_owned())
            }
            Self::Conduit(crate::php::ConduitError::Method { info, .. }) => {
                (StatusCode::BAD_REQUEST, "Unable to Save", info)
            }
            // 503 and not 502 or 504, which nginx would replay against PHP
            // and show PHP's 404 instead of this page.
            Self::Conduit(crate::php::ConduitError::Transport(error)) if error.is_timeout() => {
                tracing::error!(%error, "write through PHP timed out");
                (
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Unable to Save",
                    "Phabricator took too long to answer, and the change may have been \
                     saved: reload the revision before trying again."
                        .to_owned(),
                )
            }
            Self::Conduit(error) => {
                tracing::error!(%error, "write through PHP failed");
                (
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Unable to Save",
                    "Phabricator could not be reached; try again.".to_owned(),
                )
            }
            Self::Internal(error) => {
                tracing::error!(%error, "page failed");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Unhandled Exception",
                    "Something went wrong while building this page.".to_owned(),
                )
            }
        };
        let heading = title.unwrap_or_else(|| heading.to_owned());
        let page = ErrorTemplate {
            shell: Shell::bare(&heading),
            heading,
            message,
            action,
            instructions_html,
        };
        let mut response = response::render(status, &page);
        if let Some(error_page) = error_page {
            response.extensions_mut().insert(error_page);
        }
        response
    }
}
