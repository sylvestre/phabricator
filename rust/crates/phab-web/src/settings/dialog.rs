//! The dialogs of the settings actions, as PHP renders `newDialog()`
//! outside a workflow (a page with the form), and the high security
//! prompt they go through
//! (`PhabricatorAuthSessionEngine::requireHighSecuritySession()` and
//! `PhabricatorHighSecurityRequestExceptionHandler`).

use askama::Template;
use axum::http::StatusCode;
use axum::response::Response;
use phab_auth::Outcome;
use phab_auth::mfa::{self, FactorState, HighSecurity, HisecRequest, Mode, Planned};

use crate::diff_html::escape;
use crate::error::PageError;
use crate::login::request::LoginRequest;
use crate::response;
use crate::shell::Shell;
use crate::state::WebState;
use crate::viewer::WebUser;

/// A paragraph, with an optional part in bold and the text after it.
pub(crate) struct Paragraph {
    pub(super) text: String,
    pub(super) strong: Option<String>,
    pub(super) tail: String,
    /// `appendChild()` of the text, not `appendParagraph()`: no `<p>` in
    /// PHP's markup.
    pub(super) child: bool,
}

impl Paragraph {
    pub(super) fn plain(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            strong: None,
            tail: String::new(),
            child: false,
        }
    }

    pub(super) fn bold(text: impl Into<String>, strong: impl Into<String>, tail: &str) -> Self {
        Self {
            text: text.into(),
            strong: Some(strong.into()),
            tail: tail.to_owned(),
            child: false,
        }
    }

    /// The paragraph's HTML, as PHP renders it: `<p>` for
    /// `appendParagraph()`, the text alone for `appendChild()`.
    fn phabricator_html(&self) -> String {
        let mut html = escape(&self.text);
        if let Some(strong) = &self.strong {
            html.push_str("<strong>");
            html.push_str(&escape(strong));
            html.push_str("</strong>");
            html.push_str(&escape(&self.tail));
        }
        if self.child {
            html
        } else {
            format!("<p class=\"aphront-dialog-view-paragraph\">{html}</p>")
        }
    }
}

/// The text field of a dialog.
pub(crate) struct TextField {
    pub(super) label: &'static str,
    pub(super) name: &'static str,
    pub(super) value: String,
    pub(super) error: Option<&'static str>,
    pub(super) read_only: bool,
}

/// A factor of the high security prompt.
pub(crate) struct FactorView {
    factor_name: String,
    input: Option<FactorInput>,
    wait: Option<String>,
    answered: bool,
}

/// The code a factor asks for.
pub(crate) struct FactorInput {
    name: String,
    value: String,
    error: Option<&'static str>,
}

/// The fields of the high security prompt (`renderHighSecurityForm()`).
pub(crate) struct HisecView {
    factors: Vec<FactorView>,
    answered_tokens: Option<String>,
}

#[derive(Template)]
#[template(path = "settings_dialog.html")]
pub(crate) struct DialogPage {
    shell: Shell,
    title: String,
    notice: Option<&'static str>,
    errors: Vec<String>,
    paragraphs: Vec<Paragraph>,
    field: Option<TextField>,
    hisec: Option<HisecView>,
    after: Vec<&'static str>,
    action: String,
    hidden: Vec<(String, String)>,
    submit: Option<&'static str>,
    cancel: Option<(String, &'static str)>,
}

/// A dialog to fill before [`Dialog::render()`].
pub(crate) struct Dialog {
    pub(super) title: String,
    pub(super) notice: Option<&'static str>,
    pub(super) errors: Vec<String>,
    pub(super) paragraphs: Vec<Paragraph>,
    pub(super) field: Option<TextField>,
    hisec: Option<HisecView>,
    pub(super) after: Vec<&'static str>,
    /// Where the form posts; the request's path by default.
    pub(super) action: Option<String>,
    pub(super) hidden: Vec<(String, String)>,
    pub(super) submit: Option<&'static str>,
    pub(super) cancel: Option<(String, &'static str)>,
    /// `setShortTitle()`: the crumb of PHP's page.
    short_title: Option<&'static str>,
    /// An `AphrontDialogView` made without `newDialog()`: no submit URI.
    bare: bool,
}

impl Dialog {
    pub(super) fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            notice: None,
            errors: Vec::new(),
            paragraphs: Vec::new(),
            field: None,
            hisec: None,
            after: Vec::new(),
            action: None,
            hidden: Vec::new(),
            submit: None,
            cancel: None,
            short_title: None,
            bare: false,
        }
    }

