//! The account activity logs of People: the builtin query of
//! `PhabricatorPeopleLogSearchEngine` (`/people/logs/`,
//! `PhabricatorPeopleLogsController`, for administrators) and one log
//! entry (`/people/logs/<id>/`, `PhabricatorPeopleLogViewController`).
//!
//! `PhabricatorUserLog` has the view policy "no one": administrators see
//! every entry, other users the entries they took or which affected them
//! (`hasAutomaticCapability()`). Remote addresses follow
//! `getRemoteAddressForViewer()`.
//!
//! The "Activity Logs" settings panel (`PhabricatorActivitySettingsPanel`)
//! shows the viewer's own entries with `PhabricatorUserLogView`, in the
//! Phabricator style ([`RelatedLogs`]).
//!
//! Left to PHP: saved queries and search parameters, lists longer than a
//! page, log entries the viewer can't see (PHP explains its policy) and
//! handles of objects other than users.

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::{HeaderMap, Uri};
use axum::response::{IntoResponse, Response};
use phab_app_harbormaster::web::has_named_queries;
use phab_core::Phid;
use phab_db::sqlx::mysql::MySqlRow;
use phab_db::{Database, DbError, rows};
use phab_policy::application;

use crate::diff_html::escape;
use crate::error::PageError;
use crate::harbormaster::{self, Handle, Scope};
use crate::page_handles::PageHandles;
use crate::phui::Resources;
use crate::phui::form::Control;
use crate::phui::layout::Table as TableView;
use crate::phui::page::Chrome;
use crate::response::Page;
use crate::search_page::{self, Engine, Frame};
use crate::state::WebState;
use crate::style::Style;
use crate::system::{self, Body, Link, PageBuilder, Property, Section, SystemPage, Table};
use crate::time;
use crate::viewer::WebUser;

/// `PhabricatorPeopleLogSearchEngine`.
const ENGINE: &str = "PhabricatorPeopleLogSearchEngine";

/// `getPageSize()` of the engine.
const PAGE_SIZE: usize = 500;

/// `getLogTypeKey()` and `getLogTypeName()` of the `PhabricatorUserLogType`
/// classes.
const LOG_TYPES: &[(&str, &str)] = &[
    ("email-add", "Email: Add Address"),
    ("multi-add", "Multi-Factor: Add Factor"),
    ("change-password", "Change Password"),
    ("conduit-cert-fail", "Conduit: Read Certificate Failure"),
    ("conduit-cert", "Conduit: Read Certificate"),
    ("email-login", "Email: Recovery Link"),
    ("hisec-enter", "Hisec: Enter"),
    ("hisec-exit", "Hisec: Exit"),
    ("hisec-fail", "Hisec: Failed Attempt"),
    ("login-full", "Login: Upgrade to Full"),
    ("login-fail", "Login: Failure"),
    ("login", "Login"),
    ("logout", "Logout"),
    ("login-partial", "Login: Partial Login"),
    ("email-primary", "Email: Change Primary"),
    ("email-reassign", "Email: Reassign"),
    ("email-remove", "Email: Remove Address"),
    ("multi-remove", "Multi-Factor: Remove Factor"),
    ("reset-pass", "Reset Password"),
    ("email-verify", "Email: Verify Address"),
];

/// `idx($type_map, $action, $action)`.
fn type_name(action: &str) -> &str {
    LOG_TYPES
        .iter()
        .find(|(key, _)| *key == action)
        .map_or(action, |(_, name)| name)
}

/// A `user_log` row.
struct Log {
    id: i64,
    actor_phid: Option<String>,
    user_phid: String,
    action: String,
    remote_address: String,
    session: Option<String>,
    date_created: i64,
}

impl Log {
    fn from_row(row: &MySqlRow) -> Result<Self, DbError> {
        Ok(Self {
            id: rows::int(row, "id")?,
            actor_phid: rows::opt_text(row, "actorPHID")?.filter(|phid| !phid.is_empty()),
            user_phid: rows::text(row, "userPHID")?,
            action: rows::text(row, "action")?,
            remote_address: rows::text(row, "remoteAddr")?,
            session: rows::opt_text(row, "session")?,
            date_created: rows::int(row, "dateCreated")?,
        })
    }

