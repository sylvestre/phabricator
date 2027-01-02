//! Files pages (`PhabricatorFilesApplication`): a file's page (`/F<id>`,
//! `/file/info/<phid>/`; [`page`] in the Phabricator style), its data (`/file/data/...`, see [`data`]) and
//! the builtin queries of the file list.
//!
//! Files are loaded as `file.search` loads them, as the viewer, so a page
//! shows what PHP would; files visible through objects Rust doesn't load
//! go to PHP. Thumbnails made already redirect to their file ([`xform`]);
//! [`document`] renders files with some document engines, [`curtain`] and
//! [`iconset`] are dialogs of PHP's pages. The writes go through Rust's
//! `PhabricatorFileEditor` ([`delete`], [`edit`]) or store new files
//! ([`upload`]).

mod curtain;
mod data;
mod delete;
mod document;
mod edit;
pub(crate) mod engines;
mod iconset;
pub(crate) mod jsonlint;
mod lightbox;
pub(crate) mod multipart;
pub(crate) mod page;
mod search;
mod transforms;
mod upload;
mod xform;

use std::collections::HashMap;
use std::sync::Arc;

use askama::Template;
use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use phab_app_files::storage::{ENGINE_BLOB, ENGINE_CHUNKS, FORMAT_RAW, Storage};
use phab_app_files::{self as files, File};
use phab_conduit::Method as _;
use phab_core::Phid;
use serde_json::{Value, json};

pub(crate) use curtain::{attach as curtain_attach, detach, list as curtain_list};
pub(crate) use data::{data, download};
pub(crate) use delete::{delete, edit_error};
pub(crate) use document::{document, load_for_render, render_response};
pub(crate) use edit::edit;
pub(crate) use engines::{Selection, parse_lines, single_byte_to_utf8};
pub(crate) use iconset::select as iconset_select;
pub(crate) use lightbox::thread;
pub(crate) use page::render as render_phabricator;
pub(crate) use transforms::transforms;
pub(crate) use upload::{drop_upload, upload, upload_dialog};
pub(crate) use xform::xform;

use crate::error::PageError;
use crate::harbormaster::{Action, Handle, Scope, handle, load_handles, method_error};
use crate::response::Page;
use crate::shell::Shell;
use crate::state::WebState;
use crate::style::Style;
use crate::viewer::WebUser;
use crate::{diff_html, time};

/// `PhabricatorFilesApplication`.
const APPLICATION: &str = "PhabricatorFilesApplication";

/// Files, as the pages of its controllers' dialogs show it: their title
/// has no glyph, nor the application's name
/// (`PhabricatorController::willSendResponse()` sets neither).
pub(crate) const FILES_DIALOG: crate::phui::page::Application = crate::phui::page::Application {
    name: "",
    glyph: "",
    ..search::FILES
};

/// The application's crumb, before a dialog's title.
fn files_crumbs() -> Vec<crate::phui::views::Crumb> {
    vec![crate::phui::views::Crumb {
        name: "Files".to_owned(),
        href: Some("/file/".to_owned()),
        icon: Some(FILES_DIALOG.icon.to_owned()),
    }]
}

/// A page of the Files application in the Phabricator style
/// (`newPage()`): `body` under the Files crumb and `crumbs`, with the
/// search engine's menu.
fn phabricator_page<S: WebState>(
    state: &S,
    headers: &axum::http::HeaderMap,
    (chrome, mut resources): (crate::phui::page::Chrome, crate::phui::Resources),
    title: String,
    crumbs: Vec<crate::phui::views::Crumb>,
    body: &str,
) -> Result<Response, PageError> {
    let config = state.config();
    let files = &search::FILES;
    let mut all = vec![crate::phui::views::Crumb {
        name: files.name.to_owned(),
        href: Some("/file/".to_owned()),
        icon: Some(files.icon.to_owned()),
    }];
    all.extend(crumbs);
    let page = crate::phui::page::Page {
        title,
        application: files,
        crumb_actions: Vec::new(),
        crumbs: all,
        crumbs_border: true,
        nav: None,
        application_menu: search::ENGINE.navigation(None),
        classes: Vec::new(),
    };
    let html = chrome.render(&mut resources, config, &page, body, headers)?;
    Ok(crate::phui::page::html_response(
        config,
        headers,
        state.now(),
        html,
    ))
}

