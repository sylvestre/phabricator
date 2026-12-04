//! `DifferentialDiffExtractionEngine` for a Git commit: the diff of the
//! commit which closes a revision (`newDiffFromCommit()`), built from what
//! Git gives, then written in PHP's order.
//!
//! `newDiffFromCommit()` reuses an unattached diff of the commit (T10968),
//! else runs, as the omnipotent viewer:
//!
//! 1. `diffusion.rawdiffquery` of the commit (65535 lines of context),
//!    whose output is stored as a temporary file the repository gets
//!    attached ([`crate::file_future`]: no name, no one may see it, 48
//!    hours);
//! 2. `ArcanistDiffParser` on it ([`phab_diff::arcanist`]), nothing for an
//!    empty diff;
//! 3. `diffusion.commitparentsquery`, whose first parent is the base;
//! 4. for each binary change (`attachBinaryFilesToChanges()`, Bug
//!    2095239), `DiffusionFileContentQuery` in process: the new side at the
//!    commit unless the change deletes it, the old side at the parent
//!    unless the change adds it, each a temporary file named after the
//!    path, attached to nothing, whose PHID, size and MIME type go to the
//!    change's metadata (`*:binary-phid`, `*:file:size`,
//!    `*:file:mime-type`);
//! 5. the diff ([`phab_app_differential::commit_diff`]);
//! 6. `attachBinaryFilesToDiff()`: the binary files, newest first, attached
//!    to the diff and without their TTL;
//! 7. the `local:commits` property.
//!
//! Left to PHP: Git failures (PHP raises them), output large enough to be
//! chunked, files [`storage::from_data()`] leaves to PHP (images, other
//! engines, MIME types without `PHAB_MIME_COMMAND`), diffs which are not
//! UTF-8 or which the parser leaves to PHP, commits without their data
//! row, and repositories the import pipeline doesn't handle.

use std::collections::HashMap;

use phab_app_differential::commit_diff::{self, CommitDiff, CommitFields};
use phab_app_files::mime::MimeCommand;
use phab_app_files::storage::{self, Engines, Prepared, Properties};
use phab_conduit::{ApiRequest, Context, MethodError};
use phab_diff::arcanist::{self, ParseError, RawChange, change_type};
use phab_diff::build::FileObject;
use serde_json::{Map, Value, json};

use crate::file_future;
use crate::git::{WorkingCopy, ref_selector};
use crate::import::ImportError;
use crate::import::commit::{Commit, CommitData};
use crate::import::publish::close::CommitRef;
use crate::import::publish::request;
use crate::import::repository::ImportRepository;
use crate::import::text::summarize_commit_message;
use crate::raw_diff_query::DEFAULT_CONTEXT;

/// `ArcanistGitAPI::GIT_MAGIC_ROOT_COMMIT`, the empty tree.
const GIT_MAGIC_ROOT_COMMIT: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
/// `phutil_units('48 hours in seconds')`.
const RELATIVE_TTL: i64 = 48 * 60 * 60;
/// `ArcanistDiffChangeType::FILE_IMAGE`.
const FILE_IMAGE: i64 = 2;
/// `ArcanistDifferentialRevisionHash::HASH_GIT_TREE`.
const HASH_GIT_TREE: &str = "gttr";
/// `PhabricatorFile::attachToObject()`'s mode.
const MODE_ATTACH: &str = "attach";

/// The commit a diff is made of.
pub struct Source<'a> {
    /// Its repository, a Git one.
    pub repository: &'a ImportRepository,
    /// The commit.
    pub commit: &'a Commit,
    /// Its data row.
    pub data: &'a CommitData,
}

/// The diff `newDiffFromCommit()` returns.
pub enum Planned {
    /// An unattached diff of the commit, which is reused: its ID and PHID.
    Existing(i64, String),
    /// A new diff, with the files it stores first.
    New(Box<NewDiff>),
}

/// A new diff of the commit and the temporary files made for it.
pub struct NewDiff {
    /// The output of `diffusion.rawdiffquery`.
    raw_file: Prepared,
    /// The binary files, in the order they are fetched.
    binaries: Vec<Prepared>,
    /// The diff.
    pub diff: CommitDiff,
}

