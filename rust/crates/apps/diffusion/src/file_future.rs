//! `DiffusionFileFutureQuery`: the queries which store a Git command's
//! output as a temporary file the repository gets attached
//! (`diffusion.filecontentquery`, `diffusion.rawdiffquery`), and answer
//! with its PHID (`respondToConduitRequest()`).
//!
//! The file is what `PhabricatorExecFutureFileUploadSource` uploads: named
//! after the path (`basename()`), no one may see it, gone after 48 hours,
//! its MIME type detected.
//!
//! Left to PHP: commands Git fails (PHP raises a `CommandException` whose
//! message quotes the command) or which time out (`tooSlow`, which depends
//! on the host's speed), output large enough to be stored in chunks, the
//! files `file.upload` leaves to PHP (other storage engines, encryption,
//! MIME types without `PHAB_MIME_COMMAND`), and calls which may not write
//! (shadow mode, read-only installs).

use std::time::Duration;

use phab_app_files::mime::MimeCommand;
use phab_app_files::storage::{self, Engines, Properties};
use phab_conduit::{ApiRequest, MethodError};
use serde_json::{Value, json};

use crate::drequest::DiffusionRequest;

/// `phutil_units('48 hours in seconds')`.
const RELATIVE_TTL: i64 = 48 * 60 * 60;
/// `PhabricatorFileAttachment::MODE_ATTACH`.
const MODE_ATTACH: &str = "attach";
/// How long a command may run when the call gives no `timeout`: PHP waits
/// forever, Rust leaves slower commands to PHP.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);

/// The `timeout` and `byteLimit` parameters
/// (`DiffusionFileFutureQuery::getConduitParameters()`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// How long the command may run.
    pub timeout: Duration,
    /// The largest output stored; `None` for no limit.
    pub byte_limit: Option<i64>,
}

/// An `optional int` which is used when truthy.
fn truthy_int(value: Option<&Value>) -> Result<Option<i64>, MethodError> {
    match value {
        None | Some(Value::Null | Value::Bool(false)) => Ok(None),
        Some(Value::Number(number)) => match number.as_i64() {
            Some(0) => Ok(None),
            Some(number) => Ok(Some(number)),
            None => Err(MethodError::Unsupported("an unusual integer parameter")),
        },
        Some(_) => Err(MethodError::Unsupported("an unusual integer parameter")),
    }
}

impl Limits {
    /// The limits of the call.
    pub fn from_request(request: &ApiRequest<'_>) -> Result<Self, MethodError> {
        let timeout = match truthy_int(request.value("timeout"))? {
            None => DEFAULT_TIMEOUT,
            Some(seconds) => Duration::from_secs(
                u64::try_from(seconds)
                    .map_err(|_| MethodError::Unsupported("negative timeouts"))?,
            ),
        };
        Ok(Self {
            timeout,
            byte_limit: truthy_int(request.value("byteLimit"))?,
        })
    }
}

/// PHP's `basename()` of a path.
pub fn basename(path: &str) -> &str {
    let trimmed = path.trim_end_matches('/');
    trimmed.rsplit('/').next().unwrap_or_default()
}

/// Runs `git <argv>` in the working copy, as `executeQuery()` does.
pub async fn run(
    drequest: &DiffusionRequest,
    argv: Vec<String>,
    timeout: Duration,
) -> Result<Vec<u8>, MethodError> {
    run_capped(drequest, argv, timeout, None).await
}

/// How much output [`prepare()`] needs to decide: one byte over the byte
/// limit, or over the chunk threshold (past it the file is PHP's); `None`
/// when neither applies, as PHP reads it all then.
pub fn output_cap(request: &ApiRequest<'_>, limits: &Limits) -> Result<Option<usize>, MethodError> {
    let threshold = Engines::from_config(&request.context.config)?.chunk_threshold();
    let one_over = |bytes: i64| usize::try_from(bytes.max(0)).ok().map(|bytes| bytes + 1);
    Ok([limits.byte_limit, threshold]
        .into_iter()
        .flatten()
        .filter_map(one_over)
        .min())
}

/// [`run()`] which stops reading after `cap` bytes: an output cut there
/// is returned as it is (git stops on the closed pipe, which isn't a
/// failure of the command), and [`prepare()`] finds it too large.
pub async fn run_capped(
    drequest: &DiffusionRequest,
    argv: Vec<String>,
    timeout: Duration,
    cap: Option<usize>,
) -> Result<Vec<u8>, MethodError> {
    let output = match cap {
        Some(cap) => {
            let output = drequest
                .copy
                .exec_capped(argv.clone(), timeout, cap)
                .await?;
            if output.stdout.len() >= cap {
                return Ok(output.stdout);
            }
            output
        }
        None => {
            drequest
                .copy
                .exec_with_timeout(argv.clone(), None, timeout)
                .await?
        }
    };
    if !output.success() {
        return Err(
            command_exception(&argv, &output).unwrap_or(MethodError::Unsupported(
                "a Git command which fails (PHP quotes it in its error)",
            )),
        );
    }
    Ok(output.stdout)
}

