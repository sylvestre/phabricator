//! `/source/<x>/manage/[<panel>/]` (`DiffusionRepositoryManagePanelsController`):
//! the management panels of a repository, read-only: Basics, Policies,
//! Storage, Limits, Branches, Staging Area and Symbols, with the links of
//! their curtains, whose forms and actions are PHP's.
//!
//! Left to PHP: the URIs panel (the builtin URIs), History (the
//! repository's transactions) and repositories served by a cluster. With
//! Spaces, "Visible To" names the repository's space first, and the
//! Policies icon compares the space with the viewer's default one.
//!
//! In the Phabricator style ([`phabricator()`]), every panel, in the side
//! navigation of the panels, under the repository's profile header:
//! Basics (the state and the working copy's status as status lists, the
//! description's `PHUIRemarkupView`, its own action list without an ID),
//! Policies (global policies), URIs (the observed notice and the table),
//! Storage, Limits, Branches, History (repositories without transactions:
//! an empty timeline, no curtain), Staging Area and Symbols (without
//! sources). Left to PHP there: Basics with a notice (new repositories) or
//! a raw update error, and History with transactions.

use std::fmt::Write as _;
use std::path::Path;

use askama::Template;
use axum::response::{IntoResponse, Response};
use phab_app_differential::repository::{self, Repository};
use phab_core::Phid;
use phab_core::php::is_truthy;
use phab_db::rows;
use phab_remarkup::Mode;
use serde_json::Value;

use super::Context;
use super::list::{thousands, vcs_name};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::harbormaster::{self, internal};
use crate::response::Page;
use crate::state::WebState;
use crate::system::spaces::ViewerSpaces;
use crate::viewer::WebUser;
use crate::{remarkup, time};

/// `PhutilDaemonHandle::getHeartbeatEventFrequency()` times 30: daemons
/// not seen since are dead (`PhabricatorDaemonLogQuery`).
const DAEMON_DEAD_AFTER: i64 = 30 * 120;

/// A link of the side navigation.
pub(crate) struct NavItem {
    /// The label of the group the item starts, if any.
    group: Option<&'static str>,
    name: &'static str,
    icon: String,
    href: String,
    selected: bool,
}

/// An action of the curtain.
pub(crate) struct Action {
    name: &'static str,
    icon: &'static str,
    href: String,
    disabled: bool,
    /// A divider before the action.
    divider: bool,
    /// `setWorkflow()`: none for `setWorkflow(!$can_edit)`, as disabled
    /// actions are.
    workflow: Option<bool>,
}

/// A box of a panel (`PHUIObjectBoxView`).
#[derive(Default)]
pub(crate) struct PanelBox {
    title: String,
    notice_html: Option<String>,
    properties: Vec<(&'static str, String)>,
    /// A section header and its text, after the properties.
    sections: Vec<(&'static str, String)>,
    text_html: Option<String>,
    table: Option<Table>,
    /// The properties whose values are status lists, by index, for PHP's
    /// markup.
    statuses: Vec<(usize, Vec<Status>)>,
}

/// An `AphrontTableView`.
pub(crate) struct Table {
    headers: Vec<&'static str>,
    rows: Vec<Vec<String>>,
    empty: &'static str,
}

#[derive(Template)]
#[template(path = "diffusion_manage.html")]
pub(crate) struct ManagePage {
    shell: crate::Shell,
    name: String,
    href: String,
    active: bool,
    help_href: String,
    nav: Vec<NavItem>,
    notice_html: Option<String>,
    boxes: Vec<PanelBox>,
    actions: Vec<Action>,
}

/// `PhabricatorEnv::getDoclink()`.
pub(crate) fn doclink(name: &str) -> String {
    let mut query = form_urlencoded::Serializer::new(String::new());
    query.append_pair("name", name);
    query.append_pair("type", "article");
    query.append_pair("jump", "1");
    format!(
        "https://secure.phabricator.com/diviner/find/?{}",
        query.finish()
    )
}

/// `<em>` of a text.
fn em(text: &str) -> String {
    format!("<em>{}</em>", escape(text))
}

/// A `PHUIStatusItemView`: its icon, color, target and note, as HTML.
#[derive(Clone)]
pub(crate) struct Status {
    icon: String,
    color: String,
    target_html: String,
    note_html: Option<String>,
    /// The epoch and age of "Updates OK"'s note, which PHP's markup
    /// writes in the viewer's zone (`phabricator_datetime()`).
    updated: Option<(i64, String)>,
}

/// A [`Status`].
fn status_item(icon: &str, color: &str, target_html: &str, note_html: Option<&str>) -> Status {
    Status {
        icon: icon.to_owned(),
        color: color.to_owned(),
        target_html: target_html.to_owned(),
        note_html: note_html.map(str::to_owned),
        updated: None,
    }
}

/// A `PHUIStatusListView` of items, in the modern style.
fn status_list(items: &[Status]) -> String {
    let mut html = String::from("<ul class=\"build-status\">");
    for item in items {
        let _ = write!(
            html,
            "<li><span class=\"fa {} remarkup-icon-{}\" aria-hidden=\"true\"></span> {}",
            item.icon, item.color, item.target_html
        );
        if let Some(note) = &item.note_html {
            let _ = write!(html, " <span class=\"muted\">{note}</span>");
        }
        html.push_str("</li>");
    }
    html.push_str("</ul>");
    html
}

/// A `PHUIStatusListView` of items, in PHP's markup.
fn phui_status_list(resources: &mut crate::phui::Resources, items: &[Status]) -> String {
    let items: Vec<crate::phui::layout::StatusItem> = items
        .iter()
        .map(|item| crate::phui::layout::StatusItem {
            icon: Some((format!("{} {}", item.icon, item.color), None)),
            target: item.target_html.clone(),
            note: item.note_html.clone(),
            highlighted: false,
        })
        .collect();
    crate::phui::layout::status_list(resources, &items)
}

/// The keys of a detail which maps rules to `true`.
fn keys(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::Object(map)) => map.keys().cloned().collect(),
        _ => Vec::new(),
    }
}

