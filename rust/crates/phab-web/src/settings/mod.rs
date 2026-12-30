//! `/settings/`: a user's own settings (`PhabricatorSettingsMainController`)
//! and the panels people use (W14).
//!
//! Ported: the panel list, the preference panels built on the edit engine
//! (Date and Time, Language, Diff and Display Preferences, External
//! Editor, Email Delivery and Format) with their saves, Email Preferences
//! (mail tags) with its save, and the lists of email addresses, sessions,
//! Conduit API tokens and authentication factors. Saves write the rows
//! PHP's `PhabricatorUserPreferencesEditor` writes
//! ([`phab_app_settings::editor`]). The actions of the address list
//! ([`emails`]), of Conduit API tokens ([`tokens`]) and of sessions
//! ([`sessions`]) write what PHP writes, through the high security prompt
//! where PHP requires it ([`dialog`]).
//!
//! Workflow requests (`__wflow__`, nothing else posted) get the edit
//! engine's dialog of a form panel and the page of the other panels;
//! unknown panel keys PHP's 404.
//!
//! Left to PHP (`421`): the other panels, MFA enrolment, workflow dialogs,
//! administrators editing the settings of bots and mailing lists (but
//! bots' API tokens), the global defaults and the administrators' list of
//! settings, the translations of developer mode, and saves PHP would
//! refuse (it shows the errors on the form).

mod auth_actions;
pub(crate) mod dialog;
mod emails;
mod form;
mod lists;
mod mail;
mod menus;
mod phabricator;
mod sessions;
mod tokens;

use std::sync::Arc;

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::Response;
use axum::{Router, routing};
use phab_app_settings::Error as SettingsError;
use phab_app_settings::preferences::{self, Preferences};
use phab_app_settings::setting::Context;
use phab_auth::User;
use phab_remarkup::Markup;
use serde_json::{Map, Value};

use crate::error::PageError;
use crate::login::request::LoginRequest;
use crate::response;
use crate::shell::Shell;
use crate::state::WebState;
use crate::style::Style;
use crate::viewer::WebUser;

/// `PhabricatorSettingsApplication`.
const APPLICATION: &str = "PhabricatorSettingsApplication";

impl From<SettingsError> for PageError {
    fn from(error: SettingsError) -> Self {
        match error {
            SettingsError::Unsupported(reason) => Self::Fallback(reason),
            SettingsError::Db(error) => Self::Internal(Box::new(error)),
        }
    }
}

/// How Rust answers a panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// A `PhabricatorEditEngineSettingsPanel` of settings.
    Form,
    /// `PhabricatorEmailPreferencesSettingsPanel`.
    MailTags,
    /// `PhabricatorEmailAddressesSettingsPanel`.
    EmailAddresses,
    /// `PhabricatorMultiFactorSettingsPanel`.
    Factors,
    /// `PhabricatorSSHKeysSettingsPanel`, in the Phabricator style.
    SshKeys,
    /// `PhabricatorConduitTokensSettingsPanel`.
    ConduitTokens,
    /// `PhabricatorSessionsSettingsPanel`.
    Sessions,
    /// `PhabricatorTokensSettingsPanel`, in the Phabricator style.
    TemporaryTokens,
    /// `PhabricatorActivitySettingsPanel`, in the Phabricator style.
    Activity,
    /// A panel left to PHP.
    Php,
}

/// A panel of the menu.
#[derive(Debug, Clone, Copy)]
struct Panel {
    key: &'static str,
    name: &'static str,
    icon: &'static str,
    kind: Kind,
}

const fn panel(key: &'static str, name: &'static str, icon: &'static str, kind: Kind) -> Panel {
    Panel {
        key,
        name,
        icon,
        kind,
    }
}

/// What decides which panels a user sees.
struct PanelFacts {
    has_password_provider: bool,
    mails_each_recipient: bool,
}

