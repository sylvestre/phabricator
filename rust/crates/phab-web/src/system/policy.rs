//! Policy names and explanations (`PhabricatorPolicy`), and
//! `/policy/explain/<phid>/<capability>/` (`PhabricatorPolicyExplainController`)
//! for applications, revisions and projects, as pages and as the dialogs
//! of PHP's workflow requests. Other objects have special rules, extended
//! policies and spaces Rust doesn't describe, and go to PHP.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{Method, Uri};
use phab_core::{Phid, PhidType};
use phab_db::rows;
use phab_policy::loader::{self, NoExtendedObjects};
use phab_policy::{ApplicationPolicies, Capability};
use serde_json::Value;

use super::catalog::{self, Application};
use super::{Body, Link, PageBuilder, Section, no_query};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::harbormaster::{self, Scope};
use crate::login::request::LoginRequest;
use crate::state::WebState;
use crate::viewer::WebUser;

/// `PhabricatorPolicyApplication`.
pub(crate) const APPLICATION: &str = "PhabricatorPolicyApplication";

/// A policy, as the pages show it.
#[derive(Debug, Clone)]
pub(crate) struct Described {
    /// `getShortName()`.
    pub(crate) short_name: String,
    /// `getIcon()`.
    pub(crate) icon: &'static str,
    /// `getPolicyExplanation()`.
    pub(crate) explanation: String,
    /// Custom policies have rules Rust doesn't show.
    pub(crate) is_custom: bool,
}

impl Described {
    /// `PhabricatorPolicyRef::newCapabilityLink()`: the policy's name,
    /// linking to its explanation.
    pub(crate) fn capability_link(&self, object: &str, capability: &str) -> String {
        format!(
            "<a href=\"/policy/explain/{}/{}/\"><span class=\"fa {}\" aria-hidden=\"true\">\
             </span> {}</a>",
            escape(object),
            escape(capability),
            self.icon,
            escape(&self.short_name)
        )
    }
}

/// `PhabricatorPolicyQuery` and `PhabricatorPolicy::getPolicyExplanation()`
/// of each of `identifiers`.
/// `PhabricatorUser::getFullName()` of the users among `objects`, by PHID:
/// the user name and real name, as the handles name them.
async fn user_full_names<S: WebState>(
    state: &S,
    objects: &[Phid],
) -> Result<HashMap<String, String>, PageError> {
    let user_phids: Vec<Phid> = objects
        .iter()
        .filter(|phid| phid.as_str().get(5..9) == Some("USER"))
        .cloned()
        .collect();
    let users = phab_auth::user::load_users_by_phid(state.database(), &user_phids).await?;
    Ok(users
        .into_iter()
        .filter(|user| !user.real_name.is_empty())
        .map(|user| {
            let name = format!("{} ({})", user.user_name, user.real_name);
            (user.phid.as_str().to_owned(), name)
        })
        .collect())
}

pub(crate) async fn describe<S: WebState>(
    state: &S,
    viewer: &WebUser,
    identifiers: &[String],
) -> Result<HashMap<String, Described>, PageError> {
    let objects: Vec<Phid> = identifiers
        .iter()
        .filter(|identifier| identifier.starts_with("PHID-"))
        .filter(|identifier| matches!(identifier.get(5..9), Some("PROJ" | "USER")))
        .map(Phid::new)
        .collect();
    let handles = if objects.is_empty() {
        HashMap::new()
    } else {
        harbormaster::load_handles(state, &Scope::new(state, viewer), &objects).await?
    };
    let full_names = user_full_names(state, &objects).await?;
    let mut described = HashMap::new();
    for identifier in identifiers {
        let (short_name, icon, explanation, is_custom) = match identifier.as_str() {
            "public" => (
                "Public".to_owned(),
                "fa-globe",
                "This object is public and can be viewed by anyone, even if they do not have \
                 an account on this server."
                    .to_owned(),
                false,
            ),
            "users" => (
                "All Users".to_owned(),
                "fa-users",
                "Logged in users can take this action.".to_owned(),
                false,
            ),
            "admin" => (
                "Administrators".to_owned(),
                "fa-eye",
                "Administrators can take this action.".to_owned(),
                false,
            ),
            "no-one" => (
                "No One".to_owned(),
                "fa-ban",
                "By default, no one can take this action.".to_owned(),
                false,
            ),
            other if other.get(5..9) == Some("PROJ") => {
                let handle = harbormaster::handle(&handles, &Phid::new(other));
                (
                    handle.name.clone(),
                    "fa-briefcase",
                    if handle.uri.is_some() {
                        format!(
                            "Members of the project \"{}\" can take this action.",
                            handle.full_name
                        )
                    } else {
                        "Members of a particular project can take this action. (You can not see \
                         this object, so the name of this project is restricted.)"
                            .to_owned()
                    },
                    false,
                )
            }
            other if other.get(5..9) == Some("USER") => {
                let full_name = full_names.get(other).cloned().unwrap_or_else(|| {
                    harbormaster::handle(&handles, &Phid::new(other))
                        .full_name
                        .clone()
                });
                (
                    full_name.clone(),
                    "fa-user",
                    format!("{full_name} can take this action."),
                    false,
                )
            }
            other if other.get(5..9) == Some("PLCY") => (
                "Custom Policy".to_owned(),
                "fa-certificate",
                "This object has a custom policy controlling who can take this action.".to_owned(),
                true,
            ),
            _ => return Err(PageError::Fallback("an unusual policy")),
        };
        described.insert(
            identifier.clone(),
            Described {
                short_name,
                icon,
                explanation,
                is_custom,
            },
        );
    }
    Ok(described)
}

/// Whether the viewer can edit an application (configure its policies).
pub(crate) async fn can_edit_application<S: WebState>(
    state: &S,
    viewer: &WebUser,
    application: &Application,
) -> Result<bool, PageError> {
    let config = state.config();
    let subject =
        ApplicationPolicies::from_config(config).subject(&application.class, config.allow_public());
    let as_viewer = viewer.user.viewer();
    let facts = loader::load_facts(
        state.database(),
        config,
        &as_viewer,
        &[&subject],
        &NoExtendedObjects,
        state.now(),
    )
    .await
    .map_err(|error| PageError::Internal(Box::new(error)))?;
    phab_policy::filter::has_capability(&as_viewer, &subject, Capability::EDIT, &facts)
        .map_err(|error| PageError::Internal(Box::new(error)))
}

/// `PhabricatorPolicyCapability::getCapabilityName()`.
fn capability_name(application: &Application, capability: &str) -> String {
    match capability {
        "view" => "Can View".to_owned(),
        "edit" => "Can Edit".to_owned(),
        other => application
            .capabilities
            .iter()
            .find(|custom| custom.key == other)
            .and_then(|custom| custom.label.clone())
            .unwrap_or_else(|| other.to_owned()),
    }
}

/// The explanation of an object's policy in the Phabricator style, for
/// the object types Rust explains; `None` for the others.
async fn explain_object_policy<S: WebState>(
    state: &S,
    viewer: &WebUser,
    answer: &Answer<'_>,
    (phid, capability): (&str, &str),
) -> Option<Result<axum::response::Response, PageError>> {
    let request = (phid, capability);
    Some(match phid.get(5..9)? {
        "DREV" => explain_revision(state, viewer, answer, request).await,
        "PROJ" => explain_project(state, viewer, answer, request).await,
        "FILE" => explain_file(state, viewer, answer, request).await,
        "HRUL" => explain_herald_rule(state, viewer, answer, request).await,
        "REPO" => explain_repository(state, viewer, answer, request).await,
        "CMIT" => explain_commit(state, viewer, answer, request).await,
        "DIFF" => explain_diff(state, viewer, answer, request).await,
        "USER" => explain_user(state, viewer, answer, request).await,
        "HMCP" => explain_build_plan(state, viewer, answer, request).await,
        "HMBB" => explain_buildable(state, viewer, answer, request).await,
        _ => return None,
    })
}

