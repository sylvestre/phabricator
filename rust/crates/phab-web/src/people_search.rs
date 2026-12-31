//! `/people/` and its builtin queries in the Phabricator style:
//! `PhabricatorPeopleSearchEngine` on [`crate::search_page`], with the
//! users listed as its `renderResultList()` lists them.
//!
//! Administrators get the engine's "Approval Queue", its "Has MFA" field
//! and icon, the approval queue's addresses and actions, "Create New
//! User" and the "User Administration" links.
//!
//! Left to PHP (`421`), on top of what [`crate::search_page`] leaves it:
//! lists with more than a page of users, and users whose profile image
//! PHP hasn't cached yet.

use std::collections::{HashMap, HashSet};

use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use phab_conduit::Method;
use phab_core::Phid;
use phab_db::{DbError, rows};
use serde_json::{Map, Value, json};

use crate::diff_html::escape;
use crate::error::PageError;
use crate::phui::Resources;
use crate::phui::form::Control;
use crate::phui::page::Application;
use crate::phui::views::{Attribute, CrumbAction, ListItem, ObjectItem, ObjectList};
use crate::search_page::{self, Engine};
use crate::state::WebState;
use crate::viewer::WebUser;

/// People as the chrome of its dialogs' pages, whose titles name no
/// application.
pub(crate) const PEOPLE_DIALOG: Application = Application {
    name: "",
    glyph: "",
    ..PEOPLE
};

/// `PhabricatorPeopleApplication`.
pub(crate) const PEOPLE: Application = Application {
    class: "PhabricatorPeopleApplication",
    name: "People",
    icon: "fa-users",
    glyph: "\u{265f}",
    searchable: true,
    help: &[],
};

/// `PhabricatorPeopleSearchEngine`.
pub(crate) const ENGINE: Engine = Engine {
    class: "PhabricatorPeopleSearchEngine",
    base: "/people/",
    application_uri: "/people/",
    parent_crumbs: &[],
    application: &PEOPLE,
    builtins: crate::search_engines::PEOPLE,
    can_export: true,
    can_use_in_panel: true,
    menu_crumb_actions: false,
    application_crumb: None,
    more_navigation: &[],
};

/// The engine as administrators see it: with "Approval Queue", and the
/// "User Administration" links `buildSideNavView()` adds.
const ADMIN_ENGINE: Engine = Engine {
    builtins: &[
        ("active", "Active"),
        ("all", "All"),
        ("approval", "Approval Queue"),
    ],
    more_navigation: &[(
        "User Administration",
        &[
            ("Activity Logs", "/people/logs/"),
            ("Email Invitations", "/people/invite/"),
        ],
    )],
    ..ENGINE
};

/// The engine as a viewer sees it.
pub(crate) fn engine(is_admin: bool) -> &'static Engine<'static> {
    if is_admin { &ADMIN_ENGINE } else { &ENGINE }
}

/// `buildSideNavView()` of `PhabricatorPeopleController` without a user
/// name: the engine's queries, with administrators' "Approval Queue" and
/// "User Administration".
pub(crate) fn navigation(is_admin: bool) -> Vec<ListItem> {
    engine(is_admin).navigation(None)
}

/// [`navigation()`] of a viewer who may be logged out: a visitor's has no
/// "Edit Queries..." (`addNavigationItems()`).
pub(crate) fn navigation_for(viewer: &WebUser) -> Vec<ListItem> {
    engine(viewer.user.is_admin).navigation_for(viewer, None)
}

/// The three-state fields of the engine: key, label and options.
const THREE_STATES: [(&str, &str, [&str; 3]); 5] = [
    (
        "isAdmin",
        "Administrators",
        [
            "(Show All)",
            "Show Only Administrators",
            "Hide Administrators",
        ],
    ),
    (
        "isDisabled",
        "Disabled",
        [
            "(Show All)",
            "Show Only Disabled Users",
            "Hide Disabled Users",
        ],
    ),
    (
        "isBot",
        "Bots",
        ["(Show All)", "Show Only Bots", "Hide Bots"],
    ),
    (
        "isMailingList",
        "Mailing Lists",
        [
            "(Show All)",
            "Show Only Mailing Lists",
            "Hide Mailing Lists",
        ],
    ),
    (
        "needsApproval",
        "Needs Approval",
        [
            "(Show All)",
            "Show Only Unapproved Users",
            "Hide Unapproved Users",
        ],
    ),
];

