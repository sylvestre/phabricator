//! `/file/document/<engineKey>/<phid>/` (`PhabricatorFileDocumentController`
//! with `PhabricatorFileDocumentRenderingEngine`): a file rendered by one
//! document engine, as the Ajax answer PHP's file page loads when the
//! viewer picks "View as ...", or as a standalone page.
//!
//! The Ajax answers render every engine Rust renders, as Diffusion's
//! `document/` does ([`render_response()`], with the `highlight`
//! setting), and PHP's errors. The standalone page renders `hexdump`,
//! `void` and `image`, and `source`: Rust's modern page shows the text
//! without PHP's Pygments highlighting, the Phabricator style highlights
//! it as PHP does (`PhabricatorSourceCodeView`). Unknown engines and
//! engines which can't render the file show PHP's error on the page.
//!
//! Left to PHP (`421`): on the standalone page the other engines and the
//! `encode` and `highlight` settings; everywhere text which is not UTF-8
//! (PHP guesses its encoding), the `encode` setting, files the viewer
//! can't see (PHP's policy page), Quicksand requests and storage Rust
//! can't read.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::{IntoResponse, Response};
use phab_app_files::storage::{ENGINE_BLOB, ENGINE_CHUNKS, Storage};
use phab_app_files::{self as files, File};
use phab_core::Phid;
use serde_json::json;

use super::APPLICATION;
use crate::datasource;
use crate::diff_html::escape;
use crate::error::PageError;
use crate::harbormaster::{Scope, method_error};
use crate::state::WebState;
use crate::style::Style;
use crate::system::{Body, Link, PageBuilder, Section};
use crate::viewer::WebUser;

/// `PhabricatorDocumentRef::getSnippet()`: how much of the file tells
/// whether it is text.
const SNIPPET_LENGTH: usize = 1024 * 1024;

/// `DifferentialChangesetParser::HIGHLIGHT_BYTE_LIMIT`.
const HIGHLIGHT_LIMIT: u64 = 262_144;

/// The document engines (`PhabricatorDocumentEngine::getAllEngines()`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Engine {
    Source,
    Hexdump,
    Void,
    Image,
    Jupyter,
    /// An engine Rust doesn't render.
    Other,
}

impl Engine {
    fn from_key(key: &str) -> Option<Self> {
        match key {
            "source" => Some(Self::Source),
            "hexdump" => Some(Self::Hexdump),
            "void" => Some(Self::Void),
            "image" => Some(Self::Image),
            "jupyter" => Some(Self::Jupyter),
            "json" | "remarkup" | "pdf" | "audio" | "video" => Some(Self::Other),
            _ => None,
        }
    }

    /// `getByteLengthLimit()`.
    fn byte_limit(self) -> Option<u64> {
        match self {
            Self::Hexdump => Some(1024 * 1024),
            Self::Image => Some(1024 * 1024 * 64),
            Self::Void => None,
            Self::Source | Self::Jupyter | Self::Other => Some(1024 * 1024 * 8),
        }
    }

    /// `canRenderPartialDocument()`.
    fn can_render_partial(self) -> bool {
        self == Self::Hexdump
    }
}

/// `newMessage()`.
fn message(text: &str) -> String {
    format!(
        "<div class=\"document-engine-error\">{}</div>",
        escape(text)
    )
}

/// `sprintf('%- Ns', ...)`: left-justified, padded with spaces.
fn pad(text: &str, width: usize) -> String {
    format!("{text:<width$}")
}

/// `PhabricatorHexdumpDocumentEngine::newDocumentContent()` of `data`,
/// already cut to the limit.
pub(super) fn hexdump(data: &[u8]) -> String {
    let hex = |bytes: &[u8]| {
        bytes
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<Vec<_>>()
            .join(" ")
    };
    let mut lines = Vec::new();
    for (index, line) in data.chunks(16).enumerate() {
        let (first, second) = line.split_at(line.len().min(8));
        let printable: String = line
            .iter()
            .map(|byte| {
                if *byte < 0x20 || *byte >= 0x7f {
                    '.'
                } else {
                    char::from(*byte)
                }
            })
            .collect();
        lines.push(format!(
            "{:08x}  {}  {}  {}",
            index * 16,
            pad(&hex(first), 23),
            pad(&hex(second), 23),
            pad(&printable, 16)
        ));
    }
    format!(
        "<div class=\"document-engine-hexdump PhabricatorMonospaced\">{}</div>",
        escape(&lines.join("\n"))
    )
}

