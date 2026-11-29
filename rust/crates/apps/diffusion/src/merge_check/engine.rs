//! `RevisionMergeConflictEngine`: a real Git 3-way merge of the stack's
//! tree into the tip of the default branch.
//!
//! The tree is built in a temporary index from the base of the stack
//! (`git read-tree`), with each patch of the stack applied to it
//! (`git apply --cached`, the patches as
//! `DifferentialRawDiffRenderer` makes them in the `git` format, at most
//! [`MAX_PATCH_BYTES`] of hunks for the whole stack), then wrapped in a
//! commit (`git commit-tree`, with a fixed identity) merged with
//! `git merge-tree --write-tree --merge-base=<base>`, whose exit code is
//! the verdict. Objects are written to a temporary directory, with the
//! repository's own as an alternate.
//!
//! Every Git command is killed after [`GIT_TIMEOUT`], as PHP's: a command
//! PHP runs with `resolvex()` fails the check (`command-failed`) then,
//! except where PHP looks for the timeout itself (`git-timeout`).

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use phab_db::{Database, edges, rows};
use phab_diff::git_patch::{self, PatchError};

use super::stack::{self, Stack, StackDiff, StackRevision};
use super::{CheckError, Prepared, Stop, number, reason};
use crate::git::{Output, WorkingCopy};
use crate::import::repository::ImportRepository;

/// `MINIMUM_GIT_VERSION`: `merge-tree --write-tree` needs 2.38 and
/// `--merge-base` 2.40.
const MINIMUM_GIT_VERSION: [u64; 3] = [2, 40, 0];

/// `MAX_PATCH_BYTES`: what the patches of the stack may use.
pub const MAX_PATCH_BYTES: i64 = 64 * 1024 * 1024;

/// `GIT_TIMEOUT_SECONDS`.
pub const GIT_TIMEOUT: Duration = Duration::from_secs(300);

/// `DifferentialMergeConflictStatusField::STATUS_CLEAN`.
pub const STATUS_CLEAN: &str = "clean";
/// `STATUS_CONFLICT`.
pub const STATUS_CONFLICT: &str = "conflict";
/// `STATUS_UNKNOWN`.
pub const STATUS_UNKNOWN: &str = "unknown";

/// `applyDeterministicIdentity()`.
const IDENTITY: [(&str, &str); 6] = [
    ("GIT_AUTHOR_NAME", "Phabricator Merge Check"),
    ("GIT_AUTHOR_EMAIL", "merge-check@phabricator"),
    ("GIT_AUTHOR_DATE", "2000-01-01T00:00:00+0000"),
    ("GIT_COMMITTER_NAME", "Phabricator Merge Check"),
    ("GIT_COMMITTER_EMAIL", "merge-check@phabricator"),
    ("GIT_COMMITTER_DATE", "2000-01-01T00:00:00+0000"),
];

/// What `executeCheck()` returns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckResult {
    /// `status`.
    pub status: &'static str,
    /// `reason`.
    pub reason: String,
    /// `reasonCode`: none for a verdict.
    pub reason_code: Option<&'static str>,
    /// `baseCommit`, of a verdict.
    pub base_commit: Option<String>,
    /// `targetCommit`, of a verdict.
    pub target_commit: Option<String>,
    /// `baseRevisionPHID`: the landed parent whose commit was the base.
    pub base_revision_phid: Option<String>,
    /// `baseDiffCreationMethod`.
    pub base_diff_creation_method: Option<String>,
    /// `baseDiffSourceControlSystem`.
    pub base_diff_source_control_system: Option<String>,
}

/// The scratch object directory, and the repository's own.
struct Scratch {
    directory: tempfile::TempDir,
    alternate: PathBuf,
}

/// The engine, for one revision and diff.
pub struct Engine<'a> {
    database: &'a Database,
    revision: &'a StackRevision,
    diff: &'a StackDiff,
    repository: &'a ImportRepository,
    copy: WorkingCopy,
    stack: Option<Stack>,
    stack_diffs: Option<Vec<StackDiff>>,
    base_from_landed_parent: Option<StackRevision>,
    base_from_first_public_parent: bool,
    scratch: Option<Scratch>,
}

/// `resolvex()`: the output of a command which exited with 0.
fn resolvex(output: Option<Output>) -> Result<Vec<u8>, Stop> {
    match output {
        Some(output) if output.success() => Ok(output.stdout),
        _ => Err(Stop::CommandFailed),
    }
}

