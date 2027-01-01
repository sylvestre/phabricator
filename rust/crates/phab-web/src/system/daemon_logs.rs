//! The daemon logs (`PhabricatorDaemonLogListController`,
//! `PhabricatorDaemonLogViewController`, for administrators) and the pages
//! of a bulk job (`PhabricatorDaemonBulkJobViewController`,
//! `PhabricatorDaemonBulkJobMonitorController`).
//!
//! PHP's log query downgrades the status of daemons it hasn't heard from
//! and saves it (`setAllowStatusWrites(true)`); when a daemon of the page
//! needs that, the page goes to PHP, which writes it. Rust's daemons write
//! no `daemon_log` rows, so the logs are PHP's daemons'.
//!
//! The bulk job page leaves out its timeline; the monitor shows its
//! dialogs as pages and follows the "Continue" post of a finished job.
//! Starting a job (the confirmation's post, `PhabricatorWorkerBulkJobEditor`)
//! and Ajax requests go to PHP, as do job types Rust doesn't know.

use std::sync::Arc;

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::{IntoResponse, Response};
use phab_core::Phid;
use phab_db::sqlx::mysql::MySqlRow;
use phab_db::{Database, DbError, rows};
use serde_json::Value;

use super::daemons::{APPLICATION, daemon_status, navigation};
use super::search_lists::DAEMONS;
use super::{
    Body, Link, PageBuilder, Property, Section, SystemPage, Table, no_query, relative_time,
    thousands,
};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::harbormaster::{self, Scope, method_error};
use crate::login::request::LoginRequest;
use crate::phui::page::{self, Chrome};
use crate::phui::views::{
    Crumb, Header, ListItem, ObjectBox, Tag, property_list, two_column_footer,
};
use crate::phui::{Resources, TagView};
use crate::response::Page;
use crate::shell::Shell;
use crate::state::WebState;
use crate::style::Style;
use crate::time;
use crate::viewer::WebUser;

/// `PhutilDaemonHandle::getHeartbeatEventFrequency()`.
const HEARTBEAT: i64 = 120;

/// A `daemon_log` row.
struct DaemonLog {
    id: i64,
    class: String,
    host: String,
    pid: i64,
    argv: String,
    status: String,
    running_as: String,
    date_created: i64,
    date_modified: i64,
}

impl DaemonLog {
    fn from_row(row: &MySqlRow) -> Result<Self, DbError> {
        Ok(Self {
            id: rows::int(row, "id")?,
            class: rows::text(row, "daemon")?,
            host: rows::text(row, "host")?,
            pid: rows::int(row, "pid")?,
            argv: rows::text(row, "argv")?,
            status: rows::text(row, "status")?,
            running_as: rows::text(row, "runningAsUser").unwrap_or_default(),
            date_created: rows::int(row, "dateCreated")?,
            date_modified: rows::int(row, "dateModified")?,
        })
    }

    /// Whether `willFilterPage()` would change the status (and save it).
    fn is_stale(&self, now: i64) -> bool {
        let running = matches!(self.status.as_str(), "run" | "wait" | "exiting");
        (running && self.date_modified + 3 * HEARTBEAT < now)
            || (self.status == "unknown" && self.date_modified + 30 * HEARTBEAT < now)
    }
}

const LOG_COLUMNS: &str =
    "id, daemon, host, pid, argv, status, runningAsUser, dateCreated, dateModified";

/// The logs of `condition`, newest first, at most `limit`.
async fn load_logs(
    database: &Database,
    condition: &str,
    limit: usize,
) -> Result<Vec<DaemonLog>, DbError> {
    let sql = format!(
        "SELECT {LOG_COLUMNS} FROM {} {condition} ORDER BY id DESC LIMIT {limit}",
        database.table("daemon", "daemon_log")
    );
    phab_db::sqlx::query(&sql)
        .fetch_all(database.pool())
        .await?
        .iter()
        .map(DaemonLog::from_row)
        .collect()
}

