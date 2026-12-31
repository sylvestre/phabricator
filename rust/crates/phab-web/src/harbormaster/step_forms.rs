//! The forms of build steps:
//!
//! - `/harbormaster/step/add/<plan>/` (`HarbormasterStepAddController`):
//!   the step implementations of this install, by group, each linking to
//!   its creation form;
//! - `/harbormaster/step/edit/<id>/` (`HarbormasterStepEditController`):
//!   the name, the settings, the dependencies and the description of a
//!   step, saved through the editor of `harbormaster.step.edit` with a web
//!   content source (`edit_step_from_web()`), edits without effect
//!   included (the controller continues on no effect);
//! - `/harbormaster/step/new/<plan>/<class>/` (the same controller): the
//!   creation form and its post, through `create_step_from_web()`.
//!
//! The Phabricator style draws PHP's forms (`step_pages`), and the form
//! again with "URI is required." when the required URI is left empty.
//! Left to PHP (`421`): the modern style's creation form and error forms,
//! steps of implementations Rust doesn't know, dependencies on steps PHP
//! shows as unknown, workflow requests and invalid CSRF tokens. Plans and
//! steps the viewer can't edit raise PHP's policy exception.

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
use crate::system::{Body, Item, List, PageBuilder, Section};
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
        Lookup::Denied => {
            return Err(super::plan::view_rejection(state, &request, (id, false)).await);
        }
    };
    let can_edit = harbormaster::can_edit_plans(&request, std::slice::from_ref(&plan))
        .await
        .map_err(method_error)?;
    if !can_edit.first().copied().unwrap_or(false) {
        return Err(super::plan::edit_rejection(state, viewer, &plan).await);
    }
    Ok(plan)
}

/// The groups of the step implementations a plan's steps are made of, as
/// `HarbormasterStepAddController` lists them: the enabled groups in
/// their order, each with its implementations which aren't automatic, by
/// name; empty groups only when they show anyway.
fn implementation_groups() -> Vec<super::step_pages::Group> {
    let mut groups = Vec::new();
    for (group, name, show_if_empty) in GROUPS {
        let mut steps: Vec<_> = IMPLEMENTATIONS
            .iter()
            .filter(|(_, _, key, automatic, _)| *key == group && !automatic)
            .map(|(class, name, _, _, description)| (*name, *class, *description))
            .collect();
        // `msort($all, 'getName')`.
        steps.sort_by_key(|(name, ..)| *name);
        if steps.is_empty() && !show_if_empty {
            continue;
        }
        groups.push((name, steps));
    }
    groups
}

/// `/harbormaster/step/add/`, `/harbormaster/step/edit/` and
/// `/harbormaster/step/delete/`, without the ID their routes leave
/// optional (`(?:(?P<id>\d+)/)?`): the plan or step query of the null ID
/// finds nothing, PHP's 404 whatever the method. The controllers aren't
/// public: a logged-out visitor gets the login page.
pub(crate) async fn without_id<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
) -> Result<Response, PageError> {
    viewer
        .require_application(state.as_ref(), super::APPLICATION)
        .await?;
    Err(PageError::NotFound)
}

/// `GET|POST /harbormaster/step/add/<plan>/`. The controller reads no
/// form: a post is a get. "Add Build Step" is a workflow link for viewers
/// who can't edit the plan (`setWorkflow(!$can_edit)`), whose policy
/// exception is the workflow's dialog; PHP answers a workflow request of
/// a viewer who can with the page, in the request's metadata block.
pub(crate) async fn add<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path(id): Path<String>,
    method: Method,
    (uri, headers): (Uri, HeaderMap),
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    let request = LoginRequest::new(method, uri.clone(), headers.clone(), &body);
    let workflow = crate::error_pages::workflow_style(&request);
    super::dialogs::workflow_result(workflow, add_page(state, &viewer, id, request).await)
}

