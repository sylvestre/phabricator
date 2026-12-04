//! The notification menu of PHP's pages: `/notification/panel/`
//! (`PhabricatorNotificationPanelController`), the menu's content and the
//! unread count, byte for byte as PHP's `AphrontAjaxResponse` sends them,
//! and `/notification/clear/` (`PhabricatorNotificationClearController`),
//! "Mark All Read".
//!
//! The panel renders the viewer's ten newest notifications as
//! `PhabricatorNotificationBuilder` does: each story's title with its
//! hovercard links, its date in the viewer's time zone and time format,
//! and the Javelin metadata every link and icon adds, in PHP's order.
//! PHP renders the titles through `DifferentialTransaction`, which renders
//! the author's and the object's links before it hands most types to
//! their own code: those links are thrown away, but their metadata stays
//! in the answer, and Rust adds it too. PHP also renders the comments of
//! the stories it loads (their feed bodies, which the menu doesn't show),
//! and remarkup rules which link objects add metadata of their own.
//!
//! Ported: notifications about revisions whose titles name their author
//! and the revision only, in the types `tests/oracle/titles.expected`
//! pins down, by users who can be reached and aren't away, about
//! revisions whose tags the viewer can see. Left to PHP (`421`):
//! requests which aren't Ajax, notifications PHP would discard as
//! phantoms (about objects the viewer can no longer see, which it marks
//! read), an unread count PHP must cache, other stories and titles,
//! comments which may render links or embeds, more than a page of
//! notifications to look through, and the viewers and installs
//! `/search/hovercard/` leaves to PHP. The clear action writes for form
//! posts with a valid CSRF token; workflow requests and links carrying a
//! token go to PHP.

use std::collections::HashMap;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{RawQuery, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::Response;
use axum::{Router, routing};
use phab_app_differential::storage::{self, Revision, Transaction};
use phab_app_differential::title::{self, Part, Title};
use phab_app_feed::story::{self, NotificationPage, Order, StoryError, VisibleStory};
use phab_core::{Phid, PhidType, php};
use phab_db::{Database, edges, rows};
use serde_json::{Value, json};

use crate::celerity::{self, Resources};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::hovercard::{self, Handle};
use crate::login::request::LoginRequest;
use crate::state::WebState;
use crate::viewer::WebUser;
use crate::{datasource, project_edit, web_edit};

/// `PhabricatorNotificationsApplication`.
const APPLICATION: &str = "PhabricatorNotificationsApplication";

/// `PhabricatorUserNotificationCountCacheType::KEY_COUNT`.
const COUNT_CACHE: &str = "user.notification.count.v1";

/// `setLimit(10)`.
const PANEL_SIZE: usize = 10;

/// How many notifications Rust looks through for the ten it shows.
const ROWS: usize = 100;

/// `phutil_date_format()`'s window around now for dates without a year.
const RECENT: i64 = 30 * 24 * 60 * 60;

fn internal(error: impl std::error::Error + Send + Sync + 'static) -> PageError {
    PageError::Internal(Box::new(error))
}

fn story_error(error: StoryError) -> PageError {
    match error {
        StoryError::Unsupported(reason) => PageError::Fallback(reason),
        StoryError::Database(error) => error.into(),
        other => internal(other),
    }
}

/// `getUnreadNotificationCount()`: the cached count, `None` when the
/// cache holds none (PHP counts and writes it).
pub(crate) async fn cached_unread_count(
    database: &Database,
    user: &Phid,
) -> Result<Option<i64>, PageError> {
    let sql = format!(
        "SELECT cacheData FROM {} WHERE cacheIndex = ? AND userPHID = ?",
        database.table("user", "user_cache")
    );
    let row = phab_db::sqlx::query(&sql)
        .bind(phab_core::hash::digest_for_index(COUNT_CACHE.as_bytes()))
        .bind(user.as_str())
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    let Some(row) = row else {
        return Ok(None);
    };
    // getValueFromStorage(): `(int)` of the number PHP wrote.
    let data = rows::opt_text(&row, "cacheData")?.unwrap_or_default();
    data.parse()
        .map(Some)
        .map_err(|_| PageError::Fallback("unusual unread counts"))
}

/// `prunePhantomNotifications()` writes when an unread notification is
/// about an object the viewer can't see: that is left to PHP. Objects
/// other than revisions aren't checked here.
async fn check_phantoms<S: WebState>(state: &S, viewer: &WebUser) -> Result<(), PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT DISTINCT primaryObjectPHID FROM {} WHERE userPHID = ? AND hasViewed = 0",
        database.table("feed", "feed_storynotification")
    );
    let objects: Vec<Phid> = phab_db::sqlx::query(&sql)
        .bind(viewer.user.phid.as_str())
        .fetch_all(database.pool())
        .await
        .map_err(phab_db::DbError::from)?
        .iter()
        .map(|row| rows::text(row, "primaryObjectPHID").map(Phid::new))
        .collect::<Result<_, _>>()?;
    if objects
        .iter()
        .any(|phid| phid.phid_type() != PhidType::REVISION)
    {
        return Err(PageError::Fallback(
            "unread notifications about objects other than revisions",
        ));
    }
    let visible = visible_revisions(state, viewer, &objects).await?;
    if objects.iter().any(|phid| !visible.contains_key(phid)) {
        return Err(PageError::Fallback("phantom notifications PHP discards"));
    }
    Ok(())
}

