//! `diffusion.filecontentquery` (`DiffusionGitFileContentQuery`): a file's
//! content at a commit, stored as a temporary file
//! ([`crate::file_future`]).
//!
//! Ported for Git: every parameter. Left to PHP: what
//! [`crate::file_future`] leaves to it, and values of unusual types.

use std::sync::Arc;

use phab_app_files::mime::MimeCommand;
use phab_conduit::{ApiRequest, MethodError, MethodFuture};

use crate::drequest::DiffusionRequest;
use crate::file_future::{self, Limits};
use crate::query::QueryMethod;
use serde_json::json;

/// `diffusion.filecontentquery`.
pub struct FileContentQuery {
    mime: Option<Arc<MimeCommand>>,
}

impl FileContentQuery {
    /// The method, detecting MIME types with `mime`.
    pub fn new(mime: Option<Arc<MimeCommand>>) -> Self {
        Self { mime }
    }
}

/// The command's output and the file `diffusion.filecontentquery` stores
/// for the request's path and commit, not written yet
/// ([`file_future::write()`] writes it).
pub async fn prepare(
    request: &ApiRequest<'_>,
    drequest: &DiffusionRequest,
    mime: Option<&MimeCommand>,
) -> Result<(file_future::Upload, Vec<u8>), MethodError> {
    let limits = Limits::from_request(request)?;
    let path = drequest.path()?;
    let commit = drequest.commit(request).await?;
    // `cat-file blob -- %s` of `commit:path`, after `--`: no selector
    // check.
    let argv = vec![
        "cat-file".to_owned(),
        "blob".to_owned(),
        "--".to_owned(),
        format!("{commit}:{path}"),
    ];
    let cap = file_future::output_cap(request, &limits)?;
    let data = file_future::run_capped(drequest, argv, limits.timeout, cap).await?;
    let name = file_future::basename(&path);
    let upload = file_future::prepare(request, mime, (name, &data), limits).await?;
    Ok((upload, data))
}

impl QueryMethod for FileContentQuery {
    fn name(&self) -> &'static str {
        "diffusion.filecontentquery"
    }

    fn params(&self) -> &'static [&'static str] {
        &[
            "path",
            "commit",
            "timeout",
            "byteLimit",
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
            match prepare(request, drequest, self.mime.as_deref()).await?.0 {
                file_future::Upload::TooHuge => {
                    Ok(json!({"tooSlow": false, "tooHuge": true, "filePHID": null}))
                }
                file_future::Upload::File(prepared) => {
                    let phid = file_future::write(request, drequest, *prepared).await?;
                    Ok(json!({"tooSlow": false, "tooHuge": false, "filePHID": phid.as_str()}))
                }
            }
        })
    }
}