/// The controls of the search form (`buildSearchForm()`) of a builtin
/// query; administrators get "Has MFA".
fn controls(key: &str, is_admin: bool) -> Vec<Control> {
    let text = |label: &str, name: &str| Control::Text {
        label: label.to_owned(),
        name: name.to_owned(),
        value: Some(String::new()),
        placeholder: None,
    };
    let date = |label: &str, name: &str| Control::Text {
        label: label.to_owned(),
        name: name.to_owned(),
        value: None,
        placeholder: Some("\"2022-12-25\" or \"7 days ago\"...".to_owned()),
    };
    let mut controls = vec![
        text("Query", "query"),
        text("Usernames", "usernames"),
        text("Name Contains", "nameLike"),
    ];
    let mfa = (
        "mfa",
        "Has MFA",
        [
            "(Show All)",
            "Show Only Users With MFA",
            "Hide Users With MFA",
        ],
    );
    let admin_fields = if is_admin { &[mfa][..] } else { &[] };
    for &(name, label, options) in THREE_STATES.iter().chain(admin_fields) {
        let value = match (name, key) {
            ("isDisabled", "active" | "approval") => "false",
            ("needsApproval", "approval") => "true",
            _ => "",
        };
        controls.push(Control::Select {
            label: label.to_owned(),
            name: name.to_owned(),
            value: Some(value.to_owned()),
            options: ["", "true", "false"]
                .into_iter()
                .zip(options)
                .map(|(key, label)| (key.to_owned(), label.to_owned()))
                .collect(),
        });
    }
    controls.push(Control::Select {
        label: "Order By".to_owned(),
        name: "order".to_owned(),
        value: None,
        options: [
            ("newest", "Creation (Newest First)"),
            ("oldest", "Creation (Oldest First)"),
            ("relevance", "Relevance"),
        ]
        .iter()
        .map(|(key, label)| ((*key).to_owned(), (*label).to_owned()))
        .collect(),
    });
    controls.push(date("Joined After", "createdStart"));
    controls.push(date("Joined Before", "createdEnd"));
    controls.push(Control::Submit {
        value: "Search".to_owned(),
    });
    controls
}

/// The primary address of each user (`loadPrimaryEmail()`), and whether
/// it is verified.
async fn primary_addresses<S: WebState>(
    state: &S,
    phids: &[Phid],
) -> Result<HashMap<Phid, (String, bool)>, PageError> {
    let mut addresses = HashMap::new();
    if phids.is_empty() {
        return Ok(addresses);
    }
    let database = state.database();
    let sql = format!(
        "SELECT userPHID, address, isVerified FROM {} \
         WHERE isPrimary = 1 AND userPHID IN ({})",
        database.table("user", "user_email"),
        phab_db::placeholders(phids.len())
    );
    for row in phab_db::bind_all(phab_db::sqlx::query(&sql), phids.iter().map(Phid::as_str))
        .fetch_all(database.pool())
        .await
        .map_err(DbError::from)?
    {
        addresses.insert(
            Phid::new(rows::text(&row, "userPHID")?),
            (
                rows::text(&row, "address")?,
                rows::flag(&row, "isVerified")?,
            ),
        );
    }
    Ok(addresses)
}

/// The users enrolled in multi-factor authentication as PHP caches it
/// (`isEnrolledInMultiFactor`, which `getIsEnrolledInMultiFactor()`
/// reads).
async fn enrolled_in_multi_factor<S: WebState>(
    state: &S,
    phids: &[Phid],
) -> Result<HashSet<Phid>, PageError> {
    let mut enrolled = HashSet::new();
    if phids.is_empty() {
        return Ok(enrolled);
    }
    let database = state.database();
    let sql = format!(
        "SELECT phid FROM {} WHERE isEnrolledInMultiFactor = 1 AND phid IN ({})",
        database.table("user", "user"),
        phab_db::placeholders(phids.len())
    );
    for row in phab_db::bind_all(phab_db::sqlx::query(&sql), phids.iter().map(Phid::as_str))
        .fetch_all(database.pool())
        .await
        .map_err(DbError::from)?
    {
        enrolled.insert(Phid::new(rows::text(&row, "phid")?));
    }
    Ok(enrolled)
}

/// The users of the builtin query `key`, as `renderResultList()` lists
/// them, for a dashboard's query panel: the first page of `limit` users
/// (the pager's page size otherwise), and whether there are more.
pub(crate) async fn items<S: WebState>(
    state: &S,
    viewer: &WebUser,
    chrome: &crate::phui::page::Chrome,
    key: &str,
    limit: Option<usize>,
) -> Result<(Vec<ObjectItem>, bool), PageError> {
    let (items, result) = items_sized(
        state,
        viewer,
        chrome,
        key,
        (None, limit.unwrap_or(crate::search_form::PAGE_SIZE)),
    )
    .await?;
    Ok((items, !result["cursor"]["after"].is_null()))
}

/// [`items()`] of the page the pager's `cursor` names, and the answer of
/// `user.search`, whose cursors name the next and previous pages.
async fn items_paged<S: WebState>(
    state: &S,
    viewer: &WebUser,
    chrome: &crate::phui::page::Chrome,
    key: &str,
    cursor: Option<search_page::PageCursor>,
) -> Result<(Vec<ObjectItem>, Value), PageError> {
    items_sized(
        state,
        viewer,
        chrome,
        key,
        (cursor, crate::search_form::PAGE_SIZE),
    )
    .await
}