async fn visible_revisions<S: WebState>(
    state: &S,
    viewer: &WebUser,
    phids: &[Phid],
) -> Result<HashMap<Phid, Revision>, PageError> {
    let mut phids = phids.to_vec();
    phids.sort();
    phids.dedup();
    if phids.is_empty() {
        return Ok(HashMap::new());
    }
    let database = state.database();
    let revisions = storage::load_revisions(database, &phids).await?;
    Ok(storage::visible_revisions(
        database,
        state.config(),
        &viewer.user.viewer(),
        revisions,
        state.now(),
    )
    .await
    .map_err(internal)?
    .into_iter()
    .map(|revision| (revision.phid.clone(), revision))
    .collect())
}

/// Whether PHP's feed engine renders `comment` without Javelin metadata,
/// resources or behaviors: no mention, project tag, object reference,
/// embed, link or Review Helper frontmatter, judged on the whole text
/// (PHP renders a summary of it). Conservative: text which merely looks
/// like one of those is refused too.
pub(crate) fn is_inert_comment(comment: &str) -> bool {
    const MARKERS: [&str; 9] = ["@", "#", "{", "}", "[", "]", "://", "mailto:", "---"];
    if MARKERS.iter().any(|marker| comment.contains(marker)) {
        return false;
    }
    let bytes = comment.as_bytes();
    for (index, pair) in bytes.windows(2).enumerate() {
        // Monograms (`D12`, `T3`, `rXYZ123`, `R2:abc`) have a letter
        // followed by a digit.
        if pair[0].is_ascii_alphabetic() && pair[1].is_ascii_digit() {
            return false;
        }
        // Repository callsigns (`rXYZ`) start a word.
        let starts_word = index == 0 || !bytes[index - 1].is_ascii_alphanumeric();
        if starts_word && pair[0] == b'r' && pair[1].is_ascii_uppercase() {
            return false;
        }
    }
    true
}

/// How many links `DifferentialTransaction::getTitleForFeed()` renders and
/// throws away before the title of `transaction` (the author's and the
/// object's), `None` for titles Rust doesn't render here. The types whose
/// own code renders the title are `tests/oracle/titles.expected`'s.
fn discarded_links(transaction: &Transaction) -> Option<usize> {
    match transaction.transaction_type.as_str() {
        // Returned from DifferentialTransaction's own switch.
        "differential:inline" => Some(0),
        "differential:action" => match transaction.new_value.as_str()? {
            "accept" | "reject" | "rethink" | "abandon" | "commit" | "request_review"
            | "reclaim" | "resign" | "claim" | "reopen" => Some(0),
            _ => None,
        },
        // Handed to the modular type, or to the parent class.
        "differential:update"
        | "differential.revision.abandon"
        | "differential.revision.accept"
        | "differential.revision.close"
        | "differential.revision.commandeer"
        | "differential.revision.plan"
        | "differential.revision.reclaim"
        | "differential.revision.reject"
        | "differential.revision.reopen"
        | "differential.revision.resign"
        | "differential.revision.summary"
        | "differential.revision.testplan"
        | "differential.revision.request"
        | "draft"
        | "core:create"
        | "core:comment" => Some(2),
        _ => None,
    }
}

