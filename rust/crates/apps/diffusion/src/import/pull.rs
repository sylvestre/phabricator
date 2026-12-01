//! `PhabricatorRepositoryPullEngine::pullRepository()` for an observed Git
//! repository: creates the working copy when it is missing (`git init
//! --bare`), compares the refs of the remote and of the working copy (`git
//! ls-remote`, through the fetch rules), deletes the surplus local refs and
//! fetches, then points `HEAD` at the default branch. The remote commands
//! run as `getRemoteCommandFuture()` runs them ([`crate::import::remote`]).
//!
//! Left to PHP: hosted repositories (PHP installs their hooks), working
//! copies to rebuild (PHP destroys a broken one and creates it again),
//! remotes [`crate::import::remote`] doesn't reach, and the shallow
//! fetches of Mozilla's `diffusion.shallow-repos`.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use phab_core::Config;
use phab_db::Database;
use serde_json::{Value, json};

use crate::git::WorkingCopy;
use crate::import::ImportError;
use crate::import::lock::GlobalLock;
use crate::import::remote::{self, Remote};
use crate::import::repository::{CODE_ERROR, CODE_OKAY, ImportRepository, STATUS_INIT};

/// The fetch rules (`getFetchRules()`): the `fetch-rules` detail, a list
/// of ref patterns like `refs/heads/*`.
pub fn fetch_rules(repository: &ImportRepository) -> Result<Vec<String>, ImportError> {
    let unusual = || ImportError::unsupported("fetch rules which are not a list of strings");
    let values: Vec<&Value> = match repository.detail("fetch-rules") {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(rules)) => rules.iter().collect(),
        Some(Value::Object(rules)) => rules.values().collect(),
        Some(value) if !phab_core::php::is_truthy(value) => return Ok(Vec::new()),
        Some(_) => return Err(unusual()),
    };
    values
        .into_iter()
        .map(|rule| match rule {
            Value::String(rule) => Ok(rule.clone()),
            _ => Err(unusual()),
        })
        .collect()
}

/// `getGitRefRules()`: the fetch rules, or every ref.
fn ref_rules(rules: &[String]) -> Vec<String> {
    if rules.is_empty() {
        vec!["refs/*".to_owned()]
    } else {
        rules.to_vec()
    }
}

/// `getGitFetchRules()`: each ref rule `X` as `+X:X`.
fn git_fetch_rules(rules: &[String]) -> Vec<String> {
    ref_rules(rules)
        .iter()
        .map(|rule| format!("+{rule}:{rule}"))
        .collect()
}

/// The checks done before the pull writes anything.
pub fn check(config: &Config, repository: &ImportRepository) -> Result<(), ImportError> {
    repository.check_kind()?;
    if repository.is_hosted() {
        return Err(ImportError::unsupported(
            "a hosted repository, whose hooks PHP installs",
        ));
    }
    if repository.local_path.as_deref().is_none_or(str::is_empty) {
        return Err(ImportError::unsupported(
            "a repository without a local path",
        ));
    }
    fetch_rules(repository)?;
    let shallow = config
        .object("diffusion.shallow-repos")
        .zip(repository.callsign.as_deref())
        .is_some_and(|(map, callsign)| map.contains_key(callsign));
    if shallow {
        return Err(ImportError::unsupported("a shallow repository"));
    }
    remote::remote_uri(repository)?;
    Ok(())
}

/// `loadGitRemoteRefs()`: `git ls-remote` of `remote`, without `HEAD` and
/// the remote's own remotes, sorted by name.
async fn remote_refs(
    remote: &Remote,
    rules: &[String],
    cwd: &Path,
    timeout: Duration,
) -> Result<BTreeMap<String, String>, ImportError> {
    let mut argv = vec!["ls-remote".to_owned(), remote.envelope().to_owned()];
    argv.extend(rules.iter().cloned());
    let output = remote::execx(remote, ("ls-remote", 1), argv, cwd, timeout).await?;
    let stdout = crate::php::text(output.stdout)?;
    let mut map = BTreeMap::new();
    if crate::php::rtrim(&stdout).is_empty() {
        return Ok(map);
    }
    for line in crate::import::text::split_lines(&stdout) {
        let mut fields = line.splitn(2, |character: char| character.is_ascii_whitespace());
        let hash = fields.next().unwrap_or_default();
        let name = fields
            .next()
            .map(|name| name.trim_start_matches(|character: char| character.is_ascii_whitespace()))
            .unwrap_or_default();
        if name == "HEAD" || name.starts_with("refs/remotes/") {
            continue;
        }
        map.insert(name.to_owned(), hash.to_owned());
    }
    Ok(map)
}