/// [`items_paged()`] with pages of `size` users.
async fn items_sized<S: WebState>(
    state: &S,
    viewer: &WebUser,
    chrome: &crate::phui::page::Chrome,
    key: &str,
    (cursor, size): (Option<search_page::PageCursor>, usize),
) -> Result<(Vec<ObjectItem>, Value), PageError> {
    let is_approval = key == "approval";
    let mut constraints = Map::new();
    if key == "active" || is_approval {
        constraints.insert("isDisabled".to_owned(), json!(false));
    }
    if is_approval {
        constraints.insert("needsApproval".to_owned(), json!(true));
    }
    let mut params = Map::new();
    params.insert("constraints".to_owned(), Value::Object(constraints));
    params.insert("limit".to_owned(), json!(size));
    items_with(state, viewer, chrome, (params, is_approval), cursor).await
}

/// [`items_paged()`] of `user.search`'s parameters (without a cursor);
/// `is_approval` says whether the list is the approval queue's.
#[expect(
    clippy::too_many_lines,
    reason = "the query, then `renderResultList()`, in PHP's order"
)]
async fn items_with<S: WebState>(
    state: &S,
    viewer: &WebUser,
    chrome: &crate::phui::page::Chrome,
    (mut params, is_approval): (Map<String, Value>, bool),
    cursor: Option<search_page::PageCursor>,
) -> Result<(Vec<ObjectItem>, Value), PageError> {
    let is_admin = viewer.user.is_admin;
    search_page::PageCursor::insert_param(cursor, &mut params);
    let scope = crate::harbormaster::Scope::new(state, viewer);
    let result = phab_app_people::search::UserSearch
        .execute(&scope.request_with(params))
        .await
        .map_err(crate::search_form::query_error)?;
    let found: Vec<(Phid, i64)> = result["data"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|user| {
            (
                Phid::new(user["phid"].as_str().unwrap_or_default()),
                user["fields"]["dateCreated"].as_i64().unwrap_or_default(),
            )
        })
        .collect();
    let phids: Vec<Phid> = found.iter().map(|(phid, _)| phid.clone()).collect();
    let database = state.database();
    let users: HashMap<Phid, phab_auth::User> =
        phab_auth::user::load_users_by_phid(database, &phids)
            .await?
            .into_iter()
            .map(|user| (user.phid.clone(), user))
            .collect();
    let addresses = primary_addresses(state, &phids).await?;
    let enrolled = if is_admin {
        enrolled_in_multi_factor(state, &phids).await?
    } else {
        HashSet::new()
    };

    // `renderResultList()`.
    let mut items = Vec::new();
    for (phid, date_created) in &found {
        let user = users
            .get(phid)
            .ok_or(PageError::Fallback("a user Rust can't load"))?;
        let image = crate::profile_images::uri(database, state.config(), user)
            .await?
            .ok_or(PageError::Fallback("profile images PHP must cache"))?;
        let name = if user.real_name.is_empty() {
            user.user_name.clone()
        } else {
            format!("{} ({})", user.user_name, user.real_name)
        };
        let address = addresses.get(phid);
        let email = if address.is_some_and(|(_, verified)| *verified) {
            "Verified"
        } else {
            "Unverified"
        };
        let mut item = ObjectItem {
            header: name,
            href: Some(format!("/p/{}/", user.user_name)),
            image_uri: Some(image),
            ..ObjectItem::default()
        };
        item.attributes
            .push(Attribute::Html(escape(&chrome.datetime(*date_created))));
        item.attributes.push(Attribute::Html(email.to_owned()));
        if let Some((address, _)) = address.filter(|_| is_approval) {
            item.attributes.push(Attribute::Html(escape(address)));
        }
        if user.is_disabled {
            item.icons
                .push(("fa-ban".to_owned(), "Disabled".to_owned()));
            item.disabled = true;
        }
        if !is_approval && !user.is_approved {
            item.icons
                .push(("fa-clock-o".to_owned(), "Needs Approval".to_owned()));
        }
        if user.is_admin {
            item.icons.push(("fa-star".to_owned(), "Admin".to_owned()));
        }
        if user.is_system_agent {
            item.icons.push(("fa-desktop".to_owned(), "Bot".to_owned()));
        }
        if user.is_mailing_list {
            item.icons
                .push(("fa-envelope-o".to_owned(), "Mailing List".to_owned()));
        }
        if enrolled.contains(phid) {
            item.icons
                .push(("fa-lock".to_owned(), "Has MFA".to_owned()));
        }
        if is_admin && is_approval {
            for (icon, name, action) in [
                ("fa-ban", "Disable", "disapprove"),
                ("fa-thumbs-o-up", "Approve", "approve"),
            ] {
                let mut action = ListItem {
                    icon: Some(icon.to_owned()),
                    ..ListItem::link(name, format!("/people/{action}/{}/", user.id))
                };
                action.view.sigils.push("workflow".to_owned());
                item.actions.push(action);
            }
        }
        items.push(item);
    }

    Ok((items, result))
}