/// A notification the panel shows.
pub(crate) struct Notification<'a> {
    story: &'a VisibleStory,
    transaction: &'a Transaction,
    title: Title,
    discarded: usize,
    unread: bool,
}

/// The title of a story the panel can render: text, the author and the
/// revision.
pub(crate) fn notification(
    story: &VisibleStory,
    unread: bool,
) -> Result<Notification<'_>, PageError> {
    let unsupported = PageError::Fallback("notifications Rust doesn't render");
    if story.object.phid_type() != PhidType::REVISION {
        return Err(unsupported);
    }
    let transaction = story.primary_transaction().ok_or(unsupported)?;
    let discarded = discarded_links(transaction).ok_or(PageError::Fallback(
        "notification titles Rust doesn't render",
    ))?;
    let title = title::feed_title(transaction)
        .ok()
        .flatten()
        .ok_or(PageError::Fallback(
            "notification titles Rust doesn't render",
        ))?;
    let names_only_author_and_object = title.0.iter().all(|part| match part {
        Part::Text(_) => true,
        Part::Handle(phid) => *phid == transaction.author_phid || *phid == story.object,
        _ => false,
    });
    if !names_only_author_and_object || transaction.author_phid.phid_type() != PhidType::USER {
        return Err(PageError::Fallback(
            "notification titles Rust doesn't render",
        ));
    }
    Ok(Notification {
        story,
        transaction,
        title,
        discarded,
        unread,
    })
}

