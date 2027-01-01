//! A file of a Git repository in the Phabricator style
//! (`DiffusionBrowseController::browseFile()`), at the tip of a branch or
//! at a commit (`browse/<branch>/<path>[;<commit>]`): the header with the
//! path, the commit and branch tags and the search form; the "Last
//! Change" and "Raw File" buttons; the file, stored as PHP stores it
//! (`diffusion.filecontentquery`: a temporary file attached to the
//! repository), in the view of the document engine the request picks
//! (`DiffusionDocumentRenderingEngine::newDocumentView()`, with its "View
//! Options", the blame the page loads, the highlighted lines of `$<lines>`
//! and the `highlight` setting); the "too large" box of files over the
//! chunk threshold; the notices of `follow` and `renamed`; the recent open
//! revisions touching the file. `?view=raw` stores the whole file and
//! redirects to it.
//!
//! Every decision is made before the file is written, so a page left to
//! PHP (`421`) stores nothing. `?before=` redirects to the previous
//! commit of the file (blame's "Skip Past This Commit"); through a commit
//! Diffusion hasn't imported, PHP's unhandled exception page. Left to PHP:
//! what [`super::phabricator`] leaves it, `before` with a line, `lint`,
//! `encode` settings other
//! than ISO-8859-1 and Windows-1252 and text which is not UTF-8 without
//! one (PHP guesses its encoding), JSON PHP explains with a message or whose numbers are floats,
//! Remarkup PHP hasn't cached views of, coverage, the viewer's
//! external editor, `follow` values PHP shows no text for, unusual query
//! strings (lists, repeated keys) and what the storage leaves to PHP
//! ([`phab_app_diffusion::file_future`]: chunks, other engines, MIME types
//! without `PHAB_MIME_COMMAND`, files Git takes more than 10 seconds to
//! read).

use axum::http::HeaderMap;
use axum::response::Response;
use phab_app_diffusion::drequest::DiffusionRequest;
use phab_app_diffusion::file_content_query;
use phab_app_diffusion::file_future::Upload;
use phab_app_files::{self as files, File};
use serde_json::{Map, Value, json};

use super::phabricator::{self, Last};
use super::{Context, Link, Stable};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::files::engines::{self, Engine, Kind, RenderingEngine, SNIPPET_LENGTH, SourceText};
use crate::harbormaster::method_error;
use crate::phui::page::Chrome;
use crate::phui::views::{Button, Header, Icon, ObjectBox};
use crate::phui::{Attrs, Resources, TagView, div};
use crate::revision_list::RevisionList;
use crate::state::WebState;
use crate::viewer::WebUser;

/// How long Git may read the file (`$time_limit`).
const TIME_LIMIT: i64 = 10;

/// What the controller reads of the query string.
#[derive(Debug, Default)]
struct Params {
    /// The pairs, for the "Raw File" link (`$base_uri->alter()`).
    pairs: Vec<(String, String)>,
    view: Option<String>,
    engine: Option<String>,
    encode: Option<String>,
    highlight: Option<String>,
    blame: Option<String>,
    follow: Option<String>,
    renamed: Option<String>,
    grep: Option<String>,
    before: Option<String>,
}

impl Params {
    /// The parameters, or the reason PHP keeps the page.
    fn read(query: Option<&str>) -> Result<Self, PageError> {
        crate::phui::page::ignored_parameters(query, "query parameters")?;
        let mut params = Self::default();
        let mut seen = std::collections::HashSet::new();
        for (key, value) in form_urlencoded::parse(query.unwrap_or_default().as_bytes()) {
            let (key, value) = (key.into_owned(), value.into_owned());
            // PHP reads lists (`a[]=`) and keeps the last of repeated keys;
            // the "Raw File" link keeps them all.
            if key.contains('[') || !seen.insert(key.clone()) {
                return Err(PageError::Fallback("unusual query strings"));
            }
            let slot = match key.as_str() {
                "before" => Some(&mut params.before),
                "lint" => return Err(PageError::Fallback("lint messages of a branch")),
                "view" => Some(&mut params.view),
                "as" => Some(&mut params.engine),
                "encode" => Some(&mut params.encode),
                "highlight" => Some(&mut params.highlight),
                "blame" => Some(&mut params.blame),
                "follow" => Some(&mut params.follow),
                "renamed" => Some(&mut params.renamed),
                "grep" => Some(&mut params.grep),
                _ => None,
            };
            if let Some(slot) = slot {
                *slot = Some(value.clone());
            }
            params.pairs.push((key, value));
        }
        // `if ($follow)`: PHP's notice has a text for two values.
        match params.follow.as_deref() {
            None | Some("" | "0" | "first" | "created") => {}
            Some(_) => return Err(PageError::Fallback("an unusual follow parameter")),
        }
        Ok(params)
    }

