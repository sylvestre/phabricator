//! `/feed/` and its builtin queries in the Phabricator style:
//! `PhabricatorFeedSearchEngine` on [`crate::search_page`], with the
//! stories `PhabricatorFeedBuilder` draws ([`crate::feed_builder`]) and the
//! cursor pager.
//!
//! A story alone (`/feed/<key>/`, `PhabricatorFeedDetailController`) is
//! the builder's view of it, in the application's page.
//!
//! Left to PHP (`421`), on top of what [`crate::search_page`] and
//! [`crate::feed_builder`] leave it: any query string but the pager's
//! cursor (`after=`, `before=`), and any query string of a story
//! (`?text=1` answers it as text).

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
    if key == Some("edit") {
        return search_page::manage_page(state, viewer, headers, &ENGINE, (query, Vec::new()))
            .await;
    }
    if key == Some("advanced") {
        // The date controls follow the viewer's settings.
        let frame = search_page::Frame::load(state, viewer, headers).await?;
        let chrome = frame.chrome;
        let chrome = &chrome;
        return crate::diffusion::search::empty_advanced(
            state,
            viewer,
            (headers, path, query),
            &ENGINE,
            crate::diffusion::search::Advanced {
                empty: crate::diffusion::search::parameters(serde_json::json!({
                    "userPHIDs": [], "projectPHIDs": [], "rangeStart": null,
                    "rangeEnd": null, "viewerProjects": [], "ids": [], "phids": [],
                })),
                controls: controls(chrome, ""),
                builtin_controls: Some(&|key| controls(chrome, key)),
                crumb_actions: Vec::new(),
                navigation: Vec::new(),
            },
        )
        .await;
    }
    if key.is_none() && search_page::has_query_data(query) {
        // PHP builds and saves a query from the parameters, then shows
        // it; what Rust leaves to PHP is checked before writing.
        ENGINE.check_saved(state, viewer, None).await?;
        request_cursor(path, query)?;
        let saved = save_from_get(state, viewer, query).await?;
        return render_saved(state, viewer, headers, (path, &saved, true), query).await;
    }
    if let Some(saved) = key
        .filter(|key| !matches!(*key, "advanced" | "edit") && ENGINE.builtin(Some(key)).is_none())
    {
        return render_saved(state, viewer, headers, (path, saved, false), query).await;
    }
    // The default query is one the viewer saved (pinned, or first).
    if let Some(saved) = ENGINE.saved_default(state, viewer, key).await? {
        return render_saved(state, viewer, headers, (path, &saved, false), query).await;
    }
    // `?after=<key>` and `?before=<key>`: the pager's pages.
    let (cursor, base) = search_page::PageCursor::parse_key_on(path, key, query)?;
    let (key, title) = ENGINE.check(state, viewer, key, None).await?;
    // `buildQueryFromParameters()`: the viewer's projects, or every
    // story when there are none.
    let references = match key {
        "projects" => crate::feed::viewer_projects(state, viewer).await?,
        _ => Vec::new(),
    };
    render_feed(
        state,
        viewer,
        headers,
        (path, &base, cursor),
        &references,
        (key, title, None),
        search_page::Saved::default(),
    )
    .await
}

/// `PhabricatorFeedTransactionSearchEngine` (`/feed/transactions/`), the
/// transaction logs: its controller is Feed's, with no crumbs of its own.
pub(crate) const TRANSACTION_ENGINE: Engine = Engine {
    class: "PhabricatorFeedTransactionSearchEngine",
    base: "/feed/transactions/",
    application_uri: "/feed/",
    parent_crumbs: &[],
    application: &FEED,
    builtins: &[("all", "All Transactions")],
    can_export: true,
    can_use_in_panel: true,
    menu_crumb_actions: false,
    application_crumb: None,
    more_navigation: &[],
};

