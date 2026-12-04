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

/// The revision's active diff (`needActiveDiffs()`: its diff with the
/// highest ID): its ID, PHID and `sourceControlPath`.
///
/// # Errors
///
/// The database's.
pub async fn active_diff(
    database: &Database,
    revision_id: i64,
) -> Result<Option<(i64, String, Option<String>)>, MethodError> {
    let sql = format!(
        "SELECT id, phid, sourceControlPath FROM {} WHERE revisionID = ? ORDER BY id DESC LIMIT 1",
        database.table("differential", "differential_diff")
    );
    let row = phab_db::sqlx::query(&sql)
        .bind(revision_id)
        .fetch_optional(database.pool())
        .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    Ok(Some((
        rows::int(&row, "id")?,
        rows::text(&row, "phid")?,
        rows::opt_text(&row, "sourceControlPath")?,
    )))
}

/// `getAbsoluteRepositoryPath()` of each changeset of a diff whose
/// `sourceControlPath` is `source_path`, without its leading slashes
/// (`ltrim()`), keyed as `isDiffChangedBeforeCommit()` keys them. A path
/// twice in a diff (whose changesets PHP would key in an order of its
/// own) and URI paths are left to PHP.
///
/// # Errors
///
/// [`MethodError::Unsupported`] for those.
pub fn repository_paths<'a>(
    changesets: &'a [Changeset],
    source_path: Option<&str>,
) -> Result<Vec<(String, &'a Changeset)>, MethodError> {
    let base = match source_path {
        None => "/",
        Some(path) if path.is_empty() || path == "0" => "/",
        Some(path) if path.starts_with('/') && !path.contains(['?', '#']) => path,
        Some(_) => return Err(MethodError::Unsupported("diffs of URI paths")),
    };
    let mut paths: Vec<(String, &Changeset)> = Vec::new();
    for changeset in changesets {
        let path = format!(
            "{}/{}",
            base.trim_end_matches('/'),
            changeset.filename.trim_start_matches('/')
        );
        let path = path.trim_start_matches('/').to_owned();
        if paths.iter().any(|(known, _)| *known == path) {
            return Err(MethodError::Unsupported("diffs with a path twice"));
        }
        paths.push((path, changeset));
    }
    Ok(paths)
}

/// `makeChangesWithContext()`: the lines of the hunks within three lines
/// of a change, joined by newlines.
fn changes_with_context(changeset: &Changeset) -> String {
    const LINES: usize = 3;
    let mut kept: Vec<&str> = Vec::new();
    for hunk in &changeset.hunks {
        let lines: Vec<&str> = hunk.changes.split('\n').collect();
        let changed: Vec<usize> = lines
            .iter()
            .enumerate()
            .filter(|(_, line)| matches!(line.as_bytes().first(), Some(b'+' | b'-')))
            .map(|(index, _)| index)
            .collect();
        for (index, line) in lines.iter().enumerate() {
            if changed
                .iter()
                .any(|change| index + LINES >= *change && index <= change + LINES)
            {
                kept.push(line);
            }
        }
    }
    kept.join("\n")
}

/// Whether two values PHP compares with `!=` differ: bytes which differ,
/// unless both may be numeric strings, which PHP compares as numbers
/// (left to PHP).
///
/// # Errors
///
/// [`MethodError::Unsupported`] for numeric strings.
pub fn loosely_differ(a: &[u8], b: &[u8]) -> Result<bool, MethodError> {
    if a == b {
        return Ok(false);
    }
    let numeric = |text: &[u8]| {
        text.iter().any(u8::is_ascii_digit)
            && text
                .iter()
                .all(|byte| b" \t\n\r\x0b\x0c+-.0123456789eE".contains(byte))
    };
    if numeric(a) && numeric(b) {
        return Err(MethodError::Unsupported("contents PHP compares as numbers"));
    }
    Ok(true)
}

/// The text comparison of `isDiffChangedBeforeCommit()`: the old and the
/// new files rebuilt from the changes with their context
/// (`DifferentialHunk::setChanges()`, `makeOldFile()`, `makeNewFile()`),
/// so that changes moved around empty lines compare equal.
///
/// # Errors
///
/// [`MethodError::Unsupported`] for contents PHP compares as numbers.
pub fn texts_differ(new: &Changeset, old: &Changeset) -> Result<bool, MethodError> {
    let hunk = |changes: String| Hunk {
        old_offset: 0,
        old_len: 0,
        new_offset: 0,
        new_len: 0,
        changes,
    };
    let (hunk, vs_hunk) = (
        hunk(changes_with_context(new)),
        hunk(changes_with_context(old)),
    );
    let old_files = (hunk.make_old_file(), vs_hunk.make_old_file());
    if loosely_differ(old_files.0.as_bytes(), old_files.1.as_bytes())? {
        return Ok(true);
    }
    let new_files = (hunk.make_new_file(), vs_hunk.make_new_file());
    loosely_differ(new_files.0.as_bytes(), new_files.1.as_bytes())
}

/// `HarbormasterBuildPlanBehavior::BEHAVIOR_LANDWARNING`'s options.
const LAND_WARNINGS: &[&str] = &["always", "building", "complete", "never"];

/// The build statuses which are complete (`isComplete`); the others,
/// unknown ones too, aren't.
const COMPLETE: &[&str] = &["passed", "failed", "aborted", "error", "deadlocked"];

