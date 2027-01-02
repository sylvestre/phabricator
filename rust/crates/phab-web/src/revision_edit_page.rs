//! The edit form of a revision in the Phabricator style
//! (`/differential/revision/edit/<id>/`, `DifferentialRevisionEditEngine`
//! through `PhabricatorEditEngine::buildEditResponse()`): the "Configure
//! Form" menu, then the form's fields in the engine's order (title,
//! author, summary, test plan, reviewers, repository, the policy
//! extension's view and edit policies, tags, subscribers and Mozilla's
//! Bugzilla bug ID) in a box without a page header. The form posts to the
//! edit route, which `crate::revision_edit` serves in both styles.
//!
//! Left to PHP (`421`), on top of what [`crate::revision_edit::editable`]
//! and the page's chrome refuse: query strings, configured forms the
//! viewer can manage ("Edit Form Configuration" is then a link), what
//! the policy controls can't list ([`crate::policy_control`]), and tokens
//! of objects the viewer can't see, of mailing lists, of packages, or of
//! users who are away.

use axum::http::HeaderMap;
use axum::response::Response;
use phab_app_differential::storage::Revision;
use phab_core::{Phid, PhidType};
use serde_json::Value;

use crate::error::PageError;
use crate::phui::Resources;
use crate::phui::edit_page::with_error;
use crate::phui::form::{Control, Token};
use crate::phui::page::{self, Chrome, DIFFERENTIAL};
use crate::phui::views::{Action, Button, Crumb, Dialog, Header, Icon, ObjectBox};
use crate::policy_control::Policies;
use crate::revision_edit::{Form, LISTS, Stored};
use crate::state::WebState;
use crate::viewer::WebUser;

/// The object policies of revisions: Mozilla's reviewers rule and the
/// subscribers rule, with their icons.
const RULES: [(&str, &str, &str); 2] = [
    ("differential.reviewers", "Reviewers", "fa-cube"),
    ("subscriptions.subscribers", "Subscribers", "fa-cube"),
];

/// The tokenizers' datasources and placeholders, by field key.
fn datasource(key: &str) -> (&'static str, &'static str) {
    match key {
        "author" => ("PhabricatorPeopleDatasource", "Type a username..."),
        "reviewers" => (
            "DifferentialReviewerDatasource",
            "Type a user, project, or package name...",
        ),
        "repositoryPHID" => ("DiffusionRepositoryDatasource", "Type a repository name..."),
        "projectPHIDs" => ("PhabricatorProjectDatasource", "Type a project name..."),
        _ => (
            "PhabricatorMetaMTAMailableDatasource",
            "Type a user, project, package, or mailing list name...",
        ),
    }
}

