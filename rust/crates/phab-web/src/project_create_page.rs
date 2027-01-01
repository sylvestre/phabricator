//! The creation form of projects in the Phabricator style
//! (`/project/edit/`, `/project/edit/form/default/`, with `?parent=` for a
//! subproject or `?milestone=` for a milestone):
//! `PhabricatorProjectEditController` without an ID, then
//! `PhabricatorProjectEditEngine::buildResponse()` of the object
//! `initializeNewProject()` makes. The fields are the edit form's
//! ([`crate::project_edit_page`]) with the new project's values (no name,
//! no description, the icon set's default icon and color, the
//! application's default policies), the "Initial Members" tokenizer, and
//! for a subproject or a milestone the parent's handle ("Parent",
//! "Milestone Of"); milestones have no icon, color, members or policies
//! (`willConfigureFields()`).
//!
//! Left to PHP (`421`): posts (the creation itself), the modern style,
//! forms other than the builtin `default`, viewers without
//! `project.create` (PHP's exception page), installs whose form Rust
//! doesn't draw ([`web::unported_form()`]: custom fields, subtypes,
//! spaces, configured forms), query strings other than one `parent` or
//! `milestone` naming a project by ID or PHID (PHP prefills fields from
//! the others), parents which don't exist (PHP fails), milestones as
//! parents (PHP's "No Milestones" and "No Subprojects" dialogs), and milestone forms
//! of projects which have milestones (the "Previous Milestone" hint).

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::Response;
use phab_app_project::web::{self, Change, Choices, Operation};
use phab_app_project::{Project, storage};
use phab_core::{Phid, PhidType};
use serde_json::Map;

use crate::error::PageError;
use crate::login::request::LoginRequest;
use crate::page_handles::PageHandles;
use crate::phui::Resources;
use crate::phui::form::Control;
use crate::phui::page::{self, Chrome};
use crate::phui::views::{Button, Crumb, Header, Icon, ObjectBox};
use crate::policy_control::Policies;
use crate::project_search::PROJECTS;
use crate::state::WebState;
use crate::style::Style;
use crate::viewer::WebUser;

/// The object policy of projects: `PhabricatorProjectMembersPolicyRule`.
const RULES: [(&str, &str, &str); 1] = [("project.members", "Project Members", "fa-users")];

/// `GET|POST /project/edit/`.
pub(crate) async fn create<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    method: Method,
    style: Style,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    if method == Method::POST {
        return create_post(state, &viewer, (uri, headers, body), None).await;
    }
    form(state, &viewer, (method, style), &uri, &headers, None).await
}

/// `GET|POST /project/edit/form/<key>/`.
#[expect(
    clippy::too_many_arguments,
    reason = "the request's parts, as axum hands them"
)]
pub(crate) async fn create_with_form<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path(key): Path<String>,
    method: Method,
    style: Style,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    if method == Method::POST {
        return create_post(state, &viewer, (uri, headers, body), Some(&key)).await;
    }
    form(state, &viewer, (method, style), &uri, &headers, Some(&key)).await
}

/// Where the new project goes: under `parent`, as a milestone or not.
struct Parent {
    project: Project,
    milestone: bool,
    /// The milestone form's "Previous Milestone": the parent's milestone
    /// of the highest number.
    previous: Option<Phid>,
    /// The parent's crumbs (`setProject()`, `buildApplicationCrumbs()`):
    /// its ancestors and itself.
    crumbs: Vec<Crumb>,
}

