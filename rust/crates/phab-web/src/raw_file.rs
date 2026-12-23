//! The raw files of a changeset (`/differential/changeset/?view=old|new`,
//! `DifferentialChangesetViewController::buildRawFileResponse()`): the
//! file stored the first time (`raw:old:phid` / `raw:new:phid` in the
//! changeset's metadata), or the side rebuilt from the hunks and stored as
//! PHP stores it, then a redirect to the file.
//!
//! What PHP writes, on a `GET`, for any viewer who sees the diff (logged
//! out visitors of a public install included): a temporary file
//! (`PhabricatorFile::newFromFileData()`: the changeset's path as its
//! name, `text/plain`, gone after 24 hours, view policy "no one", not an
//! explicit upload; the storage of a file with the same content is
//! reused), queued for indexing, attached to the diff (`attachToObject()`,
//! which makes it visible to whoever sees the diff), and the changeset
//! saved with the file's PHID in its metadata (`save()`: every serialized
//! column encoded again, `dateModified`, and a PHID for changesets which
//! have none). Left to PHP (`421`, before anything is written): viewers
//! who can't see Files (PHP's query of the stored file finds nothing for
//! them, so PHP stores another file on every visit), stored files attached
//! to objects Rust doesn't check, metadata which isn't a dictionary,
//! columns which aren't JSON, read-only installs, and what
//! [`storage::from_data()`] leaves to PHP (other storage engines,
//! encryption, files too large for MySQL).

use std::collections::HashSet;

use axum::http::HeaderMap;
use axum::response::Response;
use phab_app_differential::diff_search::VisibleDiff;
use phab_app_files::search::{self as file_search, OtherObjects};
use phab_app_files::storage::{self, Properties};
use phab_core::{Phid, PhidType, php};
use phab_diff::Changeset;
use serde_json::{Map, Value};

use crate::error::PageError;
use crate::raw_diff::{internal, method_error, redirect_to_file};
use crate::state::WebState;
use crate::viewer::WebUser;
use crate::web_edit;

/// The file is gone after 24 hours (`ttl.relative`).
const RELATIVE_TTL: i64 = 24 * 60 * 60;

/// `PhabricatorFileAttachment::MODE_ATTACH`.
const MODE_ATTACH: &str = "attach";

/// `PhabricatorFilesApplication`.
const FILES: &str = "PhabricatorFilesApplication";

/// `DifferentialChangesetPHIDType`.
const CHANGESET: PhidType = PhidType::new(*b"DCNG");

/// The serialized columns `DifferentialChangeset::save()` writes again.
const SERIALIZED: [&str; 4] = ["metadata", "oldProperties", "newProperties", "awayPaths"];

/// The metadata key of the stored side.
fn metadata_key(is_new: bool) -> &'static str {
    if is_new {
        "raw:new:phid"
    } else {
        "raw:old:phid"
    }
}

/// `buildRawFileResponse()`: a redirect to the stored side of `changeset`
/// (the new side when `is_new`), stored first if it isn't.
pub(crate) async fn changeset<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (changeset, diff): (&Changeset, &VisibleDiff),
    is_new: bool,
    headers: &HeaderMap,
) -> Result<Response, PageError> {
    let visible_files =
        crate::viewer::can_view_applications(state, &viewer.user.viewer(), &[FILES]).await?;
    if visible_files.first() != Some(&true) {
        return Err(PageError::Fallback(
            "raw files for viewers who can't see Files",
        ));
    }
    let key = metadata_key(is_new);
    let stored = match changeset.metadata.get(key) {
        None => None,
        Some(Value::String(phid)) if php::is_truthy_str(phid) => Some(Phid::new(phid.as_str())),
        Some(value) if !php::is_truthy(value) => None,
        Some(_) => return Err(PageError::Fallback("raw file PHIDs which aren't strings")),
    };
    if let Some(phid) = stored
        && let Some(file) = visible_file(state, viewer, diff, &phid).await?
    {
        return Ok(redirect_to_file(state, headers, &file));
    }
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    let columns = changeset_columns(state, changeset.id).await?;
    let data = if is_new {
        changeset.make_new_file()
    } else {
        changeset.make_old_file()
    };
    let now = state.now();
    let properties = Properties {
        name: Some(&changeset.filename),
        ttl: Some(now + RELATIVE_TTL),
        view_policy: Some("no-one"),
        mime_type: Some("text/plain"),
        ..Properties::default()
    };
    let context = web_edit::context(state);
    let request = web_edit::request(state, &context, viewer, Map::new());
    let prepared = storage::from_data(&request, data.as_bytes(), &properties, None)
        .await
        .map_err(method_error)?;

    let database = state.database();
    let mut connection = database
        .pool()
        .acquire()
        .await
        .map_err(phab_db::DbError::from)?;
    let phid = prepared
        .write(&mut connection, database, now)
        .await
        .map_err(method_error)?;
    phab_db::sqlx::query(&format!(
        "INSERT INTO {} (objectPHID, filePHID, attachmentMode, attacherPHID, dateCreated, \
         dateModified) VALUES (?, ?, ?, NULL, ?, ?) ON DUPLICATE KEY UPDATE attachmentMode = \
         VALUES(attachmentMode), attacherPHID = VALUES(attacherPHID), dateModified = \
         VALUES(dateModified)",
        database.table("file", "file_attachment")
    ))
    .bind(diff.phid.as_str())
    .bind(phid.as_str())
    .bind(MODE_ATTACH)
    .bind(now)
    .bind(now)
    .execute(&mut *connection)
    .await
    .map_err(phab_db::DbError::from)?;
    save_changeset(&mut connection, state, changeset.id, columns, (key, &phid)).await?;

    let file = phab_app_files::load_by_phids(database, std::slice::from_ref(&phid))
        .await?
        .pop()
        .ok_or_else(|| internal(std::io::Error::other("the new file did not load")))?;
    Ok(redirect_to_file(state, headers, &file))
}

