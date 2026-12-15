//! Uploads: the upload form (`/file/upload/`,
//! `PhabricatorFileUploadController`), whose multipart post Rust stores
//! as PHP does for the plain cases ([`multipart`]), and from PHP's pages
//! the Ajax requests of drag and drop
//! (`/file/dropupload/`, `PhabricatorFileDropUploadController`) and the
//! answer of the upload dialog (`/file/uploaddialog/`,
//! `PhabricatorFileUploadDialogController`), byte for byte as PHP's
//! `AphrontAjaxResponse` sends them.
//!
//! The drop upload runs the Rust Conduit methods PHP calls
//! (`file.querychunks`, `file.allocate`, `file.uploadchunk`) as the
//! viewer, or stores the request's body as a new file
//! (`newFromXHRUpload()`, as `file.upload` stores data), and answers with
//! their results and the file's `getDragAndDropDictionary()`.
//!
//! Left to PHP (`421`, before writing): requests without a valid CSRF
//! token (PHP throws), read-only installs, parameters of unusual types,
//! what the methods leave to PHP or refuse (PHP's Ajax error), which
//! includes images Rust can't prove GD measures as it does (PNG, GIF and
//! JPEG files only, `phab_app_files::image`) and storage other than MySQL; posts
//! of the upload form without a file, with an empty file or one larger
//! than PHP's `upload_max_filesize` (2 MB), or which aren't plain
//! multipart forms; the upload dialog itself (its form, which a workflow shows), and files of
//! the dialog the viewer can't see (PHP's policy exception).

use std::sync::Arc;

use base64::Engine as _;

use askama::Template;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderName, Method, Uri};
use axum::response::{IntoResponse, Response};
use phab_app_files::storage::{self, Properties};
use phab_app_files::{self as files, File, allocate, chunks};
use phab_conduit::{ApiRequest, Method as _, MethodError};
use phab_core::Phid;
use serde_json::{Map, Value, json};

use super::{APPLICATION, multipart};
use crate::error::PageError;
use crate::harbormaster::{Scope, method_error};
use crate::login::request::LoginRequest;
use crate::project_edit::{self, PolicyField};
use crate::response::Page;
use crate::shell::Shell;
use crate::state::WebState;
use crate::viewer::WebUser;
use crate::{datasource, web_edit};

/// `validateCSRF()`: the token of the request, or of the header Javelin
/// sends with raw uploads.
fn check_csrf<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
) -> Result<(), PageError> {
    let token = request
        .nonempty_str("__csrf__")
        .or_else(|| request.header(HeaderName::from_static("x-phabricator-csrf")))
        .unwrap_or_default();
    if viewer.is_valid_csrf_token(token, state.now())? {
        Ok(())
    } else {
        Err(PageError::Fallback("invalid CSRF tokens"))
    }
}

/// A method's error: PHP's Ajax error answer is left to PHP.
fn conduit_error(error: MethodError) -> PageError {
    match error {
        MethodError::Conduit { .. } => PageError::Fallback("upload errors"),
        other => method_error(other),
    }
}

/// `getInt()` of a parameter: `None` when missing; numbers PHP would
/// cast oddly are left to PHP.
fn int(request: &LoginRequest, key: &str) -> Result<Option<i64>, PageError> {
    match request.str(key) {
        None => Ok(None),
        Some(text) if !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit()) => text
            .parse()
            .map(Some)
            .map_err(|_| PageError::Fallback("unusual integers")),
        Some(_) => Err(PageError::Fallback("unusual integers")),
    }
}

/// The answer: `for (;;);` and the payload, as `AphrontAjaxResponse`
/// sends it without resources.
fn ajax<S: WebState>(state: &S, headers: &HeaderMap, payload: &Value) -> Response {
    let answer = json!({"error": null, "payload": payload});
    let body = format!("for (;;);{}", phab_conduit::json::encode(&answer));
    datasource::ajax_response(state, headers, body)
}

/// `getDragAndDropDictionary()`.
fn dictionary(file: &File, config: &phab_core::Config) -> Map<String, Value> {
    let mut dictionary = Map::new();
    dictionary.insert("id".to_owned(), json!(file.id));
    dictionary.insert("phid".to_owned(), json!(file.phid.as_str()));
    dictionary.insert("uri".to_owned(), json!(file.best_uri(config)));
    dictionary
}

/// `loadFile()`: the file as the viewer sees it.
async fn load_file(request: &ApiRequest<'_>, phid: &str) -> Result<File, PageError> {
    let candidates = files::load_by_phids(&request.context.database, &[Phid::new(phid)]).await?;
    files::search::visible_files(request, candidates)
        .await
        .map_err(method_error)?
        .into_iter()
        .next()
        .ok_or(PageError::Fallback("a file the viewer can't load"))
}