/// `GET /policy/explain/<phid>/<capability>/`, and the workflow requests
/// of PHP's pages (the policy links of their headers): the dialog alone.
pub(crate) async fn explain<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicPostViewer(viewer): crate::viewer::PublicPostViewer,
    style: crate::style::Style,
    Path((phid, capability)): Path<(String, String)>,
    (method, uri, headers): (Method, Uri, axum::http::HeaderMap),
    body: Bytes,
) -> Result<axum::response::Response, PageError> {
    use axum::response::IntoResponse as _;
    viewer.require_application(&*state, APPLICATION).await?;
    // Logged-out visitors of a public install: the Phabricator style only
    // (the controller is public; the objects are loaded with the visitor
    // as viewer, as for users).
    if viewer.is_anonymous() && style != crate::style::Style::Phabricator {
        return Err(PageError::Fallback("logged out"));
    }
    let state = state.as_ref();
    let request = LoginRequest::new(method.clone(), uri.clone(), headers.clone(), &body);
    let workflow = crate::workflow::is_workflow(&request).then_some(&request);
    if workflow.is_none() {
        if method != Method::GET {
            return Err(PageError::Fallback("posts which aren't workflow requests"));
        }
        no_query(&uri)?;
    }
    let phabricator = workflow.is_some() || style == crate::style::Style::Phabricator;
    let answer = Answer {
        headers: &headers,
        workflow,
        anonymous: viewer.is_anonymous(),
    };
    if phabricator
        && let Some(explained) =
            explain_object_policy(state, &viewer, &answer, (&phid, &capability)).await
    {
        let explained = explained.map_err(|error| answer.refusal(error));
        // The controller is public: its 404 (an object which doesn't
        // exist, a capability the object doesn't have, like a
        // repository's `diffusion.push`) is the page PHP shows visitors
        // as users, for commits, repositories, users, build plans and
        // buildables (checked against PHP).
        if matches!(
            phid.get(5..9),
            Some("CMIT" | "REPO" | "USER" | "HMCP" | "HMBB")
        ) {
            return crate::error_pages::shown_to_visitors(explained);
        }
        return explained;
    }
    let Some(class) = phid.strip_prefix("PHID-APPS-") else {
        return Err(PageError::Fallback("the policies of an object not ported"));
    };
    // `PhabricatorObjectQuery`: applications the viewer can see.
    let application = catalog::application(class)
        .ok_or(PageError::NotFound)
        .map_err(|error| answer.refusal(error))?;
    if !viewer
        .can_view_applications(state, &[class])
        .await?
        .first()
        .copied()
        .unwrap_or(false)
    {
        return Err(answer.refusal(PageError::NotFound));
    }
    if !super::applications::capabilities(application)
        .iter()
        .any(|(key, _)| *key == capability)
    {
        return Err(answer.refusal(PageError::NotFound));
    }
    let config = state.config();
    let policies = ApplicationPolicies::from_config(config);
    let identifier = super::applications::application_policy(
        application,
        &policies,
        &capability,
        config.allow_public(),
    );
    let described = describe(state, &viewer, std::slice::from_ref(&identifier)).await?;
    let policy = &described[&identifier];
    // A logged-out visitor sees a custom policy's rules as users do, the
    // handles of its objects loaded with the visitor as viewer
    // (`wip/system-tail-5`).
    if phabricator {
        return explain_phabricator(
            state,
            &viewer,
            &answer,
            (application, &capability),
            (&identifier, policy),
        )
        .await;
    }
    if policy.is_custom {
        // `PhabricatorPolicyRulesView`.
        return Err(PageError::Fallback("the rules of a custom policy"));
    }
    let body = format!(
        "<p><strong>{}:</strong> {}</p><p>In detail, this means that these users can take \
         this action, provided they pass all of the checks described above first:</p>\
         <ul><li>{}</li></ul>",
        escape(&capability_name(application, &capability)),
        escape(&policy.short_name),
        escape(&policy.explanation)
    );
    let done = application
        .base_uri
        .clone()
        .unwrap_or_else(|| "/".to_owned());
    Ok(
        PageBuilder::new(format!("Policy Details: {}", application.name))
            .icon("fa-lock")
            .section(Section::new("Object Policy", Body::Html(body)))
            .side(Link::new("Done", done).icon("fa-check"))
            .build(state, &viewer, &uri)
            .into_response(),
    )
}

/// `PhabricatorPolicyApplication`, as the chrome of its dialogs' pages,
/// whose titles name no application.
const POLICY_DIALOG: crate::phui::page::Application = crate::phui::page::Application {
    class: APPLICATION,
    name: "",
    icon: "fa-puzzle-piece",
    glyph: "",
    searchable: false,
    help: &[],
};

/// Where a policy dialog goes: the answer to a workflow request, or a
/// page in the Phabricator style.
struct Answer<'a> {
    headers: &'a axum::http::HeaderMap,
    workflow: Option<&'a LoginRequest>,
    /// A logged-out visitor's request: PHP answers their policy
    /// exceptions with the login controller, whatever the exception says.
    anonymous: bool,
}

impl Answer<'_> {
    /// The resources the dialog renders in, before it is built: the
    /// workflow's metadata block, or a page's.
    async fn resources<S: WebState>(
        &self,
        state: &S,
        viewer: &WebUser,
    ) -> Result<crate::phui::Resources, PageError> {
        match self.workflow {
            Some(request) => crate::workflow::resources(state, viewer, request).await,
            None => Ok(crate::phui::Resources::new(0)),
        }
    }

    /// The dialog, standalone to a workflow request, else as a page under
    /// the policy application's crumb.
    async fn dialog<S: WebState>(
        &self,
        state: &S,
        viewer: &WebUser,
        resources: crate::phui::Resources,
        dialog: &crate::phui::views::Dialog,
    ) -> Result<axum::response::Response, PageError> {
        match self.workflow {
            Some(request) => crate::workflow::dialog_in(state, viewer, request, resources, dialog),
            None => {
                crate::revision_edit_page::application_dialog_page_in(
                    state,
                    viewer,
                    self.headers,
                    (resources, dialog),
                    (&POLICY_DIALOG, policy_crumbs()),
                    None,
                )
                .await
            }
        }
    }

    /// A refusal: in a workflow, PHP's 404 page and explained policy
    /// exceptions in the Phabricator style are Rust's, as on other
    /// workflows ([`crate::transactions::in_workflow()`]), and so is a
    /// logged-out visitor's policy exception (the "Login Required"
    /// dialog); PHP answers the others.
    fn refusal(&self, error: PageError) -> PageError {
        match (self.workflow, error) {
            (Some(_), PageError::PolicyDenied) if self.anonymous => PageError::PolicyDenied,
            (Some(_), PageError::PolicyDenied | PageError::BadRequest(_)) => {
                PageError::Fallback("the refusals of a policy dialog")
            }
            (Some(request), other) => crate::transactions::in_workflow(request, other),
            (_, other) => other,
        }
    }
}

/// `PHUIPolicySectionView`: its icon, header and body (HTML).
fn policy_section(
    resources: &mut crate::phui::Resources,
    icon: &str,
    header: &str,
    body: &str,
) -> String {
    resources.require("phui-policy-section-view-css");
    let icon = crate::phui::views::Icon::new(icon).render(resources);
    let header = format!(
        "<div class=\"phui-policy-section-view-header\">{icon}<span \
         class=\"phui-policy-section-view-header-text\">{}</span></div>",
        escape(header)
    );
    crate::phui::TagView::default().render(
        resources,
        "div",
        crate::phui::Attrs::new().with("class", "phui-policy-section-view"),
        Some(&format!(
            "{header}<div class=\"phui-policy-section-view-body\">{body}</div>"
        )),
    )
}

/// The rules of `identifier`'s custom policy, rendered as
/// `PhabricatorPolicyExplainController::buildObjectSection()` renders them
/// (`appendRulesView()`, before the dialog), or nothing for other
/// policies.
async fn custom_rules<S: WebState>(
    state: &S,
    viewer: &WebUser,
    resources: &mut crate::phui::Resources,
    (identifier, policy): (&str, &Described),
) -> Result<String, PageError> {
    if !policy.is_custom {
        return Ok(String::new());
    }
    let (rules, default_action) = load_custom(state, identifier)
        .await?
        .ok_or(PageError::Fallback("a custom policy which doesn't exist"))?;
    let view = RulesView::load(state, viewer, &rules, &default_action).await?;
    Ok(format!(
        "<div class=\"phui-policy-section-view-rules\">{}</div>",
        view.render(resources)?
    ))
}

/// The object section's body (`buildObjectSection()`): the capability,
/// the policy's short name and explanation, and the custom policy's
/// rules.
fn object_section_body(capability_name: &str, policy: &Described, rules: &str) -> String {
    format!(
        "<p><strong>{}:</strong> {}</p><p>In detail, this means that these users can take \
         this action, provided they pass all of the checks described above first:</p>\
         <ul class=\"remarkup-list\"><li class=\"remarkup-list-item\">{}</li></ul>{rules}",
        escape(capability_name),
        escape(&policy.short_name),
        escape(&policy.explanation)
    )
}