/// The strings of a list detail.
fn strings(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::Array(list)) => list
            .iter()
            .map(|item| match item {
                Value::String(text) => text.clone(),
                other => other.to_string(),
            })
            .collect(),
        Some(Value::Object(map)) => map
            .values()
            .map(|item| {
                item.as_str()
                    .map_or_else(|| item.to_string(), str::to_owned)
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// The detail as a positive integer, as `if ($limit)` reads it.
fn positive(value: Option<&Value>) -> Option<i64> {
    match value? {
        Value::Number(number) => number.as_i64(),
        Value::String(text) => text.trim().parse().ok(),
        _ => None,
    }
    .filter(|number| *number != 0)
}

/// What the panels read of the repository beyond `Repository`.
struct Storage {
    local_path: String,
    date_created: i64,
    service: Option<String>,
}

async fn storage<S: WebState>(state: &S, repository: &Repository) -> Result<Storage, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT localPath, dateCreated, almanacServicePHID FROM {} WHERE id = ?",
        database.table("repository", "repository")
    );
    let row = phab_db::sqlx::query(&sql)
        .bind(repository.id)
        .fetch_one(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    Ok(Storage {
        local_path: rows::opt_text(&row, "localPath")?.unwrap_or_default(),
        date_created: rows::int(&row, "dateCreated")?,
        service: rows::opt_text(&row, "almanacServicePHID")?.filter(|phid| !phid.is_empty()),
    })
}

/// A `repository_statusmessage`.
struct StatusMessage {
    code: String,
    parameters: Value,
    epoch: i64,
}

/// `loadStatusMessages()`: the last message of each type.
async fn status_messages<S: WebState>(
    state: &S,
    repository: &Repository,
) -> Result<Vec<(String, StatusMessage)>, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT statusType, statusCode, parameters, epoch FROM {} WHERE repositoryID = ? \
         ORDER BY id",
        database.table("repository", "repository_statusmessage")
    );
    let found = phab_db::sqlx::query(&sql)
        .bind(repository.id)
        .fetch_all(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    let mut messages: Vec<(String, StatusMessage)> = Vec::new();
    for row in &found {
        let kind = rows::text(row, "statusType")?;
        let message = StatusMessage {
            code: rows::text(row, "statusCode")?,
            parameters: rows::json(row, "parameters").unwrap_or(Value::Null),
            epoch: rows::int(row, "epoch")?,
        };
        messages.retain(|(known, _)| *known != kind);
        messages.push((kind, message));
    }
    Ok(messages)
}

fn message<'a>(messages: &'a [(String, StatusMessage)], kind: &str) -> Option<&'a StatusMessage> {
    messages
        .iter()
        .find(|(known, _)| known == kind)
        .map(|(_, message)| message)
}

/// The `message` parameter of a status message.
fn message_text(message: &StatusMessage) -> String {
    match message.parameters.get("message") {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

/// `loadUpdateInterval()`: how long the pull daemon waits between
/// updates of the repository.
async fn update_interval<S: WebState>(
    state: &S,
    repository: &Repository,
    storage: &Storage,
) -> Result<i64, PageError> {
    const MINIMUM: i64 = 15;
    let database = state.database();
    let sql = format!(
        "SELECT MAX(messageCount) error_count FROM {} WHERE repositoryID = ? \
         AND statusType IN ('init', 'fetch') AND statusCode IN ('error')",
        database.table("repository", "repository_statusmessage")
    );
    let row = phab_db::sqlx::query(&sql)
        .bind(repository.id)
        .fetch_one(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    let errors = rows::opt_int(&row, "error_count")?.unwrap_or(0);
    if errors > 0 {
        return Ok(MINIMUM * errors);
    }
    if repository.detail("importing").is_some_and(is_truthy) {
        return Ok(MINIMUM);
    }
    let window_start = state.now() + MINIMUM;
    let sql = format!(
        "SELECT epoch FROM {} WHERE repositoryID = ? AND epoch <= ? ORDER BY epoch DESC LIMIT 1",
        database.table("repository", "repository_commit")
    );
    let last = phab_db::sqlx::query(&sql)
        .bind(repository.id)
        .bind(window_start)
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    let since = match last {
        Some(row) => window_start - rows::int(&row, "epoch")?,
        None => window_start - storage.date_created,
    };
    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
    let wait = if since <= 3 * 86_400 {
        since as f64 / 600.0
    } else {
        since as f64 / 240.0
    }
    .min(6.0 * 3600.0)
    .max(MINIMUM as f64) as i64;
    Ok(wait)
}

/// `loadImportProgress()`.
async fn import_progress<S: WebState>(
    state: &S,
    repository: &Repository,
) -> Result<f64, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT importStatus, COUNT(*) N FROM {} WHERE repositoryID = ? GROUP BY importStatus",
        database.table("repository", "repository_commit")
    );
    let found = phab_db::sqlx::query(&sql)
        .bind(repository.id)
        .fetch_all(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    let (mut done, mut total) = (0_i64, 0_i64);
    for row in &found {
        let count = rows::int(row, "N")?;
        let status = rows::int(row, "importStatus")?;
        total += count * 3;
        for flag in [1, 2, 8] {
            if status & flag != 0 {
                done += count;
            }
        }
    }
    #[allow(clippy::cast_precision_loss)]
    let ratio = if total == 0 {
        0.0
    } else {
        done as f64 / total as f64
    };
    Ok(ratio.min(0.9999))
}

/// Whether a daemon of the class is alive.
async fn daemon_alive<S: WebState>(state: &S, class: &str) -> Result<bool, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT 1 FROM {} WHERE daemon = ? AND status IN ('unknown', 'run', 'wait', 'exiting') \
         AND dateModified >= ? LIMIT 1",
        database.table("daemon", "daemon_log")
    );
    Ok(phab_db::sqlx::query(&sql)
        .bind(class)
        .bind(state.now() - DAEMON_DEAD_AFTER)
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?
        .is_some())
}

/// `Filesystem::resolveBinary()`: the binary in the `PATH`.
pub(crate) fn resolve_binary(config: &phab_core::Config, binary: &str) -> Option<String> {
    let mut directories: Vec<String> = std::env::var("PATH")
        .unwrap_or_default()
        .split(':')
        .map(str::to_owned)
        .collect();
    if let Some(Value::Array(append)) = config.value("environment.append-paths") {
        directories.extend(append.iter().filter_map(Value::as_str).map(str::to_owned));
    }
    directories
        .into_iter()
        .filter(|directory| !directory.is_empty())
        .map(|directory| format!("{}/{binary}", directory.trim_end_matches('/')))
        .find(|path| Path::new(path).is_file())
}

/// The messages of Basics' notice for a newly created repository, as
/// HTML.
const NEW_REPOSITORY_NOTICE: [&str; 2] = [
    "This newly created repository is not active yet. Configure policies, options, and URIs. \
     When ready, <strong>Activate</strong> the repository.",
    "If activated now, this repository will observe an existing remote repository and begin \
     importing changes. Configure the remote in the <strong>URIs</strong> panel.",
];

/// `buildStateView()`.
fn state_box(repository: &Repository) -> PanelBox {
    let is_new = repository
        .detail("newly-initialized")
        .is_some_and(is_truthy);
    let tracked = repository.is_tracked();
    let importing = repository.detail("importing").is_some_and(is_truthy);
    let (icon, color, label, note) = if !tracked {
        if is_new {
            (
                "fa-ban",
                "yellow",
                "Not Activated Yet",
                Some("Complete Setup and Activate Repository"),
            )
        } else {
            ("fa-times", "red", "Not Active", Some("Repository Disabled"))
        }
    } else if importing {
        ("fa-hourglass", "yellow", "Importing...", None)
    } else {
        ("fa-check", "green", "Repository Active", None)
    };
    let active_items = vec![status_item(icon, color, &escape(label), note)];
    let active = status_list(&active_items);
    let (icon, color, label, note) = if repository.detail("herald-disabled").is_some_and(is_truthy)
    {
        (
            "fa-times",
            "red",
            "Not Publishing",
            Some("Publishing Disabled"),
        )
    } else if !tracked {
        (
            "fa-ban",
            "yellow",
            "Not Publishing",
            Some(if is_new {
                "Repository Not Active Yet"
            } else {
                "Repository Inactive"
            }),
        )
    } else if importing {
        (
            "fa-ban",
            "yellow",
            "Not Publishing",
            Some("Repository Importing"),
        )
    } else {
        ("fa-check", "green", "Publishing Active", None)
    };
    let publishing_items = vec![status_item(icon, color, &escape(label), note)];
    let publishing = status_list(&publishing_items);
    PanelBox {
        title: "State".to_owned(),
        properties: vec![("Active", active), ("Publishing", publishing)],
        statuses: vec![(0, active_items), (1, publishing_items)],
        ..PanelBox::default()
    }
}

