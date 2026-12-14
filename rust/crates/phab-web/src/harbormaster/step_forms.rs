//! The forms of build steps:
//!
//! - `/harbormaster/step/add/<plan>/` (`HarbormasterStepAddController`):
//!   the step implementations of this install, by group, each linking to
//!   its creation form;
//! - `/harbormaster/step/edit/<id>/` (`HarbormasterStepEditController`):
//!   the name, the settings and the description of a step, saved through
//!   the editor of `harbormaster.step.edit` with a web content source
//!   (`edit_step_from_web()`).
//!
//! - `/harbormaster/step/new/<plan>/<class>/` (the same controller): the
//!   post creating a step, through `create_step_from_web()`.
//!
//! Left to PHP (`421`): the creation form itself, new steps with
//! dependencies, steps of implementations Rust doesn't know, dependency
//! changes, required settings left empty,
//! edits without effect, workflow requests and invalid CSRF tokens. Plans
//! and steps the viewer can't edit raise PHP's policy exception.

use std::sync::Arc;

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::{IntoResponse, Response};
use phab_app_harbormaster::step_edit::StepForm;

use phab_app_harbormaster::web::{self as harbormaster, Lookup, Step};
use serde_json::{Map, Value};

use super::command::digits;
use super::{Scope, method_error};
use crate::error::PageError;
use crate::login::request::LoginRequest;
use crate::response::Page;
use crate::shell::Shell;
use crate::state::WebState;
use crate::system::{Body, Item, List, PageBuilder, Section, SystemPage};
use crate::viewer::WebUser;
use crate::web_edit;

/// A step implementation of this install: class, name, group key, whether
/// only applications create it (`shouldRequireAutotargeting()`), and its
/// generic description.
const IMPLEMENTATIONS: [(&str, &str, &str, bool, &str); 5] = [
    (
        "HarbormasterAbortOlderBuildsBuildStepImplementation",
        "Abort Older Builds",
        "harbormaster.control",
        false,
        "When building a revision, abort copies of this build plan which are currently \
         running against older diffs.",
    ),
    (
        "HarbormasterArcLintBuildStepImplementation",
        "Arcanist Lint Results",
        "harbormaster.builtin",
        true,
        "Automatic `arc lint` step.",
    ),
    (
        "HarbormasterArcUnitBuildStepImplementation",
        "Arcanist Unit Results",
        "harbormaster.builtin",
        true,
        "Automatic `arc unit` step.",
    ),
    (
        "HarbormasterHTTPRequestBuildStepImplementation",
        "Make HTTP Request",
        "harbormaster.external",
        false,
        "Make an HTTP request.",
    ),
    (
        "HarbormasterWaitForPreviousBuildStepImplementation",
        "Wait for Previous Commits to Build",
        "harbormaster.control",
        false,
        "Wait for previous commits to finish building the current plan before continuing.",
    ),
];

/// `HarbormasterBuildStepGroup::getAllEnabledGroups()`: key, name and
/// `shouldShowIfEmpty()`.
const GROUPS: [(&str, &str, bool); 5] = [
    ("harbormaster.builtin", "Builtins", false),
    (
        "harbormaster.external",
        "Interacting with External Build Systems",
        true,
    ),
    ("harbormaster.control", "Flow Control", false),
    ("harbormaster.prototype", "Prototypes", false),
    ("harbormaster.other", "Other Build Steps", false),
];

/// The plan `id`, which the viewer must be able to edit.
async fn editable_plan<S: WebState>(
    state: &S,
    viewer: &WebUser,
    id: i64,
) -> Result<harbormaster::Plan, PageError> {
    viewer
        .require_application(state, super::APPLICATION)
        .await?;
    let scope = Scope::new(state, viewer);
    let request = scope.request();
    let plan = match harbormaster::plan(&request, id)
        .await
        .map_err(method_error)?
    {
        Lookup::Visible(plan) => plan,
        Lookup::Missing => return Err(PageError::NotFound),
        Lookup::Denied => return Err(PageError::PolicyDenied),
    };
    let can_edit = harbormaster::can_edit_plans(&request, std::slice::from_ref(&plan))
        .await
        .map_err(method_error)?;
    if !can_edit.first().copied().unwrap_or(false) {
        return Err(super::plan::edit_rejection(state, viewer, &plan).await);
    }
    Ok(plan)
}

