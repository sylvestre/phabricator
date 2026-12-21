//! The implicit `core:file` transaction editors add for the files remarkup
//! embeds (`PhabricatorApplicationTransactionEditor::newFileTransaction()`),
//! and explicit attachments (`PhabricatorFileUICurtainAttachController`),
//! with the attachments they write (`newFileTransactionInternalValues()`,
//! `applyFileTransaction()`).
//!
//! Only files the actor can see are attached: the embed rule loads the
//! files with the actor as viewer (`extractFilePHIDsFromEmbeddedFiles()`),
//! so a file the actor can't see is neither referenced nor attached, and
//! `attachedFilePHIDs` in a form's remarkup metadata only turns a reference
//! the text makes into an attachment. Attaching (`attach` mode) lets anyone
//! who can see the object see the file (`PhabricatorFileQuery`'s attached
//! objects); a reference doesn't.

use std::future::Future;
use std::pin::Pin;
use std::sync::OnceLock;

use phab_core::{PhidType, php};
use phab_db::sqlx::MySqlConnection;
use phab_db::{Database, rows};
use serde_json::{Map, Value, json};

use crate::edit::Planned;
use crate::{ApiRequest, MethodError};

/// `PhabricatorFileAttachment::MODE_ATTACH`.
pub const MODE_ATTACH: &str = "attach";
/// `PhabricatorFileAttachment::MODE_REFERENCE`.
pub const MODE_REFERENCE: &str = "reference";
/// `PhabricatorFileAttachment::MODE_DETACH`.
pub const MODE_DETACH: &str = "detach";

/// What [`FileFinder`] returns: the IDs and PHIDs of the files found.
pub type FilesFuture<'a> =
    Pin<Box<dyn Future<Output = Result<Vec<(i64, String)>, MethodError>> + Send + 'a>>;

/// `PhabricatorEmbedFileRemarkupRule::loadObjects()`: the IDs and PHIDs of
/// the files with these IDs the actor can see. The files application
/// provides it, as it depends on the editors' applications.
pub type FileFinder = for<'a> fn(&'a ApiRequest<'a>, Vec<i64>) -> FilesFuture<'a>;

static FINDER: OnceLock<FileFinder> = OnceLock::new();

/// Registers the finder of [`plan()`] (once; later calls are ignored).
pub fn set_file_finder(finder: FileFinder) {
    let _ = FINDER.set(finder);
}

/// The registered finder, if any.
pub fn file_finder() -> Option<FileFinder> {
    FINDER.get().copied()
}

/// A remarkup change of an edit (`PhabricatorTransactionRemarkupChange`):
/// the old text (none for custom fields' blocks and new comments), the
/// new one.
#[derive(Debug, Clone, Copy)]
pub struct RemarkupChange<'a> {
    /// The old value.
    pub old: Option<&'a str>,
    /// The new value.
    pub new: &'a str,
}

/// File PHIDs and their attachment modes, in PHP's order.
pub type ModeMap = Vec<(String, String)>;

/// The planned `core:file` transaction, with the values
/// `newFileTransactionInternalValues()` gives it: the attachments it
/// changes, before and after (in PHP's order).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileEdit {
    /// The changed attachments' old modes, by file PHID.
    pub old: Vec<(String, String)>,
    /// The new modes, by file PHID.
    pub new: Vec<(String, String)>,
    /// Whether the editor added it (`attach.implicit`), rather than the
    /// caller.
    pub implicit: bool,
}

/// A PHP array of file PHIDs to modes: `[]` when empty.
fn map_value(map: &[(String, String)]) -> Value {
    if map.is_empty() {
        return json!([]);
    }
    Value::Object(
        map.iter()
            .map(|(phid, mode)| (phid.clone(), json!(mode)))
            .collect::<Map<String, Value>>(),
    )
}

impl FileEdit {
    /// The old value.
    pub fn old_value(&self) -> Value {
        map_value(&self.old)
    }

    /// The new value.
    pub fn new_value(&self) -> Value {
        map_value(&self.new)
    }

    /// The metadata before `core.create` and `core.groupID`.
    pub fn metadata(&self) -> Map<String, Value> {
        let mut metadata = Map::new();
        if self.implicit {
            metadata.insert("attach.implicit".to_owned(), json!(true));
        }
        metadata
    }

    /// The transaction, of an object of `object_type`.
    pub fn planned(&self, object_type: PhidType) -> Planned {
        let mut planned = Planned::new(
            object_type,
            "core:file",
            (self.old_value(), self.new_value()),
        );
        planned.metadata = self.metadata();
        planned
    }

