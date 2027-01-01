//! The project writes of the web interface, made as PHP's make them: the
//! edit form (`/project/edit/<id>/`, `PhabricatorProjectEditEngine`), joining
//! and leaving (`/project/update/<id>/{join|leave}/`,
//! `PhabricatorProjectUpdateController`), watching and unwatching
//! (`/project/{watch|unwatch}/<id>/`, `PhabricatorProjectWatchController`).
//! They run the Rust project editor ([`phab_app_project::web`]) with a web
//! content source; their GET pages are the forms and dialogs PHP shows.
//!
//! The edit form posts PHP's fields (`name`, the description's
//! `std:project:internal:description`, `icon`, `color`, `slugs`,
//! `policy.view`, `policy.edit`, `policy.join`), so the replay of a post
//! Rust leaves to PHP is PHP's own form post. Rust writes the name, icon,
//! color, hashtags, description (read as `getStr()` reads it, CRLF lines
//! made LF; emptied, its row deleted) and policies (known policies the
//! viewer keeps, as `validatePolicyTransaction()` checks them; the join
//! policy unchecked, as PHP); PHP's other transactions have no effect when
//! their values didn't change, and are dropped as `setContinueOnNoEffect()`
//! does. Root projects the viewer can't edit get PHP's policy exception.
//! Left to PHP (`421`, before writing): policies which would exclude the
//! viewer, object and custom policies but for the join policy, a new view
//! policy of a project with files whose secrets PHP scrambles, values the
//! form doesn't offer, invalid CSRF tokens, the form of milestones,
//! subprojects, parents and archived projects, the subprojects and
//! milestones the viewer can't edit, installs with custom fields, subtypes,
//! spaces or configured project forms, a subproject whose parent the
//! viewer watches, and every edit the editor leaves to PHP, which includes
//! the validation errors PHP shows on the form but those of a rename
//! alone in the Phabricator style: the form again, with the posted name,
//! its short message and the errors above the form, nothing written
//! ([`crate::project_edit_page::render()`]). Joining, leaving, watching
//! and unwatching answer `JX.Workflow`'s requests with PHP's JSON.

use std::sync::Arc;

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::{IntoResponse, Response};
use axum::{Router, routing};
use phab_app_project::web::{self, Change, Choices, Operation};
use phab_app_project::{Project, policy, storage};
use phab_conduit::{MethodError, remarkup};
use phab_core::Phid;
use phab_policy::{Capability, application};
use serde_json::Map;

use crate::error::PageError;
use crate::harbormaster::{self, Scope};
use crate::login::request::LoginRequest;
use crate::response::Page;
use crate::shell::Shell;
use crate::state::WebState;
use crate::style::Style;
use crate::viewer::WebUser;
use crate::{project_edit_page, web_edit};