/// `GET /daemon/log/`: every daemon, a page of 100.
pub(crate) async fn log_list<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    style: Style,
    headers: HeaderMap,
    uri: Uri,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    super::require_admin(state, &viewer, APPLICATION).await?;
    if style == Style::Phabricator
        && let Some(reason) = page::unsupported_request(uri.query())
    {
        return Err(PageError::Fallback(reason));
    }
    no_query(&uri)?;
    let logs = load_logs(state.database(), "", 101).await?;
    if logs.len() > 100 {
        return Err(PageError::Fallback("more than a page of daemons"));
    }
    if logs.iter().any(|log| log.is_stale(state.now())) {
        return Err(PageError::Fallback("daemon statuses PHP updates"));
    }
    if style == Style::Phabricator {
        return phabricator_log_list(state, &viewer, &headers, &logs).await;
    }
    let rows = logs
        .iter()
        .map(|log| {
            let (icon, label) = daemon_status(&log.status);
            vec![
                log.id.to_string(),
                escape(&log.host),
                log.pid.to_string(),
                format!(
                    "<a href=\"/daemon/log/{}/\">{}</a>",
                    log.id,
                    escape(&log.class)
                ),
                format!("<span class=\"fa {icon}\" aria-hidden=\"true\"></span> {label}"),
                escape(&time::format_utc(log.date_created)),
            ]
        })
        .collect();
    Ok(PageBuilder::new("All Daemons")
        .icon("fa-pied-piper-alt")
        .nav(navigation("log"))
        .section(Section::untitled(Body::Table(Table {
            headers: vec!["ID", "Host", "PPID", "Daemon", "Status", "Launched"],
            rows,
            empty: "No data available".to_owned(),
        })))
        .build(state, &viewer, &uri)
        .into_response())
}

