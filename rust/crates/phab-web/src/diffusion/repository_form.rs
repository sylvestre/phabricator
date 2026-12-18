//! The edit form of repositories (`/diffusion/edit/<id>/[page/<page>/]`,
//! `DiffusionRepositoryEditController`, the form of
//! `DiffusionRepositoryEditEngine` through
//! `PhabricatorEditEngine::buildEditResponse()`), for its Basics page (the
//! default page, `head_key()` of the engine's pages, and `page/basics/`)
//! and the Limits, Branches, Staging Area and Text Encoding pages.
//!
//! Basics has `name`, `callsign`, `shortName`, the remarkup `description`
//! and the `projectPHIDs` tokenizer ("Tags", with its `.initial` values);
//! Limits `copyTimeLimit`; Branches `defaultBranch` and the string lists
//! `fetchRefs`, `permanentRefs` and `trackOnly` (textareas, one rule per
//! line, read with `getStrList()`), the last with its deprecation warning;
//! Staging Area its instructions and `stagingAreaURI`; Text Encoding
//! `encoding`. The post runs the Rust `diffusion.repository.edit` editor
//! ([`phab_app_diffusion::repository_edit::apply_form`]) with a web
//! content source, the transactions in the order of PHP's fields; PHP's
//! editor drops those without effect (`setContinueOnNoEffect()`), as the
//! Rust one does. Saving redirects to the page's panel (Basics for Text
//! Encoding) as the engine saw it before the edit (its pages are built
//! first), with the `phfrm` cookie of `newEditResponse()`.
//!
//! The Phabricator style is PHP's page byte for byte: crumbs, a box
//! without the "Configure Form" button (`isEngineConfigurable()` is
//! false) and the form. The modern style has its own template for Basics,
//! which posts the same fields (the tags as hidden inputs, unchanged); the
//! other pages go to PHP in the modern style.
//!
//! Left to PHP (`421`, before writing): creating repositories (no ID), the
//! other pages (Policies, Extensions, Symbols: the Rust editor doesn't
//! write their transactions), lists posted as arrays (`fetchRefs[]`),
//! rule lists with characters beyond ASCII, the edit actions and form keys, forms with parameters,
//! repositories the viewer can't see or edit (PHP's 404 and policy
//! exception), workflow (Ajax) requests, invalid CSRF tokens, posts which
//! aren't edit form posts or lack a field, description metadata other
//! than the empty one (uploaded files), changes to the tags, and every
//! edit the editor leaves to PHP: empty names, several validation errors,
//! the validation errors of the pages other than Basics and of the
//! modern style, descriptions with mentions, references or files,
//! repositories served by a cluster...
//!
//! An edit without effect is saved all the same (the editor continues on
//! no effect). A callsign or short name PHP refuses (invalid, or another
//! repository's) shows the Basics page again in the Phabricator style, as
//! `buildEditResponse()` does: the posted values, the error above the
//! form, and the field's short message ("Invalid", "Duplicate") in its
//! label; nothing is written.

use std::sync::Arc;

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::{IntoResponse, Response};
use phab_app_differential::repository::{self, Repository};
use phab_app_diffusion::repository_edit::FieldError;
use phab_conduit::MethodError;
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

/// The edit engine (`ENGINECONST`), for the submit cookie.
const ENGINE_KEY: &str = "diffusion.repository";
/// The first of the engine's pages.
const BASICS: &str = "basics";

/// A page of the engine Rust serves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FormPage {
    Basics,
    Limits,
    Branches,
    Staging,
    Encoding,
}

impl FormPage {
    /// The page of `page/<key>/`.
    fn from_key(key: &str) -> Option<Self> {
        Some(match key {
            BASICS => Self::Basics,
            "limits" => Self::Limits,
            "branches" => Self::Branches,
            "staging" => Self::Staging,
            "encoding" => Self::Encoding,
            _ => return None,
        })
    }

    /// The management panel of the page's view URI.
    fn panel(self) -> &'static str {
        match self {
            Self::Basics | Self::Encoding => BASICS,
            Self::Limits => "limits",
            Self::Branches => "branches",
            Self::Staging => "staging",
        }
    }
}

