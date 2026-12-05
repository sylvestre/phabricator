//! Comparing two diffs of a revision (`?vs=`, and `/D<id>/new/` when the
//! diff changed since the viewer's last action):
//! `loadChangesetsAndVsMap()`, which pairs the changesets of the diff shown
//! with those of the same paths in the other diff, adds the files the other
//! diff had alone, and hides the files both diffs change the same way
//! (T13137) unless an inline comment shows on them.

use std::collections::{HashMap, HashSet};

use phab_db::{DbError, rows};
use phab_diff::{ChangeType, Changeset};
use serde_json::{Value, json};

use super::DiffRow;
use crate::error::PageError;
use crate::state::WebState;
use crate::viewer::WebUser;

/// The changesets a revision page shows, with what they are compared with.
#[derive(Debug, Default)]
pub(crate) struct Comparison {
    /// The changesets shown, in display order: the diff shown's, and the
    /// files only the other diff has.
    pub(crate) changesets: Vec<Changeset>,
    /// `$vs_map`, in its order: a changeset of the diff shown and the one
    /// of the other diff it is compared with, or a file only the other
    /// diff has and `-1`.
    pub(crate) vs_map: Vec<(i64, i64)>,
    /// The other diff's changesets paired with the diff shown's.
    pub(crate) paired: Vec<Changeset>,
    /// The changesets hidden, which the view data still lists.
    pub(crate) hidden_changesets: Vec<Changeset>,
    /// How many unchanged files are hidden ("Showing Only Differences").
    pub(crate) hidden: usize,
}

impl Comparison {
    /// The changesets of a diff shown alone.
    pub(crate) fn alone(changesets: Vec<Changeset>) -> Self {
        Self {
            changesets,
            ..Self::default()
        }
    }

    /// `$old_ids` and `$new_ids`: the changesets of each side.
    pub(crate) fn side_ids(&self) -> (Vec<i64>, Vec<i64>) {
        if self.vs_map.is_empty() {
            let ids: Vec<i64> = self
                .changesets
                .iter()
                .map(|changeset| changeset.id)
                .collect();
            return (ids.clone(), ids);
        }
        let mut old = Vec::new();
        let mut new = Vec::new();
        for (id, versus) in &self.vs_map {
            if *versus <= 0 {
                old.push(*id);
                new.push(*id);
            } else {
                new.push(*id);
                new.push(*versus);
            }
        }
        (old, new)
    }

    /// The timeline's view data (`buildTransactions()`): the left and
    /// right diffs and the changesets of each side.
    pub(crate) fn view_data(&self, left: i64, right: i64) -> Value {
        let (old, new) = self.side_ids();
        let join = |ids: &[i64]| ids.iter().map(i64::to_string).collect::<Vec<_>>().join(",");
        json!({
            "left": left.to_string(),
            "right": right.to_string(),
            "old": join(&old),
            "new": join(&new),
        })
    }

    /// A changeset by ID, among those shown and the paired ones.
    fn changeset(&self, id: i64) -> Option<&Changeset> {
        self.changesets
            .iter()
            .chain(&self.hidden_changesets)
            .chain(&self.paired)
            .find(|changeset| changeset.id == id)
    }

    /// The changesets of each side, as the timeline's adjustment engine
    /// gets them (`array_select_keys()` of the view data's IDs).
    pub(crate) fn sides(&self) -> (Vec<&Changeset>, Vec<&Changeset>) {
        let (old, new) = self.side_ids();
        let select = |ids: &[i64]| -> Vec<&Changeset> {
            let mut selected: Vec<&Changeset> = Vec::new();
            for id in ids {
                if let Some(changeset) = self.changeset(*id)
                    && !selected.iter().any(|known| known.id == *id)
                {
                    selected.push(changeset);
                }
            }
            selected
        };
        (select(&old), select(&new))
    }
}

