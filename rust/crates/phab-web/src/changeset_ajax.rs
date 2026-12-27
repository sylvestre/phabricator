//! The Ajax answer of `/differential/changeset/`, which PHP's revision
//! and diff pages load each changeset and its "show more" context with
//! (`DifferentialChangesetParser::newChangesetResponse()`): the side by
//! side markup of `DifferentialChangesetTwoUpRenderer`, its state and
//! its Javelin metadata, as PHP's JSON.
//!
//! A changeset shown alone is answered from the parse cache PHP stored
//! when it rendered the changeset (`differential_changeset_parse_cache`),
//! whose lines are highlighted already; Rust never writes it. Without a
//! cache PHP would use, and for comparisons between two changesets
//! (`ref=<id>/<vs>`), which PHP never caches, the changeset is parsed and
//! highlighted with Pygments, as PHP does ([`crate::changeset_parse`],
//! [`Comparison`]). The inline comments of either side show in their
//! scaffolds after the rows ([`crate::changeset_inlines`], [`Comments`]),
//! with the synthetic comments of the build's lint messages; the build's
//! test coverage shows in the side by side renderer's last column, and
//! the property changes (file modes, MIME types, sizes) in a table above
//! a top-level render. Both renderers are ported, the unified one with
//! its simple mode (inline suggestions). Notebooks render as the Jupyter
//! engine's blocks (`renderDocumentEngineBlocks()`, [`Notebook`]), without
//! inline comments.
//! What isn't ported is left to PHP (`421`), before anything is written:
//! other versions of the cache, view state the request changes or the
//! cache doesn't hold (highlighting, encodings, document engines), other
//! document engines (JSON), notebooks with inline comments, in
//! comparisons or alone on a page, binary and other non-text changesets,
//! and text which isn't UTF-8.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;

use md5::{Digest as _, Md5};
use phab_db::phpser::{self, Key, Value as Php};
use phab_diff::{ChangeType, Changeset, FileType};
use serde_json::{Map, Value, json};

use crate::changeset_inlines::{self, Inline, PhpInt};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::phui::Resources;

/// `DifferentialChangesetParser::CACHE_VERSION`: 16 since Bug 2099207,
/// whose caches hold the lines with their URLs linked
/// (`DifferentialSourceLinkifier`); PHP renders the older ones again.
const CACHE_VERSION: i64 = 16;

/// `DifferentialChangesetParser::HIGHLIGHT_BYTE_LIMIT`.
const HIGHLIGHT_BYTE_LIMIT: u64 = 262_144;

/// Changesets with more changed lines are behind a shield.
const LARGE_CHANGE_LINES: i64 = 2500;

/// `getCacheableProperties()`: a cache without one of them is ignored.
const CACHEABLE_PROPERTIES: [&str; 12] = [
    "visible",
    "new",
    "old",
    "intra",
    "depthOnlyLines",
    "newRender",
    "oldRender",
    "specialAttributes",
    "hunkStartLines",
    "cacheVersion",
    "cacheHost",
    "highlightingDisabled",
];

/// `renderShowContextLinks()`'s block size.
const BLOCK_SIZE: i64 = 20;

fn unsupported(reason: &'static str) -> PageError {
    PageError::Fallback(reason)
}

/// A rendered line: HTML (`PhutilSafeHTML`) or text, which markup
/// escapes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Html {
    Safe(String),
    Text(String),
}

impl Html {
    fn markup(&self) -> String {
        match self {
            Self::Safe(html) => html.clone(),
            Self::Text(text) => escape(text),
        }
    }
}

/// A line of one side (`DifferentialHunkParser` line data).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LineSpec {
    /// `type`: `+`, `-`, `\`, or empty for context.
    pub(crate) kind: Option<String>,
    pub(crate) line: Option<i64>,
    /// Whether PHP holds the line number as a string (the first line of a
    /// hunk, from MySQL); `None` when Rust parsed the hunks and doesn't
    /// know.
    pub(crate) line_is_text: Option<bool>,
    pub(crate) text: String,
}

impl LineSpec {
    /// `if ($line['type'])`.
    fn has_type(&self) -> bool {
        self.kind
            .as_deref()
            .is_some_and(|kind| !kind.is_empty() && kind != "0")
    }

    fn is_no_newline(&self) -> bool {
        self.kind.as_deref() == Some("\\")
    }
}

/// The cached parse of a changeset (`getCacheableProperties()`).
#[derive(Debug, Clone, Default)]
pub(crate) struct ParseCache {
    pub(crate) visible: HashSet<i64>,
    /// The rows of each side, `None` where the side has no line; the
    /// length is `count()`.
    pub(crate) old: Vec<(i64, Option<LineSpec>)>,
    pub(crate) new: Vec<(i64, Option<LineSpec>)>,
    pub(crate) depth_only: HashMap<i64, String>,
    pub(crate) old_render: Option<HashMap<i64, Html>>,
    pub(crate) new_render: Option<HashMap<i64, Html>>,
    pub(crate) special: HashMap<String, bool>,
    /// The old line numbers hunks start at, in their order.
    pub(crate) hunk_starts: Vec<i64>,
    pub(crate) highlighting_disabled: bool,
}

fn utf8(bytes: &[u8]) -> Result<String, PageError> {
    String::from_utf8(bytes.to_vec()).map_err(|_| unsupported("changesets which aren't UTF-8"))
}

fn int_key(key: &Key) -> Result<i64, PageError> {
    match key {
        Key::Int(value) => Ok(*value),
        Key::Str(_) => Err(unsupported("an unusual parse cache")),
    }
}

fn entries(value: &Php) -> Result<&[(Key, Php)], PageError> {
    match value {
        Php::Array(entries) => Ok(entries),
        _ => Err(unsupported("an unusual parse cache")),
    }
}

/// PHP's truthiness of a cached scalar.
fn truthy(value: &Php) -> bool {
    match value {
        Php::Null => false,
        Php::Bool(flag) => *flag,
        Php::Int(value) => *value != 0,
        Php::Float(value) => *value != 0.0,
        Php::Str(bytes) => !bytes.is_empty() && bytes != b"0",
        Php::Array(entries) => !entries.is_empty(),
        Php::Object { .. } => true,
    }
}

/// A line number stored as a string: the canonical decimal of an
/// integer.
fn decimal(digits: &[u8]) -> Result<i64, PageError> {
    std::str::from_utf8(digits)
        .ok()
        .and_then(|text| {
            text.parse::<i64>()
                .ok()
                .filter(|value| value.to_string() == text)
        })
        .ok_or(unsupported("an unusual parse cache"))
}

fn line_spec(value: &Php) -> Result<Option<LineSpec>, PageError> {
    if *value == Php::Null {
        return Ok(None);
    }
    let field = |name: &str| value.get(&Key::from(name));
    let kind = match field("type") {
        None | Some(Php::Null) => None,
        Some(Php::Str(bytes)) => Some(utf8(bytes)?),
        Some(_) => return Err(unsupported("an unusual parse cache")),
    };
    let (line, line_is_text) = match field("line") {
        None | Some(Php::Null) => (None, None),
        Some(Php::Int(line)) => (Some(*line), Some(false)),
        // The first line of a hunk numbers from the hunk's offset, as
        // MySQL gives it: a string, which PHP prints as it would the
        // integer.
        Some(Php::Str(digits)) => (Some(decimal(digits)?), Some(true)),
        Some(_) => return Err(unsupported("an unusual parse cache")),
    };
    let text = match field("text") {
        Some(Php::Str(bytes)) => utf8(bytes)?,
        None | Some(Php::Null) => String::new(),
        Some(_) => return Err(unsupported("an unusual parse cache")),
    };
    Ok(Some(LineSpec {
        kind,
        line,
        line_is_text,
        text,
    }))
}

fn lines(value: &Php) -> Result<Vec<(i64, Option<LineSpec>)>, PageError> {
    entries(value)?
        .iter()
        .map(|(key, value)| Ok((int_key(key)?, line_spec(value)?)))
        .collect()
}

fn render_lines(value: &Php) -> Result<Option<HashMap<i64, Html>>, PageError> {
    if *value == Php::Null {
        return Ok(None);
    }
    let safe_content = phpser::private("PhutilSafeHTML", "content");
    let mut render = HashMap::new();
    for (key, line) in entries(value)? {
        let html = match line {
            Php::Str(bytes) => Html::Text(utf8(bytes)?),
            Php::Object { class, properties } if class == "PhutilSafeHTML" => {
                let content = properties
                    .iter()
                    .find(|(name, _)| *name == safe_content)
                    .and_then(|(_, value)| value.as_bytes())
                    .ok_or(unsupported("an unusual parse cache"))?;
                Html::Safe(utf8(content)?)
            }
            Php::Null => continue,
            _ => return Err(unsupported("an unusual parse cache")),
        };
        render.insert(int_key(key)?, html);
    }
    Ok(Some(render))
}

impl ParseCache {
    /// `loadCache()` of a stored cache for a top-level render
    /// (`top_level`) without inline comments; `None` when PHP would
    /// reparse the changeset.
    pub(crate) fn decode(data: &[u8], top_level: bool) -> Result<Option<Self>, PageError> {
        // Old JSON caches are ignored.
        if data.first() == Some(&b'{') {
            return Ok(None);
        }
        let Ok(value) = phpser::unserialize_objects(data) else {
            return Ok(None);
        };
        let Php::Array(found) = &value else {
            return Ok(None);
        };
        if found.is_empty() {
            return Ok(None);
        }
        let field = |name: &str| value.get(&Key::from(name));
        if CACHEABLE_PROPERTIES.iter().any(|key| field(key).is_none()) {
            return Ok(None);
        }
        if field("cacheVersion") != Some(&Php::Int(CACHE_VERSION)) {
            return Ok(None);
        }
        let new_render = field("newRender").unwrap_or(&Php::Null);
        // A partial cache of a shielded file.
        if *new_render == Php::Null && !top_level {
            return Ok(None);
        }
        let empty = Php::Array(Vec::new());
        let get = |name: &str| field(name).unwrap_or(&empty);
        // `isset()`: any value but `null`.
        let visible = entries(get("visible"))?
            .iter()
            .filter(|(_, shown)| *shown != Php::Null)
            .map(|(key, _)| int_key(key))
            .collect::<Result<_, _>>()?;
        let depth_only = entries(get("depthOnlyLines"))?
            .iter()
            .map(|(key, value)| {
                let kind = value
                    .as_bytes()
                    .ok_or(unsupported("an unusual parse cache"))?;
                Ok((int_key(key)?, utf8(kind)?))
            })
            .collect::<Result<_, PageError>>()?;
        let special = entries(get("specialAttributes"))?
            .iter()
            .map(|(key, value)| match key {
                Key::Str(name) => Ok((utf8(name)?, truthy(value))),
                Key::Int(_) => Err(unsupported("an unusual parse cache")),
            })
            .collect::<Result<_, PageError>>()?;
        let hunk_starts = entries(get("hunkStartLines"))?
            .iter()
            .map(|(key, _)| int_key(key))
            .collect::<Result<_, _>>()?;
        Ok(Some(Self {
            visible,
            old: lines(get("old"))?,
            new: lines(get("new"))?,
            depth_only,
            old_render: render_lines(field("oldRender").unwrap_or(&Php::Null))?,
            new_render: render_lines(new_render)?,
            special,
            hunk_starts,
            highlighting_disabled: field("highlightingDisabled").is_some_and(truthy),
        }))
    }

    fn special(&self, name: &str) -> bool {
        self.special.get(name).copied().unwrap_or(false)
    }
}

/// What the request asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Request {
    /// `ref`, as given.
    pub(crate) reference: String,
    /// `parseRangeSpecification()` of `range`.
    pub(crate) range: (Option<i64>, Option<i64>, Vec<i64>),
}