/// A policy controller, as it raises policy exceptions: the application
/// has no URI, so its crumb is a `span`.
pub(crate) fn controller() -> crate::error_pages::Controller {
    crate::error_pages::Controller::new(&POLICY_DIALOG, "")
}

/// The crumbs of the policy dialogs' pages: the application's, a `span`.
fn policy_crumbs() -> Vec<crate::phui::views::Crumb> {
    vec![crate::phui::views::Crumb {
        name: "Policy".to_owned(),
        href: Some(String::new()),
        icon: Some(POLICY_DIALOG.icon.to_owned()),
    }]
}

/// `PhabricatorPolicyExplainController` in the Phabricator style, for a
/// revision (`/policy/explain/PHID-DREV-.../{view|edit}/`): the
/// repository's view capability (`getExtendedPolicy()`, its handle as a
/// tag, rendered as the section is built), the special rules
/// (`describeAutomaticCapability()`) and the object section, as a page.
/// Installs with Spaces and repositories whose handle the viewer can't
/// see go to PHP.
#[expect(
    clippy::too_many_lines,
    reason = "the controller's sections, in the order PHP builds them"
)]
async fn explain_revision<S: WebState>(
    state: &S,
    viewer: &WebUser,
    answer: &Answer<'_>,
    (phid, capability): (&str, &str),
) -> Result<axum::response::Response, PageError> {
    use crate::phui::views::{Dialog, LazyHtml, Tag};
    use phab_app_differential::storage;
    let database = state.database();
    let revision = storage::load_revisions(database, &[Phid::new(phid)])
        .await?
        .pop()
        .ok_or(PageError::NotFound)?;
    let revision =
        crate::revision::visible_or_rejected(state, viewer, revision, controller).await?;
    let (identifier, capability_name) = match capability {
        "view" => (revision.view_policy.clone(), "Can View"),
        "edit" => (revision.edit_policy.clone(), "Can Edit"),
        _ => return Err(PageError::NotFound),
    };
    if crate::hovercard::spaces_exist(state).await? {
        return Err(PageError::Fallback(
            "the space section of policy explanations",
        ));
    }
    let described = describe(state, viewer, std::slice::from_ref(&identifier)).await?;
    let policy = &described[&identifier];
    let mut resources = answer.resources(state, viewer).await?;
    // `buildExtendedSection()`: the repository's tag renders as the list is
    // built.
    let mut extended = None;
    if capability == "view"
        && let Some(repository) = &revision.repository_phid
    {
        let handles = harbormaster::load_handles(
            state,
            &Scope::new(state, viewer),
            std::slice::from_ref(repository),
        )
        .await?;
        let handle = harbormaster::handle(&handles, repository);
        let uri = handle
            .uri
            .clone()
            .ok_or(PageError::Fallback("repositories the viewer can't see"))?;
        // `renderTag()` ignores the handle's status (an untracked
        // repository's tag is the same).
        let tag = Tag {
            name: handle.full_name.clone(),
            icon: Some("fa-code".to_owned()),
            color: Some("blue".to_owned()),
            href: Some(uri),
            ..Tag::default()
        }
        .render(&mut resources);
        extended = Some(format!(
            "<p>To access this object, users must have first have access capabilities on these \
             other objects:</p><ul class=\"remarkup-list\"><li \
             class=\"remarkup-list-item\"><strong>Can View:</strong> {tag}</li></ul>"
        ));
    }
    let mut special = vec!["The owner of a revision can always view and edit it."];
    if capability == "view" {
        special.push(
            "If a revision belongs to a repository, other users must be able to view the \
             repository in order to view the revision.",
        );
    }
    let special = special.iter().fold(String::new(), |mut list, rule| {
        let _ = write!(list, "<li class=\"remarkup-list-item\">{rule}</li>");
        list
    });
    let special = format!(
        "<p>This object has special rules which override normal object policy rules:</p><ul \
         class=\"remarkup-list\">{special}</ul>"
    );
    let rules = custom_rules(state, viewer, &mut resources, (&identifier, policy)).await?;
    let body = object_section_body(capability_name, policy, &rules);
    let monogram = format!("D{}", revision.id);
    let dialog = Dialog {
        title: format!("Policy Details: {monogram}"),
        class: Some("aphront-access-dialog aphront-policy-explain-dialog"),
        children: Some(LazyHtml(Arc::new(move |resources| {
            let mut html = String::new();
            if let Some(extended) = &extended {
                html.push_str(&policy_section(
                    resources,
                    "fa-link",
                    "Required Capabilities on Other Objects",
                    extended,
                ));
            }
            html.push_str(&policy_section(
                resources,
                "fa-unlock-alt red",
                "Special Rules",
                &special,
            ));
            // The revision handle's icon.
            html.push_str(&policy_section(
                resources,
                "fa-cog bluegrey",
                "Object Policy",
                &body,
            ));
            html
        }))),
        cancel_uri: format!("/{monogram}"),
        cancel_text: "Done".to_owned(),
        ..Dialog::default()
    };
    answer.dialog(state, viewer, resources, &dialog).await
}

/// `PhabricatorPolicyExplainController` in the Phabricator style, for an
/// application: the `AphrontDialogView` (without a submit URI) of its
/// object policy section, with the rules of a custom policy, which
/// render as the controller builds the section (before the dialog), as a
/// page.
async fn explain_phabricator<S: WebState>(
    state: &S,
    viewer: &WebUser,
    answer: &Answer<'_>,
    (application, capability): (&Application, &str),
    (identifier, policy): (&str, &Described),
) -> Result<axum::response::Response, PageError> {
    use crate::phui::views::{Dialog, LazyHtml};
    let mut resources = answer.resources(state, viewer).await?;
    let rules = custom_rules(state, viewer, &mut resources, (identifier, policy)).await?;
    let body = object_section_body(&capability_name(application, capability), policy, &rules);
    // `getIcon()` of the application's handle.
    let icon = format!(
        "{} bluegrey",
        application.icon.as_deref().unwrap_or("fa-globe")
    );
    let title = format!("Policy Details: {}", application.name);
    let dialog = Dialog {
        title,
        class: Some("aphront-access-dialog aphront-policy-explain-dialog"),
        children: Some(LazyHtml(Arc::new(move |resources| {
            policy_section(resources, &icon, "Object Policy", &body)
        }))),
        cancel_uri: application
            .base_uri
            .clone()
            .unwrap_or_else(|| "/".to_owned()),
        cancel_text: "Done".to_owned(),
        ..Dialog::default()
    };
    answer.dialog(state, viewer, resources, &dialog).await
}

/// The project `PhabricatorObjectQuery::executeOne()` loads for a policy
/// explanation, with its ancestors: 404 for none, and for one the viewer
/// can't see its policy exception, whatever the capability.
async fn explained_project<S: WebState>(
    state: &S,
    viewer: &WebUser,
    phid: &str,
) -> Result<(phab_app_project::Project, phab_app_project::policy::Graph), PageError> {
    use phab_app_project::{policy as project_policy, storage as project_storage};
    let database = state.database();
    let project = project_storage::load_by_phid(database, &[Phid::new(phid)])
        .await?
        .pop()
        .ok_or(PageError::NotFound)?;
    let (mut visible, graph) = project_policy::visible_projects(
        database,
        state.config(),
        &viewer.user.viewer(),
        vec![project.clone()],
        state.now(),
    )
    .await
    .map_err(|error| PageError::Internal(Box::new(error)))?;
    match visible.pop() {
        Some(project) => Ok((project, graph)),
        None => Err(crate::projects::view_rejection_by(
            state,
            &viewer.user.viewer(),
            &project,
            controller(),
        )
        .await),
    }
}

