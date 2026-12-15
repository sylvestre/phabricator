//! The revision page's "Commits" tab (`DifferentialLocalCommitsView`):
//! the `local:commits` property of the diff shown, as `arc` and
//! `moz-phab` (from Git, Mercurial and Jujutsu working copies) set it,
//! with the hashes of commits the viewer can see linked
//! (`DifferentialRevisionViewController`'s `$commits_for_links`).
//!
//! Values PHP would choke on (a list where a string is expected, a
//! missing key it indexes directly, a string where it formats a date)
//! are left to PHP (`421`).

use std::collections::HashMap;

use phab_app_differential::commit::{self, Commit};
use phab_core::php;
use phab_db::rows;
use phab_policy::Viewer;
use serde_json::Value;

use crate::error::PageError;
use crate::state::WebState;
use crate::time;

/// `PhutilUTF8StringTruncator` limit of the summaries.
const SUMMARY_GLYPHS: usize = 80;
/// `formatCommit()`: how much of a hash the table shows.
const HASH_BYTES: usize = 12;

/// A hash, linked to its commit if the viewer can see it
/// (`buildCommitLink()`).
pub(crate) struct CommitLink {
    pub(crate) label: String,
    pub(crate) uri: Option<String>,
}

/// A row of the table.
pub(crate) struct LocalCommit {
    pub(crate) commit: Option<CommitLink>,
    /// Shown when a commit of the diff has a tree.
    pub(crate) tree: Option<CommitLink>,
    /// Shown when a commit of the diff has a local hash (`hg`'s).
    pub(crate) local: Option<CommitLink>,
    pub(crate) parents: Vec<CommitLink>,
    pub(crate) author: String,
    /// The summary, truncated.
    pub(crate) summary: String,
    /// The whole message, when it says more than the summary
    /// (`AphrontMoreView::setMore()`).
    pub(crate) message: Option<String>,
    pub(crate) date: Option<String>,
    /// The epoch of the date, which the Phabricator style formats with the
    /// viewer's settings (`phabricator_datetime()`).
    pub(crate) epoch: Option<i64>,
}

/// The table: its optional columns and its rows.
#[derive(Default)]
pub(crate) struct LocalCommits {
    pub(crate) has_tree: bool,
    pub(crate) has_local: bool,
    pub(crate) rows: Vec<LocalCommit>,
}

const UNSUPPORTED: PageError =
    PageError::Fallback("local commits PHP would not render (values of other types)");

/// The `local:commits` property of the diff with this ID, if it has one,
/// as `DifferentialDiffProperty` decodes it (`null` when it isn't JSON).
async fn load_property<S: WebState>(state: &S, diff_id: i64) -> Result<Option<Value>, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT data FROM {} WHERE diffID = ? AND name = ?",
        database.table("differential", "differential_diffproperty")
    );
    let internal = |error: phab_db::DbError| PageError::Internal(Box::new(error));
    let row = phab_db::sqlx::query(&sql)
        .bind(diff_id)
        .bind("local:commits")
        .fetch_optional(database.pool())
        .await
        .map_err(|error| internal(error.into()))?;
    row.map(|row| {
        Ok(rows::opt_text(&row, "data")
            .map_err(internal)?
            .and_then(|data| serde_json::from_str(&data).ok())
            .unwrap_or(Value::Null))
    })
    .transpose()
}

/// The base revisions of the revision's diffs (`$commit_hashes`).
async fn base_revisions<S: WebState>(
    state: &S,
    revision_id: i64,
) -> Result<Vec<String>, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT sourceControlBaseRevision FROM {} WHERE revisionID = ? ORDER BY id",
        database.table("differential", "differential_diff")
    );
    let internal = |error: phab_db::DbError| PageError::Internal(Box::new(error));
    phab_db::sqlx::query(&sql)
        .bind(revision_id)
        .fetch_all(database.pool())
        .await
        .map_err(|error| internal(error.into()))?
        .iter()
        .filter_map(|row| rows::opt_text(row, "sourceControlBaseRevision").transpose())
        .collect::<Result<_, _>>()
        .map_err(internal)
}

