//! `/F<id>[$<lines>]` and `/file/view/<id>/[<engine>/][$<lines>]` in the
//! Phabricator style: `PhabricatorFileViewController` as
//! PHP renders it, in its order. The file's content is the view of
//! `PhabricatorFileDocumentRenderingEngine::newDocumentView()` the engine
//! key selects (the first one otherwise), its lines highlighted, with the
//! "View Options" of every document engine which can render the file
//! (`PhabricatorDocumentEngine::getEnginesForRef()`); then the "File
//! Metadata" box with its "Details" and "Attached" tabs, the empty timeline
//! and the comment form ([`crate::phui::comment`]), the curtain (the file's
//! actions, then subscriptions, mute and flag, and the "Size",
//! "Dimensions", "Referenced Files" and "Subscribers" panels, after the
//! author's) and the header. The author can edit the file, and changes its
//! subscribers from the comment form.
//!
//! Left to PHP (`421`), on top of what the chrome can't draw
//! ([`crate::phui::page::Chrome`]) and what [`ObjectCurtain`] doesn't draw:
//! query strings, authors Rust can't show, temporary and partial files,
//! files attached to objects other than revisions and build logs, files with
//! transactions, chunked files and storage Rust doesn't read, view
//! policies other than global ones, MIME types with capitals, PDFs (the PDF
//! engine renders a `PhabricatorFileLinkView`) and text other engines than
//! the source engine show first (JSON, Remarkup); notebooks render later,
//! from the Jupyter engine's Ajax answer ([`super::document`]). The
//! source engine highlights text with Pygments, as PHP does
//! ([`crate::syntax`]).

use axum::http::HeaderMap;
use axum::response::Response;
use phab_app_files::storage::{ENGINE_BLOB, FORMAT_RAW, Storage};
use phab_app_files::{self as files, File};
use phab_core::{Config, Phid, PhidType};
use serde_json::{Value, json};

use super::search::{ENGINE, FILES};
use super::{APPLICATION, load_visible};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::harbormaster::{PhuiTimeline, Scope, TimelineTitle, method_error};
use crate::hovercard::Handle;
use crate::object_curtain::{self, ObjectCurtain};
use crate::phui::comment::{self, CommentActions, CommentForm, tokenizer_action};
use crate::phui::layout::{self, Tab, Table};
use crate::phui::page::{self, Chrome, Page};
use crate::phui::views::{Action, Button, Crumb, Header, Icon, ObjectBox, property_list};
use crate::phui::{Attrs, Resources, div, phutil_tag};
use crate::state::WebState;
use crate::viewer::WebUser;

/// `PhabricatorDocumentRef::getSnippet()`: how much of the file tells
/// whether it is text.
const SNIPPET_LENGTH: usize = 1024 * 1024;

/// The document engines, in the order `getAllEngines()` loads them (the
/// class map's, depth first: the text engines after `Remarkup`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Engine {
    Audio,
    Hexdump,
    Image,
    Jupyter,
    Pdf,
    Remarkup,
    Json,
    Source,
    Video,
    Void,
}

const ENGINES: [Engine; 10] = [
    Engine::Audio,
    Engine::Hexdump,
    Engine::Image,
    Engine::Jupyter,
    Engine::Pdf,
    Engine::Remarkup,
    Engine::Json,
    Engine::Source,
    Engine::Video,
    Engine::Void,
];

/// `DifferentialChangesetParser::HIGHLIGHT_BYTE_LIMIT`: the source engine
/// doesn't highlight larger documents.
const HIGHLIGHT_BYTE_LIMIT: usize = 262_144;

