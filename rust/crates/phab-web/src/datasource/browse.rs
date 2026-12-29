//! `/typeahead/browse/<class>/` of the people datasources
//! (`PhabricatorTypeaheadModularDatasourceController` in browse mode): the
//! "Browse Users" dialog of the user tokenizers (a revision's author,
//! project members, Herald's user fields, custom policies' users), and
//! the dialogs of the search forms' user and owner fields with their
//! functions (`viewer()`, `members()`, `anyone()`, `none()`), the results
//! their search box loads (`format=html`) and the token the dialog
//! selects (`select`), byte for byte as PHP's `AphrontAjaxResponse` sends
//! them.
//!
//! PHP keeps (421): other datasources, pages past the first (`offset`) and more
//! results than a page (the "More Results" link), requests which
//! aren't Ajax (the dialog as a page), Quicksand, datasource parameters,
//! typed functions, and what the class endpoint leaves to PHP (users who
//! are away, names PHP might lowercase differently).

use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::Response;
use serde_json::{Value, json};

use super::{
    ANY_OWNER, APPLICATIONS, Item, LIMIT, NO_OWNER, OWNERS, PEOPLE, PEOPLE_FUNCTIONS, Phase, Run,
    Source, Transform, VIEWER, check_case,
};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::login::request::LoginRequest;
use crate::phui::views::Icon;
use crate::phui::{A, Attrs, Resources, div, javelin_tag, phutil_tag};
use crate::state::WebState;

/// A datasource Rust browses: its class, `getBrowseTitle()`,
/// `getPlaceholderText()`, and whether `getAllDatasourceFunctions()` has
/// any (the dialog's footer links to their reference).
struct Browsed {
    class: &'static str,
    title: &'static str,
    placeholder: &'static str,
    functions: bool,
}

/// The people datasources: users, and the functions of the search forms'
/// user and owner fields (each has `viewer()` or its own function, which
/// the People application the dialog requires gives).
const BROWSED: [Browsed; 6] = [
    Browsed {
        class: PEOPLE,
        title: "Browse Users",
        placeholder: "Type a username...",
        functions: false,
    },
    Browsed {
        class: PEOPLE_FUNCTIONS,
        title: "Browse Users",
        placeholder: "Type a username or function...",
        functions: true,
    },
    Browsed {
        class: OWNERS,
        title: "Browse Owners",
        placeholder: "Type a username or function...",
        functions: true,
    },
    Browsed {
        class: VIEWER,
        title: "Browse Viewer",
        placeholder: "Type viewer()...",
        functions: true,
    },
    Browsed {
        class: ANY_OWNER,
        title: "Browse Any Owner",
        placeholder: "Type \"anyone()\"...",
        functions: true,
    },
    Browsed {
        class: NO_OWNER,
        title: "Browse No Owner",
        placeholder: "Type \"none\"...",
        functions: true,
    },
];