/// `/people/` (`key` is `None`) or `/people/query/<key>/` in the
/// Phabricator style.
pub(crate) async fn render<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    path: &str,
    key: Option<&str>,
    query: Option<&str>,
) -> Result<Response, PageError> {
    if key == Some("edit") {
        return search_page::manage_page(
            state,
            viewer,
            headers,
            engine(viewer.user.is_admin),
            (query, crumb_actions(viewer.user.is_admin)),
        )
        .await;
    }
    let is_admin = viewer.user.is_admin;
    let engine = engine(is_admin);
    if key.is_none() && search_page::has_query_data(query) {
        // PHP builds and saves a query from the parameters, then shows
        // it; what Rust leaves to PHP is checked before writing.
        engine.check_saved(state, viewer, None).await?;
        search_page::request_cursor(path, query)?;
        let saved = match save_from_get(state, viewer, query).await {
            // A `GET`: PHP checks no token before the exception.
            Err(error @ PageError::Unhandled(_)) => {
                let mut response = error.into_response();
                response
                    .extensions_mut()
                    .insert(crate::error_pages::RaisedOnPage);
                return Ok(response);
            }
            other => other?,
        };
        return render_saved(state, viewer, headers, (path, &saved, true), query).await;
    }
    if key == Some("advanced") {
        return render_advanced(state, viewer, headers, (query, None)).await;
    }
    if let Some(saved) = key
        .filter(|key| !matches!(*key, "advanced" | "edit") && engine.builtin(Some(key)).is_none())
    {
        return render_saved(state, viewer, headers, (path, saved, false), query).await;
    }
    // The default query is one the viewer saved (pinned, or first).
    if let Some(saved) = engine.saved_default(state, viewer, key).await? {
        return render_saved(state, viewer, headers, (path, &saved, false), query).await;
    }
    // `?after=` and `?before=`: the pager's pages.
    let (cursor, base) = search_page::PageCursor::parse_on(path, key, query)?;
    let (key, title) = engine.check(state, viewer, key, None).await?;
    let errors =
        search_page::invalid_cursor(state, cursor, ("user", "user"), "PhabricatorPeopleQuery")
            .await?;
    let frame = search_page::Frame::load(state, viewer, headers).await?;
    let (items, result) = if errors.is_empty() {
        items_paged(state, viewer, &frame.chrome, key, cursor).await?
    } else {
        (Vec::new(), Value::Null)
    };
    let pager = search_page::Pager::from_conduit(&base, cursor, &result);

    let resources = Resources::new(0);
    let query = search_page::Query {
        result_actions: Vec::new(),
        key,
        title,
        controls: controls(key, is_admin),
        // `buildApplicationCrumbs()` of `PhabricatorPeopleListController`.
        crumb_actions: crumb_actions(is_admin),
        table: false,
        new_user: false,
        application_menu: None,
        pager,
        results: Box::new(move |resources: &mut Resources| {
            ObjectList {
                items,
                no_data: Some("No accounts found.".to_owned()),
                ..ObjectList::default()
            }
            .render(resources)
        }),
    };
    search_page::render_errors(
        state, viewer, headers, path, engine, &frame, resources, query, errors,
    )
}

/// `GET /people/` with parameters: PHP builds the query from them
/// (`buildSavedQueryFromRequest()`, every field of the engine, in its
/// order), saves it (`saveQuery()`) and shows its results. Saves the query
/// Rust runs like PHP and returns its key; a fulltext query, IDs, PHIDs
/// and dates are PHP's, before anything is written.
async fn save_from_get<S: WebState>(
    state: &S,
    viewer: &WebUser,
    query: Option<&str>,
) -> Result<String, PageError> {
    raise_on_arrays(query, viewer.user.is_admin)?;
    let request = crate::search_form::RequestQuery::parse(query)?;
    save_from_request(state, viewer, &request).await
}

/// Whether the install defines custom user fields
/// (`user.custom-field-definitions`): the integer, boolean and date ones
/// add orders of their own to the builtin orders
/// (`getBuiltinOrders()`'s `buildOrderIndex()`).
fn has_custom_fields<S: WebState>(state: &S) -> bool {
    state
        .config()
        .value("user.custom-field-definitions")
        .is_some_and(phab_core::php::is_truthy)
}

