//! `/mail/` in the Phabricator style: the builtin queries of
//! `PhabricatorMetaMTAMailSearchEngine` on [`crate::search_page`] (the
//! viewer's inbox and outbox, a cursor pager of 100 mails), and the page of
//! a mail (`PhabricatorMetaMTAMailViewController`: its header with the
//! status, the "No One" policy and "Must Encrypt", and the message,
//! headers, delivery and metadata tabs).
//!
//! Mail the viewer can't see, as a page or as a cursor, gets PHP's policy
//! exception (`Restricted MetaMTA Mail`); the pager reads previous pages
//! (`?before=`) too.
//!
//! Left to PHP (`421`), on top of what [`crate::search_page`] and the
//! modern pages ([`super::mail`]) leave it: mail to projects (whose
//! members decide who sees it), attached files, Herald's routing rules,
//! handles of objects other than users, revisions, projects, commits,
//! Herald rules and applications (the sender of their mail), and users or
//! objects PHP marks (disabled, away, restricted).

use std::collections::HashMap;

use axum::http::HeaderMap;
use axum::response::Response;
use phab_app_metamta::mail::{self, Mail};
use phab_core::{Phid, PhidType};
use phab_db::{DbError, rows};
use serde_json::{Value, json};

use super::mail::{APPLICATION, is_delivery_reason, is_visible, phids, reason, unsupported};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::harbormaster::Scope;
use crate::phui::form::{Control, Token};
use crate::phui::layout::{StatusItem, Tab, status_list, tab_group};
use crate::phui::page::{self, Application, Chrome};
use crate::phui::views::{Button, Crumb, Header, Icon, ObjectBox, ObjectItem, ObjectList, Tag};
use crate::phui::{Attrs, Resources, TagView, div, phutil_tag};
use crate::search_page::{self, Engine, Frame, Pager};
use crate::state::WebState;
use crate::viewer::WebUser;

/// `PhabricatorMetaMTAApplication`.
const MAIL: Application = Application {
    class: APPLICATION,
    name: "Mail",
    icon: "fa-send",
    glyph: "@",
    searchable: false,
    help: &[],
};

/// `PhabricatorMetaMTAMailSearchEngine`, whose controller's navigation is
/// the engine's.
const ENGINE: Engine = Engine {
    class: "PhabricatorMetaMTAMailSearchEngine",
    base: "/mail/",
    application_uri: "/mail/",
    parent_crumbs: &[],
    application: &MAIL,
    builtins: &[("inbox", "Inbox"), ("outbox", "Outbox")],
    can_export: false,
    can_use_in_panel: false,
    menu_crumb_actions: false,
    application_crumb: None,
    more_navigation: &[],
};

/// Mail as the chrome of its dialogs' pages, whose titles name no
/// application.
const MAIL_DIALOG: Application = Application {
    name: "",
    glyph: "",
    ..MAIL
};

/// The policy exception of a mail the viewer can't see: its view policy
/// is "no one", but for its sender and recipients.
async fn rejection<S: WebState>(state: &S) -> PageError {
    crate::error_pages::view_rejection(
        state,
        "MetaMTA Mail",
        "no-one",
        &["The mail sender and message recipients can always see the mail."],
        crate::error_pages::Controller::new(&MAIL_DIALOG, "/mail/"),
    )
    .await
}

/// The mails of a page.
const PAGE_SIZE: usize = 100;

/// `PhabricatorMailOutboundStatus::getStatusIcon()` and `getStatusColor()`.
fn status_icon(status: &str) -> (&'static str, &'static str) {
    match status {
        mail::STATUS_QUEUE => ("fa-clock-o", "blue"),
        mail::STATUS_FAIL => ("fa-warning", "red"),
        mail::STATUS_SENT => ("fa-envelope", "green"),
        mail::STATUS_VOID => ("fa-trash", "black"),
        _ => ("fa-question-circle", "yellow"),
    }
}

/// `PhabricatorMailOutboundStatus::getStatusName()`: unknown statuses show
/// as they are.
fn status_name(status: &str) -> &str {
    match status {
        mail::STATUS_QUEUE => "Queued",
        mail::STATUS_FAIL => "Delivery Failed",
        mail::STATUS_SENT => "Sent",
        mail::STATUS_VOID => "Voided",
        other => other,
    }
}

/// `hasSensitiveContent()`: mail is sensitive unless it says otherwise.
fn is_sensitive(mail: &Mail) -> bool {
    mail.param("sensitive")
        .is_none_or(phab_core::php::is_truthy)
}

/// The cursor of the pager: `?after=<id>` (next pages) or `?before=<id>`
/// (previous pages).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cursor {
    After(i64),
    Before(i64),
}

impl Cursor {
    fn id(self) -> i64 {
        match self {
            Self::After(id) | Self::Before(id) => id,
        }
    }
}

