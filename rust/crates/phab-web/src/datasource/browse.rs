//! `/typeahead/browse/<class>/` of `PhabricatorPeopleDatasource`
//! (`PhabricatorTypeaheadModularDatasourceController` in browse mode): the
//! "Browse Users" dialog of the user tokenizers (a revision's author,
//! project members, Herald's user fields, custom policies' users), the
//! results its search box loads (`format=html`) and the token of a user
//! the dialog selects (`select`), byte for byte as PHP's
//! `AphrontAjaxResponse` sends them.
//!
//! PHP keeps (421): other datasources (their functions and composites
//! browse their own way), pages past the first (`offset`), requests which
//! aren't Ajax (the dialog as a page), Quicksand, datasource parameters,
//! typed functions, and what the class endpoint leaves to PHP (users who
//! are away, names PHP might lowercase differently).

use std::collections::HashMap;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::Response;
use serde_json::{Value, json};

use super::{APPLICATIONS, Item, LIMIT, PEOPLE, Phase, Run, Source, Transform, check_case};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::login::request::LoginRequest;
use crate::phui::views::Icon;
use crate::phui::{A, Attrs, Resources, div, javelin_tag, phutil_tag};
use crate::state::WebState;

/// `$hard_limit` of the controller.
const HARD_LIMIT: usize = 1000;

/// `PhabricatorPeopleDatasource::getBrowseTitle()`.
const TITLE: &str = "Browse Users";
/// `PhabricatorPeopleDatasource::getPlaceholderText()`.
const PLACEHOLDER: &str = "Type a username...";

/// What the request asks: the query, its offset (`null` without one, as
/// `getInt()` gives it), and the user a selection names.
struct Asked {
    query: Option<String>,
    offset: Option<i64>,
    select: Option<String>,
}

impl Asked {
    /// `getStr('q')` and `getInt('offset')`, or the `select` JSON's.
    fn read(parameters: &HashMap<String, String>) -> Result<Self, PageError> {
        let unusual = || PageError::Fallback("an unusual typeahead selection");
        if let Some(select) = parameters.get("select").filter(|text| !text.is_empty()) {
            let Ok(Value::Object(select)) = serde_json::from_str::<Value>(select) else {
                return Err(unusual());
            };
            let query = match select.get("q") {
                None | Some(Value::Null) => None,
                Some(Value::String(text)) => Some(text.clone()),
                Some(_) => return Err(unusual()),
            };
            let offset = match select.get("offset") {
                None | Some(Value::Null) => None,
                Some(Value::Number(number)) => Some(number.as_i64().ok_or_else(unusual)?),
                Some(_) => return Err(unusual()),
            };
            let Some(Value::String(phid)) = select.get("phid") else {
                return Err(unusual());
            };
            return Ok(Self {
                query,
                offset,
                select: Some(phid.clone()),
            });
        }
        let offset = match parameters.get("offset") {
            None => None,
            // `getInt()` of digits; others are PHP's `intval()`.
            Some(text) if !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit()) => {
                Some(text.parse().map_err(|_| unusual())?)
            }
            Some(_) => return Err(PageError::Fallback("an unusual typeahead offset")),
        };
        Ok(Self {
            query: parameters.get("q").cloned(),
            offset,
            select: None,
        })
    }
}

