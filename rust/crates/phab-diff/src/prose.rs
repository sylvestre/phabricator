//! Port of `PhutilProseDifferenceEngine` and `PhutilProseDiff`: the
//! differences between two texts, by paragraph, then sentence, word and
//! character, as the change details of a transaction show them
//! (`PhabricatorApplicationTransactionTextDiffDetailView`).
//!
//! Paragraphs are compared by their hashes with the system `diff`
//! (`PhabricatorDocumentEngineBlocks::newTwoUpLayout()`, through
//! `PhabricatorDifferenceEngine` and `DifferentialHunkParser`), the finer
//! levels with the edit distance matrix ([`crate::edit_distance`]).

use crate::edit_distance::{Costs, EditDistance, Smoothing};
use crate::parser::{HunkParser, LineType};
use crate::realign::{DiffCommand, RealignError, raw_diff};
use crate::{intraline, unified};

/// A part of a diff: `=` (unchanged), `-` (removed) or `+` (added), and
/// its text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    /// The type.
    pub kind: char,
    /// The text.
    pub text: String,
}

/// `PhutilProseDiff`: the parts of a diff.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProseDiff {
    parts: Vec<Part>,
}

/// The characters `combineRuns()` keeps out of changes when both sides
/// start or end with them.
fn is_layout(byte: u8) -> bool {
    matches!(
        byte,
        b' ' | b'\n' | b'.' | b'!' | b',' | b'?' | b']' | b'[' | b'(' | b')' | b'<' | b'>'
    )
}

impl ProseDiff {
    /// `addPart()`.
    pub fn add_part(&mut self, kind: char, text: impl Into<String>) {
        self.parts.push(Part {
            kind,
            text: text.into(),
        });
    }

    /// `getParts()`.
    pub fn parts(&self) -> &[Part] {
        &self.parts
    }

    /// `reorderParts()`: removals before additions within each run of
    /// changes, then consecutive parts of a type merged.
    pub fn reorder_parts(&mut self) {
        let mut old_run: Vec<Part> = Vec::new();
        let mut new_run: Vec<Part> = Vec::new();
        let mut result = Vec::new();
        for part in self.parts.drain(..) {
            match part.kind {
                '-' => old_run.push(part),
                '+' => new_run.push(part),
                _ => {
                    if !old_run.is_empty() || !new_run.is_empty() {
                        result.extend(combine_runs(&old_run, &new_run));
                        old_run.clear();
                        new_run.clear();
                    }
                    result.push(part);
                }
            }
        }
        if !old_run.is_empty() || !new_run.is_empty() {
            result.extend(combine_runs(&old_run, &new_run));
        }
        let mut combined: Vec<Part> = Vec::new();
        for part in result {
            match combined.last_mut() {
                Some(last) if last.kind == part.kind => last.text.push_str(&part.text),
                _ => combined.push(part),
            }
        }
        self.parts = combined;
    }
}

/// `combineRuns()`: a run of removals and one of additions, with their
/// common prefix and suffix of layout characters unchanged.
fn combine_runs(old_run: &[Part], new_run: &[Part]) -> Vec<Part> {
    let old: String = old_run.iter().map(|part| part.text.as_str()).collect();
    let new: String = new_run.iter().map(|part| part.text.as_str()).collect();
    let (old_bytes, new_bytes) = (old.as_bytes(), new.as_bytes());
    let min = old_bytes.len().min(new_bytes.len());
    let prefix = old_bytes
        .iter()
        .zip(new_bytes)
        .take(min)
        .take_while(|(o, n)| o == n && is_layout(**o))
        .count();
    let suffix = old_bytes
        .iter()
        .rev()
        .zip(new_bytes.iter().rev())
        .take(min - prefix)
        .take_while(|(o, n)| o == n && is_layout(**o))
        .count();
    // Layout characters are ASCII: the cuts are on character boundaries.
    let mut results = Vec::new();
    if prefix > 0 {
        results.push(Part {
            kind: '=',
            text: old[..prefix].to_owned(),
        });
    }
    if prefix < old.len() {
        results.push(Part {
            kind: '-',
            text: old[prefix..old.len() - suffix].to_owned(),
        });
    }
    if prefix < new.len() {
        results.push(Part {
            kind: '+',
            text: new[prefix..new.len() - suffix].to_owned(),
        });
    }
    if suffix > 0 {
        results.push(Part {
            kind: '=',
            text: old[old.len() - suffix..].to_owned(),
        });
    }
    results
}

