//! The document engines (`PhabricatorDocumentEngine` and its subclasses)
//! and the view `PhabricatorDocumentRenderingEngine::newDocumentView()`
//! draws with them, shared by the file page ([`super::page`]) and
//! Diffusion's file pages, whose rendering engines differ in their URIs,
//! their blame and their symbols ([`RenderingEngine`]).
//!
//! Rust renders the image, audio, video, void, hexdump and source
//! engines, and the Jupyter engine's loading state; the PDF, Remarkup and
//! JSON engines, and the `encode` setting, are left to PHP.

use phab_app_files::{self as files, File};
use phab_core::Config;
use serde_json::{Value, json};

use crate::diff_html::escape;
use crate::error::PageError;
use crate::phui::views::{Button, Header, Icon, ObjectBox};
use crate::phui::{Attrs, Resources, div, phutil_tag};

/// `PhabricatorDocumentRef::getSnippet()`: how much of the file tells
/// whether it is text.
pub(crate) const SNIPPET_LENGTH: usize = 1024 * 1024;

/// The document engines, in the order `getAllEngines()` loads them (the
/// class map's, depth first: the text engines after `Remarkup`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Engine {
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
    pub(crate) fn key(self) -> &'static str {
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
    pub(crate) fn can_render_complete(self, kind: &Kind) -> bool {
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
pub(crate) struct Names {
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
pub(crate) struct Kind {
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
    pub(crate) fn of(file: &File, config: &Config, snippet: &[u8]) -> Result<Self, PageError> {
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

/// What the text engines render before the view is drawn: the source
/// engine's document (`PhabricatorSourceDocumentEngine`), its messages
/// and its lines, highlighted with Pygments unless the file is larger
/// than [`HIGHLIGHT_BYTE_LIMIT`]; the JSON engine's formatted lines; the
/// Remarkup engine's HTML. Pygments runs: call the constructors of
/// source and JSON from a blocking task.
#[derive(Debug, Clone, Default)]
pub(crate) struct SourceText {
    messages: String,
    lines: Vec<String>,
    /// The Remarkup engine's rendering, its marks not numbered yet.
    remarkup: Option<String>,
}

impl SourceText {
    /// The document of `data`, named `name`, highlighted in the language
    /// of the `highlight` setting when there is one
    /// (`highlightWithLanguage()`, whatever the size).
    pub(crate) fn new(
        name: &str,
        data: &[u8],
        config: &Config,
        highlight: Option<&str>,
    ) -> Result<Self, PageError> {
        if let Some(language) = highlight {
            let engine = crate::syntax::engine(config)?;
            let content = engine
                .highlight_source(Some(language.as_bytes()), data)
                .map_err(|unsupported| PageError::Fallback(unsupported.0))?;
            return Ok(Self {
                lines: crate::phui::source::split_lines(&content),
                ..Self::default()
            });
        }
        if data.len() > HIGHLIGHT_BYTE_LIMIT {
            let message = format!(
                "This file is larger than {}, so syntax highlighting was skipped.",
                files::format_bytes(u64::try_from(HIGHLIGHT_BYTE_LIMIT).unwrap_or(u64::MAX))
            );
            return Ok(Self {
                messages: div("document-engine-error", &escape(&message)),
                lines: crate::phui::source::split_lines(&phab_remarkup::Markup::text(data)),
                remarkup: None,
            });
        }
        // `highlightWithFilename()`.
        let engine = crate::syntax::engine(config)?;
        let language = engine.language_from_filename(name.as_bytes());
        let content = engine
            .highlight_source(language.as_deref(), data)
            .map_err(|unsupported| PageError::Fallback(unsupported.0))?;
        Ok(Self {
            lines: crate::phui::source::split_lines(&content),
            ..Self::default()
        })
    }

    /// `PhabricatorJSONDocumentEngine`: the document formatted by
    /// `PhutilJSON` and highlighted as JSON. Documents PHP explains with
    /// a message (invalid JSON, an empty list) are left to it, as are
    /// numbers `json_decode()` and serde read differently (floats, large
    /// integers).
    pub(crate) fn json(data: &[u8], config: &Config) -> Result<Self, PageError> {
        let unusual = || PageError::Fallback("JSON documents PHP formats with a message");
        let value: Value = serde_json::from_slice(data).map_err(|_| unusual())?;
        let formatted = match &value {
            // `if (!$data)`: an empty list is PHP's parse error.
            Value::Array(items) if items.is_empty() => return Err(unusual()),
            Value::Array(_) | Value::Object(_) => json_formatted(&value, 0)?,
            _ => return Err(unusual()),
        };
        // `preg_match('/^\s*\[/')` chooses `encodeAsList()`, which the
        // value's own kind gives here.
        let engine = crate::syntax::engine(config)?;
        let content = engine
            .highlight_source(Some(b"json"), format!("{formatted}\n").as_bytes())
            .map_err(|unsupported| PageError::Fallback(unsupported.0))?;
        Ok(Self {
            lines: crate::phui::source::split_lines(&content),
            ..Self::default()
        })
    }

    /// The Remarkup engine's document: `html`, a `PHUIRemarkupView` whose
    /// marks are still to number.
    pub(crate) fn remarkup(html: String) -> Self {
        Self {
            remarkup: Some(html),
            ..Self::default()
        }
    }
}

/// `PhutilJSON::encodeFormattedValue()`: objects and lists indented by two
/// spaces, scalars as `json_encode()` with `JSON_UNESCAPED_SLASHES` writes
/// them.
fn json_formatted(value: &Value, depth: usize) -> Result<String, PageError> {
    let pre = "  ".repeat(depth);
    let inner = "  ".repeat(depth + 1);
    Ok(match value {
        Value::Array(items) if items.is_empty() => "[]".to_owned(),
        Value::Object(entries) if entries.is_empty() => "{}".to_owned(),
        Value::Array(items) => {
            let lines: Vec<String> = items
                .iter()
                .map(|item| Ok(format!("{inner}{}", json_formatted(item, depth + 1)?)))
                .collect::<Result<_, PageError>>()?;
            format!("[\n{}\n{pre}]", lines.join(",\n"))
        }
        Value::Object(entries) => {
            let lines: Vec<String> = entries
                .iter()
                .map(|(key, item)| {
                    Ok(format!(
                        "{inner}{}: {}",
                        json_string(key),
                        json_formatted(item, depth + 1)?
                    ))
                })
                .collect::<Result<_, PageError>>()?;
            format!("{{\n{}\n{pre}}}", lines.join(",\n"))
        }
        Value::Null => "null".to_owned(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => match number.as_i64() {
            Some(integer) => integer.to_string(),
            None => {
                return Err(PageError::Fallback("JSON numbers PHP reads as floats"));
            }
        },
        Value::String(text) => json_string(text),
    })
}

/// `json_encode()` of a string with `JSON_UNESCAPED_SLASHES`: quotes,
/// backslashes and control characters escaped, other characters than
/// ASCII as UTF-16 escapes.
fn json_string(text: &str) -> String {
    use std::fmt::Write as _;
    let mut output = String::from("\"");
    for character in text.chars() {
        match character {
            '"' => output.push_str("\\\""),
            '\\' => output.push_str("\\\\"),
            '\u{8}' => output.push_str("\\b"),
            '\u{c}' => output.push_str("\\f"),
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            '\t' => output.push_str("\\t"),
            character if u32::from(character) < 0x20 || !character.is_ascii() => {
                let mut units = [0u16; 2];
                for unit in character.encode_utf16(&mut units) {
                    let _ = write!(output, "\\u{unit:04x}");
                }
            }
            character => output.push(character),
        }
    }
    output.push('"');
    output
}

/// `getEnginesForRef()` of a file which isn't text: the engines which can
/// render it, sorted (stably) by their vectors.
pub(crate) fn engines_for(kind: &Kind) -> Vec<Engine> {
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

/// What a rendering engine (`PhabricatorDocumentRenderingEngine`) gives
/// the views of a document and its ref: the URIs of each engine's
/// views, the blame URI (`willStageRef()`), the request's settings and
/// the symbols of the source view (`willRenderRef()`).
pub(crate) struct RenderingEngine<'a> {
    /// `newRefRenderURI()` of an engine key.
    pub(crate) engine_uri: &'a dyn Fn(&str) -> String,
    /// `newRefViewURI()` of an engine key.
    pub(crate) view_uri: &'a dyn Fn(&str) -> String,
    /// `getBlameURI()`: Diffusion's `blame` action.
    pub(crate) blame_uri: Option<String>,
    /// `$request->getStr('blame') !== 'off'`.
    pub(crate) blame: bool,
    /// The `encode` and `highlight` parameters (`getStr()`): the
    /// settings when they aren't empty, and the views' values.
    pub(crate) encode: Option<String>,
    pub(crate) highlight: Option<String>,
    /// `getSymbolMetadata()`: PHP's `array()` for files.
    pub(crate) symbols: Value,
}

impl RenderingEngine<'_> {
    /// `PhabricatorFileDocumentRenderingEngine` of a file.
    pub(crate) fn file_uris(file: &File) -> (impl Fn(&str) -> String, impl Fn(&str) -> String) {
        let (phid, id) = (file.phid.as_str().to_owned(), file.id);
        (
            move |key: &str| format!("/file/document/{key}/{phid}/"),
            move |key: &str| format!("/file/view/{id}/{key}/"),
        )
    }
}

/// `newDocument()` of the selected engine, for the engines Rust renders:
/// the image, audio, video, void, hexdump, PDF, JSON, Remarkup and
/// source engines.
#[expect(
    clippy::too_many_lines,
    reason = "one arm per engine, as PHP's classes"
)]
fn document(
    resources: &mut Resources,
    engine: Engine,
    kind: &Kind,
    (file, config, data): (&File, &Config, &[u8]),
    (source_text, rendering): (Option<&SourceText>, &RenderingEngine<'_>),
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
        // `newTextDocumentContent()`, without an encoding message: every
        // line blamed when there is a blame URI and blame is on.
        Engine::Source => {
            let text = source_text.ok_or(PageError::Fallback("text Rust didn't highlight"))?;
            let view = crate::phui::source::render_view(
                resources,
                &text.lines,
                &crate::phui::source::SourceView {
                    uri: None,
                    highlights: lines,
                    blame: rendering.blame_uri.is_some() && rendering.blame,
                    symbols: rendering.symbols.clone(),
                },
            );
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
        // `PhabricatorPDFDocumentEngine`: a `PhabricatorFileLinkView` of
        // the file, without its PHID (no lightbox).
        Engine::Pdf => div("document-engine-pdf", &file_link(resources, file, &source)),
        // `newTextDocumentContent()` of the formatted JSON, without blame.
        Engine::Json => {
            let text = source_text.ok_or(PageError::Fallback("JSON Rust didn't format"))?;
            let view = crate::phui::source::render_view(
                resources,
                &text.lines,
                &crate::phui::source::SourceView {
                    uri: None,
                    highlights: lines,
                    blame: false,
                    symbols: rendering.symbols.clone(),
                },
            );
            div("document-engine-text", &view)
        }
        // A `PHUIRemarkupView` of the text.
        Engine::Remarkup => {
            let mut html = source_text
                .and_then(|text| text.remarkup.clone())
                .ok_or(PageError::Fallback("Remarkup Rust didn't render"))?;
            crate::remarkup::number_marks(resources, &mut html);
            resources.require("phabricator-remarkup-css");
            div(
                "document-engine-remarkup",
                &div("phabricator-remarkup", &html),
            )
        }
        Engine::Jupyter => unreachable!("rendered later"),
    })
}

/// `FileTypeIcon::getFileIcon()`: by the extension of `pathinfo()`.
fn file_type_icon(name: &str) -> &'static str {
    // `pathinfo()`: the base name, then what follows its last dot.
    let base = name
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or_default();
    let extension = base.rsplit_once('.').map(|(_, extension)| extension);
    match extension {
        Some("psd" | "ai") => "fa-file-image-o",
        Some("conf") => "fa-wrench",
        Some("wav" | "mp3" | "aiff") => "fa-file-sound-o",
        Some("m4v" | "mov") => "fa-file-movie-o",
        Some("sql" | "db") => "fa-database",
        Some("xls" | "csv") => "fa-file-excel-o",
        Some("ics") => "fa-calendar",
        Some("zip" | "tar" | "bz" | "tgz" | "gz") => "fa-file-archive-o",
        Some("png" | "jpg" | "bmp" | "gif") => "fa-file-picture-o",
        Some("doc" | "docx") => "fa-file-word-o",
        Some("pdf") => "fa-file-pdf-o",
        _ => "fa-file-text-o",
    }
}

/// `PhabricatorFileLinkView` of the PDF engine: the file's name, size and
/// icon, linked to `uri`; no PHID, no download link.
fn file_link(resources: &mut Resources, file: &File, uri: &str) -> String {
    resources.require("phabricator-remarkup-css");
    resources.require("phui-lightbox-css");
    let icon = Icon::new(file_type_icon(&file.name))
        .class("phabricator-remarkup-embed-layout-icon")
        .render(resources);
    let span = |class: &str, text: &str| {
        phutil_tag("span", &Attrs::new().with("class", class), Some(text))
    };
    let inner = span(
        "phabricator-remarkup-embed-layout-info-block",
        &format!(
            "{}{}",
            span(
                "phabricator-remarkup-embed-layout-name",
                &escape(&file.name)
            ),
            span(
                "phabricator-remarkup-embed-layout-info",
                &escape(&files::format_bytes(file.byte_size))
            )
        ),
    );
    // `AphrontTagView` appends its own (empty) classes after a space.
    phutil_tag(
        "a",
        &Attrs::new()
            .with("href", uri)
            .with("target", "_blank")
            .with("rel", "noreferrer")
            .with("class", "phabricator-remarkup-embed-layout-link "),
        Some(&format!("{icon}{inner}")),
    )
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
pub(crate) fn selected_engine(kind: &Kind, key: Option<&str>) -> Result<Engine, PageError> {
    let engines = engines_for(kind);
    key.and_then(|key| engines.iter().find(|engine| engine.key() == key))
        .or_else(|| engines.first())
        .copied()
        .ok_or(PageError::Fallback("files no engine renders"))
}

/// `newDocumentView()`: the "View Options" and the selected engine's
/// document, in a box whose header renders later.
pub(crate) fn document_box(
    resources: &mut Resources,
    (file, config, data): (&File, &Config, &[u8]),
    kind: &Kind,
    (source, rendering): (Option<&SourceText>, &RenderingEngine<'_>),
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
            "engineURI": (rendering.engine_uri)(key),
            "viewURI": (rendering.view_uri)(key),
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
        (source, rendering),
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
    let meta = view_options(&viewport_id, engine, &views, rendering);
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
fn view_options(
    viewport_id: &str,
    engine: Engine,
    views: &[Value],
    rendering: &RenderingEngine<'_>,
) -> Value {
    json!({
        "viewportID": viewport_id,
        "viewKey": engine.key(),
        "views": views,
        "encode": {
            "icon": "fa-font",
            "name": "Change Text Encoding...",
            "uri": "/services/encoding/",
            "value": rendering.encode,
        },
        "highlight": {
            "icon": "fa-lightbulb-o",
            "name": "Highlight As...",
            "uri": "/services/highlight/",
            "value": rendering.highlight,
        },
        "blame": {
            "icon": "fa-backward",
            "hide": "Hide Blame",
            "show": "Show Blame",
            "uri": rendering.blame_uri,
            "enabled": rendering.blame,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_is_formatted_as_phutil_json_formats_it() {
        let value: Value =
            serde_json::from_str(r#"{"a": [1, {"b": null}, []], "c": {}, "d": "x/\u00e9\""}"#)
                .unwrap();
        assert_eq!(
            json_formatted(&value, 0).unwrap(),
            "{\n  \"a\": [\n    1,\n    {\n      \"b\": null\n    },\n    []\n  ],\n  \
             \"c\": {},\n  \"d\": \"x/\\u00e9\\\"\"\n}"
        );
        let float: Value = serde_json::from_str("[1.5]").unwrap();
        assert!(matches!(
            json_formatted(&float, 0),
            Err(PageError::Fallback(_))
        ));
    }

    #[test]
    fn file_icons_follow_the_extension() {
        assert_eq!(file_type_icon("doc.pdf"), "fa-file-pdf-o");
        assert_eq!(file_type_icon("images/logo.png"), "fa-file-picture-o");
        assert_eq!(file_type_icon("README"), "fa-file-text-o");
        assert_eq!(file_type_icon("a.b/c"), "fa-file-text-o");
    }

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