/// `loadConcerningBuilds()` of the diff `diff_phid`, not strict: the
/// builds of its automatic buildables (newest first, each's newest first)
/// whose plan's "Warn When Landing" asks for a warning and which haven't
/// passed, with their status. Builds whose plan doesn't load are not
/// there (`HarbormasterBuildQuery`).
///
/// # Errors
///
/// [`MethodError::Unsupported`] for unusual plan behaviors.
pub async fn concerning_builds(
    database: &Database,
    diff_phid: &str,
) -> Result<Vec<(String, String)>, MethodError> {
    let sql = format!(
        "SELECT build.phid, build.buildStatus, buildplan.properties FROM {} buildable \
         JOIN {} build ON build.buildablePHID = buildable.phid \
         JOIN {} buildplan ON buildplan.phid = build.buildPlanPHID \
         WHERE buildable.buildablePHID = ? AND buildable.isManualBuildable = 0 \
         ORDER BY buildable.id DESC, build.id DESC",
        database.table("harbormaster", "harbormaster_buildable"),
        database.table("harbormaster", "harbormaster_build"),
        database.table("harbormaster", "harbormaster_buildplan"),
    );
    let found = phab_db::sqlx::query(&sql)
        .bind(diff_phid)
        .fetch_all(database.pool())
        .await?;
    let mut concerning = Vec::new();
    for row in &found {
        let status = rows::text(row, "buildStatus")?;
        let properties = rows::json(row, "properties")?;
        let option = match properties.get("behavior.arc-land") {
            Some(serde_json::Value::String(value)) if LAND_WARNINGS.contains(&value.as_str()) => {
                value.as_str()
            }
            Some(serde_json::Value::Array(_) | serde_json::Value::Object(_)) => {
                return Err(MethodError::Unsupported("unusual plan behaviors"));
            }
            _ => "always",
        };
        let complete = COMPLETE.contains(&status.as_str());
        // "complete" builds are ignored too when not strict: completed
        // builds were in a good state when the user was prompted.
        let ignored = match option {
            "never" | "complete" => true,
            "building" => complete,
            _ => false,
        };
        if ignored || status == "passed" {
            continue;
        }
        concerning.push((rows::text(row, "phid")?, status));
    }
    Ok(concerning)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn changeset(filename: &str, hunks: &[&str]) -> Changeset {
        Changeset {
            id: 0,
            phid: None,
            diff_id: 0,
            old_file: None,
            filename: filename.to_owned(),
            away_paths: Vec::new(),
            change_type: ChangeType::from_value(2),
            file_type: FileType::from_value(1),
            metadata: serde_json::Value::Null,
            old_properties: serde_json::Value::Null,
            new_properties: serde_json::Value::Null,
            add_lines: 0,
            del_lines: 0,
            hunks: hunks
                .iter()
                .map(|changes| Hunk {
                    old_offset: 1,
                    old_len: 0,
                    new_offset: 1,
                    new_len: 0,
                    changes: (*changes).to_owned(),
                })
                .collect(),
        }
    }

    #[test]
    fn keeps_three_lines_of_context() {
        let changes = " 1\n 2\n 3\n 4\n 5\n-6\n+7\n 8\n 9\n 10\n 11\n";
        assert_eq!(
            changes_with_context(&changeset("a", &[changes])),
            " 3\n 4\n 5\n-6\n+7\n 8\n 9\n 10"
        );
        // The trailing empty line is near a change.
        assert_eq!(
            changes_with_context(&changeset("a", &[" 1\n-2\n"])),
            " 1\n-2\n"
        );
    }

    #[test]
    fn changes_moved_around_empty_lines_are_the_same() {
        // PHP's own example: the empty line moved from after to before.
        let old = changeset("a", &["-\n-echo 'test';\n \n"]);
        let new = changeset("a", &[" \n-echo \"test\";\n-\n"]);
        assert!(texts_differ(&new, &old).unwrap());
        let new = changeset("a", &[" \n-echo 'test';\n-\n"]);
        assert!(!texts_differ(&new, &old).unwrap());
        let new = changeset("a", &["+x\n"]);
        assert!(texts_differ(&new, &old).unwrap());
    }

    #[test]
    fn compares_like_php() {
        assert!(!loosely_differ(b"abc", b"abc").unwrap());
        assert!(loosely_differ(b"abc", b"abd").unwrap());
        assert!(loosely_differ(b"1\n", b"1.0\n").is_err());
        assert!(loosely_differ(b"x\n", b"1\n").unwrap());
    }

    #[test]
    fn paths_are_relative_to_the_repository() {
        let changesets = [changeset("/a/b", &[]), changeset("c", &[])];
        let paths: Vec<String> = repository_paths(&changesets, Some("/sub/"))
            .unwrap()
            .into_iter()
            .map(|(path, _)| path)
            .collect();
        assert_eq!(paths, ["sub/a/b", "sub/c"]);
        let paths: Vec<String> = repository_paths(&changesets, None)
            .unwrap()
            .into_iter()
            .map(|(path, _)| path)
            .collect();
        assert_eq!(paths, ["a/b", "c"]);
        assert!(repository_paths(&changesets, Some("svn://x/y")).is_err());
        let twice = [changeset("c", &[]), changeset("/c", &[])];
        assert!(repository_paths(&twice, None).is_err());
    }
}