/// PHP's `trim()` characters.
fn is_php_space(character: char) -> bool {
    matches!(character, ' ' | '\t' | '\n' | '\r' | '\0' | '\x0B')
}

/// `trimApart()`: the leading whitespace, the text and the trailing
/// whitespace, each when not empty.
pub fn trim_apart(input: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let corpus = input.trim_start_matches(is_php_space);
    if corpus.len() != input.len() {
        parts.push(input[..input.len() - corpus.len()].to_owned());
    }
    let trimmed = corpus.trim_end_matches(is_php_space);
    if !trimmed.is_empty() {
        parts.push(trimmed.to_owned());
    }
    if trimmed.len() != corpus.len() {
        parts.push(corpus[trimmed.len()..].to_owned());
    }
    parts
}

/// `preg_split()` with `PREG_SPLIT_DELIM_CAPTURE` on runs of the
/// delimiters: text and delimiter pieces, alternating.
fn split_capture(corpus: &str, is_delimiter: impl Fn(char) -> bool) -> Vec<&str> {
    let mut pieces = Vec::new();
    let mut start = 0;
    let mut chars = corpus.char_indices().peekable();
    while let Some((index, character)) = chars.next() {
        if !is_delimiter(character) {
            continue;
        }
        let mut end = index + character.len_utf8();
        while let Some(&(next, next_character)) = chars.peek() {
            if !is_delimiter(next_character) {
                break;
            }
            end = next + next_character.len_utf8();
            chars.next();
        }
        pieces.push(&corpus[start..index]);
        pieces.push(&corpus[index..end]);
        start = end;
    }
    pieces.push(&corpus[start..]);
    pieces
}

/// `splitCorpus()`: paragraphs, sentences, words or characters.
fn split_corpus(corpus: &str, level: u8) -> Vec<String> {
    let pieces = match level {
        0 => split_capture(corpus, |character| character == '\n'),
        1 => split_capture(corpus, |character| {
            matches!(character, '\n' | ',' | '!' | ';' | '?' | '.')
        }),
        // `\s` without the `u` flag: ASCII whitespace.
        2 => split_capture(corpus, |character| {
            matches!(character, ' ' | '\t' | '\n' | '\x0B' | '\x0C' | '\r')
        }),
        _ => return intraline::utf8v_combined(corpus),
    };
    stitch_pieces(&pieces, level)
}

/// `stitchPieces()`: each text with its delimiter, trimmed apart above
/// the word level; a final empty piece is dropped.
fn stitch_pieces(pieces: &[&str], level: u8) -> Vec<String> {
    let mut results = Vec::new();
    for pair in pieces.chunks(2) {
        let result: String = pair.concat();
        if level < 2 {
            results.extend(trim_apart(&result));
        } else {
            results.push(result);
        }
    }
    if results.last().is_some_and(String::is_empty) {
        results.pop();
    }
    results
}

/// `newHashDiff()`: the paragraphs compared by their hashes, a line each,
/// with `diff`, as `newTwoUpLayout()` aligns them.
fn hash_diff(
    old_parts: &[String],
    new_parts: &[String],
    command: &DiffCommand,
) -> Result<ProseDiff, RealignError> {
    let hash = |part: &String| phab_core::hash::digest_for_index(part.as_bytes());
    let list = |parts: &[String]| {
        let mut list = parts.iter().map(hash).collect::<Vec<_>>().join("\n");
        list.push('\n');
        list
    };
    let raw = raw_diff(&list(old_parts), &list(new_parts), command)?;
    let mut parser = HunkParser::parse(&unified::parse_hunks(&raw)?)?;
    parser.reparse_for_special_attributes();
    // The blocks of each hash, in order (`array_shift()` of the map).
    let mut old_queue: Vec<(String, &String)> =
        old_parts.iter().map(|part| (hash(part), part)).collect();
    let mut new_queue: Vec<(String, &String)> =
        new_parts.iter().map(|part| (hash(part), part)).collect();
    let take = |queue: &mut Vec<(String, &String)>, text: &str| -> Option<String> {
        let wanted = text.trim_end_matches('\n');
        if wanted.is_empty() {
            return None;
        }
        let index = queue.iter().position(|(hash, _)| hash == wanted)?;
        Some(queue.remove(index).1.clone())
    };
    let mut diff = ProseDiff::default();
    for (old, new) in parser.old_lines.iter().zip(&parser.new_lines) {
        let old_block = old
            .as_ref()
            .and_then(|line| Some((take(&mut old_queue, &line.text)?, line.kind)));
        let new_block = new
            .as_ref()
            .and_then(|line| take(&mut new_queue, &line.text));
        match (old_block, new_block) {
            (Some((old, kind)), Some(new)) => {
                if kind == Some(LineType::Removed) {
                    diff.add_part('-', old);
                    diff.add_part('+', new);
                } else {
                    diff.add_part('=', old);
                }
            }
            (Some((old, _)), None) => diff.add_part('-', old),
            (None, Some(new)) => diff.add_part('+', new),
            (None, None) => {}
        }
    }
    Ok(diff)
}