/// What the request asks for.
struct Request {
    ajax: bool,
    quicksand: bool,
    configured: bool,
    parameters: std::collections::HashMap<String, String>,
}

fn read_request(query: Option<&str>, body: &[u8]) -> Request {
    let parameters = datasource::parameters(query, body);
    let present = |name: &str| parameters.contains_key(name);
    let nonempty = |name: &str| parameters.get(name).is_some_and(|value| !value.is_empty());
    Request {
        ajax: present("__ajax__"),
        quicksand: present("__quicksand__"),
        configured: nonempty("encode") || nonempty("highlight"),
        parameters,
    }
}

/// The Ajax answer of `/file/document/`: [`render_response()`] with
/// `PhabricatorFileDocumentRenderingEngine`'s URIs, no blame URI and no
/// symbols, or PHP's error for a file which doesn't exist.
async fn ajax_answer<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    (file, phid, key): (Option<&File>, &str, &str),
    parameters: &std::collections::HashMap<String, String>,
) -> Result<Response, PageError> {
    let block = crate::hovercard::metadata_block(parameters.get("__metablock__"))?;
    let mut resources = crate::phui::Resources::new(block);
    let markup = match file {
        None => super::engines::error_markup(
            &mut resources,
            &format!("This file (\"{phid}\") does not exist or could not be loaded."),
        ),
        Some(file) => {
            let (engine_uri, view_uri) = super::engines::RenderingEngine::file_uris(file);
            let rendering = super::engines::RenderingEngine {
                engine_uri: &engine_uri,
                view_uri: &view_uri,
                blame_uri: None,
                blame: parameters.get("blame").map(String::as_str) != Some("off"),
                encode: parameters.get("encode").cloned(),
                highlight: parameters.get("highlight").cloned(),
                symbols: json!([]),
            };
            render_response(state, viewer, (file, key), &rendering, &mut resources).await?
        }
    };
    let map =
        crate::celerity::load().ok_or(PageError::Fallback("a Celerity map Rust can't read"))?;
    let answer = resources
        .ajax_answer(&map, state.config(), "default", json!({"markup": markup}))
        .ok_or(PageError::Fallback(
            "resources missing from the Celerity map",
        ))?;
    let body = format!(
        "for (;;);{}",
        phab_conduit::json::encode(&serde_json::Value::Object(answer))
    );
    Ok(datasource::ajax_response(state, headers, body))
}

/// A logged-out visitor's policy exception goes to PHP (its login page).
fn visitor_rejection(viewer: &WebUser, error: PageError) -> PageError {
    match error {
        PageError::Rejected(_) | PageError::PolicyDenied if viewer.is_anonymous() => {
            PageError::Fallback("logged out")
        }
        other => other,
    }
}

/// The rendered document, or PHP's error message.
enum Rendered {
    Markup(String),
    /// Text for the standalone page, with PHP's messages and the file's
    /// name (which picks the highlighter's language).
    Text {
        messages: Vec<String>,
        text: String,
        name: String,
    },
    Error(String),
}

