//! `HarbormasterLogWorker`: finalizes a closed build log under its
//! `build.log(...)` lock: rebuilds its line map and length when it has
//! none (or when forced), compresses its text chunks (`gzdeflate()` into
//! new chunks of `CHUNK_BYTE_LIMIT` bytes of text), and archives it into a
//! file (`harbormaster-log-<id>.log`, which no one may see, attached to
//! the log).
//!
//! Everything is read and planned before the first write; left to PHP
//! then: logs of buildables of objects other than diffs, chunks of an
//! unknown encoding or which don't inflate, a forced rebuild of a log
//! which has a file (PHP destroys it with the destruction engine), and
//! files `file.upload` leaves to PHP (stored in chunks, storage engines
//! other than MySQL, encryption).

use phab_app_files::storage::{self, Properties};
use phab_conduit::{ApiRequest, Context, MethodError};
use phab_core::Phid;
use phab_core::hash::digest_to_length;
use phab_db::sqlx::{self, MySqlConnection};
use phab_db::{Database, rows};
use serde_json::{Map, Value};

use super::log::{CHUNK_BYTE_LIMIT, line_map_of};
use super::{EngineError, Mode, check_config, rows as engine_rows, unsupported};

/// The task class.
pub const LOG_WORKER: &str = "HarbormasterLogWorker";

/// `HarbormasterBuildLogChunk::CHUNK_ENCODING_TEXT`.
const TEXT: &str = "text";
/// `CHUNK_ENCODING_GZIP`.
const GZIP: &str = "gzip";
/// `PhabricatorFileAttachment::MODE_ATTACH`.
const MODE_ATTACH: &str = "attach";

/// How the task ends when it doesn't fail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Finalized {
    /// Done (or, before the lease, it would run).
    Done,
    /// `PhabricatorWorkerYieldException`: the log's lock is held.
    Yield(i64),
}

/// A `harbormaster_buildlog` row.
struct LogRow {
    id: i64,
    phid: String,
    live: bool,
    file_phid: Option<String>,
    byte_length: i64,
    chunk_format: String,
    line_map: String,
}

fn method_error(error: MethodError) -> EngineError {
    match error {
        MethodError::Unsupported(reason) => unsupported(reason),
        MethodError::Conduit { code, .. } => unsupported(format!("files PHP refuses: {code}")),
        MethodError::Internal(error) => EngineError::Failed(error),
    }
}

/// `HarbormasterBuildLogQuery::withPHIDs()` as the omnipotent viewer,
/// which drops logs whose target, build, buildable or buildable object
/// doesn't load.
async fn load_log(database: &Database, phid: &str) -> Result<Option<LogRow>, EngineError> {
    let sql = format!(
        "SELECT l.id, l.phid, l.live, l.filePHID, l.byteLength, l.chunkFormat, l.lineMap, \
         bb.buildablePHID FROM {} l JOIN {} t ON t.phid = l.buildTargetPHID JOIN {} b ON b.phid \
         = t.buildPHID JOIN {} bb ON bb.phid = b.buildablePHID WHERE l.phid = ?",
        database.table("harbormaster", "harbormaster_buildlog"),
        database.table("harbormaster", "harbormaster_buildtarget"),
        database.table("harbormaster", "harbormaster_build"),
        database.table("harbormaster", "harbormaster_buildable"),
    );
    let Some(row) = sqlx::query(&sql)
        .bind(phid)
        .fetch_optional(database.pool())
        .await?
    else {
        return Ok(None);
    };
    let object = rows::text(&row, "buildablePHID")?;
    if engine_rows::buildable_object(database, &object)
        .await?
        .is_none()
    {
        return Ok(None);
    }
    reload(database, rows::int(&row, "id")?).await
}