/// `getAllDisplayPanels()` filtered by `buildPanels()` for a user editing
/// their own settings: the groups by `getPanelGroupOrder()`, their panels
/// by name, the panels for which `isUserPanel()` and `isEnabled()` hold.
fn panel_groups(facts: &PanelFacts) -> Vec<(&'static str, Vec<Panel>)> {
    let mut authentication = vec![
        panel("external", "External Accounts", "fa-users", Kind::Php),
        panel("multifactor", "Multi-Factor Auth", "fa-lock", Kind::Factors),
    ];
    if facts.has_password_provider {
        authentication.push(panel("password", "Password", "fa-key", Kind::Php));
    }
    authentication.push(panel(
        "ssh",
        "SSH Public Keys",
        "fa-file-text-o",
        Kind::SshKeys,
    ));
    let mut email = vec![
        panel("email", "Email Addresses", "fa-at", Kind::EmailAddresses),
        panel(
            "emaildelivery",
            "Email Delivery",
            "fa-envelope-o",
            Kind::Form,
        ),
    ];
    if facts.mails_each_recipient {
        email.push(panel("emailformat", "Email Format", "fa-font", Kind::Form));
    }
    email.push(panel(
        "emailpreferences",
        "Email Preferences",
        "fa-envelope-open-o",
        Kind::MailTags,
    ));
    vec![
        (
            "Account",
            vec![
                panel("datetime", "Date and Time", "fa-calendar", Kind::Form),
                panel("language", "Language", "fa-globe", Kind::Form),
            ],
        ),
        (
            "Applications",
            vec![
                panel("diff", "Diff Preferences", "fa-cog", Kind::Form),
                panel("display", "Display Preferences", "fa-desktop", Kind::Form),
                panel("editor", "External Editor", "fa-i-cursor", Kind::Form),
            ],
        ),
        ("Authentication", authentication),
        ("Email", email),
        (
            "Sessions and Logs",
            vec![
                panel("activity", "Activity Logs", "fa-list", Kind::Activity),
                panel(
                    "apitokens",
                    "Conduit API Tokens",
                    "fa-tty",
                    Kind::ConduitTokens,
                ),
                panel("sessions", "Sessions", "fa-user", Kind::Sessions),
                panel(
                    "tokens",
                    "Temporary Tokens",
                    "fa-ticket",
                    Kind::TemporaryTokens,
                ),
            ],
        ),
    ]
}

/// A link of the menu.
pub(crate) struct NavItem {
    name: &'static str,
    icon: &'static str,
    uri: String,
    selected: bool,
}

/// A group of the menu.
pub(crate) struct NavGroup {
    label: &'static str,
    items: Vec<NavItem>,
}

/// The content of a panel: exactly one is set.
#[derive(Default)]
pub(crate) struct Content {
    form: Option<form::FormView>,
    mail: Option<mail::MailView>,
    emails: Option<lists::EmailsView>,
    factors: Option<lists::FactorsView>,
    tokens: Option<lists::TokensView>,
    ssh_keys: Option<lists::SshKeysView>,
    sessions: Option<lists::SessionsView>,
    temporary_tokens: Option<lists::TemporaryTokensView>,
    activity: Option<crate::people_logs::RelatedLogs>,
    /// The activity logs panel in the modern style.
    activity_rows: Option<Vec<crate::people_logs::ActivityRow>>,
}

#[derive(Template)]
#[template(path = "settings.html")]
pub(crate) struct SettingsPage {
    shell: Shell,
    user_name: String,
    nav: Vec<NavGroup>,
    content: Content,
}

/// Markup as the HTML a template includes.
fn html(markup: &Markup) -> String {
    String::from_utf8_lossy(markup.as_bytes()).into_owned()
}

/// `phutil_escape_uri()`: `rawurlencode()`, keeping slashes.
fn escape_uri(text: &str) -> String {
    crate::login::request::rawurlencode(text).replace("%2F", "/")
}

/// The URI of a panel of `user`'s settings (`getPanelURI()`).
fn panel_uri(user_name: &str, key: &str) -> String {
    format!("/settings/user/{user_name}/page/{}/", escape_uri(key))
}

/// What a panel needs to answer.
struct PanelRequest<'a, S> {
    state: &'a S,
    viewer: &'a WebUser,
    /// The user whose settings these are: the viewer, or a bot or mailing
    /// list an administrator manages.
    user: &'a User,
    request: LoginRequest,
    panel: Panel,
    page: SettingsPage,
    style: Style,
    /// The search scope's queries, loaded for the `search` page only.
    search_scopes: Vec<(String, String)>,
    /// Whether these are the global defaults an administrator edits
    /// (`builtin=global`) rather than `user`'s settings.
    global: bool,
}