/// The deprecation warning of "Track Only" (`setControlInstructions()`),
/// as remarkup renders it.
const TRACK_ONLY_WARNING: &str = "<div class=\"remarkup-warning\"><span \
     class=\"remarkup-note-word\">WARNING:</span> The &quot;Track Only&quot; feature is \
     deprecated. Use &quot;Fetch Refs&quot; and &quot;Permanent Refs&quot; instead. This \
     feature will be removed in a future version of this software.</div>";

/// The instructions of "Staging Area URI", as remarkup renders them.
const STAGING_INSTRUCTIONS: &str = "<p>To make it easier to run integration tests and \
     builds on code under review, you can configure a <strong>Staging Area</strong>. When \
     <tt class=\"remarkup-monospaced\">arc</tt> creates a diff, it will push a copy of the \
     changes to the configured staging area with a corresponding tag.</p>\n\n<div \
     class=\"remarkup-important\"><span class=\"remarkup-note-word\">IMPORTANT:</span> This \
     feature is new, experimental, and not supported. Use it at your own risk.</div>";

/// The string list fields of the Branches page, in order.
const REF_LISTS: [(&str, &str); 3] = [
    ("fetchRefs", "Fetch Refs"),
    ("permanentRefs", "Permanent Refs"),
    ("trackOnly", "Track Only"),
];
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
        // The edit engine's `executeOne()`: the exception of
        // `DiffusionRepositoryEditController`, under Diffusion's crumb.
        return Err(super::edit_rejection(
            state,
            viewer,
            &found,
            crate::error_pages::Controller::new(&super::dialogs::DIFFUSION_DIALOG, "/diffusion/"),
        )
        .await);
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
        (&id, FormPage::Basics),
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
    let Some(page) = FormPage::from_key(&page) else {
        return Err(PageError::Fallback(
            "the pages of the repository form whose fields Rust doesn't write",
        ));
    };
    respond(
        state.as_ref(),
        &viewer,
        (&id, page),
        (method, style, uri, headers, body),
    )
    .await
}