/// The parent a query string names: `None` without one, an error for
/// what PHP reads otherwise than Rust can tell (`head(getArr())`, then
/// `getStr()`: one `parent`, else one `milestone`, an ID or a PHID).
fn parent_parameter(query: Option<&str>) -> Result<Option<(String, bool)>, PageError> {
    let pairs: Vec<(String, String)> = form_urlencoded::parse(query.unwrap_or("").as_bytes())
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect();
    match pairs.as_slice() {
        [] => Ok(None),
        [(key, value)] if key == "parent" || key == "milestone" => {
            let is_id = !value.is_empty()
                && !value.starts_with('0')
                && value.len() <= 18
                && value.bytes().all(|byte| byte.is_ascii_digit());
            let is_phid = value.starts_with("PHID-PROJ-")
                && (11..=64).contains(&value.len())
                && value[10..]
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit());
            if !is_id && !is_phid {
                return Err(PageError::Fallback("creation forms with parameters"));
            }
            Ok(Some((value.clone(), key == "milestone")))
        }
        _ => Err(PageError::Fallback("creation forms with parameters")),
    }
}

/// The parent's project query (`needImages()`, `CAN_VIEW` and `CAN_EDIT`
/// required): its policy exceptions as the edit form has them; the dialog
/// PHP shows instead of the form for a milestone.
async fn load_parent<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (identifier, milestone): (&str, bool),
) -> Result<Result<Parent, crate::phui::views::Dialog>, PageError> {
    let database = state.database();
    let project = if identifier.starts_with("PHID-") {
        storage::load_by_phid(database, &[Phid::new(identifier)])
            .await?
            .pop()
    } else {
        let id: i64 = identifier
            .parse()
            .map_err(|_| PageError::Fallback("creation forms with parameters"))?;
        storage::load_by_id(database, id).await?
    };
    // `executeOne()` returns null, then PHP calls a method on it.
    let Some(project) = project else {
        return Err(PageError::Fallback("parents which don't exist"));
    };
    if project.phid.phid_type() != PhidType::PROJECT {
        return Err(PageError::Fallback("parents which don't exist"));
    }
    let project = crate::project_edit::load(state, viewer, project.id).await?;
    if !crate::project_edit::has(state, viewer, &project, phab_policy::Capability::EDIT).await? {
        return Err(crate::project_members::edit_rejection(state, viewer, &project).await);
    }
    // `supportsMilestones()`, `supportsSubprojects()`: PHP's dialog,
    // before `setProject()` (the application's crumbs), canceling to the
    // parameter's subprojects page.
    if project.is_milestone() {
        let (title, paragraph) = if milestone {
            (
                "No Milestones",
                "You can not add milestones to this project.",
            )
        } else {
            (
                "No Subprojects",
                "You can not add subprojects to this project.",
            )
        };
        return Ok(Err(crate::project_edit_page::new_dialog(
            title,
            "/project/edit/",
            vec![paragraph.to_owned()],
            None,
            format!("/project/subprojects/{identifier}/"),
        )));
    }
    // `loadNextMilestoneNumber() - 1`, then the milestone of that number
    // (the "Previous Milestone" hint): a milestone has its parent's
    // policies, which the viewer passes (they can edit it).
    let mut previous = None;
    let number = if milestone {
        web::max_milestone_number(database, &project).await?
    } else {
        0
    };
    if number > 0 {
        let found = storage::load_children(database, &project.phid)
            .await?
            .into_iter()
            .find(|child| child.milestone_number == Some(number));
        let Some(found) = found else {
            return Err(PageError::Fallback(
                "milestone forms whose previous milestone doesn't exist",
            ));
        };
        previous = Some(found.phid);
    }
    let ancestors = crate::project_profile::load_ancestors(state, &project).await?;
    let crumbs = crate::project_profile::project_crumbs(&project, &ancestors);
    Ok(Ok(Parent {
        project,
        milestone,
        previous,
        crumbs,
    }))
}