/// `parseRangeSpecification()`: `start-length`, then an optional
/// `start-length` of rows to show.
pub(crate) fn parse_range(spec: Option<&str>) -> (Option<i64>, Option<i64>, Vec<i64>) {
    let Some(spec) = spec.filter(|spec| !spec.is_empty() && *spec != "0") else {
        return (None, None, Vec::new());
    };
    let pair = |part: &str| -> Option<(i64, i64)> {
        let (start, len) = part.split_once('-')?;
        let digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
        if !digits(start) || !digits(len) {
            return None;
        }
        Some((start.parse().ok()?, len.parse().ok()?))
    };
    let (range, mask) = match spec.split_once('/') {
        Some((range, mask)) => (range, Some(mask)),
        None => (spec, None),
    };
    let Some((start, len)) = pair(range) else {
        return (None, None, Vec::new());
    };
    let mask = match mask.map(pair) {
        None => Vec::new(),
        Some(None) => return (None, None, Vec::new()),
        Some(Some((from, length))) => (from..from + length).collect(),
    };
    (Some(start), Some(len), mask)
}

/// `PhutilNumber` in English: digits grouped by thousands.
fn number(value: i64) -> String {
    let digits = value.unsigned_abs().to_string();
    let mut grouped = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    if value < 0 {
        format!("-{grouped}")
    } else {
        grouped
    }
}

/// `basename()` of a path.
fn basename(path: &str) -> &str {
    path.trim_end_matches('/').rsplit('/').next().unwrap_or("")
}

/// `dirname()` of an absolute path.
fn dirname(path: &str) -> String {
    let trimmed = path.trim_end_matches('/');
    match trimmed.rfind('/') {
        Some(0) | None => "/".to_owned(),
        Some(index) => trimmed[..index].trim_end_matches('/').to_owned(),
    }
}

/// The side by side renderer, for one changeset shown alone (no
/// comparison): the left side is its old file, the right its new one.
pub(crate) struct TwoUp<'a> {
    changeset: &'a Changeset,
    /// `getLineIDPrefixes()`: the left and the right side's.
    prefixes: (String, String),
    /// The lines the originals of a comparison changed, on each side
    /// (`diffOriginals()`); others are "rebase" lines.
    highlights: Option<&'a (BTreeSet<i64>, BTreeSet<i64>)>,
    cache: &'a ParseCache,
    reference: &'a str,
    /// The encoding of the first hunk (`getDataEncoding()`).
    encoding: Option<&'a str>,
    is_top_level: bool,
    is_undershield: bool,
    gaps: Vec<(i64, i64)>,
    mask: HashSet<i64>,
    /// The unified renderer (`DifferentialChangesetOneUpRenderer`)
    /// instead of the side by side one.
    one_up: bool,
    /// The unified renderer's simple mode (`setSimpleMode()`): only the
    /// text of each line, in a plain table (inline suggestions).
    simple: bool,
    /// The inline comments shown, in threaded order, with the side they
    /// show on (`true`: the right), and the views' context.
    comments: Vec<(Inline, bool)>,
    inline_context: Option<&'a changeset_inlines::Context>,
    /// The test coverage of the right side's lines (`setCodeCoverage()`):
    /// a character per line.
    coverage: Option<&'a [u8]>,
    /// The comments by the line they display on, on each side.
    old_comments: HashMap<i64, Vec<usize>>,
    new_comments: HashMap<i64, Vec<usize>>,
    /// Whether a document engine renders the blocks: its messages replace
    /// the highlighting one (none for notebooks Rust renders).
    document_blocks: bool,
}

/// A piece of the table: a row, or the comments of a scaffold, which PHP
/// renders when it joins the rows, after them all.
enum Piece {
    Html(String),
    Scaffold(Vec<(usize, bool)>),
}

