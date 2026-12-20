//! A dialog of PHP's (`AphrontDialogView`) as a page of the modern style:
//! its title, paragraphs and list, and the form of its buttons, which
//! posts the dialog's hidden inputs with the viewer's CSRF token. The
//! texts are escaped by the template; the handlers make the same checks
//! as for the Phabricator style's dialog, which only the markup differs
//! from.

use askama::Template;
use axum::http::Uri;
use axum::response::{IntoResponse, Response};

use crate::response::Page;
use crate::shell::Shell;
use crate::state::WebState;
use crate::viewer::WebUser;

/// An input of a dialog's form: a select of `options` (value, label),
/// or a text input without them.
pub(crate) struct DialogField {
    pub(crate) label: String,
    pub(crate) name: String,
    pub(crate) value: String,
    pub(crate) options: Vec<(String, String)>,
}

#[derive(Template)]
#[template(path = "modern_dialog.html")]
pub(crate) struct ModernDialog {
    shell: Shell,
    title: String,
    /// The paragraphs before the list, the list's items, the paragraphs
    /// after it.
    paragraphs: Vec<String>,
    items: Vec<String>,
    tail: Vec<String>,
    action: String,
    hidden: Vec<(String, String)>,
    fields: Vec<DialogField>,
    submit: Option<String>,
    cancel: String,
    cancel_text: String,
}

impl ModernDialog {
    /// A dialog titled `title` on the page of `uri`, posting back to it,
    /// closed by `cancel`.
    pub(crate) fn new<S: WebState>(
        state: &S,
        viewer: &WebUser,
        uri: &Uri,
        title: String,
        cancel: String,
    ) -> Self {
        let current = uri.path_and_query().map_or("/", |path| path.as_str());
        Self {
            shell: Shell::for_user(state.config(), viewer, &title, current),
            title,
            paragraphs: Vec::new(),
            items: Vec::new(),
            tail: Vec::new(),
            action: current.to_owned(),
            hidden: Vec::new(),
            fields: Vec::new(),
            submit: None,
            cancel,
            cancel_text: "Cancel".to_owned(),
        }
    }

    pub(crate) fn paragraph(mut self, text: impl Into<String>) -> Self {
        self.paragraphs.push(text.into());
        self
    }

    pub(crate) fn items(mut self, items: Vec<String>) -> Self {
        self.items = items;
        self
    }

    pub(crate) fn tail(mut self, text: impl Into<String>) -> Self {
        self.tail.push(text.into());
        self
    }

    pub(crate) fn hidden(mut self, hidden: Vec<(String, String)>) -> Self {
        self.hidden = hidden;
        self
    }

    pub(crate) fn submit(mut self, text: impl Into<String>) -> Self {
        self.submit = Some(text.into());
        self
    }

    pub(crate) fn field(mut self, field: DialogField) -> Self {
        self.fields.push(field);
        self
    }

    pub(crate) fn action(mut self, action: impl Into<String>) -> Self {
        self.action = action.into();
        self
    }

    /// The page, `200 OK` as PHP's dialog.
    pub(crate) fn response(self) -> Response {
        Page(self).into_response()
    }
}