    /// `getStr()`: the parameter, PHP's falsy strings as none for the
    /// truthiness tests.
    fn truthy(value: Option<&String>) -> Option<&str> {
        value
            .map(String::as_str)
            .filter(|value| phab_core::php::is_truthy_str(value))
    }
}

/// `rawurlencode()`.
fn raw_encode(text: &str) -> String {
    use std::fmt::Write as _;
    let mut encoded = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            encoded.push(char::from(byte));
        } else {
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    encoded
}

/// `renderFileButton()`'s link: the request URI (`getRequestURI()`: the
/// path escaped again, the query's pairs) with `view=raw` instead of any
/// `view`, last.
fn raw_file_uri(context: &Context, params: &Params) -> String {
    let path = context.current.split('?').next().unwrap_or_default();
    let path = super::uri::escape(&super::uri::decode(path));
    let mut query: Vec<String> = params
        .pairs
        .iter()
        .filter(|(key, _)| key != "view" && key != "__path__")
        .map(|(key, value)| format!("{}={}", raw_encode(key), raw_encode(value)))
        .collect();
    query.push("view=raw".to_owned());
    format!("{path}?{}", query.join("&"))
}

/// `AphrontRequest::parseURILineRange($line, 1000)` of the URI's
/// `$<lines>`; ranges PHP's `(int)` reads oddly (commas) are left to it.
fn line_range(line: Option<&str>) -> Result<Option<(u64, u64)>, PageError> {
    let Some(line) = line.filter(|line| !line.is_empty()) else {
        return Ok(None);
    };
    let mut parts = line.splitn(2, '-');
    let plain = |part: Option<&str>| {
        part.is_some_and(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
    };
    let (first, second) = (parts.next(), parts.next());
    if !plain(first) || (second.is_some() && !plain(second)) {
        return Err(PageError::Fallback("unusual line ranges"));
    }
    engines::parse_lines(line)
}

/// The symbols of the source view (`getSymbolMetadata()`): the
/// repository's symbol sources and itself, the path's last extension
/// and the path.
pub(super) fn symbols(context: &Context) -> Result<Value, PageError> {
    let mut repositories: Vec<Value> = match context.repository.detail("symbol-sources") {
        None | Some(Value::Null | Value::Bool(false)) => Vec::new(),
        Some(Value::Array(sources)) if sources.iter().all(Value::is_string) => sources.clone(),
        Some(_) => return Err(PageError::Fallback("unusual symbol sources")),
    };
    repositories.push(json!(context.repository.phid.as_str()));
    let lang = context.path.rsplit('.').next().unwrap_or_default();
    Ok(json!({
        "repositories": repositories,
        "lang": lang,
        "path": context.path,
    }))
}

/// `loadCoverage()`: whether the branch has coverage of the path, which
/// the source view would show.
pub(super) async fn has_coverage<S: WebState>(
    state: &S,
    context: &Context,
) -> Result<bool, PageError> {
    let database = state.database();
    let branch = phab_db::sqlx::query(&format!(
        "SELECT id FROM {} WHERE repositoryID = ? AND name = ?",
        database.table("repository", "repository_branch")
    ))
    .bind(context.repository.id)
    .bind(&context.branch)
    .fetch_optional(database.pool())
    .await
    .map_err(phab_db::DbError::from)?;
    let Some(branch) = branch else {
        return Ok(false);
    };
    let branch = phab_db::rows::int(&branch, "id")?;
    let normal = phab_app_diffusion::history::normalize_path(&context.path);
    let Some(path_id) = phab_app_diffusion::history::path_id(database, &normal)
        .await
        .map_err(method_error)?
    else {
        // PHP reads a path ID it doesn't have.
        return Err(PageError::Fallback("coverage of a path without an ID"));
    };
    let row = phab_db::sqlx::query(&format!(
        "SELECT coverage FROM {} WHERE branchID = ? AND pathID = ? ORDER BY commitID DESC \
         LIMIT 1",
        database.table("repository", "repository_coverage")
    ))
    .bind(branch)
    .bind(path_id)
    .fetch_optional(database.pool())
    .await
    .map_err(phab_db::DbError::from)?;
    Ok(match row {
        Some(row) => {
            phab_db::rows::opt_text(&row, "coverage")?.is_some_and(|text| !text.is_empty())
        }
        None => false,
    })
}

/// Whether the viewer has an external editor (`PhabricatorEditorURIEngine::
/// newForViewer()`), whose "Open File" button is left to PHP.
async fn has_editor<S: WebState>(state: &S, viewer: &WebUser) -> Result<bool, PageError> {
    if viewer.is_anonymous() {
        return Ok(false);
    }
    let database = state.database();
    let preferences = phab_app_settings::preferences::load(database, &viewer.user.phid)
        .await
        .map_err(crate::harbormaster::internal)?;
    let global = phab_app_settings::preferences::load_global(database)
        .await
        .map_err(crate::harbormaster::internal)?;
    Ok(
        crate::hovercard::setting(&preferences, global.as_ref(), "editor")
            .is_some_and(|value| phab_core::php::is_truthy(&value)),
    )
}

/// The request `diffusion.filecontentquery` gets
/// (`callConduitWithDiffusionRequest()`), which may write, and its
/// Diffusion request.
async fn content_request<'a, S: WebState>(
    (state, viewer): (&S, &WebUser),
    edit_context: &'a phab_conduit::Context,
    context: &Context,
    (commit, limits): (&str, Option<i64>),
) -> Result<(phab_conduit::ApiRequest<'a>, DiffusionRequest), PageError> {
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    // The stored file is loaded with the viewer (PHP's "Failed to load
    // content file!" when they can't see Files): attached to a repository
    // they see, it is visible exactly when Files is.
    if !viewer
        .can_see_applications(state, &["PhabricatorFilesApplication"])
        .await?
        .iter()
        .all(|visible| *visible)
    {
        return Err(PageError::Fallback("viewers who can't see Files"));
    }
    let mut params = Map::new();
    params.insert(
        "repository".to_owned(),
        json!(context.repository.phid.as_str()),
    );
    params.insert("branch".to_owned(), json!(context.branch));
    params.insert("commit".to_owned(), json!(commit));
    params.insert("path".to_owned(), json!(context.path));
    if let Some(byte_limit) = limits {
        params.insert("timeout".to_owned(), json!(TIME_LIMIT));
        params.insert("byteLimit".to_owned(), json!(byte_limit));
    }
    let request = crate::web_edit::request(state, edit_context, viewer, params);
    let drequest = DiffusionRequest::from_query(&request)
        .await
        .map_err(method_error)?;
    Ok((request, drequest))
}

