//! `/applications/edit/<class>/` (`PhabricatorApplicationEditController`):
//! the form of an application's policies, PHP's page byte for byte in the
//! Phabricator style and a form of the Rust templates in the modern
//! style; and `/applications/panel/<class>/<panel>/<path>`
//! (`PhabricatorApplicationPanelController`), whose two panels (the
//! storage engines of Files and Search) answer every request with a 404.
//!
//! Both load the application as PHP's `PhabricatorApplicationQuery`
//! requiring `CAN_VIEW` and `CAN_EDIT` does: a 404 for a class which isn't
//! an application, then the policy exception of the view capability, then
//! the edit capability's.
//!
//! Left to PHP (`421`): the form's posts (they write
//! `phabricator.application-settings`, the configuration Rust reads at
//! startup), `policy.locked`, `policy.allow-public` or public policies,
//! policies of users other than the viewer, and what the policy control
//! leaves to PHP (spaces, favorite projects).

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::{IntoResponse, Response};
use phab_policy::ApplicationPolicies;

use super::applications::{APPLICATION, application_policy, capabilities};
use super::catalog::{self, Application};
use super::phabricator_lists::{APPLICATION_ENGINE, APPLICATIONS, APPLICATIONS_DIALOG};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::error_pages::Controller;
use crate::login::request::LoginRequest;
use crate::phui::Resources;
use crate::phui::form::{self, Control, PolicyChoice};
use crate::phui::page::{self, Chrome};
use crate::phui::views::{Crumb, Header, ObjectBox};
use crate::policy_control::Policies;
use crate::state::WebState;
use crate::style::Style;
use crate::viewer::WebUser;

/// `getCapabilityTemplatePHIDType()` of the capabilities with a template.
fn template(capability: &str) -> Option<&'static str> {
    Some(match capability {
        "differential.default.view" => "DREV",
        "diffusion.default.view" | "diffusion.default.edit" => "REPO",
        "project.default.view" | "project.default.edit" | "project.default.join" => "PROJ",
        "files.default.view" => "FILE",
        "harbomaster.plan.default.view" | "harbormaster.plan.default.edit" => "HMCP",
        "spaces.default.view" | "spaces.default.edit" => "SPCE",
        _ => return None,
    })
}

/// The object policies of a template's object (`getObjectPolicyRules()`
/// with `canApplyToObject()`): key, name and icon.
fn template_rules(template: &str) -> &'static [(&'static str, &'static str, &'static str)] {
    match template {
        "DREV" => &[
            ("differential.reviewers", "Reviewers", "fa-cube"),
            ("subscriptions.subscribers", "Subscribers", "fa-cube"),
        ],
        "PROJ" => &[("project.members", "Project Members", "fa-users")],
        "FILE" | "HMCP" => &[("subscriptions.subscribers", "Subscribers", "fa-cube")],
        _ => &[],
    }
}

/// `isCapabilityEditable()`.
fn is_editable(application: &Application, capability: &str) -> bool {
    match capability {
        "view" => application.can_uninstall,
        "edit" => true,
        other => application
            .capabilities
            .iter()
            .find(|custom| custom.key == other)
            .is_none_or(|custom| custom.editable),
    }
}

/// `getCapabilityCaption()`, as HTML.
fn caption(application: &Application, capability: &str) -> Option<String> {
    match capability {
        "view" if !application.can_uninstall => {
            Some("This application is required, so all users must have access to it.".to_owned())
        }
        "view" | "edit" => None,
        other => application
            .capabilities
            .iter()
            .find(|custom| custom.key == other)
            .and_then(|custom| custom.caption.clone())
            .filter(|caption| !caption.is_empty()),
    }
}

/// The controller of the policy exceptions: the application's crumbs.
fn controller() -> Controller {
    Controller::new(&APPLICATIONS_DIALOG, "/applications/")
}