/// `newEditDistanceMatrixDiff()`: the parts aligned by edit distance, and
/// whether they were too many to compare.
fn edit_distance_diff(old_parts: &[String], new_parts: &[String], level: u8) -> (ProseDiff, bool) {
    let costs = Costs {
        maximum_length: Some(128),
        smoothing: if level > 1 {
            Smoothing::Full
        } else {
            Smoothing::None
        },
        ..Costs::default()
    };
    let matrix = EditDistance::new(costs, old_parts, new_parts);
    let edits = matrix.edit_string();
    let (mut old, mut new) = (0, 0);
    let mut diff = ProseDiff::default();
    for edit in edits.chars() {
        match edit {
            's' => {
                diff.add_part('=', old_parts[old].clone());
                old += 1;
                new += 1;
            }
            'd' => {
                diff.add_part('-', old_parts[old].clone());
                old += 1;
            }
            'i' => {
                diff.add_part('+', new_parts[new].clone());
                new += 1;
            }
            _ => {
                diff.add_part('-', old_parts[old].clone());
                diff.add_part('+', new_parts[new].clone());
                old += 1;
                new += 1;
            }
        }
    }
    (diff, matrix.reached_maximum_length())
}

/// `getDiff()`: the differences between `old` and `new`; `command`
/// compares paragraphs.
pub fn diff(old: &str, new: &str, command: &DiffCommand) -> Result<ProseDiff, RealignError> {
    build_diff(old, new, 0, command)
}

/// A block of `buildDiff()`: an unchanged part, or what changed between
/// two of them (removed and added text).
enum Block {
    Same(String),
    Changed(String, String),
}

