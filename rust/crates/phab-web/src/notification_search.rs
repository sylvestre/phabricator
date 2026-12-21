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
pub(crate) async fn render<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    path: &str,
    key: Option<&str>,
    query: Option<&str>,
) -> Result<Response, PageError> {
    // `?after=` and `?before=`: the pager's pages, by chronological key.
    let (cursor, base) = search_page::PageCursor::parse_key_on(path, key, query)?;
    let (key, title) = ENGINE.check(state, viewer, key, None).await?;
    let unread = key == "unread";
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
        .map(|(story, unread)| notification_panel::notification(story, *unread))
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
