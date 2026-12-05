//! `PhabricatorDocumentEngineBlocks::newTwoUpLayout()`: the blocks of two
//! documents (a document engine's cells), aligned by their difference
//! hashes as lines of a diff, with the rows shown around the changes.

use crate::parser::{HunkParser, LineType};
use crate::realign::{DiffCommand, RealignError, raw_diff};
use crate::unified;

/// A block of a row: its index in its side's list and its difference type
/// (`None`: unchanged).
pub type RowBlock = (usize, Option<LineType>);

/// A row of the layout: a block of either side or both.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// The old side's block.
    pub old: Option<RowBlock>,
    /// The new side's block.
    pub new: Option<RowBlock>,
    /// Whether the row shows (`generateVisibleBlocksMask(2)`), not in a
    /// gap.
    pub visible: bool,
}

/// `newDiffSpec()`: the hashes as lines.
fn spec(hashes: &[String]) -> String {
    let mut list = hashes.join("\n");
    list.push('\n');
    list
}

/// `newTwoUpLayout()` of two lists of blocks, given as their difference
/// hashes (which hold no newline), before revealing and slicing: the rows,
/// in order, without those with no block. Runs a process and waits for it.
pub fn two_up_layout(
    old: &[String],
    new: &[String],
    command: &DiffCommand,
) -> Result<Vec<Row>, RealignError> {
    let raw = raw_diff(&spec(old), &spec(new), command)?;
    let mut parser = HunkParser::parse(&unified::parse_hunks(&raw)?)?;
    parser.reparse_for_special_attributes();
    let mask = parser.visible_blocks_mask(2);
    // The blocks of each hash, in order (`array_shift()` of the map).
    let mut old_queue: Vec<(usize, &String)> = old.iter().enumerate().collect();
    let mut new_queue: Vec<(usize, &String)> = new.iter().enumerate().collect();
    let take = |queue: &mut Vec<(usize, &String)>, text: &str| -> Option<usize> {
        let wanted = text.trim_end_matches('\n');
        if wanted.is_empty() {
            return None;
        }
        let at = queue.iter().position(|(_, hash)| hash.as_str() == wanted)?;
        Some(queue.remove(at).0)
    };
    let count = parser.old_lines.len();
    let mut rows = Vec::new();
    for ii in 0..count {
        let visible = mask.get(ii).copied().unwrap_or(false);
        let old_block = parser
            .old_lines
            .get(ii)
            .and_then(Option::as_ref)
            .and_then(|line| Some((take(&mut old_queue, &line.text)?, line.kind)));
        let new_block = parser
            .new_lines
            .get(ii)
            .and_then(Option::as_ref)
            .and_then(|line| Some((take(&mut new_queue, &line.text)?, line.kind)));
        if old_block.is_none() && new_block.is_none() {
            continue;
        }
        rows.push(Row {
            old: old_block,
            new: new_block,
            visible,
        });
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hashes(list: &[&str]) -> Vec<String> {
        list.iter().map(|hash| (*hash).to_owned()).collect()
    }

    #[test]
    fn blocks_align_by_hash() {
        let rows = two_up_layout(
            &hashes(&["a", "b", "c", "d", "e", "f", "g"]),
            &hashes(&["a", "x", "c", "d", "e", "f", "g", "h"]),
            &DiffCommand::default(),
        )
        .unwrap();
        assert_eq!(rows.len(), 8);
        assert_eq!(rows[0].old, Some((0, None)));
        assert_eq!(rows[1].old, Some((1, Some(LineType::Removed))));
        assert_eq!(rows[1].new, Some((1, Some(LineType::Added))));
        assert_eq!(rows[7].old, None);
        assert_eq!(rows[7].new, Some((7, Some(LineType::Added))));
        let visible: Vec<bool> = rows.iter().map(|row| row.visible).collect();
        assert_eq!(visible, [true, true, true, true, false, true, true, true]);
    }

    #[test]
    fn a_missing_side_has_no_blocks() {
        let rows = two_up_layout(&[], &hashes(&["a", "b"]), &DiffCommand::default()).unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|row| row.old.is_none()));
    }
}