/// The tokens of `values` (`renderTokens()`): users, projects and
/// repositories from their handles (`newFromHandle()`), and the blocking
/// reviewer function of a user or project.
#[expect(
    clippy::too_many_lines,
    reason = "the handles of each type, then the tokens in the values' order"
)]
pub(crate) async fn tokens<S: WebState>(
    state: &S,
    viewer: &WebUser,
    values: &[String],
) -> Result<Vec<Token>, PageError> {
    let database = state.database();
    let config = state.config();
    let as_viewer = viewer.user.viewer();
    let phids: Vec<Phid> = values
        .iter()
        .map(|value| Phid::new(crate::actions::token_phid(value)))
        .collect();
    let of_type = |kind: PhidType| -> Vec<Phid> {
        phids
            .iter()
            .filter(|phid| phid.phid_type() == kind)
            .cloned()
            .collect()
    };
    crate::hovercard::check_handle_applications(state, viewer, &phids).await?;
    let users = phab_auth::user::load_users_by_phid(database, &of_type(PhidType::USER)).await?;
    let user_phids: Vec<Phid> = users.iter().map(|user| user.phid.clone()).collect();
    if phab_auth::user::any_away(database, &user_phids, state.now()).await? == Some(true) {
        return Err(PageError::Fallback("tokens of users who are away"));
    }
    let projects =
        phab_app_project::storage::load_by_phid(database, &of_type(PhidType::PROJECT)).await?;
    let (projects, _) = phab_app_project::policy::visible_projects(
        database,
        config,
        &as_viewer,
        projects,
        state.now(),
    )
    .await
    .map_err(|error| PageError::Internal(Box::new(error)))?;
    let repositories =
        phab_app_differential::repository::load(database, &of_type(PhidType::REPOSITORY)).await?;
    let repositories = phab_app_differential::repository::visible(
        database,
        config,
        &as_viewer,
        repositories,
        state.now(),
    )
    .await
    .map_err(|error| PageError::Internal(Box::new(error)))?;
    // The projects and repositories the viewer can't see: their handles
    // are policy filtered ("Restricted Project", `fa-lock`, the
    // `disabled` tag color). Those which don't exist are PHP's.
    let hidden: Vec<Phid> = phids
        .iter()
        .filter(|phid| match phid.phid_type() {
            PhidType::PROJECT => !projects.iter().any(|project| project.phid == **phid),
            PhidType::REPOSITORY => !repositories
                .iter()
                .any(|repository| repository.phid == **phid),
            _ => false,
        })
        .cloned()
        .collect();
    let restricted = if hidden.is_empty() {
        std::collections::HashSet::new()
    } else {
        phab_app_harbormaster::web::existing(database, &hidden)
            .await?
            .unwrap_or_default()
    };
    let icons = phab_app_project::typeahead::Icons::load(config);
    let mut tokens = Vec::new();
    for (value, phid) in values.iter().zip(&phids) {
        if restricted.contains(phid) {
            let name = match phid.phid_type() {
                PhidType::PROJECT => "Restricted Project",
                _ => "Restricted Repository",
            };
            tokens.push(if value.starts_with("blocking(") {
                Token {
                    key: value.clone(),
                    value: format!("Blocking: {name}"),
                    icon: Some("fa-asterisk".to_owned()),
                    color: Some("red".to_owned()),
                    kind: "function",
                }
            } else {
                Token {
                    key: value.clone(),
                    value: name.to_owned(),
                    icon: Some("fa-lock".to_owned()),
                    color: Some("disabled".to_owned()),
                    kind: "object",
                }
            });
            continue;
        }
        // The handle: its full name, token icon, tag color and whether it
        // is disabled or closed.
        let (name, icon, color, disabled) = match phid.phid_type() {
            PhidType::USER => {
                let user = users
                    .iter()
                    .find(|user| user.phid == *phid)
                    .ok_or(PageError::Fallback("tokens of objects which don't exist"))?;
                // Users who can't be reached (`AVAILABILITY_NOEMAIL`) have
                // plain tokens: only partial and no availability color
                // them (`newFromHandle()`).
                if user.is_mailing_list {
                    return Err(PageError::Fallback("tokens of users Rust can't describe"));
                }
                let name = if user.real_name.is_empty() {
                    user.user_name.clone()
                } else {
                    format!("{} ({})", user.user_name, user.real_name)
                };
                (
                    name,
                    "fa-user".to_owned(),
                    "blue".to_owned(),
                    user.is_disabled,
                )
            }
            PhidType::PROJECT => {
                let project = projects
                    .iter()
                    .find(|project| project.phid == *phid)
                    .ok_or(PageError::Fallback(
                        "tokens of projects the viewer can't see",
                    ))?;
                if project.is_milestone() {
                    return Err(PageError::Fallback("tokens of milestones"));
                }
                let Some(Value::String(icon)) = icons.display_icon(project) else {
                    return Err(PageError::Fallback("unusual project icons"));
                };
                (
                    project.name.clone(),
                    icon,
                    project.color.clone(),
                    project.is_archived(),
                )
            }
            PhidType::REPOSITORY => {
                let repository = repositories
                    .iter()
                    .find(|repository| repository.phid == *phid)
                    .ok_or(PageError::Fallback(
                        "tokens of repositories the viewer can't see",
                    ))?;
                (
                    format!("{} {}", repository.monogram(), repository.name),
                    "fa-code".to_owned(),
                    "blue".to_owned(),
                    !repository.is_tracked(),
                )
            }
            _ => return Err(PageError::Fallback("tokens of objects Rust can't describe")),
        };
        tokens.push(if value.starts_with("blocking(") {
            // `DifferentialBlockingReviewerDatasource::renderFunctionTokens()`:
            // a function token, whatever the reviewer's handle (disabled
            // reviewers too).
            Token {
                key: value.clone(),
                value: format!("Blocking: {name}"),
                icon: Some("fa-asterisk".to_owned()),
                color: Some("red".to_owned()),
                kind: "function",
            }
        } else if disabled {
            Token {
                key: value.clone(),
                value: name,
                icon: Some(icon),
                color: None,
                kind: "disabled",
            }
        } else {
            Token {
                key: value.clone(),
                value: name,
                icon: Some(icon),
                color: Some(color),
                kind: "object",
            }
        });
    }
    Ok(tokens)
}

