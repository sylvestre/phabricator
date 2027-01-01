//! PHP's error pages in the Phabricator style: the 404 page
//! (`Aphront404Response`) and the policy exception's dialog ("You Shall Not
//! Pass", `PhabricatorPolicyRequestExceptionHandler`), drawn for the pages
//! whose handler answered [`PageError::NotFound`] or
//! [`PageError::Rejected`].
//!
//! The handlers' errors can't load the chrome (the viewer's menus and
//! notification counts), so they leave an [`ErrorPage`] in their answer,
//! and [`render`], a middleware between the handlers and
//! [`crate::style::resolve`], draws it. The service puts its state in the
//! requests' extensions (`axum::Extension<Arc<S>>`) for it; without it,
//! and for what the Phabricator style doesn't answer, the page goes to PHP
//! as before.
//!
//! Page loads and form posts (`application/x-www-form-urlencoded`; with a
//! valid CSRF token when they post `__form__`) get PHP's pages, Ajax and
//! workflow requests too: PHP's 404 and 403 are pages whatever the request
//! (in the metadata block the request names), and its policy exception is
//! a dialog, which a workflow request gets as `{"dialog": ...}`. Quicksand
//! requests, printable pages, other bodies and the policy exceptions of
//! Ajax requests without a workflow (an Ajax error) stay with PHP.

use std::fmt::Write as _;
use std::sync::Arc;

use axum::extract::Request;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use phab_core::php;

use crate::diff_html::escape;
use crate::error::PageError;
use crate::phui::Resources;
use crate::phui::page::{self, Application, Chrome};
use crate::phui::views::{Crumb, Dialog, LazyHtml};
use crate::state::WebState;
use crate::style::Style;
use crate::viewer::WebUser;

/// The page of a handler's error, which [`render`] draws.
#[derive(Debug, Clone)]
pub(crate) enum ErrorPage {
    /// `Aphront404Response`, after the controller required these
    /// resources.
    NotFound(&'static [&'static str]),
    /// `Aphront403Response`, of the pages for administrators.
    Forbidden,
    /// A policy exception, as `PhabricatorPolicyRequestExceptionHandler`
    /// shows it.
    Rejected(Arc<Rejection>),
    /// `validateCSRF()`'s `AphrontMalformedRequestException`, raised by
    /// this controller (none when the handler doesn't say: only Ajax
    /// requests are drawn then).
    InvalidCsrf(Option<Arc<Controller>>),
    /// An exception PHP doesn't handle, raised in this controller.
    Unhandled(Arc<Unhandled>),
    /// A policy exception Rust doesn't explain ([`PageError::PolicyDenied`]):
    /// the login page of a logged-out visitor, PHP's dialog otherwise.
    Denied,
    /// [`PageError::LoginRequired`]: the login page `willBeginExecution()`
    /// delegates to.
    LoginRequired,
}

/// Marks the answer of an [`Unhandled`] exception a page's controller
/// raised: PHP checks the CSRF token of form posts only (`isFormPost()`), so
/// the exception's page is drawn whatever the token.
#[derive(Debug, Clone, Copy)]
pub(crate) struct RaisedOnPage;

/// The answer of a public page whose controller raised an [`Unhandled`]
/// exception on a request without a body (no form post, so no token
/// checked): [`RaisedOnPage`], and [`ShownToVisitors`] (PHP draws the same
/// exception page for a logged-out visitor of a public install, in the
/// logged-out chrome). Requests with a body keep the token check, and
/// visitors' get PHP's page.
pub(crate) fn raised_on_public_page(
    result: Result<Response, PageError>,
    has_body: bool,
) -> Result<Response, PageError> {
    match result {
        Err(error @ PageError::Unhandled(_)) if !has_body => {
            let mut response = error.into_response();
            response.extensions_mut().insert(RaisedOnPage);
            response.extensions_mut().insert(ShownToVisitors);
            Ok(response)
        }
        other => other,
    }
}

/// Marks the 404 or unhandled exception of a public page whose page PHP
/// shows a logged-out visitor of a public install as it shows users
/// (checked page by page): [`render()`] draws it for the visitor too, with
/// the logged-out chrome. Without it, the visitor's error pages are PHP's.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ShownToVisitors;

/// The answer of a handler whose 404 and unhandled exceptions are
/// [`ShownToVisitors`].
pub(crate) fn shown_to_visitors(
    result: Result<Response, PageError>,
) -> Result<Response, PageError> {
    let mut response = match result {
        Ok(response) => response,
        Err(
            error @ (PageError::NotFound
            | PageError::NotFoundRequiring(_)
            | PageError::Unhandled(_)),
        ) => error.into_response(),
        Err(error) => return Err(error),
    };
    if matches!(
        response.extensions().get::<ErrorPage>(),
        Some(ErrorPage::NotFound(_) | ErrorPage::Unhandled(_))
    ) {
        response.extensions_mut().insert(ShownToVisitors);
    }
    Ok(response)
}

/// An exception PHP doesn't handle (`PhabricatorDefaultRequestExceptionHandler`
/// and `PhabricatorAjaxRequestExceptionHandler`): its class, its message
/// and the controller which raised it.
#[derive(Debug, Clone)]
pub struct Unhandled {
    pub(crate) class: &'static str,
    pub(crate) message: String,
    pub(crate) controller: Controller,
    /// The node IDs (`celerity_generate_unique_node_id()`) the controller
    /// made before it raised the exception, which the page's IDs follow.
    pub(crate) node_ids: usize,
    /// The metadata (`data-meta`) the controller added before it raised
    /// the exception (the hovercards of texts it rendered), which the
    /// dialog's follow. Only workflow requests draw them.
    pub(crate) metadata: Vec<serde_json::Value>,
}

impl Unhandled {
    /// The exception `class` with `message`, raised by `controller`
    /// before it made node IDs or metadata.
    pub(crate) fn raised(class: &'static str, message: &str, controller: Controller) -> PageError {
        PageError::Unhandled(Box::new(Self {
            class,
            message: message.to_owned(),
            controller,
            node_ids: 0,
            metadata: Vec::new(),
        }))
    }

    /// `AphrontQueryException` of a `NOT NULL` column saved as null
    /// (MySQL's error 1048, in strict mode), as `controller` raises it.
    pub(crate) fn null_column(column: &str, controller: Controller) -> PageError {
        PageError::Unhandled(Box::new(Self {
            class: "AphrontQueryException",
            message: format!("#1048: Column '{column}' cannot be null"),
            controller,
            node_ids: 0,
            metadata: Vec::new(),
        }))
    }
}

/// The `Error` of the picture forms (`isTransformableImage()` called on
/// the null their file query returns) for a posted `phid` which names no
/// file: `None` when it isn't truthy (PHP reads it otherwise) or a file
/// has the PHID (whether the viewer sees it is left to PHP).
pub(crate) async fn missing_picture_file<S: WebState>(
    state: &S,
    phid: &str,
    controller: impl FnOnce() -> Controller,
) -> Result<Option<PageError>, PageError> {
    if !php::is_truthy_str(phid) {
        return Ok(None);
    }
    let database = state.database();
    let sql = format!(
        "SELECT 1 FROM {} WHERE phid = ?",
        database.table("file", "file")
    );
    let exists = phab_db::sqlx::query(&sql)
        .bind(phid)
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?
        .is_some();
    if exists {
        return Ok(None);
    }
    Ok(Some(PageError::Unhandled(Box::new(Unhandled {
        class: "Error",
        message: "Call to a member function isTransformableImage() on null".to_owned(),
        controller: controller(),
        node_ids: 0,
        metadata: Vec::new(),
    }))))
}