impl Engine {
    /// `getDocumentEngineKey()`.
    fn key(self) -> &'static str {
        match self {
            Self::Audio => "audio",
            Self::Hexdump => "hexdump",
            Self::Image => "image",
            Self::Jupyter => "jupyter",
            Self::Pdf => "pdf",
            Self::Remarkup => "remarkup",
            Self::Json => "json",
            Self::Source => "source",
            Self::Video => "video",
            Self::Void => "void",
        }
    }

    /// `getViewAsLabel()`: the void engine isn't offered.
    fn label(self) -> Option<&'static str> {
        Some(match self {
            Self::Audio => "View as Audio",
            Self::Hexdump => "View as Hexdump",
            Self::Image => "View as Image",
            Self::Jupyter => "View as Jupyter Notebook",
            Self::Pdf => "View as PDF",
            Self::Remarkup => "View as Remarkup",
            Self::Json => "View as JSON",
            Self::Source => "View as Source",
            Self::Video => "View as Video",
            Self::Void => return None,
        })
    }

    /// `getDocumentIconIcon()`.
    fn icon(self) -> &'static str {
        match self {
            Self::Audio => "fa-file-sound-o",
            Self::Hexdump => "fa-microchip",
            Self::Image => "fa-file-image-o",
            Self::Jupyter => "fa-sun-o",
            Self::Pdf => "fa-file-pdf-o",
            Self::Remarkup => "fa-file-text-o",
            Self::Json => "fa-database",
            Self::Source => "fa-code",
            Self::Video => "fa-film",
            Self::Void => "fa-file",
        }
    }

    /// `getByteLengthLimit()`.
    fn byte_limit(self) -> Option<u64> {
        match self {
            Self::Audio | Self::Video | Self::Void => None,
            Self::Hexdump => Some(1024 * 1024),
            Self::Image => Some(1024 * 1024 * 64),
            Self::Jupyter | Self::Pdf | Self::Remarkup | Self::Json | Self::Source => {
                Some(1024 * 1024 * 8)
            }
        }
    }

    /// `getContentScore()`.
    fn content_score(self, kind: &Kind) -> i64 {
        let by_name = |named: bool| if named { 2000 } else { 500 };
        match self {
            Self::Void => 1000,
            Self::Source => 1500,
            Self::Video => 2500,
            Self::Audio | Self::Image | Self::Pdf => 2000,
            Self::Jupyter => by_name(kind.names.ipynb),
            Self::Remarkup => by_name(kind.names.remarkup),
            Self::Json if kind.names.json => 2000,
            Self::Json if kind.json => 1750,
            Self::Hexdump | Self::Json => 500,
        }
    }

    /// `canRenderDocumentType()`.
    fn can_render(self, kind: &Kind) -> bool {
        match self {
            Self::Audio => kind.audio,
            Self::Hexdump | Self::Void => true,
            Self::Image => kind.image,
            Self::Jupyter => kind.json,
            // Mozilla's PDF engine takes the base class's check: a
            // viewable MIME type.
            Self::Pdf => kind.viewable,
            Self::Remarkup | Self::Json | Self::Source => kind.text,
            Self::Video => kind.video,
        }
    }

    /// `canConfigureEncoding()`: the text engines.
    fn can_encode(self) -> bool {
        matches!(self, Self::Json | Self::Source)
    }

    /// `canConfigureHighlighting()` and `canBlame()`: the source engine.
    fn is_source(self) -> bool {
        self == Self::Source
    }

    /// `canRenderCompleteDocument()`.
    fn can_render_complete(self, kind: &Kind) -> bool {
        self.byte_limit()
            .is_none_or(|limit| kind.byte_size <= limit)
    }

    /// `canRenderPartialDocument()`.
    fn can_render_partial(self) -> bool {
        self == Self::Hexdump
    }

    /// `newSortVector()`: engines which render the whole file first, then
    /// by content score.
    fn sort_vector(self, kind: &Kind) -> (u8, i64) {
        let limit_score = if self.can_render_complete(kind) {
            0
        } else if self.can_render_partial() {
            1
        } else {
            2
        };
        (limit_score, -self.content_score(kind))
    }

    /// `getViewAsIconIcon()`.
    fn view_icon(self, kind: &Kind) -> &'static str {
        if !self.can_render_complete(kind) && !self.can_render_partial() {
            "fa-times"
        } else {
            self.icon()
        }
    }
}

/// The names some engines prefer (`.json`, `.ipynb`, `.remarkup`).
#[derive(Debug, Clone, Copy, Default)]
struct Names {
    /// `/\.json\z/`.
    json: bool,
    /// `/\.ipynb\z/i`.
    ipynb: bool,
    /// `/\.remarkup\z/i`.
    remarkup: bool,
}

impl Names {
    fn of(name: &str) -> Self {
        // PHP's patterns, on bytes: `.json` is case-sensitive.
        let ends_with = |suffix: &str, caseless: bool| {
            name.len() >= suffix.len()
                && name.is_char_boundary(name.len() - suffix.len())
                && if caseless {
                    name[name.len() - suffix.len()..].eq_ignore_ascii_case(suffix)
                } else {
                    name[name.len() - suffix.len()..] == *suffix
                }
        };
        Self {
            json: ends_with(".json", false),
            ipynb: ends_with(".ipynb", true),
            remarkup: ends_with(".remarkup", true),
        }
    }
}

/// What the engines ask of a file.
#[derive(Debug, Clone, Copy, Default)]
#[expect(clippy::struct_excessive_bools, reason = "the file's kinds")]
struct Kind {
    /// `hasAnyMimeType()` of the viewable types.
    viewable: bool,
    image: bool,
    audio: bool,
    video: bool,
    /// `isProbablyText()`.
    text: bool,
    /// `isProbablyJSON()`.
    json: bool,
    names: Names,
    byte_size: u64,
}

impl Kind {
    /// The file's kinds, from its first `snippet` bytes. Its MIME type
    /// must be lowercase: PHP's document refs lowercase it, the file's own
    /// checks don't.
    fn of(file: &File, config: &Config, snippet: &[u8]) -> Result<Self, PageError> {
        if file.mime_type.chars().any(char::is_uppercase) {
            return Err(PageError::Fallback("MIME types with capitals"));
        }
        let text = !snippet.contains(&0);
        Ok(Self {
            viewable: file.is_viewable_in_browser(config),
            image: file.is_viewable_image(config),
            audio: file.is_audio(config),
            video: file.is_video(config),
            text,
            json: text && is_probably_json(snippet, file.byte_size)?,
            names: Names::of(&file.name),
            byte_size: file.byte_size,
        })
    }
}

/// `isProbablyJSON()` of text: the snippet is the whole file, and
/// `phutil_json_decode()` reads an object or a list from it.
fn is_probably_json(snippet: &[u8], byte_size: u64) -> Result<bool, PageError> {
    if u64::try_from(snippet.len()).unwrap_or(u64::MAX) < byte_size {
        return Ok(false);
    }
    match serde_json::from_slice::<Value>(snippet) {
        Ok(value) => Ok(value.is_object() || value.is_array()),
        // serde nests less deeply than PHP's `json_decode()`.
        Err(error) if error.to_string().contains("recursion limit") => Err(PageError::Fallback(
            "JSON documents nested too deeply for Rust",
        )),
        Err(_) => Ok(false),
    }
}

