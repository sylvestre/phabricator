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
//! revisions whose tags the viewer can see, with the comments of the
//! stories rendered (not shown) as on `/notification/`. Left to PHP (`421`):
//! requests which aren't Ajax, notifications PHP would discard as
//! phantoms (about objects the viewer can no longer see, which it marks
//! read), an unread count PHP must cache, other stories and titles,
//! comments the pages' remarkup leaves to PHP, more than a page of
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
use phab_app_differential::storage::{self, Revision};
use phab_app_feed::story::{self, NotificationPage, Order, StoryError, VisibleStory};
use phab_core::{Phid, PhidType, php};
use phab_db::{Database, edges, rows};
use serde_json::{Value, json};

use crate::celerity::{self, Resources};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::feed_builder::{StoryHandles, TitlePlan};
use crate::login::request::LoginRequest;
use crate::state::WebState;
use crate::viewer::WebUser;
use crate::{datasource, hovercard, project_edit, web_edit};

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

/// `getUnreadNotificationCount()`: the cached count, or the count PHP
/// computes when the cache holds none
/// (`PhabricatorUserNotificationCountCacheType::newValueForUsers()`, which
/// PHP then caches: Rust doesn't write it).
pub(crate) async fn unread_count(database: &Database, user: &Phid) -> Result<i64, PageError> {
    if let Some(count) = cached_unread_count(database, user).await? {
        return Ok(count);
    }
    let sql = format!(
        "SELECT COUNT(*) AS n FROM {} WHERE userPHID = ? AND hasViewed = 0",
        database.table("feed", "feed_storynotification")
    );
    let row = phab_db::sqlx::query(&sql)
        .bind(user.as_str())
        .fetch_one(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    Ok(rows::int(&row, "n")?)
}

/// `prunePhantomNotifications()` writes when an unread notification is
/// about an object the viewer can't see: that is left to PHP. Objects
/// other than revisions, users, files, commits and projects (since
/// `wip/feed-tail-4`) aren't checked here.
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
    if objects.iter().any(|phid| {
        !matches!(
            phid.phid_type(),
            PhidType::REVISION
                | PhidType::USER
                | PhidType::FILE
                | PhidType::COMMIT
                | PhidType::PROJECT
        )
    }) {
        return Err(PageError::Fallback(
            "unread notifications about objects other than revisions, users, files, commits \
             and projects",
        ));
    }
    // Commits and projects: their handles are complete when their queries
    // load them for the viewer.
    let of = |kind: PhidType| -> Vec<Phid> {
        objects
            .iter()
            .filter(|phid| phid.phid_type() == kind)
            .cloned()
            .collect()
    };
    let (commits, projects) = (of(PhidType::COMMIT), of(PhidType::PROJECT));
    // PHP purges notifications about objects of an application the viewer
    // can't see; Rust doesn't evaluate application policies here.
    for (list, kind) in [(&commits, PhidType::COMMIT), (&projects, PhidType::PROJECT)] {
        if !list.is_empty() && !story::application_view_is_default(state.config(), kind) {
            return Err(PageError::Fallback(
                "notifications about objects of an application with a configured view policy",
            ));
        }
    }
    let viewer_policy = viewer.user.viewer();
    let visible_commits = story::visible_commits(
        database,
        state.config(),
        &viewer_policy,
        &commits,
        state.now(),
    )
    .await
    .map_err(story_error)?;
    let visible_projects = story::visible_projects(
        database,
        state.config(),
        &viewer_policy,
        &projects,
        state.now(),
    )
    .await
    .map_err(story_error)?;
    if visible_commits.len() != commits.len() || visible_projects.len() != projects.len() {
        return Err(PageError::Fallback("phantom notifications PHP discards"));
    }
    let objects: Vec<Phid> = objects
        .into_iter()
        .filter(|phid| !matches!(phid.phid_type(), PhidType::COMMIT | PhidType::PROJECT))
        .collect();
    let (files, objects): (Vec<Phid>, Vec<Phid>) = objects
        .into_iter()
        .partition(|phid| phid.phid_type() == PhidType::FILE);
    let (users, revisions): (Vec<Phid>, Vec<Phid>) = objects
        .into_iter()
        .partition(|phid| phid.phid_type() == PhidType::USER);
    let visible = visible_revisions(state, viewer, &revisions).await?;
    if revisions.iter().any(|phid| !visible.contains_key(phid)) {
        return Err(PageError::Fallback("phantom notifications PHP discards"));
    }
    // Every user's handle is complete (their view policy is public, and
    // People can't be uninstalled), unless the user is gone.
    let existing = phab_auth::user::load_users_by_phid(database, &users).await?;
    if existing.len() != users.len() {
        return Err(PageError::Fallback("phantom notifications PHP discards"));
    }
    let visible_files = story::visible_files(
        database,
        state.config(),
        &viewer.user.viewer(),
        &files,
        state.now(),
    )
    .await
    .map_err(story_error)?;
    if visible_files.len() != files.len() {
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

/// A notification the panel shows.
pub(crate) struct Notification<'a> {
    story: &'a VisibleStory,
    title: TitlePlan,
    unread: bool,
}

/// A story whose title the panel renders like PHP
/// ([`TitlePlan::new()`]).
pub(crate) fn notification<'a>(
    config: &phab_core::Config,
    story: &'a VisibleStory,
    unread: bool,
) -> Result<Notification<'a>, PageError> {
    let unsupported = || PageError::Fallback("notification titles Rust doesn't render");
    let transaction = story.primary_transaction().ok_or_else(unsupported)?;
    let title = TitlePlan::new(config, &story.object, transaction).ok_or_else(unsupported)?;
    Ok(Notification {
        story,
        title,
        unread,
    })
}

