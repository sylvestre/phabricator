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
    let mut params = serde_json::Map::new();
    if key == "authored" {
        params.insert(
            "constraints".to_owned(),
            json!({"authorPHIDs": [viewer.user.phid.as_str()], "explicit": true}),
        );
    }
    params.insert("limit".to_owned(), json!(super::PAGE_SIZE));
    load_with(state, viewer, params, cursor).await
}

/// [`load()`] of `file.search`'s parameters.
async fn load_with<S: WebState>(
    state: &S,
    viewer: &WebUser,
    mut params: serde_json::Map<String, Value>,
    cursor: Option<search_page::PageCursor>,
) -> Result<(Vec<File>, Value), PageError> {
    let scope = Scope::new(state, viewer);
    let oldest = params.get("order").and_then(Value::as_str) == Some("oldest");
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
    if oldest {
        loaded.sort_by_key(|file| file.id);
    } else {
        loaded.sort_by_key(|file| std::cmp::Reverse(file.id));
    }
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
    if key == Some("edit") {
        return search_page::manage_page(
            state,
            viewer,
            headers,
            &ENGINE,
            (query, vec![upload_crumb_action()]),
        )
        .await;
    }
    if key.is_none() && search_page::has_query_data(query) {
        // PHP builds and saves a query from the parameters, then shows
        // it; what Rust leaves to PHP is checked before writing.
        ENGINE.check_saved(state, viewer, None).await?;
        search_page::request_cursor(path, query)?;
        let saved = save_from_get(state, viewer, query).await?;
        return render_saved(state, viewer, headers, (path, &saved, true), query).await;
    }
    if key == Some("advanced") {
        return render_advanced(state, viewer, headers, query).await;
    }
    if let Some(saved) = key
        .filter(|key| !matches!(*key, "advanced" | "edit") && ENGINE.builtin(Some(key)).is_none())
    {
        return render_saved(state, viewer, headers, (path, saved, false), query).await;
    }
    // The default query is one the viewer saved (pinned, or first).
    if let Some(saved) = ENGINE.saved_default(state, viewer, key).await? {
        search_page::require_objects(state, ("file", "file")).await?;
        return render_saved(state, viewer, headers, (path, &saved, false), query).await;
    }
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
    render_files(
        state,
        viewer,
        headers,
        (path, &base, cursor),
        (rows, result),
        (key, title, controls(viewer, key)),
        search_page::Saved {
            query_errors: errors,
            ..search_page::Saved::default()
        },
    )
    .await
}

/// The page of a query's files (`rows`, with `file.search`'s answer,
/// whose cursors name the pages around), with the form's `controls`;
/// `saved` says what differs on a saved query's page.
async fn render_files<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    (path, base, cursor): (&str, &str, Option<search_page::PageCursor>),
    (rows, result): (Vec<File>, Value),
    (key, title, controls): (&'static str, &'static str, Vec<Control>),
    saved: search_page::Saved,
) -> Result<Response, PageError> {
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
    let pager = Pager::from_conduit(base, cursor, &result);
    if pager.is_some() && base.is_empty() {
        return Err(PageError::Fallback("pager links Rust can't write"));
    }
    let logged_out = viewer.is_anonymous();
    let query = search_page::Query {
        key,
        title,
        controls,
        crumb_actions: vec![upload_crumb_action()],
        result_actions: Vec::new(),
        table: false,
        new_user: false,
        application_menu: None,
        pager,
        results: Box::new(move |resources: &mut Resources| {
            let children =
                crate::home_page::global_upload_target(resources, config, storage, logged_out);
            ObjectList {
                items,
                children,
                ..ObjectList::default()
            }
            .render(resources)
        }),
    };
    search_page::render_saved(
        state, viewer, headers, path, &ENGINE, &frame, resources, query, saved,
    )
}

/// The keys and aliases of the fields which read lists with
/// `getListFromRequest()`.
const REQUEST_LISTS: &[&str] = &[
    "authorPHIDs",
    "author",
    "authors",
    "subscriberPHIDs",
    "subscriber",
    "subscribers",
];

/// `GET /file/` with parameters: PHP builds the query from them
/// (`buildSavedQueryFromRequest()`, every field of the engine, in its
/// order), saves it and shows its results. Saves the query Rust runs like
/// PHP and returns its key; dates, names, IDs, PHIDs, subscribers, user
/// functions but `viewer()` and other orders are PHP's, before anything
/// is written.
async fn save_from_get<S: WebState>(
    state: &S,
    viewer: &WebUser,
    query: Option<&str>,
) -> Result<String, PageError> {
    let parameters = parameters_from_request(state, query).await?;
    // What Rust runs and shows like PHP, before saving.
    let saved = crate::search_form::SavedQuery {
        key: String::new(),
        parameters: parameters.clone(),
    };
    let zone = crate::hovercard::viewer_time_zone(state, viewer).await?;
    saved_params(&saved, viewer, (&zone, state.now()))?;
    save(state, &parameters).await
}

