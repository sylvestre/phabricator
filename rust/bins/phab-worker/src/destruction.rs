//! `PhabricatorDestructionEngine`, for the objects the task queue and the
//! garbage collectors destroy: files (`FileDeletionWorker`, the `files.ttl`
//! collector), sent mail (`metamta.sent`) and external file requests
//! (`files.externalttl`).
//!
//! `destroyObject()` writes a `system_destructionlog` row, calls the
//! object's `destroyObjectPermanently()`, then the destruction extensions
//! for objects with a PHID: the queued tasks about the object, its edges
//! (and their inverses), its notifications, passwords, flags, search index
//! version, Herald transcripts, mail properties, and for files their
//! transactions (each destroyed in turn, with its comments) and the
//! file name ngrams. The first log row an engine writes is the root of
//! every later one (`rootLogID`), even across the objects of one garbage
//! collection batch, as PHP's engine keeps it.
//!
//! `PhabricatorFile::delete()` deletes the file's transforms too (their
//! rows and data, without the engine: no log row, no extension) and the
//! rows which mark it as a transform. Everything is planned before
//! anything is written. Left to PHP ([`DestructionError::Unsupported`]):
//! thumbnails of thumbnails, files marked as the transform of several
//! files, builtin transforms, storage engines other than MySQL and local disk
//! (chunks, S3...), local disk storage this host doesn't have, objects with
//! queued tasks, passwords or Herald transcripts, edges of types whose
//! inverse isn't known here or towards objects without a known edge table,
//! and mail with attachments.

use std::collections::BTreeSet;

use phab_core::{Config, Phid, php};
use phab_db::sqlx::{self, MySqlConnection};
use phab_db::{Database, DbError, edges, editor, rows};
use serde_json::Value;

/// Why an object can't be destroyed here.
#[derive(Debug, thiserror::Error)]
pub enum DestructionError {
    /// PHP must destroy it: something not ported.
    #[error("left to PHP: {0}")]
    Unsupported(String),
    /// A query failed.
    #[error(transparent)]
    Db(#[from] DbError),
}

impl From<sqlx::Error> for DestructionError {
    fn from(error: sqlx::Error) -> Self {
        Self::Db(error.into())
    }
}

fn unsupported(reason: &str) -> DestructionError {
    DestructionError::Unsupported(reason.to_owned())
}

/// `PhabricatorMySQLFileStorageEngine`.
const ENGINE_BLOB: &str = "blob";
/// `PhabricatorLocalDiskFileStorageEngine`.
const ENGINE_LOCAL_DISK: &str = "local-disk";

/// The edge types whose inverse `PhabricatorEdgeEditor` removes too, with
/// that inverse: subscribers, unsubscribers, contributors, watchers,
/// projects, mentions and mutes.
const INVERSE_EDGES: &[(i64, i64)] = &[
    (21, 22),
    (22, 21),
    (23, 24),
    (24, 23),
    (33, 34),
    (34, 33),
    (41, 42),
    (42, 41),
    (47, 48),
    (48, 47),
    (51, 52),
    (52, 51),
    (67, 68),
    (68, 67),
];
/// Edge types without an inverse: a mail's recipients
/// (`PhabricatorMetaMTAMailHasRecipientEdgeType`).
const ONE_WAY_EDGES: &[i64] = &[57];

/// One edge row to delete.
#[derive(Debug, Clone, PartialEq, Eq)]
struct EdgeRow {
    src: String,
    edge_type: i64,
    dst: String,
}

/// What the extensions do for one object with a PHID.
#[derive(Debug, Clone)]
struct Extensions {
    phid: String,
    /// `PhabricatorFlaggableInterface`: flags on the object go too.
    flaggable: bool,
    /// Its edges and their inverses, in the order PHP removes them.
    edges: Vec<EdgeRow>,
}

/// A transaction of a file, with its comments.
#[derive(Debug, Clone)]
struct Transaction {
    id: i64,
    extensions: Extensions,
    comments: Vec<(i64, Extensions)>,
}

/// A transform of the file (a thumbnail), which `delete()` deletes with
/// it: its row, the row which marks it, and its data when unused.
#[derive(Debug, Clone)]
struct Thumbnail {
    id: i64,
    storage_engine: String,
    storage_handle: String,
    /// The `file_transformedfile` row marking it as the file's transform.
    mark: i64,
}

/// A file, ready to be destroyed.
#[derive(Debug, Clone)]
pub struct FilePlan {
    id: i64,
    storage_engine: String,
    storage_handle: String,
    /// Its transforms, deleted first (`PhabricatorFileQuery`'s order).
    thumbnails: Vec<Thumbnail>,
    /// The `file_transformedfile` rows marking it as a transform.
    marks: Vec<i64>,
    extensions: Extensions,
    transactions: Vec<Transaction>,
}

/// How the file to destroy was loaded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Loaded {
    /// `PhabricatorFileQuery` with the omnipotent viewer
    /// (`FileDeletionWorker`), which hides transforms whose original
    /// doesn't load.
    ThroughQuery,
    /// `loadAllWhere()` (the garbage collectors), which doesn't.
    Directly,
}