/// `ArcanistDiffChangeType::TYPE_ADD` and `TYPE_MOVE_HERE`.
const CHANGE_ADD: i64 = 1;
const CHANGE_MOVE_HERE: i64 = 6;

/// `loadParentCommitOf()`: the first parent of `commit`
/// (`diffusion.commitparentsquery`, whose failures are PHP's).
async fn first_parent(context: &Context, commit: &str) -> Result<Option<String>, PageError> {
    let parents = context
        .call(
            &phab_app_diffusion::query::Query(
                phab_app_diffusion::commit_parents_query::CommitParentsQuery,
            ),
            json!({"commit": commit}),
        )
        .await?;
    // `head()` of `preg_split()`, which gives `''` for a root commit:
    // PHP's `if ($parent)`.
    Ok(parents
        .as_array()
        .and_then(|parents| parents.first())
        .and_then(Value::as_str)
        .filter(|parent| phab_core::php::is_truthy_str(parent))
        .map(str::to_owned))
}

/// `DiffusionRenameHistoryQuery`'s `loadCommitId()` and
/// `loadCommitSequence()`: the commit's ID and its first path change's
/// sequence. A commit Diffusion hasn't imported is PHP's fatal error
/// (`getID()` of the null `executeOne()` gives), which Rust draws as PHP's
/// unhandled exception page; one without path changes is PHP's type error,
/// left to PHP.
async fn commit_sequence<S: WebState>(
    state: &S,
    context: &Context,
    identifier: &str,
) -> Result<(i64, i64), PageError> {
    // `withIdentifiers()` matches a prefix too: only full hashes are
    // looked up exactly.
    if identifier.len() != 40 || !identifier.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(PageError::Fallback("abbreviated commit hashes"));
    }
    let database = state.database();
    let commit = super::commits::load(
        database,
        context.repository.id,
        super::commits::Identifiers::Exact(&[identifier.to_owned()]),
    )
    .await?
    .pop()
    .ok_or_else(|| {
        let mut controller =
            crate::error_pages::Controller::new(&super::dialogs::DIFFUSION_DIALOG, "/diffusion/");
        controller.required = super::CONTEXT_RESOURCES;
        crate::error_pages::Unhandled::raised(
            "Error",
            "Call to a member function getID() on null",
            controller,
        )
    })?;
    let sequence = sequence_of(state, context, commit.id).await?;
    Ok((commit.id, sequence))
}

