//! The diff `DifferentialDiffExtractionEngine::newDiffFromCommit()` makes
//! of a commit which closes a revision: its changesets
//! (`DifferentialDiff::newFromRawChanges()` as the omnipotent viewer) and
//! the row `$diff->save()` writes, without an editor (no transaction, no
//! Herald, no publish task), then the `local:commits` property.
//!
//! The diffusion side (`phab_app_diffusion::extraction`) runs Git and
//! stores the files; this module builds and writes the diff itself.

use std::collections::HashMap;

use phab_conduit::{ApiRequest, MethodError};
use phab_core::{Phid, PhidType};
use phab_db::sqlx::MySqlConnection;
use phab_db::{Database, rows};
use phab_diff::arcanist::RawChange;
use phab_diff::build::{self, FileObject, NewChangeset};
use phab_diff::{ChangeType, Changeset, FileType, Hunk};

use crate::diff_editor::{self, ChangesetRow};

/// `DifferentialLintStatus::LINT_AUTO_SKIP` and
/// `DifferentialUnitStatus::UNIT_AUTO_SKIP`.
const STATUS_AUTO_SKIP: i64 = 6;

/// The longest value of a `text255` column.
const TEXT255: usize = 255;

/// What the diff of a commit records of it.
#[derive(Debug, Clone)]
pub struct CommitFields {
    /// `repositoryPHID`.
    pub repository_phid: String,
    /// `commitPHID`.
    pub commit_phid: String,
    /// `authorPHID`: the acting PHID of the worker.
    pub author_phid: String,
    /// `sourceControlBaseRevision`: the commit's first parent, if any.
    pub base_revision: Option<String>,
    /// `dateCreated`: the commit's epoch (Lisk uses the time when falsy).
    pub epoch: i64,
    /// `description`: the commit's monogram.
    pub description: String,
    /// The `local:commits` property, encoded.
    pub local_commits: String,
}

/// A diff of a commit, built but not saved yet.
#[derive(Debug, Clone)]
pub struct CommitDiff {
    /// The PHID it gets.
    pub phid: String,
    /// The changesets, in the order of the parsed changes.
    pub changesets: Vec<NewChangeset>,
    /// `lineCount`.
    pub line_count: i64,
    /// `viewPolicy`: `initializeNewDiff()` of the omnipotent viewer, the
    /// application's default view policy.
    pub view_policy: String,
    /// The columns from the commit.
    pub fields: CommitFields,
}

impl CommitDiff {
    /// `DifferentialDiff::newFromRawChanges()` of `changes`, whose new
    /// binary files are `files` (by PHID, as the omnipotent viewer loads
    /// them), with the commit's `fields`.
    ///
    /// # Errors
    ///
    /// [`MethodError::Unsupported`] for what isn't built or stored like
    /// PHP does.
    pub fn build(
        request: &ApiRequest<'_>,
        changes: &[RawChange],
        files: &HashMap<String, FileObject>,
        fields: CommitFields,
    ) -> Result<Self, MethodError> {
        let built = build::changesets(changes).map_err(diff_editor::unsupported)?;
        let (changesets, line_count) = diff_editor::rebuild_changesets(request, built, files)?;
        // Encoded now, so a value PHP stores its own way is refused before
        // anything is written.
        for changeset in &changesets {
            ChangesetRow::new(changeset)?;
        }
        let too_long = |text: &str| text.chars().count() > TEXT255;
        if too_long(&fields.description)
            || fields.base_revision.as_deref().is_some_and(too_long)
            || fields.author_phid.len() > 64
        {
            return Err(MethodError::Unsupported("values longer than their column"));
        }
        let policies = phab_policy::ApplicationPolicies::from_config(&request.context.config);
        let view_policy = policies
            .custom_policy(
                phab_policy::application::DIFFERENTIAL,
                phab_policy::Capability("differential.default.view"),
                phab_policy::POLICY_USER,
            )
            .to_owned();
        Ok(Self {
            phid: Phid::generate(PhidType::DIFF, None).into_string(),
            changesets,
            line_count,
            view_policy,
            fields,
        })
    }