/// The source engine's document (`PhabricatorSourceDocumentEngine`): its
/// messages and its lines, highlighted with Pygments unless the file is
/// larger than [`HIGHLIGHT_BYTE_LIMIT`]. Runs Pygments: call it from a
/// blocking task.
#[derive(Debug, Clone, Default)]
struct SourceText {
    messages: String,
    lines: Vec<String>,
}

impl SourceText {
    fn new(name: &str, data: &[u8], config: &Config) -> Result<Self, PageError> {
        if data.len() > HIGHLIGHT_BYTE_LIMIT {
            let message = format!(
                "This file is larger than {}, so syntax highlighting was skipped.",
                files::format_bytes(u64::try_from(HIGHLIGHT_BYTE_LIMIT).unwrap_or(u64::MAX))
            );
            return Ok(Self {
                messages: div("document-engine-error", &escape(&message)),
                lines: crate::phui::source::split_lines(&phab_remarkup::Markup::text(data)),
            });
        }
        // `highlightWithFilename()`.
        let engine = crate::syntax::engine(config)?;
        let language = engine.language_from_filename(name.as_bytes());
        let content = engine
            .highlight_source(language.as_deref(), data)
            .map_err(|unsupported| PageError::Fallback(unsupported.0))?;
        Ok(Self {
            messages: String::new(),
            lines: crate::phui::source::split_lines(&content),
        })
    }
}

/// `getEnginesForRef()` of a file which isn't text: the engines which can
/// render it, sorted (stably) by their vectors.
fn engines_for(kind: &Kind) -> Vec<Engine> {
    let mut engines: Vec<Engine> = ENGINES
        .into_iter()
        .filter(|engine| engine.can_render(kind))
        .collect();
    engines.sort_by_key(|engine| engine.sort_vector(kind));
    engines
}

/// What the request selects: `getSelectedDocumentEngineKey()` and
/// `getSelectedLineRange()`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Selection<'a> {
    /// The engine key of `/file/view/<id>/<key>/`.
    pub(crate) engine: Option<&'a str>,
    /// The first and last lines of `$<lines>`, as PHP clamps them.
    pub(crate) lines: Option<(u64, u64)>,
}

/// `AphrontRequest::parseURILineRange($range, 1000)` of the `lines` of a
/// route (`\d+(-\d+)?`): `None` for no range (a zero discards it), and an
/// error for numbers PHP's `(int)` would clamp.
pub(crate) fn parse_lines(range: &str) -> Result<Option<(u64, u64)>, PageError> {
    let mut values = Vec::new();
    for value in range.splitn(2, '-') {
        if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(PageError::NotFound);
        }
        let value: u64 = value
            .parse()
            .ok()
            .filter(|value| i64::try_from(*value).is_ok())
            .ok_or(PageError::Fallback("line numbers PHP clamps"))?;
        if value == 0 {
            return Ok(None);
        }
        values.push(value);
    }
    let (mut first, mut last) = match values[..] {
        [first] => (first, first),
        [first, last] => (first, last),
        _ => return Err(PageError::NotFound),
    };
    if last < first {
        std::mem::swap(&mut first, &mut last);
    }
    Ok(Some((first, last.min(first + 1000))))
}

/// `newDocument()` of the selected engine, for the engines Rust renders:
/// the image, audio, video, void, hexdump and source engines.
fn document(
    resources: &mut Resources,
    engine: Engine,
    kind: &Kind,
    (file, config, data): (&File, &Config, &[u8]),
    source_text: Option<&SourceText>,
    lines: Option<(u64, u64)>,
) -> Result<String, PageError> {
    // `shouldRenderAsync()`: the notebook loads later.
    if engine == Engine::Jupyter {
        return Ok(loading(resources, engine));
    }
    if !engine.can_render_complete(kind) && !engine.can_render_partial() {
        return Ok(format!(
            "<div class=\"document-engine-error\">{}</div>",
            escape(&format!(
                "This document is too large to be rendered inline. (The document is {} \
                 bytes, the limit for this engine is {} bytes.)",
                files::group_thousands(file.byte_size),
                files::group_thousands(engine.byte_limit().unwrap_or_default())
            ))
        ));
    }
    let source = file.view_uri(config);
    let media = |tag: &str| {
        let source = phutil_tag(
            "source",
            &Attrs::new()
                .with("src", source.as_str())
                .with("type", file.mime_type.as_str()),
            None,
        );
        let media = phutil_tag(
            tag,
            &Attrs::new().with("controls", "controls"),
            Some(&source),
        );
        div(&format!("document-engine-{tag}"), &media)
    };
    Ok(match engine {
        Engine::Image => {
            let image = phutil_tag(
                "img",
                &Attrs::new()
                    .with("alt", file.alt_text(config))
                    .with("src", source.as_str()),
                None,
            );
            let link = phutil_tag(
                "a",
                &Attrs::new()
                    .with("href", source.as_str())
                    .with("rel", "noreferrer"),
                Some(&image),
            );
            div("document-engine-image", &link)
        }
        Engine::Audio => media("audio"),
        Engine::Video => media("video"),
        Engine::Void => div(
            "document-engine-message",
            "No document engine can render the contents of this file.",
        ),
        // `newTextDocumentContent()`, without an encoding message.
        Engine::Source => {
            let text = source_text.ok_or(PageError::Fallback("text Rust didn't highlight"))?;
            let view = crate::phui::source::render_highlighted(resources, &text.lines, None, lines);
            format!("{}{}", text.messages, div("document-engine-text", &view))
        }
        // `PhabricatorHexdumpDocumentEngine`: the first bytes of the larger
        // files.
        Engine::Hexdump => {
            let limit = engine.byte_limit().unwrap_or(u64::MAX);
            let shown = &data[..data.len().min(usize::try_from(limit).unwrap_or(usize::MAX))];
            let mut markup = String::new();
            if !engine.can_render_complete(kind) {
                markup.push_str(&div(
                    "document-engine-error",
                    &escape(&format!(
                        "This document is too large to be completely rendered inline. The \
                         first {} bytes are shown.",
                        files::group_thousands(limit)
                    )),
                ));
            }
            markup.push_str(&super::document::hexdump(shown));
            markup
        }
        Engine::Pdf | Engine::Remarkup | Engine::Json => {
            return Err(PageError::Fallback("a document engine Rust doesn't run"));
        }
        Engine::Jupyter => unreachable!("rendered later"),
    })
}

