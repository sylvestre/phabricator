//! `DifferentialChangesetParser::process()`: the parse PHP caches
//! ([`ParseCache`]), computed from the hunks, for the changesets PHP never
//! caches (comparisons of two diffs). The lines are highlighted as PHP
//! highlights them, with Pygments ([`phab_remarkup::syntax`]), then their
//! URLs linked, their changed runs marked and their tabs and suspicious
//! characters replaced, on the highlighted HTML.

use std::collections::{HashMap, HashSet};

use phab_diff::intraline::{Segment, SegmentKind};
use phab_diff::parser::{DepthChange, HunkParser, Line, LineType};
use phab_diff::realign::{self, DiffCommand};
use phab_diff::{Changeset, view};
use phab_remarkup::Markup;
use phab_remarkup::syntax::Engine;

use crate::changeset_ajax::{Html, LineSpec, ParseCache};
use crate::error::PageError;

/// `DifferentialChangesetParser::HIGHLIGHT_BYTE_LIMIT`.
const HIGHLIGHT_BYTE_LIMIT: usize = 262_144;

/// The changeset the parser processes and what it knows about it.
pub(crate) struct Parse<'a> {
    /// The changeset, with its hunks.
    pub(crate) changeset: &'a Changeset,
    /// `getFileType()` is text or a symlink: a changeset without changes
    /// is then "unchanged".
    pub(crate) is_text: bool,
    /// `differential.generated-paths` matches the file name.
    pub(crate) generated_path: bool,
    /// A top-level render (no range), which skips highlighting shielded
    /// files.
    pub(crate) top_level: bool,
    /// The language the viewer picked (`getHighlightLanguage()`), which
    /// replaces the file name's, without its size limit.
    pub(crate) language: Option<&'a str>,
}

fn failed(reason: &'static str) -> PageError {
    PageError::Fallback(reason)
}

/// `process()`: runs the realignment's `diff` and Pygments; call it from
/// a blocking task.
pub(crate) fn process(
    parse: &Parse<'_>,
    engine: &Engine,
    diff_command: &DiffCommand,
) -> Result<ParseCache, PageError> {
    let changeset = parse.changeset;
    let mut parser =
        HunkParser::parse(&changeset.hunks).map_err(|_| failed("hunks PHP can't parse"))?;
    realign::realign(changeset, &mut parser, diff_command)
        .map_err(|_| failed("changesets whose realignment fails"))?;
    parser.reparse_for_special_attributes();

    let unchanged = !parser.has_any_changes() && parse.is_text;
    let deleted = parser.is_deleted();
    let move_away = changeset.change_type == phab_diff::ChangeType::MoveAway;
    let intraline = parser.intraline_diffs();
    let visible = parser.visible_lines_mask(view::DEFAULT_LINES_OF_CONTEXT);
    let hunk_starts = HunkParser::hunk_start_lines(&changeset.hunks);
    let new_corpus = parser.new_corpus().concat();
    // `markGenerated()`, without event listeners.
    let generated = new_corpus.contains("@generated")
        || parse.generated_path
        || view::has_generated_attribute(&changeset.metadata);

    let (old_offsets, new_offsets) = hunk_first_lines(changeset);
    let mut cache = ParseCache {
        visible: visible
            .iter()
            .enumerate()
            .filter(|(_, shown)| **shown)
            .map(|(row, _)| i64::try_from(row).map_err(|_| failed("huge changesets")))
            .collect::<Result<HashSet<_>, _>>()?,
        old: rows(&parser.old_lines, &old_offsets)?,
        new: rows(&parser.new_lines, &new_offsets)?,
        depth_only: intraline
            .depth_only
            .iter()
            .map(|(row, depth)| {
                let depth = match depth {
                    DepthChange::In => ">",
                    DepthChange::Out => "<",
                };
                Ok((
                    i64::try_from(*row).map_err(|_| failed("huge changesets"))?,
                    depth.to_owned(),
                ))
            })
            .collect::<Result<_, PageError>>()?,
        old_render: None,
        new_render: None,
        special: HashMap::from([
            ("attr:unchanged".to_owned(), unchanged),
            ("attr:deleted".to_owned(), deleted),
            ("attr:moveaway".to_owned(), move_away),
            ("attr:generated".to_owned(), generated),
        ]),
        hunk_starts: hunk_starts.into_iter().collect(),
        highlighting_disabled: false,
    };
    if parse.top_level && (generated || unchanged || deleted) {
        return Ok(cache);
    }

    let old_corpus = parser.old_corpus().concat();
    // `getHighlightFuture()`: `if (!$language)`.
    let picked = parse
        .language
        .filter(|language| !language.is_empty() && *language != "0");
    let language = engine.language_from_filename(changeset.filename.as_bytes());
    let mut highlight = |corpus: &str| -> Result<Markup, PageError> {
        let mut language = language.as_deref();
        if let Some(picked) = picked {
            language = Some(picked.as_bytes());
        } else if language != Some(b"txt") && corpus.len() > HIGHLIGHT_BYTE_LIMIT {
            cache.highlighting_disabled = true;
            language = Some(b"txt");
        }
        engine
            .highlight_source(language, corpus.as_bytes())
            .map_err(|unsupported| failed(unsupported.0))
    };
    let (old_highlighted, new_highlighted) = (highlight(&old_corpus)?, highlight(&new_corpus)?);
    let old_intra: HashMap<usize, &[Segment]> = intraline
        .diffs
        .iter()
        .map(|(row, diff)| (*row, diff.old.as_slice()))
        .collect();
    let new_intra: HashMap<usize, &[Segment]> = intraline
        .diffs
        .iter()
        .map(|(row, diff)| (*row, diff.new.as_slice()))
        .collect();
    cache.old_render = Some(render_lines(
        &parser.old_lines,
        &old_highlighted,
        &old_intra,
    )?);
    cache.new_render = Some(render_lines(
        &parser.new_lines,
        &new_highlighted,
        &new_intra,
    )?);
    Ok(cache)
}

