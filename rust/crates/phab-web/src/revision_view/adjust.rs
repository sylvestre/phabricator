//! `PhabricatorInlineCommentAdjustmentEngine` for the revision's timeline:
//! inline comments on a file of an older diff move to the file of the diff
//! shown ("ghosts"), and their lines follow the changes between the two
//! (`DifferentialLineAdjustmentMap`).
//!
//! The line maps come from PHP's cache (`diffadjust.v1(<u>,<v>)` in
//! `cache_general`), which PHP fills when it first renders the page; when
//! one is missing, Rust builds them all as PHP does and stores them.

use std::collections::HashMap;

use phab_db::{DbError, rows};
use serde_json::Value;

use crate::error::PageError;
use crate::state::WebState;

/// An ordered PHP array of line numbers to lists of line numbers.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct OrderedMap {
    entries: Vec<(i64, Vec<i64>)>,
    index: HashMap<i64, usize>,
}

impl OrderedMap {
    fn entry(&mut self, key: i64) -> &mut Vec<i64> {
        let at = if let Some(at) = self.index.get(&key) {
            *at
        } else {
            self.entries.push((key, Vec::new()));
            self.index.insert(key, self.entries.len() - 1);
            self.entries.len() - 1
        };
        &mut self.entries[at].1
    }

    /// `json_encode()` of the map: a list when its keys are `0` to
    /// `n - 1` in order (an empty map too), an object otherwise.
    fn to_json(&self) -> String {
        let lines = |values: &[i64]| {
            let values: Vec<String> = values.iter().map(i64::to_string).collect();
            format!("[{}]", values.join(","))
        };
        let is_list = self
            .entries
            .iter()
            .enumerate()
            .all(|(index, (key, _))| i64::try_from(index).is_ok_and(|index| index == *key));
        let items: Vec<String> = self
            .entries
            .iter()
            .map(|(key, values)| {
                if is_list {
                    lines(values)
                } else {
                    format!("\"{key}\":{}", lines(values))
                }
            })
            .collect();
        if is_list {
            format!("[{}]", items.join(","))
        } else {
            format!("{{{}}}", items.join(","))
        }
    }

