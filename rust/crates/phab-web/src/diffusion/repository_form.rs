//! The edit form of repositories (`/diffusion/edit/<id>/[page/<page>/]`,
//! `DiffusionRepositoryEditController`, the form of
//! `DiffusionRepositoryEditEngine` through
//! `PhabricatorEditEngine::buildEditResponse()`), for its Basics page: the
//! default page (`head_key()` of the engine's pages) and `page/basics/`.
//!
//! The page's fields are `name`, `callsign`, `shortName`, the remarkup
//! `description` and the `projectPHIDs` tokenizer ("Tags", with its
//! `.initial` values). The post runs the Rust `diffusion.repository.edit`
//! editor ([`phab_app_diffusion::repository_edit::apply_form`]) with a web
//! content source, the transactions in the order of PHP's fields; PHP's
//! editor drops those without effect (`setContinueOnNoEffect()`), as the
//! Rust one does. Saving redirects to the Basics panel as the engine saw
//! it before the edit (its pages are built first), with the `phfrm`
//! cookie of `newEditResponse()`.
//!
//! The Phabricator style is PHP's page byte for byte: crumbs, a box
//! without the "Configure Form" button (`isEngineConfigurable()` is
//! false) and the form. The modern style has its own template, which posts
//! the same fields (the tags as hidden inputs, unchanged).
//!
//! Left to PHP (`421`, before writing): creating repositories (no ID), the
//! other pages (Limits, Policies, Branches, Text Encoding, Extensions,
//! Symbols, Staging Area: the Rust editor doesn't write their
//! transactions), the edit actions and form keys, forms with parameters,
//! repositories the viewer can't see or edit (PHP's 404 and policy
//! exception), workflow (Ajax) requests, invalid CSRF tokens, posts which
//! aren't edit form posts or lack a field, description metadata other
//! than the empty one (uploaded files), changes to the tags, and every
//! edit the editor leaves to PHP: edits without effect, empty names, the
//! validation errors PHP shows on the form, descriptions with mentions,
//! references or files, repositories served by a cluster...

use std::sync::Arc;

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::{IntoResponse, Response};
use phab_app_differential::repository::{self, Repository};
use phab_db::edges;
use phab_db::editor::WEB_SOURCE;
use serde_json::{Map, Value, json};

use super::APPLICATION;
use crate::error::PageError;
use crate::login::request::LoginRequest;
use crate::phui::Resources;
use crate::phui::form::Control;
use crate::phui::page::{self, Chrome};
use crate::phui::views::{Crumb, Header, ObjectBox};
use crate::response::Page;
use crate::shell::Shell;
use crate::state::WebState;
use crate::style::Style;
use crate::viewer::WebUser;
use crate::{project_edit, revision_edit, revision_edit_page, web_edit};

/// `PhabricatorCookies::COOKIE_SUBMIT`.
const SUBMIT_COOKIE: &str = "phfrm";
/// `getEditEngineSubmitKey()`.
const SUBMIT_KEY: &str = "edit-engine/diffusion.repository";
/// The page Rust serves: the first of the engine's pages.
const BASICS: &str = "basics";
/// The tags tokenizer's key and edit type.
const TAGS: (&str, &str) = ("projectPHIDs", "projects");

#[derive(Template)]
#[template(path = "diffusion_repository_edit.html")]
pub(crate) struct EditPage {
    shell: Shell,
    title: String,
    action: String,
    name: String,
    callsign: String,
    short_name: String,
    description: String,
    tags: Vec<String>,
    cancel: String,
}

/// The repository `id`, which the viewer must see and edit
/// (`newObjectQuery()` with `CAN_VIEW` and `CAN_EDIT`).
async fn editable<S: WebState>(
    state: &S,
    viewer: &WebUser,
    id: &str,
) -> Result<Repository, PageError> {
    viewer.require_application(state, APPLICATION).await?;
    if !id.bytes().all(|byte| byte.is_ascii_digit()) || id.starts_with('0') {
        return Err(PageError::Fallback(
            "repository edit routes Rust doesn't know",
        ));
    }
    let database = state.database();
    let config = state.config();
    let as_viewer = viewer.user.viewer();
    let found = repository::load_by_identifiers(database, &[id.to_owned()])
        .await?
        .remove(id)
        .ok_or(PageError::Fallback("repositories which don't exist"))?;
    let found = repository::visible(database, config, &as_viewer, vec![found], state.now())
        .await
        .map_err(|error| PageError::Internal(Box::new(error)))?
        .into_iter()
        .next()
        .ok_or(PageError::Fallback("repositories the viewer can't see"))?;
    let can_edit = repository::can_edit(database, config, &as_viewer, &found, state.now())
        .await
        .map_err(|error| PageError::Internal(Box::new(error)))?;
    if !can_edit {
        return Err(PageError::Fallback("repositories the viewer can't edit"));
    }
    Ok(found)
}