/// A dialog of Differential's controllers as a page
/// (`PhabricatorController::willSendResponse()`): the dialog renders, then
/// the application's crumbs with the dialog's title, in the page's body.
pub(crate) async fn dialog_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    dialog: &Dialog,
) -> Result<Response, PageError> {
    let crumbs = vec![Crumb {
        name: DIFFERENTIAL.name.to_owned(),
        href: Some("/differential/".to_owned()),
        icon: Some(DIFFERENTIAL.icon.to_owned()),
    }];
    application_dialog_page(
        state,
        viewer,
        headers,
        dialog,
        (&page::DIFFERENTIAL_DIALOG, crumbs),
    )
    .await
}

/// A dialog of an application's controllers as a page
/// (`PhabricatorController::willSendResponse()`): the dialog renders,
/// then the controller's crumbs (`buildApplicationCrumbs()`) with the
/// dialog's title, in the page's body. `application` is the chrome's,
/// which names no application in the title.
pub(crate) async fn application_dialog_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    dialog: &Dialog,
    application_crumbs: (&'static page::Application, Vec<Crumb>),
) -> Result<Response, PageError> {
    application_dialog_page_titled(state, viewer, headers, dialog, application_crumbs, None).await
}

/// What stands for a dialog's HTML title until the page renders.
pub(crate) const TITLE_HTML: &str = "PHAB-RUST-DIALOG-TITLE-HTML";

/// [`application_dialog_page()`] of a dialog whose title is HTML (a
/// `PhutilSafeHTML`, which PHP renders as it is in the page's `<title>`,
/// the last crumb and the dialog's header); `dialog.title` is ignored.
pub(crate) async fn application_dialog_page_titled<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    dialog: &Dialog,
    application_crumbs: (&'static page::Application, Vec<Crumb>),
    title_html: Option<&str>,
) -> Result<Response, PageError> {
    application_dialog_page_in(
        state,
        viewer,
        headers,
        (Resources::new(0), dialog),
        application_crumbs,
        title_html,
    )
    .await
}

/// [`application_dialog_page_titled()`] with `resources` in which the
/// controller rendered views before the dialog (those `phutil_tag()`
/// renders as it builds the dialog's children).
pub(crate) async fn application_dialog_page_in<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    (resources, dialog): (Resources, &Dialog),
    (application, crumbs): (&'static page::Application, Vec<Crumb>),
    title_html: Option<&str>,
) -> Result<Response, PageError> {
    let html = application_dialog_html(
        state,
        viewer,
        headers,
        (resources, dialog),
        (application, crumbs),
        title_html,
    )
    .await?;
    Ok(page::html_response(
        state.config(),
        headers,
        state.now(),
        html,
    ))
}

/// The page of [`application_dialog_page_in()`], before it is sent.
pub(crate) async fn application_dialog_html<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    (resources, dialog): (Resources, &Dialog),
    (application, crumbs): (&'static page::Application, Vec<Crumb>),
    title_html: Option<&str>,
) -> Result<String, PageError> {
    application_dialog_html_with(
        state,
        viewer,
        headers,
        (resources, dialog),
        (application, crumbs, &[], false),
        title_html,
    )
    .await
}

