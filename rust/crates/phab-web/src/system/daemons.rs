//! `/daemon/`, read-only: the console (`PhabricatorDaemonConsoleController`)
//! and a task (`PhabricatorWorkerTaskDetailController`), for
//! administrators, and the builtin bulk job queries
//! (`PhabricatorWorkerBulkJobSearchEngine`). The daemon logs and the pages
//! of a bulk job are in [`super::daemon_logs`].
//!
//! PHP's console downgrades the status of daemons it hasn't heard from and
//! saves it; this page computes the same status without writing it.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::{HeaderMap, Uri};
use axum::response::{IntoResponse, Response};
use phab_app_harbormaster::web::has_named_queries;
use phab_core::Phid;
use phab_db::sqlx::mysql::MySqlRow;
use phab_db::{Database, DbError, rows};

use super::{
    Body, Item, Link, List, PageBuilder, Property, Section, SystemPage, Table, no_query,
    relative_time, relative_time_detailed, thousands,
};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::harbormaster::{self, Scope};
use crate::response::Page;
use crate::state::WebState;
use crate::style::Style;
use crate::time;
use crate::viewer::WebUser;

/// `PhabricatorDaemonsApplication`.
pub(crate) const APPLICATION: &str = "PhabricatorDaemonsApplication";

/// `PhabricatorWorkerBulkJobSearchEngine`.
const BULK_ENGINE: &str = "PhabricatorWorkerBulkJobSearchEngine";

/// `PhutilDaemonHandle::getHeartbeatEventFrequency()`.
const HEARTBEAT: i64 = 120;

/// `PhutilDaemonHandle::getWaitBeforeRestart()`.
const WAIT_BEFORE_RESTART: f64 = 5.0;

pub(super) fn navigation(current: &str) -> Vec<Link> {
    vec![
        Link::new("Console", "/daemon/").inactive(current == "console"),
        Link::new("All Daemons", "/daemon/log/").inactive(current == "log"),
        Link::new("Manage Bulk Jobs", "/daemon/bulk/").inactive(current == "bulk"),
    ]
}

/// A row of `worker_activetask` or `worker_archivetask`.
struct Task {
    id: i64,
    class: String,
    lease_owner: Option<String>,
    lease_expires: Option<i64>,
    failure_count: i64,
    priority: i64,
    data_id: i64,
    object_phid: Option<Phid>,
    /// Archived tasks: their result, duration and archive date.
    archived: Option<(i64, i64)>,
}

impl Task {
    fn from_row(row: &MySqlRow, archived: bool) -> Result<Self, DbError> {
        Ok(Self {
            id: rows::int(row, "id")?,
            class: rows::text(row, "taskClass")?,
            lease_owner: rows::opt_text(row, "leaseOwner")?,
            lease_expires: rows::opt_int(row, "leaseExpires")?,
            failure_count: rows::int(row, "failureCount")?,
            priority: rows::int(row, "priority")?,
            data_id: rows::int(row, "dataID")?,
            object_phid: rows::opt_phid(row, "objectPHID")?,
            archived: if archived {
                Some((rows::int(row, "result")?, rows::int(row, "duration")?))
            } else {
                None
            },
        })
    }
}

const TASK_COLUMNS: &str =
    "id, taskClass, leaseOwner, leaseExpires, failureCount, priority, dataID, objectPHID";

async fn active_tasks(
    database: &Database,
    condition: &str,
    order_limit: &str,
) -> Result<Vec<Task>, DbError> {
    let sql = format!(
        "SELECT {TASK_COLUMNS} FROM {} WHERE {condition} {order_limit}",
        database.table("worker", "worker_activetask")
    );
    phab_db::sqlx::query(&sql)
        .fetch_all(database.pool())
        .await?
        .iter()
        .map(|row| Task::from_row(row, false))
        .collect()
}

/// `PhabricatorDaemonTasksTableView`.
fn tasks_table(tasks: &[Task], now: i64, empty: &str) -> Table {
    Table {
        headers: vec![
            "ID", "Class", "Owner", "Expires", "Priority", "Failures", "",
        ],
        rows: tasks
            .iter()
            .map(|task| {
                vec![
                    task.id.to_string(),
                    escape(&task.class),
                    escape(task.lease_owner.as_deref().unwrap_or("")),
                    task.lease_expires
                        .filter(|expires| *expires != 0)
                        .map_or_else(|| "-".to_owned(), |expires| relative_time(expires - now)),
                    task.priority.to_string(),
                    task.failure_count.to_string(),
                    format!(
                        "<a class=\"hm-button\" href=\"/daemon/task/{}/\">View Task</a>",
                        task.id
                    ),
                ]
            })
            .collect(),
        empty: empty.to_owned(),
    }
}

/// The statistics of a task class over the last 15 minutes.
#[derive(Default)]
struct Completed {
    count: i64,
    duration: i64,
    queue_time: i64,
}

/// What the console shows.
struct Console {
    /// The completed task classes: their name, count, average duration
    /// and average queue time.
    completed: Vec<(String, i64, i64, i64)>,
    /// The tasks which failed in the window, if any.
    failures: usize,
    /// The approximate queue utilization, as PHP formats it.
    utilization: Option<String>,
    daemons: Vec<Daemon>,
    /// Whether PHP would save the status of a daemon it downgrades.
    stale: bool,
    /// The queued task classes, with their count.
    queued: Vec<(String, i64)>,
    leased: Vec<Task>,
    upcoming: Vec<Task>,
    triggers: Vec<Trigger>,
}