/// The storage checks of a file's data: what `deleteFileDataIfUnused()`
/// can delete here.
fn check_storage(config: &Config, engine: &str, handle: &str) -> Result<(), DestructionError> {
    match engine {
        ENGINE_BLOB => {
            if handle.parse::<u64>().is_err() {
                return Err(unsupported("MySQL storage handles which aren't IDs"));
            }
        }
        ENGINE_LOCAL_DISK => {
            if let Some(root) = local_disk_root(config)
                && !std::path::Path::new(&root).is_dir()
            {
                return Err(unsupported("local disk storage this host doesn't have"));
            }
        }
        _ => {
            return Err(unsupported(
                "storage engines other than MySQL and local disk",
            ));
        }
    }
    Ok(())
}

/// The `file_transformedfile` rows marking `phid` as a transform: their
/// IDs and originals.
async fn marks_of(database: &Database, phid: &str) -> Result<Vec<(i64, String)>, DestructionError> {
    let sql = format!(
        "SELECT id, originalPHID FROM {} WHERE transformedPHID = ? ORDER BY id",
        database.table("file", "file_transformedfile")
    );
    sqlx::query(&sql)
        .bind(phid)
        .fetch_all(database.pool())
        .await?
        .iter()
        .map(|row| Ok((rows::int(row, "id")?, rows::text(row, "originalPHID")?)))
        .collect()
}

/// `PHID_VOID`: the original of builtin thumbnails.
const PHID_VOID: &str = "PHID-VOID-00000000000000000000";

/// Whether `PhabricatorFileQuery` loads the file `phid`, a transform of
/// the originals of `marks`, for the omnipotent viewer: its original must
/// load (`loadPage()`).
async fn transform_loads(
    database: &Database,
    marks: &[(i64, String)],
) -> Result<bool, DestructionError> {
    let original = match marks {
        [] => return Ok(true),
        [(_, original)] => original,
        // `mpull()` keeps the row MySQL returns last.
        _ => {
            return Err(unsupported(
                "files marked as the transform of several files",
            ));
        }
    };
    if original == PHID_VOID {
        return Ok(true);
    }
    let sql = format!(
        "SELECT builtinKey FROM {} WHERE phid = ?",
        database.table("file", "file")
    );
    let Some(row) = sqlx::query(&sql)
        .bind(original)
        .fetch_optional(database.pool())
        .await?
    else {
        return Ok(false);
    };
    if rows::opt_text(&row, "builtinKey")?.is_none()
        && !marks_of(database, original).await?.is_empty()
    {
        return Err(unsupported("thumbnails of thumbnails"));
    }
    Ok(true)
}

