//! `/people/` and its builtin queries in the Phabricator style:
//! `PhabricatorPeopleSearchEngine` on [`crate::search_page`], with the
//! users listed as its `renderResultList()` lists them.
//!
//! Left to PHP (`421`), on top of what [`crate::search_page`] leaves it:
//! lists with more than a page of users, and users whose profile image
//! PHP hasn't cached yet.

use std::collections::HashMap;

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
use crate::phui::views::{Attribute, ObjectItem, ObjectList};
use crate::search_page::{self, Engine};
use crate::state::WebState;
use crate::viewer::WebUser;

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

/// `buildSideNavView()` of `PhabricatorPeopleController` without a user
/// name: the engine's queries, with administrators' "Approval Queue" and
/// "User Administration".
pub(crate) fn navigation(is_admin: bool) -> Vec<crate::phui::views::ListItem> {
    if !is_admin {
        return ENGINE.navigation(None);
    }
    Engine {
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
    }
    .navigation(None)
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
/// query, for a viewer who isn't an administrator.
fn controls(key: &str) -> Vec<Control> {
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
    for (name, label, options) in THREE_STATES {
        let value = if name == "isDisabled" && key == "active" {
            "false"
        } else {
            ""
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

/// Whether the primary address of each user is verified
/// (`loadPrimaryEmail()`).
async fn verified_addresses<S: WebState>(
    state: &S,
    phids: &[Phid],
) -> Result<HashMap<Phid, bool>, PageError> {
    let mut verified = HashMap::new();
    if phids.is_empty() {
        return Ok(verified);
    }
    let database = state.database();
    let sql = format!(
        "SELECT userPHID, isVerified FROM {} WHERE isPrimary = 1 AND userPHID IN ({})",
        database.table("user", "user_email"),
        phab_db::placeholders(phids.len())
    );
    for row in phab_db::bind_all(phab_db::sqlx::query(&sql), phids.iter().map(Phid::as_str))
        .fetch_all(database.pool())
        .await
        .map_err(DbError::from)?
    {
        verified.insert(
            Phid::new(rows::text(&row, "userPHID")?),
            rows::flag(&row, "isVerified")?,
        );
    }
    Ok(verified)
}

/// `/people/` (`key` is `None`) or `/people/query/<key>/` in the
/// Phabricator style.
#[expect(
    clippy::too_many_lines,
    reason = "the query, then `renderResultList()`, in PHP's order"
)]
pub(crate) async fn render<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    path: &str,
    key: Option<&str>,
    query: Option<&str>,
) -> Result<Response, PageError> {
    let (key, title) = ENGINE.check(state, viewer, key, query).await?;
    let mut constraints = Map::new();
    if key == "active" {
        constraints.insert("isDisabled".to_owned(), json!(false));
    }
    let mut params = Map::new();
    params.insert("constraints".to_owned(), Value::Object(constraints));
    params.insert("limit".to_owned(), json!(crate::search_form::PAGE_SIZE));
    let scope = crate::harbormaster::Scope::new(state, viewer);
    let result = phab_app_people::search::UserSearch
        .execute(&scope.request_with(params))
        .await
        .map_err(crate::search_form::query_error)?;
    if !result["cursor"]["after"].is_null() {
        return Err(PageError::Fallback("more than a page of users"));
    }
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
    let verified = verified_addresses(state, &phids).await?;
    let frame = search_page::Frame::load(state, viewer, headers).await?;

    // `renderResultList()`.
    let mut items = Vec::new();
    for (phid, date_created) in &found {
        let user = users
            .get(phid)
            .ok_or(PageError::Fallback("a user Rust can't load"))?;
        let image = phab_app_people::profile_image::cached_uri(database, state.config(), user)
            .await?
            .ok_or(PageError::Fallback("profile images PHP must cache"))?;
        let name = if user.real_name.is_empty() {
            user.user_name.clone()
        } else {
            format!("{} ({})", user.user_name, user.real_name)
        };
        let email = if verified.get(phid).copied().unwrap_or(false) {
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
        item.attributes.push(Attribute::Html(escape(
            &frame.chrome.datetime(*date_created),
        )));
        item.attributes.push(Attribute::Html(email.to_owned()));
        if user.is_disabled {
            item.icons
                .push(("fa-ban".to_owned(), "Disabled".to_owned()));
            item.disabled = true;
        }
        if !user.is_approved {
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
        items.push(item);
    }

    let resources = Resources::new(0);
    let query = search_page::Query {
        result_actions: Vec::new(),
        key,
        title,
        controls: controls(key),
        crumb_actions: Vec::new(),
        table: false,
        new_user: false,
        application_menu: None,
        pager: None,
        results: Box::new(move |resources: &mut Resources| {
            ObjectList {
                items,
                no_data: Some("No accounts found.".to_owned()),
                ..ObjectList::default()
            }
            .render(resources)
        }),
    };
    search_page::render(
        state, viewer, headers, path, &ENGINE, &frame, resources, query,
    )
}