/// A `PhabricatorPolicyException` raised by `rejectObject()`, with what
/// its dialog shows, and the controller which raised it
/// (`PhabricatorController::willSendResponse()` adds its crumbs).
#[derive(Debug, Clone)]
pub struct Rejection {
    /// `getTitle()`: "You Shall Not Pass: <object>", as text.
    pub(crate) title: String,
    /// `getRejection()`: `describeCapabilityRejection()`, as text.
    pub(crate) reason: String,
    /// `getCapabilityName()`, as text; none for an object in a space the
    /// viewer can't see (`rejectObjectFromSpace()`), whose dialog has no
    /// list.
    pub(crate) capability_name: Option<String>,
    /// `getMoreInfo()`: the policy's explanation, a custom policy's rules
    /// and the special rules, as HTML.
    pub(crate) details: [String; 3],
    /// The rules of a custom policy the viewer may see explained, which
    /// render with the dialog (`PhabricatorPolicyRulesView`), in place of
    /// the second detail.
    pub(crate) rules: Option<Arc<crate::system::policy::RulesView>>,
    /// The controller's application, as the chrome of its dialogs (no
    /// name in the title), and `buildApplicationCrumbs()`.
    pub(crate) application: &'static Application,
    pub(crate) crumbs: Vec<Crumb>,
    /// Whether those crumbs have a border (`setBorder(true)`).
    pub(crate) crumbs_border: bool,
    /// The resources the controller required before raising it.
    pub(crate) required: &'static [&'static str],
    /// `getMessage()`: the text `PhabricatorAjaxRequestExceptionHandler`
    /// sends an Ajax request without a workflow; none where Rust doesn't
    /// write it (that answer is PHP's).
    pub(crate) message: Option<String>,
}

/// `rejectObject()`'s message: `[title] (capability) rejection // details`,
/// the details (the policy's explanation and the special rules, as text)
/// without the empty ones, joined by spaces.
fn exception_message(title: &str, capability_name: &str, reason: &str, texts: &[&str]) -> String {
    let details: Vec<&str> = texts
        .iter()
        .copied()
        .filter(|text| !text.is_empty())
        .collect();
    format!(
        "[{title}] ({capability_name}) {reason} // {}",
        details.join(" ")
    )
}

/// A page of no application (`PhabricatorStandardPageView` without a
/// controller): the 404 page's.
const NO_APPLICATION: Application = Application {
    class: "",
    name: "",
    icon: "",
    glyph: "",
    searchable: false,
    help: &[],
};

/// The controller of a policy exception: its application (as the chrome
/// of its dialogs) and the crumbs of `buildApplicationCrumbs()`.
#[derive(Debug, Clone)]
pub struct Controller {
    pub(crate) application: &'static Application,
    pub(crate) crumbs: Vec<Crumb>,
    /// The resources it requires before loading its object.
    pub(crate) required: &'static [&'static str],
    /// The actions of its crumbs (`addAction()`), which its pages show:
    /// only drawn with an invalid CSRF token's exception.
    pub(crate) crumb_actions: Vec<crate::phui::views::CrumbAction>,
    /// Whether its crumbs have a border (`setBorder(true)`).
    pub(crate) crumbs_border: bool,
}

impl Controller {
    /// A controller whose crumbs are its application's: its name and icon,
    /// linking to `uri`.
    pub(crate) fn new(application: &'static Application, uri: &str) -> Self {
        Self {
            application,
            crumbs: vec![Crumb {
                name: application_name(application).to_owned(),
                href: Some(uri.to_owned()),
                icon: Some(application.icon.to_owned()),
            }],
            required: &[],
            crumb_actions: Vec::new(),
            crumbs_border: false,
        }
    }

    /// The controller, whose crumbs have a border (`setBorder(true)`).
    pub(crate) fn with_border(mut self) -> Self {
        self.crumbs_border = true;
        self
    }

    /// The controller, whose crumbs have the action `action`.
    pub(crate) fn with_action(mut self, action: crate::phui::views::CrumbAction) -> Self {
        self.crumb_actions.push(action);
        self
    }

    /// The controller, which required `resources` before loading its
    /// object.
    pub(crate) fn requiring(mut self, resources: &'static [&'static str]) -> Self {
        self.required = resources;
        self
    }

    /// The controller with another text crumb after its application's.
    pub(crate) fn with_crumb(mut self, name: &str, href: Option<&str>) -> Self {
        self.crumbs.push(Crumb {
            name: name.to_owned(),
            href: href.map(str::to_owned),
            icon: None,
        });
        self
    }
}

/// The name of an application whose chrome names none (a dialog's).
fn application_name(application: &Application) -> &'static str {
    match application.class {
        "PhabricatorDifferentialApplication" => "Differential",
        "PhabricatorProjectApplication" => "Projects",
        "PhabricatorHeraldApplication" => "Herald",
        "PhabricatorSubscriptionsApplication" => "Subscriptions",
        "PhabricatorTransactionsApplication" => "Transactions",
        "PhabricatorSearchApplication" => "Search",
        "PhabricatorPolicyApplication" => "Policy",
        "PhabricatorFilesApplication" => "Files",
        "PhabricatorDashboardApplication" => "Dashboards",
        "PhabricatorHarbormasterApplication" => "Harbormaster",
        "PhabricatorDiffusionApplication" => "Diffusion",
        "PhabricatorPeopleApplication" => "People",
        "PhabricatorSettingsApplication" => "Settings",
        "PhabricatorConduitApplication" => "Conduit",
        "PhabricatorAuthApplication" => "Auth",
        "PhabricatorSpacesApplication" => "Spaces",
        "PhabricatorMetaMTAApplication" => "Mail",
        "PhabricatorApplicationsApplication" => "Applications",
        _ => application.name,
    }
}

/// What PHP's policy explanations call a policy
/// (`PhabricatorPolicy::getOpaquePolicyExplanation()`), as text, or `None`
/// for the policies Rust doesn't explain (object policies, invalid ones).
/// `user_full_name` gives the full name of a user's handle.
pub(crate) fn opaque_explanation(
    policy: &str,
    user_full_name: impl FnOnce(&str) -> Option<String>,
) -> Option<String> {
    Some(match policy {
        "public" => "This object is public and can be viewed by anyone, even if they do not have \
                     an account on this server."
            .to_owned(),
        "users" => "Logged in users can take this action.".to_owned(),
        "admin" => "Administrators can take this action.".to_owned(),
        "no-one" => "By default, no one can take this action.".to_owned(),
        other if other.starts_with("PHID-PROJ-") => {
            "Members of a particular project can take this action. (You can not see this \
             object, so the name of this project is restricted.)"
                .to_owned()
        }
        other if other.starts_with("PHID-USER-") => {
            format!("{} can take this action.", user_full_name(other)?)
        }
        other if other.starts_with("PHID-PLCY-") => {
            "This object has a custom policy controlling who can take this action.".to_owned()
        }
        // A commit whose repository the viewer can't see, which isn't
        // attached to it.
        "" => "This object has an unknown or invalid policy setting (\"\").".to_owned(),
        _ => return None,
    })
}

/// The policy exception of an object the viewer can't see
/// (`rejectObject()` for `CAN_VIEW`): titled after its restricted handle
/// ("Restricted <type>"), with the opaque explanation of its view policy
/// and its special rules (`describeAutomaticCapability()`, as HTML, one
/// list item). For objects without a space (`PhabricatorSpacesInterface`):
/// see [`view_rejection_in_space()`] for the others.
pub(crate) async fn view_rejection<S: WebState>(
    state: &S,
    type_name: &str,
    view_policy: &str,
    special_rules: &[&str],
    controller: Controller,
) -> PageError {
    let object_name = format!("Restricted {type_name}");
    view_rejection_named(state, &object_name, view_policy, special_rules, controller).await
}

/// [`view_rejection()`] of an object whose handle has another name: an
/// object without a PHID gets `PHID-VOID`'s, "Unknown Object (VOID)".
pub(crate) async fn view_rejection_named<S: WebState>(
    state: &S,
    object_name: &str,
    view_policy: &str,
    special_rules: &[&str],
    controller: Controller,
) -> PageError {
    match view_rejection_of(state, object_name, view_policy, special_rules, controller).await {
        Ok(rejection) => PageError::Rejected(Box::new(rejection)),
        Err(error) => error,
    }
}

