//! The write workflows of buildables, plans and steps, whose posts go
//! through the Rust editors with a web content source:
//!
//! - `/harbormaster/buildable/<id>/<command>/`
//!   (`HarbormasterBuildableActionController`): the builds of a buildable
//!   and whether each takes the command, then the buildable's command
//!   transaction and the command sent to the builds which take it;
//! - `/harbormaster/plan/disable/<id>/` (`HarbormasterPlanDisableController`)
//!   and `/harbormaster/plan/behavior/<id>/<key>/`
//!   (`HarbormasterPlanBehaviorController`), through the plan editor of
//!   `harbormaster.buildplan.edit`, and the edit form of plans
//!   (`/harbormaster/plan/edit/<id>/`, `HarbormasterPlanEditController`:
//!   the name and the policies);
//! - `/harbormaster/plan/run/<id>/` (`HarbormasterPlanRunController`): the
//!   dialog, a post without a buildable, which shows it again with
//!   PHP's error, and a post naming a revision (`D<id>`, its active diff)
//!   or a commit (`rXYZ<hash>`, `R<id>:<hash>`) the viewer sees, which
//!   creates the manual buildable, its message and a build of the plan,
//!   schedules the build worker and redirects to the build
//!   (`phab_app_harbormaster::manual::run()`); names PHP doesn't find
//!   show the dialog again with "Invalid";
//! - `/harbormaster/step/delete/<id>/` (`HarbormasterStepDeleteController`).
//!
//! Left to PHP (`421`, before writing): objects the viewer can't edit
//! (PHP raises policy exceptions), posts which aren't form posts (or
//! dialog posts where PHP asks for one), workflow requests, invalid CSRF
//! tokens, what the editors leave to PHP (behavior options PHP refuses,
//! which end in PHP's unhandled exception page), and runs Rust doesn't
//! start like PHP: other kinds of names (`B<id>`, users, ...), commits not
//! found (hidden, unknown) or ambiguous, revisions without an active diff or that the viewer
//! can't see, and plans with steps other than the HTTP request, wait,
//! `arc unit` and `arc lint` ones (whose classes the worker reads; others
//! may act when the build starts).

use std::sync::Arc;

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::{IntoResponse, Response};
use phab_app_harbormaster::web::{self as harbormaster, Lookup, Plan, PlanChange};
use phab_core::Phid;

use super::command::digits;
use super::plan::{BEHAVIORS, plan_option};
use super::{BuildState, Command, Scope, dialogs, method_error};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::login::request::LoginRequest;
use crate::phui::form::Control;
use crate::phui::layout::Table;
use crate::phui::views::{Dialog, Icon, LazyHtml};
use crate::phui::{Resources, div};
use crate::project_edit::DialogPage;
use crate::response::Page;
use crate::shell::Shell;
use crate::state::WebState;
use crate::viewer::WebUser;
use crate::web_edit;

fn current(uri: &Uri) -> &str {
    uri.path_and_query().map_or("/", |path| path.as_str())
}

/// The editors' request, as the viewer, allowing writes.
fn check_writes<S: WebState>(state: &S) -> Result<(), PageError> {
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    Ok(())
}

/// A build of the buildable dialog's table.
pub(crate) struct BuildRow {
    id: i64,
    name: String,
    can_send: bool,
    title: &'static str,
    body: &'static str,
}

#[derive(Template)]
#[template(path = "hm_buildable_command.html")]
pub(crate) struct BuildableCommandPage {
    shell: Shell,
    title: String,
    icon: &'static str,
    rows: Vec<BuildRow>,
    body: &'static str,
    warnings: Vec<&'static str>,
    action: String,
    submit: Option<&'static str>,
    cancel: String,
}

/// `getHarbormasterBuildableMessageEffect()`.
fn buildable_effect(command: Command) -> &'static str {
    match command {
        Command::Restart => "Build will restart.",
        Command::Pause => "Build will pause.",
        Command::Resume => "Build will resume.",
        Command::Abort => "Build will abort.",
    }
}

/// `newBuildableConfirmPromptBody()`, when all the builds or only some
/// take the command.
fn buildable_prompt(command: Command, all: bool) -> &'static str {
    match (command, all) {
        (Command::Restart, true) => "All builds will restart.",
        (Command::Restart, false) => "You can only restart some builds.",
        (Command::Pause, true) => {
            "If you pause all builds, work will halt once the current steps complete. You can \
             resume the builds later."
        }
        (Command::Pause, false) => {
            "You can only pause some builds. Once the current steps complete, work will halt on \
             builds you can pause. You can resume the builds later."
        }
        (Command::Resume, true) => "Work will continue on all builds. Really resume?",
        (Command::Resume, false) => {
            "You can only resume some builds. Work will continue on builds you have permission \
             to resume."
        }
        (Command::Abort, true) => {
            "If you abort all builds, work will halt immediately. Work will be discarded, and \
             builds must be completely restarted."
        }
        (Command::Abort, false) => {
            "You can only abort some builds. Work will halt immediately on builds you can abort. \
             Progress will be discarded, and builds must be completely restarted if you want \
             them to complete."
        }
    }
}

/// The title and text of the buildable's dialog, for `builds` builds of
/// which `sendable` take the command.
fn buildable_dialog_text(
    command: Command,
    builds: usize,
    sendable: usize,
) -> (String, &'static str) {
    if builds == 0 {
        (
            "No Builds".to_owned(),
            "This buildable has no builds, so you can not issue any commands.",
        )
    } else if sendable == 0 {
        (
            "Unable to Send Command".to_owned(),
            "You can not send this command to any of the current builds for this buildable.",
        )
    } else {
        let count = i64::try_from(builds).unwrap_or(i64::MAX);
        (
            format!(
                "Really {} {} build(s)?",
                command.key(),
                crate::system::thousands(count)
            ),
            buildable_prompt(command, sendable == builds),
        )
    }
}

/// `newBuildableConfirmPromptWarnings()`: only restarts warn.
fn buildable_warnings(command: Command, sendable: &[&BuildState<'_>]) -> Vec<&'static str> {
    let mut warnings = Vec::new();
    if command != Command::Restart {
        return warnings;
    }
    if sendable.iter().any(|state| state.is_building()) {
        warnings.push("Progress on running builds will be discarded.");
    }
    if !sendable.is_empty() {
        warnings.push(
            "When a build is restarted, side effects associated with the build may occur again.",
        );
    }
    warnings
}

/// `GET|POST /harbormaster/buildable/{id}/{command}/`.
pub(crate) async fn buildable_command<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path((id, command)): Path<(String, String)>,
    method: Method,
    (uri, headers): (Uri, HeaderMap),
    body: Bytes,
) -> Result<Response, PageError> {
    let request = LoginRequest::new(method, uri, headers, &body);
    let workflow = crate::error_pages::workflow_style(&request);
    dialogs::workflow_result(
        workflow,
        buildable_command_dialog(state.as_ref(), &viewer, (&id, &command), request).await,
    )
}

async fn buildable_command_dialog<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (id, command): (&str, &str),
    form: LoginRequest,
) -> Result<Response, PageError> {
    let id = digits(id)?;
    let command = Command::from_key(command).ok_or(PageError::NotFound)?;
    viewer
        .require_application(state, super::APPLICATION)
        .await?;
    let scope = Scope::new(state, viewer);
    let request = scope.request();
    let buildable = match harbormaster::buildable(&request, id)
        .await
        .map_err(method_error)?
    {
        Lookup::Visible(buildable) => buildable,
        Lookup::Missing | Lookup::Denied => return Err(PageError::NotFound),
    };
    if !super::buildable::can_edit(state, &scope, &buildable).await? {
        return Err(PageError::Fallback("buildables the viewer can't edit"));
    }
    let builds =
        harbormaster::builds_of_buildables(&request, std::slice::from_ref(&buildable.phid))
            .await
            .map_err(method_error)?;
    let plans = harbormaster::plans_by_phid(
        &request,
        &builds
            .iter()
            .map(|build| build.plan_phid.clone())
            .collect::<Vec<_>>(),
    )
    .await
    .map_err(method_error)?;
    let states = super::build_states(state, &scope, &builds, &plans).await?;
    let mut rows = Vec::new();
    let mut sendable = Vec::new();
    for build_state in &states {
        let refusal = build_state.refusal(command)?;
        let (title, body) = refusal.unwrap_or((command.build_name(), buildable_effect(command)));
        if refusal.is_none() {
            sendable.push(build_state);
        }
        rows.push(BuildRow {
            id: build_state.build.id,
            name: super::build_name(build_state.build, &plans),
            can_send: refusal.is_none(),
            title,
            body,
        });
    }
    let done = format!("/B{id}");
    // The table of the builds renders before anything else, even before
    // the redirect of a post.
    let mut resources = dialogs::resources(state, viewer, &form).await?;
    let table = (!rows.is_empty()).then(|| buildable_table(&mut resources, command, &rows));

    // Other posts, and posts when no build takes the command, show the
    // dialog again.
    if dialogs::is_dialog_form_post(state, viewer, &form).await? && !sendable.is_empty() {
        check_writes(state)?;
        let context = web_edit::context(state);
        let request = web_edit::request(state, &context, viewer, serde_json::Map::new());
        let builds: Vec<&harbormaster::Build> = sendable.iter().map(|state| state.build).collect();
        harbormaster::send_buildable_command(&request, &buildable, &builds, command.key())
            .await
            .map_err(method_error)?;
        return dialogs::redirect_in(state, form, &resources, &done);
    }

    let (title, body) = buildable_dialog_text(command, states.len(), sendable.len());
    let warnings = buildable_warnings(command, &sendable);
    let submit = (!sendable.is_empty()).then_some(command.buildable_name());
    let dialog = Dialog {
        width_full: true,
        children: Some(buildable_dialog_body(table, body, &warnings)),
        submit: submit.map(str::to_owned),
        ..dialogs::new_dialog(&form, &title, done.clone())
    };
    // Nothing is written: viewers in the Phabricator style get PHP's.
    let uri = form.uri.clone();
    dialogs::answer_in(
        state,
        viewer,
        &form,
        resources,
        (dialogs::Controller::Harbormaster, &dialog),
        || {
            crate::style::unwritten(
                Page(BuildableCommandPage {
                    shell: Shell::for_user(state.config(), viewer, &title, current(&uri)),
                    title: title.clone(),
                    icon: command.icon(),
                    rows,
                    body,
                    warnings,
                    action: uri.path().to_owned(),
                    submit,
                    cancel: done,
                })
                .into_response(),
            )
        },
    )
    .await
}