/// `PhabricatorPolicyExplainController` for a project
/// (`/policy/explain/PHID-PROJ-.../{view|edit|join}/`): its special rules
/// (`describeAutomaticCapability()`) and the object section, with the
/// icon of the project's handle. Projects with a parent (their extended
/// policy, the parent's handle as a tag), installs with Spaces, object
/// policies and the exceptions of projects the viewer can't see go to
/// PHP.
async fn explain_project<S: WebState>(
    state: &S,
    viewer: &WebUser,
    answer: &Answer<'_>,
    (phid, capability): (&str, &str),
) -> Result<axum::response::Response, PageError> {
    use crate::phui::views::{Dialog, LazyHtml};
    viewer
        .require_application(state, "PhabricatorProjectApplication")
        .await?;
    let (project, graph) = explained_project(state, viewer, phid).await?;
    if project.parent_phid.is_some() {
        return Err(PageError::Fallback(
            "the extended policies of subprojects and milestones",
        ));
    }
    let (identifier, capability_name, special) = match capability {
        "view" => (
            project.view_policy.clone(),
            "Can View",
            Some("Members of a project can always view it."),
        ),
        "edit" => (project.edit_policy.clone(), "Can Edit", None),
        "join" => (
            project.join_policy.clone(),
            "Can Join",
            Some("Users who can edit a project can always join it."),
        ),
        _ => return Err(PageError::NotFound),
    };
    if crate::hovercard::spaces_exist(state).await? {
        return Err(PageError::Fallback(
            "the space section of policy explanations",
        ));
    }
    let icon = phab_app_project::typeahead::Icons::load(state.config())
        .display_icon(&project)
        .and_then(|icon| icon.as_str().map(str::to_owned))
        .ok_or(PageError::Fallback("a project icon which is not a string"))?;
    let described = describe(state, viewer, std::slice::from_ref(&identifier)).await?;
    let policy = &described[&identifier];
    let mut resources = answer.resources(state, viewer).await?;
    let rules = custom_rules(state, viewer, &mut resources, (&identifier, policy)).await?;
    let body = object_section_body(capability_name, policy, &rules);
    // `PhabricatorProjectProjectPHIDType::loadHandles()`.
    let uri = match project
        .primary_slug
        .as_deref()
        .filter(|slug| !slug.is_empty())
    {
        Some(slug) => format!("/tag/{slug}/"),
        None => format!("/project/view/{}/", project.id),
    };
    let name = project.display_name(graph.parent(&project));
    let special = special.map(|rule| {
        format!(
            "<p>This object has special rules which override normal object policy rules:</p>\
             <ul class=\"remarkup-list\"><li class=\"remarkup-list-item\">{rule}</li></ul>"
        )
    });
    let dialog = Dialog {
        title: format!("Policy Details: {name}"),
        class: Some("aphront-access-dialog aphront-policy-explain-dialog"),
        children: Some(LazyHtml(Arc::new(move |resources| {
            let mut html = String::new();
            if let Some(special) = &special {
                html.push_str(&policy_section(
                    resources,
                    "fa-unlock-alt red",
                    "Special Rules",
                    special,
                ));
            }
            html.push_str(&policy_section(
                resources,
                &format!("{icon} bluegrey"),
                "Object Policy",
                &body,
            ));
            html
        }))),
        cancel_uri: uri,
        cancel_text: "Done".to_owned(),
        ..Dialog::default()
    };
    answer.dialog(state, viewer, resources, &dialog).await
}

/// `PhabricatorPolicyExplainController`'s dialog of an object without
/// spaces or extended policies: its special rules (text) and its object
/// section, under the handle's name, icon and URI.
async fn explain_object<S: WebState>(
    state: &S,
    viewer: &WebUser,
    answer: &Answer<'_>,
    (name, uri, icon): (String, String, &str),
    (capability_name, identifier): (&str, String),
    special: &[&str],
) -> Result<axum::response::Response, PageError> {
    let special: Vec<String> = special.iter().map(|rule| escape(rule)).collect();
    explain_object_with_rules(
        state,
        viewer,
        answer,
        (name, uri, icon),
        (capability_name, identifier),
        &special,
    )
    .await
}

/// [`explain_object()`], with special rules as HTML (the inactive rules
/// of a policy codex are in a `span`).
async fn explain_object_with_rules<S: WebState>(
    state: &S,
    viewer: &WebUser,
    answer: &Answer<'_>,
    (name, uri, icon): (String, String, &str),
    (capability_name, identifier): (&str, String),
    special: &[String],
) -> Result<axum::response::Response, PageError> {
    use crate::phui::views::{Dialog, LazyHtml};
    let described = describe(state, viewer, std::slice::from_ref(&identifier)).await?;
    let policy = &described[&identifier];
    let mut resources = answer.resources(state, viewer).await?;
    let rules = custom_rules(state, viewer, &mut resources, (&identifier, policy)).await?;
    let body = object_section_body(capability_name, policy, &rules);
    let special = (!special.is_empty()).then(|| {
        let items = special.iter().fold(String::new(), |mut list, rule| {
            let _ = write!(list, "<li class=\"remarkup-list-item\">{rule}</li>");
            list
        });
        format!(
            "<p>This object has special rules which override normal object policy rules:</p><ul \
             class=\"remarkup-list\">{items}</ul>"
        )
    });
    let icon = format!("{icon} bluegrey");
    let dialog = Dialog {
        title: format!("Policy Details: {name}"),
        class: Some("aphront-access-dialog aphront-policy-explain-dialog"),
        children: Some(LazyHtml(Arc::new(move |resources| {
            let mut html = String::new();
            if let Some(special) = &special {
                html.push_str(&policy_section(
                    resources,
                    "fa-unlock-alt red",
                    "Special Rules",
                    special,
                ));
            }
            html.push_str(&policy_section(resources, &icon, "Object Policy", &body));
            html
        }))),
        cancel_uri: uri,
        cancel_text: "Done".to_owned(),
        ..Dialog::default()
    };
    answer.dialog(state, viewer, resources, &dialog).await
}

/// `PhabricatorPolicyExplainController` for a diff
/// (`/policy/explain/PHID-DIFF-.../view/`, the only capability diffs
/// have): a diff of a revision has the most open policy, the revision's
/// view capability (`getExtendedPolicy()`, its handle as a tag, rendered
/// as the section is built) and inherits its policies
/// (`describeAutomaticCapability()`); a diff without a revision has its
/// own policy and its author's rule, and in a repository the repository's
/// view capability (its handle as a tag). Diffs the viewer can't see are
/// PHP's policy exception ([`hidden_diff()`]).
async fn explain_diff<S: WebState>(
    state: &S,
    viewer: &WebUser,
    answer: &Answer<'_>,
    (phid, capability): (&str, &str),
) -> Result<axum::response::Response, PageError> {
    use crate::phui::views::{Dialog, LazyHtml, Tag};
    // `PhabricatorObjectQuery` finds nothing in an application the viewer
    // can't use.
    if !harbormaster::can_use(state, viewer, "PhabricatorDifferentialApplication").await? {
        return Err(PageError::NotFound);
    }
    let scope = Scope::new(state, viewer);
    let request = scope.request();
    let Some(diff) = phab_app_differential::diff_search::explained_diff(&request, &Phid::new(phid))
        .await
        .map_err(harbormaster::method_error)?
        .ok_or(PageError::NotFound)?
    else {
        return Err(hidden_diff(state, viewer, &request, phid).await?);
    };
    if capability != "view" {
        return Err(PageError::NotFound);
    }
    let (identifier, special) = match &diff.revision {
        Some(_) => (
            most_open_policy(state).to_owned(),
            "This diff is attached to a revision, and inherits its policies.",
        ),
        None => (diff.view_policy.clone(), "The author of a diff can see it."),
    };
    let target = extended_target(state, &scope, &diff).await?;
    let described = describe(state, viewer, std::slice::from_ref(&identifier)).await?;
    let policy = &described[&identifier];
    let mut resources = answer.resources(state, viewer).await?;
    let extended = target.map(|(name, icon, href)| {
        let tag = Tag {
            name,
            icon: Some(icon.to_owned()),
            color: Some("blue".to_owned()),
            href: Some(href),
            ..Tag::default()
        }
        .render(&mut resources);
        format!(
            "<p>To access this object, users must have first have access capabilities on these \
             other objects:</p><ul class=\"remarkup-list\"><li \
             class=\"remarkup-list-item\"><strong>Can View:</strong> {tag}</li></ul>"
        )
    });
    let special = format!(
        "<p>This object has special rules which override normal object policy rules:</p><ul \
         class=\"remarkup-list\"><li class=\"remarkup-list-item\">{special}</li></ul>"
    );
    let rules = custom_rules(state, viewer, &mut resources, (&identifier, policy)).await?;
    let body = object_section_body("Can View", policy, &rules);
    let dialog = Dialog {
        title: format!("Policy Details: Diff {}", diff.id),
        class: Some("aphront-access-dialog aphront-policy-explain-dialog"),
        children: Some(LazyHtml(Arc::new(move |resources| {
            let mut html = String::new();
            if let Some(extended) = &extended {
                html.push_str(&policy_section(
                    resources,
                    "fa-link",
                    "Required Capabilities on Other Objects",
                    extended,
                ));
            }
            html.push_str(&policy_section(
                resources,
                "fa-unlock-alt red",
                "Special Rules",
                &special,
            ));
            // The diff handle's icon (Differential's).
            html.push_str(&policy_section(
                resources,
                "fa-cog bluegrey",
                "Object Policy",
                &body,
            ));
            html
        }))),
        cancel_uri: format!("/differential/diff/{}/", diff.id),
        cancel_text: "Done".to_owned(),
        ..Dialog::default()
    };
    answer.dialog(state, viewer, resources, &dialog).await
}