async fn view_rejection_of<S: WebState>(
    state: &S,
    object_name: &str,
    view_policy: &str,
    special_rules: &[&str],
    controller: Controller,
) -> Result<Rejection, PageError> {
    let full_name = match view_policy.strip_prefix("PHID-USER-") {
        Some(_) => user_full_name(state, view_policy).await?,
        None => None,
    };
    let explanation = opaque_explanation(view_policy, |_| full_name)
        .ok_or(PageError::Fallback("policy exceptions of unusual policies"))?;
    let title = format!("{}: {object_name}", access_denied(state));
    let reason = "You do not have permission to view this object.";
    let mut texts = vec![explanation.as_str()];
    texts.extend_from_slice(special_rules);
    let message = exception_message(&title, "Can View", reason, &texts);
    Ok(Rejection {
        title,
        reason: reason.to_owned(),
        capability_name: Some("Can View".to_owned()),
        details: [
            escape(&explanation),
            String::new(),
            special_rules.iter().map(|rule| escape(rule)).collect(),
        ],
        rules: None,
        application: controller.application,
        crumbs: controller.crumbs,
            crumbs_border: controller.crumbs_border,
        required: controller.required,
        message: Some(message),
    })
}

/// [`view_rejection()`] of an object in `space` (a project or a
/// repository, `PhabricatorSpacesInterface`), which the policy filter
/// rejects for its space first when the viewer can't see it
/// (`canViewerSeeObjectsInSpace()`, `rejectObjectFromSpace()`): a dialog
/// with the rejection alone, titled with the object's handle, which the
/// handle query (raising no exception) can't load from the space:
/// "Unknown Object (<type>)" (`buildSpacesWhereClause()`).
pub(crate) async fn view_rejection_in_space<S: WebState>(
    state: &S,
    viewer: &phab_policy::Viewer,
    space: Option<&phab_core::Phid>,
    (type_name, view_policy): (&str, &str),
    special_rules: &[&str],
    controller: Controller,
) -> PageError {
    let object_name = format!("Restricted {type_name}");
    let facts = match phab_policy::loader::load_facts(
        state.database(),
        state.config(),
        viewer,
        &[],
        &phab_policy::loader::NoExtendedObjects,
        state.now(),
    )
    .await
    {
        Ok(facts) => facts,
        Err(error) => return PageError::Internal(Box::new(error)),
    };
    match phab_policy::filter::can_see_space(viewer, space, &facts) {
        Ok(true) => {
            view_rejection_named(state, &object_name, view_policy, special_rules, controller).await
        }
        Ok(false) => PageError::Rejected(Box::new(Rejection {
            title: format!("{}: Unknown Object ({type_name})", access_denied(state)),
            reason: "This object is in a space you do not have permission to access.".to_owned(),
            capability_name: None,
            details: [String::new(), String::new(), String::new()],
            rules: None,
            application: controller.application,
            crumbs: controller.crumbs,
            crumbs_border: controller.crumbs_border,
            required: controller.required,
            message: None,
        })),
        Err(error) => PageError::Internal(Box::new(error)),
    }
}

/// The policy exception of an object the viewer sees but can't edit
/// (`rejectObject()` for `CAN_EDIT`): titled after its handle's object
/// name, with the explanation of its edit policy, which names its
/// project or user (`getPolicyExplanation()`), and its special rules
/// (`describeAutomaticCapability()`, as text, one list item), with a
/// custom policy's rules. The objects it rejects have no space.
pub(crate) async fn edit_rejection<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (object_name, edit_policy): (&str, &str),
    special_rules: &[&str],
    controller: Controller,
) -> PageError {
    capability_rejection(
        state,
        viewer,
        (object_name, edit_policy),
        ("edit", "Can Edit"),
        special_rules,
        controller,
    )
    .await
}

/// [`edit_rejection()`] of another capability: its verb (`join`) and its
/// name (`Can Join`).
pub(crate) async fn capability_rejection<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (object_name, edit_policy): (&str, &str),
    (verb, capability_name): (&str, &str),
    special_rules: &[&str],
    controller: Controller,
) -> PageError {
    let rejected = async {
        let policy = if edit_policy.is_empty() {
            "users".to_owned()
        } else {
            edit_policy.to_owned()
        };
        let (explanation, rules) = explanation(state, viewer, &policy).await?;
        let title = format!("{}: {object_name}", access_denied(state));
        let reason = format!("You do not have permission to {verb} this object.");
        let mut texts = vec![explanation.as_str()];
        texts.extend_from_slice(special_rules);
        let message = exception_message(&title, capability_name, &reason, &texts);
        Ok(Rejection {
            title,
            reason,
            capability_name: Some(capability_name.to_owned()),
            details: [
                escape(&explanation),
                String::new(),
                special_rules.iter().map(|rule| escape(rule)).collect(),
            ],
            rules,
            application: controller.application,
            crumbs: controller.crumbs,
            crumbs_border: controller.crumbs_border,
            required: controller.required,
            message: Some(message),
        })
    };
    match rejected.await {
        Ok(rejection) => PageError::Rejected(Box::new(rejection)),
        Err(error) => error,
    }
}

/// A capability of an application the viewer lacks
/// (`requireApplicationCapability()`): the policy exception of the
/// application, which the viewer sees, so the explanation names the
/// policy's project or user (`getPolicyExplanation()`); applications have
/// no special rules. `capability` is the capability's key and default
/// policy, `texts` its `getCapabilityName()` and
/// `describeCapabilityRejection()`. A custom policy's rules follow its
/// explanation. Applications have no space.
pub(crate) async fn application_rejection<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (class, name): (&str, &str),
    capability: (&'static str, &'static str),
    (capability_name, rejection): (&str, &str),
    controller: Controller,
) -> PageError {
    let rejected = async {
        let applications = phab_policy::ApplicationPolicies::from_config(state.config());
        let policy = applications
            .custom_policy(class, phab_policy::Capability(capability.0), capability.1)
            .to_owned();
        let (explanation, rules) = explanation(state, viewer, &policy).await?;
        let title = format!("{}: {name}", access_denied(state));
        let message = exception_message(&title, capability_name, rejection, &[&explanation]);
        Ok(Rejection {
            title,
            reason: rejection.to_owned(),
            capability_name: Some(capability_name.to_owned()),
            details: [escape(&explanation), String::new(), String::new()],
            rules,
            application: controller.application,
            crumbs: controller.crumbs,
            crumbs_border: controller.crumbs_border,
            required: controller.required,
            message: Some(message),
        })
    };
    match rejected.await {
        Ok(rejection) => PageError::Rejected(Box::new(rejection)),
        Err(error) => error,
    }
}

/// The policy exception of an application the viewer can't see
/// (`PhabricatorApplicationQuery::executeOne()` in
/// `willBeginExecution()`): the view capability of its restricted handle,
/// with the opaque explanation of its view policy (`getPolicy()`), and no
/// special rules.
pub(crate) async fn application_view_rejection<S: WebState>(
    state: &S,
    class: &str,
    controller: Controller,
) -> PageError {
    let config = state.config();
    let applications = phab_policy::ApplicationPolicies::from_config(config);
    let policy = applications
        .policy(class, phab_policy::Capability::VIEW, config.allow_public())
        .to_owned();
    view_rejection_named(state, "Restricted Application", &policy, &[], controller).await
}