/// The description's custom field key, which is its input's name.
const DESCRIPTION: &str = "std:project:internal:description";
/// A confirmation dialog, as PHP renders `newDialog()` without a
/// workflow: a page with the form.
#[derive(Template)]
#[template(path = "project_dialog.html")]
pub(crate) struct DialogPage {
    shell: Shell,
    title: String,
    paragraphs: Vec<String>,
    /// A link after the paragraphs: its text and its URI.
    link: Option<(&'static str, String)>,
    action: String,
    /// Hidden inputs besides the CSRF token and `__form__`.
    hidden: Vec<(&'static str, String)>,
    submit: Option<&'static str>,
    cancel: String,
}

impl DialogPage {
    /// A confirmation posting to `action`, without other inputs.
    pub(crate) fn new(
        shell: Shell,
        title: &'static str,
        paragraphs: Vec<&'static str>,
        action: String,
        submit: Option<&'static str>,
        cancel: String,
    ) -> Self {
        Self {
            shell,
            title: title.to_owned(),
            paragraphs: paragraphs.into_iter().map(str::to_owned).collect(),
            link: None,
            action,
            hidden: Vec::new(),
            submit,
            cancel,
        }
    }

    /// Adds hidden inputs, like `__dialog__` for `isDialogFormPost()`.
    pub(crate) fn with_hidden(mut self, hidden: Vec<(&'static str, String)>) -> Self {
        self.hidden = hidden;
        self
    }
}

/// A policy option of the form.
pub(crate) struct PolicyOption {
    pub(crate) value: String,
    pub(crate) label: String,
    pub(crate) selected: bool,
}

/// A policy field of the form.
pub(crate) struct PolicyField {
    pub(crate) key: &'static str,
    pub(crate) label: &'static str,
    pub(crate) options: Vec<PolicyOption>,
}

/// An icon or color option.
pub(crate) struct Choice {
    value: String,
    label: String,
    selected: bool,
}

#[derive(Template)]
#[template(path = "project_edit.html")]
pub(crate) struct EditPage {
    shell: Shell,
    id: i64,
    name: String,
    project_name: String,
    description: String,
    icons: Vec<Choice>,
    colors: Vec<Choice>,
    slugs: String,
    policies: Vec<PolicyField>,
    /// PHP's validation errors of a refused post.
    errors: Vec<String>,
}

pub(crate) fn method_error(error: MethodError) -> PageError {
    match error {
        MethodError::Unsupported(reason) => PageError::Fallback(reason),
        // PHP explains its refusals on the form or in a dialog.
        MethodError::Conduit { .. } => PageError::Fallback("edits PHP refuses"),
        MethodError::Internal(error) => PageError::Internal(Box::new(std::io::Error::other(error))),
    }
}

pub(crate) fn internal(error: impl std::error::Error + Send + Sync + 'static) -> PageError {
    PageError::Internal(Box::new(error))
}

fn current(uri: &Uri) -> &str {
    uri.path_and_query().map_or("/", |path| path.as_str())
}

/// The project `id` the viewer sees: PHP answers 404 for projects which
/// don't exist and raises a policy exception for the others.
pub(crate) async fn load<S: WebState>(
    state: &S,
    viewer: &WebUser,
    id: i64,
) -> Result<Project, PageError> {
    viewer
        .require_application(state, application::PROJECT)
        .await?;
    let project = storage::load_by_id(state.database(), id)
        .await?
        .ok_or(PageError::NotFound)?;
    let visible = policy::visible_projects(
        state.database(),
        state.config(),
        &viewer.user.viewer(),
        vec![project.clone()],
        state.now(),
    )
    .await
    .map_err(internal)?
    .0
    .pop();
    match visible {
        Some(project) => Ok(project),
        None => Err(crate::projects::view_rejection(state, &viewer.user.viewer(), &project).await),
    }
}

pub(crate) async fn has<S: WebState>(
    state: &S,
    viewer: &WebUser,
    project: &Project,
    capability: Capability,
) -> Result<bool, PageError> {
    policy::has_capability(
        state.database(),
        state.config(),
        &viewer.user.viewer(),
        project,
        capability,
        state.now(),
    )
    .await
    .map_err(internal)
}

/// `CAN_JOIN`, which project editors always have.
async fn can_join<S: WebState>(
    state: &S,
    viewer: &WebUser,
    project: &Project,
) -> Result<bool, PageError> {
    Ok(has(state, viewer, project, Capability::EDIT).await?
        || has(state, viewer, project, Capability::JOIN).await?)
}

/// Runs the editor with `changes` as the viewer.
pub(crate) async fn apply<S: WebState>(
    state: &S,
    viewer: &WebUser,
    project: Project,
    changes: Vec<Change>,
) -> Result<(), PageError> {
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    let context = web_edit::context(state);
    let request = web_edit::request(state, &context, viewer, Map::new());
    web::apply(&request, project, changes)
        .await
        .map_err(method_error)?;
    Ok(())
}

pub(crate) fn dialog<S: WebState>(
    state: &S,
    viewer: &WebUser,
    uri: &Uri,
    dialog: (&'static str, Vec<&'static str>, Option<&'static str>),
    hidden: Vec<(&'static str, String)>,
    cancel: String,
) -> Response {
    let (title, paragraphs, submit) = dialog;
    let paragraphs = paragraphs.into_iter().map(str::to_owned).collect();
    dialog_page(
        state,
        viewer,
        uri,
        (title, paragraphs, submit),
        hidden,
        cancel,
    )
    .into_response()
}

/// A dialog which posts to `uri`, with `hidden` inputs.
pub(crate) fn dialog_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    uri: &Uri,
    dialog: (&'static str, Vec<String>, Option<&'static str>),
    hidden: Vec<(&'static str, String)>,
    cancel: String,
) -> Page<DialogPage> {
    let (title, paragraphs, submit) = dialog;
    Page(DialogPage {
        shell: Shell::for_user(state.config(), viewer, title, current(uri)),
        title: title.to_owned(),
        paragraphs,
        link: None,
        action: uri.path().to_owned(),
        hidden,
        submit,
        cancel,
    })
}

impl Page<DialogPage> {
    /// Adds a link after the paragraphs.
    pub(crate) fn with_link(mut self, text: &'static str, uri: String) -> Self {
        self.0.link = Some((text, uri));
        self
    }

    /// Replaces the dialog's title, for titles built from the object.
    pub(crate) fn with_title(mut self, title: String) -> Self {
        self.0.title = title;
        self
    }
}

/// `GET|POST /project/update/{id}/{action}/`: joining or leaving.
#[expect(
    clippy::too_many_arguments,
    reason = "the request's parts, as axum hands them"
)]
pub(crate) async fn update<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path((id, action)): Path<(i64, String)>,
    method: Method,
    style: Style,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let is_join = match action.as_str() {
        "join" => true,
        "leave" => false,
        _ => return Err(PageError::NotFound),
    };
    let state = state.as_ref();
    let request = LoginRequest::new(method, uri.clone(), headers, &body);
    let result = update_project(state, &viewer, (id, is_join), style, &request).await;
    project_edit_page::workflow_result(&request, result)
}

/// [`update()`] once the request is read.
async fn update_project<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (id, is_join): (i64, bool),
    style: Style,
    request: &LoginRequest,
) -> Result<Response, PageError> {
    let uri = &request.uri;
    let workflow = crate::workflow::is_workflow(request);
    let project = load(state, viewer, id).await?;
    if is_join && !can_join(state, viewer, &project).await? {
        // The query requires `CAN_JOIN`: its policy exception, titled
        // after the handle's object name (the hashtag, or the name).
        if project.is_milestone() {
            return Err(PageError::Fallback("joins the viewer may not make"));
        }
        let object_name = match &project.primary_slug {
            Some(slug) => format!("#{slug}"),
            None => project.name.clone(),
        };
        return Err(crate::error_pages::capability_rejection(
            state,
            viewer,
            (&object_name, &project.join_policy),
            ("join", "Can Join"),
            &["Users who can edit a project can always join it."],
            crate::error_pages::Controller::new(&project_edit_page::PROJECTS_DIALOG, "/project/"),
        )
        .await);
    }
    let (locked, has_subprojects) = web::membership_flags(state.database(), &project).await?;
    let done = format!("/project/members/{id}/");
    if project.is_milestone() || has_subprojects {
        // `supportsEditMembers()`: PHP explains, whatever the request.
        let content = (
            "Unsupported Project",
            vec![
                "Parent projects and milestones do not support adding members. You can add \
                 members directly to any non-parent subproject.",
            ],
            None,
        );
        if workflow || (style == Style::Phabricator && !request.is_post()) {
            let (title, paragraphs, submit) = content;
            let paragraphs = paragraphs.into_iter().map(str::to_owned).collect();
            let dialog = project_edit_page::new_dialog(title, uri.path(), paragraphs, submit, done);
            return project_edit_page::answer(state, viewer, request, &dialog, None).await;
        }
        return Ok(dialog(state, viewer, uri, content, Vec::new(), done));
    }
    if project_edit_page::is_form_post(state, viewer, request).await? {
        let operation = if is_join {
            Operation::Add
        } else {
            Operation::Remove
        };
        let actor = viewer.user.phid.as_str().to_owned();
        let changes = vec![Change::Members(operation, vec![actor])];
        apply(state, viewer, project, changes).await?;
        return project_edit_page::redirect(state, viewer, request, &done).await;
    }
    let content = if is_join {
        (
            "Join Project",
            vec![
                "Join this project? You will become a member and enjoy whatever benefits \
                 membership may confer.",
            ],
            Some("Join Project"),
        )
    } else if !locked || has(state, viewer, &project, Capability::EDIT).await? {
        (
            "Leave Project",
            vec![
                "Your tremendous contributions to this project will be sorely missed. Are you \
                 sure you want to leave?",
            ],
            Some("Leave Project"),
        )
    } else {
        (
            "Membership Locked",
            vec!["Membership for this project is locked. You can not leave."],
            None,
        )
    };
    if workflow || style == Style::Phabricator {
        let (title, paragraphs, submit) = content;
        let paragraphs = paragraphs.into_iter().map(str::to_owned).collect();
        let dialog = project_edit_page::new_dialog(title, uri.path(), paragraphs, submit, done);
        return project_edit_page::answer(state, viewer, request, &dialog, None).await;
    }
    Ok(dialog(state, viewer, uri, content, Vec::new(), done))
}

/// `GET|POST /project/{watch|unwatch}/{id}/`.
async fn watch<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (id, is_watch): (i64, bool),
    (method, style): (Method, Style),
    (uri, headers, body): (Uri, HeaderMap, Bytes),
) -> Result<Response, PageError> {
    let request = LoginRequest::new(method, uri, headers, &body);
    let result = watch_project_as(state, viewer, (id, is_watch), style, &request).await;
    project_edit_page::workflow_result(&request, result)
}