/// The entries of the property, which PHP iterates over: arrays and
/// objects (a JSON list's entries have no string keys).
fn entries(value: &Value) -> Result<Vec<&Value>, PageError> {
    match value {
        Value::Object(map) => Ok(map.values().collect()),
        Value::Array(list) => Ok(list.iter().collect()),
        // `foreach` over a scalar warns, which PHP turns into an error.
        _ => Err(UNSUPPORTED),
    }
}

/// `idx($commit, $key)`; a commit which isn't an array is a `TypeError`.
fn idx<'a>(commit: &'a Value, key: &str) -> Result<&'a Value, PageError> {
    match commit {
        Value::Object(map) => Ok(map.get(key).unwrap_or(&Value::Null)),
        Value::Array(_) => Ok(&Value::Null),
        _ => Err(UNSUPPORTED),
    }
}

/// `$commit[$key]`: a missing key warns.
fn index<'a>(commit: &'a Value, key: &str) -> Result<&'a Value, PageError> {
    match commit {
        Value::Object(map) => map.get(key).ok_or(UNSUPPORTED),
        _ => Err(UNSUPPORTED),
    }
}

/// The text of a hash as `substr()` and the array keys see it: strings,
/// integers, and `null` (a deprecation, which PHP only logs, giving "").
fn hash_text(value: &Value) -> Result<String, PageError> {
    match value {
        Value::Null => Ok(String::new()),
        Value::String(text) => Ok(text.clone()),
        Value::Number(number) if number.is_i64() || number.is_u64() => Ok(number.to_string()),
        _ => Err(UNSUPPORTED),
    }
}

/// `buildCommitLink()`.
fn link(value: &Value, commits: &HashMap<String, Commit>) -> Result<CommitLink, PageError> {
    let hash = hash_text(value)?;
    let label = match hash.get(..HASH_BYTES.min(hash.len())) {
        Some(label) => label.to_owned(),
        // `substr()` would cut a character.
        None => return Err(UNSUPPORTED),
    };
    Ok(CommitLink {
        label,
        uri: commits.get(&hash).map(Commit::uri),
    })
}

/// A cell PHP prints as text (`AphrontTableView`): strings, integers and
/// nothing.
fn cell_text(value: &Value) -> Result<String, PageError> {
    match value {
        Value::Null | Value::Bool(false) => Ok(String::new()),
        Value::String(text) => Ok(text.clone()),
        Value::Number(number) if number.is_i64() || number.is_u64() => Ok(number.to_string()),
        _ => Err(UNSUPPORTED),
    }
}

/// `phutil_string_cast()`; floats print as PHP prints them, which is
/// left to PHP.
fn string_cast(value: &Value) -> Result<String, PageError> {
    match value {
        Value::Null | Value::Bool(_) | Value::String(_) => Ok(php::string_cast(value).into_owned()),
        Value::Number(number) if number.is_i64() || number.is_u64() => Ok(number.to_string()),
        _ => Err(UNSUPPORTED),
    }
}

/// `trim()`, whose characters are " \t\n\r\0\x0B".
fn trim(text: &str) -> &str {
    text.trim_matches([' ', '\t', '\n', '\r', '\0', '\x0B'])
}

/// `$a != $b` between two strings: numeric strings compare as numbers,
/// which is left to PHP when the texts differ.
fn strings_differ(a: &str, b: &str) -> Result<bool, PageError> {
    if a == b {
        return Ok(false);
    }
    let numeric = |text: &str| !text.is_empty() && text.trim_start().parse::<f64>().is_ok();
    if numeric(a) && numeric(b) {
        return Err(UNSUPPORTED);
    }
    Ok(true)
}

/// `nonempty($a, $b)`: the first truthy value, or the last one.
fn nonempty<'a>(first: &'a Value, second: &'a Value) -> &'a Value {
    if php::is_truthy(first) { first } else { second }
}