/// `buildSavedQueryFromRequest()` of the request's parameters (`query`,
/// as a query string): every field of the engine, in its order. User
/// functions but `viewer()` are PHP's.
async fn parameters_from_request<S: WebState>(
    state: &S,
    query: Option<&str>,
) -> Result<serde_json::Map<String, Value>, PageError> {
    let request = crate::search_form::RequestQuery::parse_with_lists(query, REQUEST_LISTS)?;
    let mut parameters = serde_json::Map::new();
    let mut put = |key: &str, value: Value| {
        parameters.insert(key.to_owned(), value);
    };
    put(
        "authorPHIDs",
        request
            .users(state, &["authorPHIDs", "author", "authors"], false)
            .await?,
    );
    put("explicit", request.three_state(&["explicit"]));
    put("createdStart", request.text(&["createdStart"], Value::Null));
    put("createdEnd", request.text(&["createdEnd"], Value::Null));
    put(
        "name",
        request.text(&["name"], Value::String(String::new())),
    );
    put("ids", request.list(&["ids"]));
    put("phids", request.list(&["phids"]));
    put(
        "subscriberPHIDs",
        request
            .users(
                state,
                &["subscriberPHIDs", "subscriber", "subscribers"],
                true,
            )
            .await?,
    );
    put("order", request.text(&["order"], Value::Null));
    Ok(parameters)
}

/// `saveQuery()` of a query nobody named: its key.
async fn save<S: WebState>(
    state: &S,
    parameters: &serde_json::Map<String, Value>,
) -> Result<String, PageError> {
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    crate::saved_query_store::save(
        state.database(),
        ENGINE.class,
        parameters,
        None,
        state.now(),
    )
    .await
}

/// The search form's post to `/file/` or `/file/query/<key>/`
/// (`isFormPost()` in `processSearchRequest()`): the query built from
/// the form's fields is saved, whatever Rust can run of it, and the
/// answer redirects to its results (`/file/query/<key>/#R`), which PHP
/// draws when Rust can't. Invalid CSRF tokens (PHP's exception), query
/// strings, logged-out visitors and what the fields' parsing leaves to
/// PHP are PHP's, before anything is written.
pub(crate) async fn post<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: crate::login::request::LoginRequest,
    body: &[u8],
) -> Result<Response, PageError> {
    if viewer.is_anonymous() {
        return Err(PageError::Fallback("logged out"));
    }
    viewer
        .require_application(state, super::APPLICATION)
        .await?;
    if !request.exists("__form__") {
        return Err(PageError::Fallback("requests which aren't form posts"));
    }
    if request.uri.query().is_some_and(|query| !query.is_empty()) {
        return Err(PageError::Fallback("a query string"));
    }
    // PHP's exception page for an invalid token is drawn by the list's
    // controller, with its global upload target: PHP's.
    crate::web_edit::check_form_post(state, viewer, &request).map_err(|error| match error {
        PageError::InvalidCsrf(_) => PageError::Fallback("invalid CSRF tokens"),
        other => other,
    })?;
    let body = std::str::from_utf8(body)
        .map_err(|_| PageError::Fallback("parameters which aren't UTF-8"))?;
    // The form's own inputs aren't search fields.
    let fields: String = form_urlencoded::Serializer::new(String::new())
        .extend_pairs(
            form_urlencoded::parse(body.as_bytes())
                .filter(|(key, _)| !matches!(key.as_ref(), "__csrf__" | "__form__")),
        )
        .finish();
    let parameters = parameters_from_request(state, Some(&fields)).await?;
    let key = save(state, &parameters).await?;
    Ok(request.redirect(state.config(), &format!("/file/query/{key}/#R")))
}