/// The table of the builds (`AphrontTableView` in an `mlt mlb` div): each
/// build's icon, link, action and details.
fn buildable_table(resources: &mut Resources, command: Command, rows: &[BuildRow]) -> String {
    let mut table = Table {
        headers: vec![
            String::new(),
            "Build".to_owned(),
            "Action".to_owned(),
            "Details".to_owned(),
        ],
        column_classes: vec!["", "", "pri", "wide"],
        ..Table::default()
    };
    for row in rows {
        let icon = if row.can_send {
            format!("{} green", command.icon())
        } else {
            "fa-times red".to_owned()
        };
        table.rows.push(vec![
            Some(Icon::new(icon).render(resources)),
            Some(format!(
                "<a href=\"/harbormaster/build/{}/\" target=\"_blank\">{}</a>",
                row.id,
                escape(&format!("Build {} {}", row.id, row.name))
            )),
            Some(escape(row.title)),
            Some(escape(row.body)),
        ]);
    }
    div("mlt mlb", &table.render(resources))
}

/// The children of the buildable's dialog: without builds, the text;
/// else "Builds for this buildable:", the table of the builds and the
/// text; then the warnings (`PHUIInfoView`).
fn buildable_dialog_body(table: Option<String>, body: &str, warnings: &[&str]) -> LazyHtml {
    let mut html = String::new();
    if let Some(table) = table {
        html.push_str("Builds for this buildable:");
        html.push_str(&table);
    }
    html.push_str(&escape(body));
    let warnings: Vec<String> = warnings.iter().map(|&warning| warning.to_owned()).collect();
    LazyHtml(Arc::new(move |resources: &mut Resources| {
        let mut html = html.clone();
        if !warnings.is_empty() {
            html.push_str(&crate::phui::layout::info_list(
                resources, "warning", &warnings,
            ));
        }
        html
    }))
}

/// The plan `id` the viewer may edit (`requireCapabilities()` with
/// `executeOne()`: PHP raises a policy exception otherwise).
async fn editable_plan<S: WebState>(
    state: &S,
    viewer: &WebUser,
    id: i64,
) -> Result<Plan, PageError> {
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

/// Applies `change` to the plan with the plan editor, as the viewer.
async fn edit_plan<S: WebState>(
    state: &S,
    viewer: &WebUser,
    id: i64,
    change: PlanChange,
) -> Result<(), PageError> {
    check_writes(state)?;
    let context = web_edit::context(state);
    let request = web_edit::request(state, &context, viewer, serde_json::Map::new());
    harbormaster::edit_plan(&request, id, change)
        .await
        .map_err(|error| match error {
            // The behavior dialog's validation exception, which PHP doesn't
            // catch.
            phab_conduit::MethodError::Conduit {
                info: Some(message),
                ..
            } => PageError::Unhandled(Box::new(crate::error_pages::Unhandled {
                class: "PhabricatorApplicationTransactionValidationException",
                message,
                controller: super::plan::plan_controller(),
                node_ids: 0,
                metadata: Vec::new(),
            })),
            error => method_error(error),
        })
}

/// `GET|POST /harbormaster/plan/disable/{id}/`.
pub(crate) async fn plan_disable<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path(id): Path<String>,
    method: Method,
    (uri, headers): (Uri, HeaderMap),
    body: Bytes,
) -> Result<Response, PageError> {
    let request = LoginRequest::new(method, uri, headers, &body);
    let workflow = crate::error_pages::workflow_style(&request);
    dialogs::workflow_result(
        workflow,
        plan_disable_dialog(state.as_ref(), &viewer, &id, request).await,
    )
}

async fn plan_disable_dialog<S: WebState>(
    state: &S,
    viewer: &WebUser,
    id: &str,
    form: LoginRequest,
) -> Result<Response, PageError> {
    let id = digits(id)?;
    let plan = editable_plan(state, viewer, id).await?;
    let done = format!("/harbormaster/plan/{id}/");
    let is_disabled = plan.status == "disabled";
    if dialogs::is_form_post(state, viewer, &form).await? {
        let status = if is_disabled { "active" } else { "disabled" };
        edit_plan(state, viewer, id, PlanChange::Status(status)).await?;
        return dialogs::redirect(state, viewer, form, &done).await;
    }
    let (title, body, button) = if is_disabled {
        (
            "Enable Build Plan",
            "Enable this build plan?",
            "Enable Plan",
        )
    } else {
        (
            "Disable Build Plan",
            "Disable this build plan? It will no longer be executed automatically.",
            "Disable Plan",
        )
    };
    let dialog = Dialog {
        children: Some(dialogs::text_child(body)),
        submit: Some(button.to_owned()),
        ..dialogs::new_dialog(&form, title, done.clone())
    };
    dialogs::answer(
        state,
        viewer,
        &form,
        (dialogs::Controller::Plan, &dialog),
        || {
            Page(DialogPage::new(
                Shell::for_user(state.config(), viewer, title, current(&form.uri)),
                title,
                vec![body],
                form.uri.path().to_owned(),
                Some(button),
                done,
            ))
            .into_response()
        },
    )
    .await
}

#[derive(Template)]
#[template(path = "hm_plan_edit.html")]
pub(crate) struct PlanEditPage {
    shell: Shell,
    title: String,
    action: String,
    cancel: String,
    submit: &'static str,
    name: String,
    /// The fields the form keeps: the policies (when they aren't
    /// chosen, `policies` empty), tags and subscribers.
    view_policy: String,
    edit_policy: String,
    tags: Vec<Phid>,
    subscribers: Vec<Phid>,
    /// The policy selects of the creation form.
    policies: Vec<crate::project_edit::PolicyField>,
    /// PHP's validation errors of a refused post, and the name's short
    /// message.
    errors: Vec<String>,
    name_error: Option<&'static str>,
}

/// The error of an empty plan name
/// (`HarbormasterBuildPlanNameTransaction`).
const PLAN_NAME_REQUIRED: &str = "You must choose a name for your build plan.";