/// `buildExtendedSection()` of a diff: the handle of the revision, or of
/// the repository of a diff without one, as a tag (`renderTag()`: its full
/// name, the type's icon, blue whatever its status: the viewer, who sees
/// the diff, sees it): name, icon and link.
async fn extended_target<S: WebState>(
    state: &S,
    scope: &Scope,
    diff: &phab_app_differential::diff_search::ExplainedDiff,
) -> Result<Option<(String, &'static str, String)>, PageError> {
    Ok(match (&diff.revision, &diff.repository_phid) {
        (Some(revision), _) => Some((
            format!("D{}: {}", revision.id, revision.title),
            "fa-cog",
            format!("/D{}", revision.id),
        )),
        (None, Some(repository)) => {
            let repository = Phid::new(repository.as_str());
            let handles =
                harbormaster::load_handles(state, scope, std::slice::from_ref(&repository)).await?;
            let hidden = || {
                PageError::Fallback("the policies of diffs in repositories the viewer can't see")
            };
            let handle = handles.get(&repository).ok_or_else(hidden)?;
            let uri = handle.uri.clone().ok_or_else(hidden)?;
            Some((handle.full_name.clone(), "fa-code", uri))
        }
        (None, None) => None,
    })
}

/// The error of `executeOne()` for a diff the viewer can't see: the policy
/// exception of a diff without a revision (titled after its restricted
/// handle, explaining the policy which refused the viewer: its own, or
/// its repository's extended one, with the diff's special rule), a
/// logged-out visitor's login page, or a 404 for a diff whose revision
/// the viewer can't see (`willFilterPage()` drops it).
async fn hidden_diff<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &phab_conduit::ApiRequest<'_>,
    phid: &str,
) -> Result<PageError, PageError> {
    use phab_app_differential::diff_search::{self, DiffLookup};
    let Some(id) = diff_search::id_of(request, &Phid::new(phid))
        .await
        .map_err(harbormaster::method_error)?
    else {
        return Ok(PageError::NotFound);
    };
    match diff_search::lookup(request, id)
        .await
        .map_err(harbormaster::method_error)?
    {
        DiffLookup::NotFound => Ok(PageError::NotFound),
        DiffLookup::Denied { .. } if viewer.is_anonymous() => {
            hidden_object_refusal(state, viewer).await
        }
        DiffLookup::Denied { policy } => Ok(crate::error_pages::view_rejection(
            state,
            "Differential Diff",
            &policy,
            &["The author of a diff can see it."],
            controller(),
        )
        .await),
        DiffLookup::Visible(_) => Ok(PageError::Fallback(
            "the policies of objects the viewer can't see",
        )),
    }
}

/// `PhabricatorPolicyExplainController` for a file
/// (`/policy/explain/PHID-FILE-.../{view|edit}/`): `getPolicy()` (the most
/// open policy for builtin and profile images, "No One" to edit) and
/// `describeAutomaticCapability()`, as the file page's header links to
/// it.
async fn explain_file<S: WebState>(
    state: &S,
    viewer: &WebUser,
    answer: &Answer<'_>,
    (phid, capability): (&str, &str),
) -> Result<axum::response::Response, PageError> {
    // `PhabricatorObjectQuery` finds nothing in an application the viewer
    // can't use.
    if !harbormaster::can_use(state, viewer, "PhabricatorFilesApplication").await? {
        return Err(PageError::NotFound);
    }
    let files = phab_app_files::load_by_phids(state.database(), &[Phid::new(phid)]).await?;
    if files.is_empty() {
        return Err(PageError::NotFound);
    }
    // `PhabricatorFileQuery`'s filter, as the file pages check it: the
    // file's policy, its author, the revisions, diffs, repositories,
    // projects and build logs it is attached to, the original of a
    // thumbnail; files attached to other objects stay PHP's.
    let Some(file) = crate::files::visible_with_logs(state, viewer, files).await? else {
        // `executeOne()`'s policy exception: PHP answers a logged-out
        // visitor's with the login page (the "Login Required" dialog of a
        // workflow request); a user's is PHP's.
        if viewer.is_anonymous() {
            return Err(PageError::PolicyDenied);
        }
        return Err(PageError::Fallback(
            "the policies of objects the viewer can't see",
        ));
    };
    let uploaded = "The user who uploaded a file can always view and edit it.";
    let (identifier, capability_name, special) = match capability {
        "view" => {
            let identifier = if file.is_builtin() || file.metadata_truthy("profile") {
                most_open_policy(state).to_owned()
            } else {
                file.view_policy.clone()
            };
            (
                identifier,
                "Can View",
                vec![
                    uploaded,
                    "Files attached to objects are visible to users who can view those objects.",
                    "Thumbnails are visible only to users who can view the original file.",
                ],
            )
        }
        "edit" => ("no-one".to_owned(), "Can Edit", vec![uploaded]),
        _ => return Err(PageError::NotFound),
    };
    let monogram = file.monogram();
    let icon = crate::files::engines::file_type_icon(&file.name);
    explain_object(
        state,
        viewer,
        answer,
        (monogram.clone(), format!("/{monogram}"), icon),
        (capability_name, identifier),
        &special,
    )
    .await
}

/// The capability of a policy explanation, and its name, for objects
/// with view and edit policies.
fn view_or_edit(capability: &str) -> Result<(Capability, &'static str), PageError> {
    match capability {
        "view" => Ok((Capability::VIEW, "Can View")),
        "edit" => Ok((Capability::EDIT, "Can Edit")),
        _ => Err(PageError::NotFound),
    }
}

/// `PhabricatorPolicyExplainController` for a user
/// (`/policy/explain/PHID-USER-.../{view|edit}/`): `PhabricatorUser`
/// is public to view (even on an install without public access, where
/// the policy is enforced as "All Users" but shown as is); bots and
/// mailing lists are edited by administrators, other users by no one but
/// themselves (`describeAutomaticCapability()`, the edit capability's
/// special rule).
async fn explain_user<S: WebState>(
    state: &S,
    viewer: &WebUser,
    answer: &Answer<'_>,
    (phid, capability): (&str, &str),
) -> Result<axum::response::Response, PageError> {
    // `PhabricatorObjectQuery` finds nothing in an application the viewer
    // can't use.
    if !harbormaster::can_use(state, viewer, "PhabricatorPeopleApplication").await? {
        return Err(PageError::NotFound);
    }
    let users = phab_auth::user::load_users_by_phid(state.database(), &[Phid::new(phid)]).await?;
    let Some(user) = users.into_iter().next() else {
        return Err(PageError::NotFound);
    };
    let (capability, capability_name) = view_or_edit(capability)?;
    let (identifier, special) = if capability == Capability::VIEW {
        ("public", None)
    } else if user.is_system_agent || user.is_mailing_list {
        ("admin", Some("Only you can edit your information."))
    } else {
        ("no-one", Some("Only you can edit your information."))
    };
    explain_object(
        state,
        viewer,
        answer,
        (
            user.user_name.clone(),
            format!("/p/{}/", user.user_name),
            "fa-user",
        ),
        (capability_name, identifier.to_owned()),
        special.as_slice(),
    )
    .await
}