/// [`application_dialog_html()`] whose crumbs have actions
/// (`PHUICrumbsView::addAction()`) and maybe a border (`setBorder()`).
pub(crate) async fn application_dialog_html_with<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    (mut resources, dialog): (Resources, &Dialog),
    (application, mut crumbs, actions, border): (
        &'static page::Application,
        Vec<Crumb>,
        &[crate::phui::views::CrumbAction],
        bool,
    ),
    title_html: Option<&str>,
) -> Result<String, PageError> {
    let titled;
    let dialog = match title_html {
        Some(_) => {
            titled = Dialog {
                title: TITLE_HTML.to_owned(),
                ..dialog.clone()
            };
            &titled
        }
        None => dialog,
    };
    let chrome = Chrome::load(state, viewer, headers).await?;
    let rendered = dialog.render(&mut resources, &viewer.csrf_token);
    crumbs.push(Crumb {
        name: dialog
            .short_title
            .clone()
            .unwrap_or_else(|| dialog.title.clone()),
        href: None,
        icon: None,
    });
    let crumbs = crate::phui::views::crumbs(&mut resources, actions, &crumbs, border);
    let page = page::Page {
        title: dialog.title.clone(),
        application,
        crumb_actions: Vec::new(),
        crumbs: Vec::new(),
        crumbs_border: false,
        nav: None,
        // No `newPage()`: no application menu.
        application_menu: Vec::new(),
        classes: Vec::new(),
    };
    let mut html = chrome.render(
        &mut resources,
        state.config(),
        &page,
        &format!("{crumbs}{rendered}"),
        headers,
    )?;
    if let Some(title_html) = title_html {
        html = html.replace(TITLE_HTML, title_html);
    }
    Ok(html)
}

/// `GET /differential/revision/edit/`: PHP's "Diff Required" dialog.
pub(crate) async fn create_form<S: WebState>(
    axum::extract::State(state): axum::extract::State<std::sync::Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    axum::extract::RawQuery(query): axum::extract::RawQuery,
    style: crate::style::Style,
    headers: HeaderMap,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    let phabricator = style == crate::style::Style::Phabricator;
    if phabricator && let Some(reason) = page::unsupported_request(query.as_deref()) {
        return Err(PageError::Fallback(reason));
    }
    if query.as_ref().is_some_and(|query| !query.is_empty()) {
        return Err(PageError::Fallback("edit forms with parameters"));
    }
    viewer
        .require_application(state, phab_policy::application::DIFFERENTIAL)
        .await?;
    if !phabricator {
        let uri = axum::http::Uri::from_static("/differential/revision/edit/");
        let title = "Diff Required".to_owned();
        let cancel = "/differential/".to_owned();
        let dialog = crate::modern_dialog::ModernDialog::new(state, &viewer, &uri, title, cancel)
            .paragraph("You can not create a revision without a diff.")
            .links(vec![crate::modern_dialog::DialogLink {
                label: "Create Diff".to_owned(),
                href: "/differential/diff/create/".to_owned(),
                description: "Upload or paste a diff, then create the revision from it.".to_owned(),
            }]);
        return Ok(dialog.response());
    }
    let dialog = Dialog {
        title: "Diff Required".to_owned(),
        submit_uri: Some("/differential/revision/edit/".to_owned()),
        paragraphs: vec!["You can not create a revision without a diff.".to_owned()],
        cancel_uri: "/differential/".to_owned(),
        cancel_text: "Cancel".to_owned(),
        ..Dialog::default()
    };
    dialog_page(state, &viewer, &headers, &dialog).await
}

