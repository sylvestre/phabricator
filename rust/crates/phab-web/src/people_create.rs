//! `/people/create/` (`PhabricatorPeopleCreateController`: the choice of
//! an account type) and `/people/new/<type>/`
//! (`PhabricatorPeopleNewController`: the form of a standard, bot or
//! mailing list account, and its save), for administrators.
//!
//! Both are `PhabricatorPeopleController`s (403 for other viewers), and
//! require a high security session first (`requireHighSecuritySession()`:
//! the prompt of a viewer with factors is left to PHP).
//!
//! The form is PHP's page byte for byte in the Phabricator style, and a
//! form of the Rust templates in the modern style. Saved by Rust, as
//! `PhabricatorUserEditor::createNewUser()` writes them: bots and mailing
//! lists, and standard accounts without the welcome mail. An address
//! another account has shows the form's error, after the search task of
//! the account PHP rolls back. Left to PHP: the welcome mail (a one-time
//! login link), `auth.email-domains`, event listeners, names Rust doesn't
//! tokenize as PHP, workflow requests.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::{IntoResponse, Response};
use axum::{Router, routing};
use phab_auth::mail::SERVER_NAME;
use phab_auth::register::{self, NewUser, Role};

use crate::error::PageError;
use crate::login::request::LoginRequest;
use crate::people_search::{PEOPLE, PEOPLE_DIALOG};
use crate::phui::Resources;
use crate::phui::form::{self, CheckboxLabel, Control};
use crate::phui::page::{self, Chrome};
use crate::phui::views::{Crumb, ObjectBox};
use crate::state::WebState;
use crate::style::Style;
use crate::viewer::WebUser;

/// `PhabricatorEnv::getDoclink('User Guide: Account Roles')`.
const ACCOUNT_ROLES: &str = "https://secure.phabricator.com/diviner/find/?name=User%20Guide%3A%20\
                             Account%20Roles&type=article&jump=1";

/// The fields of requests PHP answers otherwise: Quicksand, Ajax and
/// workflow requests, the high security form.
const UNSUPPORTED_FIELDS: &[&str] = &[
    "__quicksand__",
    "__ajax__",
    "__wflow__",
    "__metablock__",
    "__hisec__",
    "__dialog__",
];

/// `PeopleCreateUsersCapability`.
const CREATE_USERS: (&str, &str) = ("people.create.users", phab_policy::POLICY_ADMIN);

/// The checks of both controllers, in PHP's order: the application, the
/// administrator (`shouldRequireAdmin()`), the request, the install and
/// `requireHighSecuritySession()`.
async fn begin<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
) -> Result<(), PageError> {
    viewer.require_application(state, PEOPLE.class).await?;
    if !viewer.user.is_admin {
        return Err(PageError::Forbidden);
    }
    if UNSUPPORTED_FIELDS.iter().any(|field| request.exists(field)) {
        return Err(PageError::Fallback(
            "Ajax, workflow and high security requests",
        ));
    }
    crate::settings::dialog::require_granted_high_security(state, viewer, request).await
}

/// `isFormPost()`, with PHP's CSRF page drawn under People's crumbs.
async fn is_form_post<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
) -> Result<bool, PageError> {
    if !crate::workflow::is_form_post(request) {
        return Ok(false);
    }
    crate::project_edit_page::is_form_post_in(state, viewer, request, || {
        crate::error_pages::Controller::new(&PEOPLE_DIALOG, "/people/")
    })
    .await
}

/// Whether the viewer has "Can Create (Standard) Users".
async fn can_create_standard<S: WebState>(state: &S, viewer: &WebUser) -> Result<bool, PageError> {
    crate::favorites::has_application_capability(
        state,
        &viewer.user.viewer(),
        PEOPLE.class,
        CREATE_USERS,
    )
    .await
}