impl TwoUp<'_> {
    fn copy_lines(&self) -> Result<HashMap<i64, (String, i64, String)>, PageError> {
        let Some(lines) = self.changeset.metadata.get("copy:lines") else {
            return Ok(HashMap::new());
        };
        let unusual = || unsupported("unusual copied lines");
        let map = match lines {
            Value::Object(map) => map,
            Value::Array(list) if list.is_empty() => return Ok(HashMap::new()),
            _ => return Err(unusual()),
        };
        let mut copied = HashMap::new();
        for (line, spec) in map {
            let line: i64 = line.parse().map_err(|_| unusual())?;
            let Some([file, orig_line, kind]) = spec.as_array().map(Vec::as_slice) else {
                return Err(unusual());
            };
            let orig_line = match orig_line {
                Value::Number(number) => number.as_i64().ok_or_else(unusual)?,
                Value::String(text) => text.parse().map_err(|_| unusual())?,
                _ => return Err(unusual()),
            };
            let (Some(file), Some(kind)) = (file.as_str(), kind.as_str()) else {
                return Err(unusual());
            };
            copied.insert(line, (file.to_owned(), orig_line, kind.to_owned()));
        }
        Ok(copied)
    }

    fn line(side: &[(i64, Option<LineSpec>)], row: i64) -> Option<&LineSpec> {
        side.iter()
            .find(|(key, _)| *key == row)
            .and_then(|(_, spec)| spec.as_ref())
    }

    /// `getScopeEngine()`: none when context is missing.
    fn scope_engine(&self) -> Result<Option<ScopeEngine>, PageError> {
        if !self.cache.hunk_starts.is_empty() {
            return Ok(None);
        }
        let mut text_map = BTreeMap::new();
        for (_, spec) in &self.cache.new {
            if let Some(spec) = spec
                && let Some(line) = spec.line
            {
                text_map.insert(line, spec.text.clone());
            }
        }
        // PHP throws on a map which isn't `1..n`.
        if text_map
            .keys()
            .enumerate()
            .any(|(index, line)| i64::try_from(index + 1).ok() != Some(*line))
        {
            return Err(unsupported("changesets whose lines aren't contiguous"));
        }
        Ok(Some(ScopeEngine::new(
            text_map.into_values().collect::<Vec<_>>(),
        )))
    }

    fn render_show_context_link(
        meta: &mut Resources,
        is_all: bool,
        range: &str,
        text: &str,
    ) -> String {
        let id = meta.add_metadata(
            json!({"type": if is_all { json!("all") } else { Value::Null }, "range": range}),
        );
        format!(
            "<a href=\"#\" data-mustcapture=\"1\" data-sigil=\"show-more\" data-meta=\"{id}\">{}</a>",
            escape(text)
        )
    }

    /// `renderShowContextLinks()` for lines.
    fn render_show_context_links(
        meta: &mut Resources,
        top: i64,
        len: i64,
        changeset_length: i64,
    ) -> String {
        Self::render_show_context_links_of(meta, (top, len, changeset_length), false)
    }

    /// `renderShowContextLinks()` for lines, or for the blocks of a
    /// document engine (`$is_blocks`).
    fn render_show_context_links_of(
        meta: &mut Resources,
        (top, len, changeset_length): (i64, i64, i64),
        is_blocks: bool,
    ) -> String {
        let (one, many) = if is_blocks {
            ("Block", "Blocks")
        } else {
            ("Line", "Lines")
        };
        let end = (top + len) - BLOCK_SIZE;
        let is_large_block = len > BLOCK_SIZE * 2;
        let block = number(BLOCK_SIZE);
        let mut links = Vec::new();
        if is_large_block {
            let text = if top == 0 {
                format!("Show First {block} {many}")
            } else {
                format!("\u{25B2} Show {block} {many}")
            };
            links.push(Self::render_show_context_link(
                meta,
                false,
                &format!("{top}-{len}/{top}-20"),
                &text,
            ));
        }
        let text = if len == 1 {
            format!("Show {one}")
        } else {
            format!("Show All {} {many}", number(len))
        };
        links.push(Self::render_show_context_link(
            meta,
            true,
            &format!("{top}-{len}/{top}-{len}"),
            &text,
        ));
        if is_large_block {
            let text = if top + len >= changeset_length {
                format!("Show Last {block} {many}")
            } else {
                format!("\u{25BC} Show {block} {many}")
            };
            links.push(Self::render_show_context_link(
                meta,
                false,
                &format!("{top}-{len}/{end}-20"),
                &text,
            ));
        }
        links.join(" \u{2022} ")
    }

    fn wrap_change_in_table(&self, content: &str) -> String {
        // `phutil_implode_html()` of no rows is `""` (`phutil_safe_html()`
        // keeps an empty string), which `wrapChangeInTable()` drops: a
        // range without rows renders nothing.
        if content.is_empty() {
            return String::new();
        }
        if self.one_up {
            return format!(
                "<table class=\"differential-diff remarkup-code PhabricatorMonospaced \
                 diff-1up\" data-sigil=\"differential-diff\"><colgroup><col class=\"num\" />\
                 <col class=\"num\" /><col class=\"copy\" /><col class=\"unified\" />\
                 </colgroup>{content}</table>"
            );
        }
        format!(
            "<table class=\"differential-diff remarkup-code PhabricatorMonospaced diff-2up\" \
             data-sigil=\"differential-diff intercept-copy\"><colgroup><col class=\"num\" />\
             <col class=\"left\" /><col class=\"num\" /><col class=\"copy\" />\
             <col class=\"right\" /><col class=\"cov\" /></colgroup>{content}</table>"
        )
    }

    /// The "show more" row of the gap `(top, len)` at row `ii`.
    fn render_gap_row(
        &self,
        meta: &mut Resources,
        scope_engine: Option<&ScopeEngine>,
        (ii, top, len): (i64, i64, i64),
        rows: i64,
    ) -> Result<String, PageError> {
        let cache = self.cache;
        let contents = Self::render_show_context_links(meta, top, len, rows);
        let is_last_block = ii + len >= rows;
        let mut context_line = None;
        let mut context_text = None;
        if !is_last_block && let Some(engine) = scope_engine {
            let target = Self::line(&cache.new, ii + len)
                .and_then(|spec| spec.line)
                .ok_or(unsupported("gaps before removed lines"))?;
            context_line = engine.scope_start(target);
            if let Some(line) = context_line {
                // `getNewLineToOffsetMap()`: the last row of the line.
                let offset = cache
                    .new
                    .iter()
                    .rev()
                    .find(|(_, spec)| spec.as_ref().and_then(|spec| spec.line) == Some(line))
                    .map(|(offset, _)| *offset)
                    .ok_or(unsupported("scopes PHP can't find"))?;
                let empty = HashMap::new();
                let new_render = cache.new_render.as_ref().unwrap_or(&empty);
                // `phutil_safe_html()` of either.
                context_text = match new_render.get(&offset) {
                    Some(Html::Safe(html) | Html::Text(html)) => Some(html.clone()),
                    None => return Err(unsupported("scopes PHP can't render")),
                };
            }
        }
        let data_n = context_line.map_or_else(String::new, |line| format!(" data-n=\"{line}\""));
        Ok(format!(
            "<tr data-sigil=\"context-target\"><td class=\"show-context-line n \
             left-context\"></td><td class=\"show-more\">{contents}</td><td \
             class=\"show-context-line n\"{data_n}></td><td colspan=\"3\" \
             class=\"show-context\">{}</td></tr>",
            context_text.unwrap_or_default()
        ))
    }

    /// The copy gutter of a changed line: whether it was moved or copied
    /// from elsewhere (`copy:lines`).
    fn copy_cell(
        meta: &mut Resources,
        copied: Option<&(String, i64, String)>,
        not_copied: bool,
    ) -> String {
        let Some((orig_file, orig_line, orig_type)) = copied.filter(|_| !not_copied) else {
            return "<td class=\"copy\"></td>".to_owned();
        };
        let is_move = orig_type == "-";
        let mut title = if is_move {
            "Moved from ".to_owned()
        } else {
            "Copied from ".to_owned()
        };
        if orig_file.is_empty() {
            let _ = write!(title, "line {orig_line}");
        } else {
            let _ = write!(
                title,
                "{}:{orig_line} in dir {}",
                basename(orig_file),
                dirname(&format!("/{orig_file}"))
            );
        }
        let class = if is_move { "new-move" } else { "new-copy" };
        let id = meta.add_metadata(json!({"msg": title}));
        format!("<td class=\"copy {class}\" data-meta=\"{id}\"></td>")
    }

    /// The row of display row `ii`.
    fn render_line_row(
        &self,
        meta: &mut Resources,
        copy_lines: &HashMap<i64, (String, i64, String)>,
        ii: i64,
    ) -> (Option<i64>, Option<i64>, String) {
        let cache = self.cache;
        let empty = HashMap::new();
        let old_render = cache.old_render.as_ref().unwrap_or(&empty);
        let new_render = cache.new_render.as_ref().unwrap_or(&empty);
        let old_line = Self::line(&cache.old, ii);
        let new_line = Self::line(&cache.new, ii);

        let mut o_num = None;
        let mut o_classes = "";
        let mut o_text = None;
        // `$original && !isset($highlight[$num])`.
        let rebase = |is_new: bool, line: Option<i64>| {
            self.highlights.is_some_and(|(old, new)| {
                let side = if is_new { new } else { old };
                !line.is_some_and(|line| side.contains(&line))
            })
        };
        if let Some(spec) = old_line {
            o_num = spec.line;
            o_text = old_render.get(&ii).map(Html::markup);
            if spec.has_type() {
                o_classes = if spec.is_no_newline() {
                    o_text = Some(escape(&spec.text));
                    "comment"
                } else if rebase(false, o_num) {
                    "old-rebase"
                } else if new_line.is_none() {
                    "old old-full"
                } else if cache.depth_only.get(&ii).map(String::as_str) == Some(">") {
                    ""
                } else {
                    "old"
                };
            }
        }

        let mut n_copy = "<td class=\"copy\" />".to_owned();
        let mut n_cov = String::new();
        let mut n_colspan = 2;
        let mut n_classes = "";
        let mut n_num = None;
        let mut n_text = None;
        if let Some(spec) = new_line {
            n_num = spec.line;
            n_text = new_render.get(&ii).map(Html::markup);
            if let Some(coverage) = self.coverage {
                n_cov = format!(
                    "<td class=\"cov cov-{}\"></td>",
                    coverage_class(coverage, n_num)
                );
                n_colspan = 1;
            }
            if spec.has_type() {
                n_classes = if spec.is_no_newline() {
                    n_text = Some(escape(&spec.text));
                    "comment"
                } else if rebase(true, n_num) {
                    "new-rebase"
                } else if old_line.is_none() {
                    "new new-full"
                } else if cache.depth_only.contains_key(&ii) {
                    ""
                } else {
                    "new"
                };
                let copied = n_num.and_then(|line| copy_lines.get(&line));
                let not_copied =
                    copied.is_none() || cache.depth_only.contains_key(&ii) || spec.is_no_newline();
                n_copy = Self::copy_cell(meta, copied, not_copied);
            }
        }

        let number_cell = |id: Option<String>, classes: &str, number: Option<i64>| {
            let id = id.map_or_else(String::new, |id| format!(" id=\"{id}\""));
            let data = number.map_or_else(String::new, |n| format!(" data-n=\"{n}\""));
            format!("<td{id} class=\"{classes} n\"{data}></td>")
        };
        let (left_prefix, right_prefix) = &self.prefixes;
        let o_id = o_num
            .filter(|line| *line != 0)
            .map(|line| format!("{left_prefix}{line}"));
        let n_id = n_num
            .filter(|line| *line != 0)
            .map(|line| format!("{right_prefix}{line}"));
        let row = format!(
            "<tr>{}<td class=\"{o_classes}\" data-copy-mode=\"copy-l\">{}</td>{}{n_copy}<td \
             class=\"{n_classes}\" colspan=\"{n_colspan}\" \
             data-copy-mode=\"copy-r\">{}</td>{n_cov}</tr>",
            number_cell(o_id, o_classes, o_num),
            o_text.unwrap_or_default(),
            number_cell(n_id, n_classes, n_num),
            n_text.unwrap_or_default(),
        );
        (o_num, n_num, row)
    }

    /// `isCompatible()`: the same author and text.
    fn compatible(&self, left: usize, right: usize) -> bool {
        let (left, right) = (&self.comments[left].0, &self.comments[right].0);
        left.author == right.author && left.content == right.content
    }

    /// The scaffolds of the comments on the row's lines: each comment on
    /// the left, with a compatible one on the right, then the others on
    /// the right.
    fn scaffolds(&self, o_num: Option<i64>, n_num: Option<i64>) -> Vec<Vec<(usize, bool)>> {
        let o_num = o_num.filter(|line| *line != 0);
        let n_num = n_num.filter(|line| *line != 0);
        let mut new_comments = n_num
            .and_then(|line| self.new_comments.get(&line))
            .cloned()
            .unwrap_or_default();
        let mut scaffolds = Vec::new();
        if let Some(old) = o_num.and_then(|line| self.old_comments.get(&line)) {
            for &comment in old {
                let mut scaffold = vec![(comment, false)];
                if let Some(at) = new_comments
                    .iter()
                    .position(|other| self.compatible(comment, *other))
                {
                    scaffold.push((new_comments.remove(at), true));
                }
                scaffolds.push(scaffold);
            }
        }
        for comment in new_comments {
            scaffolds.push(vec![(comment, true)]);
        }
        scaffolds
    }

    /// `renderTextChange()`.
    fn render_text_change(
        &self,
        meta: &mut Resources,
        range_start: i64,
        range_len: i64,
        rows: i64,
    ) -> Result<String, PageError> {
        if self.one_up {
            return self.render_one_up_text_change(meta, range_start, range_len, rows);
        }
        let cache = self.cache;
        let context_not_available = (!cache.hunk_starts.is_empty()).then_some(
            "<tr data-sigil=\"context-target\"><td colspan=\"6\" class=\"show-more\">Context \
             not available.</td></tr>",
        );
        let hunk_starts: HashSet<i64> = cache.hunk_starts.iter().copied().collect();
        let copy_lines = self.copy_lines()?;
        // PHP builds it for the first gap which isn't the last block; a
        // map it refuses then is refused here for any changeset.
        let scope_engine = self.scope_engine()?;
        let mut gaps = self.gaps.clone();
        let mut pieces = Vec::new();
        let mut ii = range_start;
        while ii < range_start + range_len {
            if !self.mask.contains(&ii) {
                let (top, len) = gaps
                    .pop()
                    .ok_or(unsupported("changesets whose gaps PHP can't render"))?;
                pieces.push(Piece::Html(self.render_gap_row(
                    meta,
                    scope_engine.as_ref(),
                    (ii, top, len),
                    rows,
                )?));
                ii += len;
                continue;
            }
            let (o_num, n_num, row) = self.render_line_row(meta, &copy_lines, ii);
            let scaffolds = self.scaffolds(o_num, n_num);
            // `$o_num && isset($hunk_starts[$o_num])`.
            if let (Some(line), Some(context)) = (o_num, context_not_available)
                && line != 0
                && hunk_starts.contains(&line)
            {
                pieces.push(Piece::Html(context.to_owned()));
            }
            pieces.push(Piece::Html(row));
            if let Some(context) = context_not_available
                && ii == rows - 1
            {
                pieces.push(Piece::Html(context.to_owned()));
            }
            pieces.extend(scaffolds.into_iter().map(Piece::Scaffold));
            ii += 1;
        }
        let mut html = String::new();
        for piece in pieces {
            match piece {
                Piece::Html(row) => html.push_str(&row),
                Piece::Scaffold(views) => {
                    let context = self
                        .inline_context
                        .ok_or(unsupported("inline comments without their context"))?;
                    let views: Vec<(&Inline, bool)> = views
                        .iter()
                        .map(|(index, on_right)| (&self.comments[*index].0, *on_right))
                        .collect();
                    html.push_str(&changeset_inlines::render_two_up_scaffold(
                        meta, context, &views,
                    )?);
                }
            }
        }
        Ok(self.wrap_change_in_table(&html))
    }

    /// `renderShield()`.
    fn render_shield(&self, meta: &mut Resources, message: &str, force: &str) -> String {
        let end = self.cache.old.len();
        let mut range = format!("0-{end}");
        if force == "text" {
            range = format!("{range}/0-{end}");
        }
        let mut content = escape(message);
        if force != "none" {
            let id = meta.add_metadata(json!({"ref": self.reference, "range": range}));
            let _ = write!(
                content,
                " <a class=\"complete\" href=\"#\" data-mustcapture=\"1\" \
                 data-sigil=\"show-more\" data-meta=\"{id}\">Show File Contents</a>"
            );
        }
        self.wrap_change_in_table(&format!(
            "<tr data-sigil=\"context-target\"><td class=\"differential-shield\" \
             colspan=\"6\">{content}</td></tr>"
        ))
    }

    /// `renderChangeTypeHeader()` of a text file.
    fn render_change_type_header(&self, force: bool) -> String {
        let changeset = self.changeset;
        let strong = |text: &str| format!("<strong>{}</strong>", escape(text));
        let away = || strong(&changeset.away_paths.join(", "));
        let message = match changeset.change_type {
            ChangeType::Add => Some("This file was added.".to_owned()),
            ChangeType::Delete => Some("This file was deleted.".to_owned()),
            ChangeType::MoveHere => Some(format!(
                "This file was moved from {}.",
                strong(changeset.old_file.as_deref().unwrap_or(""))
            )),
            ChangeType::CopyHere => Some(format!(
                "This file was copied from {}.",
                strong(changeset.old_file.as_deref().unwrap_or(""))
            )),
            ChangeType::MoveAway => Some(format!("This file was moved to {}.", away())),
            ChangeType::CopyAway => Some(format!("This file was copied to {}.", away())),
            ChangeType::Multicopy => Some(format!(
                "This file was deleted after being copied to {}.",
                away()
            )),
            _ if changeset.file_type == FileType::Text => {
                force.then(|| "This file was not modified.".to_owned())
            }
            // The comparison of two diffs has no change or file type.
            _ => None,
        };
        format_header_messages(&message.into_iter().collect::<Vec<_>>())
    }

    /// `renderUndershieldHeader()` of a text file.
    fn render_undershield_header(&self) -> String {
        let mut messages = Vec::new();
        // A comparison has no file type, so no encoding message.
        if self.changeset.file_type == FileType::Text
            && !self.changeset.hunks.is_empty()
            && self.encoding != Some("utf8")
        {
            messages.push(match self.encoding {
                Some(encoding) if !encoding.is_empty() => format!(
                    "This file was converted from <strong>{}</strong> for display.",
                    escape(encoding)
                ),
                _ => "This file uses an unknown character encoding.".to_owned(),
            });
        }
        if self.cache.highlighting_disabled && !self.document_blocks {
            messages.push(format!(
                "This file is larger than {}, so syntax highlighting is disabled by default.",
                escape(&phab_app_files::format_bytes(HIGHLIGHT_BYTE_LIMIT))
            ));
        }
        format_header_messages(&messages)
    }

    /// `renderChangesetTable()`: the property changes show at the top
    /// level only.
    fn render_changeset_table(
        &self,
        meta: &mut Resources,
        content: &str,
    ) -> Result<String, PageError> {
        let props = if self.is_top_level {
            render_property_change_header(meta, self.changeset)?
        } else {
            String::new()
        };
        let mut html = String::new();
        if self.is_top_level {
            html.push_str(&self.render_change_type_header(content.is_empty() && props.is_empty()));
        }
        html.push_str(&props);
        if self.is_undershield {
            html.push_str(&self.render_undershield_header());
        }
        html.push_str(content);
        Ok(html)
    }
}

/// The property Git gives a default value: PHP hides it when both sides
/// have that value.
const MODE: &str = "unix:filemode";

/// A side's properties, in PHP's array order, with PHP's types (JSON's).
type Properties = Vec<(String, Value)>;

/// `$array[$key] = $value`: replaced in place, or appended.
fn set_property(properties: &mut Properties, key: &str, value: Value) {
    match properties.iter_mut().find(|(known, _)| known == key) {
        Some(entry) => entry.1 = value,
        None => properties.push((key.to_owned(), value)),
    }
}