/// An upcoming trigger: its ID, clock, action, last and next events.
type Trigger = (i64, String, String, Option<i64>, Option<i64>);

/// `GET /daemon/`.
pub(crate) async fn console<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    style: Style,
    headers: HeaderMap,
    uri: Uri,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    super::require_admin(state, &viewer, APPLICATION).await?;
    if style == Style::Phabricator
        && let Some(reason) = crate::phui::page::unsupported_request(uri.query())
    {
        return Err(PageError::Fallback(reason));
    }
    no_query(&uri)?;
    let now = state.now();
    let console = load_console(state.database(), now).await?;
    if style == Style::Phabricator {
        if console.stale {
            return Err(PageError::Fallback("daemon statuses PHP updates"));
        }
        return phabricator_console(state, &viewer, &headers, &console).await;
    }
    Ok(modern_console(state, &viewer, &uri, &console, now).into_response())
}

/// The console's data, without saving the statuses PHP downgrades.
#[allow(clippy::too_many_lines)]
async fn load_console(database: &Database, now: i64) -> Result<Console, PageError> {
    let window_start = now - 15 * 60;
    let lease_overhead = 0.250;

    // `PhabricatorWorkerArchiveTaskQuery::withDateModifiedSince()`, by ID.
    let sql = format!(
        "SELECT taskClass, duration, dateCreated, dateModified, archivedEpoch FROM {} \
         WHERE dateModified > ? ORDER BY id DESC",
        database.table("worker", "worker_archivetask")
    );
    let completed_rows = phab_db::sqlx::query(&sql)
        .bind(window_start)
        .fetch_all(database.pool())
        .await
        .map_err(DbError::from)?;
    let mut usage_total = 0.0;
    let mut usage_start = i64::MAX;
    let mut completed: Vec<(String, Completed)> = Vec::new();
    for row in &completed_rows {
        let class = rows::text(row, "taskClass")?;
        let duration = rows::int(row, "duration")?;
        let created = rows::int(row, "dateCreated")?;
        let modified = rows::int(row, "dateModified")?;
        let archived = rows::opt_int(row, "archivedEpoch")?.unwrap_or(0);
        let index = if let Some(index) = completed.iter().position(|(name, _)| *name == class) {
            index
        } else {
            completed.push((class, Completed::default()));
            completed.len() - 1
        };
        let info = &mut completed[index].1;
        info.count += 1;
        info.duration += duration;
        #[allow(clippy::cast_precision_loss)]
        {
            usage_total += lease_overhead + duration as f64 / 1_000_000.0;
        }
        usage_start = usage_start.min(modified);
        let queue_seconds = archived - created;
        if queue_seconds > 0 {
            #[allow(clippy::cast_precision_loss)]
            let exclusive = (queue_seconds * 1_000_000 - duration) as f64 / 1_000_000.0;
            #[allow(clippy::cast_possible_truncation)]
            {
                info.queue_time += exclusive.floor() as i64;
            }
        }
    }
    // `isort($completed_info, 'n')`: ascending count, stable.
    completed.sort_by_key(|(_, info)| info.count);
    let completed = completed
        .into_iter()
        .map(|(class, info)| {
            (
                class,
                info.count,
                info.duration / info.count,
                info.queue_time / info.count,
            )
        })
        .collect();
    let failed = active_tasks(
        database,
        &format!("failureTime > {window_start}"),
        "ORDER BY id",
    )
    .await?;
    if !failed.is_empty() {
        #[allow(clippy::cast_precision_loss)]
        {
            usage_total += WAIT_BEFORE_RESTART * failed.len() as f64 * 2.0;
        }
        let sql = format!(
            "SELECT MIN(failureTime) AS first FROM {} WHERE failureTime > ?",
            database.table("worker", "worker_activetask")
        );
        // `failureTime` is unsigned: decoded as `rows` does.
        let first = rows::opt_int(
            &phab_db::sqlx::query(&sql)
                .bind(window_start)
                .fetch_one(database.pool())
                .await
                .map_err(DbError::from)?,
            "first",
        )?;
        if let Some(first) = first {
            usage_start = usage_start.min(first);
        }
    }

    let (daemons, stale) = alive_daemons(database, now).await?;
    let taskmasters = daemons
        .iter()
        .filter(|daemon| daemon.class == "PhabricatorTaskmasterDaemon")
        .count();
    let utilization = (taskmasters > 0 && usage_total > 0.0).then(|| {
        #[allow(clippy::cast_precision_loss)]
        let available = taskmasters as f64 * (now - usage_start).max(15) as f64;
        format!("{:.1}%", 100.0 * usage_total / available)
    });

    let sql = format!(
        "SELECT taskClass, COUNT(*) AS n FROM {} GROUP BY taskClass ORDER BY n DESC",
        database.table("worker", "worker_activetask")
    );
    let queued = phab_db::sqlx::query(&sql)
        .fetch_all(database.pool())
        .await
        .map_err(DbError::from)?
        .iter()
        .map(|row| Ok((rows::text(row, "taskClass")?, rows::int(row, "n")?)))
        .collect::<Result<_, DbError>>()?;

    let leased = active_tasks(
        database,
        &format!("leaseOwner IS NOT NULL AND leaseExpires >= {now}"),
        "ORDER BY priority ASC, id ASC LIMIT 100",
    )
    .await?;
    // `PhabricatorWorkerLeaseQuery` without a lease: unleased tasks, then
    // expired ones.
    let mut upcoming = active_tasks(
        database,
        "leaseOwner IS NULL",
        "ORDER BY priority ASC, id ASC LIMIT 10",
    )
    .await?;
    if upcoming.len() < 10 {
        let more = active_tasks(
            database,
            &format!("leaseExpires < {now}"),
            &format!("ORDER BY leaseExpires ASC LIMIT {}", 10 - upcoming.len()),
        )
        .await?;
        upcoming.extend(more);
    }

    let sql = format!(
        "SELECT t.id, t.clockClass, t.actionClass, e.lastEventEpoch, e.nextEventEpoch \
         FROM {} t JOIN {} e ON e.triggerID = t.id WHERE e.nextEventEpoch >= 0 \
         ORDER BY e.nextEventEpoch ASC, e.id ASC LIMIT 10",
        database.table("worker", "worker_trigger"),
        database.table("worker", "worker_triggerevent"),
    );
    let triggers = phab_db::sqlx::query(&sql)
        .fetch_all(database.pool())
        .await
        .map_err(DbError::from)?
        .iter()
        .map(|row| {
            let date = |epoch: Option<i64>| epoch.filter(|epoch| *epoch != 0);
            Ok((
                rows::int(row, "id")?,
                rows::text(row, "clockClass")?,
                rows::text(row, "actionClass")?,
                date(rows::opt_int(row, "lastEventEpoch")?),
                date(rows::opt_int(row, "nextEventEpoch")?),
            ))
        })
        .collect::<Result<_, DbError>>()?;
    Ok(Console {
        completed,
        failures: failed.len(),
        utilization,
        daemons,
        stale,
        queued,
        leased,
        upcoming,
        triggers,
    })
}