/// The application of `class` as `PhabricatorApplicationQuery` loads it
/// requiring the view and edit capabilities: a 404 for no such
/// application, a policy exception for each capability the viewer lacks.
async fn load<S: WebState>(
    state: &S,
    viewer: &WebUser,
    class: &str,
) -> Result<&'static Application, PageError> {
    viewer.require_application(state, APPLICATION).await?;
    let application = catalog::application(class).ok_or(PageError::NotFound)?;
    let can_view = viewer
        .can_view_applications(state, &[application.class.as_str()])
        .await?
        .first()
        .copied()
        .unwrap_or(false);
    if !can_view {
        return Err(crate::error_pages::application_view_rejection(
            state,
            &application.class,
            controller(),
        )
        .await);
    }
    if !super::policy::can_edit_application(state, viewer, application).await? {
        let config = state.config();
        let policies = ApplicationPolicies::from_config(config);
        let edit_policy = application_policy(application, &policies, "edit", config.allow_public());
        return Err(crate::error_pages::edit_rejection(
            state,
            viewer,
            (&application.name, &edit_policy),
            &[],
            controller(),
        )
        .await);
    }
    Ok(application)
}

/// `/applications/panel/<class>/<panel>/<path>`: the storage engine panels
/// of Files (`storage`) and Search (`search`) answer every request with
/// `Aphront404Response`, as do panels the application doesn't have.
pub(crate) async fn panel<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path(params): Path<Vec<(String, String)>>,
) -> Result<Response, PageError> {
    let value = |key: &str| {
        params
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.clone())
            .unwrap_or_default()
    };
    load(state.as_ref(), &viewer, &value("class")).await?;
    Err(PageError::NotFound)
}

