//! The member writes of the project pages, made as PHP's make them: adding
//! members (`/project/members/<id>/add/`,
//! `PhabricatorProjectMembersAddController`), removing a member or a
//! watcher (`/project/{members|watchers}/<id>/remove/`,
//! `PhabricatorProjectMembersRemoveController`) and silencing the mail to
//! members (`/project/silence/<id>/`, `PhabricatorProjectSilenceController`),
//! locking the membership (`/project/lock/<id>/`,
//! `PhabricatorProjectLockController`) and archiving or activating the
//! project (`/project/archive/<id>/`, `PhabricatorProjectArchiveController`),
//! through the Rust project editor with a web content source; choosing
//! the default picture (`/project/picture/<id>/`,
//! `PhabricatorProjectEditPictureController`); and the dialog before the
//! first subproject (`/project/warning/<id>/`,
//! `PhabricatorProjectSubprojectWarningController`), which only redirects
//! to PHP's form.
//!
//! The forms post PHP's fields (`memberPHIDs[]`, `phid`), so the replay of
//! a post Rust leaves to PHP is PHP's own. Without a JavaScript tokenizer,
//! the "Add Members" dialog takes usernames in its own `rust.add` input: a
//! post with names doesn't write, it shows the dialog again with their
//! users checked, so that the post which writes is a PHP form post.
//!
//! The archive of a project the viewer can't edit is PHP's policy
//! exception, drawn by Rust (subprojects and milestones go to PHP).
//!
//! Left to PHP (`421`, before writing): projects the viewer can't edit
//! (PHP raises a policy exception), invalid CSRF tokens, Quicksand
//! requests and workflow requests ending in an error, silencing milestones
//! and parents, locking without `project.can.lock` (a policy exception),
//! the picture form and every picture but the default one, and every edit
//! the editor leaves to PHP, which includes PHIDs which are not users. The
//! dialogs answer `JX.Workflow`'s requests with PHP's JSON
//! ([`project_edit_page::answer()`]).

use std::sync::Arc;

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::{IntoResponse, Response};
use axum::{Router, routing};
use phab_app_project::web::{self, Change, Operation};
use phab_app_project::{Project, storage};
use phab_core::Phid;
use phab_policy::Capability;

use crate::error::PageError;
use crate::login::request::LoginRequest;
use crate::phui::views::{Dialog, LazyHtml};
use crate::project_edit::{apply, dialog_page, has, load};
use crate::project_edit_page::new_dialog;
use crate::response::Page;
use crate::shell::Shell;
use crate::state::WebState;
use crate::style::Style;
use crate::viewer::WebUser;
use crate::{actions, project_edit_page, workflow};

/// `PhabricatorProjectSilencedEdgeType`.
const SILENCED: i64 = 61;

/// A dialog's child of text.
fn text_child(text: &str) -> LazyHtml {
    let html = crate::diff_html::escape(text);
    LazyHtml(Arc::new(move |_: &mut crate::phui::Resources| html.clone()))
}

fn current(uri: &Uri) -> &str {
    uri.path_and_query().map_or("/", |path| path.as_str())
}

/// The project `id` the viewer may edit: PHP's query requires `CAN_EDIT`
/// and raises a policy exception, which explains the edit policy.
async fn editable<S: WebState>(state: &S, viewer: &WebUser, id: i64) -> Result<Project, PageError> {
    let project = load(state, viewer, id).await?;
    if !has(state, viewer, &project, Capability::EDIT).await? {
        return Err(edit_rejection(state, viewer, &project).await);
    }
    Ok(project)
}

