//! `/harbormaster/log/render/<id>/[$<lines>]`
//! (`HarbormasterBuildLogRenderController`): the part of a build log
//! PHP's log view loads with scripts, from its first lines (`head`, from
//! `headOffset`), its last ones (`tail`, up to `tailOffset`) and the
//! highlighted range (`$12-14`), with "Show More" rows between them and
//! a "Follow Log" row at the end of a live log.
//!
//! The Ajax answer is PHP's JSON, markup included: the "Show More" and
//! "Follow Log" rows with their metadata, and the CSS of their icons
//! (`javelin_resources`, as `buildAjaxResponse()` names it). Without `__ajax__`, PHP shows the fragment in a page
//! ("Standalone Log Fragment"): PHP's page in the Phabricator style, for
//! logged-out visitors too (`shouldAllowPublic()`); the modern style
//! renders it in its own interface, its rows linking to the fragments
//! they would load. A log of a build whose plan the viewer can't see
//! raises the plan's policy exception (`executeOne()`: the log query
//! loads its targets, builds and plans with its raising). Also left to PHP:
//! what PHP fails on (logs without a line map, reads of bytes no chunk
//! holds, views without lines), parameters `(int)` reads differently
//! from plain integers, lines which are not UTF-8 (PHP's escaping drops
//! them), and Quicksand requests.

use std::fmt::Write as _;
use std::sync::Arc;

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::{IntoResponse, Response};
use phab_app_harbormaster::web::{self as harbormaster, LogChunk, Lookup};
use serde_json::{Value, json};

use super::{Scope, method_error};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::login::request::LoginRequest;
use crate::phui::Resources;
use crate::phui::views::Icon;
use crate::response::Page;
use crate::shell::Shell;
use crate::state::WebState;
use crate::style::Style;
use crate::viewer::WebUser;

/// The bytes a line is assumed to take when planning reads.
const BYTES_PER_LINE: i64 = 140;
/// The lines read beyond those asked for.
const BODY_LINES: i64 = 8;
/// The lines shown around a highlighted range.
const CONTEXT_LINES: i64 = 8;
/// Highlighted ranges needing more bytes than this are not shown.
const HIGHLIGHT_READ_LIMIT: i64 = 1024 * 1024 * 16;
/// `getURILineRange('lines', 1000)`.
const LINE_RANGE_LIMIT: i64 = 1000;

/// A view the request asks for: lines from (`direction` 1) or up to
/// (`direction` -1) the byte `offset`, kept within `limit`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Spec {
    offset: i64,
    lines: i64,
    direction: i64,
    limit: Option<i64>,
}

/// A planned read: the bytes fetched, from a line map marker.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Read {
    offset: i64,
    length: i64,
    line: i64,
}

/// A line of a read: its first byte, its length, its number (from 0) and
/// its text, with its line ending.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Line {
    offset: i64,
    length: i64,
    index: i64,
    data: Vec<u8>,
}

/// A view once placed in the lines of a read.
#[derive(Debug, Clone, PartialEq, Eq)]
struct View {
    spec: Spec,
    slice_key: usize,
    slice_offset: i64,
    slice_length: i64,
    /// The bytes it shows.
    offset: i64,
    length: i64,
}

/// A row of the rendered fragment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Row {
    /// "Show More" between the bytes `head` and `tail`.
    Spacer { head: i64, tail: i64 },
    /// A line, numbered from 1.
    Line {
        number: i64,
        text: String,
        highlighted: bool,
    },
    /// "Follow Log" from the byte `offset`.
    Live { offset: i64 },
}

/// The line map markers (`list($map) = $map`): `(offset, line count)`.
fn markers(line_map: &Value) -> Result<Vec<(i64, i64)>, PageError> {
    let unsupported = || PageError::Fallback("log line maps PHP can't read");
    // `if (!$map)`: PHP throws on an empty map.
    let Value::Array(parts) = line_map else {
        return Err(unsupported());
    };
    let Some(Value::Array(map)) = parts.first() else {
        return Err(unsupported());
    };
    map.iter()
        .map(|marker| match marker.as_array().map(Vec::as_slice) {
            Some([offset, count, ..]) => Ok((
                offset.as_i64().ok_or_else(unsupported)?,
                count.as_i64().ok_or_else(unsupported)?,
            )),
            _ => Err(unsupported()),
        })
        .collect()
}

/// `HarbormasterBuildLog::getReadPosition()`.
fn read_position(markers: &[(i64, i64)], read_offset: i64) -> (i64, i64) {
    let mut position = (0, 0);
    for marker in markers {
        if marker.0 > read_offset {
            break;
        }
        position = *marker;
    }
    position
}

/// `HarbormasterBuildLog::getLineSpanningRange()`, which reuses its
/// `$min_line` argument as the line found: nothing comes before line 0.
fn line_spanning_range(markers: &[(i64, i64)], max_line: i64, byte_length: i64) -> (i64, i64, i64) {
    let (mut min_pos, mut min_line, mut max_pos) = (0, 0, byte_length);
    for &(offset, count) in markers {
        if count < min_line && offset > min_pos {
            min_pos = offset;
            min_line = count;
        }
        if count > max_line {
            max_pos = max_pos.min(offset);
            break;
        }
    }
    (min_pos, max_pos, min_line)
}