fn unsupported(error: ImportError) -> MethodError {
    match error {
        ImportError::Unsupported(_) => {
            MethodError::Unsupported("what the import pipeline leaves to PHP")
        }
        ImportError::Database(error) => error.into(),
        other => MethodError::internal(other),
    }
}

/// A file of a Git command's output, as `PhabricatorExecFutureFileUploadSource`
/// uploads it: `name`, no one may see it, gone after 48 hours. Output
/// large enough to be chunked is left to PHP.
async fn temporary_file(
    request: &ApiRequest<'_>,
    data: &[u8],
    name: &str,
    mime: Option<&MimeCommand>,
) -> Result<Prepared, MethodError> {
    let engines = Engines::from_config(&request.context.config)?;
    let length = i64::try_from(data.len()).map_err(MethodError::internal)?;
    if engines
        .chunk_threshold()
        .is_some_and(|threshold| length > threshold)
    {
        return Err(MethodError::Unsupported("output stored in chunks"));
    }
    let properties = Properties {
        name: Some(name),
        ttl: Some(request.now + RELATIVE_TTL),
        view_policy: Some("no-one"),
        ..Properties::default()
    };
    storage::from_data(request, data, &properties, mime).await
}

/// Runs `git <argv>`, which must succeed in time: PHP waits for it and
/// raises its failure.
async fn run(copy: &WorkingCopy, argv: Vec<String>) -> Result<Vec<u8>, MethodError> {
    let output = copy
        .exec_with_timeout(argv, None, file_future::DEFAULT_TIMEOUT)
        .await?;
    if !output.success() {
        return Err(MethodError::Unsupported(
            "a Git command which fails (PHP raises its error)",
        ));
    }
    Ok(output.stdout)
}

/// `DiffusionGitRawDiffQuery::newQueryFuture()` of the commit with
/// `DiffusionRawDiffQuery`'s default context.
async fn raw_diff(copy: &WorkingCopy, identifier: &str) -> Result<Vec<u8>, MethodError> {
    let commit = ref_selector(identifier)?;
    let parents = run(
        copy,
        ["log", "-n", "1", "--format=%P", &commit, "--"]
            .map(str::to_owned)
            .to_vec(),
    )
    .await?;
    let against = if parents.trim_ascii().is_empty() {
        GIT_MAGIC_ROOT_COMMIT.to_owned()
    } else {
        format!("{commit}^")
    };
    run(
        copy,
        [
            "diff",
            "-M",
            "-C",
            "--no-ext-diff",
            "--no-color",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            &format!("-U{DEFAULT_CONTEXT}"),
            &against,
            &commit,
            "--",
            ".",
        ]
        .map(str::to_owned)
        .to_vec(),
    )
    .await
}

/// `DiffusionGitFileContentQuery` of `path` at `commit`, run in process:
/// the file's content.
pub async fn file_content(
    copy: &WorkingCopy,
    commit: &str,
    path: &str,
) -> Result<Vec<u8>, MethodError> {
    // `cat-file blob -- %s`: after `--`, no selector check.
    run(
        copy,
        vec![
            "cat-file".to_owned(),
            "blob".to_owned(),
            "--".to_owned(),
            format!("{commit}:{path}"),
        ],
    )
    .await
}

/// `ArcanistDiffParser::parseDiff()` of the raw diff, nothing for an empty
/// one.
fn parse(raw: Vec<u8>) -> Result<Vec<RawChange>, MethodError> {
    if raw.is_empty() {
        return Ok(Vec::new());
    }
    let text = String::from_utf8(raw)
        .map_err(|_| MethodError::Unsupported("diffs which are not UTF-8"))?;
    match arcanist::parse_diff(&text) {
        Ok(changes) => Ok(changes),
        // "Can't parse an empty diff!" fails the task.
        Err(ParseError::Empty) => Err(MethodError::Unsupported("diffs of whitespace")),
        Err(ParseError::Unsupported(what)) => Err(MethodError::Unsupported(what)),
    }
}