/// `pullRepository()`, under the `repo.pull` lock.
pub async fn pull_repository(
    database: &Database,
    config: &Config,
    repository: &ImportRepository,
    log: &mut Vec<String>,
) -> Result<(), ImportError> {
    check(config, repository)?;
    // The credential loads before anything is written, so one Rust can't
    // read is left to PHP.
    let remote = remote::load(database, repository).await?;
    let name = crate::import::lock::repository_lock_name(
        database.namespace(),
        "repo.pull",
        &repository.phid,
    );
    let Some(lock) = GlobalLock::try_lock(database, name).await? else {
        return Err(ImportError::Locked(format!(
            "Another process is currently updating repository \"{}\", skipping pull.",
            repository.display_name()
        )));
    };
    let mut result = pull_with_lock(database, repository, &remote, log).await;
    if let Err(ImportError::Failed(message)) = &result {
        // abortPull(): PHP's message quotes its CommandException, Rust's
        // what Git printed.
        let parameters = json!({
            "message": format!("Pull of '{}' failed: {message}", repository.display_name()),
        });
        if let Err(error) = repository
            .write_status_message(database, STATUS_INIT, Some(CODE_ERROR), &parameters)
            .await
        {
            result = Err(error.into());
        }
    }
    let unlocked = lock.unlock().await;
    result?;
    unlocked
}

async fn pull_with_lock(
    database: &Database,
    repository: &ImportRepository,
    remote: &Remote,
    log: &mut Vec<String>,
) -> Result<(), ImportError> {
    let okay = json!({"message": null});
    let timeout = remote::copy_time_limit(repository);
    if repository.is_read_only() {
        // skipPull() reports success, and the pull goes on.
        let mut message = "Skipping pull on read-only repository.\n\n\
                           This repository is currently in read-only maintenance mode."
            .to_owned();
        if let Some(Value::String(detail)) = repository.detail("read-only-message") {
            message.push_str("\n\n");
            message.push_str(detail);
        }
        log.push(message);
        repository
            .write_status_message(database, STATUS_INIT, Some(CODE_OKAY), &okay)
            .await?;
    }
    let path = repository.local_path.clone().unwrap_or_default();
    create_parent(&path)?;
    if !Path::new(&path).exists() {
        log.push(format!(
            "Creating a new working copy for repository \"{}\".",
            repository.display_name()
        ));
        create_working_copy(remote, &path, timeout).await?;
    }
    log.push(format!(
        "Updating the working copy for repository \"{}\".",
        repository.display_name()
    ));
    let copy = repository.working_copy()?;
    update_working_copy(&copy, repository, remote, &path, timeout, log).await?;
    // updateGitWorkingCopyConfiguration(), errors ignored.
    if !copy.path().join(".git").exists() {
        let _ = copy
            .exec(
                vec![
                    "config".to_owned(),
                    "--".to_owned(),
                    "receive.denyDeleteCurrent".to_owned(),
                    "ignore".to_owned(),
                ],
                None,
            )
            .await;
        let _ = copy
            .exec(
                vec![
                    "symbolic-ref".to_owned(),
                    "HEAD".to_owned(),
                    format!("refs/heads/{}", repository.default_branch()),
                ],
                None,
            )
            .await;
    }
    repository
        .write_status_message(database, STATUS_INIT, Some(CODE_OKAY), &okay)
        .await?;
    Ok(())
}

/// The parent directory of the working copy, created with mode 0755 when
/// it is missing.
fn create_parent(path: &str) -> Result<(), ImportError> {
    use std::os::unix::fs::DirBuilderExt as _;
    let Some(parent) = Path::new(path).parent() else {
        return Ok(());
    };
    if parent.as_os_str().is_empty() || parent.exists() {
        return Ok(());
    }
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o755)
        .create(parent)
        .map_err(|error| {
            ImportError::Failed(format!(
                "Failed to create directory \"{}\": {error}",
                parent.display()
            ))
        })
}

/// `executeGitCreate()`: an empty bare repository (`git init --bare`, a
/// remote command), whatever the fetch rules.
async fn create_working_copy(
    remote: &Remote,
    path: &str,
    timeout: Duration,
) -> Result<(), ImportError> {
    let trimmed = path.trim_end_matches('/');
    let cwd = Path::new(trimmed)
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("/"));
    remote::execx(
        remote,
        ("init --bare --", 3),
        vec![
            "init".to_owned(),
            "--bare".to_owned(),
            "--".to_owned(),
            trimmed.to_owned(),
        ],
        cwd,
        timeout,
    )
    .await?;
    Ok(())
}

