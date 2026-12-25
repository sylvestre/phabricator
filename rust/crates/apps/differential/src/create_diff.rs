//! `differential.creatediff` (`DifferentialCreateDiffConduitAPIMethod`):
//! a diff from arcanist's change dictionaries, as `arc` and `moz-phab`
//! send them.
//!
//! Ported: every parameter, for Git, Mercurial and Subversion working
//! copies (the system is only stored), with Mozilla's
//! `properties` (Bug 2074873): diff properties saved with the diff, their
//! values as given, as `differential.setdiffproperty` would save them.
//! Left to PHP: form-encoded calls, change dictionaries missing keys or
//! with values of types PHP would convert or reject, unknown version
//! control systems, base commits named with a repository's monogram
//! when PHP guesses the repository of a diff without one, property values
//! with floats, property names MySQL compares as the same, and what
//! [`crate::diff_editor`] leaves to PHP.

use phab_conduit::{ApiRequest, Application, Method, MethodError, MethodFuture};
use phab_core::php;
use phab_diff::arcanist::{RawChange, RawHunk};
use serde_json::{Map, Value, json};

use crate::diff_editor::{self, DiffFields, PlannedDiff};

const ERR_NO_CONTENT: &str = "ERR-NO-CONTENT";
const ERR_NO_SOURCE_PATH: &str = "ERR-USAGE-NO-SOURCE-PATH";
const ERR_INVALID_PROPERTIES: &str = "ERR-INVALID-PROPERTIES";

/// `getColumnMaximumByteLength('name')` of `differential_diffproperty`
/// (`text128`).
const PROPERTY_NAME_BYTES: usize = 128;

fn conduit_error(code: &str) -> MethodError {
    MethodError::Conduit {
        code: code.to_owned(),
        info: None,
    }
}

fn unsupported(what: &'static str) -> MethodError {
    MethodError::Unsupported(what)
}

/// A key of an arcanist dictionary, which PHP reads without checking it
/// exists (a missing one raises a warning, which is an exception).
fn key<'a>(dict: &'a Map<String, Value>, name: &str) -> Result<&'a Value, MethodError> {
    dict.get(name)
        .ok_or(unsupported("change dictionaries missing keys"))
}

/// The entries of a PHP array decoded from JSON, which `foreach` walks.
fn entries(value: &Value) -> Result<Vec<&Value>, MethodError> {
    match value {
        Value::Array(items) => Ok(items.iter().collect()),
        Value::Object(map) => Ok(map.values().collect()),
        _ => Err(unsupported("change dictionaries which are not arrays")),
    }
}

fn dictionary(value: &Value) -> Result<&Map<String, Value>, MethodError> {
    match value {
        Value::Object(map) => Ok(map),
        _ => Err(unsupported("change dictionaries which are not maps")),
    }
}

/// An integer of a hunk or change, as the `uint32` column stores it.
fn integer(value: &Value) -> Result<i64, MethodError> {
    value
        .as_u64()
        .and_then(|number| u32::try_from(number).ok())
        .map(i64::from)
        .ok_or(unsupported("change values which are not 32-bit integers"))
}

/// `addLines` or `delLines`, which PHP adds to an integer.
fn line_count(value: &Value) -> Result<i64, MethodError> {
    match value {
        Value::Null => Ok(0),
        other => integer(other),
    }
}

/// A path: a string, or null.
fn path(value: &Value) -> Result<Option<String>, MethodError> {
    match value {
        Value::Null => Ok(None),
        Value::String(path) => Ok(Some(path.clone())),
        _ => Err(unsupported("paths which are not strings")),
    }
}

/// `nonempty($value, array())`.
fn nonempty(value: &Value) -> Value {
    if php::is_truthy(value) {
        value.clone()
    } else {
        Value::Array(Vec::new())
    }
}

/// The keys `ArcanistDiffHunk::newFromDictionary()` reads, in order.
const HUNK_KEYS: [&str; 9] = [
    "oldOffset",
    "newOffset",
    "oldLength",
    "newLength",
    "addLines",
    "delLines",
    "isMissingOldNewline",
    "isMissingNewNewline",
    "corpus",
];