/// `getChangesetProperties()` of a text changeset: the stored properties
/// (without a default file mode on both sides), then the MIME types and
/// sizes from the metadata.
fn changeset_properties(changeset: &Changeset) -> Result<(Properties, Properties), PageError> {
    let unusual = || unsupported("unusual changeset properties");
    let read = |value: &Value| -> Result<Properties, PageError> {
        match value {
            Value::Null => Ok(Vec::new()),
            Value::Array(list) if list.is_empty() => Ok(Vec::new()),
            Value::Object(map) => Ok(map
                .iter()
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect()),
            _ => Err(unusual()),
        }
    };
    let (mut old, mut new) = (
        read(&changeset.old_properties)?,
        read(&changeset.new_properties)?,
    );
    let default = Value::String("100644".to_owned());
    let mode = |properties: &Properties| {
        properties
            .iter()
            .find(|(key, _)| key == MODE)
            .map_or_else(|| default.clone(), |(_, value)| value.clone())
    };
    if mode(&old) == default && mode(&new) == default {
        old.retain(|(key, _)| key != MODE);
        new.retain(|(key, _)| key != MODE);
    }
    for (side, prefix) in [(&mut old, "old"), (&mut new, "new")] {
        let metadata = |key: &str| {
            changeset
                .metadata
                .get(format!("{prefix}:{key}"))
                .cloned()
                .unwrap_or(Value::Null)
        };
        set_property(side, "file:mimetype", metadata("file:mime-type"));
        let size = match metadata("file:size") {
            Value::Null => None,
            Value::Number(number) => Some(number.as_u64().ok_or_else(unusual)?),
            Value::String(text) => Some(text.parse::<u64>().map_err(|_| unusual())?),
            _ => return Err(unusual()),
        };
        if let Some(size) = size {
            set_property(
                side,
                "file:size",
                Value::String(phab_app_files::format_bytes(size)),
            );
        }
    }
    Ok((old, new))
}

/// `renderPropertyChangeHeader()`: the table of the properties which
/// differ, or nothing.
fn render_property_change_header(
    meta: &mut Resources,
    changeset: &Changeset,
) -> Result<String, PageError> {
    let (old, new) = changeset_properties(changeset)?;
    if old == new {
        return Ok(String::new());
    }
    let mut keys: Vec<&String> = old.iter().chain(&new).map(|(key, _)| key).collect();
    keys.sort();
    keys.dedup();
    let get = |side: &Properties, key: &str| {
        side.iter()
            .find(|(known, _)| known == key)
            .map_or(Value::Null, |(_, value)| value.clone())
    };
    // `phutil_escape_html_newlines()`, or `null` in italics.
    let cell = |value: &Value| -> Result<String, PageError> {
        let text = match value {
            Value::Null => return Ok("<em>null</em>".to_owned()),
            Value::String(text) => text.clone(),
            Value::Number(number) => number.to_string(),
            _ => return Err(unsupported("unusual changeset properties")),
        };
        Ok(escape(&text).replace('\n', "<br />"))
    };
    let mut rows = Vec::new();
    for key in keys {
        let (old_value, new_value) = (get(&old, key), get(&new, key));
        if old_value == new_value {
            continue;
        }
        let name = match key.as_str() {
            "unix:filemode" => "File Mode",
            "file:dimensions" => "Image Dimensions",
            "file:mimetype" => "MIME Type",
            "file:size" => "File Size",
            other => other,
        };
        rows.push(vec![
            Some(escape(name)),
            Some(cell(&old_value)?),
            Some(cell(&new_value)?),
        ]);
    }
    let table = crate::phui::layout::Table {
        headers: vec![
            "Property".to_owned(),
            "Old Value".to_owned(),
            "New Value".to_owned(),
        ],
        column_classes: vec!["", "oval", "nval"],
        rows,
        ..crate::phui::layout::Table::default()
    }
    .render(meta);
    Ok(format!(
        "<div class=\"differential-property-table\">{table}</div>"
    ))
}

/// A row of the unified renderer (`buildPrimitives()`): a gap, a
/// "Context not available." row, a line of either side, or a comment.
#[derive(Debug, Clone)]
enum Primitive {
    Context(i64, i64),
    NoContext,
    Line(LinePrimitive),
    /// A comment (by its index) and whether it is on the right.
    Inline(usize, bool),
}

/// `$ospec` or `$nspec`: a line of the old (`is_new` false) or the new
/// side, with the number of the line next to it on the other side.
#[derive(Debug, Clone)]
struct LinePrimitive {
    is_new: bool,
    /// `htype`: the line's type, when it has one.
    kind: Option<String>,
    line: Option<i64>,
    other_line: Option<i64>,
    render: Option<String>,
}

impl LinePrimitive {
    fn has_type(&self) -> bool {
        self.kind
            .as_deref()
            .is_some_and(|kind| !kind.is_empty() && kind != "0")
    }

    /// The classes of the line's cells: changed lines are old or new, and
    /// "full" when the other side has no line next to them.
    fn class(&self) -> &'static str {
        let other_is_empty = self.other_line.is_none_or(|line| line == 0);
        match (self.has_type(), self.is_new) {
            (true, _) if self.kind.as_deref() == Some("\\") => "comment",
            (true, false) if other_is_empty => "left old old-full",
            (true, false) => "left old",
            (true, true) if other_is_empty => "right new new-full",
            (true, true) => "right new",
            (false, false) => "left",
            (false, true) => "right",
        }
    }
}

/// A `<td>` of the unified renderer, without the attributes which are
/// `None`.
fn one_up_cell(attributes: &[(&str, Option<String>)], content: Option<&str>) -> String {
    let mut html = "<td".to_owned();
    for (key, value) in attributes {
        if let Some(value) = value {
            let _ = write!(html, " {key}=\"{}\"", escape(value));
        }
    }
    let _ = write!(html, ">{}</td>", content.unwrap_or_default());
    html
}

impl TwoUp<'_> {
    /// The side of a row as a primitive.
    fn line_primitive(&self, ii: i64, is_new: bool) -> LinePrimitive {
        let (side, render) = if is_new {
            (&self.cache.new, &self.cache.new_render)
        } else {
            (&self.cache.old, &self.cache.old_render)
        };
        let other = if is_new {
            &self.cache.old
        } else {
            &self.cache.new
        };
        let mut primitive = LinePrimitive {
            is_new,
            kind: None,
            line: None,
            other_line: Self::line(other, ii).map(|spec| spec.line.unwrap_or(0)),
            render: None,
        };
        if let Some(spec) = Self::line(side, ii) {
            primitive.line = Some(spec.line.unwrap_or(0));
            primitive.kind.clone_from(&spec.kind);
            primitive.render = match render.as_ref().and_then(|render| render.get(&ii)) {
                Some(html) => Some(html.markup()),
                None if spec.is_no_newline() => Some(escape(&spec.text)),
                None => None,
            };
        }
        primitive
    }

    /// `buildPrimitives()` with `processPrimitivesForOneUp()`.
    fn one_up_primitives(
        &self,
        range_start: i64,
        range_len: i64,
    ) -> Result<Vec<Primitive>, PageError> {
        let hunk_starts: HashSet<i64> = self.cache.hunk_starts.iter().copied().collect();
        let size =
            i64::try_from(self.cache.old.len()).map_err(|_| unsupported("huge changesets"))?;
        let mut gaps = self.gaps.clone();
        let mut primitives = Vec::new();
        let mut ii = range_start;
        while ii < range_start + range_len {
            if !self.mask.contains(&ii) {
                let (top, len) = gaps
                    .pop()
                    .ok_or(unsupported("changesets whose gaps PHP can't render"))?;
                primitives.push(Primitive::Context(top, len));
                ii += len;
                continue;
            }
            let old = self.line_primitive(ii, false);
            let new = self.line_primitive(ii, true);
            if old.line.is_some_and(|line| hunk_starts.contains(&line)) {
                primitives.push(Primitive::NoContext);
            }
            let (old_line, new_line) = (old.line, new.line);
            primitives.push(Primitive::Line(old));
            primitives.push(Primitive::Line(new));
            for (line, comments, right) in [
                (old_line, &self.old_comments, false),
                (new_line, &self.new_comments, true),
            ] {
                if let Some(found) = line.and_then(|line| comments.get(&line)) {
                    primitives.extend(found.iter().map(|index| Primitive::Inline(*index, right)));
                }
            }
            if !hunk_starts.is_empty() && ii == size - 1 {
                primitives.push(Primitive::NoContext);
            }
            ii += 1;
        }
        // One-up order: unchanged old lines once, blocks of old then new
        // lines, comments on the left after the old lines.
        let mut out: Vec<Primitive> = Vec::new();
        let mut old_buf: Vec<Primitive> = Vec::new();
        let mut new_buf: Vec<Primitive> = Vec::new();
        for primitive in primitives {
            match &primitive {
                Primitive::Line(line) if !line.is_new => {
                    if line.has_type() {
                        old_buf.push(primitive);
                    }
                }
                Primitive::Line(line) => {
                    if line.line.is_none() {
                        continue;
                    }
                    if line.has_type() {
                        new_buf.push(primitive);
                    } else {
                        out.append(&mut old_buf);
                        out.append(&mut new_buf);
                        old_buf.push(primitive);
                    }
                }
                Primitive::Context(..) | Primitive::NoContext => {
                    out.append(&mut old_buf);
                    out.append(&mut new_buf);
                    out.push(primitive);
                }
                Primitive::Inline(_, right) => {
                    out.append(&mut old_buf);
                    if *right {
                        out.append(&mut new_buf);
                    }
                    out.push(primitive);
                }
            }
        }
        out.append(&mut old_buf);
        out.append(&mut new_buf);
        Ok(out)
    }

    /// A line of the unified renderer (`renderPrimitives()`): its numbers,
    /// the empty copy gutter and the text, after its aural sign when it
    /// changed.
    fn render_one_up_line(&self, primitive: &LinePrimitive) -> String {
        let (left_prefix, right_prefix) = &self.prefixes;
        let line = primitive.line.map(|line| line.to_string());
        let other = primitive.other_line.map(|line| line.to_string());
        let class = primitive.class();
        let numbered = |prefix: &str, number: &Option<String>, class: &str| {
            one_up_cell(
                &[
                    (
                        "id",
                        Some(format!("{prefix}{}", number.clone().unwrap_or_default())),
                    ),
                    ("class", Some(class.to_owned())),
                    ("data-n", number.clone()),
                ],
                None,
            )
        };
        let mut cells = if primitive.is_new && primitive.has_type() {
            one_up_cell(&[("class", Some(format!("{class} n")))], None)
        } else if primitive.is_new {
            numbered(left_prefix, &other, "n")
        } else {
            numbered(left_prefix, &line, &format!("{class} n"))
        };
        if primitive.is_new {
            cells.push_str(&numbered(right_prefix, &line, &format!("{class} n")));
        } else {
            cells.push_str(&one_up_cell(&[("class", Some(format!("{class} n")))], None));
        }
        let mut render = primitive.render.clone();
        if primitive.has_type() {
            let sign = if primitive.is_new { "+" } else { "-" };
            render = Some(format!(
                "<span data-aural=\"1\" class=\"aural-only\">{sign} </span>{}",
                render.unwrap_or_default()
            ));
        }
        cells.push_str("<td class=\"copy\"></td>");
        let mut attributes = vec![("class", Some(class.to_owned()))];
        if primitive.is_new {
            attributes.push(("data-copy-mode", Some("copy-unified".to_owned())));
        }
        let text = one_up_cell(&attributes, Some(render.as_deref().unwrap_or("")));
        // In simple mode, only the text.
        if self.simple {
            return format!("<tr>{text}</tr>");
        }
        cells.push_str(&text);
        format!("<tr>{cells}</tr>")
    }

    /// `renderTextChange()` of the unified renderer
    /// (`DifferentialChangesetOneUpRenderer::renderPrimitives()`): the
    /// comments' scaffolds render after the rows, as PHP joins them.
    fn render_one_up_text_change(
        &self,
        meta: &mut Resources,
        range_start: i64,
        range_len: i64,
        rows: i64,
    ) -> Result<String, PageError> {
        let primitives = self.one_up_primitives(range_start, range_len)?;
        let mut pieces = Vec::new();
        for primitive in &primitives {
            pieces.push(match primitive {
                Primitive::Line(line) => Piece::Html(self.render_one_up_line(line)),
                Primitive::Inline(index, right) => Piece::Scaffold(vec![(*index, *right)]),
                Primitive::NoContext => Piece::Html(
                    "<tr><td class=\"show-more\" colspan=\"4\">Context not available.</td></tr>"
                        .to_owned(),
                ),
                Primitive::Context(top, len) => {
                    let links = Self::render_show_context_links(meta, *top, *len, rows);
                    Piece::Html(format!(
                        "<tr data-sigil=\"context-target\"><td class=\"show-more\" \
                         colspan=\"4\">{links}</td></tr>"
                    ))
                }
            });
        }
        if pieces.is_empty() {
            return Ok(String::new());
        }
        let mut html = String::new();
        for piece in pieces {
            match piece {
                Piece::Html(row) => html.push_str(&row),
                Piece::Scaffold(views) => {
                    let context = self
                        .inline_context
                        .ok_or(unsupported("inline comments without their context"))?;
                    let (index, on_right) = views[0];
                    html.push_str(&changeset_inlines::render_one_up_scaffold(
                        meta,
                        context,
                        &self.comments[index].0,
                        on_right,
                    )?);
                }
            }
        }
        // `if ($out)`: no rows render nothing, in simple mode too.
        if self.simple && !html.is_empty() {
            return Ok(format!(
                "<table class=\"diff-1up-simple-table\">{html}</table>"
            ));
        }
        Ok(self.wrap_change_in_table(&html))
    }
}