/// `PhabricatorApplicationSearchEngine` shows this many results a page.
const PAGE_SIZE: u32 = 100;

/// Text files longer than this are not shown on their page.
const TEXT_LIMIT: u64 = 1024 * 1024;

/// `F123`, as a monogram.
pub(crate) fn parse_monogram(monogram: &str) -> Option<i64> {
    let digits = monogram.strip_prefix('F')?;
    if digits.is_empty() || digits.starts_with('0') || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// `/F<id>$<lines>`: the ID, and the lines when the route has them
/// (`\$(?P<lines>\d+(?:-\d+)?)`).
pub(crate) fn parse_monogram_with_lines(monogram: &str) -> Option<(i64, Option<&str>)> {
    match monogram.split_once('$') {
        None => parse_monogram(monogram).map(|id| (id, None)),
        Some((head, lines)) => {
            let id = parse_monogram(head)?;
            is_line_range(lines).then_some((id, Some(lines)))
        }
    }
}

/// Whether `text` is a route's line range, `\d+(-\d+)?`.
fn is_line_range(text: &str) -> bool {
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    match text.split_once('-') {
        None => digits(text),
        Some((first, last)) => digits(first) && digits(last),
    }
}

/// How the page shows the file itself.
pub(crate) enum Content {
    Image {
        uri: String,
        alt: String,
    },
    Audio {
        uri: String,
    },
    Video {
        uri: String,
    },
    Text(String),
    /// Text with lines selected (`$<lines>`): each line with its number,
    /// and whether it is selected.
    Lines(Vec<Line>),
    None,
}

/// A line of [`Content::Lines`].
pub(crate) struct Line {
    number: usize,
    text: String,
    selected: bool,
}

/// Text split in numbered lines, `lines` (first and last, from 1)
/// selected.
fn numbered_lines(text: &str, (first, last): (u64, u64)) -> Vec<Line> {
    text.lines()
        .enumerate()
        .map(|(index, line)| {
            let number = index + 1;
            let at = u64::try_from(number).unwrap_or(u64::MAX);
            Line {
                number,
                text: line.to_owned(),
                selected: (first..=last).contains(&at),
            }
        })
        .collect()
}

/// A property of the "Details" tab.
pub(crate) struct Property {
    name: &'static str,
    value: String,
}

#[derive(Template)]
#[template(path = "file.html")]
pub(crate) struct FilePage {
    shell: Shell,
    monogram: String,
    name: String,
    temporary: bool,
    partial: bool,
    content: Content,
    properties: Vec<Property>,
    /// The objects the file is attached to: link HTML and type.
    attached: Vec<String>,
    chunks: Option<(usize, usize)>,
    actions: Vec<Action>,
    author_html: Option<String>,
    created: String,
    size: String,
    dimensions: Option<String>,
}

/// A dialog of the Files application, shown as a page
/// (`AphrontDialogView` outside a workflow).
#[derive(Template)]
#[template(path = "file_dialog.html")]
pub(crate) struct FileDialog {
    shell: Shell,
    title: String,
    /// Paragraphs, as HTML.
    paragraphs_html: Vec<String>,
    /// What comes before the buttons, as HTML.
    body_html: Option<String>,
    /// Where the form posts.
    action: String,
    hidden: Vec<(String, String)>,
    submit: Option<String>,
    /// The cancel button's text and URI.
    cancel: (String, String),
}

impl FileDialog {
    /// A dialog without paragraphs, form fields or a submit button.
    pub(crate) fn new(
        shell: Shell,
        title: impl Into<String>,
        action: impl Into<String>,
        cancel: (&str, &str),
    ) -> Self {
        Self {
            shell,
            title: title.into(),
            paragraphs_html: Vec::new(),
            body_html: None,
            action: action.into(),
            hidden: Vec::new(),
            submit: None,
            cancel: (cancel.0.to_owned(), cancel.1.to_owned()),
        }
    }

    /// `appendParagraph()`, of HTML.
    pub(crate) fn paragraph(mut self, html: String) -> Self {
        self.paragraphs_html.push(html);
        self
    }

    pub(crate) fn body(mut self, html: String) -> Self {
        self.body_html = Some(html);
        self
    }

    pub(crate) fn hidden(mut self, name: &str, value: &str) -> Self {
        self.hidden.push((name.to_owned(), value.to_owned()));
        self
    }

    pub(crate) fn submit(mut self, text: &str) -> Self {
        self.submit = Some(text.to_owned());
        self
    }

    pub(crate) fn title(mut self, title: &str) -> Self {
        title.clone_into(&mut self.title);
        self
    }
}

/// `GET /file/info/<phid>/`: a redirect to the file's page.
pub(crate) async fn info<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    style: Style,
    Path(phid): Path<String>,
) -> Result<Response, PageError> {
    // A logged-out visitor (`shouldAllowPublic()`) is redirected too, to
    // a file they see, in the Phabricator style: the modern style's error
    // pages are drawn for users only.
    if viewer.is_anonymous() && style != Style::Phabricator {
        viewer.require_logged_in()?;
    }
    let redirect = async {
        viewer.require_application(&*state, APPLICATION).await?;
        let file = load_visible(state.as_ref(), &viewer, &Phid::new(phid)).await?;
        // `AphrontRedirectResponse` makes the URI absolute.
        let path = format!("/{}", file.monogram());
        let location = state.config().uri(&path).unwrap_or(path);
        let mut response = StatusCode::FOUND.into_response();
        if let Ok(location) = HeaderValue::from_str(&location) {
            response.headers_mut().insert(header::LOCATION, location);
        }
        Ok(response)
    }
    .await;
    // A file which doesn't exist: PHP's 404, for a logged-out visitor too.
    if style == Style::Phabricator {
        return crate::error_pages::shown_to_visitors(redirect);
    }
    redirect
}