/// The policy exception of a project the viewer can't edit, titled after
/// the handle's object name (the hashtag, or the name). Subprojects and
/// milestones, whose policies their ancestors extend, stay PHP's.
pub(crate) async fn edit_rejection<S: WebState>(
    state: &S,
    viewer: &WebUser,
    project: &Project,
) -> PageError {
    if project.is_milestone() || project.parent_phid.is_some() {
        return PageError::Fallback("projects the viewer can't edit");
    }
    let object_name = match &project.primary_slug {
        Some(slug) => format!("#{slug}"),
        None => project.name.clone(),
    };
    crate::error_pages::edit_rejection(
        state,
        viewer,
        (&object_name, &project.edit_policy),
        &[],
        crate::error_pages::Controller::new(&project_edit_page::PROJECTS_DIALOG, "/project/"),
    )
    .await
}

/// `supportsEditMembers()`: neither a milestone nor a parent.
async fn supports_edit_members<S: WebState>(
    state: &S,
    project: &Project,
) -> Result<bool, PageError> {
    let (_, has_subprojects) = web::membership_flags(state.database(), project).await?;
    Ok(!project.is_milestone() && !has_subprojects)
}

/// A user the dialog lists, checked.
pub(crate) struct Checked {
    phid: String,
    name: String,
}

#[derive(Template)]
#[template(path = "project_members_add.html")]
pub(crate) struct AddPage {
    shell: Shell,
    action: String,
    cancel: String,
    users: Vec<Checked>,
    error: Option<String>,
    adding: String,
}

/// `memberPHIDs`, as `getArr()` reads it: its values, in order.
fn member_phids(request: &LoginRequest) -> Vec<String> {
    request
        .array("memberPHIDs")
        .into_iter()
        .map(|(_, value)| value)
        .collect()
}

/// The dialog, with `phids` checked and the names which didn't resolve.
async fn add_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    uri: &Uri,
    phids: &[String],
    (error, adding): (Option<String>, String),
) -> Result<Response, PageError> {
    let ids: Vec<Phid> = phids.iter().map(|phid| Phid::new(phid.as_str())).collect();
    let users = phab_auth::user::load_users_by_phid(state.database(), &ids).await?;
    let users = phids
        .iter()
        .map(|phid| Checked {
            name: users
                .iter()
                .find(|user| user.phid.as_str() == phid)
                .map_or_else(|| phid.clone(), |user| user.user_name.clone()),
            phid: phid.clone(),
        })
        .collect();
    let id = uri.path().to_owned();
    Ok(Page(AddPage {
        shell: Shell::for_user(state.config(), viewer, "Add Members", current(uri)),
        cancel: id.trim_end_matches("add/").to_owned(),
        action: id,
        users,
        error,
        adding,
    })
    .into_response())
}

/// `GET|POST /project/members/{id}/add/`.
#[expect(
    clippy::too_many_arguments,
    reason = "the request's parts, as axum hands them"
)]
pub(crate) async fn add<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path(id): Path<i64>,
    method: Method,
    style: Style,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let request = LoginRequest::new(method, uri, headers, &body);
    let result = add_members(state.as_ref(), &viewer, id, style, &request).await;
    project_edit_page::workflow_result(&request, result)
}

