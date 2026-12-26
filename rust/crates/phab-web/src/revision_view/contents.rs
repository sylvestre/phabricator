//! The footer of the revision page: the "Revision Contents" box with its
//! tabs (the table of contents, `PHUIDiffTableOfContentsListView`; the
//! update history, `DifferentialRevisionUpdateHistoryView`; the local
//! commits, which have none here) and the changeset list
//! (`DifferentialChangesetListView`), whose changesets the page loads
//! later (`differential-populate`).

use std::collections::HashMap;

use md5::Md5;
use phab_app_differential::repository::Repository;
use phab_diff::{ChangeType, Changeset, FileType};
use serde_json::{Value, json};

use super::{DiffRow, internal};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::phui::layout::{self, Tab, Table};
use crate::phui::page::Chrome;
use crate::phui::views::{Button, Header, Icon, ObjectBox};
use crate::phui::{Attrs, Resources, div, javelin_tag, phutil_tag};
use crate::state::WebState;

/// The changesets of the diff shown, in display order (`msort()` by
/// `getSortKey()` of the query's newest-first list), or a fallback for
/// what the table of contents doesn't draw like PHP: moves, copies and
/// generated files.
pub(crate) async fn load_changesets<S: WebState>(
    state: &S,
    diff: i64,
) -> Result<Vec<Changeset>, PageError> {
    load_changesets_with(state, diff, Moves::Refused).await
}

/// [`load_changesets`] for a page that shows moves within a directory
/// (`/differential/diff/<id>/` and the revision page without a comparison):
/// see [`is_drawn_move`].
pub(crate) async fn load_changesets_with_moves<S: WebState>(
    state: &S,
    diff: i64,
) -> Result<Vec<Changeset>, PageError> {
    load_changesets_with(state, diff, Moves::Drawn).await
}

/// Which moves a page draws like PHP.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Moves {
    Refused,
    Drawn,
}

async fn load_changesets_with<S: WebState>(
    state: &S,
    diff: i64,
    moves: Moves,
) -> Result<Vec<Changeset>, PageError> {
    let mut changesets = phab_diff::storage::load_changeset_list(state.database(), diff)
        .await
        .map_err(internal)?;
    changesets.reverse();
    changesets.sort_by_cached_key(Changeset::sort_key);
    for changeset in &changesets {
        check_changeset(changeset)?;
        let simple = matches!(
            changeset.change_type,
            ChangeType::Add | ChangeType::Change | ChangeType::Delete
        ) && renamed_from(changeset).is_none();
        if !simple && moves == Moves::Refused {
            return Err(PageError::Fallback("moved and copied files"));
        }
        if !simple && !is_drawn_move(changeset) {
            return Err(PageError::Fallback("unusual moves and copies"));
        }
    }
    Ok(changesets)
}

/// The old path of a changeset when it differs from its path.
fn renamed_from(changeset: &Changeset) -> Option<&str> {
    changeset
        .old_file
        .as_deref()
        .filter(|old| !old.is_empty() && *old != changeset.filename)
}

/// A move or a copy as the table of contents draws it: the sources
/// (moved away, copied away, copied then deleted) and the destinations
/// (moved or copied here) of a path. Other change types with an old path
/// go to PHP.
fn is_drawn_move(changeset: &Changeset) -> bool {
    matches!(
        changeset.change_type,
        ChangeType::MoveAway
            | ChangeType::CopyAway
            | ChangeType::Multicopy
            | ChangeType::MoveHere
            | ChangeType::CopyHere
    )
}

/// A path component of the table of contents (`newScalarComponent()`,
/// `newPairComponent()`): a name, or a component's old and new names,
/// either of which may be missing.
#[derive(Clone)]
enum Component {
    Scalar(String),
    Pair(Option<String>, Option<String>),
}

/// `explode('/', trim($path, '/'))`.
fn path_vector(path: &str) -> Vec<String> {
    path.trim_matches('/')
        .split('/')
        .map(str::to_owned)
        .collect()
}

/// The path vector of a changeset in the table of contents
/// (`newTreeVector()` of `getOldStatePathVector()` and
/// `getNewStatePathVector()`): its path's components, or, when its old
/// and new paths differ, their edit sequence (`PhutilEditDistanceMatrix`,
/// deletions moved after the replacements which follow them), as pairs.
fn tree_vector(changeset: &Changeset) -> Vec<Component> {
    let old_path = changeset
        .old_file
        .as_deref()
        .filter(|old| !old.is_empty())
        .unwrap_or(&changeset.filename);
    let old = (!old_path.is_empty()).then(|| path_vector(old_path));
    let new = changeset
        .has_new_state()
        .then(|| path_vector(&changeset.filename));
    let scalars = |vector: Vec<String>| vector.into_iter().map(Component::Scalar).collect();
    let (old, new) = match (old, new) {
        (None, None) => return Vec::new(),
        (None, Some(vector)) | (Some(vector), None) => return scalars(vector),
        (Some(old), Some(new)) if old == new => return scalars(new),
        (Some(old), Some(new)) => (old, new),
    };
    let edits = phab_diff::edit_distance::EditDistance::new(
        phab_diff::edit_distance::Costs::default(),
        &old,
        &new,
    )
    .edit_string();
    // `preg_replace('/(d+)(x+)/', '\2\1', $edits)`.
    let edits = move_deletions(&edits);
    let pair = |u: Option<&String>, v: Option<&String>| match (u, v) {
        (Some(u), Some(v)) if u == v => Component::Scalar(u.clone()),
        (u, v) => Component::Pair(u.cloned(), v.cloned()),
    };
    let (mut old_cursor, mut new_cursor) = (0, 0);
    let mut vector = Vec::new();
    for operation in edits.bytes() {
        match operation {
            b'i' => {
                vector.push(pair(None, new.get(new_cursor)));
                new_cursor += 1;
            }
            b'd' => {
                vector.push(pair(old.get(old_cursor), None));
                old_cursor += 1;
            }
            _ => {
                vector.push(pair(old.get(old_cursor), new.get(new_cursor)));
                old_cursor += 1;
                new_cursor += 1;
            }
        }
    }
    vector
}

/// `preg_replace('/(d+)(x+)/', '\2\1', $edits)`: each run of deletions
/// directly followed by replacements moves after them, left to right.
fn move_deletions(edits: &str) -> String {
    let bytes = edits.as_bytes();
    let mut out = String::with_capacity(edits.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'd' {
            let deletions = bytes[at..].iter().take_while(|byte| **byte == b'd').count();
            let replacements = bytes[at + deletions..]
                .iter()
                .take_while(|byte| **byte == b'x')
                .count();
            if replacements > 0 {
                out.push_str(&"x".repeat(replacements));
                out.push_str(&"d".repeat(deletions));
                at += deletions + replacements;
                continue;
            }
            out.push_str(&"d".repeat(deletions));
            at += deletions;
            continue;
        }
        out.push(char::from(bytes[at]));
        at += 1;
    }
    out
}

impl Component {
    /// The component's key in the tree.
    fn key(&self) -> String {
        match self {
            Self::Scalar(name) => format!("path({name})"),
            Self::Pair(old, new) => format!(
                "pair({} > {})",
                old.as_deref().unwrap_or_default(),
                new.as_deref().unwrap_or_default()
            ),
        }
    }

    /// The old and new names.
    fn sides(&self) -> (Option<&str>, Option<&str>) {
        match self {
            Self::Scalar(name) => (Some(name), Some(name)),
            Self::Pair(old, new) => (old.as_deref(), new.as_deref()),
        }
    }
}

/// What a changeset's view can't show like PHP: attributes (generated
/// files, whose icon and importance differ) and unusual paths.
pub(crate) fn check_changeset(changeset: &Changeset) -> Result<(), PageError> {
    if changeset
        .metadata
        .as_object()
        .is_some_and(|metadata| metadata.keys().any(|key| key.starts_with("attributes")))
    {
        return Err(PageError::Fallback("changesets with attributes"));
    }
    if changeset.filename.is_empty() || changeset.filename.starts_with('/') {
        return Err(PageError::Fallback("unusual paths"));
    }
    Ok(())
}