/// `GET|POST /file/document/{engineKey}/{phid}/`.
#[expect(
    clippy::too_many_arguments,
    reason = "the request's extractors, the style first"
)]
pub(crate) async fn document<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicPostViewer(viewer): crate::viewer::PublicPostViewer,
    style: Style,
    Path((key, phid)): Path<(String, String)>,
    RawQuery(query): RawQuery,
    (method, uri): (Method, Uri),
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    let request = read_request(query.as_deref(), &body);
    if request.quicksand {
        return Err(PageError::Fallback("a Quicksand request"));
    }
    // A logged-out visitor (`shouldAllowPublic()`): the Ajax answers of
    // the file pages and the standalone page in the Phabricator style, for
    // the files they see; their other posts, and the policy exceptions of
    // the files they can't see, stay PHP's.
    if viewer.is_anonymous()
        && (if request.ajax {
            false
        } else {
            method == Method::POST || style != Style::Phabricator
        })
    {
        return Err(PageError::Fallback("logged out"));
    }
    viewer.require_application(state, APPLICATION).await?;
    if request.configured && !request.ajax {
        return Err(PageError::Fallback("encoding and highlighting settings"));
    }
    if request.ajax {
        let file = load_for_render(state, &viewer, &phid)
            .await
            .map_err(|error| visitor_rejection(&viewer, error))?;
        return ajax_answer(
            state,
            &viewer,
            &headers,
            (file.as_ref(), &phid, &key),
            &request.parameters,
        )
        .await;
    }
    let database = state.database();
    let candidates = files::load_by_phids(database, &[Phid::new(phid.as_str())]).await?;
    let file = match candidates.first().cloned() {
        None => None,
        Some(candidate) => {
            let scope = Scope::new(state, &viewer);
            // `executeOne()`'s policy exception for a file the viewer
            // can't see.
            match files::search::visible_files(&scope.request(), candidates)
                .await
                .map_err(method_error)?
                .into_iter()
                .next()
            {
                Some(file) => Some(file),
                None => {
                    return Err(visitor_rejection(
                        &viewer,
                        super::view_rejection(state, &candidate).await,
                    ));
                }
            }
        }
    };
    let rendered = match &file {
        None => Rendered::Error(format!(
            "This file (\"{phid}\") does not exist or could not be loaded."
        )),
        Some(file) => render(state, file, &key, Engine::from_key(&key), request.ajax).await?,
    };

    // `newContentResponse()`: the standalone page. PHP never sets the
    // rendering engine's ref, so the page is always "Document", with the
    // application's crumb alone.
    if style == Style::Phabricator {
        return phabricator_page(state, &viewer, &headers, query.as_deref(), rendered).await;
    }
    let html = match rendered {
        Rendered::Markup(markup) => markup,
        Rendered::Text { messages, text, .. } => {
            let messages: String = messages.iter().map(|text| message(text)).collect();
            format!(
                "{messages}<div class=\"document-engine-text\"><pre class=\"file-text\">{}\
                 </pre></div>",
                escape(&text)
            )
        }
        Rendered::Error(error) => format!(
            "<div class=\"document-engine-error\">{}</div>",
            escape(&error)
        ),
    };
    Ok(PageBuilder::new("Document")
        .nav(vec![Link::new("Files", "/file/")])
        .section(Section::untitled(Body::Html(html)))
        .build(state, &viewer, &uri)
        .into_response())
}

