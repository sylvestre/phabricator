//! The edit forms of dashboards, panels and portals in the Phabricator
//! style: `PhabricatorEditEngine::buildEditResponse()` of
//! `PhabricatorDashboardEditEngine`, `PhabricatorDashboardPanelEditEngine`
//! and `PhabricatorDashboardPortalEditEngine`, byte for byte. None of the
//! three engines is configurable (`isEngineConfigurable()`), so the box's
//! header has no "Configure Form" menu; the form goes in a box without a
//! page header, under the application's crumb (Dashboards, or Portals for
//! portals), the object's ("Edit Dashboard", "Edit Panel", "Edit Portal")
//! and "Edit", or the create form's short text.
//!
//! The fields are the engine's, in its order: the name, then a
//! dashboard's icon and layout or a text panel's text, then the view and
//! edit policies, then the tags of dashboards and portals. A post PHP
//! refuses (a name which is empty or too long) shows the form again with
//! the posted values, the errors above the form and the name's short
//! message, "Invalid" (the name transactions' `newInvalidError()`), as
//! `setValidationException()` does; nothing is written.
//!
//! [`super::edit`] serves the routes; what the policy controls and the
//! tokens can't describe goes to PHP ([`crate::policy_control`]).

use axum::http::HeaderMap;
use axum::response::Response;

use super::phabricator::DASHBOARDS;
use crate::error::PageError;
use crate::phui::Resources;
use crate::phui::form::Control;
use crate::phui::page::{self, Chrome};
use crate::phui::views::{Crumb, Header, ObjectBox};
use crate::policy_control::Policies;
use crate::state::WebState;
use crate::viewer::WebUser;

