//! The item forms in the Phabricator style: `buildEditResponse()` of
//! `PhabricatorProfileMenuEditEngine`, byte for byte. The engine isn't
//! configurable from the form, so the box's header has no menu; the form
//! goes in a box without a page header, under the menu controller's
//! crumbs, then "Edit Menu Item" (a new or builtin item) or "Edit Menu
//! Item" to the configuration and "Edit" (a stored item). The page has no
//! navigation, but building it required the navigation's resources.
//!
//! The fields are the item type's (`buildEditEngineFields()`): text
//! inputs, the icon of links, the motivator's source, the divider's and
//! motivator's instructions, and the tokenizers of the dashboard, project
//! and application items (`PhabricatorDatasourceEditField` with a single
//! value: `AphrontFormTokenizerControl` with a limit of 1, its tokens
//! from the handles and its initial value sent back as `<key>.initial[]`).
//!
//! A post PHP refuses (a link or label without a name, a link without a
//! URI or with one PHP doesn't take, an item without its dashboard,
//! project or application, or with one the viewer can't see) shows the form again with the posted
//! values, the errors above the form and each field's short message
//! ("Required", "Invalid"), as `setValidationException()` does; nothing
//! is written. The other fields lose their "Required" marker, as a
//! submitted form's fields do.

use std::sync::Arc;

use axum::http::HeaderMap;
use axum::response::Response;
use phab_app_dashboard::menu::{self, Mode};

use super::Engine;
use super::forms::{Field, Kind};
use super::writes::{chrome_and_crumbs, navigation_resources};
use crate::error::PageError;
use crate::login::request::LoginRequest;
use crate::phui::Resources;
use crate::phui::form::{Control, Token};
use crate::phui::page::{self, Chrome};
use crate::phui::views::{Crumb, Dialog, Header, LazyHtml, ObjectBox};
use crate::state::WebState;
use crate::viewer::WebUser;

/// `PhabricatorProfileMenuItemIconSet`: key, Font Awesome icon, label.
const ICONS: [(&str, &str, &str); 9] = [
    ("link", "fa-link", "Link"),
    ("maniphest", "fa-anchor", "Maniphest"),
    ("feed", "fa-newspaper-o", "Feed"),
    ("phriction", "fa-book", "Phriction"),
    ("conpherence", "fa-comments", "Conpherence"),
    ("differential", "fa-cog", "Differential"),
    ("diffusion", "fa-code", "Diffusion"),
    ("calendar", "fa-calendar", "Calendar"),
    ("create", "fa-plus", "Create"),
];

/// What the form edits: a new item, a builtin item saved for the first
/// time, or a stored item with its display name.
pub(super) enum Kept<'a> {
    New,
    Builtin,
    Edit(&'a str),
}

/// The tokenizer of a datasource field: its tokens (`renderTokens()` of
/// its value) and its initial value.
pub(super) struct Tokenizer {
    pub(super) tokens: Vec<Token>,
    pub(super) initial: Vec<String>,
}

/// What the form shows: the fields with their values (`None` for null)
/// and the tokenizers of the datasource fields, the instructions, and,
/// once posted, the errors (field key, short message, message).
pub(super) struct Shown<'a> {
    pub(super) fields: &'a [Field],
    pub(super) values: Vec<Option<String>>,
    pub(super) tokenizers: Vec<Option<Tokenizer>>,
    pub(super) instructions: Option<&'static str>,
    pub(super) errors: Option<Vec<(&'static str, &'static str, String)>>,
}

/// The datasource class and placeholder of a datasource field
/// (`getPlaceholderText()`).
pub(super) fn datasource(kind: Kind) -> Option<(&'static str, &'static str)> {
    match kind {
        Kind::Dashboard => Some(("PhabricatorDashboardDatasource", "Type a dashboard name...")),
        Kind::Project => Some(("PhabricatorProjectDatasource", "Type a project name...")),
        Kind::Application => Some((
            "PhabricatorApplicationDatasource",
            "Type an application name...",
        )),
        Kind::Form => Some(("PhabricatorEditEngineDatasource", "Type a form name...")),
        Kind::Text | Kind::Icon | Kind::Select => None,
    }
}

/// The controls of the fields, in order, then the buttons (none in the
/// dialog, whose buttons are its own).
fn controls(shown: &Shown<'_>, buttons: Option<(&str, &str)>) -> Vec<Control> {
    let mut controls = Vec::new();
    if let Some(text) = shown.instructions {
        controls.push(Control::Instructions(format!(
            "<p>{}</p>",
            crate::diff_html::escape(text)
        )));
    }
    let submitted = shown.errors.is_some();
    for (index, (field, value)) in shown.fields.iter().zip(&shown.values).enumerate() {
        let control = match field.kind {
            Kind::Text => match field.placeholder {
                Some(placeholder) => Control::Text {
                    label: field.label.to_owned(),
                    name: field.key.to_owned(),
                    value: value.clone(),
                    placeholder: Some(placeholder.to_owned()),
                },
                None => Control::EditText {
                    label: field.label.to_owned(),
                    name: field.key.to_owned(),
                    value: value.clone(),
                    required: field.required && !submitted,
                    caption: None,
                },
            },
            Kind::Icon => {
                let value = value.clone().unwrap_or_default();
                let display = ICONS
                    .iter()
                    .find(|(key, ..)| *key == value)
                    .map(|(_, icon, label)| ((*icon).to_owned(), (*label).to_owned()));
                Control::IconSet {
                    label: field.label.to_owned(),
                    name: field.key.to_owned(),
                    value,
                    display,
                    select_uri: "/file/iconset/profilemenuitem/select/".to_owned(),
                    button_text: "Choose Icon...".to_owned(),
                }
            }
            Kind::Select => Control::Select {
                label: field.label.to_owned(),
                name: field.key.to_owned(),
                value: value.clone(),
                options: super::motivator::SOURCES
                    .iter()
                    .map(|(key, label)| ((*key).to_owned(), (*label).to_owned()))
                    .collect(),
            },
            Kind::Dashboard | Kind::Project | Kind::Application | Kind::Form => {
                let (Some((datasource, placeholder)), Some(Some(tokenizer))) =
                    (datasource(field.kind), shown.tokenizers.get(index))
                else {
                    continue;
                };
                let control = Control::EditTokenizer {
                    label: field.label.to_owned(),
                    name: field.key.to_owned(),
                    datasource: datasource.to_owned(),
                    placeholder: placeholder.to_owned(),
                    tokens: tokenizer.tokens.clone(),
                    limit: Some(1),
                    initial: tokenizer.initial.clone(),
                };
                if field.required && !submitted {
                    Control::Required(Box::new(control))
                } else {
                    control
                }
            }
        };
        let short = shown
            .errors
            .iter()
            .flatten()
            .find_map(|(key, short, _)| (*key == field.key).then_some(*short));
        controls.push(match short {
            Some(short) => Control::Error(Box::new(control), short.to_owned()),
            None => control,
        });
    }
    if let Some((submit, cancel)) = buttons {
        controls.push(Control::SubmitCancel {
            value: submit.to_owned(),
            cancel_uri: cancel.to_owned(),
        });
    }
    controls
}