/// The standalone page in the Phabricator style: the document's markup, or
/// PHP's error with its icon, in a blue box in the footer of a two column
/// view, under the Files crumb; text documents in the source engine's
/// `PhabricatorSourceCodeView`, highlighted with Pygments.
async fn phabricator_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    query: Option<&str>,
    rendered: Rendered,
) -> Result<Response, PageError> {
    use crate::phui::page::{self, Chrome};
    use crate::phui::views::{Crumb, Icon, ObjectBox, two_column_without_header};

    if let Some(reason) = page::unsupported_request(query) {
        return Err(PageError::Fallback(reason));
    }
    // The source engine highlights the text with Pygments, as
    // `highlightWithFilename()` does; the larger files' message is PHP's.
    let lines = match &rendered {
        Rendered::Text { messages, .. } if !messages.is_empty() => {
            return Err(PageError::Fallback(
                "source documents too large to highlight",
            ));
        }
        Rendered::Text { text, name, .. } => {
            let engine = crate::syntax::engine(state.config())?;
            let (text, name) = (text.clone(), name.clone());
            let content = tokio::task::spawn_blocking(move || {
                let language = engine.language_from_filename(name.as_bytes());
                engine.highlight_source(language.as_deref(), text.as_bytes())
            })
            .await
            .map_err(|error| PageError::Internal(Box::new(error)))?
            .map_err(|unsupported| PageError::Fallback(unsupported.0))?;
            Some(crate::phui::source::split_lines(&content))
        }
        _ => None,
    };
    let chrome = Chrome::load(state, viewer, headers).await?;
    let mut resources = crate::phui::Resources::new(0);
    // `newErrorResponse()` renders its icon at once.
    let content = match rendered {
        Rendered::Markup(markup) => markup,
        Rendered::Text { .. } => {
            let view =
                crate::phui::source::render(&mut resources, &lines.unwrap_or_default(), None);
            crate::phui::div("document-engine-text", &view)
        }
        Rendered::Error(error) => format!(
            "<div class=\"document-engine-error\">{} {}</div>",
            Icon::new("fa-exclamation-triangle red").render(&mut resources),
            escape(&error)
        ),
    };
    let mut frame = ObjectBox::new();
    frame.background = Some("phui-box-blue-property".to_owned());
    frame.children = Box::new(move |_: &mut crate::phui::Resources| content);
    let frame = frame.render(&mut resources);
    let body = two_column_without_header(&mut resources, &frame);
    let files = &super::search::FILES;
    let page = page::Page {
        title: "Document".to_owned(),
        application: files,
        crumb_actions: Vec::new(),
        crumbs: vec![Crumb {
            name: files.name.to_owned(),
            href: Some("/file/".to_owned()),
            icon: Some(files.icon.to_owned()),
        }],
        crumbs_border: true,
        nav: None,
        application_menu: super::search::ENGINE.navigation(None),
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

/// The file a rendering engine's controller loads (`PhabricatorFileQuery`
/// with the viewer, `executeOne()`): `None` when there is none (PHP's
/// error), PHP's policy exception for a file the viewer can't see; deleted
/// files and viewers who can't see Files are left to PHP.
pub(crate) async fn load_for_render<S: WebState>(
    state: &S,
    viewer: &WebUser,
    phid: &str,
) -> Result<Option<File>, PageError> {
    if !viewer
        .can_see_applications(state, &["PhabricatorFilesApplication"])
        .await?
        .iter()
        .all(|visible| *visible)
    {
        return Err(PageError::Fallback("viewers who can't see Files"));
    }
    let database = state.database();
    let phid = Phid::new(phid);
    let candidates = files::load_by_phids(database, std::slice::from_ref(&phid)).await?;
    if candidates.is_empty() {
        return Ok(None);
    }
    if files::details(database, std::slice::from_ref(&phid))
        .await?
        .get(&phid)
        .is_none_or(|details| details.is_deleted)
    {
        return Err(PageError::Fallback("deleted files"));
    }
    let candidate = candidates.first().cloned();
    match (
        super::visible_with_logs(state, viewer, candidates).await?,
        candidate,
    ) {
        (Some(file), _) => Ok(Some(file)),
        // `executeOne()`'s policy exception: PHP's dialog, or its Ajax
        // error to an Ajax request without a workflow.
        (None, Some(hidden)) => Err(super::view_rejection(state, &hidden).await),
        (None, None) => Ok(None),
    }
}

/// `newRenderResponse()` of a file the viewer can see.
#[expect(
    clippy::too_many_lines,
    reason = "one branch per engine, as PHP's engines render"
)]
async fn render<S: WebState>(
    state: &S,
    file: &File,
    key: &str,
    engine: Option<Engine>,
    ajax: bool,
) -> Result<Rendered, PageError> {
    let unknown = || {
        Rendered::Error(format!(
            "The engine (\"{key}\") is unknown, or unable to render this document."
        ))
    };
    let Some(engine) = engine else {
        return Ok(unknown());
    };
    let config = state.config();
    match engine {
        Engine::Other => return Err(PageError::Fallback("a document engine Rust doesn't run")),
        Engine::Source if ajax => {
            return Err(PageError::Fallback("source documents in Ajax"));
        }
        Engine::Image if !file.is_viewable_image(config) => return Ok(unknown()),
        _ => {}
    }

    // `newDocument()`: too large for the engine.
    let length = file.byte_size;
    let complete = engine.byte_limit().is_none_or(|limit| length <= limit);
    let limit = engine.byte_limit().unwrap_or(u64::MAX);
    let too_large = (!complete && !engine.can_render_partial()).then(|| {
        message(&format!(
            "This document is too large to be rendered inline. (The document is {} bytes, \
             the limit for this engine is {} bytes.)",
            files::group_thousands(length),
            files::group_thousands(limit)
        ))
    });

    let data = match engine {
        Engine::Source | Engine::Hexdump | Engine::Jupyter => Some(load_data(state, file).await?),
        _ => None,
    };
    if matches!(engine, Engine::Source | Engine::Jupyter) {
        // `isProbablyText()`, and `isProbablyJSON()` for Jupyter.
        let data = data.as_deref().unwrap_or_default();
        let snippet = &data[..data.len().min(SNIPPET_LENGTH)];
        if snippet.contains(&0) {
            return Ok(unknown());
        }
        if engine == Engine::Jupyter && !is_probably_json(data)? {
            return Ok(unknown());
        }
    }
    if let Some(too_large) = too_large {
        return Ok(Rendered::Markup(too_large));
    }
    Ok(match engine {
        Engine::Void => Rendered::Markup(
            "<div class=\"document-engine-message\">No document engine can render the \
             contents of this file.</div>"
                .to_owned(),
        ),
        Engine::Image => {
            let source = escape(&file.view_uri(config));
            Rendered::Markup(format!(
                "<div class=\"document-engine-image\"><a href=\"{source}\" rel=\"noreferrer\">\
                 <img alt=\"{}\" src=\"{source}\" /></a></div>",
                escape(&file.alt_text(config))
            ))
        }
        Engine::Hexdump => {
            let data = data.unwrap_or_default();
            let shown = usize::try_from(limit).unwrap_or(usize::MAX);
            let mut markup = String::new();
            if !complete {
                markup.push_str(&message(&format!(
                    "This document is too large to be completely rendered inline. The \
                     first {} bytes are shown.",
                    files::group_thousands(limit)
                )));
            }
            markup.push_str(&hexdump(&data[..data.len().min(shown)]));
            Rendered::Markup(markup)
        }
        Engine::Source => {
            let text = String::from_utf8(data.unwrap_or_default())
                .map_err(|_| PageError::Fallback("text which is not UTF-8"))?;
            let mut messages = Vec::new();
            if length > HIGHLIGHT_LIMIT {
                messages.push(format!(
                    "This file is larger than {}, so syntax highlighting was skipped.",
                    files::format_bytes(HIGHLIGHT_LIMIT)
                ));
            }
            Rendered::Text {
                messages,
                text,
                name: file.name.clone(),
            }
        }
        Engine::Jupyter => {
            let data = data.unwrap_or_default();
            let engine = crate::syntax::engine(config)?;
            let markup =
                tokio::task::spawn_blocking(move || crate::jupyter::document(&engine, &data))
                    .await
                    .map_err(|_| PageError::Fallback("notebooks Rust failed to render"))?
                    .map_err(|unsupported| PageError::Fallback(unsupported.0))?;
            Rendered::Markup(markup)
        }
        Engine::Other => unreachable!("left to PHP above"),
    })
}