async fn form<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (method, style): (Method, Style),
    uri: &Uri,
    headers: &HeaderMap,
    key: Option<&str>,
) -> Result<Response, PageError> {
    if method != Method::GET && method != Method::HEAD {
        return Err(PageError::Fallback("project creation posts"));
    }
    if style != Style::Phabricator {
        return Err(PageError::Fallback("the modern style"));
    }
    if key.is_some_and(|key| key != "default") {
        return Err(PageError::Fallback("project forms other than the default"));
    }
    viewer
        .require_application(state, phab_policy::application::PROJECT)
        .await?;
    // `requireApplicationCapability()`, before the parent.
    let can_create = phab_app_project::policy::has_application_capability(
        state.database(),
        state.config(),
        &viewer.user.viewer(),
        (
            "PhabricatorProjectApplication",
            phab_policy::Capability("project.create"),
        ),
        state.now(),
    )
    .await
    .map_err(|error| PageError::Internal(Box::new(error)))?;
    if !can_create {
        return Err(PageError::Fallback("viewers who can't create projects"));
    }
    let parent = match parent_parameter(uri.query())? {
        Some((identifier, milestone)) => {
            match load_parent(state, viewer, (&identifier, milestone)).await? {
                Ok(parent) => Some(parent),
                Err(dialog) => {
                    return crate::project_edit_page::dialog(state, viewer, headers, &dialog, None)
                        .await;
                }
            }
        }
        None => None,
    };
    let context = crate::web_edit::context(state);
    let request = crate::web_edit::request(state, &context, viewer, Map::new());
    if let Some(reason) = web::unported_form(&request)
        .await
        .map_err(crate::project_edit::method_error)?
    {
        return Err(PageError::Fallback(reason));
    }
    let action = match key {
        Some(key) => format!("/project/edit/form/{key}/"),
        None => "/project/edit/".to_owned(),
    };
    render(state, viewer, headers, parent.as_ref(), &action).await
}

/// The fields of the creation form a browser posts: what [`create_post()`]
/// reads, and the markers of the form and its button.
const POSTED: [&str; 13] = [
    "__csrf__",
    "__form__",
    "__submit__",
    "editEngine",
    "name",
    DESCRIPTION,
    "std:project:internal:description_metadata",
    "icon",
    "color",
    "slugs",
    "policy.view",
    "policy.edit",
    "policy.join",
];

/// The description's custom field.
const DESCRIPTION: &str = "std:project:internal:description";

/// `getStr()` of a textarea, its newlines normalized (browsers send its
/// lines with CRLF).
fn get_str(value: &str) -> String {
    value.replace("\r\n", "\n").replace('\r', "\n")
}