/// `PhabricatorDaemonLogListController` in the Phabricator style: the
/// navigation (with its crumbs), the box of `PhabricatorDaemonLogListView`'s
/// table and the cursor pager, empty on a single page.
async fn phabricator_log_list<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    logs: &[DaemonLog],
) -> Result<Response, PageError> {
    use crate::phui::layout::Table as PhuiTable;
    use crate::phui::page::SideNav;
    use crate::phui::views::Icon;

    let chrome = Chrome::load(state, viewer, headers).await?;
    let mut resources = Resources::new(0);
    let rows: Vec<_> = logs
        .iter()
        .map(|log| {
            let (icon, label, tip) = super::daemons::daemon_status_tip(&log.status);
            (log, icon, label, tip, chrome.datetime(log.date_created))
        })
        .collect();
    let mut items = application_menu();
    items[2]
        .view
        .classes
        .push("phui-list-item-selected".to_owned());
    let nav = SideNav {
        items: items.clone(),
        profile_menu: false,
    };
    // `setCrumbs()` and `appendChild()`: the navigation renders its menu
    // and crumbs, then the box and the pager, whose icons are numbered
    // after the crumbs'.
    let body = crate::phui::page::nav_view(
        &mut resources,
        &nav,
        &[],
        &crumbs("All Daemons".to_owned()),
        false,
        move |resources: &mut Resources| {
            let rows = rows
                .into_iter()
                .map(|(log, icon, label, tip, launched)| {
                    let icon = Icon::new(icon).render(resources);
                    vec![
                        Some(log.id.to_string()),
                        Some(escape(&log.host)),
                        Some(log.pid.to_string()),
                        Some(format!(
                            "<a href=\"/daemon/log/{}/\">{}</a>",
                            log.id,
                            escape(&log.class)
                        )),
                        // `phutil_tag()` with Javelin's attribute names, as
                        // PHP writes them.
                        Some(format!(
                            "<span sigil=\"has-tooltip\" meta=\"{}\">{icon} {label}</span>",
                            escape(tip)
                        )),
                        Some(escape(&launched)),
                    ]
                })
                .collect();
            let table = PhuiTable {
                headers: ["ID", "Host", "PPID", "Daemon", "Status", "Launched"]
                    .into_iter()
                    .map(str::to_owned)
                    .collect(),
                column_classes: vec!["", "", "", "pri", "wide", "right date"],
                rows,
                zebra: true,
                ..PhuiTable::default()
            };
            let mut object_box = ObjectBox::new();
            object_box.header = Some(Header::new("All Daemons"));
            object_box.collapsed = true;
            object_box.children =
                Box::new(move |resources: &mut Resources| table.render(resources));
            let mut body = object_box.render(resources);
            // `AphrontCursorPagerView` without a next or previous page.
            body.push_str("<div class=\"phui-pager-view\"></div>");
            body
        },
    );
    let page = page::Page {
        title: "All Daemons".to_owned(),
        application: &DAEMONS,
        crumb_actions: Vec::new(),
        crumbs: Vec::new(),
        crumbs_border: false,
        nav: None,
        application_menu: items,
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

/// The status tag and its details on a daemon's page.
fn status_details(status: &str) -> (&'static str, String) {
    let unknown = relative_time(3 * HEARTBEAT);
    let dead = relative_time(30 * HEARTBEAT);
    match status {
        "run" => (
            "Running",
            format!(
                "This daemon is running normally and reported a status update recently \
                 (within {unknown})."
            ),
        ),
        "unknown" => (
            "Unknown",
            format!(
                "This daemon has not reported a status update recently (within {unknown}). It \
                 may have exited abruptly. After {dead}, it will be presumed dead."
            ),
        ),
        "dead" => (
            "Dead",
            format!(
                "This daemon did not report a status update for {dead}. It is presumed dead. \
                 Usually, this indicates that the daemon was killed or otherwise exited \
                 abruptly with an error. You may need to restart it."
            ),
        ),
        "wait" => (
            "Waiting",
            format!(
                "This daemon is running normally and reported a status update recently \
                 (within {unknown}). The process is currently waiting to restart, either \
                 because it is hibernating or because it encountered an error."
            ),
        ),
        "exiting" => (
            "Exiting",
            "This daemon is shutting down gracefully.".to_owned(),
        ),
        "exit" => (
            "Exited",
            "This daemon exited normally and is no longer running.".to_owned(),
        ),
        _ => ("", String::new()),
    }
}

/// `getArgv()`, a JSON list joined by newlines.
fn argv_text(argv: &str) -> Result<String, PageError> {
    match serde_json::from_str::<Value>(argv) {
        Ok(Value::Array(items)) => Ok(items
            .iter()
            .map(|item| phab_core::php::string_cast(item).into_owned())
            .collect::<Vec<_>>()
            .join("\n")),
        Ok(Value::String(text)) => Ok(text),
        Ok(Value::Null) => Ok(String::new()),
        _ => Err(PageError::Fallback("unusual daemon arguments")),
    }
}

/// `PhabricatorDaemonController::buildSideNavView()`, as the application
/// menu of the Phabricator style.
pub(super) fn application_menu() -> Vec<ListItem> {
    vec![
        ListItem::label("Daemons"),
        ListItem::link("Console", "/daemon/"),
        ListItem::link("All Daemons", "/daemon/log/"),
        ListItem::label("Bulk Jobs"),
        ListItem::link("Manage Bulk Jobs", "/daemon/bulk/"),
    ]
}

/// The crumbs of a daemon page in the Phabricator style: the
/// application's, then `last`.
pub(super) fn crumbs(last: String) -> Vec<Crumb> {
    vec![
        Crumb {
            name: DAEMONS.name.to_owned(),
            href: Some("/daemon/".to_owned()),
            icon: Some(DAEMONS.icon.to_owned()),
        },
        Crumb {
            name: last,
            href: None,
            icon: None,
        },
    ]
}

/// The icon and color of a daemon's status, on its page.
fn status_look(status: &str) -> Option<(&'static str, &'static str)> {
    Some(match status {
        "unknown" => ("fa-warning", "orange"),
        "run" => ("fa-rocket", "green"),
        "dead" => ("fa-times", "red"),
        "wait" => ("fa-clock-o", "blue"),
        "exiting" => ("fa-check", "yellow"),
        "exit" => ("fa-check", "bluegrey"),
        _ => return None,
    })
}

/// `PhabricatorDaemonLogViewController` in the Phabricator style.
async fn phabricator_log_view<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    log: &DaemonLog,
) -> Result<Response, PageError> {
    let (name, details) = status_details(&log.status);
    let (icon, color) =
        status_look(&log.status).ok_or(PageError::Fallback("a daemon of an unknown status"))?;
    let argv = argv_text(&log.argv)?;
    let chrome = Chrome::load(state, viewer, headers).await?;
    let now = state.now();
    let mut resources = Resources::new(0);
    let properties = vec![
        ("Status Details", escape(&details)),
        ("Daemon Class", escape(&log.class)),
        ("Host", escape(&log.host)),
        ("PID", log.pid.to_string()),
        ("Running as", escape(&log.running_as)),
        ("Started", escape(&chrome.datetime(log.date_created))),
        (
            "Seen",
            escape(&format!(
                "{} ago ({})",
                relative_time(now - log.date_modified),
                chrome.datetime(log.date_modified)
            )),
        ),
        (
            "Argv",
            format!(
                "<textarea style=\"width: 100%; height: 12em;\">{}</textarea>",
                escape(&argv)
            ),
        ),
        (
            "View Full Logs",
            format!("<tt>phabricator/ $ ./bin/phd log --id {}</tt>", log.id),
        ),
    ];
    let mut details_box = ObjectBox::new();
    details_box.header = Some(Header::new("Daemon Details"));
    details_box.background = Some("phui-box-blue-property".to_owned());
    details_box.children =
        // `addPropertyList()`, in its own view.
        Box::new(move |resources: &mut Resources| {
            crate::phui::div("phui-property-list-view ", &property_list(resources, &properties))
        });
    let footer = details_box.render(&mut resources);
    let header = Header {
        icon: Some("fa-pied-piper-alt".to_owned()),
        status: Some(Tag {
            name: name.to_owned(),
            icon: Some(icon.to_owned()),
            color: Some(color.to_owned()),
            view: TagView::default(),
            ..Tag::default()
        }),
        ..Header::new(log.class.clone())
    }
    .render(&mut resources);
    let body = two_column_footer(&mut resources, &header, &footer);
    let page = page::Page {
        title: "Daemon Log".to_owned(),
        application: &DAEMONS,
        crumb_actions: Vec::new(),
        crumbs: crumbs(format!("Daemon {}", log.id)),
        crumbs_border: true,
        nav: None,
        application_menu: application_menu(),
        classes: Vec::new(),
    };
    let html = chrome.render(&mut resources, state.config(), &page, &body, headers)?;
    Ok(page::html_response(state.config(), headers, now, html))
}

/// `GET /daemon/log/<id>/`.
pub(crate) async fn log_view<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path(id): Path<String>,
    style: Style,
    headers: HeaderMap,
    uri: Uri,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    super::require_admin(state, &viewer, APPLICATION).await?;
    if style == Style::Phabricator
        && let Some(reason) = page::unsupported_request(uri.query())
    {
        return Err(PageError::Fallback(reason));
    }
    no_query(&uri)?;
    let id = super::parse_id(&id)?;
    let log = load_logs(state.database(), &format!("WHERE id = {id}"), 1)
        .await?
        .pop()
        .ok_or(PageError::NotFound)?;
    let now = state.now();
    if log.is_stale(now) {
        return Err(PageError::Fallback("daemon statuses PHP updates"));
    }
    if style == Style::Phabricator {
        return phabricator_log_view(state, &viewer, &headers, &log).await;
    }
    let (tag, details) = status_details(&log.status);
    let properties = vec![
        Property::text("Status Details", &details),
        Property::text("Daemon Class", &log.class),
        Property::text("Host", &log.host),
        Property::text("PID", &log.pid.to_string()),
        Property::text("Running as", &log.running_as),
        Property::text("Started", &time::format_utc(log.date_created)),
        Property::text(
            "Seen",
            &format!(
                "{} ago ({})",
                relative_time(now - log.date_modified),
                time::format_utc(log.date_modified)
            ),
        ),
        Property::html(
            "Argv",
            format!(
                "<textarea style=\"width: 100%; height: 12em;\" readonly>{}</textarea>",
                escape(&argv_text(&log.argv)?)
            ),
        ),
        Property::html(
            "View Full Logs",
            format!("<tt>phabricator/ $ ./bin/phd log --id {}</tt>", log.id),
        ),
    ];
    let mut page = PageBuilder::new(log.class.clone())
        .title("Daemon Log")
        .icon("fa-pied-piper-alt")
        .nav(navigation("log"))
        .section(Section::new("Daemon Details", Body::Properties(properties)));
    if !tag.is_empty() {
        page = page.tag(tag);
    }
    Ok(page.build(state, &viewer, &uri).into_response())
}