/// A page of People in the Phabricator style: `PHUITwoColumnView` with the
/// footer `footer` (rendered by the caller), and its crumbs.
async fn render_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    title: &str,
    footer: impl FnOnce(&mut Resources) -> String,
) -> Result<Response, PageError> {
    let chrome = Chrome::load(state, viewer, headers).await?;
    let mut resources = Resources::new(0);
    let footer = footer(&mut resources);
    let body = crate::phui::views::two_column_without_header(&mut resources, &footer);
    let page = page::Page {
        title: title.to_owned(),
        application: &PEOPLE,
        crumb_actions: Vec::new(),
        crumbs: vec![
            Crumb {
                name: PEOPLE.name.to_owned(),
                href: Some("/people/".to_owned()),
                icon: Some(PEOPLE.icon.to_owned()),
            },
            Crumb {
                name: title.to_owned(),
                href: None,
                icon: None,
            },
        ],
        crumbs_border: true,
        nav: None,
        application_menu: crate::people_search::navigation(viewer.user.is_admin),
        classes: Vec::new(),
    };
    let config = state.config();
    let html = chrome.render(&mut resources, config, &page, &body, headers)?;
    Ok(page::html_response(config, headers, state.now(), html))
}

/// The form box (`WHITE_CONFIG`) titled `title`, with `errors`.
fn form_box(
    viewer: &WebUser,
    title: &str,
    errors: Vec<String>,
    controls: Vec<Control>,
) -> impl FnOnce(&mut Resources) -> String {
    let csrf_token = viewer.csrf_token.clone();
    let user_name = viewer.user.user_name.clone();
    let title = title.to_owned();
    move |resources: &mut Resources| {
        let mut object_box = ObjectBox::new();
        object_box.header_text = Some(title);
        object_box.background = Some("phui-box-white-config".to_owned());
        object_box.validation_errors = errors;
        object_box.children = Box::new(move |resources: &mut Resources| {
            form::form_view_with(resources, &csrf_token, &user_name, None, &[], &controls)
        });
        object_box.render(resources)
    }
}

/// An account type of the modern style's choice.
pub(crate) struct TypeChoice {
    value: &'static str,
    name: &'static str,
    help: &'static str,
    checked: bool,
}

/// `/people/create/` in the modern style.
#[derive(askama::Template)]
#[template(path = "people_create.html")]
pub(crate) struct ModernCreatePage {
    shell: crate::shell::Shell,
    types: Vec<TypeChoice>,
}

/// A text field of the modern form.
pub(crate) struct ModernText {
    name: &'static str,
    label: &'static str,
    value: String,
    error: Option<String>,
}

/// `/people/new/<type>/` in the modern style.
#[derive(askama::Template)]
#[template(path = "people_new.html")]
pub(crate) struct ModernNewPage {
    shell: crate::shell::Shell,
    title: &'static str,
    kind: &'static str,
    action: String,
    errors: Vec<String>,
    fields: Vec<ModernText>,
    welcome: Option<bool>,
}

/// `GET|POST /people/create/`.
pub(crate) async fn create<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    style: Style,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    let request = LoginRequest::new(method, uri, headers.clone(), &body);
    begin(state, &viewer, &request).await?;
    let mut v_type = "standard".to_owned();
    if is_form_post(state, &viewer, &request).await? {
        v_type = request.str("type").unwrap_or_default().to_owned();
        if matches!(v_type.as_str(), "standard" | "bot" | "list") {
            return crate::project_edit_page::redirect(
                state,
                &viewer,
                &request,
                &format!("/people/new/{v_type}/"),
            )
            .await;
        }
    }
    let mut types = Vec::new();
    if can_create_standard(state, &viewer).await? {
        types.push((
            "standard",
            "Create Standard User",
            "Create a standard user account.",
        ));
    }
    types.push((
        "bot",
        "Create Bot User",
        "Create a new user for use with automated scripts.",
    ));
    types.push((
        "list",
        "Create Mailing List User",
        "Create a mailing list user to represent an existing, external mailing list like a \
         Google Group or a Mailman list.",
    ));
    let title = "Create New User";
    if style != Style::Phabricator {
        let current = request
            .uri
            .path_and_query()
            .map_or("/", |path| path.as_str());
        return Ok(crate::response::Page(ModernCreatePage {
            shell: crate::shell::Shell::for_user(state.config(), &viewer, title, current),
            types: types
                .into_iter()
                .map(|(value, name, help)| TypeChoice {
                    value,
                    name,
                    help,
                    checked: value == v_type,
                })
                .collect(),
        })
        .into_response());
    }
    let instructions = crate::remarkup::render_instructions(
        state,
        &viewer.user.viewer(),
        &[&format!(
            "Choose the type of user account to create. For a detailed explanation of user \
             account types, see [[ {ACCOUNT_ROLES} | User Guide: Account Roles ]]."
        )],
    )
    .await?;
    let mut controls: Vec<Control> = instructions
        .iter()
        .map(|html| Control::Instructions(String::from_utf8_lossy(html.as_bytes()).into_owned()))
        .collect();
    controls.push(Control::Radio {
        label: "Account Type".to_owned(),
        name: "type".to_owned(),
        value: v_type,
        buttons: types
            .into_iter()
            .map(|(value, name, help)| {
                (
                    value.to_owned(),
                    crate::phui::form::CheckboxLabel::Text(name.to_owned()),
                    String::new(),
                    Some(help.to_owned()),
                )
            })
            .collect(),
    });
    controls.push(Control::SubmitCancel {
        value: "Continue".to_owned(),
        cancel_uri: "/people/".to_owned(),
    });
    let footer = form_box(&viewer, title, Vec::new(), controls);
    render_page(state, &viewer, &headers, title, footer).await
}