/// `GET /harbormaster/step/add/<plan>/`.
pub(crate) async fn add<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path(id): Path<String>,
    uri: Uri,
) -> Result<Page<SystemPage>, PageError> {
    let state = state.as_ref();
    let id = digits(&id)?;
    let plan = editable_plan(state, &viewer, id).await?;
    crate::system::no_query(&uri)?;
    let mut page = PageBuilder::new("Add Build Step")
        .title(format!("Plan {}", plan.id))
        .icon("fa-plus-square");
    for (group, name, show_if_empty) in GROUPS {
        let mut steps: Vec<_> = IMPLEMENTATIONS
            .iter()
            .filter(|(_, _, key, automatic, _)| *key == group && !automatic)
            .collect();
        // `msort($all, 'getName')`.
        steps.sort_by_key(|(_, name, ..)| *name);
        if steps.is_empty() && !show_if_empty {
            continue;
        }
        let items = steps
            .iter()
            .map(|(class, name, _, _, description)| Item {
                name: (*name).to_owned(),
                uri: Some(format!("/harbormaster/step/new/{}/{class}/", plan.id)),
                attributes_html: vec![crate::diff_html::escape(description)],
                ..Item::default()
            })
            .collect();
        page = page.section(Section::new(
            name,
            Body::List(List {
                items,
                empty: "This group has no available build steps.".to_owned(),
            }),
        ));
    }
    Ok(page.build(state, &viewer, &uri))
}

/// A setting of the edit form: its raw key, label, options (none for a
/// text field) and value.
pub(crate) struct Field {
    key: &'static str,
    label: &'static str,
    options: Vec<(&'static str, &'static str)>,
    value: String,
}

/// A setting of a form: its raw key, its label and its options (none for
/// a text field).
type FieldSpec = (
    &'static str,
    &'static str,
    Vec<(&'static str, &'static str)>,
);

/// The settings of `HarbormasterHTTPRequestBuildStepImplementation` the
/// form shows, then the "When Complete" setting of the implementations
/// which wait for messages.
fn http_fields() -> Vec<FieldSpec> {
    vec![
        ("uri", "URI", Vec::new()),
        (
            "method",
            "HTTP Method",
            vec![
                ("POST", "POST"),
                ("GET", "GET"),
                ("PUT", "PUT"),
                ("DELETE", "DELETE"),
            ],
        ),
        ("content_type", "Content-Type header", Vec::new()),
        ("http_body", "HTTP Body", Vec::new()),
        (
            "builtin.wait-for-message",
            "When Complete",
            vec![
                ("continue", "Continue Build Normally"),
                ("wait", "Wait For Message"),
            ],
        ),
    ]
}

/// The raw keys of the HTTP step's settings, in the order of its custom
/// fields (the header has none).
const HTTP_KEYS: [&str; 5] = [
    "uri",
    "method",
    "content_type",
    "http_body",
    "builtin.wait-for-message",
];

#[derive(Template)]
#[template(path = "hm_step_edit.html")]
pub(crate) struct EditPage {
    shell: Shell,
    id: i64,
    implementation: &'static str,
    name: String,
    fields: Vec<Field>,
    depends_on: Vec<String>,
    description: String,
}

/// The step `id` the viewer may edit, and its implementation's name.
async fn editable_step<S: WebState>(
    state: &S,
    viewer: &WebUser,
    id: i64,
) -> Result<(Step, &'static str), PageError> {
    viewer
        .require_application(state, super::APPLICATION)
        .await?;
    let scope = Scope::new(state, viewer);
    let request = scope.request();
    let step = match harbormaster::step(&request, id)
        .await
        .map_err(method_error)?
    {
        Lookup::Visible(step) => step,
        Lookup::Missing => return Err(PageError::NotFound),
        Lookup::Denied => return Err(PageError::PolicyDenied),
    };
    let plans = harbormaster::plans_by_phid(&request, std::slice::from_ref(&step.plan_phid))
        .await
        .map_err(method_error)?;
    let plan = plans.get(&step.plan_phid).ok_or(PageError::NotFound)?;
    let can_edit = harbormaster::can_edit_plans(&request, std::slice::from_ref(plan))
        .await
        .map_err(method_error)?;
    if !can_edit.first().copied().unwrap_or(false) {
        return Err(super::plan::step_edit_rejection(state, viewer, &step, plan).await);
    }
    let (_, implementation, ..) = IMPLEMENTATIONS
        .iter()
        .find(|(class, ..)| *class == step.class_name)
        .ok_or(PageError::Fallback(
            "a step implementation Rust doesn't know",
        ))?;
    Ok((step, implementation))
}

fn is_http(step: &Step) -> bool {
    step.class_name == "HarbormasterHTTPRequestBuildStepImplementation"
}