/// `getPathIconDetails()`.
pub(crate) fn path_icon(changeset: &Changeset) -> (&'static str, &'static str) {
    match changeset.change_type {
        ChangeType::Delete => ("fa-times", "delete-color"),
        ChangeType::Add => ("fa-plus", "create-color"),
        ChangeType::MoveAway | ChangeType::Multicopy => ("fa-circle-o", "grey"),
        ChangeType::MoveHere | ChangeType::CopyHere => ("fa-plus-circle", "create-color"),
        _ => {
            let icon = match changeset.file_type {
                FileType::Text | FileType::Normal => "fa-file-text-o",
                FileType::Image => "fa-file-image-o",
                FileType::Directory => "fa-folder",
                FileType::Symlink => "fa-link",
                FileType::Submodule => "fa-folder-open-o",
                _ => "fa-file",
            };
            (icon, "bluetext")
        }
    }
}

/// `getIsLowImportanceChangeset()`: deleted files.
pub(crate) fn is_low_importance(changeset: &Changeset) -> bool {
    !changeset.has_new_state()
}

/// `getAnchorName()`.
pub(crate) fn anchor_name(changeset: &Changeset) -> String {
    format!(
        "change-{}",
        phab_core::hash::digest_for_anchor(changeset.filename.as_bytes())
    )
}

/// `ArcanistDiffVectorNode`, in an arena.
#[derive(Default)]
struct Node {
    vector: Vec<String>,
    children: Vec<(String, usize)>,
    parent: Option<usize>,
    display_at: Option<usize>,
    display_vector: Option<Vec<String>>,
    display_depth: i64,
    value_at: Option<usize>,
    important: bool,
}

/// `ArcanistDiffVectorTree::newDisplayList()`: the nodes to show, with
/// their display vectors and depths.
struct Tree {
    nodes: Vec<Node>,
}

impl Tree {
    fn new(vectors: &[Vec<String>]) -> Self {
        let mut tree = Self {
            nodes: vec![Node::default()],
        };
        for vector in vectors {
            let mut at = 0;
            for index in 0..vector.len() {
                let element = &vector[index];
                let found = tree.nodes[at]
                    .children
                    .iter()
                    .find(|(known, _)| known == element)
                    .map(|(_, child)| *child);
                let child = if let Some(child) = found {
                    child
                } else {
                    let child = tree.nodes.len();
                    tree.nodes.push(Node {
                        vector: vector[..=index].to_vec(),
                        parent: Some(at),
                        ..Node::default()
                    });
                    tree.nodes[at].children.push((element.clone(), child));
                    child
                };
                if index + 1 == vector.len() {
                    tree.nodes[child].value_at = Some(child);
                }
                at = child;
            }
        }
        let roots: Vec<usize> = tree.nodes[0].children.iter().map(|(_, id)| *id).collect();
        for child in &roots {
            tree.compress(*child);
        }
        tree.nodes[0].display_depth = -1;
        for child in roots {
            tree.update_depth(child);
        }
        tree
    }

    fn compress(&mut self, node: usize) {
        let mut display = node;
        let children: Vec<usize> = self.nodes[node]
            .children
            .iter()
            .map(|(_, id)| *id)
            .collect();
        if !children.is_empty()
            && let Some(parent) = self.nodes[node].parent
            && self.nodes[parent].children.len() == 1
            && self.nodes[parent].value_at.is_none()
            && let Some(parent_display) = self.nodes[parent].display_at
        {
            display = parent_display;
            if let Some(value) = self.nodes[node].value_at {
                self.nodes[parent].value_at = Some(value);
            }
        }
        self.nodes[node].display_at = Some(display);
        let element = self.nodes[node].vector.last().cloned().unwrap_or_default();
        self.nodes[display]
            .display_vector
            .get_or_insert_with(Vec::new)
            .push(element);
        for child in children {
            self.compress(child);
        }
    }

    fn update_depth(&mut self, node: usize) {
        let parent = self.nodes[node].parent.unwrap_or(0);
        let parent_depth = self.nodes[parent].display_depth;
        self.nodes[node].display_depth = if self.nodes[node].display_vector.is_none() {
            parent_depth
        } else {
            parent_depth + 1
        };
        let children: Vec<usize> = self.nodes[node]
            .children
            .iter()
            .map(|(_, id)| *id)
            .collect();
        for child in children {
            self.update_depth(child);
        }
    }

    fn display_list(&self, node: usize, list: &mut Vec<usize>) {
        for (_, child) in &self.nodes[node].children {
            if self.nodes[*child].display_vector.is_some() {
                list.push(*child);
            }
            self.display_list(*child, list);
        }
    }

    fn set_important(&mut self, node: usize) {
        let mut at = Some(node);
        while let Some(node) = at {
            self.nodes[node].important = true;
            at = self.nodes[node].parent;
        }
    }
}

/// `PHUIDiffTableOfContentsItemView::renderCoverage()`: the share of the
/// covered lines among those which could be, or "-".
fn coverage_cell(coverage: &str) -> String {
    let covered = coverage.bytes().filter(|byte| *byte == b'C').count();
    let not_covered = coverage.bytes().filter(|byte| *byte == b'U').count();
    if covered == 0 && not_covered == 0 {
        return "-".to_owned();
    }
    // PHP's float division, then `%d`, which truncates.
    #[expect(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        reason = "PHP computes the share in floating point"
    )]
    let share = (100.0 * (covered as f64 / (covered + not_covered) as f64)) as i64;
    format!("{share}%")
}

/// `PHUIDiffTableOfContentsItemView::renderModifiedCoverage()`: the cell
/// the changeset's Ajax answer fills in, for a visible changeset.
fn modified_coverage_cell(filename: &str) -> String {
    let digest = hex::encode(<Md5 as md5::Digest>::digest(filename.as_bytes()));
    phutil_tag(
        "div",
        &Attrs::new()
            .with("id", format!("differential-mcoverage-{digest}"))
            .with("class", "differential-mcoverage-loading"),
        Some("Loading..."),
    )
}