/// `setIsBrowse(true)`, which composites hand to their children: users
/// with their handles.
fn browsing(source: Source) -> Source {
    match source {
        Source::People { .. } => Source::People { browse: true },
        Source::Composite {
            transform,
            application,
            children,
        } => Source::Composite {
            transform,
            application,
            children: children.into_iter().map(browsing).collect(),
        },
        other => other,
    }
}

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

    /// The raw query: `nonempty($request->getStr('raw'), $query)`; a
    /// selection reads its query only. Functions and names PHP might
    /// lowercase differently are PHP's.
    fn raw(&self, parameters: &HashMap<String, String>) -> Result<Option<String>, PageError> {
        let raw = if self.select.is_some() {
            self.query
                .clone()
                .filter(|raw| !raw.is_empty() && raw != "0")
        } else {
            parameters
                .get("raw")
                .filter(|raw| !raw.is_empty() && *raw != "0")
                .cloned()
                .or_else(|| self.query.clone())
        };
        if raw.as_deref().is_some_and(|raw| raw.contains('(')) {
            return Err(PageError::Fallback("a typeahead function"));
        }
        if let Some(raw) = &raw {
            check_case(raw)?;
        }
        Ok(raw)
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
    let shown = BROWSED
        .iter()
        .find(|shown| shown.class == class)
        .ok_or(PageError::Fallback("a datasource Rust doesn't browse"))?;
    let source = Source::for_class(shown.class, &serde_json::Map::new())
        .map(browsing)
        .ok_or(PageError::Fallback("a datasource Rust doesn't browse"))?;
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
    let raw = asked.raw(&parameters)?;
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

    let mut results = load(&run, source).await?;

    let login_request = LoginRequest::new(method, uri.clone(), request.clone(), &body);
    if let Some(phid) = &asked.select {
        // The token of the user the dialog selected, in wire format.
        let token = results
            .iter()
            .find(|item| item.phid == *phid)
            // Outside the page of results the selection's query loads
            // (`viewer()` for a visitor, a user the query doesn't find):
            // PHP's 404.
            .ok_or(PageError::NotFound)?;
        let resources =
            crate::workflow::payload_resources(&*state, &viewer, &login_request).await?;
        return crate::workflow::payload_in(
            &*state,
            &login_request,
            &resources,
            json!({"key": token.phid, "token": token.wire_format()}),
        );
    }

    let is_html = parameters.get("format").map(String::as_str) == Some("html");
    let mut resources =
        crate::workflow::payload_resources(&*state, &viewer, &login_request).await?;
    // More than a page: the first, then the "More Results" link.
    let more = if results.len() > LIMIT {
        results.truncate(LIMIT);
        Some(more_link(&uri, &parameters, &asked)?)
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
    let mut markup = results_markup(&mut resources, &results, &asked, &exclude)?;
    markup.push_str(more.as_deref().unwrap_or_default());
    if is_html {
        return crate::workflow::payload_in(
            &*state,
            &login_request,
            &resources,
            json!({ "markup": markup }),
        );
    }

    let (browser, frame_id) = browser(&mut resources, &uri, &markup, shown.placeholder);
    let html = dialog(
        &mut resources,
        (&viewer.csrf_token, uri.path()),
        shown,
        &browser,
        &frame_id,
    );
    crate::workflow::dialog_html(&*state, &login_request, &resources, &html)
}

/// The search box and the frame of results, with the behaviors which tie
/// them; and the frame's ID.
fn browser(
    resources: &mut Resources,
    uri: &Uri,
    markup: &str,
    placeholder: &str,
) -> (String, String) {
    resources.require("typeahead-browse-css");
    resources.init_behavior("typeahead-browse");
    let input_id = resources.unique_id();
    let frame_id = resources.unique_id();
    resources.init_behavior_with(
        "typeahead-search",
        json!({
            "inputID": input_id,
            "frameID": frame_id,
            "uri": request_uri(uri),
        }),
    );
    let search = phutil_tag(
        "input",
        &Attrs::new()
            .with("type", "text")
            .with("id", &input_id)
            .with("class", "typeahead-browse-input")
            .with("autocomplete", "off")
            .with("placeholder", placeholder),
        None,
    );
    let frame = phutil_tag(
        "div",
        &Attrs::new()
            .with("class", "typeahead-browse-frame")
            .with("id", &frame_id),
        Some(markup),
    );
    let browser = format!("{}{frame}", div("typeahead-browse-header", &search));
    (browser, frame_id)
}

/// The results of the runtime composite of the source, browsing, with the
/// controller's limit (one more than a page) and no offset.
async fn load<S: WebState>(run: &Run<'_, S>, source: Source) -> Result<Vec<Item>, PageError> {
    let runtime = Source::Composite {
        transform: Transform::None,
        application: None,
        children: vec![source],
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
    Ok(results)
}

/// The results of the frame: each with its "Select" button, disabled for
/// the excluded PHIDs.
fn results_markup(
    resources: &mut Resources,
    results: &[Item],
    asked: &Asked,
    exclude: &[&str],
) -> Result<String, PageError> {
    let mut markup = String::new();
    for item in results {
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
                    exclude.contains(&item.phid.as_str()).then_some("disabled"),
                ),
            Some("Select"),
        );
        let information = result_html(resources, item, &button)?;
        markup.push_str(&div("typeahead-browse-item grouped", &information));
    }
    Ok(markup)
}