/// `buildEditFormActions()` of an engine (`engine_key`) whose objects edit
/// at `edit_base` (`/differential/revision/edit/`): `manage` is the
/// identifier of the form, for viewers who can manage it; `id` is the
/// object's, `None` on create forms.
pub(crate) fn form_actions(
    engine_key: &str,
    edit_base: &str,
    id: Option<i64>,
    manage: Option<&str>,
) -> Vec<Action> {
    let edit_configuration = match manage {
        Some(form) => Action {
            icon: Some("fa-pencil".to_owned()),
            ..Action::link(
                "Edit Form Configuration",
                format!("/transactions/editengine/{engine_key}/view/{form}/"),
            )
        },
        None => Action {
            icon: Some("fa-pencil".to_owned()),
            disabled: true,
            workflow: true,
            ..Action::link("Edit Form Configuration", format!("{edit_base}nomanage/"))
        },
    };
    vec![
        Action {
            name: "Configuration".to_owned(),
            kind: Some("label"),
            ..Action::default()
        },
        Action {
            icon: Some("fa-list-ul".to_owned()),
            ..Action::link(
                "View Form Configurations",
                format!("/transactions/editengine/{engine_key}/"),
            )
        },
        edit_configuration,
        Action {
            name: "Documentation".to_owned(),
            kind: Some("label"),
            ..Action::default()
        },
        Action {
            icon: Some("fa-book".to_owned()),
            ..Action::link(
                "Using HTTP Parameters",
                match id {
                    Some(id) => format!("{edit_base}{id}/parameters/"),
                    None => format!("{edit_base}parameters/"),
                },
            )
        },
        Action {
            icon: Some("fa-book".to_owned()),
            ..Action::link(
                "User Guide: Customizing Forms",
                "https://secure.phabricator.com/diviner/find/?name=User%20Guide%3A%20Customizing%20Forms&type=article&jump=1",
            )
        },
    ]
}

/// A post of the form PHP's editor refused (`validatePolicyTransaction()`'s
/// errors), which PHP shows again with the posted values
/// (`readValueFromSubmit()`), the errors above it and their short message
/// on their fields (`setControlError()`), without the "Required" markers.
pub(crate) struct Submitted {
    /// The posted values.
    pub(crate) form: Form,
    /// The posted initial values of the author and repository tokenizers
    /// (`getInitialValueFromSubmit()`).
    pub(crate) initial: (Vec<String>, Vec<String>),
    /// The transaction types of the policies PHP refused, in its order.
    pub(crate) excluded: Vec<&'static str>,
    /// The other validation errors, in PHP's order.
    pub(crate) errors: Vec<crate::revision_edit::FormError>,
    /// The update fields of the form of an update with a diff.
    pub(crate) update: Option<crate::revision_edit::SubmittedUpdate>,
}

/// `GET /differential/revision/edit/<id>/` in the Phabricator style, for
/// a revision [`crate::revision_edit::editable`] accepted.
pub(crate) async fn render<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    (revision, update): (&Revision, Option<(&str, &str)>),
) -> Result<Response, PageError> {
    render_with(state, viewer, headers, (revision, update), None).await
}

/// The form of a post PHP refuses, in the Phabricator style; `path` is
/// the form's action for an update with a diff.
pub(crate) async fn render_submitted<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    (revision, path): (&Revision, Option<&str>),
    submitted: Submitted,
) -> Result<Response, PageError> {
    let update = path.map(|path| ("", path));
    render_with(state, viewer, headers, (revision, update), Some(submitted)).await
}

