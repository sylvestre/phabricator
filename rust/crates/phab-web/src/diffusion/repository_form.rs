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
//! other pages Rust writes are modern dialogs posting the same fields, and
//! PHP's validation errors are shown on them (nothing written).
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
use phab_app_diffusion::repository_edit::{self, FieldError};
use phab_conduit::MethodError;
use phab_db::edges;
use phab_db::editor::WEB_SOURCE;
use serde_json::{Map, Value, json};

use super::APPLICATION;
use crate::error::PageError;
use crate::login::request::LoginRequest;
use crate::modern_dialog::{DialogField, ModernDialog};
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

/// [`TRACK_ONLY_WARNING`] as text, for the modern style.
const TRACK_ONLY_WARNING_TEXT: &str = "WARNING: The \"Track Only\" feature is deprecated. Use \
     \"Fetch Refs\" and \"Permanent Refs\" instead. This feature will be removed in a future \
     version of this software.";

/// [`STAGING_INSTRUCTIONS`] as text, for the modern style.
const STAGING_INSTRUCTIONS_TEXT: &str = "To make it easier to run integration tests and builds \
     on code under review, you can configure a Staging Area. When arc creates a diff, it will \
     push a copy of the changes to the configured staging area with a corresponding tag. \
     IMPORTANT: This feature is new, experimental, and not supported. Use it at your own risk.";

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
    /// PHP's validation errors of a refused post, and the short messages
    /// of the fields (`repo:name`, `repo:callsign`, `repo:slug`,
    /// `repo:description`).
    errors: Vec<String>,
    name_error: Option<&'static str>,
    callsign_error: Option<&'static str>,
    short_name_error: Option<&'static str>,
    description_error: Option<&'static str>,
}

