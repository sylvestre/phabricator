//! The forms and dialogs of the saved queries ([`crate::saved_queries`])
//! in PHP's markup: the "Save Query" and "Edit Saved Query" pages of
//! `PhabricatorSearchEditController` in the Phabricator style, and the
//! dialogs of `PhabricatorSearchDeleteController` and
//! `PhabricatorSearchDefaultController`, as pages in the Phabricator style
//! (`PhabricatorController::willSendResponse()`, under the Search crumb)
//! or as PHP's JSON to the workflow requests of the query management
//! pages' links (`JX.Workflow`, [`crate::workflow`]).

use std::sync::Arc;

use axum::http::HeaderMap;
use axum::response::Response;

use crate::diff_html::escape;
use crate::error::PageError;
use crate::login::request::LoginRequest;
use crate::phui::Resources;
use crate::phui::form::{self, CheckboxLabel, Control};
use crate::phui::page::{self, Application, Chrome};
use crate::phui::views::{Crumb, Dialog, Header, LazyHtml, ObjectBox};
use crate::state::WebState;
use crate::style::Style;
use crate::system::fulltext::SEARCH;
use crate::viewer::WebUser;
use crate::workflow;

/// Search as the chrome of its dialogs' pages, whose titles name no
/// application.
const SEARCH_DIALOG: Application = Application { name: "", ..SEARCH };

/// `buildApplicationCrumbs()` of a search controller: the application.
fn crumbs() -> Vec<Crumb> {
    vec![Crumb {
        name: SEARCH.name.to_owned(),
        href: Some("/search/".to_owned()),
        icon: Some(SEARCH.icon.to_owned()),
    }]
}

/// A search controller, which raises the policy exceptions of named
/// queries.
pub(crate) fn controller() -> crate::error_pages::Controller {
    crate::error_pages::Controller::new(&SEARCH_DIALOG, "/search/")
}

/// Whether the request is answered with PHP's markup: a workflow
/// request, or a viewer in the Phabricator style.
pub(crate) fn is_php_markup(request: &LoginRequest) -> bool {
    workflow::is_workflow(request) || Style::from_headers(request.headers()) == Style::Phabricator
}

/// A dialog whose body is `text` (`appendChild()` of a string), with a
/// submit and a cancel button; `submit_uri` is `newDialog()`'s (the
/// request's path), none for a bare `AphrontDialogView`.
pub(crate) fn text_dialog(
    title: &str,
    text: &str,
    submit: &str,
    submit_uri: Option<String>,
    cancel_uri: String,
) -> Dialog {
    let html = escape(text);
    Dialog {
        title: title.to_owned(),
        submit_uri,
        children: Some(LazyHtml(Arc::new(move |_| html.clone()))),
        submit: Some(submit.to_owned()),
        cancel_uri,
        cancel_text: "Cancel".to_owned(),
        ..Dialog::default()
    }
}

/// Answers with `dialog` in PHP's markup ([`is_php_markup()`]): the
/// standalone dialog's JSON to a workflow request, its page otherwise.
pub(crate) async fn answer<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
    dialog: &Dialog,
) -> Result<Response, PageError> {
    if workflow::is_workflow(request) {
        return workflow::dialog(state, viewer, request, dialog).await;
    }
    crate::revision_edit_page::application_dialog_page(
        state,
        viewer,
        request.headers(),
        dialog,
        (&SEARCH_DIALOG, crumbs()),
    )
    .await
}

/// `isFormPost()` of a request answered in PHP's markup: a workflow
/// request writes when it submits the dialog's form (everything its
/// answer needs checked first); a page's post must be a form post with a
/// valid CSRF token (the others go to PHP).
pub(crate) async fn is_form_post<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
) -> Result<bool, PageError> {
    crate::project_edit_page::is_form_post(state, viewer, request).await
}

/// `isDialogFormPost()`: [`is_form_post()`] with a `__dialog__`.
pub(crate) async fn is_dialog_form_post<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
) -> Result<bool, PageError> {
    if matches!(request.str("__dialog__"), None | Some("" | "0")) {
        // A form post without it shows the dialog once `isFormPost()`
        // checked its CSRF token.
        if workflow::is_form_post(request) {
            if workflow::is_workflow(request) {
                return Err(PageError::Fallback("workflow form posts without a dialog"));
            }
            crate::web_edit::check_form_post(state, viewer, request)?;
        }
        return Ok(false);
    }
    is_form_post(state, viewer, request).await
}