/// The modern form of plan `plan`, with `name` and, once posted, PHP's
/// error.
fn modern_plan_form<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (plan, uri): (&Plan, &Uri),
    (tags, subscribers): (Vec<Phid>, Vec<Phid>),
    (name, errors): (String, Vec<String>),
) -> Response {
    let id = plan.id;
    Page(PlanEditPage {
        shell: Shell::for_user(state.config(), viewer, "Edit Build Plan", current(uri)),
        title: format!("Edit Build Plan: {}", plan.name),
        action: format!("/harbormaster/plan/edit/{id}/"),
        cancel: format!("/harbormaster/plan/{id}/"),
        submit: "Save Changes",
        name,
        view_policy: plan.view_policy.clone(),
        edit_policy: plan.edit_policy.clone(),
        tags,
        subscribers,
        policies: Vec::new(),
        name_error: (!errors.is_empty()).then_some("Required"),
        errors,
    })
    .into_response()
}

/// The modern creation form of build plans, with the policies
/// `(view, edit)` selected, and once posted, the name and PHP's error.
async fn modern_plan_create<S: WebState>(
    state: &S,
    viewer: &WebUser,
    uri: &Uri,
    (view_policy, edit_policy): (String, String),
    (name, errors): (String, Vec<String>),
) -> Result<Response, PageError> {
    let values = vec![
        ("policy.view", "Visible To", view_policy.clone()),
        ("policy.edit", "Editable By", edit_policy.clone()),
    ];
    let policies = crate::project_edit::policy_controls(state, viewer, None, values).await?;
    Ok(Page(PlanEditPage {
        shell: Shell::for_user(state.config(), viewer, "Create Build Plan", current(uri)),
        title: "Create Build Plan".to_owned(),
        action: "/harbormaster/plan/edit/".to_owned(),
        cancel: "/harbormaster/plan/".to_owned(),
        submit: "Create Build Plan",
        name,
        view_policy,
        edit_policy,
        tags: Vec::new(),
        subscribers: Vec::new(),
        policies,
        name_error: (!errors.is_empty()).then_some("Required"),
        errors,
    })
    .into_response())
}

/// The tags and subscribers of the plan `phid`, which its form keeps.
async fn tags_and_subscribers<S: WebState>(
    state: &S,
    phid: &Phid,
) -> Result<(Vec<Phid>, Vec<Phid>), PageError> {
    let database = state.database();
    let sources = std::slice::from_ref(phid);
    let tags = phab_db::edges::load_destination_phids(
        database,
        sources,
        &[phab_db::edges::OBJECT_HAS_PROJECT],
        None,
    )
    .await?;
    let subscribers = phab_db::edges::load_destination_phids(
        database,
        sources,
        &[phab_db::edges::OBJECT_HAS_SUBSCRIBER],
        None,
    )
    .await?;
    Ok((tags, subscribers))
}

/// `HarbormasterBuildPlanEditEngine::ENGINECONST`, for the submit cookie.
const PLAN_ENGINE: &str = "harbormaster.buildplan";

/// `GET|POST /harbormaster/plan/edit/{id}/` (`HarbormasterPlanEditController`,
/// the `HarbormasterBuildPlanEditEngine` form): the name, saved through
/// the plan editor. The behaviors aren't fields of the web form. A post
/// without a policy is read as null, which PHP shows as the plan's policy
/// with a validation error, and otherwise fails to save: its exception
/// page, nothing written. Policy changes are written once
/// `validatePolicyTransaction()`'s checks pass (known policies the viewer
/// keeps, no custom policies). Tag and subscriber changes, posts without
/// the name or the tokenizers (no tags or subscribers), creations and
/// edit actions go to PHP.
#[expect(
    clippy::too_many_lines,
    reason = "the controller's checks in PHP's order, with the answers of both styles"
)]
pub(crate) async fn plan_edit<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path(id): Path<String>,
    method: Method,
    (uri, headers): (Uri, HeaderMap),
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    let id = digits(&id)?;
    let plan = editable_plan(state, &viewer, id).await?;
    let (tags, subscribers) = tags_and_subscribers(state, &plan.phid).await?;
    let form = LoginRequest::new(method, uri.clone(), headers, &body);
    if form.exists("__ajax__") || form.exists("__wflow__") {
        return Err(PageError::Fallback("a workflow request"));
    }
    let phabricator =
        crate::style::Style::from_headers(form.headers()) == crate::style::Style::Phabricator;
    // A post without `editEngine` shows the form as a get does
    // (`isFormPost()` checked its token first).
    if (!form.is_post() || !form.bool("editEngine")) && phabricator {
        if let Some(reason) = crate::phui::page::unsupported_request(uri.query()) {
            return Err(PageError::Fallback(reason));
        }
        if uri.query().is_some_and(|query| !query.is_empty()) {
            return Err(PageError::Fallback("edit forms with parameters"));
        }
        if form.is_post() {
            web_edit::check_form_post(state, &viewer, &form)?;
        }
        let strings = |phids: &[Phid]| -> Vec<String> {
            phids.iter().map(|phid| phid.as_str().to_owned()).collect()
        };
        // `PhabricatorProjectsEditEngineExtension` reverses the edges.
        let mut tag_values = strings(&tags);
        tag_values.reverse();
        let shown = PlanForm {
            name: plan.name.clone(),
            tags: (tag_values.clone(), tag_values),
            subscribers: (strings(&subscribers), strings(&subscribers)),
            errors: Vec::new(),
            name_error: None,
            policies: None,
        };
        return render_plan_form(
            state,
            &viewer,
            (&form, uri.path()),
            PlanTarget::Existing(&plan),
            shown,
        )
        .await;
    }
    if !form.is_post() || !form.bool("editEngine") {
        // The modern form, again for a post which isn't its own.
        if form.is_post() {
            web_edit::check_form_post(state, &viewer, &form)?;
        }
        let name = plan.name.clone();
        let kept = (tags, subscribers);
        let response = modern_plan_form(state, &viewer, (&plan, &uri), kept, (name, Vec::new()));
        return Ok(crate::style::unwritten(response));
    }
    web_edit::check_form_post(state, &viewer, &form)?;
    web_edit::check_kept_fields(
        &form,
        &[],
        &[("projectPHIDs", &tags), ("subscriberPHIDs", &subscribers)],
    )?;
    let policies = (
        web_edit::posted_policy(&form, "policy.view", &plan.view_policy),
        web_edit::posted_policy(&form, "policy.edit", &plan.edit_policy),
    );
    // `validatePolicyTransaction()` of the new policies (a missing one is
    // the plan's own for it).
    let mut changed = [None, None];
    let mut excluded = [false, false];
    for (index, (posted, capability)) in [
        (policies.0, phab_policy::Capability::VIEW),
        (policies.1, phab_policy::Capability::EDIT),
    ]
    .into_iter()
    .enumerate()
    {
        if let web_edit::PostedPolicy::Changed(policy) = posted {
            // A custom policy which doesn't exist excludes everyone.
            excluded[index] = if phab_core::Phid::new(policy).phid_type()
                == phab_core::PhidType::POLICY
                && !crate::policy_control::custom_policy_exists(state, policy).await?
            {
                true
            } else {
                web_edit::forced_global_policy_excludes(state, &viewer, capability, policy).await?
            };
            changed[index] = Some(policy.to_owned());
        }
    }
    let changes_policies = changed.iter().any(Option::is_some);
    // A name missing from the post is null, which PHP's validation
    // refuses.
    let name = form
        .str("name")
        .ok_or(PageError::Fallback("a form post without one of its fields"))?
        .to_owned();
    if name.contains('\r') {
        return Err(PageError::Fallback("values with carriage returns"));
    }
    if name.is_empty() {
        // `HarbormasterBuildPlanNameTransaction`'s error, the only one
        // PHP can raise here: the form again in the Phabricator style.
        if changes_policies {
            // The form would show the posted policies.
            return Err(PageError::Fallback("policy changes with the form's errors"));
        }
        if !phabricator {
            // The modern form again (it keeps the tags and subscribers,
            // checked unchanged above); nothing written.
            let kept = (tags, subscribers);
            let shown = (name, vec![PLAN_NAME_REQUIRED.to_owned()]);
            let response = modern_plan_form(state, &viewer, (&plan, &uri), kept, shown);
            return Ok(crate::style::unwritten(response));
        }
        let posted = |key: &str| {
            (
                crate::revision_edit::list(&form, key),
                crate::revision_edit::list(&form, &format!("{key}.initial")),
            )
        };
        let shown = PlanForm {
            name,
            tags: posted("projectPHIDs"),
            subscribers: posted("subscriberPHIDs"),
            errors: vec![PLAN_NAME_REQUIRED.to_owned()],
            name_error: Some("Required"),
            policies: None,
        };
        // A missing policy shows as the plan's.
        let response = render_plan_form(
            state,
            &viewer,
            (&form, uri.path()),
            PlanTarget::Existing(&plan),
            shown,
        )
        .await?;
        return Ok(crate::style::unwritten(response));
    }
    if excluded.iter().any(|excludes| *excludes) {
        // `validatePolicyTransaction()`'s errors, the only ones: the form
        // again with the posted values in the Phabricator style.
        if !phabricator {
            // The modern form again with the posted name and policies and
            // PHP's errors (it keeps the tags and subscribers, checked
            // unchanged above); nothing written.
            let id = plan.id;
            let shown_policy = |index: usize, stored: &str| {
                changed[index].clone().unwrap_or_else(|| stored.to_owned())
            };
            let errors = ["view", "edit"]
                .into_iter()
                .zip(excluded)
                .filter(|(_, excludes)| *excludes)
                .map(|(capability, _)| web_edit::excluded_policy_message(capability))
                .collect();
            let response = Page(PlanEditPage {
                shell: Shell::for_user(state.config(), &viewer, "Edit Build Plan", current(&uri)),
                title: format!("Edit Build Plan: {}", plan.name),
                action: format!("/harbormaster/plan/edit/{id}/"),
                cancel: format!("/harbormaster/plan/{id}/"),
                submit: "Save Changes",
                name,
                view_policy: shown_policy(0, &plan.view_policy),
                edit_policy: shown_policy(1, &plan.edit_policy),
                tags,
                subscribers,
                policies: Vec::new(),
                name_error: None,
                errors,
            })
            .into_response();
            return Ok(crate::style::unwritten(response));
        }
        let posted = |key: &str| {
            (
                crate::revision_edit::list(&form, key),
                crate::revision_edit::list(&form, &format!("{key}.initial")),
            )
        };
        let shown_policy = |index: usize, stored: &str| {
            changed[index].clone().unwrap_or_else(|| stored.to_owned())
        };
        let errors = ["view", "edit"]
            .into_iter()
            .zip(excluded)
            .filter(|(_, excludes)| *excludes)
            .map(|(capability, _)| web_edit::excluded_policy_message(capability))
            .collect();
        let shown = PlanForm {
            name,
            tags: posted("projectPHIDs"),
            subscribers: posted("subscriberPHIDs"),
            errors,
            name_error: None,
            policies: Some((
                [
                    shown_policy(0, &plan.view_policy),
                    shown_policy(1, &plan.edit_policy),
                ],
                excluded,
            )),
        };
        let response = render_plan_form(
            state,
            &viewer,
            (&form, uri.path()),
            PlanTarget::Existing(&plan),
            shown,
        )
        .await?;
        return Ok(crate::style::unwritten(response));
    }
    // The name is valid: PHP saves the null policies of a post without
    // them and fails, its name unchanged or not (they have an effect).
    if let Some(failure) = web_edit::null_policy_failure(policies, super::plan::plan_controller) {
        return Err(failure);
    }
    let [view_policy, edit_policy] = changed;
    let change = PlanChange::Form {
        name,
        view_policy,
        edit_policy,
    };
    edit_plan(state, &viewer, id, change).await?;
    // `newEditResponse()`.
    let mut form = form;
    form.set_submit_cookie(state.config(), PLAN_ENGINE, state.now());
    Ok(form.redirect(state.config(), &format!("/harbormaster/plan/{id}/")))
}

