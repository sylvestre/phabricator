//! `/flag/` (and `/flag/query/all/`, `/flag/view/<view>/`) in the
//! Phabricator style: `PhabricatorFlagSearchEngine`'s "Flagged" query on
//! [`crate::search_page`], with the viewer's flags as
//! `renderResultList()` lists them.
//!
//! Left to PHP (`421`), on top of what [`crate::search_page`] leaves it:
//! any query string, more than a page of flags, and flags of objects
//! other than revisions the viewer can see (their handles).

use axum::http::HeaderMap;
use axum::response::Response;
use phab_core::{Phid, PhidType};
use phab_db::{DbError, rows};

use crate::diff_html::escape;
use crate::error::PageError;
use crate::phui::form::Control;
use crate::phui::page::Application;
use crate::phui::views::{ListItem, ObjectItem, ObjectList};
use crate::phui::{Attrs, Resources, phutil_tag};
use crate::search_page::{self, Engine};
use crate::state::WebState;
use crate::viewer::WebUser;

/// `PhabricatorFlagsApplication`.
const FLAGS: Application = Application {
    class: "PhabricatorFlagsApplication",
    name: "Flags",
    icon: "fa-flag",
    glyph: "\u{2690}",
    searchable: false,
    help: &[],
};

/// `PhabricatorFlagSearchEngine`.
const ENGINE: Engine = Engine {
    class: "PhabricatorFlagSearchEngine",
    base: "/flag/",
    application_uri: "/flag/",
    parent_crumbs: &[],
    application: &FLAGS,
    builtins: crate::search_engines::FLAGS,
    can_export: false,
    can_use_in_panel: true,
    menu_crumb_actions: false,
    application_crumb: None,
    more_navigation: &[],
};

/// The page size of `PhabricatorApplicationSearchEngine`.
const PAGE_SIZE: usize = 100;

/// The images of `PhabricatorFlagSelectControl`, by color.
const COLOR_IMAGES: [&str; 8] = [
    "red", "orange", "yellow", "green", "blue", "pink", "purple", "finish",
];

/// `getObjectFilterOptions()`: the PHID types of the classes implementing
/// `PhabricatorFlaggableInterface`, by name.
const OBJECT_TYPES: [(&str, &str); 11] = [
    ("0", "All Object Types"),
    ("DSHB", "Dashboard"),
    ("DREV", "Differential Revision"),
    ("CMIT", "Diffusion Commit"),
    ("CEVT", "Event"),
    ("FILE", "File"),
    ("HRUL", "Herald Rule"),
    ("DSHP", "Panel"),
    ("PROJ", "Project"),
    ("REPO", "Repository"),
    ("USER", "User"),
];

/// A flag of the viewer's.
struct Flag {
    id: i64,
    object: Phid,
    color: i64,
    note: String,
    created: i64,
}

/// `PhabricatorFlagQuery` for the viewer's flags, newest first, one more
/// than a page.
async fn load_flags<S: WebState>(state: &S, viewer: &WebUser) -> Result<Vec<Flag>, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT id, objectPHID, color, note, dateCreated FROM {} WHERE ownerPHID = ? \
         ORDER BY id DESC LIMIT {}",
        database.table("flag", "flag"),
        PAGE_SIZE + 1
    );
    let found = phab_db::sqlx::query(&sql)
        .bind(viewer.user.phid.as_str())
        .fetch_all(database.pool())
        .await
        .map_err(DbError::from)?;
    found
        .iter()
        .map(|row| {
            Ok(Flag {
                id: rows::int(row, "id")?,
                object: Phid::new(rows::text(row, "objectPHID")?),
                color: rows::int(row, "color")?,
                note: rows::text(row, "note")?,
                created: rows::int(row, "dateCreated")?,
            })
        })
        .collect::<Result<_, DbError>>()
        .map_err(PageError::from)
}

/// `buildSearchForm()` of the builtin query.
fn controls<S: WebState>(state: &S) -> Result<Vec<Control>, PageError> {
    let map =
        crate::celerity::load().ok_or(PageError::Fallback("a Celerity map Rust can't read"))?;
    let mut colors = Vec::new();
    for (value, image) in COLOR_IMAGES.iter().enumerate() {
        let uri = map
            .uri_for_name(&format!("rsrc/image/icon/fatcow/flag_{image}.png"))
            .ok_or(PageError::Fallback(
                "resources missing from the Celerity map",
            ))?;
        colors.push((
            value.to_string(),
            state
                .config()
                .cdn_uri(&uri)
                .map_err(|error| PageError::Internal(Box::new(error)))?,
        ));
    }
    Ok(vec![
        Control::FlagColors {
            label: "Colors".to_owned(),
            name: "colors".to_owned(),
            colors,
        },
        Control::Select {
            label: "Group By".to_owned(),
            name: "group".to_owned(),
            value: None,
            options: vec![
                ("none".to_owned(), "None".to_owned()),
                ("color".to_owned(), "Color".to_owned()),
            ],
        },
        Control::Select {
            label: "Object Type".to_owned(),
            name: "objectFilter".to_owned(),
            value: Some("0".to_owned()),
            options: OBJECT_TYPES
                .iter()
                .map(|(key, name)| ((*key).to_owned(), (*name).to_owned()))
                .collect(),
        },
        Control::Submit {
            value: "Search".to_owned(),
        },
    ])
}