/// `executeGitUpdate()`, once the working copy exists.
async fn update_working_copy(
    copy: &WorkingCopy,
    repository: &ImportRepository,
    remote: &Remote,
    path: &str,
    timeout: Duration,
    log: &mut Vec<String>,
) -> Result<(), ImportError> {
    // What Git says before the first ref is read: a broken working copy is
    // left to PHP, which destroys it and creates it again.
    check_repository_root(copy).await?;
    let rules = ref_rules(&fetch_rules(repository)?);
    if let Some(rule) = rules.iter().find(|rule| rule.starts_with('-')) {
        return Err(ImportError::Failed(format!(
            "Refusing to list potentially dangerous ref (\"{rule}\") beginning with \"-\"."
        )));
    }
    let remote_refs = remote_refs(remote, &rules, copy.path(), timeout).await?;
    // The local refs: every ref, the working copy's path as the remote.
    let local = Remote::local(path);
    let mut local_refs = remote_refs_of(&local, copy.path(), timeout).await?;
    let surplus: Vec<String> = local_refs
        .keys()
        .filter(|name| !remote_refs.contains_key(*name))
        .cloned()
        .collect();
    if !surplus.is_empty() {
        log.push(format!(
            "Found {} surplus local ref(s) to delete.",
            surplus.len()
        ));
    }
    for name in surplus {
        log.push(format!(
            "Deleting surplus local ref \"{name}\" (\"{}\").",
            local_refs[&name]
        ));
        // `%R`: a ref name Git could read as a flag is refused.
        let selector = crate::git::ref_selector(&name)?;
        copy.exec(
            vec![
                "update-ref".to_owned(),
                "-d".to_owned(),
                selector,
                "--".to_owned(),
            ],
            None,
        )
        .await?;
        local_refs.remove(&name);
    }
    if remote_refs == local_refs {
        log.push("Skipping fetch because local and remote refs are already identical.".to_owned());
        return Ok(());
    }
    log.push(ref_differences(&remote_refs, &local_refs));
    // `git ft`: the alias of `fetch` in Mozilla's image.
    let mut argv = vec![
        "fetch".to_owned(),
        "--no-tags".to_owned(),
        "--update-head-ok".to_owned(),
        "--".to_owned(),
        remote.envelope().to_owned(),
    ];
    argv.extend(git_fetch_rules(&fetch_rules(repository)?));
    remote::execx(
        remote,
        ("ft --no-tags --update-head-ok --", 4),
        argv,
        copy.path(),
        timeout,
    )
    .await?;
    Ok(())
}

/// The local refs: `git ls-remote` of the working copy's own path, without
/// rules.
async fn remote_refs_of(
    local: &Remote,
    cwd: &Path,
    timeout: Duration,
) -> Result<BTreeMap<String, String>, ImportError> {
    remote_refs(local, &[], cwd, timeout).await
}

/// `logRefDifferences()`: the refs which differ, local ones first
/// (`$local + $remote`).
fn ref_differences(remote: &BTreeMap<String, String>, local: &BTreeMap<String, String>) -> String {
    let mut names: Vec<&String> = local.keys().collect();
    names.extend(remote.keys().filter(|name| !local.contains_key(*name)));
    let null = "<null>".to_owned();
    let mut lines = vec!["Updating repository after detecting ref differences:".to_owned()];
    for name in names {
        let remote_ref = remote.get(name).unwrap_or(&null);
        let local_ref = local.get(name).unwrap_or(&null);
        if remote_ref != local_ref {
            lines.push(format!(
                "{name} (remote: \"{remote_ref}\", local: \"{local_ref}\")"
            ));
        }
    }
    lines.join("\n")
}

/// The sanity check of `executeGitUpdate()`: the working copy must be the
/// root of a Git repository. PHP destroys and creates again a broken one
/// (or fails with a message quoting the path): left to PHP.
async fn check_repository_root(copy: &WorkingCopy) -> Result<(), ImportError> {
    let output = copy
        .exec(vec!["rev-parse".to_owned(), "--git-dir".to_owned()], None)
        .await?;
    if !output.success() {
        return Err(ImportError::unsupported(
            "a working copy which is not a Git repository",
        ));
    }
    let stdout = crate::php::text(output.stdout)?;
    let git_dir = stdout.trim_end_matches('\n');
    let resolved = copy.path().join(git_dir);
    let root = std::fs::canonicalize(&resolved).ok();
    let path = std::fs::canonicalize(copy.path()).ok();
    let is_root = root.is_some() && root == path;
    let parent_is_root = root
        .as_ref()
        .and_then(|root| root.parent())
        .map(std::path::Path::to_path_buf)
        .is_some_and(|parent| Some(parent) == path);
    if !(is_root || parent_is_root) {
        return Err(ImportError::unsupported(
            "a working copy inside another Git repository",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrites_fetch_rules_like_php() {
        assert_eq!(git_fetch_rules(&[]), ["+refs/*:refs/*"]);
        assert_eq!(
            git_fetch_rules(&["refs/heads/main".to_owned(), "refs/tags/*".to_owned()]),
            [
                "+refs/heads/main:refs/heads/main",
                "+refs/tags/*:refs/tags/*"
            ]
        );
    }

    #[test]
    fn logs_ref_differences_like_php() {
        let remote = BTreeMap::from([
            ("refs/heads/a".to_owned(), "1".to_owned()),
            ("refs/heads/b".to_owned(), "2".to_owned()),
        ]);
        let local = BTreeMap::from([
            ("refs/heads/b".to_owned(), "3".to_owned()),
            ("refs/heads/c".to_owned(), "4".to_owned()),
        ]);
        assert_eq!(
            ref_differences(&remote, &local),
            "Updating repository after detecting ref differences:\n\
             refs/heads/b (remote: \"2\", local: \"3\")\n\
             refs/heads/c (remote: \"<null>\", local: \"4\")\n\
             refs/heads/a (remote: \"1\", local: \"<null>\")"
        );
    }
}