/// The handles the titles link to and the objects the notifications are
/// about ([`StoryHandles::load()`]), when the tags of the objects render
/// without metadata.
pub(crate) async fn load_handles<S: WebState>(
    state: &S,
    viewer: &WebUser,
    notifications: &[Notification<'_>],
) -> Result<StoryHandles, PageError> {
    let mut phids = Vec::new();
    let mut users = Vec::new();
    let mut objects = Vec::new();
    for item in notifications {
        let (title, policy_users) = item.title.phids();
        phids.extend(title);
        users.extend(policy_users);
        objects.push(item.story.object.clone());
    }
    phids.extend(objects.iter().cloned());
    let handles = StoryHandles::load(state, viewer, &phids, &users, &[]).await?;
    check_tags(state, viewer, &objects).await?;
    Ok(handles)
}

/// `newStoryView()` renders the tags of each revision and commit with
/// `renderLink()`, which adds metadata for tags the viewer can't see (a
/// lock icon): those are left to PHP.
async fn check_tags<S: WebState>(
    state: &S,
    viewer: &WebUser,
    objects: &[Phid],
) -> Result<(), PageError> {
    let database = state.database();
    let objects: Vec<Phid> = objects
        .iter()
        .filter(|phid| matches!(phid.phid_type(), PhidType::REVISION | PhidType::COMMIT))
        .cloned()
        .collect();
    let objects = objects.as_slice();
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

/// What `renderNotification()` needs beyond the stories.
pub(crate) struct Context<'a> {
    pub(crate) handles: &'a StoryHandles,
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
    let title = context.handles.render_title(resources, &item.title)?;
    let uri = &context.handles.get(&item.story.object)?.uri;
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
/// the shown ones (newest first), every story PHP loads up to the last of
/// them, and the key of the query's first result (`head($stories)`, the
/// panel's "Mark All Read" link), which a later round may have replaced:
/// not always the newest.
async fn load_notifications<S: WebState>(
    state: &S,
    viewer: &WebUser,
) -> Result<(Vec<(VisibleStory, bool)>, Vec<VisibleStory>, Option<u64>), PageError> {
    let database = state.database();
    let rows = story::load_notification_page(
        database,
        NotificationPage {
            user: Some(&viewer.user.phid),
            unread: false,
            after: None,
            order: Order::Newest,
            newer_than: None,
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
    stories.check_notifications().map_err(story_error)?;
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
    // `execute()` with `setLimit(10)`: rounds of as many rows as results
    // are missing; `willFilterPage()` returns each round's stories as a
    // list, which `execute()` stores by position, so a later round's
    // results replace the earlier ones at the same positions (each still
    // counts). A user has one notification per story (the table's unique
    // key).
    let mut shown: Vec<(VisibleStory, bool)> = Vec::new();
    let mut loaded = Vec::new();
    let mut count = 0;
    let mut next = 0;
    'rounds: loop {
        let raw = PANEL_SIZE - count;
        let round = keys
            .get(next..(next + raw).min(keys.len()))
            .unwrap_or_default();
        if round.len() < raw && !exhausted {
            return Err(PageError::Fallback("more than a page of notifications"));
        }
        next += round.len();
        let mut position = 0;
        for key in round {
            if let Some(story) = visible.remove(key) {
                loaded.push(story.clone());
                let item = (story, !has_viewed[key]);
                match shown.get_mut(position) {
                    Some(slot) => *slot = item,
                    None => shown.push(item),
                }
                position += 1;
                count += 1;
                if count >= PANEL_SIZE {
                    break 'rounds;
                }
            } else if let Some(story) = hidden.remove(key) {
                loaded.push(story);
            }
        }
        if round.len() < raw {
            break;
        }
        // The query overheats past ten times its limit (PHP's exception).
        if next >= PANEL_SIZE * 10 {
            return Err(PageError::Fallback("an overheated notification query"));
        }
    }
    let head = shown.first().map(|(story, _)| story.row.chronological_key);
    // `PhabricatorNotificationBuilder`: newest first (`krsort()`).
    shown.sort_by_key(|(story, _)| std::cmp::Reverse(story.row.chronological_key));
    Ok((shown, loaded, head))
}

/// `PhabricatorNotificationQuery` of the viewer's notifications, paged
/// by chronological key: a row with its story once the filter found it
/// visible, and every story the filter loaded (`loadAllFromRows()`,
/// whose comments PHP renders), in order.
struct Notifications<'a, S> {
    state: &'a S,
    viewer: &'a WebUser,
    unread: bool,
    loaded: std::sync::Mutex<Vec<VisibleStory>>,
    /// The rounds of a query before a cursor.
    rounds: std::sync::atomic::AtomicUsize,
}

/// A notification row, whether the viewer viewed it, and its story once
/// visible.
type NotificationRow = (story::StoryRow, bool, Option<VisibleStory>);

impl<S: WebState> Notifications<'_, S> {
    /// The stories of `rows` the viewer sees in notifications, and those
    /// the query loaded.
    async fn stories(
        &self,
        rows: Vec<NotificationRow>,
        record: bool,
    ) -> Result<Vec<NotificationRow>, phab_conduit::MethodError> {
        use phab_conduit::MethodError;
        let stories = story::load_visible(
            self.state.database(),
            self.state.config(),
            &self.viewer.user.viewer(),
            rows.iter().map(|(row, _, _)| row.clone()).collect(),
            self.state.now(),
            story::Unported::Fail,
        )
        .await
        .map_err(|error| match error {
            StoryError::Unsupported(reason) => MethodError::Unsupported(reason),
            other => MethodError::internal(other),
        })?;
        stories.check_notifications()?;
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
        let mut loaded = self
            .loaded
            .lock()
            .map_err(|_| MethodError::internal("a poisoned lock"))?;
        let mut shown = Vec::new();
        for (row, viewed, _) in rows {
            let key = row.chronological_key;
            if let Some(story) = visible.remove(&key) {
                if record {
                    loaded.push(story.clone());
                }
                shown.push((row, viewed, Some(story)));
            } else if let Some(story) = hidden.remove(&key)
                && record
            {
                loaded.push(story);
            }
        }
        Ok(shown)
    }
}

impl<S: WebState> phab_conduit::pager::PolicyAwareQuery for Notifications<'_, S> {
    type Row = NotificationRow;

    // `willFilterPage()` returns the stories as a list.
    const RESULTS_BY_POSITION: bool = true;

    fn query_class(&self) -> &'static str {
        "PhabricatorNotificationQuery"
    }

    fn id(row: &Self::Row) -> u64 {
        row.0.chronological_key
    }

    async fn load(
        &self,
        ids: Option<&[u64]>,
        after: Option<u64>,
        direction: phab_conduit::pager::Direction,
        limit: Option<usize>,
    ) -> Result<Vec<Self::Row>, phab_conduit::MethodError> {
        // The cursor (`withKeys()`): a notification of the key, anyone's:
        // the cursor's query has no `withUserPHIDs()`.
        // Backwards, `loadPage()` still orders by `chronologicalKey DESC`:
        // the newest rows past the cursor, once (another round would load
        // them again).
        let backward = ids.is_none() && direction == phab_conduit::pager::Direction::Backward;
        if backward
            && self
                .rounds
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                > 0
        {
            return Err(phab_conduit::MethodError::Unsupported(
                "notifications before a cursor past one round",
            ));
        }
        let (after, newer_than, limit) = match ids {
            Some([key]) => (key.checked_add(1), None, Some(1)),
            Some(_) => return Err(phab_conduit::MethodError::Unsupported("several cursors")),
            None if backward => (None, after, limit),
            None => (after, None, limit),
        };
        let rows = story::load_notification_page(
            self.state.database(),
            NotificationPage {
                user: ids.is_none().then_some(&self.viewer.user.phid),
                // The cursor's query has no `withUnread()`.
                unread: self.unread && ids.is_none(),
                after,
                order: Order::Newest,
                newer_than,
                limit: limit.unwrap_or(usize::MAX >> 1),
            },
        )
        .await?;
        Ok(rows
            .into_iter()
            .filter(|(row, _)| ids.is_none_or(|ids| ids.contains(&row.chronological_key)))
            .map(|(row, viewed)| (row, viewed, None))
            .collect())
    }

    async fn filter(
        &self,
        rows: Vec<Self::Row>,
    ) -> Result<Vec<Self::Row>, phab_conduit::MethodError> {
        self.stories(rows, true).await
    }

    async fn filter_cursor(
        &self,
        rows: Vec<Self::Row>,
    ) -> Result<Vec<Self::Row>, phab_conduit::MethodError> {
        self.stories(rows, false).await
    }
}