/// The repository `id`, which the viewer must see and edit
/// (`newObjectQuery()` with `CAN_VIEW` and `CAN_EDIT`).
pub(super) async fn editable<S: WebState>(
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
        // PHP's 404, as for the repositories the viewer can't see: both
        // are PHP's, so that the answers don't tell them apart.
        .ok_or(PageError::Fallback("repositories the viewer can't see"))?;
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
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    Path(id): Path<String>,
    method: Method,
    style: Style,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    // `DiffusionRepositoryEditController` is for users: PHP's login page
    // for visitors, before anything loads; so are its actions without an
    // ID (`edit/nocreate/`...), PHP's for users.
    if super::EDIT_ACTIONS.contains(&id.as_str()) {
        // Actions without an ID create repositories.
        super::creation_rejection(state.as_ref(), &viewer, &body).await?;
        return Err(PageError::Fallback("Diffusion pages Rust doesn't draw"));
    }
    super::require_login_at(&viewer, &id)?;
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
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    Path((id, page)): Path<(String, String)>,
    method: Method,
    style: Style,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    // `DiffusionRepositoryEditController` is for users: PHP's login page
    // for visitors, before anything loads.
    super::require_login_at(&viewer, &id)?;
    let Some(page) = FormPage::from_key(&page) else {
        // The edit engine loads the repository with its view and edit
        // capabilities before it selects the page: the policy exception of
        // viewers who can't edit it, whatever the page.
        let repository = editable(state.as_ref(), &viewer, &id).await?;
        // The Policies and Symbols pages of a Git repository as a plain
        // `GET` shows them; their posts are PHP's (the Rust editor doesn't
        // write their fields), Mercurial's too.
        if method == Method::GET
            && body.is_empty()
            && uri.query().is_none()
            && style == Style::Phabricator
            && matches!(page.as_str(), "policies" | "symbols")
        {
            match repository.vcs.as_str() {
                "git" => {}
                "hg" => return Err(PageError::Fallback("Mercurial repositories")),
                _ => return Err(PageError::Fallback("repositories other than Git")),
            }
            return read_only_page(
                state.as_ref(),
                &viewer,
                &headers,
                (&repository, &uri, &page),
            )
            .await;
        }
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
#[allow(clippy::too_many_lines)]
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
    let modern = Modern {
        state,
        viewer,
        uri: &uri,
        repository: &repository,
        page,
        panel: &panel,
    };
    if !request.is_post() {
        if style != Style::Phabricator {
            return modern.render(current, None);
        }
        return render(
            state,
            viewer,
            &headers,
            (&repository, &uri, &panel, page),
            (current, None),
        )
        .await;
    }
    web_edit::check_form_post(state, viewer, &request)?;
    if !request.bool("editEngine") {
        // PHP shows the form again, as a get does.
        if style != Style::Phabricator {
            return modern.render(current, None);
        }
        return render(
            state,
            viewer,
            &headers,
            (&repository, &uri, &panel, page),
            (current, None),
        )
        .await;
    }
    let transactions = if page == FormPage::Basics {
        transactions(&request, &current)?
    } else {
        let (transactions, values) = page_transactions(&request, page)?;
        let errors = page_errors(&repository, page, &values)?;
        if !errors.is_empty() {
            if style != Style::Phabricator {
                // The posted values and the errors; nothing is written.
                let response = modern.render(current, Some(Refused::Page(values, errors)))?;
                return Ok(crate::style::unwritten(response));
            }
            // PHP's page again, with the posted values and its errors;
            // nothing is written.
            let response = render_page(
                state,
                viewer,
                &headers,
                (&repository, &uri, &panel, page),
                (values, errors),
            )
            .await?;
            return Ok(crate::style::unwritten(response));
        }
        transactions
    };
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    let name_missing = page == FormPage::Basics && request.str("name") == Some("");
    let mut params = Map::new();
    params.insert("objectIdentifier".to_owned(), json!(repository.id));
    params.insert("transactions".to_owned(), Value::Array(transactions));
    let context = web_edit::context(state);
    let api = web_edit::request(state, &context, viewer, params);
    if name_missing {
        // The editor leaves empty names to PHP: PHP's form again with its
        // error, when it is the only one.
        let others = phab_app_diffusion::repository_edit::form_errors_without_name(&api)
            .await
            .map_err(project_edit::method_error)?;
        if !others.is_empty() {
            return Err(PageError::Fallback(
                "empty names with other validation errors",
            ));
        }
        let field = |key: &str| request.str(key).unwrap_or_default().to_owned();
        let posted = Posted {
            name: String::new(),
            callsign: field("callsign"),
            short_name: field("shortName"),
            description: field("description"),
            errors: vec![FieldError {
                kind: "repo:name",
                short: "Required",
                message: "Repositories must have a name.".to_owned(),
            }],
        };
        let response = if style == Style::Phabricator {
            render(
                state,
                viewer,
                &headers,
                (&repository, &uri, &panel, page),
                (current, Some(posted)),
            )
            .await?
        } else {
            modern.render(current, Some(Refused::Basics(posted)))?
        };
        return Ok(crate::style::unwritten(response));
    }
    let control = if page == FormPage::Basics {
        description_metadata(&request)?
    } else {
        json!([])
    };
    let applied =
        phab_app_diffusion::repository_edit::apply_form_with_metadata(&api, WEB_SOURCE, &control)
            .await;
    match applied {
        Err(MethodError::Conduit { .. }) if page == FormPage::Basics => {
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
            if style != Style::Phabricator {
                let response = modern.render(current, Some(Refused::Basics(posted)))?;
                return Ok(crate::style::unwritten(response));
            }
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

/// The description's remarkup metadata (`AphrontRemarkupHTTPParameterType`,
/// the transaction's `remarkup.control`): the form's `{}` (an empty PHP
/// array), or the files the control uploaded (`attachedFilePHIDs`), which
/// the editor attaches when the description embeds them.
fn description_metadata(request: &LoginRequest) -> Result<Value, PageError> {
    let unusual = PageError::Fallback("descriptions with remarkup metadata");
    match request.str("description_metadata") {
        None | Some("" | "{}" | "[]") => Ok(json!([])),
        Some(text) => match serde_json::from_str::<Value>(text) {
            Ok(Value::Object(map))
                if map.len() == 1
                    && map
                        .get("attachedFilePHIDs")
                        .and_then(Value::as_array)
                        .is_some_and(|phids| phids.iter().all(Value::is_string)) =>
            {
                Ok(Value::Object(map))
            }
            _ => Err(unusual),
        },
    }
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
    description_metadata(request)?;
    let mut transactions = Vec::new();
    for key in ["name", "callsign", "shortName", "description"] {
        // A callsign or short name missing from the post is `null`, which
        // their transactions read as the empty string does.
        let value = match key {
            "callsign" | "shortName" => request.str(key).unwrap_or_default().to_owned(),
            _ => field(key)?,
        };
        transactions.push(json!({"type": key, "value": value}));
    }
    let initial = request
        .array(&format!("{}.initial", TAGS.0))
        .into_iter()
        .map(|(_, value)| value)
        .collect();
    let posted = (revision_edit::list(request, TAGS.0), initial);
    // The tags' transaction, after the texts' (the editor checks them).
    transactions
        .extend(revision_edit::list_change(TAGS.1, &posted, current).map_err(PageError::Fallback)?);
    Ok(transactions)
}

/// The values posted to a page other than Basics, as its fields read
/// them: texts, or the rules of a string list.
#[derive(Debug, Clone)]
enum PostedValue {
    Text(String),
    List(Vec<String>),
}

/// A field's name and what was posted for it.
type PostedField = (&'static str, PostedValue);

/// The editor's transactions for the posted fields of a page other than
/// Basics, in the order of PHP's fields, and the values they read.
fn page_transactions(
    request: &LoginRequest,
    page: FormPage,
) -> Result<(Vec<Value>, Vec<PostedField>), PageError> {
    let field = |name: &str| {
        request
            .str(name)
            .map(str::to_owned)
            .ok_or(PageError::Fallback("a form without one of its fields"))
    };
    let mut values = Vec::new();
    let mut text = |name: &'static str| -> Result<(), PageError> {
        values.push((name, PostedValue::Text(field(name)?)));
        Ok(())
    };
    match page {
        FormPage::Basics => {}
        FormPage::Limits => text("copyTimeLimit")?,
        FormPage::Staging => text("stagingAreaURI")?,
        FormPage::Encoding => text("encoding")?,
        FormPage::Branches => {
            text("defaultBranch")?;
            for (name, _) in REF_LISTS {
                values.push((name, PostedValue::List(posted_list(request, name)?)));
            }
        }
    }
    let transactions = values
        .iter()
        .map(|(name, value)| match value {
            PostedValue::Text(text) => json!({"type": name, "value": text}),
            PostedValue::List(rules) => json!({"type": name, "value": rules}),
        })
        .collect();
    Ok((transactions, values))
}

/// `AphrontStringListHTTPParameterType`: the list posted as an array
/// (`getArr()`, appended values only), else `getStrList()`, else the
/// empty list when the field is missing (`getDefaultValue()`).
fn posted_list(request: &LoginRequest, name: &str) -> Result<Vec<String>, PageError> {
    let array = request.array(name);
    if !array.is_empty() {
        if array
            .iter()
            .any(|(key, value)| !key.is_empty() || value.is_empty() || !value.is_ascii())
        {
            return Err(PageError::Fallback("string lists posted as arrays"));
        }
        return Ok(array.into_iter().map(|(_, value)| value).collect());
    }
    match request.str(name) {
        Some(text) => str_list(text),
        None => Ok(Vec::new()),
    }
}

/// The encodings `mb_convert_encoding()` knows on PHP's image (names, MIME
/// names and aliases of `mb_list_encodings()`, lowercased), which
/// `PhabricatorRepositoryEncodingTransaction` accepts or leaves to PHP.
const MB_ENCODINGS: &str = "7bit 8bit ansi_x3.4-1968 ansi_x3.4-1986 arabic armscii-8 armscii8 \
    ascii base64 big-5 big-five big5 bigfive binary byte2be byte2le byte4be byte4le cn-big5 \
    cn-gb cp-1251 cp-1254 cp-850 cp-866 cp-936 cp1251 cp1252 cp1254 cp367 cp50220 cp50220-raw \
    cp50220raw cp50221 cp50222 cp51932 cp850 cp866 cp932 cp936 cp949 cp950 csascii cyrillic \
    euc euc-cn euc-jp euc-jp-2004 euc-kr euc-tw euc_cn euc_jp euc_jp-2004 euc_kr euc_tw euccn \
    eucjp eucjp-ms eucjp-open eucjp-win euckr euctw gb-18030 gb-18030-2000 gb18030 \
    gb18030-2022 gb2312 gbk greek hebrew html html-entities hz hz-gb-2312 ibm-367 ibm-850 \
    ibm-866 ibm367 ibm850 ibm866 iso-10646-ucs-2 iso-10646-ucs-4 iso-2022-jp iso-2022-jp-2004 \
    iso-2022-jp-kddi iso-2022-jp-mobile#kddi iso-2022-jp-ms iso-2022-kr iso-8859-1 iso-8859-10 \
    iso-8859-13 iso-8859-14 iso-8859-15 iso-8859-16 iso-8859-2 iso-8859-3 iso-8859-4 \
    iso-8859-5 iso-8859-6 iso-8859-7 iso-8859-8 iso-8859-9 iso-ir-6 iso2022jpms iso646-us \
    iso8859-1 iso8859-10 iso8859-13 iso8859-14 iso8859-15 iso8859-16 iso8859-2 iso8859-3 \
    iso8859-4 iso8859-5 iso8859-6 iso8859-7 iso8859-8 iso8859-9 iso_646.irv:1991 jis jis-ms \
    koi8-r koi8-u koi8r koi8u latin1 latin2 latin3 latin4 latin5 latin6 latin8 macjapanese \
    ms932 ms_kanji mutf-7 qprint quoted-printable shift-jis shift_jis shift_jis-2004 \
    shift_jis-imode shift_jis-kddi shift_jis-softbank sjis sjis-2004 sjis-docomo sjis-kddi \
    sjis-mac sjis-mobile#docomo sjis-mobile#kddi sjis-mobile#softbank sjis-ms sjis-open \
    sjis-softbank sjis-win sjis2004 ucs-2 ucs-2be ucs-2le ucs-4 ucs-4be ucs-4le ucs2 ucs4 uhc \
    unicode us us-ascii utf-16 utf-16be utf-16le utf-32 utf-32be utf-32le utf-7 utf-8 \
    utf-8-docomo utf-8-kddi utf-8-mobile#docomo utf-8-mobile#kddi utf-8-mobile#kddi-a \
    utf-8-mobile#kddi-b utf-8-mobile#softbank utf-8-softbank utf16 utf32 utf7 utf7-imap utf8 \
    utf8-docomo utf8-kddi utf8-softbank uuencode windows-1251 windows-1252 windows-1254 \
    windows-31j x-euc-cn x-euc-jp x-euc-kr x-euc-tw x-mac-japanese x-sjis x-sjis-emoji-docomo \
    x-sjis-emoji-kddi x-sjis-emoji-softbank x-uuencode";

/// Whether `mb_convert_encoding('.', $encoding, 'UTF-8')` throws for an
/// unknown encoding (`phutil_utf8_convert()` doesn't convert UTF-8 to
/// itself, whatever the hyphens and case).
fn is_unknown_encoding(encoding: &str) -> bool {
    if encoding.is_empty() || encoding.replace('-', "").eq_ignore_ascii_case("UTF8") {
        return false;
    }
    let lower = encoding.to_ascii_lowercase();
    !MB_ENCODINGS
        .split_ascii_whitespace()
        .any(|known| known == lower)
}

/// The validation errors PHP's transactions raise for the values of a page
/// other than Basics, which the Rust editor leaves to PHP, in the order of
/// the fields: time limits which aren't digits, unknown encodings, staging
/// URIs of other protocols, fetch rules with colons and matching
/// functions PHP doesn't know. Regular expressions (which PHP compiles)
/// are left to PHP.
fn page_errors(
    repository: &Repository,
    page: FormPage,
    values: &[(&'static str, PostedValue)],
) -> Result<Vec<FieldError>, PageError> {
    let invalid = |kind: &'static str, message: String| FieldError {
        kind,
        short: "Invalid",
        message,
    };
    let mut errors = Vec::new();
    for (name, value) in values {
        match (page, *name, value) {
            (FormPage::Limits, "copyTimeLimit", PostedValue::Text(limit)) => {
                if !limit.is_empty() && !limit.bytes().all(|byte| byte.is_ascii_digit()) {
                    errors.push(invalid(
                        "limit.copy",
                        "Unable to parse copy time limit, specify a positive number of seconds."
                            .to_owned(),
                    ));
                }
            }
            (FormPage::Encoding, "encoding", PostedValue::Text(encoding)) => {
                if is_unknown_encoding(encoding) {
                    errors.push(invalid(
                        "repo:encoding",
                        format!(
                            "Repository encoding \"{encoding}\" is not valid: String conversion \
                             from encoding 'UTF-8' to encoding '{encoding}' failed: \
                             mb_convert_encoding(): Argument #2 ($to_encoding) must be a valid \
                             encoding, \"{encoding}\" given"
                        ),
                    ));
                }
            }
            (FormPage::Staging, "stagingAreaURI", PostedValue::Text(uri)) => {
                let old = repository.detail("staging-uri").and_then(Value::as_str);
                if uri.is_empty() || old == Some(uri.as_str()) {
                    continue;
                }
                // `assertValidRemoteURI()` of a plain URI whose protocol
                // isn't one PHP accepts.
                let protocol = uri.split_once("://").map(|(protocol, _)| protocol);
                if uri.trim() == uri
                    && protocol.is_some_and(|protocol| {
                        !protocol.is_empty()
                            && protocol.bytes().all(|byte| byte.is_ascii_lowercase())
                            && !matches!(protocol, "ssh" | "http" | "https" | "git")
                    })
                {
                    errors.push(invalid(
                        "repo:staging-uri",
                        "The URI protocol is unrecognized. It should begin with \"ssh://\", \
                         \"http://\", \"https://\", \"git://\", or be in the form \
                         \"git@domain.com:path\"."
                            .to_owned(),
                    ));
                }
            }
            (FormPage::Branches, "fetchRefs", PostedValue::List(rules)) => {
                for (index, rule) in rules.iter().enumerate() {
                    if rule.contains(':') {
                        errors.push(invalid(
                            "fetch-refs",
                            format!(
                                "Fetch rule (\"{rule}\", at index \"{index}\") is invalid: fetch \
                                 rules must not contain colons."
                            ),
                        ));
                    }
                }
            }
            (
                FormPage::Branches,
                list @ ("permanentRefs" | "trackOnly"),
                PostedValue::List(rules),
            ) => {
                let kind = if list == "permanentRefs" {
                    "repo:autoclose-only"
                } else {
                    "repo:track-only"
                };
                for rule in rules {
                    if let Some(message) = function_error(rule)? {
                        errors.push(invalid(kind, message));
                    }
                }
            }
            _ => {}
        }
    }
    Ok(errors)
}

/// The error of a permanent or track-only ref rule which is a function
/// PHP doesn't know (`/^([^(]+)\(.*\)\z/`). Regular expressions PHP
/// compiles are valid; the others (PHP's warnings) are left to PHP.
fn function_error(rule: &str) -> Result<Option<String>, PageError> {
    if let Some(regexp) = repository_edit::rule_regexp(rule) {
        if repository_edit::php_regexp_compiles(regexp) != Some(true) {
            return Err(PageError::Fallback("ref rules with regular expressions"));
        }
        return Ok(None);
    }
    if rule.starts_with("regexp(") {
        return Err(PageError::Fallback("ref rules with regular expressions"));
    }
    let function = rule
        .split_once('(')
        .filter(|(name, rest)| !name.is_empty() && rest.ends_with(')'))
        .map(|(name, _)| name);
    Ok(function.map(|function| {
        format!(
            "Matching function \"{function}(...)\" is not recognized. Valid functions are: \
             regexp(...)."
        )
    }))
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

/// The controls of a page other than Basics: the repository's values, or
/// those posted (`values`), each field marked with the short message of
/// its first error.
fn page_controls(
    repository: &Repository,
    page: FormPage,
    (values, errors): (Option<&[PostedField]>, &[FieldError]),
) -> Result<Vec<Control>, PageError> {
    let posted = |name: &str| {
        values.and_then(|values| {
            values
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value.clone())
        })
    };
    let marked = |name: &str, control: Control| {
        let kind = match name {
            "copyTimeLimit" => "limit.copy",
            "encoding" => "repo:encoding",
            "stagingAreaURI" => "repo:staging-uri",
            "fetchRefs" => "fetch-refs",
            "permanentRefs" => "repo:autoclose-only",
            "trackOnly" => "repo:track-only",
            _ => "repo:default-branch",
        };
        match errors.iter().find(|error| error.kind == kind) {
            Some(error) => Control::Error(Box::new(control), error.short.to_owned()),
            None => control,
        }
    };
    let text = |label: &str, name: &str, key: &str| -> Result<Control, PageError> {
        let value = match posted(name) {
            Some(PostedValue::Text(text)) => Some(text),
            Some(PostedValue::List(_)) => return Err(PageError::Fallback("unusual posts")),
            None => detail_text(repository, key)?,
        };
        Ok(marked(
            name,
            Control::EditText {
                label: label.to_owned(),
                name: name.to_owned(),
                value,
                required: false,
                caption: None,
            },
        ))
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
                let value = match posted(name) {
                    Some(PostedValue::List(rules)) => rules.join("\n"),
                    Some(PostedValue::Text(_)) => {
                        return Err(PageError::Fallback("unusual posts"));
                    }
                    None => rules_text(repository, name)?,
                };
                controls.push(marked(
                    name,
                    Control::TextArea {
                        label: label.to_owned(),
                        name: Some(name.to_owned()),
                        value,
                        height: None,
                        read_only: false,
                        sigil: None,
                    },
                ));
            }
        }
    }
    Ok(controls)
}

/// What a refused post shows again in the modern style.
enum Refused {
    Basics(Posted),
    Page(Vec<PostedField>, Vec<FieldError>),
}

/// The form in the modern style: the Basics page's template, or the other
/// pages' fields in a [`ModernDialog`]. The same values and errors as
/// PHP's page, only the markup differs.
struct Modern<'a, S> {
    state: &'a S,
    viewer: &'a WebUser,
    uri: &'a Uri,
    repository: &'a Repository,
    page: FormPage,
    panel: &'a str,
}

impl<S: WebState> Modern<'_, S> {
    fn render(
        &self,
        current: Vec<String>,
        refused: Option<Refused>,
    ) -> Result<Response, PageError> {
        let repository = self.repository;
        let title = format!("Edit Repository: {}", repository.name);
        if self.page != FormPage::Basics {
            let (values, errors) = match refused {
                Some(Refused::Page(values, errors)) => (Some(values), errors),
                _ => (None, Vec::new()),
            };
            let fields = modern_page_fields(repository, self.page, (values.as_deref(), &errors))?;
            let mut dialog = ModernDialog::new(
                self.state,
                self.viewer,
                self.uri,
                title,
                self.panel.to_owned(),
            )
            .action(self.uri.path())
            .errors(errors.into_iter().map(|error| error.message).collect())
            .hidden(vec![("editEngine".to_owned(), "true".to_owned())])
            .submit("Save Changes");
            for field in fields {
                dialog = dialog.field(field);
            }
            return Ok(dialog.response());
        }
        let posted = match refused {
            Some(Refused::Basics(posted)) => Some(posted),
            _ => None,
        };
        let (name, callsign, short_name, text, errors) = match posted {
            Some(posted) => (
                posted.name,
                posted.callsign,
                posted.short_name,
                posted.description,
                posted.errors,
            ),
            None => (
                repository.name.clone(),
                repository.callsign.clone().unwrap_or_default(),
                repository.slug.clone().unwrap_or_default(),
                description(repository)?,
                Vec::new(),
            ),
        };
        let short = |kind: &str| {
            errors
                .iter()
                .find(|error| error.kind == kind)
                .map(|error| error.short)
        };
        let current_uri = self.uri.path_and_query().map_or("/", |path| path.as_str());
        Ok(Page(EditPage {
            shell: Shell::for_user(self.state.config(), self.viewer, &title, current_uri),
            title,
            action: self.uri.path().to_owned(),
            name,
            callsign,
            short_name,
            description: text,
            tags: current,
            cancel: self.panel.to_owned(),
            name_error: short("repo:name"),
            callsign_error: short("repo:callsign"),
            short_name_error: short("repo:slug"),
            description_error: short("repo:description"),
            errors: errors.into_iter().map(|error| error.message).collect(),
        })
        .into_response())
    }
}

/// The modern fields of a page other than Basics, as [`page_controls()`]
/// has them: the repository's values or those posted, each marked with
/// the short message of its first error. The instructions are text.
fn modern_page_fields(
    repository: &Repository,
    page: FormPage,
    (values, errors): (Option<&[PostedField]>, &[FieldError]),
) -> Result<Vec<DialogField>, PageError> {
    let posted = |name: &str| {
        values.and_then(|values| {
            values
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value.clone())
        })
    };
    let short = |kind: &str| {
        errors
            .iter()
            .find(|error| error.kind == kind)
            .map(|error| error.short.to_owned())
    };
    let text = |label: &str, name: &str, (key, kind): (&str, &str)| {
        let value = match posted(name) {
            Some(PostedValue::Text(text)) => text,
            Some(PostedValue::List(_)) => return Err(PageError::Fallback("unusual posts")),
            None => detail_text(repository, key)?.unwrap_or_default(),
        };
        Ok(DialogField::text(label, name, value).with_error(short(kind)))
    };
    let mut fields = Vec::new();
    match page {
        FormPage::Basics => {}
        FormPage::Limits => {
            let key = ("limit.copy", "limit.copy");
            fields.push(text("Clone/Fetch Timeout", "copyTimeLimit", key)?);
        }
        FormPage::Encoding => {
            fields.push(text(
                "Text Encoding",
                "encoding",
                ("encoding", "repo:encoding"),
            )?);
        }
        FormPage::Staging => {
            let key = ("staging-uri", "repo:staging-uri");
            fields.push(
                text("Staging Area URI", "stagingAreaURI", key)?
                    .with_hint(STAGING_INSTRUCTIONS_TEXT),
            );
        }
        FormPage::Branches => {
            let key = ("default-branch", "repo:default-branch");
            fields.push(text("Default Branch", "defaultBranch", key)?);
            for (name, label) in REF_LISTS {
                let value = match posted(name) {
                    Some(PostedValue::List(rules)) => rules.join("\n"),
                    Some(PostedValue::Text(_)) => {
                        return Err(PageError::Fallback("unusual posts"));
                    }
                    None => rules_text(repository, name)?,
                };
                let kind = match name {
                    "fetchRefs" => "fetch-refs",
                    "permanentRefs" => "repo:autoclose-only",
                    _ => "repo:track-only",
                };
                let mut field = DialogField::textarea(label, name, value).with_error(short(kind));
                if name == "trackOnly" {
                    field = field.with_hint(TRACK_ONLY_WARNING_TEXT);
                }
                fields.push(field);
            }
        }
    }
    Ok(fields)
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
    let messages: Vec<String> = posted
        .iter()
        .flat_map(|posted| posted.errors.iter().map(|error| error.message.clone()))
        .collect();
    let controls = if page == FormPage::Basics {
        basics_controls(state, viewer, repository, (current, posted)).await?
    } else {
        page_controls(repository, page, (None, &[]))?
    };
    render_form(
        state,
        viewer,
        headers,
        (repository, uri, panel),
        (controls, messages),
    )
    .await
}