/// The form, or its post.
async fn respond<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (id, page): (&str, FormPage),
    (method, style, uri, headers, body): (Method, Style, Uri, HeaderMap, Bytes),
) -> Result<Response, PageError> {
    if uri.query().is_some_and(|query| !query.is_empty()) {
        return Err(PageError::Fallback("edit forms with parameters"));
    }
    let repository = editable(state, viewer, id).await?;
    let current = tags(state, &repository).await?;
    // The page's panel, as the engine's pages saw it before the edit.
    let panel = format!("{}manage/{}/", repository.uri(), page.panel());
    let request = LoginRequest::new(method, uri.clone(), headers.clone(), &body);
    if !request.is_post() {
        if page != FormPage::Basics && style != Style::Phabricator {
            return Err(PageError::Fallback(
                "the repository form's other pages in the modern style",
            ));
        }
        if style == Style::Phabricator {
            return render(
                state,
                viewer,
                &headers,
                (&repository, &uri, &panel, page),
                (current, None),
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
    let transactions = match page {
        FormPage::Basics => transactions(&request, &current)?,
        _ => page_transactions(&request, page)?,
    };
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    let mut params = Map::new();
    params.insert("objectIdentifier".to_owned(), json!(repository.id));
    params.insert("transactions".to_owned(), Value::Array(transactions));
    let context = web_edit::context(state);
    let api = web_edit::request(state, &context, viewer, params);
    match phab_app_diffusion::repository_edit::apply_form(&api, WEB_SOURCE).await {
        Err(MethodError::Conduit { .. })
            if page == FormPage::Basics && style == Style::Phabricator =>
        {
            // PHP's form again, with the posted values and its errors
            // (`setValidationException()`); nothing is written.
            let errors = phab_app_diffusion::repository_edit::form_errors(&api)
                .await
                .map_err(project_edit::method_error)?;
            if errors.is_empty() {
                return Err(PageError::Fallback("edits PHP refuses"));
            }
            let field = |key: &str| request.str(key).unwrap_or_default().to_owned();
            let posted = Posted {
                name: field("name"),
                callsign: field("callsign"),
                short_name: field("shortName"),
                description: field("description"),
                errors,
            };
            return render(
                state,
                viewer,
                &headers,
                (&repository, &uri, &panel, page),
                (current, Some(posted)),
            )
            .await;
        }
        result => {
            result.map_err(project_edit::method_error)?;
        }
    }
    // `newEditResponse()`.
    let mut request = request;
    request.set_submit_cookie(state.config(), ENGINE_KEY, state.now());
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

/// The editor's transactions for the posted fields of a page other than
/// Basics, in the order of PHP's fields.
fn page_transactions(request: &LoginRequest, page: FormPage) -> Result<Vec<Value>, PageError> {
    let field = |name: &str| {
        request
            .str(name)
            .map(str::to_owned)
            .ok_or(PageError::Fallback("a form without one of its fields"))
    };
    let text = |name: &str| -> Result<Value, PageError> {
        Ok(json!({"type": name, "value": field(name)?}))
    };
    Ok(match page {
        FormPage::Basics => Vec::new(),
        FormPage::Limits => vec![text("copyTimeLimit")?],
        FormPage::Staging => vec![text("stagingAreaURI")?],
        FormPage::Encoding => vec![text("encoding")?],
        FormPage::Branches => {
            let mut transactions = vec![text("defaultBranch")?];
            for (name, _) in REF_LISTS {
                // `AphrontStringListHTTPParameterType`: `getArr()` first.
                if !request.array(name).is_empty() {
                    return Err(PageError::Fallback("string lists posted as arrays"));
                }
                transactions.push(json!({"type": name, "value": str_list(&field(name)?)?}));
            }
            transactions
        }
    })
}

/// `getStrList()`: the text split on `[\s,]+`, without empty parts.
fn str_list(text: &str) -> Result<Vec<String>, PageError> {
    if !text.is_ascii() {
        return Err(PageError::Fallback("string lists beyond ASCII"));
    }
    Ok(text
        .split([' ', '\t', '\n', '\x0B', '\x0C', '\r', ','])
        .filter(|part| !part.is_empty())
        .map(str::to_owned)
        .collect())
}

/// A detail as a text control shows it: strings as they are, numbers
/// printed, nothing for `null`.
fn detail_text(repository: &Repository, key: &str) -> Result<Option<String>, PageError> {
    match repository.detail(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(Value::Number(number)) if number.is_i64() => Ok(Some(number.to_string())),
        Some(_) => Err(PageError::Fallback("repository details Rust can't show")),
    }
}

/// The rules of a ref list as the textarea shows them
/// (`implode("\n", ...)`): the list of `fetch-rules`, the keys of the
/// filters.
fn rules_text(repository: &Repository, name: &str) -> Result<String, PageError> {
    let unknown = || PageError::Fallback("ref rules Rust can't show");
    let rules: Vec<String> = match (
        name,
        repository.detail(match name {
            "fetchRefs" => "fetch-rules",
            "permanentRefs" => "close-commits-filter",
            _ => "branch-filter",
        }),
    ) {
        (_, None) => Vec::new(),
        ("fetchRefs", Some(Value::Array(rules))) => rules
            .iter()
            .map(|rule| rule.as_str().map(str::to_owned))
            .collect::<Option<_>>()
            .ok_or_else(unknown)?,
        (_, Some(Value::Array(rules))) if rules.is_empty() => Vec::new(),
        ("permanentRefs" | "trackOnly", Some(Value::Object(rules))) => {
            rules.keys().cloned().collect()
        }
        _ => return Err(unknown()),
    };
    Ok(rules.join("\n"))
}

/// The controls of a page other than Basics.
fn page_controls(repository: &Repository, page: FormPage) -> Result<Vec<Control>, PageError> {
    let text = |label: &str, name: &str, key: &str| -> Result<Control, PageError> {
        Ok(Control::EditText {
            label: label.to_owned(),
            name: name.to_owned(),
            value: detail_text(repository, key)?,
            required: false,
            caption: None,
        })
    };
    let mut controls = Vec::new();
    match page {
        FormPage::Basics => {}
        FormPage::Limits => {
            controls.push(text("Clone/Fetch Timeout", "copyTimeLimit", "limit.copy")?);
        }
        FormPage::Encoding => controls.push(text("Text Encoding", "encoding", "encoding")?),
        FormPage::Staging => {
            controls.push(Control::Instructions(STAGING_INSTRUCTIONS.to_owned()));
            controls.push(text("Staging Area URI", "stagingAreaURI", "staging-uri")?);
        }
        FormPage::Branches => {
            controls.push(text("Default Branch", "defaultBranch", "default-branch")?);
            for (name, label) in REF_LISTS {
                if name == "trackOnly" {
                    controls.push(Control::Instructions(TRACK_ONLY_WARNING.to_owned()));
                }
                controls.push(Control::TextArea {
                    label: label.to_owned(),
                    name: Some(name.to_owned()),
                    value: rules_text(repository, name)?,
                    height: None,
                    read_only: false,
                    sigil: None,
                });
            }
        }
    }
    Ok(controls)
}

/// The values of the Basics page PHP refused, and its errors.
struct Posted {
    name: String,
    callsign: String,
    short_name: String,
    description: String,
    errors: Vec<FieldError>,
}

/// The form in the Phabricator style; with `posted`, the Basics page PHP
/// shows again after a validation error.
async fn render<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    (repository, uri, panel, page): (&Repository, &Uri, &str, FormPage),
    (current, posted): (Vec<String>, Option<Posted>),
) -> Result<Response, PageError> {
    let config = state.config();
    let messages: Vec<String> = posted
        .iter()
        .flat_map(|posted| posted.errors.iter().map(|error| error.message.clone()))
        .collect();
    let mut controls = if page == FormPage::Basics {
        basics_controls(state, viewer, repository, (current, posted)).await?
    } else {
        page_controls(repository, page)?
    };
    controls.push(Control::SubmitCancel {
        value: "Save Changes".to_owned(),
        cancel_uri: panel.to_owned(),
    });
    let chrome = Chrome::load(state, viewer, headers).await?;
    let mut resources = Resources::new(0);
    let heading = format!("Edit Repository: {}", repository.name);
    let mut form_box = ObjectBox::new();
    form_box.header = Some(Header::new(heading.clone()));
    form_box.background = Some("phui-box-white-config".to_owned());
    form_box.validation_errors = messages;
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
    let view = page::Page {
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
    let html = chrome.render(&mut resources, config, &view, &body, headers)?;
    Ok(page::html_response(config, headers, state.now(), html))
}

/// The controls of the Basics page: the repository's values, or those
/// posted, each field marked with the short message of its transaction's
/// first error (`getValidationExceptionShortMessage()`); a submitted
/// form loses the "Required" of fields without an error
/// (`PhabricatorEditField::renderControl()`).
async fn basics_controls<S: WebState>(
    state: &S,
    viewer: &WebUser,
    repository: &Repository,
    (current, posted): (Vec<String>, Option<Posted>),
) -> Result<Vec<Control>, PageError> {
    let chunk_threshold = phab_app_files::storage::Engines::from_config(state.config())
        .map_err(|_| PageError::Fallback("file storage Rust can't describe"))?
        .chunk_threshold();
    let tokens = revision_edit_page::tokens(state, viewer, &current).await?;
    let submitted = posted.is_some();
    let (name, callsign, short_name, text, errors) = match posted {
        Some(posted) => (
            posted.name,
            Some(posted.callsign),
            Some(posted.short_name),
            posted.description,
            posted.errors,
        ),
        None => (
            repository.name.clone(),
            repository.callsign.clone(),
            repository.slug.clone(),
            description(repository)?,
            Vec::new(),
        ),
    };
    let marked = |kind: &str, control: Control| match errors.iter().find(|e| e.kind == kind) {
        Some(error) => Control::Error(Box::new(control), error.short.to_owned()),
        None => control,
    };
    Ok(vec![
        marked(
            "repo:name",
            Control::EditText {
                label: "Name".to_owned(),
                name: "name".to_owned(),
                value: Some(name),
                required: !submitted,
                caption: None,
            },
        ),
        marked(
            "repo:callsign",
            Control::EditText {
                label: "Callsign".to_owned(),
                name: "callsign".to_owned(),
                value: callsign,
                required: false,
                caption: None,
            },
        ),
        marked(
            "repo:slug",
            Control::EditText {
                label: "Short Name".to_owned(),
                name: "shortName".to_owned(),
                value: short_name,
                required: false,
                caption: None,
            },
        ),
        marked(
            "repo:description",
            Control::Remarkup {
                label: "Description".to_owned(),
                name: "description".to_owned(),
                value: text,
                required: false,
                chunk_threshold,
            },
        ),
        Control::EditTokenizer {
            label: "Tags".to_owned(),
            name: TAGS.0.to_owned(),
            datasource: "PhabricatorProjectDatasource".to_owned(),
            placeholder: "Type a project name...".to_owned(),
            tokens,
            limit: None,
            initial: current,
        },
    ])
}