/// A `worker_bulkjob` row.
struct BulkJob {
    id: i64,
    phid: Phid,
    author_phid: Phid,
    job_type: String,
    status: String,
    parameters: Value,
    size: i64,
    is_silent: bool,
}

impl BulkJob {
    /// `getJobName()`.
    fn job_name(&self) -> Result<&'static str, PageError> {
        match self.job_type.as_str() {
            "transaction.edit" => Ok("Bulk Edit"),
            "export" => Ok("Data Export"),
            _ => Err(PageError::Fallback("a bulk job type not ported")),
        }
    }

    /// `getStatusName()`.
    fn status_name(&self) -> String {
        match self.status.as_str() {
            "confirm" => "Confirming".to_owned(),
            "waiting" => "Waiting".to_owned(),
            "running" => "Running".to_owned(),
            "complete" => "Complete".to_owned(),
            other => other.to_owned(),
        }
    }

    fn manage_uri(&self) -> String {
        format!("/daemon/bulk/view/{}/", self.id)
    }

    /// `getDoneURI()`.
    fn done_uri(&self) -> Result<String, PageError> {
        if self.job_type == "transaction.edit" {
            return match self.parameters.get("doneURI") {
                Some(Value::String(uri)) if uri.starts_with('/') && !uri.starts_with("//") => {
                    Ok(uri.clone())
                }
                _ => Err(PageError::Fallback("an unusual bulk job done URI")),
            };
        }
        Ok(self.manage_uri())
    }
}