    /// `hasAutomaticCapability(CAN_VIEW)`: the policy is "no one".
    fn is_visible_to(&self, viewer: &WebUser) -> bool {
        let phid = viewer.user.phid.as_str();
        viewer.user.is_admin || self.user_phid == phid || self.actor_phid.as_deref() == Some(phid)
    }

    /// `getRemoteAddressForViewer()`.
    fn remote_address_for(&self, viewer: &WebUser) -> Option<&str> {
        let phid = viewer.user.phid.as_str();
        let can_see = viewer.user.is_admin
            || self.actor_phid.as_deref() == Some(phid)
            || (self.actor_phid.is_none() && self.user_phid == phid);
        can_see.then_some(self.remote_address.as_str())
    }

    /// The PHIDs the page names.
    fn phids(&self) -> impl Iterator<Item = Phid> + '_ {
        self.actor_phid
            .iter()
            .chain(std::iter::once(&self.user_phid))
            .filter(|phid| !phid.is_empty())
            .map(|phid| Phid::new(phid.as_str()))
    }
}

const COLUMNS: &str = "id, actorPHID, userPHID, action, remoteAddr, session, dateCreated";

async fn handles<S: WebState>(
    state: &S,
    viewer: &WebUser,
    logs: &[Log],
) -> Result<HashMap<Phid, Handle>, PageError> {
    let phids: Vec<Phid> = logs.iter().flat_map(Log::phids).collect();
    harbormaster::load_handles(state, &Scope::new(state, viewer), &phids).await
}

/// The handle link of a PHID, `None` when empty.
fn handle_link(handles: &HashMap<Phid, Handle>, phid: Option<&str>) -> Option<String> {
    let phid = phid.filter(|phid| !phid.is_empty())?;
    Some(harbormaster::handle(handles, &Phid::new(phid)).link_html())
}

async fn load_logs(database: &Database, limit: usize) -> Result<Vec<Log>, PageError> {
    let sql = format!(
        "SELECT {COLUMNS} FROM {} ORDER BY id DESC LIMIT ?",
        database.table("user", "user_log")
    );
    phab_db::sqlx::query(&sql)
        .bind(u64::try_from(limit).unwrap_or(u64::MAX))
        .fetch_all(database.pool())
        .await
        .map_err(DbError::from)?
        .iter()
        .map(|row| Log::from_row(row).map_err(PageError::from))
        .collect()
}

/// `GET /people/logs/`: the "All" query, the only builtin one.
pub(crate) async fn list<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    style: Style,
    headers: HeaderMap,
    uri: Uri,
) -> Result<Response, PageError> {
    if style == Style::Phabricator {
        return logs_phabricator(state.as_ref(), &viewer, &headers, None, uri.query()).await;
    }
    logs_page(state.as_ref(), &viewer, &uri)
        .await
        .map(IntoResponse::into_response)
}

/// `GET /people/invite/` and `/people/invite/query/{key}/`
/// (`PhabricatorPeopleInviteListController`), and `/people/invite/send/`
/// (`PhabricatorPeopleInviteSendController`, since `wip/people-tail-6`):
/// the invites, for administrators (`shouldRequireAdmin()` of the people
/// controllers), whose list of `PhabricatorAuthInviteSearchEngine` and
/// form (which mails invites) are PHP's; others get
/// PHP's 403 (posts too: `willBeginExecution()` refuses them first),
/// visitors its login page (the "Login Required" dialog of their workflow
/// clicks).
pub(crate) async fn invites<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
) -> Result<Response, PageError> {
    system::require_admin(state.as_ref(), &viewer, application::PEOPLE).await?;
    Err(PageError::Fallback("the invites of an install"))
}

