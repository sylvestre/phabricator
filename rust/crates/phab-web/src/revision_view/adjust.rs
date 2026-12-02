//! `PhabricatorInlineCommentAdjustmentEngine` for the revision's timeline:
//! inline comments on a file of an older diff move to the file of the diff
//! shown ("ghosts"), and their lines follow the changes between the two
//! (`DifferentialLineAdjustmentMap`).
//!
//! The line maps come from PHP's cache (`diffadjust.v1(<u>,<v>)` in
//! `cache_general`), which PHP fills when it first renders the page: a map
//! missing from the cache is left to PHP, which builds and stores it.

use std::collections::HashMap;

use phab_db::{DbError, rows};
use serde_json::Value;

use crate::error::PageError;
use crate::state::WebState;

/// An ordered PHP array of line numbers to lists of line numbers.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct OrderedMap {
    entries: Vec<(i64, Vec<i64>)>,
    index: HashMap<i64, usize>,
}

impl OrderedMap {
    fn entry(&mut self, key: i64) -> &mut Vec<i64> {
        let at = match self.index.get(&key) {
            Some(at) => *at,
            None => {
                self.entries.push((key, Vec::new()));
                self.index.insert(key, self.entries.len() - 1);
                self.entries.len() - 1
            }
        };
        &mut self.entries[at].1
    }

    fn get(&self, key: i64) -> Option<&Vec<i64>> {
        self.index.get(&key).map(|at| &self.entries[*at].1)
    }

    /// `json_decode()` of a cached map: an object of line lists, or an
    /// empty list.
    fn from_json(value: &Value) -> Option<Self> {
        let mut map = Self::default();
        match value {
            Value::Array(items) if items.is_empty() => {}
            Value::Array(items) => {
                for (key, value) in items.iter().enumerate() {
                    *map.entry(i64::try_from(key).ok()?) = lines(value)?;
                }
            }
            Value::Object(items) => {
                for (key, value) in items {
                    *map.entry(key.parse().ok()?) = lines(value)?;
                }
            }
            _ => return None,
        }
        Some(map)
    }
}

/// A list of line numbers.
fn lines(value: &Value) -> Option<Vec<i64>> {
    match value {
        Value::Array(items) => items.iter().map(Value::as_i64).collect(),
        Value::Object(items) if items.is_empty() => Some(Vec::new()),
        _ => None,
    }
}

/// `DifferentialLineAdjustmentMap`, and the maps chained after it.
#[derive(Debug, Clone, Default)]
pub(super) struct LineMap {
    map: OrderedMap,
    inverse: bool,
    next: Option<Box<LineMap>>,
}

/// A line of the nearest map: what `$nmap[$line]` holds, keyed `0` and `1`
/// (a deleted line) or a list.
#[derive(Debug, Clone)]
enum Nearest {
    Lines(Vec<i64>),
    Deleted(Option<i64>, Option<i64>),
}

impl Nearest {
    fn first(&self) -> Option<i64> {
        match self {
            Self::Lines(lines) => lines.first().copied(),
            Self::Deleted(first, second) => first.or(*second),
        }
    }

    fn last(&self) -> Option<i64> {
        match self {
            Self::Lines(lines) => lines.last().copied(),
            Self::Deleted(first, second) => second.or(*first),
        }
    }
}

impl LineMap {
    pub(super) fn new(map: OrderedMap) -> Self {
        Self {
            map,
            inverse: false,
            next: None,
        }
    }

    /// `buildNearestMap()`: the map with deleted lines pointing at their
    /// neighbours, and the offset after the last line.
    fn nearest(&self) -> (HashMap<i64, Nearest>, i64) {
        let mut nearest_map: HashMap<i64, Nearest> = HashMap::new();
        let mut nearest = 0;
        let mut last_key = None;
        for (key, value) in &self.map.entries {
            if value.is_empty() {
                nearest_map.insert(*key, Nearest::Deleted(Some(-nearest), None));
            } else {
                nearest_map.insert(*key, Nearest::Lines(value.clone()));
                nearest = *value.last().unwrap_or(&0);
            }
            last_key = Some(*key);
        }
        let final_offset = last_key.map_or(0, |key| nearest - key);
        for (key, value) in self.map.entries.iter().rev() {
            if value.is_empty() {
                if let Some(Nearest::Deleted(_, second)) = nearest_map.get_mut(key) {
                    *second = Some(-nearest);
                }
            } else {
                nearest = *value.first().unwrap_or(&0);
            }
        }
        (nearest_map, final_offset)
    }