/// The keys `ArcanistDiffChange::newFromDictionary()` reads after the
/// hunks, in order.
const CHANGE_KEYS: [&str; 9] = [
    "metadata",
    "oldPath",
    "currentPath",
    "awayPaths",
    "oldProperties",
    "newProperties",
    "type",
    "fileType",
    "commitHash",
];

/// The warning PHP raises (as an exception) for the first key
/// `newFromDictionary()` reads which a change or hunk lacks, in the order
/// it reads them, before any value is checked. Changes and hunks which
/// aren't arrays are left to PHP (its `TypeError` and `foreach()`
/// warnings).
fn missing_keys(change_data: &Value) -> Result<(), MethodError> {
    let missing = |name: &str| {
        Err(phab_conduit::pager::core_error(format!(
            "Undefined array key \"{name}\""
        )))
    };
    for change in entries(change_data)? {
        let change = dictionary(change)?;
        let Some(hunks) = change.get("hunks") else {
            return missing("hunks");
        };
        for hunk in entries(hunks)? {
            let hunk = dictionary(hunk)?;
            if let Some(name) = HUNK_KEYS.iter().find(|name| !hunk.contains_key(**name)) {
                return missing(name);
            }
        }
        if let Some(name) = CHANGE_KEYS.iter().find(|name| !change.contains_key(**name)) {
            return missing(name);
        }
    }
    Ok(())
}

/// `ArcanistDiffHunk::newFromDictionary()`.
fn hunk(value: &Value) -> Result<RawHunk, MethodError> {
    let dict = dictionary(value)?;
    for name in ["isMissingOldNewline", "isMissingNewNewline"] {
        key(dict, name)?;
    }
    let Value::String(corpus) = key(dict, "corpus")? else {
        return Err(unsupported("hunks whose corpus is not a string"));
    };
    Ok(RawHunk {
        old_offset: integer(key(dict, "oldOffset")?)?,
        old_length: integer(key(dict, "oldLength")?)?,
        new_offset: integer(key(dict, "newOffset")?)?,
        new_length: integer(key(dict, "newLength")?)?,
        add_lines: line_count(key(dict, "addLines")?)?,
        del_lines: line_count(key(dict, "delLines")?)?,
        corpus: corpus.clone(),
        ..RawHunk::default()
    })
}

/// `ArcanistDiffChange::newFromDictionary()`.
fn change(value: &Value) -> Result<RawChange, MethodError> {
    let dict = dictionary(value)?;
    let hunks = entries(key(dict, "hunks")?)?
        .into_iter()
        .map(hunk)
        .collect::<Result<Vec<_>, _>>()?;
    key(dict, "commitHash")?;
    let metadata = match key(dict, "metadata")? {
        Value::Null => None,
        Value::Object(map) => Some(map.clone()),
        Value::Array(list) => Some(
            list.iter()
                .enumerate()
                .map(|(index, value)| (index.to_string(), value.clone()))
                .collect(),
        ),
        _ => return Err(unsupported("metadata which is not an array")),
    };
    Ok(RawChange {
        metadata,
        old_path: path(key(dict, "oldPath")?)?,
        current_path: path(key(dict, "currentPath")?)?,
        away_paths: nonempty(key(dict, "awayPaths")?),
        old_properties: nonempty(key(dict, "oldProperties")?),
        new_properties: nonempty(key(dict, "newProperties")?),
        change_type: integer(key(dict, "type")?)?,
        file_type: integer(key(dict, "fileType")?)?,
        hunks,
    })
}

/// `lintStatus` or `unitStatus`: `switch` compares loosely, so only
/// strings are ported.
fn status(request: &ApiRequest<'_>, key: &str) -> Result<i64, MethodError> {
    match request.value(key) {
        None | Some(Value::Null) => Ok(0),
        Some(Value::String(status)) => Ok(match status.as_str() {
            "skip" => diff_editor::STATUS_SKIP,
            "okay" => 1,
            "warn" => 2,
            "fail" => 3,
            _ => 0,
        }),
        Some(_) => Err(unsupported("statuses which are not strings")),
    }
}

/// `sourcePath`, which PHP truncates to its column (left to PHP here).
fn source_path(request: &ApiRequest<'_>) -> Result<String, MethodError> {
    match request.value("sourcePath") {
        None | Some(Value::Null) => Err(conduit_error(ERR_NO_SOURCE_PATH)),
        Some(Value::String(path)) if path.is_empty() => Err(conduit_error(ERR_NO_SOURCE_PATH)),
        Some(Value::String(path)) if path.len() <= 255 => Ok(path.clone()),
        Some(Value::String(_)) => Err(unsupported("source paths PHP truncates")),
        Some(_) => Err(unsupported("source paths which are not strings")),
    }
}