/// The stored file, if the viewer sees it (`PhabricatorFileQuery` with
/// the viewer, deleted files included): files attached to the diff are
/// visible to whoever sees the diff.
async fn visible_file<S: WebState>(
    state: &S,
    viewer: &WebUser,
    diff: &VisibleDiff,
    phid: &Phid,
) -> Result<Option<phab_app_files::File>, PageError> {
    let database = state.database();
    let candidates = phab_app_files::load_by_phids(database, std::slice::from_ref(phid)).await?;
    if candidates.is_empty() {
        return Ok(None);
    }
    let attached = phab_app_files::attached_objects(database, &candidates).await?;
    // Other diffs would need their own policy checks.
    if attached
        .values()
        .flatten()
        .any(|object| object.phid_type() == PhidType::DIFF && *object != diff.phid)
    {
        return Err(PageError::Fallback("raw files attached to other diffs"));
    }
    let others = OtherObjects {
        types: vec!["DIFF"],
        visible: HashSet::from([diff.phid.clone()]),
    };
    let context = web_edit::context(state);
    let request = web_edit::request(state, &context, viewer, Map::new());
    Ok(
        file_search::visible_files_with(&request, candidates, &others)
            .await
            .map_err(method_error)?
            .pop(),
    )
}

/// The serialized columns and the PHID of the changeset as stored, decoded
/// as `LiskDAO` decodes them (`json_decode($value, true)`).
struct Columns {
    phid: Option<String>,
    values: Vec<Value>,
}

async fn changeset_columns<S: WebState>(state: &S, id: i64) -> Result<Columns, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT phid, {} FROM {} WHERE id = ?",
        SERIALIZED.join(", "),
        database.table("differential", "differential_changeset")
    );
    let row = phab_db::sqlx::query(&sql)
        .bind(id)
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?
        .ok_or(PageError::NotFound)?;
    let phid = phab_db::rows::opt_text(&row, "phid")?.filter(|phid| !phid.is_empty());
    let mut values = Vec::with_capacity(SERIALIZED.len());
    for column in SERIALIZED {
        let value = match phab_db::rows::opt_text(&row, column)? {
            None => Value::Null,
            Some(text) => serde_json::from_str::<Value>(&text)
                .map_err(|_| PageError::Fallback("changeset columns which aren't JSON"))?,
        };
        values.push(php::round_trip(&value));
    }
    match values.first() {
        Some(Value::Object(_)) => {}
        Some(Value::Array(list)) if list.is_empty() => values[0] = Value::Object(Map::new()),
        _ => {
            return Err(PageError::Fallback(
                "changeset metadata which isn't a dictionary",
            ));
        }
    }
    Ok(Columns { phid, values })
}

/// `$changeset->setMetadata($metadata); $changeset->save();`: the
/// serialized columns encoded again (`phutil_json_encode()`), the new
/// metadata key, `dateModified`, and a PHID if the changeset has none.
async fn save_changeset<S: WebState>(
    connection: &mut phab_db::sqlx::MySqlConnection,
    state: &S,
    id: i64,
    mut columns: Columns,
    (key, file): (&str, &Phid),
) -> Result<(), PageError> {
    if let Some(Value::Object(metadata)) = columns.values.first_mut() {
        metadata.insert(key.to_owned(), Value::String(file.as_str().to_owned()));
    }
    let phid = columns
        .phid
        .unwrap_or_else(|| Phid::generate(CHANGESET, None).as_str().to_owned());
    let database = state.database();
    let assignments: Vec<String> = SERIALIZED
        .iter()
        .map(|column| format!("{column} = ?"))
        .collect();
    let sql = format!(
        "UPDATE {} SET phid = ?, {}, dateModified = ? WHERE id = ?",
        database.table("differential", "differential_changeset"),
        assignments.join(", ")
    );
    let mut query = phab_db::sqlx::query(&sql).bind(phid);
    for value in &columns.values {
        query = query.bind(php::json_encode(value));
    }
    query
        .bind(state.now())
        .bind(id)
        .execute(&mut *connection)
        .await
        .map_err(phab_db::DbError::from)?;
    Ok(())
}