/// The bulk job with this ID; everyone may see bulk jobs.
async fn load_job(database: &Database, id: i64) -> Result<Option<BulkJob>, PageError> {
    let sql = format!(
        "SELECT id, phid, authorPHID, jobTypeKey, status, parameters, size, isSilent FROM {} \
         WHERE id = ?",
        database.table("worker", "worker_bulkjob")
    );
    let Some(row) = phab_db::sqlx::query(&sql)
        .bind(id)
        .fetch_optional(database.pool())
        .await
        .map_err(DbError::from)?
    else {
        return Ok(None);
    };
    let parameters = rows::text(&row, "parameters")?;
    Ok(Some(BulkJob {
        id: rows::int(&row, "id")?,
        phid: Phid::new(rows::text(&row, "phid")?),
        author_phid: Phid::new(rows::text(&row, "authorPHID")?),
        job_type: rows::text(&row, "jobTypeKey")?,
        status: rows::text(&row, "status")?,
        parameters: serde_json::from_str(&parameters)
            .map_err(|_| PageError::Fallback("unusual bulk job parameters"))?,
        size: rows::int(&row, "size")?,
        is_silent: rows::flag(&row, "isSilent")?,
    }))
}

/// `GET /daemon/bulk/view/<id>/`.
pub(crate) async fn bulk_view<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path(id): Path<String>,
    uri: Uri,
) -> Result<Page<SystemPage>, PageError> {
    let state = state.as_ref();
    viewer.require_application(state, APPLICATION).await?;
    no_query(&uri)?;
    let id = super::parse_id(&id)?;
    let job = load_job(state.database(), id)
        .await?
        .ok_or(PageError::NotFound)?;
    job.job_name()?;
    let scope = Scope::new(state, &viewer);
    let handles =
        harbormaster::load_handles(state, &scope, std::slice::from_ref(&job.author_phid)).await?;
    let properties = vec![
        Property::html(
            "Author",
            harbormaster::handle(&handles, &job.author_phid).link_html(),
        ),
        Property::text("Status", &job.status_name()),
    ];
    let mut page = PageBuilder::new(format!("Bulk Job {}", job.id))
        .icon("fa-hourglass")
        .section(Section::new("Details", Body::Properties(properties)));
    for link in curtain_actions(state, &scope, &job).await? {
        page = page.side(link);
    }
    Ok(page.build(state, &viewer, &uri))
}