/// `PhabricatorPolicyExplainController` for a build plan
/// (`/policy/explain/PHID-HMCP-.../{view|edit}/`): its policies (an
/// autoplan's are the most open and no one), and the two rules of
/// `HarbormasterBuildPlanPolicyCodex`, which replace the autoplan's
/// automatic capability: active for the edit capability, unless the plan
/// runs with the view capability. A plan the viewer can't see is
/// `executeOne()`'s policy exception: the login page of a visitor,
/// PHP's for users.
async fn explain_build_plan<S: WebState>(
    state: &S,
    viewer: &WebUser,
    answer: &Answer<'_>,
    (phid, capability): (&str, &str),
) -> Result<axum::response::Response, PageError> {
    if !harbormaster::can_use(state, viewer, "PhabricatorHarbormasterApplication").await? {
        return Err(PageError::NotFound);
    }
    let scope = Scope::new(state, viewer);
    let plan = match phab_app_harbormaster::web::plan_by_phid(&scope.request(), &Phid::new(phid))
        .await
        .map_err(crate::harbormaster::method_error)?
    {
        phab_app_harbormaster::web::Lookup::Missing => return Err(PageError::NotFound),
        phab_app_harbormaster::web::Lookup::Denied => {
            return Err(hidden_object_refusal(state, viewer).await?);
        }
        phab_app_harbormaster::web::Lookup::Visible(plan) => plan,
    };
    let (capability, capability_name) = view_or_edit(capability)?;
    let policies = plan.policies(most_open_policy(state));
    let identifier = if capability == Capability::VIEW {
        policies.view
    } else {
        policies.edit
    };
    let active = capability == Capability::EDIT
        && !crate::harbormaster::plan::can_run_without_edit_capability(&plan);
    let special: Vec<String> = [
        "You must have edit permission on this build plan to pause, abort, resume, or \
         restart it.",
        "You must have edit permission on this build plan to run it manually.",
    ]
    .iter()
    .map(|rule| {
        if active {
            escape(rule)
        } else {
            format!(
                "<span class=\"phui-policy-section-view-inactive-rule\">{}</span>",
                escape(rule)
            )
        }
    })
    .collect();
    explain_object_with_rules(
        state,
        viewer,
        answer,
        (
            format!("Plan {} {}", plan.id, plan.name),
            format!("/harbormaster/plan/{}/", plan.id),
            "fa-cubes",
        ),
        (capability_name, identifier),
        &special,
    )
    .await
}

/// `PhabricatorPolicyExplainController` for a buildable
/// (`/policy/explain/PHID-HMBB-.../{view|edit}/`): the policies of the
/// object built, with the rule of `describeAutomaticCapability()`. A
/// buildable whose object the viewer can't see is PHP's refusal or 404,
/// as `hidden_buildable()` tells.
async fn explain_buildable<S: WebState>(
    state: &S,
    viewer: &WebUser,
    answer: &Answer<'_>,
    (phid, capability): (&str, &str),
) -> Result<axum::response::Response, PageError> {
    if !harbormaster::can_use(state, viewer, "PhabricatorHarbormasterApplication").await? {
        return Err(PageError::NotFound);
    }
    let scope = Scope::new(state, viewer);
    let Some(buildable) =
        phab_app_harbormaster::web::buildables_by_phid(&scope.request(), &[Phid::new(phid)])
            .await
            .map_err(crate::harbormaster::method_error)?
            .pop()
    else {
        return Err(hidden_buildable(state, viewer, phid).await?);
    };
    let policies = buildable.policies.ok_or(PageError::Fallback(
        "the policies of objects the viewer can't see",
    ))?;
    let (capability, capability_name) = view_or_edit(capability)?;
    let identifier = if capability == Capability::VIEW {
        policies.view
    } else {
        policies.edit
    };
    let monogram = format!("B{}", buildable.id);
    explain_object(
        state,
        viewer,
        answer,
        (monogram.clone(), format!("/{monogram}"), "fa-ship"),
        (capability_name, identifier),
        &["A buildable inherits policies from the underlying object."],
    )
    .await
}

/// Why a buildable the buildable query didn't return isn't shown:
/// `PhabricatorObjectQuery::executeOne()` raises the policy exceptions of
/// the child query loading its object. A commit of a repository the
/// viewer can't see (`DiffusionCommitQuery::willFilterPage()`) and a diff
/// without revision whose policy excludes the viewer raise it (the
/// refusal); a diff of a hidden revision is dropped quietly, as are
/// objects of applications the viewer can't use
/// (`PhabricatorPHIDType::loadObjects()`) and missing ones: PHP's 404.
async fn hidden_buildable<S: WebState>(
    state: &S,
    viewer: &WebUser,
    phid: &str,
) -> Result<PageError, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT buildablePHID FROM {} WHERE phid = ?",
        database.table("harbormaster", "harbormaster_buildable")
    );
    let row = phab_db::sqlx::query(&sql)
        .bind(phid)
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    let Some(row) = row else {
        return Ok(PageError::NotFound);
    };
    let object = Phid::new(rows::text(&row, "buildablePHID")?);
    let refused = match object.phid_type() {
        PhidType::COMMIT => {
            harbormaster::can_use(state, viewer, "PhabricatorDiffusionApplication").await? && {
                let sql = format!(
                    "SELECT 1 FROM {} WHERE phid = ?",
                    database.table("repository", "repository_commit")
                );
                phab_db::sqlx::query(&sql)
                    .bind(object.as_str())
                    .fetch_optional(database.pool())
                    .await
                    .map_err(phab_db::DbError::from)?
                    .is_some()
            }
        }
        PhidType::DIFF => {
            harbormaster::can_use(state, viewer, "PhabricatorDifferentialApplication").await? && {
                let sql = format!(
                    "SELECT revisionID FROM {} WHERE phid = ?",
                    database.table("differential", "differential_diff")
                );
                let row = phab_db::sqlx::query(&sql)
                    .bind(object.as_str())
                    .fetch_optional(database.pool())
                    .await
                    .map_err(phab_db::DbError::from)?;
                match row {
                    Some(row) => rows::opt_int(&row, "revisionID")?.unwrap_or(0) == 0,
                    None => false,
                }
            }
        }
        _ => return Ok(PageError::Fallback("buildables of other objects")),
    };
    if refused {
        hidden_object_refusal(state, viewer).await
    } else {
        Ok(PageError::NotFound)
    }
}

/// `PhabricatorPolicies::getMostOpenPolicy()`.
fn most_open_policy<S: WebState>(state: &S) -> &'static str {
    if state.config().allow_public() {
        "public"
    } else {
        "users"
    }
}

/// `PhabricatorPolicyExplainController` for a Herald rule
/// (`/policy/explain/PHID-HRUL-.../{view|edit}/`): the most open policy to
/// view; to edit, the application's "Can Manage Global Rules" of global
/// rules and the author of personal ones, with their special rule. Object
/// rules (their object's edit policy) go to PHP.
async fn explain_herald_rule<S: WebState>(
    state: &S,
    viewer: &WebUser,
    answer: &Answer<'_>,
    (phid, capability): (&str, &str),
) -> Result<axum::response::Response, PageError> {
    // `PhabricatorObjectQuery` finds nothing in an application the viewer
    // can't use.
    if !harbormaster::can_use(state, viewer, "PhabricatorHeraldApplication").await? {
        return Err(PageError::NotFound);
    }
    let phids = [Phid::new(phid)];
    let rules = phab_app_herald::web::load_rules(
        state.database(),
        &phab_app_herald::web::RuleFilter {
            phids: Some(&phids),
            ..phab_app_herald::web::RuleFilter::default()
        },
    )
    .await?;
    if rules.is_empty() {
        return Err(PageError::NotFound);
    }
    let scope = Scope::new(state, viewer);
    // `executeOne()` raises a policy exception, which PHP explains.
    let rule = crate::herald::rule::visible_rules(state, &scope, rules)
        .await?
        .pop()
        .ok_or(PageError::Fallback(
            "the policies of objects the viewer can't see",
        ))?;
    let (identifier, capability_name, special) = match (capability, rule.rule_type.as_str()) {
        ("view", _) => (most_open_policy(state).to_owned(), "Can View", None),
        ("edit", "global") => {
            let config = state.config();
            let application = catalog::application("PhabricatorHeraldApplication")
                .ok_or(PageError::Fallback("the policies of an object not ported"))?;
            (
                super::applications::application_policy(
                    application,
                    &ApplicationPolicies::from_config(config),
                    "herald.global",
                    config.allow_public(),
                ),
                "Can Edit",
                Some(
                    "Global Herald rules can be edited by users with the \"Can Manage Global \
                     Rules\" Herald application permission.",
                ),
            )
        }
        ("edit", "personal") => (
            rule.author_phid.as_str().to_owned(),
            "Can Edit",
            Some("A personal rule can only be edited by its owner."),
        ),
        ("edit", _) => {
            return Err(PageError::Fallback("the policies of object Herald rules"));
        }
        _ => return Err(PageError::NotFound),
    };
    let monogram = format!("H{}", rule.id);
    explain_object(
        state,
        viewer,
        answer,
        (monogram.clone(), format!("/{monogram}"), "fa-bullhorn"),
        (capability_name, identifier),
        special.as_slice(),
    )
    .await
}