/// `?after=<id>` or `?before=<id>`: the other pages of the cursor pager
/// (`AphrontCursorPagerView::readFromRequest()` reads `after` first).
fn cursor(query: Option<&str>) -> Result<Option<Cursor>, PageError> {
    let mut after = None;
    let mut before = None;
    for (key, value) in form_urlencoded::parse(query.unwrap_or_default().as_bytes()) {
        let id = || -> Result<i64, PageError> {
            if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err(PageError::Fallback("an unusual cursor"));
            }
            value
                .parse()
                .map_err(|_| PageError::Fallback("an unusual cursor"))
        };
        match key.as_ref() {
            "after" if after.is_none() => after = Some(id()?),
            "before" if before.is_none() => before = Some(id()?),
            _ => return Err(PageError::Fallback("a search query")),
        }
    }
    Ok(match (after, before) {
        (Some(after), None) => Some(Cursor::After(after)),
        (None, Some(before)) => Some(Cursor::Before(before)),
        (None, None) => None,
        (Some(_), Some(_)) => return Err(PageError::Fallback("two cursors")),
    })
}

/// The visible mails of the builtin query `key` from the cursor, newest
/// first, a page and one more (`PhabricatorCursorPagedPolicyAwareQuery`
/// reads pages of rows until it has them), with their dates. Before a
/// cursor, the query reads up from it, then reverses its results.
async fn load_mails<S: WebState>(
    state: &S,
    viewer: &WebUser,
    key: &str,
    cursor: Option<Cursor>,
) -> Result<Vec<(Mail, i64)>, PageError> {
    let database = state.database();
    let mail_table = database.table("metamta", "metamta_mail");
    if let Some(cursor) = cursor {
        // `newInternalCursorFromExternalCursor()` loads the cursor's mail
        // as the viewer.
        let visible = match mail::load(database, cursor.id())
            .await
            .map_err(unsupported)?
        {
            Some(mail) => is_visible(&mail, &viewer.user.phid)?,
            // The search controller shows the invalid cursor exception.
            None => return Err(PageError::Fallback("a cursor which doesn't exist")),
        };
        if !visible {
            // `newInternalCursorFromExternalCursor()` loads it with the
            // policy filter: PHP's policy exception.
            return Err(rejection(state).await);
        }
    }
    let reversed = matches!(cursor, Some(Cursor::Before(_)));
    let (comparison, order) = if reversed {
        (">", "ASC")
    } else {
        ("<", "DESC")
    };
    let mut shown = Vec::new();
    let mut from = cursor.map(Cursor::id);
    loop {
        let condition = from.map_or(String::new(), |id| {
            format!(" AND mail.id {comparison} {id}")
        });
        let sql = if key == "inbox" {
            format!(
                "SELECT mail.id, mail.dateCreated FROM {mail_table} mail JOIN {} recipient \
                 ON mail.phid = recipient.src AND recipient.type = {} \
                 AND recipient.dst IN (?) WHERE 1 = 1{condition} ORDER BY mail.id {order} \
                 LIMIT {}",
                database.table("metamta", "edge"),
                super::mail::MAIL_HAS_RECIPIENT,
                PAGE_SIZE + 1
            )
        } else {
            format!(
                "SELECT mail.id, mail.dateCreated FROM {mail_table} mail \
                 WHERE mail.actorPHID IN (?){condition} ORDER BY mail.id {order} LIMIT {}",
                PAGE_SIZE + 1
            )
        };
        let found = phab_db::sqlx::query(&sql)
            .bind(viewer.user.phid.as_str())
            .fetch_all(database.pool())
            .await
            .map_err(DbError::from)?;
        let exhausted = found.len() <= PAGE_SIZE;
        for row in &found {
            let id = rows::int(row, "id")?;
            from = Some(id);
            let mail = mail::load(database, id)
                .await
                .map_err(unsupported)?
                .ok_or(PageError::Fallback("a mail which disappeared"))?;
            if is_visible(&mail, &viewer.user.phid)? {
                shown.push((mail, rows::int(row, "dateCreated")?));
            }
        }
        if shown.len() > PAGE_SIZE || exhausted {
            shown.truncate(PAGE_SIZE + 1);
            if reversed {
                shown.reverse();
            }
            return Ok(shown);
        }
    }
}