/// The coverage of a line (`$coverage[$n_num - 1]`): `N` where there is
/// none (`empty()`: past the end, or `0`).
fn coverage_class(coverage: &[u8], line: Option<i64>) -> String {
    // A negative offset counts from the end.
    let length = i64::try_from(coverage.len()).unwrap_or(i64::MAX);
    let at = line
        .map(|line| line - 1)
        .map(|index| if index < 0 { length + index } else { index })
        .and_then(|index| usize::try_from(index).ok());
    match at.and_then(|index| coverage.get(index)) {
        None | Some(b'0') => "N".to_owned(),
        Some(byte) => escape(&String::from_utf8_lossy(&[*byte])),
    }
}

/// `renderModifiedCoverage()`: the share of the changed lines on the right
/// which tests cover, or `-`.
fn modified_coverage(cache: &ParseCache, coverage: Option<&str>) -> String {
    let na = "<em>-</em>".to_owned();
    let Some(coverage) = coverage.filter(|coverage| !coverage.is_empty() && *coverage != "0")
    else {
        return na;
    };
    let (mut covered, mut not_covered) = (0_i64, 0_i64);
    for (_, spec) in &cache.new {
        let Some(spec) = spec else { continue };
        let Some(line) = spec.line.filter(|line| *line != 0) else {
            continue;
        };
        if !spec.has_type() {
            continue;
        }
        let at = usize::try_from(line - 1).ok();
        match at.and_then(|index| coverage.as_bytes().get(index)) {
            Some(b'C') => covered += 1,
            Some(b'U') => not_covered += 1,
            _ => {}
        }
    }
    if covered == 0 && not_covered == 0 {
        return na;
    }
    // PHP divides as floats, then `%d` truncates.
    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
    let percent = (100.0 * (covered as f64 / (covered + not_covered) as f64)) as i64;
    format!("{percent}%")
}

fn format_header_messages(messages: &[String]) -> String {
    if messages.is_empty() {
        return String::new();
    }
    let mut items = String::new();
    for message in messages {
        let _ = write!(items, "<li>{message}</li>");
    }
    format!("<ul class=\"differential-meta-notice\">{items}</ul>")
}

/// `PhabricatorDiffScopeEngine`: the line a gap's context belongs to.
struct ScopeEngine {
    /// The new file's lines, from line 1.
    texts: Vec<String>,
    depths: Vec<Option<i64>>,
}

impl ScopeEngine {
    /// Tabs count for two spaces.
    const TAB_WIDTH: i64 = 2;

    fn new(texts: Vec<String>) -> Self {
        let depths = texts
            .iter()
            .map(|text| {
                if text
                    .trim_matches([' ', '\t', '\n', '\r', '\0', '\x0B'])
                    .is_empty()
                {
                    return None;
                }
                let mut count = 0;
                for byte in text.bytes() {
                    match byte {
                        b' ' => count += 1,
                        b'\t' => count += Self::TAB_WIDTH,
                        _ => break,
                    }
                }
                Some(count / Self::TAB_WIDTH)
            })
            .collect();
        Self { texts, depths }
    }

    /// `getScopeStart()`.
    fn scope_start(&self, line: i64) -> Option<i64> {
        let length = i64::try_from(self.texts.len()).unwrap_or(i64::MAX);
        let depth = |line: i64| -> Option<i64> {
            usize::try_from(line - 1)
                .ok()
                .and_then(|index| self.depths.get(index).copied().flatten())
        };
        let mut ii = line;
        let mut line_depth = None;
        while ii <= length {
            if let Some(found) = depth(ii) {
                line_depth = Some(found);
                break;
            }
            ii += 1;
        }
        let line_depth = line_depth?;
        let search_until = (ii - 1000).max(0);
        let mut ii = line - 1;
        while ii > search_until {
            let text = &self.texts[usize::try_from(ii - 1).ok()?];
            if let Some(found) = depth(ii)
                && found <= 2
                && found < line_depth
                && !text
                    .trim_start_matches([' ', '\t', '\n', '\r', '\x0B', '\x0C'])
                    .starts_with(['{', '}'])
            {
                return Some(ii);
            }
            ii -= 1;
        }
        None
    }
}

/// `renderUndoTemplates()` of the side by side or the unified renderer.
fn undo_templates(one_up: bool) -> Map<String, Value> {
    let undo = "<div class=\"differential-inline-undo\">Changes discarded. <a href=\"#\" \
                data-sigil=\"differential-inline-comment-undo\">Undo</a></div>";
    if one_up {
        let row = format!(
            "<table><tr class=\"inline\" data-sigil=\"inline-row\"><td class=\"n\"></td><td \
             class=\"n\"></td><td class=\"copy\"></td><td colspan=\"2\">{undo}</td></tr></table>"
        );
        let mut templates = Map::new();
        templates.insert("l".to_owned(), json!(row));
        templates.insert("r".to_owned(), json!(row));
        return templates;
    }
    let row = |left: &str, right: &str| {
        format!(
            "<table><tr class=\"inline\" data-sigil=\"inline-row\"><td class=\"n\"></td><td \
             class=\"left\">{left}</td><td class=\"n\"></td><td class=\"copy\"></td><td \
             colspan=\"2\">{right}</td></tr></table>"
        )
    };
    let mut templates = Map::new();
    templates.insert("l".to_owned(), json!(row(undo, "")));
    templates.insert("r".to_owned(), json!(row("", undo)));
    templates
}

/// What the request renders with what the changeset and the cache hold.
pub(crate) struct Rendering<'a> {
    pub(crate) changeset: &'a Changeset,
    pub(crate) cache: &'a ParseCache,
    pub(crate) request: &'a Request,
    pub(crate) encoding: Option<&'a str>,
    /// `isGeneratedChangeset()` and `differential.generated-paths` are in
    /// the cache; the shields' other conditions are not.
    pub(crate) is_hidden: bool,
    /// When two sides are compared (`ref=<id>/<vs>`): what differs from a
    /// changeset shown alone.
    pub(crate) comparison: Option<&'a Comparison>,
    /// The inline comments shown on the changeset, if any.
    pub(crate) comments: Option<&'a Comments<'a>>,
    /// The unified renderer, which the viewer or the device picked.
    pub(crate) one_up: bool,
    /// The right side's test coverage (`loadCoverage()`), which the side
    /// by side renderer shows.
    pub(crate) coverage: Option<&'a str>,
    /// The blocks of a notebook the Jupyter engine renders.
    pub(crate) notebook: Option<&'a Notebook>,
    /// The language the viewer picked.
    pub(crate) highlight: Option<&'a str>,
    /// The character encoding the viewer forced (`getCharacterEncoding()`).
    pub(crate) character_encoding: Option<&'a str>,
    /// The document engine the viewer picked (`getDocumentEngineKey()`),
    /// which renders with the builtin rendering ([`Self::notebook`] is
    /// then `None`).
    pub(crate) document_engine: Option<&'a str>,
}

/// The inline comments the parser shows (`parseInlineComment()`), with
/// the side each shows on (`true`: the right), not void, in the order
/// the controller found them; and what their views need.
pub(crate) struct Comments<'a> {
    pub(crate) inlines: Vec<(Inline, bool)>,
    pub(crate) context: &'a changeset_inlines::Context,
}

/// What the rendering of a comparison of two changesets needs.
#[derive(Debug, Clone)]
pub(crate) struct Comparison {
    /// `getLineIDPrefixes()`: the left and the right side's, like
    /// `C12NL`.
    pub(crate) prefixes: (String, String),
    /// `diffOriginals()` of the two changesets, flipped: the lines they
    /// changed, on each side; none for a changeset against its own old
    /// file (`vs` of `-1`).
    pub(crate) highlights: Option<(BTreeSet<i64>, BTreeSet<i64>)>,
}

/// `calculateGapsAndMask()`.
fn gaps_and_mask(
    cache: &ParseCache,
    (mask_force, feedback): (&[i64], &HashSet<i64>),
    range_start: i64,
    range_len: i64,
    lines_context: i64,
) -> (Vec<(i64, i64)>, HashSet<i64>) {
    let mut base: HashSet<i64> = cache.visible.iter().copied().collect();
    base.extend(mask_force.iter().copied());
    base.extend(feedback.iter().copied());
    base.insert(range_start + range_len);
    let mut gaps = Vec::new();
    let mut gap_start = 0;
    let mut in_gap = false;
    for ii in range_start..=range_start + range_len {
        if base.contains(&ii) {
            if in_gap {
                let gap_length = ii - gap_start;
                if gap_length <= lines_context {
                    for jj in gap_start..=gap_start + gap_length {
                        base.insert(jj);
                    }
                } else {
                    gaps.push((gap_start, gap_length));
                }
                in_gap = false;
            }
        } else if !in_gap {
            gap_start = ii;
            in_gap = true;
        }
    }
    gaps.reverse();
    (gaps, base)
}

/// `buildLineBackmaps()`: each line of a side up to `max`, or the
/// closest line before it which the side has; with whether PHP holds it
/// as a string (`None`: unknown).
fn line_backmap(side: &[(i64, Option<LineSpec>)], max: i64) -> HashMap<i64, (i64, Option<bool>)> {
    let mut map = HashMap::new();
    for (_, spec) in side {
        if let Some(spec) = spec
            && let Some(line) = spec.line
        {
            map.insert(line, (line, spec.line_is_text));
        }
    }
    let mut cursor = (1, Some(false));
    for ii in 1..=max {
        match map.get(&ii) {
            Some(found) if found.0 != 0 => cursor = *found,
            _ => {
                map.insert(ii, cursor);
            }
        }
    }
    map
}

/// The last line number of a side, or 1 (`$old_max_display`).
fn max_display(side: &[(i64, Option<LineSpec>)]) -> i64 {
    side.iter()
        .filter_map(|(_, spec)| spec.as_ref()?.line)
        .next_back()
        .unwrap_or(1)
}

/// The comments in threaded order with their sides, the rows shown
/// around them, and the comments by the line they display on, on each
/// side.
type Placed = (
    Vec<(Inline, bool)>,
    HashSet<i64>,
    HashMap<i64, Vec<usize>>,
    HashMap<i64, Vec<usize>>,
);