/// `getCurtainActions()` of the job's type.
async fn curtain_actions<S: WebState>(
    state: &S,
    scope: &Scope,
    job: &BulkJob,
) -> Result<Vec<Link>, PageError> {
    if job.job_type != "export" {
        let continue_uri = if job.status == "confirm" {
            format!("/daemon/bulk/monitor/{}/", job.id)
        } else {
            job.done_uri()?
        };
        return Ok(vec![
            Link::new("Continue", continue_uri).icon("fa-arrow-circle-o-right"),
        ]);
    }
    let file_phid = match job.parameters.get("filePHID") {
        None | Some(Value::Null) => None,
        Some(Value::String(phid)) if phid.is_empty() => None,
        Some(Value::String(phid)) => Some(Phid::new(phid.clone())),
        Some(_) => return Err(PageError::Fallback("unusual bulk job parameters")),
    };
    let Some(file_phid) = file_phid else {
        return Ok(vec![
            Link::new("Exporting Data...", "#")
                .icon("fa-download")
                .inactive(true),
        ]);
    };
    let candidates = phab_app_files::load_by_phids(state.database(), &[file_phid]).await?;
    let visible = phab_app_files::search::visible_files(&scope.request(), candidates)
        .await
        .map_err(method_error)?;
    Ok(vec![match visible.first() {
        None => Link::new("Temporary File Expired", "#")
            .icon("fa-download")
            .inactive(true),
        Some(file) => {
            Link::new("Download Data Export", file.download_uri(state.config())).icon("fa-download")
        }
    }])
}

#[derive(Template)]
#[template(path = "bulk_monitor.html")]
pub(crate) struct MonitorPage {
    shell: Shell,
    title: String,
    paragraphs: Vec<String>,
    action: String,
    done: bool,
    submit: Option<&'static str>,
    details: String,
}

/// `getDescriptionForConfirm()`, as HTML paragraphs.
fn confirm_description(job: &BulkJob) -> Vec<String> {
    if job.job_type != "transaction.edit" {
        return Vec::new();
    }
    let mut parts = vec![escape(&format!(
        "You are about to apply a bulk edit which will affect {} object(s).",
        thousands(job.size)
    ))];
    if job.is_silent {
        parts.push(escape(
            "If you start work now, this edit will be applied silently: it will not send mail \
             or publish notifications.",
        ));
    } else {
        parts.push(escape(
            "If you start work now, this edit will send mail and publish notifications \
             normally.",
        ));
        parts.push(escape("To silence this edit, run this command:"));
        parts.push(format!(
            "<tt>phabricator/ $ ./bin/bulk make-silent --id {}</tt>",
            job.id
        ));
        parts.push(escape(
            "After running this command, reload this page to see the new setting.",
        ));
    }
    parts
}

/// `loadTaskStatusCounts()`, in the order of the progress bar.
async fn task_counts(database: &Database, job: &BulkJob) -> Result<Vec<(String, i64)>, DbError> {
    let sql = format!(
        "SELECT status, COUNT(*) N FROM {} WHERE bulkJobPHID = ? GROUP BY status",
        database.table("worker", "worker_bulktask")
    );
    let found: Vec<(String, i64)> = phab_db::sqlx::query(&sql)
        .bind(job.phid.as_str())
        .fetch_all(database.pool())
        .await?
        .iter()
        .map(|row| Ok((rows::text(row, "status")?, rows::int(row, "N")?)))
        .collect::<Result<_, DbError>>()?;
    Ok(found)
}

/// `renderProgress()`, as text.
fn progress(counts: &[(String, i64)]) -> String {
    let parts: Vec<String> = [
        ("done", "Done"),
        ("running", "Running"),
        ("waiting", "Waiting"),
        ("fail", "Failed"),
    ]
    .iter()
    .filter_map(|(status, label)| {
        let size = counts
            .iter()
            .find(|(found, _)| found == status)
            .map_or(0, |(_, size)| *size);
        (size > 0).then(|| format!("{label}: {}", thousands(size)))
    })
    .collect();
    escape(&parts.join(", "))
}