/// `buildSearchForm()` of a builtin query: the viewer as the recipient
/// (Inbox) or the actor (Outbox); `""`, the empty query, has neither.
fn controls(viewer: &WebUser, key: &str) -> Vec<Control> {
    let token = || Token {
        key: viewer.user.phid.as_str().to_owned(),
        value: format!("{} ({})", viewer.user.user_name, viewer.user.real_name),
        icon: Some("fa-user".to_owned()),
        color: Some("blue".to_owned()),
        kind: "object",
    };
    let users = |label: &str, name: &str, tokens: Vec<Token>| Control::Tokenizer {
        label: label.to_owned(),
        name: name.to_owned(),
        datasource: "PhabricatorPeopleUserFunctionDatasource".to_owned(),
        placeholder: "Type a username or function...".to_owned(),
        tokens,
    };
    let (actors, recipients) = match key {
        "outbox" => (vec![token()], Vec::new()),
        "inbox" => (Vec::new(), vec![token()]),
        // The empty query.
        _ => (Vec::new(), Vec::new()),
    };
    vec![
        users("Actors", "actorPHIDs", actors),
        users("Recipients", "recipientPHIDs", recipients),
        Control::Submit {
            value: "Search".to_owned(),
        },
    ]
}

/// `/mail/query/advanced/[?query=<builtin>]`: the empty query's form, or
/// a builtin query's ([`crate::diffusion::search::empty_advanced()`]).
async fn advanced<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    path: &str,
    query: Option<&str>,
) -> Result<Response, PageError> {
    crate::diffusion::search::empty_advanced(
        state,
        viewer,
        (headers, path, query),
        &ENGINE,
        crate::diffusion::search::Advanced {
            empty: crate::diffusion::search::parameters(serde_json::json!({
                "actorPHIDs": [], "recipientPHIDs": [], "ids": [], "phids": [],
            })),
            controls: controls(viewer, ""),
            builtin_controls: Some(&|key| controls(viewer, key)),
            crumb_actions: Vec::new(),
            navigation: Vec::new(),
        },
    )
    .await
}

/// `/mail/` (`key` is `None`) or `/mail/query/<key>/` in the Phabricator
/// style, with its next pages.
pub(crate) async fn render_list<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    path: &str,
    key: Option<&str>,
    query: Option<&str>,
) -> Result<Response, PageError> {
    if key == Some("edit") {
        return search_page::manage_page(state, viewer, headers, &ENGINE, (query, Vec::new()))
            .await;
    }
    if key == Some("advanced") {
        return advanced(state, viewer, headers, path, query).await;
    }
    if let Some(reason) = page::unsupported_request(query) {
        return Err(PageError::Fallback(reason));
    }
    let cursor = cursor(query)?;
    let (key, title) = ENGINE.check(state, viewer, key, None).await?;
    let mut mails = load_mails(state, viewer, key, cursor).await?;
    // `executeWithCursorPager()`: `sliceResults()` keeps the page closest
    // to the cursor, the next page starts after its last mail (always
    // before a cursor) and the previous one before its first (after a
    // cursor, or before one with more).
    let more = mails.len() > PAGE_SIZE;
    if more {
        if matches!(cursor, Some(Cursor::Before(_))) {
            mails.remove(0);
        } else {
            mails.truncate(PAGE_SIZE);
        }
    }
    let before = matches!(cursor, Some(Cursor::Before(_)));
    let after = matches!(cursor, Some(Cursor::After(_)));
    let next = (before || more)
        .then(|| mails.last().map(|(mail, _)| mail.id))
        .flatten();
    let prev = (after || (before && more))
        .then(|| mails.first().map(|(mail, _)| mail.id))
        .flatten();
    let frame = Frame::load(state, viewer, headers).await?;
    let mut resources = Resources::new(0);
    let mut items = Vec::new();
    for (mail, date) in &mails {
        let (icon, color) = status_icon(&mail.status);
        let mut item = ObjectItem {
            object_name: Some(format!("Mail {}", mail.id)),
            href: Some(mail.uri()),
            icons: vec![(
                "none".to_owned(),
                frame.chrome.dual_datetime(&mut resources, *date),
            )],
            status_icon: Some((
                format!("{icon} {color}"),
                status_name(&mail.status).to_owned(),
            )),
            ..ObjectItem::default()
        };
        if is_sensitive(mail) {
            "Content Redacted".clone_into(&mut item.header);
            item.header_html = Some("<em>Content Redacted</em>".to_owned());
            item.title_html = true;
        } else {
            mail.string_param("subject")
                .map_err(unsupported)?
                .unwrap_or_default()
                .clone_into(&mut item.header);
        }
        items.push(item);
    }
    // `willShowPagingControls()` and `getFirstPageURI()`.
    let first = after || (before && more);
    let pager = (first || prev.is_some() || next.is_some()).then(|| Pager {
        first: first.then(|| path.to_owned()),
        prev: prev.map(|prev| format!("{path}?before={prev}")),
        next: next.map(|next| format!("{path}?after={next}")),
    });
    let page_query = search_page::Query {
        key,
        title,
        controls: controls(viewer, key),
        crumb_actions: Vec::new(),
        result_actions: Vec::new(),
        table: false,
        new_user: false,
        application_menu: None,
        pager,
        results: Box::new(move |resources: &mut Resources| {
            ObjectList {
                items,
                ..ObjectList::default()
            }
            .render(resources)
        }),
    };
    search_page::render(
        state, viewer, headers, path, &ENGINE, &frame, resources, page_query,
    )
}