/// The transforms `delete()` deletes with the file `phid`
/// (`withTransforms()`: the files the rows of `phid` name, which load).
async fn plan_thumbnails(
    database: &Database,
    config: &Config,
    phid: &str,
) -> Result<Vec<Thumbnail>, DestructionError> {
    let sql = format!(
        "SELECT f.id, f.phid, f.storageEngine, f.storageHandle, f.builtinKey, t.id AS mark \
         FROM {} f JOIN {} t ON t.transformedPHID = f.phid WHERE t.originalPHID = ? \
         ORDER BY f.id DESC",
        database.table("file", "file"),
        database.table("file", "file_transformedfile")
    );
    let mut thumbnails = Vec::new();
    for row in sqlx::query(&sql)
        .bind(phid)
        .fetch_all(database.pool())
        .await?
    {
        let thumbnail_phid = rows::text(&row, "phid")?;
        if rows::opt_text(&row, "builtinKey")?.is_some() {
            return Err(unsupported("builtin files as transforms"));
        }
        if marks_of(database, &thumbnail_phid).await?.len() != 1 {
            return Err(unsupported(
                "files marked as the transform of several files",
            ));
        }
        let outbound: Option<i64> = sqlx::query_scalar(&format!(
            "SELECT 1 FROM {} WHERE originalPHID = ? LIMIT 1",
            database.table("file", "file_transformedfile")
        ))
        .bind(&thumbnail_phid)
        .fetch_optional(database.pool())
        .await?;
        if outbound.is_some() {
            return Err(unsupported("thumbnails of thumbnails"));
        }
        let storage_engine = rows::text(&row, "storageEngine")?;
        let storage_handle = rows::text(&row, "storageHandle")?;
        check_storage(config, &storage_engine, &storage_handle)?;
        thumbnails.push(Thumbnail {
            id: rows::int(&row, "id")?,
            storage_engine,
            storage_handle,
            mark: rows::int(&row, "mark")?,
        });
    }
    Ok(thumbnails)
}

impl FilePlan {
    /// The file's PHID.
    pub fn phid(&self) -> &str {
        &self.extensions.phid
    }
}

/// A sent mail, ready to be destroyed.
#[derive(Debug, Clone)]
pub struct MailPlan {
    id: i64,
    extensions: Extensions,
}

/// An external file request, ready to be destroyed, with its file when it
/// still loads.
#[derive(Debug, Clone)]
pub struct ExternalRequestPlan {
    id: i64,
    file: Option<FilePlan>,
}

/// The checks of the extensions which would destroy more objects, or
/// archive tasks: left to PHP.
async fn check_object(database: &Database, phid: &str) -> Result<(), DestructionError> {
    let checks = [
        // PhabricatorWorkerDestructionEngineExtension
        (
            database.table("worker", "worker_activetask"),
            "objectPHID",
            "objects with queued tasks",
        ),
        // PhabricatorPasswordDestructionEngineExtension
        (
            database.table("auth", "auth_password"),
            "objectPHID",
            "objects with passwords",
        ),
        // HeraldTranscriptDestructionEngineExtension
        (
            database.table("herald", "herald_transcript"),
            "objectPHID",
            "objects with Herald transcripts",
        ),
    ];
    for (table, column, reason) in checks {
        let found: Option<i64> =
            sqlx::query_scalar(&format!("SELECT 1 FROM {table} WHERE {column} = ? LIMIT 1"))
                .bind(phid)
                .fetch_optional(database.pool())
                .await?;
        if found.is_some() {
            return Err(unsupported(reason));
        }
    }
    Ok(())
}

/// The edges `PhabricatorEdgesDestructionEngineExtension` removes, from
/// the `edge` table of `edge_database` (`None` for objects PHP has no
/// edge table for, like transactions: its query throws and nothing is
/// removed).
async fn load_edges(
    database: &Database,
    phid: &str,
    edge_database: Option<&str>,
) -> Result<Vec<EdgeRow>, DestructionError> {
    let Some(edge_database) = edge_database else {
        return Ok(Vec::new());
    };
    // PhabricatorEdgeQuery's default order.
    let sql = format!(
        "SELECT type, dst FROM {} WHERE src = ? ORDER BY dateCreated DESC, seq DESC",
        database.table(edge_database, "edge")
    );
    let mut removals = Vec::new();
    for row in sqlx::query(&sql)
        .bind(phid)
        .fetch_all(database.pool())
        .await?
    {
        let edge_type = rows::int(&row, "type")?;
        let dst = rows::text(&row, "dst")?;
        removals.push(EdgeRow {
            src: phid.to_owned(),
            edge_type,
            dst: dst.clone(),
        });
        if ONE_WAY_EDGES.contains(&edge_type) {
            continue;
        }
        let Some((_, inverse)) = INVERSE_EDGES.iter().find(|(kind, _)| *kind == edge_type) else {
            return Err(unsupported("edges of types whose inverse isn't known"));
        };
        if edges::edge_database(Phid::new(dst.as_str()).phid_type()).is_none() {
            return Err(unsupported("edges to objects without a known edge table"));
        }
        removals.push(EdgeRow {
            src: dst,
            edge_type: *inverse,
            dst: phid.to_owned(),
        });
    }
    Ok(removals)
}