/// `ArcanistDiffChangeType::isDeleteChangeType()`.
fn is_delete(kind: i64) -> bool {
    matches!(
        kind,
        change_type::DELETE | change_type::MOVE_AWAY | change_type::MULTICOPY
    )
}

/// `fetchBinaryFileAndAttachMetadata()`: the file of `path` at `commit`,
/// recorded in the change's metadata under `side` (`new` or `old`).
async fn fetch_binary(
    (request, copy, mime): (&ApiRequest<'_>, &WorkingCopy, Option<&MimeCommand>),
    change: &mut RawChange,
    (path, commit): (&str, &str),
    side: &str,
) -> Result<Prepared, MethodError> {
    let data = file_content(copy, commit, path).await?;
    let file = temporary_file(request, &data, file_future::basename(path), mime).await?;
    let metadata = change.metadata.get_or_insert_with(Map::new);
    metadata.insert(format!("{side}:binary-phid"), json!(file.phid().as_str()));
    metadata.insert(format!("{side}:file:size"), json!(file.byte_size()));
    metadata.insert(format!("{side}:file:mime-type"), json!(file.mime_type()));
    Ok(file)
}

/// `attachBinaryFilesToChanges()`: the binary files of the changes, in the
/// order they are fetched.
async fn binary_files(
    tools: (&ApiRequest<'_>, &WorkingCopy, Option<&MimeCommand>),
    changes: &mut [RawChange],
    (identifier, parent): (&str, Option<&str>),
) -> Result<Vec<Prepared>, MethodError> {
    let mut files = Vec::new();
    for change in changes.iter_mut() {
        if change.file_type != arcanist::FILE_BINARY && change.file_type != FILE_IMAGE {
            continue;
        }
        let kind = change.change_type;
        if !is_delete(kind)
            && let Some(path) = change.current_path.clone().filter(|path| !path.is_empty())
        {
            files.push(fetch_binary(tools, change, (&path, identifier), "new").await?);
        }
        if kind != change_type::ADD
            && let Some(parent) = parent
            && let Some(path) = change.old_path.clone().filter(|path| !path.is_empty())
        {
            files.push(fetch_binary(tools, change, (&path, parent), "old").await?);
        }
    }
    Ok(files)
}

/// The `local:commits` property: the commit as arc would describe it, with
/// the tree hash of its ref.
fn local_commits(source: &Source<'_>) -> Result<String, MethodError> {
    let commit_ref = CommitRef::of(source.data).map_err(unsupported)?;
    let mut tree = Value::Null;
    for (kind, value) in &commit_ref.hashes {
        // `getHashType() == HASH_GIT_TREE`, loosely.
        if matches!(kind, Value::String(kind) if kind == HASH_GIT_TREE)
            || *kind == Value::Bool(true)
        {
            tree = value.clone();
        }
    }
    let data = source.data;
    let identifier = &source.commit.identifier;
    let detail = |key: &str| data.detail(key).cloned().unwrap_or(Value::Null);
    let mut commit = Map::new();
    for (key, value) in [
        ("author", detail("authorName")),
        ("commit", json!(identifier)),
        ("rev", json!(identifier)),
        ("tree", tree),
        ("authorEmail", detail("authorEmail")),
        (
            "summary",
            json!(summarize_commit_message(&data.commit_message)),
        ),
        ("message", json!(data.commit_message)),
    ] {
        commit.insert(key.to_owned(), value);
    }
    let mut property = Map::new();
    property.insert(identifier.clone(), Value::Object(commit));
    commit_diff::encode(&Value::Object(property))
}

/// `newDiffFromCommit()` without writing: the diff to reuse, or the new
/// one, made by `acting_phid`. `mime` detects the type of the files.
///
/// # Errors
///
/// [`MethodError::Unsupported`] for what is left to PHP.
pub async fn plan(
    context: &Context,
    source: &Source<'_>,
    (acting_phid, mime): (&str, Option<&MimeCommand>),
    now: i64,
) -> Result<Planned, MethodError> {
    let (repository, commit) = (source.repository, source.commit);
    if let Some((id, phid)) = commit_diff::unattached_diff(&context.database, &commit.phid).await? {
        return Ok(Planned::Existing(id, phid));
    }
    repository.check_supported().map_err(unsupported)?;
    let copy = repository.working_copy().map_err(unsupported)?;
    let request = request(context, Map::new(), now);
    let raw = raw_diff(&copy, &commit.identifier).await?;
    let raw_file = temporary_file(&request, &raw, "", mime).await?;
    let mut changes = parse(raw)?;
    let parents = crate::commit_parents_query::parents(&copy, &commit.identifier).await?;
    let parent = parents.first().map(String::as_str);
    let binaries = binary_files(
        (&request, &copy, mime),
        &mut changes,
        (&commit.identifier, parent),
    )
    .await?;
    // `loadChangesetFiles()` reads the new files.
    let files: HashMap<String, FileObject> = binaries
        .iter()
        .map(|file| {
            (
                file.phid().as_str().to_owned(),
                FileObject {
                    content_hash: Some(file.content_hash().to_owned()),
                },
            )
        })
        .collect();
    let fields = CommitFields {
        repository_phid: repository.phid.clone(),
        commit_phid: commit.phid.clone(),
        author_phid: acting_phid.to_owned(),
        base_revision: parent.map(str::to_owned),
        epoch: commit.epoch,
        description: commit.monogram(repository),
        local_commits: local_commits(source)?,
    };
    let diff = CommitDiff::build(&request, &changes, &files, fields)?;
    Ok(Planned::New(Box::new(NewDiff {
        raw_file,
        binaries,
        diff,
    })))
}

impl NewDiff {
    /// Writes the files, the diff and its property, in PHP's order.
    /// Returns the diff's ID.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn write(
        &self,
        context: &Context,
        repository_phid: &str,
        now: i64,
    ) -> Result<i64, MethodError> {
        let database = &context.database;
        let request = request(context, Map::new(), now);
        let mut transaction = database.pool().begin().await?;
        let connection = &mut *transaction;
        let raw_phid = self
            .raw_file
            .clone()
            .write(connection, database, now)
            .await?;
        phab_db::sqlx::query(&format!(
            "INSERT INTO {} (objectPHID, filePHID, attachmentMode, attacherPHID, dateCreated, \
             dateModified) VALUES (?, ?, ?, NULL, ?, ?) ON DUPLICATE KEY UPDATE attachmentMode = \
             VALUES(attachmentMode), attacherPHID = VALUES(attacherPHID), dateModified = \
             VALUES(dateModified)",
            database.table("file", "file_attachment")
        ))
        .bind(repository_phid)
        .bind(raw_phid.as_str())
        .bind(MODE_ATTACH)
        .bind(now)
        .bind(now)
        .execute(&mut *connection)
        .await?;
        for file in &self.binaries {
            file.clone().write(connection, database, now).await?;
        }
        let id = self.diff.insert(&request, connection).await?;
        // PhabricatorFileQuery's order: the newest file first.
        let attached = self.diff.binary_file_phids();
        for file in self.binaries.iter().rev() {
            let phid = file.phid().as_str();
            if attached.iter().any(|known| known == phid) {
                commit_diff::attach_binary_file(&request, connection, (phid, &self.diff.phid))
                    .await?;
            }
        }
        self.diff
            .insert_properties(&request, connection, id)
            .await?;
        transaction.commit().await?;
        Ok(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deletes_like_arcanist() {
        assert!(is_delete(change_type::DELETE));
        assert!(is_delete(change_type::MOVE_AWAY));
        assert!(is_delete(change_type::MULTICOPY));
        assert!(!is_delete(change_type::COPY_AWAY));
        assert!(!is_delete(change_type::CHANGE));
    }

    #[test]
    fn empty_diffs_have_no_changes() {
        assert_eq!(parse(Vec::new()).unwrap(), Vec::<RawChange>::new());
        assert!(matches!(
            parse(b"\n".to_vec()),
            Err(MethodError::Unsupported(_))
        ));
    }
}