/// [`watch()`] once the request is read.
async fn watch_project_as<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (id, is_watch): (i64, bool),
    style: Style,
    request: &LoginRequest,
) -> Result<Response, PageError> {
    let uri = &request.uri;
    let project = load(state, viewer, id).await?;
    if let Some(parent) = &project.parent_phid {
        // `isUserAncestorWatcher()`: watching the parent watches its
        // subprojects and milestones, which PHP says with the parent's tag,
        // whatever the request.
        let database = state.database();
        let watches = |phid: Phid| async move {
            storage::load_edge_destinations(database, &phid, storage::OBJECT_HAS_WATCHER)
                .await
                .map(|watchers| watchers.contains(&viewer.user.phid))
        };
        if !watches(project.phid.clone()).await? && watches(parent.clone()).await? {
            return watching_ancestor(state, viewer, request, (id, parent)).await;
        }
    }
    let via = request.str("via").unwrap_or_default().to_owned();
    let done = if via == "profile" {
        format!("/project/profile/{id}/")
    } else {
        format!("/project/members/{id}/")
    };
    // `isDialogFormPost()`: other posts show the dialog again.
    if project_edit_page::is_form_post(state, viewer, request).await?
        && !matches!(request.str("__dialog__"), None | Some("" | "0"))
    {
        let operation = if is_watch {
            Operation::Add
        } else {
            Operation::Remove
        };
        let actor = viewer.user.phid.as_str().to_owned();
        let changes = vec![Change::Watchers(operation, vec![actor])];
        apply(state, viewer, project, changes).await?;
        return project_edit_page::redirect(state, viewer, request, &done).await;
    }
    let content = if is_watch {
        (
            "Watch Project?",
            vec![
                "Watching a project will let you monitor it closely. You will receive email and \
                 notifications about changes to every object tagged with projects you watch.",
                "Watching a project also watches all subprojects and milestones of that project.",
            ],
            Some("Watch Project"),
        )
    } else {
        (
            "Unwatch Project?",
            vec![
                "You will no longer receive email or notifications about every object associated \
                 with this project.",
            ],
            Some("Unwatch Project"),
        )
    };
    if crate::workflow::is_workflow(request) || style == Style::Phabricator {
        let (title, paragraphs, submit) = content;
        let paragraphs = paragraphs.into_iter().map(str::to_owned).collect();
        let mut dialog = project_edit_page::new_dialog(title, uri.path(), paragraphs, submit, done);
        // `addHiddenInput('via', $request->getStr('via'))`.
        dialog.hidden = vec![("via".to_owned(), request.str("via").map(str::to_owned))];
        return project_edit_page::answer(state, viewer, request, &dialog, None).await;
    }
    let hidden = vec![("__dialog__", "1".to_owned()), ("via", via)];
    Ok(dialog(state, viewer, uri, content, hidden, done))
}