async fn extensions(
    database: &Database,
    phid: &str,
    flaggable: bool,
    edge_database: Option<&str>,
) -> Result<Extensions, DestructionError> {
    check_object(database, phid).await?;
    Ok(Extensions {
        phid: phid.to_owned(),
        flaggable,
        edges: load_edges(database, phid, edge_database).await?,
    })
}

/// Plans the destruction of the file `phid`, loaded as `loaded` says:
/// `None` when no such file loads.
pub async fn plan_file(
    database: &Database,
    config: &Config,
    phid: &str,
    loaded: Loaded,
) -> Result<Option<FilePlan>, DestructionError> {
    let sql = format!(
        "SELECT id, phid, storageEngine, storageHandle, builtinKey FROM {} WHERE phid = ?",
        database.table("file", "file")
    );
    let Some(row) = sqlx::query(&sql)
        .bind(phid)
        .fetch_optional(database.pool())
        .await?
    else {
        return Ok(None);
    };
    let id = rows::int(&row, "id")?;
    let storage_engine = rows::text(&row, "storageEngine")?;
    let storage_handle = rows::text(&row, "storageHandle")?;
    let builtin = rows::opt_text(&row, "builtinKey")?.is_some();

    // The query hides transforms whose original doesn't load (builtins
    // skip the check).
    let marks = marks_of(database, phid).await?;
    if loaded == Loaded::ThroughQuery && !builtin && !transform_loads(database, &marks).await? {
        return Ok(None);
    }
    let thumbnails = plan_thumbnails(database, config, phid).await?;
    if !thumbnails.is_empty() && !marks.is_empty() {
        return Err(unsupported("thumbnails of thumbnails"));
    }
    check_storage(config, &storage_engine, &storage_handle)?;

    let extensions = extensions(database, phid, true, Some("file")).await?;
    let sql = format!(
        "SELECT id, phid FROM {} WHERE objectPHID = ? ORDER BY id",
        database.table("file", "file_transaction")
    );
    let mut transactions = Vec::new();
    for row in sqlx::query(&sql)
        .bind(phid)
        .fetch_all(database.pool())
        .await?
    {
        let transaction_phid = rows::text(&row, "phid")?;
        let sql = format!(
            "SELECT id, phid FROM {} WHERE transactionPHID = ? ORDER BY id",
            database.table("file", "file_transaction_comment")
        );
        let mut comments = Vec::new();
        for comment in sqlx::query(&sql)
            .bind(&transaction_phid)
            .fetch_all(database.pool())
            .await?
        {
            let comment_phid = rows::text(&comment, "phid")?;
            comments.push((
                rows::int(&comment, "id")?,
                extensions_without_edges(database, &comment_phid).await?,
            ));
        }
        transactions.push(Transaction {
            id: rows::int(&row, "id")?,
            extensions: extensions_without_edges(database, &transaction_phid).await?,
            comments,
        });
    }
    Ok(Some(FilePlan {
        id,
        storage_engine,
        storage_handle,
        thumbnails,
        marks: marks.into_iter().map(|(id, _)| id).collect(),
        extensions,
        transactions,
    }))
}

/// Transactions and their comments: PHP has no edge table for them, and
/// they aren't flaggable.
async fn extensions_without_edges(
    database: &Database,
    phid: &str,
) -> Result<Extensions, DestructionError> {
    extensions(database, phid, false, None).await
}

/// Plans the destruction of the mail with this row ID.
pub async fn plan_mail(
    database: &Database,
    id: i64,
    phid: &str,
    parameters: &Value,
) -> Result<MailPlan, DestructionError> {
    // `loadAttachedFiles()`: the files of the attachments are destroyed
    // first.
    let attachments = parameters.get("attachments").unwrap_or(&Value::Null);
    let has_files = match attachments {
        Value::Array(list) => list.iter().any(attachment_file),
        Value::Object(map) => map.values().any(attachment_file),
        _ => false,
    };
    if has_files {
        return Err(unsupported("mail with attached files"));
    }
    Ok(MailPlan {
        id,
        extensions: extensions(database, phid, false, Some("metamta")).await?,
    })
}

fn attachment_file(attachment: &Value) -> bool {
    attachment.get("filePHID").is_some_and(php::is_truthy)
}