/// `newLoadingContent()`: a spinner and `getDocumentRenderingText()`.
fn loading(resources: &mut Resources, engine: Engine) -> String {
    let spinner = Icon::new("fa-gear").class("ph-spin").render(resources);
    let text = match engine {
        Engine::Jupyter => "Rendering Jupyter Notebook...",
        _ => "Loading...",
    };
    div("document-engine-loading", &format!("{spinner}{text}"))
}

/// The engine `newDocumentView()` shows: the selected one, if it can
/// render the file, or the first.
fn selected_engine(kind: &Kind, key: Option<&str>) -> Result<Engine, PageError> {
    let engines = engines_for(kind);
    key.and_then(|key| engines.iter().find(|engine| engine.key() == key))
        .or_else(|| engines.first())
        .copied()
        .ok_or(PageError::Fallback("files no engine renders"))
}

/// `newDocumentView()`: the "View Options" and the selected engine's
/// document, in a box whose header renders later.
fn document_box(
    resources: &mut Resources,
    (file, config, data): (&File, &Config, &[u8]),
    kind: &Kind,
    source: Option<&SourceText>,
    selection: Selection<'_>,
) -> Result<ObjectBox<'static>, PageError> {
    let engines = engines_for(kind);
    let engine = selected_engine(kind, selection.engine)?;
    let mut views = Vec::new();
    for candidate in &engines {
        let Some(label) = candidate.label() else {
            continue;
        };
        let loading_markup = loading(resources, *candidate);
        let key = candidate.key();
        views.push(json!({
            "viewKey": key,
            "icon": candidate.view_icon(kind),
            "color": if candidate.can_render_complete(kind) { Value::Null } else { json!("grey") },
            "name": label,
            "engineURI": format!("/file/document/{key}/{}/", file.phid),
            "viewURI": format!("/file/view/{}/{key}/", file.id),
            "loadingMarkup": loading_markup,
            "canEncode": candidate.can_encode(),
            "canHighlight": candidate.is_source(),
            "canBlame": candidate.is_source(),
        }));
    }
    let viewport_id = resources.unique_id();
    let control_id = resources.unique_id();
    let content = document(
        resources,
        engine,
        kind,
        (file, config, data),
        source,
        selection.lines,
    )?;
    // An engine which can blame loads it next (`'next' => 'blame'`), and
    // the notebooks render next.
    let behavior = if engine == Engine::Jupyter {
        json!({ "controlID": control_id, "next": "render" })
    } else if engine.is_source() {
        json!({ "controlID": control_id, "next": "blame" })
    } else {
        json!({ "controlID": control_id })
    };
    resources.init_behavior_with("document-engine", behavior);
    let viewport = phutil_tag(
        "div",
        &Attrs::new().with("id", &viewport_id),
        Some(&content),
    );
    let meta = view_options(&viewport_id, engine, &views);
    let mut button = Button {
        tag: "a",
        text: Some("View Options".to_owned()),
        icon: Some(Icon::new("fa-file-image-o")),
        color: Some("grey"),
        dropdown: true,
        ..Button::default()
    };
    button.view.id = Some(control_id);
    button.view.metadata = Some(meta);
    button
        .view
        .sigils
        .push("document-engine-view-dropdown".to_owned());
    let mut document_box = ObjectBox::new();
    document_box.background = Some("phui-box-blue-property".to_owned());
    document_box.header = Some(Header {
        icon: Some(engine.icon().to_owned()),
        action_links: vec![button],
        ..Header::new(file.name.clone())
    });
    document_box.children = Box::new(move |_| viewport.clone());
    Ok(document_box)
}

/// The metadata of the "View Options" button: the views and the settings
/// of the selected engine.
fn view_options(viewport_id: &str, engine: Engine, views: &[Value]) -> Value {
    json!({
        "viewportID": viewport_id,
        "viewKey": engine.key(),
        "views": views,
        "encode": {
            "icon": "fa-font",
            "name": "Change Text Encoding...",
            "uri": "/services/encoding/",
            "value": null,
        },
        "highlight": {
            "icon": "fa-lightbulb-o",
            "name": "Highlight As...",
            "uri": "/services/highlight/",
            "value": null,
        },
        "blame": {
            "icon": "fa-backward",
            "hide": "Hide Blame",
            "show": "Show Blame",
            "uri": null,
            "enabled": true,
            "value": null,
        },
        "coverage": {
            "labels": [{
                "C": "Covered",
                "U": "Not Covered",
                "N": "Not Executable",
                "X": "Not Reachable",
            }],
        },
    })
}