    /// `getNewFileObjectPHID()` and `getOldFileObjectPHID()` of each
    /// changeset, once each, in order (`attachBinaryFilesToDiff()`).
    pub fn binary_file_phids(&self) -> Vec<String> {
        let mut phids: Vec<String> = Vec::new();
        for changeset in &self.changesets {
            for key in ["new:binary-phid", "old:binary-phid"] {
                let phid = changeset
                    .metadata
                    .as_ref()
                    .and_then(|metadata| metadata.get(key))
                    .and_then(serde_json::Value::as_str);
                if let Some(phid) = phid
                    && !phids.iter().any(|known| known == phid)
                {
                    phids.push(phid.to_owned());
                }
            }
        }
        phids
    }

    /// The changesets as they are once saved, with their hunks, for what
    /// reads them before they are (Herald's diff fields, the comparison
    /// with the revision's diff).
    pub fn as_changesets(&self) -> Vec<Changeset> {
        self.changesets
            .iter()
            .map(|changeset| Changeset {
                id: 0,
                phid: None,
                diff_id: 0,
                old_file: changeset.old_file.clone(),
                filename: changeset.filename.clone(),
                away_paths: changeset
                    .away_paths
                    .as_array()
                    .map(|paths| {
                        paths
                            .iter()
                            .filter_map(|path| path.as_str().map(str::to_owned))
                            .collect()
                    })
                    .unwrap_or_default(),
                change_type: ChangeType::from_value(changeset.change_type),
                file_type: FileType::from_value(changeset.file_type),
                metadata: changeset
                    .metadata
                    .clone()
                    .map_or(serde_json::Value::Null, serde_json::Value::Object),
                old_properties: changeset.old_properties.clone(),
                new_properties: changeset.new_properties.clone(),
                add_lines: changeset.add_lines,
                del_lines: changeset.del_lines,
                hunks: changeset
                    .hunks
                    .iter()
                    .map(|hunk| Hunk {
                        old_offset: hunk.old_offset,
                        old_len: hunk.old_len,
                        new_offset: hunk.new_offset,
                        new_len: hunk.new_len,
                        changes: hunk.changes.clone(),
                    })
                    .collect(),
            })
            .collect()
    }

    /// The paths of the changesets.
    pub fn filenames(&self) -> Vec<String> {
        self.changesets
            .iter()
            .map(|changeset| changeset.filename.clone())
            .collect()
    }

    /// The lines the changesets add and remove.
    pub fn line_counts(&self) -> (i64, i64) {
        self.changesets
            .iter()
            .fold((0, 0), |(added, removed), changeset| {
                (added + changeset.add_lines, removed + changeset.del_lines)
            })
    }