/// `PhabricatorPolicy::getPolicyExplanation()` of a policy the viewer may
/// see explained: its project's handle (`Restricted Project` when the
/// viewer can't see it) or user's full name; and the rules of a custom
/// policy, which `rejectObject()` lists after it
/// (`PhabricatorPolicyRulesView`).
async fn explanation<S: WebState>(
    state: &S,
    viewer: &WebUser,
    policy: &str,
) -> Result<(String, Option<Arc<crate::system::policy::RulesView>>), PageError> {
    if policy.starts_with("PHID-USER-") {
        let full_name = user_full_name(state, policy).await?;
        let explanation = opaque_explanation(policy, |_| full_name)
            .ok_or(PageError::Fallback("policy exceptions of unusual policies"))?;
        return Ok((explanation, None));
    }
    if policy.starts_with("PHID-PROJ-") {
        let phid = phab_core::Phid::new(policy);
        let scope = crate::harbormaster::Scope::new(state, viewer);
        let handles =
            crate::harbormaster::load_handles(state, &scope, std::slice::from_ref(&phid)).await?;
        let handle = crate::harbormaster::handle(&handles, &phid);
        let explanation = format!(
            "Members of the project \"{}\" can take this action.",
            handle.full_name
        );
        return Ok((explanation, None));
    }
    if policy.starts_with("PHID-PLCY-") {
        let (rules, default_action) = crate::system::policy::load_custom(state, policy)
            .await?
            .ok_or(PageError::Fallback("custom policies which don't exist"))?;
        let view =
            crate::system::policy::RulesView::load(state, viewer, &rules, &default_action).await?;
        let explanation =
            "This object has a custom policy controlling who can take this action.".to_owned();
        return Ok((explanation, Some(Arc::new(view))));
    }
    let explanation = opaque_explanation(policy, |_| None)
        .ok_or(PageError::Fallback("policy exceptions of unusual policies"))?;
    Ok((explanation, None))
}

/// "You Shall Not Pass", or "Access Denied" with
/// `phabricator.serious-business` (`renderAccessDenied()`).
pub(crate) fn access_denied<S: WebState>(state: &S) -> &'static str {
    let serious = state
        .config()
        .value("phabricator.serious-business")
        .is_some_and(php::is_truthy);
    if serious {
        "Access Denied"
    } else {
        "You Shall Not Pass"
    }
}

/// The full name of a user's handle ("name (Real Name)"), or `None` for
/// no such user.
async fn user_full_name<S: WebState>(state: &S, phid: &str) -> Result<Option<String>, PageError> {
    let users =
        phab_auth::user::load_users_by_phid(state.database(), &[phab_core::Phid::new(phid)])
            .await?;
    Ok(users.first().map(|user| {
        if user.real_name.is_empty() {
            user.user_name.clone()
        } else {
            format!("{} ({})", user.user_name, user.real_name)
        }
    }))
}

/// The largest form body [`render`] reads to find PHP's magic parameters
/// (the service's own limit).
const MAX_FORM_BYTES: usize = 32 * 1024 * 1024;

/// How PHP answers the error of a request (`AphrontRequest`'s magic
/// parameters, of the query and of a form's body).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RequestKind {
    /// A page load, or a form post without `__ajax__`: the error's page.
    Page,
    /// `isAjax()` (with `__wflow__`, a `JX.Workflow` request): the 404 and
    /// 403 pages are `AphrontHTMLResponse`s, the same pages as for a page
    /// load, in the metadata block `__metablock__` names; a policy
    /// exception's dialog is an `AphrontDialogResponse`, which
    /// `willSendResponse()` turns into `{"dialog": ...}`, and which only
    /// workflow requests get (`PhabricatorAjaxRequestExceptionHandler`
    /// answers the others first).
    Ajax { workflow: bool },
}

/// What [`render`] knows of a request before its handler consumes it.
enum Read {
    /// A page load or a form post, its parameters read.
    Request(Box<crate::login::request::LoginRequest>),
    /// A request whose error page the Phabricator style leaves to PHP.
    Unsupported,
}

/// Reads the request [`render`] may draw an error page for, before its
/// handler consumes it, and gives it back; or, when its body can't be
/// read, why PHP answers it (nothing was written).
async fn read_request(request: Request) -> Result<(Request, Read), &'static str> {
    let new = |parts: &axum::http::request::Parts, body: &axum::body::Bytes| {
        Read::Request(Box::new(crate::login::request::LoginRequest::new(
            parts.method.clone(),
            parts.uri.clone(),
            parts.headers.clone(),
            body,
        )))
    };
    if matches!(*request.method(), Method::GET | Method::HEAD) {
        let (parts, body) = request.into_parts();
        let read = new(&parts, &axum::body::Bytes::new());
        return Ok((Request::from_parts(parts, body), read));
    }
    let is_form = request
        .headers()
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("application/x-www-form-urlencoded"));
    if *request.method() != Method::POST || !is_form {
        return Ok((request, Read::Unsupported));
    }
    let (parts, body) = request.into_parts();
    let Ok(body) = axum::body::to_bytes(body, MAX_FORM_BYTES).await else {
        return Err("form bodies Rust can't read");
    };
    let read = new(&parts, &body);
    Ok((
        Request::from_parts(parts, axum::body::Body::from(body)),
        read,
    ))
}

/// The kind of a request ([`RequestKind`]), or why PHP answers it.
fn request_kind(form: &crate::login::request::LoginRequest) -> Result<RequestKind, &'static str> {
    if crate::workflow::is_quicksand(form) {
        return Err("Quicksand requests");
    }
    if form.exists("__print__") || form.exists("__aural__") {
        return Err("printable and aural pages");
    }
    if crate::workflow::is_ajax(form) {
        return Ok(RequestKind::Ajax {
            workflow: form.exists("__wflow__"),
        });
    }
    Ok(RequestKind::Page)
}

/// The kind of answer [`render()`] draws for a logged-out visitor: a
/// page load's error page, or the 404 page or the unhandled exception a
/// page raised (its Ajax error, or its dialog in a workflow) of an Ajax
/// post, as PHP draws them for users too.
fn visitor_kind(
    kind: Option<RequestKind>,
    method: &Method,
    error_page: &ErrorPage,
    on_page: bool,
) -> Option<RequestKind> {
    match kind? {
        RequestKind::Page if matches!(*method, Method::GET | Method::HEAD) => {
            Some(RequestKind::Page)
        }
        kind @ RequestKind::Ajax { .. } if *method == Method::POST => match error_page {
            ErrorPage::NotFound(_) => Some(kind),
            ErrorPage::Unhandled(_) if on_page => Some(kind),
            _ => None,
        },
        _ => None,
    }
}