/// `HarbormasterCreatePlansCapability`, "admin" by default.
const CAN_CREATE_PLANS: (&str, &str) = ("harbormaster.plans", "admin");
/// `HarbormasterBuildPlanDefaultViewCapability`, "users" by default (its
/// key is misspelled in PHP).
const DEFAULT_VIEW: (&str, &str) = ("harbomaster.plan.default.view", "users");
/// `HarbormasterBuildPlanDefaultEditCapability`, "admin" by default.
const DEFAULT_EDIT: (&str, &str) = ("harbormaster.plan.default.edit", "admin");

/// `GET|POST /harbormaster/plan/edit/`: the creation form of
/// `HarbormasterBuildPlanEditEngine` in the Phabricator style and its
/// post, which creates the plan with its name and policies. Viewers who
/// may not create plans get PHP's policy exception. Tags and subscribers,
/// policies Rust doesn't set, posts without their fields, query strings
/// and workflow requests go to PHP. The modern style has its own form.
pub(crate) async fn plan_create<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    method: Method,
    (uri, headers): (Uri, HeaderMap),
    body: Bytes,
) -> Result<Response, PageError> {
    create_page(state.as_ref(), &viewer, method, (uri, headers), body).await
}

/// `GET|POST /harbormaster/plan/edit/form/<key>/`: the builtin form
/// `default` is the creation form, posting to its own URI (the engine
/// isn't configurable: no other form exists, PHP's 404 after the create
/// capability's check, left to PHP).
pub(crate) async fn plan_create_form<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path(key): Path<String>,
    method: Method,
    (uri, headers): (Uri, HeaderMap),
    body: Bytes,
) -> Result<Response, PageError> {
    if key != "default" {
        return Err(PageError::Fallback("an edit action"));
    }
    create_page(state.as_ref(), &viewer, method, (uri, headers), body).await
}

/// [`plan_create()`] at `uri`.
async fn create_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    method: Method,
    (uri, headers): (Uri, HeaderMap),
    body: Bytes,
) -> Result<Response, PageError> {
    viewer
        .require_application(state, super::APPLICATION)
        .await?;
    let user = viewer.user.viewer();
    if !crate::favorites::has_application_capability(
        state,
        &user,
        super::APPLICATION,
        CAN_CREATE_PLANS,
    )
    .await?
    {
        // `requireCreateCapability()`: the edit capability of the engine,
        // whose policy is the application's "Can Create Build Plans"
        // (`getCreateNewObjectPolicy()`); its handle names no object.
        let config = state.config();
        let policy = phab_policy::ApplicationPolicies::from_config(config)
            .custom_policy(
                super::APPLICATION,
                phab_policy::Capability(CAN_CREATE_PLANS.0),
                CAN_CREATE_PLANS.1,
            )
            .to_owned();
        return Err(crate::error_pages::edit_rejection(
            state,
            viewer,
            ("Unknown Object (????)", &policy),
            &[],
            super::plan::plan_controller(),
        )
        .await);
    }
    let form = LoginRequest::new(method, uri.clone(), headers, &body);
    if form.exists("__ajax__") || form.exists("__wflow__") {
        return Err(PageError::Fallback("a workflow request"));
    }
    let phabricator =
        crate::style::Style::from_headers(form.headers()) == crate::style::Style::Phabricator;
    let applications = phab_policy::ApplicationPolicies::from_config(state.config());
    let default = |(capability, default): (&'static str, &'static str)| {
        applications
            .custom_policy(
                super::APPLICATION,
                phab_policy::Capability(capability),
                default,
            )
            .to_owned()
    };
    let (default_view, default_edit) = (default(DEFAULT_VIEW), default(DEFAULT_EDIT));
    if !form.is_post() {
        if let Some(reason) = crate::phui::page::unsupported_request(uri.query()) {
            return Err(PageError::Fallback(reason));
        }
        if uri.query().is_some_and(|query| !query.is_empty()) {
            return Err(PageError::Fallback("edit forms with parameters"));
        }
        if !phabricator {
            let defaults = (default_view, default_edit);
            return modern_plan_create(state, viewer, &uri, defaults, (String::new(), Vec::new()))
                .await;
        }
        let shown = PlanForm {
            name: String::new(),
            tags: (Vec::new(), Vec::new()),
            subscribers: (Vec::new(), Vec::new()),
            errors: Vec::new(),
            name_error: None,
            policies: None,
        };
        let target = PlanTarget::New(&default_view, &default_edit);
        return render_plan_form(state, viewer, (&form, uri.path()), target, shown).await;
    }
    create_plan_post(
        state,
        viewer,
        (form, uri.path()),
        (default_view, default_edit),
    )
    .await
}