/// The account types of `/people/new/<type>/`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Standard,
    Bot,
    List,
}

impl Kind {
    fn title(self) -> &'static str {
        match self {
            Self::Standard => "Create New User",
            Self::Bot => "Create New Bot",
            Self::List => "Create New Mailing List",
        }
    }

    fn instructions(self) -> &'static str {
        match self {
            Self::Standard => "You are creating a new **standard** user account.",
            Self::Bot => "You are creating a new **bot** user account.",
            Self::List => "You are creating a new **mailing list** user account.",
        }
    }
}

/// The bot form's explanation, after the buttons.
const BOT_EMAIL: &str = concat!(
    "**Why do bot accounts need an email address?**",
    "\n\n",
    "Although bots do not normally receive email, they can interact ",
    "with other systems which require an email address. Examples ",
    "include:",
    "\n\n",
    "  - If the account takes actions which //send// email, we need ",
    "    an address to use in the //From// header.\n",
    "  - If the account creates commits, Git and Mercurial require ",
    "    an email address for authorship.\n",
    "  - If you send email //to// this server on behalf of the ",
    "    account, the address can identify the sender.\n",
    "  - Some internal authentication functions depend on accounts ",
    "    having an email address.\n",
    "\n\n",
    "The address will automatically be verified, so you do not need ",
    "to be able to receive mail at this address, and can enter some ",
    "invalid or nonexistent (but correctly formatted) address like ",
    "`bot@yourcompany.com` if you prefer."
);

/// A field's marker: `true` ("Required" before a post), a message, or none.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Marker {
    None,
    Required,
    Message(String),
}

impl Marker {
    fn wrap(&self, control: Control) -> Control {
        match self {
            Self::None => control,
            Self::Required => Control::Required(Box::new(control)),
            Self::Message(message) => Control::Error(Box::new(control), message.clone()),
        }
    }

    fn text(&self) -> Option<String> {
        match self {
            Self::None => None,
            Self::Required => Some("Required".to_owned()),
            Self::Message(message) => Some(message.clone()),
        }
    }
}