/// Draws the error pages of the Phabricator style; see the module.
///
/// A form's body is read here, before the handler, for the magic
/// parameters which decide the answer's kind ([`draw_for()`] checks its
/// CSRF token).
pub(crate) async fn render<S: WebState>(request: Request, next: Next) -> Response {
    let state = request.extensions().get::<Arc<S>>().cloned();
    let style = request
        .extensions()
        .get::<Style>()
        .copied()
        .unwrap_or_default();
    let headers = request.headers().clone();
    let (method, uri) = (request.method().clone(), request.uri().clone());
    let pending = request
        .extensions()
        .get::<crate::viewer::PendingAnonymousSession>()
        .cloned();
    let (request, read) = match &state {
        Some(_) => match read_request(request).await {
            Ok(read) => read,
            Err(reason) => return crate::fallback_response(reason),
        },
        None => (request, Read::Unsupported),
    };
    let response = next.run(request).await;
    let Some(error_page) = response.extensions().get::<ErrorPage>().cloned() else {
        return response;
    };
    if style == Style::Modern {
        return match (state, read) {
            (Some(state), Read::Request(request)) => {
                modern(state.as_ref(), &headers, &error_page, &request, response).await
            }
            _ => response,
        };
    }
    // The modern error page, which `resolve()` hands to PHP in the
    // Phabricator style.
    let Some(state) = state else {
        return response;
    };
    let Read::Request(request) = read else {
        return response;
    };
    let on_page = response.extensions().get::<RaisedOnPage>().is_some();
    let mut drawn = draw_for(state.as_ref(), &headers, (&error_page, on_page), &request).await;
    // A logged-out visitor of a public install, on a page whose 404 or
    // unhandled exception PHP shows visitors as users ([`ShownToVisitors`]):
    // a page load, or the Ajax post of a handler which serves visitors'
    // Ajax posts (changesets): the 404 page in the request's metadata
    // block, or the Ajax error of an exception the controller raised
    // whatever the token, which names neither the viewer nor the session.
    if let Some(kind) = visitor_kind(request_kind(&request).ok(), &method, &error_page, on_page)
        && matches!(drawn, Err(PageError::Fallback("logged out")))
        && response.extensions().get::<ShownToVisitors>().is_some()
        && state.config().allow_public()
    {
        drawn = draw_for_visitor(
            state.as_ref(),
            (&method, &uri, &headers),
            pending.as_ref(),
            (&error_page, on_page, kind),
            &request,
        )
        .await;
    }
    // A logged-out visitor's Ajax request: the "Login Required" dialog.
    if matches!(drawn, Err(PageError::Fallback("logged out"))) {
        drawn = visitor_ajax_login(
            state.as_ref(),
            (&method, &uri, &headers),
            pending.as_ref(),
            &error_page,
            &request,
        )
        .await;
    }
    // A logged-out visitor of a public install gets the login page for an
    // object they can't see (`PhabricatorPolicyRequestExceptionHandler`),
    // when Rust login is on; PHP answers the others.
    // So does a page PHP shows only to users, the login page being
    // delegated to then (`next_uri` is the page's).
    let login = match &error_page {
        ErrorPage::Rejected(rejection) => Some((rejection.required, false)),
        ErrorPage::Denied => Some((&[][..], false)),
        ErrorPage::LoginRequired => Some((&[][..], true)),
        _ => None,
    };
    if let (Err(PageError::Fallback("logged out")), Some((required, delegated))) = (&drawn, login)
        && state.login().is_some()
        && state.config().allow_public()
        && matches!(method, Method::GET | Method::HEAD)
        && request_kind(&request) == Ok(RequestKind::Page)
    {
        let pending = pending
            .as_ref()
            .and_then(|pending| pending.used_token().map(str::to_owned));
        drawn = crate::login::policy_exception(
            state.as_ref(),
            (method, uri, headers.clone()),
            pending,
            (required, delegated),
        )
        .await;
    }
    match drawn {
        Ok(response) => response,
        // A page which can't be drawn goes to PHP, or fails.
        Err(PageError::Fallback(reason)) => crate::fallback_response(reason),
        // A token PHP refuses before or after its error page: PHP's.
        Err(PageError::InvalidCsrf(_)) => crate::fallback_response("invalid CSRF tokens"),
        Err(PageError::Unhandled(_)) => crate::fallback_response("PHP's unhandled exceptions"),
        Err(PageError::Internal(error)) => {
            tracing::error!(%error, "error page failed");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
        Err(_) => crate::fallback_response("an error page for this viewer"),
    }
}

/// A logged-out visitor of a public install gets the "Login Required"
/// dialog for an Ajax request on a page PHP shows only to users, and for a
/// workflow request whose controller raised a policy exception (the login
/// controller's `processAjaxRequest()`), whether Rust login is on or not:
/// it makes no session. PHP answers the others ("logged out").
async fn visitor_ajax_login<S: WebState>(
    state: &S,
    (method, uri, headers): (&Method, &Uri, &HeaderMap),
    pending: Option<&crate::viewer::PendingAnonymousSession>,
    error_page: &ErrorPage,
    request: &crate::login::request::LoginRequest,
) -> Result<Response, PageError> {
    let ajax_login = match error_page {
        ErrorPage::LoginRequired => matches!(request_kind(request), Ok(RequestKind::Ajax { .. })),
        ErrorPage::Rejected(_) | ErrorPage::Denied => {
            request_kind(request) == Ok(RequestKind::Ajax { workflow: true })
        }
        _ => false,
    };
    if !ajax_login || !state.config().allow_public() {
        return Err(PageError::Fallback("logged out"));
    }
    let visitor = WebUser::public_posting_from(state, (method, uri, headers), pending).await?;
    let delegated = matches!(error_page, ErrorPage::LoginRequired);
    crate::login::ajax_login_required(state, &visitor, request, delegated).await
}

/// The error page of a request in the modern style: the pages PHP's
/// exceptions are in the Phabricator style ([`ErrorPage::InvalidCsrf`],
/// [`ErrorPage::Unhandled`]), drawn with the Rust templates for page loads
/// and form posts; the modern pages of the other errors as the handler
/// made them. Ajax, workflow and Quicksand requests, which the modern
/// pages don't make, stay PHP's. Nothing was written either way: the
/// handlers raise these before they save. As in the Phabricator style,
/// an exception PHP raises after its CSRF check is shown only for a valid
/// token, the token's error otherwise.
async fn modern<S: WebState>(
    state: &S,
    headers: &HeaderMap,
    error_page: &ErrorPage,
    request: &crate::login::request::LoginRequest,
    response: Response,
) -> Response {
    let page = match error_page {
        ErrorPage::InvalidCsrf(_) | ErrorPage::Unhandled(_) => error_page,
        _ => return response,
    };
    if crate::workflow::is_workflow(request) {
        return response;
    }
    let Ok(viewer) = WebUser::from_headers(state, headers).await else {
        return response;
    };
    let csrf_page = || {
        let had_token = php::is_truthy_str(crate::workflow::csrf_token(request));
        crate::error::modern_error_page(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Invalid Request (CSRF)".to_owned(),
            invalid_csrf_message(false, had_token),
        )
    };
    match page {
        ErrorPage::Unhandled(exception) => {
            match crate::workflow::validate_csrf(state, &viewer, request) {
                Ok(()) => crate::error::modern_error_page(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("Unhandled Exception (\"{}\")", exception.class),
                    exception.message.clone(),
                ),
                Err(PageError::InvalidCsrf(_)) => csrf_page(),
                Err(_) => response,
            }
        }
        _ => csrf_page(),
    }
}

/// The error page of a request, as PHP answers its kind.
async fn draw_for<S: WebState>(
    state: &S,
    headers: &HeaderMap,
    (error_page, on_page): (&ErrorPage, bool),
    request: &crate::login::request::LoginRequest,
) -> Result<Response, PageError> {
    let kind = request_kind(request).map_err(PageError::Fallback)?;
    let viewer = WebUser::from_headers(state, headers).await?;
    if let ErrorPage::InvalidCsrf(controller) = error_page {
        return invalid_csrf(
            state,
            (headers, request),
            &viewer,
            kind,
            controller.as_deref(),
        )
        .await;
    }
    // The controller checks the token before it saves, so the exception
    // comes after a valid one.
    // A page's controller raises it whatever the token ([`RaisedOnPage`]).
    if let ErrorPage::Unhandled(exception) = error_page {
        if !on_page {
            crate::workflow::validate_csrf(state, &viewer, request)?;
        }
        return exception_page(
            state,
            (headers, request),
            &viewer,
            kind,
            (
                Some(&exception.controller),
                exception.class,
                &exception.message,
            ),
            (exception.node_ids, &exception.metadata),
        )
        .await;
    }
    // `isFormPost()` and the high security prompt check the token, which
    // the controller may ask before or after it finds nothing: a valid
    // one makes the order moot. Without them, the controllers which
    // check it anyway (`validateCSRF()`) do after their 404s and policy
    // exceptions (the menus' reordering, the dashboards' moves), or answer
    // 404 for an invalid token (the inline comments).
    if request.exists("__form__") || request.exists("__hisec__") {
        crate::workflow::validate_csrf(state, &viewer, request)?;
    }
    // `CelerityStaticResourceResponse` reads `__metablock__` whatever
    // the request.
    let block =
        crate::hovercard::metadata_block(request.str("__metablock__").map(str::to_owned).as_ref())?;
    match (error_page, kind) {
        (ErrorPage::Rejected(rejection), RequestKind::Ajax { workflow: true }) => {
            rejected_dialog(state, &viewer, request, rejection).await
        }
        (ErrorPage::Rejected(rejection), RequestKind::Ajax { workflow: false }) => {
            rejected_ajax(state, &viewer, request, rejection).await
        }
        _ => draw(state, headers, error_page, block).await,
    }
}

/// The 404 or the unhandled exception a page raised ([`RaisedOnPage`])
/// of a logged-out visitor ([`ShownToVisitors`]), for a request of `kind`:
/// the page users get, in the logged-out chrome, or for an Ajax post
/// ([`render()`] chose which) the same page in its metadata block and
/// the exception's Ajax error. Anything else is PHP's.
async fn draw_for_visitor<S: WebState>(
    state: &S,
    (method, uri, headers): (&Method, &Uri, &HeaderMap),
    pending: Option<&crate::viewer::PendingAnonymousSession>,
    (error_page, on_page, kind): (&ErrorPage, bool, RequestKind),
    request: &crate::login::request::LoginRequest,
) -> Result<Response, PageError> {
    let viewer = WebUser::public_posting_from(state, (method, uri, headers), pending).await?;
    if !viewer.is_anonymous() {
        return Err(PageError::Fallback("logged out"));
    }
    let block =
        crate::hovercard::metadata_block(request.str("__metablock__").map(str::to_owned).as_ref())?;
    match error_page {
        ErrorPage::NotFound(required) => {
            no_controller_dialog(state, headers, &viewer, NOT_FOUND, required, block).await
        }
        ErrorPage::Unhandled(exception) if on_page => {
            exception_page(
                state,
                (headers, request),
                &viewer,
                kind,
                (
                    Some(&exception.controller),
                    exception.class,
                    &exception.message,
                ),
                (exception.node_ids, &exception.metadata),
            )
            .await
        }
        _ => Err(PageError::Fallback("logged out")),
    }
}

/// The page of `error_page`, in metadata block `block`.
async fn draw<S: WebState>(
    state: &S,
    headers: &HeaderMap,
    error_page: &ErrorPage,
    block: i64,
) -> Result<Response, PageError> {
    match error_page {
        ErrorPage::NotFound(required) => {
            let viewer = WebUser::from_headers(state, headers).await?;
            no_controller_dialog(state, headers, &viewer, NOT_FOUND, required, block).await
        }
        ErrorPage::Forbidden => {
            let viewer = WebUser::from_headers(state, headers).await?;
            no_controller_dialog(state, headers, &viewer, FORBIDDEN, &[], block).await
        }
        ErrorPage::Rejected(rejection) => rejected(state, headers, rejection, block).await,
        // Drawn by `draw_for()`, which knows the request.
        ErrorPage::InvalidCsrf(_) => Err(PageError::Fallback("invalid CSRF tokens")),
        ErrorPage::Unhandled(_) => Err(PageError::Fallback("PHP's unhandled exceptions")),
        ErrorPage::Denied => Err(PageError::Fallback(
            "policy exceptions Rust doesn't explain",
        )),
        ErrorPage::LoginRequired => Err(PageError::Fallback("logged out")),
    }
}

/// The message of `validateCSRF()`'s exception, outside developer mode:
/// the explanation, whether the request was Ajax (`isAjax()`), and
/// whether it had a token (the parameter, or else the header, as PHP
/// reads it truthy).
fn invalid_csrf_message(ajax: bool, had_token: bool) -> String {
    [
        "You are trying to save some data to permanent storage, but the request your browser \
         made included an incorrect token. Reload the page and try again. You may need to clear \
         your cookies.",
        if ajax {
            "This was an Ajax request."
        } else {
            "This was a Web request."
        },
        if had_token {
            "This request had an invalid CSRF token."
        } else {
            "This request had no CSRF token."
        },
    ]
    .join("\n")
}

/// `validateCSRF()`'s exception for the post of a logged-out visitor's
/// Ajax request, which the login controller raises in
/// `isDialogFormPost()` before anything else (the "Login Required"
/// dialog's form posted with a token which isn't the visitor's session's,
/// or without one): the Ajax error, or the exception's dialog for a
/// workflow. It names neither the viewer nor the session; nothing is
/// written.
pub(crate) async fn visitor_invalid_csrf<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &crate::login::request::LoginRequest,
) -> Result<Response, PageError> {
    let kind = request_kind(request).map_err(PageError::Fallback)?;
    if !viewer.is_anonymous() || kind == RequestKind::Page {
        return Err(PageError::Fallback("invalid CSRF tokens"));
    }
    invalid_csrf(state, (request.headers(), request), viewer, kind, None).await
}