/// The handles the titles link to: users who can be reached and aren't
/// away, and the revisions.
pub(crate) async fn load_handles<S: WebState>(
    state: &S,
    viewer: &WebUser,
    notifications: &[Notification<'_>],
) -> Result<HashMap<Phid, Handle>, PageError> {
    let database = state.database();
    let mut users: Vec<Phid> = notifications
        .iter()
        .map(|item| item.transaction.author_phid.clone())
        .collect();
    users.sort();
    users.dedup();
    let loaded = phab_auth::user::load_users_by_phid(database, &users).await?;
    if loaded.len() != users.len()
        || loaded
            .iter()
            .any(|user| user.is_disabled || !user.is_approved || !user.is_email_verified)
    {
        return Err(PageError::Fallback("authors who can't be reached"));
    }
    if phab_auth::user::any_away(database, &users, state.now()).await? != Some(false) {
        return Err(PageError::Fallback("authors who are away"));
    }
    let mut handles: HashMap<Phid, Handle> = loaded
        .into_iter()
        .map(|user| {
            let handle = Handle {
                phid: user.phid.clone(),
                uri: format!("/p/{}/", user.user_name),
                name: user.user_name,
                closed: false,
                is_user: true,
            };
            (user.phid, handle)
        })
        .collect();
    let objects: Vec<Phid> = notifications
        .iter()
        .map(|item| item.story.object.clone())
        .collect();
    let revisions = visible_revisions(state, viewer, &objects).await?;
    for phid in &objects {
        let revision = revisions
            .get(phid)
            .ok_or(PageError::Fallback("revisions the viewer can't see"))?;
        handles.insert(
            phid.clone(),
            Handle {
                phid: phid.clone(),
                name: format!("D{}: {}", revision.id, revision.title),
                uri: format!("/D{}", revision.id),
                closed: revision.is_closed(),
                is_user: false,
            },
        );
    }
    check_tags(state, viewer, &objects).await?;
    Ok(handles)
}

/// `newStoryView()` renders the tags of each revision with
/// `renderLink()`, which adds metadata for tags the viewer can't see (a
/// lock icon): those are left to PHP.
async fn check_tags<S: WebState>(
    state: &S,
    viewer: &WebUser,
    objects: &[Phid],
) -> Result<(), PageError> {
    let database = state.database();
    let mut tags: Vec<Phid> =
        edges::load_edges(database, objects, &[edges::OBJECT_HAS_PROJECT], None)
            .await?
            .into_iter()
            .map(|edge| edge.dst)
            .collect();
    tags.sort();
    tags.dedup();
    if tags.is_empty() {
        return Ok(());
    }
    if tags
        .iter()
        .any(|phid| phid.phid_type() != PhidType::PROJECT)
    {
        return Err(PageError::Fallback("revision tags which aren't projects"));
    }
    let projects = phab_app_project::storage::load_by_phid(database, &tags).await?;
    let (projects, _) = phab_app_project::policy::visible_projects(
        database,
        state.config(),
        &viewer.user.viewer(),
        projects,
        state.now(),
    )
    .await
    .map_err(internal)?;
    if projects.len() != tags.len() {
        return Err(PageError::Fallback("revision tags the viewer can't see"));
    }
    Ok(())
}

/// `getUserSetting('time-format')`, as a `strftime()` format; `None` for
/// formats other than PHP's two choices.
pub(crate) async fn time_format<S: WebState>(
    state: &S,
    viewer: &WebUser,
) -> Result<&'static str, PageError> {
    let database = state.database();
    let user = phab_app_settings::preferences::load(database, &viewer.user.phid)
        .await
        .map_err(internal)?;
    let global = phab_app_settings::preferences::load_global(database)
        .await
        .map_err(internal)?;
    match hovercard::setting(&user, global.as_ref(), "time-format") {
        None => Ok("%-I:%M %p"),
        Some(Value::String(format)) if format == "g:i A" => Ok("%-I:%M %p"),
        Some(Value::String(format)) if format == "H:i" => Ok("%H:%M"),
        Some(_) => Err(PageError::Fallback("unusual time formats")),
    }
}

/// `phabricator_datetime()` in English.
fn datetime(
    epoch: i64,
    zone: &jiff::tz::TimeZone,
    time: &str,
    now: i64,
) -> Result<String, PageError> {
    if epoch == 0 {
        return Ok(String::new());
    }
    let date = if epoch < now + RECENT && epoch > now - RECENT {
        "%a, %b %-d"
    } else {
        "%b %-d %Y"
    };
    let timestamp = jiff::Timestamp::from_second(epoch).map_err(internal)?;
    Ok(timestamp
        .to_zoned(zone.clone())
        .strftime(&format!("{date}, {time}"))
        .to_string())
}

/// A title as `pht()` renders it in HTML: the text escaped, handles as
/// hovercard links.
fn title_html(
    resources: &mut Resources,
    title: &Title,
    handles: &HashMap<Phid, Handle>,
) -> Result<String, PageError> {
    let mut html = String::new();
    for part in &title.0 {
        match part {
            Part::Text(text) => html.push_str(&escape(text)),
            Part::Handle(phid) => {
                let handle = handles
                    .get(phid)
                    .ok_or(PageError::Fallback("handles Rust doesn't render"))?;
                html.push_str(&hovercard::handle_link(resources, handle, true));
            }
            _ => {
                return Err(PageError::Fallback(
                    "notification titles Rust doesn't render",
                ));
            }
        }
    }
    Ok(html)
}

/// `renderHovercardLink()` of a link `getTitleForFeed()` throws away.
fn discard_link(resources: &mut Resources, phid: &Phid) {
    resources.init_behavior("phui-hovercards");
    resources.add_metadata(json!({"hovercardSpec": {"objectPHID": phid.as_str()}}));
}