/// `buildRepositoryStatus()`: the checks of the working copy.
#[allow(clippy::too_many_lines)]
async fn repository_status<S: WebState>(
    state: &S,
    repository: &Repository,
    storage: &Storage,
    messages: &[(String, StatusMessage)],
) -> Result<Vec<Status>, PageError> {
    let mut items = Vec::new();
    if !repository.is_tracked() {
        items.push(status_item(
            "fa-exclamation-circle",
            "bluegrey",
            "Repository Inactive",
            Some("Activate this repository to begin or resume import."),
        ));
        return Ok(items);
    }
    items.push(status_item(
        "fa-check-circle",
        "green",
        "Repository Active",
        None,
    ));
    let binary = if repository.vcs == "hg" { "hg" } else { "git" };
    match resolve_binary(state.config(), binary) {
        Some(path) => items.push(status_item(
            "fa-check-circle",
            "green",
            &format!("Found Binary <tt>{binary}</tt>"),
            Some(&format!("<tt>{}</tt>", escape(&path))),
        )),
        None => items.push(status_item(
            "fa-exclamation-circle",
            "red",
            &format!("Missing Binary <tt>{binary}</tt>"),
            Some(
                "Unable to find this binary in the webserver's PATH. You may need to configure \
                 <a href=\"/config/edit/environment.append-paths/\">environment.append-paths</a>.",
            ),
        )),
    }
    let instructions = format!(
        "Use <tt>bin/phd start</tt> to start daemons. See <a href=\"{}\">Managing Daemons with \
         phd</a>.",
        escape(&doclink("Managing Daemons with phd"))
    );
    for (class, running, stopped) in [
        (
            "PhabricatorRepositoryPullLocalDaemon",
            "Pull Daemon Running",
            "Pull Daemon Not Running",
        ),
        (
            "PhabricatorTaskmasterDaemon",
            "Task Daemon Running",
            "Task Daemon Not Running",
        ),
    ] {
        if daemon_alive(state, class).await? {
            items.push(status_item("fa-check-circle", "green", running, None));
        } else {
            items.push(status_item(
                "fa-exclamation-circle",
                "red",
                stopped,
                Some(&instructions),
            ));
        }
    }

    // usesLocalWorkingCopy(): Git and Mercurial always do.
    let local_path = &storage.local_path;
    let parent = Path::new(local_path)
        .parent()
        .map(|parent| parent.display().to_string())
        .unwrap_or_default();
    let tt = |text: &str| format!("<tt>{}</tt>", escape(text));
    if Path::new(&parent).exists() {
        items.push(status_item(
            "fa-check-circle",
            "green",
            "Storage Directory OK",
            Some(&tt(&parent)),
        ));
    } else {
        items.push(status_item(
            "fa-exclamation-circle",
            "red",
            "No Storage Directory",
            Some(&format!(
                "Storage directory {} does not exist, or is not readable by the webserver. \
                 Create this directory or make it readable.",
                tt(&parent)
            )),
        ));
        return Ok(items);
    }
    match message(messages, "init") {
        Some(init) if init.code == "error" => {
            items.push(status_item(
                "fa-exclamation-circle",
                "red",
                "Initialization Error",
                Some(&escape(&message_text(init))),
            ));
            return Ok(items);
        }
        Some(init) if init.code == "okay" => {
            if Path::new(local_path).exists() {
                items.push(status_item(
                    "fa-check-circle",
                    "green",
                    "Working Copy OK",
                    Some(&tt(local_path)),
                ));
            } else {
                items.push(status_item(
                    "fa-exclamation-circle",
                    "red",
                    "Working Copy Error",
                    Some(&format!(
                        "Working copy {} has been deleted, or is not readable by the webserver. \
                         Make this directory readable. If it has been deleted, the daemons \
                         should restore it automatically.",
                        tt(local_path)
                    )),
                ));
                return Ok(items);
            }
        }
        Some(_) => {
            items.push(status_item(
                "fa-clock-o",
                "green",
                "Initializing Working Copy",
                Some("Daemons are initializing the working copy."),
            ));
            return Ok(items);
        }
        None => {
            items.push(status_item(
                "fa-clock-o",
                "orange",
                "No Working Copy Yet",
                Some("Waiting for daemons to build a working copy."),
            ));
            return Ok(items);
        }
    }
    match message(messages, "fetch") {
        Some(fetch) if fetch.code == "error" => {
            let suggestion = message_text(fetch)
                .contains("Permission denied (publickey).")
                .then_some(
                    "Public Key Error: This error usually indicates that the keypair you have \
                     configured does not have permission to access the repository.",
                );
            items.push(status_item(
                "fa-exclamation-circle",
                "red",
                "Update Error",
                suggestion,
            ));
            return Ok(items);
        }
        Some(fetch) if fetch.code == "okay" => {
            let ago = phab_app_people::profile::relative_time(state.now() - fetch.epoch, 2);
            let mut item = status_item(
                "fa-check-circle",
                "green",
                "Updates OK",
                Some(&escape(&format!(
                    "Last updated {} ({ago} ago).",
                    time::format_utc(fetch.epoch)
                ))),
            );
            item.updated = Some((fetch.epoch, ago));
            items.push(item);
        }
        Some(_) => {}
        None => items.push(status_item(
            "fa-clock-o",
            "orange",
            "Waiting For Update",
            Some("Waiting for daemons to read updates."),
        )),
    }
    if repository.detail("importing").is_some_and(is_truthy) {
        let ratio = import_progress(state, repository).await?;
        items.push(status_item(
            "fa-clock-o",
            "green",
            "Importing",
            Some(&format!("{:.2}% Complete", 100.0 * ratio)),
        ));
    } else {
        items.push(status_item(
            "fa-check-circle",
            "green",
            "Fully Imported",
            None,
        ));
    }
    if message(messages, "needs-update").is_some() {
        items.push(status_item(
            "fa-chevron-circle-up",
            "indigo",
            "Prioritized",
            Some("This repository will be updated soon!"),
        ));
    }
    Ok(items)
}