/// The form, with the step's values.
fn edit_page(
    shell: Shell,
    step: &Step,
    implementation: &'static str,
) -> Result<EditPage, PageError> {
    let specs = if is_http(step) {
        http_fields()
    } else {
        Vec::new()
    };
    let fields = specs
        .into_iter()
        .map(|(key, label, options)| {
            let value = match step.details.get(key) {
                Some(Value::String(text)) => text.clone(),
                _ => String::new(),
            };
            Field {
                key,
                label,
                options,
                value,
            }
        })
        .collect();
    let depends_on = match step.details.get("dependsOn") {
        Some(Value::Array(list)) => list
            .iter()
            .map(|phid| phid.as_str().map(str::to_owned))
            .collect::<Option<_>>()
            .ok_or(PageError::Fallback("unusual step dependencies"))?,
        None | Some(Value::Null) => Vec::new(),
        Some(_) => return Err(PageError::Fallback("unusual step dependencies")),
    };
    Ok(EditPage {
        shell,
        id: step.id,
        implementation,
        name: step.name.clone().unwrap_or_default(),
        fields,
        depends_on,
        description: step.description.clone(),
    })
}

/// What the form posts, as PHP's controller reads it.
fn posted_form(form: &LoginRequest, is_http: bool) -> Result<StepForm, PageError> {
    let text = |key: &str| -> Result<Option<String>, PageError> {
        match form.str(key) {
            Some(value) if value.contains('\r') => {
                Err(PageError::Fallback("values with carriage returns"))
            }
            other => Ok(other.map(str::to_owned)),
        }
    };
    // `getArr('dependsOn')`, which must be a list.
    let mut depends_on = Vec::new();
    for (index, (key, value)) in form.array("dependsOn").into_iter().enumerate() {
        if !key.is_empty() && key != index.to_string() {
            return Err(PageError::Fallback("unusual step dependencies"));
        }
        depends_on.push(value);
    }
    let mut fields = Map::new();
    if is_http {
        for key in HTTP_KEYS {
            let value = text(&format!("std:harbormaster:core:{key}"))?
                .filter(|value| !value.is_empty())
                .map_or(Value::Null, Value::String);
            fields.insert(key.to_owned(), value);
        }
    }
    Ok(StepForm {
        name: text("name")?,
        description: text("description")?,
        depends_on,
        fields,
    })
}

/// `GET|POST /harbormaster/step/edit/<id>/`.
pub(crate) async fn edit<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path(id): Path<String>,
    method: Method,
    (uri, headers): (Uri, HeaderMap),
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    let id = digits(&id)?;
    let (step, implementation) = editable_step(state, &viewer, id).await?;
    let form = LoginRequest::new(method, uri.clone(), headers, &body);
    if form.exists("__ajax__") || form.exists("__wflow__") {
        return Err(PageError::Fallback("a workflow request"));
    }
    if !form.is_post() {
        let shell = Shell::for_user(state.config(), &viewer, implementation, current(&uri));
        return Ok(Page(edit_page(shell, &step, implementation)?).into_response());
    }
    web_edit::check_form_post(state, &viewer, &form)?;
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    let step_form = posted_form(&form, is_http(&step))?;
    let context = web_edit::context(state);
    let request = web_edit::request(state, &context, &viewer, Map::new());
    phab_app_harbormaster::step_edit::edit_step_from_web(&request, id, step_form)
        .await
        .map_err(method_error)?;
    Ok(form.redirect(state.config(), &format!("/harbormaster/step/view/{id}/")))
}

/// `GET|POST /harbormaster/step/new/<plan>/<class>/`: the creation form,
/// left to PHP, and its post. Plans the viewer can't edit raise PHP's
/// policy exception; implementations which don't exist or which only
/// applications create are PHP's 404.
pub(crate) async fn create<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path((plan, class)): Path<(String, String)>,
    method: Method,
    (uri, headers): (Uri, HeaderMap),
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    let plan = editable_plan(state, &viewer, digits(&plan)?).await?;
    if !phab_app_harbormaster::step_edit::can_create_manually(&class) {
        return Err(PageError::NotFound);
    }
    let form = LoginRequest::new(method, uri, headers, &body);
    if form.exists("__ajax__") || form.exists("__wflow__") {
        return Err(PageError::Fallback("a workflow request"));
    }
    if !form.is_post() {
        return Err(PageError::Fallback("the creation form of a build step"));
    }
    web_edit::check_form_post(state, &viewer, &form)?;
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    let step_form = posted_form(
        &form,
        class == "HarbormasterHTTPRequestBuildStepImplementation",
    )?;
    let context = web_edit::context(state);
    let request = web_edit::request(state, &context, &viewer, Map::new());
    let id =
        phab_app_harbormaster::step_edit::create_step_from_web(&request, &plan, &class, step_form)
            .await
            .map_err(method_error)?;
    Ok(form.redirect(state.config(), &format!("/harbormaster/step/view/{id}/")))
}

fn current(uri: &Uri) -> &str {
    uri.path_and_query().map_or("/", |path| path.as_str())
}