/// A handle as the page links it (`renderHandle()`, `renderHandleList()`):
/// users with their availability checked, revisions and Herald rules.
#[derive(Debug, Clone)]
struct Link {
    phid: Phid,
    name: String,
    uri: String,
    closed: bool,
    is_user: bool,
    availability: crate::hovercard::Availability,
}

impl Link {
    /// `renderLink()`, or `renderHovercardLink()` when `hovercard`.
    fn render(&self, resources: &mut Resources, hovercard: bool) -> String {
        crate::hovercard::handle_link(
            resources,
            &crate::hovercard::Handle {
                phid: self.phid.clone(),
                name: self.name.clone(),
                uri: self.uri.clone(),
                closed: self.closed,
                is_user: self.is_user,
                availability: self.availability,
            },
            hovercard,
        )
    }
}

/// The handles of `phids`, or a fallback for those Rust doesn't link as
/// PHP does.
async fn load_links<S: WebState>(
    state: &S,
    viewer: &WebUser,
    phids: &[Phid],
) -> Result<HashMap<Phid, Link>, PageError> {
    let (users, others): (Vec<Phid>, Vec<Phid>) = phids
        .iter()
        .cloned()
        .partition(|phid| phid.phid_type() == PhidType::USER);
    if others.iter().any(|phid| {
        !matches!(
            phid.as_str().get(5..9),
            Some("DREV" | "HRUL" | "PROJ" | "CMIT" | "APPS")
        )
    }) {
        return Err(PageError::Fallback(
            "a mail naming objects Rust doesn't link",
        ));
    }
    let mut links = HashMap::new();
    let mut users = users;
    users.sort();
    users.dedup();
    let loaded = crate::hovercard::load_handles(state, viewer, &users).await?;
    for phid in users {
        let handle = loaded
            .get(&phid)
            .ok_or(PageError::Fallback("users which don't exist"))?;
        links.insert(
            phid.clone(),
            Link {
                phid,
                name: handle.name.clone(),
                uri: handle.uri.clone(),
                closed: handle.closed,
                is_user: true,
                availability: handle.availability,
            },
        );
    }
    if !others.is_empty() {
        let handles =
            crate::herald::load_handles(state, &Scope::new(state, viewer), &others).await?;
        for phid in others {
            let handle = crate::harbormaster::handle(&handles, &phid);
            let uri = handle
                .uri
                .clone()
                .ok_or(PageError::Fallback("objects the viewer can't see"))?;
            links.insert(
                phid.clone(),
                Link {
                    phid,
                    name: handle.full_name.clone(),
                    uri,
                    closed: handle.closed,
                    is_user: false,
                    availability: crate::hovercard::Availability::Full,
                },
            );
        }
    }
    Ok(links)
}

/// A part of a `PHUIPropertyListView`, in its order.
pub(super) enum Part {
    /// Properties: the key (`None` renders empty) and the value, as HTML.
    Properties(Vec<(Option<String>, String)>),
    /// `addSectionHeader()`: the name and its icon.
    Section(&'static str, &'static str),
    /// `addTextContent()`, as HTML.
    Text(String),
    /// `addTextContent()` of a view which renders when the list renders
    /// it (a `PHUIRemarkupView`, whose marks number then).
    LazyText(Box<dyn FnOnce(&mut Resources) -> String + Send>),
}

/// `PHUIPropertyListView` of `parts`, stacked when `stacked`.
pub(super) fn property_list(resources: &mut Resources, parts: Vec<Part>, stacked: bool) -> String {
    resources.require("phui-property-list-view-css");
    let mut items = String::new();
    for part in parts {
        match part {
            // `addProperty()` starts a part: none without properties.
            Part::Properties(properties) if properties.is_empty() => {}
            Part::Properties(properties) => {
                let mut list = String::new();
                for (key, value) in properties {
                    list.push_str(&phutil_tag(
                        "dt",
                        &Attrs::new().with("class", "phui-property-list-key"),
                        Some(&format!("{} ", escape(key.as_deref().unwrap_or_default()))),
                    ));
                    list.push_str(&phutil_tag(
                        "dd",
                        &Attrs::new().with("class", "phui-property-list-value"),
                        Some(&format!("{value} ")),
                    ));
                }
                let list = phutil_tag(
                    "dl",
                    &Attrs::new().with("class", "phui-property-list-properties"),
                    Some(&list),
                );
                let wrap = div(
                    if stacked {
                        "phui-property-list-properties-wrap phui-property-list-stacked"
                    } else {
                        "phui-property-list-properties-wrap "
                    },
                    &list,
                );
                items.push_str(&div("phui-property-list-container grouped", &wrap));
            }
            Part::Section(name, icon) => {
                let icon = Icon::new(format!("{icon} bluegrey")).render(resources);
                items.push_str(&div(
                    "phui-property-list-section-header",
                    &format!(
                        "<span class=\"phui-property-list-section-header-icon\">{icon}{}</span>",
                        escape(name)
                    ),
                ));
            }
            Part::Text(html) => {
                items.push_str(&div("phui-property-list-text-content", &html));
            }
            Part::LazyText(render) => {
                let html = render(resources);
                items.push_str(&div("phui-property-list-text-content", &html));
            }
        }
    }
    div("phui-property-list-section", &items)
}