/// What `renderNotification()` needs beyond the stories.
pub(crate) struct Context<'a> {
    pub(crate) handles: &'a HashMap<Phid, Handle>,
    pub(crate) zone: &'a jiff::tz::TimeZone,
    pub(crate) time: &'a str,
    pub(crate) now: i64,
}

/// `renderView()` and `renderNotification()` of a story.
pub(crate) fn render_notification(
    resources: &mut Resources,
    item: &Notification<'_>,
    context: &Context<'_>,
) -> Result<String, PageError> {
    let author = &item.transaction.author_phid;
    let object = &item.story.object;
    if item.discarded == 2 {
        discard_link(resources, author);
        discard_link(resources, object);
    }
    let title = title_html(resources, &item.title, context.handles)?;
    let uri = &context
        .handles
        .get(object)
        .ok_or(PageError::Fallback("handles Rust doesn't render"))?
        .uri;
    let icon = hovercard::icon_html(
        resources,
        "fa-circle",
        Some("phabricator-notification-status"),
    );
    let epoch = i64::try_from(item.story.row.epoch()).map_err(internal)?;
    let date = datetime(epoch, context.zone, context.time, context.now)?;
    let meta = resources.add_metadata(json!({ "href": uri }));
    let unread = if item.unread {
        " phabricator-notification-unread"
    } else {
        ""
    };
    Ok(format!(
        concat!(
            r#"<div class="phabricator-notification{unread}" data-sigil="notification" "#,
            r#"data-meta="{meta}">{title}<div class="phabricator-notification-foot">"#,
            "{icon}{date}</div></div>",
        ),
        unread = unread,
        meta = meta,
        title = title,
        icon = icon,
        date = escape(&date),
    ))
}

/// The viewer's newest notifications, as PHP's query pages through them:
/// the shown ones, and every story PHP loads up to the last of them.
async fn load_notifications<S: WebState>(
    state: &S,
    viewer: &WebUser,
) -> Result<(Vec<(VisibleStory, bool)>, Vec<VisibleStory>), PageError> {
    let database = state.database();
    let rows = story::load_notification_page(
        database,
        NotificationPage {
            user: &viewer.user.phid,
            unread: false,
            after: None,
            order: Order::Newest,
            limit: ROWS,
        },
    )
    .await?;
    let exhausted = rows.len() < ROWS;
    let has_viewed: HashMap<u64, bool> = rows
        .iter()
        .map(|(row, viewed)| (row.chronological_key, *viewed))
        .collect();
    let keys: Vec<u64> = rows.iter().map(|(row, _)| row.chronological_key).collect();
    let stories = story::load_visible(
        database,
        state.config(),
        &viewer.user.viewer(),
        rows.into_iter().map(|(row, _)| row).collect(),
        state.now(),
        story::Unported::Fail,
    )
    .await
    .map_err(story_error)?;
    let mut visible: HashMap<u64, VisibleStory> = stories
        .visible
        .into_iter()
        .map(|story| (story.row.chronological_key, story))
        .collect();
    let mut hidden: HashMap<u64, VisibleStory> = stories
        .hidden
        .into_iter()
        .map(|story| (story.row.chronological_key, story))
        .collect();
    // A user has one notification per story (the table's unique key).
    let mut shown = Vec::new();
    let mut loaded = Vec::new();
    for key in keys {
        if shown.len() == PANEL_SIZE {
            break;
        }
        if let Some(story) = visible.remove(&key) {
            loaded.push(story.clone());
            shown.push((story, !has_viewed[&key]));
        } else if let Some(story) = hidden.remove(&key) {
            loaded.push(story);
        }
    }
    if shown.len() < PANEL_SIZE && !exhausted {
        return Err(PageError::Fallback("more than a page of notifications"));
    }
    Ok((shown, loaded))
}

