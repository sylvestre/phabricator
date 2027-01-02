//! The search index of files: `PhabricatorFile` only implements
//! `PhabricatorNgramsInterface`, so `PhabricatorIndexEngine` runs the
//! `ngrams` extension (`PhabricatorNgramsIndexEngineExtension`) alone: the
//! name's ngrams (`PhabricatorFileNameNgrams`) in `file_filename_ngrams`,
//! then the `search_indexversion` row.
//!
//! Uploads queue these tasks (`saveAndIndex()`), so they are the most
//! common search tasks after revisions'. Files `PhabricatorFileQuery`
//! would reject for the omnipotent viewer (thumbnails of files which are
//! gone) don't load, as in PHP, down a chain of thumbnails of thumbnails;
//! chains deeper than four are unsupported.

use phab_core::hash::digest_for_index;
use phab_db::sqlx::{self, Row};
use phab_db::{Database, DbError, rows};

use crate::{Error, text};

/// `PhabricatorNgramsIndexEngineExtension::EXTENSIONKEY`.
pub const NGRAMS: &str = "ngrams";
/// `PhabricatorPHIDConstants::PHID_VOID`: the original of builtin
/// thumbnails.
const PHID_VOID: &str = "PHID-VOID-00000000000000000000";
/// How many originals of thumbnails [`load`] follows before it leaves the
/// file to PHP.
const THUMBNAIL_DEPTH: usize = 4;
/// Rows per statement when Rust splits a long list.
const CHUNK: usize = 4096;

/// A file, as indexing needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct File {
    /// `id`.
    pub id: i64,
    /// `phid`.
    pub phid: String,
    /// `name`.
    pub name: Option<String>,
}

/// `loadObjectForIndexing()` of a file: `None` when PHP's query finds
/// nothing.
pub async fn load(database: &Database, phid: &str) -> Result<Option<File>, Error> {
    let table = database.table("file", "file");
    let Some(row) = sqlx::query(&format!(
        "SELECT id, phid, name, builtinKey FROM {table} WHERE phid = ?"
    ))
    .bind(phid)
    .fetch_optional(database.pool())
    .await?
    else {
        return Ok(None);
    };
    let name = match row
        .try_get::<Option<Vec<u8>>, _>("name")
        .map_err(DbError::from)?
    {
        None => None,
        Some(bytes) => Some(
            String::from_utf8(bytes)
                .map_err(|_| Error::unsupported("a file name which is not UTF-8"))?,
        ),
    };
    let file = File {
        id: rows::int(&row, "id")?,
        phid: rows::text(&row, "phid")?,
        name,
    };
    // `loadPage()`: builtins skip the transforms; a thumbnail loads with
    // its original (`mpull()`: the last row wins), and not at all when the
    // original doesn't. The original loads through `PhabricatorFileQuery`
    // again, so a thumbnail of a thumbnail needs the whole chain; a chain
    // longer than `THUMBNAIL_DEPTH` (one which loops) is left to PHP.
    if rows::opt_text(&row, "builtinKey")?.is_some() {
        return Ok(Some(file));
    }
    let transforms = database.table("file", "file_transformedfile");
    let mut current = file.phid.clone();
    for _ in 0..=THUMBNAIL_DEPTH {
        let original = sqlx::query(&format!(
            "SELECT originalPHID FROM {transforms} WHERE transformedPHID = ? \
             ORDER BY id DESC LIMIT 1"
        ))
        .bind(&current)
        .fetch_optional(database.pool())
        .await?;
        let Some(original) = original else {
            return Ok(Some(file));
        };
        let original = rows::text(&original, "originalPHID")?;
        if original == PHID_VOID {
            return Ok(Some(file));
        }
        let found = sqlx::query(&format!(
            "SELECT builtinKey FROM {table} WHERE phid = ? LIMIT 1"
        ))
        .bind(&original)
        .fetch_optional(database.pool())
        .await?;
        match found {
            None => return Ok(None),
            Some(found) if rows::opt_text(&found, "builtinKey")?.is_some() => {
                return Ok(Some(file));
            }
            Some(_) => current = original,
        }
    }
    Err(Error::unsupported("thumbnails of thumbnails, too deep"))
}

/// `getIndexVersion()`: the hash of `serialize(array('filename' =>
/// $name))`.
pub fn version(file: &File) -> String {
    let value = match &file.name {
        None => "N;".to_owned(),
        Some(name) => format!("s:{}:\"{name}\";", name.len()),
    };
    digest_for_index(format!("a:1:{{s:8:\"filename\";{value}}}").as_bytes())
}

/// The name's ngrams (`getTermNgramsFromString()`), what [`write`]
/// stores.
pub fn ngrams(file: &File) -> Result<Vec<String>, Error> {
    let name = file.name.as_deref().unwrap_or_default();
    text::index_case(name)?;
    Ok(text::term_ngrams(name)?)
}

/// `writeNgram()`: the file's rows replaced by `ngrams`.
pub async fn write(database: &Database, file_id: i64, ngrams: &[String]) -> Result<(), DbError> {
    let table = database.table("file", "file_filename_ngrams");
    let mut transaction = database.pool().begin().await?;
    sqlx::query(&format!("DELETE FROM {table} WHERE objectID = ?"))
        .bind(file_id)
        .execute(&mut *transaction)
        .await?;
    for chunk in ngrams.chunks(CHUNK) {
        let sql = format!(
            "INSERT INTO {table} (objectID, ngram) VALUES {}",
            vec!["(?, ?)"; chunk.len()].join(", ")
        );
        let mut query = sqlx::query(&sql);
        for ngram in chunk {
            query = query.bind(file_id).bind(ngram.as_str());
        }
        query.execute(&mut *transaction).await?;
    }
    transaction.commit().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: Option<&str>) -> File {
        File {
            id: 1,
            phid: "PHID-FILE-x".to_owned(),
            name: name.map(str::to_owned),
        }
    }

    #[test]
    fn versions_hash_php_serialize() {
        // `PhabricatorHash::digestForIndex('a:1:{s:8:"filename";s:9:"image.png";}')`
        // and the same of `N;`, computed by PHP.
        assert_eq!(
            version(&file(Some("image.png"))),
            digest_for_index(b"a:1:{s:8:\"filename\";s:9:\"image.png\";}")
        );
        assert_eq!(
            version(&file(None)),
            digest_for_index(b"a:1:{s:8:\"filename\";N;}")
        );
        // Lengths in bytes.
        assert_eq!(
            version(&file(Some("é.txt"))),
            digest_for_index("a:1:{s:8:\"filename\";s:6:\"é.txt\";}".as_bytes())
        );
    }

    #[test]
    fn ngrams_are_the_names_terms() {
        assert_eq!(
            ngrams(&file(Some("A.png"))).unwrap(),
            [" a.", ".pn", "a.p", "ng ", "png"]
        );
        assert_eq!(ngrams(&file(None)).unwrap(), Vec::<String>::new());
        assert_eq!(ngrams(&file(Some(""))).unwrap(), Vec::<String>::new());
    }

    /// `wip/system-tail-5`: names with uppercase letters beyond ASCII stay
    /// PHP's to index.
    #[test]
    fn names_with_uppercase_beyond_ascii_are_left_to_php() {
        assert!(ngrams(&file(Some("Été.png"))).is_err());
        assert!(ngrams(&file(Some("été.png"))).is_ok());
    }
}