/// What `render()` does with the comments before the rows render: moves
/// those on lines the sides don't have back to the closest line, shows
/// the lines around each (the feedback mask), threads them and files them
/// by the line they display on.
fn place_comments(
    cache: &ParseCache,
    comments: Vec<(Inline, bool)>,
    lines_context: i64,
) -> Result<Placed, PageError> {
    let max_line = |right: bool| {
        comments
            .iter()
            .filter(|(_, on_right)| *on_right == right)
            .map(|(inline, _)| inline.line.value())
            .max()
            .unwrap_or(0)
            .max(0)
    };
    let old_back = line_backmap(&cache.old, max_line(false));
    let new_back = line_backmap(&cache.new, max_line(true));
    let mut old_mask = HashSet::new();
    let mut new_mask = HashSet::new();
    let mut placed = Vec::with_capacity(comments.len());
    for (mut inline, on_right) in comments {
        let line = inline.line.value();
        let back = if on_right { &new_back } else { &old_back };
        if let Some((back_line, is_text)) = back.get(&line).copied()
            && back_line != line
        {
            if let Some(ghost) = &mut inline.ghost {
                ghost.reason = format!(
                    "{}\n\nThis comment originally appeared on line {}, but that line does not \
                     exist in this version of the diff. It has been moved backward to the \
                     nearest line.",
                    ghost.reason,
                    number(line)
                );
            }
            inline.line = match is_text {
                Some(true) => PhpInt::Str(back_line),
                Some(false) => PhpInt::Int(back_line),
                None => return Err(unsupported("comments moved on lines Rust parsed")),
            };
            inline.length = PhpInt::Int(0);
        }
        let start = (inline.line.value() - lines_context).max(0);
        let end = inline.line.value() + inline.length.value() + lines_context;
        let mask = if on_right {
            &mut new_mask
        } else {
            &mut old_mask
        };
        mask.extend(start..=end);
        placed.push((inline, on_right));
    }
    let mut feedback = HashSet::new();
    for (side, mask) in [(&cache.old, &old_mask), (&cache.new, &new_mask)] {
        for (ii, spec) in side {
            if let Some(line) = spec.as_ref().and_then(|spec| spec.line)
                && mask.contains(&line)
            {
                feedback.insert(*ii);
            }
        }
    }
    let sides: HashMap<String, bool> = placed
        .iter()
        .map(|(inline, on_right)| (inline.phid.clone(), *on_right))
        .collect();
    let threaded: Vec<(Inline, bool)> =
        changeset_inlines::thread(placed.into_iter().map(|(inline, _)| inline).collect())
            .into_iter()
            .map(|inline| {
                let on_right = sides.get(&inline.phid).copied().unwrap_or(false);
                (inline, on_right)
            })
            .collect();
    let (old_max, new_max) = (max_display(&cache.old), max_display(&cache.new));
    let mut old_comments: HashMap<i64, Vec<usize>> = HashMap::new();
    let mut new_comments: HashMap<i64, Vec<usize>> = HashMap::new();
    for (index, (inline, on_right)) in threaded.iter().enumerate() {
        let display = (inline.line.value() + inline.length.value()).max(1);
        if *on_right {
            new_comments
                .entry(display.min(new_max))
                .or_default()
                .push(index);
        } else {
            old_comments
                .entry(display.min(old_max))
                .or_default()
                .push(index);
        }
    }
    Ok((threaded, feedback, old_comments, new_comments))
}

/// The shield of a top-level render without expanded comments, and its
/// type: generated, unchanged, deleted or very large files.
fn shield(changeset: &Changeset, cache: &ParseCache, rows: i64) -> Option<(String, &'static str)> {
    if cache.special("attr:generated") {
        Some((
            "This file contains generated code, which does not normally need to be reviewed."
                .to_owned(),
            "default",
        ))
    } else if cache.special("attr:unchanged") {
        let force = if rows == 0 { "none" } else { "text" };
        let message = if changeset.change_type == ChangeType::Add {
            "This is an empty file."
        } else {
            "The contents of this file were not changed."
        };
        Some((message.to_owned(), force))
    } else if cache.special("attr:deleted") {
        Some(("This file was completely deleted.".to_owned(), "default"))
    } else if changeset.affected_line_count() > LARGE_CHANGE_LINES {
        Some((
            format!(
                "This file has a very large number of changes ({} lines).",
                number(changeset.affected_line_count())
            ),
            "default",
        ))
    } else {
        None
    }
}

/// The changeset's markup, as `render()` makes it.
fn render(rendering: &Rendering<'_>, meta: &mut Resources) -> Result<String, PageError> {
    render_in_mode(rendering, meta, false)
}

/// `newSuggestionView()`'s rendering of a suggestion's changeset: every
/// row up to `max` (no gaps), in the unified renderer's simple mode.
pub(crate) fn render_suggestion(
    meta: &mut Resources,
    changeset: &Changeset,
    cache: &ParseCache,
    max: i64,
) -> Result<String, PageError> {
    let request = Request {
        reference: String::new(),
        range: (Some(0), Some(max), (0..max).collect()),
    };
    let rendering = Rendering {
        changeset,
        cache,
        request: &request,
        encoding: None,
        is_hidden: false,
        comparison: None,
        comments: None,
        one_up: true,
        coverage: None,
        notebook: None,
        highlight: None,
        character_encoding: None,
        document_engine: None,
    };
    render_in_mode(&rendering, meta, true)
}

/// [`render()`], in the unified renderer's simple mode when `simple`.
fn render_in_mode(
    rendering: &Rendering<'_>,
    meta: &mut Resources,
    simple: bool,
) -> Result<String, PageError> {
    let Rendering {
        changeset,
        cache,
        request,
        encoding,
        ..
    } = rendering;
    let (range_start, range_len, mask_force) = &request.range;
    let is_top_level = range_start.is_none() && range_len.is_none();
    let rows = i64::try_from(cache.old.len().max(cache.new.len()))
        .map_err(|_| unsupported("huge changesets"))?;
    let (prefixes, highlights) = match rendering.comparison {
        Some(comparison) => (comparison.prefixes.clone(), comparison.highlights.as_ref()),
        None => (
            (
                format!("C{}OL", changeset.id),
                format!("C{}NL", changeset.id),
            ),
            None,
        ),
    };
    let comments: Vec<(Inline, bool)> = rendering
        .comments
        .map(|comments| comments.inlines.clone())
        .unwrap_or_default();
    let expanded = comments
        .iter()
        .filter(|(inline, _)| !inline.is_hidden)
        .count();
    let collapsed = comments.len() - expanded;
    let mut renderer = TwoUp {
        changeset,
        prefixes,
        highlights,
        cache,
        reference: &request.reference,
        encoding: *encoding,
        is_top_level,
        is_undershield: false,
        gaps: Vec::new(),
        mask: HashSet::new(),
        one_up: rendering.one_up,
        simple,
        comments: Vec::new(),
        inline_context: rendering.comments.map(|comments| comments.context),
        coverage: rendering.coverage.map(str::as_bytes),
        old_comments: HashMap::new(),
        new_comments: HashMap::new(),
        document_blocks: rendering.notebook.is_some(),
    };
    if let Some(notebook) = rendering.notebook {
        // Without shields; the comments' blocks aren't ported.
        if !comments.is_empty() {
            return Err(unsupported("inline comments on notebooks"));
        }
        renderer.is_undershield = mask_force.is_empty() || is_top_level;
        return renderer.render_notebook(meta, notebook, &request.range);
    }
    if is_top_level && expanded == 0 {
        if cache.special("attr:moveaway") {
            return renderer.render_changeset_table(meta, "");
        }
        if let Some((mut message, mut force)) = shield(changeset, cache, rows) {
            // With collapsed comments, the shield shows only the lines
            // around them.
            if collapsed > 0 {
                if force == "text" {
                    force = "default";
                }
                let _ = write!(
                    message,
                    " This file has {collapsed} collapsed inline comment(s)."
                );
            }
            let shield = renderer.render_shield(meta, &message, force);
            return renderer.render_changeset_table(meta, &shield);
        }
    }
    renderer.is_undershield = mask_force.is_empty() || is_top_level;
    let lines_context = i64::try_from(phab_diff::view::DEFAULT_LINES_OF_CONTEXT).unwrap_or(8);
    let mut feedback = HashSet::new();
    if !comments.is_empty() {
        let (threaded, mask, old_comments, new_comments) =
            place_comments(cache, comments, lines_context)?;
        renderer.comments = threaded;
        renderer.old_comments = old_comments;
        renderer.new_comments = new_comments;
        feedback = mask;
    }
    let range_start = range_start.unwrap_or(0);
    let range_len = range_len.unwrap_or(rows).min(rows - range_start);
    let (gaps, mask) = gaps_and_mask(
        cache,
        (mask_force, &feedback),
        range_start,
        range_len,
        lines_context,
    );
    renderer.gaps = gaps;
    renderer.mask = mask;
    let html = renderer.render_text_change(meta, range_start, range_len, rows)?;
    renderer.render_changeset_table(meta, &html)
}

/// `newChangesetResponse()`'s state of the changeset view.
fn changeset_state(rendering: &Rendering<'_>) -> Result<Map<String, Value>, PageError> {
    let (engines, _) = document_engine(rendering.changeset, rendering.cache)?;
    let mut state = Map::new();
    state.insert(
        "undoTemplates".to_owned(),
        Value::Object(undo_templates(rendering.one_up)),
    );
    state.insert(
        "rendererKey".to_owned(),
        json!(if rendering.one_up { "1up" } else { "2up" }),
    );
    state.insert("highlight".to_owned(), json!(rendering.highlight));
    state.insert(
        "characterEncoding".to_owned(),
        json!(rendering.character_encoding),
    );
    state.insert(
        "requestDocumentEngineKey".to_owned(),
        json!(rendering.document_engine),
    );
    state.insert(
        "responseDocumentEngineKey".to_owned(),
        json!(rendering.notebook.map(|_| "jupyter")),
    );
    state.insert("availableDocumentEngineKeys".to_owned(), json!(engines));
    state.insert("isHidden".to_owned(), json!(rendering.is_hidden));
    Ok(state)
}

/// The payload of `newChangesetResponse()`, with the coverage the
/// controller adds; the metadata and resources go to `meta`.
pub(crate) fn response(
    rendering: &Rendering<'_>,
    meta: &mut Resources,
) -> Result<Value, PageError> {
    let changeset = render(rendering, meta)?;
    let mut payload = Map::new();
    payload.insert("changeset".to_owned(), json!(changeset));
    payload.extend(changeset_state(rendering)?);
    let digest = hex::encode(Md5::digest(rendering.changeset.filename.as_bytes()));
    payload.insert(
        "coverage".to_owned(),
        json!({
            format!("differential-mcoverage-{digest}"):
                modified_coverage(rendering.cache, rendering.coverage)
        }),
    );
    Ok(Value::Object(payload))
}

/// `newChangesetResponse()` of a changeset shown alone, into the page's
/// resources: the rendering and the state the changeset view keeps
/// (`changesetState`).
pub(crate) fn standalone(
    rendering: &Rendering<'_>,
    resources: &mut Resources,
) -> Result<(String, Value), PageError> {
    let changeset = render(rendering, resources)?;
    Ok((changeset, Value::Object(changeset_state(rendering)?)))
}

/// The text of the side, as the document engines get it
/// (`getRawDocumentEngineData()`).
fn document_data(side: &[(i64, Option<LineSpec>)]) -> String {
    side.iter()
        .filter_map(|(_, spec)| spec.as_ref())
        .filter(|spec| !spec.is_no_newline())
        .map(|spec| spec.text.as_str())
        .collect()
}

/// `PhabricatorDocumentRef::isProbablyJSON()` of a side's text: the
/// snippet (the first megabyte) is the whole text, without a NUL, and
/// `phutil_json_decode()` reads an object or a list from it.
fn is_probably_json(data: &str) -> Result<bool, PageError> {
    const SNIPPET: usize = 1024 * 1024;
    if data.len() > SNIPPET || data.contains('\0') {
        return Ok(false);
    }
    match serde_json::from_str::<Value>(data) {
        Ok(value) => Ok(value.is_object() || value.is_array()),
        // serde nests less deeply than PHP's `json_decode()`, and refuses
        // numbers PHP reads as infinite.
        Err(error)
            if error.to_string().contains("recursion limit")
                || error.to_string().contains("number out of range") =>
        {
            Err(unsupported("JSON documents Rust can't read like PHP"))
        }
        Err(_) => Ok(false),
    }
}

/// `newDocumentEngine()` of a text changeset: the engines which can diff
/// both sides' texts (only Jupyter's, which takes any JSON), as the state
/// lists them with the builtin rendering (`source`). Changesets the
/// Jupyter engine renders (the best engine for the new side's name,
/// `.ipynb`, and text) and changesets with file objects go to PHP.
pub(crate) fn document_engine_keys(
    changeset: &Changeset,
    cache: &ParseCache,
) -> Result<Vec<&'static str>, PageError> {
    match document_engine(changeset, cache)? {
        (_, true) => Err(unsupported("changesets a document engine renders")),
        (keys, false) => Ok(keys),
    }
}

