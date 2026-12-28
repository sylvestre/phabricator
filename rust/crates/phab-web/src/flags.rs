//! `/flag/` (`PhabricatorFlagListController`): the viewer's flags, the
//! "Flagged" query of `PhabricatorFlagSearchEngine`, loaded as `flag.query`
//! loads them, also at `/flag/view/<view>/`; and the dialogs which edit
//! (`/flag/edit/<phid>/`) and remove (`/flag/delete/<id>/`) a flag, which
//! write as `flag.edit` and `flag.delete` do, also when the curtain's
//! actions open them as workflows ([`crate::workflow`]). Saved queries,
//! filters (types, colors, grouping) and more than a page of flags go to
//! PHP.

use std::sync::Arc;

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::{IntoResponse, Response};
use phab_app_phid::handles;
use phab_conduit::Method as _;
use phab_core::{Phid, PhidType};
use phab_db::Database;
use serde_json::{Value, json};

use crate::error::PageError;
use crate::harbormaster::{Scope, method_error};
use crate::login::request::LoginRequest;
use crate::response::Page;
use crate::shell::Shell;
use crate::state::WebState;
use crate::style::Style;
use crate::viewer::WebUser;
use crate::{time, web_edit, workflow};

/// `PhabricatorFlagsApplication`.
const APPLICATION: &str = "PhabricatorFlagsApplication";

/// `PhabricatorApplicationSearchEngine` shows this many results a page.
const PAGE_SIZE: usize = 100;

/// A flag in the list.
pub(crate) struct FlagItem {
    id: String,
    object_phid: String,
    name: String,
    uri: String,
    /// `PhabricatorFlagColor::getCSSClass()`, without its prefix.
    color: String,
    color_name: String,
    note: String,
    date: String,
}

#[derive(Template)]
#[template(path = "flags.html")]
pub(crate) struct FlagList {
    shell: Shell,
    items: Vec<FlagItem>,
}

/// `GET /flag/`.
pub(crate) async fn list<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    style: Style,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
    uri: Uri,
) -> Result<Response, PageError> {
    if style == Style::Phabricator {
        return crate::flag_search::render(
            state.as_ref(),
            &viewer,
            &headers,
            uri.path(),
            None,
            query.as_deref(),
        )
        .await;
    }
    // A logged-out visitor: the application's policy exception, or PHP.
    viewer
        .require_logged_in_for(&*state, "PhabricatorFlagsApplication")
        .await?;
    if phab_app_harbormaster::web::has_named_queries(
        state.database(),
        &viewer.user.phid,
        "PhabricatorFlagSearchEngine",
    )
    .await?
    {
        return Err(PageError::Fallback("saved search queries"));
    }
    Ok(show(state, viewer, query, uri).await?.into_response())
}

/// `GET /flag/query/<key>/`: the builtin query.
pub(crate) async fn query<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    style: Style,
    headers: HeaderMap,
    Path(key): Path<String>,
    RawQuery(query): RawQuery,
    uri: Uri,
) -> Result<Response, PageError> {
    if style == Style::Phabricator && key != "advanced" {
        return crate::flag_search::render(
            state.as_ref(),
            &viewer,
            &headers,
            uri.path(),
            Some(&key),
            query.as_deref(),
        )
        .await;
    }
    // A logged-out visitor: the Phabricator style only.
    viewer.require_logged_in()?;
    if key != "all" {
        return Err(PageError::Fallback("a saved flag query"));
    }
    Ok(show(state, viewer, query, uri).await?.into_response())
}