    /// `$diff->save()`: the diff, its changesets and their hunks. Returns
    /// its ID.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn insert(
        &self,
        request: &ApiRequest<'_>,
        connection: &mut MySqlConnection,
    ) -> Result<i64, MethodError> {
        let database = &request.context.database;
        let fields = &self.fields;
        let date_created = if fields.epoch == 0 {
            request.now
        } else {
            fields.epoch
        };
        let id = phab_db::sqlx::query(&format!(
            "INSERT INTO {} (phid, revisionID, authorPHID, repositoryPHID, commitPHID, \
             sourceMachine, sourcePath, sourceControlSystem, sourceControlBaseRevision, \
             sourceControlPath, lintStatus, unitStatus, lineCount, branch, bookmark, \
             creationMethod, repositoryUUID, description, viewPolicy, dateCreated, dateModified) \
             VALUES (?, NULL, ?, ?, ?, NULL, NULL, 'git', ?, NULL, ?, ?, ?, NULL, NULL, \
             'commit', NULL, ?, ?, ?, ?)",
            database.table("differential", "differential_diff")
        ))
        .bind(&self.phid)
        .bind(&fields.author_phid)
        .bind(&fields.repository_phid)
        .bind(&fields.commit_phid)
        .bind(&fields.base_revision)
        .bind(STATUS_AUTO_SKIP)
        .bind(STATUS_AUTO_SKIP)
        .bind(self.line_count)
        .bind(&fields.description)
        .bind(&self.view_policy)
        .bind(date_created)
        .bind(request.now)
        .execute(&mut *connection)
        .await?
        .last_insert_id();
        let id = i64::try_from(id).map_err(MethodError::internal)?;
        for changeset in &self.changesets {
            ChangesetRow::new(changeset)?
                .insert(request, connection, id)
                .await?;
        }
        Ok(id)
    }

    /// The `local:commits` property of the saved diff `id`.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn insert_properties(
        &self,
        request: &ApiRequest<'_>,
        connection: &mut MySqlConnection,
        id: i64,
    ) -> Result<(), MethodError> {
        phab_db::sqlx::query(&format!(
            "INSERT INTO {} (diffID, name, data, dateCreated, dateModified) VALUES (?, ?, ?, ?, ?)",
            request
                .context
                .database
                .table("differential", "differential_diffproperty")
        ))
        .bind(id)
        .bind("local:commits")
        .bind(&self.fields.local_commits)
        .bind(request.now)
        .bind(request.now)
        .execute(&mut *connection)
        .await?;
        Ok(())
    }
}

/// A property's value as Lisk's `phutil_json_encode()` stores it. Floats
/// are left to PHP, which prints them its own way.
///
/// # Errors
///
/// [`MethodError::Unsupported`] for floats.
pub fn encode(value: &serde_json::Value) -> Result<String, MethodError> {
    diff_editor::encode(value)
}

/// A diff `newDiffFromCommit()` made of the commit before and which no
/// revision has: the newest (`withCommitPHIDs()`, `withHasRevision(false)`),
/// which PHP reuses (T10968). Its ID and PHID.
///
/// # Errors
///
/// The database's.
pub async fn unattached_diff(
    database: &Database,
    commit_phid: &str,
) -> Result<Option<(i64, String)>, MethodError> {
    let sql = format!(
        "SELECT id, phid FROM {} WHERE commitPHID = ? AND revisionID IS NULL ORDER BY id DESC \
         LIMIT 1",
        database.table("differential", "differential_diff")
    );
    let row = phab_db::sqlx::query(&sql)
        .bind(commit_phid)
        .fetch_optional(database.pool())
        .await?;
    row.map(|row| Ok((rows::int(&row, "id")?, rows::text(&row, "phid")?)))
        .transpose()
        .map_err(|error: phab_db::DbError| error.into())
}

/// `attachBinaryFilesToDiff()` of one file, in the order of
/// `PhabricatorFileQuery` (newest first): the file is attached to the diff
/// and loses its TTL.
///
/// # Errors
///
/// The database's.
pub async fn attach_binary_file(
    request: &ApiRequest<'_>,
    connection: &mut MySqlConnection,
    (file_phid, diff_phid): (&str, &str),
) -> Result<(), MethodError> {
    let database = &request.context.database;
    phab_db::sqlx::query(&format!(
        "INSERT INTO {} (objectPHID, filePHID, attachmentMode, attacherPHID, dateCreated, \
         dateModified) VALUES (?, ?, 'attach', NULL, ?, ?) ON DUPLICATE KEY UPDATE \
         attachmentMode = VALUES(attachmentMode), attacherPHID = VALUES(attacherPHID), \
         dateModified = VALUES(dateModified)",
        database.table("file", "file_attachment")
    ))
    .bind(diff_phid)
    .bind(file_phid)
    .bind(request.now)
    .bind(request.now)
    .execute(&mut *connection)
    .await?;
    phab_db::sqlx::query(&format!(
        "UPDATE {} SET ttl = NULL, dateModified = ? WHERE phid = ?",
        database.table("file", "file")
    ))
    .bind(request.now)
    .bind(file_phid)
    .execute(&mut *connection)
    .await?;
    Ok(())
}