/// A page other than Basics PHP shows again after validation errors: the
/// posted values and the errors.
async fn render_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    (repository, uri, panel, page): (&Repository, &Uri, &str, FormPage),
    (values, errors): (Vec<(&'static str, PostedValue)>, Vec<FieldError>),
) -> Result<Response, PageError> {
    let controls = page_controls(repository, page, (Some(&values), &errors))?;
    let messages = errors.into_iter().map(|error| error.message).collect();
    render_form(
        state,
        viewer,
        headers,
        (repository, uri, panel),
        (controls, messages),
    )
    .await
}

/// The Policies or Symbols page (`page/policies/`, `page/symbols/`) with
/// the repository's values: "Visible To" and "Editable By"; "Languages"
/// (`symbol-languages`, joined by `PhabricatorStringListEditField`) and
/// "Uses Symbols From". Symbol sources (repository tokens) and languages
/// which aren't a list of strings are PHP's.
async fn read_only_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    (repository, uri, page): (&Repository, &Uri, &str),
) -> Result<Response, PageError> {
    let controls = if page == "policies" {
        // With Spaces, PHP adds the space selector to the policy controls.
        if crate::hovercard::spaces_exist(state).await? {
            return Err(PageError::Fallback("repository forms with Spaces"));
        }
        let subject = repository.subject();
        let view = subject
            .policy(phab_policy::Capability::VIEW)
            .unwrap_or_default();
        let edit = subject
            .policy(phab_policy::Capability::EDIT)
            .unwrap_or_default();
        let policies =
            crate::policy_control::Policies::load(state, viewer, &[view, edit], &[]).await?;
        let edit_uri = format!("/policy/edit/object/{}/", repository.phid.as_str());
        vec![
            Control::Policy {
                label: "Visible To".to_owned(),
                name: "policy.view".to_owned(),
                value: view.to_owned(),
                capability: "view".to_owned(),
                groups: policies.groups("view", view)?,
                edit_uri: edit_uri.clone(),
            },
            Control::Policy {
                label: "Editable By".to_owned(),
                name: "policy.edit".to_owned(),
                value: edit.to_owned(),
                capability: "edit".to_owned(),
                groups: policies.groups("edit", edit)?,
                edit_uri,
            },
        ]
    } else {
        let languages = match repository.detail("symbol-languages") {
            None | Some(Value::Null) => String::new(),
            Some(Value::Array(items)) => items
                .iter()
                .map(|item| item.as_str().map(str::to_owned))
                .collect::<Option<Vec<_>>>()
                .ok_or(PageError::Fallback("unusual symbol languages"))?
                .join(", "),
            Some(_) => return Err(PageError::Fallback("unusual symbol languages")),
        };
        match repository.detail("symbol-sources") {
            None | Some(Value::Null) => {}
            Some(Value::Array(items)) if items.is_empty() => {}
            Some(_) => return Err(PageError::Fallback("repositories with symbol sources")),
        }
        vec![
            Control::EditText {
                label: "Languages".to_owned(),
                name: "symbolLanguages".to_owned(),
                value: Some(languages),
                required: false,
                caption: None,
            },
            Control::EditTokenizer {
                label: "Uses Symbols From".to_owned(),
                name: "symbolRepositoryPHIDs".to_owned(),
                datasource: "DiffusionRepositoryDatasource".to_owned(),
                placeholder: "Type a repository name...".to_owned(),
                tokens: Vec::new(),
                limit: None,
                initial: Vec::new(),
            },
        ]
    };
    let panel = format!("{}manage/{page}/", repository.uri());
    render_form(
        state,
        viewer,
        headers,
        (repository, uri, &panel),
        (controls, Vec::new()),
    )
    .await
}

/// The page of the form's `controls`, with the box's `messages`.
async fn render_form<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    (repository, uri, panel): (&Repository, &Uri, &str),
    (mut controls, messages): (Vec<Control>, Vec<String>),
) -> Result<Response, PageError> {
    let config = state.config();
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_the_encodings_mbstring_refuses() {
        for known in [
            "",
            "UTF-8",
            "utf8",
            "Utf-8",
            "latin1",
            "ISO-8859-1",
            "utf-16",
            "8bit",
        ] {
            assert!(!is_unknown_encoding(known), "{known}");
        }
        for unknown in [
            "nonsense",
            "LATIN-1",
            "iso_8859-1",
            "pass",
            "auto",
            "UTF-8 ",
        ] {
            assert!(is_unknown_encoding(unknown), "{unknown}");
        }
    }
}
