//! The pages of build step forms in the Phabricator style, as PHP renders
//! them:
//!
//! - the list of step implementations (`HarbormasterStepAddController`);
//! - the form of a step, new or existing (`HarbormasterStepEditController`):
//!   the name, the implementation's settings (its custom fields), the
//!   dependencies and the description in a blue box, then the build
//!   variables and, for an existing step, its timeline; with PHP's
//!   validation error once posted (a required setting left empty).

use axum::http::HeaderMap;
use axum::response::Response;
use phab_app_harbormaster::web::{self as harbormaster, Plan, Step, TransactionTable};
use serde_json::{Map, Value, json};

use super::phabricator::{HARBORMASTER, PLAN_ENGINE, PhuiTimeline, crumbs, step_title};
use super::{Scope, method_error};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::phui::Resources;
use crate::phui::form::{Control, Token};
use crate::phui::page::{self, Chrome, Page};
use crate::phui::views::{Attribute, Header, ObjectBox, ObjectItem, ObjectList};
use crate::state::WebState;
use crate::viewer::WebUser;

/// A setting of an implementation (`getFieldSpecifications()`, then the
/// header and the select of the implementations which wait for
/// messages): its raw key and how the form shows it.
pub(super) enum Setting {
    /// A text field, required or not.
    Text {
        key: &'static str,
        label: &'static str,
        required: bool,
    },
    Select {
        key: &'static str,
        label: &'static str,
        options: &'static [(&'static str, &'static str)],
        /// Its remarkup instructions, shown before it.
        instructions: Option<&'static str>,
    },
    /// A header (`'type' => 'header'`), which has no value.
    Header(&'static str),
}

/// `HarbormasterBuildStepCoreCustomField`'s instructions of
/// `builtin.wait-for-message`.
const WAIT_INSTRUCTIONS: &str = "After completing this build step Harbormaster can continue the \
     build normally, or it can pause the build and wait for a message. If you are using this \
     build step to trigger some work in an external system, you may want wait for that system \
     to perform the work and report results back.\n\nIf you select **Continue Build Normally**, \
     the build plan will proceed once this step finishes.\n\nIf you select **Wait For \
     Message**, the build plan will pause indefinitely once this step finishes. To resume the \
     build, an external system must call `harbormaster.sendmessage` with the build target \
     PHID, and either `\"pass\"` or `\"fail\"` to indicate the result for this step. After the \
     result is recorded, the build plan will resume.";

/// The settings of `HarbormasterHTTPRequestBuildStepImplementation`.
const HTTP_SETTINGS: &[Setting] = &[
    Setting::Text {
        key: "uri",
        label: "URI",
        required: true,
    },
    Setting::Select {
        key: "method",
        label: "HTTP Method",
        options: &[
            ("POST", "POST"),
            ("GET", "GET"),
            ("PUT", "PUT"),
            ("DELETE", "DELETE"),
        ],
        instructions: None,
    },
    Setting::Text {
        key: "content_type",
        label: "Content-Type header",
        required: false,
    },
    Setting::Text {
        key: "http_body",
        label: "HTTP Body",
        required: false,
    },
    Setting::Header("Next Steps"),
    Setting::Select {
        key: "builtin.wait-for-message",
        label: "When Complete",
        options: &[
            ("continue", "Continue Build Normally"),
            ("wait", "Wait For Message"),
        ],
        instructions: Some(WAIT_INSTRUCTIONS),
    },
];

/// `getEditInstructions()` of `HarbormasterAbortOlderBuildsBuildStepImplementation`.
const ABORT_INSTRUCTIONS: &str = "When run against a revision, this build step will abort any \
older copies of
the same build plan which are currently running against older diffs.

There are some nuances to the behavior:

  - if this build step is triggered manually, it won't abort anything;
  - this build step won't abort manual builds;
  - this build step won't abort anything if the diff it is building isn't
    the active diff when it runs.

Build results on outdated diffs often aren't very important, so this may
reduce build queue load without any substantial cost.";

/// The settings of an implementation, and its edit instructions.
pub(super) fn settings(class: &str) -> (&'static [Setting], Option<&'static str>) {
    match class {
        "HarbormasterHTTPRequestBuildStepImplementation" => (HTTP_SETTINGS, None),
        "HarbormasterAbortOlderBuildsBuildStepImplementation" => (&[], Some(ABORT_INSTRUCTIONS)),
        _ => (&[], None),
    }
}

/// `HarbormasterBuild::getAvailableBuildVariables()`, sorted by name.
const VARIABLES: [(&str, &str); 17] = [
    ("build.id", "The ID of the current build."),
    (
        "build.phid",
        "The object PHID of the Harbormaster Build being built.",
    ),
    ("buildable.commit", "The commit identifier, if applicable."),
    (
        "buildable.container.phid",
        "The object PHID of the container (usually a revision or repository) for the object \
         being built.",
    ),
    ("buildable.diff", "The differential diff ID, if applicable."),
    (
        "buildable.object.phid",
        "The object PHID of the object (usually a diff or commit) being built.",
    ),
    (
        "buildable.phid",
        "The object PHID of the Harbormaster Buildable being built.",
    ),
    (
        "buildable.revision",
        "The differential revision ID, if applicable.",
    ),
    (
        "initiator.phid",
        "The PHID of the user or Object that initiated the build, if applicable.",
    ),
    ("repository.callsign", "The callsign of the repository."),
    ("repository.phid", "The PHID of the repository."),
    (
        "repository.staging.ref",
        "The ref name for this change in the staging repository.",
    ),
    (
        "repository.staging.uri",
        "The URI of the staging repository.",
    ),
    (
        "repository.uri",
        "The URI to clone or checkout the repository from.",
    ),
    (
        "repository.vcs",
        "The version control system, either \"svn\", \"hg\" or \"git\".",
    ),
    ("step.timestamp", "The current UNIX timestamp."),
    ("target.phid", "The PHID of the current build target."),
];

/// The remarkup of `renderBuildVariablesTable()`.
fn variables_text() -> String {
    let mut rows = vec![
        "The following variables can be used in most fields. To reference a variable, use \
         `${name}` in a field."
            .to_owned(),
        "| Variable | Description |".to_owned(),
        "|---|---|".to_owned(),
    ];
    for (name, description) in VARIABLES {
        rows.push(format!("| `{name}` | {description} |"));
    }
    rows.join("\n")
}

/// What the step form shows: the step's values, or those posted with
/// PHP's validation errors.
pub(super) struct StepForm<'a> {
    pub(super) plan: &'a Plan,
    /// The step, `None` for a new one.
    pub(super) step: Option<&'a Step>,
    pub(super) class: &'a str,
    pub(super) implementation: &'static str,
    pub(super) name: String,
    pub(super) description: String,
    pub(super) depends_on: Vec<String>,
    /// The settings' values, by raw key.
    pub(super) values: Map<String, Value>,
    /// The messages of the validation exception; a form with errors was
    /// posted.
    pub(super) errors: Vec<String>,
}

/// The tokens of the dependencies (`HarbormasterBuildDependencyDatasource`,
/// from the steps' handles); dependencies on steps the viewer can't load
/// go to PHP.
async fn dependency_tokens(scope: &Scope, depends_on: &[String]) -> Result<Vec<Token>, PageError> {
    let request = scope.request();
    let steps = harbormaster::steps_by_phid(&request, depends_on)
        .await
        .map_err(method_error)?;
    depends_on
        .iter()
        .map(|phid| {
            let step = steps
                .iter()
                .find(|step| step.phid.as_str() == phid)
                .ok_or(PageError::Fallback("dependencies PHP shows as unknown"))?;
            let name = harbormaster::step_name(step).ok_or(PageError::Fallback(
                "a step implementation Rust doesn't know",
            ))?;
            Ok(Token {
                key: phid.clone(),
                value: format!("Build Step {}: {name}", step.id),
                icon: Some("fa-ship".to_owned()),
                color: Some("blue".to_owned()),
                kind: "object",
            })
        })
        .collect()
}