async fn sequence_of<S: WebState>(
    state: &S,
    context: &Context,
    commit_id: i64,
) -> Result<i64, PageError> {
    let database = state.database();
    let row = phab_db::sqlx::query(&format!(
        "SELECT commitSequence FROM {} WHERE repositoryID = ? AND commitID = ? LIMIT 1",
        database.table("repository", "repository_pathchange")
    ))
    .bind(context.repository.id)
    .bind(commit_id)
    .fetch_optional(database.pool())
    .await
    .map_err(phab_db::DbError::from)?
    .ok_or(PageError::Fallback("commits without path changes"))?;
    Ok(phab_db::rows::int(&row, "commitSequence")?)
}

/// `DiffusionRenameHistoryQuery::loadOldFilename()` from `old_commit` to
/// the page's commit: the path the file had then, and whether it was
/// created since (`getWasCreated()`).
async fn old_filename<S: WebState>(
    state: &S,
    context: &Context,
    old_commit: &str,
) -> Result<(Option<String>, bool), PageError> {
    let database = state.database();
    let (_, old_sequence) = commit_sequence(state, context, old_commit).await?;
    let mut path = Some(format!("/{}", context.path));
    let (mut commit_id, _) = commit_sequence(state, context, &context.commit().await?).await?;
    let sql = format!(
        "SELECT pc.changeType, pc.targetCommitID, tp.path FROM {path} p \
         JOIN {change} pc ON p.id = pc.pathID LEFT JOIN {path} tp ON pc.targetPathID = tp.id \
         WHERE p.pathHash = ? AND pc.repositoryID = ? AND pc.changeType IN (?, ?) \
         AND pc.commitSequence BETWEEN ? AND ? ORDER BY pc.commitSequence DESC LIMIT 1",
        path = database.table("repository", "repository_path"),
        change = database.table("repository", "repository_pathchange"),
    );
    // PHP follows the renames as long as there are; a chain longer than
    // this is left to it.
    for _ in 0..1000 {
        let Some(current) = path.clone() else {
            return Ok((None, false));
        };
        let sequence = sequence_of(state, context, commit_id).await?;
        let hash = hex::encode(<md5::Md5 as md5::Digest>::digest(current.as_bytes()));
        let change = phab_db::sqlx::query(&sql)
            .bind(hash)
            .bind(context.repository.id)
            .bind(CHANGE_MOVE_HERE)
            .bind(CHANGE_ADD)
            .bind(old_sequence)
            .bind(sequence)
            .fetch_optional(database.pool())
            .await
            .map_err(phab_db::DbError::from)?;
        let Some(change) = change else {
            return Ok((path, false));
        };
        if phab_db::rows::int(&change, "changeType")? == CHANGE_ADD {
            return Ok((path, true));
        }
        commit_id = phab_db::rows::opt_int(&change, "targetCommitID")?
            .ok_or(PageError::Fallback("renames without a target commit"))?;
        path = phab_db::rows::opt_text(&change, "path")?;
        if path.as_deref() == Some("") {
            return Ok((path, false));
        }
    }
    Err(PageError::Fallback("rename chains PHP follows further"))
}

