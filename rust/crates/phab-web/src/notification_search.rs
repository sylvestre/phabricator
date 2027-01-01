//! `/notification/` and its builtin queries in the Phabricator style:
//! `PhabricatorNotificationSearchEngine` on [`crate::search_page`], with
//! the notifications `PhabricatorNotificationBuilder` draws (the rendering
//! of [`crate::notification_panel`]) and the "Mark All Read" button.
//!
//! PHP renders the comments of every story the query loads before
//! anything else, as the feed does ([`crate::feed_builder`]): their
//! mentions take the first metadata IDs.
//!
//! Left to PHP (`421`), on top of what [`crate::search_page`] and the
//! notification panel leave it: any query string but the pager's
//! cursor, and cursors which aren't the viewer's notifications.

use axum::http::HeaderMap;
use axum::response::Response;

use crate::error::PageError;
use crate::notification_panel::{self, Context};
use crate::phui::form::{CheckboxLabel, Control};
use crate::phui::page::Application;
use crate::phui::views::{Button, Icon};
use crate::phui::{Attrs, Resources, TagView, div};
use crate::search_page::{self, Engine};
use crate::state::WebState;
use crate::viewer::WebUser;

/// `PhabricatorNotificationsApplication`.
const NOTIFICATIONS: Application = Application {
    class: "PhabricatorNotificationsApplication",
    name: "Notifications",
    icon: "fa-bell",
    glyph: "",
    searchable: false,
    help: &[],
};

/// `PhabricatorNotificationSearchEngine`.
const ENGINE: Engine = Engine {
    class: "PhabricatorNotificationSearchEngine",
    base: "/notification/",
    application_uri: "/notification/",
    parent_crumbs: &[],
    application: &NOTIFICATIONS,
    builtins: crate::search_engines::NOTIFICATIONS,
    can_export: false,
    can_use_in_panel: true,
    menu_crumb_actions: false,
    application_crumb: None,
    more_navigation: &[],
};

/// The page size of `PhabricatorApplicationSearchEngine`.
const PAGE_SIZE: usize = 100;

/// `buildSearchForm()` of a builtin query.
fn controls(key: &str) -> Vec<Control> {
    vec![
        Control::Checkboxes {
            label: "Unread".to_owned(),
            name: "unread".to_owned(),
            boxes: vec![(
                "1".to_owned(),
                CheckboxLabel::Text("Show only unread notifications.".to_owned()),
                key == "unread",
            )],
        },
        Control::Submit {
            value: "Search".to_owned(),
        },
    ]
}

/// `/notification/` (`key` is `None`) or `/notification/query/<key>/` in
/// the Phabricator style.
#[expect(
    clippy::too_many_lines,
    reason = "one page, as PHP's controller draws it"
)]
pub(crate) async fn render<S: WebState>(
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
        return crate::diffusion::search::empty_advanced(
            state,
            viewer,
            (headers, path, query),
            &ENGINE,
            crate::diffusion::search::Advanced {
                empty: crate::diffusion::search::parameters(serde_json::json!({"unread": null})),
                controls: controls(""),
                builtin_controls: Some(&controls),
                crumb_actions: Vec::new(),
                navigation: Vec::new(),
            },
        )
        .await;
    }
    // `?after=` and `?before=`: the pager's pages, by chronological key.
    let (cursor, base) = search_page::PageCursor::parse_key_on(path, key, query)?;
    let (key, title) = ENGINE.check(state, viewer, key, None).await?;
    let unread = key == "unread";
    if let Some(cursor) = cursor
        && cursor_names_no_notification(state, cursor).await?
    {
        let frame = search_page::Frame::load(state, viewer, headers).await?;
        let query = search_page::Query {
            key,
            title,
            controls: controls(key),
            crumb_actions: Vec::new(),
            result_actions: Vec::new(),
            table: false,
            new_user: false,
            application_menu: None,
            pager: None,
            results: Box::new(|_: &mut Resources| String::new()),
        };
        return search_page::render_errors(
            state,
            viewer,
            headers,
            path,
            &ENGINE,
            &frame,
            Resources::new(0),
            query,
            vec![search_page::invalid_cursor_message(
                cursor,
                "PhabricatorNotificationQuery",
            )],
        );
    }
    let (shown, loaded, ((next, previous), head)) =
        notification_panel::load_paged(state, viewer, unread, (cursor, PAGE_SIZE)).await?;
    let pager = search_page::Pager::from_cursor(
        &base,
        cursor,
        next.map(|key| key.to_string()),
        previous.map(|key| key.to_string()),
    );
    // `loadAllFromRows()`: the comments of every loaded story.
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
        .map(|(story, unread)| notification_panel::notification(state.config(), story, *unread))
        .collect::<Result<Vec<_>, _>>()?;
    let handles = notification_panel::load_handles(state, viewer, &notifications).await?;
    let zone = crate::hovercard::viewer_time_zone(state, viewer).await?;
    let time = notification_panel::time_format(state, viewer).await?;
    let frame = search_page::Frame::load(state, viewer, headers).await?;

    let mut resources = Resources::new(0);
    crate::remarkup::number_all_marks(&mut resources, &mut markup, None);
    // `renderResultList()`: the builder's view, in a box.
    let context = Context {
        handles: &handles,
        zone: &zone,
        time,
        now: state.now(),
    };
    let mut rendered = String::new();
    for item in &notifications {
        rendered.push_str(&notification_panel::render_notification(
            &mut resources,
            item,
            &context,
        )?);
    }
    let no_data = if unread {
        "You have no unread notifications."
    } else {
        "You have no notifications."
    };
    let mut button = Button {
        text: Some("Mark All Read".to_owned()),
        icon: Some(Icon::new("fa-bell-o")),
        color: Some("grey"),
        ..Button::link("/notification/clear/")
    };
    button.view.workflow = true;
    // `head($notifications)`: the oldest one before a cursor.
    if let Some(head) = head.filter(|_| !shown.is_empty()) {
        button.href = Some(format!("/notification/clear/?chronoKey={head}"));
    } else {
        rendered = div("phabricator-notification no-notifications", no_data);
        button.disabled = true;
    }
    resources.require("phui-box-css");
    let list = TagView {
        classes: vec!["phabricator-notification-list".to_owned()],
        ..TagView::default()
    }
    .render(
        &mut resources,
        "div",
        Attrs::new().with("class", "phui-box pm"),
        Some(&rendered),
    );
    let query = search_page::Query {
        key,
        title,
        controls: controls(key),
        crumb_actions: Vec::new(),
        result_actions: vec![button],
        table: false,
        new_user: false,
        application_menu: None,
        pager,
        results: Box::new(move |_: &mut Resources| list),
    };
    search_page::render(
        state, viewer, headers, path, &ENGINE, &frame, resources, query,
    )
}