/// The console in the modern style.
#[allow(clippy::too_many_lines)]
fn modern_console<S: WebState>(
    state: &S,
    viewer: &WebUser,
    uri: &Uri,
    console: &Console,
    now: i64,
) -> Page<SystemPage> {
    let mut rows = Vec::new();
    for (class, count, duration, queue_time) in &console.completed {
        rows.push(vec![
            escape(class),
            thousands(*count),
            format!("{} us", thousands(*duration)),
            format!("{} s", thousands(*queue_time)),
        ]);
    }
    if console.failures > 0 {
        rows.push(vec![
            "<em>Temporary Failures</em>".to_owned(),
            console.failures.to_string(),
            String::new(),
            String::new(),
        ]);
    }
    if let Some(utilization) = &console.utilization {
        rows.push(vec![
            "<em>Queue Utilization (Approximate)</em>".to_owned(),
            utilization.clone(),
            String::new(),
            String::new(),
        ]);
    }
    let daemons = &console.daemons;
    let completed_table = Table {
        headers: vec!["Class", "Count", "Average Duration", "Average Queue Time"],
        rows,
        empty: "No tasks have completed in the last 15 minutes.".to_owned(),
    };

    let daemon_table = Table {
        headers: vec!["ID", "Host", "PPID", "Daemon", "Status", "Launched"],
        rows: daemons
            .iter()
            .map(|daemon| {
                let (icon, label) = daemon_status(&daemon.status);
                vec![
                    daemon.id.to_string(),
                    escape(&daemon.host),
                    daemon.pid.to_string(),
                    format!(
                        "<a href=\"/daemon/log/{}/\">{}</a>",
                        daemon.id,
                        escape(&daemon.class)
                    ),
                    format!("<span class=\"fa {icon}\" aria-hidden=\"true\"></span> {label}"),
                    escape(&time::format_utc(daemon.date_created)),
                ]
            })
            .collect(),
        empty: "No data available".to_owned(),
    };
    let queued = console
        .queued
        .iter()
        .map(|(class, count)| vec![escape(class), thousands(*count)])
        .collect();
    let leased = &console.leased;
    let upcoming = &console.upcoming;
    let date = |epoch: Option<i64>| {
        epoch.map_or_else(String::new, |epoch| escape(&time::format_utc(epoch)))
    };
    let triggers = console
        .triggers
        .iter()
        .map(|(id, clock, action, last, next)| {
            vec![
                id.to_string(),
                escape(clock),
                escape(action),
                date(*last),
                date(*next),
            ]
        })
        .collect();

    PageBuilder::new("Console")
        .icon("fa-pied-piper-alt")
        .nav(navigation("console"))
        .section(Section::new(
            "Recently Completed Tasks (Last 15m)",
            Body::Table(completed_table),
        ))
        .section(Section::new("Active Daemons", Body::Table(daemon_table)))
        .section(Section::new(
            "Queued Tasks",
            Body::Table(Table {
                headers: vec!["Class", "Count"],
                rows: queued,
                empty: "Task queue is empty.".to_owned(),
            }),
        ))
        .section(Section::new(
            "Leased Tasks",
            Body::Table(tasks_table(leased, now, "No tasks are leased by workers.")),
        ))
        .section(Section::new(
            "Next In Queue",
            Body::Table(tasks_table(upcoming, now, "Task queue is empty.")),
        ))
        .section(Section::new(
            "Upcoming Triggers",
            Body::Table(Table {
                headers: vec!["ID", "Clock", "Action", "Last", "Next"],
                rows: triggers,
                empty: "There are no upcoming event triggers.".to_owned(),
            }),
        ))
        .build(state, viewer, uri)
}