/// The "Watching Ancestor" dialog of a subproject whose parent the viewer
/// watches (`isUserAncestorWatcher()`), to workflow requests: the parent's
/// tag (`renderTag()` of its handle, rendered before the dialog) and a
/// cancel button. As a page it stays PHP's.
async fn watching_ancestor<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
    (id, parent): (i64, &Phid),
) -> Result<Response, PageError> {
    if !crate::workflow::is_workflow(request) {
        return Err(PageError::Fallback(
            "watching a subproject whose parent the viewer watches",
        ));
    }
    let parent = storage::load_by_phid(state.database(), std::slice::from_ref(parent))
        .await?
        .pop()
        .ok_or(PageError::Fallback(
            "subprojects of parents which don't exist",
        ))?;
    let icon = web::set_icons(state.config())
        .and_then(|icons| icons.into_iter().find(|icon| icon.key == parent.icon))
        .ok_or(PageError::Fallback("unusual project icons"))?
        .icon;
    let mut resources = crate::workflow::resources(state, viewer, request).await?;
    let tag = crate::phui::views::Tag {
        name: parent.name.clone(),
        icon: Some(icon),
        color: Some(parent.color.clone()),
        href: Some(parent.uri()),
        ..crate::phui::views::Tag::default()
    }
    .render(&mut resources);
    let dialog = crate::phui::views::Dialog {
        title: "Watching Ancestor".to_owned(),
        submit_uri: Some(request.uri.path().to_owned()),
        paragraphs: vec![format!(
            "You are already watching {tag}, an ancestor of this project, and are thus \
             watching all of its subprojects."
        )],
        cancel_uri: if request.str("via") == Some("profile") {
            format!("/project/profile/{id}/")
        } else {
            format!("/project/members/{id}/")
        },
        cancel_text: "Cancel".to_owned(),
        ..crate::phui::views::Dialog::default()
    };
    crate::workflow::dialog_in(state, viewer, request, resources, &dialog)
}

/// `/project/watch/{id}/`.
#[expect(
    clippy::too_many_arguments,
    reason = "the request's parts, as axum hands them"
)]
pub(crate) async fn watch_project<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path(id): Path<i64>,
    method: Method,
    style: Style,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    watch(
        state.as_ref(),
        &viewer,
        (id, true),
        (method, style),
        (uri, headers, body),
    )
    .await
}

/// `/project/unwatch/{id}/`.
#[expect(
    clippy::too_many_arguments,
    reason = "the request's parts, as axum hands them"
)]
pub(crate) async fn unwatch_project<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path(id): Path<i64>,
    method: Method,
    style: Style,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    watch(
        state.as_ref(),
        &viewer,
        (id, false),
        (method, style),
        (uri, headers, body),
    )
    .await
}

/// The global policies the policy controls offer
/// (`PhabricatorPolicyQuery::getGlobalPolicies()`, with the object policy
/// of the edited object after "All Users"), and their names.
fn global_policies(
    allow_public: bool,
    object_policy: Option<(&'static str, &'static str)>,
) -> Vec<(&'static str, &'static str)> {
    let mut policies = Vec::new();
    if allow_public {
        policies.push(("public", "Public (No Login Required)"));
    }
    policies.push(("users", "All Users"));
    policies.extend(object_policy);
    policies.extend([("admin", "Administrators"), ("no-one", "No One")]);
    policies
}