/// The `user.search` order of a saved query's `order`
/// (`buildQueryFromSavedQuery()`): `oldest` and `relevance` as they are,
/// `newest` (no order) for `newest`, its alias `created`, none, and orders
/// the query doesn't have (the first builtin order). With custom user
/// fields (`custom_fields`), whose orders PHP also has, any other order is
/// PHP's.
fn order_param(order: Option<&str>, custom_fields: bool) -> Result<Option<&str>, PageError> {
    match order {
        Some(order @ ("oldest" | "relevance")) => Ok(Some(order)),
        None | Some("" | "newest" | "created") => Ok(None),
        Some(_) if custom_fields => Err(PageError::Fallback("orders of custom user fields")),
        Some(_) => Ok(None),
    }
}

/// The keys of the engine's fields and their aliases, in the order
/// `buildSavedQueryFromRequest()` reads them, each field's keys together
/// (`readValueFromRequest()` reads the first the request has); "Has MFA"
/// is administrators' only. Each reads a string (`getStr()`,
/// `getStrList()`, `getBool()`).
fn request_fields(is_admin: bool) -> Vec<&'static [&'static str]> {
    let mut fields: Vec<&'static [&'static str]> = vec![
        &["usernames", "username"],
        &["nameLike"],
        &["isAdmin"],
        &["isDisabled"],
        &["isBot", "isSystemAgent"],
        &["isMailingList"],
        &["needsApproval"],
    ];
    if is_admin {
        fields.push(&["mfa"]);
    }
    fields.extend([
        &["createdStart"][..],
        &["createdEnd"],
        &["query"],
        &["ids"],
        &["phids"],
        &["order"],
    ]);
    fields
}

/// PHP's exception for a field given as an array (`usernames[]=alice`):
/// `$_GET` makes the field's key an array, which `getStr()` casts with
/// `phutil_string_cast()`, raising before anything is saved. Keys are read
/// as PHP's `parse_str()` does for the plain (`name`, the last value) and
/// list (`name[]`) forms; other bracketed keys, and arrays of keys which
/// aren't fields, are left to [`RequestQuery::parse()`] (PHP's).
///
/// [`RequestQuery::parse()`]: crate::search_form::RequestQuery::parse
fn raise_on_arrays(query: Option<&str>, is_admin: bool) -> Result<(), PageError> {
    let mut arrays: Vec<(String, bool)> = Vec::new();
    for (key, _) in form_urlencoded::parse(query.unwrap_or_default().as_bytes()) {
        let (name, is_array) = match key.strip_suffix("[]") {
            Some(name) => (name, true),
            None => (key.as_ref(), false),
        };
        if name.is_empty() || name.contains(['[', ']', '.', ' ', '\u{fffd}']) {
            return Ok(());
        }
        match arrays.iter_mut().find(|(known, _)| known == name) {
            // `a[]=1&a=2` is "2", `a=2&a[]=1` a list.
            Some((_, array)) => *array = is_array,
            None => arrays.push((name.to_owned(), is_array)),
        }
    }
    let raises = request_fields(is_admin).into_iter().any(|keys| {
        keys.iter()
            .find_map(|key| arrays.iter().find(|(name, _)| name == key))
            .is_some_and(|(_, array)| *array)
    });
    if raises {
        return Err(crate::error_pages::Unhandled::raised(
            "Exception",
            "Value passed to \"phutil_string_cast()\" is an array; arrays can not be sensibly \
             cast to strings.",
            people_controller(is_admin),
        ));
    }
    Ok(())
}

/// The controller of the people list's error pages, with its crumb's
/// action for administrators.
fn people_controller(is_admin: bool) -> crate::error_pages::Controller {
    let controller = crate::error_pages::Controller::new(&PEOPLE_DIALOG, "/people/");
    match crumb_actions(is_admin).into_iter().next() {
        Some(action) => controller.with_action(action),
        None => controller,
    }
}

/// `buildSavedQueryFromRequest()` then `saveQuery()` of the fields
/// `request` gives (a `GET`'s query string or a form's post).
async fn save_from_request<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &crate::search_form::RequestQuery,
) -> Result<String, PageError> {
    let mut parameters = Map::new();
    parameters.insert(
        "usernames".to_owned(),
        request.list(&["usernames", "username"]),
    );
    parameters.insert(
        "nameLike".to_owned(),
        request.text(&["nameLike"], Value::String(String::new())),
    );
    for (key, _, _) in THREE_STATES {
        let keys: &[&str] = if key == "isBot" {
            &["isBot", "isSystemAgent"]
        } else {
            &[key]
        };
        parameters.insert(key.to_owned(), request.three_state(keys));
    }
    if viewer.user.is_admin {
        parameters.insert("mfa".to_owned(), request.three_state(&["mfa"]));
    }
    parameters.insert(
        "createdStart".to_owned(),
        request.text(&["createdStart"], Value::Null),
    );
    parameters.insert(
        "createdEnd".to_owned(),
        request.text(&["createdEnd"], Value::Null),
    );
    parameters.insert(
        "query".to_owned(),
        request.text(&["query"], Value::String(String::new())),
    );
    parameters.insert("ids".to_owned(), request.list(&["ids"]));
    parameters.insert("phids".to_owned(), request.list(&["phids"]));
    parameters.insert("order".to_owned(), request.text(&["order"], Value::Null));
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    // What Rust runs and shows like PHP, before saving.
    let saved = crate::search_form::SavedQuery {
        key: String::new(),
        parameters: parameters.clone(),
    };
    saved_params(
        &saved,
        &crate::hovercard::viewer_time_zone(state, viewer).await?,
        (viewer.user.is_admin, has_custom_fields(state)),
    )?;
    crate::saved_query_store::save(
        state.database(),
        ENGINE.class,
        &parameters,
        None,
        state.now(),
    )
    .await
}