/// `PhabricatorDaemonLogListView`'s icon, label and tooltip of a status.
pub(super) fn daemon_status_tip(status: &str) -> (&'static str, &'static str, &'static str) {
    match status {
        "run" => ("fa-rocket green", "Running", "This daemon is running."),
        "dead" => (
            "fa-warning red",
            "Dead",
            "This daemon has been lost or exited uncleanly, and is presumed dead.",
        ),
        "exiting" => ("fa-check", "Shutting Down", "This daemon is shutting down."),
        "exit" => ("fa-check grey", "Exited", "This daemon exited cleanly."),
        "wait" => (
            "fa-clock-o blue",
            "Waiting",
            "This daemon encountered an error recently and is waiting a moment to restart.",
        ),
        _ => (
            "fa-warning orange",
            "Unknown",
            "This daemon has not reported its status recently. It may have exited uncleanly.",
        ),
    }
}

/// `PhabricatorDaemonTasksTableView` in the Phabricator style.
fn phabricator_tasks_table(tasks: &[Task], now: i64, no_data: &str) -> crate::phui::layout::Table {
    let rows = tasks
        .iter()
        .map(|task| {
            vec![
                Some(task.id.to_string()),
                Some(escape(&task.class)),
                task.lease_owner.as_deref().map(escape),
                Some(
                    task.lease_expires
                        .filter(|expires| *expires != 0)
                        .map_or_else(|| "-".to_owned(), |expires| relative_time(expires - now)),
                ),
                Some(task.priority.to_string()),
                Some(task.failure_count.to_string()),
                Some(format!(
                    "<a href=\"/daemon/task/{}/\" class=\"button small button-grey\">View Task</a>",
                    task.id
                )),
            ]
        })
        .collect();
    crate::phui::layout::Table {
        headers: [
            "ID", "Class", "Owner", "Expires", "Priority", "Failures", "",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect(),
        column_classes: vec!["n", "wide", "", "", "n", "n", "action"],
        rows,
        zebra: true,
        no_data: Some(no_data.to_owned()),
        ..crate::phui::layout::Table::default()
    }
}

/// `PhabricatorDaemonConsoleController` in the Phabricator style.
#[allow(clippy::too_many_lines)]
async fn phabricator_console<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    console: &Console,
) -> Result<Response, PageError> {
    use crate::phui::Resources;
    use crate::phui::layout::Table as PhuiTable;
    use crate::phui::page::{self, Chrome, SideNav};
    use crate::phui::views::{Header, Icon, ObjectBox};

    let chrome = Chrome::load(state, viewer, headers).await?;
    let now = state.now();
    let mut resources = Resources::new(0);
    // The crumbs are the navigation's first child, rendered before the rest.
    let crumbs = crate::phui::views::crumbs(
        &mut resources,
        &[],
        &super::daemon_logs::crumbs("Console".to_owned()),
        false,
    );
    let strings = |names: &[&str]| names.iter().map(|name| (*name).to_owned()).collect();

    let mut rows: Vec<Vec<Option<String>>> = console
        .completed
        .iter()
        .map(|(class, count, duration, queue_time)| {
            vec![
                Some(escape(class)),
                Some(thousands(*count)),
                Some(format!("{} us", thousands(*duration))),
                Some(format!("{} s", thousands(*queue_time))),
            ]
        })
        .collect();
    if console.failures > 0 {
        rows.push(vec![
            Some("<em>Temporary Failures</em>".to_owned()),
            Some(console.failures.to_string()),
            None,
            None,
        ]);
    }
    if let Some(utilization) = &console.utilization {
        rows.push(vec![
            Some("<em>Queue Utilization (Approximate)</em>".to_owned()),
            Some(escape(utilization)),
            None,
            None,
        ]);
    }
    let completed = PhuiTable {
        headers: strings(&["Class", "Count", "Average Duration", "Average Queue Time"]),
        column_classes: vec!["wide", "n", "n", "n"],
        rows,
        zebra: true,
        no_data: Some("No tasks have completed in the last 15 minutes.".to_owned()),
        ..PhuiTable::default()
    };

    let mut daemon_rows = Vec::new();
    for daemon in &console.daemons {
        let (icon, label, tip) = daemon_status_tip(&daemon.status);
        let icon = Icon::new(icon).render(&mut resources);
        daemon_rows.push(vec![
            Some(daemon.id.to_string()),
            Some(escape(&daemon.host)),
            Some(daemon.pid.to_string()),
            Some(format!(
                "<a href=\"/daemon/log/{}/\">{}</a>",
                daemon.id,
                escape(&daemon.class)
            )),
            // `phutil_tag()` with Javelin's attribute names, as PHP writes them.
            Some(format!(
                "<span sigil=\"has-tooltip\" meta=\"{}\">{icon} {label}</span>",
                escape(tip)
            )),
            Some(escape(&chrome.datetime(daemon.date_created))),
        ]);
    }
    let daemons = PhuiTable {
        headers: strings(&["ID", "Host", "PPID", "Daemon", "Status", "Launched"]),
        column_classes: vec!["", "", "", "pri", "wide", "right date"],
        rows: daemon_rows,
        zebra: true,
        ..PhuiTable::default()
    };

    let queued = PhuiTable {
        headers: strings(&["Class", "Count"]),
        column_classes: vec!["wide", "n"],
        rows: console
            .queued
            .iter()
            .map(|(class, count)| vec![Some(escape(class)), Some(thousands(*count))])
            .collect(),
        zebra: true,
        no_data: Some("Task queue is empty.".to_owned()),
        ..PhuiTable::default()
    };
    let leased = phabricator_tasks_table(&console.leased, now, "No tasks are leased by workers.");
    let upcoming = phabricator_tasks_table(&console.upcoming, now, "Task queue is empty.");
    let date = |epoch: &Option<i64>| epoch.map(|epoch| escape(&chrome.datetime(epoch)));
    let triggers = PhuiTable {
        headers: strings(&["ID", "Clock", "Action", "Last", "Next"]),
        column_classes: vec!["", "", "wide", "date", "date"],
        rows: console
            .triggers
            .iter()
            .map(|(id, clock, action, last, next)| {
                vec![
                    Some(id.to_string()),
                    Some(escape(clock)),
                    Some(escape(action)),
                    date(last),
                    date(next),
                ]
            })
            .collect(),
        zebra: true,
        no_data: Some("There are no upcoming event triggers.".to_owned()),
        ..PhuiTable::default()
    };

    let mut body = crumbs;
    for (title, table) in [
        ("Recently Completed Tasks (Last 15m)", completed),
        ("Active Daemons", daemons),
        ("Queued Tasks", queued),
        ("Leased Tasks", leased),
        ("Next In Queue", upcoming),
        ("Upcoming Triggers", triggers),
    ] {
        let mut object_box = ObjectBox::new();
        object_box.header = Some(Header::new(title));
        object_box.collapsed = true;
        object_box.children = Box::new(move |resources: &mut Resources| table.render(resources));
        body.push_str(&object_box.render(&mut resources));
    }

    let mut items = super::daemon_logs::application_menu();
    items[1]
        .view
        .classes
        .push("phui-list-item-selected".to_owned());
    let mut page = page::Page {
        title: "Console".to_owned(),
        application: &super::search_lists::DAEMONS,
        crumb_actions: Vec::new(),
        crumbs: Vec::new(),
        crumbs_border: false,
        nav: Some(SideNav {
            items: items.clone(),
            profile_menu: false,
        }),
        application_menu: items,
        classes: Vec::new(),
    };
    // The navigation is the page's content, which holds the crumbs.
    let body = Chrome::side_nav(&mut resources, &page, &body);
    page.nav = None;
    let html = chrome.render(&mut resources, state.config(), &page, &body, headers)?;
    Ok(page::html_response(state.config(), headers, now, html))
}