/// `GET` or `POST /typeahead/browse/<class>/`.
#[expect(
    clippy::too_many_arguments,
    reason = "an axum handler: one extractor per part of the request"
)]
pub(crate) async fn browse<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicPostViewer(viewer): crate::viewer::PublicPostViewer,
    Path(class): Path<String>,
    RawQuery(query): RawQuery,
    method: Method,
    uri: Uri,
    request: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    if class != PEOPLE {
        return Err(PageError::Fallback("a datasource Rust doesn't browse"));
    }
    let parameters = super::parameters(query.as_deref(), &body);
    let present = |name: &str| parameters.contains_key(name);
    if !present("__ajax__") || present("__quicksand__") {
        return Err(PageError::Fallback("a typeahead browse page"));
    }
    if parameters
        .get("parameters")
        .is_some_and(|text| !text.is_empty())
    {
        return Err(PageError::Fallback("unusual typeahead parameters"));
    }
    let asked = Asked::read(&parameters)?;
    // Later pages, which "More Results" asks.
    if asked.offset.is_some_and(|offset| offset != 0) {
        return Err(PageError::Fallback("typeahead browse pages past the first"));
    }
    // `nonempty($request->getStr('raw'), $query)`; a selection reads its
    // query only.
    let raw = if asked.select.is_some() {
        asked.query.clone().filter(|raw| !raw.is_empty() && raw != "0")
    } else {
        parameters
            .get("raw")
            .filter(|raw| !raw.is_empty() && *raw != "0")
            .cloned()
            .or_else(|| asked.query.clone())
    };
    if raw.as_deref().is_some_and(|raw| raw.contains('(')) {
        return Err(PageError::Fallback("a typeahead function"));
    }
    if let Some(raw) = &raw {
        check_case(raw)?;
    }
    viewer
        .require_application(&*state, "PhabricatorTypeaheadApplication")
        .await?;
    let visible = viewer.can_see_applications(&*state, &APPLICATIONS).await?;
    let applications: HashMap<&'static str, bool> = APPLICATIONS.into_iter().zip(visible).collect();
    if !applications
        .get("PhabricatorPeopleApplication")
        .copied()
        .unwrap_or(false)
    {
        return Err(PageError::Fallback("a datasource the viewer can't use"));
    }
    let run = Run {
        state: state.as_ref(),
        viewer: &viewer,
        raw,
        applications,
    };

    // The runtime composite of the source, browsing, with the controller's
    // limit and no offset.
    let runtime = Source::Composite {
        transform: Transform::None,
        application: None,
        children: vec![Source::People { browse: true }],
    };
    let limit = LIMIT + 1;
    let mut phases = Vec::new();
    let has_raw = run.raw.as_deref().is_some_and(|raw| !raw.is_empty());
    if has_raw {
        phases.push(Phase::Prefix);
    }
    phases.push(Phase::Content);
    let prefix = has_raw.then(|| run.prefix_query());
    let mut results: Vec<Item> = Vec::new();
    for phase in phases {
        let phase_limit = limit - results.len();
        results.extend(
            run.load(&runtime, phase, phase_limit, limit, prefix.as_deref())
                .await?,
        );
        if results.len() >= limit {
            break;
        }
    }

    let login_request = LoginRequest::new(method, uri.clone(), request.clone(), &body);
    if let Some(phid) = &asked.select {
        // The token of the user the dialog selected, in wire format.
        let token = results
            .iter()
            .find(|item| item.phid == *phid)
            .ok_or(PageError::Fallback("a selection outside the results"))?;
        let resources = crate::workflow::payload_resources(&*state, &viewer, &login_request).await?;
        return crate::workflow::payload_in(
            &*state,
            &login_request,
            &resources,
            json!({"key": token.phid, "token": token.wire_format()}),
        );
    }

    let is_html = parameters.get("format").map(String::as_str) == Some("html");
    let mut resources = crate::workflow::payload_resources(&*state, &viewer, &login_request).await?;
    let next = if results.len() > LIMIT {
        results.truncate(LIMIT);
        Some(next_link(
            &mut resources,
            &uri,
            asked.query.as_deref(),
            run.raw.as_deref(),
        )?)
    } else {
        None
    };
    let exclude: Vec<&str> = parameters
        .get("exclude")
        .map(|list| {
            list.split(',')
                .map(str::trim)
                .filter(|item| !item.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let mut markup = String::new();
    for item in &results {
        let value = json!({
            "offset": asked.offset,
            "q": asked.query,
            "phid": item.phid,
        });
        let button = phutil_tag(
            "button",
            &Attrs::new()
                .with("class", "small grey")
                .with("name", "select")
                .with("value", phab_conduit::json::encode(&value))
                .with(
                    "disabled",
                    exclude
                        .contains(&item.phid.as_str())
                        .then_some("disabled"),
                ),
            Some("Select"),
        );
        let information = result_html(&mut resources, item, &button)?;
        markup.push_str(&div("typeahead-browse-item grouped", &information));
    }
    if let Some(next) = next {
        markup.push_str(&next);
    }
    if is_html {
        return crate::workflow::payload_in(
            &*state,
            &login_request,
            &resources,
            json!({ "markup": markup }),
        );
    }

    resources.require("typeahead-browse-css");
    resources.init_behavior("typeahead-browse");
    let input_id = resources.unique_id();
    let frame_id = resources.unique_id();
    resources.init_behavior_with(
        "typeahead-search",
        json!({
            "inputID": input_id,
            "frameID": frame_id,
            "uri": request_uri(&uri),
        }),
    );
    let search = phutil_tag(
        "input",
        &Attrs::new()
            .with("type", "text")
            .with("id", &input_id)
            .with("class", "typeahead-browse-input")
            .with("autocomplete", "off")
            .with("placeholder", PLACEHOLDER),
        None,
    );
    let frame = phutil_tag(
        "div",
        &Attrs::new()
            .with("class", "typeahead-browse-frame")
            .with("id", &frame_id),
        Some(&markup),
    );
    let browser = format!("{}{frame}", div("typeahead-browse-header", &search));
    let html = dialog(&mut resources, &viewer.csrf_token, uri.path(), &browser, &frame_id);
    crate::workflow::dialog_html(&*state, &login_request, &resources, &html)
}

/// `getRequestURI()`: the path and the query string.
fn request_uri(uri: &Uri) -> String {
    uri.path_and_query()
        .map_or_else(|| uri.path().to_owned(), ToString::to_string)
}

/// The "More Results" link of a full page: the request's URI with
/// `offset` and `format=html`, the query and the raw query
/// (`replaceQueryParam()`, which appends parameters the URI lacks). A
/// request URI with a query string of its own is PHP's.
fn next_link(
    resources: &mut Resources,
    uri: &Uri,
    query: Option<&str>,
    raw: Option<&str>,
) -> Result<String, PageError> {
    if uri.query().is_some_and(|query| !query.is_empty()) {
        return Err(PageError::Fallback(
            "a full typeahead browse page with a query string",
        ));
    }
    // A page of 100 from offset 0: the next page is within the hard limit.
    debug_assert!(2 * LIMIT < HARD_LIMIT);
    let mut pairs = vec![
        ("offset".to_owned(), LIMIT.to_string()),
        ("format".to_owned(), "html".to_owned()),
    ];
    if let Some(query) = query {
        pairs.push(("q".to_owned(), query.to_owned()));
    }
    if let Some(raw) = raw {
        pairs.push(("raw".to_owned(), raw.to_owned()));
    }
    let query_string: String = form_urlencoded::Serializer::new(String::new())
        .extend_pairs(pairs)
        .finish();
    // `phutil_build_http_querystring()` encodes spaces as `%20`.
    let href = format!("{}?{}", uri.path(), query_string.replace('+', "%20"));
    Ok(javelin_tag(
        resources,
        "a",
        Attrs::new()
            .with("href", href)
            .with("class", "typeahead-browse-more")
            .with("sigil", "typeahead-browse-more")
            .with("mustcapture", true),
        Some("More Results"),
    ))
}

/// `renderBrowseResult()`: the button, the name, then the icon and the
/// attributes (the handle's subtitle, a star for administrators), after
/// the closed text.
fn result_html(
    resources: &mut Resources,
    item: &Item,
    button: &str,
) -> Result<String, PageError> {
    let separator = " \u{b7} ";
    let mut classes = vec!["phabricator-main-search-typeahead-result"];
    let name = div(
        "result-name",
        &escape(item.display_name.as_deref().unwrap_or(&item.name)),
    );
    // `phutil_implode_html()` renders the attributes before the icon.
    let mut attributes = vec![escape(item.subtitle.as_deref().unwrap_or(""))];
    if item.admin {
        let star = Icon::new("fa-star").render(resources);
        attributes.push(format!("{star} Administrator"));
    }
    let icon_name = match &item.icon {
        Some(Value::String(icon)) if !icon.is_empty() => icon.clone(),
        _ => return Err(PageError::Fallback("browse results without an icon")),
    };
    let icon = Icon::new(icon_name).render(resources);
    let mut type_html = format!("{icon} {}", attributes.join(separator));
    if let Some(closed) = item.closed {
        classes.push("result-closed");
        type_html = format!("{}{separator}{type_html}", escape(closed));
    }
    let type_html = div("result-type", &type_html);
    let mut style = String::new();
    if let Some(image) = &item.image_uri {
        style = format!("background-image: url({image});");
        classes.push("has-image");
    }
    Ok(phutil_tag(
        "div",
        &Attrs::new()
            .with("class", classes.join(" "))
            .with("style", style),
        Some(&format!("{button}{name}{type_html}")),
    ))
}

/// The dialog (`newDialog()`, `WIDTH_FORM`, rendered as a `div`, standalone
/// for a workflow request, resizable): the browser in its body, the
/// "Close" button in a form posting to the request's path, an empty
/// footer (`addFooter()` of the source's function help, which users
/// don't have) and the resize handle.
fn dialog(
    resources: &mut Resources,
    csrf_token: &str,
    path: &str,
    browser: &str,
    frame_id: &str,
) -> String {
    resources.require("aphront-dialog-view-css");
    let cancel = javelin_tag(
        resources,
        "a",
        Attrs::new()
            .with("href", "/")
            .with("class", "button button-grey")
            .with("name", "__cancel__")
            .with("sigil", "jx-workflow-button")
            .with("meta", A::Meta(json!([]))),
        Some("Close"),
    );
    let dialog_input = phutil_tag(
        "input",
        &Attrs::new()
            .with("type", "hidden")
            .with("name", "__dialog__")
            .with("value", "1"),
        None,
    );
    let buttons = crate::phui::page::form(
        resources,
        csrf_token,
        Attrs::new().with("action", path).with("method", "POST"),
        &format!("{dialog_input}{cancel}"),
    );
    let header = crate::phui::views::Header::new(TITLE).render(resources);
    let resize = javelin_tag(
        resources,
        "div",
        Attrs::new()
            .with("class", "aphront-dialog-resize")
            .with("sigil", "jx-dialog-resize")
            .with("meta", A::Meta(json!({ "resizeX": true, "resizeY": frame_id }))),
        None,
    );
    let content = format!(
        "{}{}{}",
        div("aphront-dialog-head", &header),
        div("aphront-dialog-body grouped", browser),
        div(
            "aphront-dialog-tail grouped",
            &format!("{buttons}{}{resize}", div("aphront-dialog-foot", ""))
        )
    );
    javelin_tag(
        resources,
        "div",
        Attrs::new()
            .with(
                "class",
                "aphront-dialog-view  aphront-dialog-view-width-form \
                 aphront-dialog-view-standalone",
            )
            .with("role", "dialog")
            .with("sigil", "jx-dialog"),
        Some(&content),
    )
}