/// `trim()` of an output, which must be UTF-8.
fn trimmed(stdout: &[u8]) -> Result<String, Stop> {
    let text = std::str::from_utf8(stdout)
        .map_err(|_| CheckError::unsupported("Git output which is not UTF-8"))?;
    Ok(text
        .trim_matches([' ', '\t', '\n', '\r', '\0', '\x0B'])
        .to_owned())
}

/// `\d+` at the start of `text`, and what follows.
fn leading_number(text: &str) -> Option<(u64, &str)> {
    let digits = text.bytes().take_while(u8::is_ascii_digit).count();
    let value = text.get(..digits).filter(|digits| !digits.is_empty())?;
    Some((value.parse().ok()?, &text[digits..]))
}

/// `\d+\.\d+\.\d+` at the start of `text`.
fn version_at(text: &str) -> Option<[u64; 3]> {
    let (major, text) = leading_number(text)?;
    let (minor, text) = leading_number(text.strip_prefix('.')?)?;
    let (patch, _) = leading_number(text.strip_prefix('.')?)?;
    Some([major, minor, patch])
}

/// `parseGitVersion()`: the `major.minor.patch` of `git --version`, or
/// `0.0.0`.
pub fn parse_git_version(stdout: &str) -> [u64; 3] {
    const NEEDLE: &str = "git version ";
    stdout
        .match_indices(NEEDLE)
        .find_map(|(at, _)| version_at(&stdout[at + NEEDLE.len()..]))
        .unwrap_or([0, 0, 0])
}

/// `getFirstPublicParent()`: the first `firstPublicParent` of the
/// `local:commits` property which is a full hash.
pub fn first_public_parent(local_commits: &serde_json::Value) -> Option<String> {
    let commits: Vec<&serde_json::Value> = match local_commits {
        serde_json::Value::Array(list) => list.iter().collect(),
        serde_json::Value::Object(map) => map.values().collect(),
        _ => return None,
    };
    commits
        .into_iter()
        .filter_map(|commit| commit.as_object())
        .filter_map(|commit| commit.get("firstPublicParent")?.as_str())
        .find(|public| {
            public.len() == 40
                && public
                    .bytes()
                    .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        })
        .map(str::to_owned)
}

impl<'a> Engine<'a> {
    /// The engine for the task's revision, diff and repository, whose
    /// working copy must be on this host.
    pub fn new(database: &'a Database, prepared: &'a Prepared) -> Result<Self, CheckError> {
        let copy = prepared
            .repository
            .working_copy()
            .map_err(|error| CheckError::unsupported(error.to_string()))?;
        Ok(Self {
            database,
            revision: &prepared.revision,
            diff: &prepared.diff,
            repository: &prepared.repository,
            copy,
            stack: None,
            stack_diffs: None,
            base_from_landed_parent: None,
            base_from_first_public_parent: false,
            scratch: None,
        })
    }

    /// `newGitFuture()`: the command, with the scratch object directory
    /// once there is one; `None` when it timed out.
    async fn git(
        &self,
        argv: &[&str],
        env: &[(&str, &OsStr)],
        stdin: Option<Vec<u8>>,
    ) -> Result<Option<Output>, Stop> {
        let mut all: Vec<(&str, &OsStr)> = Vec::new();
        if let Some(scratch) = &self.scratch {
            all.push(("GIT_OBJECT_DIRECTORY", scratch.directory.path().as_os_str()));
            all.push((
                "GIT_ALTERNATE_OBJECT_DIRECTORIES",
                scratch.alternate.as_os_str(),
            ));
        }
        all.extend_from_slice(env);
        let argv = argv.iter().map(|arg| (*arg).to_owned()).collect();
        Ok(self
            .copy
            .exec_with_env(argv, &all, stdin, GIT_TIMEOUT)
            .await
            .map_err(CheckError::from)?)
    }

    /// `getStackDiffs()`: the diffs to apply, bottom-most first, ending
    /// with the task's diff.
    pub async fn stack_diffs(&mut self) -> Result<Vec<StackDiff>, Stop> {
        if let Some(diffs) = &self.stack_diffs {
            return Ok(diffs.clone());
        }
        let stack = stack::load_ancestor_chain(self.database, self.revision).await?;
        let diffs: Vec<StackDiff> = stack
            .chain
            .iter()
            .map(|revision| {
                if revision.phid == self.revision.phid {
                    Some(self.diff.clone())
                } else {
                    revision.active_diff.clone()
                }
            })
            .collect::<Option<_>>()
            .ok_or(Stop::Internal)?;
        self.stack = Some(stack);
        self.stack_diffs = Some(diffs.clone());
        Ok(diffs)
    }