/// The transaction logs' search form (`buildSearchForm()`): the engine's
/// fields, then the order.
fn transaction_controls() -> Vec<Control> {
    let date = "\"2022-12-25\" or \"7 days ago\"...".to_owned();
    let text = |label: &str, name: &str| Control::Text {
        label: label.to_owned(),
        name: name.to_owned(),
        value: None,
        placeholder: Some(date.clone()),
    };
    vec![
        Control::Tokenizer {
            label: "Authors".to_owned(),
            name: "authorPHIDs".to_owned(),
            datasource: "PhabricatorPeopleUserFunctionDatasource".to_owned(),
            placeholder: "Type a username or function...".to_owned(),
            tokens: Vec::new(),
        },
        Control::Tokenizer {
            label: "Object Types".to_owned(),
            name: "objectTypes".to_owned(),
            datasource: "PhabricatorTransactionsObjectTypeDatasource".to_owned(),
            placeholder: "Type an object type name...".to_owned(),
            tokens: Vec::new(),
        },
        text("Created After", "createdStart"),
        text("Created Before", "createdEnd"),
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

/// `wip/search-tail-7`: `/feed/transactions/query/<key>/`
/// (`PhabricatorFeedTransactionListController`, public) in the Phabricator
/// style: the empty advanced search (`advanced`, the empty query saved
/// under PHP's key) and the "Saved Queries" page (`edit`), for users and
/// logged-out visitors. The lists (the builtin "All Transactions" and
/// saved queries), whose rows are any application's transaction titles,
/// are PHP's.
pub(crate) async fn transactions<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    (path, key, query): (&str, &str, Option<&str>),
) -> Result<Response, PageError> {
    match key {
        "edit" => {
            search_page::manage_page(
                state,
                viewer,
                headers,
                &TRANSACTION_ENGINE,
                (query, Vec::new()),
            )
            .await
        }
        "advanced" => {
            crate::diffusion::search::empty_advanced(
                state,
                viewer,
                (headers, path, query),
                &TRANSACTION_ENGINE,
                crate::diffusion::search::Advanced {
                    empty: crate::diffusion::search::parameters(serde_json::json!({
                        "authorPHIDs": [], "objectTypes": [], "createdStart": null,
                        "createdEnd": null, "ids": [], "phids": [], "order": null,
                    })),
                    controls: transaction_controls(),
                    builtin_controls: None,
                    crumb_actions: Vec::new(),
                    navigation: Vec::new(),
                },
            )
            .await
        }
        _ => Err(PageError::Fallback("the transaction logs' lists")),
    }
}

/// What a saved query's form shows: its users' and projects' tokens,
/// whether it includes the viewer's projects, and its key (for "Save
/// Query").
type SavedForm = (
    Vec<crate::phui::form::Token>,
    Vec<crate::phui::form::Token>,
    bool,
    String,
);

/// The page of the stories which mention `references` (every story when
/// there are none), paged from `cursor` (`base` is the URI the pager's
/// links alter); `form` fills a saved query's form, and `saved` says what
/// differs on its page.
#[expect(
    clippy::too_many_lines,
    reason = "the query, then `renderResultList()`, in PHP's order"
)]
async fn render_feed<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    (path, base, cursor): (&str, &str, Option<search_page::PageCursor>),
    references: &[phab_core::Phid],
    (key, title, form): (&'static str, &'static str, Option<SavedForm>),
    mut saved: search_page::Saved,
) -> Result<Response, PageError> {
    let (after, before) = match cursor {
        Some(search_page::PageCursor::After(key)) => (Some(key), None),
        Some(search_page::PageCursor::Before(key)) => (None, Some(key)),
        None => (None, None),
    };
    let controls = |chrome: &Chrome| {
        let mut controls = controls(chrome, key);
        if let Some((users, projects, viewer_projects, saved_key)) = form.clone() {
            for control in &mut controls {
                match control {
                    Control::Tokenizer { name, tokens, .. } if name == "userPHIDs" => {
                        tokens.clone_from(&users);
                    }
                    Control::Tokenizer { tokens, .. } => tokens.clone_from(&projects),
                    Control::Checkboxes { boxes, .. } => {
                        for (_, _, on) in boxes.iter_mut() {
                            *on = viewer_projects;
                        }
                    }
                    _ => {}
                }
            }
            // `$user->isLoggedIn()`: visitors get no "Save Query".
            if let Some(last) = controls.last_mut().filter(|_| !viewer.is_anonymous()) {
                *last = crate::search_form::save_query_button(&saved_key);
            }
        }
        controls
    };
    let mut errors = search_page::invalid_cursor_by(
        state,
        cursor,
        (("feed", "feed_storydata"), "chronologicalKey"),
        "PhabricatorFeedQuery",
    )
    .await?;
    // A story the viewer can't load is no valid cursor either: PHP's
    // cursor query runs as the viewer.
    if let Some(cursor) = cursor.filter(|_| errors.is_empty())
        && !crate::feed_builder::cursor_is_visible(state, viewer, cursor.id()).await?
    {
        errors.push(search_page::invalid_cursor_message(
            cursor,
            "PhabricatorFeedQuery",
        ));
    }
    if !errors.is_empty() {
        let frame = search_page::Frame::load(state, viewer, headers).await?;
        let query = search_page::Query {
            result_actions: Vec::new(),
            key,
            title,
            controls: controls(&frame.chrome),
            crumb_actions: Vec::new(),
            table: false,
            new_user: false,
            application_menu: None,
            pager: None,
            results: Box::new(|_: &mut Resources| String::new()),
        };
        saved.query_errors = errors;
        return search_page::render_saved(
            state,
            viewer,
            headers,
            path,
            &ENGINE,
            &frame,
            Resources::new(0),
            query,
            saved,
        );
    }
    let mut feed = crate::feed_builder::load(
        state,
        viewer,
        crate::feed_builder::Query {
            keys: None,
            references: (!references.is_empty()).then_some(references),
            after,
            before,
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
    // previous one from a cursor's page, and on to the next one.
    let keys = feed.keys();
    let next = keys
        .filter(|_| feed.has_more || before.is_some())
        .map(|(_, last)| last.to_string());
    let previous = keys
        .filter(|_| after.is_some() || (before.is_some() && feed.has_more))
        .map(|(first, _)| first.to_string());
    let pager = search_page::Pager::from_cursor(base, cursor, next, previous);
    if pager.is_some() && base.is_empty() {
        return Err(PageError::Fallback("pager links Rust can't write"));
    }
    let query = search_page::Query {
        result_actions: Vec::new(),
        key,
        title,
        controls: controls(&frame.chrome),
        crumb_actions: Vec::new(),
        table: false,
        new_user: false,
        application_menu: None,
        pager,
        results: Box::new(move |_: &mut Resources| list),
    };
    search_page::render_saved(
        state, viewer, headers, path, &ENGINE, &frame, resources, query, saved,
    )
}

/// [`search_page::request_cursor()`] of the feed, whose cursors are
/// chronological keys.
fn request_cursor(
    path: &str,
    query: Option<&str>,
) -> Result<(Option<search_page::PageCursor>, String), PageError> {
    let mut cursors = Vec::new();
    let mut plain = true;
    let mut others = Vec::new();
    for pair in query
        .unwrap_or_default()
        .split('&')
        .filter(|pair| !pair.is_empty())
    {
        match pair.split_once('=') {
            Some(("after" | "before", _)) => cursors.push(pair),
            Some((name, value))
                if [name, value].iter().all(|text| {
                    text.bytes().all(|byte| {
                        byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.')
                    })
                }) =>
            {
                others.push(pair);
            }
            _ => plain = false,
        }
    }
    let (cursor, _) = search_page::PageCursor::parse_key_on(path, None, Some(&cursors.join("&")))?;
    let base = if plain {
        format!("{path}?{}", others.join("&"))
    } else {
        String::new()
    };
    Ok((cursor, base))
}

/// The keys and aliases of the fields which read lists with
/// `getListFromRequest()`.
const REQUEST_LISTS: &[&str] = &["userPHIDs", "projectPHIDs", "viewerProjects"];

/// `GET /feed/` with parameters: PHP builds the query from them
/// (`buildSavedQueryFromRequest()`, every field of the engine, in its
/// order), saves it and shows its results. Saves the query Rust runs like
/// PHP and returns its key; dates, IDs, PHIDs, project tokens other than
/// PHIDs and user functions but `viewer()` are PHP's, before anything is
/// written.
async fn save_from_get<S: WebState>(
    state: &S,
    viewer: &WebUser,
    query: Option<&str>,
) -> Result<String, PageError> {
    let request = crate::search_form::RequestQuery::parse_with_lists(query, REQUEST_LISTS)?;
    // `PhabricatorSearchDateControlField` reads `<key>_d`.
    if form_urlencoded::parse(query.unwrap_or_default().as_bytes())
        .any(|(key, _)| key.starts_with("rangeStart_") || key.starts_with("rangeEnd_"))
    {
        return Err(PageError::Fallback("saved query parameters not ported"));
    }
    let list = |values: Vec<String>| {
        serde_json::Value::Array(values.into_iter().map(serde_json::Value::String).collect())
    };
    let mut parameters = serde_json::Map::new();
    let mut put = |key: &str, value: serde_json::Value| {
        parameters.insert(key.to_owned(), value);
    };
    put(
        "userPHIDs",
        request.users(state, &["userPHIDs"], false).await?,
    );
    put("projectPHIDs", list(request.list_of(&["projectPHIDs"])));
    put("rangeStart", serde_json::Value::Null);
    put("rangeEnd", serde_json::Value::Null);
    put("viewerProjects", list(request.list_of(&["viewerProjects"])));
    put("ids", request.list(&["ids"]));
    put("phids", request.list(&["phids"]));
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    // What Rust runs and shows like PHP, before saving.
    let saved = crate::search_form::SavedQuery {
        key: String::new(),
        parameters: parameters.clone(),
    };
    saved_references(state, viewer, &saved).await?;
    crate::saved_query_store::save(
        state.database(),
        ENGINE.class,
        &parameters,
        None,
        state.now(),
    )
    .await
}

/// `withFilterPHIDs()` of a saved query, as `buildQueryFromParameters()`
/// reads it: its users (`viewer()` evaluated), projects and the viewer's
/// projects; what Rust doesn't run is PHP's.
async fn saved_references<S: WebState>(
    state: &S,
    viewer: &WebUser,
    saved: &crate::search_form::SavedQuery,
) -> Result<Vec<phab_core::Phid>, PageError> {
    use phab_core::{Phid, PhidType};
    let mut known = vec!["userPHIDs", "projectPHIDs", "viewerProjects", "limit"];
    known.extend(["rangeStart", "rangeEnd", "ids", "phids"]);
    saved.only(&known)?;
    for key in ["rangeStart", "rangeEnd"] {
        if saved
            .parameters
            .get(key)
            .is_some_and(|value| !value.is_null())
        {
            return Err(PageError::Fallback("saved query parameters not ported"));
        }
    }
    if !saved.list("ids")?.is_empty() || !saved.list("phids")?.is_empty() {
        return Err(PageError::Fallback("saved query parameters not ported"));
    }
    if saved.page_size() != PAGE_SIZE {
        return Err(PageError::Fallback("saved queries with a limit"));
    }
    let mut references: Vec<Phid> = Vec::new();
    for token in saved.list("userPHIDs")? {
        let phid = if token == "viewer()" {
            viewer.user.phid.clone()
        } else if crate::search_form::php_function_token(&token) {
            return Err(PageError::Fallback("functions in saved queries"));
        } else {
            Phid::new(token.as_str())
        };
        references.push(phid);
    }
    for token in saved.list("projectPHIDs")? {
        let phid = Phid::new(token.as_str());
        if phid.phid_type() != PhidType::PROJECT {
            return Err(PageError::Fallback("search tokens Rust doesn't evaluate"));
        }
        references.push(phid);
    }
    // `true` in older queries, `['self']` in newer ones.
    let viewer_projects = match saved.parameters.get("viewerProjects") {
        None | Some(serde_json::Value::Null) => false,
        Some(serde_json::Value::Array(list)) => !list.is_empty(),
        Some(serde_json::Value::Bool(flag)) => *flag,
        Some(_) => return Err(PageError::Fallback("unusual saved query parameters")),
    };
    if viewer_projects {
        references.extend(crate::feed::viewer_projects(state, viewer).await?);
    }
    references.sort();
    references.dedup();
    Ok(references)
}

/// `/feed/query/<key>/` of a query somebody saved without naming it,
/// which PHP shows as an "Advanced Search" with its form open, or the
/// default page of a query built from the request (`from_request`), whose
/// parameters stay in the pager's links.
async fn render_saved<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    (path, key, from_request): (&str, &str, bool),
    query: Option<&str>,
) -> Result<Response, PageError> {
    // The default page of a query the viewer saved reads only cursors.
    let is_default = !from_request && path == ENGINE.base;
    let (cursor, base) = if from_request {
        request_cursor(path, query)?
    } else {
        search_page::PageCursor::parse_key_on(path, (!is_default).then_some(key), query)?
    };
    let name = ENGINE.check_saved(state, viewer, Some(key)).await?;
    let saved = crate::search_form::SavedQuery::load_any(state, ENGINE.class, key).await?;
    let references = saved_references(state, viewer, &saved).await?;
    // `newControl()` checks the boxes of the list's values.
    let viewer_projects = match saved.parameters.get("viewerProjects") {
        Some(serde_json::Value::Array(list)) => list.iter().any(|value| value == "self"),
        None | Some(serde_json::Value::Null) => false,
        Some(_) => return Err(PageError::Fallback("unusual saved query parameters")),
    };
    let users = crate::search_form::user_tokens(state, viewer, &saved.list("userPHIDs")?).await?;
    let projects =
        crate::search_form::user_tokens(state, viewer, &saved.list("projectPHIDs")?).await?;
    render_feed(
        state,
        viewer,
        headers,
        (path, &base, cursor),
        &references,
        (
            "advanced",
            "Advanced Search",
            Some((users, projects, viewer_projects, key.to_owned())),
        ),
        search_page::Saved {
            key: Some(key.to_owned()),
            name,
            from_request,
            ..search_page::Saved::default()
        },
    )
    .await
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
            before: None,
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