/// `POST /file/dropupload/`.
// The steps of the controller, in its order.
#[allow(clippy::too_many_lines)]
pub(crate) async fn drop_upload<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    viewer.require_application(state, APPLICATION).await?;
    if method != Method::POST {
        return Err(PageError::Fallback("uploads which aren't posts"));
    }
    let request = LoginRequest::new(method, uri, headers.clone(), &body);
    check_csrf(state, &viewer, &request)?;
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    let name = request.str("name");
    let file_phid = request.str("phid");
    // Without a view policy, the file is the viewer's alone.
    let view_policy = request
        .nonempty_str("viewPolicy")
        .filter(|policy| *policy != "0")
        .unwrap_or(viewer.user.phid.as_str())
        .to_owned();
    let context = web_edit::context(state);
    let mime = state.mime_command().map(Arc::new);
    let config = state.config();

    if request.bool("querychunks") {
        let mut params = Map::new();
        params.insert("filePHID".to_owned(), json!(file_phid));
        let api = web_edit::request(state, &context, &viewer, params);
        let result = chunks::FileQueryChunks
            .execute(&api)
            .await
            .map_err(conduit_error)?;
        return Ok(ajax(state, &headers, &result));
    }

    if request.bool("allocate") {
        let mut params = Map::new();
        params.insert("name".to_owned(), json!(name));
        params.insert("contentLength".to_owned(), json!(int(&request, "length")?));
        params.insert("viewPolicy".to_owned(), json!(view_policy));
        let api = web_edit::request(state, &context, &viewer, params);
        let mut result = allocate::FileAllocate
            .execute(&api)
            .await
            .map_err(conduit_error)?;
        if let Some(phid) = result
            .get("filePHID")
            .and_then(Value::as_str)
            .map(str::to_owned)
        {
            let file = load_file(&api, &phid).await?;
            if let Value::Object(map) = &mut result {
                // `+=`: the method's keys win.
                for (key, value) in dictionary(&file, config) {
                    map.entry(key).or_insert(value);
                }
            }
        }
        return Ok(ajax(state, &headers, &result));
    }

    if request.bool("uploadchunk") {
        let phid = file_phid.ok_or(PageError::Fallback("chunks of no file"))?;
        let mut params = Map::new();
        params.insert("filePHID".to_owned(), json!(phid));
        params.insert("byteStart".to_owned(), json!(int(&request, "byteStart")?));
        // The raw body, as `file.uploadchunk` decodes it.
        params.insert(
            "data".to_owned(),
            json!(base64::engine::general_purpose::STANDARD.encode(&body)),
        );
        params.insert("dataEncoding".to_owned(), json!("base64"));
        let api = web_edit::request(state, &context, &viewer, params);
        chunks::FileUploadChunk::new(mime)
            .execute(&api)
            .await
            .map_err(conduit_error)?;
        let file = load_file(&api, phid).await?;
        let result = if file.is_partial {
            json!([])
        } else {
            let mut result = Map::new();
            result.insert("complete".to_owned(), json!(true));
            result.extend(dictionary(&file, config));
            Value::Object(result)
        };
        return Ok(ajax(state, &headers, &result));
    }

    // `newFromXHRUpload()`.
    let api = web_edit::request(state, &context, &viewer, Map::new());
    let properties = Properties {
        name,
        author: Some(viewer.user.phid.as_str()),
        view_policy: Some(&view_policy),
        explicit_upload: true,
        ..Properties::default()
    };
    let prepared = storage::from_data(&api, &body, &properties, mime.as_deref())
        .await
        .map_err(conduit_error)?;
    let database = state.database();
    let mut transaction = database
        .pool()
        .begin()
        .await
        .map_err(phab_db::DbError::from)?;
    let phid = prepared
        .write(&mut transaction, database, state.now())
        .await
        .map_err(conduit_error)?;
    transaction.commit().await.map_err(phab_db::DbError::from)?;
    let file = load_file(&api, phid.as_str()).await?;
    Ok(ajax(
        state,
        &headers,
        &Value::Object(dictionary(&file, config)),
    ))
}