/// Plans the destruction of an external file request; its file is
/// destroyed with it unless it is in `destroyed` (an earlier object of the
/// same batch destroys it), which it is added to.
pub async fn plan_external_request(
    database: &Database,
    config: &Config,
    id: i64,
    file_phid: Option<&str>,
    destroyed: &mut BTreeSet<String>,
) -> Result<ExternalRequestPlan, DestructionError> {
    let mut file = None;
    if let Some(file_phid) = file_phid.filter(|phid| php::is_truthy_str(phid))
        && !destroyed.contains(file_phid)
    {
        file = plan_file(database, config, file_phid, Loaded::Directly).await?;
        if file.is_some() {
            destroyed.insert(file_phid.to_owned());
        }
    }
    Ok(ExternalRequestPlan { id, file })
}

/// `storage.local-disk.path`, as `getLocalDiskFileStorageRoot()` accepts
/// it: `None` when PHP throws (and logs) instead of deleting.
fn local_disk_root(config: &Config) -> Option<String> {
    let root = config.string("storage.local-disk.path")?;
    if root.is_empty() || root == "/" || !root.starts_with('/') {
        return None;
    }
    Some(root.trim_end_matches('/').to_owned())
}

/// Whether `handle` is a local disk handle PHP accepts.
fn local_disk_handle(handle: &str) -> bool {
    let parts: Vec<&str> = handle.split('/').collect();
    let hex = |part: &str, length: usize| {
        part.len() == length
            && part
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    };
    parts.len() == 3 && hex(parts[0], 2) && hex(parts[1], 2) && hex(parts[2], 28)
}

/// `PhabricatorDestructionEngine`: one per task, or per garbage collection
/// batch.
#[derive(Debug, Default)]
pub struct Engine {
    root_log_id: Option<u64>,
}

impl Engine {
    /// The `system_destructionlog` row of `destroyObject()`.
    async fn log(
        &mut self,
        connection: &mut MySqlConnection,
        database: &Database,
        (class, phid, monogram): (&str, Option<&str>, Option<String>),
        now: i64,
    ) -> Result<(), DestructionError> {
        let sql = format!(
            "INSERT INTO {} (objectClass, rootLogID, objectPHID, objectMonogram, epoch) \
             VALUES (?, ?, ?, ?, ?)",
            database.table("system", "system_destructionlog")
        );
        let id = sqlx::query(&sql)
            .bind(class)
            .bind(self.root_log_id)
            .bind(phid)
            .bind(monogram)
            .bind(now)
            .execute(&mut *connection)
            .await?
            .last_insert_id();
        self.root_log_id.get_or_insert(id);
        Ok(())
    }

    /// Destroys a file; returns the local disk files to remove once the
    /// rows are committed.
    async fn destroy_file_rows(
        &mut self,
        connection: &mut MySqlConnection,
        database: &Database,
        config: &Config,
        plan: &FilePlan,
        now: i64,
    ) -> Result<Vec<std::path::PathBuf>, DestructionError> {
        self.log(
            connection,
            database,
            (
                "PhabricatorFile",
                Some(plan.phid()),
                Some(format!("F{}", plan.id)),
            ),
            now,
        )
        .await?;
        // `PhabricatorFile::delete()`: the transforms first, each with the
        // row marking it and its data when unused; then the rows marking
        // the file, the file and its data.
        let marks = database.table("file", "file_transformedfile");
        let file_table = database.table("file", "file");
        let mut remove = Vec::new();
        for thumbnail in &plan.thumbnails {
            sqlx::query(&format!("DELETE FROM {marks} WHERE id = ?"))
                .bind(thumbnail.mark)
                .execute(&mut *connection)
                .await?;
            sqlx::query(&format!("DELETE FROM {file_table} WHERE id = ?"))
                .bind(thumbnail.id)
                .execute(&mut *connection)
                .await?;
            remove.extend(
                delete_data_if_unused(
                    connection,
                    database,
                    config,
                    (&thumbnail.storage_engine, &thumbnail.storage_handle),
                )
                .await?,
            );
        }
        for mark in &plan.marks {
            sqlx::query(&format!("DELETE FROM {marks} WHERE id = ?"))
                .bind(mark)
                .execute(&mut *connection)
                .await?;
        }
        sqlx::query(&format!("DELETE FROM {file_table} WHERE id = ?"))
            .bind(plan.id)
            .execute(&mut *connection)
            .await?;
        remove.extend(
            delete_data_if_unused(
                connection,
                database,
                config,
                (&plan.storage_engine, &plan.storage_handle),
            )
            .await?,
        );
        apply_extensions(connection, database, &plan.extensions).await?;
        // PhabricatorSearchNgramsDestructionEngineExtension
        sqlx::query(&format!(
            "DELETE FROM {} WHERE objectID = ?",
            database.table("file", "file_filename_ngrams")
        ))
        .bind(plan.id)
        .execute(&mut *connection)
        .await?;
        // PhabricatorTransactionsDestructionEngineExtension
        self.destroy_transactions(connection, database, &plan.transactions, now)
            .await?;
        Ok(remove)
    }