/// `PHUIDiffTableOfContentsListView` without its box; `column` holds each
/// changeset's rendered context column (Diffusion's history and browse
/// links), which shows when one has any. `coverage` is the diff's coverage
/// map (`loadCoverageMap()`), by path; every changeset is visible.
#[expect(
    clippy::too_many_lines,
    reason = "PHP renders the list in one method, whose order the metadata follows"
)]
pub(crate) fn table_of_contents(
    resources: &mut Resources,
    changesets: &[Changeset],
    column: Option<&[String]>,
    coverage: &HashMap<String, String>,
) -> String {
    resources.require("differential-core-view-css");
    resources.require("differential-table-of-contents-css");
    resources.init_behavior("phabricator-tooltips");
    // The components by key, as first seen.
    let mut components: HashMap<String, Component> = HashMap::new();
    let vectors: Vec<Vec<String>> = changesets
        .iter()
        .map(|changeset| {
            tree_vector(changeset)
                .into_iter()
                .map(|component| {
                    let key = component.key();
                    components.entry(key.clone()).or_insert(component);
                    key
                })
                .collect()
        })
        .collect();
    let mut tree = Tree::new(&vectors);
    let mut list = Vec::new();
    tree.display_list(0, &mut list);
    // The nodes of the changesets (`$item_map`: the last changeset of a
    // vector).
    let item_of = |tree: &Tree, node: usize| -> Option<usize> {
        vectors
            .iter()
            .rposition(|vector| *vector == tree.nodes[node].vector)
    };
    for node in list.clone() {
        if let Some(item) = item_of(&tree, node)
            && !is_low_importance(&changesets[item])
        {
            tree.set_important(node);
        }
    }
    let mut rows = Vec::new();
    let mut row_classes = Vec::new();
    let mut any_coverage = false;
    for node in list {
        let item = item_of(&tree, node);
        let display = tree.nodes[node].display_vector.clone().unwrap_or_default();
        let is_dir = !tree.nodes[node].children.is_empty();
        // `newComponentView()`: the move icon renders, then the row's.
        let move_icon = Icon::new("fa-angle-double-right pink").render(resources);
        let icon = match item {
            Some(item) => {
                let (icon, color) = path_icon(&changesets[item]);
                Icon::new(format!("{icon} {color}")).render(resources)
            }
            None => Icon::new("fa-folder-open-o grey").render(resources),
        };
        let mut cells = phutil_tag("td", &Attrs::new(), Some(&icon));
        let mut old_cells = phutil_tag("td", &Attrs::new(), Some(&move_icon));
        let sides: Vec<(Option<&str>, Option<&str>)> = display
            .iter()
            .map(|key| match components.get(key) {
                Some(component) => component.sides(),
                None => (Some(key.as_str()), Some(key.as_str())),
            })
            .collect();
        let is_simple = display
            .iter()
            .all(|key| !matches!(components.get(key), Some(Component::Pair(..))));
        // The last components with an old name and with a new one.
        let last_old = sides.iter().rposition(|(old, _)| old.is_some());
        let last_new = sides.iter().rposition(|(_, new)| new.is_some());
        for (index, (old, new)) in sides.iter().copied().enumerate() {
            let (old_class, new_class) = match (old, new) {
                (old, new) if old == new => ("", ""),
                (None, _) => ("", "diff-path-component-new"),
                (_, None) => ("diff-path-component-old", ""),
                _ => ("diff-path-component-old", "diff-path-component-new"),
            };
            let old_content = old.map_or_else(String::new, |old| {
                if Some(index) == last_old && !is_dir {
                    escape(old)
                } else {
                    escape(&format!("{old}/"))
                }
            });
            old_cells.push_str(&phutil_tag(
                "td",
                &Attrs::new(),
                Some(&div(old_class, &old_content)),
            ));
            let new_content = match (new, item) {
                (None, _) => String::new(),
                (Some(_), Some(item)) if Some(index) == last_new => {
                    let anchor = anchor_name(&changesets[item]);
                    // `basename()`: a directory's trailing slash goes.
                    let base = php_basename(&changesets[item].display_filename()).to_owned();
                    javelin_tag(
                        resources,
                        "a",
                        Attrs::new()
                            .with("href", format!("#{anchor}"))
                            .with("sigil", "differential-load")
                            .with("meta", json!({ "id": format!("diff-{anchor}") })),
                        Some(&escape(&base)),
                    )
                }
                (Some(new), _) if Some(index) == last_new && !is_dir => escape(new),
                (Some(new), _) => escape(&format!("{new}/")),
            };
            cells.push_str(&phutil_tag(
                "td",
                &Attrs::new(),
                Some(&div(new_class, &new_content)),
            ));
        }
        let mut row = phutil_tag(
            "tr",
            &Attrs::new().with("class", "diff-path-new"),
            Some(&cells),
        );
        if !is_simple {
            row.push_str(&phutil_tag(
                "tr",
                &Attrs::new().with("class", "diff-path-old"),
                Some(&old_cells),
            ));
        }
        let table = phutil_tag(
            "table",
            &Attrs::new(),
            Some(&phutil_tag("tbody", &Attrs::new(), Some(&row))),
        );
        let depth = tree.nodes[node].display_depth;
        let path = phutil_tag(
            "div",
            &Attrs::new().with("style", format!("padding-left: {}px;", depth * 16)),
            Some(&table),
        );
        let lines = item.and_then(|item| {
            let changeset = &changesets[item];
            if is_low_importance(changeset) {
                return None;
            }
            let count = changeset.affected_line_count();
            (count != 0).then(|| {
                if count == 1 {
                    "1 line".to_owned()
                } else {
                    format!("{count} lines")
                }
            })
        });
        let context_cell =
            item.and_then(|item| column.and_then(|column| column.get(item).cloned()));
        // `renderCoverage()` and `renderModifiedCoverage()`.
        let (all, touched) = match item {
            Some(item) => {
                let filename = &changesets[item].filename;
                match coverage.get(filename).map(String::as_str) {
                    None | Some("") => (Some("-".to_owned()), Some("-".to_owned())),
                    Some(data) => {
                        // `if ($item->getCoverage())`: PHP's truthiness.
                        any_coverage |= data != "0";
                        (
                            Some(coverage_cell(data)),
                            Some(modified_coverage_cell(filename)),
                        )
                    }
                }
            }
            None => (None, None),
        };
        rows.push(vec![context_cell, Some(path), lines, all, touched]);
        let mut classes = Vec::new();
        if !tree.nodes[node].important {
            classes.push("diff-toc-low-importance-row");
        }
        classes.push(if item.is_some() {
            "diff-toc-changeset-row"
        } else {
            "diff-toc-no-changeset-row"
        });
        row_classes.push(Some(classes.join(" ")));
    }
    Table {
        headers: vec![
            String::new(),
            "Path".to_owned(),
            "Size".to_owned(),
            "Coverage (All)".to_owned(),
            "Coverage (Touched)".to_owned(),
        ],
        column_classes: vec![
            "",
            "diff-toc-path wide",
            "right",
            "differential-toc-cov",
            "differential-toc-cov",
        ],
        visible: vec![
            column.is_some_and(|column| column.iter().any(|cell| !cell.is_empty())),
            true,
            true,
            any_coverage,
            any_coverage,
        ],
        device_visible: vec![true, true, false, false, false],
        rows,
        row_classes,
        class_name: Some("aphront-table-view-compact"),
        zebra: true,
        no_data: None,
        widths: Vec::new(),
    }
    .render(resources)
}

/// `renderBaseRevision()`: the abbreviated base commit of a Git diff,
/// which links to Diffusion when it knows the commit
/// ([`DiffRow::base_uri`]).
fn base_label(diff: &DiffRow) -> Result<Option<String>, PageError> {
    let base = diff.base_revision.as_deref().unwrap_or_default();
    Ok(match diff.source_control_system.as_deref() {
        Some("git") if !base.is_empty() => Some(match base.rsplit_once('@') {
            // From git-svn.
            Some((_, revision)) => revision.to_owned(),
            None => base.chars().take(7).collect(),
        }),
        Some("svn") => return Err(PageError::Fallback("Subversion diffs")),
        _ => None,
    })
}

/// `DifferentialLintStatus` and `DifferentialUnitStatus`: icon, color and
/// name.
fn check_status(value: i64, lint: bool) -> Result<(&'static str, &'static str, String), PageError> {
    let (lint_name, unit_name, icon, color) = match value {
        0 => ("No Lint Coverage", "No Test Coverage", "fa-ban", "grey"),
        1 => ("Lint Passed", "Tests Passed", "fa-check", "green"),
        2 => (
            "Lint Warnings",
            "Test Warnings",
            "fa-exclamation-triangle",
            "yellow",
        ),
        3 => ("Lint Errors", "Test Failures", "fa-times", "red"),
        4 => ("Lint Skipped", "Tests Skipped", "fa-fast-forward", "blue"),
        6 => (
            "Lint Not Applicable",
            "Tests Not Applicable",
            "fa-code",
            "grey",
        ),
        _ => return Err(PageError::Fallback("unusual lint and unit statuses")),
    };
    Ok((
        icon,
        color,
        if lint { lint_name } else { unit_name }.to_owned(),
    ))
}