/// The repository's tags, in the order PHP's edge query reads them.
async fn tags<S: WebState>(state: &S, repository: &Repository) -> Result<Vec<String>, PageError> {
    let phids = std::slice::from_ref(&repository.phid);
    let mut tags: Vec<String> =
        edges::load_destination_phids(state.database(), phids, &[edges::OBJECT_HAS_PROJECT], None)
            .await?
            .iter()
            .map(ToString::to_string)
            .collect();
    tags.reverse();
    Ok(tags)
}

/// `getDetail('description')` as the text control shows it.
fn description(repository: &Repository) -> Result<String, PageError> {
    match repository.detail("description") {
        Some(Value::String(text)) => Ok(text.clone()),
        None | Some(Value::Null) => Ok(String::new()),
        Some(_) => Err(PageError::Fallback("descriptions which are not text")),
    }
}

/// `GET|POST /diffusion/edit/{id}/`.
#[expect(
    clippy::too_many_arguments,
    reason = "the request's parts, as axum hands them"
)]
pub(crate) async fn edit_default<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path(id): Path<String>,
    method: Method,
    style: Style,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    respond(
        state.as_ref(),
        &viewer,
        &id,
        (method, style, uri, headers, body),
    )
    .await
}

/// `GET|POST /diffusion/edit/{id}/page/{page}/`.
#[expect(
    clippy::too_many_arguments,
    reason = "the request's parts, as axum hands them"
)]
pub(crate) async fn edit_page<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path((id, page)): Path<(String, String)>,
    method: Method,
    style: Style,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    if page != BASICS {
        return Err(PageError::Fallback(
            "the pages of the repository form whose fields Rust doesn't write",
        ));
    }
    respond(
        state.as_ref(),
        &viewer,
        &id,
        (method, style, uri, headers, body),
    )
    .await
}

/// The form, or its post.
async fn respond<S: WebState>(
    state: &S,
    viewer: &WebUser,
    id: &str,
    (method, style, uri, headers, body): (Method, Style, Uri, HeaderMap, Bytes),
) -> Result<Response, PageError> {
    if uri.query().is_some_and(|query| !query.is_empty()) {
        return Err(PageError::Fallback("edit forms with parameters"));
    }
    let repository = editable(state, viewer, id).await?;
    let current = tags(state, &repository).await?;
    // The Basics panel, as the engine's pages saw it before the edit.
    let panel = format!("{}manage/{BASICS}/", repository.uri());
    let request = LoginRequest::new(method, uri.clone(), headers.clone(), &body);
    if !request.is_post() {
        if style == Style::Phabricator {
            return render(
                state,
                viewer,
                &headers,
                (&repository, &uri, &panel),
                current,
            )
            .await;
        }
        let title = format!("Edit Repository: {}", repository.name);
        let current_uri = uri.path_and_query().map_or("/", |path| path.as_str());
        return Ok(Page(EditPage {
            shell: Shell::for_user(state.config(), viewer, &title, current_uri),
            title,
            action: uri.path().to_owned(),
            name: repository.name.clone(),
            callsign: repository.callsign.clone().unwrap_or_default(),
            short_name: repository.slug.clone().unwrap_or_default(),
            description: description(&repository)?,
            tags: current,
            cancel: panel,
        })
        .into_response());
    }
    web_edit::check_form_post(state, viewer, &request)?;
    if !request.bool("editEngine") {
        // PHP shows the form again.
        return Err(PageError::Fallback("posts which aren't edit form posts"));
    }
    let transactions = transactions(&request, &current)?;
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    let mut params = Map::new();
    params.insert("objectIdentifier".to_owned(), json!(repository.id));
    params.insert("transactions".to_owned(), Value::Array(transactions));
    let context = web_edit::context(state);
    let api = web_edit::request(state, &context, viewer, params);
    phab_app_diffusion::repository_edit::apply_form(&api, WEB_SOURCE)
        .await
        .map_err(project_edit::method_error)?;
    // `newEditResponse()`.
    let mut request = request;
    request.set_temporary_cookie(state.config(), SUBMIT_COOKIE, SUBMIT_KEY, state.now());
    Ok(request.redirect(state.config(), &panel))
}