/// What the form is: its title (the box's header and the page's), the
/// crumbs after the application's, the path it posts to with the
/// engine's context parameters, its buttons and the custom policy
/// dialog's URI.
pub(super) struct Form {
    pub(super) title: String,
    /// The application's crumb: name, link and icon.
    pub(super) application_crumb: (&'static str, &'static str, &'static str),
    pub(super) crumbs: Vec<Crumb>,
    pub(super) action: String,
    /// `addContextParameter()`: the hidden inputs, `None` values left out.
    pub(super) hidden: Vec<(&'static str, Option<String>)>,
    pub(super) submit: &'static str,
    pub(super) cancel: String,
    pub(super) policy_uri: String,
}

impl Form {
    /// The form of an object: `getObjectEditTitleText()`, the "Edit ..."
    /// crumb to the object (`getObjectEditShortText()`), "Edit", and
    /// "Save Changes".
    pub(super) fn edit(
        title: String,
        (short, view_uri): (&str, &str),
        action: String,
        cancel: String,
        phid: &str,
    ) -> Self {
        Self {
            title,
            application_crumb: ("Dashboards", "/dashboard/", "fa-dashboard"),
            crumbs: vec![
                Crumb {
                    name: short.to_owned(),
                    href: Some(view_uri.to_owned()),
                    icon: None,
                },
                Crumb {
                    name: "Edit".to_owned(),
                    href: None,
                    icon: None,
                },
            ],
            action,
            hidden: Vec::new(),
            submit: "Save Changes",
            cancel,
            policy_uri: format!("/policy/edit/object/{phid}/"),
        }
    }

    /// The create form: the builtin form's name (`getFormHeaderText()`,
    /// the engine's `getObjectCreateShortText()`) as the title and the
    /// last crumb, and the PHID type's custom policy dialog.
    pub(super) fn create(
        title: &str,
        (action, cancel): (&str, String),
        submit: &'static str,
        phid_type: &str,
    ) -> Self {
        Self {
            title: title.to_owned(),
            application_crumb: ("Dashboards", "/dashboard/", "fa-dashboard"),
            crumbs: vec![Crumb {
                name: title.to_owned(),
                href: None,
                icon: None,
            }],
            action: action.to_owned(),
            hidden: Vec::new(),
            submit,
            cancel,
            policy_uri: format!("/policy/edit/type/{phid_type}/"),
        }
    }
}

/// The fields after the name which depend on the object.
pub(super) enum Fields {
    /// A dashboard's icon (with its label in the icon set, if it has it),
    /// layout mode (`None` for new dashboards: no option selected) and
    /// tags.
    Dashboard {
        icon: String,
        icon_label: Option<&'static str>,
        layout: Option<String>,
        tags: Vec<String>,
    },
    /// A panel's text: a text panel's remarkup, nothing for tab panels.
    Panel { text: Option<String> },
    /// A query panel's search engine, query and limit (`None` before one
    /// is set), and which of them PHP's errors mark "Invalid" (the name
    /// too, as other forms mark it for any error).
    Query {
        class: String,
        key: String,
        limit: Option<i64>,
        invalid: QueryInvalid,
    },
    /// A portal's tags.
    Portal { tags: Vec<String> },
}

/// The fields of a query panel's form PHP's errors mark "Invalid".
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct QueryInvalid {
    pub(super) name: bool,
    pub(super) class: bool,
    pub(super) limit: bool,
}

impl QueryInvalid {
    /// The fields the messages of PHP's validation errors are about.
    pub(super) fn from_errors(errors: &[String]) -> Self {
        let about = |prefix: &str| errors.iter().any(|error| error.starts_with(prefix));
        Self {
            name: about("Panels must have a title.") || about("Panel names must not"),
            class: about(phab_app_dashboard::edit::UNKNOWN_ENGINE_ERROR),
            limit: about(phab_app_dashboard::edit::LIMIT_ERROR),
        }
    }
}

/// The IDs PHP makes before a query panel's form renders, and the label
/// of the query control's only option.
struct QueryIds {
    application: String,
    query: String,
    query_name: String,
}

/// What the form shows: the object's values, or those posted with PHP's
/// validation errors (of the name, the only field whose transaction the
/// Rust editor refuses).
pub(super) struct Values {
    pub(super) name: String,
    pub(super) view_policy: String,
    pub(super) edit_policy: String,
    pub(super) fields: Fields,
    pub(super) errors: Vec<String>,
}

/// The controls of the form, in the engine's order, and the validation
/// errors to list above them.
#[expect(
    clippy::too_many_lines,
    reason = "the engine's fields, in the order PHP renders them"
)]
async fn controls<S: WebState>(
    state: &S,
    viewer: &WebUser,
    form: &Form,
    values: Values,
    resources: &mut Resources,
) -> Result<(Vec<Control>, Vec<String>), PageError> {
    let Values {
        name,
        view_policy,
        edit_policy,
        fields,
        errors,
    } = values;
    let policies = Policies::load_with_missing_projects(
        state,
        viewer,
        &[view_policy.as_str(), edit_policy.as_str()],
        &[],
    )
    .await?;
    // `setControlError()` of the policy fields' validation errors.
    let policy_invalid = |capability: &str| {
        let message = crate::web_edit::excluded_policy_message(capability);
        errors.iter().any(|error| *error == message)
    };
    let policy_marks = [policy_invalid("view"), policy_invalid("edit")];
    let view_groups = policies.groups("view", &view_policy)?;
    let edit_groups = policies.groups("edit", &edit_policy)?;
    let tags = match &fields {
        Fields::Dashboard { tags, .. } | Fields::Portal { tags } => {
            Some(crate::revision_edit_page::tokens(state, viewer, tags).await?)
        }
        Fields::Panel { .. } | Fields::Query { .. } => None,
    };
    // `newEditEngineFields()` makes the engine control's ID, then
    // `newControl()` the query control's and initializes its behavior,
    // before anything renders.
    let query_ids = match &fields {
        Fields::Query { key, .. } => {
            let application = resources.unique_id();
            let queries = super::query_panel::named_queries(state, viewer).await?;
            let (query_name, config) = super::query_panel::query_value(&queries, key)?;
            let query = resources.unique_id();
            let mut behavior = serde_json::Map::new();
            behavior.insert("applicationID".to_owned(), application.clone().into());
            behavior.insert("queryID".to_owned(), query.clone().into());
            behavior.extend(config);
            resources.init_behavior_with(
                "dashboard-query-panel-select",
                serde_json::Value::Object(behavior),
            );
            Some(QueryIds {
                application,
                query,
                query_name,
            })
        }
        _ => None,
    };
    let chunk_threshold = match &fields {
        Fields::Panel { text: Some(_) } => {
            phab_app_files::storage::Engines::from_config(state.config())
                .map_err(|_| PageError::Fallback("file storage Rust can't describe"))?
                .chunk_threshold()
        }
        _ => None,
    };
    let name = Control::EditText {
        label: "Name".to_owned(),
        name: "name".to_owned(),
        value: Some(name),
        // `setControlError()` of a validation error replaces "Required",
        // also on the fields without an error.
        required: errors.is_empty(),
        caption: None,
    };
    let name_invalid = match &fields {
        Fields::Query { invalid, .. } => invalid.name,
        // The name's own errors; the others (policies, the dashboard a
        // new panel goes on) mark other fields or none.
        _ => errors.iter().any(|error| {
            error.ends_with(" must have a name.")
                || error.ends_with(" must have a title.")
                || error.contains(" names must not be longer than ")
        }),
    };
    let invalid = |control: Control, is_invalid: bool| {
        if is_invalid {
            Control::Error(Box::new(control), "Invalid".to_owned())
        } else {
            control
        }
    };
    let mut controls = vec![invalid(name, name_invalid)];
    let mut tag_values = Vec::new();
    match fields {
        Fields::Dashboard {
            icon,
            icon_label,
            layout,
            tags,
        } => {
            let display = icon_label.map(|label| (icon.clone(), label.to_owned()));
            controls.push(Control::IconSet {
                label: "Icon".to_owned(),
                name: "icon".to_owned(),
                value: icon,
                display,
                select_uri: "/file/iconset/dashboards/select/".to_owned(),
                button_text: "Choose Icon...".to_owned(),
            });
            controls.push(Control::Select {
                label: "Layout".to_owned(),
                name: "layout".to_owned(),
                value: layout,
                options: super::edit::LAYOUTS
                    .iter()
                    .map(|(value, label)| ((*value).to_owned(), (*label).to_owned()))
                    .collect(),
            });
            tag_values = tags;
        }
        Fields::Panel { text: Some(text) } => controls.push(Control::Remarkup {
            label: "Text".to_owned(),
            name: "text".to_owned(),
            value: text,
            required: false,
            chunk_threshold,
        }),
        Fields::Panel { text: None } => {}
        Fields::Query {
            class,
            key,
            limit,
            invalid: marks,
        } => {
            let ids = query_ids.ok_or(PageError::Fallback("query panels"))?;
            let options = super::query_panel::engine_options(state, viewer, &class).await?;
            controls.push(invalid(
                Control::WithId(
                    Box::new(Control::Select {
                        label: "Search For".to_owned(),
                        name: "class".to_owned(),
                        value: Some(class),
                        options,
                    }),
                    ids.application,
                ),
                marks.class,
            ));
            controls.push(Control::WithId(
                Box::new(Control::Select {
                    label: "Query".to_owned(),
                    name: "key".to_owned(),
                    value: Some(key.clone()),
                    options: vec![(key, ids.query_name)],
                }),
                ids.query,
            ));
            controls.push(invalid(
                Control::EditText {
                    label: "Limit".to_owned(),
                    name: "limit".to_owned(),
                    value: limit.map(|limit| limit.to_string()),
                    required: false,
                    caption: None,
                },
                marks.limit,
            ));
        }
        Fields::Portal { tags } => tag_values = tags,
    }
    for ((label, name, capability, value, groups), is_invalid) in [
        (
            "Visible To",
            "policy.view",
            "view",
            view_policy,
            view_groups,
        ),
        (
            "Editable By",
            "policy.edit",
            "edit",
            edit_policy,
            edit_groups,
        ),
    ]
    .into_iter()
    .zip(policy_marks)
    {
        let control = Control::Policy {
            label: label.to_owned(),
            name: name.to_owned(),
            value,
            capability: capability.to_owned(),
            groups,
            edit_uri: form.policy_uri.clone(),
        };
        controls.push(invalid(control, is_invalid));
    }
    if let Some(tokens) = tags {
        controls.push(Control::EditTokenizer {
            label: "Tags".to_owned(),
            name: "projectPHIDs".to_owned(),
            datasource: "PhabricatorProjectDatasource".to_owned(),
            placeholder: "Type a project name...".to_owned(),
            tokens,
            limit: None,
            initial: tag_values,
        });
    }
    controls.push(Control::SubmitCancel {
        value: form.submit.to_owned(),
        cancel_uri: form.cancel.clone(),
    });
    Ok((controls, errors))
}