    /// `getStackDiffPHIDs()`.
    pub async fn stack_diff_phids(&mut self) -> Result<Vec<String>, Stop> {
        Ok(self
            .stack_diffs()
            .await?
            .into_iter()
            .map(|diff| diff.phid)
            .collect())
    }

    /// What Rust can't build the patches of: binary changes, multicopies
    /// (which PHP decomposes before it reserves any byte) and unusual
    /// hunks or file modes anywhere in the stack, checked before Git runs. A stack the walk refuses has no patches to build.
    pub async fn check_patches(&mut self) -> Result<(), CheckError> {
        let diffs = match self.stack_diffs().await {
            Ok(diffs) => diffs,
            Err(Stop::Leave(error)) => return Err(error),
            Err(_) => return Ok(()),
        };
        for diff in &diffs {
            let changesets = load_changesets(self.database, diff.id).await?;
            git_patch::to_git_patch(&changesets)
                .map_err(|error| CheckError::unsupported(format!("patches: {error}")))?;
        }
        Ok(())
    }

    /// `resolveTargetTip()`: the commit the default branch points to.
    pub async fn resolve_target_tip(&self) -> Result<String, Stop> {
        let branch = match self.repository.detail("default-branch") {
            None | Some(serde_json::Value::Null) => "master".to_owned(),
            Some(serde_json::Value::String(branch)) if branch.is_empty() => "master".to_owned(),
            Some(serde_json::Value::String(branch)) => branch.clone(),
            Some(_) => {
                return Err(CheckError::unsupported("an unusual default-branch detail").into());
            }
        };
        let selector = format!("refs/heads/{branch}^{{commit}}");
        let stdout = resolvex(
            self.git(&["rev-parse", "--verify", &selector], &[], None)
                .await?,
        )?;
        trimmed(&stdout)
    }

    /// `executeCheck()`.
    pub async fn execute_check(&mut self) -> Result<CheckResult, CheckError> {
        let outcome = self.run_check().await;
        // closeScratchObjectDirectory(): what the check wrote is dropped.
        self.scratch = None;
        match outcome {
            Ok(result) => Ok(result),
            Err(Stop::Reason { code, message }) => {
                Ok(self.new_result(STATUS_UNKNOWN, message, Some(code), None, None))
            }
            Err(Stop::CommandFailed) => Ok(self.new_result(
                STATUS_UNKNOWN,
                "A git command failed while checking mergeability. See the daemon log for \
                 details."
                    .to_owned(),
                Some(reason::COMMAND_FAILED),
                None,
                None,
            )),
            Err(Stop::Internal) => Ok(self.new_result(
                STATUS_UNKNOWN,
                "Mergeability could not be determined. See the daemon log for details.".to_owned(),
                Some(reason::INTERNAL_ERROR),
                None,
                None,
            )),
            Err(Stop::Leave(error)) => Err(error),
        }
    }

    async fn run_check(&mut self) -> Result<CheckResult, Stop> {
        if self.repository.vcs != "git" {
            return Ok(self.new_result(
                STATUS_UNKNOWN,
                "Repository is not a Git repository.".to_owned(),
                Some(reason::NOT_GIT),
                None,
                None,
            ));
        }
        let stack = self.stack_diffs().await?;
        let base = self.resolve_base_commit(&stack).await?;
        let target_tip = self.resolve_target_tip().await?;
        self.require_base_on_fetched_branch(&base, &target_tip)
            .await?;
        // openTemporaryIndex(), then openScratchObjectDirectory().
        let index = temporary_directory("merge-check-index")?;
        let alternate = self.repository_object_directory().await?;
        self.scratch = Some(Scratch {
            directory: temporary_directory("merge-check-objects")?,
            alternate,
        });
        let tree = self
            .synthesize_stack_tree(&base, &index.path().join("index"), &stack)
            .await?;
        let status = self.run_merge(&base, &target_tip, &tree).await?;
        let reason = self.verdict_reason(status, &base, &target_tip)?;
        Ok(self.new_result(status, reason, None, Some(base), Some(target_tip)))
    }