/// [`add()`] once the request is read.
async fn add_members<S: WebState>(
    state: &S,
    viewer: &WebUser,
    id: i64,
    style: Style,
    request: &LoginRequest,
) -> Result<Response, PageError> {
    let uri = &request.uri;
    let project = editable(state, viewer, id).await?;
    let done = format!("/project/members/{id}/");
    let page =
        workflow::is_workflow(request) || (style == Style::Phabricator && !request.is_post());
    if !supports_edit_members(state, &project).await? {
        let content = (
            "Unsupported Project",
            vec![
                "Parent projects and milestones do not support adding members. You can add \
                 members directly to any non-parent subproject."
                    .to_owned(),
            ],
            None,
        );
        if page {
            let (title, paragraphs, submit) = content;
            let dialog = new_dialog(title, uri.path(), paragraphs, submit, done);
            return project_edit_page::answer(state, viewer, request, &dialog, Some(&project))
                .await;
        }
        return Ok(dialog_page(state, viewer, uri, content, Vec::new(), done).into_response());
    }
    if project_edit_page::is_form_post(state, viewer, request).await? {
        let mut phids = member_phids(request);
        let typed = request.str("rust.add").unwrap_or_default().to_owned();
        let names = actions::names(&typed);
        if !names.is_empty() {
            if workflow::is_workflow(request) {
                return Err(PageError::Fallback("workflow posts with Rust's own input"));
            }
            // Rust's own input: show the dialog again with the users checked.
            if let Some(name) = names.iter().find(|name| name.is_project) {
                let error = format!("Members are users: #{} is a project.", name.name);
                return add_page(state, viewer, uri, &phids, (Some(error), typed)).await;
            }
            match actions::resolve(state, viewer, &names).await {
                Ok(resolved) => {
                    for (phid, _) in resolved {
                        if !phids.iter().any(|known| known == phid.as_str()) {
                            phids.push(phid.into_string());
                        }
                    }
                    return add_page(state, viewer, uri, &phids, (None, String::new())).await;
                }
                Err(PageError::Invalid(error)) => {
                    return add_page(state, viewer, uri, &phids, (Some(error), typed)).await;
                }
                Err(other) => return Err(other),
            }
        }
        let changes = vec![Change::Members(Operation::Add, phids)];
        apply(state, viewer, project, changes).await?;
        return project_edit_page::redirect(state, viewer, request, &done).await;
    }
    if page {
        // `appendForm()`: the tokenizer renders with the dialog.
        let user_name = viewer.user.user_name.clone();
        let control = crate::phui::form::Control::Tokenizer {
            label: "Members".to_owned(),
            name: "memberPHIDs".to_owned(),
            datasource: "PhabricatorPeopleDatasource".to_owned(),
            placeholder: "Type a username...".to_owned(),
            tokens: Vec::new(),
        };
        let dialog = Dialog {
            children: Some(LazyHtml(Arc::new(move |resources| {
                crate::phui::form::layout_view(
                    resources,
                    &user_name,
                    std::slice::from_ref(&control),
                )
            }))),
            ..new_dialog(
                "Add Members",
                uri.path(),
                Vec::new(),
                Some("Add Members"),
                done,
            )
        };
        return project_edit_page::answer(state, viewer, request, &dialog, Some(&project)).await;
    }
    add_page(state, viewer, uri, &[], (None, String::new())).await
}

/// `GET|POST /project/{members|watchers}/{id}/remove/`.
async fn remove<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (id, is_watcher): (i64, bool),
    (method, style): (Method, Style),
    (uri, headers, body): (Uri, HeaderMap, Bytes),
) -> Result<Response, PageError> {
    let request = LoginRequest::new(method, uri, headers, &body);
    let result = remove_as(state, viewer, (id, is_watcher), style, &request).await;
    project_edit_page::workflow_result(&request, result)
}