/// The old and the new side's text (`None`: the changeset has no such
/// side).
pub(crate) type NotebookTexts = (Option<String>, Option<String>);

/// The texts the Jupyter engine diffs, when it renders the changeset
/// (`None` for a side the changeset doesn't have).
pub(crate) fn notebook_sides(
    changeset: &Changeset,
    cache: &ParseCache,
) -> Result<Option<NotebookTexts>, PageError> {
    Ok(match document_engine(changeset, cache)? {
        (_, true) => Some((
            changeset.has_old_state().then(|| document_data(&cache.old)),
            changeset.has_new_state().then(|| document_data(&cache.new)),
        )),
        (_, false) => None,
    })
}

/// `newDocumentEngine()`: the keys of the engines the state lists, and
/// whether the Jupyter engine renders the changeset (a notebook it
/// renders whole); changesets with file objects go to PHP.
fn document_engine(
    changeset: &Changeset,
    cache: &ParseCache,
) -> Result<(Vec<&'static str>, bool), PageError> {
    let has_file = |key: &str| {
        changeset
            .metadata
            .get(key)
            .is_some_and(|phid| !phid.is_null())
    };
    if has_file("old:file:phid") || has_file("new:file:phid") {
        return Err(unsupported("changesets with file objects"));
    }
    let old = if changeset.has_old_state() {
        Some(is_probably_json(&document_data(&cache.old))?)
    } else {
        None
    };
    let (new, new_size) = if changeset.has_new_state() {
        let data = document_data(&cache.new);
        (Some(is_probably_json(&data)?), Some(data.len()))
    } else {
        (None, None)
    };
    // The Jupyter engine renders only when both sides have it.
    let jupyter = match (old, new) {
        (Some(old), Some(new)) => old && new,
        (Some(side), None) | (None, Some(side)) => side,
        (None, None) => return Ok((vec!["source"], false)),
    };
    if !jupyter {
        return Ok((vec!["source"], false));
    }
    // The best engine of the new side (or the old one): Jupyter's comes
    // first for a notebook (`/\.ipynb\z/i`) it renders whole.
    let name = if new.is_some() {
        changeset.filename.clone()
    } else {
        changeset.old_file.clone().unwrap_or_default()
    };
    let notebook = name.len() >= 6
        && name.is_char_boundary(name.len() - 6)
        && name[name.len() - 6..].eq_ignore_ascii_case(".ipynb");
    let size = new_size.unwrap_or_else(|| document_data(&cache.old).len());
    if size > 8 * 1024 * 1024 {
        return Err(unsupported("changesets a document engine renders"));
    }
    Ok((vec!["jupyter", "source"], notebook))
}

/// A side of a row of a notebook's diff: its block's key, its type and
/// content, and the classes of its content's cell.
#[derive(Debug, Clone)]
pub(crate) struct NotebookSide {
    key: usize,
    kind: Option<phab_diff::parser::LineType>,
    content: String,
    /// The classes of a block diff (`newBlockDiffViews()`), when both
    /// sides changed.
    diff_classes: Option<Vec<&'static str>>,
}

/// A row of a notebook's diff (`newTwoUpLayout()`, before revealing and
/// slicing), rendered.
#[derive(Debug, Clone)]
pub(crate) struct NotebookRow {
    visible: bool,
    old: Option<NotebookSide>,
    new: Option<NotebookSide>,
}

/// A changeset the Jupyter engine renders: its blocks' rows.
#[derive(Debug, Clone, Default)]
pub(crate) struct Notebook {
    rows: Vec<NotebookRow>,
}

/// The rows of a notebook's diff, from the texts of its sides (`None`: a
/// side the changeset doesn't have): `newEngineBlocks()` and
/// `newTwoUpLayout()`, each block's content view, and the block diff of
/// rows changed on both sides. Runs Pygments and `diff`: call it from a
/// blocking task.
pub(crate) fn notebook(
    engine: &phab_remarkup::syntax::Engine,
    command: &phab_diff::realign::DiffCommand,
    (old, new): (Option<&str>, Option<&str>),
) -> Result<Notebook, PageError> {
    let blocks = |data: Option<&str>| match data {
        Some(data) => crate::jupyter::diff_blocks(engine, data),
        None => Ok(Vec::new()),
    };
    let fallback = |reason: crate::jupyter::Unsupported| unsupported(reason.0);
    let (old_blocks, new_blocks) = (
        blocks(old).map_err(fallback)?,
        blocks(new).map_err(fallback)?,
    );
    let hashes = |blocks: &[crate::jupyter::DiffBlock]| -> Vec<String> {
        blocks.iter().map(|block| block.hash.clone()).collect()
    };
    let layout =
        phab_diff::blocks::two_up_layout(&hashes(&old_blocks), &hashes(&new_blocks), command)
            .map_err(|_| unsupported("notebook diffs Rust failed to align"))?;
    let removed = Some(phab_diff::parser::LineType::Removed);
    let added = Some(phab_diff::parser::LineType::Added);
    let mut rows = Vec::with_capacity(layout.len());
    for row in layout {
        let old = row.old.map(|(index, kind)| (&old_blocks[index], kind));
        let new = row.new.map(|(index, kind)| (&new_blocks[index], kind));
        let side = |(block, kind): (&crate::jupyter::DiffBlock, _),
                    content: String,
                    diff_classes: Option<Vec<&'static str>>| NotebookSide {
            key: block.key,
            kind,
            content,
            diff_classes,
        };
        let (old, new) = match (old, new) {
            (Some(old), Some(new)) if old.1 == removed && new.1 == added => {
                let diff =
                    crate::jupyter::block_diff(engine, command, old.0, new.0).map_err(fallback)?;
                (
                    Some(side(old, diff.old.0, Some(diff.old.1))),
                    Some(side(new, diff.new.0, Some(diff.new.1))),
                )
            }
            (old, new) => {
                let content = |side_block: Option<(&crate::jupyter::DiffBlock, _)>| {
                    side_block
                        .map(|side_block| {
                            crate::jupyter::block_content(engine, side_block.0)
                                .map(|content| side(side_block, content, None))
                        })
                        .transpose()
                };
                (
                    content(old).map_err(fallback)?,
                    content(new).map_err(fallback)?,
                )
            }
        };
        rows.push(NotebookRow {
            visible: row.visible,
            old,
            new,
        });
    }
    Ok(Notebook { rows })
}

impl Notebook {
    /// `setRevealedIndexes()` and `setRange()` of the request, then the
    /// layout's rows with their indexes (`sliceRows()` keeps them).
    fn layout(&self, (range_start, range_len, mask_force): &Range) -> Vec<(usize, NotebookRow)> {
        let mut rows: Vec<(usize, NotebookRow)> = self.rows.iter().cloned().enumerate().collect();
        for index in mask_force {
            if let Some((_, row)) = usize::try_from(*index)
                .ok()
                .and_then(|index| rows.get_mut(index))
            {
                row.visible = true;
            }
        }
        if range_start.is_none() && range_len.is_none() {
            return rows;
        }
        let min = usize::try_from(range_start.unwrap_or(0)).unwrap_or(0);
        let max = range_len.map(|len| range_start.unwrap_or(0) + len);
        let take = max.map_or(usize::MAX, |max| {
            usize::try_from(max).unwrap_or(0).saturating_sub(min)
        });
        rows.into_iter().skip(min).take(take).collect()
    }
}

/// `parseRangeSpecification()`'s range and rows to show.
type Range = (Option<i64>, Option<i64>, Vec<i64>);

