//! `/feed/` and its builtin queries in the Phabricator style:
//! `PhabricatorFeedSearchEngine` on [`crate::search_page`], with the
//! stories `PhabricatorFeedBuilder` draws ([`crate::feed_builder`]) and the
//! cursor pager.
//!
//! A story alone (`/feed/<key>/`, `PhabricatorFeedDetailController`) is
//! the builder's view of it, in the application's page.
//!
//! Left to PHP (`421`), on top of what [`crate::search_page`] and
//! [`crate::feed_builder`] leave it: any query string but the `after=` of
//! the pager's next pages (`before=` pages backwards), and any query
//! string of a story (`?text=1` answers it as text).

use axum::http::HeaderMap;
use axum::response::Response;

use crate::error::PageError;
use crate::phui::form::{CheckboxLabel, Control};
use crate::phui::page::{self, Application, Chrome, Page};
use crate::phui::views::Crumb;
use crate::phui::{Resources, div};
use crate::search_page::{self, Engine};
use crate::state::WebState;
use crate::viewer::WebUser;

/// `PhabricatorFeedApplication`.
pub(crate) const FEED: Application = Application {
    class: "PhabricatorFeedApplication",
    name: "Feed",
    icon: "fa-newspaper-o",
    glyph: "",
    searchable: false,
    help: &[],
};

/// `PhabricatorFeedSearchEngine`, with the transaction logs the
/// application lists after its queries.
const ENGINE: Engine = Engine {
    class: "PhabricatorFeedSearchEngine",
    base: "/feed/",
    application_uri: "/feed/",
    parent_crumbs: &[],
    application: &FEED,
    builtins: crate::search_engines::FEED,
    can_export: false,
    can_use_in_panel: true,
    menu_crumb_actions: false,
    application_crumb: None,
    more_navigation: &[(
        "Transactions",
        &[("Transaction Logs", "/feed/transactions/")],
    )],
};

/// `PhabricatorFeedSearchEngine` shows this many stories a page.
const PAGE_SIZE: usize = 100;

/// The controls of the search form (`buildSearchForm()`) of a builtin
/// query.
fn controls(chrome: &crate::phui::page::Chrome, key: &str) -> Vec<Control> {
    vec![
        Control::Tokenizer {
            label: "Include Users".to_owned(),
            name: "userPHIDs".to_owned(),
            datasource: "PhabricatorPeopleUserFunctionDatasource".to_owned(),
            placeholder: "Type a username or function...".to_owned(),
            tokens: Vec::new(),
        },
        Control::Tokenizer {
            label: "Include Projects".to_owned(),
            name: "projectPHIDs".to_owned(),
            datasource: "PhabricatorProjectDatasource".to_owned(),
            placeholder: "Type a project name...".to_owned(),
            tokens: Vec::new(),
        },
        chrome.date_control("Occurs After", "rangeStart"),
        chrome.date_control("Occurs Before", "rangeEnd"),
        Control::Checkboxes {
            label: String::new(),
            name: "viewerProjects[]".to_owned(),
            boxes: vec![(
                "self".to_owned(),
                CheckboxLabel::Text("Include stories about projects I am a member of.".to_owned()),
                key == "projects",
            )],
        },
        Control::Submit {
            value: "Search".to_owned(),
        },
    ]
}

/// `/feed/` (`key` is `None`) or `/feed/query/<key>/` in the Phabricator
/// style.
pub(crate) async fn render<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    path: &str,
    key: Option<&str>,
    query: Option<&str>,
) -> Result<Response, PageError> {
    // `?after=<key>`: the pager's next pages.
    let after = query
        .and_then(|query| query.strip_prefix("after="))
        .and_then(|key| {
            key.parse::<u64>()
                .ok()
                .filter(|_| key.bytes().all(|byte| byte.is_ascii_digit()))
        })
        .filter(|key| *key > 0);
    let query = if after.is_some() { None } else { query };
    let (key, title) = ENGINE.check(state, viewer, key, query).await?;
    // `buildQueryFromParameters()`: the viewer's projects, or every
    // story when there are none.
    let references = match key {
        "projects" => crate::feed::viewer_projects(state, viewer).await?,
        _ => Vec::new(),
    };
    let mut feed = crate::feed_builder::load(
        state,
        viewer,
        crate::feed_builder::Query {
            keys: None,
            references: (!references.is_empty()).then_some(references.as_slice()),
            after,
            limit: PAGE_SIZE,
            pager: true,
        },
    )
    .await?;
    let frame = search_page::Frame::load(state, viewer, headers).await?;

    let mut resources = Resources::new(0);
    feed.render_markup(&mut resources);
    // `renderResultList()`: the builder's box, in a frame.
    let feed_box = feed.build_view(&mut resources, &frame.chrome, "No Stories.")?;
    let list = div("phabricator-feed-frame", &feed_box.render(&mut resources));
    // `AphrontCursorPagerView`: back to the first page and to the
    // previous one from a next page, and on to the next one.
    let keys = feed.keys();
    let pager = search_page::Pager {
        first: after.map(|_| path.to_owned()),
        prev: after
            .and(keys)
            .map(|(first, _)| format!("{path}?before={first}")),
        next: keys
            .filter(|_| feed.has_more)
            .map(|(_, last)| format!("{path}?after={last}")),
    };
    let pager =
        (pager.first.is_some() || pager.prev.is_some() || pager.next.is_some()).then_some(pager);
    let query = search_page::Query {
        result_actions: Vec::new(),
        key,
        title,
        controls: controls(&frame.chrome, key),
        crumb_actions: Vec::new(),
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

/// `GET /feed/<key>/` in the Phabricator style
/// (`PhabricatorFeedDetailController`): the story of a chronological key
/// the viewer can see, as the builder draws it, titled "Story".
pub(crate) async fn story<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    key: &str,
    query: Option<&str>,
) -> Result<Response, PageError> {
    if let Some(reason) = page::unsupported_request(query) {
        return Err(PageError::Fallback(reason));
    }
    if query.is_some_and(|query| !query.is_empty()) {
        return Err(PageError::Fallback("query parameters"));
    }
    viewer.require_application(state, FEED.class).await?;
    // `%Ls` quotes the key: anything but digits matches no row.
    let key: u64 = key.parse().map_err(|_| PageError::NotFound)?;
    let mut feed = crate::feed_builder::load(
        state,
        viewer,
        crate::feed_builder::Query {
            keys: Some(&[key]),
            references: None,
            after: None,
            limit: 1,
            pager: false,
        },
    )
    .await?;
    if feed.keys().is_none() {
        return Err(PageError::NotFound);
    }
    let chrome = Chrome::load(state, viewer, headers).await?;
    let mut resources = Resources::new(0);
    feed.render_markup(&mut resources);
    let body = feed
        .build_view(&mut resources, &chrome, "No Stories.")?
        .render(&mut resources);
    let page = Page {
        title: "Story".to_owned(),
        application: &FEED,
        crumb_actions: Vec::new(),
        crumbs: vec![
            Crumb {
                name: FEED.name.to_owned(),
                href: Some("/feed/".to_owned()),
                icon: Some(FEED.icon.to_owned()),
            },
            Crumb {
                name: "Story".to_owned(),
                href: None,
                icon: None,
            },
        ],
        crumbs_border: false,
        nav: None,
        // `PhabricatorFeedController` builds no application menu.
        application_menu: Vec::new(),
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