/// `file.search`'s parameters of a saved query, as
/// `buildQueryFromParameters()` reads it; what Rust doesn't run is PHP's.
fn saved_params(
    saved: &crate::search_form::SavedQuery,
    viewer: &WebUser,
    (zone, now): (&jiff::tz::TimeZone, i64),
) -> Result<serde_json::Map<String, Value>, PageError> {
    let empty_only = ["ids", "phids", "subscriberPHIDs"];
    let mut known = vec![
        "authorPHIDs",
        "explicit",
        "createdStart",
        "createdEnd",
        "name",
        "order",
        "limit",
    ];
    known.extend(empty_only);
    saved.only(&known)?;
    for key in empty_only {
        if !saved.list(key)?.is_empty() {
            return Err(PageError::Fallback("saved query parameters not ported"));
        }
    }
    let mut constraints = serde_json::Map::new();
    // `if ($map['createdStart'])`: a date is a constraint when
    // `parseDateTime()` reads it (in the viewer's time zone, at `now`);
    // dates Rust doesn't read like `strtotime()` (and the error of those
    // PHP can't read) are PHP's.
    for key in ["createdStart", "createdEnd"] {
        let text = saved.text(key)?;
        if text.is_empty() {
            continue;
        }
        let epoch = crate::revision_queries::parse_date_time_at(&text, zone, now)
            .ok_or(PageError::Fallback("dates Rust doesn't parse like PHP"))?;
        constraints.insert(key.to_owned(), json!(epoch));
    }
    let mut authors = Vec::new();
    for token in saved.list("authorPHIDs")? {
        if token == "viewer()" {
            authors.push(viewer.user.phid.as_str().to_owned());
        } else if crate::search_form::php_function_token(&token)
            || Phid::new(token.as_str()).phid_type() != phab_core::PhidType::USER
        {
            return Err(PageError::Fallback("functions in saved queries"));
        } else {
            authors.push(token);
        }
    }
    if !authors.is_empty() {
        constraints.insert("authorPHIDs".to_owned(), json!(authors));
    }
    if let Some(explicit) = saved.three_state("explicit")? {
        constraints.insert("explicit".to_owned(), json!(explicit));
    }
    // `withNameNgrams()`, which ignores the empty string.
    let name = saved.text("name")?;
    if !name.is_empty() {
        constraints.insert("name".to_owned(), json!(name));
    }
    let mut params = serde_json::Map::new();
    params.insert("constraints".to_owned(), Value::Object(constraints));
    match saved.order()?.as_deref() {
        None | Some("") => {}
        Some(order @ ("newest" | "oldest")) => {
            params.insert("order".to_owned(), json!(order));
        }
        Some(_) => return Err(PageError::Fallback("orders Rust doesn't run")),
    }
    params.insert("limit".to_owned(), json!(saved.page_size()));
    Ok(params)
}

/// The pager's base of a query built from the request whose parameters
/// [`search_page::request_cursor()`] doesn't write (`createdStart=7%20days%20ago`):
/// `getRequestURI()` reads them with `PhutilQueryStringParser` (`urldecode()`
/// of each value) and `PhutilURI` writes them back with `rawurlencode()`, in
/// their order, the cursors left out. `None` (PHP's) for a parameter
/// without `=` or a name which isn't plain.
fn request_base(path: &str, query: Option<&str>) -> Option<String> {
    let mut pairs = Vec::new();
    for pair in query
        .unwrap_or_default()
        .split('&')
        .filter(|pair| !pair.is_empty())
    {
        let (name, value) = pair.split_once('=')?;
        if !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
        {
            return None;
        }
        if matches!(name, "after" | "before") {
            continue;
        }
        pairs.push(format!("{name}={}", raw_url_encode(&url_decode(value))));
    }
    Some(format!("{path}?{}", pairs.join("&")))
}

/// PHP's `urldecode()`: `+` is a space, `%XX` a byte, anything else (a
/// `%` without two hex digits too) itself.
fn url_decode(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        let hex = |at: usize| {
            bytes
                .get(at)
                .and_then(|digit| (*digit as char).to_digit(16))
        };
        match byte {
            b'+' => out.push(b' '),
            b'%' => {
                if let (Some(high), Some(low)) = (hex(index + 1), hex(index + 2)) {
                    out.push(u8::try_from(high * 16 + low).unwrap_or_default());
                    index += 3;
                    continue;
                }
                out.push(byte);
            }
            _ => out.push(byte),
        }
        index += 1;
    }
    out
}

/// PHP's `rawurlencode()`: every byte but `A-Za-z0-9-_.~` as `%XX`.
fn raw_url_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(bytes.len());
    for byte in bytes {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(*byte));
        } else {
            out.push('%');
            out.push(char::from(HEX[usize::from(byte >> 4)]));
            out.push(char::from(HEX[usize::from(byte & 15)]));
        }
    }
    out
}