/// The items of `renderResultList()`: the flags of revisions the viewer
/// can see.
async fn items<S: WebState>(
    state: &S,
    viewer: &WebUser,
    chrome: &crate::phui::page::Chrome,
    flags: &[Flag],
) -> Result<Vec<ObjectItem>, PageError> {
    if flags.is_empty() {
        return Ok(Vec::new());
    }
    if flags
        .iter()
        .any(|flag| flag.object.phid_type() != PhidType::REVISION)
    {
        return Err(PageError::Fallback("flags of objects other than revisions"));
    }
    let database = state.database();
    let phids: Vec<Phid> = flags.iter().map(|flag| flag.object.clone()).collect();
    let revisions = phab_app_differential::storage::load_revisions(database, &phids).await?;
    let revisions = phab_app_differential::storage::visible_revisions(
        database,
        state.config(),
        &viewer.user.viewer(),
        revisions,
        state.now(),
    )
    .await
    .map_err(|error| PageError::Internal(Box::new(error)))?;
    let mut items = Vec::new();
    for flag in flags {
        let revision = revisions
            .iter()
            .find(|revision| revision.phid == flag.object)
            .ok_or(PageError::Fallback(
                "flags of revisions the viewer can't see",
            ))?;
        let head_icon = phutil_tag(
            "div",
            &Attrs::new().with(
                "class",
                format!(
                    "phabricator-flag-icon phabricator-flag-color-{}",
                    flag.color
                ),
            ),
            Some(""),
        );
        let action = |icon: &str, href: String| {
            let mut item = ListItem {
                kind: "type-link",
                icon: Some(icon.to_owned()),
                href: Some(href),
                ..ListItem::default()
            };
            item.view.workflow = true;
            item
        };
        let mut item = ObjectItem {
            header: format!("D{}: {}", revision.id, revision.title),
            href: Some(format!("/D{}", revision.id)),
            disabled: revision.is_closed(),
            head_icons: head_icon,
            actions: vec![
                action("fa-pencil", format!("/flag/edit/{}/", flag.object.as_str())),
                action("fa-times", format!("/flag/delete/{}/", flag.id)),
            ],
            icons: vec![("none".to_owned(), escape(&chrome.datetime(flag.created)))],
            ..ObjectItem::default()
        };
        if !flag.note.is_empty() {
            item.attributes
                .push(crate::phui::views::Attribute::Html(escape(&flag.note)));
        }
        items.push(item);
    }
    Ok(items)
}

/// The results of a query panel of "Flagged": the first `limit` flags
/// (the pager's page size otherwise), as the list shows them, and whether
/// there are more.
pub(crate) async fn panel_results<S: WebState>(
    state: &S,
    viewer: &WebUser,
    chrome: &crate::phui::page::Chrome,
    limit: Option<usize>,
) -> Result<(Vec<ObjectItem>, bool), PageError> {
    // `withOwnerPHIDs()` of a logged-out visitor, who has no PHID: no
    // flags.
    if viewer.is_anonymous() {
        return Ok((Vec::new(), false));
    }
    let size = limit.unwrap_or(PAGE_SIZE);
    if size > PAGE_SIZE {
        return Err(PageError::Fallback("query panels with a limit"));
    }
    let mut flags = load_flags(state, viewer).await?;
    let has_more = flags.len() > size;
    flags.truncate(size);
    Ok((items(state, viewer, chrome, &flags).await?, has_more))
}

/// `/flag/` (`key` is `None`) or `/flag/query/all/` in the Phabricator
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
        // The builtin query has no parameter: its form is the empty
        // query's.
        let controls = controls(state)?;
        let form = controls.clone();
        let builtin_controls = move |_: &str| form.clone();
        return crate::diffusion::search::empty_advanced(
            state,
            viewer,
            (headers, path, query),
            &ENGINE,
            crate::diffusion::search::Advanced {
                empty: crate::diffusion::search::parameters(serde_json::json!({
                    "colors": [], "group": null, "objectFilter": null,
                })),
                controls: controls.clone(),
                builtin_controls: Some(&builtin_controls),
                crumb_actions: Vec::new(),
                navigation: Vec::new(),
            },
        )
        .await;
    }
    let (key, title) = ENGINE.check(state, viewer, key, query).await?;
    let flags = load_flags(state, viewer).await?;
    if flags.len() > PAGE_SIZE {
        return Err(PageError::Fallback("more than a page of flags"));
    }
    let frame = search_page::Frame::load(state, viewer, headers).await?;
    let items = items(state, viewer, &frame.chrome, &flags).await?;
    let list = ObjectList {
        items,
        no_data: Some("No flags found.".to_owned()),
        ..ObjectList::default()
    };
    let query = search_page::Query {
        key,
        title,
        controls: controls(state)?,
        crumb_actions: Vec::new(),
        result_actions: Vec::new(),
        table: false,
        new_user: false,
        application_menu: None,
        pager: None,
        results: Box::new(move |resources: &mut Resources| list.render(resources)),
    };
    search_page::render(
        state,
        viewer,
        headers,
        path,
        &ENGINE,
        &frame,
        Resources::new(0),
        query,
    )
}