/// [`remove()`] once the request is read.
async fn remove_as<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (id, is_watcher): (i64, bool),
    style: Style,
    request: &LoginRequest,
) -> Result<Response, PageError> {
    let uri = &request.uri;
    let project = editable(state, viewer, id).await?;
    if !is_watcher && !supports_edit_members(state, &project).await? {
        return Err(PageError::NotFound);
    }
    let done = format!("/project/members/{id}/");
    let phid = request.str("phid").unwrap_or_default().to_owned();
    if project_edit_page::is_form_post(state, viewer, request).await? {
        let removed = vec![phid];
        let changes = vec![if is_watcher {
            Change::Watchers(Operation::Remove, removed)
        } else {
            Change::Members(Operation::Remove, removed)
        }];
        apply(state, viewer, project, changes).await?;
        return project_edit_page::redirect(state, viewer, request, &done).await;
    }
    let users =
        phab_auth::user::load_users_by_phid(state.database(), &[Phid::new(phid.as_str())]).await?;
    let Some(user) = users.first() else {
        // PHP names other objects by their handle.
        return Err(PageError::Fallback("removing objects which are not users"));
    };
    let content = if is_watcher {
        (
            "Remove Watcher",
            vec![format!(
                "Remove {} as a watcher of {}?",
                user.user_name, project.name
            )],
            Some("Remove Watcher"),
        )
    } else {
        (
            "Remove Member",
            vec![format!(
                "Remove {} as a project member of {}?",
                user.user_name, project.name
            )],
            Some("Remove Member"),
        )
    };
    if workflow::is_workflow(request) || style == Style::Phabricator {
        // The names are in `<strong>` tags.
        let (title, submit) = if is_watcher {
            ("Remove Watcher", "Remove {user} as a watcher of {project}?")
        } else {
            (
                "Remove Member",
                "Remove {user} as a project member of {project}?",
            )
        };
        let strong = |text: &str| format!("<strong>{}</strong>", crate::diff_html::escape(text));
        let paragraph = submit
            .replace("{user}", &strong(&user.user_name))
            .replace("{project}", &strong(&project.name));
        let dialog = Dialog {
            title: title.to_owned(),
            submit_uri: Some(uri.path().to_owned()),
            hidden: vec![("phid".to_owned(), Some(phid))],
            paragraphs: vec![paragraph],
            submit: Some(title.to_owned()),
            cancel_uri: done,
            cancel_text: "Cancel".to_owned(),
            ..Dialog::default()
        };
        return project_edit_page::answer(state, viewer, request, &dialog, None).await;
    }
    let hidden = vec![("phid", phid)];
    Ok(dialog_page(state, viewer, uri, content, hidden, done).into_response())
}

/// `/project/members/{id}/remove/`.
#[expect(
    clippy::too_many_arguments,
    reason = "the request's parts, as axum hands them"
)]
pub(crate) async fn remove_member<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path(id): Path<i64>,
    method: Method,
    style: Style,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    remove(
        state.as_ref(),
        &viewer,
        (id, false),
        (method, style),
        (uri, headers, body),
    )
    .await
}

/// `/project/watchers/{id}/remove/`.
#[expect(
    clippy::too_many_arguments,
    reason = "the request's parts, as axum hands them"
)]
pub(crate) async fn remove_watcher<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path(id): Path<i64>,
    method: Method,
    style: Style,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    remove(
        state.as_ref(),
        &viewer,
        (id, true),
        (method, style),
        (uri, headers, body),
    )
    .await
}

/// `GET|POST /project/silence/{id}/`: the viewer's mail as a member.
#[expect(
    clippy::too_many_arguments,
    reason = "the request's parts, as axum hands them"
)]
pub(crate) async fn silence<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path(id): Path<i64>,
    method: Method,
    style: Style,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let request = LoginRequest::new(method, uri, headers, &body);
    let result = silence_as(state.as_ref(), &viewer, id, style, &request).await;
    project_edit_page::workflow_result(&request, result)
}