async fn show<S: WebState>(
    state: Arc<S>,
    viewer: WebUser,
    query: Option<String>,
    uri: Uri,
) -> Result<Page<FlagList>, PageError> {
    viewer.require_application(&*state, APPLICATION).await?;
    if query.as_deref().is_some_and(|query| !query.is_empty()) {
        return Err(PageError::Fallback("a search query"));
    }
    let scope = Scope::new(state.as_ref(), &viewer);
    let mut params = serde_json::Map::new();
    params.insert("ownerPHIDs".to_owned(), json!([viewer.user.phid.as_str()]));
    params.insert("limit".to_owned(), json!(PAGE_SIZE + 1));
    let request = scope.request_with(params);
    let flags = phab_app_flag::query::FlagQuery
        .execute(&request)
        .await
        .map_err(method_error)?;
    let flags = flags.as_array().cloned().unwrap_or_default();
    if flags.len() > PAGE_SIZE {
        return Err(PageError::Fallback("more than a page of flags"));
    }
    let base = state.config().base_uri()?.trim_end_matches('/').to_owned();
    let text = |flag: &Value, pointer: &str| {
        flag.pointer(pointer)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned()
    };
    let items = flags
        .iter()
        .map(|flag| {
            let uri = text(flag, "/handle/uri");
            let uri = uri.strip_prefix(&base).map_or(uri.clone(), str::to_owned);
            let date = text(flag, "/dateCreated").parse().unwrap_or(0);
            FlagItem {
                id: text(flag, "/id"),
                object_phid: text(flag, "/objectPHID"),
                name: text(flag, "/handle/fullname"),
                uri,
                color: text(flag, "/colorName").to_lowercase(),
                color_name: text(flag, "/colorName"),
                note: text(flag, "/note"),
                date: time::format_utc(date),
            }
        })
        .collect();
    let current = uri.path_and_query().map_or("/", |path| path.as_str());
    Ok(Page(FlagList {
        shell: Shell::for_user(state.config(), &viewer, "Flagged", current),
        items,
    }))
}

/// `GET /flag/view/{view}/`: PHP's list controller ignores the view and
/// shows the default query, as `/flag/` does.
pub(crate) async fn view<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    style: Style,
    headers: HeaderMap,
    Path(_view): Path<String>,
    RawQuery(query): RawQuery,
    uri: Uri,
) -> Result<Response, PageError> {
    list(
        State(state),
        crate::viewer::PublicViewer(viewer),
        style,
        headers,
        RawQuery(query),
        uri,
    )
    .await
}

/// `PhabricatorFlagColor::getColorNameMap()`, in order.
const COLORS: [(i64, &str); 8] = [
    (0, "Red"),
    (1, "Orange"),
    (2, "Yellow"),
    (3, "Green"),
    (4, "Blue"),
    (5, "Pink"),
    (6, "Purple"),
    (7, "Checkered"),
];