    /// `resolveBaseCommit()` with `selectBaseCommit()`: the recorded base
    /// of the bottom of the stack, the commit which landed the parent the
    /// walk stopped at, or the first public ancestor moz-phab recorded
    /// (unless the walk stopped at a parent).
    async fn resolve_base_commit(&mut self, stack: &[StackDiff]) -> Result<String, Stop> {
        let bottom = stack.first().ok_or(Stop::Internal)?;
        let recorded = bottom.base_revision.clone().filter(|base| !base.is_empty());
        if let Some(recorded) = &recorded
            && self.commit_exists(recorded).await?
        {
            return Ok(recorded.clone());
        }
        if let Some(commit) = self.resolve_landed_parent_commit().await? {
            return Ok(commit);
        }
        let stopped = self.stack.as_ref().and_then(|stack| stack.stop.clone());
        if stopped.is_none()
            && let Some(public) = self.load_first_public_parent(bottom.id).await?
            && self.commit_exists(&public).await?
        {
            self.base_from_first_public_parent = true;
            return Ok(public);
        }
        let Some(recorded) = recorded else {
            return Err(Stop::reason(
                reason::NO_RECORDED_BASE,
                self.describe_diff_problem(0, "has no recorded base revision"),
            ));
        };
        if let Some((code, message)) = stopped {
            return Err(Stop::reason(code, message));
        }
        Err(Stop::reason(
            reason::BASE_MISSING,
            format!(
                "The stack is based on commit \"{recorded}\", which is not present in the \
                 repository."
            ),
        ))
    }

    /// `resolveLandedParentCommit()`: the newest commit of the landed
    /// parent, in the repository, which Git has.
    async fn resolve_landed_parent_commit(&mut self) -> Result<Option<String>, Stop> {
        let Some(parent) = self
            .stack
            .as_ref()
            .and_then(|stack| stack.landed_parent.clone())
        else {
            return Ok(None);
        };
        let commit_phids = edges::load_destination_phids(
            self.database,
            &[phab_core::Phid::new(parent.phid.as_str())],
            &[edges::REVISION_HAS_COMMIT],
            None,
        )
        .await?;
        if commit_phids.is_empty() {
            return Ok(None);
        }
        let sql = format!(
            "SELECT commitIdentifier, epoch FROM {} WHERE phid IN ({}) AND repositoryID = ? \
             ORDER BY id DESC",
            self.database.table("repository", "repository_commit"),
            phab_db::placeholders(commit_phids.len())
        );
        let mut commits: Vec<(String, i64)> = phab_db::bind_all(
            phab_db::sqlx::query(&sql),
            commit_phids.iter().map(phab_core::Phid::as_str),
        )
        .bind(self.repository.id)
        .fetch_all(self.database.pool())
        .await
        .map_err(phab_db::DbError::from)?
        .iter()
        .map(|row| {
            Ok((
                rows::text(row, "commitIdentifier")?,
                rows::int(row, "epoch")?,
            ))
        })
        .collect::<Result<_, phab_db::DbError>>()?;
        // msort() by epoch, which is stable, then array_reverse().
        commits.sort_by_key(|(_, epoch)| *epoch);
        commits.reverse();
        for (identifier, _) in commits {
            if identifier.is_empty() {
                continue;
            }
            if self.commit_exists(&identifier).await? {
                self.base_from_landed_parent = Some(parent);
                return Ok(Some(identifier));
            }
        }
        Ok(None)
    }

    /// `loadFirstPublicParent()`.
    async fn load_first_public_parent(&self, diff_id: i64) -> Result<Option<String>, Stop> {
        let sql = format!(
            "SELECT data FROM {} WHERE diffID = ? AND name = 'local:commits'",
            self.database
                .table("differential", "differential_diffproperty")
        );
        let row = phab_db::sqlx::query(&sql)
            .bind(diff_id)
            .fetch_optional(self.database.pool())
            .await
            .map_err(phab_db::DbError::from)?;
        let Some(row) = row else {
            return Ok(None);
        };
        let data = rows::text(&row, "data")?;
        Ok(serde_json::from_str(&data)
            .ok()
            .and_then(|data| first_public_parent(&data)))
    }