/// The changes a post of the form makes, in the form's order (name,
/// description, icon, color, hashtags, members, policies), each with
/// whether its value is the field's default (the value of the empty form,
/// `core.default`); `None` for a post Rust leaves to PHP.
fn submitted_changes(
    request: &LoginRequest,
    (icon, color): (&str, &str),
    defaults: &[String; 3],
) -> Result<Vec<(Change, bool)>, &'static str> {
    let mut member_keys: Vec<&str> = Vec::new();
    for name in request.parameter_names() {
        if let Some(rest) = name.strip_prefix("members[") {
            // `getArr()` of `members[0]=A&members[0]=B` keeps the last,
            // and of `members[0][x]` an array: one index each, or PHP's.
            let is_index = rest
                .strip_suffix(']')
                .is_some_and(|key| !key.is_empty() && key.bytes().all(|b| b.is_ascii_digit()));
            if !is_index || member_keys.contains(&name) {
                return Err("members PHP resolves");
            }
            member_keys.push(name);
        } else if !POSTED.contains(&name) {
            return Err("project creation posts with other fields");
        }
    }
    let field = |key: &str| {
        request
            .str(key)
            .ok_or("project creation posts without every field")
    };
    if request
        .str("std:project:internal:description_metadata")
        .is_some_and(|metadata| metadata != "{}")
    {
        return Err("descriptions with attached files");
    }
    if request.exists("slugs[]") || !request.array("slugs").is_empty() {
        return Err("hashtags as a list");
    }
    let name = field("name")?.to_owned();
    // `readValueFromRequest()`: an empty description is none.
    let description = Some(get_str(field(DESCRIPTION)?)).filter(|text| !text.is_empty());
    let posted_icon = field("icon")?.to_owned();
    let posted_color = field("color")?.to_owned();
    let slugs = crate::project_edit::str_list(field("slugs")?);
    let mut members: Vec<String> = Vec::new();
    let posted_members = request.array("members");
    for (key, phid) in &posted_members {
        // A tokenizer posts each token's PHID by its index.
        let is_index = !key.is_empty() && key.bytes().all(|byte| byte.is_ascii_digit());
        if !is_index || !phid.starts_with("PHID-USER-") || members.contains(phid) {
            return Err("members PHP resolves");
        }
        members.push(phid.clone());
    }
    let policies = [
        field("policy.view")?.to_owned(),
        field("policy.edit")?.to_owned(),
        field("policy.join")?.to_owned(),
    ];
    if policies.iter().any(String::is_empty) {
        return Err("form posts without their policies");
    }
    let [view, edit, join] = policies;
    Ok(vec![
        (Change::Name(name), false),
        (
            Change::Description(description.clone()),
            description.is_none(),
        ),
        (Change::Icon(posted_icon.clone()), posted_icon == icon),
        (Change::Color(posted_color.clone()), posted_color == color),
        (Change::Slugs(slugs.clone()), slugs.is_empty()),
        (
            Change::Members(Operation::Set, members.clone()),
            members.is_empty(),
        ),
        (Change::ViewPolicy(view.clone()), view == defaults[0]),
        (Change::EditPolicy(edit.clone()), edit == defaults[1]),
        (Change::JoinPolicy(join.clone()), join == defaults[2]),
    ])
}

/// `POST /project/edit/` (and `/project/edit/form/default/`): the
/// creation of a root project from the builtin form, then
/// `newEditResponse()`, a redirect to its page with the form's submit
/// cookie. What PHP shows again (validation errors: no name, a taken
/// name or hashtag, policies which exclude the viewer) and what Rust
/// doesn't write (subprojects and milestones, members PHP resolves from
/// names, attached files, other policies) are PHP's, before anything is
/// written.
async fn create_post<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (uri, headers, body): (Uri, HeaderMap, Bytes),
    key: Option<&str>,
) -> Result<Response, PageError> {
    if key.is_some_and(|key| key != "default") {
        return Err(PageError::Fallback("project forms other than the default"));
    }
    if uri.query().is_some_and(|query| !query.is_empty()) {
        return Err(PageError::Fallback(
            "the creation of subprojects and milestones",
        ));
    }
    viewer
        .require_application(state, phab_policy::application::PROJECT)
        .await?;
    let request = LoginRequest::new(Method::POST, uri, headers, &body);
    if request.has_unparsed_body() {
        return Err(PageError::Fallback("bodies which aren't forms"));
    }
    // PHP reads the parent from the request data, the form's too
    // (`parent[]`, `milestone[]`): a subproject or a milestone.
    if request.parameter_names().any(|name| {
        ["parent", "milestone"].iter().any(|key| {
            name.strip_prefix(key)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('['))
        })
    }) {
        return Err(PageError::Fallback(
            "the creation of subprojects and milestones",
        ));
    }
    let config = state.config();
    let can_create = phab_app_project::policy::has_application_capability(
        state.database(),
        config,
        &viewer.user.viewer(),
        (
            "PhabricatorProjectApplication",
            phab_policy::Capability("project.create"),
        ),
        state.now(),
    )
    .await
    .map_err(|error| PageError::Internal(Box::new(error)))?;
    if !can_create {
        return Err(PageError::Fallback("viewers who can't create projects"));
    }
    crate::web_edit::check_form_post(state, viewer, &request)?;
    let context = crate::web_edit::context(state);
    let api = crate::web_edit::request(state, &context, viewer, Map::new());
    if let Some(reason) = web::unported_form(&api)
        .await
        .map_err(crate::project_edit::method_error)?
    {
        return Err(PageError::Fallback(reason));
    }
    let (Some(icon), Some(color)) = web::default_icon_and_color(config) else {
        return Err(PageError::Fallback("icon sets without defaults"));
    };
    let applications = phab_policy::ApplicationPolicies::from_config(config);
    let default = |capability: &'static str| {
        applications
            .policy(
                "PhabricatorProjectApplication",
                phab_policy::Capability(capability),
                false,
            )
            .to_owned()
    };
    let defaults = [
        default("project.default.view"),
        default("project.default.edit"),
        default("project.default.join"),
    ];
    let changes =
        submitted_changes(&request, (&icon, &color), &defaults).map_err(PageError::Fallback)?;
    // The icon and color must be the form's (their transactions' errors
    // are PHP's).
    let choices = Choices::load(config);
    for (change, _) in &changes {
        match change {
            Change::Icon(posted) if !choices.has_icon(posted) => {
                return Err(PageError::Fallback("icons the form doesn't offer"));
            }
            Change::Color(posted) if !choices.has_color(posted) => {
                return Err(PageError::Fallback("colors the form doesn't offer"));
            }
            _ => {}
        }
    }
    if config.is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    let id = match web::create(&api, changes).await {
        Ok(id) => id,
        Err(error) if phab_conduit::edit::validation_messages(&error).is_some() => {
            return Err(PageError::Fallback("creation forms PHP shows again"));
        }
        Err(error) => return Err(crate::project_edit::method_error(error)),
    };
    // `newEditResponse()`.
    let mut request = request;
    request.set_submit_cookie(config, "projects.project", state.now());
    Ok(request.redirect(config, &format!("/project/view/{id}/")))
}