/// What the page shows of a mail, read before anything renders.
struct Detail {
    mail: Mail,
    date: i64,
    sensitive: bool,
    from: Option<Phid>,
    to: Vec<Phid>,
    cc: Vec<Phid>,
    encrypt: Vec<Phid>,
    headers: Vec<(String, String)>,
    actor: Option<Phid>,
    related: Option<Phid>,
    links: HashMap<Phid, Link>,
}

impl Detail {
    fn link(&self, phid: &Phid) -> Result<&Link, PageError> {
        self.links
            .get(phid)
            .ok_or(PageError::Fallback("a handle Rust didn't load"))
    }

    /// `renderHandle()`.
    fn handle(&self, resources: &mut Resources, phid: &Phid) -> Result<String, PageError> {
        Ok(self.link(phid)?.render(resources, false))
    }

    /// `renderHandleList()`: a `PHUIHandleListView` with hovercards, one
    /// handle per line.
    fn handle_list(&self, resources: &mut Resources, phids: &[Phid]) -> Result<String, PageError> {
        let mut items = Vec::new();
        for phid in phids {
            items.push(self.link(phid)?.render(resources, true));
        }
        Ok(phutil_tag(
            "span",
            &Attrs::new().with("class", ""),
            Some(&items.join("<br />")),
        ))
    }
}

/// The delivered headers (`headers.sent`), sorted by name (`isort()`).
fn delivered_headers(mail: &Mail) -> Result<Vec<(String, String)>, PageError> {
    let mut headers: Vec<(String, String)> = match mail.param("headers.sent") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(list)) => list
            .iter()
            .map(|header| {
                let pair = header.as_array().filter(|pair| pair.len() == 2)?;
                let name = pair[0].as_str()?;
                // Numeric names sort as numbers in PHP.
                if name.parse::<f64>().is_ok() || name.trim() != name {
                    return None;
                }
                Some((name.to_owned(), pair[1].as_str()?.to_owned()))
            })
            .collect::<Option<_>>()
            .ok_or(PageError::Fallback("unusual mail headers"))?,
        Some(_) => return Err(PageError::Fallback("unusual mail headers")),
    };
    headers.sort_by(|left, right| left.0.cmp(&right.0));
    Ok(headers)
}

/// The Message tab (`buildMessageProperties()`).
fn message_tab(resources: &mut Resources, chrome: &Chrome, detail: &Detail) -> String {
    let rendered = (|| -> Result<String, PageError> {
        let from = match &detail.from {
            Some(from) => detail.handle(resources, from)?,
            None => "Sent by Phabricator".to_owned(),
        };
        let to = if detail.to.is_empty() {
            "None".to_owned()
        } else {
            detail.handle_list(resources, &detail.to)?
        };
        let cc = if detail.cc.is_empty() {
            "None".to_owned()
        } else {
            detail.handle_list(resources, &detail.cc)?
        };
        let body = if detail.sensitive {
            "<em>The content of this mail is sensitive and it can not be viewed from the web \
             UI.</em>"
                .to_owned()
        } else {
            format!(
                "<div style=\"white-space: pre-wrap\">{}</div>",
                escape(
                    detail
                        .mail
                        .string_param("body")
                        .map_err(unsupported)?
                        .unwrap_or("")
                )
            )
        };
        Ok(property_list(
            resources,
            vec![
                Part::Properties(vec![
                    (Some("From".to_owned()), from),
                    (Some("To".to_owned()), to),
                    (Some("Cc".to_owned()), cc),
                    (
                        Some("Sent".to_owned()),
                        escape(&chrome.datetime(detail.date)),
                    ),
                ]),
                Part::Section("Message", "fa-align-left"),
                Part::Text(body),
            ],
            false,
        ))
    })();
    rendered.unwrap_or_default()
}

/// The Headers tab (`buildHeaderProperties()`).
fn headers_tab(resources: &mut Resources, detail: &Detail) -> String {
    let mut properties: Vec<(Option<String>, String)> = detail
        .headers
        .iter()
        .map(|(name, value)| (Some(name.clone()), escape(value)))
        .collect();
    if !detail.encrypt.is_empty() {
        let Ok(list) = detail.handle_list(resources, &detail.encrypt) else {
            return String::new();
        };
        properties.push((Some("Must Encrypt".to_owned()), list));
    }
    property_list(resources, vec![Part::Properties(properties)], true)
}