    /// `commitExists()`: `git cat-file -e` exits with 0. A selector Git
    /// would read as a flag is refused by `gitsprintf()`, an exception
    /// the check doesn't catch.
    async fn commit_exists(&self, commit: &str) -> Result<bool, Stop> {
        if commit.starts_with('-') {
            return Err(Stop::Internal);
        }
        let object = format!("{commit}^{{commit}}");
        let output = self.git(&["cat-file", "-e", &object], &[], None).await?;
        Ok(output.is_some_and(|output| output.success()))
    }

    /// `requireBaseOnFetchedBranch()`: the base is an ancestor of the tip,
    /// or on a branch of the working copy.
    async fn require_base_on_fetched_branch(
        &self,
        base: &str,
        target_tip: &str,
    ) -> Result<(), Stop> {
        let ancestor = self
            .git(
                &["merge-base", "--is-ancestor", base, target_tip],
                &[],
                None,
            )
            .await?;
        let Some(ancestor) = ancestor else {
            return Err(Stop::reason(
                reason::GIT_TIMEOUT,
                format!(
                    "\"git merge-base\" did not finish within {} seconds.",
                    number(GIT_TIMEOUT.as_secs())
                ),
            ));
        };
        if ancestor.success() {
            return Ok(());
        }
        let refs = self
            .git(
                &[
                    "for-each-ref",
                    "--contains",
                    base,
                    "--format=%(refname)",
                    "refs/heads/",
                ],
                &[],
                None,
            )
            .await?;
        let Some(refs) = refs else {
            return Err(Stop::reason(
                reason::GIT_TIMEOUT,
                format!(
                    "\"git for-each-ref\" did not finish within {} seconds.",
                    number(GIT_TIMEOUT.as_secs())
                ),
            ));
        };
        // hasContainingBranch().
        if !trimmed(&resolvex(Some(refs))?)?.is_empty() {
            return Ok(());
        }
        Err(Stop::reason(
            reason::BASE_NOT_ANCESTOR,
            format!(
                "The stack is based on commit \"{base}\", which is not on any branch this \
                 repository fetches."
            ),
        ))
    }

    /// `getRepositoryObjectDirectory()`: `git rev-parse --git-path
    /// objects`, relative to the working copy.
    async fn repository_object_directory(&self) -> Result<PathBuf, Stop> {
        let stdout = resolvex(
            self.git(&["rev-parse", "--git-path", "objects"], &[], None)
                .await?,
        )?;
        let path = PathBuf::from(trimmed(&stdout)?);
        let path = if path.is_absolute() {
            path
        } else {
            self.copy.path().join(path)
        };
        Ok(std::fs::canonicalize(&path).unwrap_or(path))
    }

    /// `synthesizeStackTree()`: the tree of the base with every patch of
    /// the stack applied, in a temporary index.
    async fn synthesize_stack_tree(
        &self,
        base: &str,
        index: &Path,
        stack: &[StackDiff],
    ) -> Result<String, Stop> {
        let env = [("GIT_INDEX_FILE", index.as_os_str())];
        resolvex(self.git(&["read-tree", base], &env, None).await?)?;
        let mut remaining = MAX_PATCH_BYTES;
        for (position, diff) in stack.iter().enumerate() {
            let patch = self.render_git_patch(diff, position, remaining).await?;
            if patch.is_empty() {
                return Err(Stop::reason(
                    reason::PATCH_EMPTY,
                    self.describe_diff_problem(position, "produced an empty patch"),
                ));
            }
            remaining -= i64::try_from(patch.len()).unwrap_or(i64::MAX);
            let applied = self
                .git(
                    &["apply", "--cached", "--whitespace=nowarn"],
                    &env,
                    Some(patch.into_bytes()),
                )
                .await?;
            match applied {
                Some(output) if output.success() => {}
                Some(_) => {
                    return Err(Stop::reason(
                        reason::PATCH_DOES_NOT_APPLY,
                        self.describe_diff_problem(
                            position,
                            "does not apply on top of the stack base",
                        ),
                    ));
                }
                None => {
                    return Err(Stop::reason(
                        reason::GIT_TIMEOUT,
                        self.describe_diff_problem(
                            position,
                            &format!(
                                "took longer than {} seconds to apply",
                                number(GIT_TIMEOUT.as_secs())
                            ),
                        ),
                    ));
                }
            }
        }
        let stdout = resolvex(self.git(&["write-tree"], &env, None).await?)?;
        trimmed(&stdout)
    }