/// A control of the form: a policy control, or the static description of
/// a policy which can't be edited.
enum Field {
    Policy {
        capability: String,
        label: String,
        value: String,
        groups: Vec<(&'static str, Vec<PolicyChoice>)>,
        edit_uri: String,
        caption: Option<String>,
    },
    Static {
        label: String,
        name: &'static str,
        html: String,
        caption: Option<String>,
    },
}

/// The form's fields, in `getCapabilities()` order.
async fn fields<S: WebState>(
    state: &S,
    viewer: &WebUser,
    application: &Application,
) -> Result<Vec<Field>, PageError> {
    let config = state.config();
    if config.allow_public() {
        return Err(PageError::Fallback("policy controls with public policies"));
    }
    if config
        .value("policy.locked")
        .is_some_and(|locked| locked.as_object().is_some_and(|map| !map.is_empty()))
    {
        return Err(PageError::Fallback("locked policies"));
    }
    let policies = ApplicationPolicies::from_config(config);
    let capabilities = capabilities(application);
    let values: Vec<String> = capabilities
        .iter()
        .map(|(capability, _)| application_policy(application, &policies, capability, false))
        .collect();
    for value in &values {
        if value == "public" {
            return Err(PageError::Fallback("public application policies"));
        }
        if value.starts_with("PHID-USER-") && value != viewer.user.phid.as_str() {
            return Err(PageError::Fallback("application policies of other users"));
        }
    }
    let value_refs: Vec<&str> = values.iter().map(String::as_str).collect();
    let phid = application.phid();
    let mut fields = Vec::new();
    for ((capability, label), value) in capabilities.into_iter().zip(&values) {
        let caption = caption(application, &capability);
        if !is_editable(application, &capability) {
            // `renderPolicyDescriptions()`: the capability's link.
            let name = match value.as_str() {
                "users" => "All Users",
                "admin" => "Administrators",
                "no-one" => "No One",
                _ => return Err(PageError::Fallback("an unusual policy description")),
            };
            fields.push(Field::Static {
                label,
                name,
                html: format!(
                    "<a href=\"/policy/explain/{}/{}/\" data-sigil=\"workflow\">{name}</a>",
                    escape(&phid),
                    escape(&capability)
                ),
                caption,
            });
            continue;
        }
        let template = template(&capability);
        let rules = template.map_or(&[][..], template_rules);
        let loaded = Policies::load(state, viewer, &value_refs, rules).await?;
        let value = if value.is_empty() {
            "users".to_owned()
        } else {
            value.clone()
        };
        let groups = loaded.groups(&capability, &value)?;
        let edit_uri = match template {
            Some(template) => format!("/policy/edit/template/{template}/"),
            None => format!("/policy/edit/object/{phid}/"),
        };
        fields.push(Field::Policy {
            capability,
            label,
            value,
            groups,
            edit_uri,
            caption,
        });
    }
    Ok(fields)
}

/// The form's post when every editable policy is posted unchanged: PHP's
/// editor applies no transaction, and only queues its publish task (with
/// a feed story, `isNewObject` as the application has no ID), then
/// redirects to the application. Posts changing a policy write
/// `phabricator.application-settings`, which Rust reads at startup: they
/// go to PHP.
async fn save_unchanged<S: WebState>(
    state: &S,
    viewer: &WebUser,
    application: &Application,
    request: LoginRequest,
) -> Result<Response, PageError> {
    if !crate::workflow::is_form_post(&request) {
        return Err(PageError::Fallback("saving application policies"));
    }
    crate::web_edit::check_form_post(state, viewer, &request)?;
    let policies = ApplicationPolicies::from_config(state.config());
    for (capability, _) in capabilities(application) {
        if !is_editable(application, &capability) {
            continue;
        }
        let old = application_policy(application, &policies, &capability, false);
        let new = request.str(&format!("policy:{capability}"));
        if old.is_empty() || new != Some(old.as_str()) {
            return Err(PageError::Fallback("saving application policies"));
        }
    }
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    let object = application.phid();
    let actor = viewer.user.phid.as_str();
    let data = phab_core::php::json_encode(&serde_json::json!({
        "objectPHID": object,
        "actorPHID": actor,
        "xactionPHIDs": [],
        "state": {
            "parentMessageID": null,
            "isNewObject": true,
            "heraldEmailPHIDs": [],
            "heraldForcedEmailPHIDs": [],
            "heraldHeader": null,
            "mailToPHIDs": [],
            "mailCCPHIDs": [],
            "feedNotifyPHIDs": [],
            "feedRelatedPHIDs": [object, actor],
            "feedShouldPublish": true,
            "mailShouldSend": false,
            "mustEncrypt": [],
            "mailStamps": [],
            "mailUnexpandablePHIDs": [],
            "mailMutedPHIDs": [],
            "webhookMap": [],
            "silent": null,
            "sendHistory": false,
            "excludeMailRecipientPHIDs": [],
            "custom": [],
            "custom.encoding": [],
        },
    }));
    let database = state.database();
    let mut connection = database
        .pool()
        .acquire()
        .await
        .map_err(phab_db::DbError::from)?;
    let task = phab_db::worker::Task {
        class: "PhabricatorApplicationTransactionPublishWorker",
        data: &data,
        priority: phab_db::worker::PRIORITY_ALERTS,
        object_phid: Some(&object),
    };
    phab_db::worker::schedule_task(&mut connection, database, task, state.now()).await?;
    let view_uri = format!("/applications/view/{}/", application.class);
    Ok(request.redirect(state.config(), &view_uri))
}

/// An option of the modern form's policy selects.
pub(crate) struct ModernOption {
    value: String,
    label: String,
    selected: bool,
}

/// A field of the modern form.
pub(crate) struct ModernField {
    name: String,
    label: String,
    /// The options' groups (policy types), for an editable policy.
    groups: Vec<(String, Vec<ModernOption>)>,
    /// The policy's name, for a policy which can't be edited.
    fixed: Option<String>,
    /// The caption, as HTML.
    caption: Option<String>,
}

/// The form in the modern style.
#[derive(askama::Template)]
#[template(path = "application_edit.html")]
pub(crate) struct ModernEditPage {
    shell: crate::shell::Shell,
    title: String,
    action: String,
    fields: Vec<ModernField>,
    cancel: String,
}

/// `PhabricatorPolicyType::getPolicyTypeName()`.
fn group_name(kind: &str) -> &'static str {
    match kind {
        "global" => "Basic Policies",
        "object" => "Object Policies",
        "user" => "User Policies",
        "custom" => "Advanced",
        "project" => "Members of Project...",
        _ => "",
    }
}

