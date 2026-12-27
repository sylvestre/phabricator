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
//! multipart forms; the upload dialog's page in the modern style or with
//! a query string, and files of the dialog the viewer can't see (PHP's
//! policy exception). The dialog's form, which a workflow shows or which
//! is a page of its own outside one (in the Phabricator style), and its
//! error when no file was chosen are Rust's.
//!
//! In the Phabricator style, the upload form is PHP's page byte for byte
//! (the file control marked "Required", the name, the view policy of a
//! new file, the hidden drag and drop instructions and the global upload
//! target shown when drops are supported); query strings and what the
//! policy control can't list go to PHP.

use std::sync::Arc;

use base64::Engine as _;

use askama::Template;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Method, Uri};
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
use crate::phui::form::Control;
use crate::phui::page::Chrome;
use crate::phui::views::{Crumb, Dialog, LazyHtml, ObjectBox};
use crate::phui::{Attrs, Resources, phutil_tag};
use crate::policy_control::Policies;
use crate::project_edit::{self, PolicyField};
use crate::response::Page;
use crate::shell::Shell;
use crate::state::WebState;
use crate::style::Style;
use crate::viewer::WebUser;
use crate::{datasource, web_edit};

/// `validateCSRF()`: the token of the request, or of the header Javelin
/// sends with raw uploads.
fn check_csrf<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
) -> Result<(), PageError> {
    // The Ajax error of Javelin's uploads; other requests are PHP's.
    crate::workflow::validate_csrf(state, viewer, request)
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
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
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
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    style: crate::style::Style,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    viewer.require_application(state, APPLICATION).await?;
    let path = uri.path().to_owned();
    let page = (style, uri.query().is_some());
    let request = LoginRequest::new(method, uri, headers.clone(), &body);
    let is_form_post =
        request.is_post() && request.exists("__form__") && !request.exists("__getmethod__");
    if !is_form_post {
        // The dialog, which the remarkup toolbar's "Upload File" opens
        // with a workflow, or as a page of its own.
        let dialog = upload_form_dialog(state, &path, None)?;
        if !crate::workflow::is_workflow(&request) {
            return dialog_page(state, &viewer, &request, page, &dialog).await;
        }
        return crate::workflow::dialog(state, &viewer, &request, &dialog).await;
    }
    if request.nonempty_str("__dialog__").is_none() {
        return Err(PageError::Fallback("the upload dialog"));
    }
    if !crate::workflow::has_valid_csrf(state, &viewer, &request)? {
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
        return missing_file(state, &viewer, &request, (&path, page)).await;
    }
    let candidates = files::load_by_phids(state.database(), &phids).await?;
    let found = candidates.len();
    if found == 0 {
        return missing_file(state, &viewer, &request, (&path, page)).await;
    }
    let scope = Scope::new(state, &viewer);
    let visible = files::search::visible_files(&scope.request(), candidates)
        .await
        .map_err(method_error)?;
    if visible.len() != found {
        return Err(PageError::Fallback("files the viewer can't see"));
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

/// The upload dialog (`newDialog()` of the controller): the file control
/// (several files unless `single/`), "Required" until a post without a
/// file shows `error`.
fn upload_form_dialog<S: WebState>(
    state: &S,
    path: &str,
    error: Option<&str>,
) -> Result<Dialog, PageError> {
    let single = path.ends_with("/single/");
    let chunk_threshold = storage::Engines::from_config(state.config())
        .map_err(|_| PageError::Fallback("file storage Rust can't describe"))?
        .chunk_threshold();
    let control = Control::FileUpload {
        label: "Upload File".to_owned(),
        name: "filePHIDs".to_owned(),
        multiple: !single,
        chunk_threshold,
    };
    let control = match error {
        None => Control::Required(Box::new(control)),
        Some(_) => Control::Error(Box::new(control), "Required".to_owned()),
    };
    Ok(Dialog {
        title: "File".to_owned(),
        submit_uri: Some(path.to_owned()),
        errors: error.map(str::to_owned).into_iter().collect(),
        children: Some(LazyHtml(Arc::new(move |resources: &mut Resources| {
            // `appendForm()`: the form's layout view.
            crate::phui::form::layout_view(resources, "", std::slice::from_ref(&control))
        }))),
        submit: Some("Upload".to_owned()),
        cancel_uri: "/".to_owned(),
        cancel_text: "Cancel".to_owned(),
        ..Dialog::default()
    })
}

/// The dialog with its error, after a post which chose no file (or files
/// which don't exist), to a workflow or as a page.
async fn missing_file<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
    (path, page): (&str, (crate::style::Style, bool)),
) -> Result<Response, PageError> {
    if crate::workflow::is_quicksand(request) {
        return Err(PageError::Fallback("the upload dialog's page"));
    }
    let dialog = upload_form_dialog(state, path, Some("You must choose a file to upload."))?;
    if !crate::workflow::is_ajax(request) {
        return dialog_page(state, viewer, request, page, &dialog).await;
    }
    crate::workflow::dialog(state, viewer, request, &dialog).await
}

/// `newDialog()` outside a workflow: the dialog as a page of Files, in
/// the Phabricator style (`page`: the style, and whether the request has a
/// query string). The modern style, query strings and Quicksand requests
/// are PHP's.
async fn dialog_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
    (style, has_query): (crate::style::Style, bool),
    dialog: &Dialog,
) -> Result<Response, PageError> {
    if style != crate::style::Style::Phabricator
        || has_query
        || crate::workflow::is_quicksand(request)
    {
        return Err(PageError::Fallback("the upload dialog's page"));
    }
    crate::revision_edit_page::application_dialog_page(
        state,
        viewer,
        request.headers(),
        dialog,
        (&super::FILES_DIALOG, super::files_crumbs()),
    )
    .await
}