/// `DifferentialRevisionUpdateHistoryView`.
#[expect(
    clippy::too_many_lines,
    reason = "PHP renders the history in one method, whose order the IDs follow"
)]
fn history(
    resources: &mut Resources,
    diffs: &[DiffRow],
    (selected, versus): (i64, Option<i64>),
    chrome: &Chrome,
    revision_id: i64,
    csrf_free_form: impl FnOnce(&mut Resources, String) -> String,
) -> Result<String, PageError> {
    resources.require("differential-core-view-css");
    resources.require("differential-revision-history-css");
    // The diff shown is selected, and the one compared with (or "Base");
    // the latest has no "vs" radio.
    let selected = Some(selected);
    let max_id = diffs.last().map_or(0, |diff| diff.id);
    let mut rows = Vec::new();
    let mut row_classes = Vec::new();
    let mut radios = Vec::new();
    let mut disable = false;
    let entries: Vec<Option<&DiffRow>> = std::iter::once(None)
        .chain(diffs.iter().map(Some))
        .collect();
    for (seq, diff) in entries.into_iter().enumerate() {
        let id = diff.map(|diff| diff.id);
        let name = match diff {
            None => "Base".to_owned(),
            Some(_) => format!("Diff {seq}"),
        };
        let mut new_class = false;
        let mut old_class = false;
        let new = id.map(|id| {
            let checked = selected == Some(id);
            if checked {
                new_class = true;
                disable = true;
            }
            let input = javelin_tag(
                resources,
                "input",
                Attrs::new()
                    .with("type", "radio")
                    .with("name", "id")
                    .with("value", id.to_string())
                    .with("checked", checked.then_some("checked"))
                    .with("sigil", "differential-new-radio"),
                None,
            );
            div("differential-update-history-radio", &input)
        });
        let old = (id != Some(max_id)).then(|| {
            let unique = resources.unique_id();
            let checked = id == versus;
            let input = phutil_tag(
                "input",
                &Attrs::new()
                    .with("type", "radio")
                    .with("name", "vs")
                    .with("value", id.map(|id| id.to_string()))
                    .with("id", &unique)
                    .with("checked", checked.then_some("checked"))
                    .with("disabled", disable.then_some("disabled")),
                None,
            );
            radios.push(unique);
            if checked {
                old_class = true;
            }
            div("differential-update-history-radio", &input)
        });
        let (lint, unit, base, description, age) = match diff {
            Some(diff) => {
                let base = base_label(diff)?.map(|label| match &diff.base_uri {
                    Some(uri) => format!("<a href=\"{}\">{}</a>", escape(uri), escape(&label)),
                    None => escape(&label),
                });
                let (icon, color, name) = check_status(diff.lint_status, true)?;
                resources.init_behavior("phabricator-tooltips");
                let lint = Icon::new(format!("{icon} {color}"))
                    .sigil("has-tooltip")
                    .metadata(json!({ "tip": name }))
                    .render(resources);
                let (icon, color, name) = check_status(diff.unit_status, false)?;
                let unit = Icon::new(format!("{icon} {color}"))
                    .sigil("has-tooltip")
                    .metadata(json!({ "tip": name }))
                    .render(resources);
                (
                    Some(lint),
                    Some(unit),
                    base,
                    diff.description.as_deref().map(escape),
                    Some(escape(&chrome.datetime(diff.date_created))),
                )
            }
            None => (None, None, None, Some("Base".to_owned()), None),
        };
        let id_link = phutil_tag(
            "a",
            &Attrs::new().with(
                "href",
                format!(
                    "/D{revision_id}?id={}",
                    id.map(|id| id.to_string()).unwrap_or_default()
                ),
            ),
            Some(&id.map(|id| id.to_string()).unwrap_or_default()),
        );
        rows.push(vec![
            Some(escape(&name)),
            Some(id_link),
            base,
            description,
            age,
            lint,
            unit,
            old,
            new,
        ]);
        let mut classes = Vec::new();
        if old_class {
            classes.push("differential-update-history-old-now");
        }
        if new_class {
            classes.push("differential-update-history-new-now");
        }
        row_classes.push((!classes.is_empty()).then(|| classes.join(" ")));
    }
    resources.init_behavior_with("differential-diff-radios", json!({ "radios": radios }));
    let table = Table {
        headers: [
            "Diff",
            "ID",
            "Base",
            "Description",
            "Created",
            "Lint",
            "Unit",
            "",
            "",
        ]
        .map(str::to_owned)
        .to_vec(),
        column_classes: vec![
            "pri",
            "",
            "",
            "wide",
            "date",
            "center",
            "center",
            "center differential-update-history-old",
            "center differential-update-history-new",
        ],
        visible: Vec::new(),
        device_visible: vec![true, true, false, true, false, false, false, true, true],
        rows,
        row_classes,
        class_name: None,
        zebra: true,
        no_data: None,
        widths: Vec::new(),
    }
    .render(resources);
    let footer = div(
        "differential-update-history-footer",
        &phutil_tag("button", &Attrs::new(), Some("Show Diff")),
    );
    Ok(csrf_free_form(resources, format!("{table}{footer}")))
}

/// A tab of the "Revision Contents" box after "History": "Commits"
/// (`DifferentialLocalCommitsView`), "Stack" (`DifferentialRevisionGraph`).
pub(super) struct ExtraTab<'a> {
    pub(super) key: &'static str,
    pub(super) name: String,
    /// `setColor()`.
    pub(super) color: Option<&'static str>,
    pub(super) content: TabContent<'a>,
}

/// What renders a tab's content, when the tab group renders.
pub(super) type TabContent<'a> = Box<dyn FnOnce(&mut Resources) -> Result<String, PageError> + 'a>;

/// The "Revision Contents" box: its header buttons, then its tabs.
pub(super) fn contents_box(
    resources: &mut Resources,
    box_id: &str,
    (target, versus): (&DiffRow, Option<&DiffRow>),
    diffs: &[DiffRow],
    (changesets, coverage): (&[Changeset], &HashMap<String, String>),
    (chrome, revision_id, selected_tab): (&Chrome, i64, &str),
    extra_tabs: Vec<ExtraTab<'_>>,
) -> Result<String, PageError> {
    let failure = std::cell::RefCell::new(None);
    let failure_ref = &failure;
    let header = Header {
        action_links: vec![
            Button {
                text: Some("Changeset List".to_owned()),
                icon: Some(Icon::new("fa-align-left")),
                ..Button::link(format!("/differential/diff/{}/changesets/", target.id))
            },
            {
                let mut float = Button {
                    text: Some("Float".to_owned()),
                    icon: Some(Icon::new("fa-window-restore")),
                    ..Button::link("#")
                };
                float
                    .view
                    .sigils
                    .push("differential-revision-contents-float".to_owned());
                float
            },
        ],
        ..Header::new("Revision Contents")
    };
    let mut contents = ObjectBox::new();
    contents.header = Some(header);
    contents.background = Some("phui-box-blue-property".to_owned());
    contents.view.id = Some(box_id.to_owned());
    contents.children = Box::new(move |resources: &mut Resources| {
        let tabs = vec![
            Tab {
                key: "files".to_owned(),
                name: "Files".to_owned(),
                content: Box::new(move |resources: &mut Resources| {
                    table_of_contents(resources, changesets, None, coverage)
                }),
                color: None,
            },
            Tab {
                key: "history".to_owned(),
                name: "History".to_owned(),
                content: Box::new(move |resources: &mut Resources| {
                    let form = |resources: &mut Resources, content: String| {
                        crate::phui::page::form(
                            resources,
                            "",
                            Attrs::new().with("action", format!("/D{revision_id}#toc")),
                            &content,
                        )
                    };
                    let selected = (target.id, versus.map(|diff| diff.id));
                    match history(resources, diffs, selected, chrome, revision_id, form) {
                        Ok(html) => html,
                        Err(error) => {
                            failure_ref.borrow_mut().get_or_insert(error);
                            String::new()
                        }
                    }
                }),
                color: None,
            },
        ];
        let mut tabs = tabs;
        for extra in extra_tabs {
            let content = extra.content;
            tabs.push(Tab {
                key: extra.key.to_owned(),
                name: extra.name,
                content: Box::new(move |resources: &mut Resources| match content(resources) {
                    Ok(html) => html,
                    Err(error) => {
                        failure_ref.borrow_mut().get_or_insert(error);
                        String::new()
                    }
                }),
                color: extra.color,
            });
        }
        layout::tab_group(resources, tabs, selected_tab, false)
    });
    let html = contents.render(resources);
    match failure.into_inner() {
        Some(error) => Err(error),
        None => Ok(html),
    }
}