/// The policy fields of a form (key, label and current value), with the
/// global policies and `object_policy`. Policies the form doesn't list
/// are named by their handle.
pub(crate) async fn policy_controls<S: WebState>(
    state: &S,
    viewer: &WebUser,
    object_policy: Option<(&'static str, &'static str)>,
    values: Vec<(&'static str, &'static str, String)>,
) -> Result<Vec<PolicyField>, PageError> {
    let allow_public = state
        .config()
        .value("policy.allow-public")
        .is_some_and(phab_core::php::is_truthy);
    let globals = global_policies(allow_public, object_policy);
    let others: Vec<Phid> = values
        .iter()
        .filter(|(_, _, value)| !globals.iter().any(|(key, _)| key == value))
        .map(|(_, _, value)| Phid::new(value.as_str()))
        .filter(|phid| matches!(phid.phid_type().as_str(), "USER" | "PROJ"))
        .collect();
    let scope = Scope::new(state, viewer);
    let handles = harbormaster::load_handles(state, &scope, &others).await?;
    Ok(values
        .into_iter()
        .map(|(key, label, value)| {
            let mut options: Vec<PolicyOption> = globals
                .iter()
                .map(|(policy, name)| PolicyOption {
                    value: (*policy).to_owned(),
                    label: (*name).to_owned(),
                    selected: *policy == value,
                })
                .collect();
            if !options.iter().any(|option| option.selected) {
                let phid = Phid::new(value.as_str());
                let label = match phid.phid_type().as_str() {
                    "PROJ" => format!(
                        "Members of {}",
                        harbormaster::handle(&handles, &phid).full_name
                    ),
                    "USER" => harbormaster::handle(&handles, &phid).name.clone(),
                    "PLCY" => "Custom Policy".to_owned(),
                    _ => value.clone(),
                };
                options.insert(
                    0,
                    PolicyOption {
                        value,
                        label,
                        selected: true,
                    },
                );
            }
            PolicyField {
                key,
                label,
                options,
            }
        })
        .collect())
}

/// The policy fields of the project form, with the project's values
/// selected.
async fn policy_fields<S: WebState>(
    state: &S,
    viewer: &WebUser,
    project: &Project,
) -> Result<Vec<PolicyField>, PageError> {
    let values = vec![
        ("policy.view", "Visible To", project.view_policy.clone()),
        ("policy.edit", "Editable By", project.edit_policy.clone()),
        ("policy.join", "Joinable By", project.join_policy.clone()),
    ];
    let object_policy = Some(("obj.project.members", "Project Members"));
    policy_controls(state, viewer, object_policy, values).await
}

/// The project `id` the edit form edits, or why PHP shows the form.
async fn editable<S: WebState>(state: &S, viewer: &WebUser, id: i64) -> Result<Project, PageError> {
    let project = load(state, viewer, id).await?;
    if !has(state, viewer, &project, Capability::EDIT).await? {
        // The edit engine's query requires `CAN_EDIT`: its policy
        // exception.
        return Err(crate::project_members::edit_rejection(state, viewer, &project).await);
    }
    let context = web_edit::context(state);
    let request = web_edit::request(state, &context, viewer, Map::new());
    if let Some(reason) = web::unported_form(&request).await.map_err(method_error)? {
        return Err(PageError::Fallback(reason));
    }
    Ok(project)
}

/// `getStrList()`: the items between whitespace and commas.
pub(crate) fn str_list(text: &str) -> Vec<String> {
    text.split(|character: char| {
        matches!(character, ' ' | '\t' | '\n' | '\x0b' | '\x0c' | '\r' | ',')
    })
    .filter(|item| !item.is_empty())
    .map(str::to_owned)
    .collect()
}

/// `getStr()`: a value with its newlines normalized (browsers send a
/// textarea's lines with CRLF).
fn get_str(value: &str) -> String {
    value.replace("\r\n", "\n").replace('\r', "\n")
}

/// What the form posts, once each field is read as PHP reads it.
struct Submitted {
    name: String,
    description: Option<String>,
    icon: String,
    color: String,
    slugs: Vec<String>,
    policies: [String; 3],
}

impl Submitted {
    fn from_request(request: &LoginRequest) -> Result<Self, &'static str> {
        let field = |key: &str| {
            request
                .str(key)
                .map(get_str)
                .ok_or("form posts without every field")
        };
        if request.exists("slugs[]") || !request.array("slugs").is_empty() {
            return Err("hashtags as a list");
        }
        let description = field(DESCRIPTION)?;
        Ok(Self {
            name: field("name")?,
            // `readValueFromRequest()`: an empty value is none.
            description: Some(description).filter(|text| !text.is_empty()),
            icon: field("icon")?,
            color: field("color")?,
            slugs: str_list(&field("slugs")?),
            policies: [
                field("policy.view")?,
                field("policy.edit")?,
                field("policy.join")?,
            ],
        })
    }
}