/// The viewer's notifications (the unread ones only when `unread`), when
/// they fit on one page of `limit` (`/notification/`'s list): the shown
/// ones with whether they are unread, and every story PHP loads (all of
/// them, as one page holds every row). More rows go to PHP, which pages
/// them.
pub(crate) async fn load_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    unread: bool,
    limit: usize,
) -> Result<(Vec<(VisibleStory, bool)>, Vec<VisibleStory>), PageError> {
    let database = state.database();
    let rows = story::load_notification_page(
        database,
        NotificationPage {
            user: &viewer.user.phid,
            unread,
            after: None,
            order: Order::Newest,
            limit: limit + 1,
        },
    )
    .await?;
    if rows.len() > limit {
        return Err(PageError::Fallback("more than a page of notifications"));
    }
    let has_viewed: HashMap<u64, bool> = rows
        .iter()
        .map(|(row, viewed)| (row.chronological_key, *viewed))
        .collect();
    let keys: Vec<u64> = rows.iter().map(|(row, _)| row.chronological_key).collect();
    let stories = story::load_visible(
        database,
        state.config(),
        &viewer.user.viewer(),
        rows.into_iter().map(|(row, _)| row).collect(),
        state.now(),
        story::Unported::Fail,
    )
    .await
    .map_err(story_error)?;
    let mut visible: HashMap<u64, VisibleStory> = stories
        .visible
        .into_iter()
        .map(|story| (story.row.chronological_key, story))
        .collect();
    let mut hidden: HashMap<u64, VisibleStory> = stories
        .hidden
        .into_iter()
        .map(|story| (story.row.chronological_key, story))
        .collect();
    let mut shown = Vec::new();
    let mut loaded = Vec::new();
    for key in keys {
        if let Some(story) = visible.remove(&key) {
            loaded.push(story.clone());
            shown.push((story, !has_viewed[&key]));
        } else if let Some(story) = hidden.remove(&key) {
            loaded.push(story);
        }
    }
    Ok((shown, loaded))
}

/// `GET|POST /notification/panel/`.
pub(crate) async fn panel<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    let parameters = datasource::parameters(query.as_deref(), &body);
    let present = |name: &str| parameters.contains_key(name);
    if !present("__ajax__") || present("__quicksand__") {
        return Err(PageError::Fallback("the notification panel as a page"));
    }
    viewer.require_application(state, APPLICATION).await?;
    let block = hovercard::metadata_block(parameters.get("__metablock__"))?;
    let zone = hovercard::viewer_time_zone(state, &viewer).await?;
    let time = time_format(state, &viewer).await?;
    let map = celerity::load().ok_or(PageError::Fallback("a Celerity map Rust can't read"))?;

    let count = cached_unread_count(state.database(), &viewer.user.phid)
        .await?
        .ok_or(PageError::Fallback("an unread count PHP must cache"))?;
    if count != 0 {
        check_phantoms(state, &viewer).await?;
    }

    let (shown, loaded) = load_notifications(state, &viewer).await?;
    if loaded
        .iter()
        .flat_map(|story| &story.comments)
        .any(|comment| !is_inert_comment(comment))
    {
        return Err(PageError::Fallback(
            "comments which may render links or embeds",
        ));
    }
    let notifications = shown
        .iter()
        .map(|(story, unread)| notification(story, *unread))
        .collect::<Result<Vec<_>, _>>()?;
    let handles = load_handles(state, &viewer, &notifications).await?;
    let shared = Context {
        handles: &handles,
        zone: &zone,
        time,
        now: state.now(),
    };

    let mut resources = Resources::new(block);
    let mut rendered = String::new();
    for item in &notifications {
        rendered.push_str(&render_notification(&mut resources, item, &shared)?);
    }
    let (clear_uri, clear_class) = if let Some((story, _)) = shown.first() {
        (
            format!(
                "/notification/clear/?chronoKey={}",
                story.row.chronological_key
            ),
            "phabricator-notification-clear-all",
        )
    } else {
        rendered.clear();
        rendered.push_str(
            r#"<div class="phabricator-notification no-notifications">You have no notifications.</div>"#,
        );
        (
            "/notification/clear/".to_owned(),
            "phabricator-notification-clear-all disabled",
        )
    };
    let content = format!(
        concat!(
            r#"<div class="phabricator-notification-header">"#,
            r#"<a href="/notification/">Notifications</a>"#,
            r#"<a href="{uri}" class="{class}" data-sigil="workflow">Mark All Read</a>"#,
            "</div>{rendered}",
        ),
        uri = escape(&clear_uri),
        class = clear_class,
        rendered = rendered,
    );
    let answer = resources
        .ajax_answer(
            &map,
            state.config(),
            "default",
            json!({"content": content, "number": count}),
        )
        .ok_or(PageError::Fallback(
            "resources missing from the Celerity map",
        ))?;
    let body = format!(
        "for (;;);{}",
        phab_conduit::json::encode(&Value::Object(answer))
    );
    Ok(datasource::ajax_response(state, &headers, body))
}