/// `getAbsoluteRepositoryPath()`: the diff's source path (checked to be a
/// plain path) and the file name.
fn absolute_path(diff: &DiffRow, changeset: &Changeset) -> String {
    let base = diff
        .source_control_path
        .as_deref()
        .filter(|path| !path.is_empty())
        .unwrap_or("/");
    format!(
        "{}/{}",
        base.trim_end_matches('/'),
        changeset.filename.trim_start_matches('/')
    )
}

/// `hasSameEffectAs()`: the same file name, effect hash and new
/// properties.
fn same_effect(u: &Changeset, v: &Changeset) -> bool {
    if u.filename != v.filename {
        return false;
    }
    let hash = |changeset: &Changeset| {
        changeset
            .metadata
            .get("hash.effect")
            .filter(|hash| !hash.is_null())
            .cloned()
    };
    let (Some(u_hash), Some(v_hash)) = (hash(u), hash(v)) else {
        return false;
    };
    u_hash == v_hash && php_array(&u.new_properties) == php_array(&v.new_properties)
}

/// A decoded JSON array as PHP holds it, keys sorted (`ksort()`): lists
/// and objects alike.
fn php_array(value: &Value) -> Option<Vec<(String, Value)>> {
    let mut entries: Vec<(String, Value)> = match value {
        Value::Array(items) => items
            .iter()
            .enumerate()
            .map(|(key, item)| (key.to_string(), item.clone()))
            .collect(),
        Value::Object(items) => items
            .iter()
            .map(|(key, item)| (key.clone(), item.clone()))
            .collect(),
        Value::Null => Vec::new(),
        _ => return None,
    };
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    Some(entries)
}

/// The changesets of a diff in the order of `DifferentialChangesetQuery`:
/// the newest first.
fn query_order(changesets: &[Changeset]) -> Vec<&Changeset> {
    let mut ordered: Vec<&Changeset> = changesets.iter().collect();
    ordered.sort_by_key(|changeset| std::cmp::Reverse(changeset.id));
    ordered
}

/// `loadChangesetsAndVsMap()` with a diff to compare with, then the files
/// to hide: those both diffs change the same way, unless an inline comment
/// shows on them, and only when there are two or more.
pub(crate) async fn compare<S: WebState>(
    state: &S,
    viewer: &WebUser,
    revision_phid: &phab_core::Phid,
    (target, target_changesets): (&DiffRow, Vec<Changeset>),
    (versus, versus_changesets): (&DiffRow, Vec<Changeset>),
) -> Result<Comparison, PageError> {
    let mut by_path: Vec<(String, &Changeset)> = Vec::new();
    for changeset in query_order(&versus_changesets) {
        let path = absolute_path(versus, changeset);
        match by_path.iter_mut().find(|(known, _)| *known == path) {
            Some(entry) => entry.1 = changeset,
            None => by_path.push((path, changeset)),
        }
    }
    let mut vs_map = Vec::new();
    let mut must_compare = Vec::new();
    let mut paired = Vec::new();
    for changeset in query_order(&target_changesets) {
        let path = absolute_path(target, changeset);
        if let Some(at) = by_path.iter().position(|(known, _)| *known == path) {
            let (_, other) = by_path.remove(at);
            vs_map.push((changeset.id, other.id));
            must_compare.push((changeset.id, other.id));
            paired.push(other.clone());
        }
    }
    let mut shown: Vec<Changeset> = query_order(&target_changesets)
        .into_iter()
        .cloned()
        .collect();
    for (_, changeset) in &by_path {
        vs_map.push((changeset.id, -1));
        shown.push((*changeset).clone());
    }
    phab_diff::sort_for_display(&mut shown);
    let mut hidden: Vec<i64> = must_compare
        .iter()
        .filter(|(id, other)| {
            let left = shown.iter().find(|changeset| changeset.id == *id);
            let right = paired.iter().find(|changeset| changeset.id == *other);
            left.zip(right)
                .is_some_and(|(left, right)| same_effect(left, right))
        })
        .map(|(id, _)| *id)
        .collect();
    let mut comparison = Comparison {
        changesets: shown,
        vs_map,
        paired,
        hidden_changesets: Vec::new(),
        hidden: 0,
    };
    if !hidden.is_empty() {
        for id in commented_changesets(state, viewer, revision_phid, &comparison).await? {
            hidden.retain(|hidden| *hidden != id);
        }
    }
    // Hiding a single file saves less than its notice takes.
    if hidden.len() >= 2 {
        let (shown, removed) = std::mem::take(&mut comparison.changesets)
            .into_iter()
            .partition(|changeset| !hidden.contains(&changeset.id));
        comparison.changesets = shown;
        comparison.hidden_changesets = removed;
        comparison.hidden = hidden.len();
    }
    Ok(comparison)
}