#[expect(
    clippy::too_many_lines,
    reason = "the engine's fields, in the order PHP renders them"
)]
async fn render_with<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    (revision, update): (&Revision, Option<(&str, &str)>),
    submitted: Option<Submitted>,
) -> Result<Response, PageError> {
    let config = state.config();
    let can_manage = crate::favorites::has_application_capability(
        state,
        &viewer.user.viewer(),
        "PhabricatorDifferentialApplication",
        ("edit", phab_policy::POLICY_ADMIN),
    )
    .await?;
    let manage = if can_manage {
        Some(crate::web_edit::edit_form_identifier(state, "differential.revision").await?)
    } else {
        None
    };
    let stored = Stored::load(state, revision).await?;
    let (form, bug_id, initial, excluded, errors, submitted_update) =
        if let Some(submitted) = submitted {
            // `formatBugID()` of a string, even a missing one.
            let posted = submitted.form.bug_id.as_deref().unwrap_or_default();
            let bug_id = Some(crate::revision_edit::format_bug_id(posted));
            (
                submitted.form,
                bug_id,
                Some(submitted.initial),
                Some(submitted.excluded),
                submitted.errors,
                submitted.update,
            )
        } else {
            let form = Form::of_revision(state, revision, &stored).await?;
            (form, stored.bug_id.clone(), None, None, Vec::new(), None)
        };
    let is_submitted = excluded.is_some();
    let excluded = excluded.unwrap_or_default();
    // `setControlError()`: the short text of the field's error.
    let field_error = |field: &str| -> Option<&'static str> {
        let policy = match field {
            "policy.view" => Some("core:view-policy"),
            "policy.edit" => Some("core:edit-policy"),
            _ => None,
        };
        if policy.is_some_and(|kind| excluded.contains(&kind)) {
            return Some("Invalid");
        }
        errors
            .iter()
            .find(|error| error.field == field)
            .map(|error| error.short)
    };
    let (author_initial, repository_initial) =
        initial.unwrap_or_else(|| (form.author.clone(), form.repository.clone()));
    let view_policy = form.view_policy.clone().unwrap_or_default();
    let edit_policy = form.edit_policy.clone().unwrap_or_default();
    let policies = if is_submitted {
        let stored = [revision.view_policy.as_str(), revision.edit_policy.as_str()];
        let posted = [view_policy.as_str(), edit_policy.as_str()];
        Policies::load_submitted(state, viewer, (&stored, &posted), &RULES).await?
    } else {
        Policies::load(
            state,
            viewer,
            &[view_policy.as_str(), edit_policy.as_str()],
            &RULES,
        )
        .await?
    };
    let view_groups = policies.groups("view", &view_policy)?;
    let edit_groups = policies.groups("edit", &edit_policy)?;
    let author = tokens(state, viewer, &form.author).await?;
    let repository = tokens(state, viewer, &form.repository).await?;
    let mut lists = Vec::new();
    for (values, _) in &form.lists {
        lists.push(tokens(state, viewer, values).await?);
    }
    let plan_required = config
        .value("differential.require-test-plan-field")
        .is_none_or(phab_core::php::is_truthy);
    let chunk_threshold = phab_app_files::storage::Engines::from_config(config)
        .map_err(|_| PageError::Fallback("file storage Rust can't describe"))?
        .chunk_threshold();
    let chrome = Chrome::load(state, viewer, headers).await?;
    let application_menu = crate::revision_list::application_menu(state, viewer).await?;

    let mut resources = Resources::new(0);
    if excluded.contains(&"core:edit-policy") && edit_policy.starts_with("PHID-PLCY-") {
        // `rejectObject()`'s explanation of a custom edit policy the
        // viewer would lose, made while validating and thrown away: the
        // viewer still sees the object, so its details and the rules of
        // the object's own edit policy were drawn.
        resources.require("phui-policy-section-view-css");
        resources.require("policy-transaction-detail-css");
    }
    let id = revision.id;
    // `buildEditFormActionButton()`, before the form.
    let configure = Button {
        text: Some("Configure Form".to_owned()),
        icon: Some(Icon::new("fa-gear")),
        ..Button::link("#")
    }
    .dropdown_menu(
        &mut resources,
        &form_actions(
            "differential.revision",
            "/differential/revision/edit/",
            Some(id),
            manage.as_deref(),
        ),
    );
    let tokenizer =
        |key: &str, label: &str, tokens: Vec<Token>, limit: Option<i64>, initial: Vec<String>| {
            let (datasource, placeholder) = datasource(key);
            Control::EditTokenizer {
                label: label.to_owned(),
                name: key.to_owned(),
                datasource: datasource.to_owned(),
                placeholder: placeholder.to_owned(),
                tokens,
                limit,
                initial,
            }
        };
    let mut lists = lists.into_iter();
    let mut list_control = |index: usize| {
        let (key, _, label, _) = LISTS[index];
        tokenizer(
            key,
            label,
            lists.next().unwrap_or_default(),
            None,
            form.lists[index].1.clone(),
        )
    };
    let reviewers = list_control(0);
    let projects = list_control(1);
    let subscribers = list_control(2);
    let edit_uri = format!("/policy/edit/object/{}/", revision.phid);
    let mut controls = Vec::new();
    if let Some((diff_phid, _)) = update {
        // The update's fields (`DifferentialRevisionUpdateTransaction`'s
        // and the comment), then a divider before the edit fields. The
        // handles control doesn't render without a value.
        let (values, comment) = match &submitted_update {
            Some(posted) => (posted.values.clone(), posted.comment.clone()),
            None => (vec![diff_phid.to_owned()], String::new()),
        };
        if !values.is_empty() {
            controls.push(with_error(
                Control::Handles {
                    name: "update".to_owned(),
                    values,
                },
                field_error("update"),
            ));
        }
        controls.extend([
            Control::Instructions(
                "<p>Describe the updates you have made to the diff.</p>".to_owned(),
            ),
            Control::Remarkup {
                label: "Comment".to_owned(),
                name: "update.comment".to_owned(),
                value: comment,
                required: false,
                chunk_threshold,
            },
            Control::Submit {
                value: "Save Changes".to_owned(),
            },
            Control::Divider,
        ]);
    }
    controls.extend([
        with_error(
            Control::EditText {
                label: "Title".to_owned(),
                name: "title".to_owned(),
                value: form.title.clone(),
                required: !is_submitted,
                caption: None,
            },
            field_error("title"),
        ),
        tokenizer("author", "Author", author, Some(1), author_initial),
        with_error(
            Control::Remarkup {
                label: "Summary".to_owned(),
                name: "summary".to_owned(),
                value: form.summary.clone().unwrap_or_default(),
                required: false,
                chunk_threshold,
            },
            field_error("summary"),
        ),
        with_error(
            Control::Remarkup {
                label: "Test Plan".to_owned(),
                name: "testPlan".to_owned(),
                value: form.test_plan.clone().unwrap_or_default(),
                required: plan_required && !is_submitted,
                chunk_threshold,
            },
            field_error("testPlan"),
        ),
        reviewers,
        tokenizer(
            "repositoryPHID",
            "Repository",
            repository,
            Some(1),
            repository_initial,
        ),
        with_error(
            Control::Policy {
                label: "Visible To".to_owned(),
                name: "policy.view".to_owned(),
                value: view_policy,
                capability: "view".to_owned(),
                groups: view_groups,
                edit_uri: edit_uri.clone(),
            },
            field_error("policy.view"),
        ),
        with_error(
            Control::Policy {
                label: "Editable By".to_owned(),
                name: "policy.edit".to_owned(),
                value: edit_policy,
                capability: "edit".to_owned(),
                groups: edit_groups,
                edit_uri,
            },
            field_error("policy.edit"),
        ),
        projects,
        subscribers,
        Control::EditText {
            label: "Bugzilla Bug ID".to_owned(),
            name: "differential:bugzilla-bug-id".to_owned(),
            value: bug_id,
            required: false,
            caption: Some("Example: <tt>2345</tt>".to_owned()),
        },
        Control::SubmitCancel {
            value: "Save Changes".to_owned(),
            cancel_uri: format!("/D{id}"),
        },
    ]);
    let heading = match update {
        Some(_) => format!("Update Revision D{id}: {}", revision.title),
        None => format!("Edit Revision D{id}: {}", revision.title),
    };
    let mut form_box = ObjectBox::new();
    form_box.header = Some(Header {
        action_links: vec![configure],
        ..Header::new(heading.clone())
    });
    form_box.background = Some("phui-box-white-config".to_owned());
    form_box.validation_errors = excluded
        .iter()
        .map(|kind| {
            let capability = if *kind == "core:view-policy" {
                "view"
            } else {
                "edit"
            };
            crate::web_edit::excluded_policy_message(capability)
        })
        .chain(errors.iter().map(|error| error.message.clone()))
        .collect();
    let user_name = viewer.user.user_name.clone();
    let csrf = viewer.csrf_token.clone();
    let action = match update {
        Some((_, path)) => path.to_owned(),
        None => format!("/differential/revision/edit/{id}/"),
    };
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
        application: &DIFFERENTIAL,
        crumb_actions: Vec::new(),
        crumbs: vec![
            Crumb {
                name: DIFFERENTIAL.name.to_owned(),
                href: Some("/differential/".to_owned()),
                icon: Some(DIFFERENTIAL.icon.to_owned()),
            },
            Crumb {
                name: format!("D{id}"),
                href: Some(format!("/D{id}")),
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
        application_menu,
        classes: Vec::new(),
    };
    let html = chrome.render(&mut resources, config, &page, &body, headers)?;
    Ok(page::html_response(config, headers, state.now(), html))
}