/// `/file/query/<key>/` of a query somebody saved without naming it,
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
        let (cursor, base) = search_page::request_cursor(path, query)?;
        let base = if base.is_empty() {
            request_base(path, query).unwrap_or_default()
        } else {
            base
        };
        (cursor, base)
    } else {
        search_page::PageCursor::parse_on(path, (!is_default).then_some(key), query)?
    };
    let name = ENGINE.check_saved(state, viewer, Some(key)).await?;
    let saved = crate::search_form::SavedQuery::load_any(state, ENGINE.class, key).await?;
    let zone = crate::hovercard::viewer_time_zone(state, viewer).await?;
    let params = saved_params(&saved, viewer, (&zone, state.now()))?;
    let errors =
        search_page::invalid_cursor(state, cursor, ("file", "file"), "PhabricatorFileQuery")
            .await?;
    let (rows, result) = if errors.is_empty() {
        load_with(state, viewer, params, cursor).await?
    } else {
        (Vec::new(), Value::Null)
    };
    let mut controls = saved_controls(state, viewer, &saved).await?;
    // `$user->isLoggedIn()`: visitors get no "Save Query".
    if let Some(last) = controls.last_mut()
        && !viewer.is_anonymous()
    {
        *last = crate::search_form::save_query_button(key);
    }
    render_files(
        state,
        viewer,
        headers,
        (path, &base, cursor),
        (rows, result),
        ("advanced", "Advanced Search", controls),
        search_page::Saved {
            key: Some(key.to_owned()),
            name,
            from_request,
            query_errors: errors,
            ..search_page::Saved::default()
        },
    )
    .await
}

/// The search form of a saved query: the engine's fields with its values.
async fn saved_controls<S: WebState>(
    state: &S,
    viewer: &WebUser,
    saved: &crate::search_form::SavedQuery,
) -> Result<Vec<Control>, PageError> {
    let mut controls = controls(viewer, "");
    for control in &mut controls {
        match control {
            Control::Tokenizer { name, tokens, .. } => {
                *tokens =
                    crate::search_form::user_tokens(state, viewer, &saved.list(name)?).await?;
            }
            Control::Text { name, value, .. } => {
                *value = match name.as_str() {
                    // `null` renders no value.
                    "createdStart" | "createdEnd" => match saved.parameters.get(name.as_str()) {
                        Some(Value::String(text)) => Some(text.clone()),
                        _ => None,
                    },
                    other => Some(saved.text(other)?),
                };
            }
            Control::Select { name, value, .. } => {
                *value = if name == "order" {
                    saved.order()?
                } else {
                    Some(match saved.three_state(name)? {
                        None => String::new(),
                        Some(true) => "true".to_owned(),
                        Some(false) => "false".to_owned(),
                    })
                };
            }
            _ => {}
        }
    }
    Ok(controls)
}

/// `/file/query/advanced/`: the form alone (`$run_query` is false), of the
/// query `?query=` names, or of the empty query, which PHP saves first.
/// The advanced search of builtin and named queries is PHP's.
async fn render_advanced<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    query: Option<&str>,
) -> Result<Response, PageError> {
    let edited = crate::search_form::edited_key(query)?;
    let key = match edited {
        Some(key) if ENGINE.builtin(Some(&key)).is_some() => {
            return Err(PageError::Fallback(
                "the advanced search of a builtin query",
            ));
        }
        Some(key) => {
            if ENGINE
                .check_saved(state, viewer, Some(&key))
                .await?
                .is_some()
            {
                return Err(PageError::Fallback("the advanced search of a named query"));
            }
            key
        }
        None => {
            ENGINE.check_saved(state, viewer, None).await?;
            save(state, &parameters_from_request(state, None).await?).await?
        }
    };
    let saved = crate::search_form::SavedQuery::load_any(state, ENGINE.class, &key).await?;
    let mut controls = saved_controls(state, viewer, &saved).await?;
    // The form's button is "Search" alone.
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
        crumb_actions: vec![upload_crumb_action()],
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
        "/file/query/advanced/",
        &ENGINE,
        &frame,
        Resources::new(0),
        query,
        search_page::Saved {
            advanced: true,
            ..search_page::Saved::default()
        },
    )
}

/// The list's "Upload File" crumb action (`buildApplicationCrumbs()`).
fn upload_crumb_action() -> CrumbAction {
    CrumbAction {
        name: "Upload File".to_owned(),
        href: "/file/upload/".to_owned(),
        icon: Some("fa-upload".to_owned()),
        workflow: false,
        disabled: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_bases_are_written_as_phutil_uri_writes_them() {
        assert_eq!(
            request_base("/file/", Some("createdStart=7%20days%20ago&after=12")).as_deref(),
            Some("/file/?createdStart=7%20days%20ago")
        );
        // `+` is a space; `~` stays; a lone `%` and a bad escape are
        // themselves; non-ASCII bytes stay bytes.
        assert_eq!(
            request_base("/file/", Some("name=a+b~c&x=%zz%&y=%C3%A9&order=oldest")).as_deref(),
            Some("/file/?name=a%20b~c&x=%25zz%25&y=%C3%A9&order=oldest")
        );
        assert_eq!(request_base("/file/", Some("before=3&name")), None);
        assert_eq!(request_base("/file/", Some("authors%5B%5D=x")), None);
    }
}