/// The strings `differential-populate` passes to the page's scripts.
const POPULATE_STRINGS: &[&str] = &[
    "Open in Editor",
    "Show All Context",
    "All Context Shown",
    "Expand File",
    "Hide Changeset",
    "Show Path in Repository",
    "Show Directory in Repository",
    "View Standalone",
    "Show Raw File (Left)",
    "Show Raw File (Right)",
    "Configure Editor",
    "Load Changes",
    "View Side-by-Side Diff",
    "View Unified Diff",
    "Change Text Encoding...",
    "Highlight As...",
    "View As Document Type...",
    "Loading...",
    "Editing Comment",
    "Jump to next change.",
    "Jump to previous change.",
    "Jump to next file.",
    "Jump to previous file.",
    "Jump to next inline comment.",
    "Jump to previous inline comment.",
    "Jump to the table of contents.",
    "Edit selected inline comment.",
    "You must select a comment to edit.",
    "Reply to selected inline comment or change.",
    "You must select a comment or change to reply to.",
    "Reply and quote selected inline comment.",
    "Mark or unmark selected inline comment as done.",
    "You must select a comment to mark done.",
    "Collapse or expand inline comment.",
    "You must select a comment to hide.",
    "Jump to next inline comment, including collapsed comments.",
    "Jump to previous inline comment, including collapsed comments.",
    "Hide or show the current changeset.",
    "You must select a file to hide or show.",
    "Unsaved",
    "Unsubmitted",
    "Comments",
    "Hide \"Done\" Inlines",
    "Hide Collapsed Inlines",
    "Hide Older Inlines",
    "Hide All Inlines",
    "Show All Inlines",
    "List Inline Comments",
    "Display Options",
    "Hide or show all inline comments.",
    "Finish editing inline comments before changing display modes.",
    "Open file in external editor.",
    "You must select a file to edit.",
    "You must select a file to open.",
    "No external editor is configured.",
    "Hide or show the paths panel.",
    "Show path in repository.",
    "Show directory in repository.",
    "Jump to the comment area.",
    "Show Changeset",
    "You must select source text to create a new inline comment.",
    "New Inline Comment",
    "Add new inline comment on selected source text.",
    "Suggest Edit",
    "Discard Edit",
];

/// What the changesets of a diff in a repository show: their paths in
/// Diffusion, and the repositories their symbols are looked up in
/// (`buildSymbolIndexes()`).
pub(crate) struct RepositoryView<'a> {
    repository: &'a Repository,
    /// Whether the diff shown is in the repository: its paths link to
    /// Diffusion.
    browse: bool,
    /// The diff's `sourceControlPath`, the base of the repository paths.
    base: String,
    /// The repositories of the symbols: the repository and its sources.
    symbol_repositories: Vec<String>,
}

impl<'a> RepositoryView<'a> {
    pub(super) fn new(
        config: &phab_core::Config,
        repository: &'a Repository,
        browse: bool,
        source_path: Option<&str>,
    ) -> Result<Self, PageError> {
        // Languages and sources of symbols are left to PHP, as is a
        // configured map of file names to languages.
        for key in ["symbol-languages", "symbol-sources"] {
            match repository.detail(key) {
                None | Some(Value::Null) => {}
                Some(Value::Array(items)) if items.is_empty() => {}
                Some(_) => return Err(PageError::Fallback("repositories with symbols")),
            }
        }
        if config.value("syntax.filemap").is_some() {
            return Err(PageError::Fallback("a map of file names to languages"));
        }
        Ok(Self {
            repository,
            browse,
            base: source_path
                .filter(|path| !path.is_empty())
                .unwrap_or("/")
                .to_owned(),
            symbol_repositories: vec![repository.phid.as_str().to_owned()],
        })
    }

    /// `getAbsoluteRepositoryPath()` of a Git repository.
    fn path(&self, changeset: &Changeset) -> String {
        format!(
            "{}/{}",
            self.base.trim_end_matches('/'),
            changeset.filename.trim_start_matches('/')
        )
    }

    /// `getDiffusionBrowseURIForPath()` on the default branch.
    fn browse_uri(&self, path: &str, line: Option<i64>) -> String {
        let branch = self.repository.default_branch().unwrap_or_default();
        let line = line.map(|line| line.to_string()).unwrap_or_default();
        crate::diffusion::uri::generate(
            self.repository,
            "browse",
            crate::diffusion::uri::Target {
                path,
                branch: &branch,
                commit: "",
                line: &line,
            },
        )
    }
}

/// Where a changeset list's changesets come from: a revision's diff, or
/// a commit of a repository, whose changesets the Diffusion endpoints
/// render.
pub(crate) enum ListSource<'a> {
    Revision {
        target: &'a DiffRow,
        revision_id: i64,
        /// What each changeset is compared with (`setVsMap()`): a changeset
        /// of the other diff, or `-1` for a file only it has.
        vs_map: &'a [(i64, i64)],
    },
    Commit {
        /// The box's title: the commit's display name.
        title: String,
        /// Each changeset's rendering reference (`rendering-ref`).
        references: Vec<String>,
        /// `getPathURI('diff/')`.
        render_uri: String,
        commit_phid: &'a str,
    },
    /// A diff without a revision (`/differential/diff/<id>/`): no
    /// formation, no inline comments.
    Diff { id: i64 },
    /// The change of a path (`DiffusionChangeController`): an ephemeral
    /// changeset (no ID), its raw files in Diffusion, no formation, no
    /// inline comments, and a header with the history and browse links.
    Change {
        /// The rendering reference (`rendering-ref`).
        reference: String,
        /// `getPathURI('diff/')`.
        render_uri: String,
        /// `setRawFileURIs()`: `browse/…?view=raw&before=<commit>` and
        /// `browse/…?view=raw`.
        raw_uris: (String, String),
        /// "View History" and "Browse Content".
        history_uri: String,
        browse_uri: String,
    },
    /// A changeset alone (`/differential/changeset/?ref=<id>`,
    /// `setParser()`): its rendering and state from
    /// `newChangesetResponse()`, the inline comment endpoint of its diff's
    /// revision, no view URIs and no formation.
    Standalone {
        revision_id: Option<i64>,
        rendered: String,
        state: Value,
        /// The reference of a comparison (`<id>/<vs>`), whose changeset
        /// is ephemeral: no ID on either side.
        comparison: Option<String>,
    },
}