/// `HarbormasterBuildLog::loadData()` of the chunks
/// [`harbormaster::log_chunks()`] found: they must be one contiguous
/// range holding every byte asked for.
fn load_data(chunks: &[LogChunk], offset: i64, length: i64) -> Result<Vec<u8>, PageError> {
    let unsupported = || PageError::Fallback("log bytes PHP can't load");
    let end = offset + length;
    let mut ranges: Vec<Option<(i64, i64)>> = chunks
        .iter()
        .map(|chunk| Some((chunk.head, chunk.tail)))
        .collect();
    if chunks.windows(2).any(|pair| pair[0].head == pair[1].head) {
        // `isort()` keeps an order MySQL doesn't define.
        return Err(unsupported());
    }
    for index in 0..ranges.len().saturating_sub(1) {
        if let (Some(current), Some(next)) = (ranges[index], ranges[index + 1])
            && next.0 == current.1
        {
            ranges[index + 1] = Some((current.0, next.1));
            ranges[index] = None;
        }
    }
    let ranges: Vec<(i64, i64)> = ranges.into_iter().flatten().collect();
    let [(head, tail)] = ranges.as_slice() else {
        return Err(unsupported());
    };
    if *head > offset || *tail < end {
        return Err(unsupported());
    }
    let text: Vec<u8> = chunks
        .iter()
        .flat_map(|chunk| chunk.text.iter().copied())
        .collect();
    // `substr()` of a text shorter or longer than the chunks say is left
    // to PHP.
    if i64::try_from(text.len()).ok() != Some(tail - head) {
        return Err(unsupported());
    }
    let start = usize::try_from(offset - head).map_err(|_| unsupported())?;
    let stop = usize::try_from(end - head).map_err(|_| unsupported())?;
    text.get(start..stop)
        .map(<[u8]>::to_vec)
        .ok_or_else(unsupported)
}

/// `getLines()`: the lines of `data`, each with its `\r\n`, `\r` or `\n`.
fn split_lines(data: &[u8]) -> Vec<Vec<u8>> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut index = 0;
    while index < data.len() {
        let end = match data[index] {
            b'\r' if data.get(index + 1) == Some(&b'\n') => index + 2,
            b'\r' | b'\n' => index + 1,
            _ => {
                index += 1;
                continue;
            }
        };
        lines.push(data[start..end].to_vec());
        start = end;
        index = end;
    }
    if start < data.len() {
        lines.push(data[start..].to_vec());
    }
    lines
}

fn byte_length(data: &[u8]) -> i64 {
    i64::try_from(data.len()).unwrap_or(i64::MAX)
}

/// The views `getHighlightViews()` adds for the lines `range` of `data`,
/// the bytes read from `min_pos`, the first of line `min_line`.
fn highlight_views(
    data: &[u8],
    (min_pos, min_line): (i64, i64),
    (range_min, range_max): (i64, i64),
    log_size: i64,
) -> Vec<Spec> {
    let mut offset = min_pos;
    let mut min_offset = None;
    let mut max_offset = None;
    for (number, line) in (min_line + 1..).zip(split_lines(data)) {
        if min_offset.is_none() && number == range_min {
            min_offset = Some(offset);
        }
        offset += byte_length(&line);
        if max_offset.is_none() && number == range_max {
            max_offset = Some(offset);
            break;
        }
    }
    let mut views = Vec::new();
    if let Some(min_offset) = min_offset {
        views.push(Spec {
            offset: min_offset,
            lines: CONTEXT_LINES + (range_max - range_min) - 1,
            direction: 1,
            limit: None,
        });
        if min_offset > 0 {
            views.push(Spec {
                offset: min_offset,
                lines: CONTEXT_LINES,
                direction: -1,
                limit: None,
            });
        }
    }
    if let Some(max_offset) = max_offset {
        views.push(Spec {
            offset: max_offset,
            lines: CONTEXT_LINES + (range_max - range_min),
            direction: -1,
            limit: None,
        });
        if max_offset < log_size {
            views.push(Spec {
                offset: max_offset,
                lines: CONTEXT_LINES,
                direction: 1,
                limit: None,
            });
        }
    }
    views
}

/// The reads of `views`: their bytes and lines, from the line map marker
/// before them.
fn plan_reads(views: &[Spec], markers: &[(i64, i64)]) -> Vec<Read> {
    views
        .iter()
        .map(|view| {
            let mut offset = view.offset;
            let mut read_length = view.lines * BYTES_PER_LINE + BODY_LINES * BYTES_PER_LINE;
            if view.direction < 0 {
                if offset > read_length {
                    offset -= read_length;
                } else {
                    read_length = offset;
                    offset = 0;
                }
            }
            let (position_offset, position_line) = read_position(markers, offset);
            Read {
                offset: position_offset,
                length: read_length + (offset - position_offset),
                line: position_line,
            }
        })
        .collect()
}

/// `mergeOverlappingReads()`: each read takes in those it overlaps.
fn merge_reads(reads: Vec<Read>) -> Vec<Read> {
    let mut reads: Vec<Option<Read>> = reads.into_iter().map(Some).collect();
    for u in 0..reads.len() {
        for v in 0..reads.len() {
            if u == v {
                continue;
            }
            let (Some(left), Some(right)) = (reads[u].clone(), reads[v].clone()) else {
                continue;
            };
            let (us, ue) = (left.offset, left.offset + left.length);
            let (vs, ve) = (right.offset, right.offset + right.length);
            if vs > ue || ve < us {
                continue;
            }
            let (min, max) = (us.min(vs), ue.max(ve));
            reads[u] = Some(Read {
                offset: min,
                length: max - min,
                line: left.line.min(right.line),
            });
            reads[v] = None;
        }
    }
    reads.into_iter().flatten().collect()
}

/// The lines of the bytes `data` of `read`.
fn read_lines(read: &Read, data: &[u8]) -> Vec<Line> {
    let mut offset = read.offset;
    let mut line = read.line;
    split_lines(data)
        .into_iter()
        .map(|text| {
            let length = byte_length(&text);
            let found = Line {
                offset,
                length,
                index: line,
                data: text,
            };
            line += 1;
            offset += length;
            found
        })
        .collect()
}