    /// The attachments (`applyFileTransaction()`): one insert of the new
    /// modes, then one delete of the removed files, by `attacher` on
    /// `object`.
    ///
    /// # Errors
    ///
    /// Database errors.
    pub async fn write(
        &self,
        connection: &mut MySqlConnection,
        database: &Database,
        (object, attacher): (&str, &str),
        now: i64,
    ) -> Result<(), MethodError> {
        let table = database.table("file", "file_attachment");
        if !self.new.is_empty() {
            let values = vec!["(?, ?, ?, ?, ?, ?)"; self.new.len()].join(", ");
            let sql = format!(
                "INSERT INTO {table} (objectPHID, filePHID, attachmentMode, attacherPHID, \
                 dateCreated, dateModified) VALUES {values} ON DUPLICATE KEY UPDATE \
                 attachmentMode = VALUES(attachmentMode), attacherPHID = \
                 VALUES(attacherPHID), dateModified = VALUES(dateModified)"
            );
            let mut query = phab_db::sqlx::query(&sql);
            for (file, mode) in &self.new {
                query = query
                    .bind(object)
                    .bind(file.as_str())
                    .bind(mode.as_str())
                    .bind(attacher)
                    .bind(now)
                    .bind(now);
            }
            query.execute(&mut *connection).await?;
        }
        let removed: Vec<&str> = self
            .old
            .iter()
            .filter(|(phid, _)| !self.new.iter().any(|(new, _)| new == phid))
            .map(|(phid, _)| phid.as_str())
            .collect();
        if !removed.is_empty() {
            let sql = format!(
                "DELETE FROM {table} WHERE objectPHID = ? AND filePHID in ({})",
                phab_db::placeholders(removed.len())
            );
            let query = phab_db::sqlx::query(&sql).bind(object);
            phab_db::bind_all(query, removed)
                .execute(&mut *connection)
                .await?;
        }
        Ok(())
    }
}

/// The files of `texts` with an intent to attach (outside quotes) the
/// actor can see, in order and without repeats
/// (`extractFilePHIDsFromEmbeddedFiles()`).
///
/// # Errors
///
/// [`MethodError::Unsupported`] when texts embed files and there is no
/// finder, and the finder's errors.
pub async fn referenced(
    request: &ApiRequest<'_>,
    finder: Option<FileFinder>,
    texts: &[&str],
) -> Result<Vec<String>, MethodError> {
    let engine =
        phab_remarkup::phabricator::engine(crate::remarkup::engine_config(&request.context.config));
    let mut phids: Vec<String> = Vec::new();
    for text in texts {
        let ids: Vec<i64> = engine
            .prepare(text.as_bytes(), phab_remarkup::Mode::Html)
            .file_attach_intent_ids()
            .iter()
            .filter_map(|id| std::str::from_utf8(id).ok()?.parse().ok())
            .collect();
        if ids.is_empty() {
            continue;
        }
        let Some(finder) = finder else {
            return Err(MethodError::Unsupported("references to files"));
        };
        let found = finder(request, ids.clone()).await?;
        for id in ids {
            for (_, phid) in found.iter().filter(|(found, _)| *found == id) {
                if !phids.contains(phid) {
                    phids.push(phid.clone());
                }
            }
        }
    }
    Ok(phids)
}

/// The attachments of `object` (`SELECT filePHID, attachmentMode ... WHERE
/// objectPHID = %s`, in the order MySQL gives them).
///
/// # Errors
///
/// Database errors.
pub async fn attachments(
    database: &Database,
    object: &str,
) -> Result<Vec<(String, String)>, MethodError> {
    let sql = format!(
        "SELECT filePHID, attachmentMode FROM {} WHERE objectPHID = ?",
        database.table("file", "file_attachment")
    );
    phab_db::sqlx::query(&sql)
        .bind(object)
        .fetch_all(database.pool())
        .await?
        .iter()
        .map(|row| {
            Ok((
                rows::text(row, "filePHID")?,
                rows::text(row, "attachmentMode")?,
            ))
        })
        .collect()
}