/// `GET /people/invite/` and `/people/invite/query/{key}/` in the
/// Phabricator style (`wip/system-tail-5`): the builtin "All" (the
/// engine's form has no field) and the "Saved Queries" page; a page of
/// invites at most. The advanced search (which PHP saves), saved queries
/// and the modern style are PHP's, as are the invite form and posts
/// ([`invites`]).
pub(crate) async fn invite_list<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    style: Style,
    headers: HeaderMap,
    key: Option<Path<String>>,
    uri: Uri,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    system::require_admin(state, &viewer, application::PEOPLE).await?;
    let key = key.as_ref().map(|Path(key)| key.as_str());
    if style != Style::Phabricator || key == Some("advanced") {
        return Err(PageError::Fallback("the invites of an install"));
    }
    let invite = invite_action(state, &viewer).await?;
    if key == Some("edit") {
        return search_page::manage_page(
            state,
            &viewer,
            &headers,
            &INVITE_ENGINE,
            (uri.query(), vec![invite]),
        )
        .await;
    }
    let (key, title) = INVITE_ENGINE
        .check(state, &viewer, key, uri.query())
        .await?;
    let invites = load_invites(state.database(), INVITE_PAGE_SIZE + 1).await?;
    if invites.len() > INVITE_PAGE_SIZE {
        return Err(PageError::Fallback("more than a page of invites"));
    }
    let phids: Vec<Phid> = invites
        .iter()
        .flat_map(|invite| {
            std::iter::once(&invite.author_phid).chain(invite.accepted_by_phid.as_ref())
        })
        .filter(|phid| !phid.is_empty())
        .map(|phid| Phid::new(phid.as_str()))
        .collect();
    let handles = PageHandles::load(state, &viewer, &phids).await?;
    let frame = Frame::load(state, &viewer, &headers).await?;
    // Rendered once first, so that what it can't render goes to PHP.
    invite_table(&mut Resources::new(0), &frame.chrome, &invites, &handles)?;
    let chrome = &frame.chrome;
    let path = match key {
        "all" if uri.path() == "/people/invite/" => "/people/invite/".to_owned(),
        key => format!("/people/invite/query/{key}/"),
    };
    let query = search_page::Query {
        key,
        title,
        // `buildSearchForm()` adds no field: the form is its button.
        controls: vec![Control::Submit {
            value: "Search".to_owned(),
        }],
        crumb_actions: vec![invite],
        result_actions: Vec::new(),
        table: true,
        new_user: false,
        application_menu: None,
        pager: None,
        results: Box::new(move |resources: &mut Resources| {
            invite_table(resources, chrome, &invites, &handles).unwrap_or_default()
        }),
    };
    search_page::render(
        state,
        &viewer,
        &headers,
        &path,
        &INVITE_ENGINE,
        &frame,
        Resources::new(0),
        query,
    )
}

/// The engine's page (`getPageSize()`'s default).
const INVITE_PAGE_SIZE: usize = 100;

/// `PhabricatorAuthInviteSearchEngine`, under People's controller
/// (`PhabricatorPeopleInviteListController`, whose crumbs add "Invites").
const INVITE_ENGINE: Engine = Engine {
    class: "PhabricatorAuthInviteSearchEngine",
    base: "/people/invite/",
    application_uri: "/people/",
    parent_crumbs: &[("Invites", "/people/invite/")],
    application: &crate::people_search::PEOPLE,
    builtins: &[("all", "All")],
    can_export: false,
    can_use_in_panel: false,
    menu_crumb_actions: false,
    application_crumb: None,
    more_navigation: &[],
};

/// "Invite Users": disabled, as a workflow, for viewers without the
/// capability to create users.
async fn invite_action<S: WebState>(
    state: &S,
    viewer: &WebUser,
) -> Result<crate::phui::views::CrumbAction, PageError> {
    let can_invite = crate::favorites::has_application_capability(
        state,
        &viewer.user.viewer(),
        application::PEOPLE,
        ("people.create.users", "admin"),
    )
    .await?;
    Ok(crate::phui::views::CrumbAction {
        name: "Invite Users".to_owned(),
        href: "/people/invite/send/".to_owned(),
        icon: Some("fa-plus-square".to_owned()),
        workflow: !can_invite,
        disabled: !can_invite,
    })
}

/// A row of `auth_invite`.
struct Invite {
    email: String,
    author_phid: String,
    accepted_by_phid: Option<String>,
    date_created: i64,
}