impl ListSource<'_> {
    /// The changeset's reference and the left and right of its metadata
    /// (`DifferentialChangesetDetailView`: a comparison shows the other
    /// diff's changeset on the left, and nothing on the right of a file
    /// only it has).
    fn reference(&self, index: usize, changeset: &Changeset) -> (String, Value, Value) {
        let id = changeset.id.to_string();
        match self {
            Self::Revision { vs_map, .. } => {
                match vs_map.iter().find(|(known, _)| *known == changeset.id) {
                    Some((_, -1)) => (format!("{id}/-1"), json!(id), Value::Null),
                    Some((_, versus)) => (
                        format!("{id}/{versus}"),
                        json!(versus.to_string()),
                        json!(id),
                    ),
                    None => (id.clone(), json!(id), json!(id)),
                }
            }
            Self::Standalone {
                comparison: Some(reference),
                ..
            }
            | Self::Change { reference, .. } => (reference.clone(), Value::Null, Value::Null),
            Self::Diff { .. } | Self::Standalone { .. } => (id.clone(), json!(id), json!(id)),
            Self::Commit { references, .. } => (
                references.get(index).cloned().unwrap_or_default(),
                json!(changeset.id),
                json!(changeset.id),
            ),
        }
    }

    /// `renderViewOptionsDropdown()`'s URIs: the standalone view, the
    /// raw files (left, right).
    fn view_uris(&self, reference: &str, changeset: &Changeset) -> Vec<(&'static str, String)> {
        let mut uris = Vec::new();
        // `appendDefaultQueryParams()`: the reference, encoded.
        let encoded: String = form_urlencoded::byte_serialize(reference.as_bytes()).collect();
        match self {
            // No standalone URI, no raw files.
            Self::Standalone { .. } => {}
            // No raw files (`setRawFileURIs()`).
            Self::Diff { .. } => uris.push((
                "standaloneURI",
                format!("/differential/changeset/?ref={encoded}"),
            )),
            Self::Revision { .. } => {
                uris.push((
                    "standaloneURI",
                    format!("/differential/changeset/?ref={encoded}"),
                ));
                if changeset.change_type != ChangeType::Add {
                    uris.push((
                        "leftURI",
                        format!("/differential/changeset/?view=old&ref={encoded}"),
                    ));
                }
                if !matches!(
                    changeset.change_type,
                    ChangeType::Delete | ChangeType::Multicopy
                ) {
                    uris.push((
                        "rightURI",
                        format!("/differential/changeset/?view=new&ref={encoded}"),
                    ));
                }
            }
            Self::Commit { render_uri, .. } => {
                let query: String = form_urlencoded::Serializer::new(String::new())
                    .append_pair("ref", reference)
                    .finish();
                uris.push(("standaloneURI", format!("{render_uri}?{query}")));
                // The commit's raw files: none on the left.
                if !matches!(
                    changeset.change_type,
                    ChangeType::Delete | ChangeType::Multicopy
                ) {
                    uris.push(("rightURI", format!("{render_uri}?view=r&{query}")));
                }
            }
            // No standalone URI; the raw files with `ref` appended
            // (`PhutilURI`: `rawurlencode()`).
            Self::Change {
                raw_uris: (left, right),
                ..
            } => {
                let query = format!("ref={}", phab_auth::oauth::rawurlencode(reference));
                if changeset.change_type != ChangeType::Add {
                    uris.push(("leftURI", format!("{left}&{query}")));
                }
                if !matches!(
                    changeset.change_type,
                    ChangeType::Delete | ChangeType::Multicopy
                ) {
                    uris.push(("rightURI", format!("{right}&{query}")));
                }
            }
        }
        uris
    }

    fn render_uri(&self) -> &str {
        match self {
            Self::Revision { .. } | Self::Diff { .. } | Self::Standalone { .. } => {
                "/differential/changeset/"
            }
            Self::Commit { render_uri, .. } | Self::Change { render_uri, .. } => render_uri,
        }
    }

    fn title(&self) -> String {
        match self {
            Self::Revision { target, .. } => format!("Diff {}", target.id),
            Self::Diff { id } => format!("Diff {id}"),
            Self::Standalone { .. } => "Standalone View".to_owned(),
            Self::Commit { title, .. } => title.clone(),
            Self::Change { .. } => "Changes".to_owned(),
        }
    }

    /// The inline comment endpoints of `differential-populate`.
    fn inline_uris(&self) -> (Option<String>, Option<String>) {
        match self {
            Self::Revision { revision_id, .. } => (
                Some(format!("/differential/comment/inline/edit/{revision_id}/")),
                Some(format!("/differential/revision/inlines/{revision_id}/")),
            ),
            Self::Commit { commit_phid, .. } => {
                (Some(format!("/diffusion/inline/edit/{commit_phid}/")), None)
            }
            Self::Diff { .. } | Self::Change { .. } => (None, None),
            Self::Standalone { revision_id, .. } => (
                revision_id.map(|id| format!("/differential/comment/inline/edit/{id}/")),
                None,
            ),
        }
    }
}

/// PHP's `dirname()` of a path with `/` separators.
fn php_dirname(path: &str) -> &str {
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        return if path.is_empty() { "" } else { "/" };
    }
    match trimmed.rfind('/') {
        None => ".",
        Some(at) => {
            let parent = trimmed[..at].trim_end_matches('/');
            if parent.is_empty() { "/" } else { parent }
        }
    }
}

/// PHP's `basename()` of a path with `/` separators.
fn php_basename(path: &str) -> &str {
    let trimmed = path.trim_end_matches('/');
    trimmed.rsplit('/').next().unwrap_or(trimmed)
}

/// `PhutilDefaultSyntaxHighlighterEngine::getLanguageFromFilename()` with
/// the default `syntax.filemap`.
fn language_from_filename(filename: &str) -> Option<String> {
    for (suffix, language) in [
        (".arcconfig", "json"),
        (".arclint", "json"),
        (".divinerconfig", "json"),
    ] {
        if filename.ends_with(suffix) {
            return Some(language.to_owned());
        }
    }
    // `@\.([^./]+)$@`.
    let (_, extension) = filename.rsplit_once('.')?;
    (!extension.is_empty() && !extension.contains('/')).then(|| extension.to_owned())
}