/// The epoch `phabricator_datetime()` formats: numbers (floats are
/// truncated, which PHP only deprecates) and strings of digits.
fn epoch(value: &Value) -> Result<i64, PageError> {
    match value {
        Value::Number(number) => match (number.as_i64(), number.as_f64()) {
            (Some(epoch), _) => Ok(epoch),
            // In range, so the cast only drops the fraction.
            #[allow(clippy::cast_possible_truncation)]
            (None, Some(float)) if float.abs() < 1e15 => Ok(float as i64),
            _ => Err(UNSUPPORTED),
        },
        Value::String(text) if !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()) => {
            text.parse().map_err(|_| UNSUPPORTED)
        }
        _ => Err(UNSUPPORTED),
    }
}

/// `$commit_hashes`: the base revisions, and the trees and local hashes
/// of the local commits, which are truthy.
fn hashes_for_links(bases: Vec<String>, local: &[&Value]) -> Result<Vec<String>, PageError> {
    let mut hashes: Vec<String> = bases;
    for commit in local {
        for key in ["tree", "local"] {
            let value = idx(commit, key)?;
            if php::is_truthy(value) {
                hashes.push(match value {
                    Value::String(text) => text.clone(),
                    _ => return Err(UNSUPPORTED),
                });
            }
        }
    }
    hashes.retain(|hash| php::is_truthy_str(hash));
    let mut seen = std::collections::HashSet::new();
    hashes.retain(|hash| seen.insert(hash.clone()));
    Ok(hashes)
}

/// The rows of `render()`.
fn rows(local: &[&Value], commits: &HashMap<String, Commit>) -> Result<LocalCommits, PageError> {
    let mut table = LocalCommits::default();
    for commit in local {
        table.has_tree |= php::is_truthy(idx(commit, "tree")?);
        table.has_local |= php::is_truthy(idx(commit, "local")?);
    }
    for commit in local {
        let hash = idx(commit, "commit")?;
        let rev = idx(commit, "rev")?;
        let commit_link = if php::is_truthy(hash) {
            Some(link(hash, commits)?)
        } else if !rev.is_null() {
            Some(link(rev, commits)?)
        } else {
            None
        };
        let tree = if table.has_tree {
            Some(link(index(commit, "tree")?, commits)?)
        } else {
            None
        };
        let local_link = if table.has_local {
            Some(link(index(commit, "local")?, commits)?)
        } else {
            None
        };
        let parents = match commit {
            Value::Object(map) if map.contains_key("parents") => match &map["parents"] {
                Value::Object(parents) => parents.values().collect(),
                Value::Array(parents) => parents.iter().collect(),
                _ => return Err(UNSUPPORTED),
            },
            _ => Vec::new(),
        };
        let parents = parents
            .into_iter()
            .map(|parent| match parent {
                Value::Object(_) | Value::Array(_) => link(idx(parent, "rev")?, commits),
                parent => link(parent, commits),
            })
            .collect::<Result<Vec<_>, _>>()?;
        let author = cell_text(nonempty(idx(commit, "user")?, idx(commit, "author")?))?;
        let message = idx(commit, "message")?;
        let summary = string_cast(idx(commit, "summary")?)?;
        let summary = phab_core::text::truncate(&summary, None, Some(SUMMARY_GLYPHS));
        let more = if php::is_truthy(message) {
            let text = match message {
                Value::String(text) => text.clone(),
                Value::Number(number) if number.is_i64() => number.to_string(),
                Value::Bool(true) => "1".to_owned(),
                _ => return Err(UNSUPPORTED),
            };
            strings_differ(trim(&summary), trim(&text))?.then_some(text)
        } else {
            None
        };
        let date = nonempty(idx(commit, "date")?, idx(commit, "time")?);
        let epoch = if php::is_truthy(date) {
            Some(epoch(date)?)
        } else {
            None
        };
        let date = epoch.map(time::format_utc);
        table.rows.push(LocalCommit {
            commit: commit_link,
            tree,
            local: local_link,
            parents,
            author,
            summary,
            message: more,
            date,
            epoch,
        });
    }
    Ok(table)
}