/// `GET|POST /notification/clear/`: the dialog, and marking the
/// notifications up to `chronoKey` read for its form post.
pub(crate) async fn clear<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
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
    let chrono_key = request.str("chronoKey").map(str::to_owned);
    if request.is_post() {
        web_edit::check_form_post(state, &viewer, &request)?;
        if state.config().is_read_only() {
            return Err(PageError::Fallback("writes on a read-only install"));
        }
        let database = state.database();
        let sql = format!(
            "UPDATE {} SET hasViewed = 1 WHERE userPHID = ? AND hasViewed = 0 and \
             chronologicalKey <= ?",
            database.table("feed", "feed_storynotification")
        );
        phab_db::sqlx::query(&sql)
            .bind(viewer.user.phid.as_str())
            .bind(chrono_key.unwrap_or_default())
            .execute(database.pool())
            .await
            .map_err(phab_db::DbError::from)?;
        // PhabricatorUserCache::clearCache().
        let sql = format!(
            "DELETE FROM {} WHERE cacheIndex = ? AND userPHID = ?",
            database.table("user", "user_cache")
        );
        phab_db::sqlx::query(&sql)
            .bind(phab_core::hash::digest_for_index(COUNT_CACHE.as_bytes()))
            .bind(viewer.user.phid.as_str())
            .execute(database.pool())
            .await
            .map_err(phab_db::DbError::from)?;
        return Ok(request.redirect(state.config(), "/notification/"));
    }
    if request.exists("__csrf__") {
        // hasCSRF(): a link carrying a token clears without a dialog.
        return Err(PageError::Fallback("clearing from a link"));
    }
    let cancel = "/notification/".to_owned();
    let Some(chrono_key) = chrono_key.filter(|key| php::is_truthy_str(key)) else {
        return Ok(project_edit::dialog(
            state,
            &viewer,
            &uri,
            (
                "No notifications to mark as read.",
                vec!["You have no unread notifications."],
                None,
            ),
            Vec::new(),
            cancel,
        ));
    };
    let serious = state
        .config()
        .value("phabricator.serious-business")
        .is_some_and(php::is_truthy);
    let text = if serious {
        "All unread notifications will be marked as read. You can not undo this action."
    } else {
        "You can't ignore your problems forever, you know."
    };
    Ok(project_edit::dialog(
        state,
        &viewer,
        &uri,
        (
            "Really mark all notifications as read?",
            vec![text],
            Some("Mark All Read"),
        ),
        vec![("chronoKey", chrono_key)],
        cancel,
    ))
}