/// The Basics panel.
async fn basics<S: WebState>(
    state: &S,
    viewer: &WebUser,
    repository: &Repository,
    storage: &Storage,
    can_edit: bool,
) -> Result<(Option<String>, Vec<PanelBox>), PageError> {
    let is_new = repository
        .detail("newly-initialized")
        .is_some_and(is_truthy);
    let notice = is_new.then(|| {
        NEW_REPOSITORY_NOTICE
            .iter()
            .fold(String::new(), |mut html, message| {
                html.push_str("<p>");
                html.push_str(message);
                html.push_str("</p>");
                html
            })
    });
    let encoding = match repository.detail("encoding") {
        Some(Value::String(encoding)) if !encoding.is_empty() => escape(encoding),
        _ => em("Use Default (UTF-8)"),
    };
    let properties = vec![
        ("Name", escape(&repository.name)),
        ("Type", escape(vcs_name(&repository.vcs))),
        (
            "Callsign",
            repository
                .callsign
                .as_deref()
                .map_or_else(|| em("No Callsign"), escape),
        ),
        (
            "Short Name",
            repository
                .slug
                .as_deref()
                .map_or_else(|| em("No Short Name"), escape),
        ),
        ("Encoding", encoding),
    ];
    let mut boxes = vec![
        state_box(repository),
        PanelBox {
            title: "Properties".to_owned(),
            properties,
            ..PanelBox::default()
        },
    ];
    if let Some(Value::String(description)) = repository.detail("description")
        && !description.is_empty()
    {
        let markup =
            remarkup::render(state, &viewer.user.viewer(), description, Mode::Html).await?;
        boxes.push(PanelBox {
            title: "Description".to_owned(),
            text_html: Some(String::from_utf8_lossy(markup.as_bytes()).into_owned()),
            ..PanelBox::default()
        });
    }
    let messages = status_messages(state, repository).await?;
    let interval = update_interval(state, repository, storage).await?;
    let frequency = format!(
        "{} · <a href=\"{}\" target=\"_blank\">Learn More</a>",
        escape(&phab_app_people::profile::relative_time(interval, 2)),
        escape(&doclink("Diffusion User Guide: Repository Updates"))
    );
    let status_items = repository_status(state, repository, storage, &messages).await?;
    let mut status_box = PanelBox {
        title: "Working Copy Status".to_owned(),
        properties: vec![
            ("Update Frequency", frequency),
            ("Status", status_list(&status_items)),
        ],
        statuses: vec![(1, status_items)],
        ..PanelBox::default()
    };
    if let Some(fetch) = message(&messages, "fetch")
        && fetch.code == "error"
    {
        let raw = if can_edit {
            crate::revision_view::contents::nl2br(&escape(&message_text(fetch)))
        } else {
            em(
                "You must be able to edit a repository to see raw error messages because they \
                 sometimes disclose sensitive information.",
            )
        };
        status_box.sections.push(("Raw Error", raw));
    }
    boxes.push(status_box);
    Ok((notice, boxes))
}

/// `renderPolicyDescriptions()` of one capability: the policy's name,
/// linked to its explanation.
fn policy_link(
    repository: &Repository,
    capability: &str,
    policy: &str,
    handles: &std::collections::HashMap<Phid, harbormaster::Handle>,
) -> Result<String, PageError> {
    let name = match policy {
        "public" => "Public (No Login Required)".to_owned(),
        "users" => "All Users".to_owned(),
        "admin" => "Administrators".to_owned(),
        "no-one" => "No One".to_owned(),
        _ if policy.starts_with("PHID-PLCY-") => "Custom Policy".to_owned(),
        _ if policy.starts_with("PHID-PROJ-") || policy.starts_with("PHID-USER-") => handles
            .get(&Phid::new(policy))
            .filter(|handle| handle.uri.is_some())
            .map(|handle| {
                if policy.starts_with("PHID-PROJ-") {
                    handle.name.clone()
                } else {
                    handle.full_name.clone()
                }
            })
            .ok_or(PageError::Fallback("a policy the viewer can't see"))?,
        _ => return Err(PageError::Fallback("an unusual policy")),
    };
    let mut html = format!(
        "<a href=\"/policy/explain/{}/{capability}/\">{}</a>",
        escape(repository.phid.as_str()),
        escape(&name)
    );
    if policy.starts_with("PHID-PROJ-") {
        html.push_str(" (Project)");
    }
    Ok(html)
}

/// "Visible To" with Spaces: the handle of the repository's space
/// (`getObjectSpacePHID()`, by its full name) and the view policy, when
/// the viewer sees more than one space.
fn space_and(
    spaces: &ViewerSpaces,
    repository: &Repository,
    policy: String,
) -> Result<String, PageError> {
    if !spaces.viewer_spaces_exist() {
        return Ok(policy);
    }
    let space = repository.subject().space.clone().flatten();
    let handle = spaces
        .object_space(space.as_ref())
        .and_then(|space| spaces.handle(space, true))
        .ok_or(PageError::Fallback(
            "a repository in no space the viewer sees",
        ))?;
    Ok(format!("{handle} \u{b7} {policy}"))
}