/// The "Commits" tab of the revision with this ID showing the diff with
/// this ID; `None` when the diff has no local commits (PHP's empty tab).
pub(crate) async fn load<S: WebState>(
    state: &S,
    viewer: &Viewer,
    revision_id: i64,
    diff_id: i64,
) -> Result<Option<LocalCommits>, PageError> {
    // The controller iterates over `idx($props, 'local:commits', array())`
    // before the view checks it is truthy: a property of `null` warns.
    let Some(property) = load_property(state, diff_id).await? else {
        return Ok(None);
    };
    let local = entries(&property)?;
    let hashes = hashes_for_links(base_revisions(state, revision_id).await?, &local)?;
    let commits: HashMap<String, Commit> = if hashes.is_empty() {
        HashMap::new()
    } else {
        commit::load_visible_matching(
            state.database(),
            state.config(),
            viewer,
            &hashes,
            state.now(),
        )
        .await
        .map_err(|error| PageError::Internal(Box::new(error)))?
        .into_iter()
        .map(|commit| (commit.identifier.clone(), commit))
        .collect()
    };
    if !php::is_truthy(&property) {
        return Ok(None);
    }
    rows(&local, &commits).map(Some)
}

/// Fabrique-only, not in PHP's interface: what created the diff, from
/// its `creationMethod`, so that reviewers see which tool and working
/// copy (Git, Mercurial, Jujutsu) a revision comes from. moz-phab writes
/// `moz-phab-<vcs>`, then `-cinnabar`, `-uplift` and `-lando` when they
/// apply (`build_creation_method()`); other values are shown as they are.
fn describe_creation_method(method: &str) -> Option<String> {
    if method.is_empty() {
        return None;
    }
    let Some(rest) = method.strip_prefix("moz-phab-") else {
        return Some(method.to_owned());
    };
    let mut parts = rest.split('-');
    let working_copy = match parts.next() {
        Some("git") => "Git",
        Some("hg") => "Mercurial",
        Some("jj") => "Jujutsu",
        _ => return Some(method.to_owned()),
    };
    let mut notes = Vec::new();
    for part in parts {
        notes.push(match part {
            "cinnabar" => "through git-cinnabar",
            "uplift" => "an uplift",
            "lando" => "by Lando",
            _ => return Some(method.to_owned()),
        });
    }
    let text = format!("moz-phab, from a {working_copy} working copy");
    if notes.is_empty() {
        return Some(text);
    }
    Some(format!("{text} ({})", notes.join(", ")))
}