/// `GET|POST /file/uploaddialog/[single/]`: the answer to the dialog's
/// post, the dictionaries of the files uploaded in it (`single/` only
/// changes the form).
pub(crate) async fn upload_dialog<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    viewer.require_application(state, APPLICATION).await?;
    let request = LoginRequest::new(method, uri, headers.clone(), &body);
    let is_form_post =
        request.is_post() && request.exists("__form__") && !request.exists("__getmethod__");
    if !is_form_post || request.nonempty_str("__dialog__").is_none() {
        return Err(PageError::Fallback("the upload dialog"));
    }
    let token = request.str("__csrf__").unwrap_or_default();
    if !viewer.is_valid_csrf_token(token, state.now())? {
        return Err(PageError::Fallback("invalid CSRF tokens"));
    }
    // `getStrList()`.
    let phids: Vec<Phid> = request
        .str("filePHIDs")
        .unwrap_or_default()
        .split(|character: char| character == ',' || character.is_ascii_whitespace())
        .filter(|item| !item.is_empty())
        .map(Phid::new)
        .collect();
    if phids.is_empty() {
        // PHP's dialog with its error.
        return Err(PageError::Fallback("the upload dialog"));
    }
    let candidates = files::load_by_phids(state.database(), &phids).await?;
    let found = candidates.len();
    let scope = Scope::new(state, &viewer);
    let visible = files::search::visible_files(&scope.request(), candidates)
        .await
        .map_err(method_error)?;
    if visible.len() != found {
        return Err(PageError::Fallback("files the viewer can't see"));
    }
    if visible.is_empty() {
        return Err(PageError::Fallback("the upload dialog"));
    }
    // `PhabricatorFileQuery` returns them by ID, newest first.
    let mut visible = visible;
    visible.sort_by_key(|file| std::cmp::Reverse(file.id));
    let results: Vec<Value> = visible
        .iter()
        .map(|file| {
            let mut dictionary = dictionary(file, state.config());
            // Read back by `PhabricatorFileQuery`: Lisk gives the ID as a
            // string.
            dictionary.insert("id".to_owned(), json!(file.id.to_string()));
            Value::Object(dictionary)
        })
        .collect();
    Ok(ajax(state, &headers, &json!({ "files": results })))
}

/// PHP's `upload_max_filesize` on Mozilla's install: larger files are
/// PHP's upload errors.
const UPLOAD_LIMIT: usize = 2 * 1024 * 1024;

#[derive(Template)]
#[template(path = "file_upload.html")]
pub(crate) struct UploadPage {
    shell: Shell,
    policies: Vec<PolicyField>,
}

/// `GET|POST /file/upload/` (`PhabricatorFileUploadController`): the form,
/// and its multipart post, stored as `newFromPHPUpload()` stores the file
/// before the redirect to its page.
pub(crate) async fn upload<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    viewer.require_application(state, APPLICATION).await?;
    if method != Method::POST {
        let values = vec![(
            "viewPolicy",
            "Visible To",
            storage::default_view_policy(state.config()),
        )];
        let current = uri.path_and_query().map_or("/", |path| path.as_str());
        return Ok(Page(UploadPage {
            shell: Shell::for_user(state.config(), &viewer, "Upload File", current),
            policies: project_edit::policy_controls(state, &viewer, None, values).await?,
        })
        .into_response());
    }
    let form = headers
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(multipart::boundary)
        .and_then(|boundary| multipart::parse(&body, boundary))
        .ok_or(PageError::Fallback(
            "posts which aren't plain multipart forms",
        ))?;
    let query = LoginRequest::new(Method::GET, uri.clone(), HeaderMap::new(), &Bytes::new());
    if form.str("__ajax__").is_some() || query.exists("__ajax__") || query.exists("__wflow__") {
        return Err(PageError::Fallback("a workflow request"));
    }
    if form.str("__form__").is_none() {
        return Err(PageError::Fallback("requests which aren't form posts"));
    }
    let token = form.str("__csrf__").unwrap_or_default();
    if !viewer.is_valid_csrf_token(token, state.now())? {
        return Err(PageError::Fallback("invalid CSRF tokens"));
    }
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    // `getFileExists()`, and PHP's upload errors.
    let upload = form
        .file("file")
        .filter(|upload| !upload.filename.is_empty())
        .ok_or(PageError::Fallback("an upload without a file"))?;
    if upload.data.is_empty() || upload.data.len() > UPLOAD_LIMIT {
        return Err(PageError::Fallback("empty or large uploads"));
    }
    // `nonempty()`: the name given, else the client's.
    let name = form
        .str("name")
        .filter(|name| phab_core::php::is_truthy_str(name))
        .unwrap_or(&upload.filename);
    let context = web_edit::context(state);
    let api = web_edit::request(state, &context, &viewer, Map::new());
    let mime = state.mime_command();
    let properties = Properties {
        name: Some(name),
        author: Some(viewer.user.phid.as_str()),
        view_policy: form.str("viewPolicy"),
        explicit_upload: true,
        ..Properties::default()
    };
    let prepared = storage::from_data(&api, &upload.data, &properties, mime.as_ref())
        .await
        .map_err(conduit_error)?;
    let database = state.database();
    let mut transaction = database
        .pool()
        .begin()
        .await
        .map_err(phab_db::DbError::from)?;
    let phid = prepared
        .write(&mut transaction, database, state.now())
        .await
        .map_err(conduit_error)?;
    transaction.commit().await.map_err(phab_db::DbError::from)?;
    let file = files::load_by_phids(database, &[phid])
        .await?
        .into_iter()
        .next()
        .ok_or(PageError::NotFound)?;
    Ok(query.redirect(state.config(), &format!("/{}", file.monogram())))
}