/// The color and the note of the edit dialog.
pub(crate) struct FlagFields {
    /// Each color's value and name, and whether it is the flag's.
    colors: Vec<(i64, &'static str, bool)>,
    note: String,
}

#[derive(Template)]
#[template(path = "flag_dialog.html")]
pub(crate) struct FlagDialog {
    shell: Shell,
    title: String,
    intro: Option<String>,
    edit: Option<FlagFields>,
    action: String,
    submit: &'static str,
    cancel: String,
}

/// A `flag` row: its ID, owner, color and note.
struct FlagRow {
    id: i64,
    owner: String,
    color: i64,
    note: String,
}

async fn load_flags(
    database: &Database,
    condition: &str,
    values: &[&str],
) -> Result<Vec<FlagRow>, PageError> {
    let sql = format!(
        "SELECT id, ownerPHID, color, note FROM {} WHERE {condition}",
        database.table("flag", "flag")
    );
    let rows = phab_db::bind_all(phab_db::sqlx::query(&sql), values.iter().copied())
        .fetch_all(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    let flags = rows
        .iter()
        .map(|row| {
            Ok(FlagRow {
                id: phab_db::rows::int(row, "id")?,
                owner: phab_db::rows::text(row, "ownerPHID")?,
                color: phab_db::rows::int(row, "color")?,
                note: phab_db::rows::text(row, "note")?,
            })
        })
        .collect::<Result<_, phab_db::DbError>>()?;
    Ok(flags)
}

/// `getInt('color')`: PHP's `(int)` of the posted color (a word is 0),
/// which the `uint32` column must hold; others go to PHP.
fn posted_color(value: Option<&str>) -> Result<i64, PageError> {
    let color = crate::dashboards::query_panel::php_int(value.unwrap_or_default())
        .map_err(|_| PageError::Fallback("unusual flag colors"))?;
    if value.is_none() || u32::try_from(color).is_err() {
        return Err(PageError::Fallback("unusual flag colors"));
    }
    Ok(color)
}

/// `GET|POST /flag/edit/{phid}/` (`PhabricatorFlagEditController`): the
/// dialog, and its post (`isDialogFormPost()`), saved as `flag.edit`
/// saves flags, as a page or a workflow's Ajax answer. Objects whose
/// handles aren't ported, colors which aren't numbers and posts without a
/// note go to PHP.
#[expect(clippy::too_many_arguments, reason = "the request's extractors")]
pub(crate) async fn edit<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    style: Style,
    Path(phid): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    viewer.require_application(state, APPLICATION).await?;
    let object = Phid::new(phid.as_str());
    let Some(type_name) = object_type_name(&object) else {
        return Err(PageError::Fallback(
            "flags of objects whose handles aren't ported",
        ));
    };
    let request = LoginRequest::new(method, uri.clone(), headers, &body);
    let is_workflow = workflow::is_workflow(&request);
    let handle = object_handle(state, &viewer, &object)
        .await?
        // `isComplete()`: hidden and unknown objects.
        // A workflow gets the 404 page too, which Rust draws in the
        // Phabricator style.
        .ok_or(
            if is_workflow && Style::from_headers(request.headers()) != Style::Phabricator {
                PageError::Fallback("a workflow request about an object the viewer can't see")
            } else {
                PageError::NotFound
            },
        )?;
    let mut flags = load_flags(
        state.database(),
        "objectPHID = ? AND ownerPHID = ?",
        &[object.as_str(), viewer.user.phid.as_str()],
    )
    .await?;
    if flags.len() > 1 {
        return Err(PageError::Fallback("several flags of one object"));
    }
    let existing = flags.pop();
    if request.is_post() && request.exists("__dialog__") {
        if is_workflow {
            workflow::check_post(state, &viewer, &request, true).await?;
        } else {
            web_edit::check_form_post(state, &viewer, &request)?;
        }
        save(state, &viewer, &request, &object).await?;
        // AphrontReloadResponse.
        if is_workflow {
            return workflow::redirect(state, &viewer, &request, None).await;
        }
        return Ok(request.redirect(state.config(), "/flag/"));
    }
    let is_new = existing.is_none();
    if is_workflow {
        let (color, note) = existing.map_or((4, String::new()), |flag| (flag.color, flag.note));
        let dialog = edit_dialog(&viewer, (type_name, is_new, handle), (color, note));
        return workflow::dialog(state, &viewer, &request, &dialog).await;
    }
    if style == Style::Phabricator {
        if let Some(reason) = crate::phui::page::unsupported_request(uri.query()) {
            return Err(PageError::Fallback(reason));
        }
        if uri.query().is_some_and(|query| !query.is_empty()) {
            return Err(PageError::Fallback("query parameters"));
        }
        // A new flag is blue (`PhabricatorFlag`'s default color).
        let (color, note) = existing.map_or((4, String::new()), |flag| (flag.color, flag.note));
        return phabricator_dialog(
            state,
            &viewer,
            request.headers(),
            (type_name, is_new, handle),
            (color, note),
        )
        .await;
    }
    let (color, note) =
        existing.map_or((None, String::new()), |flag| (Some(flag.color), flag.note));
    let title = format!("Flag {type_name}");
    let current = uri.path_and_query().map_or("/", |path| path.as_str());
    Ok(Page(FlagDialog {
        shell: Shell::for_user(state.config(), &viewer, &title, current),
        title,
        intro: is_new.then(|| {
            format!("You can flag this {type_name} if you want to remember to look at it later.")
        }),
        edit: Some(FlagFields {
            colors: COLORS
                .iter()
                .map(|(value, name)| (*value, *name, color == Some(*value)))
                .collect(),
            note,
        }),
        action: uri.path().to_owned(),
        submit: if is_new { "Create Flag" } else { "Save" },
        cancel: handle,
    })
    .into_response())
}

/// `HarbormasterBuildPlanPHIDType`.
const BUILD_PLAN: PhidType = PhidType::new(*b"HMCP");

/// `PhabricatorHandleQuery::getTypeName()` of the objects whose flag
/// dialogs Rust draws: those of `phab_app_phid::handles`, files, Herald
/// rules, commits and build plans.
fn object_type_name(object: &Phid) -> Option<&'static str> {
    handles::type_name(object.phid_type()).or(match object.phid_type() {
        PhidType::FILE => Some("File"),
        PhidType::HERALD_RULE => Some("Herald Rule"),
        PhidType::COMMIT => Some("Diffusion Commit"),
        BUILD_PLAN => Some("Build Plan"),
        _ => None,
    })
}