/// `GET|POST /daemon/bulk/monitor/<id>/`.
pub(crate) async fn bulk_monitor<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path(id): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    viewer.require_application(state, APPLICATION).await?;
    let request = LoginRequest::new(method, uri.clone(), headers, &body);
    if request.exists("__ajax__") || request.exists("__wflow__") {
        return Err(PageError::Fallback("a workflow request"));
    }
    let id = super::parse_id(&id)?;
    let job = load_job(state.database(), id)
        .await?
        .ok_or(PageError::NotFound)?;
    job.job_name()?;
    let is_form_post =
        request.is_post() && request.exists("__form__") && !request.exists("__hisec__");
    if is_form_post && !crate::workflow::has_valid_csrf(state, &viewer, &request)? {
        return Err(PageError::Fallback("an invalid CSRF token"));
    }
    if request.nonempty_str("done").is_some_and(|done| done != "0") && is_form_post {
        return Ok(crate::diffusion::redirect(state.config(), &job.done_uri()?));
    }
    let title = format!("Bulk Job {}", job.id);
    let page = |title: String, paragraphs: Vec<String>, done: bool, submit| MonitorPage {
        shell: Shell::for_user(
            state.config(),
            &viewer,
            &title,
            uri.path_and_query().map_or("/", |path| path.as_str()),
        ),
        title,
        paragraphs,
        action: uri.path().to_owned(),
        done,
        submit,
        details: job.manage_uri(),
    };
    if job.status == "confirm" {
        if job.author_phid != viewer.user.phid {
            return Ok(Page(page(
                "Waiting For Confirmation".to_owned(),
                vec![escape(
                    "This job is waiting for confirmation before work begins.",
                )],
                false,
                None,
            ))
            .into_response());
        }
        if is_form_post {
            return Err(PageError::Fallback("starting a bulk job"));
        }
        let mut paragraphs = confirm_description(&job);
        paragraphs.push(escape("Start work on this bulk job?"));
        return Ok(Page(page(
            "Confirm Bulk Job".to_owned(),
            paragraphs,
            false,
            Some("Start Work"),
        ))
        .into_response());
    }
    let mut paragraphs = Vec::new();
    match job.status.as_str() {
        "waiting" => paragraphs.push(escape("This job is waiting for tasks to be queued.")),
        "running" => paragraphs.push(escape("This job is running.")),
        "complete" => paragraphs.push(escape("This job is complete.")),
        _ => {}
    }
    let counts = task_counts(state.database(), &job).await?;
    if !counts.is_empty() {
        paragraphs.push(progress(&counts));
    }
    let complete = job.status == "complete";
    Ok(Page(page(
        format!("{title}: {}", job.status_name()),
        paragraphs,
        complete,
        complete.then_some("Continue"),
    ))
    .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn log(status: &str, seen: i64) -> DaemonLog {
        DaemonLog {
            id: 1,
            class: String::new(),
            host: String::new(),
            pid: 1,
            argv: "[]".to_owned(),
            status: status.to_owned(),
            running_as: String::new(),
            date_created: 0,
            date_modified: seen,
        }
    }

    #[test]
    fn stale_statuses_are_those_php_saves() {
        let now = 100_000;
        assert!(!log("run", now - 300).is_stale(now));
        assert!(log("run", now - 400).is_stale(now));
        assert!(!log("unknown", now - 400).is_stale(now));
        assert!(log("unknown", now - 4000).is_stale(now));
        assert!(!log("dead", now - 100_000).is_stale(now));
        assert!(!log("exit", now - 100_000).is_stale(now));
    }

    #[test]
    fn progress_lists_the_nonempty_states() {
        let counts = vec![("waiting".to_owned(), 2), ("done".to_owned(), 1_500)];
        assert_eq!(progress(&counts), "Done: 1,500, Waiting: 2");
        assert_eq!(argv_text("[\"a\",\"b\"]").unwrap(), "a\nb");
    }
}