/// The repository, as the request gives it and the query finds it.
async fn repository(
    request: &ApiRequest<'_>,
) -> Result<(Option<String>, Option<String>), MethodError> {
    let uuid = diff_editor::text_value(request.value("repositoryUUID"))?;
    let phid = match request.value("repositoryPHID") {
        None | Some(Value::Null) => None,
        Some(Value::String(phid)) => Some(phid.clone()),
        Some(_) => return Err(unsupported("repository PHIDs which are not strings")),
    };
    if let Some(given) = phid.as_deref().filter(|phid| php::is_truthy_str(phid))
        && let Some((phid, uuid)) = diff_editor::repository(request, given).await?
    {
        return Ok((Some(phid), uuid));
    }
    Ok((phid, uuid))
}

/// Whether a key of a decoded JSON object is an integer key of a PHP
/// array: the decimal form of an integer, which PHP stores as one.
fn is_integer_key(key: &str) -> Option<i64> {
    let value: i64 = key.parse().ok()?;
    (value.to_string() == key).then_some(value)
}

/// `properties`: a map (a PHP array which isn't a non-empty list) of names
/// of 1 to 128 bytes to values, or `ERR-INVALID-PROPERTIES`. The names and
/// the values as Lisk stores them.
fn properties(request: &ApiRequest<'_>) -> Result<Vec<(String, String)>, MethodError> {
    let invalid = || conduit_error(ERR_INVALID_PROPERTIES);
    let map = match request.value("properties") {
        // `coalesce(idx(...), array())`: an explicit null is the default.
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(items)) if items.is_empty() => return Ok(Vec::new()),
        Some(Value::Object(map)) => map,
        Some(_) => return Err(invalid()),
    };
    // phutil_is_natural_list(): keys 0, 1, ... in order.
    let natural = map
        .keys()
        .enumerate()
        .all(|(index, key)| is_integer_key(key) == i64::try_from(index).ok());
    if !map.is_empty() && natural {
        return Err(invalid());
    }
    if map
        .keys()
        .any(|name| name.is_empty() || name.len() > PROPERTY_NAME_BYTES)
    {
        return Err(invalid());
    }
    // The unique key on the name pads with spaces: PHP's second save of
    // such a name fails after the diff is created.
    let mut padded: Vec<&str> = map.keys().map(|name| name.trim_end_matches(' ')).collect();
    padded.sort_unstable();
    if padded.windows(2).any(|pair| pair[0] == pair[1]) {
        return Err(unsupported("property names MySQL compares as the same"));
    }
    map.iter()
        .map(|(name, data)| Ok((name.clone(), diff_editor::encode(data)?)))
        .collect()
}

/// The `TYPE_DIFF_CREATE` dictionary, after the steps of `execute()`
/// which precede it.
/// The diff's fields, and its repository PHID as the transaction gives it
/// (before `applyFinalEffects()` looks one up), which Herald reads.
async fn fields(
    request: &ApiRequest<'_>,
    actor: String,
) -> Result<(DiffFields, Option<String>), MethodError> {
    let (repository_phid, repository_uuid) = repository(request).await?;
    let lint_status = status(request, "lintStatus")?;
    let unit_status = status(request, "unitStatus")?;
    let source_path = source_path(request)?;
    let source_control_system = diff_editor::text_value(request.value("sourceControlSystem"))?;
    // The system is only stored: the changesets don't depend on it, and
    // the repository lookup reads Git and Mercurial base commits alike.
    if source_control_system
        .as_deref()
        .is_some_and(|system| !matches!(system, "git" | "hg" | "svn"))
    {
        return Err(unsupported("version control systems other than Git"));
    }
    let text = |key| diff_editor::text_value(request.value(key));
    let fields = DiffFields {
        source_path: Some(source_path),
        source_machine: text("sourceMachine")?,
        branch: text("branch")?,
        creation_method: text("creationMethod")?,
        author_phid: actor,
        bookmark: text("bookmark")?,
        repository_phid,
        repository_uuid,
        source_control_system,
        source_control_path: text("sourceControlPath")?,
        source_control_base_revision: text("sourceControlBaseRevision")?,
        lint_status,
        unit_status,
    };
    let longer = |value: &Option<String>| value.as_ref().is_some_and(|value| value.len() > 64);
    if longer(&fields.repository_phid) || longer(&fields.repository_uuid) {
        return Err(unsupported("values longer than their column"));
    }
    // applyFinalEffects(): without a repository, PHP looks one up by its
    // UUID, then by the base commit, and saves the diff with it. The
    // diff's row is the same as if it was given (the transaction's value
    // has the fields as sent, and Herald ran before, during validation).
    let truthy = |value: &Option<String>| value.as_deref().is_some_and(php::is_truthy_str);
    let given = fields.repository_phid.clone();
    let mut fields = fields;
    if !truthy(&fields.repository_phid)
        && let Some((phid, uuid)) = lookup_repository(request, &fields).await?
    {
        fields.repository_phid = Some(phid);
        fields.repository_uuid = uuid;
    }
    Ok((fields, given))
}