/// An inline comment, as the adjustment engine moves it.
struct Inline {
    changeset: i64,
    is_new_file: bool,
}

/// The changesets an inline comment shows on (the controller's
/// `PhabricatorInlineCommentAdjustmentEngine` with the shown changesets of
/// each side): the published comments and the viewer's drafts, those on
/// another diff moved to the file of the same name, then only those on a
/// side the file is shown on.
async fn commented_changesets<S: WebState>(
    state: &S,
    viewer: &WebUser,
    revision_phid: &phab_core::Phid,
    comparison: &Comparison,
) -> Result<HashSet<i64>, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT changesetID, isNewFile, transactionPHID FROM {} \
         WHERE revisionPHID = ? AND changesetID IS NOT NULL \
           AND (transactionPHID IS NOT NULL \
             OR (authorPHID = ? AND isDeleted = 0 AND transactionPHID IS NULL))",
        database.table("differential", "differential_transaction_comment")
    );
    let found = phab_db::sqlx::query(&sql)
        .bind(revision_phid.as_str())
        .bind(viewer.user.phid.as_str())
        .fetch_all(database.pool())
        .await
        .map_err(DbError::from)?;
    let mut inlines = Vec::new();
    for row in &found {
        // Drafts may be empty, which the query drops (`isVoidComment()`).
        if rows::opt_text(row, "transactionPHID")?.is_none() {
            return Err(PageError::Fallback("draft inline comments"));
        }
        inlines.push(Inline {
            changeset: rows::int(row, "changesetID")?,
            is_new_file: rows::int(row, "isNewFile")? != 0,
        });
    }
    if inlines.is_empty() {
        return Ok(HashSet::new());
    }
    let preferences = phab_app_settings::preferences::load(database, &viewer.user.phid)
        .await
        .map_err(super::internal)?;
    let global = phab_app_settings::preferences::load_global(database)
        .await
        .map_err(super::internal)?;
    if crate::hovercard::setting(&preferences, global.as_ref(), "diff-ghosts")
        .is_some_and(|value| value.as_str() != Some("default"))
    {
        return Err(PageError::Fallback("inline comments without ghosts"));
    }
    // The controller's sides: `array_select_keys()` of the shown changesets,
    // so the paired ones of the other diff aren't there.
    let (old_ids, new_ids) = comparison.side_ids();
    let select = |ids: &[i64]| -> Vec<&Changeset> {
        ids.iter()
            .filter_map(|id| {
                comparison
                    .changesets
                    .iter()
                    .find(|changeset| changeset.id == *id)
            })
            .collect()
    };
    let old = select(&old_ids);
    let new = select(&new_ids);
    let all: Vec<&Changeset> = old.iter().chain(&new).copied().collect();
    let all_ids: HashSet<i64> = all.iter().map(|changeset| changeset.id).collect();
    let others: Vec<i64> = inlines
        .iter()
        .map(|inline| inline.changeset)
        .filter(|id| !all_ids.contains(id))
        .collect();
    let names = changeset_names(state, &others).await?;
    let mut shown = HashSet::new();
    for inline in inlines {
        let changeset = if all_ids.contains(&inline.changeset) {
            inline.changeset
        } else {
            // Comments on another diff move to the first file of the same
            // name (`$name_map_old`); those on files no diff has go.
            let Some(name) = names.get(&inline.changeset) else {
                continue;
            };
            let Some(destination) = all.iter().find(|changeset| changeset.filename == *name) else {
                continue;
            };
            destination.id
        };
        let kept = if inline.is_new_file {
            new.iter().any(|known| known.id == changeset)
        } else {
            old.iter().any(|known| known.id == changeset)
        };
        if kept {
            shown.insert(changeset);
        }
    }
    Ok(shown)
}