/// `DifferentialChangesetListView`: each changeset's placeholder
/// (`DifferentialChangesetDetailView`), then the box.
#[expect(
    clippy::too_many_lines,
    reason = "the list and each changeset, in the order PHP renders them"
)]
/// `logged_out`: the viewer is a logged-out visitor, who gets no inline
/// comment endpoint (`setInlineCommentControllerURI()` is skipped) and no
/// editor settings link (`getEditorConfigureURI()`).
pub(crate) fn changeset_list(
    resources: &mut Resources,
    source: &ListSource<'_>,
    repository: Option<&RepositoryView<'_>>,
    changesets: &[Changeset],
    formation_id: &mut Option<String>,
    logged_out: bool,
) -> String {
    resources.require("differential-changeset-view-css");
    let mut output = String::new();
    let mut ids = Vec::new();
    for (index, changeset) in changesets.iter().enumerate() {
        let anchor = anchor_name(changeset);
        let id = format!("diff-{anchor}");
        let (reference, left, right) = source.reference(index, changeset);
        // `renderViewOptionsDropdown()`.
        let mut meta = serde_json::Map::new();
        for (key, uri) in source.view_uris(&reference, changeset) {
            meta.insert(key.to_owned(), json!(uri));
        }
        meta.insert("containerID".to_owned(), json!(id));
        let mut view_options = Button {
            text: Some("View Options".to_owned()),
            icon: Some(Icon::new("fa-bars")),
            color: Some("grey"),
            ..Button::link("#")
        };
        view_options.view.metadata = Some(Value::Object(meta));
        view_options
            .view
            .sigils
            .push("differential-view-options".to_owned());

        // `DifferentialChangesetDetailView::render()`.
        resources.require("differential-changeset-view-css");
        resources.require("syntax-highlighting-css");
        resources.init_behavior("phabricator-oncopy");
        let buttons = div(
            "differential-changeset-buttons",
            &view_options.render(resources),
        );
        // The symbol index of the changeset, without indexed languages.
        if let Some(repository) = repository {
            resources.init_behavior_with(
                "repository-crossreference",
                json!({
                    "container": id,
                    "lang": language_from_filename(&changeset.filename),
                    "repositories": repository.symbol_repositories,
                }),
            );
        }
        // Its path and directory in Diffusion.
        let (show_path, show_directory) = match repository.filter(|repository| repository.browse) {
            Some(repository) => {
                let path = repository.path(changeset);
                let line = changeset.metadata.get("line:first").and_then(Value::as_i64);
                let directory = php_dirname(&path);
                let directory = (directory != path).then(|| {
                    repository.browse_uri(&format!("{}/", directory.trim_end_matches('/')), None)
                });
                (Some(repository.browse_uri(&path, line)), directory)
            }
            None => (None, None),
        };
        let display = changeset.display_filename();
        // `dirname()` and `basename()`: a file at the root is in `./`.
        let path_part = php_dirname(&display);
        let file_part = php_basename(&display);
        let mut display_parts = String::new();
        if !path_part.is_empty() {
            display_parts.push_str(&phutil_tag(
                "span",
                &Attrs::new().with("class", "diff-banner-path"),
                Some(&escape(&format!("{path_part}/"))),
            ));
        }
        display_parts.push_str(&phutil_tag(
            "span",
            &Attrs::new().with("class", "diff-banner-file"),
            Some(&escape(file_part)),
        ));
        let path_parts: Vec<&str> = display.trim_matches('/').split('/').collect();
        resources.init_behavior("phabricator-clipboard-copy");
        let mut copy = Button {
            color: Some("grey"),
            icon: Some(Icon::new("fa-clipboard")),
            ..Button::link("#")
        };
        copy.view.sigils.push("clipboard-copy".to_owned());
        copy.view.sigils.push("has-tooltip".to_owned());
        copy.view.metadata = Some(json!({
            "tip": "Copy file path",
            "text": display,
            "successMessage": "File path copied.",
            "errorMessage": "Copy of file path failed.",
        }));
        let anchor_html = layout::anchor(resources, &anchor, true);
        let copy_span = crate::phui::javelin_tag_lazy(
            resources,
            "span",
            Attrs::new()
                .with("class", "differential-changeset-path-copy-button")
                .with("meta", json!({ "selectID": display, "once": true })),
            |resources| Some(copy.render(resources)),
        );
        let name = javelin_tag(
            resources,
            "span",
            Attrs::new()
                .with("class", "differential-changeset-path-name")
                .with("sigil", "changeset-header-path-name"),
            Some(&escape(&display)),
        );
        let header = javelin_tag(
            resources,
            "h1",
            Attrs::new()
                .with("class", "differential-file-icon-header")
                .with("sigil", "changeset-header"),
            Some(&format!("{copy_span}{name}")),
        );
        // `setChangesetResponse()`, or the placeholder.
        let (loading, autoload, loaded, state) = match source {
            ListSource::Standalone {
                rendered, state, ..
            } => (rendered.clone(), Value::Null, true, state.clone()),
            _ => (
                phutil_tag(
                    "div",
                    &Attrs::new().with("id", &id),
                    Some(&div("differential-loading", "Loading...")),
                ),
                json!(true),
                false,
                Value::Null,
            ),
        };
        let content = javelin_tag(
            resources,
            "div",
            Attrs::new()
                .with("class", "changeset-view-content")
                .with("sigil", "changeset-view-content"),
            Some(&loading),
        );
        let (icon, color) = path_icon(changeset);
        let file_icon = match file_part.rsplit_once('.') {
            Some((_, extension)) => match extension {
                "psd" | "ai" => "fa-file-image-o",
                "conf" => "fa-wrench",
                "wav" | "mp3" | "aiff" => "fa-file-sound-o",
                "m4v" | "mov" => "fa-file-movie-o",
                "sql" | "db" => "fa-database",
                "xls" | "csv" => "fa-file-excel-o",
                "ics" => "fa-calendar",
                "zip" | "tar" | "bz" | "tgz" | "gz" => "fa-file-archive-o",
                "png" | "jpg" | "bmp" | "gif" => "fa-file-picture-o",
                "doc" | "docx" => "fa-file-word-o",
                "pdf" => "fa-file-pdf-o",
                _ => "fa-file-text-o",
            },
            None => "fa-file-text-o",
        };
        let detail = javelin_tag(
            resources,
            "div",
            Attrs::new()
                .with("sigil", "differential-changeset")
                .with(
                    "meta",
                    json!({
                        "left": left,
                        "right": right,
                        "renderURI": source.render_uri(),
                        "ref": reference,
                        "autoload": autoload,
                        "displayPath": display_parts,
                        "icon": file_icon,
                        "pathParts": path_parts,
                        "symbolPath": display,
                        "pathIconIcon": icon,
                        "pathIconColor": color,
                        "isLowImportance": is_low_importance(changeset),
                        "editorURITemplate": null,
                        "editorConfigureURI": (!logged_out).then_some("/settings/panel/editor/"),
                        "loaded": loaded,
                        "changesetState": state,
                        "showPathURI": show_path,
                        "showDirectoryURI": show_directory,
                    }),
                )
                .with("class", "differential-changeset")
                .with("id", &id),
            Some(&format!("{anchor_html}{buttons}{header}{content}")),
        );
        output.push_str(&detail);
        ids.push(id);
    }
    resources.require("aphront-tooltip-css");
    // A list outside a formation view has none.
    let formation = match source {
        ListSource::Diff { .. } | ListSource::Standalone { .. } | ListSource::Change { .. } => {
            Value::Null
        }
        _ => json!(
            formation_id
                .get_or_insert_with(|| resources.unique_id())
                .clone()
        ),
    };
    let strings: serde_json::Map<String, Value> = POPULATE_STRINGS
        .iter()
        .map(|text| ((*text).to_owned(), Value::from(*text)))
        .collect();
    let (mut inline_uri, inline_list_uri) = source.inline_uris();
    if logged_out && matches!(source, ListSource::Revision { .. }) {
        inline_uri = None;
    }
    resources.init_behavior_with(
        "differential-populate",
        json!({
            "changesetViewIDs": ids,
            "formationViewID": formation,
            "inlineURI": inline_uri,
            "inlineListURI": inline_list_uri,
            "isStandalone": matches!(source, ListSource::Standalone { .. }).then_some(true),
            "pht": strings,
        }),
    );
    let content = phutil_tag(
        "div",
        &Attrs::new()
            .with("class", "differential-review-stage")
            .with("id", "differential-review-stage"),
        Some(&output),
    );
    let mut list = ObjectBox::new();
    list.header = Some(match source {
        ListSource::Change {
            history_uri,
            browse_uri,
            ..
        } => {
            let link = |text: &str, href: &str, icon: &str| Button {
                text: Some(text.to_owned()),
                icon: Some(Icon::new(icon)),
                ..Button::link(href)
            };
            Header {
                action_links: vec![
                    link("View History", history_uri, "fa-clock-o"),
                    link("Browse Content", browse_uri, "fa-files-o"),
                ],
                ..Header::new(source.title())
            }
        }
        _ => Header::new(source.title()),
    });
    list.background = Some("phui-box-blue-property".to_owned());
    list.collapsed = true;
    list.children = Box::new(move |_| content);
    list.render(resources)
}

/// `nl2br()` of escaped HTML (`phutil_escape_html_newlines()`): `<br />`
/// before each line break (`\r\n`, `\n\r`, `\n` or `\r`).
pub(crate) fn nl2br(html: &str) -> String {
    let mut result = String::with_capacity(html.len());
    let mut characters = html.chars().peekable();
    while let Some(character) = characters.next() {
        match character {
            '\r' | '\n' => {
                result.push_str("<br />");
                result.push(character);
                let pair = if character == '\r' { '\n' } else { '\r' };
                if characters.peek() == Some(&pair) {
                    result.push(pair);
                    characters.next();
                }
            }
            other => result.push(other),
        }
    }
    result
}

/// `buildCommitLink()`: the abbreviated hash, linked to its commit.
fn commit_link(link: &crate::local_commits::CommitLink) -> String {
    match &link.uri {
        Some(uri) => phutil_tag(
            "a",
            &Attrs::new().with("href", uri),
            Some(&escape(&link.label)),
        ),
        None => escape(&link.label),
    }
}