/// `CommandException` of `resolvex()`, as Conduit reports it: the exit
/// code, the command (`git` and its arguments), no standard output and
/// the standard error. Only for commands whose arguments
/// `PhutilCommandString` doesn't quote (`[a-zA-Z0-9:/@._+-]+`), and a
/// short standard error PHP's summary neither cuts nor censors (no
/// `://`); `None` otherwise.
fn command_exception(argv: &[String], output: &crate::git::Output) -> Option<MethodError> {
    let plain = |argument: &String| {
        !argument.is_empty()
            && argument
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b":/@._+-".contains(&byte))
    };
    let code = output.status?;
    let stderr = std::str::from_utf8(&output.stderr).ok()?;
    if !argv.iter().all(plain)
        || !output.stdout.is_empty()
        || stderr.is_empty()
        || stderr.len() > 1000
        || stderr.contains("://")
    {
        return None;
    }
    Some(phab_conduit::pager::core_error(format!(
        "Command failed with error #{code}!\nCOMMAND\ngit {}\n\nSTDOUT\n(empty)\n\nSTDERR\n{stderr}",
        argv.join(" ")
    )))
}

/// What `respondToConduitRequest()` stores, before it does: nothing
/// when the output is over the byte limit (`tooHuge`), or the file.
#[derive(Debug, Clone)]
pub enum Upload {
    /// `tooHuge`: the output is over the byte limit.
    TooHuge,
    /// The file, ready to be written.
    File(Box<storage::Prepared>),
}

/// The file `respondToConduitRequest()` would store for the command's
/// output, without writing it (the pages decide what they draw first).
pub async fn prepare(
    request: &ApiRequest<'_>,
    mime: Option<&MimeCommand>,
    (name, data): (&str, &[u8]),
    limits: Limits,
) -> Result<Upload, MethodError> {
    storage::require_writes(request)?;
    let length = i64::try_from(data.len()).map_err(MethodError::internal)?;
    let engines = Engines::from_config(&request.context.config)?;
    let threshold = engines.chunk_threshold();
    // shouldChunkFile() reads past the threshold before anything is
    // written, so a byte limit under it stops the upload before it writes;
    // over it, a chunked file is partly written.
    if let Some(limit) = limits.byte_limit
        && length > limit
    {
        if threshold.is_some_and(|threshold| limit > threshold) {
            return Err(MethodError::Unsupported(
                "chunked output over the byte limit",
            ));
        }
        return Ok(Upload::TooHuge);
    }
    if threshold.is_some_and(|threshold| length > threshold) {
        return Err(MethodError::Unsupported("output stored in chunks"));
    }
    let properties = Properties {
        name: Some(name),
        ttl: Some(request.now + RELATIVE_TTL),
        view_policy: Some("no-one"),
        ..Properties::default()
    };
    Ok(Upload::File(Box::new(
        storage::from_data(request, data, &properties, mime).await?,
    )))
}

/// Writes the file [`prepare()`] made and attaches it to the repository
/// (`attachToObject()`). Returns its PHID.
pub async fn write(
    request: &ApiRequest<'_>,
    drequest: &DiffusionRequest,
    prepared: storage::Prepared,
) -> Result<phab_core::Phid, MethodError> {
    let database = &request.context.database;
    let mut transaction = database.pool().begin().await?;
    let phid = prepared
        .write(&mut transaction, database, request.now)
        .await?;
    phab_db::sqlx::query(&format!(
        "INSERT INTO {} (objectPHID, filePHID, attachmentMode, attacherPHID, dateCreated, \
         dateModified) VALUES (?, ?, ?, NULL, ?, ?) ON DUPLICATE KEY UPDATE attachmentMode = \
         VALUES(attachmentMode), attacherPHID = VALUES(attacherPHID), dateModified = \
         VALUES(dateModified)",
        database.table("file", "file_attachment")
    ))
    .bind(drequest.repository.phid.as_str())
    .bind(phid.as_str())
    .bind(MODE_ATTACH)
    .bind(request.now)
    .bind(request.now)
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    Ok(phid)
}

/// `respondToConduitRequest()` with the command's output: the file, unless
/// the output is over the byte limit.
pub async fn respond(
    request: &ApiRequest<'_>,
    drequest: &DiffusionRequest,
    mime: Option<&MimeCommand>,
    (name, data): (&str, &[u8]),
    limits: Limits,
) -> Result<Value, MethodError> {
    match prepare(request, mime, (name, data), limits).await? {
        Upload::TooHuge => Ok(json!({"tooSlow": false, "tooHuge": true, "filePHID": null})),
        Upload::File(prepared) => {
            let phid = write(request, drequest, *prepared).await?;
            Ok(json!({"tooSlow": false, "tooHuge": false, "filePHID": phid.as_str()}))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_basenames_like_php() {
        assert_eq!(basename("a/b/c.txt"), "c.txt");
        assert_eq!(basename("c.txt"), "c.txt");
        assert_eq!(basename("a/b/"), "b");
        assert_eq!(basename(""), "");
        assert_eq!(basename("/"), "");
    }
}