    /// `renderGitPatch()`: the diff's patch, in at most `byte_limit` bytes
    /// of hunks.
    async fn render_git_patch(
        &self,
        diff: &StackDiff,
        position: usize,
        byte_limit: i64,
    ) -> Result<String, Stop> {
        let too_large = || {
            Stop::reason(
                reason::PATCH_TOO_LARGE,
                self.describe_diff_problem(
                    position,
                    &format!(
                        "is too large to check (the stack may use at most {} bytes of patch \
                         text)",
                        number(MAX_PATCH_BYTES.unsigned_abs())
                    ),
                ),
            )
        };
        // A limit of zero would mean none.
        if byte_limit < 1 {
            return Err(too_large());
        }
        let changesets = load_changesets(self.database, diff.id).await?;
        let limit = usize::try_from(byte_limit).unwrap_or(usize::MAX);
        match git_patch::to_git_patch_with_limit(&changesets, Some(limit)) {
            Ok(patch) => Ok(patch),
            Err(PatchError::TooLarge) => Err(too_large()),
            Err(error) => Err(CheckError::unsupported(format!("patches: {error}")).into()),
        }
    }

    /// `runMerge()`: the verdict of `git merge-tree`.
    async fn run_merge(
        &self,
        base: &str,
        target_tip: &str,
        tree: &str,
    ) -> Result<&'static str, Stop> {
        // assertModernGit().
        let version = parse_git_version(&trimmed(&resolvex(
            self.git(&["--version"], &[], None).await?,
        )?)?);
        if version < MINIMUM_GIT_VERSION {
            let [major, minor, patch] = version;
            return Err(Stop::reason(
                reason::GIT_TOO_OLD,
                format!(
                    "Merge conflict detection requires git 2.40.0 or newer, but this repository \
                     is using git {major}.{minor}.{patch}."
                ),
            ));
        }
        let identity: Vec<(&str, &OsStr)> = IDENTITY
            .iter()
            .map(|(name, value)| (*name, OsStr::new(*value)))
            .collect();
        let commit = trimmed(&resolvex(
            self.git(
                &["commit-tree", tree, "-p", base, "-m", "merge-check"],
                &identity,
                None,
            )
            .await?,
        )?)?;
        let merge_base = format!("--merge-base={base}");
        let merged = self
            .git(
                &[
                    "merge-tree",
                    "--write-tree",
                    &merge_base,
                    "--name-only",
                    target_tip,
                    &commit,
                ],
                &[],
                None,
            )
            .await?;
        let Some(merged) = merged else {
            return Err(Stop::reason(
                reason::GIT_TIMEOUT,
                format!(
                    "\"git merge-tree\" did not finish within {} seconds.",
                    number(GIT_TIMEOUT.as_secs())
                ),
            ));
        };
        match merged.status {
            Some(0) => Ok(STATUS_CLEAN),
            Some(1) => Ok(STATUS_CONFLICT),
            Some(code) => Err(Stop::reason(
                reason::MERGE_TREE_EXIT,
                format!("Unexpected \"git merge-tree\" exit code: {code}."),
            )),
            None => Err(CheckError::unsupported("a git merge-tree killed by a signal").into()),
        }
    }

    /// `newResult()`.
    fn new_result(
        &self,
        status: &'static str,
        reason: String,
        reason_code: Option<&'static str>,
        base_commit: Option<String>,
        target_commit: Option<String>,
    ) -> CheckResult {
        let base_diff = self.stack_diffs.as_ref().and_then(|diffs| diffs.first());
        CheckResult {
            status,
            reason,
            reason_code,
            base_commit,
            target_commit,
            base_revision_phid: self
                .base_from_landed_parent
                .as_ref()
                .map(|parent| parent.phid.clone()),
            base_diff_creation_method: base_diff.and_then(|diff| diff.creation_method.clone()),
            base_diff_source_control_system: base_diff
                .and_then(|diff| diff.source_control_system.clone()),
        }
    }

    /// `newVerdictReason()`.
    fn verdict_reason(&self, status: &str, base: &str, target_tip: &str) -> Result<String, Stop> {
        let description = self.merge_description(base, target_tip)?;
        Ok(if status == STATUS_CONFLICT {
            format!("Conflicts when {description}.")
        } else {
            format!("Merges cleanly when {description}.")
        })
    }

    /// `newMergeDescription()`.
    fn merge_description(&self, base: &str, target_tip: &str) -> Result<String, Stop> {
        let diffs = self.stack_diffs.as_deref().unwrap_or_default();
        let parent_count = diffs.len().saturating_sub(1);
        let base_name = format_commit_name(base)?;
        let target_name = format_commit_name(target_tip)?;
        let parents = |text: String| {
            if parent_count == 0 {
                text
            } else {
                format!(
                    "{text}, with {} parent revision(s) applied first",
                    number(parent_count as u64)
                )
            }
        };
        if let Some(parent) = &self.base_from_landed_parent {
            return Ok(parents(format!(
                "merged against target branch tip {target_name}, starting from {base_name}, the \
                 commit that landed {}",
                parent.monogram()
            )));
        }
        if self.base_from_first_public_parent {
            let recorded = diffs
                .first()
                .and_then(|diff| diff.base_revision.as_deref())
                .filter(|recorded| !recorded.is_empty());
            let reason = match recorded {
                Some(recorded) => format!(
                    "its recorded base {} is not in the repository",
                    format_commit_name(recorded)?
                ),
                None => "it has no recorded base".to_owned(),
            };
            return Ok(parents(format!(
                "merged against target branch tip {target_name}, starting from {base_name}, the \
                 first public ancestor of the stack, since {reason}"
            )));
        }
        Ok(parents(format!(
            "merged against target branch tip {target_name}, starting from {base_name}"
        )))
    }

    /// `describeDiffProblem()`: names the parent revision at `position`.
    fn describe_diff_problem(&self, position: usize, problem: &str) -> String {
        let revision = self
            .stack
            .as_ref()
            .and_then(|stack| stack.chain.get(position));
        match revision {
            Some(revision) if revision.phid != self.revision.phid => format!(
                "The patch for parent revision {} {problem}.",
                revision.monogram()
            ),
            _ => format!("The patch for this revision {problem}."),
        }
    }
}