/// The answer to a request whose CSRF token `validateCSRF()` refused
/// (`AphrontMalformedRequestException`, unlogged):
///
/// - an Ajax request without a workflow gets
///   `PhabricatorAjaxRequestExceptionHandler`'s Ajax error (the class and
///   the message);
/// - the others get `PhabricatorDefaultRequestExceptionHandler`'s dialog
///   (status 500), which `willSendResponse()` turns into `{"dialog": ...}`,
///   with a "Close" button, for a workflow request, and into the
///   controller's page (its crumbs) for the others: without the
///   controller, PHP answers those.
///
/// Developer mode adds an explanation and a stack trace: PHP's.
async fn invalid_csrf<S: WebState>(
    state: &S,
    (headers, request): (&HeaderMap, &crate::login::request::LoginRequest),
    viewer: &WebUser,
    kind: RequestKind,
    controller: Option<&Controller>,
) -> Result<Response, PageError> {
    if state.config().truthy("phabricator.developer-mode") {
        return Err(PageError::Fallback(
            "invalid CSRF tokens in developer mode (their stack trace)",
        ));
    }
    let had_token = php::is_truthy_str(crate::workflow::csrf_token(request));
    let message = invalid_csrf_message(matches!(kind, RequestKind::Ajax { .. }), had_token);
    exception_page(
        state,
        (headers, request),
        viewer,
        kind,
        (controller, "AphrontMalformedRequestException", &message),
        (0, &[]),
    )
    .await
}

/// The answer to a request which raised the exception `class` with
/// `message` in `controller`, unhandled: an Ajax request without a
/// workflow gets `PhabricatorAjaxRequestExceptionHandler`'s Ajax error,
/// a workflow request the exception's dialog with a "Close" button, and
/// a page the dialog under the controller's crumbs, with a 500 status
/// (`PhabricatorDefaultRequestExceptionHandler`). Pages without a
/// controller go to PHP. The page's node IDs follow the `node_ids` the
/// controller made before.
async fn exception_page<S: WebState>(
    state: &S,
    (headers, request): (&HeaderMap, &crate::login::request::LoginRequest),
    viewer: &WebUser,
    kind: RequestKind,
    (controller, class, message): (Option<&Controller>, &str, &str),
    (node_ids, metadata): (usize, &[serde_json::Value]),
) -> Result<Response, PageError> {
    if !metadata.is_empty() && kind != (RequestKind::Ajax { workflow: true }) {
        return Err(PageError::Fallback(
            "unhandled exceptions after hovercards, outside workflows",
        ));
    }
    if state.config().truthy("phabricator.developer-mode") {
        return Err(PageError::Fallback(
            "unhandled exceptions in developer mode (their stack trace)",
        ));
    }
    let required = controller.map_or(&[][..], |controller| controller.required);
    if kind == (RequestKind::Ajax { workflow: false }) {
        let mut resources = crate::workflow::resources(state, viewer, request).await?;
        for name in required {
            resources.require(name);
        }
        return crate::workflow::error_in(
            state,
            request,
            &resources,
            serde_json::json!({
                "code": class,
                "info": message,
            }),
        );
    }
    let content = format!(
        "<div class=\"aphront-unhandled-exception\"><div class=\"exception-message\">{}</div></div>",
        escape(message)
    );
    let dialog = Dialog {
        title: format!("Unhandled Exception (\"{class}\")"),
        children: Some(LazyHtml(Arc::new(move |_| content.clone()))),
        class: Some("aphront-exception-dialog"),
        ..Dialog::default()
    };
    if kind == (RequestKind::Ajax { workflow: true }) {
        let mut resources = crate::workflow::resources(state, viewer, request).await?;
        for _ in 0..node_ids {
            resources.unique_id();
        }
        for name in required {
            resources.require(name);
        }
        if !metadata.is_empty() {
            resources.require("phui-tag-view-css");
            resources.init_behavior("phui-hovercards");
        }
        for entry in metadata {
            resources.add_metadata(entry.clone());
        }
        let dialog = Dialog {
            cancel_uri: "/".to_owned(),
            cancel_text: "Close".to_owned(),
            ..dialog
        };
        return crate::workflow::dialog_in(state, viewer, request, resources, &dialog);
    }
    let controller = controller.ok_or(PageError::Fallback("exceptions without a controller"))?;
    let block =
        crate::hovercard::metadata_block(request.str("__metablock__").map(str::to_owned).as_ref())?;
    let mut resources = Resources::new(block);
    for _ in 0..node_ids {
        resources.unique_id();
    }
    for name in required {
        resources.require(name);
    }
    let html = crate::revision_edit_page::application_dialog_html_with(
        state,
        viewer,
        headers,
        (resources, &dialog),
        (
            controller.application,
            controller.crumbs.clone(),
            &controller.crumb_actions,
            controller.crumbs_border,
        ),
        None,
    )
    .await?;
    let mut response = page::html_response(state.config(), headers, state.now(), html);
    *response.status_mut() = StatusCode::INTERNAL_SERVER_ERROR;
    Ok(response)
}

