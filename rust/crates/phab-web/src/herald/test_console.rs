//! `/herald/test/` (`HeraldTestConsoleController`): the object form, the
//! choice of event for the object, and the dry run of the rules against
//! a revision ([`phab_app_differential::edit::herald_dry_run()`]), which
//! writes a transcript and goes to it. Objects other than revisions
//! (`D123`) are left to PHP.

use std::sync::Arc;

use askama::Template;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Method, Uri};
use axum::response::{IntoResponse, Response};
use phab_app_differential::storage;
use phab_conduit::MethodError;
use phab_remarkup::Mode;
use serde_json::Map;

use super::APPLICATION;
use crate::error::PageError;
use crate::login::request::LoginRequest;
use crate::response::Page;
use crate::shell::Shell;
use crate::state::WebState;
use crate::style::Style;
use crate::viewer::WebUser;
use crate::web_edit;

/// The instructions of the test console, in Remarkup.
const TEST_INSTRUCTIONS: &str = "Enter an object to test rules for, like a Diffusion commit (e.g., \
                                 `rX123`) or a Differential revision (e.g., `D123`). You will be \
                                 shown the results of a dry run on the object.";

#[derive(Template)]
#[template(path = "herald_test.html")]
pub(crate) struct TestConsolePage {
    shell: Shell,
    instructions_html: String,
    errors: Vec<&'static str>,
    name_error: Option<&'static str>,
    object_name: String,
    /// The event to choose, once the object is known: its name and test
    /// description.
    adapter: Option<(&'static str, &'static str)>,
}

/// The revision ID of a monogram like `D123`
/// (`DifferentialRevisionPHIDType`); other names are left to PHP.
fn revision_id(name: &str) -> Option<i64> {
    let digits = name.strip_prefix('D')?;
    (digits.starts_with(|first: char| ('1'..='9').contains(&first))
        && digits.bytes().all(|byte| byte.is_ascii_digit()))
    .then(|| digits.parse().ok())
    .flatten()
}

/// Whether the viewer sees revision `id`.
async fn sees_revision<S: WebState>(
    state: &S,
    viewer: &WebUser,
    id: i64,
) -> Result<bool, PageError> {
    let revisions = storage::load_revisions_by_id(state.database(), &[id]).await?;
    Ok(!storage::visible_revisions(
        state.database(),
        state.config(),
        &viewer.user.viewer(),
        revisions,
        state.now(),
    )
    .await
    .map_err(|error| PageError::Internal(Box::new(error)))?
    .is_empty())
}