/// The Delivery tab's parts (`buildDeliveryProperties()`), checked before
/// anything renders: Herald's routing rules go to PHP.
enum Delivery {
    /// A message, as HTML.
    Message(String),
    /// Delivered or voided, with the reasons' codes.
    Reasons(bool, Vec<String>),
}

fn delivery(mail: &Mail, viewer: &Phid) -> Result<(Delivery, String), PageError> {
    let queued = mail.status == mail::STATUS_QUEUE;
    let delivery = match mail.param("actors.sent") {
        None | Some(Value::Null) => Delivery::Message(format!(
            "<em>{}</em>",
            if queued {
                "This message has not been delivered yet, so delivery information is not \
                 available."
            } else {
                "This is an older message that predates recording delivery information, so \
                 none is available."
            }
        )),
        Some(Value::Array(list)) if list.is_empty() => Delivery::Message(format!(
            "<em>{}</em>",
            if queued {
                "This message has not been delivered yet, so delivery information is not \
                 available."
            } else {
                "This is an older message that predates recording delivery information, so \
                 none is available."
            }
        )),
        Some(Value::Object(actors)) => match actors.get(viewer.as_str()) {
            None => Delivery::Message("<em>This message was not delivered to you.</em>".to_owned()),
            Some(Value::Object(actor)) => {
                let deliverable = match actor.get("deliverable") {
                    Some(Value::Bool(deliverable)) => *deliverable,
                    _ => return Err(PageError::Fallback("unusual mail delivery data")),
                };
                let codes = match actor.get("reasons") {
                    Some(Value::Array(codes)) => codes
                        .iter()
                        .map(|code| code.as_str().map(str::to_owned))
                        .collect::<Option<Vec<_>>>()
                        .ok_or(PageError::Fallback("unusual mail delivery data"))?,
                    Some(Value::Null) => Vec::new(),
                    _ => return Err(PageError::Fallback("unusual mail delivery data")),
                };
                Delivery::Reasons(deliverable, codes)
            }
            Some(_) => return Err(PageError::Fallback("unusual mail delivery data")),
        },
        Some(_) => return Err(PageError::Fallback("unusual mail delivery data")),
    };
    let routing = match mail.param("routingmap.sent") {
        None | Some(Value::Null) => format!(
            "<em>{}</em>",
            if queued {
                "This message has not been sent yet, so routing rules have not been computed."
            } else {
                "This is an older message which predates routing rules."
            }
        ),
        Some(Value::Object(map))
            if !map.contains_key(viewer.as_str()) && !map.contains_key("default") =>
        {
            if mail.flag("routing.sent") {
                return Err(PageError::Fallback("mail routing rules"));
            }
            "<em>No routing rules applied when delivering this message to you.</em>".to_owned()
        }
        Some(Value::Array(list)) if list.is_empty() => {
            if mail.flag("routing.sent") {
                return Err(PageError::Fallback("mail routing rules"));
            }
            "<em>No routing rules applied when delivering this message to you.</em>".to_owned()
        }
        Some(_) => return Err(PageError::Fallback("mail routing rules")),
    };
    Ok((delivery, routing))
}

/// The Delivery tab.
fn delivery_tab(resources: &mut Resources, delivery: Delivery, routing: String) -> String {
    let mut first = Vec::new();
    match delivery {
        Delivery::Message(html) => first.push((Some("Delivery".to_owned()), html)),
        Delivery::Reasons(deliverable, mut codes) => {
            first.push((
                Some("Delivery".to_owned()),
                if deliverable { "Delivered" } else { "Voided" }.to_owned(),
            ));
            if codes.is_empty() {
                codes.push("none".to_owned());
            }
            let items: Vec<StatusItem> = codes
                .iter()
                .map(|code| {
                    let (name, description) = reason(code);
                    let icon = if is_delivery_reason(code) {
                        "fa-check green "
                    } else {
                        "fa-times red "
                    };
                    StatusItem {
                        icon: Some((icon.to_owned(), None)),
                        target: format!("<strong>{}</strong>", escape(&name)),
                        note: Some(escape(&description)),
                        highlighted: false,
                    }
                })
                .collect();
            // The list renders with the property list, after its CSS.
            resources.require("phui-property-list-view-css");
            first.push((Some("Reasons".to_owned()), status_list(resources, &items)));
            first.push((
                None,
                "<em>Delivery reasons are listed from weakest to strongest.</em>".to_owned(),
            ));
        }
    }
    property_list(
        resources,
        vec![
            Part::Properties(first),
            Part::Section("Routing Rules", "fa-paper-plane-o"),
            Part::Properties(vec![(Some("Effective Rule".to_owned()), routing)]),
        ],
        false,
    )
}