/// `GET /file/view/<id>/`: the file's page, as `/F<id>`; for logged-out
/// visitors too (`shouldAllowPublic()`), in the Phabricator style.
pub(crate) async fn view<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    style: Style,
    headers: HeaderMap,
    Path(id): Path<i64>,
    RawQuery(query): RawQuery,
    uri: Uri,
) -> Result<Response, PageError> {
    if viewer.is_anonymous() && style != Style::Phabricator {
        viewer.require_logged_in()?;
    }
    if style == Style::Phabricator {
        let selection = engines::Selection::default();
        // A file which doesn't exist: PHP's 404, for a logged-out visitor
        // too.
        return crate::error_pages::shown_to_visitors(
            page::render(
                state.as_ref(),
                &viewer,
                &headers,
                id,
                query.as_deref(),
                selection,
            )
            .await,
        );
    }
    Ok(show(state, viewer, id, None, uri).await?.into_response())
}

/// `GET /file/view/<id>/$<lines>`, `/file/view/<id>/<engine>/` and
/// `/file/view/<id>/<engine>/$<lines>`: the file's page with an engine
/// selected or lines highlighted; for logged-out visitors too, in the
/// Phabricator style.
pub(crate) async fn view_selected<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    style: Style,
    headers: HeaderMap,
    Path(parts): Path<Vec<(String, String)>>,
    RawQuery(query): RawQuery,
    uri: Uri,
) -> Result<Response, PageError> {
    if viewer.is_anonymous() && style != Style::Phabricator {
        viewer.require_logged_in()?;
    }
    let part = |name: &str| {
        parts
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    };
    let id = part("id")
        .and_then(|id| parse_monogram(&format!("F{id}")))
        .ok_or(PageError::Fallback("file IDs PHP's route doesn't match"))?;
    // The route's last part without a slash is the lines.
    let lines = match part("tail") {
        Some(tail) => Some(
            tail.strip_prefix('$')
                .filter(|lines| is_line_range(lines))
                .ok_or(PageError::Fallback("paths PHP's route doesn't match"))?,
        ),
        None => None,
    };
    let engine = part("engine");
    let selection = engines::Selection {
        engine,
        lines: lines.map(engines::parse_lines).transpose()?.flatten(),
    };
    // The modern page has one view of the file: an engine key changes
    // nothing (PHP shows its default engine for a key it doesn't know);
    // the lines are highlighted.
    if style != Style::Phabricator {
        return Ok(show(state, viewer, id, selection.lines, uri)
            .await?
            .into_response());
    }
    // A file which doesn't exist: PHP's 404, for a logged-out visitor too.
    crate::error_pages::shown_to_visitors(
        page::render(
            state.as_ref(),
            &viewer,
            &headers,
            id,
            query.as_deref(),
            selection,
        )
        .await,
    )
}