impl TwoUp<'_> {
    /// The changeset keys of the line IDs (`C<id>OL`, `C<vs>NL`): the
    /// reference's, the left side's being the right's when it has none.
    fn notebook_keys(&self) -> (String, String) {
        let mut parts = self.reference.split('/');
        let id = parts.next().unwrap_or_default().to_owned();
        let vs = match parts.next() {
            Some(vs) if !vs.is_empty() && vs != "0" => vs.to_owned(),
            _ => id.clone(),
        };
        (vs, id)
    }

    /// `renderDocumentEngineBlocks()` of the side by side or the unified
    /// renderer, without inline comments.
    fn render_notebook(
        &self,
        meta: &mut Resources,
        notebook: &Notebook,
        range: &Range,
    ) -> Result<String, PageError> {
        let layout = notebook.layout(range);
        let (old_key, new_key) = self.notebook_keys();
        let cell = |id: Option<String>, key: Option<usize>| {
            let mut attributes = String::new();
            if let Some(id) = id {
                let _ = write!(attributes, " id=\"{id}\"");
            }
            if let Some(key) = key {
                let _ = write!(attributes, " data-n=\"{key}\"");
            }
            format!("<td{attributes} class=\"n\"></td>")
        };
        let id = |prefix: &str, side: &str, key: usize| format!("C{prefix}{side}{key}");
        let mut html = String::new();
        if self.one_up {
            Self::render_notebook_one_up(&layout, (&old_key, &new_key), &mut html)?;
        } else {
            let available = notebook.rows.len();
            let mut gap: Vec<usize> = Vec::new();
            for (index, row) in &layout {
                if !row.visible {
                    gap.push(*index);
                    continue;
                }
                if let Some(top) = gap.first() {
                    html.push_str(&Self::render_notebook_gap(meta, *top, gap.len(), available));
                    gap.clear();
                }
                let classes = |side: &NotebookSide, kind, full: [&'static str; 2]| {
                    let mut classes = match &side.diff_classes {
                        Some(classes) => classes.clone(),
                        None if side.kind == kind => full.to_vec(),
                        None => Vec::new(),
                    };
                    classes.push("diff-flush");
                    classes.join(" ")
                };
                let removed = Some(phab_diff::parser::LineType::Removed);
                let added = Some(phab_diff::parser::LineType::Added);
                let (old_cell, old_content) = match &row.old {
                    Some(side) => (
                        cell(Some(id(&old_key, "OL", side.key)), Some(side.key)),
                        format!(
                            "<td class=\"{}\" data-copy-mode=\"copy-l\">{}</td>",
                            classes(side, removed, ["old", "old-full"]),
                            side.content
                        ),
                    ),
                    None => (
                        cell(None, None),
                        "<td class=\"diff-flush\" data-copy-mode=\"copy-l\"></td>".to_owned(),
                    ),
                };
                let (new_cell, new_content) = match &row.new {
                    Some(side) => (
                        cell(Some(id(&new_key, "NL", side.key)), Some(side.key)),
                        format!(
                            "<td class=\"{}\" colspan=\"2\" data-copy-mode=\"copy-r\">{}</td>",
                            classes(side, added, ["new", "new-full"]),
                            side.content
                        ),
                    ),
                    None => (
                        cell(None, None),
                        "<td class=\"diff-flush\" colspan=\"2\" data-copy-mode=\"copy-r\"></td>"
                            .to_owned(),
                    ),
                };
                let _ = write!(
                    html,
                    "<tr>{old_cell}{old_content}{new_cell}<td class=\"copy\"></td>{new_content}\
                     </tr>"
                );
            }
            if let Some(top) = gap.first() {
                html.push_str(&Self::render_notebook_gap(meta, *top, gap.len(), available));
            }
        }
        let table = self.wrap_change_in_table(&html);
        self.render_changeset_table(meta, &table)
    }

    /// The unified renderer's rows: unchanged blocks, then each run of
    /// changes as its old blocks and its new ones.
    fn render_notebook_one_up(
        layout: &[(usize, NotebookRow)],
        (old_key, new_key): (&str, &str),
        html: &mut String,
    ) -> Result<(), PageError> {
        // The layout is indexed by position: a slice of it isn't.
        if layout
            .iter()
            .enumerate()
            .any(|(position, (index, _))| position != *index)
        {
            return Err(unsupported("ranges of notebooks in the unified renderer"));
        }
        let unchanged = |row: &NotebookRow| matches!((&row.old, &row.new), (Some(old), Some(new)) if old.kind.is_none() && new.kind.is_none());
        let mut order: Vec<(&str, usize)> = Vec::new();
        let count = layout.len();
        let mut ii = 0;
        while ii < count {
            let start = ii;
            let mut jj = ii;
            while jj < count && unchanged(&layout[jj].1) {
                order.push(("unchanged", jj));
                jj += 1;
            }
            ii = jj;
            let mut kk = ii;
            while kk < count && !unchanged(&layout[kk].1) {
                order.push(("old", kk));
                kk += 1;
            }
            jj = ii;
            while jj < count && !unchanged(&layout[jj].1) {
                order.push(("new", jj));
                jj += 1;
            }
            ii = jj;
            if ii == start {
                return Err(unsupported("notebook layouts PHP fails on"));
            }
        }
        for (row_type, at) in order {
            let row = &layout[at].1;
            let mut old_key_n = row.old.as_ref().map(|side| side.key);
            let mut new_key_n = row.new.as_ref().map(|side| side.key);
            let (content, mut classes): (&str, Vec<&'static str>) =
                match (row_type, &row.old, &row.new) {
                    ("unchanged", Some(old), _) => (&old.content, Vec::new()),
                    ("old", Some(old), Some(_)) => {
                        (&old.content, old.diff_classes.clone().unwrap_or_default())
                    }
                    ("new", Some(_), Some(new)) => {
                        (&new.content, new.diff_classes.clone().unwrap_or_default())
                    }
                    ("old", Some(old), None) => {
                        new_key_n = None;
                        (&old.content, vec!["old", "old-full"])
                    }
                    ("new", None, Some(new)) => {
                        old_key_n = None;
                        (&new.content, vec!["new", "new-full"])
                    }
                    _ => continue,
                };
            classes.push("diff-flush");
            let number = |prefix: &str, side: &str, key: Option<usize>| match key {
                Some(key) => {
                    format!("<td id=\"C{prefix}{side}{key}\" data-n=\"{key}\" class=\"n\"></td>")
                }
                None => "<td class=\"n\"></td>".to_owned(),
            };
            let _ = write!(
                html,
                "<tr>{}{}<td class=\"copy\"></td><td class=\"{}\" \
                 data-copy-mode=\"copy-unified\">{content}</td></tr>",
                number(old_key, "OL", old_key_n),
                number(new_key, "NL", new_key_n),
                classes.join(" ")
            );
        }
        Ok(())
    }

    /// `renderDocumentEngineGap()`: the links showing hidden blocks.
    fn render_notebook_gap(
        meta: &mut Resources,
        top: usize,
        len: usize,
        available: usize,
    ) -> String {
        let as_i64 = |value: usize| i64::try_from(value).unwrap_or(i64::MAX);
        let links = Self::render_show_context_links_of(
            meta,
            (as_i64(top), as_i64(len), as_i64(available)),
            true,
        );
        format!(
            "<tr data-sigil=\"context-target\"><td colspan=\"6\" class=\"show-more\">{links}\
             </td></tr>"
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_are_parsed_like_php() {
        assert_eq!(parse_range(None), (None, None, vec![]));
        assert_eq!(parse_range(Some("10-30")), (Some(10), Some(30), vec![]));
        assert_eq!(
            parse_range(Some("10-30/12-3")),
            (Some(10), Some(30), vec![12, 13, 14])
        );
        assert_eq!(parse_range(Some("x")), (None, None, vec![]));
        assert_eq!(parse_range(Some("1-2/x")), (None, None, vec![]));
    }

    #[test]
    fn reads_line_numbers_stored_as_strings() {
        let spec = |line: Php| {
            line_spec(&Php::Array(vec![
                (Key::from("type"), Php::Null),
                (Key::from("text"), Php::Str(b"x\n".to_vec())),
                (Key::from("line"), line),
            ]))
        };
        assert_eq!(
            spec(Php::Str(b"20".to_vec())).unwrap().unwrap().line,
            Some(20)
        );
        assert_eq!(spec(Php::Int(21)).unwrap().unwrap().line, Some(21));
        assert!(spec(Php::Str(b"020".to_vec())).is_err());
        assert!(spec(Php::Str(b"x".to_vec())).is_err());
    }

    fn changeset_with(old: Value, new: Value, metadata: Value) -> Changeset {
        Changeset {
            id: 1,
            phid: None,
            diff_id: 1,
            old_file: None,
            filename: "a.sh".to_owned(),
            away_paths: Vec::new(),
            change_type: ChangeType::Change,
            file_type: FileType::Text,
            metadata,
            old_properties: old,
            new_properties: new,
            add_lines: 0,
            del_lines: 0,
            hunks: Vec::new(),
        }
    }

    #[test]
    fn property_changes_show_like_php() {
        let mut meta = Resources::new(0);
        // Default file modes on both sides, and no metadata: nothing.
        let changeset = changeset_with(json!([]), json!({"unix:filemode": "100644"}), json!({}));
        assert_eq!(
            render_property_change_header(&mut meta, &changeset).unwrap(),
            ""
        );
        let changeset = changeset_with(
            json!([]),
            json!({"unix:filemode": "100755"}),
            json!({"new:file:size": 2048, "old:file:mime-type": "text/x\ny"}),
        );
        assert_eq!(
            render_property_change_header(&mut meta, &changeset).unwrap(),
            "<div class=\"differential-property-table\"><div class=\"aphront-table-wrap\"><table \
             class=\"aphront-table-view\"><tr><th>Property</th><th class=\"oval\">Old \
             Value</th><th class=\"nval\">New Value</th></tr><tr><td>MIME Type</td><td \
             class=\"oval\">text/x<br />y</td><td class=\"nval\"><em>null</em></td></tr><tr><td>File \
             Size</td><td class=\"oval\"><em>null</em></td><td class=\"nval\">2 KB</td></tr><tr><td>File \
             Mode</td><td class=\"oval\"><em>null</em></td><td \
             class=\"nval\">100755</td></tr></table></div></div>"
        );
    }

    #[test]
    fn only_jupyter_diffs_json_documents() {
        let side = |text: &str| -> Vec<(i64, Option<LineSpec>)> {
            vec![(
                0,
                Some(LineSpec {
                    kind: None,
                    line: Some(1),
                    line_is_text: Some(true),
                    text: text.to_owned(),
                }),
            )]
        };
        let cache = |old: &str, new: &str| ParseCache {
            old: side(old),
            new: side(new),
            ..ParseCache::default()
        };
        let mut changeset = changeset_with(json!([]), json!([]), json!({}));
        changeset.filename = "a.json".to_owned();
        let keys = |changeset: &Changeset, cache: &ParseCache| {
            document_engine_keys(changeset, cache).map_err(|error| format!("{error:?}"))
        };
        assert_eq!(
            keys(&changeset, &cache("{\"a\": 1}\n", "[1]\n")),
            Ok(vec!["jupyter", "source"])
        );
        // An `.ini` file starting with a bracket, and a side which isn't
        // JSON.
        assert_eq!(
            keys(&changeset, &cache("[a]\nb=1\n", "[a]\nb=2\n")),
            Ok(vec!["source"])
        );
        assert_eq!(keys(&changeset, &cache("x\n", "[1]\n")), Ok(vec!["source"]));
        // A notebook renders with the Jupyter engine, from both sides'
        // texts.
        changeset.filename = "notes.IPYNB".to_owned();
        assert!(keys(&changeset, &cache("{}", "{}")).is_err());
        assert_eq!(
            notebook_sides(&changeset, &cache("{}", "[]")).map_err(|error| format!("{error:?}")),
            Ok(Some((Some("{}".to_owned()), Some("[]".to_owned()))))
        );
    }

    #[test]
    fn notebooks_diff_by_blocks() {
        let engine = phab_remarkup::syntax::Engine::new(None, &[]).unwrap();
        let notebook_of = |cells: &str| format!("{{\"nbformat\": 4, \"cells\": [{cells}]}}");
        let markdown =
            |text: &str| format!("{{\"cell_type\": \"markdown\", \"source\": \"{text}\"}}");
        let old = notebook_of(&[markdown("a b"), markdown("same"), markdown("x")].join(", "));
        let new = notebook_of(&[markdown("a c"), markdown("same")].join(", "));
        let notebook = notebook(
            &engine,
            &phab_diff::realign::DiffCommand::default(),
            (Some(&old), Some(&new)),
        )
        .unwrap();
        assert_eq!(notebook.rows.len(), 3);
        let changed = &notebook.rows[0];
        let old_side = changed.old.as_ref().unwrap();
        assert_eq!(old_side.diff_classes, Some(vec!["old"]));
        assert!(
            old_side.content.contains(
                "<div class=\"jupyter-cell-markdown\"><span class=\"bright\">a b</span></div>"
            ),
            "{}",
            old_side.content
        );
        let removed = &notebook.rows[2];
        assert!(removed.new.is_none());
        assert_eq!(removed.old.as_ref().unwrap().key, 3);
        // Revealing and slicing keep the rows' indexes.
        let layout = notebook.layout(&(Some(1), Some(1), vec![]));
        assert_eq!(layout.len(), 1);
        assert_eq!(layout[0].0, 1);
        // An added notebook has no old blocks.
        let added = notebook_fn_added(&engine, &new);
        assert!(added.rows.iter().all(|row| row.old.is_none()));
    }

    fn notebook_fn_added(engine: &phab_remarkup::syntax::Engine, new: &str) -> Notebook {
        notebook(
            engine,
            &phab_diff::realign::DiffCommand::default(),
            (None, Some(new)),
        )
        .unwrap()
    }

    #[test]
    fn coverage_is_read_like_php() {
        assert_eq!(coverage_class(b"CU", Some(1)), "C");
        assert_eq!(coverage_class(b"CU", Some(3)), "N");
        assert_eq!(coverage_class(b"C0", Some(2)), "N");
        // PHP's negative string offsets count from the end.
        assert_eq!(coverage_class(b"CU", Some(0)), "U");
        let cache = ParseCache {
            new: (1..=3)
                .map(|line| {
                    (
                        line - 1,
                        Some(LineSpec {
                            kind: Some("+".to_owned()),
                            line: Some(line),
                            line_is_text: Some(false),
                            text: "x\n".to_owned(),
                        }),
                    )
                })
                .collect(),
            ..ParseCache::default()
        };
        assert_eq!(modified_coverage(&cache, Some("CCU")), "66%");
        assert_eq!(modified_coverage(&cache, Some("NNN")), "<em>-</em>");
        assert_eq!(modified_coverage(&cache, None), "<em>-</em>");
    }

    #[test]
    fn paths_split_like_php() {
        assert_eq!(basename("a/b/c.txt"), "c.txt");
        assert_eq!(dirname("/a/b/c.txt"), "/a/b");
        assert_eq!(dirname("/c.txt"), "/");
    }

    #[test]
    fn scopes_are_found_like_php() {
        let engine = ScopeEngine::new(
            ["int main() {\n", "  int x;\n", "\n", "  return x;\n", "}\n"]
                .map(str::to_owned)
                .to_vec(),
        );
        assert_eq!(engine.scope_start(4), Some(1));
        assert_eq!(engine.scope_start(1), None);
    }

    fn spec(line: i64, is_text: bool) -> LineSpec {
        LineSpec {
            kind: None,
            line: Some(line),
            line_is_text: Some(is_text),
            text: "x\n".to_owned(),
        }
    }

    #[test]
    fn missing_lines_map_back_to_the_closest_one() {
        let side = vec![
            (0, Some(spec(5, true))),
            (1, Some(spec(6, false))),
            (2, None),
        ];
        let map = line_backmap(&side, 9);
        assert_eq!(map[&3], (1, Some(false)));
        assert_eq!(map[&5], (5, Some(true)));
        assert_eq!(map[&8], (6, Some(false)));
        assert_eq!(max_display(&side), 6);
    }

    #[test]
    fn gaps_are_computed_like_php() {
        let cache = ParseCache {
            visible: (0..3).chain(40..43).collect(),
            ..ParseCache::default()
        };
        let (gaps, mask) = gaps_and_mask(&cache, (&[], &HashSet::new()), 0, 43, 8);
        assert_eq!(gaps, vec![(3, 37)]);
        assert!(mask.contains(&2) && !mask.contains(&3) && mask.contains(&40));
    }
}