/// `getTitle()` of the file's transactions Rust renders: the name and the
/// alternate text (`PhabricatorFileNameTransaction`,
/// `PhabricatorFileAltTextTransaction`); the others, comments (refused by
/// [`PhuiTimeline`]) and files made by the edit form go to PHP.
fn title(
    transaction: &phab_app_harbormaster::web::Transaction,
) -> Result<Option<TimelineTitle>, PageError> {
    if transaction.metadata_flag("core.create") {
        return Err(PageError::Fallback("files created by their edit form"));
    }
    // `renderValue()`.
    let value = |value: &Value| match value {
        Value::Null => Ok("<span class=\"phui-timeline-value\"></span>".to_owned()),
        Value::String(text) => Ok(format!(
            "<span class=\"phui-timeline-value\">{}</span>",
            escape(text)
        )),
        _ => Err(PageError::Fallback("an unusual file transaction")),
    };
    let nonempty = |value: &Value| value.as_str().is_some_and(|text| !text.is_empty());
    let (old, new) = (&transaction.old_value, &transaction.new_value);
    let text = match transaction.transaction_type.as_str() {
        "file:name" => format!(
            " updated the name for this file from \"{}\" to \"{}\".",
            value(old)?,
            value(new)?
        ),
        "file:alt" if !nonempty(old) => {
            format!(" set the alternate text for this file to {}.", value(new)?)
        }
        "file:alt" if !nonempty(new) => format!(
            " removed the alternate text for this file (was {}).",
            value(old)?
        ),
        "file:alt" => format!(
            " changed the alternate text for this file from {} to {}.",
            value(old)?,
            value(new)?
        ),
        _ => return Err(PageError::Fallback("a file transaction not ported")),
    };
    Ok(Some(TimelineTitle {
        text,
        icon: "fa-pencil",
        color: None,
        discard_object: false,
    }))
}

/// `getPolicy(CAN_VIEW)` of a file, and the icon and short name of the
/// global policies the header names.
fn view_policy(file: &File, config: &Config) -> Result<(&'static str, &'static str), PageError> {
    let policy = if file.is_builtin() || file.metadata_truthy("profile") {
        if config.allow_public() {
            "public"
        } else {
            "users"
        }
    } else {
        file.view_policy.as_str()
    };
    Ok(match policy {
        "public" => ("fa-globe", "Public"),
        "users" => ("fa-users", "All Users"),
        "admin" => ("fa-eye", "Administrators"),
        "no-one" => ("fa-ban", "No One"),
        _ => return Err(PageError::Fallback("view policies Rust can't describe")),
    })
}

/// The "Dimensions" panel: `getImageWidth()` and `getImageHeight()`, as
/// stored, when either is set.
fn dimensions(file: &File) -> Result<Option<String>, PageError> {
    let side = |key: &str| match file.metadata_value(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(number)) => number
            .as_u64()
            .map(Some)
            .ok_or(PageError::Fallback("image sizes Rust can't format")),
        Some(_) => Err(PageError::Fallback("image sizes Rust can't format")),
    };
    let (width, height) = (side("width")?, side("height")?);
    let truthy = |value: Option<u64>| value.is_some_and(|value| value != 0);
    if !truthy(width) && !truthy(height) {
        return Ok(None);
    }
    let (Some(width), Some(height)) = (width, height) else {
        return Err(PageError::Fallback("images with one dimension"));
    };
    Ok(Some(format!(
        "{}px \u{d7} {}px",
        files::group_thousands(width),
        files::group_thousands(height)
    )))
}

/// `PhabricatorTypeaheadTokenView::getWireFormat()` of a user's token.
fn user_token(user: &phab_auth::User) -> Value {
    let name = if user.real_name.is_empty() {
        user.user_name.clone()
    } else {
        format!("{} ({})", user.user_name, user.real_name)
    };
    json!([
        null,
        null,
        user.phid.as_str(),
        null,
        name,
        null,
        null,
        null,
        "fa-user",
        null,
        null,
        "blue",
        "object"
    ])
}

/// A row of the "Attached" tab: the object's handle and the attachment's
/// mode.
struct Attachment {
    object: Phid,
    handle: Handle,
    mode: String,
}

/// `PhabricatorFileAttachmentQuery` of the file, newest first: the
/// attachments to objects the viewer can see. Objects other than
/// revisions go to PHP.
async fn load_attachments<S: WebState>(
    state: &S,
    viewer: &WebUser,
    file: &File,
) -> Result<Vec<Attachment>, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT objectPHID, attachmentMode FROM {} WHERE filePHID = ? ORDER BY id DESC",
        database.table("file", "file_attachment")
    );
    let rows: Vec<(Phid, String)> = phab_db::sqlx::query(&sql)
        .bind(file.phid.as_str())
        .fetch_all(database.pool())
        .await
        .map_err(phab_db::DbError::from)?
        .iter()
        .map(|row| {
            Ok((
                Phid::new(phab_db::rows::text(row, "objectPHID")?),
                phab_db::rows::text(row, "attachmentMode")?,
            ))
        })
        .collect::<Result<_, phab_db::DbError>>()?;
    // Revisions, and the build logs archived into files.
    if rows.iter().any(|(object, _)| {
        object.phid_type() != PhidType::REVISION && object.as_str().get(5..9) != Some("HMCL")
    }) {
        return Err(PageError::Fallback(
            "files attached to objects other than revisions and build logs",
        ));
    }
    let objects: Vec<Phid> = rows.iter().map(|(object, _)| object.clone()).collect();
    let scope = Scope::new(state, viewer);
    let handles = crate::harbormaster::load_handles(state, &scope, &objects).await?;
    Ok(rows
        .into_iter()
        .filter_map(|(object, mode)| {
            let handle = handles.get(&object)?;
            // Objects the viewer can't see are left out.
            let uri = handle.uri.clone()?;
            Some(Attachment {
                handle: Handle {
                    phid: object.clone(),
                    name: handle.full_name.clone(),
                    uri,
                    closed: handle.closed,
                    is_user: false,
                },
                object,
                mode,
            })
        })
        .collect())
}