/// The "More Results" link of a first page: the request's URI with the
/// next offset, the HTML format, `q` and `raw` (`replaceQueryParam()`,
/// appended in this order to a URI without a query string). Requests with
/// a query string, whose parameters PHP replaces in place, and queries
/// `PhutilURI` would encode are PHP's.
fn more_link(
    uri: &Uri,
    parameters: &HashMap<String, String>,
    asked: &Asked,
) -> Result<String, PageError> {
    if uri.query().is_some() {
        return Err(PageError::Fallback(
            "more typeahead browse results than a page",
        ));
    }
    // `nonempty($request->getStr('raw'), $query)`.
    let raw = parameters
        .get("raw")
        .filter(|raw| !raw.is_empty() && *raw != "0")
        .or(asked.query.as_ref());
    let mut href = format!("{}?offset={LIMIT}&format=html", uri.path());
    for (name, value) in [("q", asked.query.as_ref()), ("raw", raw)] {
        let Some(value) = value else { continue };
        if !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
        {
            return Err(PageError::Fallback(
                "more typeahead browse results than a page",
            ));
        }
        // Writing to a `String` doesn't fail.
        let _ = write!(href, "&{name}={value}");
    }
    Ok(phutil_tag(
        "a",
        &Attrs::new()
            .with("href", href.as_str())
            .with("class", "typeahead-browse-more")
            .with("data-sigil", "typeahead-browse-more")
            .with("data-mustcapture", "1"),
        Some("More Results"),
    ))
}

/// `getRequestURI()`: the path and the query string.
fn request_uri(uri: &Uri) -> String {
    uri.path_and_query()
        .map_or_else(|| uri.path().to_owned(), ToString::to_string)
}

/// `renderBrowseResult()`: the button, the name, then the icon and the
/// attributes (the handle's subtitle, a star for administrators), after
/// the closed text.
fn result_html(resources: &mut Resources, item: &Item, button: &str) -> Result<String, PageError> {
    let separator = " \u{b7} ";
    let mut classes = vec!["phabricator-main-search-typeahead-result"];
    let name = div(
        "result-name",
        &escape(item.display_name.as_deref().unwrap_or(&item.name)),
    );
    // `phutil_implode_html()` renders the attributes before the icon.
    let attributes = if let Some(attributes) = &item.attributes {
        attributes
            .iter()
            .map(|attribute| escape(attribute))
            .collect()
    } else if let Some(subtitle) = &item.subtitle {
        let mut attributes = vec![escape(subtitle)];
        if item.admin {
            let star = Icon::new("fa-star").render(resources);
            attributes.push(format!("{star} Administrator"));
        }
        attributes
    } else {
        return Err(PageError::Fallback(
            "browse results Rust has no attributes of",
        ));
    };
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
/// "Close" button in a form posting to the request's path, the footer
/// (`addFooter()` of the source's function help: the link to the
/// reference of its functions, empty for users) and the resize handle.
fn dialog(
    resources: &mut Resources,
    (csrf_token, path): (&str, &str),
    shown: &Browsed,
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
    let help = if shown.functions {
        let book = Icon::new("fa-book").render(resources);
        let link = phutil_tag(
            "a",
            &Attrs::new()
                .with("href", format!("/typeahead/help/{}/", shown.class))
                .with("target", "_blank"),
            Some("Reference: Advanced Functions"),
        );
        format!("{book} {link}")
    } else {
        String::new()
    };
    let header = crate::phui::views::Header::new(shown.title).render(resources);
    let resize = javelin_tag(
        resources,
        "div",
        Attrs::new()
            .with("class", "aphront-dialog-resize")
            .with("sigil", "jx-dialog-resize")
            .with(
                "meta",
                A::Meta(json!({ "resizeX": true, "resizeY": frame_id })),
            ),
        None,
    );
    let content = format!(
        "{}{}{}",
        div("aphront-dialog-head", &header),
        div("aphront-dialog-body grouped", browser),
        div(
            "aphront-dialog-tail grouped",
            &format!("{buttons}{}{resize}", div("aphront-dialog-foot", &help))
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