/// The file the viewer can see with this PHID, unless it was deleted.
async fn load_visible<S: WebState>(
    state: &S,
    viewer: &WebUser,
    phid: &Phid,
) -> Result<File, PageError> {
    let database = state.database();
    let candidates = files::load_by_phids(database, std::slice::from_ref(phid)).await?;
    let details = files::details(database, std::slice::from_ref(phid)).await?;
    if details.get(phid).is_none_or(|details| details.is_deleted) {
        return Err(PageError::NotFound);
    }
    let candidate = candidates.first().cloned();
    match (
        visible_with_logs(state, viewer, candidates).await?,
        candidate,
    ) {
        (Some(file), _) => Ok(file),
        (None, Some(file)) => Err(view_rejection(state, &file).await),
        (None, None) => Err(PageError::NotFound),
    }
}

/// The first of `candidates` the viewer sees, as `PhabricatorFileQuery`
/// filters them: the build logs archived into a file grant it to their
/// viewers.
pub(crate) async fn visible_with_logs<S: WebState>(
    state: &S,
    viewer: &WebUser,
    candidates: Vec<File>,
) -> Result<Option<File>, PageError> {
    let scope = Scope::new(state, viewer);
    Ok(visible_all_with_logs(state, &scope, candidates)
        .await?
        .into_iter()
        .next())
}

/// The files of `candidates` the viewer of `scope` sees, as
/// `PhabricatorFileQuery` filters them (their policy, their author, the
/// revisions, diffs, repositories, projects and build logs they are
/// attached to, the original of a thumbnail); attachments to other
/// objects are left to PHP. The caller checks the Files application.
pub(crate) async fn visible_all_with_logs<S: WebState>(
    state: &S,
    scope: &Scope,
    candidates: Vec<File>,
) -> Result<Vec<File>, PageError> {
    visible_with_logs_as(state, scope, candidates, false).await
}

/// [`visible_all_with_logs()`] as `PhabricatorObjectQuery` loads files
/// (handles): `candidates` are in flight while their originals load.
pub(crate) async fn visible_objects_with_logs<S: WebState>(
    state: &S,
    scope: &Scope,
    candidates: Vec<File>,
) -> Result<Vec<File>, PageError> {
    visible_with_logs_as(state, scope, candidates, true).await
}

/// [`visible_all_with_logs()`], as an object query when `as_objects`.
async fn visible_with_logs_as<S: WebState>(
    state: &S,
    scope: &Scope,
    candidates: Vec<File>,
    as_objects: bool,
) -> Result<Vec<File>, PageError> {
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    let database = state.database();
    let request = scope.request();
    // The build logs archived into the file grant it to their viewers.
    let logs: Vec<Phid> = files::attached_objects(database, &candidates)
        .await?
        .into_values()
        .flatten()
        .filter(|phid| phid.as_str().get(5..9) == Some("HMCL"))
        .collect();
    let others = files::search::OtherObjects {
        types: vec!["HMCL"],
        visible: phab_app_harbormaster::web::logs_by_phid(&request, &logs)
            .await
            .map_err(method_error)?
            .into_iter()
            .map(|log| log.phid)
            .collect(),
    };
    if as_objects {
        files::search::visible_objects_with(&request, candidates, &others).await
    } else {
        files::search::visible_files_with(&request, candidates, &others).await
    }
    .map_err(method_error)
}