/// `buildBeforeResponse()`: the history's "previous commit" of the file
/// (blame's "Skip Past This Commit"), a redirect to the file at the
/// parent of `before`, followed through renames, with PHP's notices when
/// the history stops there. With a line, PHP finds the line's place in
/// the raw diff it stores (`diffusion.rawdiffquery`): left to it.
async fn before_redirect<S: WebState>(
    state: &S,
    headers: &HeaderMap,
    context: &Context,
    before: &str,
) -> Result<Response, PageError> {
    let parent = first_parent(context, before).await?;
    let (mut old, mut was_created) = (None, false);
    if let Some(parent) = &parent
        && let Some(grandparent) = first_parent(context, parent).await?
    {
        (old, was_created) = old_filename(state, context, &grandparent).await?;
    }
    let (target, follow) = match (&parent, was_created) {
        (_, true) => (before.to_owned(), Some("created")),
        (Some(parent), false) => (parent.clone(), None),
        (None, false) => (before.to_owned(), Some("first")),
    };
    if follow.is_none() && context.line.as_deref().is_some_and(|line| !line.is_empty()) {
        return Err(PageError::Fallback("the previous commit of a line"));
    }
    let mut path = context.path.clone();
    let mut renamed = None;
    if let Some(old) = old
        && old != format!("/{}", context.path)
    {
        renamed = Some(path);
        path = old;
    }
    let mut uri = super::uri::generate(
        &context.repository,
        "browse",
        super::uri::Target {
            path: &path,
            branch: &context.branch,
            commit: &target,
            line: "",
        },
    );
    let mut query = Vec::new();
    if let Some(renamed) = renamed {
        query.push(format!("renamed={}", raw_encode(&renamed)));
    }
    if let Some(follow) = follow {
        query.push(format!("follow={follow}"));
    }
    if !query.is_empty() {
        uri = format!("{uri}?{}", query.join("&"));
    }
    let location = state.config().uri(&uri).unwrap_or(uri);
    Ok(styled(crate::raw_diff::redirect(state, headers, &location)))
}

/// A redirect marked as drawn in the Phabricator style, which the parity
/// scripts compare.
fn styled(mut response: Response) -> Response {
    response.headers_mut().insert(
        axum::http::HeaderName::from_static("x-phab-style"),
        axum::http::HeaderValue::from_static("phabricator"),
    );
    response
}

/// `?view=raw`: the whole file, stored, then a redirect to it
/// (`getRedirectResponse()`).
async fn raw<S: WebState>(
    (state, viewer): (&S, &WebUser),
    context: &Context,
    headers: &HeaderMap,
    commit: &str,
) -> Result<Response, PageError> {
    let edit_context = crate::web_edit::context(state);
    let (request, drequest) =
        content_request((state, viewer), &edit_context, context, (commit, None)).await?;
    let mime = state.mime_command();
    let (upload, _) = file_content_query::prepare(&request, &drequest, mime.as_ref())
        .await
        .map_err(method_error)?;
    let Upload::File(prepared) = upload else {
        return Err(PageError::Fallback("raw files over a byte limit"));
    };
    let phid = phab_app_diffusion::file_future::write(&request, &drequest, *prepared)
        .await
        .map_err(method_error)?;
    let file = load_file(state, &phid).await?;
    let uri = file.best_uri(state.config());
    let location = if uri.starts_with('/') {
        state.config().uri(&uri).unwrap_or(uri)
    } else {
        uri
    };
    // Unmarked: each answer stores its own file, so the parity scripts
    // can't compare where they go.
    Ok(crate::raw_diff::redirect(state, headers, &location))
}

async fn load_file<S: WebState>(state: &S, phid: &phab_core::Phid) -> Result<File, PageError> {
    files::load_by_phids(state.database(), std::slice::from_ref(phid))
        .await?
        .pop()
        .ok_or_else(|| {
            crate::harbormaster::internal(std::io::Error::other("the new file did not load"))
        })
}

/// The document of the file, decided before it is stored: its kind, the
/// engine shown and the source engine's highlighted text.
struct Document {
    kind: Kind,
    engine: Engine,
    source: Option<SourceText>,
}

