//! The edit form of a project in the Phabricator style
//! (`/project/edit/<id>/`, `PhabricatorProjectEditEngine` through
//! `PhabricatorEditEngine::buildEditResponse()`): the "Configure Form"
//! menu, then the engine's fields in its order (name, the description's
//! custom field, icon, color, additional hashtags and the view, edit and
//! join policies) in a box without a page header. The form posts to the
//! edit route, which [`crate::project_edit`] serves in both styles. A
//! rename PHP refuses shows the form again (`setValidationException()`):
//! the posted name marked "Invalid", and the errors above the form.
//!
//! Left to PHP (`421`), on top of what [`crate::project_edit`] refuses
//! (milestones, subprojects, custom fields...) and the page's chrome:
//! colors the configuration doesn't list, and what the policy controls
//! can't list ([`crate::policy_control`]). Viewers who can manage the
//! form get its configuration's link.
//!
//! The dialogs of the project controllers (joining, leaving, watching,
//! silencing, archiving and locking) are pages too, in [`dialog`], or
//! PHP's JSON when `JX.Workflow` asks for them ([`answer`]): the links of
//! PHP's project pages are workflow links, and so are the dialogs' forms.

use axum::http::HeaderMap;
use axum::response::Response;
use phab_app_project::web::{self, Choices};
use phab_app_project::{Project, storage};

use crate::error::PageError;
use crate::login::request::LoginRequest;
use crate::phui::Resources;
use crate::phui::form::Control;
use crate::phui::page::{self, Application, Chrome};
use crate::phui::views::{Button, Crumb, Dialog, Header, Icon, ObjectBox};
use crate::policy_control::Policies;
use crate::project_search::PROJECTS;
use crate::state::WebState;
use crate::viewer::WebUser;

/// Projects as the chrome of its dialogs' pages, whose titles name no
/// application.
pub(crate) const PROJECTS_DIALOG: Application = Application {
    name: "",
    glyph: "",
    ..PROJECTS
};

/// A dialog of the project controllers as a page
/// (`PhabricatorController::willSendResponse()`): the dialog, then the
/// "Projects" crumb, the project's when the controller set one
/// (`setProject()`), and the dialog's title.
pub(crate) async fn dialog<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    dialog: &Dialog,
    project: Option<&Project>,
) -> Result<Response, PageError> {
    let crumbs = match project {
        Some(project) => {
            let ancestors = crate::project_profile::load_ancestors(state, project).await?;
            crate::project_profile::project_crumbs(project, &ancestors)
        }
        None => vec![Crumb {
            name: PROJECTS.name.to_owned(),
            href: Some("/project/".to_owned()),
            icon: Some(PROJECTS.icon.to_owned()),
        }],
    };
    crate::revision_edit_page::application_dialog_page(
        state,
        viewer,
        headers,
        dialog,
        (&PROJECTS_DIALOG, crumbs),
    )
    .await
}

/// Answers a project controller's request with `dialog`: PHP's JSON to an
/// Ajax or Quicksand request (`JX.Workflow`, [`crate::workflow::dialog()`]),
/// the page of [`dialog()`] otherwise.
pub(crate) async fn answer<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
    dialog: &Dialog,
    project: Option<&Project>,
) -> Result<Response, PageError> {
    // `willSendResponse()`: Ajax and Quicksand requests get the dialog,
    // the others (workflow requests without Ajax too) its page.
    if crate::workflow::is_ajax(request) || crate::workflow::is_quicksand(request) {
        return crate::workflow::dialog(state, viewer, request, dialog).await;
    }
    self::dialog(state, viewer, request.headers(), dialog, project).await
}

/// `isFormPost()` in a project controller: whether the request writes.
/// A workflow request writes when it submits the dialog's form (an Ajax
/// post with `__form__` and a valid CSRF token, everything its answer
/// needs checked before); it opens the dialog otherwise. Other posts
/// must be form posts with a valid token: the others go to PHP.
pub(crate) async fn is_form_post<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
) -> Result<bool, PageError> {
    if crate::workflow::is_workflow(request) {
        if !crate::workflow::is_form_post(request) {
            return Ok(false);
        }
        crate::workflow::check_post(state, viewer, request, true).await?;
        return Ok(true);
    }
    if !request.is_post() {
        return Ok(false);
    }
    crate::web_edit::check_form_post(state, viewer, request)?;
    Ok(true)
}