/// The post of the creation form of build plans: the plan, or the form
/// again with PHP's error for an empty name.
async fn create_plan_post<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (form, path): (LoginRequest, &str),
    (default_view, default_edit): (String, String),
) -> Result<Response, PageError> {
    if !form.bool("editEngine") {
        return Err(PageError::Fallback("posts which aren't the edit form's"));
    }
    web_edit::check_form_post(state, viewer, &form)?;
    let user = viewer.user.viewer();
    if !crate::revision_edit::list(&form, "subscriberPHIDs").is_empty() {
        return Err(PageError::Fallback("tags or subscribers of new plans"));
    }
    let tags = crate::revision_edit::list(&form, "projectPHIDs");
    if !tags.is_empty() && !is_plain_tag(state, &tags).await? {
        return Err(PageError::Fallback("tags or subscribers of new plans"));
    }
    let field = |key: &str| {
        form.str(key)
            .map(str::to_owned)
            .ok_or(PageError::Fallback("a form post without one of its fields"))
    };
    // A post without either policy (`readValueFromSubmit()`'s null) has no
    // policy transaction: the plan keeps the defaults.
    let posted_policies = form.exists("policy.view") || form.exists("policy.edit");
    let (name, view_policy, edit_policy) = if posted_policies {
        (field("name")?, field("policy.view")?, field("policy.edit")?)
    } else {
        (field("name")?, default_view.clone(), default_edit.clone())
    };
    if [&name, &view_policy, &edit_policy]
        .iter()
        .any(|value| value.contains('\r'))
    {
        return Err(PageError::Fallback("values with carriage returns"));
    }
    for policy in [&view_policy, &edit_policy] {
        if !phab_app_dashboard::edit::is_settable_policy(policy, &user) {
            return Err(PageError::Fallback("policies Rust doesn't set"));
        }
    }
    if name.is_empty() {
        if !posted_policies {
            return Err(PageError::Fallback("a form post without one of its fields"));
        }
        if !tags.is_empty() {
            return Err(PageError::Fallback("tags or subscribers of new plans"));
        }
        // `HarbormasterBuildPlanNameTransaction`'s error: the form again,
        // with the posted policies.
        if crate::style::Style::from_headers(form.headers()) != crate::style::Style::Phabricator {
            let response = modern_plan_create(
                state,
                viewer,
                &form.uri,
                (view_policy, edit_policy),
                (name, vec![PLAN_NAME_REQUIRED.to_owned()]),
            )
            .await?;
            return Ok(crate::style::unwritten(response));
        }
        let shown = PlanForm {
            name,
            tags: (Vec::new(), Vec::new()),
            subscribers: (Vec::new(), Vec::new()),
            errors: vec![PLAN_NAME_REQUIRED.to_owned()],
            name_error: Some("Required"),
            policies: None,
        };
        let target = PlanTarget::New(&view_policy, &edit_policy);
        let response = render_plan_form(state, viewer, (&form, path), target, shown).await?;
        return Ok(crate::style::unwritten(response));
    }
    check_writes(state)?;
    let context = web_edit::context(state);
    let request = web_edit::request(state, &context, viewer, serde_json::Map::new());
    let id = harbormaster::create_plan_from_web(
        &request,
        harbormaster::NewPlan {
            name,
            view_policy,
            edit_policy,
            default_view_policy: default_view,
            default_edit_policy: default_edit,
            posted_policies,
            tags,
        },
    )
    .await
    .map_err(method_error)?;
    let mut form = form;
    form.set_submit_cookie(state.config(), PLAN_ENGINE, state.now());
    Ok(form.redirect(state.config(), &format!("/harbormaster/plan/{id}/")))
}

/// Whether `tags` is one project which the editor tags as it is: a root
/// project (no ancestor or milestone for `applyProjectConflictRules()`)
/// everyone may see.
async fn is_plain_tag<S: WebState>(state: &S, tags: &[String]) -> Result<bool, PageError> {
    let [tag] = tags else {
        return Ok(false);
    };
    let database = state.database();
    let sql = format!(
        "SELECT 1 FROM {} WHERE phid = ? AND parentProjectPHID IS NULL \
         AND milestoneNumber IS NULL AND viewPolicy = 'users'",
        database.table("project", "project")
    );
    Ok(phab_db::sqlx::query(&sql)
        .bind(tag)
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?
        .is_some())
}

/// The plan of the form: an existing one, or a new one with the policies
/// the form shows (view, edit).
#[derive(Clone, Copy)]
enum PlanTarget<'a> {
    Existing(&'a Plan),
    New(&'a str, &'a str),
}

/// The posted view and edit policies of a refused post, and whether each
/// is refused.
type PostedPolicies = ([String; 2], [bool; 2]);

/// What the plan form shows in the Phabricator style: the plan's values,
/// or those posted with PHP's validation error.
struct PlanForm {
    name: String,
    /// The values and initial values of the tokenizers.
    tags: (Vec<String>, Vec<String>),
    subscribers: (Vec<String>, Vec<String>),
    /// The messages of the validation exception: the form was submitted.
    errors: Vec<String>,
    /// The short message of the name's error.
    name_error: Option<&'static str>,
    /// The posted view and edit policies of a submitted form, and whether
    /// each is refused; the plan's (or the defaults) otherwise.
    policies: Option<PostedPolicies>,
}

/// The title and the crumbs of the plan form: Harbormaster, "Build
/// Plans", then "Edit Build Plan" (linking to the plan, `plan_uri`) and
/// "Edit", or "Create Build Plan".
fn plan_form_crumbs(
    target: PlanTarget<'_>,
    plan_uri: String,
) -> (String, Vec<crate::phui::views::Crumb>) {
    let harbormaster = &super::phabricator::HARBORMASTER;
    let crumb = |name: &str, href: Option<String>, icon: Option<&str>| crate::phui::views::Crumb {
        name: name.to_owned(),
        href,
        icon: icon.map(str::to_owned),
    };
    let mut crumbs = vec![
        crumb(
            harbormaster.name,
            Some("/harbormaster/".to_owned()),
            Some(harbormaster.icon),
        ),
        crumb("Build Plans", Some("/harbormaster/plan/".to_owned()), None),
    ];
    let title = match target {
        PlanTarget::Existing(plan) => {
            crumbs.push(crumb("Edit Build Plan", Some(plan_uri), None));
            crumbs.push(crumb("Edit", None, None));
            format!("Edit Build Plan: {}", plan.name)
        }
        PlanTarget::New(..) => {
            crumbs.push(crumb("Create Build Plan", None, None));
            "Create Build Plan".to_owned()
        }
    };
    (title, crumbs)
}

/// The policy controls of the plan form: the plan's policies (`stored`,
/// or the defaults), or the posted ones of a refused post with their
/// "Invalid" markers.
async fn plan_policy_controls<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (stored, posted): ([&str; 2], Option<&PostedPolicies>),
    edit_uri: &str,
) -> Result<Vec<crate::phui::form::Control>, PageError> {
    use crate::phui::edit_page::with_error;
    use crate::phui::form::Control;
    use crate::policy_control::Policies;

    /// The object policy of subscribable objects.
    const RULES: [(&str, &str, &str); 1] =
        [("subscriptions.subscribers", "Subscribers", "fa-cube")];
    let (policies, shown, refused) = match posted {
        Some(([view, edit], refused)) => {
            let posted = [view.as_str(), edit.as_str()];
            let policies =
                Policies::load_submitted(state, viewer, (&stored, &posted), &RULES).await?;
            (policies, posted, *refused)
        }
        None => (
            Policies::load(state, viewer, &stored, &RULES).await?,
            stored,
            [false, false],
        ),
    };
    let mut controls = Vec::new();
    for ((label, key, capability), (value, refused)) in [
        ("Visible To", "policy.view", "view"),
        ("Editable By", "policy.edit", "edit"),
    ]
    .into_iter()
    .zip(shown.into_iter().zip(refused))
    {
        controls.push(with_error(
            Control::Policy {
                label: label.to_owned(),
                name: key.to_owned(),
                value: value.to_owned(),
                capability: capability.to_owned(),
                groups: policies.groups(capability, value)?,
                edit_uri: edit_uri.to_owned(),
            },
            refused.then_some("Invalid"),
        ));
    }
    Ok(controls)
}