/// `GET|POST /applications/edit/<class>/`: posts which save the policies
/// unchanged are Rust's ([`save_unchanged()`]), others go to PHP.
#[expect(
    clippy::too_many_lines,
    reason = "PHP's controller in one method: the checks, the form and both styles' pages"
)]
#[expect(
    clippy::too_many_arguments,
    reason = "the request's parts, as axum hands them"
)]
pub(crate) async fn edit<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    style: Style,
    method: Method,
    headers: HeaderMap,
    Path(class): Path<String>,
    uri: Uri,
    body: axum::body::Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    if method != Method::GET {
        // The application loads first: its 404 and policy exceptions.
        let application = load(state, &viewer, &class).await?;
        let request = LoginRequest::new(method, uri, headers, &body);
        return save_unchanged(state, &viewer, application, request).await;
    }
    if let Some(reason) = page::unsupported_request(uri.query()) {
        return Err(PageError::Fallback(reason));
    }
    let application = load(state, &viewer, &class).await?;
    let fields = fields(state, &viewer, application).await?;
    let view_uri = format!("/applications/view/{}/", application.class);
    if style != Style::Phabricator {
        let title = format!("Edit Policies: {}", application.name);
        let current = uri.path_and_query().map_or("/", |path| path.as_str());
        let fields = fields
            .into_iter()
            .map(|field| match field {
                Field::Policy {
                    capability,
                    label,
                    value,
                    groups,
                    caption,
                    ..
                } => ModernField {
                    name: format!("policy:{capability}"),
                    label,
                    groups: groups
                        .into_iter()
                        .map(|(kind, choices)| {
                            (
                                group_name(kind).to_owned(),
                                choices
                                    .into_iter()
                                    .filter(|choice| !choice.key.starts_with("select:"))
                                    .map(|choice| ModernOption {
                                        selected: choice.key == value,
                                        value: choice.key,
                                        label: choice.name,
                                    })
                                    .collect::<Vec<_>>(),
                            )
                        })
                        .filter(|(_, options)| !options.is_empty())
                        .collect(),
                    fixed: None,
                    caption,
                },
                Field::Static {
                    label,
                    name,
                    caption,
                    ..
                } => ModernField {
                    name: String::new(),
                    label,
                    groups: Vec::new(),
                    fixed: Some(name.to_owned()),
                    caption,
                },
            })
            .collect();
        return Ok(crate::response::Page(ModernEditPage {
            shell: crate::shell::Shell::for_user(state.config(), &viewer, &title, current),
            title,
            action: uri.path().to_owned(),
            fields,
            cancel: view_uri,
        })
        .into_response());
    }

    let chrome = Chrome::load(state, &viewer, &headers).await?;
    let mut resources = Resources::new(0);
    let mut controls: Vec<Control> = fields
        .into_iter()
        .map(|field| {
            let (control, caption) = match field {
                Field::Policy {
                    capability,
                    label,
                    value,
                    groups,
                    edit_uri,
                    caption,
                } => (
                    Control::Policy {
                        label,
                        name: format!("policy:{capability}"),
                        value,
                        capability,
                        groups,
                        edit_uri,
                    },
                    caption,
                ),
                Field::Static {
                    label,
                    html,
                    caption,
                    ..
                } => (Control::Static { label, html }, caption),
            };
            match caption {
                Some(caption) => Control::Captioned(Box::new(control), caption),
                None => control,
            }
        })
        .collect();
    controls.push(Control::SubmitCancel {
        value: "Save Policies".to_owned(),
        cancel_uri: view_uri.clone(),
    });
    let csrf_token = viewer.csrf_token.clone();
    let user_name = viewer.user.user_name.clone();
    let mut object_box = ObjectBox::new();
    object_box.header_text = Some("Policies".to_owned());
    object_box.background = Some("phui-box-blue-property".to_owned());
    object_box.children = Box::new(move |resources: &mut Resources| {
        form::form_view_with(resources, &csrf_token, &user_name, None, &[], &controls)
    });
    // `PHUITwoColumnView` renders its footer, then its header.
    let footer = object_box.render(&mut resources);
    let header = Header {
        icon: Some("fa-pencil".to_owned()),
        ..Header::new(format!("Edit Policies: {}", application.name))
    }
    .render(&mut resources);
    let body = crate::phui::views::two_column_footer(&mut resources, &header, &footer);
    let page = page::Page {
        title: application.name.clone(),
        application: &APPLICATIONS,
        crumb_actions: Vec::new(),
        crumbs: vec![
            Crumb {
                name: APPLICATIONS.name.to_owned(),
                href: Some("/applications/".to_owned()),
                icon: Some(APPLICATIONS.icon.to_owned()),
            },
            Crumb {
                name: application.name.clone(),
                href: Some(view_uri),
                icon: None,
            },
            Crumb {
                name: "Edit Policies".to_owned(),
                href: None,
                icon: None,
            },
        ],
        crumbs_border: true,
        nav: None,
        application_menu: APPLICATION_ENGINE.navigation(None),
        classes: Vec::new(),
    };
    let config = state.config();
    let html = chrome.render(&mut resources, config, &page, &body, &headers)?;
    Ok(page::html_response(config, &headers, state.now(), html))
}