/// `DifferentialRepositoryLookup::lookupRepository()`: the newest
/// repository the viewer sees with the diff's UUID, else, for Git and
/// Mercurial, the repository of the visible commits its base commit names
/// when they are all in one (`DiffusionCommitQuery::withIdentifiers()`: a
/// bare hash of 7 characters or more, the prefix of a full hash). Its PHID
/// and UUID. Qualified identifiers (`rX...`) are left to PHP.
async fn lookup_repository(
    request: &ApiRequest<'_>,
    fields: &DiffFields,
) -> Result<Option<(String, Option<String>)>, MethodError> {
    let database = &request.context.database;
    let table = database.table("repository", "repository");
    let visible = |ids: Vec<i64>| async move {
        let found = crate::repository::load_by_ids(database, &ids).await?;
        crate::repository::visible(
            database,
            &request.context.config,
            &request.viewer,
            found,
            request.now,
        )
        .await
        .map_err(MethodError::internal)
    };
    let uuid_of = |id: i64| {
        let sql = format!("SELECT phid, uuid FROM {table} WHERE id = ?");
        async move {
            let (phid, uuid): (Vec<u8>, Option<Vec<u8>>) = phab_db::sqlx::query_as(&sql)
                .bind(id)
                .fetch_one(database.pool())
                .await?;
            let uuid = uuid.map(|uuid| String::from_utf8_lossy(&uuid).into_owned());
            Ok::<_, MethodError>((String::from_utf8_lossy(&phid).into_owned(), uuid))
        }
    };
    if let Some(uuid) = fields
        .repository_uuid
        .as_deref()
        .filter(|uuid| php::is_truthy_str(uuid))
    {
        let sql = format!("SELECT CAST(id AS SIGNED) FROM {table} WHERE uuid = ?");
        let ids: Vec<i64> = phab_db::sqlx::query_scalar(&sql)
            .bind(uuid)
            .fetch_all(database.pool())
            .await?;
        if let Some(newest) = visible(ids).await?.iter().map(|found| found.id).max() {
            return Ok(Some(uuid_of(newest).await?));
        }
    }
    if !matches!(fields.source_control_system.as_deref(), Some("git" | "hg")) {
        return Ok(None);
    }
    let Some(base) = fields
        .source_control_base_revision
        .as_deref()
        .filter(|base| php::is_truthy_str(base))
    else {
        return Ok(None);
    };
    if base.starts_with(['r', 'R']) || base.contains('\n') {
        return Err(unsupported("diffs whose repository PHP must guess"));
    }
    // `MINIMUM_UNQUALIFIED_HASH`: shorter identifiers are discarded, and
    // a query without any finds nothing.
    if base.len() < 7 {
        return Ok(None);
    }
    let escaped = base
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_");
    let sql = format!(
        "SELECT DISTINCT CAST(repositoryID AS SIGNED) FROM {} WHERE commitIdentifier LIKE ? AND \
         LENGTH(commitIdentifier) = 40",
        database.table("repository", "repository_commit")
    );
    let ids: Vec<i64> = phab_db::sqlx::query_scalar(&sql)
        .bind(format!("{escaped}%"))
        .fetch_all(database.pool())
        .await?;
    match visible(ids).await?.as_slice() {
        [repository] => Ok(Some(uuid_of(repository.id).await?)),
        _ => Ok(None),
    }
}

