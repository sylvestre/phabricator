//! `PhabricatorEditEngine::buildEditResponse()` in the Phabricator style,
//! for the engines whose forms Rust draws with PHP's markup: the form in
//! a white box whose header is the title and, for configurable engines
//! (`isEngineConfigurable()`), the "Configure Form" menu, the validation
//! errors above the form (`setValidationException()`), under the
//! controller's crumbs, in a two column view without a page header.

use axum::http::HeaderMap;
use axum::response::Response;

use super::Resources;
use super::form::Control;
use super::page::{self, Application, Chrome};
use super::views::{Action, Button, Crumb, Header, Icon, ListItem, ObjectBox};
use crate::error::PageError;
use crate::state::WebState;
use crate::viewer::WebUser;

/// What the edit form shows.
pub(crate) struct EditPage {
    /// `getObjectEditTitleText()` or `getFormHeaderText()`: the box's
    /// header and the page's title.
    pub(crate) title: String,
    pub(crate) application: &'static Application,
    /// The resources the controller requires before the page is built
    /// (`diffusion-repository-css` for Diffusion's).
    pub(crate) required: &'static [&'static str],
    /// Every crumb, the application's first.
    pub(crate) crumbs: Vec<Crumb>,
    /// `buildApplicationMenu()`, for the mobile menu.
    pub(crate) application_menu: Vec<ListItem>,
    /// `buildEditFormActions()` of a configurable engine: the actions of
    /// the "Configure Form" menu.
    pub(crate) configure: Option<Vec<Action>>,
    /// The request's path, which the form posts to.
    pub(crate) action: String,
    /// `addContextParameter()`: the hidden inputs after `editEngine`.
    pub(crate) hidden: Vec<(&'static str, String)>,
    /// The fields' controls, then the submit control.
    pub(crate) controls: Vec<Control>,
    /// The messages of the validation exception.
    pub(crate) errors: Vec<String>,
}

/// The page of `edit`, as PHP renders it.
pub(crate) async fn render<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    edit: EditPage,
) -> Result<Response, PageError> {
    let EditPage {
        title,
        application,
        required,
        crumbs,
        application_menu,
        configure,
        action,
        hidden,
        controls,
        errors,
    } = edit;
    let chrome = Chrome::load(state, viewer, headers).await?;
    let mut resources = Resources::new(0);
    for resource in required {
        resources.require(resource);
    }
    let action_links = match configure {
        Some(actions) => vec![
            Button {
                text: Some("Configure Form".to_owned()),
                icon: Some(Icon::new("fa-gear")),
                ..Button::link("#")
            }
            .dropdown_menu(&mut resources, &actions),
        ],
        None => Vec::new(),
    };
    let mut form_box = ObjectBox::new();
    form_box.header = Some(Header {
        action_links,
        ..Header::new(title.clone())
    });
    form_box.background = Some("phui-box-white-config".to_owned());
    form_box.validation_errors = errors;
    let user_name = viewer.user.user_name.clone();
    let csrf = viewer.csrf_token.clone();
    form_box.children = Box::new(move |resources: &mut Resources| {
        let mut inputs = vec![("editEngine", "true")];
        inputs.extend(hidden.iter().map(|(key, value)| (*key, value.as_str())));
        super::form::form_view_with(
            resources,
            &csrf,
            &user_name,
            Some(&action),
            &inputs,
            &controls,
        )
    });
    let footer = form_box.render(&mut resources);
    let body = super::views::two_column_without_header(&mut resources, &footer);
    let page = page::Page {
        title,
        application,
        crumb_actions: Vec::new(),
        crumbs,
        crumbs_border: true,
        nav: None,
        application_menu,
        classes: Vec::new(),
    };
    let config = state.config();
    let html = chrome.render(&mut resources, config, &page, &body, headers)?;
    Ok(page::html_response(config, headers, state.now(), html))
}

/// A field's control with the short message of its validation error
/// (`setControlError()`), if it has one.
pub(crate) fn with_error(control: Control, short: Option<&str>) -> Control {
    match short {
        Some(short) => Control::Error(Box::new(control), short.to_owned()),
        None => control,
    }
}