/// The `AphrontRedirectResponse` to `path` after a write: PHP's JSON to a
/// workflow request.
pub(crate) async fn redirect<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
    path: &str,
) -> Result<Response, PageError> {
    crate::project_edit_page::redirect(state, viewer, request, path).await
}

/// The answer to a workflow request which ends in an error (a 404, a
/// policy exception): PHP's JSON, which Rust doesn't draw.
pub(crate) fn workflow_result(
    request: &LoginRequest,
    result: Result<Response, PageError>,
) -> Result<Response, PageError> {
    crate::project_edit_page::workflow_result(request, result)
}

/// What the edit form shows.
pub(crate) struct EditForm<'a> {
    /// "Save Query" or "Edit Saved Query".
    pub(crate) title: &'static str,
    /// `fa-search` or `fa-pencil`.
    pub(crate) icon: &'static str,
    /// The saved query's name, none for a new one.
    pub(crate) name: Option<&'a str>,
    /// Whether the "global" box shows (administrators saving a query).
    pub(crate) can_global: bool,
    pub(crate) cancel_uri: String,
    /// Whether a post gave no name: PHP's error, and "Required" on the
    /// name.
    pub(crate) unnamed: bool,
    /// Whether the "global" box is checked (as posted).
    pub(crate) global: bool,
}

/// The page of `PhabricatorSearchEditController` for a `GET` or a post
/// without a name, in the Phabricator style.
pub(crate) async fn edit_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    edit: EditForm<'_>,
) -> Result<Response, PageError> {
    let chrome = Chrome::load(state, viewer, headers).await?;
    let mut resources = Resources::new(0);
    let name = Control::EditText {
        label: "Query Name".to_owned(),
        name: "name".to_owned(),
        value: edit.name.map(str::to_owned),
        // `$e_name = true` until a post names the query.
        required: !edit.unnamed,
        caption: None,
    };
    let mut controls = vec![if edit.unnamed {
        Control::Error(Box::new(name), "Required".to_owned())
    } else {
        name
    }];
    if edit.can_global {
        controls.push(Control::NamedCheckboxes {
            label: String::new(),
            boxes: vec![(
                "global".to_owned(),
                "1".to_owned(),
                CheckboxLabel::Text(
                    "Save this query as a global query, making it visible to all users.".to_owned(),
                ),
                edit.global,
            )],
        });
    }
    controls.push(Control::SubmitCancel {
        value: "Save Query".to_owned(),
        cancel_uri: edit.cancel_uri,
    });
    let csrf_token = viewer.csrf_token.clone();
    let user_name = viewer.user.user_name.clone();
    let mut object_box = ObjectBox::new();
    object_box.header_text = Some("Query".to_owned());
    object_box.background = Some("phui-box-blue-property".to_owned());
    if edit.unnamed {
        // `setFormErrors()` without a title.
        object_box.validation_errors = vec!["You must name the query.".to_owned()];
    }
    object_box.children = Box::new(move |resources: &mut Resources| {
        form::form_view_with(resources, &csrf_token, &user_name, None, &[], &controls)
    });
    // `PHUITwoColumnView` renders its footer, then its header.
    let footer = object_box.render(&mut resources);
    let header = Header {
        icon: Some(edit.icon.to_owned()),
        ..Header::new(edit.title)
    }
    .render(&mut resources);
    let body = crate::phui::views::two_column_footer(&mut resources, &header, &footer);
    let mut page_crumbs = crumbs();
    page_crumbs.push(Crumb {
        name: edit.title.to_owned(),
        href: None,
        icon: None,
    });
    let page = page::Page {
        title: edit.title.to_owned(),
        application: &SEARCH,
        crumb_actions: Vec::new(),
        crumbs: page_crumbs,
        crumbs_border: true,
        nav: None,
        application_menu: Vec::new(),
        classes: Vec::new(),
    };
    let html = chrome.render(&mut resources, state.config(), &page, &body, headers)?;
    Ok(page::html_response(
        state.config(),
        headers,
        state.now(),
        html,
    ))
}