/// The newest invites first (`PhabricatorAuthInviteQuery`'s order).
async fn load_invites(database: &Database, limit: usize) -> Result<Vec<Invite>, PageError> {
    let sql = format!(
        "SELECT emailAddress, authorPHID, acceptedByPHID, dateCreated FROM {} \
         ORDER BY id DESC LIMIT ?",
        database.table("user", "user_authinvite")
    );
    let rows = phab_db::sqlx::query(&sql)
        .bind(u64::try_from(limit).unwrap_or(u64::MAX))
        .fetch_all(database.pool())
        .await
        .map_err(DbError::from)?;
    rows.iter()
        .map(|row| {
            Ok(Invite {
                email: rows::text(row, "emailAddress")?,
                author_phid: rows::text(row, "authorPHID")?,
                accepted_by_phid: rows::opt_text(row, "acceptedByPHID")?,
                date_created: rows::int(row, "dateCreated")?,
            })
        })
        .collect::<Result<_, DbError>>()
        .map_err(PageError::from)
}

/// `renderResultList()`: address, author, the user who accepted, date.
fn invite_table(
    resources: &mut Resources,
    chrome: &Chrome,
    invites: &[Invite],
    handles: &PageHandles,
) -> Result<String, PageError> {
    let mut rows = Vec::with_capacity(invites.len());
    for invite in invites {
        let mut link = |phid: Option<&str>| -> Result<Option<String>, PageError> {
            phid.filter(|phid| !phid.is_empty())
                .map(|phid| handles.link(resources, &Phid::new(phid), false))
                .transpose()
        };
        let author = link(Some(&invite.author_phid))?;
        let accepted = link(invite.accepted_by_phid.as_deref())?;
        rows.push(vec![
            Some(escape(&invite.email)),
            author,
            accepted,
            Some(escape(&chrome.datetime(invite.date_created))),
        ]);
    }
    let table = TableView {
        headers: ["Email Address", "Sent By", "Accepted By", "Invited"]
            .map(str::to_owned)
            .to_vec(),
        column_classes: vec!["", "", "wide", "right"],
        rows,
        zebra: true,
        ..TableView::default()
    };
    Ok(table.render(resources))
}

/// `GET /people/logs/query/{key}/`.
pub(crate) async fn query<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    style: Style,
    headers: HeaderMap,
    Path(key): Path<String>,
    uri: Uri,
) -> Result<Response, PageError> {
    if style == Style::Phabricator {
        return logs_phabricator(state.as_ref(), &viewer, &headers, Some(&key), uri.query()).await;
    }
    query_page(state.as_ref(), &viewer, &key, &uri)
        .await
        .map(IntoResponse::into_response)
}

/// `PhabricatorPeopleLogSearchEngine`: its URIs are under `/people/logs/`,
/// its controller's application URI is People's.
const LOG_ENGINE: Engine = Engine {
    class: ENGINE,
    base: "/people/logs/",
    application_uri: "/people/",
    parent_crumbs: &[],
    application: &crate::people_search::PEOPLE,
    builtins: &[("all", "All")],
    can_export: true,
    can_use_in_panel: true,
    menu_crumb_actions: false,
    application_crumb: None,
    more_navigation: &[],
};

/// `buildSearchForm()` of the engine for its builtin query.
fn log_controls() -> Vec<Control> {
    let tokenizer =
        |label: &str, name: &str, datasource: &str, placeholder: &str| Control::Tokenizer {
            label: label.to_owned(),
            name: name.to_owned(),
            datasource: datasource.to_owned(),
            placeholder: placeholder.to_owned(),
            tokens: Vec::new(),
        };
    let text = |label: &str, name: &str, value: Option<String>, placeholder: Option<String>| {
        Control::Text {
            label: label.to_owned(),
            name: name.to_owned(),
            value,
            placeholder,
        }
    };
    let date = "\"2022-12-25\" or \"7 days ago\"...".to_owned();
    vec![
        tokenizer(
            "Users",
            "userPHIDs",
            "PhabricatorPeopleUserFunctionDatasource",
            "Type a username or function...",
        ),
        tokenizer(
            "Actors",
            "actorPHIDs",
            "PhabricatorPeopleUserFunctionDatasource",
            "Type a username or function...",
        ),
        tokenizer(
            "Actions",
            "actions",
            "PhabricatorUserLogTypeDatasource",
            "Type a log type name...",
        ),
        text("Filter IP", "ip", Some(String::new()), None),
        text("Sessions", "sessions", Some(String::new()), None),
        text("Created After", "createdStart", None, Some(date.clone())),
        text("Created Before", "createdEnd", None, Some(date)),
        Control::Select {
            label: "Order By".to_owned(),
            name: "order".to_owned(),
            value: None,
            options: vec![
                ("newest".to_owned(), "Creation (Newest First)".to_owned()),
                ("oldest".to_owned(), "Creation (Oldest First)".to_owned()),
            ],
        },
        Control::Submit {
            value: "Search".to_owned(),
        },
    ]
}

