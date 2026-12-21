//! `/file/` and its builtin queries in the Phabricator style:
//! `PhabricatorFileSearchEngine` on [`crate::search_page`], with the files
//! as `renderResultList()` lists them, the global upload target after
//! them, and the cursor pager's next page.
//!
//! Left to PHP (`421`), on top of what [`crate::search_page`] leaves it:
//! any query string but the pager's cursor, and authors whose
//! handles [`crate::hovercard::load_handles`] doesn't load.

use axum::http::HeaderMap;
use axum::response::Response;
use phab_app_files::{self as files, File};
use phab_conduit::Method as _;
use phab_core::Phid;
use serde_json::{Value, json};

use crate::diff_html::escape;
use crate::error::PageError;
use crate::harbormaster::{Scope, method_error};
use crate::phui::Resources;
use crate::phui::form::{Control, Token};
use crate::phui::page::Application;
use crate::phui::views::{Attribute, CrumbAction, ObjectItem, ObjectList};
use crate::search_page::{self, Engine, Pager};
use crate::state::WebState;
use crate::viewer::WebUser;

/// `PhabricatorFilesApplication`.
pub(super) const FILES: Application = Application {
    class: super::APPLICATION,
    name: "Files",
    icon: "fa-file",
    glyph: "\u{21ea}",
    searchable: false,
    help: &[],
};

/// `PhabricatorFileSearchEngine`.
pub(super) const ENGINE: Engine = Engine {
    class: "PhabricatorFileSearchEngine",
    base: "/file/",
    application_uri: "/file/",
    parent_crumbs: &[],
    application: &FILES,
    builtins: crate::search_engines::FILES,
    can_export: false,
    can_use_in_panel: false,
    menu_crumb_actions: true,
    application_crumb: None,
    more_navigation: &[],
};

/// The placeholder of `PhabricatorSearchDateField`.
const DATE_PLACEHOLDER: &str = "\"2022-12-25\" or \"7 days ago\"...";

/// `buildSearchForm()` of a builtin query: the authored query names the
/// viewer and asks for files uploaded by hand.
fn controls(viewer: &WebUser, key: &str) -> Vec<Control> {
    let authored = key == "authored";
    let authors = if authored {
        vec![Token {
            key: viewer.user.phid.as_str().to_owned(),
            value: format!("{} ({})", viewer.user.user_name, viewer.user.real_name),
            icon: Some("fa-user".to_owned()),
            color: Some("blue".to_owned()),
            kind: "object",
        }]
    } else {
        Vec::new()
    };
    let options = |pairs: &[(&str, &str)]| -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(key, name)| ((*key).to_owned(), (*name).to_owned()))
            .collect()
    };
    vec![
        Control::Tokenizer {
            label: "Authors".to_owned(),
            name: "authorPHIDs".to_owned(),
            datasource: "PhabricatorPeopleUserFunctionDatasource".to_owned(),
            placeholder: "Type a username or function...".to_owned(),
            tokens: authors,
        },
        Control::Select {
            label: "Upload Source".to_owned(),
            name: "explicit".to_owned(),
            value: Some(if authored { "true" } else { "" }.to_owned()),
            options: options(&[
                ("", "(Show All)"),
                ("true", "Show Only Manually Uploaded Files"),
                ("false", "Hide Manually Uploaded Files"),
            ]),
        },
        Control::Text {
            label: "Name Contains".to_owned(),
            name: "name".to_owned(),
            value: Some(String::new()),
            placeholder: None,
        },
        Control::Tokenizer {
            label: "Subscribers".to_owned(),
            name: "subscriberPHIDs".to_owned(),
            datasource: "PhabricatorMetaMTAMailableFunctionDatasource".to_owned(),
            placeholder: "Type a username, project, mailing list, package, or function..."
                .to_owned(),
            tokens: Vec::new(),
        },
        Control::Select {
            label: "Order By".to_owned(),
            name: "order".to_owned(),
            value: None,
            options: options(&[
                ("newest", "Creation (Newest First)"),
                ("oldest", "Creation (Oldest First)"),
            ]),
        },
        Control::Text {
            label: "Created After".to_owned(),
            name: "createdStart".to_owned(),
            value: None,
            placeholder: Some(DATE_PLACEHOLDER.to_owned()),
        },
        Control::Text {
            label: "Created Before".to_owned(),
            name: "createdEnd".to_owned(),
            value: None,
            placeholder: Some(DATE_PLACEHOLDER.to_owned()),
        },
        Control::Submit {
            value: "Search".to_owned(),
        },
    ]
}