/// `reload()`.
async fn reload(database: &Database, id: i64) -> Result<Option<LogRow>, EngineError> {
    let sql = format!(
        "SELECT id, phid, live, filePHID, byteLength, chunkFormat, lineMap FROM {} WHERE id = ?",
        database.table("harbormaster", "harbormaster_buildlog"),
    );
    let Some(row) = sqlx::query(&sql)
        .bind(id)
        .fetch_optional(database.pool())
        .await?
    else {
        return Ok(None);
    };
    Ok(Some(LogRow {
        id: rows::int(&row, "id")?,
        phid: rows::text(&row, "phid")?,
        live: rows::int(&row, "live")? != 0,
        file_phid: rows::opt_text(&row, "filePHID")?.filter(|phid| !phid.is_empty()),
        byte_length: rows::int(&row, "byteLength")?,
        chunk_format: rows::text(&row, "chunkFormat")?,
        line_map: rows::opt_text(&row, "lineMap")?.unwrap_or_default(),
    }))
}

/// The log's chunks, by ID, with their text (`newChunkIterator()`).
async fn chunk_texts(database: &Database, log_id: i64) -> Result<Vec<(i64, Vec<u8>)>, EngineError> {
    let sql = format!(
        "SELECT id, encoding, chunk FROM {} WHERE logID = ? ORDER BY id ASC",
        database.table("harbormaster", "harbormaster_buildlogchunk"),
    );
    sqlx::query(&sql)
        .bind(log_id)
        .fetch_all(database.pool())
        .await?
        .iter()
        .map(|row| {
            let text = crate::web::chunk_display_text(row)
                .map_err(|_| unsupported("log chunks Rust can't read"))?;
            Ok((rows::int(row, "id")?, text))
        })
        .collect()
}

/// `PhabricatorGlobalLock::newLock('build.log(<digest>)')`.
fn lock_name(database: &Database, phid: &str) -> String {
    let key = String::from_utf8_lossy(&digest_to_length(phid.as_bytes(), 14).unwrap_or_default())
        .into_owned();
    super::lock::lock_name(database.namespace(), &format!("build.log({key})"))
}

/// A chunk to write: `headOffset`, `size` and the deflated data.
type NewChunk = (usize, usize, Vec<u8>);

/// What the task writes, planned before the first write.
struct Plan {
    log: LogRow,
    /// The new length and line map, when they are rebuilt.
    line_map: Option<(usize, String)>,
    /// The chunks to delete and the gzip chunks to write
    /// (`(headOffset, size, data)`), when the log is compressed.
    chunks: Option<(Vec<i64>, Vec<NewChunk>)>,
    /// The file to write, when the log has none.
    file: Option<storage::Prepared>,
}

/// `processLog(CHUNK_ENCODING_GZIP)` of chunks with this text: pieces of
/// `CHUNK_BYTE_LIMIT` bytes, deflated.
fn compressed(texts: &[(i64, Vec<u8>)]) -> Vec<NewChunk> {
    let mut rope: Vec<u8> = Vec::new();
    let mut chunks = Vec::new();
    let mut offset = 0;
    let mut take = |rope: &mut Vec<u8>, chunks: &mut Vec<NewChunk>| {
        let size = rope.len().min(CHUNK_BYTE_LIMIT);
        let piece: Vec<u8> = rope.drain(..size).collect();
        chunks.push((offset, size, phab_diff::deflate::gzdeflate(&piece)));
        offset += size;
    };
    for (_, text) in texts {
        rope.extend_from_slice(text);
        while rope.len() > CHUNK_BYTE_LIMIT {
            take(&mut rope, &mut chunks);
        }
    }
    while !rope.is_empty() {
        take(&mut rope, &mut chunks);
    }
    chunks
}

/// The request files are stored with: the omnipotent viewer.
fn request(context: &Context, now: i64) -> ApiRequest<'_> {
    ApiRequest {
        context,
        user: None,
        viewer: phab_policy::Viewer::omnipotent(),
        params: Map::new(),
        strictly_typed: true,
        now,
        writes: phab_auth::Writes::Allowed,
    }
}