/// A `daemon_log` row.
struct Daemon {
    id: i64,
    class: String,
    host: String,
    pid: i64,
    status: String,
    date_created: i64,
}

/// `PhabricatorDaemonLogQuery` with `STATUS_ALIVE`: the status downgraded
/// for daemons not heard from (`willFilterPage()`), without saving it,
/// and whether PHP would save one.
async fn alive_daemons(database: &Database, now: i64) -> Result<(Vec<Daemon>, bool), DbError> {
    let sql = format!(
        "SELECT id, daemon, host, pid, status, dateCreated, dateModified FROM {} \
         WHERE status IN ('unknown', 'run', 'wait', 'exiting') ORDER BY id DESC",
        database.table("daemon", "daemon_log")
    );
    let mut daemons = Vec::new();
    let mut stale = false;
    for row in phab_db::sqlx::query(&sql)
        .fetch_all(database.pool())
        .await?
    {
        let mut status = rows::text(&row, "status")?;
        let seen = rows::int(&row, "dateModified")?;
        let running = matches!(status.as_str(), "run" | "wait" | "exiting");
        if running && seen + 3 * HEARTBEAT < now {
            "unknown".clone_into(&mut status);
            stale = true;
        }
        if status == "unknown" && seen + 30 * HEARTBEAT < now {
            stale = true;
            continue;
        }
        daemons.push(Daemon {
            id: rows::int(&row, "id")?,
            class: rows::text(&row, "daemon")?,
            host: rows::text(&row, "host")?,
            pid: rows::int(&row, "pid")?,
            status,
            date_created: rows::int(&row, "dateCreated")?,
        });
    }
    Ok((daemons, stale))
}

/// `PhabricatorDaemonLogListView`'s icon and label of a status.
pub(super) fn daemon_status(status: &str) -> (&'static str, &'static str) {
    match status {
        "run" => ("fa-rocket remarkup-icon-green", "Running"),
        "dead" => ("fa-warning remarkup-icon-red", "Dead"),
        "exiting" => ("fa-check", "Shutting Down"),
        "exit" => ("fa-check", "Exited"),
        "wait" => ("fa-clock-o remarkup-icon-blue", "Waiting"),
        _ => ("fa-warning remarkup-icon-orange", "Unknown"),
    }
}