/// The policy exception of a file the viewer can't see, as the file
/// controllers raise it (`executeOne()`; `willFilterPage()` rejects the
/// transforms of files the viewer can't see the same way, with their own
/// `getPolicy(CAN_VIEW)`: the most open policy for a profile image made
/// of a file the viewer can't see).
async fn view_rejection<S: WebState>(state: &S, file: &File) -> PageError {
    crate::error_pages::view_rejection(
        state,
        "File",
        file.view_policy_of(state.config()),
        &[
            "The user who uploaded a file can always view and edit it.",
            "Files attached to objects are visible to users who can view those objects.",
            "Thumbnails are visible only to users who can view the original file.",
        ],
        crate::error_pages::Controller::new(&FILES_DIALOG, "/file/"),
    )
    .await
}

/// `PhabricatorFileStorageFormat::getStorageFormatName()`.
fn format_name(engine: &str, format: &str) -> String {
    if engine == ENGINE_CHUNKS {
        return "Chunks".to_owned();
    }
    match format {
        FORMAT_RAW => "Raw Data".to_owned(),
        "aes-256-cbc" => "Encrypted (AES-256-CBC)".to_owned(),
        "rot13" => "Encoded (ROT13)".to_owned(),
        other => format!("Unknown (\"{other}\")"),
    }
}

/// `GET /F<id>` (`PhabricatorFileViewController`).
pub(crate) async fn show<S: WebState>(
    state: Arc<S>,
    viewer: WebUser,
    id: i64,
    lines: Option<(u64, u64)>,
    uri: Uri,
) -> Result<Page<FilePage>, PageError> {
    viewer.require_application(&*state, APPLICATION).await?;
    let database = state.database();
    let config = state.config();
    let phid = files::load_by_ids(database, &[id])
        .await?
        .into_iter()
        .next()
        .ok_or(PageError::NotFound)?
        .phid;
    let file = load_visible(state.as_ref(), &viewer, &phid).await?;
    let details = files::details(database, std::slice::from_ref(&phid))
        .await?
        .remove(&phid)
        .ok_or(PageError::NotFound)?;
    if files::has_transactions(database, &phid).await? {
        return Err(PageError::Fallback("a file with a timeline"));
    }
    let storage = Storage::load(database, phid.as_str())
        .await
        .map_err(method_error)?
        .ok_or(PageError::NotFound)?;
    if storage.engine != ENGINE_BLOB && storage.engine != ENGINE_CHUNKS {
        return Err(PageError::Fallback("files outside MySQL"));
    }

    let scope = Scope::new(state.as_ref(), &viewer);
    let attached_phids = files::attached_objects(database, std::slice::from_ref(&file))
        .await?
        .remove(&phid)
        .unwrap_or_default();
    let mut handle_phids = attached_phids.clone();
    handle_phids.extend(file.author_phid.clone());
    let handles: HashMap<Phid, Handle> =
        load_handles(state.as_ref(), &scope, &handle_phids).await?;

    let content = match (content(state.as_ref(), &file, &storage).await?, lines) {
        (Content::Text(text), Some(lines)) => Content::Lines(numbered_lines(&text, lines)),
        (content, _) => content,
    };
    let can_edit = file.author_phid.as_ref() == Some(&viewer.user.phid);
    let actions = actions(&file, config, can_edit);

    let properties = properties(&file, config, &details, &storage);
    let chunks = if storage.engine == ENGINE_CHUNKS {
        let all = files::chunk_completion(database, &storage.handle).await?;
        Some((all.len(), all.iter().filter(|complete| **complete).count()))
    } else {
        None
    };

    let dimensions = file.image_size(config).map(|(width, height)| {
        format!(
            "{}px \u{d7} {}px",
            files::group_thousands(u64::from(width)),
            files::group_thousands(u64::from(height))
        )
    });
    let current = uri.path_and_query().map_or("/", |path| path.as_str());
    Ok(Page(FilePage {
        shell: Shell::for_user(config, &viewer, &file.name, current),
        monogram: file.monogram(),
        name: file.name.clone(),
        temporary: details.ttl.is_some(),
        partial: file.is_partial,
        content,
        properties,
        attached: attached_phids
            .iter()
            .map(|phid| handle(&handles, phid).link_html())
            .collect(),
        chunks,
        actions,
        author_html: file
            .author_phid
            .as_ref()
            .map(|author| handle(&handles, author).short_link_html()),
        created: time::format_utc(details.date_created),
        size: files::format_bytes(file.byte_size),
        dimensions,
    }))
}