    /// `destroyObject()` of a file's transactions, each with its comments.
    async fn destroy_transactions(
        &mut self,
        connection: &mut MySqlConnection,
        database: &Database,
        transactions: &[Transaction],
        now: i64,
    ) -> Result<(), DestructionError> {
        for transaction in transactions {
            self.log(
                connection,
                database,
                (
                    "PhabricatorFileTransaction",
                    Some(&transaction.extensions.phid),
                    None,
                ),
                now,
            )
            .await?;
            for (comment_id, comment) in &transaction.comments {
                self.log(
                    connection,
                    database,
                    (
                        "PhabricatorFileTransactionComment",
                        Some(&comment.phid),
                        None,
                    ),
                    now,
                )
                .await?;
                sqlx::query(&format!(
                    "DELETE FROM {} WHERE id = ?",
                    database.table("file", "file_transaction_comment")
                ))
                .bind(comment_id)
                .execute(&mut *connection)
                .await?;
                apply_extensions(connection, database, comment).await?;
            }
            sqlx::query(&format!(
                "DELETE FROM {} WHERE id = ?",
                database.table("file", "file_transaction")
            ))
            .bind(transaction.id)
            .execute(&mut *connection)
            .await?;
            apply_extensions(connection, database, &transaction.extensions).await?;
        }
        Ok(())
    }

    /// `destroyObject()` of a file.
    pub async fn destroy_file(
        &mut self,
        database: &Database,
        config: &Config,
        plan: &FilePlan,
        now: i64,
    ) -> Result<(), DestructionError> {
        let mut transaction = database.pool().begin().await?;
        let remove = self
            .destroy_file_rows(&mut transaction, database, config, plan, now)
            .await?;
        transaction.commit().await?;
        remove_local_file(remove);
        Ok(())
    }

    /// `destroyObject()` of a mail.
    pub async fn destroy_mail(
        &mut self,
        database: &Database,
        plan: &MailPlan,
        now: i64,
    ) -> Result<(), DestructionError> {
        let mut transaction = database.pool().begin().await?;
        self.log(
            &mut transaction,
            database,
            ("PhabricatorMetaMTAMail", Some(&plan.extensions.phid), None),
            now,
        )
        .await?;
        sqlx::query(&format!(
            "DELETE FROM {} WHERE id = ?",
            database.table("metamta", "metamta_mail")
        ))
        .bind(plan.id)
        .execute(&mut *transaction)
        .await?;
        apply_extensions(&mut transaction, database, &plan.extensions).await?;
        transaction.commit().await?;
        Ok(())
    }

    /// `destroyObject()` of an external file request: its file first.
    pub async fn destroy_external_request(
        &mut self,
        database: &Database,
        config: &Config,
        plan: &ExternalRequestPlan,
        now: i64,
    ) -> Result<(), DestructionError> {
        let mut transaction = database.pool().begin().await?;
        self.log(
            &mut transaction,
            database,
            ("PhabricatorFileExternalRequest", None, None),
            now,
        )
        .await?;
        let mut remove = Vec::new();
        if let Some(file) = &plan.file {
            remove = self
                .destroy_file_rows(&mut transaction, database, config, file, now)
                .await?;
        }
        sqlx::query(&format!(
            "DELETE FROM {} WHERE id = ?",
            database.table("file", "file_externalrequest")
        ))
        .bind(plan.id)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        remove_local_file(remove);
        Ok(())
    }
}

/// `PhabricatorLocalDiskFileStorageEngine::deleteFile()`: errors are
/// logged and ignored, as PHP's `deleteFileDataIfUnused()` does.
fn remove_local_file(paths: Vec<std::path::PathBuf>) {
    for path in paths {
        if path.exists()
            && let Err(error) = std::fs::remove_file(&path)
        {
            tracing::warn!(%error, path = %path.display(), "cannot remove the file's data");
        }
    }
}