/// The wait before a retry, given the failure count.
type WaitBeforeRetry = fn(i64) -> Option<i64>;

/// `getMaximumRetryCount()` and `getWaitBeforeRetry()` of the task
/// classes which override them.
fn retry_policy(class: &str) -> (Option<i64>, WaitBeforeRetry) {
    match class {
        "PhabricatorMetaMTAWorker" => (Some(250), |failures| Some(failures * 15)),
        "FeedPublisherHTTPWorker" => (None, |failures| Some(failures.max(1) * 60)),
        "ReviewHelperAutoRequestWorker" | "RevisionMergeConflictWorker" => (Some(2), |_| None),
        _ => (None, |_| None),
    }
}

/// The task classes whose `renderForDisplay()` links objects, or which
/// subclass a class overriding the retries.
fn displays_data_of_its_own(class: &str) -> bool {
    matches!(
        class,
        "HarbormasterBuildWorker"
            | "HarbormasterTargetWorker"
            | "PhabricatorRepositoryCommitParserWorker"
            | "PhabricatorRepositoryCommitPublishWorker"
            | "PhabricatorRepositoryGitCommitMessageParserWorker"
            | "PhabricatorRepositoryGitCommitChangeParserWorker"
            | "PhabricatorRepositoryMercurialCommitMessageParserWorker"
            | "PhabricatorRepositoryMercurialCommitChangeParserWorker"
            | "PhabricatorRepositoryCommitHeraldWorker"
            | "PhabricatorRepositoryCommitOwnersWorker"
    ) || class.starts_with("FeedPublisher")
        && class != "FeedPublisherWorker"
        && class != "FeedPublisherHTTPWorker"
}

/// `GET /daemon/task/<id>/`.
#[allow(clippy::too_many_lines)]
pub(crate) async fn task<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path(id): Path<String>,
    style: Style,
    headers: HeaderMap,
    uri: Uri,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    super::require_admin(state, &viewer, APPLICATION).await?;
    let phabricator = style == Style::Phabricator;
    if phabricator && let Some(reason) = crate::phui::page::unsupported_request(uri.query()) {
        return Err(PageError::Fallback(reason));
    }
    no_query(&uri)?;
    let id = super::parse_id(&id)?;
    let database = state.database();
    let now = state.now();
    let mut task = active_tasks(database, &format!("id = {id}"), "")
        .await?
        .pop();
    if task.is_none() {
        let sql = format!(
            "SELECT {TASK_COLUMNS}, result, duration FROM {} WHERE id = ?",
            database.table("worker", "worker_archivetask")
        );
        task = phab_db::sqlx::query(&sql)
            .bind(id)
            .fetch_optional(database.pool())
            .await
            .map_err(DbError::from)?
            .as_ref()
            .map(|row| Task::from_row(row, true))
            .transpose()?;
    }
    let Some(task) = task else {
        if phabricator {
            let title = "Task Does Not Exist".to_owned();
            return phabricator_task(
                state,
                &viewer,
                &headers,
                (title, format!("Task {id} Missing")),
                None,
            )
            .await;
        }
        return Ok(PageBuilder::new(format!("Task {id} Missing"))
            .title("Task Does Not Exist")
            .icon("fa-sort")
            .section(Section::new(
                "No Such Task",
                Body::Notice("This task may have recently been garbage collected.".to_owned()),
            ))
            .build(state, &viewer, &uri)
            .into_response());
    };
    if displays_data_of_its_own(&task.class) {
        return Err(PageError::Fallback("the data of a task class not ported"));
    }

    let mut properties = Vec::new();
    if let Some(object) = &task.object_phid {
        let handles = harbormaster::load_handles(
            state,
            &Scope::new(state, &viewer),
            std::slice::from_ref(object),
        )
        .await?;
        let handle = harbormaster::handle(&handles, object);
        // `isComplete()`: the object exists and the viewer can see it.
        if let Some(uri) = &handle.uri {
            let link = if phabricator {
                if object.phid_type() == phab_core::PhidType::USER {
                    return Err(PageError::Fallback("a task about a user"));
                }
                // `renderLink()`: the full name.
                let class = if handle.closed {
                    "phui-handle handle-status-closed"
                } else {
                    "phui-handle"
                };
                format!(
                    "<a href=\"{}\" class=\"{class}\">{}</a>",
                    escape(uri),
                    escape(&handle.full_name)
                )
            } else {
                handle.link_html()
            };
            properties.push(Property::html("Object", link));
        }
    }
    let status = match task.archived {
        None => "Queued",
        Some((0, _)) => "Complete",
        Some((1, _)) => "Failed",
        Some((2, _)) => "Cancelled",
        Some(_) => return Err(PageError::Fallback("a task of an unknown status")),
    };
    properties.push(Property::text("Task Status", status));
    properties.push(Property::text("Task Class", &task.class));
    let expires = task.lease_expires.filter(|expires| *expires != 0);
    properties.push(match expires {
        Some(expires) if expires > now => Property::text("Lease Status", "Leased"),
        Some(_) => Property::text("Lease Status", "Lease Expired"),
        None => Property::html("Lease Status", "<em>Not Leased</em>".to_owned()),
    });
    let owner = task
        .lease_owner
        .as_deref()
        .filter(|owner| !owner.is_empty());
    properties.push(match owner {
        Some(owner) => Property::text("Lease Owner", owner),
        None => Property::html("Lease Owner", "<em>None</em>".to_owned()),
    });
    properties.push(match (expires, owner) {
        (Some(expires), Some(_)) => {
            Property::text("Lease Expires", &relative_time_detailed(expires - now))
        }
        _ => Property::html("Lease Expires", "<em>None</em>".to_owned()),
    });
    properties.push(match task.archived {
        Some((_, duration)) => Property::text("Duration", &format!("{} us", thousands(duration))),
        None => Property::html("Duration", "<em>Not Completed</em>".to_owned()),
    });
    if task.class == "PhabricatorMetaMTAWorker" {
        let data = task_data(database, task.data_id).await?;
        properties.push(Property::html(
            "Data",
            format!(
                "<pre>phabricator/ $ ./bin/mail show-outbound --id {}</pre>",
                escape(&phab_core::php::string_cast(&data))
            ),
        ));
    }

    let (maximum, wait) = retry_policy(&task.class);
    let mut retries = vec![Property::text(
        "Failure Count",
        &task.failure_count.to_string(),
    )];
    retries.push(match maximum {
        Some(maximum) => Property::text("Maximum Retries", &maximum.to_string()),
        None => Property::html("Maximum Retries", "<em>Retries Forever</em>".to_owned()),
    });
    let limit = maximum.unwrap_or(i64::MAX);
    let mut next = Vec::new();
    let mut failures = task.failure_count;
    while failures < limit {
        next.push(wait(failures).unwrap_or(60));
        failures += 1;
        if next.len() > 10 {
            break;
        }
    }
    let retries_after = if next.is_empty() {
        "No More Retries".to_owned()
    } else {
        let mut cumulative = 0;
        let mut parts: Vec<String> = next
            .iter()
            .map(|duration| {
                cumulative += duration;
                relative_time(cumulative)
            })
            .collect();
        if failures != limit {
            parts.push("...".to_owned());
        }
        parts.join(", ")
    };
    retries.push(Property::text("Retries After", &retries_after));

    let title = format!("Task {}", task.id);
    let heading = format!("Task {}: {}", task.id, task.class);
    if phabricator {
        return phabricator_task(
            state,
            &viewer,
            &headers,
            (title, heading),
            Some([properties, retries]),
        )
        .await;
    }
    Ok(PageBuilder::new(heading)
        .title(title.clone())
        .icon("fa-sort")
        .section(Section::new(title, Body::Properties(properties)))
        .section(Section::new("Retries", Body::Properties(retries)))
        .build(state, &viewer, &uri)
        .into_response())
}