/// `newAttachmentsView()`.
fn attachments_table(resources: &mut Resources, file: &File, attachments: &[Attachment]) -> String {
    let mut rows = Vec::new();
    for attachment in attachments {
        let mode = match attachment.mode.as_str() {
            "attach" => "Attached".to_owned(),
            "reference" => "Referenced".to_owned(),
            other => format!("Unknown (\"{other}\")"),
        };
        let mut detach = Button {
            text: Some("Detach File".to_owned()),
            color: Some("grey"),
            size: Some("small"),
            icon_last: true,
            disabled: attachment.mode != "attach",
            ..Button::link(format!(
                "/file/ui/detach/{}/{}/",
                attachment.object, file.phid
            ))
        };
        detach.view.workflow = true;
        rows.push(vec![
            Some(crate::hovercard::handle_link(
                resources,
                &attachment.handle,
                false,
            )),
            Some(escape(&mode)),
            Some(detach.render(resources)),
        ]);
    }
    Table {
        headers: vec!["Attached To".to_owned(), "Mode".to_owned(), String::new()],
        column_classes: vec!["pri wide", "", ""],
        rows,
        zebra: true,
        ..Table::default()
    }
    .render(resources)
}

/// The events of a file's timeline as `/transactions/showolder/` answers
/// them: the page the cursor names, with the link to the next one, which
/// keeps the request's quote target. Files which don't load, the viewer
/// can't see, or the file page leaves to PHP (deleted, temporary or
/// partial) are PHP's.
pub(crate) async fn older_events<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    (phid, cursor, quote): (
        &Phid,
        Option<crate::herald::rule_page::TimelineCursor>,
        (Option<&str>, Option<&str>),
    ),
    resources: &mut Resources,
) -> Result<String, PageError> {
    viewer.require_application(state, APPLICATION).await?;
    let database = state.database();
    let details = files::details(database, std::slice::from_ref(phid))
        .await?
        .remove(phid)
        .ok_or(PageError::Fallback("objects which don't load"))?;
    if details.is_deleted || details.ttl.is_some() {
        return Err(PageError::Fallback("objects which don't load"));
    }
    let file = load_visible(state, viewer, phid)
        .await
        .map_err(|error| match error {
            PageError::Internal(error) => PageError::Internal(error),
            _ => PageError::Fallback("objects which don't load"),
        })?;
    if file.is_partial {
        return Err(PageError::Fallback("temporary and partial files"));
    }
    let transactions = phab_app_harbormaster::web::transactions(
        database,
        phab_app_harbormaster::web::TransactionTable::File,
        phid,
    )
    .await?;
    let scope = Scope::new(state, viewer);
    let timeline =
        PhuiTimeline::load_page(state, (&scope, viewer), (&transactions, cursor), title).await?;
    let chrome = Chrome::load(state, viewer, headers).await?;
    timeline.render_older(resources, &chrome, phid, quote)
}