/// `/people/logs/` (`key` is `None`) or `/people/logs/query/<key>/` in
/// the Phabricator style, for administrators (`shouldRequireAdmin()`):
/// every entry, newest first, in `PhabricatorUserLogView` with the
/// addresses as links to their search. More than a page goes to PHP.
async fn logs_phabricator<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    key: Option<&str>,
    query: Option<&str>,
) -> Result<Response, PageError> {
    system::require_admin(state, viewer, application::PEOPLE).await?;
    let path = match key {
        None => "/people/logs/".to_owned(),
        Some(key) => format!("/people/logs/query/{key}/"),
    };
    if key == Some("edit") {
        // `wip/search-tail-6`: the "Saved Queries" page.
        return crate::search_page::manage_page(
            state,
            viewer,
            headers,
            &LOG_ENGINE,
            (query, Vec::new()),
        )
        .await;
    }
    if key == Some("advanced") {
        // `wip/people-tail-5`: the empty advanced search, which PHP saves.
        return crate::diffusion::search::empty_advanced(
            state,
            viewer,
            (headers, &path, query),
            &LOG_ENGINE,
            crate::diffusion::search::Advanced {
                empty: crate::diffusion::search::parameters(serde_json::json!({
                    "userPHIDs": [], "actorPHIDs": [], "actions": [], "ip": "",
                    "sessions": [], "createdStart": null, "createdEnd": null,
                    "ids": [], "phids": [], "order": null,
                })),
                controls: log_controls(),
                builtin_controls: None,
                crumb_actions: Vec::new(),
                navigation: Vec::new(),
            },
        )
        .await;
    }
    let (key, title) = LOG_ENGINE.check(state, viewer, key, query).await?;
    let logs = load_logs(state.database(), PAGE_SIZE + 1).await?;
    if logs.len() > PAGE_SIZE {
        return Err(PageError::Fallback("more than a page of activity logs"));
    }
    if logs.is_empty() {
        return Err(PageError::Fallback("no activity logs"));
    }
    let phids: Vec<Phid> = logs.iter().flat_map(Log::phids).collect();
    let handles = PageHandles::load(state, viewer, &phids).await?;
    let logs = RelatedLogs { logs, handles };
    let frame = Frame::load(state, viewer, headers).await?;
    // Rendered once first, so that what it can't render goes to PHP.
    logs.table(
        &mut Resources::new(0),
        &frame.chrome,
        viewer,
        Some("/people/logs/"),
    )?;
    let chrome = &frame.chrome;
    let query = search_page::Query {
        key,
        title,
        controls: log_controls(),
        crumb_actions: Vec::new(),
        result_actions: Vec::new(),
        table: true,
        new_user: false,
        application_menu: None,
        pager: None,
        results: Box::new(move |resources: &mut Resources| {
            logs.table(resources, chrome, viewer, Some("/people/logs/"))
                .unwrap_or_default()
        }),
    };
    search_page::render(
        state,
        viewer,
        headers,
        &path,
        &LOG_ENGINE,
        &frame,
        Resources::new(0),
        query,
    )
}

/// The modern page of `/people/logs/query/{key}/`.
async fn query_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    key: &str,
    uri: &Uri,
) -> Result<Page<SystemPage>, PageError> {
    if key != "all" {
        system::require_admin(state, viewer, application::PEOPLE).await?;
        return Err(PageError::Fallback("a saved activity log query"));
    }
    logs_page(state, viewer, uri).await
}