/// `newDocumentView()`'s choices for the file `prepared` will store, or
/// the reason PHP keeps the page.
async fn decide(
    config: &phab_core::Config,
    (name, mime_type, data): (&str, &str, &[u8]),
    params: &Params,
) -> Result<Document, PageError> {
    let probe = File::unwritten(
        name,
        mime_type,
        u64::try_from(data.len()).unwrap_or(u64::MAX),
    );
    let kind = Kind::of(&probe, config, &data[..data.len().min(SNIPPET_LENGTH)])?;
    let engine = engines::selected_engine(&kind, params.engine.as_deref())?;
    let source = match engine {
        Engine::Remarkup | Engine::Json if !engine.can_render_complete(&kind) => {
            return Err(PageError::Fallback("documents too large for their engine"));
        }
        Engine::Json => {
            // `loadTextData()`.
            let (data, message) = engines::text_data(data, params.encode.as_deref())?;
            let config = config.clone();
            Some(
                tokio::task::spawn_blocking(move || SourceText::json(&data, &config))
                    .await
                    .map_err(|error| PageError::Internal(Box::new(error)))??
                    .with_encoding(message.as_deref()),
            )
        }
        Engine::Source if engine.can_render_complete(&kind) => {
            let (data, message) = engines::text_data(data, params.encode.as_deref())?;
            let highlight = params.highlight.clone().filter(|value| !value.is_empty());
            let (name, config) = (name.to_owned(), config.clone());
            Some(
                tokio::task::spawn_blocking(move || {
                    SourceText::new(&name, &data, &config, highlight.as_deref())
                })
                .await
                .map_err(|error| PageError::Internal(Box::new(error)))??
                .with_encoding(message.as_deref()),
            )
        }
        // Remarkup is rendered by the caller, which knows the viewer.
        _ => None,
    };
    Ok(Document {
        kind,
        engine,
        source,
    })
}

/// `buildErrorCorpus()`: the message in a padded box, under "Details".
fn error_corpus(resources: &mut Resources, message: &str) -> String {
    let message = escape(message);
    let mut corpus = ObjectBox::new();
    corpus.header = Some(Header::new("Details"));
    corpus.children = Box::new(move |resources: &mut Resources| {
        resources.require("phui-box-css");
        div("phui-box pl", &message)
    });
    corpus.render(resources)
}