impl<S: WebState> PanelRequest<'_, S> {
    /// The context of the settings' options.
    fn context(&self) -> Context<'_> {
        Context {
            config: self.state.config(),
            viewer_name: &self.viewer.user.user_name,
            now: self.state.now(),
            search_scopes: &self.search_scopes,
        }
    }

    /// The URI of the panel.
    fn uri(&self) -> String {
        if self.global {
            return global_panel_uri(self.panel.key);
        }
        panel_uri(&self.user.user_name, self.panel.key)
    }

    /// Whether an administrator manages the settings of a bot or mailing
    /// list (`!isSelf()`).
    fn is_managed(&self) -> bool {
        self.user.phid != self.viewer.user.phid
    }

    /// The preferences of the viewer and the global defaults; of the
    /// global defaults, the stored ones (none yet: PHP's new builtin) and
    /// no defaults above them.
    async fn preferences(&self) -> Result<(Preferences, Option<Map<String, Value>>), PageError> {
        let database = self.state.database();
        if self.global {
            let values = preferences::load_global(database)
                .await?
                .unwrap_or_default();
            return Ok((Preferences { row: None, values }, None));
        }
        let user = preferences::load(database, &self.viewer.user.phid).await?;
        let global = preferences::load_global(database).await?;
        Ok((user, global))
    }

    /// Checks the CSRF token of a form post (`isFormPost()`).
    fn require_csrf(&self) -> Result<(), PageError> {
        if self.style == Style::Phabricator {
            // `isFormPost()` raises PHP's exception, drawn in the settings'
            // chrome.
            return crate::web_edit::check_form_post_in(
                self.state,
                self.viewer,
                &self.request,
                || crate::error_pages::Controller::new(&phabricator::SETTINGS_DIALOG, "/settings/"),
            );
        }
        if crate::workflow::has_valid_csrf(self.state, self.viewer, &self.request)? {
            Ok(())
        } else {
            Err(PageError::BadRequest(
                "Your session expired; reload the page and try again.",
            ))
        }
    }

    /// What a save needs before writing: PHP sets a cookie or redirects on
    /// the request's domain, and writes nothing on read-only installs.
    fn require_writable(&self) -> Result<(), PageError> {
        if self.state.config().is_read_only() {
            return Err(PageError::Fallback(
                "saving settings on a read-only install",
            ));
        }
        if self.request.cookie_domain(self.state.config()).is_none() {
            return Err(PageError::Fallback("a request on a domain PHP refuses"));
        }
        Ok(())
    }

    /// The page with `content` in the viewer's style, and the cookies the
    /// request set.
    async fn render(mut self, content: Content) -> Result<Response, PageError> {
        if self.style == Style::Phabricator {
            return phabricator::render(self, content).await;
        }
        self.page.content = content;
        let response = response::render(axum::http::StatusCode::OK, &self.page);
        Ok(self.request.finish(response))
    }
}

/// The settings routes.
pub(crate) fn routes<S: WebState>() -> Router<Arc<S>> {
    Router::new()
        .route("/settings/", routing::get(list::<S>))
        .route(
            "/settings/query/{key}/",
            routing::get(list_query::<S>).post(list_query::<S>),
        )
        .route(
            "/settings/builtin/{builtin}/",
            routing::get(builtin::<S>).post(builtin::<S>),
        )
        .route(
            "/settings/builtin/{builtin}/page/{key}/",
            routing::get(builtin_panel::<S>).post(builtin_panel::<S>),
        )
        .route(
            "/settings/panel/{panel}/",
            routing::get(panel_redirect::<S>),
        )
        .route(
            "/settings/user/{username}/",
            routing::get(user_settings::<S>).post(user_settings::<S>),
        )
        .route(
            "/settings/user/{username}/page/{key}/",
            routing::get(user_panel::<S>).post(user_panel::<S>),
        )
        .route(
            "/conduit/token/edit/",
            routing::get(tokens::generate::<S>).post(tokens::generate::<S>),
        )
        .route(
            "/conduit/token/edit/{id}/",
            routing::get(tokens::view::<S>).post(tokens::view::<S>),
        )
        .route(
            "/conduit/token/terminate/",
            routing::get(tokens::terminate_all::<S>).post(tokens::terminate_all::<S>),
        )
        .route(
            "/auth/token/revoke/{id}/",
            routing::get(auth_actions::revoke_token::<S>).post(auth_actions::revoke_token::<S>),
        )
        .route(
            "/auth/unlink/{id}/",
            routing::get(auth_actions::unlink::<S>).post(auth_actions::unlink::<S>),
        )
        .route(
            "/conduit/token/terminate/{id}/",
            routing::get(tokens::terminate::<S>).post(tokens::terminate::<S>),
        )
        .route(
            "/auth/session/terminate/{id}/",
            routing::get(sessions::terminate::<S>).post(sessions::terminate::<S>),
        )
        .route(
            "/auth/session/downgrade/",
            routing::get(sessions::downgrade::<S>).post(sessions::downgrade::<S>),
        )
        .route(
            "/settings/adjust/",
            routing::get(menus::adjust::<S>).post(menus::adjust::<S>),
        )
        .route(
            "/settings/timezone/{offset}/",
            routing::get(menus::timezone::<S>).post(menus::timezone::<S>),
        )
        .route(
            "/settings/issue/",
            routing::get(menus::issues::<S>).post(menus::issues::<S>),
        )
}

