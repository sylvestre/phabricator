//! The pages of `PhabricatorAuthController`s in the Phabricator style:
//! PHP's markup for their dialogs and pages, for logged-in viewers (with
//! the full chrome) and logged-out ones (with the brand alone,
//! [`Chrome::logged_out()`]).

use std::fmt::Write as _;

use axum::http::HeaderMap;
use axum::response::Response;

use crate::error::PageError;
use crate::phui::Resources;
use crate::phui::page::{self, Application, Chrome};
use crate::phui::views::{Crumb, Dialog};
use crate::state::WebState;
use crate::viewer::WebUser;

/// `PhabricatorAuthApplication`: no title glyph, not searchable, no help
/// (`getHelpDocumentationArticles()` is empty on purpose).
pub(crate) const AUTH: Application = Application {
    class: "PhabricatorAuthApplication",
    name: "Auth",
    icon: "fa-key",
    glyph: "",
    searchable: false,
    help: &[],
};

/// Auth as the chrome of its dialogs' pages, whose titles name no
/// application.
pub(crate) const AUTH_DIALOG: Application = Application { name: "", ..AUTH };

/// `buildApplicationCrumbs()` of an auth controller: the application.
pub(crate) fn crumbs() -> Vec<Crumb> {
    vec![Crumb {
        name: AUTH.name.to_owned(),
        href: Some("/auth/".to_owned()),
        icon: Some(AUTH.icon.to_owned()),
    }]
}

/// An auth controller (`PhabricatorAuthController`), as its exceptions
/// show it: Auth's crumbs.
pub(crate) fn auth_controller() -> crate::error_pages::Controller {
    crate::error_pages::Controller {
        application: &AUTH_DIALOG,
        crumbs: crumbs(),
        required: &[],
        crumb_actions: Vec::new(),
        crumbs_border: false,
    }
}

/// A dialog of an auth controller answered outside a workflow, for a
/// logged-in viewer: the page `willSendResponse()` makes of it.
pub(crate) async fn user_dialog_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    dialog: &Dialog,
) -> Result<Response, PageError> {
    crate::revision_edit_page::application_dialog_page(
        state,
        viewer,
        headers,
        dialog,
        (&AUTH_DIALOG, crumbs()),
    )
    .await
}

/// What a page of a logged-out viewer is made of: its title, crumbs and
/// body.
pub(crate) struct LoggedOutPage {
    pub(crate) title: String,
    pub(crate) application: &'static Application,
    pub(crate) crumbs: Vec<Crumb>,
    pub(crate) crumbs_border: bool,
}

/// The login page of a logged-out viewer, whose body `body` renders in the
/// page's resources (before the chrome, as PHP renders the content
/// first). `csrf_token` is the visitor's.
pub(crate) async fn logged_out_page<S: WebState>(
    state: &S,
    headers: &HeaderMap,
    csrf_token: String,
    page: LoggedOutPage,
    body: impl FnOnce(&mut Resources) -> String,
) -> Result<String, PageError> {
    let chrome = Chrome::login_page(state, headers, csrf_token).await?;
    render_page(&chrome, state.config(), headers, page, body)
}

/// [`logged_out_page()`] with the chrome loaded already (before a write,
/// so that the page can't fail to render after it).
pub(crate) fn render_page(
    chrome: &Chrome,
    config: &phab_core::Config,
    headers: &HeaderMap,
    page: LoggedOutPage,
    body: impl FnOnce(&mut Resources) -> String,
) -> Result<String, PageError> {
    let mut resources = Resources::new(0);
    let body = body(&mut resources);
    let page = page::Page {
        title: page.title,
        application: page.application,
        crumb_actions: Vec::new(),
        crumbs: page.crumbs,
        crumbs_border: page.crumbs_border,
        nav: None,
        application_menu: Vec::new(),
        classes: Vec::new(),
    };
    chrome.render(&mut resources, config, &page, &body, headers)
}

/// `renderErrorPage()` of an auth controller: a page titled `title` with
/// an error `PHUIInfoView` of the messages (HTML), and no crumbs.
pub(crate) fn error_page(
    chrome: &Chrome,
    config: &phab_core::Config,
    headers: &HeaderMap,
    title: &str,
    messages: &[String],
) -> Result<String, PageError> {
    render_page(
        chrome,
        config,
        headers,
        LoggedOutPage {
            title: title.to_owned(),
            application: &AUTH,
            crumbs: Vec::new(),
            crumbs_border: false,
        },
        |resources| {
            let body = if let [only] = messages {
                only.clone()
            } else {
                let items: String = messages
                    .iter()
                    .flat_map(|message| ["<li>", message.as_str(), "</li>"])
                    .collect();
                format!("<ul class=\"phui-info-view-list\">{items}</ul>")
            };
            crate::phui::layout::info_view_icon(resources, "error", Some(title), Some(&body))
        },
    )
}