/// The rows of a side, as the cache keeps them; `offsets` are the lines
/// PHP holds as strings.
fn rows(
    lines: &[Option<Line>],
    offsets: &HashSet<i64>,
) -> Result<Vec<(i64, Option<LineSpec>)>, PageError> {
    lines
        .iter()
        .enumerate()
        .map(|(row, line)| {
            let row = i64::try_from(row).map_err(|_| failed("huge changesets"))?;
            Ok((
                row,
                line.as_ref()
                    .map(|line| line_spec(line, offsets.contains(&line.line))),
            ))
        })
        .collect()
}

/// The lines `parseHunksForLineData()` numbers from a hunk's offset, on
/// the old and the new side: the first each hunk has on a side. PHP holds
/// them as strings (the offsets, as MySQL or the diff parser gives them),
/// and the lines after them as the integers it counts.
fn hunk_first_lines(changeset: &Changeset) -> (HashSet<i64>, HashSet<i64>) {
    let mut old = HashSet::new();
    let mut new = HashSet::new();
    for hunk in &changeset.hunks {
        let (mut has_old, mut has_new) = (false, false);
        let mut previous = b' ';
        for line in hunk.changes.split_inclusive('\n') {
            let mut kind = line.as_bytes().first().copied().unwrap_or(b' ');
            if kind == b'\\' {
                kind = previous;
            }
            match kind {
                b'+' => has_new = true,
                b'-' => has_old = true,
                _ => {
                    has_old = true;
                    has_new = true;
                }
            }
            previous = kind;
        }
        if has_old {
            old.insert(hunk.old_offset);
        }
        if has_new {
            new.insert(hunk.new_offset);
        }
    }
    (old, new)
}

/// The cached form of a parsed line, whose number PHP holds as a string
/// when `is_text`.
fn line_spec(line: &Line, is_text: bool) -> LineSpec {
    LineSpec {
        kind: line.kind.map(|kind| {
            match kind {
                LineType::Added => "+",
                LineType::Removed => "-",
                LineType::NoNewline => "\\",
            }
            .to_owned()
        }),
        line: Some(line.line),
        line_is_text: Some(is_text),
        text: line.text.clone(),
    }
}

/// A line of the highlighted corpus: safe HTML or a string.
struct Rendered {
    bytes: Vec<u8>,
    safe: bool,
}