/// `array_slice()` of the lines.
fn slice(lines: &[Line], offset: i64, length: i64) -> &[Line] {
    let start = usize::try_from(offset).unwrap_or(0).min(lines.len());
    let end = start
        .saturating_add(usize::try_from(length).unwrap_or(0))
        .min(lines.len());
    &lines[start..end]
}

/// Places each view in the lines of the read holding its anchor byte,
/// then trims it to the bytes it may show.
fn place_views(
    specs: Vec<Spec>,
    reads: &[Read],
    lines: &[Vec<Line>],
) -> Result<Vec<View>, PageError> {
    let mut views = Vec::new();
    for spec in specs {
        let anchor = if spec.direction < 0 {
            spec.offset - 1
        } else {
            spec.offset
        };
        // The fetched range is the planned one, before the read was cut
        // at the end of the log.
        let slice_key = reads
            .iter()
            .position(|read| read.offset <= anchor && read.offset + read.length >= anchor)
            .ok_or(PageError::Fallback("log views PHP can't find"))?;
        let anchor_key = lines[slice_key]
            .iter()
            .position(|line| line.offset <= anchor && line.offset + line.length > anchor)
            .ok_or(PageError::Fallback("log views PHP can't find"))?;
        let anchor_key = i64::try_from(anchor_key).unwrap_or(i64::MAX);
        let slice_offset = if spec.direction > 0 {
            anchor_key
        } else {
            0.max(anchor_key - (spec.lines - 1))
        };
        let slice_length = spec.lines;
        let sliced = slice(&lines[slice_key], slice_offset, slice_length);
        let Some(first) = sliced.first() else {
            return Err(PageError::Fallback("log views without lines"));
        };
        let data_offset = first.offset;
        let data_length: i64 = sliced.iter().map(|line| line.length).sum();
        let (mut view_offset, mut view_length);
        if spec.direction > 0 {
            view_offset = spec.offset;
            view_length = data_length;
            if data_offset < view_offset {
                view_length -= view_offset - data_offset;
            }
            if let Some(limit) = spec.limit
                && limit < view_offset + view_length
            {
                view_length = limit - view_offset;
            }
        } else {
            view_offset = data_offset;
            view_length = data_length;
            if data_offset + data_length > spec.offset {
                view_length -= (data_offset + data_length) - spec.offset;
            }
            if let Some(limit) = spec.limit
                && limit > view_offset
            {
                view_length -= limit - view_offset;
                view_offset = limit;
            }
        }
        if view_length < 0 {
            return Err(PageError::Fallback("log views of a negative length"));
        }
        views.push(View {
            spec,
            slice_key,
            slice_offset,
            slice_length,
            offset: view_offset,
            length: view_length,
        });
    }
    Ok(views)
}

/// `mergeOverlappingViews()`: views of the same lines which overlap, or
/// nearly, become one.
fn merge_views(views: Vec<View>) -> Vec<View> {
    let body_bytes = BODY_LINES * BYTES_PER_LINE;
    let mut views: Vec<Option<View>> = views.into_iter().map(Some).collect();
    for u in 0..views.len() {
        for v in 0..views.len() {
            if u == v {
                continue;
            }
            let (Some(left), Some(right)) = (views[u].clone(), views[v].clone()) else {
                continue;
            };
            if left.slice_key != right.slice_key {
                continue;
            }
            let (us, ue) = (left.offset, left.offset + left.length);
            let (vs, ve) = (right.offset, right.offset + right.length);
            if vs > ue + body_bytes || us > ve + body_bytes {
                continue;
            }
            let (uss, use_) = (left.slice_offset, left.slice_offset + left.slice_length);
            let (vss, vse) = (right.slice_offset, right.slice_offset + right.slice_length);
            if uss > vse + BODY_LINES || vss > use_ + BODY_LINES {
                continue;
            }
            let offset = us.min(vs);
            let slice_offset = uss.min(vss);
            views[u] = Some(View {
                offset,
                length: ue.max(ve) - offset,
                slice_offset,
                slice_length: use_.max(vse) - slice_offset,
                ..left
            });
            views[v] = None;
        }
    }
    views.into_iter().flatten().collect()
}

/// `substr()` of bytes from `start` (PHP's negative starts count from
/// the end).
fn substr(data: &[u8], start: i64) -> Vec<u8> {
    let length = byte_length(data);
    let start = if start < 0 {
        (length + start).max(0)
    } else {
        start.min(length)
    };
    data[usize::try_from(start).unwrap_or(0)..].to_vec()
}

/// The lines a view shows, trimmed to its bytes: the first line loses
/// what comes before the view, and a line running past its end keeps its
/// last bytes (as PHP does).
fn view_data(view: &View, lines: &[Line]) -> Vec<Line> {
    let mut lines: Vec<Option<Line>> = slice(lines, view.slice_offset, view.slice_length)
        .iter()
        .cloned()
        .map(Some)
        .collect();
    for entry in &mut lines {
        let Some(line) = entry else {
            continue;
        };
        if line.offset >= view.offset {
            break;
        }
        let trim = view.offset - line.offset;
        if trim != 0 && trim >= byte_length(&line.data) {
            *entry = None;
            continue;
        }
        line.data = substr(&line.data, trim);
        line.length = byte_length(&line.data);
        line.offset += trim;
        break;
    }
    let view_end = view.offset + view.length;
    for entry in &mut lines {
        let Some(line) = entry else {
            continue;
        };
        let line_end = line.offset + line.length;
        if line_end <= view_end {
            continue;
        }
        let trim = line_end - view_end;
        if trim >= byte_length(&line.data) {
            *entry = None;
            continue;
        }
        line.data = substr(&line.data, -trim);
        line.length = byte_length(&line.data);
    }
    lines.into_iter().flatten().collect()
}