/// `PhabricatorPolicyExplainController` for a repository
/// (`/policy/explain/PHID-REPO-.../{view|edit}/`): its view and edit
/// policies, without special rules. Installs with Spaces go to PHP.
async fn explain_repository<S: WebState>(
    state: &S,
    viewer: &WebUser,
    answer: &Answer<'_>,
    (phid, capability): (&str, &str),
) -> Result<axum::response::Response, PageError> {
    // `PhabricatorObjectQuery` finds nothing in an application the viewer
    // can't use.
    use phab_app_differential::repository;
    if !harbormaster::can_use(state, viewer, "PhabricatorDiffusionApplication").await? {
        return Err(PageError::NotFound);
    }
    let database = state.database();
    let loaded = repository::load(database, &[Phid::new(phid)]).await?;
    if loaded.is_empty() {
        return Err(PageError::NotFound);
    }
    // `executeOne()` raises a policy exception, which PHP explains.
    let Some(repository) = repository::visible(
        database,
        state.config(),
        &viewer.user.viewer(),
        loaded,
        state.now(),
    )
    .await
    .map_err(|error| PageError::Internal(Box::new(error)))?
    .pop() else {
        return Err(hidden_object_refusal(state, viewer).await?);
    };
    let (capability, capability_name) = match capability {
        "view" => (Capability::VIEW, "Can View"),
        "edit" => (Capability::EDIT, "Can Edit"),
        _ => return Err(PageError::NotFound),
    };
    if crate::hovercard::spaces_exist(state).await? {
        return Err(PageError::Fallback(
            "the space section of policy explanations",
        ));
    }
    let identifier = repository
        .subject()
        .policy(capability)
        .ok_or(PageError::Fallback("an unusual policy"))?
        .to_owned();
    explain_object(
        state,
        viewer,
        answer,
        (repository.monogram(), repository.uri(), "fa-code"),
        (capability_name, identifier),
        &[],
    )
    .await
}

/// The refusal of a commit or repository which exists but which the
/// viewer can't see (`executeOne()`'s policy exception): PHP answers a
/// logged-out visitor's with the login page (the "Login Required" dialog
/// of a workflow request); a user's, and any refusal on an install with
/// Spaces (whose query may find nothing in a space the viewer can't see:
/// a 404), are PHP's.
async fn hidden_object_refusal<S: WebState>(
    state: &S,
    viewer: &WebUser,
) -> Result<PageError, PageError> {
    if viewer.is_anonymous() && !crate::hovercard::spaces_exist(state).await? {
        return Ok(PageError::PolicyDenied);
    }
    Ok(PageError::Fallback(
        "the policies of objects the viewer can't see",
    ))
}

/// `PhabricatorPolicyExplainController` for a commit
/// (`/policy/explain/PHID-CMIT-.../{view|edit}/`): its repository's view
/// policy, "All Users" to edit, and the special rule
/// `describeAutomaticCapability()` always gives. Commits of repositories
/// the viewer can't see, and installs with Spaces, go to PHP.
async fn explain_commit<S: WebState>(
    state: &S,
    viewer: &WebUser,
    answer: &Answer<'_>,
    (phid, capability): (&str, &str),
) -> Result<axum::response::Response, PageError> {
    // `PhabricatorObjectQuery` finds nothing in an application the viewer
    // can't use.
    if !harbormaster::can_use(state, viewer, "PhabricatorDiffusionApplication").await? {
        return Err(PageError::NotFound);
    }
    let database = state.database();
    let phids = [Phid::new(phid)];
    let mut visible = phab_app_differential::commit::load_visible_by_phids(
        database,
        state.config(),
        &viewer.user.viewer(),
        &phids,
        state.now(),
    )
    .await
    .map_err(|error| PageError::Internal(Box::new(error)))?;
    let Some(commit) = visible.remove(&phids[0]) else {
        // `executeOne()` raises a policy exception for a commit which
        // exists, which PHP explains.
        let sql = format!(
            "SELECT 1 FROM {} WHERE phid = ?",
            database.table("repository", "repository_commit")
        );
        let exists = phab_db::sqlx::query(&sql)
            .bind(phid)
            .fetch_optional(database.pool())
            .await
            .map_err(phab_db::DbError::from)?
            .is_some();
        return Err(if exists {
            hidden_object_refusal(state, viewer).await?
        } else {
            PageError::NotFound
        });
    };
    let (identifier, capability_name) = match capability {
        "view" => (
            commit
                .repository
                .subject()
                .policy(Capability::VIEW)
                .ok_or(PageError::Fallback("an unusual policy"))?
                .to_owned(),
            "Can View",
        ),
        // `PhabricatorPolicies::POLICY_USER`.
        "edit" => ("users".to_owned(), "Can Edit"),
        _ => return Err(PageError::NotFound),
    };
    if crate::hovercard::spaces_exist(state).await? {
        return Err(PageError::Fallback(
            "the space section of policy explanations",
        ));
    }
    // The handle's name (with an unreachable commit's rewrite hint) and
    // URI; the Diffusion application's icon, as the type has none.
    let handles = harbormaster::load_handles(state, &Scope::new(state, viewer), &phids).await?;
    let handle = handles
        .get(&phids[0])
        .filter(|handle| handle.uri.is_some())
        .ok_or(PageError::Fallback("handles Rust can't render"))?;
    explain_object(
        state,
        viewer,
        answer,
        (
            handle.name.clone(),
            handle.uri.clone().unwrap_or_default(),
            "fa-code",
        ),
        (capability_name, identifier),
        &["Commits inherit the policies of the repository they belong to."],
    )
    .await
}

/// `getRuleDescription()` of the `PhabricatorPolicyRule` classes, and
/// whether their value is a tokenizer's PHIDs
/// (`getRequiredHandlePHIDsForSummary()`).
const RULE_DESCRIPTIONS: &[(&str, &str, bool)] = &[
    ("PhabricatorUsersPolicyRule", "users", true),
    (
        "PhabricatorAdministratorsPolicyRule",
        "administrators",
        false,
    ),
    (
        "PhabricatorProjectsPolicyRule",
        "members of any project",
        true,
    ),
    (
        "PhabricatorProjectsAllPolicyRule",
        "members of all projects",
        true,
    ),
    ("PhabricatorLunarPhasePolicyRule", "when the moon", false),
    (
        "PhabricatorSubscriptionsSubscribersPolicyRule",
        "subscribers",
        false,
    ),
    (
        "PhabricatorProjectMembersPolicyRule",
        "members of project",
        false,
    ),
    (
        "PhabricatorDifferentialReviewersPolicyRule",
        "reviewers",
        false,
    ),
    (
        "PhabricatorCalendarEventHostPolicyRule",
        "event host",
        false,
    ),
    (
        "PhabricatorCalendarEventInviteesPolicyRule",
        "event invitees",
        false,
    ),
];

/// A custom policy (`PHID-PLCY-...`): its rules and default action, or
/// `None` if there is no such policy (`PhabricatorPolicyQuery`).
pub(crate) async fn load_custom<S: WebState>(
    state: &S,
    phid: &str,
) -> Result<Option<(Value, String)>, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT rules, defaultAction FROM {} WHERE phid = ?",
        database.table("policy", "policy")
    );
    let row = phab_db::sqlx::query(&sql)
        .bind(phid)
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    let Some(row) = row else {
        return Ok(None);
    };
    Ok(Some((
        rows::json(&row, "rules")?,
        rows::text(&row, "defaultAction")?,
    )))
}

/// A rule of a custom policy, as the rules view shows it.
struct ShownRule<'a> {
    action: &'a str,
    description: &'static str,
    /// The objects of a tokenizer's value, shown as handles.
    phids: Option<Vec<Phid>>,
    /// Any other value, as HTML.
    text: String,
}