/// [`is_form_post()`] in `controller`, whose page an invalid CSRF token's
/// exception is ([`PageError::InvalidCsrf`]).
pub(crate) async fn is_form_post_in<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
    controller: impl FnOnce() -> crate::error_pages::Controller,
) -> Result<bool, PageError> {
    match is_form_post(state, viewer, request).await {
        Err(PageError::InvalidCsrf(None)) => {
            Err(PageError::InvalidCsrf(Some(Box::new(controller()))))
        }
        other => other,
    }
}

/// The `AphrontRedirectResponse` to `path` after a write: PHP's JSON to a
/// workflow request.
pub(crate) async fn redirect<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
    path: &str,
) -> Result<Response, PageError> {
    if crate::workflow::is_workflow(request) {
        return crate::workflow::redirect(state, viewer, request, Some(path)).await;
    }
    let mut response = crate::diffusion::redirect(state.config(), path);
    response.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    Ok(response)
}

/// [`crate::error_pages::workflow_result()`] of a request.
pub(crate) fn workflow_result(
    request: &LoginRequest,
    result: Result<Response, PageError>,
) -> Result<Response, PageError> {
    crate::error_pages::workflow_result(crate::error_pages::workflow_style(request), result)
}

/// `newDialog()` of a project controller: it posts to the request's
/// path, with paragraphs of text, a submit button and a cancel button.
pub(crate) fn new_dialog(
    title: &str,
    path: &str,
    paragraphs: Vec<String>,
    submit: Option<&str>,
    cancel_uri: String,
) -> Dialog {
    Dialog {
        title: title.to_owned(),
        submit_uri: Some(path.to_owned()),
        paragraphs: paragraphs
            .into_iter()
            .map(|paragraph| crate::diff_html::escape(&paragraph))
            .collect(),
        submit: submit.map(str::to_owned),
        cancel_uri,
        cancel_text: "Cancel".to_owned(),
        ..Dialog::default()
    }
}

/// The object policy of projects: `PhabricatorProjectMembersPolicyRule`.
const RULES: [(&str, &str, &str); 1] = [("project.members", "Project Members", "fa-users")];

/// A post of the form PHP refused, which it shows again
/// (`setValidationException()`).
pub(crate) enum Refused {
    /// A rename alone: the posted name, marked "Invalid", and the errors.
    Name { name: String, errors: Vec<String> },
    /// Policy changes, and perhaps a rename, some of which exclude the
    /// viewer: the posted name when it changes, the posted view, edit and
    /// join policies, whether the view and edit ones are refused (marked
    /// "Invalid"), and the errors.
    Policies {
        name: Option<String>,
        shown: [String; 3],
        excluded: [bool; 2],
        errors: Vec<String>,
    },
}