/// `GET|POST /people/new/<type>/`.
#[expect(
    clippy::too_many_lines,
    clippy::too_many_arguments,
    reason = "PHP's controller in one method, whose order the checks follow, on the request's \
              parts as axum hands them"
)]
pub(crate) async fn new_user<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    style: Style,
    method: Method,
    Path(kind): Path<String>,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    let request = LoginRequest::new(method, uri, headers.clone(), &body);
    begin(state, &viewer, &request).await?;
    let kind = match kind.as_str() {
        "standard" => {
            if !can_create_standard(state, &viewer).await? {
                return Err(crate::error_pages::application_rejection(
                    state,
                    &viewer,
                    (PEOPLE.class, PEOPLE.name),
                    CREATE_USERS,
                    (
                        "Can Create (Standard) Users",
                        "You do not have permission to create standard users.",
                    ),
                    crate::error_pages::Controller::new(&PEOPLE_DIALOG, "/people/"),
                )
                .await);
            }
            Kind::Standard
        }
        "bot" => Kind::Bot,
        "list" => Kind::List,
        _ => return Err(PageError::NotFound),
    };
    let config = state.config();
    if config
        .value("auth.email-domains")
        .is_some_and(phab_core::php::is_truthy)
    {
        return Err(PageError::Fallback("auth.email-domains"));
    }
    let require_real_name = config.truthy("user.require-real-name");
    let mut e_username = Marker::Required;
    let mut e_realname = if require_real_name {
        Marker::Required
    } else {
        Marker::None
    };
    let mut e_email = Marker::Required;
    let mut errors = Vec::new();
    let mut welcome = true;
    let mut posted_username = None;
    let mut posted_real_name = None;
    let mut posted_email = None;

    if is_form_post(state, &viewer, &request).await? {
        // `getInt('welcome')`.
        welcome = request
            .str("welcome")
            .is_some_and(|value| crate::search_form::int_cast(value) != 0);
        posted_username = request.str("username").map(str::to_owned);
        posted_email = request.str("email").map(str::to_owned);
        let username = posted_username.clone().unwrap_or_default();
        let email = posted_email.clone().unwrap_or_default();
        if email.is_empty() {
            errors.push("Email is required.".to_owned());
            e_email = Marker::Message("Required".to_owned());
        } else if !register::is_valid_address(&email) {
            errors.push(register::VALID_ADDRESSES.to_owned());
            e_email = Marker::Message("Invalid".to_owned());
        } else {
            e_email = Marker::None;
        }
        posted_real_name = request.str("realname").map(str::to_owned);
        let real_name = posted_real_name.clone().unwrap_or_default();
        if username.is_empty() {
            errors.push("Username is required.".to_owned());
            e_username = Marker::Message("Required".to_owned());
        } else if !register::is_valid_username(&username) {
            errors.push(register::VALID_USERNAME.to_owned());
            e_username = Marker::Message("Invalid".to_owned());
        } else {
            e_username = Marker::None;
        }
        if real_name.is_empty() && require_real_name {
            errors.push("Real name is required.".to_owned());
            e_realname = Marker::Message("Required".to_owned());
        } else {
            e_realname = Marker::None;
        }

        if errors.is_empty() {
            let database = state.database();
            if register::username_exists(database, &username).await? {
                // The user's row fails first: nothing is written.
                errors.push("Username and email must be unique.".to_owned());
                e_username = Marker::Message("Duplicate".to_owned());
                if register::email_exists(database, &email).await? {
                    e_email = Marker::Message("Duplicate".to_owned());
                }
            } else if register::email_exists(database, &email).await? {
                if config.is_read_only() {
                    return Err(PageError::Fallback("writes on a read-only install"));
                }
                // The user's row is saved (its search task goes through the
                // worker's connection), then the address fails and the
                // user is rolled back: only the task stays.
                orphan_search_task(state).await?;
                errors.push("Username and email must be unique.".to_owned());
                e_email = Marker::Message("Duplicate".to_owned());
            } else {
                if kind == Kind::Standard && welcome {
                    return Err(PageError::Fallback("the welcome mail"));
                }
                if config.truthy("events.listeners") {
                    return Err(PageError::Fallback("event listeners"));
                }
                if !phab_auth::user::is_tokenizable(&format!("{username} {real_name}")) {
                    return Err(PageError::Fallback("names Rust doesn't tokenize as PHP"));
                }
                if config.is_read_only() {
                    return Err(PageError::Fallback("writes on a read-only install"));
                }
                let verified = kind != Kind::Standard;
                let new_user = NewUser {
                    username: username.clone(),
                    real_name: real_name.clone(),
                    email: email.clone(),
                    email_verified: verified,
                    approved: true,
                };
                let role = match kind {
                    Kind::Standard => None,
                    Kind::Bot => Some(Role::Bot),
                    Kind::List => Some(Role::MailingList),
                };
                let user =
                    register::create_by_admin(database, &new_user, role, state.now()).await?;
                return crate::project_edit_page::redirect(
                    state,
                    &viewer,
                    &request,
                    &format!("/p/{}/", user.user_name),
                )
                .await;
            }
        }
    }

    let title = kind.title();
    if style != Style::Phabricator {
        let current = request
            .uri
            .path_and_query()
            .map_or("/", |path| path.as_str());
        return Ok(crate::response::Page(ModernNewPage {
            shell: crate::shell::Shell::for_user(state.config(), &viewer, title, current),
            title,
            kind: match kind {
                Kind::Standard => "standard",
                Kind::Bot => "bot",
                Kind::List => "mailing list",
            },
            action: request.uri.path().to_owned(),
            errors,
            fields: vec![
                ModernText {
                    name: "username",
                    label: "Username",
                    value: posted_username.unwrap_or_default(),
                    error: e_username.text(),
                },
                ModernText {
                    name: "realname",
                    label: "Real Name",
                    value: posted_real_name.unwrap_or_default(),
                    error: e_realname.text(),
                },
                ModernText {
                    name: "email",
                    label: "Email",
                    value: posted_email.unwrap_or_default(),
                    error: e_email.text(),
                },
            ],
            welcome: (kind == Kind::Standard).then_some(welcome),
        })
        .into_response());
    }

    let mut texts = vec![kind.instructions()];
    if kind == Kind::Bot {
        texts.push(BOT_EMAIL);
    }
    let rendered = crate::remarkup::render_instructions(state, &viewer.user.viewer(), &texts)
        .await?
        .into_iter()
        .map(|html| String::from_utf8_lossy(html.as_bytes()).into_owned())
        .collect::<Vec<_>>();
    let mut rendered = rendered.into_iter();
    let mut controls = vec![Control::Instructions(rendered.next().unwrap_or_default())];
    let text = |label: &str, name: &str, value: Option<String>| Control::Text {
        label: label.to_owned(),
        name: name.to_owned(),
        value,
        placeholder: None,
    };
    controls.push(e_username.wrap(text("Username", "username", posted_username)));
    controls.push(e_realname.wrap(text("Real Name", "realname", posted_real_name)));
    controls.push(e_email.wrap(text("Email", "email", posted_email)));
    if kind == Kind::Standard {
        controls.push(Control::NamedCheckboxes {
            label: String::new(),
            boxes: vec![(
                "welcome".to_owned(),
                "1".to_owned(),
                CheckboxLabel::Text(format!(
                    "Send \"Welcome to {SERVER_NAME}\" email with login instructions."
                )),
                welcome,
            )],
        });
    }
    controls.push(Control::SubmitCancel {
        value: "Create User".to_owned(),
        cancel_uri: "/people/".to_owned(),
    });
    if kind == Kind::Bot {
        controls.push(Control::Divider);
        controls.push(Control::Instructions(rendered.next().unwrap_or_default()));
    }
    let footer = form_box(&viewer, title, errors, controls);
    render_page(state, &viewer, &headers, title, footer).await
}