/// The form of `HarbormasterBuildPlanEditEngine` in the Phabricator style
/// (`buildEditResponse()`, an engine which isn't configurable): the name,
/// the policies, the tags and the subscribers (the behaviors aren't form
/// fields), under the Harbormaster, "Build Plans", "Edit Build Plan" and
/// "Edit" crumbs. A submitted form loses the name's "Required", or shows
/// it as the error's short message.
async fn render_plan_form<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (request, path): (&LoginRequest, &str),
    target: PlanTarget<'_>,
    shown: PlanForm,
) -> Result<Response, PageError> {
    use crate::phui::edit_page::{self, EditPage, with_error};
    use crate::phui::form::Control;

    let PlanForm {
        name,
        tags: (tags, tags_initial),
        subscribers: (subscribers, subscribers_initial),
        errors,
        name_error,
        policies: posted_policies,
    } = shown;
    let submitted = !errors.is_empty();
    let (view_policy, edit_policy, edit_uri) = match target {
        PlanTarget::Existing(plan) => (
            plan.view_policy.as_str(),
            plan.edit_policy.as_str(),
            format!("/policy/edit/object/{}/", plan.phid),
        ),
        PlanTarget::New(view, edit) => (view, edit, "/policy/edit/type/HMCP/".to_owned()),
    };
    let mut controls = vec![with_error(
        Control::EditText {
            label: "Name".to_owned(),
            name: "name".to_owned(),
            value: Some(name),
            required: !submitted,
            caption: None,
        },
        name_error,
    )];
    controls.extend(
        plan_policy_controls(
            state,
            viewer,
            ([view_policy, edit_policy], posted_policies.as_ref()),
            &edit_uri,
        )
        .await?,
    );
    for (label, key, datasource, placeholder, (values, initial)) in [
        (
            "Tags",
            "projectPHIDs",
            "PhabricatorProjectDatasource",
            "Type a project name...",
            (tags, tags_initial),
        ),
        (
            "Subscribers",
            "subscriberPHIDs",
            "PhabricatorMetaMTAMailableDatasource",
            "Type a user, project, package, or mailing list name...",
            (subscribers, subscribers_initial),
        ),
    ] {
        let tokens = crate::revision_edit_page::tokens(state, viewer, &values).await?;
        controls.push(Control::EditTokenizer {
            label: label.to_owned(),
            name: key.to_owned(),
            datasource: datasource.to_owned(),
            placeholder: placeholder.to_owned(),
            tokens,
            limit: None,
            initial,
        });
    }
    let (submit, cancel_uri) = match target {
        PlanTarget::Existing(plan) => ("Save Changes", format!("/harbormaster/plan/{}/", plan.id)),
        PlanTarget::New(..) => ("Create Build Plan", "/harbormaster/plan/".to_owned()),
    };
    controls.push(Control::SubmitCancel {
        value: submit.to_owned(),
        cancel_uri: cancel_uri.clone(),
    });
    let harbormaster = &super::phabricator::HARBORMASTER;
    let (title, crumbs) = plan_form_crumbs(target, cancel_uri);
    let edit = EditPage {
        title,
        application: harbormaster,
        required: &[],
        crumbs,
        application_menu: super::phabricator::PLAN_ENGINE.navigation(None),
        configure: None,
        action: path.to_owned(),
        hidden: Vec::new(),
        controls,
        errors,
    };
    edit_page::render(state, viewer, request.headers(), edit).await
}

#[derive(Template)]
#[template(path = "hm_plan_behavior.html")]
pub(crate) struct BehaviorPage {
    shell: Shell,
    name: &'static str,
    /// Key, name, icon, description, and whether it is the plan's.
    options: Vec<(&'static str, &'static str, String, &'static str, bool)>,
    action: String,
    cancel: String,
}

/// `GET|POST /harbormaster/plan/behavior/{id}/{key}/`.
pub(crate) async fn plan_behavior<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path((id, key)): Path<(String, String)>,
    method: Method,
    (uri, headers): (Uri, HeaderMap),
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    let id = digits(&id)?;
    let plan = editable_plan(state, &viewer, id).await?;
    let (key, name, options) = BEHAVIORS
        .iter()
        .find(|(known, _, _)| *known == key)
        .copied()
        .ok_or(PageError::NotFound)?;
    let done = format!("/harbormaster/plan/{id}/");
    let form = LoginRequest::new(method, uri.clone(), headers, &body);
    let phabricator = crate::workflow::is_workflow(&form)
        || crate::style::Style::from_headers(form.headers()) == crate::style::Style::Phabricator;
    if phabricator && dialogs::is_form_post(state, &viewer, &form).await? {
        let option = form.str("option").map(str::to_owned);
        edit_plan(
            state,
            &viewer,
            id,
            PlanChange::Behavior(key.to_owned(), option),
        )
        .await?;
        return dialogs::redirect(state, &viewer, form, &done).await;
    }
    if form.is_post() && !phabricator {
        web_edit::check_form_post(state, &viewer, &form)?;
        // `getStr('option')`: a missing option is null, which PHP's
        // validation accepts while the behavior's property is unset.
        let option = form.str("option").map(str::to_owned);
        edit_plan(
            state,
            &viewer,
            id,
            PlanChange::Behavior(key.to_owned(), option),
        )
        .await?;
        return Ok(form.redirect(state.config(), &done));
    }
    let selected = plan_option(&plan, key).0;
    let title = format!("Edit Behavior: {name}");
    if phabricator {
        let response = behavior_dialog(
            state,
            &viewer,
            &form,
            (key, name, options),
            (selected, done),
        )
        .await?;
        // Nothing is written.
        return Ok(crate::style::unwritten(response));
    }
    Ok(Page(BehaviorPage {
        shell: Shell::for_user(state.config(), &viewer, &title, current(&uri)),
        name,
        options: options
            .iter()
            .map(|(option, label, icon, description)| {
                let icon = icon.split_once(' ').map_or(*icon, |(icon, _)| icon);
                (
                    *option,
                    *label,
                    icon.to_owned(),
                    *description,
                    *option == selected,
                )
            })
            .collect(),
        action: uri.path().to_owned(),
        cancel: done,
    })
    .into_response())
}

/// `HarbormasterBuildPlanBehavior::getEditInstructions()`.
fn behavior_instructions(key: &str) -> &'static str {
    match key {
        "hold-drafts" => {
            "When users create revisions in Differential, the default behavior is to hold them \
             in the \"Draft\" state until all builds pass. Once builds pass, the revisions \
             promote and are sent for review, which notifies reviewers.\n\nThe general intent \
             of this workflow is to make sure reviewers are only spending time on review once \
             changes survive automated tests. If a change does not pass tests, it usually is \
             not really ready for review.\n\nIf you want to promote revisions out of \"Draft\" \
             before builds pass, or promote revisions even when builds fail, you can change \
             the promotion behavior. This may be useful if you have very long-running builds, \
             or some builds which are not very important.\n\nUsers may always use \"Request \
             Review\" to promote a \"Draft\" revision, even if builds have failed or are still \
             in progress."
        }
        "arc-land" => {
            "When a user attempts to `arc land` a revision and that revision has ongoing or \
             failed builds, the default behavior of `arc` is to warn them about those builds \
             and give them a chance to reconsider: they may want to wait for ongoing builds to \
             complete, or fix failed builds before landing the change.\n\nIf you do not want \
             to warn users about this build, you can change the warning behavior. This may be \
             useful if the build takes a long time to run (so you do not expect users to wait \
             for it) or the outcome is not important.\n\nThis warning is only advisory. Users \
             may always elect to ignore this warning and continue, even if builds have \
             failed.\n\nThis setting also affects the warning that is published to revisions \
             when commits land with ongoing or failed builds."
        }
        "buildable" => {
            "The overall state of a buildable (like a commit or revision) is normally the \
             aggregation of the individual states of all builds that have run against \
             it.\n\nBuildables are \"building\" until all builds pass (which changes them to \
             \"pass\"), or any build fails (which changes them to \"fail\").\n\nYou can change \
             this behavior if you do not want to wait for this build, or do not care if it \
             fails."
        }
        "restartable" => {
            "Usually, builds may be restarted by users who have permission to edit the related \
             build plan. (You can change who is allowed to restart a build by adjusting the \
             \"Runnable\" behavior.)\n\nRestarting a build may be useful if you suspect it has \
             failed for environmental or circumstantial reasons unrelated to the actual code, \
             and want to give it another chance at glory.\n\nIf you want to prevent a build \
             from being restarted, you can change when it may be restarted by adjusting this \
             behavior. This may be useful to prevent accidents where a build with a dangerous \
             side effect (like deployment) is restarted improperly."
        }
        _ => {
            "To run a build manually, you normally must have permission to edit the related \
             build plan. If you would prefer that anyone who can see the build plan be able to \
             run and restart the build, you can change the behavior here.\n\nNote that this \
             controls access to all build management actions: \"Run Plan Manually\", \
             \"Restart\", \"Abort\", \"Pause\", and \"Resume\".\n\nWARNING: This may be unsafe, \
             particularly if the build has side effects like deployment.\n\nIf you weaken this \
             policy, an attacker with control of an account that has \"Can View\" permission \
             but not \"Can Edit\" permission can manually run this build against any old \
             version of the code, including versions with known security issues.\n\nIf running \
             the build has a side effect like deploying code, they can force deployment of a \
             vulnerable version and then escalate into an attack against the deployed service."
        }
    }
}