/// The policies of the repository: view and edit.
fn policies_of(repository: &Repository) -> [(&'static str, String); 2] {
    let subject = repository.subject();
    let policy = |capability| subject.policy(capability).unwrap_or_default().to_owned();
    [
        ("view", policy(phab_policy::Capability::VIEW)),
        ("edit", policy(phab_policy::Capability::EDIT)),
    ]
}

/// The Policies panel.
async fn policies<S: WebState>(
    state: &S,
    context: &Context,
    spaces: &ViewerSpaces,
) -> Result<Vec<PanelBox>, PageError> {
    let repository = &context.repository;
    let policies = policies_of(repository);
    let phids: Vec<Phid> = policies
        .iter()
        .filter(|(_, policy)| policy.starts_with("PHID-PROJ-") || policy.starts_with("PHID-USER-"))
        .map(|(_, policy)| Phid::new(policy.as_str()))
        .collect();
    let handles = harbormaster::load_handles(state, &context.scope, &phids).await?;
    let [view, edit] = &policies;
    Ok(vec![PanelBox {
        title: "Policies".to_owned(),
        properties: vec![
            (
                "Visible To",
                space_and(
                    spaces,
                    repository,
                    policy_link(repository, view.0, &view.1, &handles)?,
                )?,
            ),
            (
                "Editable By",
                policy_link(repository, edit.0, &edit.1, &handles)?,
            ),
        ],
        ..PanelBox::default()
    }])
}

/// The panels of a Git or Mercurial repository, in their groups' order:
/// key, label, group label (on the first of a group) and
/// `getManagementPanelIcon()`. The limits and the staging area are Git's
/// (`shouldEnableForRepository()`).
fn panels(
    repository: &Repository,
    spaces: &ViewerSpaces,
) -> Vec<(&'static str, &'static str, Option<&'static str>, String)> {
    let detail = |key: &str| repository.detail(key);
    let grey = |icon: &str, any: bool| {
        if any {
            icon.to_owned()
        } else {
            format!("{icon} grey")
        }
    };
    let [view, edit] = policies_of(repository);
    // The space compared is the repository's own column, and a new
    // repository's is the viewer's default space.
    let default_policies = view.1 == "users"
        && edit.1 == "admin"
        && repository.subject().space.clone().flatten().as_ref() == spaces.viewer_default_space();
    let branches = detail("default-branch").is_some_and(is_truthy)
        || !strings(detail("fetch-rules")).is_empty()
        || !keys(detail("branch-filter")).is_empty()
        || !keys(detail("close-commits-filter")).is_empty();
    let mut panels = vec![
        ("basics", "Basics", None, "fa-code".to_owned()),
        (
            "policies",
            "Policies",
            None,
            grey("fa-lock", !default_policies),
        ),
        ("uris", "URIs", None, "fa-globe".to_owned()),
        ("storage", "Storage", None, "fa-download".to_owned()),
        (
            "limits",
            "Limits",
            None,
            grey("fa-signal", detail("limit.copy").is_some_and(is_truthy)),
        ),
        ("branches", "Branches", None, grey("fa-code-fork", branches)),
        ("history", "History", None, "fa-list-ul".to_owned()),
        (
            "staging",
            "Staging Area",
            Some("Builds"),
            grey("fa-upload", detail("staging-uri").is_some_and(is_truthy)),
        ),
        (
            "symbols",
            "Symbols",
            Some("Integrations"),
            grey(
                "fa-link",
                !strings(detail("symbol-languages")).is_empty()
                    || !strings(detail("symbol-sources")).is_empty(),
            ),
        ),
    ];
    if repository.vcs != "git" {
        panels.retain(|(key, ..)| !matches!(*key, "limits" | "staging"));
    }
    panels
}

/// The links of a panel's curtain.
#[allow(clippy::too_many_lines)]
fn curtain(repository: &Repository, panel: &str, can_edit: bool) -> Vec<Action> {
    let edit_page = |page: &str| format!("/diffusion/edit/{}/page/{page}/", repository.id);
    let path = |suffix: &str| format!("{}{suffix}", repository.uri());
    let action = |name, icon, href, disabled| Action {
        name,
        icon,
        href,
        disabled,
        divider: false,
        workflow: None,
    };
    match panel {
        "basics" => {
            let tracked = repository.is_tracked();
            let publishing = !repository.detail("herald-disabled").is_some_and(is_truthy);
            let mut actions = vec![
                action(
                    "Edit Basic Information",
                    "fa-pencil",
                    edit_page("basics"),
                    !can_edit,
                ),
                action(
                    "Edit Text Encoding",
                    "fa-text-width",
                    edit_page("encoding"),
                    !can_edit,
                ),
                action(
                    if tracked {
                        "Deactivate Repository"
                    } else {
                        "Activate Repository"
                    },
                    if tracked { "fa-ban" } else { "fa-check" },
                    path("edit/activate/"),
                    !can_edit,
                ),
                action(
                    if publishing {
                        "Disable Publishing"
                    } else {
                        "Enable Publishing"
                    },
                    if publishing { "fa-ban" } else { "fa-check" },
                    path("edit/publish/"),
                    !can_edit,
                ),
                action("Update Now", "fa-refresh", path("edit/update/"), !can_edit),
                action("Delete Repository", "fa-times", path("edit/delete/"), false),
            ];
            actions[2].divider = true;
            actions[5].divider = true;
            for action in &mut actions[2..] {
                action.workflow = Some(true);
            }
            actions
        }
        "policies" => vec![action(
            "Edit Policies",
            "fa-pencil",
            edit_page("policies"),
            !can_edit,
        )],
        "storage" => vec![action(
            "Cluster Documentation",
            "fa-book",
            doclink("Cluster: Repositories"),
            false,
        )],
        "limits" => vec![action(
            "Edit Limits",
            "fa-pencil",
            edit_page("limits"),
            !can_edit,
        )],
        "branches" => vec![
            action(
                "Edit Branches",
                "fa-pencil",
                edit_page("branches"),
                !can_edit,
            ),
            action(
                "View Branches",
                "fa-code-fork",
                super::uri::generate(repository, "branches", super::uri::Target::default()),
                false,
            ),
        ],
        "uris" => {
            let mut add = action("Add New URI", "fa-plus", path("uri/edit/"), !can_edit);
            add.workflow = Some(false);
            vec![
                add,
                action(
                    "URI Documentation",
                    "fa-book",
                    doclink("Diffusion User Guide: URIs"),
                    false,
                ),
            ]
        }
        "staging" => vec![action(
            "Edit Staging",
            "fa-pencil",
            edit_page("staging"),
            !can_edit,
        )],
        "symbols" => vec![action(
            "Edit Symbols",
            "fa-pencil",
            edit_page("symbols"),
            !can_edit,
        )],
        _ => Vec::new(),
    }
}

/// The content of a panel.
#[allow(clippy::too_many_lines)]
async fn content<S: WebState>(
    state: &S,
    viewer: &WebUser,
    context: &Context,
    panel: &str,
    storage: &Storage,
    can_edit: bool,
    spaces: &ViewerSpaces,
) -> Result<(Option<String>, Vec<PanelBox>), PageError> {
    let repository = &context.repository;
    let detail = |key: &str| repository.detail(key);
    let one = |title: &str, properties| {
        Ok((
            None,
            vec![PanelBox {
                title: title.to_owned(),
                properties,
                ..PanelBox::default()
            }],
        ))
    };
    match panel {
        "basics" => basics(state, viewer, repository, storage, can_edit).await,
        "policies" => Ok((None, policies(state, context, spaces).await?)),
        "storage" => {
            // usesLocalWorkingCopy() is always true for Git.
            let path = escape(&storage.local_path);
            Ok((
                None,
                vec![
                    PanelBox {
                        title: "Storage".to_owned(),
                        properties: vec![("Storage Path", path), ("Storage Cluster", em("Local"))],
                        ..PanelBox::default()
                    },
                    PanelBox {
                        title: "Cluster Status".to_owned(),
                        table: Some(Table {
                            headers: vec![
                                "",
                                "Device",
                                "Version",
                                "Writing",
                                "Last Writer",
                                "Last Write At",
                            ],
                            rows: Vec::new(),
                            empty: "This is not a cluster repository.",
                        }),
                        ..PanelBox::default()
                    },
                ],
            ))
        }
        "limits" => {
            let copy = positive(detail("limit.copy")).map_or_else(
                || em("Default (900 Seconds)"),
                |limit| format!("{} Seconds", thousands(limit)),
            );
            one("Limits", vec![("Clone/Fetch Timeout", copy)])
        }
        "branches" => {
            let default_branch = match detail("default-branch") {
                Some(Value::String(branch)) if !branch.is_empty() && branch != "0" => {
                    escape(branch)
                }
                _ => em(&repository.default_branch().unwrap_or_default()),
            };
            let fetch = strings(detail("fetch-rules"));
            let mut properties = vec![("Default Branch", default_branch)];
            // `supportsFetchRules()`: Git only.
            if repository.vcs == "git" {
                properties.push((
                    "Fetch Refs",
                    if fetch.is_empty() {
                        em("Fetch All Refs")
                    } else {
                        escape(&fetch.join(", "))
                    },
                ));
            }
            let track = keys(detail("branch-filter"));
            if !track.is_empty() {
                properties.push(("Track Only", escape(&track.join(", "))));
            }
            let permanent = if detail("herald-disabled").is_some_and(is_truthy) {
                em("Publishing Disabled")
            } else {
                let rules = keys(detail("close-commits-filter"));
                if rules.is_empty() {
                    em("All Branches")
                } else {
                    escape(&rules.join(", "))
                }
            };
            properties.push(("Permanent Refs", permanent));
            one("Branches", properties)
        }
        "staging" => {
            let uri = match detail("staging-uri") {
                Some(Value::String(uri)) if !uri.is_empty() && uri != "0" => escape(uri),
                _ => em("No Staging Area"),
            };
            one("Staging Area", vec![("Staging Area URI", uri)])
        }
        "symbols" => {
            let languages = strings(detail("symbol-languages"));
            let sources: Vec<Phid> = strings(detail("symbol-sources"))
                .into_iter()
                .map(Phid::new)
                .collect();
            let sources_html = if sources.is_empty() {
                em("This Repository Only")
            } else {
                let handles = harbormaster::load_handles(state, &context.scope, &sources).await?;
                sources
                    .iter()
                    .map(|phid| harbormaster::handle(&handles, phid).link_html())
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            one(
                "Symbols",
                vec![
                    (
                        "Languages",
                        if languages.is_empty() {
                            em("Any")
                        } else {
                            escape(&languages.join(", "))
                        },
                    ),
                    ("Uses Symbols From", sources_html),
                ],
            )
        }
        "uris" => Err(PageError::Fallback("the URIs panel")),
        _ => Err(PageError::Fallback("the History panel")),
    }
}

/// `GET /source/<x>/manage/[<panel>/]`.
pub(crate) async fn page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    context: Context,
    panel: Option<&str>,
) -> Result<Response, PageError> {
    let spaces = ViewerSpaces::load(state, viewer).await?;
    let repository = &context.repository;
    let panels = panels(repository, &spaces);
    let selected = panel.unwrap_or("basics");
    let Some(current) = panels.iter().find(|(key, ..)| *key == selected) else {
        return Err(PageError::NotFoundRequiring(super::CONTEXT_RESOURCES));
    };
    let storage = storage(state, repository).await?;
    if storage.service.is_some() {
        return Err(PageError::Fallback("a repository served by a cluster"));
    }
    let can_edit = repository::can_edit(
        state.database(),
        state.config(),
        &viewer.user.viewer(),
        repository,
        state.now(),
    )
    .await
    .map_err(internal)?;
    let (notice_html, boxes) = content(
        state, viewer, &context, selected, &storage, can_edit, &spaces,
    )
    .await?;
    let base = format!("{}manage/", repository.uri());
    let nav = panels
        .iter()
        .map(|(key, name, group, icon)| NavItem {
            group: *group,
            name,
            icon: icon.clone(),
            href: format!("{base}{key}/"),
            selected: *key == selected,
        })
        .collect();
    let title = format!("{} · {}", current.1, repository.display_name());
    Ok(Page(ManagePage {
        shell: context.shell(state, viewer, &title),
        name: repository.display_name(),
        href: repository.uri(),
        active: repository.is_tracked(),
        help_href: doclink("Diffusion User Guide: Managing Repositories"),
        nav,
        notice_html,
        boxes,
        actions: curtain(repository, selected, can_edit),
    })
    .into_response())
}

/// `PhabricatorEnv::getDoclink()` as `PhutilURI` writes it: the name
/// with `rawurlencode()`.
pub(super) fn phui_doclink(name: &str) -> String {
    format!(
        "https://secure.phabricator.com/diviner/find/?name={}&type=article&jump=1",
        String::from_utf8_lossy(&phab_remarkup::uri::rawurlencode(name.as_bytes()))
    )
}

/// `renderPolicyDescriptions()` of a global policy, as a link to its
/// explanation; other policies go to PHP.
fn phui_policy_link(
    repository: &Repository,
    capability: &str,
    policy: &str,
) -> Result<String, PageError> {
    let name = match policy {
        "public" => "Public (No Login Required)",
        "users" => "All Users",
        "admin" => "Administrators",
        "no-one" => "No One",
        _ => return Err(PageError::Fallback("policies other than global ones")),
    };
    Ok(format!(
        "<a href=\"/policy/explain/{}/{capability}/\" data-sigil=\"workflow\">{name}</a>",
        escape(repository.phid.as_str())
    ))
}

/// Whether the repository has transactions, which History shows.
/// The repository's timeline (History), loaded.
struct HistoryTimeline {
    transactions: Vec<phab_app_harbormaster::web::Transaction>,
    handles: crate::page_handles::PageHandles,
    images: std::collections::HashMap<Phid, (String, String)>,
    object: Phid,
}

impl HistoryTimeline {
    /// `buildTransactionTimeline()`, terminated, as History shows it.
    fn render(
        &self,
        resources: &mut crate::phui::Resources,
        chrome: &crate::phui::page::Chrome,
    ) -> Result<String, PageError> {
        let groups = self.groups()?;
        let events = crate::herald::rule_page::build_events(
            resources,
            &self.handles,
            &groups,
            &self.images,
        )?;
        Ok(crate::phui::timeline::render(
            resources,
            chrome,
            &events,
            &serde_json::json!([]),
            true,
        ))
    }

    fn groups(&self) -> Result<Vec<Vec<crate::herald::rule_page::Shown<'_>>>, PageError> {
        crate::herald::rule_page::group_shown(
            &self.transactions,
            crate::herald::rule_page::should_hide,
            |transaction| {
                Ok((
                    "fa-pencil",
                    None,
                    repository_title(transaction, &self.object)?,
                ))
            },
        )
    }
}

