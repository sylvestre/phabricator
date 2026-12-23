//! `diffusion.blame` (`DiffusionBlameConduitAPIMethod` with
//! `DiffusionGitBlameQuery`): the commit of each line of Git paths, from
//! `git blame`.
//!
//! Ported for Git: every parameter but `timeout`, through
//! `diffusion.lastmodifiedquery` as PHP does (and with what it leaves to
//! PHP). PHP keeps blame in the immutable cache, keyed by the commit
//! which last changed the path; entries found in the database cache are
//! answered from it, but Rust doesn't write new ones (the web's blame,
//! [`web_blame()`], does, as PHP's). Left to PHP: a
//! `timeout` (whether Git beats it is up to the host) and values of
//! unusual types.

use phab_conduit::{ApiRequest, MethodError, MethodFuture};
use phab_core::php as core_php;
use serde_json::{Value, json};

use crate::drequest::DiffusionRequest;
use crate::last_modified_query::last_modified;
use crate::php::{self, Array, Key};
use crate::query::QueryMethod;
use crate::{cache, git};

/// `phutil_split_lines()`, keeping line endings.
fn split_lines(text: &str) -> Vec<&str> {
    if text.is_empty() {
        return vec![""];
    }
    let mut lines: Vec<&str> = text.split_inclusive('\n').collect();
    if lines.last() == Some(&"") {
        lines.pop();
    }
    lines
}

/// `resolveBlameFuture()`: the commit of each line.
fn parse_blame(stdout: &str) -> Vec<String> {
    split_lines(stdout)
        .into_iter()
        .map(|line| line.split(' ').next().unwrap_or_default().to_owned())
        .collect()
}

/// The cached blame of each key, from `PhabricatorKeyValueDatabaseCache`
/// (`readCacheData()`).
async fn read_cache(
    request: &ApiRequest<'_>,
    keys: &[(Key, String)],
) -> Result<Vec<(Key, Vec<String>)>, MethodError> {
    let names: Vec<String> = keys.iter().map(|(_, key)| key.clone()).collect();
    let mut cached = Vec::new();
    for ((path, _), data) in keys.iter().zip(cache::read(request, &names).await?) {
        let Some(data) = data else {
            continue;
        };
        let data = php::text(data)?;
        let Some((head, body)) = data.split_once('\n') else {
            return Err(MethodError::Unsupported("an unusual blame cache entry"));
        };
        if head == "raw" {
            cached.push((path.clone(), body.split('\n').map(str::to_owned).collect()));
        }
    }
    Ok(cached)
}

/// `blame(<repository>, <last commit>, <path hash>, raw)`: the immutable
/// cache key of a path's blame (`loadCacheKeys()`), when
/// `diffusion.lastmodifiedquery` knows the commit which last changed it.
async fn cache_keys(
    request: &ApiRequest<'_>,
    drequest: &DiffusionRequest,
    commit: &str,
    paths: &[Key],
) -> Result<Vec<(Key, String)>, MethodError> {
    let map: Vec<(Key, String)> = paths
        .iter()
        .map(|path| (path.clone(), commit.to_owned()))
        .collect();
    let modified = last_modified(request, drequest, &map).await?;
    let repository_id = drequest.repository.id;
    Ok(map
        .iter()
        .filter_map(|(path, _)| {
            let identifier = modified.get(path)?.as_str()?;
            let hash = phab_core::hash::digest_for_index(path.text().as_bytes());
            Some((
                path.clone(),
                format!("blame({repository_id}, {identifier}, {hash}, raw)"),
            ))
        })
        .collect())
}

/// `git blame` of `path` at `commit`.
fn blame_argv(commit: &str, path: &str) -> Result<Vec<String>, MethodError> {
    Ok(vec![
        "--no-pager".to_owned(),
        "blame".to_owned(),
        "--root".to_owned(),
        "-s".to_owned(),
        "-l".to_owned(),
        git::ref_selector(commit)?,
        "--".to_owned(),
        path.to_owned(),
    ])
}