/// The files of the query from the pager's `cursor`, as `file.search`
/// loads them for the viewer, and its answer, whose cursors name the next
/// and previous pages.
async fn load<S: WebState>(
    state: &S,
    viewer: &WebUser,
    key: &str,
    cursor: Option<search_page::PageCursor>,
) -> Result<(Vec<File>, Value), PageError> {
    let scope = Scope::new(state, viewer);
    let mut params = serde_json::Map::new();
    if key == "authored" {
        params.insert(
            "constraints".to_owned(),
            json!({"authorPHIDs": [viewer.user.phid.as_str()], "explicit": true}),
        );
    }
    params.insert("limit".to_owned(), json!(super::PAGE_SIZE));
    search_page::PageCursor::insert_param(cursor, &mut params);
    let result = files::search::FileSearch
        .execute(&scope.request_with(params))
        .await
        .map_err(|error| match error {
            // PHP's exception for a cursor which names no file.
            phab_conduit::MethodError::Conduit { .. } if cursor.is_some() => {
                PageError::Fallback("an invalid cursor")
            }
            other => method_error(other),
        })?;
    let ids: Vec<i64> = result
        .get("data")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| item.get("id").and_then(Value::as_i64))
        .collect();
    let mut loaded = files::load_by_ids(state.database(), &ids).await?;
    loaded.sort_by_key(|file| std::cmp::Reverse(file.id));
    let order: Vec<i64> = loaded.iter().map(|file| file.id).collect();
    if order != ids {
        return Err(PageError::Fallback("files Rust can't load"));
    }
    Ok((loaded, result))
}

/// `/file/` (`key` is `None`) or `/file/query/<key>/` in the Phabricator
/// style.
pub(crate) async fn render<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    path: &str,
    key: Option<&str>,
    query: Option<&str>,
) -> Result<Response, PageError> {
    // `?after=` and `?before=`: the pager's pages.
    let (cursor, base) = search_page::PageCursor::parse_on(path, key, query)?;
    let (key, title) = ENGINE.check(state, viewer, key, None).await?;
    let errors =
        search_page::invalid_cursor(state, cursor, ("file", "file"), "PhabricatorFileQuery")
            .await?;
    let (rows, result) = if errors.is_empty() {
        load(state, viewer, key, cursor).await?
    } else {
        (Vec::new(), serde_json::Value::Null)
    };
    let database = state.database();
    let config = state.config();
    let phids: Vec<Phid> = rows.iter().map(|file| file.phid.clone()).collect();
    let details = files::details(database, &phids).await?;
    let mut authors: Vec<Phid> = rows
        .iter()
        .filter_map(|file| file.author_phid.clone())
        .collect();
    authors.sort();
    authors.dedup();
    let handles = crate::hovercard::load_handles(state, viewer, &authors).await?;
    if authors.iter().any(|author| !handles.contains_key(author)) {
        return Err(PageError::Fallback("file authors Rust can't render"));
    }
    let storage = phab_app_files::storage::Engines::from_config(config)
        .map_err(|_| PageError::Fallback("file storage Rust can't describe"))?;
    let frame = search_page::Frame::load(state, viewer, headers).await?;

    let mut resources = Resources::new(0);
    let mut items = Vec::new();
    for file in &rows {
        let details = details
            .get(&file.phid)
            .ok_or(PageError::Fallback("files Rust can't load"))?;
        let date = escape(&frame.chrome.date(details.date_created));
        let uploaded = match &file.author_phid {
            Some(author) => {
                let link = handles
                    .get(author)
                    .map(|handle| crate::hovercard::handle_link(&mut resources, handle, false))
                    .unwrap_or_default();
                format!("Uploaded by {link} on {date}")
            }
            None => format!("Uploaded on {date}"),
        };
        let mut icons = vec![(
            "none".to_owned(),
            escape(&files::format_bytes(file.byte_size)),
        )];
        if details.ttl.is_some() {
            icons.push(("blame".to_owned(), "Temporary".to_owned()));
        }
        if file.is_partial {
            icons.push((
                "fa-exclamation-triangle orange".to_owned(),
                "Partial".to_owned(),
            ));
        }
        items.push(ObjectItem {
            object_name: Some(file.monogram()),
            header: file.name.clone(),
            href: Some(format!("/file/info/{}/", file.phid.as_str())),
            attributes: vec![Attribute::Html(uploaded)],
            icons,
            ..ObjectItem::default()
        });
    }
    let pager = Pager::from_conduit(&base, cursor, &result);
    let query = search_page::Query {
        key,
        title,
        controls: controls(viewer, key),
        crumb_actions: vec![CrumbAction {
            name: "Upload File".to_owned(),
            href: "/file/upload/".to_owned(),
            icon: Some("fa-upload".to_owned()),
            workflow: false,
            disabled: false,
        }],
        result_actions: Vec::new(),
        table: false,
        new_user: false,
        application_menu: None,
        pager,
        results: Box::new(move |resources: &mut Resources| {
            let children =
                crate::home_page::global_upload_target(resources, config, storage, false);
            ObjectList {
                items,
                children,
                ..ObjectList::default()
            }
            .render(resources)
        }),
    };
    search_page::render_errors(
        state, viewer, headers, path, &ENGINE, &frame, resources, query, errors,
    )
}