/// `GET /settings/`: users go to their own settings; administrators get
/// the list of every user's settings, which PHP shows.
pub(crate) async fn list<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    style: Style,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    // `PhabricatorSettingsMainController` requires a login.
    viewer.require_login()?;
    list_of(
        state.as_ref(),
        &viewer,
        style,
        None,
        (method, uri, headers, &body),
    )
    .await
}

/// `/settings/query/{key}/` (`PhabricatorSettingsListController` too):
/// users go to their own settings, whatever the key and the method; an
/// administrator's builtin query is the list, other keys and posts (the
/// advanced search form) are PHP's.
#[expect(
    clippy::too_many_arguments,
    reason = "an axum handler: one extractor per part of the request"
)]
pub(crate) async fn list_query<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    style: Style,
    Path(key): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    if viewer.user.is_admin && method != Method::GET {
        return Err(PageError::Fallback("a search of every user's settings"));
    }
    list_of(
        state.as_ref(),
        &viewer,
        style,
        Some(&key),
        (method, uri, headers, &body),
    )
    .await
}

async fn list_of<S: WebState>(
    state: &S,
    viewer: &WebUser,
    style: Style,
    key: Option<&str>,
    (method, uri, headers, body): (Method, Uri, HeaderMap, &Bytes),
) -> Result<Response, PageError> {
    viewer.require_application(state, APPLICATION).await?;
    if viewer.user.is_admin {
        if style == Style::Phabricator {
            return phabricator::admin_list(
                state,
                viewer,
                &headers,
                key,
                (uri.path(), uri.query()),
            )
            .await;
        }
        return Err(PageError::Fallback("the settings of every user"));
    }
    let request = LoginRequest::new(method, uri, headers, body);
    let path = format!("/settings/user/{}/", viewer.user.user_name);
    let mut response = request.redirect(state.config(), &path);
    if style == Style::Phabricator {
        // PHP's redirect, which the parity scripts compare.
        response.headers_mut().insert(
            axum::http::HeaderName::from_static("x-phab-style"),
            axum::http::HeaderValue::from_static("phabricator"),
        );
    }
    Ok(response)
}

/// `/settings/builtin/global/`: the global default settings, which only
/// administrators edit (`CAN_EDIT` of a builtin is `POLICY_ADMIN`). Others
/// get the policy exception of the preferences, which the query (requiring
/// `CAN_VIEW` and `CAN_EDIT`) didn't load: the new object PHP makes has no
/// PHID, "Unknown Object (VOID)". Administrators get the form of the first
/// template panel ([`show_global()`]).
#[expect(
    clippy::too_many_arguments,
    reason = "an axum handler: one extractor per part of the request"
)]
pub(crate) async fn builtin<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    style: Style,
    Path(builtin): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let request = LoginRequest::new(method, uri, headers, &body);
    global_defaults(state.as_ref(), &viewer, (style, &builtin, None), request).await
}

/// `/settings/builtin/global/page/{key}/`: as [`builtin()`], of a panel.
#[expect(
    clippy::too_many_arguments,
    reason = "an axum handler: one extractor per part of the request"
)]
pub(crate) async fn builtin_panel<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    style: Style,
    Path((builtin, key)): Path<(String, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let request = LoginRequest::new(method, uri, headers, &body);
    global_defaults(
        state.as_ref(),
        &viewer,
        (style, &builtin, Some(&key)),
        request,
    )
    .await
}