/// What a request asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Request {
    /// `head`, between 0 and 1024.
    head_lines: i64,
    /// `tail`, between 0 and 1024.
    tail_lines: i64,
    /// `headOffset`.
    head_offset: i64,
    /// `tailOffset`, the size of the log by default.
    tail_offset: Option<i64>,
    /// The highlighted lines.
    highlight: Option<(i64, i64)>,
}

/// `getInt()` of a parameter: plain integers only; what else `(int)`
/// reads (`1e3`, `12abc`...) is left to PHP.
fn int_param(request: &LoginRequest, name: &str) -> Result<Option<i64>, PageError> {
    if !request.array(name).is_empty() {
        return Err(PageError::Fallback("log parameters which are lists"));
    }
    let Some(value) = request.str(name) else {
        return Ok(None);
    };
    if value.is_empty() {
        return Ok(Some(0));
    }
    let digits = value.strip_prefix('-').unwrap_or(value);
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(PageError::Fallback("log parameters which aren't integers"));
    }
    value
        .parse()
        .map(Some)
        .map_err(|_| PageError::Fallback("log parameters which aren't integers"))
}

/// `parseURILineRange()` of `\d+(-\d+)?`, the route's `lines`.
fn line_range(lines: Option<&str>) -> Option<(i64, i64)> {
    let lines = lines?;
    let mut values = Vec::new();
    for part in lines.splitn(2, '-') {
        // The route only matches digits; `(int)` saturates.
        let value = part.parse::<i64>().unwrap_or(i64::MAX);
        if value == 0 {
            return None;
        }
        values.push(value);
    }
    let (mut first, mut last) = match values.as_slice() {
        [only] => (*only, *only),
        [first, last] => (*first, *last),
        _ => return None,
    };
    if last < first {
        std::mem::swap(&mut first, &mut last);
    }
    if last - first > LINE_RANGE_LIMIT {
        last = first + LINE_RANGE_LIMIT;
    }
    Some((first, last))
}

/// The largest offset a fragment request may carry (2^53, where PHP's
/// integers and the page's JavaScript numbers still agree).
const MAX_OFFSET: i64 = 1 << 53;

impl Request {
    fn parse(request: &LoginRequest, lines: Option<&str>) -> Result<Self, PageError> {
        let clamp = |value: Option<i64>, default: i64| value.unwrap_or(default).clamp(0, 1024);
        // Offsets the page never sends (negative, or so large that the byte
        // counts would overflow where PHP turns to floats): PHP's.
        let offset = |value: Option<i64>| match value {
            Some(value) if !(0..=MAX_OFFSET).contains(&value) => {
                Err(PageError::Fallback("log fragments with unusual offsets"))
            }
            value => Ok(value),
        };
        Ok(Self {
            head_lines: clamp(int_param(request, "head")?, 8),
            tail_lines: clamp(int_param(request, "tail")?, 16),
            head_offset: offset(int_param(request, "headOffset")?)?.unwrap_or(0),
            tail_offset: offset(int_param(request, "tailOffset")?)?,
            highlight: line_range(lines),
        })
    }
}

/// The log as rendering reads it.
struct Source<'a, S> {
    state: &'a S,
    log_id: i64,
    /// `getByteLength()`.
    byte_length: i64,
    /// `getTotalByteLength()`.
    size: i64,
    live: bool,
    markers: Vec<(i64, i64)>,
}

impl<S: WebState> Source<'_, S> {
    /// `loadData()`.
    async fn load(&self, offset: i64, length: i64) -> Result<Vec<u8>, PageError> {
        let chunks = harbormaster::log_chunks(
            self.state.database(),
            self.log_id,
            (offset, offset + length),
        )
        .await
        .map_err(|error| match error {
            harbormaster::LogError::Chunk(_) => PageError::Fallback("a log PHP can't read"),
            harbormaster::LogError::Db(error) => error.into(),
        })?;
        load_data(&chunks, offset, length)
    }
}

/// The rows of the fragment `request` asks for.
async fn render<S: WebState>(
    source: &Source<'_, S>,
    request: &Request,
) -> Result<Vec<Row>, PageError> {
    let log_size = source.size;
    let tail_offset = request.tail_offset.unwrap_or(log_size);
    let mut specs = Vec::new();
    if request.head_lines > 0 {
        specs.push(Spec {
            offset: request.head_offset,
            lines: request.head_lines,
            direction: 1,
            limit: Some(tail_offset),
        });
    }
    if let Some((range_min, range_max)) = request.highlight {
        let (min_pos, max_pos, min_line) =
            line_spanning_range(&source.markers, range_max, source.byte_length);
        let length = max_pos - min_pos;
        if length <= HIGHLIGHT_READ_LIMIT {
            let data = source.load(min_pos, length).await?;
            specs.extend(highlight_views(
                &data,
                (min_pos, min_line),
                (range_min, range_max),
                log_size,
            ));
        }
    }
    if request.tail_lines > 0 {
        specs.push(Spec {
            offset: tail_offset,
            lines: request.tail_lines,
            direction: -1,
            limit: Some(request.head_offset),
        });
    }
    if specs.is_empty() {
        return Err(PageError::Fallback("log fragments without views"));
    }

    let reads = merge_reads(plan_reads(&specs, &source.markers));
    let mut lines = Vec::new();
    for read in &reads {
        let mut length = read.length;
        if read.offset + length > log_size {
            length = log_size - read.offset;
        }
        if length < 0 {
            return Err(PageError::Fallback("log reads past the end of the log"));
        }
        let data = source.load(read.offset, length).await?;
        lines.push(read_lines(read, &data));
    }
    let views = merge_views(place_views(specs, &reads, &lines)?);
    rows(source, request, &views, &lines)
}