/// The form of a build step, as `HarbormasterStepEditController` renders
/// it.
#[expect(
    clippy::too_many_lines,
    reason = "PHP renders it in one method, whose order the metadata follows"
)]
pub(super) async fn step_form_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    form: StepForm<'_>,
) -> Result<Response, PageError> {
    let StepForm {
        plan,
        step,
        class,
        implementation,
        name,
        description,
        depends_on,
        values,
        errors,
    } = form;
    let submitted = !errors.is_empty();
    let scope = Scope::new(state, viewer);
    let as_viewer = viewer.user.viewer();
    let (settings, instructions) = settings(class);
    let tokens = dependency_tokens(&scope, &depends_on).await?;

    let mut controls = Vec::new();
    if let Some(text) = instructions {
        let html = crate::remarkup::render_instructions(state, &as_viewer, &[text])
            .await?
            .remove(0);
        controls.push(Control::Instructions(
            String::from_utf8_lossy(html.as_bytes()).into_owned(),
        ));
    }
    controls.push(Control::EditText {
        label: "Name".to_owned(),
        name: "name".to_owned(),
        value: Some(name),
        required: !submitted,
        caption: None,
    });
    controls.push(Control::Divider);
    let value = |key: &str| match values.get(key) {
        Some(Value::String(text)) if !text.is_empty() => Some(text.clone()),
        _ => None,
    };
    for setting in settings {
        match setting {
            Setting::Text {
                key,
                label,
                required,
            } => {
                let value = value(key);
                let control = Control::EditText {
                    label: (*label).to_owned(),
                    name: format!("std:harbormaster:core:{key}"),
                    required: *required && !submitted,
                    value: value.clone(),
                    caption: None,
                };
                controls.push(if *required && submitted && value.is_none() {
                    Control::Error(Box::new(control), "Required".to_owned())
                } else {
                    control
                });
            }
            Setting::Select {
                key,
                label,
                options,
                instructions,
            } => {
                if let Some(text) = instructions {
                    let html = crate::remarkup::render_instructions(state, &as_viewer, &[text])
                        .await?
                        .remove(0);
                    controls.push(Control::Instructions(
                        String::from_utf8_lossy(html.as_bytes()).into_owned(),
                    ));
                }
                controls.push(Control::Select {
                    label: (*label).to_owned(),
                    name: format!("std:harbormaster:core:{key}"),
                    value: value(key),
                    options: options
                        .iter()
                        .map(|(value, label)| ((*value).to_owned(), (*label).to_owned()))
                        .collect(),
                });
            }
            Setting::Header(text) => controls.push(Control::Static {
                label: String::new(),
                html: crate::phui::div("phabricator-standard-custom-field-header", &escape(text)),
            }),
        }
    }
    controls.push(Control::Divider);
    let parameters = json!({
        "planPHID": plan.phid.as_str(),
        "stepPHID": step.map(|step| step.phid.as_str()),
    });
    controls.push(Control::SourceTokenizer {
        label: "Depends On".to_owned(),
        name: "dependsOn".to_owned(),
        src: format!(
            "/typeahead/class/HarbormasterBuildDependencyDatasource/?parameters={}",
            String::from_utf8_lossy(&phab_remarkup::uri::urlencode(
                phab_core::php::json_encode(&parameters).as_bytes()
            ))
        ),
        placeholder: "Type another build step name...".to_owned(),
        tokens,
    });
    controls.push(Control::Remarkup {
        label: "Description".to_owned(),
        name: "description".to_owned(),
        value: description,
        required: false,
        chunk_threshold: Some(4_194_304),
    });
    let plan_uri = format!("/harbormaster/plan/{}/", plan.id);
    let cancel_uri = match step {
        Some(step) => format!("/harbormaster/step/view/{}/", step.id),
        None => plan_uri.clone(),
    };
    controls.push(Control::SubmitCancel {
        value: if step.is_some() {
            "Save Build Step"
        } else {
            "Create Build Step"
        }
        .to_owned(),
        cancel_uri: cancel_uri.clone(),
    });

    let variables = crate::remarkup::render_instructions(state, &as_viewer, &[&variables_text()])
        .await?
        .remove(0);
    let variables = String::from_utf8_lossy(variables.as_bytes()).into_owned();
    let transactions = match step {
        Some(step) => {
            harbormaster::transactions(state.database(), TransactionTable::Step, &step.phid).await?
        }
        None => Vec::new(),
    };
    let is_http = class == "HarbormasterHTTPRequestBuildStepImplementation";
    let timeline = match step {
        Some(_) => Some(
            PhuiTimeline::load(state, (&scope, viewer), &transactions, |transaction| {
                step_title(transaction, is_http)
            })
            .await?,
        ),
        None => None,
    };
    let chrome = Chrome::load(state, viewer, headers).await?;

    let mut resources = Resources::new(0);
    let csrf = viewer.csrf_token.clone();
    let user_name = viewer.user.user_name.clone();
    let mut form_box = ObjectBox::new();
    form_box.header_text = Some("Step".to_owned());
    form_box.background = Some("phui-box-blue-property".to_owned());
    form_box.validation_errors = errors;
    {
        let (csrf, user_name) = (csrf.clone(), user_name.clone());
        form_box.children = Box::new(move |resources: &mut Resources| {
            crate::phui::form::form_view_with(resources, &csrf, &user_name, None, &[], &controls)
        });
    }
    let mut footer = form_box.render(&mut resources);
    let mut variables_box = ObjectBox::new();
    variables_box.header_text = Some("Build Variables".to_owned());
    variables_box.background = Some("phui-box-blue-property".to_owned());
    variables_box.children = Box::new(move |resources: &mut Resources| {
        crate::phui::form::form_view_with(
            resources,
            &csrf,
            &user_name,
            None,
            &[],
            &[Control::Instructions(variables)],
        )
    });
    footer.push_str(&variables_box.render(&mut resources));
    if let (Some(timeline), Some(step)) = (&timeline, step) {
        footer.push_str(&timeline.render(&mut resources, &chrome, &step.phid)?);
    }
    let (title, icon) = match step {
        Some(_) => (format!("Edit Step: {implementation}"), "fa-pencil"),
        None => (format!("New Step: {implementation}"), "fa-plus-square"),
    };
    let header = Header {
        icon: Some(icon.to_owned()),
        ..Header::new(title)
    }
    .render(&mut resources);
    let body = crate::phui::views::two_column_footer(&mut resources, &header, &footer);
    let plan_crumb = format!("Plan {}", plan.id);
    let mut trail = vec![
        ("Build Plans", Some("/harbormaster/plan/".to_owned())),
        (plan_crumb.as_str(), Some(plan_uri)),
    ];
    let step_crumb = step.map(|step| format!("Step {}", step.id));
    match &step_crumb {
        Some(step_crumb) => {
            trail.push((step_crumb.as_str(), Some(cancel_uri)));
            trail.push(("Edit Step", None));
        }
        None => trail.push(("Add Step", None)),
    }
    let page = Page {
        title: implementation.to_owned(),
        application: &HARBORMASTER,
        crumb_actions: Vec::new(),
        crumbs: crumbs(&trail),
        crumbs_border: true,
        nav: None,
        application_menu: PLAN_ENGINE.navigation(None),
        classes: Vec::new(),
    };
    let html = chrome.render(&mut resources, state.config(), &page, &body, headers)?;
    Ok(page::html_response(
        state.config(),
        headers,
        state.now(),
        html,
    ))
}