/// The Metadata tab (`buildMetadataProperties()`).
fn metadata_tab(resources: &mut Resources, detail: &Detail) -> String {
    let rendered = (|| -> Result<String, PageError> {
        let details = match detail
            .mail
            .message
            .as_deref()
            .filter(|details| !details.is_empty())
        {
            Some(details) => escape(details),
            None => "<em>None</em>".to_owned(),
        };
        let actor = match &detail.actor {
            Some(actor) => detail.handle(resources, actor)?,
            None => "Generated by Server".to_owned(),
        };
        let related = match &detail.related {
            Some(related) => detail.handle(resources, related)?,
            None => "<em>None</em>".to_owned(),
        };
        Ok(property_list(
            resources,
            vec![Part::Properties(vec![
                (Some("Message PHID".to_owned()), escape(&detail.mail.phid)),
                (Some("Status Details".to_owned()), details),
                (Some("Actor".to_owned()), actor),
                (Some("Related Object".to_owned()), related),
            ])],
            false,
        ))
    })();
    rendered.unwrap_or_default()
}

/// `/mail/detail/<id>/` in the Phabricator style.
#[expect(
    clippy::too_many_lines,
    reason = "the controller's steps, in the order PHP renders them"
)]
pub(crate) async fn render_detail<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    id: i64,
    query: Option<&str>,
) -> Result<Response, PageError> {
    if query.is_some_and(|query| !query.is_empty()) {
        return Err(PageError::Fallback("a query string"));
    }
    viewer.require_application(state, APPLICATION).await?;
    let database = state.database();
    let mail = mail::load(database, id)
        .await
        .map_err(unsupported)?
        .ok_or(PageError::NotFound)?;
    if !is_visible(&mail, &viewer.user.phid)? {
        // PHP's policy exception ("Restricted MetaMTA Mail").
        return Err(rejection(state).await);
    }
    let files = match mail.param("attachments") {
        None | Some(Value::Null) => false,
        Some(Value::Array(list)) => !list.is_empty(),
        Some(_) => true,
    };
    if files {
        return Err(PageError::Fallback("the files attached to a mail"));
    }
    let (delivery_parts, routing) = delivery(&mail, &viewer.user.phid)?;
    let from = mail
        .string_param("from")
        .map_err(unsupported)?
        .filter(|from| !from.is_empty())
        .map(Phid::new);
    let to = phids(&mail, "to")?;
    let cc = phids(&mail, "cc")?;
    let encrypt = phids(&mail, "mustEncryptReasons")?;
    let actor = mail
        .actor_phid
        .as_deref()
        .filter(|phid| !phid.is_empty())
        .map(Phid::new);
    let related = mail
        .related_phid
        .as_deref()
        .filter(|phid| !phid.is_empty())
        .map(Phid::new);
    let mut wanted: Vec<Phid> = to.iter().chain(&cc).chain(&encrypt).cloned().collect();
    wanted.extend(from.iter().cloned());
    wanted.extend(actor.iter().cloned());
    wanted.extend(related.iter().cloned());
    let links = load_links(state, viewer, &wanted).await?;
    let sql = format!(
        "SELECT dateCreated FROM {} WHERE id = ?",
        database.table("metamta", "metamta_mail")
    );
    let row = phab_db::sqlx::query(&sql)
        .bind(mail.id)
        .fetch_one(database.pool())
        .await
        .map_err(DbError::from)?;
    let sensitive = is_sensitive(&mail);
    let title = if sensitive {
        "Content Redacted".to_owned()
    } else {
        mail.string_param("subject")
            .map_err(unsupported)?
            .unwrap_or_default()
            .to_owned()
    };
    let detail = Detail {
        date: rows::int(&row, "dateCreated")?,
        sensitive,
        from,
        to,
        cc,
        encrypt,
        headers: delivered_headers(&mail)?,
        actor,
        related,
        links,
        mail,
    };
    // Every handle renders: check them before anything does.
    for phid in detail
        .to
        .iter()
        .chain(&detail.cc)
        .chain(&detail.encrypt)
        .chain(detail.from.iter())
        .chain(detail.actor.iter())
        .chain(detail.related.iter())
    {
        detail.link(phid)?;
    }
    if !sensitive {
        detail.mail.string_param("body").map_err(unsupported)?;
    }

    let chrome = Chrome::load(state, viewer, headers).await?;
    let mut resources = Resources::new(0);
    let must_encrypt = detail.mail.flag("mustEncrypt");
    if must_encrypt {
        resources.init_behavior("phabricator-tooltips");
    }

    // The box of tabs, then the header.
    let mut box_header = Header::new("Mail");
    if let Some(related) = &detail.related {
        let link = detail.link(related)?;
        box_header.action_links.push(Button {
            text: Some("View Object".to_owned()),
            icon: Some(Icon::new("fa-chevron-right")),
            ..Button::link(link.uri.clone())
        });
    }
    let mut tabs_box = ObjectBox::new();
    tabs_box.header = Some(box_header);
    tabs_box.background = Some("phui-box-blue-property".to_owned());
    let detail_ref = &detail;
    let chrome_ref = &chrome;
    tabs_box.children = Box::new(move |resources: &mut Resources| {
        let tabs = vec![
            Tab {
                key: "message".to_owned(),
                name: "Message".to_owned(),
                content: Box::new(move |resources: &mut Resources| {
                    message_tab(resources, chrome_ref, detail_ref)
                }),
                color: None,
            },
            Tab {
                key: "headers".to_owned(),
                name: "Headers".to_owned(),
                content: Box::new(move |resources: &mut Resources| {
                    headers_tab(resources, detail_ref)
                }),
                color: None,
            },
            Tab {
                key: "delivery".to_owned(),
                name: "Delivery".to_owned(),
                content: Box::new(move |resources: &mut Resources| {
                    delivery_tab(resources, delivery_parts, routing)
                }),
                color: None,
            },
            Tab {
                key: "metadata".to_owned(),
                name: "Metadata".to_owned(),
                content: Box::new(move |resources: &mut Resources| {
                    metadata_tab(resources, detail_ref)
                }),
                color: None,
            },
        ];
        tab_group(resources, tabs, "message", false)
    });
    let footer = tabs_box.render(&mut resources);

    let (icon, color) = status_icon(&detail.mail.status);
    let mut tags = Vec::new();
    if must_encrypt {
        tags.push(Tag {
            name: "Must Encrypt".to_owned(),
            icon: Some("fa-shield blue".to_owned()),
            color: Some("blue".to_owned()),
            view: TagView {
                sigils: vec!["has-tooltip".to_owned()],
                metadata: Some(json!({
                    "tip": "Message content can only be transmitted over secure channels.",
                })),
                ..TagView::default()
            },
            ..Tag::default()
        });
    }
    let header = Header {
        icon: Some("fa-envelope".to_owned()),
        status: Some(Tag {
            name: status_name(&detail.mail.status).to_owned(),
            icon: Some(icon.to_owned()),
            color: Some(color.to_owned()),
            ..Tag::default()
        }),
        policy: Some((
            detail.mail.phid.clone(),
            "fa-ban".to_owned(),
            "No One".to_owned(),
        )),
        tags,
        ..Header::new(title.clone())
    }
    .render(&mut resources);
    let body =
        crate::phui::views::two_column_with_footer(&mut resources, &[], "", "", &header, &footer);
    let page = page::Page {
        title,
        application: &MAIL,
        crumb_actions: Vec::new(),
        crumbs: vec![
            Crumb {
                name: MAIL.name.to_owned(),
                href: Some("/mail/".to_owned()),
                icon: Some(MAIL.icon.to_owned()),
            },
            Crumb {
                name: format!("Mail {}", detail.mail.id),
                href: None,
                icon: None,
            },
        ],
        crumbs_border: true,
        nav: None,
        // The controller builds no application menu.
        application_menu: Vec::new(),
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
    fn cursors_are_read() {
        assert_eq!(cursor(None).unwrap(), None);
        assert_eq!(
            cursor(Some("after=1229")).unwrap(),
            Some(Cursor::After(1229))
        );
        assert_eq!(cursor(Some("before=3")).unwrap(), Some(Cursor::Before(3)));
        assert!(cursor(Some("after=x")).is_err());
        assert!(cursor(Some("after=1&before=2")).is_err());
        assert!(cursor(Some("query=x")).is_err());
    }

    #[test]
    fn statuses_have_php_icons() {
        assert_eq!(status_icon("void"), ("fa-trash", "black"));
        assert_eq!(status_icon("other"), ("fa-question-circle", "yellow"));
    }

    #[test]
    fn property_lists_render_their_parts_in_order() {
        let mut resources = Resources::new(0);
        let html = property_list(
            &mut resources,
            vec![
                Part::Properties(vec![(None, "x".to_owned())]),
                Part::Text("t".to_owned()),
            ],
            false,
        );
        assert_eq!(
            html,
            "<div class=\"phui-property-list-section\"><div class=\"phui-property-list-container \
             grouped\"><div class=\"phui-property-list-properties-wrap \"><dl \
             class=\"phui-property-list-properties\"><dt class=\"phui-property-list-key\"> \
             </dt><dd class=\"phui-property-list-value\">x </dd></dl></div></div><div \
             class=\"phui-property-list-text-content\">t</div></div>"
        );
    }
}