/// [`silence()`] once the request is read.
async fn silence_as<S: WebState>(
    state: &S,
    viewer: &WebUser,
    id: i64,
    style: Style,
    request: &LoginRequest,
) -> Result<Response, PageError> {
    let uri = &request.uri;
    let workflow = workflow::is_workflow(request);
    let project = load(state, viewer, id).await?;
    let done = format!("/project/members/{id}/");
    let database = state.database();
    let supported = supports_edit_members(state, &project).await?;
    // `isUserMember()` reads the materialized members: a milestone's are
    // its parent's, a parent's those of its subprojects.
    let (source, edge_type) = match (&project.parent_phid, supported) {
        (_, true) => (&project.phid, phab_db::edges::PROJECT_HAS_MEMBER),
        (Some(parent), false) if project.is_milestone() => {
            (parent, phab_db::edges::PROJECT_MATERIALIZED_MEMBER)
        }
        _ => (&project.phid, phab_db::edges::PROJECT_MATERIALIZED_MEMBER),
    };
    let members = storage::load_edge_destinations(database, source, edge_type).await?;
    let is_member = members.contains(&viewer.user.phid);
    if is_member && !supported {
        return Err(PageError::Fallback("silencing milestones and parents"));
    }
    if !is_member {
        let content = (
            "Not a Member",
            vec![
                "You are not a project member, so you do not receive mail sent to members of \
                 this project."
                    .to_owned(),
            ],
            None,
        );
        if workflow || (style == Style::Phabricator && !request.is_post()) {
            let (title, paragraphs, submit) = content;
            let dialog = new_dialog(title, uri.path(), paragraphs, submit, done);
            return project_edit_page::answer(state, viewer, request, &dialog, None).await;
        }
        return Ok(dialog_page(state, viewer, uri, content, Vec::new(), done).into_response());
    }
    let is_silenced = storage::load_edge_destinations(database, &project.phid, SILENCED)
        .await?
        .contains(&viewer.user.phid);
    // `isDialogFormPost()`: other posts show the dialog again.
    if project_edit_page::is_form_post(state, viewer, request).await?
        && !matches!(request.str("__dialog__"), None | Some("" | "0"))
    {
        let operation = if is_silenced {
            Operation::Remove
        } else {
            Operation::Add
        };
        let actor = viewer.user.phid.as_str().to_owned();
        apply(
            state,
            viewer,
            project,
            vec![Change::Silenced(operation, vec![actor])],
        )
        .await?;
        return project_edit_page::redirect(state, viewer, request, &done).await;
    }
    let content = if is_silenced {
        (
            "Enable Mail",
            "When mail is sent to members of this project, you will receive a copy.",
            "Enable Project Mail",
        )
    } else {
        (
            "Disable Mail",
            "When mail is sent to members of this project, you will no longer receive a copy.",
            "Disable Project Mail",
        )
    };
    let (title, paragraph, submit) = content;
    if workflow || style == Style::Phabricator {
        let dialog = new_dialog(
            title,
            uri.path(),
            vec![paragraph.to_owned()],
            Some(submit),
            done,
        );
        return project_edit_page::answer(state, viewer, request, &dialog, None).await;
    }
    let hidden = vec![("__dialog__", "1".to_owned())];
    Ok(dialog_page(
        state,
        viewer,
        uri,
        (title, vec![paragraph.to_owned()], Some(submit)),
        hidden,
        done,
    )
    .into_response())
}

/// `GET|POST /project/archive/{id}/`: archives the project, or activates
/// it again.
#[expect(
    clippy::too_many_arguments,
    reason = "the request's parts, as axum hands them"
)]
pub(crate) async fn archive<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path(id): Path<i64>,
    method: Method,
    style: Style,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let request = LoginRequest::new(method, uri, headers, &body);
    let result = archive_as(state.as_ref(), &viewer, id, style, &request).await;
    project_edit_page::workflow_result(&request, result)
}