/// `GET /project/edit/<id>/` in the Phabricator style, for a project
/// [`crate::project_edit`] accepted.
#[expect(
    clippy::too_many_lines,
    reason = "the engine's fields, in the order PHP renders them"
)]
pub(crate) async fn render<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    project: &Project,
    refused: Option<Refused>,
) -> Result<Response, PageError> {
    let config = state.config();
    let database = state.database();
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
    let description = storage::load_stored_description(database, &project.phid)
        .await?
        .unwrap_or_default();
    let choices = Choices::load(config);
    // Milestones have no icon, color nor policies (`willConfigureFields()`).
    let milestone = project.is_milestone();
    // `getColor()`: archived projects are "disabled", which the select
    // doesn't offer.
    let color = if milestone {
        String::new()
    } else if project.is_archived() {
        "disabled".to_owned()
    } else if choices.has_color(&project.color) {
        project.color.clone()
    } else {
        return Err(PageError::Fallback("colors the form doesn't offer"));
    };
    // `PhabricatorIconSet::getIcon()`: disabled icons included.
    let display = web::set_icons(config)
        .ok_or(PageError::Fallback("unusual project icons"))?
        .into_iter()
        .find(|icon| icon.key == project.icon)
        .map(|icon| (icon.icon, icon.label));
    let slugs = web::additional_slugs(database, project).await?;
    let stored = [
        project.view_policy.as_str(),
        project.edit_policy.as_str(),
        project.join_policy.as_str(),
    ];
    if milestone && matches!(refused, Some(Refused::Policies { .. })) {
        return Err(PageError::Fallback("policies of milestones"));
    }
    let (policies, shown, refused_policies) = match &refused {
        _ if milestone => (Policies::default(), stored, [false; 3]),
        Some(Refused::Policies {
            shown, excluded, ..
        }) => {
            let posted = [shown[0].as_str(), shown[1].as_str(), shown[2].as_str()];
            let policies =
                Policies::load_submitted(state, viewer, (&stored, &posted), &RULES).await?;
            (policies, posted, [excluded[0], excluded[1], false])
        }
        _ => (
            Policies::load(state, viewer, &stored, &RULES).await?,
            stored,
            [false; 3],
        ),
    };
    let mut policy_controls = Vec::new();
    let edit_uri = format!("/policy/edit/object/{}/", project.phid);
    for ((label, name, capability), (value, invalid)) in [
        ("Visible To", "policy.view", "view"),
        ("Editable By", "policy.edit", "edit"),
        ("Joinable By", "policy.join", "join"),
    ]
    .into_iter()
    .zip(shown.into_iter().zip(refused_policies))
    .filter(|_| !milestone)
    {
        policy_controls.push(crate::phui::edit_page::with_error(
            Control::Policy {
                label: label.to_owned(),
                name: name.to_owned(),
                value: value.to_owned(),
                capability: capability.to_owned(),
                groups: policies.groups(capability, value)?,
                edit_uri: edit_uri.clone(),
            },
            invalid.then_some("Invalid"),
        ));
    }
    let chunk_threshold = phab_app_files::storage::Engines::from_config(config)
        .map_err(|_| PageError::Fallback("file storage Rust can't describe"))?
        .chunk_threshold();
    let chrome = Chrome::load(state, viewer, headers).await?;

    let mut resources = Resources::new(0);
    let id = project.id;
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
            Some(id),
            manage.as_deref(),
        ),
    );
    let name = Control::EditText {
        label: "Name".to_owned(),
        name: "name".to_owned(),
        value: Some(match &refused {
            Some(
                Refused::Name { name, .. }
                | Refused::Policies {
                    name: Some(name), ..
                },
            ) => name.clone(),
            _ => project.name.clone(),
        }),
        // A submitted form has no "Required" markers.
        required: refused.is_none(),
        caption: None,
    };
    // The name's errors are all `newInvalidError()`s but the missing
    // name's, which edits leave to PHP.
    let (name, errors) = match refused {
        Some(Refused::Name { errors, .. }) => {
            (Control::Error(Box::new(name), "Invalid".to_owned()), errors)
        }
        Some(Refused::Policies { errors, .. }) => (name, errors),
        None => (name, Vec::new()),
    };
    let mut controls = vec![
        name,
        Control::Remarkup {
            label: "Description".to_owned(),
            name: "std:project:internal:description".to_owned(),
            value: description,
            required: false,
            chunk_threshold,
        },
    ];
    if !milestone {
        controls.push(Control::IconSet {
            label: "Icon".to_owned(),
            name: "icon".to_owned(),
            value: project.icon.clone(),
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
    controls.extend([
        Control::EditText {
            label: "Additional Hashtags".to_owned(),
            name: "slugs".to_owned(),
            value: Some(slugs.join(", ")),
            required: false,
            caption: None,
        },
    ]);
    controls.extend(policy_controls);
    controls.push(Control::SubmitCancel {
        value: "Save Changes".to_owned(),
        cancel_uri: format!("/project/manage/{id}/"),
    });
    let heading = format!("Edit Project: {}", project.name);
    let mut form_box = ObjectBox::new();
    form_box.header = Some(Header {
        action_links: vec![configure],
        ..Header::new(heading.clone())
    });
    form_box.background = Some("phui-box-white-config".to_owned());
    form_box.validation_errors = errors;
    let user_name = viewer.user.user_name.clone();
    let csrf = viewer.csrf_token.clone();
    let action = format!("/project/edit/{id}/");
    form_box.children = Box::new(move |resources: &mut Resources| {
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
    let page = page::Page {
        title: heading,
        application: &PROJECTS,
        crumb_actions: Vec::new(),
        crumbs: vec![
            Crumb {
                name: PROJECTS.name.to_owned(),
                href: Some("/project/".to_owned()),
                icon: Some(PROJECTS.icon.to_owned()),
            },
            Crumb {
                name: project.name.clone(),
                href: Some(format!("/project/manage/{id}/")),
                icon: None,
            },
            Crumb {
                name: "Edit".to_owned(),
                href: None,
                icon: None,
            },
        ],
        crumbs_border: true,
        nav: None,
        // `PhabricatorProjectController` builds no menu for the form.
        application_menu: Vec::new(),
        classes: Vec::new(),
    };
    let html = chrome.render(&mut resources, config, &page, &body, headers)?;
    Ok(page::html_response(config, headers, state.now(), html))
}