/// A form post without some of its policies, the other fields there: PHP
/// saves the null policies once the rest validates, and fails on the first
/// (`AphrontQueryException`, nothing committed). Only a rename PHP accepts
/// (or no change) is known to validate; `None` otherwise.
async fn missing_policies<S: WebState>(
    state: &S,
    viewer: &WebUser,
    project: &Project,
    request: &LoginRequest,
) -> Result<Option<PageError>, PageError> {
    let keys = [
        ("policy.view", "viewPolicy", &project.view_policy),
        ("policy.edit", "editPolicy", &project.edit_policy),
        ("policy.join", "joinPolicy", &project.join_policy),
    ];
    let Some(column) = keys
        .iter()
        .find(|(key, ..)| !request.exists(key))
        .map(|(_, column, _)| *column)
    else {
        return Ok(None);
    };
    let field = |key: &str| request.str(key).map(get_str);
    let (Some(name), Some(description), Some(icon), Some(color), Some(slugs)) = (
        field("name"),
        field(DESCRIPTION),
        field("icon"),
        field("color"),
        field("slugs"),
    ) else {
        return Ok(None);
    };
    if request.exists("slugs[]") || !request.array("slugs").is_empty() {
        return Ok(None);
    }
    let policy = |index: usize| {
        let (key, _, stored) = keys[index];
        request.str(key).unwrap_or(stored).to_owned()
    };
    let submitted = Submitted {
        name,
        description: Some(description).filter(|text| !text.is_empty()),
        icon,
        color,
        slugs: str_list(&slugs),
        policies: [policy(0), policy(1), policy(2)],
    };
    let (changes, _) = changes(state, viewer, project, submitted).await?;
    match changes.as_slice() {
        [] => {}
        [Change::Name(name)] => {
            if !web::is_valid_rename(state.database(), project, name)
                .await
                .map_err(method_error)?
            {
                return Ok(None);
            }
        }
        _ => return Ok(None),
    }
    if state.config().is_read_only() {
        return Ok(None);
    }
    Ok(Some(crate::error_pages::Unhandled::null_column(
        column,
        crate::error_pages::Controller::new(&project_edit_page::PROJECTS_DIALOG, "/project/"),
    )))
}

/// The editor's changes for the fields which differ from the project's
/// values, in the form's order; the others have no effect. Changes Rust
/// doesn't write are left to PHP.
///
/// With the changes, which of the view and edit policies take their
/// capability away from the viewer (`validatePolicyTransaction()`'s
/// errors): the view policy keeps it for the project's members
/// (`hasAutomaticCapability()`).
async fn changes<S: WebState>(
    state: &S,
    viewer: &WebUser,
    project: &Project,
    submitted: Submitted,
) -> Result<(Vec<Change>, [bool; 2]), PageError> {
    let database = state.database();
    let mut changes = Vec::new();
    if submitted.name != project.name {
        changes.push(Change::Name(submitted.name));
    }
    // The description is a custom field (`PhabricatorCustomFieldEditEngineExtension`,
    // whose fields come after the policies'): its transaction is the last.
    let stored = storage::load_stored_description(database, &project.phid).await?;
    let description = match submitted.description {
        // An unchanged description is dropped as without effect, after the
        // editor expanded its remarkup: the files it embeds are referenced
        // when the project doesn't have them (a custom field's blocks have
        // no old value).
        Some(text) if Some(&text) == stored.as_ref() => {
            remarkup::attaches_files(state.config(), &text)
                .then_some(Change::Description(Some(text)))
        }
        same if same == stored => None,
        // Mentions and files are the editor's; an emptied description is
        // null (the row deleted).
        edited => Some(Change::Description(edited)),
    };
    // PHP doesn't validate icons and colors: any value the column holds
    // is saved (the editor leaves longer ones to PHP).
    if submitted.icon != project.icon {
        changes.push(Change::Icon(submitted.icon));
    }
    if submitted.color != project.color {
        changes.push(Change::Color(submitted.color));
    }
    let slugs = web::additional_slugs(database, project).await?;
    if submitted.slugs != slugs {
        changes.push(Change::Slugs(submitted.slugs));
    } else if !web::slugs_are_normal(&slugs) {
        // An unchanged value is a default transaction (`core.default`),
        // which hashtags still in an old form give an effect.
        return Err(PageError::Fallback("hashtags which aren't normalized"));
    }
    // `validatePolicyTransaction()` of the view and edit policies: known
    // policies the viewer keeps without the project's automatic
    // capabilities (its members see it), which PHP would grant too. PHP
    // doesn't validate the join policy; Rust writes those it knows.
    let [view, edit, join] = submitted.policies;
    let mut excluded = [false, false];
    if view != project.view_policy {
        excluded[0] =
            web_edit::forced_global_policy_excludes(state, viewer, Capability::VIEW, &view).await?
                && !is_member(state, viewer, project).await?;
        // `scrambleFileSecrets()`: the attached files whose own policy
        // isn't open get new secrets, which Rust leaves to PHP.
        if web_edit::has_files_to_scramble(state, &project.phid).await? {
            return Err(PageError::Fallback(
                "view policies of projects with files to scramble",
            ));
        }
        changes.push(Change::ViewPolicy(view));
    }
    if edit != project.edit_policy {
        excluded[1] =
            web_edit::forced_global_policy_excludes(state, viewer, Capability::EDIT, &edit).await?;
        changes.push(Change::EditPolicy(edit));
    }
    if join != project.join_policy {
        // Projects' object policy, which the form offers.
        if join != "obj.project.members" {
            web_edit::check_known_policy(state, &join).await?;
        }
        changes.push(Change::JoinPolicy(join));
    }
    changes.extend(description);
    Ok((changes, excluded))
}