/// `GET /F<id>` in the Phabricator style.
#[expect(
    clippy::too_many_lines,
    reason = "PHP renders it in one method, whose order the IDs and metadata follow"
)]
pub(crate) async fn render<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    id: i64,
    query: Option<&str>,
    selection: Selection<'_>,
) -> Result<Response, PageError> {
    // The controller reads no parameter.
    page::ignored_parameters(query, "query parameters")?;
    viewer.require_application(state, APPLICATION).await?;
    let database = state.database();
    let config = state.config();
    let phid = files::load_by_ids(database, &[id])
        .await?
        .into_iter()
        .next()
        .ok_or(PageError::NotFound)?
        .phid;
    let details = files::details(database, std::slice::from_ref(&phid))
        .await?
        .remove(&phid)
        .ok_or(PageError::NotFound)?;
    if details.is_deleted {
        return Err(PageError::NotFound);
    }
    let file = load_visible(state, viewer, &phid).await?;
    if details.ttl.is_some() || file.is_partial {
        return Err(PageError::Fallback("temporary and partial files"));
    }
    let transactions = phab_app_harbormaster::web::transactions(
        database,
        phab_app_harbormaster::web::TransactionTable::File,
        &phid,
    )
    .await?;
    let scope = Scope::new(state, viewer);
    let timeline = PhuiTimeline::load(state, (&scope, viewer), &transactions, title).await?;
    let attachments = load_attachments(state, viewer, &file).await?;
    let storage = Storage::load(database, phid.as_str())
        .await
        .map_err(method_error)?
        .ok_or(PageError::NotFound)?;
    if storage.engine != ENGINE_BLOB || storage.format != FORMAT_RAW {
        return Err(PageError::Fallback("storage Rust doesn't describe"));
    }
    let data = storage.load_data(database).await.map_err(method_error)?;
    let kind = Kind::of(&file, config, &data[..data.len().min(SNIPPET_LENGTH)])?;
    // The source engine highlights text with Pygments, when it shows.
    let source = if selected_engine(&kind, selection.engine)? == Engine::Source {
        let (name, config, data) = (file.name.clone(), config.clone(), data.clone());
        Some(
            tokio::task::spawn_blocking(move || SourceText::new(&name, &data, &config))
                .await
                .map_err(|error| PageError::Internal(Box::new(error)))??,
        )
    } else {
        None
    };
    let policy = view_policy(&file, config)?;
    let dimensions = dimensions(&file)?;
    // `hasAutomaticCapability()` and `isAutomaticallySubscribed()`: the
    // author.
    let can_edit = !viewer.is_anonymous() && file.author_phid.as_ref() == Some(&viewer.user.phid);
    // A logged-out visitor gets the "Log In to Comment" button when they
    // may see the edit form, nothing after a terminated timeline when not.
    let logged_out_form = if viewer.is_anonymous() {
        Some(crate::web_edit::logged_out_sees_edit_form(state, "files.file").await?)
    } else {
        None
    };
    let author = match &file.author_phid {
        Some(author) => object_curtain::load_user_refs(state, viewer, std::slice::from_ref(author))
            .await?
            .pop(),
        None => None,
    };
    let curtain = ObjectCurtain::load(state, viewer, &phid, can_edit).await?;
    let draft = comment::load_draft(
        state,
        ("file", "file_transaction"),
        &phid,
        &viewer.user.phid,
    )
    .await?;
    let chunk_threshold = files::storage::Engines::from_config(config)
        .map_err(|_| PageError::Fallback("file storage Rust can't describe"))?
        .chunk_threshold();
    let chrome = Chrome::load(state, viewer, headers).await?;

    let mut resources = Resources::new(0);
    // `newCurtainView()` gives the action list its ID, and
    // `setTransactionTimeline()` the comment its own.
    let action_list_id = resources.unique_id();
    let comment_id = resources.unique_id();
    let document_box = document_box(
        &mut resources,
        (&file, config, &data),
        &kind,
        source.as_ref(),
        selection,
    )?;

    // `PHUITwoColumnView`: the main column, the curtain, then the header.
    let mut main = document_box.render(&mut resources);
    let mut properties: Vec<(&str, String)> = super::properties(&file, config, &details, &storage)
        .into_iter()
        .map(|property| (property.name, escape(&property.value)))
        .collect();
    let mut metadata_box = ObjectBox::new();
    metadata_box.header_text = Some("File Metadata".to_owned());
    metadata_box.background = Some("phui-box-blue-property".to_owned());
    let (file_ref, attachments_ref) = (&file, &attachments);
    metadata_box.children = Box::new(move |resources: &mut Resources| {
        let properties = std::mem::take(&mut properties);
        layout::tab_group(
            resources,
            vec![
                Tab {
                    key: "details".to_owned(),
                    name: "Details".to_owned(),
                    content: Box::new(move |resources: &mut Resources| {
                        property_list(resources, &properties)
                    }),
                    color: None,
                },
                Tab {
                    key: "attached".to_owned(),
                    name: "Attached".to_owned(),
                    content: Box::new(move |resources: &mut Resources| {
                        attachments_table(resources, file_ref, attachments_ref)
                    }),
                    color: None,
                },
            ],
            "details",
            false,
        )
    });
    main.push_str(&metadata_box.render(&mut resources));
    // A logged-out visitor who can't see the comment form: no form, and a
    // timeline which terminates; otherwise the form's quote target.
    main.push_str(&if logged_out_form == Some(false) {
        timeline.render_terminated(&mut resources, &chrome, &phid, true)
    } else {
        timeline.render_quoted(
            &mut resources,
            &chrome,
            &phid,
            (&comment_id, &file.monogram()),
        )
    }?);
    // `renderCommentPanel()`: the author changes the subscribers; the
    // actions render with the form.
    let comment_actions = can_edit.then(|| {
        let values: Vec<(String, Value)> = curtain
            .subscriber_users()
            .into_iter()
            .map(|user| (user.phid.as_str().to_owned(), user_token(user)))
            .collect();
        vec![(
            "subscriberPHIDs".to_owned(),
            tokenizer_action(
                &mut resources,
                "subscriberPHIDs",
                "Change Subscribers",
                "PhabricatorMetaMTAMailableDatasource",
                "Type a user, project, package, or mailing list name...",
                None,
                &values,
            ),
        )]
    });
    let view_data = json!([]);
    if let Some(visible) = logged_out_form {
        if visible {
            // The file controller sets no request URI.
            main.push_str(&comment::login_to_comment(&mut resources, ""));
        }
    } else {
        main.push_str(&comment::render(
            &mut resources,
            &CommentForm {
                object_phid: &phid,
                action_uri: format!("/file/edit/{id}/comment/"),
                comment_id: &comment_id,
                csrf: &viewer.csrf_token,
                viewer_image: chrome.profile_image(),
                draft: &draft,
                chunk_threshold,
                submit: "Submit",
                actions: comment_actions.map(|actions| CommentActions {
                    actions,
                    groups: &[],
                    view_data: &view_data,
                    warning: None,
                }),
            },
        ));
    }

    // `buildCurtainView()`, then the actions of the event listeners.
    let mut actions = vec![if file.is_viewable_in_browser(config) {
        Action {
            icon: Some("fa-file-o".to_owned()),
            ..Action::link("View File", file.view_uri(config))
        }
    } else {
        Action {
            icon: Some("fa-download".to_owned()),
            sigils: vec!["download"],
            ..Action::link("Download File", file.download_uri(config))
        }
    }];
    actions.push(Action {
        icon: Some("fa-pencil".to_owned()),
        disabled: !can_edit,
        workflow: !can_edit,
        ..Action::link("Edit File", format!("/file/edit/{id}/"))
    });
    actions.push(Action {
        icon: Some("fa-times".to_owned()),
        disabled: !can_edit,
        workflow: true,
        ..Action::link("Delete File", format!("/file/delete/{id}/"))
    });
    actions.push(Action {
        icon: Some("fa-crop".to_owned()),
        ..Action::link("View Transforms", format!("/file/transforms/{id}/"))
    });
    actions.extend(curtain.actions());
    let mut panels = Vec::new();
    if let Some(author) = &author {
        let epoch = chrome.dual_datetime(&mut resources, details.date_created);
        let author_ref = object_curtain::user_ref(
            &mut resources,
            author,
            author.handle.phid == viewer.user.phid,
            Some(&epoch),
        );
        panels.push((
            "Authored By".to_owned(),
            object_curtain::ref_list(&mut resources, &author_ref),
        ));
    }
    panels.push((
        "Size".to_owned(),
        escape(&files::format_bytes(file.byte_size)),
    ));
    if let Some(dimensions) = dimensions {
        panels.push(("Dimensions".to_owned(), escape(&dimensions)));
    }
    let side = curtain.render(&mut resources, &action_list_id, &actions, panels);
    let header = Header {
        icon: Some("fa-file-o".to_owned()),
        action_list_id: Some(action_list_id),
        policy: Some((
            phid.as_str().to_owned(),
            policy.0.to_owned(),
            policy.1.to_owned(),
        )),
        ..Header::new(file.name.clone())
    }
    .render(&mut resources);
    let body = crate::phui::views::two_column(&mut resources, &[], &main, &side, &header);
    let monogram = file.monogram();
    let page = Page {
        title: file.name.clone(),
        application: &FILES,
        crumb_actions: Vec::new(),
        crumbs: vec![
            Crumb {
                name: FILES.name.to_owned(),
                href: Some("/file/".to_owned()),
                icon: Some(FILES.icon.to_owned()),
            },
            Crumb {
                name: monogram.clone(),
                href: Some(format!("/{monogram}")),
                icon: None,
            },
        ],
        crumbs_border: true,
        nav: None,
        application_menu: ENGINE.navigation_for(viewer, None),
        classes: Vec::new(),
    };
    let html = chrome.render(&mut resources, config, &page, &body, headers)?;
    Ok(page::html_response(config, headers, state.now(), html))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_ranges_are_parsed_as_php_parses_them() {
        assert_eq!(parse_lines("7").unwrap(), Some((7, 7)));
        assert_eq!(parse_lines("9-3").unwrap(), Some((3, 9)));
        assert_eq!(parse_lines("0").unwrap(), None);
        assert_eq!(parse_lines("4-0").unwrap(), None);
        assert_eq!(parse_lines("2-5000").unwrap(), Some((2, 1002)));
        assert!(matches!(
            parse_lines("99999999999999999999"),
            Err(PageError::Fallback(_))
        ));
    }

    fn kind(viewable: bool, image: bool, byte_size: u64) -> Kind {
        Kind {
            viewable,
            image,
            byte_size,
            ..Kind::default()
        }
    }

    #[test]
    fn images_are_viewed_as_images_then_pdfs_then_hexdumps() {
        let engines = engines_for(&kind(true, true, 3000));
        assert_eq!(
            engines,
            [Engine::Image, Engine::Pdf, Engine::Void, Engine::Hexdump]
        );
        let labels: Vec<_> = engines.iter().filter_map(|engine| engine.label()).collect();
        assert_eq!(labels, ["View as Image", "View as PDF", "View as Hexdump"]);
    }

    /// PHP's order for a text file (a Harbormaster log): the source
    /// engine first, then the hexdump, Remarkup and JSON engines.
    #[test]
    fn text_is_viewed_as_source() {
        let text = Kind {
            text: true,
            byte_size: 1369,
            ..Kind::default()
        };
        assert_eq!(
            engines_for(&text),
            [
                Engine::Source,
                Engine::Void,
                Engine::Hexdump,
                Engine::Remarkup,
                Engine::Json
            ]
        );
        let json = Kind {
            json: true,
            names: Names::of("a.json"),
            ..text
        };
        assert_eq!(engines_for(&json)[0], Engine::Json);
        assert!(is_probably_json(b"{\"a\": [1]}", 10).unwrap());
        assert!(!is_probably_json(b"3", 1).unwrap());
        assert!(!is_probably_json(b"{}", 100).unwrap());
    }

    #[test]
    fn binaries_are_void_documents() {
        assert_eq!(
            engines_for(&kind(false, false, 3000)),
            [Engine::Void, Engine::Hexdump]
        );
        // Hexdumps of large files are partial, images too large aren't.
        let large = kind(false, false, 2 * 1024 * 1024);
        assert_eq!(Engine::Hexdump.sort_vector(&large), (1, -500));
        assert_eq!(Engine::Hexdump.view_icon(&large), "fa-microchip");
        let huge = kind(true, true, 1 << 27);
        assert_eq!(Engine::Image.view_icon(&huge), "fa-times");
        assert_eq!(
            engines_for(&huge),
            [Engine::Void, Engine::Hexdump, Engine::Image, Engine::Pdf]
        );
    }
}