impl Rendered {
    /// `phutil_safe_html()`: an empty string stays a string.
    fn new(bytes: Vec<u8>, safe: bool) -> Self {
        let safe = safe && !bytes.is_empty();
        Self { bytes, safe }
    }
}

/// `processHighlightedSource()` then `applyIntraline()`: the rendered
/// lines of a side, by row.
fn render_lines(
    lines: &[Option<Line>],
    highlighted: &Markup,
    intra: &HashMap<usize, &[Segment]>,
) -> Result<HashMap<i64, Html>, PageError> {
    let safe = matches!(highlighted, Markup::Html(_));
    let corpus = highlighted.as_bytes();
    // `phutil_split_lines()`: an empty corpus is one empty string.
    let pieces: Vec<Rendered> = if corpus.is_empty() {
        vec![Rendered::new(Vec::new(), false)]
    } else {
        corpus
            .split_inclusive(|byte| *byte == b'\n')
            .map(|line| Rendered::new(line.to_vec(), safe))
            .collect()
    };
    let mut render = HashMap::new();
    for (row, piece) in pieces.into_iter().enumerate() {
        // Rows without a line on this side are dropped.
        if matches!(lines.get(row), Some(None)) {
            continue;
        }
        let html = String::from_utf8(piece.bytes)
            .map_err(|_| failed("highlighted lines which aren't UTF-8"))?;
        let mut line = Rendered::new(
            crate::source_link::linkify_line(&html).into_bytes(),
            piece.safe,
        );
        if let Some(segments) = intra.get(&row) {
            line = Rendered::new(apply_intraline_diff(&line.bytes, segments), line.safe);
        }
        let line = Rendered::new(adjust_for_display(&line.bytes), line.safe);
        let text = String::from_utf8(line.bytes).map_err(|_| failed("lines which aren't UTF-8"))?;
        let row = i64::try_from(row).map_err(|_| failed("huge changesets"))?;
        render.insert(
            row,
            if line.safe {
                Html::Safe(text)
            } else {
                Html::Text(text)
            },
        );
    }
    Ok(render)
}

/// `PhabricatorDifferenceEngine::applyIntralineDiff()`: the changed runs
/// of a rendered line in spans, counting the characters of its text (an
/// entity is one) and closing the spans around its tags.
pub(crate) fn apply_intraline_diff(line: &[u8], segments: &[Segment]) -> Vec<u8> {
    const HIGHLIGHT_CLOSE: &[u8] = b"</span>";
    let mut stack = segments.iter();
    let mut buffer = Vec::with_capacity(line.len() + 32);
    let (mut position, mut start, mut end) = (0, 0, 0);
    let (mut highlight, mut tag, mut entity) = (false, false, false);
    let mut open_tag: &[u8] = b"";
    let n = line.len();
    for (i, &byte) in line.iter().enumerate() {
        if position == end {
            let segment = loop {
                let Some(segment) = stack.next() else {
                    buffer.extend_from_slice(&line[i..]);
                    return buffer;
                };
                start = end;
                end += segment.length;
                if segment.kind != SegmentKind::Same {
                    break segment;
                }
            };
            open_tag = match segment.kind {
                SegmentKind::DepthIn => b"<span class=\"depth-in\">",
                SegmentKind::DepthOut => b"<span class=\"depth-out\">",
                _ => b"<span class=\"bright\">",
            };
        }
        if !highlight && !tag && !entity && position == start {
            buffer.extend_from_slice(open_tag);
            highlight = true;
        }
        if byte == b'<' {
            tag = true;
            if highlight {
                buffer.extend_from_slice(HIGHLIGHT_CLOSE);
            }
        }
        if !tag {
            if byte == b'&' {
                entity = true;
            }
            if entity && byte == b';' {
                entity = false;
            }
            if !entity {
                position += 1;
            }
        }
        buffer.push(byte);
        if tag && byte == b'>' {
            tag = false;
            if highlight {
                buffer.extend_from_slice(open_tag);
            }
        }
        if highlight && (position == end || i == n - 1) {
            buffer.extend_from_slice(HIGHLIGHT_CLOSE);
            highlight = false;
        }
    }
    buffer
}