/// The routes of these pages.
pub(crate) fn routes<S: WebState>() -> Router<Arc<S>> {
    Router::new()
        .route(
            "/people/create/",
            routing::get(create::<S>).post(create::<S>),
        )
        .route(
            "/people/new/{kind}/",
            routing::get(new_user::<S>).post(new_user::<S>),
        )
}

/// The `PhabricatorSearchWorker` task of a user whose creation failed
/// after its row was saved (`queueDocumentForIndexing()` writes it outside
/// the user's transaction), for a PHID no user keeps.
async fn orphan_search_task<S: WebState>(state: &S) -> Result<(), PageError> {
    let phid = phab_core::Phid::generate(phab_core::PhidType::USER, None).into_string();
    let data = phab_core::php::json_encode(&serde_json::json!({
        "documentPHID": phid,
        "parameters": [],
        "strict": false,
    }));
    let database = state.database();
    let mut connection = database
        .pool()
        .acquire()
        .await
        .map_err(phab_db::DbError::from)?;
    phab_db::worker::schedule_task(
        &mut connection,
        database,
        phab_db::worker::Task {
            class: "PhabricatorSearchWorker",
            data: &data,
            priority: 3500,
            object_phid: Some(&phid),
        },
        state.now(),
    )
    .await?;
    Ok(())
}