/// `getTitle()` of the repository's transactions Rust draws: its
/// creation and its activation (`PhabricatorRepositoryActivateTransaction`,
/// whose old boolean values mean the same). The others, unless hidden
/// (the values of a creation), are PHP's.
fn repository_title(
    transaction: &phab_app_harbormaster::web::Transaction,
    object: &Phid,
) -> Result<Vec<crate::herald::rule_page::Piece>, PageError> {
    use crate::herald::rule_page::Piece;
    let author = Piece::Link(transaction.author_phid.clone());
    Ok(match transaction.transaction_type.as_str() {
        "core:create" => vec![
            author,
            Piece::Discard(object.clone()),
            Piece::Html(" created this object.".to_owned()),
        ],
        "repo:activate" => {
            let new = &transaction.new_value;
            let deactivate = !is_truthy(new) || new.as_str() == Some("inactive");
            vec![
                author,
                Piece::Html(
                    if deactivate {
                        " deactivated this repository."
                    } else {
                        " activated this repository."
                    }
                    .to_owned(),
                ),
            ]
        }
        _ => return Err(PageError::Fallback("repository transactions not ported")),
    })
}

/// Loads History's timeline: the transactions the viewer sees, as
/// `PhabricatorApplicationTransactionView` checks them, their authors'
/// handles and images.
async fn history_timeline<S: WebState>(
    state: &S,
    viewer: &WebUser,
    repository: &Repository,
) -> Result<HistoryTimeline, PageError> {
    use phab_app_harbormaster::web::TransactionTable;
    let scope = crate::harbormaster::Scope::new(state, viewer);
    let all = phab_app_harbormaster::web::transactions(
        state.database(),
        TransactionTable::Repository,
        &repository.phid,
    )
    .await?;
    let transactions = crate::herald::rule_page::visible_transactions(state, &scope, &all).await?;
    let object = repository.phid.clone();
    let mut timeline = HistoryTimeline {
        transactions,
        handles: crate::page_handles::PageHandles::default(),
        images: std::collections::HashMap::new(),
        object,
    };
    // The titles are checked before anything else loads.
    let groups = timeline.groups()?;
    let mut authors: Vec<Phid> = Vec::new();
    for item in groups.iter().flatten() {
        if !authors.contains(&item.transaction.author_phid) {
            authors.push(item.transaction.author_phid.clone());
        }
    }
    drop(groups);
    timeline.handles = crate::page_handles::PageHandles::load(state, viewer, &authors).await?;
    timeline.images = crate::herald::rule_page::author_images(state, &authors).await?;
    Ok(timeline)
}