/// `differential.creatediff`.
pub struct CreateDiff;

impl CreateDiff {
    async fn run(request: &ApiRequest<'_>) -> Result<Value, MethodError> {
        if !request.strictly_typed {
            return Err(unsupported("form-encoded diffs"));
        }
        let actor = diff_editor::actor_phid(request)?;
        let change_data = request.value("changes").unwrap_or(&Value::Null);
        if !php::is_truthy(change_data) {
            return Err(conduit_error(ERR_NO_CONTENT));
        }
        let properties = properties(request)?;
        missing_keys(change_data)?;
        let changes = entries(change_data)?
            .into_iter()
            .map(change)
            .collect::<Result<Vec<_>, _>>()?;
        let (changesets, line_count) = diff_editor::build_changesets(request, &changes).await?;
        let (fields, given_repository) = fields(request, actor).await?;
        diff_editor::check_herald(
            request,
            &crate::diff_herald::NewDiff {
                author: &fields.author_phid,
                repository_phid: given_repository.as_deref(),
                source_control_path: fields.source_control_path.as_deref(),
                changesets: &changesets,
                bytes: false,
            },
        )
        .await?;
        let planned = PlannedDiff {
            changesets,
            line_count,
            fields,
            view_policy: None,
            properties,
            bytes: false,
        };
        let (id, phid) = diff_editor::save(request, &planned).await?;
        let uri = request
            .context
            .config
            .uri(&format!("/differential/diff/{id}/"))?;
        Ok(json!({"diffid": id, "phid": phid, "uri": uri}))
    }
}

impl Method for CreateDiff {
    fn name(&self) -> &'static str {
        "differential.creatediff"
    }

    fn params(&self) -> &'static [&'static str] {
        &[
            "changes",
            "sourceMachine",
            "sourcePath",
            "branch",
            "bookmark",
            "sourceControlSystem",
            "sourceControlPath",
            "sourceControlBaseRevision",
            "creationMethod",
            "lintStatus",
            "unitStatus",
            "repositoryPHID",
            "properties",
            "parentRevisionID",
            "authorPHID",
            "repositoryUUID",
        ]
    }

    fn application(&self) -> Option<Application> {
        Some(crate::search::APPLICATION)
    }

    fn error_types(&self) -> &'static [(&'static str, &'static str)] {
        &[
            (ERR_NO_CONTENT, "Diff may not be empty."),
            (ERR_NO_SOURCE_PATH, "You must specify a source path."),
            (
                ERR_INVALID_PROPERTIES,
                "Properties must be a map of non-empty property names, up to 128 bytes, to \
                 values.",
            ),
        ]
    }

    fn execute<'a>(&'a self, request: &'a ApiRequest<'a>) -> MethodFuture<'a> {
        Box::pin(Self::run(request))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_integer_keys_like_php() {
        assert_eq!(is_integer_key("0"), Some(0));
        assert_eq!(is_integer_key("12"), Some(12));
        assert_eq!(is_integer_key("-3"), Some(-3));
        for key in ["01", "+1", " 1", "1.0", "", "x", "99999999999999999999"] {
            assert_eq!(is_integer_key(key), None, "{key}");
        }
    }

    #[test]
    fn reads_changes_like_arcanist() {
        let change = change(&json!({
            "metadata": [],
            "oldPath": "a",
            "currentPath": "a",
            "awayPaths": [],
            "oldProperties": {},
            "newProperties": {"unix:filemode": "100644"},
            "type": 2,
            "fileType": 1,
            "commitHash": null,
            "hunks": [{
                "oldOffset": 1, "newOffset": 1, "oldLength": 1, "newLength": 1,
                "addLines": 1, "delLines": null,
                "isMissingOldNewline": false, "isMissingNewNewline": false,
                "corpus": "+x\n",
            }],
        }))
        .unwrap();
        assert_eq!(change.metadata, Some(Map::new()));
        assert_eq!(change.old_properties, json!([]));
        assert_eq!(change.new_properties, json!({"unix:filemode": "100644"}));
        assert_eq!(change.hunks[0].del_lines, 0);
        assert!(matches!(
            super::change(&json!({"hunks": []})),
            Err(MethodError::Unsupported(_))
        ));
    }
}
