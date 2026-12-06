//! The edit form of a project in the Phabricator style
//! (`/project/edit/<id>/`, `PhabricatorProjectEditEngine` through
//! `PhabricatorEditEngine::buildEditResponse()`): the "Configure Form"
//! menu, then the engine's fields in its order (name, the description's
//! custom field, icon, color, additional hashtags and the view, edit and
//! join policies) in a box without a page header. The form posts to the
//! edit route, which [`crate::project_edit`] serves in both styles.
//!
//! Left to PHP (`421`), on top of what [`crate::project_edit`] refuses
//! (milestones, subprojects, custom fields...) and the page's chrome:
//! colors the configuration doesn't list, and what the policy controls
//! can't list ([`crate::policy_control`]). Viewers who can manage the
//! form get its configuration's link.
//!
//! The dialogs of the project controllers (joining, leaving, watching,
//! silencing, archiving and locking) are pages too, in [`dialog`].

use axum::http::HeaderMap;
use axum::response::Response;
use phab_app_project::web::{self, Choices};
use phab_app_project::{Project, storage};

use crate::error::PageError;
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
    let mut crumbs = vec![Crumb {
        name: PROJECTS.name.to_owned(),
        href: Some("/project/".to_owned()),
        icon: Some(PROJECTS.icon.to_owned()),
    }];
    if let Some(project) = project {
        if project.parent_phid.is_some() {
            return Err(PageError::Fallback("the crumbs of subprojects"));
        }
        crumbs.push(Crumb {
            name: project.name.clone(),
            href: Some(format!("/project/profile/{}/", project.id)),
            icon: None,
        });
    }
    crate::revision_edit_page::application_dialog_page(
        state,
        viewer,
        headers,
        dialog,
        (&PROJECTS_DIALOG, crumbs),
    )
    .await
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
    // `getColor()`: archived projects are "disabled", which the select
    // doesn't offer.
    let color = if project.is_archived() {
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
    let policies = Policies::load(
        state,
        viewer,
        &[
            project.view_policy.as_str(),
            project.edit_policy.as_str(),
            project.join_policy.as_str(),
        ],
        &RULES,
    )
    .await?;
    let mut policy_controls = Vec::new();
    let edit_uri = format!("/policy/edit/object/{}/", project.phid);
    for (label, name, capability, value) in [
        ("Visible To", "policy.view", "view", &project.view_policy),
        ("Editable By", "policy.edit", "edit", &project.edit_policy),
        ("Joinable By", "policy.join", "join", &project.join_policy),
    ] {
        policy_controls.push(Control::Policy {
            label: label.to_owned(),
            name: name.to_owned(),
            value: value.clone(),
            capability: capability.to_owned(),
            groups: policies.groups(capability, value)?,
            edit_uri: edit_uri.clone(),
        });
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
            id,
            manage.as_deref(),
        ),
    );
    let mut controls = vec![
        Control::EditText {
            label: "Name".to_owned(),
            name: "name".to_owned(),
            value: Some(project.name.clone()),
            required: true,
            caption: None,
        },
        Control::Remarkup {
            label: "Description".to_owned(),
            name: "std:project:internal:description".to_owned(),
            value: description,
            required: false,
            chunk_threshold,
        },
        Control::IconSet {
            label: "Icon".to_owned(),
            name: "icon".to_owned(),
            value: project.icon.clone(),
            display,
            select_uri: "/file/iconset/projects/select/".to_owned(),
            button_text: "Choose Icon...".to_owned(),
        },
        Control::Select {
            label: "Color".to_owned(),
            name: "color".to_owned(),
            value: Some(color),
            options: choices.colors,
        },
        Control::EditText {
            label: "Additional Hashtags".to_owned(),
            name: "slugs".to_owned(),
            value: Some(slugs.join(", ")),
            required: false,
            caption: None,
        },
    ];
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