/// The `<span>` of a suspicious character (`newSuspiciousCharacterRules()`).
fn suspicious_span(key: &[u8], title: &str, replacement: &str) -> Vec<u8> {
    let mut span = b"<span data-copy-text=\"".to_vec();
    span.extend_from_slice(key);
    span.extend_from_slice(b"\" class=\"suspicious-character\" title=\"");
    span.extend_from_slice(title.as_bytes());
    span.extend_from_slice(b"\">");
    span.extend_from_slice(replacement.as_bytes());
    span.extend_from_slice(b"</span>");
    span
}

/// The labels of the control characters, `None` for tab, newline and
/// carriage return, which are left alone.
const CONTROL: [Option<&str>; 32] = [
    Some("NULL"),
    Some("SOH"),
    Some("STX"),
    Some("ETX"),
    Some("EOT"),
    Some("ENQ"),
    Some("ACK"),
    Some("BEL"),
    Some("BS"),
    None,
    None,
    Some("VT"),
    Some("FF"),
    None,
    Some("SO"),
    Some("SI"),
    Some("DLE"),
    Some("DC1"),
    Some("DC2"),
    Some("DC3"),
    Some("DC4"),
    Some("NAK"),
    Some("SYN"),
    Some("ETB"),
    Some("CAN"),
    Some("EM"),
    Some("SUB"),
    Some("ESC"),
    Some("FS"),
    Some("GS"),
    Some("RS"),
    Some("US"),
];

/// `adjustRenderedLineForDisplay()`: tabs as spaces, then suspicious
/// characters as visible symbols.
pub(crate) fn adjust_for_display(line: &[u8]) -> Vec<u8> {
    let line = replace_tabs_with_spaces(line, 2);
    let mut output = Vec::with_capacity(line.len());
    let mut index = 0;
    while index < line.len() {
        let rest = &line[index..];
        if rest.starts_with(b"\xE2\x80\x8B") {
            output.extend(suspicious_span(b"\xE2\x80\x8B", "ZWS", "!"));
            index += 3;
        } else if rest.starts_with(b"\xC2\xA0") {
            output.extend(suspicious_span(b"\xC2\xA0", "NBSP", "!"));
            index += 2;
        } else if rest[0] == 0x7f {
            output.extend(suspicious_span(b"\x7F", "DEL (0x7F)", "\u{2421}"));
            index += 1;
        } else if let Some(Some(label)) = CONTROL.get(usize::from(rest[0])) {
            let byte = rest[0];
            let symbol = char::from_u32(0x2400 + u32::from(byte)).expect("a control picture");
            output.extend(suspicious_span(
                &[byte],
                &format!("{label} (0x{byte:02X})"),
                &symbol.to_string(),
            ));
            index += 1;
        } else {
            output.push(rest[0]);
            index += 1;
        }
    }
    output
}

/// The `<span>` standing for a tab `width` columns wide.
fn tab_span(width: usize) -> Vec<u8> {
    format!("<span data-copy-text=\"\t\">{}</span>", " ".repeat(width)).into_bytes()
}