/// Whether the viewer is a member of `project` (`isUserMember()`, a
/// project without subprojects: its own members).
async fn is_member<S: WebState>(
    state: &S,
    viewer: &WebUser,
    project: &Project,
) -> Result<bool, PageError> {
    let members = phab_db::edges::load_destination_phids(
        state.database(),
        std::slice::from_ref(&project.phid),
        &[phab_db::edges::PROJECT_HAS_MEMBER],
        None,
    )
    .await?;
    Ok(members.contains(&viewer.user.phid))
}

async fn edit_form<S: WebState>(
    state: &S,
    viewer: &WebUser,
    project: &Project,
    uri: &Uri,
) -> Result<EditPage, PageError> {
    let database = state.database();
    let choices = Choices::load(state.config());
    let mut icons: Vec<Choice> = choices
        .icons
        .iter()
        .map(|icon| Choice {
            value: icon.key.clone(),
            label: icon.name.clone(),
            selected: icon.key == project.icon,
        })
        .collect();
    if !icons.iter().any(|icon| icon.selected) {
        icons.insert(
            0,
            Choice {
                value: project.icon.clone(),
                label: project.icon.clone(),
                selected: true,
            },
        );
    }
    let mut colors: Vec<Choice> = choices
        .colors
        .iter()
        .map(|(key, name)| Choice {
            value: key.clone(),
            label: name.clone(),
            selected: *key == project.color,
        })
        .collect();
    if !colors.iter().any(|color| color.selected) {
        colors.insert(
            0,
            Choice {
                value: project.color.clone(),
                label: project.color.clone(),
                selected: true,
            },
        );
    }
    let slugs = web::additional_slugs(database, project).await?;
    let description = storage::load_stored_description(database, &project.phid)
        .await?
        .unwrap_or_default();
    let title = format!("Edit Project: {}", project.name);
    Ok(EditPage {
        shell: Shell::for_user(state.config(), viewer, &title, current(uri)),
        id: project.id,
        name: project.name.clone(),
        project_name: title,
        description,
        icons,
        colors,
        slugs: slugs.join(", "),
        policies: policy_fields(state, viewer, project).await?,
        errors: Vec::new(),
    })
}