/// A dialog answered outside a workflow to a logged-out viewer
/// (`willSendResponse()`): the crumbs (Auth, then `short_title` or the
/// title) and the dialog as the page's content, with no page crumbs.
/// `csrf_token` is the visitor's.
pub(crate) fn logged_out_dialog_page(
    chrome: &Chrome,
    config: &phab_core::Config,
    headers: &HeaderMap,
    csrf_token: &str,
    dialog: &Dialog,
    short_title: Option<&str>,
) -> Result<String, PageError> {
    let mut crumbs = crumbs();
    crumbs.push(Crumb {
        name: short_title.unwrap_or(&dialog.title).to_owned(),
        href: None,
        icon: None,
    });
    render_page(
        chrome,
        config,
        headers,
        LoggedOutPage {
            title: dialog.title.clone(),
            application: &AUTH_DIALOG,
            crumbs: Vec::new(),
            crumbs_border: false,
        },
        |resources| {
            let rendered = dialog.render(resources, csrf_token);
            let crumbs = crate::phui::views::crumbs(resources, &[], &crumbs, false);
            format!("{crumbs}{rendered}")
        },
    )
}

/// A provider whose login form is a button (`isLoginFormAButton()`):
/// the GET form of `renderStandardLoginButton()`.
pub(crate) struct LoginButtonForm {
    /// "Log In or Register", "Log In", "Link External Account"...
    pub(crate) label: &'static str,
    /// `getProviderName()`, the button's subtext.
    pub(crate) provider_name: &'static str,
    /// The form's action: the authorization URI without its query.
    pub(crate) action: String,
    /// The query's parameters, as hidden inputs, in order.
    pub(crate) params: Vec<(String, String)>,
}

impl LoginButtonForm {
    /// The form, rendered as `phabricator_form()` renders it: the button
    /// (`PHUIButtonView`, big and grey, with the generic login sprite)
    /// and the hidden inputs.
    pub(crate) fn render(&self, resources: &mut Resources) -> String {
        use crate::diff_html::escape;
        resources.require("phui-button-css");
        resources.require("phui-button-simple-css");
        resources.require("phui-icon-view-css");
        resources.require("sprite-login-css");
        let meta = resources.add_metadata(serde_json::json!([]));
        let mut html = format!(
            "<form method=\"GET\" action=\"{}\"><button class=\"button button-grey big has-icon \
             has-text phui-button-default \"><span class=\"visual-only phui-icon-view \
             sprite-login login-Generic\" data-meta=\"{meta}\" aria-hidden=\"true\"></span>\
             <div class=\"phui-button-text\">{}<div class=\"phui-button-subtext\">{}</div></div>\
             </button>",
            escape(&self.action),
            escape(self.label),
            escape(self.provider_name),
        );
        for (name, value) in &self.params {
            let _ = write!(
                html,
                "<input type=\"hidden\" name=\"{}\" value=\"{}\" />",
                escape(name),
                escape(value)
            );
        }
        html.push_str("</form>");
        html
    }
}

/// The password provider's form (`renderPasswordLoginForm()`), on a GET.
pub(crate) struct PasswordDialog {
    pub(crate) submit_uri: String,
    /// `nonempty($request->getStr('username'), <the phusr cookie>)`.
    pub(crate) username: String,
    /// `shouldAllowRegistration()`: the "Register New Account" button.
    pub(crate) allows_registration: bool,
}

impl PasswordDialog {
    fn dialog(&self) -> Dialog {
        let username = self.username.clone();
        Dialog {
            title: "Log In".to_owned(),
            submit_uri: Some(self.submit_uri.clone()),
            submit: Some("Log In".to_owned()),
            cancel_uri: if self.allows_registration {
                "/auth/register/".to_owned()
            } else {
                String::new()
            },
            cancel_text: "Register New Account".to_owned(),
            footers: vec!["<a href=\"/login/email/\">Forgot your password?</a>".to_owned()],
            children: Some(crate::phui::views::LazyHtml(std::sync::Arc::new(
                move |resources| password_form(resources, &username),
            ))),
            ..Dialog::default()
        }
    }
}