/// `Filesystem::createTemporaryDirectory()`; PHP's exception is an
/// internal error of the check.
fn temporary_directory(prefix: &str) -> Result<tempfile::TempDir, Stop> {
    tempfile::Builder::new()
        .prefix(prefix)
        .tempdir()
        .map_err(|_| Stop::Internal)
}

/// `formatCommitName($commit, true)` of a Git repository: the first 12
/// bytes.
fn format_commit_name(commit: &str) -> Result<String, Stop> {
    if commit.len() <= 12 {
        return Ok(commit.to_owned());
    }
    commit
        .get(..12)
        .map(str::to_owned)
        .ok_or_else(|| CheckError::unsupported("a commit name cut inside a character").into())
}

/// The changesets of a diff, in `DifferentialChangesetQuery`'s order.
async fn load_changesets(
    database: &Database,
    diff_id: i64,
) -> Result<Vec<phab_diff::Changeset>, CheckError> {
    phab_diff::storage::load_changesets(database, diff_id)
        .await
        .map_err(|error| match error {
            phab_diff::storage::StorageError::Database(error) => CheckError::Database(error),
            other => CheckError::unsupported(other.to_string()),
        })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn parses_git_versions() {
        assert_eq!(parse_git_version("git version 2.47.3\n"), [2, 47, 3]);
        assert_eq!(
            parse_git_version("git version 2.39.2 (Apple Git-143)"),
            [2, 39, 2]
        );
        assert_eq!(parse_git_version("git version 2.40"), [0, 0, 0]);
        assert_eq!(parse_git_version("nope"), [0, 0, 0]);
        assert!(parse_git_version("git version 2.39.5") < MINIMUM_GIT_VERSION);
        assert!(parse_git_version("git version 2.40.0") >= MINIMUM_GIT_VERSION);
    }

    #[test]
    fn finds_the_first_public_parent() {
        let hash = "0123456789abcdef0123456789abcdef01234567";
        assert_eq!(
            first_public_parent(&json!({"x": {"firstPublicParent": "short"}, "y": {
                "firstPublicParent": hash}})),
            Some(hash.to_owned())
        );
        assert_eq!(
            first_public_parent(&json!([{"firstPublicParent": hash.to_uppercase()}])),
            None
        );
        assert_eq!(first_public_parent(&json!("text")), None);
        assert_eq!(first_public_parent(&json!([[hash]])), None);
    }

    #[test]
    fn formats_commit_names() {
        assert_eq!(
            format_commit_name("81bcc2f65c2b5d5a68333fc3df1f7dfe77482aa4").unwrap(),
            "81bcc2f65c2b"
        );
        assert_eq!(format_commit_name("abc").unwrap(), "abc");
    }
}