/// The dialog of an error page drawn without a controller: its status,
/// title, paragraphs, and cancel button (`None` for the install's home).
struct NoControllerDialog {
    status: StatusCode,
    title: &'static str,
    paragraphs: &'static [&'static str],
    cancel: (Option<&'static str>, &'static str),
}

/// `Aphront404Response::buildResponseString()`.
const NOT_FOUND: NoControllerDialog = NoControllerDialog {
    status: StatusCode::NOT_FOUND,
    title: "404 Not Found",
    paragraphs: &[
        "You arrive at your destination, but there is nothing here.",
        "Perhaps the real treasure was the friends you made along the way.",
    ],
    // `PhabricatorEnv::getURI('/')`.
    cancel: (None, "Return to Charted Waters"),
};

/// `Aphront403Response::buildResponseString()`, without a forbidden text.
const FORBIDDEN: NoControllerDialog = NoControllerDialog {
    status: StatusCode::FORBIDDEN,
    title: "403 Forbidden",
    paragraphs: &["You do not have privileges to access the requested page."],
    cancel: (Some("/"), "Yikes!"),
};

/// The dialog of `Aphront404Response` or `Aphront403Response` in a page
/// of no controller, after the controller required `required`.
async fn no_controller_dialog<S: WebState>(
    state: &S,
    headers: &HeaderMap,
    viewer: &WebUser,
    shown: NoControllerDialog,
    required: &[&str],
    block: i64,
) -> Result<Response, PageError> {
    let config = state.config();
    let dialog = Dialog {
        title: shown.title.to_owned(),
        paragraphs: shown
            .paragraphs
            .iter()
            .map(|paragraph| (*paragraph).to_owned())
            .collect(),
        cancel_uri: match shown.cancel.0 {
            Some(uri) => uri.to_owned(),
            None => config.uri("/")?,
        },
        cancel_text: shown.cancel.1.to_owned(),
        ..Dialog::default()
    };
    let chrome = Chrome::load_without_controller(state, viewer, headers).await?;
    let mut resources = Resources::new(block);
    for name in required {
        resources.require(name);
    }
    let body = dialog.render(&mut resources, &viewer.csrf_token);
    let page = page::Page {
        title: dialog.title.clone(),
        application: &NO_APPLICATION,
        crumb_actions: Vec::new(),
        crumbs: Vec::new(),
        crumbs_border: false,
        nav: None,
        application_menu: Vec::new(),
        classes: Vec::new(),
    };
    let html = chrome.render(&mut resources, config, &page, &body, headers)?;
    let mut response = page::html_response(config, headers, state.now(), html);
    *response.status_mut() = shown.status;
    Ok(response)
}

/// `PhabricatorPolicyRequestExceptionHandler::handleRequestThrowable()`:
/// the dialog, as its controller's page.
async fn rejected<S: WebState>(
    state: &S,
    headers: &HeaderMap,
    rejection: &Rejection,
    block: i64,
) -> Result<Response, PageError> {
    let viewer = WebUser::from_headers(state, headers).await?;
    let mut resources = Resources::new(block);
    let dialog = rejection_dialog(state, &mut resources, rejection, "OK")?;
    let html = crate::revision_edit_page::application_dialog_html_with(
        state,
        &viewer,
        headers,
        (resources, &dialog),
        (
            rejection.application,
            rejection.crumbs.clone(),
            &[],
            rejection.crumbs_border,
        ),
        None,
    )
    .await?;
    Ok(page::html_response(
        state.config(),
        headers,
        state.now(),
        html,
    ))
}

/// The policy exception's dialog to a workflow request: the dialog,
/// whose button closes it, standalone in `{"dialog": ...}`
/// (`willSendResponse()`).
async fn rejected_dialog<S: WebState>(
    state: &S,
    viewer: &WebUser,
    form: &crate::login::request::LoginRequest,
    rejection: &Rejection,
) -> Result<Response, PageError> {
    let mut resources = crate::workflow::resources(state, viewer, form).await?;
    let dialog = rejection_dialog(state, &mut resources, rejection, "Close")?;
    crate::workflow::dialog_in(state, viewer, form, resources, &dialog)
}

/// `PhabricatorAjaxRequestExceptionHandler`'s answer to the policy
/// exception of an Ajax request without a workflow: an Ajax error with the
/// exception's class and message, with the resources the controller
/// required. Exceptions whose message Rust doesn't write stay PHP's.
async fn rejected_ajax<S: WebState>(
    state: &S,
    viewer: &WebUser,
    form: &crate::login::request::LoginRequest,
    rejection: &Rejection,
) -> Result<Response, PageError> {
    let message = rejection.message.as_deref().ok_or(PageError::Fallback(
        "policy exceptions of Ajax requests (an Ajax error)",
    ))?;
    // `rejectObject()` renders a custom policy's rules as it raises the
    // exception: their handles' hovercards add metadata, a behavior and
    // the rules' resources to the Ajax error, which Rust doesn't draw.
    if rejection.rules.is_some() {
        return Err(PageError::Fallback(
            "policy exceptions of Ajax requests with a custom policy's rules",
        ));
    }
    let mut resources = crate::workflow::resources(state, viewer, form).await?;
    for name in rejection.required {
        resources.require(name);
    }
    crate::workflow::error_in(
        state,
        form,
        &resources,
        serde_json::json!({
            "code": "PhabricatorPolicyException",
            "info": message,
        }),
    )
}

/// The dialog of `handleRequestThrowable()`, its cancel button labelled
/// `cancel_text` ("Close" for Ajax requests), after the controller
/// required its resources.
fn rejection_dialog<S: WebState>(
    state: &S,
    resources: &mut Resources,
    rejection: &Rejection,
    cancel_text: &str,
) -> Result<Dialog, PageError> {
    if state.config().truthy("phabricator.developer-mode") {
        return Err(PageError::Fallback(
            "policy exceptions in developer mode (their stack trace)",
        ));
    }
    for name in rejection.required {
        resources.require(name);
    }
    // `rejectObject()` renders a custom policy's rules as it raises the
    // exception, before the dialog.
    let mut details = rejection.details.clone();
    if let Some(view) = &rejection.rules {
        resources.require("phui-policy-section-view-css");
        let rules = view.render(resources)?;
        details[1] = format!("<div class=\"phui-policy-section-view-rules\">{rules}</div>");
    }
    let mut content = format!(
        "<div class=\"aphront-policy-rejection\">{}</div>",
        escape(&rejection.reason)
    );
    // Without a capability, no list (`rejectObjectFromSpace()`).
    if let Some(capability_name) = &rejection.capability_name {
        // `appendList()`: an item per entry of `getMoreInfo()`.
        let items = details.iter().fold(String::new(), |mut items, item| {
            let _ = write!(items, "<li class=\"remarkup-list-item\">{item}</li>");
            items
        });
        let _ = write!(
            content,
            "<div class=\"aphront-capability-details\">Users with the &quot;{}&quot; \
             capability:</div><ul class=\"remarkup-list\">{items}</ul>",
            escape(capability_name),
        );
    }
    Ok(Dialog {
        title: rejection.title.clone(),
        children: Some(LazyHtml(Arc::new(move |_| content.clone()))),
        class: Some("aphront-access-dialog"),
        cancel_uri: "/".to_owned(),
        cancel_text: cancel_text.to_owned(),
        ..Dialog::default()
    })
}