/// The viewer's notifications (the unread ones only when `unread`) on the
/// page the pager's `cursor` names (`/notification/`'s list), `size` at a
/// time: the shown ones (newest first) with whether they are unread,
/// every story PHP loads, the chronological keys of the pager's next and
/// previous links, and the key of the page's first result (the oldest one
/// before a cursor). A cursor whose story the viewer can't load is left to
/// PHP.
pub(crate) async fn load_paged<S: WebState>(
    state: &S,
    viewer: &WebUser,
    unread: bool,
    (cursor, size): (Option<crate::search_page::PageCursor>, usize),
) -> Result<
    (
        Vec<(VisibleStory, bool)>,
        Vec<VisibleStory>,
        ((Option<u64>, Option<u64>), Option<u64>),
    ),
    PageError,
> {
    let query = Notifications {
        state,
        viewer,
        unread,
        loaded: std::sync::Mutex::default(),
        rounds: std::sync::atomic::AtomicUsize::new(0),
    };
    let paging = crate::search_page::PageCursor::paging(cursor, size);
    let (start, direction) = paging.start();
    let found = phab_conduit::pager::execute(&query, start, direction, size + 1)
        .await
        .map_err(|error| match error {
            phab_conduit::MethodError::Conduit { .. } => {
                PageError::Fallback("invalid cursors or overheated queries")
            }
            other => crate::harbormaster::method_error(other),
        })?;
    // `didLoadResults()` reverses the rows of a query before a cursor:
    // oldest first, as `loadPage()` loaded them newest first.
    let paged = paging.pager().slice(found);
    let keys = (
        paged.next.as_ref().map(|row| row.0.chronological_key),
        paged.previous.as_ref().map(|row| row.0.chronological_key),
    );
    let head = paged.items.first().map(|row| row.0.chronological_key);
    let mut shown: Vec<(VisibleStory, bool)> = paged
        .items
        .into_iter()
        .filter_map(|(_, viewed, story)| Some((story?, !viewed)))
        .collect();
    // `PhabricatorNotificationBuilder`: newest first (`krsort()`).
    shown.sort_by_key(|(story, _)| std::cmp::Reverse(story.row.chronological_key));
    let loaded = query
        .loaded
        .into_inner()
        .map_err(|_| PageError::Fallback("a poisoned lock"))?;
    Ok((shown, loaded, (keys, head)))
}