/// The rows of the merged views, with "Show More" between them and
/// "Follow Log" after the last line of a live log.
fn rows<S>(
    source: &Source<'_, S>,
    request: &Request,
    views: &[View],
    lines: &[Vec<Line>],
) -> Result<Vec<Row>, PageError> {
    let log_size = source.size;
    let tail_offset = request.tail_offset.unwrap_or(log_size);
    let shown: Vec<Vec<Line>> = views
        .iter()
        .map(|view| view_data(view, &lines[view.slice_key]))
        .collect();

    let mut rows = Vec::new();
    let (Some(head_view), Some(tail_view)) = (views.first(), views.last()) else {
        return Err(PageError::Fallback("log fragments without views"));
    };
    if head_view.offset > request.head_offset {
        rows.push(Row::Spacer {
            head: request.head_offset,
            tail: head_view.offset,
        });
    }
    for (index, (view, view_lines)) in views.iter().zip(&shown).enumerate() {
        if index > 0 {
            let previous = &views[index - 1];
            rows.push(Row::Spacer {
                head: previous.offset + previous.length,
                tail: view.offset,
            });
        }
        for line in view_lines {
            let number = line.index + 1;
            let text = String::from_utf8(line.data.clone())
                .map_err(|_| PageError::Fallback("log lines which are not UTF-8"))?;
            rows.push(Row::Line {
                number,
                text,
                highlighted: request
                    .highlight
                    .is_some_and(|(min, max)| number >= min && number <= max),
            });
        }
    }
    let tail_end = tail_view.offset + tail_view.length;
    if tail_end < tail_offset {
        rows.push(Row::Spacer {
            head: tail_end,
            tail: tail_offset,
        });
    }
    if source.live && tail_end == log_size {
        let offset = shown
            .last()
            .and_then(|lines| lines.last())
            .map_or(0, |line| line.offset);
        rows.push(Row::Live { offset });
    }
    Ok(rows)
}

/// `renderActionTable()`: a row holding a table of action cells.
fn action_table(cells: &str) -> String {
    format!(
        "<tr><th></th><td class=\"harbormaster-log-expand-cell\"><table \
         class=\"harbormaster-log-expand-table\"><tr>{cells}</tr></table></td></tr>"
    )
}

/// `renderExpandRow()`: "Show More Above", "Show More (N Bytes)" and
/// "Show More Below" between the bytes `head` and `tail`, each link with
/// the fragment it loads as its metadata. A link's metadata comes before
/// its icon's: `javelin_tag()` adds it before rendering its content.
fn expand_row(resources: &mut Resources, head: i64, tail: i64) -> String {
    let mut link = |head_lines: i64, tail_lines: i64, text: &dyn Fn(&mut Resources) -> String| {
        let meta = resources.add_metadata(json!({
            "headOffset": head,
            "tailOffset": tail,
            "head": head_lines,
            "tail": tail_lines,
        }));
        let text = text(resources);
        format!("<a data-sigil=\"harbormaster-log-expand\" data-meta=\"{meta}\">{text}</a>")
    };
    let up = link(128, 0, &|resources| {
        format!(
            "Show More Above {}",
            Icon::new("fa-chevron-up").render(resources)
        )
    });
    let bytes = escape(&format!(
        "Show More ({} Bytes)",
        crate::system::thousands(tail - head)
    ));
    let mid = link(128, 128, &|_| bytes.clone());
    let down = link(0, 128, &|resources| {
        format!(
            "{} Show More Below",
            Icon::new("fa-chevron-down").render(resources)
        )
    });
    action_table(&format!(
        "<td class=\"harbormaster-log-expand-up\">{up}</td><td \
         class=\"harbormaster-log-expand-mid\">{mid}</td><td \
         class=\"harbormaster-log-expand-down\">{down}</td>"
    ))
}

/// `renderLiveRow()`: "Follow Log" from the byte `offset`, and "Stop
/// Following Log" (the icons are created first, but render with their
/// links, after the links' metadata).
fn live_row(resources: &mut Resources, offset: i64) -> String {
    let follow = resources.add_metadata(json!({
        "headOffset": offset,
        "head": 0,
        "tail": 1024,
        "live": true,
    }));
    let down_icon = Icon::new("fa-angle-double-down").render(resources);
    let stop = resources.add_metadata(json!({ "stop": true }));
    let pause_icon = Icon::new("fa-pause").render(resources);
    action_table(&format!(
        "<td class=\"harbormaster-log-follow\"><a class=\"harbormaster-log-follow-start\" \
         data-sigil=\"harbormaster-log-expand harbormaster-log-live\" \
         data-meta=\"{follow}\">{down_icon} Follow Log</a><a \
         class=\"harbormaster-log-follow-stop\" data-sigil=\"harbormaster-log-expand\" \
         data-meta=\"{stop}\">{pause_icon} Stop Following Log</a></td>"
    ))
}