/// The style of a workflow request (Ajax or Quicksand, or `__wflow__`),
/// whose errors [`workflow_result()`] sorts; `None` for other requests.
pub(crate) fn workflow_style(request: &crate::login::request::LoginRequest) -> Option<Style> {
    crate::workflow::is_workflow(request).then(|| Style::from_headers(request.headers()))
}

/// The answer to a workflow request which ends in an error: PHP's 404 and
/// 403 pages and its policy exception's dialog, which [`render`] draws in
/// the Phabricator style; PHP answers the other errors (its JSON, which
/// Rust doesn't draw), and every error in the modern style. Other
/// requests (`workflow` is `None`) keep their error pages.
pub(crate) fn workflow_result(
    workflow: Option<Style>,
    result: Result<Response, PageError>,
) -> Result<Response, PageError> {
    match (result, workflow) {
        (Err(error), Some(style)) => Err(match error {
            PageError::Fallback(_)
            | PageError::Internal(_)
            | PageError::InvalidCsrf(_)
            | PageError::Unhandled(_) => error,
            PageError::NotFound
            | PageError::NotFoundRequiring(_)
            | PageError::Forbidden
            | PageError::Rejected(_)
                if style == Style::Phabricator =>
            {
                error
            }
            _ => PageError::Fallback("workflow requests PHP answers with an error"),
        }),
        (other, _) => other,
    }
}

/// The answer of [`PageError::NotFound`] for a controller which required
/// `resources` before finding nothing.
pub(crate) fn not_found_requiring(resources: &'static [&'static str]) -> Response {
    PageError::NotFoundRequiring(resources).into_response()
}

/// `AphrontUnhandledExceptionResponse`, the bare page of an exception
/// raised while PHP rendered its answer (`AphrontStandaloneHTMLResponse`,
/// the stylesheets inline, no stack traces): a 500 with the class and the
/// message of the exception.
pub(crate) fn standalone_exception(
    config: &phab_core::Config,
    headers: &HeaderMap,
    now: i64,
    (class, message): (&str, &str),
) -> Response {
    standalone_exceptions(config, headers, now, &[(class, message)])
}

/// [`standalone_exception()`] of a `PhutilAggregateException` PHP raised
/// building the response to an exception (`AphrontApplicationConfiguration`
/// catches both): the aggregate, then each of `exceptions`, in their own
/// boxes. The aggregate's message lists each exception, its lines after
/// the first indented (`PhutilAggregateException::__construct()`).
pub(crate) fn standalone_aggregate_exception(
    config: &phab_core::Config,
    headers: &HeaderMap,
    now: i64,
    exceptions: &[(&str, &str)],
) -> Response {
    let mut message = "Encountered a processing exception, then another exception when trying \
                       to build a response for the first exception."
        .to_owned();
    for (class, text) in exceptions {
        message.push_str("\n    - ");
        message.push_str(class);
        message.push_str(": ");
        message.push_str(&text.split('\n').collect::<Vec<_>>().join("\n      "));
    }
    let mut boxes = vec![("PhutilAggregateException", message.as_str())];
    boxes.extend_from_slice(exceptions);
    standalone_exceptions(config, headers, now, &boxes)
}

/// The page of [`standalone_exception()`] with a box per exception.
fn standalone_exceptions(
    config: &phab_core::Config,
    headers: &HeaderMap,
    now: i64,
    exceptions: &[(&str, &str)],
) -> Response {
    const STYLES: [&str; 2] = [
        include_str!("../assets/php/config-template.css"),
        include_str!("../assets/php/unhandled-exception.css"),
    ];
    let resources: Vec<String> = STYLES
        .iter()
        .map(|css| format!("<style type=\"text/css\">{css}</style>"))
        .collect();
    let mut boxes = String::new();
    for (class, message) in exceptions {
        let _ = write!(
            boxes,
            "<div class=\"unhandled-exception-detail\"><h1 \
             class=\"unhandled-exception-title\">{}</h1><div \
             class=\"unhandled-exception-body\">{}</div></div>",
            escape(class),
            escape(message).replace('\n', "<br />\n"),
        );
    }
    let html = format!(
        "<!DOCTYPE html>\n<html>\n  <head>\n    <meta charset=\"UTF-8\" />\n    \
         <title>Unhandled Exception</title>\n    {}\n  </head>\n  <body \
         class=\"unhandled-exception\">{boxes}</body>\n</html>",
        resources.join("\n"),
    );
    let mut response = page::html_response(config, headers, now, html);
    *response.status_mut() = StatusCode::INTERNAL_SERVER_ERROR;
    response
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case("users", Some("Logged in users can take this action."))]
    #[case("no-one", Some("By default, no one can take this action."))]
    #[case(
        "PHID-PLCY-abcdefghijklmnopqrst",
        Some("This object has a custom policy controlling who can take this action.")
    )]
    #[case(
        "PHID-USER-abcdefghijklmnopqrst",
        Some("alice (Alice Liddell) can take this action.")
    )]
    #[case("obj.project.members", None)]
    fn policies_are_explained_opaquely(#[case] policy: &str, #[case] expected: Option<&str>) {
        assert_eq!(
            opaque_explanation(policy, |_| Some("alice (Alice Liddell)".to_owned())).as_deref(),
            expected
        );
    }

    #[test]
    fn public_pages_raise_without_a_body_only() {
        let raised = || {
            Err(Unhandled::raised(
                "CommandException",
                "Command failed",
                Controller::new(&crate::people_search::PEOPLE_DIALOG, "/people/"),
            ))
        };
        // Without a body: marked for the page's renderer, which draws it
        // without checking a CSRF token, for visitors too.
        let response = raised_on_public_page(raised(), false).expect("a response");
        assert!(response.extensions().get::<RaisedOnPage>().is_some());
        assert!(response.extensions().get::<ShownToVisitors>().is_some());
        // With a body: the error as it is, whose post keeps its checks.
        assert!(matches!(
            raised_on_public_page(raised(), true),
            Err(PageError::Unhandled(_))
        ));
    }

    #[test]
    fn workflow_errors_go_to_php_unless_drawn() {
        let reason = |workflow, error| match workflow_result(workflow, Err(error)) {
            Err(PageError::Fallback(reason)) => Some(reason),
            Err(PageError::NotFound) => None,
            other => panic!("{other:?}"),
        };
        let to_php = Some("workflow requests PHP answers with an error");
        // PHP's 404 page, which `render` draws in the Phabricator style.
        assert_eq!(reason(Some(Style::Phabricator), PageError::NotFound), None);
        assert_eq!(reason(None, PageError::NotFound), None);
        // The modern style draws no JSON; other errors are PHP's JSON.
        assert_eq!(reason(Some(Style::Modern), PageError::NotFound), to_php);
        assert_eq!(
            reason(Some(Style::Phabricator), PageError::BadRequest("x")),
            to_php
        );
        assert_eq!(
            reason(Some(Style::Phabricator), PageError::Fallback("why")),
            Some("why")
        );
    }

    #[test]
    fn crumbs_name_the_application() {
        let controller = Controller::new(&crate::phui::page::DIFFERENTIAL_DIALOG, "/differential/")
            .with_crumb("Transcripts", Some("/herald/transcript/"));
        assert_eq!(controller.crumbs[0].name, "Differential");
        assert_eq!(controller.crumbs[0].icon.as_deref(), Some("fa-cog"));
        assert_eq!(controller.crumbs[1].name, "Transcripts");
    }
}