/// The URI of the object's handle when it is complete (the viewer sees
/// it), `None` otherwise. The objects of applications the viewer can't
/// use go to PHP.
async fn object_handle<S: WebState>(
    state: &S,
    viewer: &WebUser,
    object: &Phid,
) -> Result<Option<String>, PageError> {
    let scope = Scope::new(state, viewer);
    let application = match object.phid_type() {
        PhidType::FILE => "PhabricatorFilesApplication",
        PhidType::HERALD_RULE => "PhabricatorHeraldApplication",
        PhidType::COMMIT => "PhabricatorDiffusionApplication",
        BUILD_PLAN => "PhabricatorHarbormasterApplication",
        _ => {
            return Ok(
                handles::load(&scope.request(), std::slice::from_ref(object))
                    .await
                    .map_err(method_error)?
                    .remove(object)
                    .map(|handle| handle.uri),
            );
        }
    };
    if !crate::harbormaster::can_use(state, viewer, application).await? {
        return Err(PageError::Fallback(
            "flags of objects of applications the viewer can't use",
        ));
    }
    if object.phid_type() == PhidType::HERALD_RULE {
        let rules = phab_app_herald::web::load_rules(
            state.database(),
            &phab_app_herald::web::RuleFilter {
                phids: Some(std::slice::from_ref(object)),
                ..phab_app_herald::web::RuleFilter::default()
            },
        )
        .await?;
        return Ok(crate::herald::rule::visible_rules(state, &scope, rules)
            .await?
            .pop()
            .map(|rule| format!("/H{}", rule.id)));
    }
    let handles =
        crate::harbormaster::load_handles(state, &scope, std::slice::from_ref(object)).await?;
    Ok(handles.get(object).and_then(|handle| handle.uri.clone()))
}

/// Saves the flag the dialog posts, as `PhabricatorFlagEditController`
/// does: the color (`getInt()`) and the note (`getStr()`, whose line
/// breaks become newlines).
async fn save<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
    object: &Phid,
) -> Result<(), PageError> {
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    let color = posted_color(request.str("color"))?;
    let note = request
        .str("note")
        .ok_or(PageError::Fallback("posts without a note"))?
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    phab_app_flag::edit::save_dialog(
        state.database(),
        (viewer.user.phid.as_str(), object.as_str()),
        (color, &note),
        state.now(),
    )
    .await
    .map_err(method_error)?;
    Ok(())
}

/// `Aphront400Response`: its text, as is, to pages and workflows alike.
pub(crate) fn bad_request<S: WebState>(state: &S, headers: &HeaderMap) -> Response {
    let mut response = crate::phui::page::html_response(
        state.config(),
        headers,
        state.now(),
        "400 Bad Request".to_owned(),
    );
    *response.status_mut() = axum::http::StatusCode::BAD_REQUEST;
    response
}

/// `PhabricatorFlagsApplication`, as the chrome of its dialogs' pages,
/// whose titles name no application.
const FLAGS_DIALOG: crate::phui::page::Application = crate::phui::page::Application {
    class: APPLICATION,
    name: "",
    icon: "fa-flag",
    glyph: "",
    searchable: false,
    help: &[],
};

/// The edit dialog in the Phabricator style, as a page.
async fn phabricator_dialog<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    object: (&str, bool, String),
    fields: (i64, String),
) -> Result<Response, PageError> {
    let dialog = edit_dialog(viewer, object, fields);
    let crumbs = vec![crate::phui::views::Crumb {
        name: "Flags".to_owned(),
        href: Some("/flag/".to_owned()),
        icon: Some(FLAGS_DIALOG.icon.to_owned()),
    }];
    crate::revision_edit_page::application_dialog_page(
        state,
        viewer,
        headers,
        &dialog,
        (&FLAGS_DIALOG, crumbs),
    )
    .await
}