/// `isProbablyJSON()` of the whole file (shorter than the snippet): an
/// object or a list.
fn is_probably_json(data: &[u8]) -> Result<bool, PageError> {
    if data.len() > SNIPPET_LENGTH {
        return Ok(false);
    }
    match serde_json::from_slice::<serde_json::Value>(data) {
        Ok(value) => Ok(value.is_object() || value.is_array()),
        Err(error) if error.to_string().contains("recursion limit") => Err(PageError::Fallback(
            "JSON documents nested too deeply for Rust",
        )),
        Err(_) => Ok(false),
    }
}

/// The file's data, from the storage engines Rust reads.
async fn load_data<S: WebState>(state: &S, file: &File) -> Result<Vec<u8>, PageError> {
    let database = state.database();
    let storage = Storage::load(database, file.phid.as_str())
        .await
        .map_err(method_error)?
        .ok_or(PageError::Fallback("a file without storage"))?;
    if storage.engine != ENGINE_BLOB && storage.engine != ENGINE_CHUNKS {
        return Err(PageError::Fallback("files outside MySQL"));
    }
    if storage.engine == ENGINE_CHUNKS && file.byte_size > super::page::MAX_CHUNKED_BYTES {
        return Err(PageError::Fallback("large chunked files"));
    }
    storage.load_data(database).await.map_err(method_error)
}