/// The rules of a custom policy as the rules view shows them, or PHP's
/// for rules of classes PHP doesn't have (on which it fails) and values it
/// would render other than as text.
fn shown_rules(rules: &Value) -> Result<Vec<ShownRule<'_>>, PageError> {
    let unusual = || PageError::Fallback("an unusual custom policy");
    let rules = rules.as_array().ok_or_else(unusual)?;
    let mut shown = Vec::with_capacity(rules.len());
    for rule in rules {
        let class = rule
            .get("rule")
            .and_then(Value::as_str)
            .ok_or_else(unusual)?;
        let &(_, description, tokenizer) = RULE_DESCRIPTIONS
            .iter()
            .find(|(known, ..)| *known == class)
            .ok_or_else(unusual)?;
        let action = rule
            .get("action")
            .and_then(Value::as_str)
            .ok_or_else(unusual)?;
        let value = rule.get("value").unwrap_or(&Value::Null);
        let (phids, text) = match value {
            Value::Array(list) if tokenizer && !list.is_empty() => {
                let phids = list
                    .iter()
                    .map(|phid| phid.as_str().map(Phid::new))
                    .collect::<Option<Vec<_>>>()
                    .ok_or_else(unusual)?;
                (Some(phids), String::new())
            }
            Value::Null => (None, String::new()),
            Value::Array(list) if list.is_empty() => (None, String::new()),
            Value::String(text) if !tokenizer => (None, escape(text)),
            _ => return Err(unusual()),
        };
        shown.push(ShownRule {
            action,
            description,
            phids,
            text,
        });
    }
    Ok(shown)
}

/// The projects among `objects` which have no handle and don't exist:
/// `PhabricatorHandleQuery` gives them an empty handle, "Unknown Object
/// (Project)". Other objects without a handle are left to
/// [`crate::revision_view::Handles::hovercard()`], which hands them to PHP.
async fn unknown_projects<S: WebState>(
    state: &S,
    objects: &[Phid],
    handles: &crate::revision_view::Handles,
) -> Result<std::collections::HashSet<Phid>, PageError> {
    let mut candidates: Vec<Phid> = objects
        .iter()
        .filter(|phid| {
            phid.phid_type() == phab_core::PhidType::PROJECT
                && !handles.links.contains_key(*phid)
                && !handles.restricted.contains_key(*phid)
        })
        .cloned()
        .collect();
    candidates.sort();
    candidates.dedup();
    if candidates.is_empty() {
        return Ok(std::collections::HashSet::new());
    }
    let existing: std::collections::HashSet<Phid> =
        phab_app_project::storage::load_by_phid(state.database(), &candidates)
            .await?
            .into_iter()
            .map(|project| project.phid)
            .collect();
    Ok(candidates
        .into_iter()
        .filter(|phid| !existing.contains(phid))
        .collect())
}

/// `renderHovercardLink()` of an object which doesn't exist: a `span`
/// (no URI), named after its type, without the lock of hidden objects.
fn unknown_hovercard(resources: &mut crate::phui::Resources, phid: &Phid) -> String {
    resources.init_behavior("phui-hovercards");
    let meta = resources.add_metadata(serde_json::json!({
        "hovercardSpec": {"objectPHID": phid.as_str()},
    }));
    format!(
        "<span class=\"phui-handle\" data-sigil=\"hovercard\" data-meta=\"{meta}\">Unknown \
         Object (Project)</span>"
    )
}

/// `PhabricatorPolicyRulesView` in PHP's markup: the rules, their handle
/// lists (inline `PHUIHandleListView`s) and the default action.
pub(crate) struct RulesView {
    rules: Vec<(String, &'static str, Option<Vec<Phid>>, String)>,
    default_action: String,
    handles: crate::revision_view::Handles,
    /// `wip/search-tail-7`: the projects of the rules which don't exist,
    /// whose handles PHP names "Unknown Object (Project)".
    unknown: std::collections::HashSet<Phid>,
}

impl std::fmt::Debug for RulesView {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RulesView")
            .field("default_action", &self.default_action)
            .finish_non_exhaustive()
    }
}

impl RulesView {
    /// Loads the handles of the rules.
    pub(crate) async fn load<S: WebState>(
        state: &S,
        viewer: &WebUser,
        rules: &Value,
        default_action: &str,
    ) -> Result<Self, PageError> {
        let shown = shown_rules(rules)?;
        let objects: Vec<Phid> = shown
            .iter()
            .filter_map(|rule| rule.phids.as_ref())
            .flatten()
            .cloned()
            .collect();
        let handles = crate::revision_view::load_handles(state, viewer, &objects).await?;
        let unknown = unknown_projects(state, &objects, &handles).await?;
        Ok(Self {
            rules: shown
                .into_iter()
                .map(|rule| {
                    (
                        rule.action.to_owned(),
                        rule.description,
                        rule.phids,
                        rule.text,
                    )
                })
                .collect(),
            default_action: default_action.to_owned(),
            handles,
            unknown,
        })
    }

    /// `render()`.
    pub(crate) fn render(
        &self,
        resources: &mut crate::phui::Resources,
    ) -> Result<String, PageError> {
        use crate::phui::views::Icon;
        resources.require("policy-transaction-detail-css");
        let mut html =
            "<p class=\"policy-transaction-detail-intro\">These rules are processed in order:</p>"
                .to_owned();
        for (action, description, phids, text) in &self.rules {
            let icon = if action == "allow" {
                "fa-check-circle green"
            } else {
                "fa-minus-circle red"
            };
            // `ucfirst()`.
            let mut verb = action.clone();
            if let Some(first) = verb.get_mut(0..1) {
                first.make_ascii_uppercase();
            }
            let icon = Icon {
                text: Some(format!("{verb} {description}")),
                ..Icon::new(icon)
            }
            .render(resources);
            let value = match phids {
                Some(phids) => {
                    let links = phids
                        .iter()
                        .map(|phid| {
                            if self.unknown.contains(phid) {
                                Ok(unknown_hovercard(resources, phid))
                            } else {
                                self.handles.hovercard(resources, phid, None)
                            }
                        })
                        .collect::<Result<Vec<_>, _>>()?;
                    format!("<span class=\"\">{}</span>", links.join(", "))
                }
                None => text.clone(),
            };
            let _ = write!(
                html,
                "<div class=\"policy-transaction-detail-row\">{icon}{value}</div>"
            );
        }
        let _ = write!(
            html,
            "<p class=\"policy-transaction-detail-end\">If no rules match, <b>{}</b> all other \
             users.</p>",
            escape(&self.default_action)
        );
        Ok(html)
    }
}

/// `PhabricatorPolicyRulesView`: the rules of a custom policy, in order,
/// with what they apply to, and its default action. Rules of classes PHP
/// doesn't have (on which it fails) and values it would render other than
/// as text go to PHP.
pub(crate) async fn rules_html<S: WebState>(
    state: &S,
    viewer: &WebUser,
    rules: &Value,
    default_action: &str,
) -> Result<String, PageError> {
    let shown = shown_rules(rules)?;
    let objects: Vec<Phid> = shown
        .iter()
        .filter_map(|rule| rule.phids.as_ref())
        .flatten()
        .cloned()
        .collect();
    let handles = if objects.is_empty() {
        HashMap::new()
    } else {
        harbormaster::load_handles(state, &Scope::new(state, viewer), &objects).await?
    };
    let mut html =
        "<p class=\"policy-transaction-detail-intro\">These rules are processed in order:</p>"
            .to_owned();
    for rule in shown {
        let icon = if rule.action == "allow" {
            "fa-check-circle green"
        } else {
            "fa-minus-circle red"
        };
        // `ucfirst()`.
        let mut verb = rule.action.to_owned();
        if let Some(first) = verb.get_mut(0..1) {
            first.make_ascii_uppercase();
        }
        let value = match &rule.phids {
            Some(phids) => phids
                .iter()
                .map(|phid| harbormaster::handle(&handles, phid).short_link_html())
                .collect::<Vec<_>>()
                .join(", "),
            None => rule.text,
        };
        let _ = write!(
            html,
            "<div class=\"policy-transaction-detail-row\"><span class=\"fa {icon}\" \
             aria-hidden=\"true\"></span> {} {}",
            escape(&verb),
            rule.description
        );
        if !value.is_empty() {
            let _ = write!(html, " <span>{value}</span>");
        }
        html.push_str("</div>");
    }
    let _ = write!(
        html,
        "<p class=\"policy-transaction-detail-end\">If no rules match, <b>{}</b> all other \
         users.</p>",
        escape(default_action)
    );
    Ok(html)
}