/// The edit dialog in the Phabricator style: the intro of a new flag, the
/// color radio buttons and the note.
fn edit_dialog(
    viewer: &WebUser,
    (type_name, is_new, cancel_uri): (&str, bool, String),
    (color, note): (i64, String),
) -> crate::phui::views::Dialog {
    use crate::phui::form::{self, Control};
    use crate::phui::views::{Dialog, LazyHtml};
    let mut controls = Vec::new();
    if is_new {
        controls.push(Control::Html(format!(
            "<p>You can flag this {} if you want to remember to look at it later.</p><br />",
            crate::diff_html::escape(type_name)
        )));
    }
    controls.push(Control::Radio {
        label: "Flag Color".to_owned(),
        name: "color".to_owned(),
        value: color.to_string(),
        buttons: COLORS
            .iter()
            .map(|(value, name)| {
                (
                    value.to_string(),
                    crate::phui::form::CheckboxLabel::Text((*name).to_owned()),
                    format!("phabricator-flag-radio phabricator-flag-color-{value}"),
                    None,
                )
            })
            .collect(),
    });
    controls.push(Control::TextArea {
        label: "Note".to_owned(),
        name: Some("note".to_owned()),
        value: note,
        height: Some("very-short"),
        read_only: false,
        sigil: None,
    });
    let user_name = viewer.user.user_name.clone();
    Dialog {
        title: format!("Flag {type_name}"),
        children: Some(LazyHtml(Arc::new(move |resources| {
            resources.require("phabricator-flag-css");
            form::layout_view(resources, &user_name, &controls)
        }))),
        submit: Some(if is_new { "Create Flag" } else { "Save" }.to_owned()),
        cancel_uri,
        cancel_text: "Cancel".to_owned(),
        ..Dialog::default()
    }
}

/// `GET|POST /flag/delete/{id}/` (`PhabricatorFlagDeleteController`):
/// PHP deletes the flag on any request with a valid CSRF token, as its
/// workflow posts; Rust asks first, then deletes as `flag.delete` does,
/// and deletes at once on the workflow's post. Flags of other users (PHP's
/// 400) and workflow requests which aren't posts go to PHP.
pub(crate) async fn delete<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path(id): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    viewer.require_application(state, APPLICATION).await?;
    // `load()` of the IDs routes match: digits.
    if id.is_empty() || id.len() > 18 || !id.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(PageError::Fallback("unusual flag IDs"));
    }
    let flag = load_flags(state.database(), "id = ?", &[id.as_str()])
        .await?
        .pop()
        .ok_or(PageError::NotFound)?;
    if flag.owner != viewer.user.phid.as_str() {
        // `Aphront400Response`, whatever the request: nothing is written.
        return Ok(crate::style::unwritten(bad_request(state, &headers)));
    }
    let request = LoginRequest::new(method, uri.clone(), headers, &body);
    let is_workflow = workflow::is_workflow(&request);
    if request.is_post() {
        if is_workflow {
            // The curtain's link posts no form, its token in a header.
            workflow::check_post(state, &viewer, &request, false).await?;
        } else {
            web_edit::check_form_post(state, &viewer, &request)?;
        }
        if state.config().is_read_only() {
            return Err(PageError::Fallback("writes on a read-only install"));
        }
        let scope = Scope::new(state, &viewer);
        let mut params = serde_json::Map::new();
        params.insert("id".to_owned(), json!(flag.id));
        phab_app_flag::edit::FlagDelete
            .execute(&scope.request_with(params))
            .await
            .map_err(method_error)?;
        // AphrontReloadResponse.
        if is_workflow {
            return workflow::redirect(state, &viewer, &request, None).await;
        }
        return Ok(request.redirect(state.config(), "/flag/"));
    }
    // A link carrying a token, in the field or in the header
    // (`validateCSRF()` reads both): PHP's write guard lets it delete.
    if request.exists("__csrf__") || workflow::has_csrf_token(&request) || is_workflow {
        return Err(PageError::Fallback("a workflow request"));
    }
    let title = "Remove Flag".to_owned();
    let current = uri.path_and_query().map_or("/", |path| path.as_str());
    Ok(Page(FlagDialog {
        shell: Shell::for_user(state.config(), &viewer, &title, current),
        title,
        intro: Some("Remove this flag?".to_owned()),
        edit: None,
        action: uri.path().to_owned(),
        submit: "Remove Flag",
        cancel: "/flag/".to_owned(),
    })
    .into_response())
}