async fn has_transactions<S: WebState>(
    state: &S,
    repository: &Repository,
) -> Result<bool, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT 1 FROM {} WHERE objectPHID = ? LIMIT 1",
        database.table("repository", "repository_transaction")
    );
    Ok(phab_db::sqlx::query(&sql)
        .bind(repository.phid.as_str())
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?
        .is_some())
}

/// The content of the URIs panel in PHP's markup: the notice that the
/// remote is observed, then the table of the URIs.
fn uris_content(
    resources: &mut crate::phui::Resources,
    repository: &Repository,
    uris: &[super::uris::UriRow],
) -> String {
    use crate::phui::views::{Header, Icon, ObjectBox};

    let observe = if repository
        .detail("newly-initialized")
        .is_some_and(is_truthy)
    {
        "This repository will be observed."
    } else {
        "This remote repository is being observed."
    };
    let notice = crate::phui::layout::info_list(resources, "notice", &[observe.to_owned()]);
    let rows = uris.to_vec();
    let mut object_box = ObjectBox::new();
    object_box.header = Some(Header::new("Repository URIs"));
    object_box.background = Some("phui-box-blue-property".to_owned());
    object_box.children = Box::new(move |resources: &mut crate::phui::Resources| {
        let icon = |resources: &mut crate::phui::Resources, icon: String| {
            Icon::new(icon).render(resources)
        };
        let rows = rows
            .iter()
            .map(|row| {
                let status = icon(resources, row.status_icon.clone());
                let io = icon(resources, row.io_icon.clone());
                let display = icon(resources, row.display_icon.clone());
                vec![
                    Some(status),
                    Some(format!(
                        "<a href=\"{}\">{}</a>",
                        escape(&row.view_uri),
                        escape(&row.display_uri)
                    )),
                    Some(format!("{io} {}", escape(&row.io_label))),
                    Some(format!("{display} {}", escape(&row.display_label))),
                ]
            })
            .collect();
        crate::phui::layout::Table {
            headers: vec![
                String::new(),
                "URI".to_owned(),
                "I/O".to_owned(),
                "Display".to_owned(),
            ],
            column_classes: vec!["", "pri wide", "", ""],
            rows,
            no_data: Some("This repository has no URIs.".to_owned()),
            zebra: true,
            ..crate::phui::layout::Table::default()
        }
        .render(resources)
    });
    format!("{notice}{}", object_box.render(resources))
}