/// The full width `PHUIFormLayoutView` of the password form: the
/// username (autofocused) and password controls.
fn password_form(resources: &mut Resources, username: &str) -> String {
    use crate::diff_html::escape;
    let user_id = resources.unique_id();
    let value = if username.is_empty() {
        String::new()
    } else {
        format!(" value=\"{}\"", escape(username))
    };
    let user = format!(
        "<div class=\"aphront-form-control grouped aphront-form-control-text\"><label \
         class=\"aphront-form-label\" for=\"{user_id}\">Username or Email</label><div \
         class=\"aphront-form-input\"><input type=\"text\" name=\"username\"{value} \
         id=\"{user_id}\" autofocus=\"autofocus\" /></div></div>"
    );
    let password_id = resources.unique_id();
    let password = format!(
        "<div class=\"aphront-form-control grouped aphront-form-control-password\"><label \
         class=\"aphront-form-label\" for=\"{password_id}\">Password</label><div \
         class=\"aphront-form-input\"><input type=\"password\" name=\"password\" \
         id=\"{password_id}\" /></div></div>"
    );
    format!("<div class=\"phui-form-view phui-form-full-width\">{user}{password}</div>")
}

/// The body of the login page (`PhabricatorAuthStartController`): the
/// forms which aren't buttons (the password dialog), then the buttons in
/// two columns, then the email login link when there is no password
/// provider. The buttons render first, as `phutil_tag()` renders them
/// while the controller builds the page.
pub(crate) fn login_body(
    resources: &mut Resources,
    csrf_token: &str,
    password: Option<&PasswordDialog>,
    buttons: &[LoginButtonForm],
) -> String {
    let mut rendered: Vec<Option<String>> = Vec::new();
    for button in buttons {
        // `PhabricatorBMOAuthProvider::renderLoginForm()`.
        resources.require("bmo-auth-css");
        resources.require("bmo-auth-js");
        rendered.push(Some(format!(
            "<div class=\"phabricator-login-button mmb\">{}</div>",
            button.render(resources)
        )));
    }
    let buttons_html = if rendered.is_empty() {
        String::new()
    } else {
        resources.require("auth-css");
        if rendered.len() == 1 {
            rendered.push(None);
        }
        let per_column = rendered.len().div_ceil(2);
        let columns: Vec<String> = rendered
            .chunks(per_column)
            .map(|column| column.iter().flatten().cloned().collect())
            .collect();
        format!(
            "<div class=\"phabricator-login-buttons\">{}</div>",
            multi_column_fluid(resources, &columns)
        )
    };
    let dialog = password.map(|password| password.dialog().render(resources, csrf_token));
    let email_login = if password.is_none() {
        "<div class=\"auth-custom-message\">Trouble logging in? <a href=\"/login/email/\">Send \
         a login link to your email address.</a></div>"
    } else {
        ""
    };
    format!("{}{buttons_html}{email_login}", dialog.unwrap_or_default())
}

/// `AphrontMultiColumnView` with a fluid layout.
fn multi_column_fluid(resources: &mut Resources, columns: &[String]) -> String {
    resources.require("aphront-multi-column-view-css");
    let count = columns.len();
    let mut inner = String::new();
    for (index, column) in columns.iter().enumerate() {
        let last = index + 1 == count;
        let (outer, column_class) = if last {
            (
                "aphront-multi-column-column-outer aphront-multi-colum-column-outer-last",
                "aphront-multi-column-column aphront-multi-column-column-last",
            )
        } else {
            (
                "aphront-multi-column-column-outer",
                "aphront-multi-column-column",
            )
        };
        let _ = write!(
            inner,
            "<div class=\"{outer}\"><div class=\"{column_class}\">{column}</div></div>"
        );
    }
    format!(
        "<div class=\"aphront-multi-column-view\" data-sigil=\"aphront-multi-column-view\"><div \
         class=\"aphront-multi-column-outer aphront-multi-column-fluid\"><div \
         class=\"aphront-multi-column-inner grouped aphront-multi-column-{count}-up\">{inner}</div>\
         </div></div>"
    )
}

/// A page of an auth controller (`newPage()`) for a logged-in viewer,
/// with the full chrome, loaded before anything is written.
pub(crate) async fn user_chrome<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
) -> Result<Chrome, PageError> {
    Chrome::load(state, viewer, headers).await
}