/// `GET /source/<x>/browse/<branch>/<path>` of a file in the Phabricator
/// style.
#[expect(
    clippy::too_many_lines,
    reason = "the controller's steps, then the view in PHP's order"
)]
pub(super) async fn render<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    context: &Context,
    (stable, query): (&Stable, Option<&str>),
) -> Result<Response, PageError> {
    let params = Params::read(query)?;
    if let Some(before) = Params::truthy(params.before.as_ref()) {
        return before_redirect(state, headers, context, before).await;
    }
    let config = state.config();
    // `getCommit()`: the symbolic commit, or the stable one.
    let commit = context
        .commit
        .clone()
        .unwrap_or_else(|| stable.hash.clone());
    if params.view.as_deref() == Some("raw") {
        return raw((state, viewer), context, headers, &commit).await;
    }
    let lines = line_range(context.line.as_deref())?;
    let symbols = symbols(context)?;
    if has_editor(state, viewer).await? {
        return Err(PageError::Fallback("an external editor setting"));
    }
    let threshold = files::storage::Engines::from_config(config)
        .map_err(|_| PageError::Fallback("file storage Rust can't describe"))?
        .chunk_threshold();
    let edit_context = crate::web_edit::context(state);
    let (request, drequest) = content_request(
        (state, viewer),
        &edit_context,
        context,
        (&commit, Some(threshold.unwrap_or(0))),
    )
    .await?;
    let mime = state.mime_command();
    let (upload, data) = file_content_query::prepare(&request, &drequest, mime.as_ref())
        .await
        .map_err(method_error)?;
    let name = phab_app_diffusion::file_future::basename(&context.path).to_owned();
    let document = match &upload {
        Upload::TooHuge => None,
        Upload::File(prepared) => {
            let mime_type = prepared.mime_type().unwrap_or_default().to_owned();
            let mut document = decide(config, (&name, &mime_type, &data), &params).await?;
            if document.engine == Engine::Remarkup {
                // `phutil_utf8ize()` replaces what isn't UTF-8.
                let text = std::str::from_utf8(&data)
                    .map_err(|_| PageError::Fallback("text which is not UTF-8"))?;
                let html =
                    crate::remarkup::render_phui_views(state, &viewer.user.viewer(), &[text])
                        .await?
                        .pop()
                        .unwrap_or_default();
                document.source = Some(SourceText::remarkup(html));
            }
            // `willRenderRef()`: coverage shows in the source view.
            if has_coverage(state, context).await? {
                return Err(PageError::Fallback("coverage of the file"));
            }
            Some(document)
        }
    };
    let revisions = super::browse::open_revision_list(state, viewer, context).await?;
    let revisions = if revisions.is_empty() {
        None
    } else {
        Some(RevisionList::load(state, viewer, revisions).await?)
    };
    let chrome = phabricator::chrome(state, viewer, headers).await?;
    // Every check passed: the file is stored.
    let file = match upload {
        Upload::TooHuge => None,
        Upload::File(prepared) => {
            let phid = phab_app_diffusion::file_future::write(&request, &drequest, *prepared)
                .await
                .map_err(method_error)?;
            Some(load_file(state, &phid).await?)
        }
    };

    let mut resources = Resources::new(0);
    // `loadDiffusionContext()`.
    resources.require("diffusion-repository-css");
    let blame_uri = super::uri::generate(
        &context.repository,
        "blame",
        super::uri::Target {
            path: &context.path,
            branch: &context.branch,
            commit: &stable.hash,
            line: "",
        },
    );
    let stable_uri = |action: &str, key: &str, file_phid: Option<&str>| {
        let base = super::uri::generate(
            &context.repository,
            action,
            super::uri::Target {
                path: &context.path,
                branch: &context.branch,
                commit: &stable.hash,
                line: "",
            },
        );
        match file_phid {
            Some(phid) => format!(
                "{base}?as={}&filePHID={}",
                raw_encode(key),
                raw_encode(phid)
            ),
            None => format!("{base}?as={}", raw_encode(key)),
        }
    };
    let mut corpus_buttons = Vec::new();
    let corpus = match (&file, &document) {
        (Some(file), Some(document)) => {
            let file_phid = file.phid.as_str().to_owned();
            let engine_uri = |key: &str| stable_uri("document", key, Some(&file_phid));
            let view_uri = |key: &str| stable_uri("browse", key, None);
            let rendering = RenderingEngine {
                engine_uri: &engine_uri,
                view_uri: &view_uri,
                blame_uri: Some(blame_uri.clone()),
                blame: params.blame.as_deref() != Some("off"),
                encode: params.encode.clone(),
                highlight: params.highlight.clone(),
                symbols,
            };
            let selection = engines::Selection {
                engine: Some(document.engine.key()),
                lines,
            };
            let document_box = engines::document_box(
                &mut resources,
                (file, config, &data),
                &document.kind,
                (document.source.as_ref(), &rendering),
                selection,
            )?;
            corpus_buttons.push(Button {
                text: Some("Raw File".to_owned()),
                icon: Some(Icon::new("fa-file-text")),
                color: Some("grey"),
                ..Button::link(raw_file_uri(context, &params))
            });
            Some(document_box)
        }
        _ => None,
    };
    // `buildHeaderView()`, and its search form.
    let path = if context.path.is_empty() {
        "/"
    } else {
        context.path.as_str()
    };
    let search = super::home_page::search_form(
        &mut resources,
        viewer,
        context,
        (path, params.grep.as_deref()),
    );
    Chrome::will_render(&mut resources);

    // The two-column view renders its footer first: the bar, the notices,
    // the corpus and the revisions.
    let last_change = Button {
        text: Some("Last Change".to_owned()),
        icon: Some(Icon::new("fa-backward")),
        color: Some("grey"),
        ..Button::link(context.uri("change", Link::default()))
    };
    let mut footer = action_bar(&mut resources, &[last_change], &corpus_buttons);
    if let Some(follow) = Params::truthy(params.follow.as_ref()) {
        let text = if follow == "first" {
            "Unable to continue tracing the history of this file because this commit is \
             the first commit in the repository."
        } else {
            "Unable to continue tracing the history of this file because this commit \
             created the file."
        };
        footer.push_str(&crate::phui::layout::info_view_icon(
            &mut resources,
            "warning",
            Some("Unable to Continue"),
            Some(&escape(text)),
        ));
    }
    if let Some(renamed) = Params::truthy(params.renamed.as_ref()) {
        let text = format!(
            "File history passes through a rename from \"{}\" to \"{renamed}\".",
            context.path
        );
        footer.push_str(&crate::phui::layout::info_view_icon(
            &mut resources,
            "notice",
            Some("File Renamed"),
            Some(&escape(&text)),
        ));
    }
    if let Some(document_box) = corpus {
        footer.push_str(&document_box.render(&mut resources));
    } else {
        let limit = threshold.and_then(|threshold| u64::try_from(threshold).ok());
        let message = format!(
            "This file is larger than {}, and too large to display in the web UI.",
            files::format_bytes(limit.unwrap_or_default())
        );
        footer.push_str(&error_corpus(&mut resources, &message));
    }
    if let Some(revisions) = &revisions {
        let mut open_box = ObjectBox::new();
        open_box.header = Some(Header::new("Recent Open Revisions"));
        open_box.background = Some("phui-box-blue-property".to_owned());
        open_box.classes.push("diffusion-mobile-view".to_owned());
        open_box.children =
            Box::new(|resources: &mut Resources| revisions.render(resources, &chrome));
        footer.push_str(&open_box.render(&mut resources));
    }

    let mut header = phabricator::header(context, "", "fa-file-code-o");
    header.text_html = Some(phabricator::path_links(context, "browse"));
    header.action_items.push(search);
    header
        .tags
        .insert(0, phabricator::commit_hash_tag(context, &stable.hash));
    header.classes.push("diffusion-browse-header".to_owned());
    let header = header.render(&mut resources);
    let tabs = phabricator::tabs(&mut resources, context, "code");
    let body = crate::phui::views::two_column_tabs(&mut resources, &header, &tabs, &footer);
    let crumbs = phabricator::crumbs(context, &Last::View("Browse"));
    phabricator::render(
        state,
        headers,
        &chrome,
        &mut resources,
        (context, &name, crumbs, Vec::new()),
        &body,
    )
}