async fn global_defaults<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (style, builtin, key): (Style, &str, Option<&str>),
    request: LoginRequest,
) -> Result<Response, PageError> {
    // The route's only builtin key.
    if builtin != "global" {
        return Err(PageError::NotFound);
    }
    viewer.require_application(state, APPLICATION).await?;
    if viewer.user.is_admin {
        if style != Style::Phabricator {
            return Err(PageError::Fallback("global default settings"));
        }
        return Box::pin(show_global(state, viewer, key, request)).await;
    }
    // `executeOne()` names the stored global defaults ("Settings N", with
    // its explanation) when they exist: PHP's.
    let database = state.database();
    let stored: i64 = phab_db::sqlx::query_scalar(&format!(
        "SELECT COUNT(*) FROM {} WHERE builtinKey = 'global' AND userPHID IS NULL",
        database.table("user", "user_preferences")
    ))
    .fetch_one(database.pool())
    .await
    .map_err(|error| PageError::from(phab_db::DbError::from(error)))?;
    if stored != 0 {
        return Err(PageError::Fallback("global default settings"));
    }
    Err(crate::error_pages::edit_rejection(
        state,
        viewer,
        ("Unknown Object (VOID)", phab_policy::POLICY_ADMIN),
        &[],
        crate::error_pages::Controller::new(&phabricator::SETTINGS_DIALOG, "/settings/"),
    )
    .await)
}

/// `GET /settings/panel/{panel}/`: a panel of the viewer's settings.
pub(crate) async fn panel_redirect<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path(key): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    viewer.require_application(&*state, APPLICATION).await?;
    let request = LoginRequest::new(method, uri, headers, &body);
    let path = panel_uri(&viewer.user.user_name, &key);
    Ok(request.redirect(state.config(), &path))
}

/// `/settings/user/{username}/`: the first panel.
pub(crate) async fn user_settings<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path(username): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let style = Style::from_headers(&headers);
    let request = LoginRequest::new(method, uri, headers, &body);
    Box::pin(show(
        state.as_ref(),
        &viewer,
        style,
        &username,
        None,
        request,
    ))
    .await
}

/// `/settings/user/{username}/page/{key}/`.
pub(crate) async fn user_panel<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path((username, key)): Path<(String, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let style = Style::from_headers(&headers);
    let request = LoginRequest::new(method, uri, headers, &body);
    Box::pin(show(
        state.as_ref(),
        &viewer,
        style,
        &username,
        Some(&key),
        request,
    ))
    .await
}

/// The keys of the pages of `PhabricatorSettingsEditEngine`: the panels
/// of `PhabricatorEditEngineSettingsPanel` (`newPages()`), whatever the
/// menu shows, and the default page `extra` the edit engine always adds.
const EDIT_ENGINE_PAGES: [&str; 9] = [
    "extra",
    "datetime",
    "language",
    "diff",
    "display",
    "editor",
    "emaildelivery",
    "emailformat",
    "search",
];

/// The parameters `JX.Workflow` and `JX.Request` send with a click on a
/// workflow link.
const WORKFLOW_PARAMETERS: [&str; 4] = ["__wflow__", "__ajax__", "__metablock__", "__csrf__"];

/// A workflow request without anything else: no form post, no dialog
/// button, no Quicksand, no parameter a panel reads.
fn is_bare_workflow(request: &LoginRequest) -> bool {
    // A body `LoginRequest` doesn't read (a multipart form) may carry
    // anything, which PHP reads.
    !request.has_unparsed_body()
        && request
            .parameter_names()
            .all(|name| WORKFLOW_PARAMETERS.contains(&name))
}