    /// `appendChild()` of a text, which PHP's markup doesn't wrap in a
    /// paragraph.
    pub(super) fn child(mut self, text: impl Into<String>) -> Self {
        let mut paragraph = Paragraph::plain(text);
        paragraph.child = true;
        self.paragraphs.push(paragraph);
        self
    }

    /// `setShortTitle()`.
    pub(super) fn short_title(mut self, short_title: &'static str) -> Self {
        self.short_title = Some(short_title);
        self
    }

    /// A dialog made with `new AphrontDialogView()`, not `newDialog()`:
    /// its form has no action.
    pub(super) fn bare(mut self) -> Self {
        self.bare = true;
        self
    }

    /// [`Self::render()`], in the Phabricator style as the page of
    /// `controller` (`willSendResponse()`: its crumbs, then the dialog's
    /// short title or title), when the dialog has what PHP's
    /// `AphrontDialogView` shows here: paragraphs, hidden inputs and
    /// buttons, or the errors and the text field of a refused post (a
    /// `PHUIInfoView` and a `PHUIFormLayoutView` appended as children).
    /// The others keep the modern page, which goes to PHP.
    pub(super) async fn render_in<S: WebState>(
        self,
        state: &S,
        viewer: &WebUser,
        request: LoginRequest,
        controller: impl FnOnce() -> crate::error_pages::Controller,
    ) -> Result<Response, PageError> {
        let drawn = crate::style::Style::from_headers(request.headers())
            == crate::style::Style::Phabricator
            && self.notice.is_none()
            && (self.errors.is_empty() && self.field.is_none()
                || !self.errors.is_empty()
                    && self.paragraphs.is_empty()
                    && self
                        .field
                        .as_ref()
                        .is_some_and(|field| field.error.is_some() && !field.read_only))
            && self.hisec.is_none()
            && self.after.is_empty()
            && crate::phui::page::unsupported_request(request.uri.query()).is_none();
        if !drawn {
            return Ok(self.render(state, viewer, request));
        }
        let controller = controller();
        let paragraphs: String = self
            .paragraphs
            .iter()
            .map(Paragraph::phabricator_html)
            .collect();
        let errors = self.errors;
        let field = self.field.map(|field| {
            crate::phui::edit_page::with_error(
                crate::phui::form::Control::EditText {
                    label: field.label.to_owned(),
                    name: field.name.to_owned(),
                    value: Some(field.value),
                    required: false,
                    caption: None,
                },
                field.error,
            )
        });
        let user_name = viewer.user.user_name.clone();
        let children = move |resources: &mut crate::phui::Resources| {
            let mut html = paragraphs.clone();
            if !errors.is_empty() {
                html.push_str(&crate::phui::layout::info_errors(resources, &errors));
            }
            if let Some(field) = &field {
                html.push_str(&crate::phui::form::layout_view(
                    resources,
                    &user_name,
                    std::slice::from_ref(field),
                ));
            }
            html
        };
        let (cancel_uri, cancel_text) = self
            .cancel
            .map(|(uri, text)| (uri, text.to_owned()))
            .unwrap_or_default();
        let submit_uri = if self.bare {
            None
        } else {
            Some(self.action.unwrap_or_else(|| request.uri.path().to_owned()))
        };
        let dialog = crate::phui::views::Dialog {
            title: self.title,
            submit_uri,
            hidden: self
                .hidden
                .into_iter()
                .map(|(name, value)| (name, Some(value)))
                .collect(),
            children: Some(crate::phui::views::LazyHtml(std::sync::Arc::new(children))),
            submit: self.submit.map(str::to_owned),
            cancel_uri,
            cancel_text,
            short_title: self.short_title.map(str::to_owned),
            ..crate::phui::views::Dialog::default()
        };
        let mut resources = crate::phui::Resources::new(0);
        for name in controller.required {
            resources.require(name);
        }
        let response = crate::revision_edit_page::application_dialog_page_in(
            state,
            viewer,
            request.headers(),
            (resources, &dialog),
            (controller.application, controller.crumbs),
            None,
        )
        .await?;
        Ok(request.finish(response))
    }

    pub(super) fn paragraph(mut self, text: impl Into<String>) -> Self {
        self.paragraphs.push(Paragraph::plain(text));
        self
    }

    pub(super) fn hidden(mut self, name: &str, value: impl Into<String>) -> Self {
        self.hidden.push((name.to_owned(), value.into()));
        self
    }

    pub(super) fn submit(mut self, label: &'static str) -> Self {
        self.submit = Some(label);
        self
    }