/// `user.search`'s constraints and order of a saved query, as
/// `buildQueryFromParameters()` reads its parameters, the creation dates
/// as epochs read in the viewer's time zone `zone`
/// (`PhabricatorSearchDateField::getValueForQuery()`), "Has MFA" for
/// administrators (`is_admin`; no field of other viewers); what Rust
/// doesn't run (IDs, PHIDs, dates but epochs and `YYYY-MM-DD`) is PHP's.
fn saved_params(
    saved: &crate::search_form::SavedQuery,
    zone: &jiff::tz::TimeZone,
    (is_admin, custom_fields): (bool, bool),
) -> Result<Map<String, Value>, PageError> {
    let mut known = vec![
        "usernames",
        "nameLike",
        "mfa",
        "order",
        "query",
        "ids",
        "phids",
    ];
    known.extend(["createdStart", "createdEnd"]);
    known.extend(THREE_STATES.iter().map(|(key, _, _)| *key));
    saved.only(&known)?;
    if !saved.list("ids")?.is_empty() || !saved.list("phids")?.is_empty() {
        return Err(PageError::Fallback("saved query parameters not ported"));
    }
    let mut constraints = Map::new();
    // `if ($map['createdStart'])`: a date is a constraint when its epoch
    // is truthy; dates PHP's `strtotime()` would read otherwise (and the
    // error of those it can't) are PHP's.
    for key in ["createdStart", "createdEnd"] {
        let text = saved.text(key)?;
        if text.is_empty() {
            continue;
        }
        let epoch = crate::revision_queries::parse_date_time(&text, zone)
            .ok_or(PageError::Fallback("dates Rust doesn't parse like PHP"))?;
        if epoch != 0 {
            constraints.insert(key.to_owned(), json!(epoch));
        }
    }
    let usernames = saved.list("usernames")?;
    if !usernames.is_empty() {
        constraints.insert("usernames".to_owned(), json!(usernames));
    }
    // The fulltext query of `PhabricatorFerretSearchEngineExtension`,
    // which `user.search` runs as the engine does.
    let fulltext = saved.text("query")?;
    if !fulltext.is_empty() {
        constraints.insert("query".to_owned(), json!(fulltext));
    }
    let name_like = saved.text("nameLike")?;
    if !name_like.is_empty() {
        constraints.insert("nameLike".to_owned(), json!(name_like));
    }
    for (key, _, _) in THREE_STATES {
        if let Some(value) = saved.three_state(key)? {
            constraints.insert(key.to_owned(), json!(value));
        }
    }
    // "Has MFA" (`withIsEnrolledInMultiFactor()`), a field of
    // administrators only: `user.search` takes it from them alone.
    if is_admin && let Some(value) = saved.three_state("mfa")? {
        constraints.insert("mfa".to_owned(), json!(value));
    }
    let mut params = Map::new();
    params.insert("constraints".to_owned(), Value::Object(constraints));
    // `buildQueryFromSavedQuery()`: a builtin order or alias (`created`
    // is `newest`), else the first builtin order, `newest`; `relevance`
    // is `newest` without a fulltext query (`user.search` reads it so).
    if let Some(order) = order_param(saved.order()?.as_deref(), custom_fields)? {
        params.insert("order".to_owned(), json!(order));
    }
    params.insert("limit".to_owned(), json!(saved.page_size()));
    Ok(params)
}