/// The curtain's actions (`buildCurtainView()`).
fn actions(file: &File, config: &phab_core::Config, can_edit: bool) -> Vec<Action> {
    let can_download = !file.is_partial;
    let mut actions = Vec::new();
    if file.is_viewable_in_browser(config) {
        actions.push(Action {
            name: "View File",
            icon: "fa-file-o",
            uri: file.view_uri(config),
            enabled: can_download,
        });
    } else {
        actions.push(Action {
            name: "Download File",
            icon: "fa-download",
            uri: file.download_uri(config),
            enabled: can_download,
        });
    }
    actions.push(Action {
        name: "Edit File",
        icon: "fa-pencil",
        uri: format!("/file/edit/{}/", file.id),
        enabled: can_edit,
    });
    actions.push(Action {
        name: "Delete File",
        icon: "fa-times",
        uri: format!("/file/delete/{}/", file.id),
        enabled: can_edit,
    });
    actions.push(Action {
        name: "View Transforms",
        icon: "fa-crop",
        uri: format!("/file/transforms/{}/", file.id),
        enabled: true,
    });
    actions
}

/// The "Details" tab (`buildPropertyViews()`).
fn properties(
    file: &File,
    config: &phab_core::Config,
    details: &files::Details,
    storage: &Storage,
) -> Vec<Property> {
    let mut properties = vec![Property {
        name: "Mime Type",
        value: file.mime_type.clone(),
    }];
    if let Some(ttl) = details.ttl.filter(|ttl| *ttl != 0) {
        properties.push(Property {
            name: "Expires",
            value: time::format_utc(ttl),
        });
    }
    let mut types = Vec::new();
    if file.is_viewable_image(config) {
        types.push("Image".to_owned());
    }
    if file.is_video(config) {
        types.push("Video".to_owned());
    }
    if file.is_audio(config) {
        types.push("Audio".to_owned());
    }
    if file.can_cdn(config) {
        types.push("Can CDN".to_owned());
    }
    if let Some(builtin) = file.builtin_name() {
        types.push(format!("Builtin (\"{builtin}\")"));
    }
    if file.metadata_truthy("profile") {
        types.push("Profile".to_owned());
    }
    if !types.is_empty() {
        properties.push(Property {
            name: "Attributes",
            value: types.join(", "),
        });
    }
    properties.push(Property {
        name: "Storage Engine",
        value: storage.engine.clone(),
    });
    properties.push(Property {
        name: "Storage Format",
        value: format_name(&storage.engine, &storage.format),
    });
    properties.push(Property {
        name: "Storage Handle",
        value: storage.handle.clone(),
    });
    if let Some(custom) = file
        .custom_alt_text()
        .and_then(Value::as_str)
        .filter(|alt| !alt.is_empty())
    {
        properties.push(Property {
            name: "Custom Alt Text",
            value: custom.to_owned(),
        });
    }
    let default_alt = file.default_alt_text(config);
    if !default_alt.is_empty() {
        properties.push(Property {
            name: "Default Alt Text",
            value: default_alt,
        });
    }
    properties
}