    /// `addCancelButton()`, labelled "Cancel" by default.
    pub(super) fn cancel(mut self, uri: impl Into<String>, label: &'static str) -> Self {
        self.cancel = Some((uri.into(), label));
        self
    }

    /// The page, with the cookies the request set.
    pub(super) fn render<S: WebState>(
        self,
        state: &S,
        viewer: &WebUser,
        request: LoginRequest,
    ) -> Response {
        let current = request
            .uri
            .path_and_query()
            .map_or("/", |path| path.as_str())
            .to_owned();
        let page = DialogPage {
            shell: Shell::for_user(state.config(), viewer, &self.title, &current),
            title: self.title,
            notice: self.notice,
            errors: self.errors,
            paragraphs: self.paragraphs,
            field: self.field,
            hisec: self.hisec,
            after: self.after,
            action: self.action.unwrap_or_else(|| request.uri.path().to_owned()),
            hidden: self.hidden,
            submit: self.submit,
            cancel: self.cancel,
        };
        request.finish(response::render(StatusCode::OK, &page))
    }
}

/// `isFormPost()`: a post of a form, not of the high security prompt,
/// with a valid CSRF token. PHP throws on a bad token: Rust leaves the
/// request to PHP.
pub(super) fn is_form_post<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
) -> Result<bool, PageError> {
    if !(request.is_post() && request.exists("__form__") && !request.exists("__hisec__")) {
        return Ok(false);
    }
    require_csrf(state, viewer, request)?;
    Ok(true)
}

/// `isDialogFormPost()`: [`is_form_post()`] with `__dialog__`.
pub(super) fn is_dialog_form_post<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
) -> Result<bool, PageError> {
    Ok(is_form_post(state, viewer, request)?
        && request
            .str("__dialog__")
            .is_some_and(phab_core::php::is_truthy_str))
}

/// `validateCSRF()`: PHP's exception for an invalid token, whose page
/// the callers which know their controller draw ([`in_controller()`]).
fn require_csrf<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
) -> Result<(), PageError> {
    crate::workflow::validate_csrf(state, viewer, request)
}

/// `result`, an invalid CSRF token being the exception of `controller`.
pub(crate) fn in_controller<T>(
    result: Result<T, PageError>,
    controller: impl FnOnce() -> crate::error_pages::Controller,
) -> Result<T, PageError> {
    match result {
        Err(PageError::InvalidCsrf(None)) => {
            Err(PageError::InvalidCsrf(Some(Box::new(controller()))))
        }
        other => other,
    }
}

/// The checks every action makes before writing: PHP writes nothing on
/// read-only installs.
pub(super) fn require_writable<S: WebState>(state: &S) -> Result<(), PageError> {
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writing on a read-only install"));
    }
    Ok(())
}

/// What `requireHighSecuritySession()` would do, which writes nothing:
/// let the request through ([`Planned::Token`]: the session is in high
/// security, or the user has no factor), or challenge the user.
async fn plan_high_security<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
) -> Result<Planned, PageError> {
    let found = viewer.session_user();
    let field = |name: &str| request.str(name).map(str::to_owned);
    let hisec_request = HisecRequest {
        is_post: request.is_post(),
        is_hisec_form: request.exists("__hisec__"),
        field: &field,
    };
    let mode = Mode {
        upgrade_session: true,
        jump_into_hisec: false,
        workflow_key: mfa::LEGACY_WORKFLOW,
    };
    match mfa::plan(state.database(), &found, &hisec_request, mode, state.now()).await? {
        Outcome::Done(planned) => Ok(planned),
        Outcome::Unsupported(reason) => Err(PageError::Fallback(reason)),
    }
}

/// `requireHighSecuritySession()` of the pages which only go on when it
/// lets them through: the prompt, and what it writes, are left to PHP
/// (`421`), before anything is written.
pub(crate) async fn require_granted_high_security<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
) -> Result<(), PageError> {
    match plan_high_security(state, viewer, request).await? {
        Planned::Token => Ok(()),
        Planned::Challenge(_) => Err(PageError::Fallback("the high security prompt")),
    }
}