/// The "Commits" tab (`DifferentialLocalCommitsView`): the diff's local
/// commits, or nothing when it has none.
pub(super) fn local_commits(
    resources: &mut Resources,
    local: Option<&crate::local_commits::LocalCommits>,
    chrome: &Chrome,
) -> Result<String, PageError> {
    let Some(local) = local else {
        return Ok(String::new());
    };
    let mut rows = Vec::new();
    for commit in &local.rows {
        let mut row = vec![commit.commit.as_ref().map(commit_link)];
        if local.has_tree {
            row.push(commit.tree.as_ref().map(commit_link));
        }
        if local.has_local {
            row.push(commit.local.as_ref().map(commit_link));
        }
        let parents: Vec<String> = commit.parents.iter().map(commit_link).collect();
        row.push(Some(parents.join("<br />")));
        row.push(Some(escape(&commit.author)));
        // `AphrontMoreView`: the summary, and the whole message behind
        // "Show More" when it says more.
        let mut content = escape(&commit.summary);
        if let Some(message) = &commit.message {
            let more = nl2br(&escape(message));
            if more != commit.summary {
                // `!=` of two numeric strings compares numbers.
                let numeric = |text: &str| !text.is_empty() && text.trim().parse::<f64>().is_ok();
                if numeric(&more) && numeric(&commit.summary) {
                    return Err(PageError::Fallback(
                        "local commits PHP would not render (values of other types)",
                    ));
                }
                resources.init_behavior("aphront-more");
                content.push(' ');
                content.push_str(&javelin_tag(
                    resources,
                    "a",
                    Attrs::new()
                        .with("sigil", "aphront-more-view-show-more")
                        .with("mustcapture", crate::phui::A::Flag(true))
                        .with("href", "#")
                        .with("meta", json!({ "more": more })),
                    Some("(Show More\u{2026})"),
                ));
            }
        }
        row.push(Some(javelin_tag(
            resources,
            "div",
            Attrs::new().with("sigil", "aphront-more-view"),
            Some(&content),
        )));
        row.push(commit.epoch.map(|epoch| escape(&chrome.datetime(epoch))));
        rows.push(row);
    }
    let mut headers = vec!["Commit"];
    let mut column_classes = vec![""];
    if local.has_tree {
        headers.push("Tree");
        column_classes.push("");
    }
    if local.has_local {
        headers.push("Local");
        column_classes.push("");
    }
    headers.extend(["Parents", "Author", "Summary", "Date"]);
    column_classes.extend(["", "", "wide", "date"]);
    Ok(Table {
        headers: headers.into_iter().map(str::to_owned).collect(),
        column_classes,
        visible: Vec::new(),
        device_visible: Vec::new(),
        rows,
        row_classes: Vec::new(),
        class_name: None,
        zebra: true,
        no_data: None,
        widths: Vec::new(),
    }
    .render(resources))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coverage_shares_truncate_like_php() {
        // 100 * (29 / 100) is 28.999... in floating point: PHP shows 28%.
        assert_eq!(
            coverage_cell(&format!("{}{}", "C".repeat(29), "U".repeat(71))),
            "28%"
        );
        assert_eq!(coverage_cell("NCUUCCU"), "50%");
        assert_eq!(coverage_cell("NNN"), "-");
        assert_eq!(coverage_cell("0"), "-");
    }

    fn changeset(
        id: i64,
        (change_type, old_file): (ChangeType, Option<&str>),
        filename: &str,
    ) -> Changeset {
        Changeset {
            id,
            phid: None,
            diff_id: 9,
            old_file: old_file.map(str::to_owned),
            filename: filename.to_owned(),
            away_paths: Vec::new(),
            change_type,
            file_type: FileType::Text,
            metadata: json!({}),
            old_properties: json!([]),
            new_properties: json!([]),
            add_lines: 0,
            del_lines: 0,
            hunks: Vec::new(),
        }
    }

    #[test]
    fn moves_and_copies_are_drawn() {
        for (change, old, new, drawn) in [
            (ChangeType::MoveAway, None, "old.txt", true),
            (ChangeType::MoveHere, Some("old.txt"), "renamed.txt", true),
            (ChangeType::CopyHere, Some("src/a.c"), "src/b.c", true),
            (ChangeType::MoveHere, Some("lib/a.c"), "src/a.c", true),
            (ChangeType::CopyAway, None, "a.c", true),
            (ChangeType::Multicopy, None, "a.c", true),
            (ChangeType::Change, Some("a.c"), "b.c", false),
        ] {
            assert_eq!(
                is_drawn_move(&changeset(1, (change, old), new)),
                drawn,
                "{change:?} {old:?} {new}"
            );
        }
    }

    fn keys(changeset: &Changeset) -> Vec<String> {
        tree_vector(changeset).iter().map(Component::key).collect()
    }

    #[test]
    fn tree_vectors_pair_the_edit_sequence() {
        // A move to another directory: the directory is replaced.
        let moved = changeset(
            1,
            (ChangeType::MoveHere, Some("dom/old/a.cpp")),
            "dom/new/a.cpp",
        );
        assert_eq!(
            keys(&moved),
            ["path(dom)", "pair(old > new)", "path(a.cpp)"]
        );
        // Deeper: an inserted directory.
        let deeper = changeset(
            1,
            (ChangeType::MoveHere, Some("dom/a.cpp")),
            "dom/base/a.cpp",
        );
        assert_eq!(keys(&deeper), ["path(dom)", "pair( > base)", "path(a.cpp)"]);
        // Shallower: a deleted directory.
        let shallower = changeset(
            1,
            (ChangeType::CopyHere, Some("dom/base/a.cpp")),
            "dom/a.cpp",
        );
        assert_eq!(
            keys(&shallower),
            ["path(dom)", "pair(base > )", "path(a.cpp)"]
        );
        // Deletions before replacements move after them.
        let renamed = changeset(1, (ChangeType::MoveHere, Some("a/b/c/x.h")), "a/y.h");
        assert_eq!(
            keys(&renamed),
            ["path(a)", "pair(b > y.h)", "pair(c > )", "pair(x.h > )"]
        );
        assert_eq!(move_deletions("sddxxsdi"), "sxxddsdi");
        // Sources: the old path alone.
        let away = changeset(1, (ChangeType::MoveAway, None), "src/old.txt");
        assert_eq!(keys(&away), ["path(src)", "path(old.txt)"]);
        let copied = changeset(1, (ChangeType::CopyAway, None), "src/old.txt");
        assert_eq!(keys(&copied), ["path(src)", "path(old.txt)"]);
    }

    #[test]
    fn a_rename_shows_the_old_name_under_the_new_one() {
        let changesets = [
            changeset(12, (ChangeType::MoveAway, None), "src/old.txt"),
            changeset(
                11,
                (ChangeType::MoveHere, Some("src/old.txt")),
                "src/renamed.txt",
            ),
        ];
        let mut resources = Resources::new(0);
        let toc = table_of_contents(&mut resources, &changesets, None, &HashMap::new());
        assert!(
            toc.contains(
                "<div class=\"\">src/</div></td></tr></tbody></table></div></td><td \
                 class=\"right aphront-table-view-nodevice\"></td></tr>"
            ),
            "{toc}"
        );
        assert!(
            toc.contains("<div class=\"diff-path-component-new\"><a href=\"#change-"),
            "{toc}"
        );
        assert!(
            toc.contains(
                "\">renamed.txt</a></div></td></tr><tr class=\"diff-path-old\"><td><span \
                 class=\"visual-only phui-icon-view phui-font-fa fa-angle-double-right pink\""
            ),
            "{toc}"
        );
        assert!(
            toc.contains("<td><div class=\"diff-path-component-old\">old.txt</div></td></tr>"),
            "{toc}"
        );
        // The old location is a simple row, and less important.
        assert_eq!(toc.matches("diff-path-old").count(), 1, "{toc}");
        assert!(toc.contains("diff-toc-low-importance-row"), "{toc}");
    }
}