async fn add_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    id: String,
    request: LoginRequest,
) -> Result<Response, PageError> {
    let id = digits(&id)?;
    let plan = editable_plan(state, viewer, id).await?;
    let (uri, headers) = (&request.uri, request.headers());
    crate::system::no_query(uri)?;
    if crate::style::Style::from_headers(headers) == crate::style::Style::Phabricator {
        if crate::workflow::is_quicksand(&request) {
            return Err(PageError::Fallback("Quicksand requests"));
        }
        // `CelerityStaticResourceResponse` reads `__metablock__` from any
        // request.
        let block = crate::hovercard::metadata_block(
            request.str("__metablock__").map(str::to_owned).as_ref(),
        )?;
        return super::step_pages::step_add_page(
            state,
            viewer,
            headers,
            (&plan, block),
            implementation_groups(),
        )
        .await;
    }
    if request.is_post() {
        return Err(PageError::Fallback("posts in the modern style"));
    }
    let mut page = PageBuilder::new("Add Build Step")
        .title(format!("Plan {}", plan.id))
        .icon("fa-plus-square");
    for (name, steps) in implementation_groups() {
        let items = steps
            .iter()
            .map(|(name, class, description)| Item {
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
    Ok(page.build(state, viewer, uri).into_response())
}

/// A setting of the edit form: its raw key, label, options (none for a
/// text field) and value.
pub(crate) struct Field {
    key: &'static str,
    label: &'static str,
    options: Vec<(&'static str, &'static str)>,
    value: String,
    /// PHP's short message of the field's error.
    error: Option<&'static str>,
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
    title: String,
    action: String,
    cancel: String,
    submit: &'static str,
    name: String,
    fields: Vec<Field>,
    depends_on: Vec<String>,
    description: String,
    /// PHP's validation errors of a refused post.
    errors: Vec<String>,
}

/// Where the modern form of a step posts: an existing step's, or the
/// creation form of `class` on plan `plan`.
enum ModernTarget<'a> {
    Edit(i64),
    New(i64, &'a str),
}

/// The modern form of a step of `implementation`: its settings from
/// `values` (`getDetail()` of each, or the posted ones), and PHP's errors
/// of a refused post, the required settings left empty marked.
fn modern_page(
    (shell, target, implementation): (Shell, ModernTarget<'_>, &'static str),
    http: bool,
    (name, description, depends_on): (String, String, Vec<String>),
    values: &Map<String, Value>,
    errors: Vec<String>,
) -> EditPage {
    let specs = if http { http_fields() } else { Vec::new() };
    let fields = specs
        .into_iter()
        .map(|(key, label, options)| {
            let value = match values.get(key) {
                Some(Value::String(text)) => text.clone(),
                _ => String::new(),
            };
            Field {
                error: (key == "uri" && value.is_empty() && !errors.is_empty())
                    .then_some("Required"),
                key,
                label,
                options,
                value,
            }
        })
        .collect();
    let (title, action, cancel, submit) = match target {
        ModernTarget::Edit(id) => (
            format!("Edit Step: {implementation}"),
            format!("/harbormaster/step/edit/{id}/"),
            format!("/harbormaster/step/view/{id}/"),
            "Save Build Step",
        ),
        ModernTarget::New(plan, class) => (
            format!("Add Step: {implementation}"),
            format!("/harbormaster/step/new/{plan}/{class}/"),
            format!("/harbormaster/plan/{plan}/"),
            "Create Build Step",
        ),
    };
    EditPage {
        shell,
        title,
        action,
        cancel,
        submit,
        name,
        fields,
        depends_on,
        description,
        errors,
    }
}

/// The step `id` the viewer may edit, and its implementation's name.
async fn editable_step<S: WebState>(
    state: &S,
    viewer: &WebUser,
    id: i64,
) -> Result<(Step, harbormaster::Plan, &'static str), PageError> {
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
        Lookup::Denied => {
            return Err(super::plan::view_rejection(state, &request, (id, true)).await);
        }
    };
    let plans = harbormaster::plans_by_phid(&request, std::slice::from_ref(&step.plan_phid))
        .await
        .map_err(method_error)?;
    let plan = plans
        .get(&step.plan_phid)
        .cloned()
        .ok_or(PageError::NotFound)?;
    let can_edit = harbormaster::can_edit_plans(&request, std::slice::from_ref(&plan))
        .await
        .map_err(method_error)?;
    if !can_edit.first().copied().unwrap_or(false) {
        return Err(super::plan::step_edit_rejection(state, viewer, &step, &plan).await);
    }
    let (_, implementation, ..) = IMPLEMENTATIONS
        .iter()
        .find(|(class, ..)| *class == step.class_name)
        .ok_or(PageError::Fallback(
            "a step implementation Rust doesn't know",
        ))?;
    Ok((step, plan, implementation))
}

fn is_http(step: &Step) -> bool {
    step.class_name == "HarbormasterHTTPRequestBuildStepImplementation"
}

/// `getDetail('dependsOn', array())`: the PHIDs of the steps a step
/// depends on.
fn dependencies(step: &Step) -> Result<Vec<String>, PageError> {
    match step.details.get("dependsOn") {
        Some(Value::Array(list)) => list
            .iter()
            .map(|phid| phid.as_str().map(str::to_owned))
            .collect::<Option<_>>()
            .ok_or(PageError::Fallback("unusual step dependencies")),
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(_) => Err(PageError::Fallback("unusual step dependencies")),
    }
}

/// The form, with the step's values.
fn edit_page(
    shell: Shell,
    step: &Step,
    implementation: &'static str,
) -> Result<EditPage, PageError> {
    let depends_on = dependencies(step)?;
    let shown = (
        step.name.clone().unwrap_or_default(),
        step.description.clone(),
        depends_on,
    );
    let target = (shell, ModernTarget::Edit(step.id), implementation);
    Ok(modern_page(
        target,
        is_http(step),
        shown,
        &step.details,
        Vec::new(),
    ))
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

/// Whether the request is answered in the Phabricator style.
fn is_phabricator(headers: &HeaderMap) -> bool {
    crate::style::Style::from_headers(headers) == crate::style::Style::Phabricator
}

/// The checks of a form's page in the Phabricator style: query strings
/// go to PHP.
fn check_form_query(uri: &Uri) -> Result<(), PageError> {
    if let Some(reason) = crate::phui::page::unsupported_request(uri.query()) {
        return Err(PageError::Fallback(reason));
    }
    if uri.query().is_some_and(|query| !query.is_empty()) {
        return Err(PageError::Fallback("edit forms with parameters"));
    }
    Ok(())
}

/// The settings of a step as the form shows them (`getDetail()` of each
/// custom field).
fn stored_values(step: &Step) -> Map<String, Value> {
    let mut values = Map::new();
    for key in HTTP_KEYS {
        if let Some(value) = step.details.get(key) {
            values.insert(key.to_owned(), value.clone());
        }
    }
    values
}

/// `validateApplicationTransactions()` of the custom fields: the
/// required settings left empty, as PHP's errors.
fn required_errors(class: &str, form: &StepForm) -> Vec<String> {
    if class == "HarbormasterHTTPRequestBuildStepImplementation"
        && form.fields.get("uri").is_none_or(Value::is_null)
    {
        vec!["URI is required.".to_owned()]
    } else {
        Vec::new()
    }
}

/// The form again with PHP's errors, nothing written, in either style.
async fn refused_form<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (headers, uri): (&HeaderMap, &Uri),
    (plan, step, class, implementation): (&harbormaster::Plan, Option<&Step>, &str, &'static str),
    (form, errors): (StepForm, Vec<String>),
) -> Result<Response, PageError> {
    if !is_phabricator(headers) {
        let shell = Shell::for_user(state.config(), viewer, implementation, current(uri));
        let target = match step {
            Some(step) => ModernTarget::Edit(step.id),
            None => ModernTarget::New(plan.id, class),
        };
        let shown = (
            form.name.unwrap_or_default(),
            form.description.unwrap_or_default(),
            form.depends_on,
        );
        let http = class == "HarbormasterHTTPRequestBuildStepImplementation";
        let page = modern_page(
            (shell, target, implementation),
            http,
            shown,
            &form.fields,
            errors,
        );
        return Ok(crate::style::unwritten(Page(page).into_response()));
    }
    let (Some(name), Some(description)) = (form.name, form.description) else {
        return Err(PageError::Fallback("posts without a name or a description"));
    };
    let response = super::step_pages::step_form_page(
        state,
        viewer,
        headers,
        super::step_pages::StepForm {
            plan,
            step,
            class,
            implementation,
            name,
            description,
            depends_on: form.depends_on,
            values: form.fields,
            errors,
        },
    )
    .await?;
    Ok(crate::style::unwritten(response))
}

/// `GET|POST /harbormaster/step/edit/<id>/`.
pub(crate) async fn edit<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path(id): Path<String>,
    method: Method,
    (uri, headers): (Uri, HeaderMap),
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    let id = digits(&id)?;
    let (step, plan, implementation) = editable_step(state, &viewer, id).await?;
    let form = LoginRequest::new(method, uri.clone(), headers.clone(), &body);
    if form.exists("__ajax__") || form.exists("__wflow__") {
        return Err(PageError::Fallback("a workflow request"));
    }
    if !form.is_post() {
        if is_phabricator(&headers) {
            check_form_query(&uri)?;
            let depends_on = dependencies(&step)?;
            return super::step_pages::step_form_page(
                state,
                &viewer,
                &headers,
                super::step_pages::StepForm {
                    plan: &plan,
                    step: Some(&step),
                    class: &step.class_name,
                    implementation,
                    name: harbormaster::step_name(&step).unwrap_or_default(),
                    description: step.description.clone(),
                    depends_on,
                    values: stored_values(&step),
                    errors: Vec::new(),
                },
            )
            .await;
        }
        let shell = Shell::for_user(state.config(), &viewer, implementation, current(&uri));
        return Ok(Page(edit_page(shell, &step, implementation)?).into_response());
    }
    web_edit::check_form_post(state, &viewer, &form)?;
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    let step_form = posted_form(&form, is_http(&step))?;
    let errors = required_errors(&step.class_name, &step_form);
    if !errors.is_empty() {
        let class = step.class_name.clone();
        return refused_form(
            state,
            &viewer,
            (&headers, &uri),
            (&plan, Some(&step), &class, implementation),
            (step_form, errors),
        )
        .await;
    }
    let context = web_edit::context(state);
    let request = web_edit::request(state, &context, &viewer, Map::new());
    phab_app_harbormaster::step_edit::edit_step_from_web(&request, id, step_form)
        .await
        .map_err(method_error)?;
    Ok(form.redirect(state.config(), &format!("/harbormaster/step/view/{id}/")))
}

/// `GET|POST /harbormaster/step/new/<plan>/<class>/`: the creation form
/// and its post. Plans the viewer can't edit raise PHP's policy
/// exception; implementations which don't exist or which only
/// applications create are PHP's 404.
pub(crate) async fn create<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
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
    let (_, implementation, ..) = IMPLEMENTATIONS
        .iter()
        .find(|(known, ..)| *known == class)
        .ok_or(PageError::NotFound)?;
    let form = LoginRequest::new(method, uri.clone(), headers.clone(), &body);
    if form.exists("__ajax__") || form.exists("__wflow__") {
        return Err(PageError::Fallback("a workflow request"));
    }
    if !form.is_post() {
        if !is_phabricator(&headers) {
            let shell = Shell::for_user(state.config(), &viewer, implementation, current(&uri));
            let shown = ((*implementation).to_owned(), String::new(), Vec::new());
            let http = class == "HarbormasterHTTPRequestBuildStepImplementation";
            let target = (shell, ModernTarget::New(plan.id, &class), *implementation);
            let page = modern_page(target, http, shown, &Map::new(), Vec::new());
            return Ok(Page(page).into_response());
        }
        check_form_query(&uri)?;
        // `initializeNewStep()`: the name is the implementation's.
        return super::step_pages::step_form_page(
            state,
            &viewer,
            &headers,
            super::step_pages::StepForm {
                plan: &plan,
                step: None,
                class: &class,
                implementation,
                name: (*implementation).to_owned(),
                description: String::new(),
                depends_on: Vec::new(),
                values: Map::new(),
                errors: Vec::new(),
            },
        )
        .await;
    }
    web_edit::check_form_post(state, &viewer, &form)?;
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    let step_form = posted_form(
        &form,
        class == "HarbormasterHTTPRequestBuildStepImplementation",
    )?;
    let errors = required_errors(&class, &step_form);
    if !errors.is_empty() {
        return refused_form(
            state,
            &viewer,
            (&headers, &uri),
            (&plan, None, &class, implementation),
            (step_form, errors),
        )
        .await;
    }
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