/// `requireHighSecurityToken()` with `setWorkflowKey(workflow_key)`, for
/// the pages which only go on when it lets them through (the session is
/// in high security, or the user has no factor): the prompt, and what it
/// writes, are left to PHP (`421`), before anything is written.
pub(crate) async fn require_granted_high_security_token<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
    workflow_key: &str,
) -> Result<(), PageError> {
    let found = viewer.session_user();
    let field = |name: &str| request.str(name).map(str::to_owned);
    let hisec_request = HisecRequest {
        is_post: request.is_post(),
        is_hisec_form: request.exists("__hisec__"),
        field: &field,
    };
    let mode = Mode {
        upgrade_session: false,
        jump_into_hisec: false,
        workflow_key,
    };
    match mfa::plan(state.database(), &found, &hisec_request, mode, state.now()).await? {
        Outcome::Done(Planned::Token) => Ok(()),
        Outcome::Done(Planned::Challenge(_)) => {
            Err(PageError::Fallback("the high security prompt"))
        }
        Outcome::Unsupported(reason) => Err(PageError::Fallback(reason)),
    }
}

/// `validateCSRF()` of a post whose page writes without checking, as
/// PHP does, whatever the token: Rust only answers those with a valid
/// one, and leaves the others to PHP.
pub(crate) fn require_valid_csrf<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
) -> Result<(), PageError> {
    require_csrf(state, viewer, request)
}

/// What [`require_high_security()`] ends with.
pub(super) enum Hisec {
    /// The session is in high security, or needs no factor: the action
    /// goes on with the request.
    Granted(Box<LoginRequest>),
    /// The prompt, to answer with.
    Prompt(Response),
}

/// `requireHighSecuritySession($viewer, $request, $cancel_uri)`, with the
/// TOTP factors of the Rust engine: users with other factors, rate limits
/// and the other exception pages of PHP are left to PHP before anything
/// is written. Call it after every check which could leave the request
/// to PHP: what it writes (challenges, the session's high security) is
/// not undone.
pub(super) async fn require_high_security<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: LoginRequest,
    cancel_uri: &str,
) -> Result<Hisec, PageError> {
    let now = state.now();
    // A session in high security, or a user without factors, gets its
    // token without the CSRF check (`newHighSecurityToken()`): the
    // callers check it (`isFormPost()`) before writing.
    let plan = match plan_high_security(state, viewer, &request).await? {
        Planned::Token => return Ok(Hisec::Granted(Box::new(request))),
        Planned::Challenge(plan) => plan,
    };
    // PHP checks the token after issuing the challenges: left to PHP,
    // before anything is written.
    if request.is_post() && !crate::workflow::has_valid_csrf(state, viewer, &request)? {
        return Err(PageError::Fallback("an invalid CSRF token"));
    }
    require_writable(state)?;
    let info = request.info(state.hostname().unwrap_or_default());
    let (factors, answered) = match mfa::execute(state.database(), *plan, now, &info).await? {
        HighSecurity::Token => return Ok(Hisec::Granted(Box::new(request))),
        HighSecurity::Prompt { factors, answered } => (factors, answered),
    };
    let is_wait = factors
        .iter()
        .any(|factor| matches!(factor.state, FactorState::Wait(_)));
    let is_continue = factors
        .iter()
        .any(|factor| factor.state == FactorState::Answered);
    let submit = if is_wait {
        "Wait Patiently"
    } else if is_continue {
        "Continue"
    } else {
        "Enter High Security"
    };
    let factors = factors
        .into_iter()
        .map(|prompt| {
            let name = prompt.factor.response_field();
            let mut view = FactorView {
                factor_name: prompt.factor.name.clone(),
                input: None,
                wait: None,
                answered: false,
            };
            match prompt.state {
                FactorState::Empty => {
                    view.input = Some(FactorInput {
                        name,
                        value: String::new(),
                        error: None,
                    });
                }
                FactorState::Rejected { value, error } => {
                    view.input = Some(FactorInput {
                        name,
                        value,
                        error: Some(error),
                    });
                }
                FactorState::Wait(reason) => view.wait = Some(reason),
                FactorState::Answered => view.answered = true,
            }
            view
        })
        .collect();
    let mut dialog = Dialog::new("Enter High Security");
    dialog.notice = Some("You are taking an action which requires you to enter high security.");
    dialog.paragraphs.push(Paragraph::plain(
        "To enter high security mode, confirm your credentials:",
    ));
    dialog.hisec = Some(HisecView {
        factors,
        answered_tokens: (!answered.is_empty()).then(|| answered.expose().to_owned()),
    });
    dialog.after.push(
        "Your account will remain in high security mode for a short period of time. When you \
         are finished taking sensitive actions, you should leave high security.",
    );
    // `getPassthroughRequestParameters()`: the request's own fields.
    dialog.hidden = request.passthrough_parameters();
    dialog.submit = Some(submit);
    dialog.cancel = Some((cancel_uri.to_owned(), "Cancel"));
    Ok(Hisec::Prompt(dialog.render(state, viewer, request)))
}