/// `PhabricatorUserLogView`, for an administrator: every log, newest first.
async fn logs_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    uri: &Uri,
) -> Result<Page<SystemPage>, PageError> {
    // `shouldRequireAdmin()`: PHP answers other users with a 403.
    system::require_admin(state, viewer, application::PEOPLE).await?;
    system::no_query(uri)?;
    let database = state.database();
    if has_named_queries(database, &viewer.user.phid, ENGINE).await? {
        return Err(PageError::Fallback("saved activity log queries"));
    }
    let logs = load_logs(database, PAGE_SIZE + 1).await?;
    if logs.len() > PAGE_SIZE {
        return Err(PageError::Fallback("more than a page of activity logs"));
    }
    let handles = handles(state, viewer, &logs).await?;
    let mut rows = Vec::with_capacity(logs.len());
    for log in &logs {
        // Administrators see every address, as a search link.
        let address = log
            .remote_address_for(viewer)
            .map_or_else(String::new, |address| {
                format!(
                    "<a href=\"{}\">{}</a>",
                    escape(&format!("/people/logs/?ip={address}#R")),
                    escape(address)
                )
            });
        let session: String = log
            .session
            .as_deref()
            .unwrap_or("")
            .chars()
            .take(6)
            .collect();
        let created = time::format_utc(log.date_created);
        let (date, clock) = created.split_once(' ').unwrap_or((created.as_str(), ""));
        rows.push(vec![
            log.id.to_string(),
            format!(
                "<a href=\"/people/logs/{}/\">{}</a>",
                log.id,
                escape(type_name(&log.action))
            ),
            handle_link(&handles, log.actor_phid.as_deref()).unwrap_or_default(),
            handle_link(&handles, Some(&log.user_phid)).unwrap_or_default(),
            address,
            escape(&session),
            escape(date),
            escape(clock),
        ]);
    }
    Ok(PageBuilder::new("Activity Logs")
        .title("All")
        .icon("fa-list")
        .nav(vec![
            Link::new("All", "/people/logs/query/all/").inactive(true),
        ])
        .section(Section::untitled(Body::Table(Table {
            headers: vec![
                "ID", "Action", "Actor", "User", "IP", "Session", "Date", "Time",
            ],
            rows,
            empty: "No data available.".to_owned(),
        })))
        .build(state, viewer, uri))
}

/// `AphrontCursorPagerView`'s default page size.
const PANEL_PAGE_SIZE: usize = 100;

/// The entries of the "Activity Logs" settings panel: those the viewer
/// took or which affected them (`withRelatedPHIDs()`), newest first, with
/// their handles.
pub(crate) struct RelatedLogs {
    logs: Vec<Log>,
    handles: PageHandles,
}

impl RelatedLogs {
    /// `PhabricatorPeopleLogQuery` with `executeWithCursorPager()`: more
    /// than a page goes to PHP. Every entry is visible: the viewer took it
    /// or it affected them.
    pub(crate) async fn load<S: WebState>(state: &S, viewer: &WebUser) -> Result<Self, PageError> {
        let database = state.database();
        let sql = format!(
            "SELECT {COLUMNS} FROM {} WHERE actorPHID IN (?) OR userPHID IN (?) \
             ORDER BY id DESC LIMIT ?",
            database.table("user", "user_log")
        );
        let phid = viewer.user.phid.as_str();
        let logs = phab_db::sqlx::query(&sql)
            .bind(phid)
            .bind(phid)
            .bind(u64::try_from(PANEL_PAGE_SIZE + 1).unwrap_or(u64::MAX))
            .fetch_all(database.pool())
            .await
            .map_err(DbError::from)?
            .iter()
            .map(|row| Log::from_row(row).map_err(PageError::from))
            .collect::<Result<Vec<_>, _>>()?;
        if logs.len() > PANEL_PAGE_SIZE {
            return Err(PageError::Fallback("more than a page of activity logs"));
        }
        let phids: Vec<Phid> = logs.iter().flat_map(Log::phids).collect();
        let handles = PageHandles::load(state, viewer, &phids).await?;
        Ok(Self { logs, handles })
    }