/// The blame of the web's file pages (`DiffusionBlameController::
/// loadBlame()`): `diffusion.blame` of one path with a `timeout`, as
/// `DiffusionBlameQuery` runs it: from the immutable cache, or from Git,
/// whose answer is then cached for 14 days (`writeCacheData()`). `None`
/// when Git fails (PHP's `null`). Git's output (each line of the file
/// with its commit) is read up to `cap` bytes: a larger one, a command
/// which runs out of time (PHP's error) and a read-only install (PHP
/// writes the cache) are left to PHP.
pub async fn web_blame(
    request: &ApiRequest<'_>,
    path: &str,
    timeout: std::time::Duration,
    cap: usize,
) -> Result<Option<Vec<String>>, MethodError> {
    let drequest = DiffusionRequest::from_query(request).await?;
    let commit = drequest.commit(request).await?;
    let key = Key::from_text(path);
    let keys = cache_keys(request, &drequest, &commit, std::slice::from_ref(&key)).await?;
    if let Some((_, lines)) = read_cache(request, &keys).await?.pop() {
        return Ok(Some(lines));
    }
    if request.context.config.is_read_only() {
        return Err(MethodError::Unsupported(
            "blame PHP would cache on a read-only install",
        ));
    }
    let output = drequest
        .copy
        .exec_capped(blame_argv(&commit, path)?, timeout, cap)
        .await?;
    if output.stdout.len() >= cap {
        return Err(MethodError::Unsupported("blame larger than Rust reads"));
    }
    if !output.success() {
        return Ok(None);
    }
    // The commit of each line, before the line itself (whatever its
    // encoding).
    let lines = parse_blame(&String::from_utf8_lossy(&output.stdout));
    let entries: Vec<(String, Vec<u8>)> = keys
        .into_iter()
        .map(|(_, cache_key)| (cache_key, format!("raw\n{}", lines.join("\n")).into_bytes()))
        .collect();
    cache::write(request, &entries, 14 * 24 * 60 * 60).await?;
    Ok(Some(lines))
}

/// `diffusion.blame`.
pub struct Blame;

impl QueryMethod for Blame {
    fn name(&self) -> &'static str {
        "diffusion.blame"
    }

    fn params(&self) -> &'static [&'static str] {
        &[
            "paths",
            "commit",
            "timeout",
            "callsign",
            "repository",
            "branch",
        ]
    }

    fn git<'a>(
        &'a self,
        request: &'a ApiRequest<'a>,
        drequest: &'a DiffusionRequest,
    ) -> MethodFuture<'a> {
        Box::pin(async move {
            let paths: Vec<String> = match request.value("paths") {
                Some(Value::Array(paths)) => paths
                    .iter()
                    .map(|path| path.as_str().map(str::to_owned))
                    .collect::<Option<_>>()
                    .ok_or(MethodError::Unsupported("paths which are not strings"))?,
                _ => return Err(MethodError::Unsupported("paths which are not a list")),
            };
            if request.value("timeout").is_some_and(core_php::is_truthy) {
                return Err(MethodError::Unsupported("blame with a timeout"));
            }
            let commit = drequest.commit(request).await?;

            // loadCacheKeys(), through diffusion.lastmodifiedquery.
            let mut unique: Vec<Key> = Vec::new();
            for path in &paths {
                let key = Key::from_text(path);
                if !unique.contains(&key) {
                    unique.push(key);
                }
            }
            let keys = cache_keys(request, drequest, &commit, &unique).await?;

            let mut blame = Array::new();
            for (path, lines) in read_cache(request, &keys).await? {
                blame.set(path, json!(lines));
            }
            for path in &paths {
                let key = Key::from_text(path);
                if blame.get(&key).is_some() {
                    continue;
                }
                let output = drequest.copy.exec(blame_argv(&commit, path)?, None).await?;
                if output.success() {
                    blame.set(key, json!(parse_blame(&php::text(output.stdout)?)));
                }
            }
            Ok(blame.into_json())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_blame() {
        assert_eq!(parse_blame("abc 1) x\ndef 2) y\n"), ["abc", "def"]);
        assert_eq!(parse_blame("abc 1) x"), ["abc"]);
        assert_eq!(parse_blame(""), [""]);
    }
}