/// The controls of the search form filled with a saved query's values,
/// with "Save Query".
fn saved_controls(
    saved: &crate::search_form::SavedQuery,
    is_admin: bool,
) -> Result<Vec<Control>, PageError> {
    let mut controls = controls("", is_admin);
    for control in &mut controls {
        match control {
            Control::Text { name, value, .. } => {
                *value = match name.as_str() {
                    "usernames" => Some(saved.list("usernames")?.join(", ")),
                    // `null` renders no value.
                    "createdStart" | "createdEnd" => match saved.parameters.get(name.as_str()) {
                        Some(Value::String(text)) => Some(text.clone()),
                        _ => None,
                    },
                    other => Some(saved.text(other)?),
                };
            }
            Control::Select { name, value, .. } if name == "order" => {
                // `PhabricatorSearchOrderField::getValueForControl()`: an
                // alias selects its order.
                *value = saved.order()?.map(|order| match order.as_str() {
                    "created" => "newest".to_owned(),
                    _ => order,
                });
            }
            Control::Select { name, value, .. } => {
                *value = Some(match saved.three_state(name)? {
                    None => String::new(),
                    Some(true) => "true".to_owned(),
                    Some(false) => "false".to_owned(),
                });
            }
            _ => {}
        }
    }
    if let Some(last) = controls.last_mut() {
        *last = Control::SubmitButton {
            value: "Search".to_owned(),
            button: Box::new(crate::phui::views::Button {
                text: Some("Save Query".to_owned()),
                icon: Some(crate::phui::views::Icon::new("fa-bookmark")),
                color: Some("grey"),
                ..crate::phui::views::Button::link(format!("/search/edit/key/{}/", saved.key))
            }),
        };
    }
    Ok(controls)
}

/// `/people/query/<key>/` of a query somebody saved without naming it,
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
    let is_admin = viewer.user.is_admin;
    let engine = engine(is_admin);
    // The default page of a query the viewer saved reads only cursors.
    let is_default = !from_request && path == engine.base;
    let (cursor, base) = if from_request {
        search_page::request_cursor(path, query)?
    } else {
        search_page::PageCursor::parse_on(path, (!is_default).then_some(key), query)?
    };
    let name = engine.check_saved(state, viewer, Some(key)).await?;
    let saved = crate::search_form::SavedQuery::load_any(state, ENGINE.class, key).await?;
    let params = saved_params(
        &saved,
        &crate::hovercard::viewer_time_zone(state, viewer).await?,
        (viewer.user.is_admin, has_custom_fields(state)),
    )?;
    let errors =
        search_page::invalid_cursor(state, cursor, ("user", "user"), "PhabricatorPeopleQuery")
            .await?;
    let frame = search_page::Frame::load(state, viewer, headers).await?;
    let (items, result) = if errors.is_empty() {
        items_with(state, viewer, &frame.chrome, (params, false), cursor).await?
    } else {
        (Vec::new(), Value::Null)
    };
    let pager = search_page::Pager::from_conduit(&base, cursor, &result);
    if pager.is_some() && base.is_empty() {
        return Err(PageError::Fallback("pager links Rust can't write"));
    }
    let controls = saved_controls(&saved, is_admin)?;
    let resources = Resources::new(0);
    let query = search_page::Query {
        result_actions: Vec::new(),
        key: "advanced",
        title: "Advanced Search",
        controls,
        crumb_actions: crumb_actions(is_admin),
        table: false,
        new_user: false,
        application_menu: None,
        pager,
        results: Box::new(move |resources: &mut Resources| {
            ObjectList {
                items,
                no_data: Some("No accounts found.".to_owned()),
                ..ObjectList::default()
            }
            .render(resources)
        }),
    };
    search_page::render_saved(
        state,
        viewer,
        headers,
        path,
        engine,
        &frame,
        resources,
        query,
        search_page::Saved {
            key: Some(key.to_owned()),
            name,
            from_request,
            query_errors: errors,
            ..search_page::Saved::default()
        },
    )
}

/// `buildApplicationCrumbs()` of `PhabricatorPeopleListController`.
fn crumb_actions(is_admin: bool) -> Vec<CrumbAction> {
    if is_admin {
        vec![CrumbAction {
            name: "Create New User".to_owned(),
            href: "/people/create/".to_owned(),
            icon: Some("fa-plus-square".to_owned()),
            workflow: false,
            disabled: false,
        }]
    } else {
        Vec::new()
    }
}