/// [`archive()`] once the request is read.
async fn archive_as<S: WebState>(
    state: &S,
    viewer: &WebUser,
    id: i64,
    style: Style,
    request: &LoginRequest,
) -> Result<Response, PageError> {
    let uri = &request.uri;
    let project = load(state, viewer, id).await?;
    if !has(state, viewer, &project, Capability::EDIT).await? {
        return Err(edit_rejection(state, viewer, &project).await);
    }
    let done = format!("/project/manage/{id}/");
    let is_archived = project.is_archived();
    if project_edit_page::is_form_post(state, viewer, request).await? {
        // `PhabricatorProjectStatus::STATUS_ACTIVE` and `STATUS_ARCHIVED`.
        let status = if is_archived { 0 } else { 100 };
        apply(state, viewer, project, vec![Change::Status(status)]).await?;
        return project_edit_page::redirect(state, viewer, request, &done).await;
    }
    let content = if is_archived {
        (
            "Really activate project?",
            "This project will become active again.",
            "Activate Project",
        )
    } else {
        (
            "Really archive project?",
            "This project will be moved to the archive.",
            "Archive Project",
        )
    };
    let (title, paragraph, submit) = content;
    if workflow::is_workflow(request) || style == Style::Phabricator {
        // An `AphrontDialogView` of its own: no submit URI, the text as a
        // child.
        let dialog = crate::phui::views::Dialog {
            title: title.to_owned(),
            children: Some(text_child(paragraph)),
            submit: Some(submit.to_owned()),
            cancel_uri: done,
            cancel_text: "Cancel".to_owned(),
            ..crate::phui::views::Dialog::default()
        };
        return project_edit_page::answer(state, viewer, request, &dialog, None).await;
    }
    Ok(dialog_page(
        state,
        viewer,
        uri,
        (title, vec![paragraph.to_owned()], Some(submit)),
        Vec::new(),
        done,
    )
    .into_response())
}

/// `GET|POST /project/lock/{id}/`: locks the membership, or unlocks it.
#[expect(
    clippy::too_many_arguments,
    reason = "the request's parts, as axum hands them"
)]
pub(crate) async fn lock<S: WebState>(
    State(state): State<Arc<S>>,
    // `PhabricatorProjectLockController` allows logged-out visitors, posts
    // included: they get the policy exception of its capability, which
    // `crate::error_pages::render` draws as the login page without
    // `next_uri` (when Rust login is on), or the "Login Required" dialog
    // of a workflow request.
    crate::viewer::PublicPostViewer(viewer): crate::viewer::PublicPostViewer,
    Path(id): Path<i64>,
    method: Method,
    style: Style,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let request = LoginRequest::new(method, uri, headers, &body);
    let result = lock_as(state.as_ref(), &viewer, id, style, &request).await;
    project_edit_page::workflow_result(&request, result)
}

/// [`lock()`] once the request is read.
async fn lock_as<S: WebState>(
    state: &S,
    viewer: &WebUser,
    id: i64,
    style: Style,
    request: &LoginRequest,
) -> Result<Response, PageError> {
    let uri = &request.uri;
    let workflow = workflow::is_workflow(request);
    viewer
        .require_application(state, phab_policy::application::PROJECT)
        .await?;
    // `requireApplicationCapability()`: PHP raises a policy exception.
    let can_lock = crate::favorites::has_application_capability(
        state,
        &viewer.user.viewer(),
        phab_policy::application::PROJECT,
        ("project.can.lock", phab_policy::POLICY_ADMIN),
    )
    .await?;
    if !can_lock {
        return Err(crate::error_pages::application_rejection(
            state,
            viewer,
            (phab_policy::application::PROJECT, "Projects"),
            ("project.can.lock", phab_policy::POLICY_ADMIN),
            (
                "Can Lock Project Membership",
                "You do not have permission to lock project membership.",
            ),
            crate::error_pages::Controller::new(
                &crate::project_edit_page::PROJECTS_DIALOG,
                "/project/",
            ),
        )
        .await);
    }
    // An install whose capability visitors have: PHP's.
    viewer.require_logged_in()?;
    let project = editable(state, viewer, id).await?;
    let done = format!("/project/members/{id}/");
    if !supports_edit_members(state, &project).await? {
        let content = (
            "Membership Immutable",
            vec!["This project does not support editing membership.".to_owned()],
            None,
        );
        if workflow || (style == Style::Phabricator && !request.is_post()) {
            // `appendChild()`: the text, not a paragraph.
            let (title, paragraphs, submit) = content;
            let dialog = Dialog {
                children: Some(text_child(&paragraphs[0])),
                ..new_dialog(title, uri.path(), Vec::new(), submit, done)
            };
            return project_edit_page::answer(state, viewer, request, &dialog, None).await;
        }
        return Ok(dialog_page(state, viewer, uri, content, Vec::new(), done).into_response());
    }
    let (is_locked, _) = web::membership_flags(state.database(), &project).await?;
    if project_edit_page::is_form_post(state, viewer, request).await? {
        let locked = i64::from(!is_locked);
        apply(state, viewer, project, vec![Change::Locked(locked)]).await?;
        return project_edit_page::redirect(state, viewer, request, &done).await;
    }
    let content = if is_locked {
        (
            "Unlock Project",
            "If you unlock this project, members will be free to leave.",
        )
    } else {
        (
            "Lock Project",
            "If you lock this project, members will be prevented from leaving it.",
        )
    };
    let (title, paragraph) = content;
    if workflow || style == Style::Phabricator {
        let dialog = new_dialog(
            title,
            uri.path(),
            vec![paragraph.to_owned()],
            Some(title),
            done,
        );
        return project_edit_page::answer(state, viewer, request, &dialog, None).await;
    }
    Ok(dialog_page(
        state,
        viewer,
        uri,
        (title, vec![paragraph.to_owned()], Some(title)),
        Vec::new(),
        done,
    )
    .into_response())
}