/// The editor's transactions for the posted fields, in the order of PHP's
/// fields, or why PHP must answer.
fn transactions(request: &LoginRequest, current: &[String]) -> Result<Vec<Value>, PageError> {
    let field = |name: &str| {
        request
            .str(name)
            .map(str::to_owned)
            .ok_or(PageError::Fallback("a form without one of its fields"))
    };
    // `AphrontRemarkupHTTPParameterType`: files the control uploaded are
    // in the metadata, which PHP attaches.
    if !matches!(
        request.str("description_metadata"),
        None | Some("" | "{}" | "[]")
    ) {
        return Err(PageError::Fallback("descriptions with remarkup metadata"));
    }
    let mut transactions = Vec::new();
    for key in ["name", "callsign", "shortName", "description"] {
        transactions.push(json!({"type": key, "value": field(key)?}));
    }
    let initial = request
        .array(&format!("{}.initial", TAGS.0))
        .into_iter()
        .map(|(_, value)| value)
        .collect();
    let posted = (revision_edit::list(request, TAGS.0), initial);
    if revision_edit::list_change(TAGS.1, &posted, current)
        .map_err(PageError::Fallback)?
        .is_some()
    {
        return Err(PageError::Fallback("changes to a repository's tags"));
    }
    Ok(transactions)
}

/// The form in the Phabricator style.
async fn render<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    (repository, uri, panel): (&Repository, &Uri, &str),
    current: Vec<String>,
) -> Result<Response, PageError> {
    let config = state.config();
    let chunk_threshold = phab_app_files::storage::Engines::from_config(config)
        .map_err(|_| PageError::Fallback("file storage Rust can't describe"))?
        .chunk_threshold();
    let tokens = revision_edit_page::tokens(state, viewer, &current).await?;
    let chrome = Chrome::load(state, viewer, headers).await?;

    let mut resources = Resources::new(0);
    let controls = vec![
        Control::EditText {
            label: "Name".to_owned(),
            name: "name".to_owned(),
            value: Some(repository.name.clone()),
            required: true,
            caption: None,
        },
        Control::EditText {
            label: "Callsign".to_owned(),
            name: "callsign".to_owned(),
            value: repository.callsign.clone(),
            required: false,
            caption: None,
        },
        Control::EditText {
            label: "Short Name".to_owned(),
            name: "shortName".to_owned(),
            value: repository.slug.clone(),
            required: false,
            caption: None,
        },
        Control::Remarkup {
            label: "Description".to_owned(),
            name: "description".to_owned(),
            value: description(repository)?,
            required: false,
            chunk_threshold,
        },
        Control::EditTokenizer {
            label: "Tags".to_owned(),
            name: TAGS.0.to_owned(),
            datasource: "PhabricatorProjectDatasource".to_owned(),
            placeholder: "Type a project name...".to_owned(),
            tokens,
            limit: None,
            initial: current,
        },
        Control::SubmitCancel {
            value: "Save Changes".to_owned(),
            cancel_uri: panel.to_owned(),
        },
    ];
    let heading = format!("Edit Repository: {}", repository.name);
    let mut form_box = ObjectBox::new();
    form_box.header = Some(Header::new(heading.clone()));
    form_box.background = Some("phui-box-white-config".to_owned());
    let user_name = viewer.user.user_name.clone();
    let csrf = viewer.csrf_token.clone();
    // `buildEditForm()`: the form posts to the request's path.
    let action = uri.path().to_owned();
    form_box.children = Box::new(move |resources: &mut Resources| {
        crate::phui::form::form_view_with(
            resources,
            &csrf,
            &user_name,
            Some(&action),
            &[("editEngine", "true")],
            &controls,
        )
    });
    let footer = form_box.render(&mut resources);
    let body = crate::phui::views::two_column_without_header(&mut resources, &footer);
    let diffusion = &super::search::DIFFUSION;
    let page = page::Page {
        title: heading,
        application: diffusion,
        crumb_actions: Vec::new(),
        crumbs: vec![
            Crumb {
                name: diffusion.name.to_owned(),
                href: Some("/diffusion/".to_owned()),
                icon: Some(diffusion.icon.to_owned()),
            },
            Crumb {
                name: repository.display_name(),
                href: Some(panel.to_owned()),
                icon: None,
            },
            Crumb {
                name: "Edit".to_owned(),
                href: None,
                icon: None,
            },
        ],
        crumbs_border: true,
        nav: None,
        application_menu: Vec::new(),
        classes: Vec::new(),
    };
    let html = chrome.render(&mut resources, config, &page, &body, headers)?;
    Ok(page::html_response(config, headers, state.now(), html))
}