    /// `PhabricatorUserLogView::render()`: the addresses as text, or as
    /// links to their search under `search_uri` (`setSearchBaseURI()`).
    pub(crate) fn table(
        &self,
        resources: &mut Resources,
        chrome: &Chrome,
        viewer: &WebUser,
        search_uri: Option<&str>,
    ) -> Result<String, PageError> {
        let mut rows = Vec::with_capacity(self.logs.len());
        for log in &self.logs {
            let session: String = log
                .session
                .as_deref()
                .unwrap_or("")
                .chars()
                .take(6)
                .collect();
            let mut link = |phid: Option<&str>| -> Result<Option<String>, PageError> {
                phid.filter(|phid| !phid.is_empty())
                    .map(|phid| self.handles.link(resources, &Phid::new(phid), false))
                    .transpose()
            };
            let actor = link(log.actor_phid.as_deref())?;
            let user = link(Some(&log.user_phid))?;
            rows.push(vec![
                Some(log.id.to_string()),
                Some(format!(
                    "<a href=\"/people/logs/{}/\">{}</a>",
                    log.id,
                    escape(type_name(&log.action))
                )),
                actor,
                user,
                log.remote_address_for(viewer)
                    .map(|address| match search_uri {
                        Some(base) => format!(
                            "<a href=\"{}\">{}</a>",
                            escape(&format!("{base}?ip={address}#R")),
                            escape(address)
                        ),
                        None => escape(address),
                    }),
                Some(escape(&session)),
                Some(escape(&chrome.date(log.date_created))),
                Some(escape(&chrome.time(log.date_created))),
            ]);
        }
        let table = TableView {
            headers: [
                "ID", "Action", "Actor", "User", "IP", "Session", "Date", "Time",
            ]
            .map(str::to_owned)
            .to_vec(),
            column_classes: vec!["", "wide", "", "", "", "n", "", "right"],
            rows,
            zebra: true,
            ..TableView::default()
        };
        Ok(table.render(resources))
    }
}

/// A row of the "Activity Logs" settings panel in the modern style.
pub(crate) struct ActivityRow {
    pub(crate) id: i64,
    pub(crate) action: String,
    /// Handle links, escaped.
    pub(crate) actor_html: String,
    pub(crate) user_html: String,
    /// The address, when the viewer may see it.
    pub(crate) address: Option<String>,
    pub(crate) session: String,
    pub(crate) created: String,
}

impl RelatedLogs {
    /// The rows of the modern panel: the same entries and the same
    /// address rule as [`RelatedLogs::table()`].
    pub(crate) async fn modern_rows<S: WebState>(
        &self,
        state: &S,
        viewer: &WebUser,
    ) -> Result<Vec<ActivityRow>, PageError> {
        let handles = handles(state, viewer, &self.logs).await?;
        Ok(self
            .logs
            .iter()
            .map(|log| ActivityRow {
                id: log.id,
                action: type_name(&log.action).to_owned(),
                actor_html: handle_link(&handles, log.actor_phid.as_deref()).unwrap_or_default(),
                user_html: handle_link(&handles, Some(&log.user_phid)).unwrap_or_default(),
                address: log.remote_address_for(viewer).map(str::to_owned),
                session: log
                    .session
                    .as_deref()
                    .unwrap_or("")
                    .chars()
                    .take(6)
                    .collect(),
                created: time::format_utc(log.date_created),
            })
            .collect())
    }
}