/// `GET|POST /project/warning/{id}/`: the post goes on to PHP's form of a
/// new subproject.
#[expect(
    clippy::too_many_arguments,
    reason = "the request's parts, as axum hands them"
)]
pub(crate) async fn warning<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path(id): Path<i64>,
    method: Method,
    style: Style,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let request = LoginRequest::new(method, uri, headers, &body);
    let result = warning_as(state.as_ref(), &viewer, id, style, &request).await;
    project_edit_page::workflow_result(&request, result)
}

/// [`warning()`] once the request is read.
async fn warning_as<S: WebState>(
    state: &S,
    viewer: &WebUser,
    id: i64,
    style: Style,
    request: &LoginRequest,
) -> Result<Response, PageError> {
    let uri = &request.uri;
    let project = load(state, viewer, id).await?;
    if !has(state, viewer, &project, Capability::EDIT).await? {
        return Err(PageError::NotFound);
    }
    if project_edit_page::is_form_post(state, viewer, request).await? {
        let next = format!("/project/edit/?parent={id}");
        return project_edit_page::redirect(state, viewer, request, &next).await;
    }
    if workflow::is_workflow(request) || style == Style::Phabricator {
        // `PHUIRemarkupView` of the help, with `getDoclink()`.
        let help = "Creating a project's first subproject **moves all members** to become \
                    members of the subproject instead.\n\nSee [[ \
                    https://secure.phabricator.com/diviner/find/?name=Projects%20User%20Guide&type=article&jump=1 \
                    | Projects User Guide ]] in the documentation for details. This process can \
                    not be undone.";
        let rendered = crate::remarkup::render_phui_views(state, &viewer.user.viewer(), &[help])
            .await?
            .remove(0);
        let html = crate::phui::div("phabricator-remarkup", &rendered);
        let dialog = Dialog {
            children: Some(LazyHtml(Arc::new(move |_: &mut crate::phui::Resources| {
                html.clone()
            }))),
            ..new_dialog(
                "Convert to Parent Project",
                uri.path(),
                Vec::new(),
                Some("Convert Project"),
                format!("/project/subprojects/{id}/"),
            )
        };
        return project_edit_page::answer(state, viewer, request, &dialog, Some(&project)).await;
    }
    let content = (
        "Convert to Parent Project",
        vec![
            "Creating a project's first subproject moves all members to become members of the \
             subproject instead."
                .to_owned(),
            "See Projects User Guide in the documentation for details. This process can not \
             be undone."
                .to_owned(),
        ],
        Some("Convert Project"),
    );
    let cancel = format!("/project/subprojects/{id}/");
    Ok(dialog_page(state, viewer, uri, content, Vec::new(), cancel)
        .with_link(
            "Projects User Guide",
            crate::diffusion::manage::doclink("Projects User Guide"),
        )
        .into_response())
}