/// The form of [`Form`] with [`Values`], as PHP renders it.
pub(super) async fn render<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    form: Form,
    values: Values,
) -> Result<Response, PageError> {
    let mut resources = Resources::new(0);
    let (controls, errors) = controls(state, viewer, &form, values, &mut resources).await?;
    let chrome = Chrome::load(state, viewer, headers).await?;
    let mut form_box = ObjectBox::new();
    form_box.header = Some(Header::new(form.title.clone()));
    form_box.background = Some("phui-box-white-config".to_owned());
    form_box.validation_errors = errors;
    let user_name = viewer.user.user_name.clone();
    let csrf = viewer.csrf_token.clone();
    let action = form.action.clone();
    let hidden: Vec<(&'static str, String)> = form
        .hidden
        .iter()
        .filter_map(|(key, value)| value.clone().map(|value| (*key, value)))
        .collect();
    form_box.children = Box::new(move |resources: &mut Resources| {
        let mut inputs = vec![("editEngine", "true")];
        inputs.extend(hidden.iter().map(|(key, value)| (*key, value.as_str())));
        crate::phui::form::form_view_with(
            resources,
            &csrf,
            &user_name,
            Some(&action),
            &inputs,
            &controls,
        )
    });
    let footer = form_box.render(&mut resources);
    let body = crate::phui::views::two_column_without_header(&mut resources, &footer);
    let (crumb_name, crumb_href, crumb_icon) = form.application_crumb;
    let mut crumbs = vec![Crumb {
        name: crumb_name.to_owned(),
        href: Some(crumb_href.to_owned()),
        icon: Some(crumb_icon.to_owned()),
    }];
    crumbs.extend(form.crumbs);
    let page = page::Page {
        title: form.title,
        application: &DASHBOARDS,
        crumb_actions: Vec::new(),
        crumbs,
        crumbs_border: true,
        nav: None,
        // `PhabricatorDashboardController` builds no menu for the form.
        application_menu: Vec::new(),
        classes: Vec::new(),
    };
    let config = state.config();
    let html = chrome.render(&mut resources, config, &page, &body, headers)?;
    Ok(page::html_response(config, headers, state.now(), html))
}