/// `GET /people/logs/{id}/`: one entry, for the users who may see it.
pub(crate) async fn view<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    style: Style,
    headers: HeaderMap,
    Path(id): Path<i64>,
    uri: Uri,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    viewer
        .require_application(state, application::PEOPLE)
        .await?;
    system::no_query(&uri)?;
    let database = state.database();
    let sql = format!(
        "SELECT {COLUMNS} FROM {} WHERE id = ?",
        database.table("user", "user_log")
    );
    let log = phab_db::sqlx::query(&sql)
        .bind(id)
        .fetch_optional(database.pool())
        .await
        .map_err(DbError::from)?
        .map(|row| Log::from_row(&row))
        .transpose()?
        .ok_or(PageError::NotFound)?;
    if !log.is_visible_to(&viewer) {
        // `executeOne()` raises the policy exception of the log, which has
        // no PHID: its handle is `PHID-VOID`'s.
        return Err(crate::error_pages::view_rejection_named(
            state,
            "Unknown Object (VOID)",
            phab_policy::POLICY_NOONE,
            &[
                "Users can view their activity and activity that affects them.",
                "Administrators can always view all activity.",
            ],
            crate::error_pages::Controller::new(&crate::people_search::PEOPLE_DIALOG, "/people/"),
        )
        .await);
    }
    if style == Style::Phabricator {
        return view_phabricator(state, &viewer, &headers, log).await;
    }
    let handles = handles(state, &viewer, std::slice::from_ref(&log)).await?;
    let mut properties = vec![
        Property::text("Event Type", type_name(&log.action)),
        Property::text("Event Date", &time::format_utc(log.date_created)),
    ];
    if let Some(actor) = handle_link(&handles, log.actor_phid.as_deref()) {
        properties.push(Property::html("Acting User", actor));
    }
    if let Some(user) = handle_link(&handles, Some(&log.user_phid)) {
        properties.push(Property::html("Affected User", user));
    }
    if let Some(address) = log.remote_address_for(&viewer) {
        properties.push(Property::text("Remote Address", address));
    }
    let name = format!("Activity Log {}", log.id);
    Ok(PageBuilder::new(name)
        .section(Section::new("Details", Body::Properties(properties)))
        .build(state, &viewer, &uri)
        .into_response())
}

/// One entry in the Phabricator style (`PhabricatorPeopleLogViewController`):
/// its header and its "Details" property section, under the People
/// controller's crumbs and menu.
async fn view_phabricator<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    log: Log,
) -> Result<Response, PageError> {
    use crate::people_search::PEOPLE;
    use crate::phui::page::{self, Page as PhuiPage};
    use crate::phui::views::{Crumb, Header, ObjectBox, property_list_view_html};

    let phids: Vec<Phid> = log.phids().collect();
    let handles = PageHandles::load(state, viewer, &phids).await?;
    let chrome = Chrome::load(state, viewer, headers).await?;
    let mut resources = Resources::new(0);
    let name = format!("Activity Log {}", log.id);
    let header = Header::new(name.clone()).render(&mut resources);
    let mut properties = vec![
        ("Event Type".to_owned(), escape(type_name(&log.action))),
        (
            "Event Date".to_owned(),
            escape(&chrome.datetime(log.date_created)),
        ),
    ];
    let mut details_box = ObjectBox::new();
    details_box.header = Some(Header::new("Details"));
    details_box.background = Some("phui-box-blue-property".to_owned());
    // The handles render with the list, after the box's header.
    let address = log.remote_address_for(viewer).map(escape);
    let actor = log.actor_phid.clone();
    let user = log.user_phid.clone();
    details_box.children = Box::new(move |resources: &mut Resources| {
        // `renderHandle()` of each PHID.
        let mut link = |label: &str, phid: Option<&str>| {
            if let Some(phid) = phid.filter(|phid| !phid.is_empty())
                && let Ok(html) = handles.link(resources, &Phid::new(phid), false)
            {
                properties.push((label.to_owned(), html));
            }
        };
        link("Acting User", actor.as_deref());
        link("Affected User", Some(&user));
        if let Some(address) = address {
            properties.push(("Remote Address".to_owned(), address));
        }
        property_list_view_html(resources, &properties, false)
    });
    let main = details_box.render(&mut resources);
    let body = crate::phui::views::two_column(&mut resources, &[], &main, "", &header);
    let page = PhuiPage {
        title: name.clone(),
        application: &PEOPLE,
        crumb_actions: Vec::new(),
        crumbs: vec![
            Crumb {
                name: PEOPLE.name.to_owned(),
                href: Some("/people/".to_owned()),
                icon: Some(PEOPLE.icon.to_owned()),
            },
            Crumb {
                name: "Activity Logs".to_owned(),
                href: Some("/people/logs/".to_owned()),
                icon: None,
            },
            Crumb {
                name,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_log_types_show_their_key() {
        assert_eq!(type_name("login"), "Login");
        assert_eq!(type_name("hisec-fail"), "Hisec: Failed Attempt");
        assert_eq!(type_name("mystery"), "mystery");
    }
}