/// The file names of changesets of other diffs; moves are PHP's.
async fn changeset_names<S: WebState>(
    state: &S,
    ids: &[i64],
) -> Result<HashMap<i64, String>, PageError> {
    let mut names = HashMap::new();
    if ids.is_empty() {
        return Ok(names);
    }
    let database = state.database();
    let sql = format!(
        "SELECT id, filename, changeType FROM {} WHERE id IN ({})",
        database.table("differential", "differential_changeset"),
        phab_db::placeholders(ids.len())
    );
    let found = phab_db::bind_all(phab_db::sqlx::query(&sql), ids.iter().copied())
        .fetch_all(database.pool())
        .await
        .map_err(DbError::from)?;
    for row in &found {
        if rows::int(row, "changeType")? == ChangeType::MoveHere.value() {
            return Err(PageError::Fallback("inline comments on moved files"));
        }
        names.insert(rows::int(row, "id")?, rows::text(row, "filename")?);
    }
    Ok(names)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn changeset(id: i64, filename: &str, hash: Option<&str>) -> Changeset {
        Changeset {
            id,
            phid: None,
            diff_id: 1,
            old_file: None,
            filename: filename.to_owned(),
            away_paths: Vec::new(),
            change_type: ChangeType::Change,
            file_type: phab_diff::FileType::Text,
            metadata: hash.map_or(json!({}), |hash| json!({ "hash.effect": hash })),
            old_properties: json!([]),
            new_properties: json!([]),
            add_lines: 1,
            del_lines: 0,
            hunks: Vec::new(),
        }
    }

    #[test]
    fn same_effect_needs_both_hashes_and_properties() {
        let a = changeset(1, "a", Some("x"));
        assert!(same_effect(&a, &changeset(2, "a", Some("x"))));
        assert!(!same_effect(&a, &changeset(2, "a", Some("y"))));
        assert!(!same_effect(&a, &changeset(2, "b", Some("x"))));
        assert!(!same_effect(&a, &changeset(2, "a", None)));
        let mut b = changeset(2, "a", Some("x"));
        // An empty object decodes to PHP's empty array.
        b.new_properties = json!({});
        assert!(same_effect(&a, &b));
        b.new_properties = json!({ "unix:filemode": "100755" });
        assert!(!same_effect(&a, &b));
    }

    #[test]
    fn sides_follow_the_vs_map() {
        let comparison = Comparison {
            changesets: vec![changeset(10, "a", None), changeset(5, "gone", None)],
            vs_map: vec![(10, 3), (5, -1)],
            paired: vec![changeset(3, "a", None)],
            hidden_changesets: Vec::new(),
            hidden: 0,
        };
        assert_eq!(comparison.side_ids(), (vec![5], vec![10, 3, 5]));
        assert_eq!(
            comparison.view_data(2, 4),
            json!({"left": "2", "right": "4", "old": "5", "new": "10,3,5"})
        );
        let (old, new) = comparison.sides();
        assert_eq!(old.iter().map(|c| c.id).collect::<Vec<_>>(), vec![5]);
        assert_eq!(new.iter().map(|c| c.id).collect::<Vec<_>>(), vec![10, 3, 5]);
        let alone = Comparison::alone(vec![changeset(10, "a", None)]);
        assert_eq!(alone.side_ids(), (vec![10], vec![10]));
    }
}