/// The user whose settings these are: PHP requires `CAN_VIEW` and
/// `CAN_EDIT` on them, which only the user has, and administrators for
/// bots and mailing lists (`PhabricatorUser::getPolicy()`; their
/// preferences' `hasManagedUser()`).
async fn load_target<S: WebState>(
    state: &S,
    viewer: &WebUser,
    username: &str,
) -> Result<User, PageError> {
    let user = phab_auth::user::load_users_by_username(state.database(), &[username])
        .await?
        .into_iter()
        .next()
        .ok_or(PageError::NotFound)?;
    if user.phid != viewer.user.phid {
        if viewer.user.is_admin && (user.is_system_agent || user.is_mailing_list) {
            return Ok(user);
        }
        // `PhabricatorUser::getPolicy()`: no one edits other users, and
        // administrators edit bots and mailing lists.
        let policy = if user.is_system_agent || user.is_mailing_list {
            phab_policy::POLICY_ADMIN
        } else {
            phab_policy::POLICY_NOONE
        };
        return Err(crate::error_pages::edit_rejection(
            state,
            viewer,
            (&user.user_name, policy),
            &["Only you can edit your information."],
            crate::error_pages::Controller::new(&phabricator::SETTINGS_DIALOG, "/settings/"),
        )
        .await);
    }
    if user.is_system_agent || user.is_mailing_list {
        // Their preferences are editable by administrators only.
        return Err(PageError::Fallback("the settings of a bot or mailing list"));
    }
    Ok(user)
}

/// The panels of the global defaults' menu: those of
/// `getAllDisplayPanels()` which are template panels (`isTemplatePanel()`)
/// and enabled, in their groups.
fn template_groups(facts: &PanelFacts) -> Vec<(&'static str, Vec<Panel>)> {
    let mut email = vec![panel(
        "emaildelivery",
        "Email Delivery",
        "fa-envelope-o",
        Kind::Form,
    )];
    if facts.mails_each_recipient {
        email.push(panel("emailformat", "Email Format", "fa-font", Kind::Form));
    }
    email.push(panel(
        "emailpreferences",
        "Email Preferences",
        "fa-envelope-open-o",
        Kind::MailTags,
    ));
    vec![
        (
            "Account",
            vec![
                panel("datetime", "Date and Time", "fa-calendar", Kind::Form),
                panel("language", "Language", "fa-globe", Kind::Form),
            ],
        ),
        (
            "Applications",
            vec![
                panel("diff", "Diff Preferences", "fa-cog", Kind::Form),
                panel("display", "Display Preferences", "fa-desktop", Kind::Form),
                panel("editor", "External Editor", "fa-i-cursor", Kind::Form),
                SEARCH_PAGE,
            ],
        ),
        ("Email", email),
    ]
}

/// The URI of a panel of the global defaults.
fn global_panel_uri(key: &str) -> String {
    format!("/settings/builtin/global/page/{}/", escape_uri(key))
}

/// An administrator's form of the global defaults
/// (`PhabricatorSettingsMainController` with `builtin=global`): the menu
/// of the template panels and the form of the selected one (the first by
/// default), with the stored global values, none before an administrator
/// saved some (PHP's new builtin). Saves, workflow requests, Email
/// Preferences and keys outside the menu are PHP's.
async fn show_global<S: WebState>(
    state: &S,
    viewer: &WebUser,
    key: Option<&str>,
    request: LoginRequest,
) -> Result<Response, PageError> {
    if request.is_post() || crate::workflow::is_workflow(&request) {
        return Err(PageError::Fallback("global default settings"));
    }
    let facts = PanelFacts {
        has_password_provider: false,
        mails_each_recipient: state.config().truthy("metamta.one-mail-per-recipient"),
    };
    let groups = template_groups(&facts);
    let selected = groups
        .iter()
        .flat_map(|(_, panels)| panels)
        .find(|panel| key.is_none_or(|key| panel.key == key))
        .copied()
        .ok_or(PageError::Fallback("global default settings"))?;
    if selected.kind != Kind::Form {
        return Err(PageError::Fallback("global default settings"));
    }
    let nav = groups
        .iter()
        .map(|(label, panels)| NavGroup {
            label,
            items: panels
                .iter()
                .map(|panel| NavItem {
                    name: panel.name,
                    icon: panel.icon,
                    uri: global_panel_uri(panel.key),
                    selected: panel.key == selected.key,
                })
                .collect(),
        })
        .collect();
    let current = request
        .uri
        .path_and_query()
        .map_or("/settings/", |path| path.as_str())
        .to_owned();
    let page = SettingsPage {
        shell: Shell::for_user(state.config(), viewer, selected.name, &current),
        user_name: viewer.user.user_name.clone(),
        nav,
        content: Content::default(),
    };
    let search_scopes = if selected.key == SEARCH_PAGE.key {
        global_search_scopes(state, viewer).await?
    } else {
        Vec::new()
    };
    let panel_request = PanelRequest {
        state,
        viewer,
        user: &viewer.user,
        request,
        panel: selected,
        page,
        style: Style::Phabricator,
        search_scopes,
        global: true,
    };
    Box::pin(form::handle(panel_request)).await
}