/// `GET /herald/test/` in the Phabricator style: the form asking for an
/// object (`loadTestObject()` before a post), in a box under the
/// "Test Console" header, with Herald's application menu. Query strings
/// go to PHP, and so do posts which render the form again (its errors,
/// the choice of event): only the dry run, which writes a transcript and
/// goes to it whatever the style, is Rust's.
async fn phabricator_console<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    uri: &Uri,
    is_get: bool,
) -> Result<Response, PageError> {
    use crate::phui::form::Control;
    use crate::phui::page::{self, Chrome};
    use crate::phui::views::{Crumb, Header, ObjectBox};

    if !is_get || uri.query().is_some() {
        return Err(PageError::Fallback("posts and query parameters"));
    }
    let chrome = Chrome::load(state, viewer, headers).await?;
    let mut resources = crate::phui::Resources::new(0);
    let controls = vec![
        // `appendRemarkupInstructions()` of the instructions (the
        // control wraps them in `phabricator-remarkup`).
        Control::Instructions(
            "<p>Enter an object to test rules for, like a \
             Diffusion commit (e.g., <tt class=\"remarkup-monospaced\">rX123</tt>) or a \
             Differential revision (e.g., <tt class=\"remarkup-monospaced\">D123</tt>). You \
             will be shown the results of a dry run on the object.</p>"
                .to_owned(),
        ),
        Control::EditText {
            label: "Object Name".to_owned(),
            name: "object_name".to_owned(),
            value: None,
            required: true,
            caption: None,
        },
        Control::Submit {
            value: "Continue".to_owned(),
        },
    ];
    let csrf_token = viewer.csrf_token.clone();
    let user_name = viewer.user.user_name.clone();
    let mut form_box = ObjectBox::new();
    form_box.children = Box::new(move |resources: &mut crate::phui::Resources| {
        crate::phui::form::form_view_with(resources, &csrf_token, &user_name, None, &[], &controls)
    });
    // `PHUITwoColumnView` renders its footer, then its header.
    let footer = form_box.render(&mut resources);
    let header = Header {
        icon: Some("fa-desktop".to_owned()),
        ..Header::new("Test Console".to_owned())
    }
    .render(&mut resources);
    let body = crate::phui::views::two_column_footer(&mut resources, &header, &footer);
    let page = page::Page {
        title: "Test Console".to_owned(),
        application: &super::search::HERALD,
        crumb_actions: Vec::new(),
        crumbs: vec![
            Crumb {
                name: "Herald".to_owned(),
                href: Some("/herald/".to_owned()),
                icon: Some(super::search::HERALD.icon.to_owned()),
            },
            Crumb {
                name: "Test Console".to_owned(),
                href: None,
                icon: None,
            },
        ],
        crumbs_border: true,
        nav: None,
        // `HeraldController` builds Herald's menu.
        application_menu: super::search::ENGINE.navigation(None),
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

/// `GET|POST /herald/test/`.
pub(crate) async fn test_console<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    style: Style,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    viewer.require_application(&*state, APPLICATION).await?;
    let state = state.as_ref();
    if style == Style::Phabricator {
        if method == Method::POST && uri.query().is_none() {
            let request = LoginRequest::new(method, uri.clone(), headers, &body);
            return match post(state, &viewer, request).await? {
                Posted::DryRun(response) => Ok(response),
                Posted::Form { .. } => Err(PageError::Fallback("forms of posts")),
            };
        }
        return phabricator_console(state, &viewer, &headers, &uri, method == Method::GET).await;
    }
    let markup =
        crate::remarkup::render(state, &viewer.user.viewer(), TEST_INSTRUCTIONS, Mode::Html)
            .await?;
    let current = uri.path_and_query().map_or("/", |path| path.as_str());
    let mut page = TestConsolePage {
        shell: Shell::for_user(state.config(), &viewer, "Test Console", current),
        instructions_html: String::from_utf8_lossy(markup.as_bytes()).into_owned(),
        errors: Vec::new(),
        name_error: None,
        object_name: String::new(),
        adapter: None,
    };
    let request = LoginRequest::new(method, uri.clone(), headers, &body);
    if !request.is_post() {
        return Ok(Page(page).into_response());
    }
    match post(state, &viewer, request).await? {
        Posted::DryRun(response) => Ok(response),
        Posted::Form { name, form } => {
            page.object_name = name;
            match form {
                Form::NameRequired => {
                    page.name_error = Some("Required");
                    page.errors.push("An object name is required.");
                }
                Form::NameInvalid => {
                    page.name_error = Some("Invalid");
                    page.errors.push("No object exists with that name.");
                }
                Form::Adapter => {
                    page.adapter = Some((
                        "Differential Revisions",
                        "Test rules which run when a revision is created or updated.",
                    ));
                }
            }
            Ok(Page(page).into_response())
        }
    }
}

/// What a post of the console shows again.
enum Form {
    /// "An object name is required."
    NameRequired,
    /// "No object exists with that name."
    NameInvalid,
    /// The choice of event for the revision.
    Adapter,
}

/// The answer to a post of the console: the dry run's redirect, or the
/// form again with the object name posted.
enum Posted {
    DryRun(Response),
    Form { name: String, form: Form },
}

/// A post of the console (`isFormPost()`): the object, then the event,
/// then the dry run.
async fn post<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: LoginRequest,
) -> Result<Posted, PageError> {
    web_edit::check_form_post(state, viewer, &request)?;
    let name = request
        .str("object_name")
        .unwrap_or_default()
        .trim_matches([' ', '\t', '\n', '\r', '\0', '\x0B'])
        .to_owned();
    let form = |form: Form| Posted::Form {
        name: name.clone(),
        form,
    };
    // `if (!$v_name)`: "0" is no name either.
    if !phab_core::php::is_truthy_str(&name) {
        return Ok(form(Form::NameRequired));
    }
    let id = revision_id(&name).ok_or(PageError::Fallback("objects other than revisions"))?;
    if !sees_revision(state, viewer, id).await? {
        return Ok(form(Form::NameInvalid));
    }
    // Only the revision adapter tests revisions.
    if request.str("adapter") != Some("differential") {
        return Ok(form(Form::Adapter));
    }
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    let context = web_edit::context(state);
    let api = web_edit::request(state, &context, viewer, Map::new());
    let transcript = phab_app_differential::edit::herald_dry_run(&api, id)
        .await
        .map_err(|error| match error {
            MethodError::Unsupported(reason) => PageError::Fallback(reason),
            MethodError::Conduit { .. } => PageError::Fallback("dry runs PHP refuses"),
            MethodError::Internal(error) => {
                PageError::Internal(Box::new(std::io::Error::other(error)))
            }
        })?;
    Ok(Posted::DryRun(request.redirect(
        state.config(),
        &format!("/herald/transcript/{transcript}/"),
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_revision_names_like_php() {
        assert_eq!(revision_id("D12"), Some(12));
        assert_eq!(revision_id("D0"), None);
        assert_eq!(revision_id("d12"), None);
        assert_eq!(revision_id("rX1"), None);
    }
}