/// The markup of PHP's Ajax answer: the rows in order (their metadata
/// and icons added to `resources` as PHP renders them), then the table
/// with its own metadata, the log's URI.
fn ajax_markup(
    rows: &[Row],
    log_uri: &str,
    resources: &mut Resources,
) -> Result<String, PageError> {
    let mut body = String::new();
    for row in rows {
        let (number, text, highlighted) = match row {
            Row::Line {
                number,
                text,
                highlighted,
            } => (number, text, highlighted),
            Row::Spacer { head, tail } => {
                body.push_str(&expand_row(resources, *head, *tail));
                continue;
            }
            Row::Live { offset } => {
                body.push_str(&live_row(resources, *offset));
                continue;
            }
        };
        if text.contains('\u{7f}') {
            // `json_encode()` leaves DEL as it is.
            return Err(PageError::Fallback("log lines with DEL characters"));
        }
        body.push_str(if *highlighted {
            "<tr class=\"phabricator-source-highlight\">"
        } else {
            "<tr>"
        });
        let _ = write!(
            body,
            "<th><a href=\"{}\" data-n=\"{number}\"></a></th><td>{}</td></tr>",
            escape(&format!("{log_uri}${number}")),
            escape(text)
        );
    }
    let meta = resources.add_metadata(json!({ "uri": log_uri }));
    Ok(format!(
        "<table class=\"harbormaster-log-table PhabricatorMonospaced\" \
         data-sigil=\"phabricator-source\" data-meta=\"{meta}\">{body}</table>"
    ))
}

/// A row of the standalone page.
pub(crate) struct FragmentRow {
    /// The links of a "Show More" or "Follow Log" row: text, icon, URI.
    links: Vec<(String, &'static str, String)>,
    /// A line: its number, its link and its text.
    line: Option<(i64, String, String)>,
    highlighted: bool,
}

#[derive(Template)]
#[template(path = "hm_log_fragment.html")]
pub(crate) struct FragmentPage {
    shell: Shell,
    id: i64,
    rows: Vec<FragmentRow>,
}

/// The rows of the standalone page: "Show More" and "Follow Log" link to
/// the fragments PHP's scripts would load.
fn fragment_rows(rows: Vec<Row>, id: i64) -> Vec<FragmentRow> {
    let render_uri = |params: &[(&str, String)]| {
        let query: String = form_urlencoded::Serializer::new(String::new())
            .extend_pairs(params.iter().map(|(key, value)| (*key, value.as_str())))
            .finish();
        format!("/harbormaster/log/render/{id}/?{query}")
    };
    rows.into_iter()
        .map(|row| match row {
            Row::Spacer { head, tail } => {
                let link = |head_lines: i64, tail_lines: i64| {
                    render_uri(&[
                        ("headOffset", head.to_string()),
                        ("tailOffset", tail.to_string()),
                        ("head", head_lines.to_string()),
                        ("tail", tail_lines.to_string()),
                    ])
                };
                FragmentRow {
                    links: vec![
                        ("Show More Above".to_owned(), "fa-chevron-up", link(128, 0)),
                        (
                            format!(
                                "Show More ({} Bytes)",
                                crate::system::thousands(tail - head)
                            ),
                            "",
                            link(128, 128),
                        ),
                        (
                            "Show More Below".to_owned(),
                            "fa-chevron-down",
                            link(0, 128),
                        ),
                    ],
                    line: None,
                    highlighted: false,
                }
            }
            Row::Line {
                number,
                text,
                highlighted,
            } => FragmentRow {
                links: Vec::new(),
                line: Some((
                    number,
                    format!("/harbormaster/log/view/{id}/${number}"),
                    text,
                )),
                highlighted,
            },
            Row::Live { offset } => FragmentRow {
                links: vec![(
                    "Follow Log".to_owned(),
                    "fa-angle-double-down",
                    render_uri(&[
                        ("headOffset", offset.to_string()),
                        ("head", "0".to_owned()),
                        ("tail", "1024".to_owned()),
                    ]),
                )],
                line: None,
                highlighted: false,
            },
        })
        .collect()
}

/// `GET|POST /harbormaster/log/render/{id}/[${lines}]`.
async fn handle<S: WebState>(
    state: &S,
    (viewer, style): (&WebUser, Style),
    (id, lines): (i64, Option<&str>),
    method: Method,
    (uri, headers, body): (Uri, HeaderMap, Bytes),
) -> Result<Response, PageError> {
    let form = LoginRequest::new(method, uri.clone(), headers.clone(), &body);
    // A logged-out visitor's page in the modern style is PHP's.
    if viewer.is_anonymous() && style != Style::Phabricator && !form.exists("__ajax__") {
        viewer.require_logged_in()?;
    }
    viewer
        .require_application(state, super::APPLICATION)
        .await?;
    let scope = Scope::new(state, viewer);
    let request = scope.request();
    let log = match harbormaster::log(&request, id)
        .await
        .map_err(method_error)?
    {
        Lookup::Visible(log) => log,
        Lookup::Missing | Lookup::Denied => return Err(PageError::NotFound),
    };
    // `executeOne()` raises the policy exception of the build's plan when
    // the viewer can't see it, before anything is read (PHP checks no
    // CSRF token here).
    let target = harbormaster::targets_by_phid(&request, std::slice::from_ref(&log.target_phid))
        .await
        .map_err(method_error)?
        .pop()
        .ok_or(PageError::Fallback("a visible log without its target"))?;
    let build = harbormaster::builds_by_phid(&request, &[target.build_phid])
        .await
        .map_err(method_error)?
        .pop()
        .ok_or(PageError::Fallback("a visible target without its build"))?;
    super::plan::hidden_plans_check(state, &request, std::slice::from_ref(&build.plan_phid))
        .await?;
    if form.is_post() {
        // `JX.Request` posts the token in its header only.
        if !crate::workflow::has_valid_csrf(state, viewer, &form)? {
            return Err(PageError::Fallback("invalid CSRF tokens"));
        }
    }
    if form.exists("__quicksand__") {
        return Err(PageError::Fallback("Quicksand requests"));
    }
    let request = Request::parse(&form, lines)?;
    let layout = harbormaster::log_layout(state.database(), log.id).await?;
    let byte_length = i64::try_from(log.byte_length)
        .map_err(|_| PageError::Fallback("logs too large to read"))?;
    let source = Source {
        state,
        log_id: log.id,
        byte_length,
        size: if byte_length != 0 {
            byte_length
        } else {
            layout.chunk_bytes
        },
        live: layout.live,
        markers: markers(&layout.line_map)?,
    };
    let rows = render(&source, &request).await?;

    let log_uri = format!("/harbormaster/log/view/{id}/");
    if form.exists("__ajax__") {
        let block = match form.str("__metablock__") {
            None | Some("") => 0,
            Some(block) => block
                .parse::<i64>()
                .map_err(|_| PageError::Fallback("unusual metadata blocks"))?,
        };
        let mut resources = Resources::new(block);
        let markup = ajax_markup(&rows, &log_uri, &mut resources)?;
        let map =
            crate::celerity::load().ok_or(PageError::Fallback("a Celerity map Rust can't read"))?;
        let answer = resources
            .ajax_answer(&map, state.config(), "default", json!({ "markup": markup }))
            .ok_or(PageError::Fallback("resources Rust can't find"))?;
        let body = format!(
            "for (;;);{}",
            phab_conduit::json::encode(&Value::Object(answer))
        );
        return Ok(crate::datasource::ajax_response(state, &headers, body));
    }
    if style == Style::Phabricator {
        return fragment_page(state, viewer, &headers, id, &rows).await;
    }
    let title = format!("Build Log {id} - Standalone Fragment");
    let current = uri.path_and_query().map_or("/", |path| path.as_str());
    Ok(Page(FragmentPage {
        shell: Shell::for_user(state.config(), viewer, &title, current),
        id,
        rows: fragment_rows(rows, id),
    })
    .into_response())
}

/// The standalone page of a fragment in the Phabricator style: PHP's
/// "Standalone Log Fragment" box under its crumbs. The table renders in
/// the controller, before the page requires its resources.
async fn fragment_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    id: i64,
    rows: &[Row],
) -> Result<Response, PageError> {
    use crate::phui::page::{Chrome, Page as PhuiPage};
    use crate::phui::views::{Header, ObjectBox};
    let chrome = Chrome::load(state, viewer, headers).await?;
    let log_uri = format!("/harbormaster/log/view/{id}/");
    let mut resources = Resources::new(0);
    let table = ajax_markup(rows, &log_uri, &mut resources)?;
    resources.require("harbormaster-css");
    Chrome::will_render(&mut resources);
    let mut render_box = ObjectBox::new();
    render_box.header = Some(Header::new("Standalone Log Fragment"));
    render_box.background = Some("phui-box-blue-property".to_owned());
    render_box.children = Box::new(move |_: &mut Resources| table.clone());
    let footer = render_box.render(&mut resources);
    let body = crate::phui::views::two_column_without_header(&mut resources, &footer);
    let page = PhuiPage {
        title: format!("Build Log {id} \u{b7} Standalone Fragment"),
        application: &super::phabricator::HARBORMASTER,
        crumb_actions: Vec::new(),
        crumbs: super::phabricator::crumbs(&[
            (&format!("Build Log {id}"), Some(log_uri.clone())),
            ("Fragment", None),
        ]),
        crumbs_border: true,
        nav: None,
        application_menu: super::phabricator::ENGINE.navigation_for(viewer, None),
        classes: Vec::new(),
    };
    let html = chrome.render(&mut resources, state.config(), &page, &body, headers)?;
    Ok(crate::phui::page::html_response(
        state.config(),
        headers,
        state.now(),
        html,
    ))
}