/// The title and submit button of the form.
fn title_and_submit(kept: &Kept<'_>) -> (String, &'static str) {
    match kept {
        Kept::New => ("Edit Menu Item".to_owned(), "Create Menu Item"),
        Kept::Builtin => ("Edit Menu Item".to_owned(), "Save Changes"),
        Kept::Edit(name) => (format!("Edit Menu Item: {name}"), "Save Changes"),
    }
}

/// The form as PHP's dialog, to a workflow request (`isAjax()`): the
/// form's layout (its `editEngine` input, then the fields) in a full
/// width dialog posting to `action`, with the errors above it.
pub(super) async fn render_dialog<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
    (engine, mode, kept): (&Engine, Option<Mode>, Kept<'_>),
    action: &str,
    shown: Shown<'_>,
) -> Result<Response, PageError> {
    let done = engine.configure_uri(mode);
    let (title, submit) = title_and_submit(&kept);
    let items = engine.load_items(state, Mode::Combined).await?;
    let resources = crate::workflow::resources(state, viewer, request).await?;
    let resources = navigation_resources(resources, engine, &items);
    let mut controls = vec![Control::Html(
        r#"<input type="hidden" name="editEngine" value="true" />"#.to_owned(),
    )];
    controls.extend(self::controls(&shown, None));
    let user_name = viewer.user.user_name.clone();
    let dialog = Dialog {
        title,
        submit_uri: Some(action.to_owned()),
        width_full: true,
        errors: shown
            .errors
            .into_iter()
            .flatten()
            .map(|(_, _, message)| message)
            .collect(),
        children: Some(LazyHtml(Arc::new(move |resources| {
            crate::phui::form::layout_view(resources, &user_name, &controls)
        }))),
        submit: Some(submit.to_owned()),
        cancel_uri: done,
        cancel_text: "Cancel".to_owned(),
        ..Dialog::default()
    };
    crate::workflow::dialog_in(state, viewer, request, resources, &dialog)
}

/// The page of the form of an item of `engine`, posting to `action`.
pub(super) async fn render<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    (engine, mode, kept): (&Engine, Option<Mode>, Kept<'_>),
    action: &str,
    shown: Shown<'_>,
) -> Result<Response, PageError> {
    let (application, mut crumbs) = chrome_and_crumbs(engine)?;
    let done = engine.configure_uri(mode);
    let (title, submit) = title_and_submit(&kept);
    if matches!(kept, Kept::Edit(_)) {
        crumbs.push(Crumb {
            name: "Edit Menu Item".to_owned(),
            href: Some(done.clone()),
            icon: None,
        });
        crumbs.push(Crumb {
            name: "Edit".to_owned(),
            href: None,
            icon: None,
        });
    } else {
        crumbs.push(Crumb {
            name: "Edit Menu Item".to_owned(),
            href: None,
            icon: None,
        });
    }
    let items = engine.load_items(state, Mode::Combined).await?;
    let mut resources = navigation_resources(Resources::new(0), engine, &items);
    let chrome = Chrome::load(state, viewer, headers).await?;
    let controls = controls(&shown, Some((submit, &done)));
    let mut form_box = ObjectBox::new();
    form_box.header = Some(Header::new(title.clone()));
    form_box.background = Some("phui-box-white-config".to_owned());
    form_box.validation_errors = shown
        .errors
        .into_iter()
        .flatten()
        .map(|(_, _, message)| message)
        .collect();
    let user_name = viewer.user.user_name.clone();
    let csrf = viewer.csrf_token.clone();
    let action = action.to_owned();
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
        title,
        application,
        crumb_actions: Vec::new(),
        crumbs,
        crumbs_border: true,
        nav: None,
        application_menu: Vec::new(),
        classes: Vec::new(),
    };
    let config = state.config();
    let html = chrome.render(&mut resources, config, &page, &body, headers)?;
    Ok(page::html_response(config, headers, state.now(), html))
}

/// The instructions of an item type (`PhabricatorInstructionsEditField`).
pub(super) fn instructions(menu_item_key: &str) -> Option<&'static str> {
    match menu_item_key {
        menu::DIVIDER => Some(super::forms::DIVIDER_INSTRUCTIONS),
        "motivator" => Some(super::forms::MOTIVATOR_INSTRUCTIONS),
        _ => None,
    }
}