/// `PhabricatorWorkerTaskDetailController` in the Phabricator style: the
/// task's properties and its retries, under its title and heading, or
/// `None` for a task which doesn't exist.
async fn phabricator_task<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    (title, heading): (String, String),
    boxes: Option<[Vec<Property>; 2]>,
) -> Result<Response, PageError> {
    use crate::phui::Resources;
    use crate::phui::page::Chrome;
    use crate::phui::views::{Header, ObjectBox, info_view, property_list_view_html};

    let chrome = Chrome::load(state, viewer, headers).await?;
    let mut resources = Resources::new(0);
    let Some([properties, retries]) = boxes else {
        let footer = info_view(
            &mut resources,
            "nodata",
            Some("No Such Task"),
            "<p>This task may have recently been garbage collected.</p>",
        );
        return phabricator_task_page(
            state,
            headers,
            &chrome,
            (resources, title, heading),
            &footer,
        );
    };
    let mut footer = String::new();
    for (name, list) in [(title.clone(), properties), ("Retries".to_owned(), retries)] {
        let list: Vec<(String, String)> = list
            .into_iter()
            .map(|property| (escape(&property.label), property.value_html))
            .collect();
        let mut object_box = ObjectBox::new();
        object_box.header = Some(Header::new(name));
        object_box.background = Some("phui-box-blue-property".to_owned());
        object_box.children = Box::new(move |resources: &mut Resources| {
            // `addPropertyList()`, in its own view.
            crate::phui::div(
                "phui-property-list-view ",
                &property_list_view_html(resources, &list, false),
            )
        });
        footer.push_str(&object_box.render(&mut resources));
    }
    phabricator_task_page(
        state,
        headers,
        &chrome,
        (resources, title, heading),
        &footer,
    )
}