/// The page of the form.
#[expect(
    clippy::too_many_lines,
    reason = "the engine's fields, in the order PHP renders them"
)]
async fn render<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    parent: Option<&Parent>,
    action: &str,
) -> Result<Response, PageError> {
    let config = state.config();
    let milestone = parent.is_some_and(|parent| parent.milestone);
    let can_manage = crate::favorites::has_application_capability(
        state,
        &viewer.user.viewer(),
        "PhabricatorProjectApplication",
        ("edit", phab_policy::POLICY_ADMIN),
    )
    .await?;
    let manage = if can_manage {
        Some(crate::web_edit::edit_form_identifier(state, "projects.project").await?)
    } else {
        None
    };
    // `initializeNewProject()`.
    let (Some(icon), Some(color)) = web::default_icon_and_color(config) else {
        return Err(PageError::Fallback("icon sets without defaults"));
    };
    let choices = Choices::load(config);
    if !choices.has_color(&color) {
        return Err(PageError::Fallback("colors the form doesn't offer"));
    }
    let display = web::set_icons(config)
        .ok_or(PageError::Fallback("unusual project icons"))?
        .into_iter()
        .find(|set_icon| set_icon.key == icon)
        .map(|set_icon| (set_icon.icon, set_icon.label));
    let applications = phab_policy::ApplicationPolicies::from_config(config);
    let default = |capability: &'static str| {
        applications
            .policy(
                "PhabricatorProjectApplication",
                phab_policy::Capability(capability),
                false,
            )
            .to_owned()
    };
    let stored = [
        default("project.default.view"),
        default("project.default.edit"),
        default("project.default.join"),
    ];
    let mut policy_controls = Vec::new();
    if !milestone {
        let values = [stored[0].as_str(), stored[1].as_str(), stored[2].as_str()];
        let policies = Policies::load(state, viewer, &values, &RULES).await?;
        for ((label, name, capability), value) in [
            ("Visible To", "policy.view", "view"),
            ("Editable By", "policy.edit", "edit"),
            ("Joinable By", "policy.join", "join"),
        ]
        .into_iter()
        .zip(values)
        {
            policy_controls.push(Control::Policy {
                label: label.to_owned(),
                name: name.to_owned(),
                value: value.to_owned(),
                capability: capability.to_owned(),
                groups: policies.groups(capability, value)?,
                // A new object's custom policies are its type's.
                edit_uri: "/policy/edit/type/PROJ/".to_owned(),
            });
        }
    }
    let handles = match parent {
        Some(parent) => {
            let mut phids = vec![parent.project.phid.clone()];
            phids.extend(parent.previous.iter().cloned());
            Some(PageHandles::load(state, viewer, &phids).await?)
        }
        None => None,
    };
    let chunk_threshold = phab_app_files::storage::Engines::from_config(config)
        .map_err(|_| PageError::Fallback("file storage Rust can't describe"))?
        .chunk_threshold();
    let chrome = Chrome::load(state, viewer, headers).await?;

    let mut resources = Resources::new(0);
    // `buildEditFormActionButton()`, before the form.
    let configure = Button {
        text: Some("Configure Form".to_owned()),
        icon: Some(Icon::new("fa-gear")),
        ..Button::link("#")
    }
    .dropdown_menu(
        &mut resources,
        &crate::revision_edit_page::form_actions(
            "projects.project",
            "/project/edit/",
            None,
            manage.as_deref(),
        ),
    );
    let mut controls = vec![
        Control::EditText {
            label: "Name".to_owned(),
            name: "name".to_owned(),
            // The new project's name is null: no `value` attribute.
            value: None,
            required: true,
            caption: None,
        },
        Control::Remarkup {
            label: "Description".to_owned(),
            name: "std:project:internal:description".to_owned(),
            value: String::new(),
            required: false,
            chunk_threshold,
        },
    ];
    if !milestone {
        controls.push(Control::IconSet {
            label: "Icon".to_owned(),
            name: "icon".to_owned(),
            value: icon,
            display,
            select_uri: "/file/iconset/projects/select/".to_owned(),
            button_text: "Choose Icon...".to_owned(),
        });
        controls.push(Control::Select {
            label: "Color".to_owned(),
            name: "color".to_owned(),
            value: Some(color),
            options: choices.colors,
        });
    }
    controls.push(Control::EditText {
        label: "Additional Hashtags".to_owned(),
        name: "slugs".to_owned(),
        value: Some(String::new()),
        required: false,
        caption: None,
    });
    if !milestone {
        // Shown on the web when creating a project only.
        controls.push(Control::EditTokenizer {
            label: "Initial Members".to_owned(),
            name: "members".to_owned(),
            datasource: "PhabricatorPeopleDatasource".to_owned(),
            placeholder: "Type a username...".to_owned(),
            tokens: Vec::new(),
            limit: None,
            initial: Vec::new(),
        });
    }
    controls.extend(policy_controls);
    let cancel_uri = match parent {
        Some(parent) => format!("/project/subprojects/{}/", parent.project.id),
        None => "/project/".to_owned(),
    };
    controls.push(Control::SubmitCancel {
        value: "Create New Project".to_owned(),
        cancel_uri,
    });
    let heading = "Create Project".to_owned();
    let mut form_box = ObjectBox::new();
    form_box.header = Some(Header {
        action_links: vec![configure],
        ..Header::new(heading.clone())
    });
    form_box.background = Some("phui-box-white-config".to_owned());
    let user_name = viewer.user.user_name.clone();
    let csrf = viewer.csrf_token.clone();
    let action = action.to_owned();
    // The parent's field comes first (`parent`, `milestone`), its handle
    // drawn with the form, as PHP draws it.
    let parent_crumbs = parent
        .as_ref()
        .map(|parent| (parent.crumbs.clone(), parent.project.id));
    let parent_field = parent.map(|parent| {
        let (label, name) = if parent.milestone {
            ("Milestone Of", "milestone")
        } else {
            ("Parent", "parent")
        };
        (
            label,
            name,
            parent.project.phid.clone(),
            parent.previous.clone(),
        )
    });
    if let (Some((_, _, phid, previous)), Some(handles)) = (&parent_field, &handles)
        && (handles.visible(phid).is_none()
            || previous
                .as_ref()
                .is_some_and(|previous| handles.visible(previous).is_none()))
    {
        return Err(PageError::Fallback("handles Rust can't render"));
    }
    form_box.children = Box::new(move |resources: &mut Resources| {
        let mut controls = controls;
        if let (Some((label, name, phid, previous)), Some(handles)) = (&parent_field, &handles) {
            // `milestone.previous` follows `milestone`, its handle drawn
            // after the parent's.
            let list = handles
                .list(resources, std::slice::from_ref(phid), false)
                .unwrap_or_default();
            let mut fields = vec![Control::LabeledHandles {
                label: (*label).to_owned(),
                name: (*name).to_owned(),
                values: vec![phid.as_str().to_owned()],
                list,
            }];
            if let Some(previous) = previous {
                let list = handles
                    .list(resources, std::slice::from_ref(previous), false)
                    .unwrap_or_default();
                fields.push(Control::LabeledHandles {
                    label: "Previous Milestone".to_owned(),
                    name: "milestone.previous".to_owned(),
                    values: vec![previous.as_str().to_owned()],
                    list,
                });
            }
            controls.splice(0..0, fields);
        }
        crate::phui::form::form_view_with(
            resources,
            &csrf,
            &user_name,
            Some(&action),
            &[("editEngine", "true")],
            &controls,
        )
    });
    let footer = form_box.render(&mut resources);
    let body = crate::phui::views::two_column_without_header(&mut resources, &footer);
    let mut crumbs = vec![Crumb {
        name: PROJECTS.name.to_owned(),
        href: Some("/project/".to_owned()),
        icon: Some(PROJECTS.icon.to_owned()),
    }];
    if let Some((parent_crumbs, parent_id)) = parent_crumbs {
        crumbs = parent_crumbs;
        crumbs.push(Crumb {
            name: "Subprojects".to_owned(),
            href: Some(format!("/project/subprojects/{parent_id}/")),
            icon: None,
        });
    }
    crumbs.push(Crumb {
        name: heading.clone(),
        href: None,
        icon: None,
    });
    let page = page::Page {
        title: heading,
        application: &PROJECTS,
        crumb_actions: Vec::new(),
        crumbs,
        crumbs_border: true,
        nav: None,
        application_menu: Vec::new(),
        classes: Vec::new(),
    };
    let html = chrome.render(&mut resources, config, &page, &body, headers)?;
    Ok(page::html_response(config, headers, state.now(), html))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_parents_as_php_does_or_falls_back() {
        assert!(parent_parameter(None).unwrap().is_none());
        assert!(parent_parameter(Some("")).unwrap().is_none());
        assert_eq!(
            parent_parameter(Some("parent=12")).unwrap(),
            Some(("12".to_owned(), false))
        );
        assert_eq!(
            parent_parameter(Some("milestone=PHID-PROJ-cvurjiwfvh756mv2vhvi")).unwrap(),
            Some(("PHID-PROJ-cvurjiwfvh756mv2vhvi".to_owned(), true))
        );
        // Arrays, both keys, zeros, other keys (prefilled fields), other
        // PHIDs: PHP's.
        for query in [
            "parent[]=1",
            "parent=1&milestone=2",
            "parent=0",
            "parent=01",
            "parent=",
            "name=x",
            "parent=1&name=x",
            "parent=PHID-USER-cvurjiwfvh756mv2vhvi",
            "parent=abc",
        ] {
            assert!(
                matches!(parent_parameter(Some(query)), Err(PageError::Fallback(_))),
                "{query}"
            );
        }
    }
}