/// `GET|POST /notification/panel/`.
pub(crate) async fn panel<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    let parameters = datasource::parameters(query.as_deref(), &body);
    let present = |name: &str| parameters.contains_key(name);
    if present("__quicksand__") {
        return Err(PageError::Fallback("the notification panel as a page"));
    }
    // Opened as a page (a link followed, its URI typed), the controller
    // answers the same JSON; PHP's errors then take the page's forms.
    let page = !present("__ajax__");
    viewer
        .require_application(state, APPLICATION)
        .await
        .map_err(|error| match error {
            PageError::Internal(error) => PageError::Internal(error),
            _ if page => PageError::Fallback("the notification panel as a page"),
            error => error,
        })?;
    let block = hovercard::metadata_block(parameters.get("__metablock__"))?;
    let zone = hovercard::viewer_time_zone(state, &viewer).await?;
    let time = time_format(state, &viewer).await?;
    let map = celerity::load().ok_or(PageError::Fallback("a Celerity map Rust can't read"))?;

    let count = unread_count(state.database(), &viewer.user.phid).await?;
    if count != 0 {
        check_phantoms(state, &viewer).await?;
    }

    let (shown, loaded, head) = load_notifications(state, &viewer).await?;
    // `loadAllFromRows()`: the comments of every loaded story, rendered
    // (not shown) before the titles, as on `/notification/`
    // ([`crate::notification_search`]): their mentions take the first
    // metadata IDs of the answer.
    let texts: Vec<&str> = loaded
        .iter()
        .flat_map(|story| {
            story
                .comments
                .iter()
                .map(|text| crate::feed_builder::summarize(text))
        })
        .collect();
    let mut markup = crate::remarkup::render_phui(state, &viewer.user.viewer(), &texts).await?;
    let notifications = shown
        .iter()
        .map(|(story, unread)| notification(state.config(), story, *unread))
        .collect::<Result<Vec<_>, _>>()?;
    let handles = load_handles(state, &viewer, &notifications).await?;
    let shared = Context {
        handles: &handles,
        zone: &zone,
        time,
        now: state.now(),
    };

    let mut resources = Resources::new(block);
    crate::remarkup::number_all_marks(&mut resources, &mut markup, None);
    let mut rendered = String::new();
    for item in &notifications {
        rendered.push_str(&render_notification(&mut resources, item, &shared)?);
    }
    let (clear_uri, clear_class) = if let Some(head) = head {
        (
            format!("/notification/clear/?chronoKey={head}"),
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
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    style: crate::style::Style,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    viewer.require_application(state, APPLICATION).await?;
    let request = LoginRequest::new(method, uri.clone(), headers.clone(), &body);
    let chrono_key = request.str("chronoKey").map(str::to_owned);
    if request.exists("__ajax__") || request.exists("__wflow__") {
        // `isDialogFormPost()`, else `hasCSRF()`: in a workflow request,
        // any valid token clears, and the answer is the
        // `AphrontReloadResponse`, whose URI is null in Ajax.
        if !crate::workflow::has_valid_csrf(state, &viewer, &request)? {
            return Err(PageError::Fallback("a workflow request"));
        }
        if state.config().is_read_only() {
            return Err(PageError::Fallback("writes on a read-only install"));
        }
        let resources = crate::workflow::resources(state, &viewer, &request).await?;
        mark_read(state, &viewer, chrono_key).await?;
        return crate::workflow::redirect_in(state, &request, &resources, None);
    }
    if request.is_post() {
        web_edit::check_form_post(state, &viewer, &request)?;
        if state.config().is_read_only() {
            return Err(PageError::Fallback("writes on a read-only install"));
        }
        mark_read(state, &viewer, chrono_key).await?;
        return Ok(request.redirect(state.config(), "/notification/"));
    }
    if crate::workflow::has_valid_csrf(state, &viewer, &request)? {
        // `hasCSRF()`: a link carrying a valid token, in the field or in
        // the header, clears without a dialog; an invalid one gets it.
        return Err(PageError::Fallback("clearing from a link"));
    }
    clear_dialog(state, &viewer, style, &headers, &uri, chrono_key).await
}

/// The clear dialog `GET /notification/clear/` shows.
async fn clear_dialog<S: WebState>(
    state: &S,
    viewer: &WebUser,
    style: crate::style::Style,
    headers: &HeaderMap,
    uri: &Uri,
    chrono_key: Option<String>,
) -> Result<Response, PageError> {
    let cancel = "/notification/".to_owned();
    if style == crate::style::Style::Phabricator {
        return clear_phabricator(state, viewer, headers, uri, chrono_key).await;
    }
    let Some(chrono_key) = chrono_key.filter(|key| php::is_truthy_str(key)) else {
        return Ok(project_edit::dialog(
            state,
            viewer,
            uri,
            (
                "No notifications to mark as read.",
                vec!["You have no unread notifications."],
                None,
            ),
            Vec::new(),
            cancel,
        ));
    };
    Ok(clear_dialog_modern(state, viewer, uri, chrono_key, cancel))
}

/// The notifications of the viewer up to `chrono_key` marked read, and
/// their count's cache cleared.
async fn mark_read<S: WebState>(
    state: &S,
    viewer: &WebUser,
    chrono_key: Option<String>,
) -> Result<(), PageError> {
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
    Ok(())
}

/// The modern dialog asking to mark the notifications read.
fn clear_dialog_modern<S: WebState>(
    state: &S,
    viewer: &WebUser,
    uri: &Uri,
    chrono_key: String,
    cancel: String,
) -> Response {
    let serious = state
        .config()
        .value("phabricator.serious-business")
        .is_some_and(php::is_truthy);
    let text = if serious {
        "All unread notifications will be marked as read. You can not undo this action."
    } else {
        "You can't ignore your problems forever, you know."
    };
    project_edit::dialog(
        state,
        viewer,
        uri,
        (
            "Really mark all notifications as read?",
            vec![text],
            Some("Mark All Read"),
        ),
        vec![("chronoKey", chrono_key)],
        cancel,
    )
}

/// `PhabricatorNotificationsApplication`, as the chrome of its dialogs'
/// pages: its crumb links to the notifications.
const NOTIFICATIONS_DIALOG: crate::phui::page::Application = crate::phui::page::Application {
    class: APPLICATION,
    name: "",
    icon: "fa-bell",
    glyph: "",
    searchable: false,
    help: &[],
};

/// The dialog of `GET /notification/clear/` in the Phabricator style:
/// PHP's `AphrontDialogView` (without a submit URI) whose text is the
/// body's child, not a paragraph, as a page. Parameters other than
/// `chronoKey` go to PHP.
async fn clear_phabricator<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    uri: &Uri,
    chrono_key: Option<String>,
) -> Result<Response, PageError> {
    use crate::phui::views::{Crumb, Dialog, LazyHtml};
    let query = uri.query();
    if let Some(reason) = crate::phui::page::unsupported_request(query) {
        return Err(PageError::Fallback(reason));
    }
    if form_urlencoded::parse(query.unwrap_or_default().as_bytes())
        .any(|(key, _)| key != "chronoKey")
    {
        return Err(PageError::Fallback("query parameters"));
    }
    let (title, text, submit, hidden) = match chrono_key.filter(|key| php::is_truthy_str(key)) {
        Some(chrono_key) => {
            let serious = state
                .config()
                .value("phabricator.serious-business")
                .is_some_and(php::is_truthy);
            let text = if serious {
                "All unread notifications will be marked as read. You can not undo this action."
            } else {
                "You can&#039;t ignore your problems forever, you know."
            };
            (
                "Really mark all notifications as read?",
                text,
                Some("Mark All Read".to_owned()),
                vec![("chronoKey".to_owned(), Some(chrono_key))],
            )
        }
        None => (
            "No notifications to mark as read.",
            "You have no unread notifications.",
            None,
            Vec::new(),
        ),
    };
    let dialog = Dialog {
        title: title.to_owned(),
        hidden,
        children: Some(LazyHtml(Arc::new(move |_| text.to_owned()))),
        submit,
        cancel_uri: "/notification/".to_owned(),
        cancel_text: "Cancel".to_owned(),
        ..Dialog::default()
    };
    let crumbs = vec![Crumb {
        name: "Notifications".to_owned(),
        href: Some("/notification/".to_owned()),
        icon: Some(NOTIFICATIONS_DIALOG.icon.to_owned()),
    }];
    crate::revision_edit_page::application_dialog_page(
        state,
        viewer,
        headers,
        &dialog,
        (&NOTIFICATIONS_DIALOG, crumbs),
    )
    .await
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
    use phab_app_differential::storage::Transaction;

    use super::*;
    use crate::hovercard::Handle;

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
            availability: crate::hovercard::Availability::Full,
        };
        let handles = StoryHandles::from_handles(
            [
                handle("PHID-USER-alice", "alice", "/p/alice/", true),
                handle("PHID-USER-bob", "bob", "/p/bob/", true),
                handle("PHID-DREV-1", "D1: Fix it", "/D1", false),
                handle("PHID-PROJ-build", "Build", "/tag/build/", false),
                handle("PHID-PROJ-two", "Two", "/tag/two/", false),
            ]
            .into_iter()
            .map(|handle| (handle.phid.clone(), handle))
            .collect(),
        );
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
            let Some(plan) = TitlePlan::new(
                &phab_core::Config::default(),
                &transaction.object_phid,
                &transaction,
            ) else {
                continue;
            };
            if transaction.author_phid.as_str() == "PHID-USER-hidden" {
                continue;
            }
            previous_known = true;
            // Handles the viewer can't see render as PHP's restricted
            // handles, which the feed leaves to PHP.
            if !known || case.to_string().contains("PHID-USER-hidden") {
                continue;
            }
            let mut resources = Resources::new(0);
            for _ in 0..start {
                resources.add_metadata(json!([]));
            }
            let rendered = handles.render_title(&mut resources, &plan).unwrap();
            assert_eq!(rendered, html, "{case}");
            checked += 1;
        }
        assert!(checked > 25, "{checked}");
    }
}