/// Fabrique-only: "Submitted with" of the diff with this ID
/// ([`describe_creation_method()`]).
pub(crate) async fn submitted_with<S: WebState>(
    state: &S,
    diff_id: i64,
) -> Result<Option<String>, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT creationMethod FROM {} WHERE id = ?",
        database.table("differential", "differential_diff")
    );
    let internal = |error: phab_db::DbError| PageError::Internal(Box::new(error));
    let row = phab_db::sqlx::query(&sql)
        .bind(diff_id)
        .fetch_optional(database.pool())
        .await
        .map_err(|error| internal(error.into()))?;
    Ok(match row {
        Some(row) => rows::opt_text(&row, "creationMethod")
            .map_err(internal)?
            .and_then(|method| describe_creation_method(&method)),
        None => None,
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn describes_what_created_the_diff() {
        let describe = describe_creation_method;
        assert_eq!(
            describe("moz-phab-jj").as_deref(),
            Some("moz-phab, from a Jujutsu working copy")
        );
        assert_eq!(
            describe("moz-phab-jj-cinnabar-lando").as_deref(),
            Some("moz-phab, from a Jujutsu working copy (through git-cinnabar, by Lando)")
        );
        assert_eq!(
            describe("moz-phab-git-uplift").as_deref(),
            Some("moz-phab, from a Git working copy (an uplift)")
        );
        assert_eq!(describe("arc").as_deref(), Some("arc"));
        assert_eq!(describe("moz-phab-svn").as_deref(), Some("moz-phab-svn"));
        assert_eq!(describe("moz-phab-jj-x").as_deref(), Some("moz-phab-jj-x"));
        assert_eq!(describe(""), None);
    }

    fn render(value: &Value) -> Result<LocalCommits, PageError> {
        rows(&entries(value)?, &HashMap::new())
    }

    /// What moz-phab sets from a colocated Jujutsu working copy
    /// (`jujutsu.py`): the hash of the commit before moz-phab described
    /// it, its 12-character parent, a float time.
    #[test]
    fn renders_what_moz_phab_sends_from_jujutsu() {
        let table = render(&json!({"76851d34c1bf52c94cf2c7c9793920519b18a747": {
            "author": "Alice", "authorEmail": "alice@example.com",
            "time": 1_795_176_000.0,
            "summary": "Bug 1002 - Fabrique contract change r?bob",
            "message": "Bug 1002 - Fabrique contract change r?bob\n\nSummary:\n\nDifferential Revision: http://phabricator.test/D51",
            "commit": "76851d34c1bf52c94cf2c7c9793920519b18a747",
            "parents": ["82d4bd3ec42e"],
            "tree": "f6f31791da268050c5fab86fb6e6cccd5d6430bd"}}))
        .unwrap();
        assert!(table.has_tree);
        assert!(!table.has_local);
        let row = &table.rows[0];
        assert_eq!(row.commit.as_ref().unwrap().label, "76851d34c1bf");
        assert_eq!(row.tree.as_ref().unwrap().label, "f6f31791da26");
        assert_eq!(row.parents[0].label, "82d4bd3ec42e");
        assert_eq!(row.author, "Alice");
        assert_eq!(row.summary, "Bug 1002 - Fabrique contract change r?bob");
        assert!(
            row.message
                .as_ref()
                .unwrap()
                .contains("Differential Revision")
        );
        assert_eq!(row.date.as_deref(), Some("2026-11-20 12:00 UTC"));
    }

    #[test]
    fn follows_php_for_missing_and_mercurial_values() {
        // `hg`: the revision number in `rev`, the parents as arrays.
        let table = render(&json!([{"rev": "abc", "parents": [{"rev": "def"}],
                                   "user": "Bob", "author": "ignored",
                                   "summary": "Same", "message": " Same\n"}]))
        .unwrap();
        let row = &table.rows[0];
        assert_eq!(row.commit.as_ref().unwrap().label, "abc");
        assert_eq!(row.parents[0].label, "def");
        assert_eq!(row.author, "Bob");
        assert_eq!(row.message, None);
        assert_eq!(row.date, None);
        // A summary longer than 80 glyphs is truncated.
        let long = "x".repeat(100);
        let table = render(&json!({"a": {"summary": long}})).unwrap();
        assert_eq!(table.rows[0].summary.chars().count(), 80);
        assert!(table.rows[0].commit.is_none());
    }

    #[test]
    fn leaves_what_php_chokes_on_to_php() {
        // A tree in one commit and not in another: an undefined index.
        assert!(render(&json!({"a": {"tree": "t"}, "b": {}})).is_err());
        assert!(render(&json!({"a": "not an array"})).is_err());
        assert!(render(&json!({"a": {"parents": "p"}})).is_err());
        assert!(render(&json!({"a": {"commit": ["x"]}})).is_err());
        assert!(render(&json!({"a": {"time": "yesterday"}})).is_err());
        assert!(render(&json!({"a": {"summary": 1.5}})).is_err());
        assert!(render(&json!({"a": {"summary": "10", "message": "1e1"}})).is_err());
        assert!(entries(&json!("x")).is_err());
    }
}