    /// `addMapToChain()`.
    pub(super) fn chain(&mut self, map: Self) {
        match &mut self.next {
            Some(next) => next.chain(map),
            None => self.next = Some(Box::new(map)),
        }
    }

    /// `mapLine()`: whether the line was deleted, its offset, and the line.
    pub(super) fn map_line(&self, mut line: i64, is_end: bool) -> (bool, Option<i64>, i64) {
        let (nearest_map, final_offset) = self.nearest();
        let mut deleted = false;
        let mut offset = None;
        if let Some(range) = nearest_map.get(&line) {
            let mut to_line = if is_end { range.last() } else { range.first() }.unwrap_or(0);
            if to_line <= 0 {
                if !is_end && self.inverse {
                    let mut count = 1;
                    let mut cursor = line - 1;
                    while let Some(previous) = nearest_map.get(&cursor) {
                        if previous.first() == Some(to_line) {
                            count += 1;
                        } else {
                            break;
                        }
                        cursor -= 1;
                    }
                    offset = Some(count);
                }
                to_line = -to_line;
                if !self.inverse {
                    deleted = true;
                }
            }
            line = to_line;
        } else {
            line += final_offset;
        }
        if let Some(next) = &self.next {
            let (chain_deleted, chain_offset, chain_line) = next.map_line(line, is_end);
            deleted = deleted || chain_deleted;
            if let Some(chain_offset) = chain_offset {
                offset = Some(offset.unwrap_or(0) + chain_offset);
            }
            line = chain_line;
        }
        (deleted, offset, line)
    }

    /// `newInverseMap()`.
    pub(super) fn inverse(&self) -> Self {
        let mut inverse = OrderedMap::default();
        let mut last = 0;
        for (key, value) in &self.map.entries {
            let value: Vec<i64> = if value.len() > 1 {
                let (first, end) = (value[0], value[value.len() - 1]);
                if first <= end {
                    (first..=end).collect()
                } else {
                    (end..=first).rev().collect()
                }
            } else {
                value.clone()
            };
            if *key == 0 {
                for line in &value {
                    *inverse.entry(*line) = Vec::new();
                    last = *line;
                }
            } else if !value.is_empty() {
                for (index, line) in value.iter().enumerate() {
                    if index == 0 {
                        inverse.entry(*line).push(*key);
                        last = *line;
                    } else {
                        *inverse.entry(*line) = Vec::new();
                    }
                }
            } else {
                inverse.entry(last).push(*key);
            }
        }
        // `reduceMapRanges()`.
        for (_, values) in &mut inverse.entries {
            if values.len() > 2 {
                *values = vec![values[0], values[values.len() - 1]];
            }
        }
        Self {
            map: inverse,
            inverse: !self.inverse,
            next: None,
        }
    }
}

/// The maps of `pairs`, as `loadMaps()` finds them: PHP's cached maps,
/// and for the pairs it hasn't cached, what `buildMaps()` would do. A map
/// of two changesets with the same old file is empty; one of changesets
/// with several hunks, or one not starting at the first line, is never
/// built (`None`: PHP doesn't adjust the lines); the others are left to
/// PHP.
pub(super) async fn load_maps<S: WebState>(
    state: &S,
    pairs: &[(i64, i64)],
) -> Result<HashMap<(i64, i64), Option<LineMap>>, PageError> {
    let cached = load_cached_maps(state, pairs).await?;
    let missing: Vec<i64> = pairs
        .iter()
        .filter(|pair| !cached.contains_key(pair))
        .flat_map(|(u, v)| [*u, *v])
        .collect();
    let changesets = if missing.is_empty() {
        Vec::new()
    } else {
        phab_diff::storage::load_changesets_by_id(state.database(), &missing)
            .await
            .map_err(super::internal)?
    };
    let mut maps = HashMap::new();
    for pair in pairs {
        if let Some(map) = cached.get(pair) {
            maps.insert(*pair, Some(map.clone()));
            continue;
        }
        let (u, v) = *pair;
        let find = |id: i64| changesets.iter().find(|changeset| changeset.id == id);
        let (Some(u_set), Some(v_set)) = (find(u), find(v)) else {
            maps.insert(*pair, None);
            continue;
        };
        if u == v {
            return Err(PageError::Fallback("line maps PHP must cache"));
        }
        if u_set.make_old_file() == v_set.make_old_file() {
            maps.insert(*pair, Some(LineMap::default()));
            continue;
        }
        let starts_at_one = |changeset: &phab_diff::Changeset| matches!(changeset.hunks.as_slice(), [hunk] if hunk.old_offset == 1 && hunk.new_offset == 1);
        if !starts_at_one(u_set) || !starts_at_one(v_set) {
            maps.insert(*pair, None);
            continue;
        }
        return Err(PageError::Fallback("line maps PHP must cache"));
    }
    Ok(maps)
}