/// The page of [`phabricator_task()`], around its `footer`.
fn phabricator_task_page<S: WebState>(
    state: &S,
    headers: &HeaderMap,
    chrome: &crate::phui::page::Chrome,
    (mut resources, title, heading): (crate::phui::Resources, String, String),
    footer: &str,
) -> Result<Response, PageError> {
    use crate::phui::page;
    use crate::phui::views::{Header, two_column_footer};

    let header = Header {
        icon: Some("fa-sort".to_owned()),
        ..Header::new(heading)
    }
    .render(&mut resources);
    let body = two_column_footer(&mut resources, &header, footer);
    let page = page::Page {
        title: title.clone(),
        application: &super::search_lists::DAEMONS,
        crumb_actions: Vec::new(),
        crumbs: super::daemon_logs::crumbs(title),
        crumbs_border: true,
        nav: None,
        application_menu: super::daemon_logs::application_menu(),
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

/// `worker_taskdata.data`, decoded.
async fn task_data(database: &Database, id: i64) -> Result<serde_json::Value, PageError> {
    let sql = format!(
        "SELECT data FROM {} WHERE id = ?",
        database.table("worker", "worker_taskdata")
    );
    let row = phab_db::sqlx::query(&sql)
        .bind(id)
        .fetch_optional(database.pool())
        .await
        .map_err(DbError::from)?;
    Ok(match row {
        Some(row) => rows::json(&row, "data")?,
        None => serde_json::Value::Null,
    })
}

/// `GET /daemon/bulk/`.
pub(crate) async fn bulk<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    style: Style,
    headers: HeaderMap,
    uri: Uri,
) -> Result<Response, PageError> {
    if style == Style::Phabricator {
        return super::search_lists::bulk_jobs(
            state.as_ref(),
            &viewer,
            &headers,
            uri.path(),
            None,
            uri.query(),
        )
        .await;
    }
    // A logged-out visitor (`shouldAllowPublic()`): the Phabricator style only.
    viewer.require_logged_in()?;
    viewer.require_application(&*state, APPLICATION).await?;
    if has_named_queries(state.database(), &viewer.user.phid, BULK_ENGINE).await? {
        return Err(PageError::Fallback("saved bulk job queries"));
    }
    // The first builtin query: "Authored Jobs" for logged-in viewers.
    bulk_list(state.as_ref(), &viewer, "authored", &uri)
        .await
        .map(IntoResponse::into_response)
}

/// `GET /daemon/bulk/query/<key>/`.
pub(crate) async fn bulk_query<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    style: Style,
    headers: HeaderMap,
    Path(key): Path<String>,
    uri: Uri,
) -> Result<Response, PageError> {
    if style == Style::Phabricator {
        // The 404 of a query a logged-out visitor doesn't have ("Authored
        // Jobs") is the same page as for users.
        return crate::error_pages::shown_to_visitors(
            super::search_lists::bulk_jobs(
                state.as_ref(),
                &viewer,
                &headers,
                uri.path(),
                Some(&key),
                uri.query(),
            )
            .await,
        );
    }
    viewer.require_logged_in()?;
    viewer.require_application(&*state, APPLICATION).await?;
    let key = match key.as_str() {
        "authored" => "authored",
        "all" => "all",
        _ => return Err(PageError::Fallback("a saved bulk job query")),
    };
    bulk_list(state.as_ref(), &viewer, key, &uri)
        .await
        .map(IntoResponse::into_response)
}

/// The jobs of a builtin query, newest first, a page of 100.
async fn bulk_list<S: WebState>(
    state: &S,
    viewer: &WebUser,
    key: &'static str,
    uri: &Uri,
) -> Result<Page<SystemPage>, PageError> {
    no_query(uri)?;
    let database = state.database();
    let author = if key == "authored" {
        "WHERE authorPHID = ?"
    } else {
        ""
    };
    let sql = format!(
        "SELECT id, jobTypeKey, status, size, dateCreated FROM {} {author} \
         ORDER BY id DESC LIMIT 101",
        database.table("worker", "worker_bulkjob")
    );
    let mut query = phab_db::sqlx::query(&sql);
    if key == "authored" {
        query = query.bind(viewer.user.phid.as_str());
    }
    let found = query
        .fetch_all(database.pool())
        .await
        .map_err(DbError::from)?;
    if found.len() > 100 {
        return Err(PageError::Fallback("more than a page of bulk jobs"));
    }
    let mut items = Vec::new();
    for row in &found {
        let id = rows::int(row, "id")?;
        let name = match rows::text(row, "jobTypeKey")?.as_str() {
            "transaction.edit" => "Bulk Edit",
            "export" => "Data Export",
            _ => return Err(PageError::Fallback("a bulk job type not ported")),
        };
        let status = rows::text(row, "status")?;
        let (icon, label) = match status.as_str() {
            "confirm" => ("fa-question", "Confirming"),
            "waiting" => ("fa-clock-o", "Waiting"),
            "running" => ("fa-clock-o", "Running"),
            "complete" => ("fa-check", "Complete"),
            _ => ("fa-question", status.as_str()),
        };
        let size = rows::int(row, "size")?;
        items.push(Item {
            name: format!("Bulk Job {id}: {name}"),
            uri: Some(format!("/daemon/bulk/view/{id}/")),
            icon: Some(icon.to_owned()),
            tags: vec![
                label.to_owned(),
                format!("{} Bulk Task(s)", thousands(size)),
            ],
            attributes_html: vec![escape(&time::format_utc(rows::int(row, "dateCreated")?))],
            disabled: false,
        });
    }
    let title = if key == "authored" {
        "Authored Jobs"
    } else {
        "All Jobs"
    };
    Ok(PageBuilder::new("Bulk Jobs")
        .title(title)
        .icon("fa-hourglass-1")
        .nav(vec![
            Link::new("Authored Jobs", "/daemon/bulk/query/authored/").inactive(key == "authored"),
            Link::new("All Jobs", "/daemon/bulk/query/all/").inactive(key == "all"),
        ])
        .section(Section::untitled(Body::List(List {
            items,
            empty: "No bulk jobs found.".to_owned(),
        })))
        .build(state, viewer, uri))
}