/// `PhabricatorPHIDConstants::PHID_VOID`: the picture form's choice of
/// the default picture.
const PHID_VOID: &str = "PHID-VOID-00000000000000000000";

/// `POST /project/picture/{id}/`: `PhabricatorProjectEditPictureController`.
/// Only the choice of the default picture is Rust's: a `project:image`
/// transaction to none, through the Rust editor. The form is PHP's page
/// (it creates the builtin files it shows, the icon and color one with
/// PHP's image library), and every other picture is a thumbnail PHP's
/// image library makes (`PhabricatorFileThumbnailTransform`).
pub(crate) async fn picture<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path(id): Path<i64>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    let style = Style::from_headers(&headers);
    let project = editable(state, &viewer, id).await?;
    let request = LoginRequest::new(method, uri, headers, &body);
    if workflow::is_workflow(&request) {
        return Err(PageError::Fallback("the project picture form"));
    }
    // `isFormPost()`: PHP shows the form after other requests (a post
    // without `__form__` too); Rust draws it in the Phabricator style.
    if !request.is_post() || !project_edit_page::is_form_post(state, &viewer, &request).await? {
        if style != Style::Phabricator || request.is_post() {
            return Err(PageError::Fallback("the project picture form"));
        }
        // The controller reads no parameter.
        crate::phui::page::ignored_parameters(request.uri.query(), "the project picture form")?;
        return crate::project_picture::form(state, &viewer, request.headers(), id).await;
    }
    if request.str("phid") != Some(PHID_VOID) {
        let phid = request.str("phid").unwrap_or_default();
        if project.parent_phid.is_none() {
            // The query's builtin images, which PHP may write first.
            crate::datasource::project_images(state, &viewer, std::slice::from_ref(&project))
                .await?;
            let crumb = format!("/project/profile/{id}/");
            let missing = crate::error_pages::missing_picture_file(state, phid, || {
                crate::error_pages::Controller::new(
                    &project_edit_page::PROJECTS_DIALOG,
                    "/project/",
                )
                .with_crumb(&project.name, Some(&crumb))
            })
            .await?;
            if let Some(error) = missing {
                return Err(error);
            }
        }
        return Err(PageError::Fallback("project pictures (image transforms)"));
    }
    // `needImages()`: the query creates the builtin image of the
    // project's icon when its file doesn't load and the builtin doesn't
    // exist yet, which Rust leaves to PHP.
    crate::datasource::project_images(state, &viewer, std::slice::from_ref(&project)).await?;
    apply(state, &viewer, project, vec![Change::Image(None)]).await?;
    let done = format!("/project/manage/{id}/");
    project_edit_page::redirect(state, &viewer, &request, &done).await
}

/// PHP's routes of the member writes.
pub(crate) fn routes<S: WebState>() -> Router<Arc<S>> {
    Router::new()
        .route(
            "/project/members/{id}/add/",
            routing::get(add::<S>).post(add::<S>),
        )
        .route(
            "/project/members/{id}/remove/",
            routing::get(remove_member::<S>).post(remove_member::<S>),
        )
        .route(
            "/project/watchers/{id}/remove/",
            routing::get(remove_watcher::<S>).post(remove_watcher::<S>),
        )
        .route(
            "/project/silence/{id}/",
            routing::get(silence::<S>).post(silence::<S>),
        )
        .route(
            "/project/archive/{id}/",
            routing::get(archive::<S>).post(archive::<S>),
        )
        .route(
            "/project/lock/{id}/",
            routing::get(lock::<S>).post(lock::<S>),
        )
        .route(
            "/project/warning/{id}/",
            routing::get(warning::<S>).post(warning::<S>),
        )
        .route(
            "/project/picture/{id}/",
            routing::get(picture::<S>).post(picture::<S>),
        )
}