/// `/harbormaster/log/render/{id}/`.
pub(crate) async fn show<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicPostViewer(viewer): crate::viewer::PublicPostViewer,
    style: Style,
    Path(id): Path<i64>,
    method: Method,
    (uri, headers): (Uri, HeaderMap),
    body: Bytes,
) -> Result<Response, PageError> {
    crate::error_pages::shown_to_visitors(
        handle(
            state.as_ref(),
            (&viewer, style),
            (id, None),
            method,
            (uri, headers, body),
        )
        .await,
    )
}

/// `/harbormaster/log/render/{id}/${lines}`.
pub(crate) async fn show_lines<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicPostViewer(viewer): crate::viewer::PublicPostViewer,
    style: Style,
    Path((id, lines)): Path<(i64, String)>,
    method: Method,
    (uri, headers): (Uri, HeaderMap),
    body: Bytes,
) -> Result<Response, PageError> {
    // `(?:\$(?P<lines>\d+(?:-\d+)?))?`.
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    let range = lines
        .strip_prefix('$')
        .filter(|range| match range.split_once('-') {
            Some((first, last)) => digits(first) && digits(last),
            None => digits(range),
        })
        .ok_or(PageError::NotFound)?;
    crate::error_pages::shown_to_visitors(
        handle(
            state.as_ref(),
            (&viewer, style),
            (id, Some(range)),
            method,
            (uri, headers, body),
        )
        .await,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk(head: i64, text: &str) -> LogChunk {
        LogChunk {
            head,
            tail: head + byte_length(text.as_bytes()),
            text: text.as_bytes().to_vec(),
        }
    }

    #[test]
    fn splits_lines_like_php() {
        assert_eq!(
            split_lines(b"a\r\nb\rc\n\nd"),
            vec![
                b"a\r\n".to_vec(),
                b"b\r".to_vec(),
                b"c\n".to_vec(),
                b"\n".to_vec(),
                b"d".to_vec()
            ]
        );
        assert_eq!(split_lines(b""), Vec::<Vec<u8>>::new());
        assert_eq!(split_lines(b"x\n"), vec![b"x\n".to_vec()]);
    }

    #[test]
    fn loads_contiguous_bytes_only() {
        let chunks = [chunk(0, "abc"), chunk(3, "defg")];
        assert_eq!(load_data(&chunks, 2, 3).unwrap(), b"cde");
        assert_eq!(load_data(&chunks, 0, 7).unwrap(), b"abcdefg");
        assert!(load_data(&chunks, 0, 8).is_err());
        assert!(load_data(&[chunk(0, "abc"), chunk(4, "x")], 0, 5).is_err());
        assert!(load_data(&[], 0, 0).is_err());
    }

    #[test]
    fn parses_line_ranges_like_php() {
        assert_eq!(line_range(Some("12")), Some((12, 12)));
        assert_eq!(line_range(Some("14-12")), Some((12, 14)));
        assert_eq!(line_range(Some("0-3")), None);
        assert_eq!(line_range(Some("1-5000")), Some((1, 1001)));
        assert_eq!(line_range(None), None);
    }

    #[test]
    fn reads_line_maps() {
        assert_eq!(
            markers(&json!([[], 1368, 40, "Cg=="])).unwrap(),
            Vec::<(i64, i64)>::new()
        );
        assert_eq!(
            markers(&json!([[[0, 0], [2048, 30]], 1, 2, ""])).unwrap(),
            vec![(0, 0), (2048, 30)]
        );
        assert!(markers(&json!([])).is_err());
        assert_eq!(read_position(&[(0, 0), (2048, 30)], 3000), (2048, 30));
        assert_eq!(read_position(&[(10, 1)], 3), (0, 0));
        assert_eq!(
            line_spanning_range(&[(100, 5), (200, 10)], 7, 500),
            (0, 200, 0)
        );
    }

    /// The fragment of a short log, whose head and tail views merge.
    #[test]
    fn renders_a_short_log_in_one_view() {
        let text = "one\ntwo\nthree\n";
        let size = byte_length(text.as_bytes());
        let specs = vec![
            Spec {
                offset: 0,
                lines: 8,
                direction: 1,
                limit: Some(size),
            },
            Spec {
                offset: size,
                lines: 16,
                direction: -1,
                limit: Some(0),
            },
        ];
        let reads = merge_reads(plan_reads(&specs, &[]));
        assert_eq!(
            reads,
            vec![Read {
                offset: 0,
                length: 2240,
                line: 0
            }]
        );
        let lines = vec![read_lines(&reads[0], text.as_bytes())];
        let views = merge_views(place_views(specs, &reads, &lines).unwrap());
        assert_eq!(views.len(), 1);
        assert_eq!((views[0].offset, views[0].length), (0, size));
        let shown = view_data(&views[0], &lines[0]);
        assert_eq!(
            shown.iter().map(|line| line.index).collect::<Vec<_>>(),
            [0, 1, 2]
        );
        let rows: Vec<Row> = shown
            .into_iter()
            .map(|line| Row::Line {
                number: line.index + 1,
                text: String::from_utf8(line.data).unwrap(),
                highlighted: line.index == 1,
            })
            .collect();
        assert_eq!(
            ajax_markup(
                &rows[..2],
                "/harbormaster/log/view/1/",
                &mut Resources::new(3)
            )
            .unwrap(),
            "<table class=\"harbormaster-log-table PhabricatorMonospaced\" \
             data-sigil=\"phabricator-source\" data-meta=\"3_0\"><tr><th><a \
             href=\"/harbormaster/log/view/1/$1\" data-n=\"1\"></a></th><td>one\n</td></tr><tr \
             class=\"phabricator-source-highlight\"><th><a href=\"/harbormaster/log/view/1/$2\" \
             data-n=\"2\"></a></th><td>two\n</td></tr></table>"
        );
        // "Show More" and "Follow Log": their links' metadata come first,
        // in the order PHP renders them, the table's last.
        let mut resources = Resources::new(0);
        let markup = ajax_markup(
            &[
                Row::Spacer {
                    head: 4,
                    tail: 1234,
                },
                Row::Live { offset: 9 },
            ],
            "/x/",
            &mut resources,
        )
        .unwrap();
        assert!(markup.contains(
            "<td class=\"harbormaster-log-expand-mid\"><a data-sigil=\"harbormaster-log-expand\" \
             data-meta=\"0_2\">Show More (1,230 Bytes)</a></td>"
        ));
        assert!(markup.contains(
            "<a class=\"harbormaster-log-follow-start\" data-sigil=\"harbormaster-log-expand \
             harbormaster-log-live\" data-meta=\"0_5\">"
        ));
        assert!(markup.contains("Stop Following Log</a></td></tr></table></td></tr></table>"));
        assert!(markup.contains("data-meta=\"0_9\"><tr><th></th>"));
    }

    /// A view starting inside a line drops the line's first bytes, and a
    /// line running past the end keeps its last bytes, as PHP does.
    #[test]
    fn trims_views_like_php() {
        let lines = read_lines(
            &Read {
                offset: 0,
                length: 12,
                line: 0,
            },
            b"abcd\nefgh\nij",
        );
        let view = View {
            spec: Spec {
                offset: 2,
                lines: 3,
                direction: 1,
                limit: None,
            },
            slice_key: 0,
            slice_offset: 0,
            slice_length: 3,
            offset: 2,
            length: 6,
        };
        let shown = view_data(&view, &lines);
        assert_eq!(
            shown
                .iter()
                .map(|line| (line.offset, line.data.clone()))
                .collect::<Vec<_>>(),
            vec![(2, b"cd\n".to_vec()), (5, b"h\n".to_vec())]
        );
    }
}