/// PHP's `upload_max_filesize` on Mozilla's install: larger files are
/// PHP's upload errors.
const UPLOAD_LIMIT: usize = 2 * 1024 * 1024;

#[derive(Template)]
#[template(path = "file_upload.html")]
pub(crate) struct UploadPage {
    shell: Shell,
    policies: Vec<PolicyField>,
    /// The posted name, PHP's error and the file field's short message
    /// after a post without a file.
    name: String,
    errors: Vec<String>,
    file_error: Option<&'static str>,
}

/// The upload form in the modern style; with `posted`, after a post
/// without a file: the posted name and view policy, and PHP's error.
async fn upload_modern<S: WebState>(
    state: &S,
    viewer: &WebUser,
    uri: &Uri,
    posted: Option<(Option<String>, String)>,
) -> Result<Response, PageError> {
    let (name, view_policy, errors, file_error) = match posted {
        Some((name, view_policy)) => (
            name.unwrap_or_default(),
            view_policy,
            vec!["You must select a file to upload.".to_owned()],
            Some("Required"),
        ),
        None => (
            String::new(),
            storage::default_view_policy(state.config()),
            Vec::new(),
            None,
        ),
    };
    let values = vec![("viewPolicy", "Visible To", view_policy)];
    let current = uri.path_and_query().map_or("/", |path| path.as_str());
    Ok(Page(UploadPage {
        shell: Shell::for_user(state.config(), viewer, "Upload File", current),
        policies: project_edit::policy_controls(state, viewer, None, values).await?,
        name,
        errors,
        file_error,
    })
    .into_response())
}

/// `"Required"`, as `AphrontFormControl` shows an error of `true`.
const REQUIRED: &str = "<span class=\"aphront-form-error aphront-form-required\">Required</span>";

/// `GET /file/upload/` in the Phabricator style: PHP's form in a box,
/// then the global upload target, under the Files and "Upload" crumbs.
#[expect(
    clippy::too_many_lines,
    reason = "the post's checks, the form again with its error, then the upload"
)]
async fn upload_phabricator<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    posted: Option<(Option<String>, String)>,
) -> Result<Response, PageError> {
    let config = state.config();
    // After a post without a file: the posted name and view policy, and
    // the error (`setFormErrors()`).
    let (name, view_policy, errors) = match posted {
        Some((name, view_policy)) => (
            name,
            view_policy,
            vec!["You must select a file to upload.".to_owned()],
        ),
        None => (None, storage::default_view_policy(config), Vec::new()),
    };
    // A new file's object policies: the subscribers rule.
    let policies = Policies::load(
        state,
        viewer,
        &[view_policy.as_str()],
        &[("subscriptions.subscribers", "Subscribers", "fa-cube")],
    )
    .await?;
    let view_groups = policies.groups("view", &view_policy)?;
    let engines = storage::Engines::from_config(config)
        .map_err(|_| PageError::Fallback("file storage Rust can't describe"))?;
    let chrome = Chrome::load(state, viewer, headers).await?;
    let mut resources = Resources::new(0);
    // `celerity_generate_unique_node_id()` of the instructions, first.
    let support_id = resources.unique_id();
    let instructions = format!(
        "<div class=\"aphront-form-control grouped aphront-form-control-markup \
         aphront-form-control-nolabel\" id=\"{support_id}\" style=\"display: none\">\
         <div class=\"aphront-form-input\"><br /><br /><strong>Drag and Drop:</strong> You \
         can also upload files by dragging and dropping them from your desktop onto this page \
         or the home page.<br /><br /></div></div>"
    );
    let user_name = viewer.user.user_name.clone();
    let csrf = viewer.csrf_token.clone();
    let mut form_box = ObjectBox::new();
    form_box.header_text = Some("Upload File".to_owned());
    form_box.background = Some("phui-box-white-config".to_owned());
    // `$e_file`: `true` before a post, the error's text after.
    let file_error = if errors.is_empty() {
        REQUIRED
    } else {
        "<span class=\"aphront-form-error\">Required</span>"
    };
    form_box.validation_errors = errors;
    form_box.children = Box::new(move |resources: &mut Resources| {
        // `AphrontFormFileControl` with its error, which takes the first
        // ID of the form.
        let file_id = resources.unique_id();
        let input = phutil_tag(
            "input",
            &Attrs::new().with("type", "file").with("name", "file"),
            None,
        );
        let file = format!(
            "<div class=\"aphront-form-control grouped aphront-form-file-text\">\
             <label class=\"aphront-form-label\" for=\"{file_id}\">File{file_error}</label>\
             {file_error}<div class=\"aphront-form-input\">{input}</div></div>"
        );
        let controls = [
            Control::Html(file),
            Control::EditText {
                label: "Name".to_owned(),
                name: "name".to_owned(),
                value: name.clone(),
                required: false,
                caption: None,
            },
            Control::Policy {
                label: "Visible To".to_owned(),
                name: "viewPolicy".to_owned(),
                value: view_policy.clone(),
                capability: "view".to_owned(),
                groups: view_groups.clone(),
                edit_uri: "/policy/edit/type/FILE/".to_owned(),
            },
            Control::SubmitCancel {
                value: "Upload".to_owned(),
                cancel_uri: "/file/".to_owned(),
            },
            Control::Html(instructions.clone()),
        ];
        let form = crate::phui::form::form_view_encoded(
            resources,
            (&csrf, &user_name),
            (None, Some("multipart/form-data")),
            &[],
            &controls,
        );
        // The markup control's own ID, which it doesn't render (its
        // control ID is the instructions').
        resources.unique_id();
        form
    });
    let form_box = form_box.render(&mut resources);
    let target = global_upload_target(&mut resources, config, &engines, &support_id);
    let body = crate::phui::views::two_column_without_header(
        &mut resources,
        &format!("{form_box}{target}"),
    );
    super::phabricator_page(
        state,
        headers,
        (chrome, resources),
        "Upload File".to_owned(),
        vec![Crumb {
            name: "Upload".to_owned(),
            href: Some("/file/upload/".to_owned()),
            icon: None,
        }],
        &body,
    )
}