/// `/people/query/advanced/[?query=<key>]`: the form alone, of the saved
/// query `key`, or of the query PHP builds from the request (empty, or
/// the fields `posted` by a post which isn't a form post) and saves
/// (`saveQuery()`, a write without CSRF check); no results, no "Save
/// Query". The
/// forms of builtin and named queries (titled with their names, the box
/// with "Edit Query") are PHP's.
async fn render_advanced<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    (query, posted): (Option<&str>, Option<&crate::search_form::RequestQuery>),
) -> Result<Response, PageError> {
    let is_admin = viewer.user.is_admin;
    let engine = engine(is_admin);
    let edited = crate::search_form::edited_key(query)?;
    let key = match edited {
        Some(key) if engine.builtin(Some(&key)).is_some() => {
            return Err(PageError::Fallback(
                "the advanced search of a builtin query",
            ));
        }
        Some(key) => {
            if engine
                .check_saved(state, viewer, Some(&key))
                .await?
                .is_some()
            {
                return Err(PageError::Fallback("the advanced search of a named query"));
            }
            key
        }
        None => {
            engine.check_saved(state, viewer, None).await?;
            match posted {
                Some(posted) => save_from_request(state, viewer, posted).await?,
                None => save_from_get(state, viewer, None).await?,
            }
        }
    };
    let saved = crate::search_form::SavedQuery::load_any(state, ENGINE.class, &key).await?;
    // What Rust shows like PHP.
    saved_params(
        &saved,
        &crate::hovercard::viewer_time_zone(state, viewer).await?,
        (viewer.user.is_admin, has_custom_fields(state)),
    )?;
    let mut controls = saved_controls(&saved, is_admin)?;
    // `$run_query` is false: the form's button is "Search" alone.
    if let Some(last) = controls.last_mut() {
        *last = Control::Submit {
            value: "Search".to_owned(),
        };
    }
    let frame = search_page::Frame::load(state, viewer, headers).await?;
    let query = search_page::Query {
        result_actions: Vec::new(),
        key: "advanced",
        title: "Advanced Search",
        controls,
        crumb_actions: crumb_actions(is_admin),
        table: false,
        new_user: false,
        application_menu: None,
        pager: None,
        results: Box::new(|_: &mut Resources| String::new()),
    };
    search_page::render_saved(
        state,
        viewer,
        headers,
        "/people/query/advanced/",
        engine,
        &frame,
        Resources::new(0),
        query,
        search_page::Saved {
            advanced: true,
            ..search_page::Saved::default()
        },
    )
}

/// The search fields of a post: the form's own inputs (`__csrf__`,
/// `__form__`) aren't; any other parameter starting with `__` (a workflow
/// or Quicksand request) is PHP's.
fn posted_fields(body: &[u8]) -> Result<crate::search_form::RequestQuery, PageError> {
    let body = std::str::from_utf8(body)
        .map_err(|_| PageError::Fallback("parameters which aren't UTF-8"))?;
    let fields: String = form_urlencoded::Serializer::new(String::new())
        .extend_pairs(
            form_urlencoded::parse(body.as_bytes())
                .filter(|(key, _)| !matches!(key.as_ref(), "__csrf__" | "__form__")),
        )
        .finish();
    crate::search_form::RequestQuery::parse(Some(&fields))
}

/// A form post of the search form to `/people/` or `/people/query/<key>/`
/// (`processSearchRequest()`'s `isFormPost()`): PHP builds the query from
/// the post, saves it and redirects to its results. Posts which aren't
/// form posts, and queries Rust doesn't run, are PHP's.
pub(crate) async fn post<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: crate::login::request::LoginRequest,
    body: &[u8],
) -> Result<Response, PageError> {
    if request.uri.query().is_some_and(|query| !query.is_empty()) {
        return Err(PageError::Fallback("a query string"));
    }
    // A body which isn't urlencoded (a multipart form): PHP reads fields
    // Rust doesn't (`$_POST`, or none), so whether it is a form post.
    if request.has_unparsed_body() {
        return Err(PageError::Fallback("a body Rust doesn't read"));
    }
    if !request.exists("__form__") {
        // Not a form post (`isFormPost()` is false, whatever its CSRF
        // token): the advanced search reads the post as a `GET`'s
        // parameters, and `query` as the key of a saved query.
        if request.uri.path() != "/people/query/advanced/" {
            return Err(PageError::Fallback("requests which aren't form posts"));
        }
        let posted = posted_fields(body)?;
        if posted
            .text(&["query"], Value::Null)
            .as_str()
            .is_some_and(|key| !key.is_empty())
        {
            return Err(PageError::Fallback("requests which aren't form posts"));
        }
        return render_advanced(state, viewer, request.headers(), (None, Some(&posted))).await;
    }
    let is_admin = viewer.user.is_admin;
    crate::web_edit::check_form_post_in(state, viewer, &request, || people_controller(is_admin))?;
    let form = posted_fields(body)?;
    let key = save_from_request(state, viewer, &form).await?;
    Ok(request.redirect(state.config(), &format!("/people/query/{key}/#R")))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `wip/people-tail-6` review: orders the query doesn't have are
    /// `newest`, unless custom user fields may add orders of their own.
    #[test]
    fn orders_of_custom_user_fields_are_phps() {
        for (order, expected) in [
            (None, None),
            (Some(""), None),
            (Some("newest"), None),
            (Some("created"), None),
            (Some("oldest"), Some("oldest")),
            (Some("relevance"), Some("relevance")),
            (Some("username"), None),
        ] {
            assert!(
                matches!(order_param(order, false), Ok(found) if found == expected),
                "{order:?}"
            );
        }
        for order in [
            "custom:mozilla.level",
            "mozilla.level",
            "-mozilla.level",
            "bogus",
        ] {
            assert!(
                matches!(
                    order_param(Some(order), true),
                    Err(PageError::Fallback("orders of custom user fields"))
                ),
                "{order}"
            );
        }
        assert!(matches!(
            order_param(Some("oldest"), true),
            Ok(Some("oldest"))
        ));
    }
}
