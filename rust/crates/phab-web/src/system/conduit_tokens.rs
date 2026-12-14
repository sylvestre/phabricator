//! The pages of `arc install-certificate`, in the Phabricator style:
//! `/conduit/token/` (`PhabricatorConduitTokenController`), which saves a
//! new certificate token for the viewer and shows it, and
//! `/conduit/login/` (`PhabricatorConduitTokenHandshakeController`),
//! which saves a command line API token and shows it in the "Grant
//! Account Access" dialog. Both write on every request, `GET` included,
//! as PHP does (its unguarded writes), once high security lets them
//! through.
//!
//! Rust answers only when nothing can stop it after it has written: the
//! page renders first, with a placeholder where the token goes, then the
//! token is saved and put in its place. Left to PHP (`421`), before
//! anything is written: the modern style, Ajax and workflow requests,
//! the high security prompt (and what it writes), posts without a valid
//! CSRF token (PHP writes whatever the token), read-only installs, and
//! instructions PHP hasn't cached yet (the first request after a deploy).

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Method, Uri};
use axum::response::Response;
use phab_auth::conduit_token;

use super::phabricator_lists::{CONDUIT, CONDUIT_ENGINE};
use crate::error::PageError;
use crate::login::request::LoginRequest;
use crate::phui::Resources;
use crate::phui::form::{self, Control};
use crate::phui::page::{self, Chrome};
use crate::phui::views::{Crumb, Dialog, Header, LazyHtml, ObjectBox};
use crate::settings::dialog;
use crate::state::WebState;
use crate::style::Style;
use crate::viewer::WebUser;

/// What stands for the token until it is saved: the page renders before
/// anything is written. Tokens are lowercase letters and digits, which
/// HTML leaves as they are.
const TOKEN_PLACEHOLDER: &str = "PHAB-RUST-TOKEN-PLACEHOLDER";

/// `PhabricatorConduitApplication`, as the chrome of its dialogs' pages:
/// no name in the title, its help in the main menu.
const CONDUIT_DIALOG: page::Application = page::Application {
    name: "",
    glyph: "",
    ..CONDUIT
};

/// The fields of requests PHP answers otherwise: Quicksand, Ajax and
/// workflow requests, printable and aural pages, the high security form.
const UNSUPPORTED_FIELDS: &[&str] = &[
    "__quicksand__",
    "__ajax__",
    "__wflow__",
    "__metablock__",
    "__print__",
    "__aural__",
    "__hisec__",
    "__dialog__",
];

/// The checks of both pages, before anything renders: the style, the
/// request, the application, the install and high security.
async fn begin<S: WebState>(
    state: &S,
    viewer: &WebUser,
    style: Style,
    request: &LoginRequest,
) -> Result<(), PageError> {
    if style != Style::Phabricator {
        return Err(PageError::Fallback("the modern style"));
    }
    viewer
        .require_application(state, super::conduit::APPLICATION)
        .await?;
    if UNSUPPORTED_FIELDS.iter().any(|field| request.exists(field)) {
        return Err(PageError::Fallback(
            "Ajax, workflow and high security requests",
        ));
    }
    if request.is_post() {
        // PHP doesn't check the token: Rust leaves the others to PHP.
        dialog::require_valid_csrf(state, viewer, request)?;
    }
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writing on a read-only install"));
    }
    dialog::require_granted_high_security(state, viewer, request).await
}

/// `GET|POST /conduit/token/`: a new certificate token, on its page.
pub(crate) async fn certificate<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    style: Style,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    let request = LoginRequest::new(method, uri, headers.clone(), &body);
    begin(state, &viewer, style, &request).await?;
    let html = certificate_page(state, &viewer, &headers).await?;
    let token =
        conduit_token::replace_certificate_token(state.database(), &viewer.user.phid, state.now())
            .await?;
    let html = html.replacen(TOKEN_PLACEHOLDER, token.expose(), 1);
    Ok(page::html_response(
        state.config(),
        &headers,
        state.now(),
        html,
    ))
}