/// `PhabricatorSearchSettingsPanel`: a template panel (`isUserPanel()`
/// is false), outside users' menus, whose edit engine page users still
/// reach by its key.
const SEARCH_PAGE: Panel = panel("search", "Search", "fa-search", Kind::Form);

/// The panel of `key`, or the first one (`selectFilter()`), and the page
/// drawn. For an unknown key PHP shows the first panel, Date and Time,
/// whose edit engine reads the key as its page: the `search` page (a
/// template panel) is drawn with Date and Time selected in the menu; the
/// default page `extra` and the page of a panel the user's menu lacks are
/// PHP's; any other key is the engine's 404 (panels Mozilla's install
/// doesn't have, such as `notifications`, `conpherence` and
/// `vcspassword`, a password panel without a password provider, a panel
/// of another user's menu).
fn select_panel(
    groups: &[(&'static str, Vec<Panel>)],
    key: Option<&str>,
) -> Result<(Panel, Panel), PageError> {
    let panels = || groups.iter().flat_map(|(_, panels)| panels);
    let first_is_form = || {
        panels()
            .next()
            .is_some_and(|first| first.kind == Kind::Form)
    };
    let selected = match key {
        Some(key) => match panels().find(|panel| panel.key == key) {
            Some(panel) => panel,
            None if key == SEARCH_PAGE.key && first_is_form() => {
                let first = panels().next().ok_or(PageError::NotFound)?;
                return Ok((*first, SEARCH_PAGE));
            }
            None if EDIT_ENGINE_PAGES.contains(&key) => {
                return Err(PageError::Fallback("a settings edit page outside the menu"));
            }
            None if first_is_form() => {
                return Err(PageError::NotFound);
            }
            None => {
                return Err(PageError::Fallback(
                    "a settings panel key Rust doesn't know",
                ));
            }
        },
        None => panels().next().ok_or(PageError::NotFound)?,
    };
    Ok((*selected, *selected))
}

/// The global queries of the global search the viewer has enabled, but
/// "All", which the search scope setting offers
/// (`getGlobalSearchScopeItems()` with `$global_only`: builtins and the
/// global scope's queries, not the viewer's own).
pub(crate) async fn global_search_scopes<S: WebState>(
    state: &S,
    viewer: &WebUser,
) -> Result<Vec<(String, String)>, PageError> {
    let named = crate::search_page::load_named_queries(state, viewer).await?;
    Ok(crate::search_page::all_queries(
        "PhabricatorSearchApplicationSearchEngine",
        crate::search_engines::FULLTEXT,
        &named,
    )
    .into_iter()
    .filter(|query| !(query.is_builtin && query.is_disabled))
    .filter(|query| query.key != "all" && query.is_global)
    .map(|query| (query.key, query.name))
    .collect())
}

async fn show<S: WebState>(
    state: &S,
    viewer: &WebUser,
    style: Style,
    username: &str,
    key: Option<&str>,
    request: LoginRequest,
) -> Result<Response, PageError> {
    viewer.require_application(state, APPLICATION).await?;
    let user = load_target(state, viewer, username).await?;
    let workflow = crate::workflow::is_workflow(&request);
    if workflow && (style != Style::Phabricator || !is_bare_workflow(&request)) {
        return Err(PageError::Fallback("a workflow request"));
    }
    let facts = PanelFacts {
        has_password_provider: phab_app_settings::account::has_password_provider(state.database())
            .await?,
        mails_each_recipient: state.config().truthy("metamta.one-mail-per-recipient"),
    };
    let mut groups = panel_groups(&facts);
    let managed = user.phid != viewer.user.phid;
    if managed {
        // `isManagementPanel()`, for the panels a user has.
        let keys: &[&str] = if user.is_mailing_list {
            &[
                "datetime",
                "language",
                "emaildelivery",
                "emailpreferences",
                "activity",
            ]
        } else {
            &["datetime", "language", "ssh", "activity", "apitokens"]
        };
        for (_, panels) in &mut groups {
            panels.retain(|panel| keys.contains(&panel.key));
        }
        groups.retain(|(_, panels)| !panels.is_empty());
    }
    let (selected, page_panel) = select_panel(&groups, key)?;
    if page_panel.key != selected.key && style != Style::Phabricator {
        // The modern style's menu has no page outside it.
        return Err(PageError::Fallback("a settings edit page outside the menu"));
    }
    if selected.kind == Kind::Php {
        return Err(PageError::Fallback("this settings panel"));
    }
    // Of the panels of bots and mailing lists, only the lists of SSH keys
    // and Conduit API tokens are Rust's: the forms save another user's
    // preferences, and the activity logs are filtered for the viewer.
    if managed
        && (style != Style::Phabricator
            || !matches!(selected.kind, Kind::SshKeys | Kind::ConduitTokens))
    {
        return Err(PageError::Fallback(
            "administrators editing the settings of a bot or mailing list",
        ));
    }
    // A workflow request (a click on a link with the `workflow` sigil,
    // which no settings page has): the edit engine answers its dialog
    // (`isAjax()`), the other panels their page. The settings of bots and
    // mailing lists, and forms asked without Ajax, are PHP's.
    if workflow && (managed || (selected.kind == Kind::Form && !request.exists("__ajax__"))) {
        return Err(PageError::Fallback("a workflow request"));
    }
    let nav = groups
        .iter()
        .map(|(label, panels)| NavGroup {
            label,
            items: panels
                .iter()
                .map(|panel| NavItem {
                    name: panel.name,
                    icon: panel.icon,
                    uri: panel_uri(&user.user_name, panel.key),
                    selected: panel.key == selected.key,
                })
                .collect(),
        })
        .collect();
    let current = request
        .uri
        .path_and_query()
        .map_or("/settings/", |path| path.as_str())
        .to_owned();
    let page = SettingsPage {
        shell: Shell::for_user(state.config(), viewer, page_panel.name, &current),
        user_name: user.user_name.clone(),
        nav,
        content: Content::default(),
    };
    let search_scopes = if page_panel.key == SEARCH_PAGE.key {
        global_search_scopes(state, viewer).await?
    } else {
        Vec::new()
    };
    let panel_request = PanelRequest {
        state,
        viewer,
        user: &user,
        request,
        panel: page_panel,
        page,
        style,
        search_scopes,
        global: false,
    };
    match page_panel.kind {
        Kind::Form => Box::pin(form::handle(panel_request)).await,
        Kind::MailTags => mail::handle(panel_request).await,
        Kind::EmailAddresses => lists::email_addresses(panel_request).await,
        Kind::Factors => lists::factors(panel_request).await,
        Kind::SshKeys => lists::ssh_keys(panel_request).await,
        Kind::ConduitTokens => lists::conduit_tokens(panel_request).await,
        Kind::Sessions => lists::sessions(panel_request).await,
        Kind::TemporaryTokens => lists::temporary_tokens(panel_request).await,
        Kind::Activity => lists::activity(panel_request).await,
        Kind::Php => Err(PageError::Fallback("this settings panel")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(facts: &PanelFacts) -> Vec<&'static str> {
        panel_groups(facts)
            .into_iter()
            .flat_map(|(_, panels)| panels)
            .map(|panel| panel.key)
            .collect()
    }

    #[test]
    fn panels_depend_on_the_configuration() {
        let mut facts = PanelFacts {
            has_password_provider: false,
            mails_each_recipient: true,
        };
        assert_eq!(
            keys(&facts),
            [
                "datetime",
                "language",
                "diff",
                "display",
                "editor",
                "external",
                "multifactor",
                "ssh",
                "email",
                "emaildelivery",
                "emailformat",
                "emailpreferences",
                "activity",
                "apitokens",
                "sessions",
                "tokens"
            ]
        );
        facts.has_password_provider = true;
        facts.mails_each_recipient = false;
        let keys = keys(&facts);
        assert!(keys.contains(&"password") && !keys.contains(&"vcspassword"));
        assert!(!keys.contains(&"emailformat"));
    }

    #[test]
    fn panel_uris_escape_keys() {
        assert_eq!(
            panel_uri("alice", "a b/c"),
            "/settings/user/alice/page/a%20b/c/"
        );
    }
}