/// `finalizeBuildLog()`, planned.
async fn plan(context: &Context, log: LogRow, force: bool, now: i64) -> Result<Plan, EngineError> {
    let database = &context.database;
    let texts = chunk_texts(database, log.id).await?;
    let map_is_empty = matches!(
        serde_json::from_str::<Value>(&log.line_map),
        Ok(value) if !phab_core::php::is_truthy(&value)
    ) || log.line_map.is_empty();
    let line_map = (log.byte_length == 0 || map_is_empty || force)
        .then(|| line_map_of(texts.iter().map(|(_, text)| text.as_slice())));
    let chunks = (log.chunk_format == TEXT || force).then(|| {
        (
            texts.iter().map(|(id, _)| *id).collect(),
            compressed(&texts),
        )
    });
    if force && log.file_phid.is_some() {
        return Err(unsupported(
            "forced rebuilds of logs with a file (destroyFile())",
        ));
    }
    let file = if log.file_phid.is_none() {
        let data: Vec<u8> = texts.iter().flat_map(|(_, text)| text.clone()).collect();
        let length = i64::try_from(data.len()).unwrap_or(i64::MAX);
        let engines = storage::Engines::from_config(&context.config).map_err(method_error)?;
        if engines
            .chunk_threshold()
            .is_some_and(|threshold| length > threshold)
        {
            return Err(unsupported("logs archived into chunked files"));
        }
        let name = format!("harbormaster-log-{}.log", log.id);
        let properties = Properties {
            name: Some(&name),
            view_policy: Some("no-one"),
            mime_type: Some("application/octet-stream"),
            ..Properties::default()
        };
        let prepared = storage::from_data(&request(context, now), &data, &properties, None)
            .await
            .map_err(method_error)?;
        Some(prepared)
    } else {
        None
    };
    Ok(Plan {
        log,
        line_map,
        chunks,
        file,
    })
}

/// `save()` of the log: Lisk writes every column, `dateModified` now.
async fn save(
    connection: &mut MySqlConnection,
    database: &Database,
    log: &LogRow,
    now: i64,
) -> Result<(), EngineError> {
    sqlx::query(&format!(
        "UPDATE {} SET byteLength = ?, lineMap = ?, chunkFormat = ?, filePHID = ?, dateModified \
         = ? WHERE id = ?",
        database.table("harbormaster", "harbormaster_buildlog"),
    ))
    .bind(log.byte_length)
    .bind(&log.line_map)
    .bind(&log.chunk_format)
    .bind(log.file_phid.as_deref())
    .bind(now)
    .bind(log.id)
    .execute(&mut *connection)
    .await?;
    Ok(())
}

/// Writes what `plan` planned, in PHP's order.
async fn write(database: &Database, plan: Plan, now: i64) -> Result<(), EngineError> {
    let Plan {
        mut log,
        line_map,
        chunks,
        file,
    } = plan;
    let mut connection = database.pool().acquire().await?;
    if let Some((length, map)) = line_map {
        log.byte_length = i64::try_from(length).unwrap_or(i64::MAX);
        log.line_map = map;
        save(&mut connection, database, &log, now).await?;
    }
    if let Some((old, new)) = chunks {
        let table = database.table("harbormaster", "harbormaster_buildlogchunk");
        let mut transaction = database.pool().begin().await?;
        for id in old {
            sqlx::query(&format!("DELETE FROM {table} WHERE id = ?"))
                .bind(id)
                .execute(&mut *transaction)
                .await?;
        }
        for (head, size, data) in new {
            let head = u64::try_from(head).unwrap_or(u64::MAX);
            let size = u64::try_from(size).unwrap_or(u64::MAX);
            sqlx::query(&format!(
                "INSERT INTO {table} (logID, encoding, headOffset, tailOffset, size, chunk) \
                 VALUES (?, ?, ?, ?, ?, ?)"
            ))
            .bind(log.id)
            .bind(GZIP)
            .bind(head)
            .bind(head + size)
            .bind(size)
            .bind(data)
            .execute(&mut *transaction)
            .await?;
        }
        GZIP.clone_into(&mut log.chunk_format);
        save(&mut transaction, database, &log, now).await?;
        transaction.commit().await?;
    }
    if let Some(file) = file {
        let phid: Phid = file
            .write(&mut connection, database, now)
            .await
            .map_err(method_error)?;
        sqlx::query(&format!(
            "INSERT INTO {} (objectPHID, filePHID, attachmentMode, attacherPHID, dateCreated, \
             dateModified) VALUES (?, ?, ?, NULL, ?, ?) ON DUPLICATE KEY UPDATE attachmentMode = \
             VALUES(attachmentMode), attacherPHID = VALUES(attacherPHID), dateModified = \
             VALUES(dateModified)",
            database.table("file", "file_attachment")
        ))
        .bind(&log.phid)
        .bind(phid.as_str())
        .bind(MODE_ATTACH)
        .bind(now)
        .bind(now)
        .execute(&mut *connection)
        .await?;
        log.file_phid = Some(phid.into_string());
        save(&mut connection, database, &log, now).await?;
    }
    Ok(())
}