/// `deleteFileDataIfUnused()` of the data `(engine, handle)`: the blob row
/// deleted, or the local disk file to remove once the rows are committed.
async fn delete_data_if_unused(
    connection: &mut MySqlConnection,
    database: &Database,
    config: &Config,
    (engine, handle): (&str, &str),
) -> Result<Option<std::path::PathBuf>, DestructionError> {
    let used: Option<i64> = sqlx::query_scalar(&format!(
        "SELECT 1 FROM {} WHERE storageEngine = ? AND storageHandle = ? LIMIT 1",
        database.table("file", "file")
    ))
    .bind(engine)
    .bind(handle)
    .fetch_optional(&mut *connection)
    .await?;
    if used.is_some() {
        return Ok(None);
    }
    match engine {
        ENGINE_BLOB => {
            // A missing blob throws, which PHP logs and ignores.
            sqlx::query(&format!(
                "DELETE FROM {} WHERE id = ?",
                database.table("file", "file_storageblob")
            ))
            .bind(handle)
            .execute(&mut *connection)
            .await?;
            Ok(None)
        }
        ENGINE_LOCAL_DISK => Ok(local_disk_root(config)
            .filter(|_| local_disk_handle(handle))
            .map(|root| std::path::PathBuf::from(format!("{root}/{handle}")))),
        _ => Err(unsupported(
            "storage engines other than MySQL and local disk",
        )),
    }
}

/// The extensions which only delete rows: edges, flags, mail properties,
/// notifications and the search index version.
async fn apply_extensions(
    connection: &mut MySqlConnection,
    database: &Database,
    extensions: &Extensions,
) -> Result<(), DestructionError> {
    let phid = extensions.phid.as_str();
    // PhabricatorEdgesDestructionEngineExtension
    for edge in &extensions.edges {
        editor::delete_edge(connection, database, (&edge.src, edge.edge_type, &edge.dst)).await?;
    }
    // PhabricatorFlagDestructionEngineExtension
    let flag = database.table("flag", "flag");
    if extensions.flaggable {
        sqlx::query(&format!("DELETE FROM {flag} WHERE objectPHID = ?"))
            .bind(phid)
            .execute(&mut *connection)
            .await?;
    }
    sqlx::query(&format!("DELETE FROM {flag} WHERE ownerPHID = ?"))
        .bind(phid)
        .execute(&mut *connection)
        .await?;
    let deletes = [
        // PhabricatorMailPropertiesDestructionEngineExtension
        (
            database.table("metamta", "metamta_mailproperties"),
            "objectPHID",
        ),
        // PhabricatorNotificationDestructionEngineExtension
        (
            database.table("feed", "feed_storynotification"),
            "primaryObjectPHID",
        ),
        // PhabricatorSearchIndexVersionDestructionEngineExtension
        (
            database.table("search", "search_indexversion"),
            "objectPHID",
        ),
    ];
    for (table, column) in deletes {
        sqlx::query(&format!("DELETE FROM {table} WHERE {column} = ?"))
            .bind(phid)
            .execute(&mut *connection)
            .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_local_disk_handles_like_php() {
        assert!(local_disk_handle("ab/cd/0123456789abcdef0123456789ab"));
        assert!(!local_disk_handle("ab/cd/0123456789abcdef0123456789aB"));
        assert!(!local_disk_handle("../cd/0123456789abcdef0123456789ab"));
        assert!(!local_disk_handle("ab/cd/0123456789abcdef0123456789ab/x"));
    }

    #[test]
    fn reads_the_local_disk_root_like_php() {
        let mut config = Config::default();
        let layer = |value: Value| {
            let mut map = serde_json::Map::new();
            map.insert("storage.local-disk.path".to_owned(), value);
            map
        };
        assert_eq!(local_disk_root(&config), None);
        config.push_layer("test", layer(Value::from("/var/files/")));
        assert_eq!(local_disk_root(&config).as_deref(), Some("/var/files"));
        config.push_layer("test", layer(Value::from("relative")));
        assert_eq!(local_disk_root(&config), None);
        config.push_layer("test", layer(Value::from("/")));
        assert_eq!(local_disk_root(&config), None);
    }
}