/// Whether the cursor names no notification: the cursor's query
/// (`withKeys()`, without `withUserPHIDs()`, so anyone's notification of
/// the story) loads nothing and PHP raises its invalid cursor exception.
/// A notification whose story the viewer can't see is left to the pager
/// (PHP's).
async fn cursor_names_no_notification<S: WebState>(
    state: &S,
    cursor: search_page::PageCursor,
) -> Result<bool, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT 1 FROM {} notification JOIN {} story \
         ON notification.chronologicalKey = story.chronologicalKey \
         WHERE notification.chronologicalKey = ? LIMIT 1",
        database.table("feed", "feed_storynotification"),
        database.table("feed", "feed_storydata")
    );
    Ok(phab_db::sqlx::query(&sql)
        .bind(cursor.id())
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?
        .is_none())
}

/// The results of a query panel of `PhabricatorNotificationSearchEngine`
/// (a builtin query `key`, for a logged-in viewer): the first page of the
/// panel's limit of the viewer's notifications as the builder draws them,
/// for [`notification_box()`] (the panel drops `renderResultList()`'s
/// "Mark All Read" action), and whether there are more.
pub(crate) async fn panel_results<S: WebState>(
    state: &S,
    viewer: &WebUser,
    resources: &mut Resources,
    key: &str,
    limit: Option<usize>,
) -> Result<(String, bool), PageError> {
    let key = ENGINE
        .builtin(Some(key))
        .ok_or(PageError::Fallback("the results of saved queries"))?
        .0;
    let unread = key == "unread";
    let (shown, loaded, ((next, _), _)) =
        notification_panel::load_paged(state, viewer, unread, (None, limit.unwrap_or(PAGE_SIZE)))
            .await?;
    // `loadAllFromRows()`: the comments of every loaded story.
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
        .map(|(story, unread)| notification_panel::notification(state.config(), story, *unread))
        .collect::<Result<Vec<_>, _>>()?;
    let handles = notification_panel::load_handles(state, viewer, &notifications).await?;
    let zone = crate::hovercard::viewer_time_zone(state, viewer).await?;
    let time = notification_panel::time_format(state, viewer).await?;
    crate::remarkup::number_all_marks(resources, &mut markup, None);
    let context = Context {
        handles: &handles,
        zone: &zone,
        time,
        now: state.now(),
    };
    let mut rendered = String::new();
    for item in &notifications {
        rendered.push_str(&notification_panel::render_notification(
            resources, item, &context,
        )?);
    }
    if shown.is_empty() {
        rendered = div(
            "phabricator-notification no-notifications",
            if unread {
                "You have no unread notifications."
            } else {
                "You have no notifications."
            },
        );
    }
    Ok((rendered, next.is_some()))
}

/// The box of `renderResultList()` around the builder's view
/// (`PHUIBoxView`), which requires its CSS as it renders.
pub(crate) fn notification_box(resources: &mut Resources, rendered: &str) -> String {
    resources.require("phui-box-css");
    TagView {
        classes: vec!["phabricator-notification-list".to_owned()],
        ..TagView::default()
    }
    .render(
        resources,
        "div",
        Attrs::new().with("class", "phui-box pm"),
        Some(rendered),
    )
}