/// `buildDiff()` at a level, refining the changed blocks at the next.
fn build_diff(
    old: &str,
    new: &str,
    level: u8,
    command: &DiffCommand,
) -> Result<ProseDiff, RealignError> {
    let old_parts = split_corpus(old, level);
    let new_parts = split_corpus(new, level);
    let (mut diff, too_large) = if level == 0 {
        (hash_diff(&old_parts, &new_parts, command)?, false)
    } else {
        edit_distance_diff(&old_parts, &new_parts, level)
    };
    diff.reorder_parts();
    if level == 3 {
        return Ok(diff);
    }
    let mut blocks = Vec::new();
    let mut block: Option<(String, String)> = None;
    for part in diff.parts() {
        match part.kind {
            '=' => {
                if let Some((old, new)) = block.take() {
                    blocks.push(Block::Changed(old, new));
                }
                blocks.push(Block::Same(part.text.clone()));
            }
            '-' => block.get_or_insert_default().0.push_str(&part.text),
            _ => block.get_or_insert_default().1.push_str(&part.text),
        }
    }
    if let Some((old, new)) = block {
        blocks.push(Block::Changed(old, new));
    }
    let mut result = ProseDiff::default();
    for block in blocks {
        match block {
            Block::Same(text) => result.add_part('=', text),
            Block::Changed(old, new) => match (old.is_empty(), new.is_empty()) {
                (true, true) => {}
                (true, false) => result.add_part('+', new),
                (false, true) => result.add_part('-', old),
                // Too big to diff: not subdivided.
                _ if too_large => {
                    result.add_part('-', old);
                    result.add_part('+', new);
                }
                _ => result
                    .parts
                    .extend(build_diff(&old, &new, level + 1, command)?.parts),
            },
        }
    }
    result.reorder_parts();
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The parts as `PhutilProseDiffTestCase` writes them.
    fn parts(old: &str, new: &str) -> Vec<String> {
        diff(old, new, &DiffCommand::default())
            .unwrap()
            .parts()
            .iter()
            .map(|part| format!("{} {}", part.kind, part.text))
            .collect()
    }

    #[test]
    fn trims_apart_like_php() {
        let cases: [(&str, &[&str]); 6] = [
            ("", &[]),
            ("a", &["a"]),
            (" a ", &[" ", "a", " "]),
            (" a", &[" ", "a"]),
            ("a ", &["a", " "]),
            (" a b ", &[" ", "a b", " "]),
        ];
        for (input, expected) in cases {
            assert_eq!(trim_apart(input), expected, "{input:?}");
        }
    }

    #[test]
    fn diffs_like_php() {
        let cases: [(&str, &str, &[&str]); 14] = [
            ("", "", &[]),
            (
                "xxx\nyyy",
                "xxx\nzzz\nyyy",
                &["= xxx\n", "+ zzz\n", "= yyy"],
            ),
            (
                "xxx\nzzz\nyyy",
                "xxx\nyyy",
                &["= xxx\n", "- zzz\n", "= yyy"],
            ),
            ("xxx", "xxxyyy\n.zzz", &["= xxx", "+ yyy\n.zzz"]),
            (
                "They say the shark has nine lives.",
                "They say the cat has nine lives.",
                &["= They say the ", "- shark", "+ cat", "=  has nine lives."],
            ),
            (
                "Rising quickly, she says",
                "Rising quickly, she remarks:",
                &["= Rising quickly, she ", "- says", "+ remarks:"],
            ),
            (
                "See screenshots",
                "Viewed video files",
                &["- See screenshots", "+ Viewed video files"],
            ),
            ("xaaax", "xbbbx", &["- xaaax", "+ xbbbx"]),
            (" aaa ", " bbb ", &["=  ", "- aaa", "+ bbb", "=  "]),
            (
                "aaa aaa aaa aaa, bbb bbb bbb bbb.",
                "aaa aaa aaa aaa, bbb bbb bbb bbb.\n\n- ccc ccc ccc",
                &["= aaa aaa aaa aaa, bbb bbb bbb bbb.", "+ \n\n- ccc ccc ccc"],
            ),
            (
                "aaa aaa aaa aaa, bbb bbb bbb bbb.",
                "aaa aaa aaa aaa bbb bbb bbb bbb.",
                &["= aaa aaa aaa aaa", "- ,", "=  bbb bbb bbb bbb."],
            ),
            (
                "aaa aaa aaa aaa, bbb bbb bbb bbb.",
                "aaa aaa aaa aaa bbb bbb bbb bbb.\n\n- ccc ccc ccc!",
                &[
                    "= aaa aaa aaa aaa",
                    "- ,",
                    "=  bbb bbb bbb bbb.",
                    "+ \n\n- ccc ccc ccc!",
                ],
            ),
            (
                "[ ] Walnuts",
                "[X] Walnuts",
                &["= [", "-  ", "+ X", "= ] Walnuts"],
            ),
            (
                "[[ ./week49 ]]",
                "[[ ./week50 ]]",
                &["= [[ ./week", "- 49", "+ 50", "=  ]]"],
            ),
        ];
        for (old, new, expected) in cases {
            assert_eq!(parts(old, new), expected, "{old:?} -> {new:?}");
        }
    }

    #[test]
    fn large_corpora_are_not_subdivided() {
        let paragraph = "xyz. ".repeat(50);
        let paragraph = paragraph.trim_end();
        let corpus = format!("{paragraph}\n\n").repeat(50);
        let corpus = corpus.trim_end();
        assert_eq!(
            parts(corpus, &format!("aaa\n\n{corpus}\n\nzzz")),
            [
                "+ aaa\n\n".to_owned(),
                format!("= {corpus}"),
                "+ \n\nzzz".to_owned()
            ]
        );
    }
}