/// What the page shows of the file's contents.
async fn content<S: WebState>(
    state: &S,
    file: &File,
    storage: &Storage,
) -> Result<Content, PageError> {
    let config = state.config();
    if file.is_partial || !file.is_viewable_in_browser(config) {
        return Ok(Content::None);
    }
    if file.is_viewable_image(config) {
        return Ok(Content::Image {
            uri: file.view_uri(config),
            alt: file.alt_text(config),
        });
    }
    if file.is_video(config) {
        return Ok(Content::Video {
            uri: file.view_uri(config),
        });
    }
    if file.is_audio(config) {
        return Ok(Content::Audio {
            uri: file.view_uri(config),
        });
    }
    let bare = file.mime_type.split(';').next().unwrap_or("").trim();
    if bare.starts_with("text/") && file.byte_size <= TEXT_LIMIT {
        let data = storage
            .load_data(state.database())
            .await
            .map_err(method_error)?;
        if let Ok(text) = String::from_utf8(data) {
            return Ok(Content::Text(text));
        }
    }
    Ok(Content::None)
}

/// A file in the list.
pub(crate) struct FileItem {
    id: i64,
    phid: String,
    name: String,
    uploaded_html: String,
    size: String,
    temporary: bool,
    partial: bool,
}

#[derive(Template)]
#[template(path = "files.html")]
pub(crate) struct FileList {
    shell: Shell,
    title: &'static str,
    key: &'static str,
    items: Vec<FileItem>,
    next: Option<String>,
}

/// `GET /file/`: the viewer's default query, "Authored".
pub(crate) async fn list<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    style: Style,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
    uri: Uri,
) -> Result<Response, PageError> {
    if style == Style::Phabricator {
        return search::render(
            state.as_ref(),
            &viewer,
            &headers,
            uri.path(),
            None,
            query.as_deref(),
        )
        .await;
    }
    // A logged-out visitor: the Phabricator style only.
    viewer.require_logged_in()?;
    Ok(show_list(state, viewer, "authored", query, uri)
        .await?
        .into_response())
}

/// `POST /file/`: the search form's post ([`search::post()`]).
pub(crate) async fn list_post<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    method: axum::http::Method,
    (uri, headers): (Uri, HeaderMap),
    body: axum::body::Bytes,
) -> Result<Response, PageError> {
    let request = crate::login::request::LoginRequest::new(method, uri, headers, &body);
    search::post(state.as_ref(), &viewer, request, &body).await
}

/// `POST /file/query/<key>/`: the search form's post, as on `/file/`;
/// `edit` (the saved queries' editor) is PHP's.
pub(crate) async fn query_post<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    Path(key): Path<String>,
    method: axum::http::Method,
    (uri, headers): (Uri, HeaderMap),
    body: axum::body::Bytes,
) -> Result<Response, PageError> {
    if key == "edit" {
        return Err(PageError::Fallback("the saved queries' editor"));
    }
    let request = crate::login::request::LoginRequest::new(method, uri, headers, &body);
    search::post(state.as_ref(), &viewer, request, &body).await
}

/// `GET /file/query/<key>/`: the builtin queries.
pub(crate) async fn query<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    style: Style,
    headers: HeaderMap,
    Path(key): Path<String>,
    RawQuery(query): RawQuery,
    uri: Uri,
) -> Result<Response, PageError> {
    if style == Style::Phabricator {
        // The 404 of a query a logged-out visitor doesn't have is the
        // same page as for users.
        return crate::error_pages::shown_to_visitors(
            search::render(
                state.as_ref(),
                &viewer,
                &headers,
                uri.path(),
                Some(&key),
                query.as_deref(),
            )
            .await,
        );
    }
    // A logged-out visitor: the Phabricator style only.
    viewer.require_logged_in()?;
    let key = match key.as_str() {
        "authored" => "authored",
        "all" => "all",
        _ => return Err(PageError::Fallback("a saved file query")),
    };
    Ok(show_list(state, viewer, key, query, uri)
        .await?
        .into_response())
}