    #[cfg(test)]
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
pub(crate) struct LineMap {
    map: OrderedMap,
    inverse: bool,
    next: Option<Box<Self>>,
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
    pub(crate) fn new(map: OrderedMap) -> Self {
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
    pub(crate) fn chain(&mut self, map: Self) {
        match &mut self.next {
            Some(next) => next.chain(map),
            None => self.next = Some(Box::new(map)),
        }
    }

    /// `mapLine()`: whether the line was deleted, its offset, and the line.
    pub(crate) fn map_line(&self, mut line: i64, is_end: bool) -> (bool, Option<i64>, i64) {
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
    pub(crate) fn inverse(&self) -> Self {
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

/// The maps of `pairs`, as `loadMaps()` finds them: PHP's cached maps
/// when the cache holds every one; otherwise every map built again as
/// `buildMaps()` builds it (PHP rebuilds them all when one is missing) and
/// written to the cache as `setKeys()` writes it. A map of a changeset with
/// itself follows its hunks; one of two changesets with the same old file is
/// empty; one of changesets with several hunks, or one not starting at the
/// first line, is never built (`None`, or the cached map: PHP doesn't
/// adjust the lines); the others follow the `diff` of the two old files
/// (`generateChangesetFromFileContent()`).
pub(crate) async fn load_maps<S: WebState>(
    state: &S,
    pairs: &[(i64, i64)],
) -> Result<HashMap<(i64, i64), Option<LineMap>>, PageError> {
    let cached = load_cached_maps(state, pairs).await?;
    if pairs.iter().all(|pair| cached.contains_key(pair)) {
        return Ok(pairs
            .iter()
            .map(|pair| (*pair, cached.get(pair).cloned()))
            .collect());
    }
    let mut ids: Vec<i64> = pairs.iter().flat_map(|(u, v)| [*u, *v]).collect();
    ids.sort_unstable();
    ids.dedup();
    let changesets = phab_diff::storage::load_changesets_by_id(state.database(), &ids)
        .await
        .map_err(super::internal)?;
    let wanted = pairs.to_vec();
    let command = crate::revision::diff_command();
    let built = tokio::task::spawn_blocking(move || {
        let mut built: Vec<((i64, i64), OrderedMap)> = Vec::new();
        for pair in wanted {
            if built.iter().any(|(done, _)| *done == pair) {
                continue;
            }
            let (u, v) = pair;
            let find = |id: i64| changesets.iter().find(|changeset| changeset.id == id);
            let (Some(u_set), Some(v_set)) = (find(u), find(v)) else {
                continue;
            };
            let v_hunks = (u != v).then_some(v_set.hunks.as_slice());
            if let Some(map) = build_map(&u_set.hunks, v_hunks, &command)? {
                built.push((pair, map));
            }
        }
        Ok::<_, PageError>(built)
    })
    .await
    .map_err(|_| PageError::Fallback("line maps whose diff fails"))??;
    store_maps(state, &built).await?;
    let mut maps: HashMap<(i64, i64), Option<LineMap>> = pairs
        .iter()
        .map(|pair| (*pair, cached.get(pair).cloned()))
        .collect();
    for (pair, map) in built {
        maps.insert(pair, Some(LineMap::new(map)));
    }
    Ok(maps)
}

/// `buildMaps()` for one pair: the map of a changeset with itself
/// (`v_hunks` `None`) follows its hunks; that of two changesets with the
/// same old file is empty; changesets with several hunks, or one not
/// starting at the first line, have none; the others follow the `diff` of
/// the two old files (`generateChangesetFromFileContent()`). Runs a process
/// and waits for it: call it from a blocking task.
fn build_map(
    u_hunks: &[phab_diff::Hunk],
    v_hunks: Option<&[phab_diff::Hunk]>,
    command: &phab_diff::realign::DiffCommand,
) -> Result<Option<OrderedMap>, PageError> {
    let Some(v_hunks) = v_hunks else {
        return Ok(Some(map_from_hunks(u_hunks)));
    };
    let old_file = |hunks: &[phab_diff::Hunk]| -> String {
        hunks.iter().map(phab_diff::Hunk::make_old_file).collect()
    };
    let (u_old, v_old) = (old_file(u_hunks), old_file(v_hunks));
    if u_old == v_old {
        return Ok(Some(OrderedMap::default()));
    }
    if php_numeric(&u_old) && php_numeric(&v_old) {
        // `$u_old == $v_old` compares numeric strings as numbers.
        return Err(PageError::Fallback("line maps of numeric files"));
    }
    let starts_at_one = |hunks: &[phab_diff::Hunk]| matches!(hunks, [hunk] if hunk.old_offset == 1 && hunk.new_offset == 1);
    if !starts_at_one(u_hunks) || !starts_at_one(v_hunks) {
        return Ok(None);
    }
    let hunks = phab_diff::realign::changeset_hunks(&u_old, &v_old, command)
        .map_err(|_| PageError::Fallback("line maps whose diff fails"))?;
    Ok(Some(map_from_hunks(&hunks)))
}

/// `DifferentialLineAdjustmentMap::newFromHunks()`: each old line to the
/// new lines it became, the hunks in the order of their old offsets.
pub(crate) fn map_from_hunks(hunks: &[phab_diff::Hunk]) -> OrderedMap {
    let mut sorted: Vec<&phab_diff::Hunk> = hunks.iter().collect();
    sorted.sort_by_key(|hunk| hunk.old_offset);
    let mut map = OrderedMap::default();
    let (mut o, mut n) = (0, 0);
    for hunk in sorted {
        // The lines between disjoint hunks, where nothing changed.
        while o < hunk.old_offset - 1 {
            o += 1;
            n += 1;
            map.entry(o).push(n);
        }
        // `getStructuredLines()`: the type is the first character.
        for line in hunk.split_lines() {
            match line.as_bytes().first() {
                Some(b'-') => {
                    o += 1;
                    *map.entry(o) = Vec::new();
                }
                Some(b'+') => {
                    n += 1;
                    map.entry(o).push(n);
                }
                Some(b' ') => {
                    o += 1;
                    n += 1;
                    map.entry(o).push(n);
                }
                _ => {}
            }
        }
    }
    // `reduceMapRanges()`.
    for (_, values) in &mut map.entries {
        if values.len() > 2 {
            *values = vec![values[0], values[values.len() - 1]];
        }
    }
    map
}

/// PHP's `is_numeric()` of a string, broadly: whitespace, a sign, digits
/// with a point or an exponent. Two such strings compare as numbers with
/// `==`.
fn php_numeric(text: &str) -> bool {
    let trimmed = text.trim_matches([' ', '\t', '\n', '\r', '\x0B', '\x0C']);
    trimmed
        .trim_start_matches(['+', '-'])
        .starts_with(|c: char| c.is_ascii_digit() || c == '.')
        && trimmed.parse::<f64>().is_ok()
}

/// `setKeys()` of the maps `loadMaps()` built: their `json_encode()`,
/// deflated when that halves them (`maybeDeflateData()`), without an
/// expiry. Nothing is written in read-only mode.
async fn store_maps<S: WebState>(
    state: &S,
    built: &[((i64, i64), OrderedMap)],
) -> Result<(), PageError> {
    if built.is_empty() || state.config().is_read_only() {
        return Ok(());
    }
    let database = state.database();
    for chunk in built.chunks(100) {
        let sql = format!(
            "INSERT INTO {} (cacheKeyHash, cacheKey, cacheFormat, cacheData, cacheCreated, \
             cacheExpires) VALUES {} ON DUPLICATE KEY UPDATE cacheKey = VALUES(cacheKey), \
             cacheFormat = VALUES(cacheFormat), cacheData = VALUES(cacheData), \
             cacheCreated = VALUES(cacheCreated), cacheExpires = VALUES(cacheExpires)",
            database.table("cache", "cache_general"),
            vec!["(?, ?, ?, ?, ?, NULL)"; chunk.len()].join(", ")
        );
        let rows: Vec<(String, &str, Vec<u8>)> = chunk
            .iter()
            .map(|((u, v), map)| {
                let value = map.to_json().into_bytes();
                let (format, data) = match phab_diff::deflate::maybe_deflate(&value) {
                    Some(deflated) => ("deflate", deflated),
                    None => ("raw", value),
                };
                (format!("diffadjust.v1({u},{v})"), format, data)
            })
            .collect();
        // Two pages building the same maps at once can deadlock on the
        // rows: the write is the same either way, so it is tried again.
        let mut attempts = 0;
        loop {
            let mut query = phab_db::sqlx::query(&sql);
            for (key, format, data) in &rows {
                query = query
                    .bind(phab_core::hash::digest_for_index(key.as_bytes()))
                    .bind(key)
                    .bind(*format)
                    .bind(data)
                    .bind(state.now());
            }
            match query.execute(database.pool()).await {
                Ok(_) => break,
                Err(phab_db::sqlx::Error::Database(error))
                    if attempts < 3 && error.code().as_deref() == Some("40001") =>
                {
                    attempts += 1;
                }
                Err(error) => return Err(DbError::from(error).into()),
            }
        }
    }
    Ok(())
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

    fn hunk(old_offset: i64, new_offset: i64, changes: &str) -> phab_diff::Hunk {
        phab_diff::Hunk {
            old_offset,
            old_len: 0,
            new_offset,
            new_len: 0,
            changes: changes.to_owned(),
        }
    }

    #[test]
    fn maps_follow_hunks_like_new_from_hunks() {
        // Line 2 deleted, two lines added after line 3, then a later hunk.
        let hunks = [
            hunk(8, 9, " h\n-i\n+I\n"),
            hunk(
                1,
                1,
                " a\n-b\n c\n+x\n+y\n+z\n d\n\\ No newline at end of file\n",
            ),
        ];
        let map = map_from_hunks(&hunks);
        assert_eq!(
            map.entries,
            vec![
                (1, vec![1]),
                (2, vec![]),
                (3, vec![2, 5]),
                (4, vec![6]),
                (5, vec![7]),
                (6, vec![8]),
                (7, vec![9]),
                (8, vec![10]),
                (9, vec![11]),
            ]
        );
        assert_eq!(
            map.to_json(),
            r#"{"1":[1],"2":[],"3":[2,5],"4":[6],"5":[7],"6":[8],"7":[9],"8":[10],"9":[11]}"#
        );
        // Lines added before the first line: key 0, a JSON list.
        let map = map_from_hunks(&[hunk(1, 1, "+a\n b\n")]);
        assert_eq!(map.to_json(), "[[1],[2]]");
        assert_eq!(OrderedMap::default().to_json(), "[]");
        let decoded = OrderedMap::from_json(&serde_json::from_str(&map.to_json()).unwrap());
        assert_eq!(decoded, Some(map));
    }

    #[test]
    fn maps_are_built_like_build_maps() {
        let command = phab_diff::realign::DiffCommand::default();
        let u = [hunk(1, 1, " a\n-b\n+B\n c\n")];
        let v = [hunk(1, 1, " a\n x\n b\n-c\n")];
        // A changeset with itself follows its hunks.
        assert_eq!(
            build_map(&u, None, &command).unwrap().unwrap().to_json(),
            r#"{"1":[1],"2":[2],"3":[3]}"#
        );
        // The same old file: empty.
        assert_eq!(
            build_map(&u, Some(&u), &command).unwrap(),
            Some(OrderedMap::default())
        );
        // Old files `a b c` and `a x b c`: a line was inserted after `a`.
        assert_eq!(
            build_map(&u, Some(&v), &command)
                .unwrap()
                .unwrap()
                .to_json(),
            r#"{"1":[1,2],"2":[3],"3":[4]}"#
        );
        // Without the whole files, PHP builds no map.
        let partial = [hunk(5, 5, " a\n-b\n+c\n")];
        assert_eq!(build_map(&u, Some(&partial), &command).unwrap(), None);
    }

    #[test]
    fn numeric_files_are_recognized() {
        assert!(php_numeric("12\n"));
        assert!(php_numeric(" -1e3"));
        assert!(!php_numeric("abc\n"));
        assert!(!php_numeric("inf"));
        assert!(!php_numeric(""));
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
