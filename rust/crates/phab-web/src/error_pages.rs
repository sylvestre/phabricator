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
//! and for what the Phabricator style doesn't answer (forms, Ajax and
//! Quicksand requests), the page goes to PHP as before.

use std::fmt::Write as _;
use std::sync::Arc;

use axum::extract::Request;
use axum::http::{HeaderMap, Method, StatusCode};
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
    /// The resources the controller required before raising it.
    pub(crate) required: &'static [&'static str],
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
pub(crate) struct Controller {
    pub(crate) application: &'static Application,
    pub(crate) crumbs: Vec<Crumb>,
    /// The resources it requires before loading its object.
    pub(crate) required: &'static [&'static str],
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
        }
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
    Ok(Rejection {
        title,
        reason: "You do not have permission to view this object.".to_owned(),
        capability_name: Some("Can View".to_owned()),
        details: [
            escape(&explanation),
            String::new(),
            special_rules.iter().map(|rule| escape(rule)).collect(),
        ],
        rules: None,
        application: controller.application,
        crumbs: controller.crumbs,
        required: controller.required,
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
            required: controller.required,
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
    let rejected = async {
        let policy = if edit_policy.is_empty() {
            "users".to_owned()
        } else {
            edit_policy.to_owned()
        };
        let (explanation, rules) = explanation(state, viewer, &policy).await?;
        Ok(Rejection {
            title: format!("{}: {object_name}", access_denied(state)),
            reason: "You do not have permission to edit this object.".to_owned(),
            capability_name: Some("Can Edit".to_owned()),
            details: [
                escape(&explanation),
                String::new(),
                special_rules.iter().map(|rule| escape(rule)).collect(),
            ],
            rules,
            application: controller.application,
            crumbs: controller.crumbs,
            required: controller.required,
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
        Ok(Rejection {
            title: format!("{}: {name}", access_denied(state)),
            reason: rejection.to_owned(),
            capability_name: Some(capability_name.to_owned()),
            details: [escape(&explanation), String::new(), String::new()],
            rules,
            application: controller.application,
            crumbs: controller.crumbs,
            required: controller.required,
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

/// Draws the error pages of the Phabricator style; see the module.
pub(crate) async fn render<S: WebState>(request: Request, next: Next) -> Response {
    let state = request.extensions().get::<Arc<S>>().cloned();
    let style = request
        .extensions()
        .get::<Style>()
        .copied()
        .unwrap_or_default();
    let safe = matches!(*request.method(), Method::GET | Method::HEAD);
    let supported = page::unsupported_request(request.uri().query()).is_none();
    let headers = request.headers().clone();
    let response = next.run(request).await;
    let Some(error_page) = response.extensions().get::<ErrorPage>().cloned() else {
        return response;
    };
    // The modern error page, which `resolve()` hands to PHP in the
    // Phabricator style.
    let Some(state) = state.filter(|_| style == Style::Phabricator && safe && supported) else {
        return response;
    };
    let drawn = match &error_page {
        ErrorPage::NotFound(required) => {
            no_controller_dialog(state.as_ref(), &headers, NOT_FOUND, required).await
        }
        ErrorPage::Forbidden => {
            no_controller_dialog(state.as_ref(), &headers, FORBIDDEN, &[]).await
        }
        ErrorPage::Rejected(rejection) => rejected(state.as_ref(), &headers, rejection).await,
    };
    match drawn {
        Ok(response) => response,
        // A page which can't be drawn goes to PHP, or fails.
        Err(PageError::Fallback(reason)) => crate::fallback_response(reason),
        Err(PageError::Internal(error)) => {
            tracing::error!(%error, "error page failed");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
        Err(_) => crate::fallback_response("an error page for this viewer"),
    }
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
    shown: NoControllerDialog,
    required: &[&str],
) -> Result<Response, PageError> {
    let viewer = WebUser::from_headers(state, headers).await?;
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
    let chrome = Chrome::load(state, &viewer, headers).await?;
    let mut resources = Resources::new(0);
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
) -> Result<Response, PageError> {
    let viewer = WebUser::from_headers(state, headers).await?;
    if state.config().truthy("phabricator.developer-mode") {
        return Err(PageError::Fallback(
            "policy exceptions in developer mode (their stack trace)",
        ));
    }
    let mut resources = Resources::new(0);
    for name in rejection.required {
        resources.require(name);
    }
    // `rejectObject()` renders a custom policy's rules as it raises the
    // exception, before the dialog.
    let mut details = rejection.details.clone();
    if let Some(view) = &rejection.rules {
        resources.require("phui-policy-section-view-css");
        let rules = view.render(&mut resources)?;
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
    let dialog = Dialog {
        title: rejection.title.clone(),
        children: Some(LazyHtml(Arc::new(move |_| content.clone()))),
        class: Some("aphront-access-dialog"),
        cancel_uri: "/".to_owned(),
        cancel_text: "OK".to_owned(),
        ..Dialog::default()
    };
    crate::revision_edit_page::application_dialog_page_in(
        state,
        &viewer,
        headers,
        (resources, &dialog),
        (rejection.application, rejection.crumbs.clone()),
        None,
    )
    .await
}

/// The answer of [`PageError::NotFound`] for a controller which required
/// `resources` before finding nothing.
pub(crate) fn not_found_requiring(resources: &'static [&'static str]) -> Response {
    let mut response = PageError::NotFound.into_response();
    response
        .extensions_mut()
        .insert(ErrorPage::NotFound(resources));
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
    fn crumbs_name_the_application() {
        let controller = Controller::new(&crate::phui::page::DIFFERENTIAL_DIALOG, "/differential/")
            .with_crumb("Transcripts", Some("/herald/transcript/"));
        assert_eq!(controller.crumbs[0].name, "Differential");
        assert_eq!(controller.crumbs[0].icon.as_deref(), Some("fa-cog"));
        assert_eq!(controller.crumbs[1].name, "Transcripts");
    }
}