/// What a rendering engine's Ajax `newRenderResponse()` sends for a file
/// the viewer can see: the content of the engine `key`
/// (`newDocument()`), or PHP's error when no engine of that key can
/// render the file, rendered with `resources` (the answer carries what
/// they collect). Shared by `/file/document/` and Diffusion's
/// `document/`, whose [`super::engines::RenderingEngine`]s differ.
///
/// The file must be stored raw in MySQL, whole (bounded by the MySQL
/// engine's size) or in chunks, as `PhabricatorDocumentRef::loadData()`
/// reads it. Left to PHP:
/// other storage, text which is not UTF-8 without an `encode` setting
/// Rust converts (PHP guesses its encoding, [`engines::text_data()`]),
/// JSON PHP formats with a message, and what the engines leave to it.
pub(crate) async fn render_response<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (file, key): (&File, &str),
    rendering: &super::engines::RenderingEngine<'_>,
    resources: &mut crate::phui::Resources,
) -> Result<String, PageError> {
    use super::engines::{self, Engine, Kind, SourceText};

    let database = state.database();
    let config = state.config();
    let storage = Storage::load(database, file.phid.as_str())
        .await
        .map_err(method_error)?
        .ok_or(PageError::Fallback("a file without storage"))?;
    // Raw data in MySQL, whole or in chunks.
    if !matches!(storage.engine.as_str(), ENGINE_BLOB | ENGINE_CHUNKS)
        || storage.format != files::storage::FORMAT_RAW
    {
        return Err(PageError::Fallback("storage Rust doesn't describe"));
    }
    if storage.engine == ENGINE_CHUNKS && file.byte_size > super::page::MAX_CHUNKED_BYTES {
        return Err(PageError::Fallback("large chunked files"));
    }
    let data = storage.load_data(database).await.map_err(method_error)?;
    let kind = Kind::of(file, config, &data[..data.len().min(SNIPPET_LENGTH)])?;
    let engine = match engines::response_engine(&kind, key) {
        Ok(engine) => engine,
        Err(message) => return Ok(engines::error_markup(resources, &message)),
    };
    let complete = engine.can_render_complete(&kind);
    let mut notebook = None;
    let source = match engine {
        Engine::Source if complete => {
            let (text, message) = engines::text_data(&data, rendering.encode.as_deref())?;
            let highlight = rendering
                .highlight
                .clone()
                .filter(|value| !value.is_empty());
            let (name, config) = (file.name.clone(), config.clone());
            Some(
                tokio::task::spawn_blocking(move || {
                    SourceText::new(&name, &text, &config, highlight.as_deref())
                })
                .await
                .map_err(|error| PageError::Internal(Box::new(error)))??
                .with_encoding(message.as_deref()),
            )
        }
        Engine::Json if complete => {
            let (text, message) = engines::text_data(&data, rendering.encode.as_deref())?;
            let config = config.clone();
            Some(
                tokio::task::spawn_blocking(move || SourceText::json(&text, &config))
                    .await
                    .map_err(|error| PageError::Internal(Box::new(error)))??
                    .with_encoding(message.as_deref()),
            )
        }
        Engine::Remarkup if complete => {
            // `phutil_utf8ize()` replaces what isn't UTF-8.
            let text = std::str::from_utf8(&data)
                .map_err(|_| PageError::Fallback("text which is not UTF-8"))?;
            let html = crate::remarkup::render_phui_views(state, &viewer.user.viewer(), &[text])
                .await?
                .pop()
                .unwrap_or_default();
            Some(SourceText::remarkup(html))
        }
        Engine::Jupyter if complete => {
            let engine = crate::syntax::engine(config)?;
            let data = data.clone();
            notebook = Some(
                tokio::task::spawn_blocking(move || crate::jupyter::document(&engine, &data))
                    .await
                    .map_err(|_| PageError::Fallback("notebooks Rust failed to render"))?
                    .map_err(|unsupported| PageError::Fallback(unsupported.0))?,
            );
            None
        }
        _ => None,
    };
    engines::response_document(
        resources,
        (engine, &kind),
        (file, config, &data),
        (source.as_ref(), rendering),
        notebook,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hexdumps_are_formatted_like_php() {
        assert_eq!(
            hexdump(b"hello world, hello <files>\n"),
            "<div class=\"document-engine-hexdump PhabricatorMonospaced\">\
             00000000  68 65 6c 6c 6f 20 77 6f  72 6c 64 2c 20 68 65 6c  hello world, hel\n\
             00000010  6c 6f 20 3c 66 69 6c 65  73 3e 0a                 lo &lt;files&gt;.     \
             </div>"
        );
        assert_eq!(
            hexdump(b""),
            "<div class=\"document-engine-hexdump PhabricatorMonospaced\"></div>"
        );
    }
}