/// The maps of `pairs` PHP cached.
async fn load_cached_maps<S: WebState>(
    state: &S,
    pairs: &[(i64, i64)],
) -> Result<HashMap<(i64, i64), LineMap>, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT cacheFormat, cacheData, cacheExpires FROM {} WHERE cacheKeyHash = ? AND cacheKey = ?",
        database.table("cache", "cache_general")
    );
    let mut maps = HashMap::new();
    for (u, v) in pairs {
        let key = format!("diffadjust.v1({u},{v})");
        let Some(row) = phab_db::sqlx::query(&sql)
            .bind(phab_core::hash::digest_for_index(key.as_bytes()))
            .bind(&key)
            .fetch_optional(database.pool())
            .await
            .map_err(DbError::from)?
        else {
            continue;
        };
        if rows::opt_int(&row, "cacheExpires")?.is_some_and(|expires| expires != 0) {
            return Err(PageError::Fallback("line maps PHP must cache"));
        }
        let data: Vec<u8> = phab_db::sqlx::Row::try_get(&row, "cacheData")
            .map_err(|error| PageError::from(DbError::from(error)))?;
        let data = match rows::text(&row, "cacheFormat")?.as_str() {
            "raw" => data,
            "deflate" => phab_diff::storage::inflate(&data)
                .ok_or(PageError::Fallback("line maps Rust can't read"))?,
            _ => return Err(PageError::Fallback("line maps Rust can't read")),
        };
        let value: Value = serde_json::from_slice(&data)
            .map_err(|_| PageError::Fallback("line maps Rust can't read"))?;
        let map = OrderedMap::from_json(&value)
            .ok_or(PageError::Fallback("line maps Rust can't read"))?;
        maps.insert((*u, *v), LineMap::new(map));
    }
    Ok(maps)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(entries: &[(i64, &[i64])]) -> LineMap {
        let mut map = OrderedMap::default();
        for (key, lines) in entries {
            *map.entry(*key) = lines.to_vec();
        }
        LineMap::new(map)
    }

    #[test]
    fn lines_follow_insertions_and_deletions() {
        // Line 2 was deleted, a line was inserted after line 3.
        let map = map(&[(1, &[1]), (2, &[]), (3, &[2, 3]), (4, &[4])]);
        assert_eq!(map.map_line(1, false), (false, None, 1));
        assert_eq!(map.map_line(2, false), (true, None, 1));
        assert_eq!(map.map_line(2, true), (true, None, 2));
        assert_eq!(map.map_line(3, true), (false, None, 3));
        // Past the map, lines shift by the final offset.
        assert_eq!(map.map_line(10, false), (false, None, 10));
    }

    #[test]
    fn inverse_maps_go_back() {
        let map = map(&[(1, &[1]), (2, &[]), (3, &[2, 3]), (4, &[4])]);
        let inverse = map.inverse();
        assert!(inverse.inverse);
        assert_eq!(
            inverse.map.entries,
            vec![(1, vec![1, 2]), (2, vec![3]), (3, vec![]), (4, vec![4])]
        );
    }

    #[test]
    fn cached_maps_are_read_like_json_decode() {
        let value: Value = serde_json::from_str(r#"{"1":[1],"2":[],"3":[2,3]}"#).unwrap();
        let map = OrderedMap::from_json(&value).unwrap();
        assert_eq!(map.get(3), Some(&vec![2, 3]));
        assert_eq!(
            OrderedMap::from_json(&serde_json::json!([])),
            Some(OrderedMap::default())
        );
    }
}