/// `DifferentialChangesetParser::replaceTabsWithSpaces()`: tabs outside
/// tags, as spans of spaces to the next tab stop.
pub(crate) fn replace_tabs_with_spaces(line: &[u8], tab_width: usize) -> Vec<u8> {
    let head = line.iter().take_while(|byte| **byte == b'\t').count();
    let mut output = tab_span(tab_width).repeat(head);
    let line = &line[head..];
    if !line.contains(&b'\t') {
        output.extend_from_slice(line);
        return output;
    }
    // Long lines: an approximation, as in PHP.
    if line.len() > 256 {
        for &byte in line {
            if byte == b'\t' {
                output.extend(tab_span(tab_width));
            } else {
                output.push(byte);
            }
        }
        return output;
    }
    let mut in_tag = false;
    let mut position = 0;
    let mut expand = |piece: &[u8], output: &mut Vec<u8>| {
        match piece {
            b">" => in_tag = false,
            _ if in_tag => {}
            b"<" => in_tag = true,
            b"\t" => {
                let count = tab_width - (position % tab_width);
                position += count;
                output.extend(tab_span(count));
                return;
            }
            _ => position += 1,
        }
        output.extend_from_slice(piece);
    };
    // `/^[\x01-\x7F]*\z/`: one byte a character; otherwise characters
    // with their combining marks.
    if line.iter().all(|byte| (0x01..=0x7f).contains(byte)) {
        for byte in line {
            expand(std::slice::from_ref(byte), &mut output);
        }
    } else {
        match std::str::from_utf8(line) {
            Ok(text) => {
                for character in phab_diff::intraline::utf8v_combined(text) {
                    expand(character.as_bytes(), &mut output);
                }
            }
            // `phutil_utf8v_combined()` throws; the highlighter's output
            // is UTF-8.
            Err(_) => output.extend_from_slice(line),
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hunks_number_their_first_lines_from_their_offsets() {
        let hunk = |old_offset, new_offset, changes: &str| phab_diff::Hunk {
            old_offset,
            old_len: 0,
            new_offset,
            new_len: 0,
            changes: changes.to_owned(),
        };
        let changeset = Changeset {
            id: 1,
            phid: None,
            diff_id: 1,
            old_file: None,
            filename: "a".to_owned(),
            away_paths: Vec::new(),
            change_type: phab_diff::ChangeType::Change,
            file_type: phab_diff::FileType::Text,
            metadata: serde_json::Value::Null,
            old_properties: serde_json::Value::Null,
            new_properties: serde_json::Value::Null,
            add_lines: 0,
            del_lines: 0,
            hunks: vec![
                hunk(3, 3, " a\n-b\n+c\n"),
                hunk(10, 10, "+d\n\\ No newline at end of file\n"),
                hunk(20, 21, "-e\n"),
            ],
        };
        let (old, new) = hunk_first_lines(&changeset);
        assert_eq!(old, HashSet::from([3, 20]));
        assert_eq!(new, HashSet::from([3, 10]));
    }

    fn segments(spec: &[(SegmentKind, usize)]) -> Vec<Segment> {
        spec.iter()
            .map(|(kind, length)| Segment::new(*kind, *length))
            .collect()
    }

    #[test]
    fn intraline_runs_skip_tags_and_entities() {
        use SegmentKind::{Changed, Same};
        let html = br#"<span class="k">let</span> x = &quot;a&quot;;"#;
        // "let x = " is 8 characters, then `"a"` is changed.
        let marked = apply_intraline_diff(html, &segments(&[(Same, 8), (Changed, 3), (Same, 1)]));
        assert_eq!(
            String::from_utf8(marked).unwrap(),
            r#"<span class="k">let</span> x = <span class="bright">&quot;a&quot;</span>;"#
        );
        let marked = apply_intraline_diff(
            br#"a<span class="k">bc</span>d"#,
            &segments(&[(Same, 1), (Changed, 2), (Same, 1)]),
        );
        assert_eq!(
            String::from_utf8(marked).unwrap(),
            r#"a<span class="bright"></span><span class="k"><span class="bright">bc</span></span>d"#
        );
    }

    #[test]
    fn tabs_become_spans() {
        let tab = |width: usize| String::from_utf8(tab_span(width)).unwrap();
        assert_eq!(
            String::from_utf8(replace_tabs_with_spaces(b"\t\tx\ty", 2)).unwrap(),
            format!("{}{}x{}y", tab(2), tab(2), tab(1))
        );
        assert_eq!(
            String::from_utf8(replace_tabs_with_spaces(b"<b\t>a\t", 2)).unwrap(),
            format!("<b\t>a{}", tab(1))
        );
        assert_eq!(
            String::from_utf8(replace_tabs_with_spaces("é\tx".as_bytes(), 2)).unwrap(),
            format!("é{}x", tab(1))
        );
    }

    #[test]
    fn suspicious_characters_are_shown() {
        assert_eq!(
            String::from_utf8(adjust_for_display(b"a\x01\x7F\xC2\xA0\n")).unwrap(),
            "a<span data-copy-text=\"\x01\" class=\"suspicious-character\" title=\"SOH \
             (0x01)\">\u{2401}</span><span data-copy-text=\"\x7F\" \
             class=\"suspicious-character\" title=\"DEL (0x7F)\">\u{2421}</span><span \
             data-copy-text=\"\u{a0}\" class=\"suspicious-character\" title=\"NBSP\">!</span>\n"
        );
    }
}