/// A group of step implementations of the list: its name, and its
/// implementations (name, class and description).
pub(super) type Group = (
    &'static str,
    Vec<(&'static str, &'static str, &'static str)>,
);

/// `HarbormasterStepAddController`'s page: a blue box per group, listing
/// its implementations.
pub(super) async fn step_add_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    (plan, block): (&Plan, i64),
    groups: Vec<Group>,
) -> Result<Response, PageError> {
    let chrome = Chrome::load(state, viewer, headers).await?;
    let mut resources = Resources::new(block);
    let mut footer = String::new();
    for (group, steps) in groups {
        let items = steps
            .into_iter()
            .map(|(name, class, description)| ObjectItem {
                header: name.to_owned(),
                href: Some(format!("/harbormaster/step/new/{}/{class}/", plan.id)),
                attributes: vec![Attribute::Html(escape(description))],
                ..ObjectItem::default()
            })
            .collect();
        let mut list_box = ObjectBox::new();
        list_box.header_text = Some(group.to_owned());
        list_box.background = Some("phui-box-blue-property".to_owned());
        let list = ObjectList {
            items,
            no_data: Some("This group has no available build steps.".to_owned()),
            ..ObjectList::default()
        };
        list_box.children = Box::new(move |resources: &mut Resources| list.render(resources));
        footer.push_str(&list_box.render(&mut resources));
    }
    let header = Header {
        icon: Some("fa-plus-square".to_owned()),
        ..Header::new("Add Build Step".to_owned())
    }
    .render(&mut resources);
    let body = crate::phui::views::two_column_footer(&mut resources, &header, &footer);
    let plan_crumb = format!("Plan {}", plan.id);
    let page = Page {
        title: format!("{plan_crumb} \u{b7} Add Build Step"),
        application: &HARBORMASTER,
        crumb_actions: Vec::new(),
        crumbs: crumbs(&[
            ("Build Plans", Some("/harbormaster/plan/".to_owned())),
            (
                &plan_crumb,
                Some(format!("/harbormaster/plan/{}/", plan.id)),
            ),
            ("Add Build Step", None),
        ]),
        crumbs_border: true,
        nav: None,
        application_menu: PLAN_ENGINE.navigation(None),
        classes: Vec::new(),
    };
    let html = chrome.render(&mut resources, state.config(), &page, &body, headers)?;
    Ok(page::html_response(
        state.config(),
        headers,
        state.now(),
        html,
    ))
}