/// The page of `/conduit/token/`, the token's placeholder in its text
/// area.
async fn certificate_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
) -> Result<String, PageError> {
    let chrome = Chrome::load(state, viewer, headers).await?;
    let mut resources = Resources::new(0);
    // `Javelin::initBehavior()` before anything renders.
    resources.init_behavior("select-on-click");
    let user_viewer = viewer.user.viewer();
    let mut instructions = Vec::new();
    for text in [
        "Copy and paste this token into the prompt given to you by `arc install-certificate`",
        "After you copy and paste this token, `arc` will complete the certificate install \
         process for you.",
    ] {
        let html =
            crate::remarkup::render_phui_instructions(state, &user_viewer, &mut resources, text)
                .await?;
        instructions.push(crate::phui::div("aphront-form-instructions", &html));
    }
    let [before, after] = <[String; 2]>::try_from(instructions)
        .map_err(|_| PageError::Fallback("instructions which don't render"))?;
    let controls = vec![
        Control::Html(before),
        Control::TextArea {
            label: "Token".to_owned(),
            name: None,
            value: TOKEN_PLACEHOLDER.to_owned(),
            height: Some("very-short"),
            read_only: true,
            sigil: Some("select-on-click"),
        },
        Control::Html(after),
    ];
    let csrf_token = viewer.csrf_token.clone();
    let user_name = viewer.user.user_name.clone();
    let mut object_box = ObjectBox::new();
    object_box.header_text = Some("Certificate Token".to_owned());
    object_box.background = Some("phui-box-blue-property".to_owned());
    object_box.children = Box::new(move |resources: &mut Resources| {
        form::form_view_with(resources, &csrf_token, &user_name, None, &[], &controls)
    });
    let title = "Certificate Install Token";
    // `PHUITwoColumnView` renders its footer, then its header.
    let footer = object_box.render(&mut resources);
    let header = Header::new(title.to_owned()).render(&mut resources);
    let body = crate::phui::views::two_column_footer(&mut resources, &header, &footer);
    let page = page::Page {
        title: title.to_owned(),
        application: &CONDUIT,
        crumb_actions: Vec::new(),
        crumbs: vec![
            Crumb {
                name: CONDUIT.name.to_owned(),
                href: Some("/conduit/".to_owned()),
                icon: Some(CONDUIT.icon.to_owned()),
            },
            Crumb {
                name: "Install Certificate".to_owned(),
                href: None,
                icon: None,
            },
        ],
        crumbs_border: true,
        nav: None,
        // `PhabricatorConduitController::buildApplicationMenu()`.
        application_menu: CONDUIT_ENGINE.navigation(None),
        classes: Vec::new(),
    };
    chrome.render(&mut resources, state.config(), &page, &body, headers)
}

/// `GET|POST /conduit/login/`: a new command line API token, in the
/// "Grant Account Access" dialog.
pub(crate) async fn handshake<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    style: Style,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    let request = LoginRequest::new(method, uri.clone(), headers.clone(), &body);
    begin(state, &viewer, style, &request).await?;
    let html = handshake_page(state, &viewer, &headers, uri.path()).await?;
    let token =
        conduit_token::create_commandline(state.database(), &viewer.user.phid, state.now()).await?;
    let html = html.replacen(TOKEN_PLACEHOLDER, token.expose(), 1);
    Ok(page::html_response(
        state.config(),
        &headers,
        state.now(),
        html,
    ))
}

/// The dialog of `/conduit/login/` as a page, the token's placeholder in
/// its text control.
async fn handshake_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    path: &str,
) -> Result<String, PageError> {
    let mut resources = Resources::new(0);
    let user_viewer = viewer.user.viewer();
    let mut instructions = Vec::new();
    for text in [
        "Copy-paste the API Token below to grant access to your account.",
        "This will authorize the requesting script to act on your behalf permanently, like \
         giving the script your account password.",
        "If you change your mind, you can revoke this token later in \
         {nav icon=wrench,name=Settings > Conduit API Tokens}.",
    ] {
        let html =
            crate::remarkup::render_phui_instructions(state, &user_viewer, &mut resources, text)
                .await?;
        instructions.push(Control::Html(crate::phui::div(
            "aphront-form-instructions",
            &html,
        )));
    }
    let mut controls = instructions;
    controls.insert(
        1,
        Control::Text {
            label: "API Token".to_owned(),
            // No `setName()`.
            name: String::new(),
            value: Some(TOKEN_PLACEHOLDER.to_owned()),
            placeholder: None,
        },
    );
    let user_name = viewer.user.user_name.clone();
    let dialog = Dialog {
        title: "Grant Account Access".to_owned(),
        submit_uri: Some(path.to_owned()),
        width_full: true,
        // `appendForm()`: the form's controls without the form.
        children: Some(LazyHtml(Arc::new(move |resources| {
            form::layout_view(resources, &user_name, &controls)
        }))),
        cancel_uri: "/".to_owned(),
        cancel_text: "Cancel".to_owned(),
        ..Dialog::default()
    };
    let crumbs = vec![Crumb {
        name: CONDUIT.name.to_owned(),
        href: Some("/conduit/".to_owned()),
        icon: Some(CONDUIT.icon.to_owned()),
    }];
    crate::revision_edit_page::application_dialog_html(
        state,
        viewer,
        headers,
        (resources, &dialog),
        (&CONDUIT_DIALOG, crumbs),
        None,
    )
    .await
}