/// `GET|POST /project/edit/{id}/`.
#[expect(
    clippy::too_many_arguments,
    reason = "the request's parts, as axum hands them"
)]
#[expect(
    clippy::too_many_lines,
    reason = "the edit engine's checks, in PHP's order"
)]
pub(crate) async fn edit<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path(id): Path<i64>,
    method: Method,
    style: Style,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    // `?parent=`, `?milestone=` and the like are for new projects.
    if uri.query().is_some_and(|query| !query.is_empty()) {
        return Err(PageError::Fallback("edit forms with parameters"));
    }
    let project = editable(state, &viewer, id).await?;
    if method != Method::POST && style == Style::Phabricator {
        return crate::project_edit_page::render(state, &viewer, &headers, &project, None).await;
    }
    if project.is_milestone() {
        // Its form has no icon, color nor policies (`willConfigureFields()`):
        // the modern form and the posts are PHP's.
        return Err(PageError::Fallback(
            "milestones, whose form has fewer fields",
        ));
    }
    let request = LoginRequest::new(method, uri.clone(), headers, &body);
    if !request.is_post() {
        return Ok(Page(edit_form(state, &viewer, &project, &uri).await?).into_response());
    }
    web_edit::check_form_post(state, &viewer, &request)?;
    // The form of subprojects and parents has other crumbs and hints:
    // when PHP shows it again, it stays PHP's.
    let (_, has_subprojects) = web::membership_flags(state.database(), &project).await?;
    let in_hierarchy = project.parent_phid.is_some() || has_subprojects;
    if project.is_archived() {
        // The form's color is "disabled" (`getColor()`), which its select
        // doesn't offer: whatever it posts is a color transaction.
        return Err(PageError::Fallback("edit forms of archived projects"));
    }
    let submitted = match Submitted::from_request(&request) {
        Ok(submitted) => submitted,
        Err(reason) => {
            return Err(missing_policies(state, &viewer, &project, &request)
                .await?
                .unwrap_or(PageError::Fallback(reason)));
        }
    };
    let posted_name = submitted.name.clone();
    // A post without a change saves the project all the same.
    let (changes, excluded) = changes(state, &viewer, &project, submitted).await?;
    if excluded.iter().any(|excludes| *excludes) {
        // `validatePolicyTransaction()`'s errors: the form again, in the
        // Phabricator style, when only policies and the name change (the
        // other fields show the project's values).
        let policies_only = changes.iter().all(|change| {
            matches!(
                change,
                Change::Name(_)
                    | Change::ViewPolicy(_)
                    | Change::EditPolicy(_)
                    | Change::JoinPolicy(_)
            )
        });
        if !policies_only {
            return Err(PageError::Fallback("policies which exclude the viewer"));
        }
        if in_hierarchy {
            return Err(PageError::Fallback("edit forms of subprojects and parents"));
        }
        let name = changes.iter().find_map(|change| match change {
            Change::Name(name) => Some(name.clone()),
            _ => None,
        });
        // A name PHP refuses too adds its errors: left to PHP.
        if let Some(name) = &name
            && !web::is_valid_rename(state.database(), &project, name)
                .await
                .map_err(method_error)?
        {
            return Err(PageError::Fallback("policies which exclude the viewer"));
        }
        let mut shown = [
            project.view_policy.clone(),
            project.edit_policy.clone(),
            project.join_policy.clone(),
        ];
        for change in &changes {
            match change {
                Change::ViewPolicy(policy) => shown[0].clone_from(policy),
                Change::EditPolicy(policy) => shown[1].clone_from(policy),
                Change::JoinPolicy(policy) => shown[2].clone_from(policy),
                _ => {}
            }
        }
        let errors = ["view", "edit"]
            .into_iter()
            .zip(excluded)
            .filter(|(_, excludes)| *excludes)
            .map(|(capability, _)| web_edit::excluded_policy_message(capability))
            .collect();
        if style != Style::Phabricator {
            // The modern form with the posted name and policies.
            let mut shown_project = project.clone();
            let [view, edit, join] = shown;
            shown_project.view_policy = view;
            shown_project.edit_policy = edit;
            shown_project.join_policy = join;
            let mut page = edit_form(state, &viewer, &shown_project, &uri).await?;
            if let Some(name) = name {
                page.name = name;
            }
            page.errors = errors;
            return Ok(crate::style::unwritten(Page(page).into_response()));
        }
        let refused = project_edit_page::Refused::Policies {
            name,
            shown,
            excluded,
            errors,
        };
        let response =
            project_edit_page::render(state, &viewer, request.headers(), &project, Some(refused))
                .await?;
        return Ok(crate::style::unwritten(response));
    }
    // A rename alone PHP refuses shows the form again, the other fields
    // as the project has them (`changes()` found them unchanged).
    let renames_only = matches!(changes.as_slice(), [Change::Name(_)]);
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    let context = web_edit::context(state);
    let api = web_edit::request(state, &context, &viewer, Map::new());
    if let Err(error) = web::apply(&api, project.clone(), changes).await {
        return match phab_conduit::edit::validation_messages(&error) {
            Some(_) if in_hierarchy => {
                Err(PageError::Fallback("edit forms of subprojects and parents"))
            }
            Some(messages) if renames_only && style != Style::Phabricator => {
                let mut page = edit_form(state, &viewer, &project, &uri).await?;
                page.name = posted_name;
                page.errors = messages;
                Ok(crate::style::unwritten(Page(page).into_response()))
            }
            Some(messages) if renames_only => {
                let refused = Some(project_edit_page::Refused::Name {
                    name: posted_name,
                    errors: messages,
                });
                crate::project_edit_page::render(
                    state,
                    &viewer,
                    request.headers(),
                    &project,
                    refused,
                )
                .await
            }
            _ => Err(method_error(error)),
        };
    }
    // `newEditResponse()`.
    let mut request = request;
    request.set_submit_cookie(state.config(), "projects.project", state.now());
    Ok(request.redirect(state.config(), &format!("/project/manage/{id}/")))
}

/// PHP's routes of the project writes.
/// `GET|POST /project/edit/nocreate/` (`buildNoCreateResponse()`), which
/// the create crumb of logged-out visitors opens as a workflow: they get
/// the login page or dialog from `UsersOnly` (the edit controller isn't
/// public); users PHP's "No Create Permission" dialog.
pub(crate) async fn no_create<S: WebState>(
    crate::viewer::UsersOnly(_viewer): crate::viewer::UsersOnly,
) -> Result<Response, PageError> {
    Err(PageError::Fallback("the no-create dialog"))
}

pub(crate) fn routes<S: WebState>() -> Router<Arc<S>> {
    Router::new()
        .route(
            "/project/update/{id}/{action}/",
            routing::get(update::<S>).post(update::<S>),
        )
        .route(
            "/project/watch/{id}/",
            routing::get(watch_project::<S>).post(watch_project::<S>),
        )
        .route(
            "/project/unwatch/{id}/",
            routing::get(unwatch_project::<S>).post(unwatch_project::<S>),
        )
        .route(
            "/project/edit/{id}/",
            routing::get(edit::<S>).post(edit::<S>),
        )
        .route(
            "/project/edit/",
            routing::get(crate::project_create_page::create::<S>)
                .post(crate::project_create_page::create::<S>),
        )
        .route(
            "/project/edit/nocreate/",
            routing::get(no_create::<S>).post(no_create::<S>),
        )
        .route(
            "/project/edit/form/{key}/",
            routing::get(crate::project_create_page::create_with_form::<S>)
                .post(crate::project_create_page::create_with_form::<S>),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_split_like_php() {
        assert_eq!(str_list(" a, b,,c\td "), ["a", "b", "c", "d"]);
        assert_eq!(str_list(" , "), Vec::<String>::new());
    }

    #[test]
    fn public_is_offered_when_allowed() {
        assert_eq!(global_policies(false, None)[0].0, "users");
        assert_eq!(global_policies(true, None)[0].0, "public");
    }
}
