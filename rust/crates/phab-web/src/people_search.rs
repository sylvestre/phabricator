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
use axum::response::Response;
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
/// them, for a dashboard's query panel.
pub(crate) async fn items<S: WebState>(
    state: &S,
    viewer: &WebUser,
    chrome: &crate::phui::page::Chrome,
    key: &str,
) -> Result<Vec<ObjectItem>, PageError> {
    let (items, result) = items_paged(state, viewer, chrome, key, None).await?;
    if !result["cursor"]["after"].is_null() {
        return Err(PageError::Fallback("more than a page of users"));
    }
    Ok(items)
}

/// [`items()`] of the page the pager's `cursor` names, and the answer of
/// `user.search`, whose cursors name the next and previous pages.
#[expect(
    clippy::too_many_lines,
    reason = "the query, then `renderResultList()`, in PHP's order"
)]
async fn items_paged<S: WebState>(
    state: &S,
    viewer: &WebUser,
    chrome: &crate::phui::page::Chrome,
    key: &str,
    cursor: Option<search_page::PageCursor>,
) -> Result<(Vec<ObjectItem>, Value), PageError> {
    let is_admin = viewer.user.is_admin;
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
    params.insert("limit".to_owned(), json!(crate::search_form::PAGE_SIZE));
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
    let is_admin = viewer.user.is_admin;
    let engine = engine(is_admin);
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
        crumb_actions: if is_admin {
            vec![CrumbAction {
                name: "Create New User".to_owned(),
                href: "/people/create/".to_owned(),
                icon: Some("fa-plus-square".to_owned()),
                workflow: false,
                disabled: false,
            }]
        } else {
            Vec::new()
        },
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