/// The dialog of `/harbormaster/plan/behavior/{id}/{key}/` PHP draws
/// (`HarbormasterPlanBehaviorController`), a workflow answer or a page in
/// the Phabricator style: the instructions, then a radio button per
/// option, the plan's checked.
async fn behavior_dialog<S: WebState>(
    state: &S,
    viewer: &WebUser,
    form: &LoginRequest,
    (key, name, options): (&str, &str, &[super::plan::BehaviorOption]),
    (selected, cancel): (&str, String),
) -> Result<Response, PageError> {
    use crate::phui::form::CheckboxLabel;
    let mut resources = dialogs::resources(state, viewer, form).await?;
    let instructions = crate::remarkup::render_phui_instructions(
        state,
        &viewer.user.viewer(),
        &mut resources,
        behavior_instructions(key),
    )
    .await?;
    // `pht()` with an HTML argument escapes the arguments, not the
    // format's own quotes.
    let choose = format!(
        "Choose a build plan behavior for \"<strong>{}</strong>\".",
        escape(name)
    );
    let controls = vec![
        Control::Html(div("aphront-form-instructions", &choose)),
        Control::Html(div("aphront-form-instructions", &instructions)),
        Control::Radio {
            label: "Option".to_owned(),
            name: "option".to_owned(),
            value: selected.to_owned(),
            buttons: options
                .iter()
                .map(|(option, label, icon, description)| {
                    (
                        (*option).to_owned(),
                        CheckboxLabel::Icon {
                            icon: (*icon).to_owned(),
                            text: (*label).to_owned(),
                        },
                        String::new(),
                        Some((*description).to_owned()),
                    )
                })
                .collect(),
        },
    ];
    let user_name = viewer.user.user_name.clone();
    let dialog = Dialog {
        width_form: true,
        children: Some(LazyHtml(Arc::new(move |resources| {
            crate::phui::form::layout_view(resources, &user_name, &controls)
        }))),
        submit: Some("Save Changes".to_owned()),
        ..dialogs::new_dialog(form, &format!("Edit Behavior: {name}"), cancel)
    };
    dialogs::answer_in(
        state,
        viewer,
        form,
        resources,
        (dialogs::Controller::Plan, &dialog),
        || PageError::Fallback("a page without its Phabricator style").into_response(),
    )
    .await
}

#[derive(Template)]
#[template(path = "hm_plan_run.html")]
pub(crate) struct RunPage {
    shell: Shell,
    id: i64,
    error: Option<&'static str>,
    value: String,
    action: String,
    cancel: String,
}

/// `GET|POST /harbormaster/plan/run/{id}/`.
pub(crate) async fn plan_run<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path(id): Path<String>,
    method: Method,
    (uri, headers): (Uri, HeaderMap),
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    let id = digits(&id)?;
    viewer
        .require_application(state, super::APPLICATION)
        .await?;
    let scope = Scope::new(state, &viewer);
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
    // `assertHasRunCapability()`.
    if !super::plan::can_run_without_edit_capability(&plan) {
        let can_edit = harbormaster::can_edit_plans(&request, std::slice::from_ref(&plan))
            .await
            .map_err(method_error)?;
        if !can_edit.first().copied().unwrap_or(false) {
            return Err(super::plan::edit_rejection(state, &viewer, &plan).await);
        }
    }
    let cancel = format!("/harbormaster/plan/{id}/");
    let form = LoginRequest::new(method, uri.clone(), headers, &body);
    if plan.auto_key.is_some() {
        return cannot_run(state, &viewer, &form, cancel).await;
    }
    let mut error = None;
    let mut value = String::new();
    let mut posted = None;
    let mut label = "Required";
    // `isFormPost()`: a workflow request opening the dialog, or any other
    // post without `__form__`, shows it as a get does.
    let submitted = dialogs::is_form_post(state, &viewer, &form).await?;
    if submitted {
        form.str("buildablePHID")
            .unwrap_or_default()
            .clone_into(&mut value);
        if phab_core::php::is_truthy_str(&value) {
            if let Some((buildable, container)) = named_buildable(state, &viewer, &value).await? {
                check_writes(state)?;
                if !phab_app_harbormaster::manual::steps_are_inert(state.database(), &plan.phid)
                    .await?
                {
                    return Err(PageError::Fallback("steps which act when a build starts"));
                }
                // The workflow answer's resources, checked before writing:
                // the answer can't fall back to PHP afterwards.
                let resources = dialogs::resources(state, &viewer, &form).await?;
                let actor = viewer.user.phid.as_str();
                let id = phab_app_harbormaster::manual::run(
                    state.database(),
                    (actor, &plan.phid),
                    (&buildable, &container),
                    state.now(),
                )
                .await?;
                return dialogs::redirect_in(state, form, &resources, &format!("/B{id}"));
            }
            error = Some("Enter the name of a revision or commit.");
            label = "Invalid";
        } else {
            error = Some("You must choose a revision or commit to build.");
        }
        posted = form.str("buildablePHID").map(str::to_owned);
    }
    let title = "Run Build Plan Manually";
    if !crate::workflow::is_workflow(&form)
        && crate::style::Style::from_headers(form.headers()) != crate::style::Style::Phabricator
    {
        // Nothing is written.
        return Ok(crate::style::unwritten(
            Page(RunPage {
                shell: Shell::for_user(state.config(), &viewer, title, current(&uri)),
                id,
                error,
                value,
                action: uri.path().to_owned(),
                cancel,
            })
            .into_response(),
        ));
    }
    let response = run_dialog(
        state,
        &viewer,
        &form,
        (id, cancel),
        (submitted, posted, label),
    )
    .await?;
    // Nothing is written.
    Ok(crate::style::unwritten(response))
}

/// "Can Not Run Plan", PHP's dialog for autoplans, under the plan
/// controller's crumbs.
async fn cannot_run<S: WebState>(
    state: &S,
    viewer: &WebUser,
    form: &LoginRequest,
    cancel: String,
) -> Result<Response, PageError> {
    let title = "Can Not Run Plan";
    let body = "This plan can not be run manually.";
    let uri = &form.uri;
    let page = Page(DialogPage::new(
        Shell::for_user(state.config(), viewer, title, current(uri)),
        title,
        vec![body],
        uri.path().to_owned(),
        None,
        cancel.clone(),
    ))
    .into_response();
    let dialog = Dialog {
        paragraphs: vec![escape(body)],
        ..dialogs::new_dialog(form, title, cancel)
    };
    dialogs::answer(
        state,
        viewer,
        form,
        (dialogs::Controller::Plan, &dialog),
        || page,
    )
    .await
}

/// `D123` (any case), as `DifferentialRevisionPHIDType` names revisions.
/// The ID of a buildable's name (`/^B\d*[1-9]\d*$/i`, `(int)` of the
/// digits), or `None`.
fn buildable_name(name: &str) -> Option<i64> {
    let digits = name.strip_prefix(['B', 'b'])?;
    if !digits.bytes().all(|b| b.is_ascii_digit()) || !digits.bytes().any(|b| b != b'0') {
        return None;
    }
    digits.trim_start_matches('0').parse().ok()
}