/// `PhabricatorGlobalUploadTargetView` with `setShowIfSupportedID()`: the
/// behavior which uploads the files dropped on the page and shows the
/// element `if_supported` when the browser can, and the hidden
/// instructions.
fn global_upload_target(
    resources: &mut Resources,
    config: &phab_core::Config,
    engines: &storage::Engines,
    if_supported: &str,
) -> String {
    let instructions = "phabricator-global-drag-and-drop-upload-instructions";
    resources.require("global-drag-and-drop-css");
    resources.init_behavior_with(
        "global-drag-and-drop",
        json!({
            "ifSupported": if_supported,
            "instructions": instructions,
            "uploadURI": "/file/dropupload/",
            "submitURI": null,
            "browseURI": "/file/query/authored/",
            "viewPolicy": storage::default_view_policy(config),
            "chunkThreshold": engines.chunk_threshold(),
        }),
    );
    phutil_tag(
        "div",
        &Attrs::new()
            .with("id", instructions)
            .with("class", "phabricator-global-upload-instructions")
            .with("style", "display: none;"),
        Some("\u{21ea} Drop Files to Upload"),
    )
}

/// `GET|POST /file/upload/` (`PhabricatorFileUploadController`): the form,
/// and its multipart post, stored as `newFromPHPUpload()` stores the file
/// before the redirect to its page.
pub(crate) async fn upload<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    viewer.require_application(state, APPLICATION).await?;
    if method != Method::POST && Style::from_headers(&headers) == Style::Phabricator {
        if uri.query().is_some() {
            return Err(PageError::Fallback("query parameters"));
        }
        return upload_phabricator(state, &viewer, &headers, None).await;
    }
    if method != Method::POST {
        return upload_modern(state, &viewer, &uri, None).await;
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
    // `getStr()`: the form's field, else the query's; else the header.
    let token = crate::workflow::csrf_token_of(
        form.str("__csrf__").or_else(|| query.str("__csrf__")),
        &headers,
    );
    if !viewer.is_valid_csrf_token(token, state.now())? {
        return Err(PageError::Fallback("invalid CSRF tokens"));
    }
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    // `getFileExists()`, and PHP's upload errors.
    let Some(upload) = form
        .file("file")
        .filter(|upload| !upload.filename.is_empty())
    else {
        // The form again with its error, nothing written.
        let view_policy = form
            .str("viewPolicy")
            .ok_or(PageError::Fallback("an upload without a file"))?;
        let posted = (form.str("name").map(str::to_owned), view_policy.to_owned());
        if Style::from_headers(&headers) != Style::Phabricator {
            let response = upload_modern(state, &viewer, &uri, Some(posted)).await?;
            return Ok(crate::style::unwritten(response));
        }
        if uri.query().is_some() {
            return Err(PageError::Fallback("an upload without a file"));
        }
        let response = upload_phabricator(state, &viewer, &headers, Some(posted)).await?;
        return Ok(crate::style::unwritten(response));
    };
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