/// `buildButtonBar()`'s `PHUILeftRightView`: its buttons on the left, the
/// corpus buttons on the right.
fn action_bar(resources: &mut Resources, left: &[Button], right: &[Button]) -> String {
    resources.require("phui-left-right-css");
    let left: String = left.iter().map(|button| button.render(resources)).collect();
    let right: String = right
        .iter()
        .map(|button| button.render(resources))
        .collect();
    TagView {
        classes: vec!["diffusion-action-bar full-mobile-buttons".to_owned()],
        ..TagView::default()
    }
    .render(
        resources,
        "div",
        Attrs::new().with("class", "phui-left-right-view"),
        Some(&div(
            "phui-lr-container",
            &format!(
                "{}{}",
                div("phui-left-view", &left),
                div("phui-right-view", &right)
            ),
        )),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_ranges_are_read_as_php_reads_them() {
        assert_eq!(line_range(None).unwrap(), None);
        assert_eq!(line_range(Some("12")).unwrap(), Some((12, 12)));
        assert_eq!(line_range(Some("20-12")).unwrap(), Some((12, 20)));
        assert!(line_range(Some("1,2")).is_err());
        assert!(line_range(Some("1-")).is_err());
    }

    #[test]
    fn parameters_php_reads_differently_are_left_to_it() {
        assert!(Params::read(Some("as=source&blame=off")).is_ok());
        assert!(Params::read(Some("before=abc")).is_ok());
        assert!(Params::read(Some("before=0")).is_ok());
        assert!(Params::read(Some("encode=ISO-8859-1")).is_ok());
        assert!(Params::read(Some("as=a&as=b")).is_err());
        assert!(Params::read(Some("a[]=1")).is_err());
        assert!(Params::read(Some("follow=other")).is_err());
        assert!(Params::read(Some("lint=x")).is_err());
    }
}