/// `newFileTransaction()`'s new value: the files the new texts reference
/// which the old texts didn't, as references, those of them `attached`
/// lists (the remarkup metadata's `attachedFilePHIDs`) as attachments.
///
/// # Errors
///
/// As [`referenced()`].
pub async fn implicit_map(
    request: &ApiRequest<'_>,
    finder: Option<FileFinder>,
    changes: &[RemarkupChange<'_>],
    attached: &[String],
) -> Result<Vec<(String, String)>, MethodError> {
    let old: Vec<&str> = changes.iter().filter_map(|change| change.old).collect();
    let new: Vec<&str> = changes.iter().map(|change| change.new).collect();
    let before = referenced(request, finder, &old).await?;
    let mut map: Vec<(String, String)> = referenced(request, finder, &new)
        .await?
        .into_iter()
        .filter(|phid| !before.contains(phid))
        .map(|phid| (phid, MODE_REFERENCE.to_owned()))
        .collect();
    for (phid, mode) in &mut map {
        if attached.contains(phid) {
            MODE_ATTACH.clone_into(mode);
        }
    }
    Ok(map)
}

/// `newFileTransactionInternalValues()`: the attachments `wanted` changes
/// on an object which has `existing` ones (none when it is new), before
/// and after.
pub fn internal_values(
    existing: &[(String, String)],
    wanted: &[(String, String)],
) -> (ModeMap, ModeMap) {
    let mut new_map: Vec<(String, String)> = existing.to_vec();
    for (phid, mode) in wanted {
        let index = new_map.iter().position(|(file, _)| file == phid);
        if mode == MODE_DETACH {
            if let Some(index) = index {
                new_map.remove(index);
            }
            continue;
        }
        // A reference to a file already attached doesn't touch it.
        if mode == MODE_REFERENCE && existing.iter().any(|(file, _)| file == phid) {
            continue;
        }
        match index {
            Some(index) => new_map[index].1.clone_from(mode),
            None => new_map.push((phid.clone(), mode.clone())),
        }
    }
    let mut old_map: Vec<(String, String)> = existing.to_vec();
    let same: Vec<String> = old_map
        .iter()
        .filter(|entry| new_map.contains(entry))
        .map(|(phid, _)| phid.clone())
        .collect();
    old_map.retain(|(phid, _)| !same.contains(phid));
    new_map.retain(|(phid, _)| !same.contains(phid));
    (old_map, new_map)
}

/// The `core:file` transaction an edit of `object` (none when the edit
/// creates it) adds for `changes`, and the files it attaches explicitly
/// (`extractFilePHIDs()`), if it has an effect.
///
/// # Errors
///
/// As [`referenced()`], and database errors.
pub async fn plan(
    request: &ApiRequest<'_>,
    object: Option<&str>,
    changes: &[RemarkupChange<'_>],
    attached: &[String],
) -> Result<Option<FileEdit>, MethodError> {
    plan_with(request, file_finder(), object, changes, attached).await
}

/// [`plan()`] with the given finder.
///
/// # Errors
///
/// As [`plan()`].
pub async fn plan_with(
    request: &ApiRequest<'_>,
    finder: Option<FileFinder>,
    object: Option<&str>,
    changes: &[RemarkupChange<'_>],
    attached: &[String],
) -> Result<Option<FileEdit>, MethodError> {
    let wanted = implicit_map(request, finder, changes, attached).await?;
    if wanted.is_empty() {
        return Ok(None);
    }
    let existing = match object {
        Some(object) => attachments(&request.context.database, object).await?,
        None => Vec::new(),
    };
    let (old, new) = internal_values(&existing, &wanted);
    if old.is_empty() && new.is_empty() {
        return Ok(None);
    }
    Ok(Some(FileEdit {
        old,
        new,
        implicit: true,
    }))
}

/// The explicit `core:file` transaction of
/// `PhabricatorFileUICurtainAttachController` and
/// `PhabricatorFileDetachController`: `file` in `mode` (attach or
/// detach), against the object's attachments, if it has an effect.
///
/// # Errors
///
/// Database errors.
pub async fn plan_explicit(
    request: &ApiRequest<'_>,
    object: &str,
    (file, mode): (&str, &str),
) -> Result<Option<FileEdit>, MethodError> {
    let existing = attachments(&request.context.database, object).await?;
    let wanted = [(file.to_owned(), mode.to_owned())];
    let (old, new) = internal_values(&existing, &wanted);
    if old.is_empty() && new.is_empty() {
        return Ok(None);
    }
    Ok(Some(FileEdit {
        old,
        new,
        implicit: false,
    }))
}

/// Encodes a value as the transaction tables store it.
pub fn encode(value: &Value) -> String {
    php::json_encode(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(entries: &[(&str, &str)]) -> Vec<(String, String)> {
        entries
            .iter()
            .map(|(phid, mode)| ((*phid).to_owned(), (*mode).to_owned()))
            .collect()
    }

    #[test]
    fn computes_internal_values_like_php() {
        // A new reference.
        assert_eq!(
            internal_values(&[], &map(&[("F1", "reference")])),
            (vec![], map(&[("F1", "reference")]))
        );
        // A reference to a file already referenced or attached: no change.
        assert_eq!(
            internal_values(&map(&[("F1", "attach")]), &map(&[("F1", "reference")])),
            (vec![], vec![])
        );
        // An attachment of a referenced file upgrades it.
        assert_eq!(
            internal_values(
                &map(&[("F2", "reference"), ("F1", "reference")]),
                &map(&[("F1", "attach")])
            ),
            (map(&[("F1", "reference")]), map(&[("F1", "attach")]))
        );
        // A detach removes it.
        assert_eq!(
            internal_values(&map(&[("F1", "attach")]), &map(&[("F1", "detach")])),
            (map(&[("F1", "attach")]), vec![])
        );
    }

    #[test]
    fn encodes_maps_as_php_arrays() {
        let edit = FileEdit {
            old: vec![],
            new: map(&[("PHID-FILE-1", "reference")]),
            implicit: true,
        };
        assert_eq!(encode(&edit.old_value()), "[]");
        assert_eq!(encode(&edit.new_value()), "{\"PHID-FILE-1\":\"reference\"}");
        assert_eq!(
            encode(&Value::Object(edit.metadata())),
            "{\"attach.implicit\":true}"
        );
    }
}