/// `HarbormasterLogWorker::doWork()` for the task data `data`, at `now`.
///
/// # Errors
///
/// What ends the task: a permanent failure (no such log, a live log), a
/// query, or what is left to PHP.
pub async fn log_worker(
    context: &Context,
    data: &Value,
    now: i64,
    mode: Mode,
) -> Result<Finalized, EngineError> {
    check_config(&context.config)?;
    let Value::Object(map) = data else {
        return Err(unsupported("log tasks whose data is not a dictionary"));
    };
    let phid = match map.get("logPHID") {
        Some(Value::String(phid)) => phid.clone(),
        _ => return Err(unsupported("log PHIDs which are not strings")),
    };
    let force = map.get("force").is_some_and(phab_core::php::is_truthy);
    let database = &context.database;
    let Some(log) = load_log(database, &phid).await? else {
        return Err(EngineError::Permanent(format!(
            "Invalid build log PHID \"{phid}\"."
        )));
    };
    if mode == Mode::Inspect {
        if log.live {
            return Ok(Finalized::Done);
        }
        plan(context, log, force, now).await?;
        return Ok(Finalized::Done);
    }
    let name = lock_name(database, &log.phid);
    let mut connection = database.pool().acquire().await?;
    let held: Option<i64> = sqlx::query_scalar("SELECT GET_LOCK(?, 0)")
        .bind(&name)
        .fetch_one(&mut *connection)
        .await?;
    if held != Some(1) {
        return Ok(Finalized::Yield(15));
    }
    let outcome = async {
        let log = reload(database, log.id)
            .await?
            .ok_or_else(|| EngineError::Failed("the log is gone".to_owned()))?;
        if log.live {
            return Err(EngineError::Permanent(format!(
                "Log \"{phid}\" is still live. Logs can not be finalized until they have closed."
            )));
        }
        let plan = plan(context, log, force, now).await?;
        write(database, plan, now).await
    }
    .await;
    sqlx::query("SELECT RELEASE_LOCK(?)")
        .bind(&name)
        .execute(&mut *connection)
        .await?;
    outcome.map(|()| Finalized::Done)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compresses_in_pieces_of_the_chunk_limit() {
        let big = vec![b'a'; CHUNK_BYTE_LIMIT + 10];
        let chunks = compressed(&[(1, big), (2, b"tail".to_vec())]);
        assert_eq!(chunks.len(), 2);
        assert_eq!((chunks[0].0, chunks[0].1), (0, CHUNK_BYTE_LIMIT));
        assert_eq!((chunks[1].0, chunks[1].1), (CHUNK_BYTE_LIMIT, 14));
        assert_eq!(compressed(&[]).len(), 0);
    }
}