/// The routes of the notification menu.
pub(crate) fn routes<S: WebState>() -> Router<Arc<S>> {
    Router::new()
        .route(
            "/notification/panel/",
            routing::get(panel::<S>).post(panel::<S>),
        )
        .route(
            "/notification/clear/",
            routing::get(clear::<S>).post(clear::<S>),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_comments_are_inert() {
        assert!(is_inert_comment("Looks good to me, thanks!"));
        assert!(is_inert_comment(
            "Fixed in the next version.\n\n**Nit**: rename it."
        ));
        for comment in [
            "cc @alice",
            "See D12.",
            "Like T3",
            "see rMOZ",
            "{F12}",
            "[[ wiki ]]",
            "https://example.com",
            "#project",
            "---\nreviewhelper:\n---",
            "mailto:a",
        ] {
            assert!(!is_inert_comment(comment), "{comment}");
        }
        // Words which merely contain an uppercase letter after an "r".
        assert!(is_inert_comment("our Rust code"));
    }

    #[test]
    fn datetimes_are_formatted_like_php() {
        let utc = jiff::tz::TimeZone::UTC;
        let now = 1_800_000_000;
        assert_eq!(
            datetime(now - 86_400, &utc, "%-I:%M %p", now).unwrap(),
            "Thu, Jan 14, 8:00 AM"
        );
        assert_eq!(
            datetime(1_700_000_000, &utc, "%H:%M", now).unwrap(),
            "Nov 14 2023, 22:13"
        );
    }

    /// The titles of `titles.expected` whose types the panel renders, with
    /// the metadata IDs PHP gave them: each title starts where the
    /// previous one's links ended, plus the links PHP threw away.
    #[test]
    fn titles_match_php() {
        let directory = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../apps/differential/tests/oracle"
        );
        let cases: Vec<Value> = serde_json::from_str(
            &std::fs::read_to_string(format!("{directory}/titles.json")).unwrap(),
        )
        .unwrap();
        let expected: Vec<Value> = std::fs::read_to_string(format!("{directory}/titles.expected"))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let handle = |phid: &str, name: &str, uri: &str, is_user| Handle {
            phid: Phid::new(phid),
            name: name.to_owned(),
            uri: uri.to_owned(),
            closed: false,
            is_user,
        };
        let handles: HashMap<Phid, Handle> = [
            handle("PHID-USER-alice", "alice", "/p/alice/", true),
            handle("PHID-USER-bob", "bob", "/p/bob/", true),
            handle("PHID-DREV-1", "D1: Fix it", "/D1", false),
        ]
        .into_iter()
        .map(|handle| (handle.phid.clone(), handle))
        .collect();
        let metas = |html: &str| -> Vec<usize> {
            html.split("data-meta=\"0_")
                .skip(1)
                .map(|rest| rest.split('"').next().unwrap().parse().unwrap())
                .collect()
        };
        let mut checked = 0;
        let mut end = 0;
        // Whether the previous title's metadata ended with its last link:
        // titles PHP renders with code Rust doesn't model may add more.
        let mut previous_known = true;
        for (case, expected) in cases.iter().zip(&expected) {
            let html = expected["html"].as_str().unwrap_or_default();
            let ids = metas(html);
            let start = end;
            if let Some(last) = ids.last() {
                end = last + 1;
            }
            let transaction = Transaction {
                phid: Phid::new("PHID-XACT-DREV-1"),
                author_phid: Phid::new(case["author"].as_str().unwrap()),
                object_phid: Phid::new("PHID-DREV-1"),
                view_policy: "users".to_owned(),
                edit_policy: "users".to_owned(),
                comment_phid: None,
                transaction_type: case["type"].as_str().unwrap().to_owned(),
                old_value: case["old"].clone(),
                new_value: case["new"].clone(),
                metadata: case["metadata"].clone(),
            };
            let known = previous_known;
            previous_known = false;
            let Some(discarded) = discarded_links(&transaction) else {
                continue;
            };
            if transaction.author_phid.as_str() == "PHID-USER-hidden" {
                continue;
            }
            previous_known = true;
            if !known {
                continue;
            }
            let title = title::feed_title(&transaction).unwrap().unwrap();
            let mut resources = Resources::new(0);
            for _ in 0..start {
                resources.add_metadata(json!([]));
            }
            if discarded == 2 {
                discard_link(&mut resources, &transaction.author_phid);
                discard_link(&mut resources, &transaction.object_phid);
            }
            let rendered = title_html(&mut resources, &title, &handles).unwrap();
            assert_eq!(rendered, html, "{case}");
            checked += 1;
        }
        assert!(checked > 25, "{checked}");
    }
}