/// `GET /source/<x>/manage/[<panel>/]` in the Phabricator style
/// (`DiffusionRepositoryManagePanelsController`).
#[expect(
    clippy::too_many_lines,
    reason = "the panel, then the page around it, in PHP's order"
)]
pub(crate) async fn phabricator<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &axum::http::HeaderMap,
    context: Context,
    panel: Option<&str>,
) -> Result<Response, PageError> {
    use crate::phui::Resources;
    use crate::phui::page::{Chrome, Page as PhuiPage, SideNav};
    use crate::phui::views::{self, Button, Crumb, Header, Icon, ListItem, ObjectBox, Tag};

    let spaces = ViewerSpaces::load(state, viewer).await?;
    let repository = &context.repository;
    let panels = panels(repository, &spaces);
    let selected = panel.unwrap_or("basics");
    let Some(current) = panels.iter().find(|(key, ..)| *key == selected) else {
        return Err(PageError::NotFoundRequiring(super::CONTEXT_RESOURCES));
    };
    // History's timeline: the transactions, their authors' handles and
    // images, loaded before the page renders.
    let history = if selected == "history" && has_transactions(state, repository).await? {
        Some(history_timeline(state, viewer, repository).await?)
    } else {
        None
    };
    let storage = storage(state, repository).await?;
    if storage.service.is_some() {
        return Err(PageError::Fallback("a repository served by a cluster"));
    }
    if selected == "symbols" && !strings(repository.detail("symbol-sources")).is_empty() {
        return Err(PageError::Fallback("symbols from other repositories"));
    }
    let can_edit = repository::can_edit(
        state.database(),
        state.config(),
        &viewer.user.viewer(),
        repository,
        state.now(),
    )
    .await
    .map_err(internal)?;
    let (notice, mut boxes) = match selected {
        "uris" | "history" => (None, Vec::new()),
        _ => {
            content(
                state, viewer, &context, selected, &storage, can_edit, &spaces,
            )
            .await?
        }
    };
    // `Filesystem::resolveBinary()` runs on PHP's host, whose binaries
    // may not be this one's: Rust runs no Mercurial, and its host may lack
    // `hg` where PHP's has it. A binary missing here is PHP's to report.
    if selected == "basics" && repository.is_tracked() {
        let binary = if repository.vcs == "hg" { "hg" } else { "git" };
        if resolve_binary(state.config(), binary).is_none() {
            return Err(PageError::Fallback("a binary this host lacks"));
        }
    }
    // The documentation links of PHP's markup.
    let updates = "Diffusion User Guide: Repository Updates";
    for panel_box in &mut boxes {
        for (_, value) in &mut panel_box.properties {
            *value = value.replace(&escape(&doclink(updates)), &escape(&phui_doclink(updates)));
        }
    }
    // `PHUIRemarkupView` of the description, in PHP's markup.
    if let Some(Value::String(description)) = repository.detail("description")
        && let Some(panel_box) = boxes
            .iter_mut()
            .find(|panel_box| panel_box.text_html.is_some())
    {
        let mut ignored = Resources::new(0);
        panel_box.text_html = Some(
            crate::remarkup::render_phui_view(
                state,
                &viewer.user.viewer(),
                &mut ignored,
                description,
            )
            .await?,
        );
    }
    let uris = if selected == "uris" {
        super::uris::attached(state, &context).await?
    } else {
        Vec::new()
    };
    if selected == "policies" {
        let [view, edit] = policies_of(repository);
        boxes[0].properties = vec![
            (
                "Visible To",
                space_and(
                    &spaces,
                    repository,
                    phui_policy_link(repository, view.0, &view.1)?,
                )?,
            ),
            (
                "Editable By",
                phui_policy_link(repository, edit.0, &edit.1)?,
            ),
        ];
    }
    let image = super::home_page::profile_image(state, &context).await?;
    let chrome = Chrome::load(state, viewer, headers).await?;
    for panel_box in &mut boxes {
        for (_, items) in &mut panel_box.statuses {
            for item in items {
                if let Some((epoch, ago)) = &item.updated {
                    item.note_html = Some(escape(&format!(
                        "Last updated {} ({ago} ago).",
                        chrome.datetime(*epoch)
                    )));
                }
            }
        }
    }

    let mut resources = Resources::new(0);
    // `loadDiffusionContext()`.
    resources.require("diffusion-repository-css");
    if matches!(selected, "storage" | "uris") {
        // `buildClusterStatusPanel()` and the URIs' table, as the panel
        // builds its content.
        resources.init_behavior("phabricator-tooltips");
    }
    // `newActionList()`, as the panel builds its curtain (History has
    // none).
    // Basics makes its own action list, which has no ID.
    let action_list_id = (!matches!(selected, "history" | "basics")).then(|| resources.unique_id());
    // The boxes (`newBox()`), then the curtain and the header; Basics'
    // notice (`PHUIInfoView` of its messages) before its boxes.
    let notice = notice.map(|_| {
        let items: String =
            NEW_REPOSITORY_NOTICE
                .iter()
                .fold(String::new(), |mut html, message| {
                    html.push_str("<li>");
                    html.push_str(message);
                    html.push_str("</li>");
                    html
                });
        crate::phui::layout::info_view_icon(
            &mut resources,
            "notice",
            None,
            Some(&format!("<ul class=\"phui-info-view-list\">{items}</ul>")),
        )
    });
    let mut main = notice.unwrap_or_default();
    main += &match selected {
        "uris" => uris_content(&mut resources, repository, &uris),
        "history" => match &history {
            Some(history) => history.render(&mut resources, &chrome)?,
            None => crate::phui::timeline::render_lazy(
                &mut resources,
                &serde_json::json!([]),
                true,
                |_| Vec::new(),
            ),
        },
        _ => String::new(),
    };
    for panel_box in boxes {
        let mut object_box = ObjectBox::new();
        object_box.header = Some(Header::new(panel_box.title.clone()));
        object_box.background = Some("phui-box-blue-property".to_owned());
        object_box.children = Box::new(move |resources: &mut Resources| {
            if let Some(table) = &panel_box.table {
                let headers: Vec<String> =
                    table.headers.iter().map(|header| escape(header)).collect();
                return crate::phui::layout::Table {
                    headers,
                    column_classes: vec!["", "", "", "right wide", "", "date"],
                    no_data: Some(table.empty.to_owned()),
                    ..crate::phui::layout::Table::default()
                }
                .render(resources);
            }
            // The list requires its stylesheet before its values render.
            resources.require("phui-property-list-view-css");
            if let Some(text) = &panel_box.text_html {
                resources.require("phabricator-remarkup-css");
                return crate::phui::div(
                    "phui-property-list-section",
                    &crate::phui::div("phui-property-list-text-content", text),
                );
            }
            let mut properties = panel_box.properties.clone();
            for (index, items) in &panel_box.statuses {
                properties[*index].1 = phui_status_list(resources, items);
            }
            if !panel_box.sections.is_empty() {
                return views::property_list_with_sections(
                    resources,
                    &properties,
                    &panel_box.sections,
                );
            }
            views::property_list(resources, &properties)
        });
        main.push_str(&object_box.render(&mut resources));
    }
    let default_branch = repository.default_branch().unwrap_or_default();
    let mut actions: Vec<views::Action> = Vec::new();
    for action in curtain(repository, selected, can_edit) {
        if action.divider {
            actions.push(views::Action::divider());
        }
        actions.push({
            let href = match action.name {
                "Cluster Documentation" => phui_doclink("Cluster: Repositories"),
                "URI Documentation" => phui_doclink("Diffusion User Guide: URIs"),
                // A `DiffusionRequest` without a branch: the default one.
                "View Branches" => super::uri::generate(
                    repository,
                    "branches",
                    super::uri::Target {
                        branch: &default_branch,
                        ..super::uri::Target::default()
                    },
                ),
                _ => action.href,
            };
            views::Action {
                icon: Some(action.icon.to_owned()),
                disabled: action.disabled,
                workflow: action.workflow.unwrap_or(action.disabled),
                ..views::Action::link(action.name, href)
            }
        });
    }
    let side = if selected == "history" {
        String::new()
    } else {
        views::curtain_with_list_id(&mut resources, action_list_id.as_deref(), &actions, &[])
    };
    // `buildHeaderView()`.
    let (status_icon, status_color, status) = if repository.is_tracked() {
        ("fa-check", "bluegrey", "Active")
    } else {
        ("fa-ban", "indigo", "Inactive")
    };
    let button = |text: &str, icon: &str, href: String| Button {
        text: Some(text.to_owned()),
        icon: Some(Icon::new(icon)),
        color: Some("grey"),
        ..Button::link(href)
    };
    let header = Header {
        profile: true,
        href: Some(repository.uri()),
        image: Some((image, None)),
        status: Some(Tag {
            name: status.to_owned(),
            icon: Some(status_icon.to_owned()),
            color: Some(status_color.to_owned()),
            ..Tag::default()
        }),
        action_links: vec![
            button("View Repository", "fa-code", repository.uri()),
            button(
                "Help",
                "fa-book",
                phui_doclink("Diffusion User Guide: Managing Repositories"),
            ),
        ],
        action_list_id,
        ..Header::new(repository.display_name())
    }
    .render(&mut resources);
    let body = views::two_column(&mut resources, &[], &main, &side, &header);
    // `renderSideNav()`: the panels by group.
    let base = format!("{}manage/", repository.uri());
    let mut nav = Vec::new();
    for (key, name, group, icon) in &panels {
        if let Some(group) = group {
            nav.push(ListItem::label(*group));
        }
        let mut item = ListItem {
            icon: Some(icon.clone()),
            ..ListItem::link(*name, format!("{base}{key}/"))
        };
        if *key == selected {
            item.view.classes.push("phui-list-item-selected".to_owned());
        }
        nav.push(item);
    }
    let page = PhuiPage {
        title: format!("{} \u{b7} {}", current.1, repository.display_name()),
        application: &super::search::DIFFUSION,
        crumb_actions: Vec::new(),
        crumbs: vec![
            Crumb {
                name: super::search::DIFFUSION.name.to_owned(),
                href: Some("/diffusion/".to_owned()),
                icon: Some(super::search::DIFFUSION.icon.to_owned()),
            },
            Crumb {
                name: repository.display_name(),
                href: Some(repository.uri()),
                icon: None,
            },
            Crumb {
                name: "Manage".to_owned(),
                href: Some(base.clone()),
                icon: None,
            },
            Crumb {
                name: current.1.to_owned(),
                href: None,
                icon: None,
            },
        ],
        crumbs_border: true,
        nav: Some(SideNav {
            items: nav.clone(),
            profile_menu: false,
        }),
        // `setNavigation()`: the navigation is the mobile menu too.
        application_menu: nav,
        classes: Vec::new(),
    };
    let html = chrome.render(&mut resources, state.config(), &page, &body, headers)?;
    Ok(crate::phui::page::html_response(
        state.config(),
        headers,
        state.now(),
        html,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_documentation_like_php() {
        assert_eq!(
            doclink("Managing Daemons with phd"),
            "https://secure.phabricator.com/diviner/find/?name=Managing+Daemons+with+phd\
             &type=article&jump=1"
        );
    }

    #[test]
    fn reads_details() {
        assert_eq!(positive(Some(&serde_json::json!("12"))), Some(12));
        assert_eq!(positive(Some(&serde_json::json!(0))), None);
        assert_eq!(keys(Some(&serde_json::json!({"master": true}))), ["master"]);
    }
}