fn revision_name(name: &str) -> Option<i64> {
    let digits = name.strip_prefix(['D', 'd'])?;
    if digits.starts_with('0') || digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// Whether `name` matches `getCommitObjectNamePattern()` with a hash: a
/// qualified one (`rXYZ`, `rXYZ:` or `R1:`, then 5 to 40 hex digits) or a
/// bare one (7 to 40).
fn commit_name(name: &str) -> bool {
    let is_hash = |text: &str, min: usize| {
        (min..=40).contains(&text.len())
            && text
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    };
    let qualified = if let Some(rest) = name.strip_prefix('r') {
        let callsign = rest.bytes().take_while(u8::is_ascii_uppercase).count();
        (callsign > 0).then(|| {
            let rest = &rest[callsign..];
            rest.strip_prefix(':').unwrap_or(rest)
        })
    } else if let Some(rest) = name.strip_prefix('R') {
        rest.split_once(':')
            .filter(|(id, _)| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
            .map(|(_, hash)| hash)
    } else {
        None
    };
    match qualified {
        Some(hash) => is_hash(hash, 5),
        None => is_hash(name, 7),
    }
}

/// The buildable PHID and container of the object `name` names
/// (`PhabricatorObjectQuery::withNames()`, then
/// `HarbormasterBuildableInterface`): a revision's active diff, or a commit
/// and its repository. `None` is PHP's "Invalid": a revision which doesn't
/// exist, or a name no object type reads (one starting with a space). Other
/// names, hidden objects and names of several types are left to PHP.
async fn named_buildable<S: WebState>(
    state: &S,
    viewer: &WebUser,
    name: &str,
) -> Result<Option<(String, String)>, PageError> {
    let unsupported = || PageError::Fallback("running plans manually on these objects");
    if name.starts_with(|c: char| c.is_ascii_whitespace()) {
        return Ok(None);
    }
    if name.len() > 1 && name.starts_with('@') {
        // A user (`^@.+`), or nothing: neither is a buildable object.
        return Ok(None);
    }
    if let Some(id) = buildable_name(name) {
        // `B123`: a copy of the buildable, of its object and container
        // (`getHarbormasterBuildablePHID()`); one the viewer can't see
        // isn't found.
        let scope = Scope::new(state, viewer);
        let request = scope.request();
        let found = harbormaster::buildable(&request, id)
            .await
            .map_err(method_error)?;
        return match found {
            Lookup::Visible(buildable) => {
                let container = buildable.container_phid.ok_or_else(unsupported)?;
                Ok(Some((buildable.object_phid.into_string(), container)))
            }
            Lookup::Missing | Lookup::Denied => Ok(None),
        };
    }
    let revision = revision_name(name);
    let commit = commit_name(name);
    match (revision, commit) {
        (Some(id), false) => {
            let database = state.database();
            let Some(found) = phab_app_differential::storage::load_revisions_by_id(database, &[id])
                .await?
                .pop()
            else {
                return Ok(None);
            };
            let found = web_edit::load_revision(state, viewer, Some(found))
                .await
                .map_err(|_| unsupported())?;
            let diff = found.active_diff_phid.ok_or_else(unsupported)?;
            Ok(Some((diff.into_string(), found.phid.into_string())))
        }
        (None, true) => {
            let found = phab_app_differential::commit::load_visible_by_identifiers(
                state.database(),
                state.config(),
                &viewer.user.viewer(),
                &[name.to_owned()],
                state.now(),
            )
            .await
            .map_err(|error| PageError::Internal(Box::new(error)))?;
            let mut commits = found.into_values();
            match (commits.next(), commits.next()) {
                (Some(commit), None) => Ok(Some((
                    commit.phid.into_string(),
                    commit.repository.phid.into_string(),
                ))),
                _ => Err(unsupported()),
            }
        }
        _ => Err(unsupported()),
    }
}

/// The dialog of `/harbormaster/plan/run/{id}/` PHP draws, a workflow
/// answer or a page in the Phabricator style: `is_post` for a form post
/// (`isFormPost()`; not a get, nor the workflow request opening the
/// dialog), `posted` its buildable (which PHP refused). Its errors aren't
/// shown, only the field's.
async fn run_dialog<S: WebState>(
    state: &S,
    viewer: &WebUser,
    form: &LoginRequest,
    (id, cancel): (i64, String),
    (is_post, posted, label): (bool, Option<String>, &str),
) -> Result<Response, PageError> {
    let title = "Run Build Plan Manually";
    let mut resources = dialogs::resources(state, viewer, form).await?;
    let text = format!(
        "Enter the name of a commit or revision to run this plan on (for example, `rX123456` \
         or `D123`).\n\nFor more detailed output, you can also run manual builds from the \
         command line:\n\n  $ ./bin/harbormaster build <object> --plan {id}"
    );
    let instructions = crate::remarkup::render_phui_instructions(
        state,
        &viewer.user.viewer(),
        &mut resources,
        &text,
    )
    .await?;
    let field = Control::EditText {
        label: "Buildable Name".to_owned(),
        name: "buildablePHID".to_owned(),
        // `$e_name` starts as `true`: "Required" until a post's error.
        required: !is_post,
        value: posted,
        caption: None,
    };
    let field = if is_post {
        Control::Error(Box::new(field), label.to_owned())
    } else {
        field
    };
    let controls = vec![
        Control::Html(div("aphront-form-instructions", &instructions)),
        field,
    ];
    let user_name = viewer.user.user_name.clone();
    let dialog = Dialog {
        width_full: true,
        children: Some(LazyHtml(Arc::new(move |resources| {
            crate::phui::form::layout_view(resources, &user_name, &controls)
        }))),
        submit: Some("Run Plan Manually".to_owned()),
        ..dialogs::new_dialog(form, title, cancel)
    };
    dialogs::answer_in(
        state,
        viewer,
        form,
        resources,
        (dialogs::Controller::Plan, &dialog),
        || PageError::Fallback("a page without its Phabricator style").into_response(),
    )
    .await
}

/// `GET|POST /harbormaster/step/delete/{id}/`.
pub(crate) async fn step_delete<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path(id): Path<String>,
    method: Method,
    (uri, headers): (Uri, HeaderMap),
    body: Bytes,
) -> Result<Response, PageError> {
    let request = LoginRequest::new(method, uri, headers, &body);
    let workflow = crate::error_pages::workflow_style(&request);
    dialogs::workflow_result(
        workflow,
        step_delete_dialog(state.as_ref(), &viewer, &id, request).await,
    )
}

async fn step_delete_dialog<S: WebState>(
    state: &S,
    viewer: &WebUser,
    id: &str,
    form: LoginRequest,
) -> Result<Response, PageError> {
    let id = digits(id)?;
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
        // PHP's policy exception of its plan.
        Lookup::Denied => {
            return Err(super::plan::view_rejection(state, &request, (id, true)).await);
        }
    };
    // The step has the policies of its plan.
    let plan = harbormaster::plans_by_phid(&request, std::slice::from_ref(&step.plan_phid))
        .await
        .map_err(method_error)?
        .remove(&step.plan_phid)
        .ok_or(PageError::NotFound)?;
    let can_edit = harbormaster::can_edit_plans(&request, std::slice::from_ref(&plan))
        .await
        .map_err(method_error)?;
    if !can_edit.first().copied().unwrap_or(false) {
        return Err(super::plan::step_edit_rejection(state, viewer, &step, &plan).await);
    }
    let done = format!("/harbormaster/plan/{}/", plan.id);
    if dialogs::is_dialog_form_post(state, viewer, &form).await? {
        check_writes(state)?;
        let context = web_edit::context(state);
        let request = web_edit::request(state, &context, viewer, serde_json::Map::new());
        harbormaster::delete_step(&request, &step)
            .await
            .map_err(method_error)?;
        return dialogs::redirect(state, viewer, form, &done).await;
    }
    let title = "Really Delete Step?";
    let text = "Are you sure you want to delete this step? This can't be undone!";
    let dialog = Dialog {
        paragraphs: vec![escape(text)],
        submit: Some("Delete Build Step".to_owned()),
        ..dialogs::new_dialog(&form, title, done.clone())
    };
    dialogs::answer(
        state,
        viewer,
        &form,
        (dialogs::Controller::Plan, &dialog),
        || {
            Page(
                DialogPage::new(
                    Shell::for_user(state.config(), viewer, title, current(&form.uri)),
                    title,
                    vec![text],
                    form.uri.path().to_owned(),
                    Some("Delete Build Step"),
                    done,
                )
                .with_hidden(vec![("__dialog__", "1".to_owned())]),
            )
            .into_response()
        },
    )
    .await
}