/// The `after` cursor of a list's query string; any other parameter is a
/// query PHP builds.
fn cursor(query: Option<&str>) -> Result<Option<String>, PageError> {
    let mut after = None;
    for (key, value) in form_urlencoded::parse(query.unwrap_or("").as_bytes()) {
        match key.as_ref() {
            "after" if !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()) => {
                after = Some(value.into_owned());
            }
            _ => return Err(PageError::Fallback("a search query")),
        }
    }
    Ok(after)
}

async fn show_list<S: WebState>(
    state: Arc<S>,
    viewer: WebUser,
    key: &'static str,
    query: Option<String>,
    uri: Uri,
) -> Result<Page<FileList>, PageError> {
    viewer.require_application(&*state, APPLICATION).await?;
    let after = cursor(query.as_deref())?;
    // The default query is the first builtin one unless the viewer saved
    // or reordered theirs.
    if phab_app_harbormaster::web::has_named_queries(
        state.database(),
        &viewer.user.phid,
        "PhabricatorFileSearchEngine",
    )
    .await?
    {
        return Err(PageError::Fallback("saved search queries"));
    }
    let scope = Scope::new(state.as_ref(), &viewer);
    let mut params = serde_json::Map::new();
    if key == "authored" {
        params.insert(
            "constraints".to_owned(),
            json!({"authorPHIDs": [viewer.user.phid.as_str()], "explicit": true}),
        );
    }
    params.insert("limit".to_owned(), json!(PAGE_SIZE));
    if let Some(after) = &after {
        params.insert("after".to_owned(), json!(after));
    }
    let request = scope.request_with(params);
    let result = files::search::FileSearch
        .execute(&request)
        .await
        .map_err(method_error)?;
    let results = result
        .get("data")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let next = result
        .pointer("/cursor/after")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let ids: Vec<i64> = results
        .iter()
        .filter_map(|item| item.get("id").and_then(Value::as_i64))
        .collect();
    let mut loaded: HashMap<i64, File> = files::load_by_ids(state.database(), &ids)
        .await?
        .into_iter()
        .map(|file| (file.id, file))
        .collect();
    let rows: Vec<File> = ids.iter().filter_map(|id| loaded.remove(id)).collect();
    let phids: Vec<Phid> = rows.iter().map(|file| file.phid.clone()).collect();
    let details = files::details(state.database(), &phids).await?;
    let authors: Vec<Phid> = rows
        .iter()
        .filter_map(|file| file.author_phid.clone())
        .collect();
    let handles = load_handles(state.as_ref(), &scope, &authors).await?;
    let items = rows
        .iter()
        .map(|file| {
            let details = details.get(&file.phid);
            let date = details.map_or_else(String::new, |details| {
                time::format_utc(details.date_created)
            });
            let uploaded_html = match &file.author_phid {
                Some(author) => format!(
                    "Uploaded by {} on {}",
                    handle(&handles, author).link_html(),
                    diff_html::escape(&date)
                ),
                None => format!("Uploaded on {}", diff_html::escape(&date)),
            };
            FileItem {
                id: file.id,
                phid: file.phid.as_str().to_owned(),
                name: file.name.clone(),
                uploaded_html,
                size: files::format_bytes(file.byte_size),
                temporary: details.is_some_and(|details| details.ttl.is_some()),
                partial: file.is_partial,
            }
        })
        .collect();
    let title = if key == "authored" { "Authored" } else { "All" };
    let current = uri.path_and_query().map_or("/", |path| path.as_str());
    Ok(Page(FileList {
        shell: Shell::for_user(state.config(), &viewer, title, current),
        title,
        key,
        items,
        next,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monograms_are_file_ids() {
        assert_eq!(parse_monogram("F12"), Some(12));
        assert_eq!(parse_monogram("F012"), None);
        assert_eq!(parse_monogram("F"), None);
        assert_eq!(parse_monogram("D12"), None);
    }

    #[test]
    fn storage_formats_are_named_like_php() {
        assert_eq!(format_name("blob", "raw"), "Raw Data");
        assert_eq!(format_name("chunks", "raw"), "Chunks");
        assert_eq!(format_name("blob", "x"), "Unknown (\"x\")");
    }
}
