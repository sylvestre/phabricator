//! The dashboard writes of the web interface, made as PHP's make them:
//! the edit forms of panels (`/dashboard/panel/edit/<id>/`,
//! `PhabricatorDashboardPanelEditEngine`), portals
//! (`/portal/edit/<id>/`, `PhabricatorDashboardPortalEditEngine`) and
//! dashboards (`/dashboard/edit/<id>/`, `PhabricatorDashboardEditEngine`),
//! the create forms of dashboards (`/dashboard/edit/`) and of text and tab
//! panels (`/dashboard/panel/edit/?panelType=`, on a dashboard with
//! `contextPHID`), query panels installed from a search
//! (`/dashboard/panel/install/<engine>/<query>/`), and archiving or
//! activating panels (`/dashboard/panel/archive/<id>/`) and dashboards
//! (`/dashboard/archive/<id>/`, which answer JX.Workflow as PHP does).
//! They run the Rust dashboard editor ([`phab_app_dashboard::edit`]) with
//! a web content source; their GET pages are the forms and dialogs PHP
//! shows.
//!
//! The edit forms post PHP's fields (`name`, a text panel's `text`,
//! `policy.view`, `policy.edit`, a portal's `projectPHIDs` with their
//! `.initial` values), so the replay of a post Rust leaves to PHP is PHP's
//! own form post. Rust writes the name, a dashboard's icon and layout, a
//! panel's text and the policies Rust sets (all users, administrators for
//! an administrator, the actor); PHP's other transactions have no effect
//! when their values didn't change, and are dropped as
//! `setContinueOnNoEffect()` does. Left to PHP (`421`, before writing):
//! other policies, texts with references, tag changes, a missing field, edit forms with parameters, configured create
//! forms, new portals, query panel forms and the panel type chooser, the
//! dialog adding query panels and its errors, invalid CSRF tokens, objects
//! the viewer can't edit, and every edit the editor leaves to PHP. An
//! edit without effect is saved and published all the same.
//!
//! In the Phabricator style, the GET pages are PHP's forms byte for byte
//! ([`edit_page`]), and a name PHP refuses (empty, too long) shows the
//! form again with PHP's errors, nothing written; the modern style shows
//! them on its own form ([`modern_page()`]), which also draws query
//! panels' forms.

use std::sync::Arc;

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::{IntoResponse, Response};
use axum::{Router, routing};
use phab_app_dashboard::edit::{
    self, Change, NewObject, NewPanelType, Policies, TagChange, Target,
};
use phab_app_dashboard::storage::{self, Dashboard, Panel, Policied};
use phab_conduit::MethodError;
use phab_conduit::edit::Identifier;
use phab_core::Phid;
use phab_db::editor::WEB_SOURCE;
use serde_json::Map;

use super::{APPLICATION, dialogs, edit_page, install_dialog, internal, parse_id};
use crate::error::PageError;
use crate::harbormaster::{self, Scope};
use crate::login::request::LoginRequest;
use crate::phui::views::Dialog;
use crate::project_edit::{self, PolicyField};
use crate::response::Page;
use crate::shell::Shell;
use crate::state::WebState;
use crate::style::Style;
use crate::viewer::WebUser;
use crate::web_edit;

/// The tags of a portal or a dashboard, which the Rust form posts
/// unchanged.
pub(crate) struct Tags {
    names: Vec<String>,
    phids: Vec<String>,
}

/// An option of a dashboard's icon or layout.
pub(crate) struct Choice {
    value: &'static str,
    label: &'static str,
    selected: bool,
}

/// `PhabricatorDashboardLayoutMode::getLayoutModeMap()`, by
/// `getLayoutModeOrder()`.
pub(super) const LAYOUTS: [(&str, &str); 4] = [
    ("layout-mode-full", "One Column: 100%"),
    ("layout-mode-half-and-half", "Two Columns: 50%/50%"),
    ("layout-mode-thirds-and-third", "Two Columns: 66%/33%"),
    ("layout-mode-third-and-thirds", "Two Columns: 33%/66%"),
];

/// `PhabricatorDashboardIconSet`.
const ICONS: [(&str, &str); 25] = [
    ("fa-home", "Home"),
    ("fa-dashboard", "Dashboard"),
    ("fa-th-large", "Blocks"),
    ("fa-columns", "Columns"),
    ("fa-bookmark", "Page Saver"),
    ("fa-book", "Knowledge"),
    ("fa-bomb", "Kaboom"),
    ("fa-pie-chart", "Apple Blueberry"),
    ("fa-bar-chart", "Serious Business"),
    ("fa-briefcase", "Project"),
    ("fa-bell", "Ding Ding"),
    ("fa-credit-card", "Plastic Debt"),
    ("fa-code", "PHP is Life"),
    ("fa-sticky-note", "To Self"),
    ("fa-newspaper-o", "Stay Woke"),
    ("fa-server", "Metallica"),
    ("fa-hashtag", "Corned Beef"),
    ("fa-anchor", "Tasks"),
    ("fa-calendar", "Calendar"),
    ("fa-compass", "Wayfinding"),
    ("fa-futbol-o", "Sports"),
    ("fa-flag", "Flag"),
    ("fa-ship", "Water Vessel"),
    ("fa-feed", "Wireless"),
    ("fa-bullhorn", "Announcement"),
];

/// The options of a select, `current` selected; the first one when none
/// is, as a browser shows a select.
fn choices(options: &[(&'static str, &'static str)], current: Option<&str>) -> Vec<Choice> {
    let any = options.iter().any(|(value, _)| Some(*value) == current);
    options
        .iter()
        .enumerate()
        .map(|(index, (value, label))| Choice {
            value,
            label,
            selected: if any {
                Some(*value) == current
            } else {
                index == 0
            },
        })
        .collect()
}

#[derive(Template)]
#[template(path = "dashboard_edit.html")]
pub(crate) struct EditPage {
    shell: Shell,
    title: String,
    action: String,
    name: String,
    /// A text panel's text.
    text: Option<String>,
    /// A dashboard's icons and layouts; empty for panels and portals.
    icons: Vec<Choice>,
    layouts: Vec<Choice>,
    policies: Vec<PolicyField>,
    tags: Option<Tags>,
    cancel: String,
    /// A query panel's fields.
    query: Option<ModernQuery>,
    /// The engine's context parameters, as hidden inputs.
    hidden: Vec<(&'static str, String)>,
    /// PHP's validation errors of a refused post, above the form.
    errors: Vec<String>,
    /// The fields PHP's errors mark "Invalid".
    name_error: Option<&'static str>,
    submit: &'static str,
}

/// An option of a select which isn't static.
pub(crate) struct OwnedChoice {
    value: String,
    label: String,
    selected: bool,
}

/// The options of a group of a select.
pub(crate) struct OptionGroup {
    label: String,
    options: Vec<OwnedChoice>,
}

/// A query panel's fields in the modern style: the search engines the
/// viewer sees, their named queries by engine, and the limit.
pub(crate) struct ModernQuery {
    engines: Vec<OwnedChoice>,
    class_error: Option<&'static str>,
    /// The query when it is none of the named ones (`""` for none).
    custom: Option<OwnedChoice>,
    none_selected: bool,
    groups: Vec<OptionGroup>,
    limit: String,
    limit_error: Option<&'static str>,
}

fn method_error(error: MethodError) -> PageError {
    match error {
        MethodError::Unsupported(reason) => PageError::Fallback(reason),
        // PHP explains its refusals on the form.
        MethodError::Conduit { .. } => PageError::Fallback("edits PHP refuses"),
        MethodError::Internal(error) => PageError::Internal(Box::new(std::io::Error::other(error))),
    }
}

fn current(uri: &Uri) -> &str {
    uri.path_and_query().map_or("/", |path| path.as_str())
}

/// The messages of PHP's validation errors, which the forms show in the
/// Phabricator style; other errors as [`method_error()`] maps them.
fn refusal(error: MethodError) -> Result<Vec<String>, PageError> {
    phab_conduit::edit::validation_messages(&error).ok_or_else(|| method_error(error))
}

/// Runs the editor on object `id` of `target` as the viewer.
pub(super) async fn apply<S: WebState>(
    state: &S,
    viewer: &WebUser,
    target: (Target, i64),
    change: Change,
) -> Result<(), PageError> {
    match apply_or_refuse(state, viewer, target, change).await? {
        Ok(()) => Ok(()),
        // PHP explains its refusals on the form.
        Err(_) => Err(PageError::Fallback("edits PHP refuses")),
    }
}

/// [`apply()`], PHP's validation errors returned (nothing was written).
async fn apply_or_refuse<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (target, id): (Target, i64),
    change: Change,
) -> Result<Result<(), Vec<String>>, PageError> {
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    let mut change = change;
    if let Change::Dashboard { policies, .. }
    | Change::Panel { policies, .. }
    | Change::Portal { policies, .. } = &mut change
    {
        keep_project_policies(state, viewer, policies).await?;
    }
    let context = web_edit::context(state);
    let request = web_edit::request(state, &context, viewer, Map::new());
    match edit::apply(&request, target, Identifier::Id(id), change, WEB_SOURCE).await {
        Ok(_) => Ok(Ok(())),
        Err(error) => refusal(error).map(Err),
    }
}

/// Whether the request is drawn with PHP's markup.
fn is_phabricator(request: &LoginRequest) -> bool {
    Style::from_headers(request.headers()) == Style::Phabricator
}

/// The answer to PHP's validation errors: the form again, with the
/// posted values and the errors, in the Phabricator style ([`edit_page`])
/// or in the modern style ([`modern_page()`]). Nothing was written.
async fn refused<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
    form: edit_page::Form,
    values: edit_page::Values,
) -> Result<Response, PageError> {
    if !is_phabricator(request) {
        return modern_page(state, viewer, request, form, values).await;
    }
    edit_page::render(state, viewer, request.headers(), form, values).await
}

/// The form of `form` with `values` in the modern style: the fields of
/// the Phabricator style's form ([`edit_page`]), posting PHP's, the
/// errors above them and "Invalid" on the fields they are about.
async fn modern_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
    form: edit_page::Form,
    values: edit_page::Values,
) -> Result<Response, PageError> {
    let edit_page::Values {
        name,
        view_policy,
        edit_policy,
        fields,
        errors,
    } = values;
    let policy_values = vec![
        ("policy.view", "Visible To", view_policy),
        ("policy.edit", "Editable By", edit_policy),
    ];
    let mut name_invalid = !errors.is_empty();
    let mut page = EditPage {
        shell: Shell::for_user(state.config(), viewer, &form.title, current(&request.uri)),
        title: form.title,
        action: form.action,
        name,
        text: None,
        icons: Vec::new(),
        layouts: Vec::new(),
        policies: project_edit::policy_controls(state, viewer, None, policy_values).await?,
        tags: None,
        cancel: form.cancel,
        query: None,
        hidden: form
            .hidden
            .into_iter()
            .filter_map(|(key, value)| value.map(|value| (key, value)))
            .collect(),
        errors,
        name_error: None,
        submit: form.submit,
    };
    match fields {
        edit_page::Fields::Dashboard {
            icon, layout, tags, ..
        } => {
            page.icons = choices(&ICONS, Some(icon.as_str()));
            page.layouts = choices(&LAYOUTS, layout.as_deref());
            page.tags = Some(tags_of(state, viewer, &tags).await?);
        }
        edit_page::Fields::Panel { text } => page.text = text,
        edit_page::Fields::Query {
            class,
            key,
            limit,
            invalid,
        } => {
            name_invalid = invalid.name;
            page.query = Some(modern_query(state, viewer, (&class, &key, limit), invalid).await?);
        }
        edit_page::Fields::Portal { tags } => {
            page.tags = Some(tags_of(state, viewer, &tags).await?);
        }
    }
    page.name_error = name_invalid.then_some("Invalid");
    Ok(Page(page).into_response())
}

/// [`tags()`] of PHIDs given as strings.
async fn tags_of<S: WebState>(
    state: &S,
    viewer: &WebUser,
    phids: &[String],
) -> Result<Tags, PageError> {
    let phids: Vec<Phid> = phids.iter().map(|phid| Phid::new(phid.as_str())).collect();
    tags(state, viewer, &phids).await
}

/// A query panel's fields in the modern style: "Search For" lists the
/// engines of the applications the viewer sees (as in the Phabricator
/// style), "Query" their named queries by engine, a value which is none
/// of them as a custom query.
async fn modern_query<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (class, key, limit): (&str, &str, Option<i64>),
    invalid: edit_page::QueryInvalid,
) -> Result<ModernQuery, PageError> {
    let engines = super::query_panel::engine_options(state, viewer, class).await?;
    let queries = super::query_panel::named_queries(state, viewer).await?;
    // Selected in the posted engine's group when it has the key, else in
    // the first group which has it.
    let in_class = queries
        .iter()
        .any(|(engine, list)| *engine == class && list.iter().any(|(known, _)| known == key));
    let mut selected = false;
    let mut groups = Vec::new();
    for (engine, list) in queries {
        // Only the engines "Search For" lists.
        let Some((_, label)) = engines.iter().find(|(value, _)| value == engine) else {
            continue;
        };
        let options = list
            .into_iter()
            .map(|(value, name)| {
                let select =
                    !selected && !key.is_empty() && value == key && (!in_class || engine == class);
                selected |= select;
                OwnedChoice {
                    value,
                    label: name,
                    selected: select,
                }
            })
            .collect();
        groups.push(OptionGroup {
            label: label.clone(),
            options,
        });
    }
    let custom = (!key.is_empty() && !selected).then(|| OwnedChoice {
        value: key.to_owned(),
        label: format!("Custom Query (\"{key}\")"),
        selected: true,
    });
    Ok(ModernQuery {
        engines: engines
            .into_iter()
            .map(|(value, label)| OwnedChoice {
                selected: value == class,
                value,
                label,
            })
            .collect(),
        class_error: invalid.class.then_some("Invalid"),
        custom,
        none_selected: key.is_empty(),
        groups,
        limit: limit.map(|limit| limit.to_string()).unwrap_or_default(),
        limit_error: invalid.limit.then_some("Invalid"),
    })
}

/// The object of `rows` the viewer sees, and whether they can edit it.
pub(super) async fn visible<S: WebState, T: Policied>(
    state: &S,
    viewer: &WebUser,
    rows: Vec<T>,
) -> Result<Option<(T, bool)>, PageError> {
    viewer.require_application(state, APPLICATION).await?;
    let as_viewer = viewer.user.viewer();
    let database = state.database();
    let Some(row) = storage::visible(database, state.config(), &as_viewer, rows, state.now())
        .await
        .map_err(internal)?
        .pop()
    else {
        return Ok(None);
    };
    let can_edit = storage::can_edit(database, state.config(), &as_viewer, &row, state.now())
        .await
        .map_err(internal)?;
    Ok(Some((row, can_edit)))
}

/// The handle name of an object of the forms, for the policy exception
/// of the viewers who can't edit it; `None` for the objects whose
/// controllers Rust doesn't draw it for.
pub(super) trait Named {
    fn object_name(&self) -> Option<&str>;
    /// The type of its restricted handle.
    fn type_name(&self) -> Option<&'static str>;
}

impl Named for Dashboard {
    fn object_name(&self) -> Option<&str> {
        Some(&self.name)
    }

    fn type_name(&self) -> Option<&'static str> {
        Some("Dashboard")
    }
}

impl Named for Panel {
    fn object_name(&self) -> Option<&str> {
        Some(&self.name)
    }

    fn type_name(&self) -> Option<&'static str> {
        Some("Panel")
    }
}

impl Named for storage::Portal {
    fn object_name(&self) -> Option<&str> {
        None
    }

    fn type_name(&self) -> Option<&'static str> {
        None
    }
}

/// The policy exception of the object of `rows` the viewer can't see, or
/// PHP's 404 when there is none.
pub(super) async fn view_rejection<S: WebState, T: Policied + Named>(
    state: &S,
    rows: &[T],
) -> PageError {
    let Some(row) = rows.first() else {
        return PageError::NotFound;
    };
    let Some(type_name) = row.type_name() else {
        return PageError::Fallback("objects the viewer can't see");
    };
    crate::error_pages::view_rejection(
        state,
        type_name,
        row.view_policy(),
        &[],
        crate::error_pages::Controller::new(&super::phabricator::DASHBOARDS_DIALOG, "/dashboard/"),
    )
    .await
}

/// The policy exception of an object the viewer sees but can't edit, as
/// the dashboard controllers raise it (`requireCapabilities()`).
async fn edit_rejection<S: WebState, T: Policied + Named>(
    state: &S,
    viewer: &WebUser,
    row: &T,
) -> PageError {
    let Some(name) = row.object_name() else {
        return PageError::Fallback("objects the viewer can't edit");
    };
    crate::error_pages::edit_rejection(
        state,
        viewer,
        (name, row.edit_policy()),
        &[],
        crate::error_pages::Controller::new(&super::phabricator::DASHBOARDS_DIALOG, "/dashboard/"),
    )
    .await
}

/// The object an edit form edits: PHP answers 404 for objects the viewer
/// can't see and explains its policy for those they can't edit.
async fn editable<S: WebState, T: Policied + Named + Clone>(
    state: &S,
    viewer: &WebUser,
    rows: Vec<T>,
    uri: &Uri,
) -> Result<T, PageError> {
    // `?contextPHID=` and the like change where the form goes when done.
    if uri.query().is_some_and(|query| !query.is_empty()) {
        return Err(PageError::Fallback("edit forms with parameters"));
    }
    let Some((row, can_edit)) = visible(state, viewer, rows.clone()).await? else {
        return Err(view_rejection(state, &rows).await);
    };
    if !can_edit {
        return Err(edit_rejection(state, viewer, &row).await);
    }
    Ok(row)
}

/// A field of the post, which PHP's form always has.
fn field(request: &LoginRequest, key: &str) -> Result<String, PageError> {
    request
        .str(key)
        .map(str::to_owned)
        .ok_or(PageError::Fallback("form posts without every field"))
}

/// The common checks of an edit form post (the post itself and PHP's
/// `editEngine` marker) and its name and policies.
fn posted_form<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
) -> Result<(String, Policies), PageError> {
    web_edit::check_form_post(state, viewer, request)?;
    if !request.bool("editEngine") {
        // PHP shows the form again.
        return Err(PageError::Fallback("posts which aren't edit form posts"));
    }
    let name = field(request, "name")?;
    let policies = Policies::new(
        field(request, "policy.view")?,
        field(request, "policy.edit")?,
    );
    Ok((name, policies))
}

/// Whether forms of `engine` are configured in the database
/// (`search_editengineconfiguration`): PHP would build its form from
/// them.
async fn has_configured_forms<S: WebState>(state: &S, engine: &str) -> Result<bool, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT id FROM {} WHERE engineKey = ? LIMIT 1",
        database.table("search", "search_editengineconfiguration")
    );
    Ok(phab_db::sqlx::query(&sql)
        .bind(engine)
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?
        .is_some())
}

/// The saved form's redirect (`newEditResponse()`).
fn done<S: WebState>(state: &S, mut request: LoginRequest, engine: &str, uri: &str) -> Response {
    request.set_submit_cookie(state.config(), engine, state.now());
    request.redirect(state.config(), uri)
}

/// The fields of a panel the form edits after its name, by type.
#[derive(Debug, Clone, PartialEq, Eq)]
enum PanelFields {
    /// A text panel's text.
    Text(String),
    Tabs,
    /// A query panel's search engine and query (`""` when unset) and its
    /// limit.
    Query {
        class: String,
        key: String,
        limit: Option<i64>,
    },
}

impl PanelFields {
    fn text(&self) -> Option<String> {
        match self {
            Self::Text(text) => Some(text.clone()),
            _ => None,
        }
    }

    /// The form's fields, `invalid` those PHP's errors mark.
    fn form_fields(self, invalid: edit_page::QueryInvalid) -> edit_page::Fields {
        match self {
            Self::Text(text) => edit_page::Fields::Panel { text: Some(text) },
            Self::Tabs => edit_page::Fields::Panel { text: None },
            Self::Query { class, key, limit } => edit_page::Fields::Query {
                class,
                key,
                limit,
                invalid,
            },
        }
    }
}

/// The fields of the panel the form edits: panels without a text get a
/// text transaction from PHP's form (`null` to `""`), left to PHP, as are
/// query panels whose properties aren't the strings and integer PHP's
/// controls show.
fn panel_fields(panel: &Panel) -> Result<PanelFields, PageError> {
    let string = |key: &str| match panel.property(key) {
        None | Some(serde_json::Value::Null) => Ok(String::new()),
        Some(serde_json::Value::String(text)) => Ok(text.clone()),
        Some(_) => Err(PageError::Fallback("query panels with unusual properties")),
    };
    match panel.panel_type.as_str() {
        "text" => match panel.property("text") {
            Some(serde_json::Value::String(text)) => Ok(PanelFields::Text(text.clone())),
            _ => Err(PageError::Fallback("text panels without text")),
        },
        "tabs" => Ok(PanelFields::Tabs),
        "query" => Ok(PanelFields::Query {
            class: string("class")?,
            key: string("key")?,
            limit: match panel.property("limit") {
                None | Some(serde_json::Value::Null) => None,
                Some(serde_json::Value::Number(number)) => Some(
                    number
                        .as_i64()
                        .ok_or(PageError::Fallback("query panels with unusual properties"))?,
                ),
                Some(_) => return Err(PageError::Fallback("query panels with unusual properties")),
            },
        }),
        _ => Err(PageError::Fallback("panel types not ported")),
    }
}

/// The query fields of a post (`class`, `key`, `limit` read with
/// `getInt()`).
fn posted_query(request: &LoginRequest) -> Result<edit::QueryFields, PageError> {
    Ok(edit::QueryFields {
        class: field(request, "class")?,
        key: field(request, "key")?,
        // `getInt()` of a missing limit is null, which the transaction
        // writes as it writes 0.
        limit: match request.str("limit") {
            Some(limit) => super::query_panel::php_int(limit)?,
            None => 0,
        },
    })
}

/// The fields a refused post shows again.
fn shown_query(query: &edit::QueryFields) -> PanelFields {
    PanelFields::Query {
        class: query.class.clone(),
        key: query.key.clone(),
        limit: Some(query.limit),
    }
}

/// Checks that the posted remarkup metadata of a text panel's text is
/// the form's (no files attached), which [`edit_page`] draws again as
/// `{}`.
fn check_metadata(request: &LoginRequest, text: Option<&String>) -> Result<(), PageError> {
    match (text, request.str("text_metadata")) {
        (None, _) | (Some(_), None | Some("{}" | "[]")) => Ok(()),
        (Some(_), Some(_)) => Err(PageError::Fallback("remarkup metadata")),
    }
}

/// The form of panel `panel` in the Phabricator style.
fn panel_form(panel: &Panel) -> edit_page::Form {
    let view = format!("/{}", panel.monogram());
    edit_page::Form::edit(
        format!("Edit Panel: {}", panel.name),
        ("Edit Panel", &view),
        format!("/dashboard/panel/edit/{}/", panel.id),
        view.clone(),
        panel.phid.as_str(),
    )
}

/// `GET|POST /dashboard/panel/edit/{id}/`.
#[expect(
    clippy::too_many_lines,
    reason = "PHP's edit engine in one method: the reads, the refusals and the write"
)]
pub(crate) async fn panel_edit<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path(id): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    let id = parse_id(&id)?;
    let panels = storage::load_panels_by_ids(state.database(), &[id]).await?;
    let panel = editable(state, &viewer, panels, &uri).await?;
    let fields = panel_fields(&panel)?;
    let text = fields.text();
    let is_query = matches!(fields, PanelFields::Query { .. });
    let request = LoginRequest::new(method, uri.clone(), headers, &body);
    if !request.is_post() && is_phabricator(&request) {
        let values = edit_page::Values {
            name: panel.name.clone(),
            view_policy: panel.view_policy.clone(),
            edit_policy: panel.edit_policy.clone(),
            fields: fields.form_fields(edit_page::QueryInvalid::default()),
            errors: Vec::new(),
        };
        let headers = request.headers();
        return edit_page::render(state, &viewer, headers, panel_form(&panel), values).await;
    }
    if !request.is_post() && is_query {
        let values = edit_page::Values {
            name: panel.name.clone(),
            view_policy: panel.view_policy.clone(),
            edit_policy: panel.edit_policy.clone(),
            fields: fields.form_fields(edit_page::QueryInvalid::default()),
            errors: Vec::new(),
        };
        return modern_page(state, &viewer, &request, panel_form(&panel), values).await;
    }
    if !request.is_post() {
        let title = format!("Edit Panel: {}", panel.name);
        let values = vec![
            ("policy.view", "Visible To", panel.view_policy.clone()),
            ("policy.edit", "Editable By", panel.edit_policy.clone()),
        ];
        return Ok(Page(EditPage {
            shell: Shell::for_user(state.config(), &viewer, &title, current(&uri)),
            title,
            action: format!("/dashboard/panel/edit/{id}/"),
            name: panel.name.clone(),
            text,
            icons: Vec::new(),
            layouts: Vec::new(),
            policies: project_edit::policy_controls(state, &viewer, None, values).await?,
            tags: None,
            cancel: format!("/{}", panel.monogram()),
            query: None,
            hidden: Vec::new(),
            errors: Vec::new(),
            name_error: None,
            submit: "Save Changes",
        })
        .into_response());
    }
    let (name, policies) = posted_form(state, &viewer, &request)?;
    // A text missing from the post (with its metadata) is null, as
    // `readValueFromSubmit()` reads it.
    let posted_text = match text {
        Some(_) if request.str("text").is_none() && request.str("text_metadata").is_none() => {
            Some(None)
        }
        Some(_) => Some(Some(field(&request, "text")?)),
        None => None,
    };
    let query = if is_query {
        Some(posted_query(&request)?)
    } else {
        None
    };
    let change = Change::Panel {
        name: name.clone(),
        text: posted_text.clone(),
        query: query.clone(),
        policies: policies.clone(),
    };
    if let Err(errors) = apply_or_refuse(state, &viewer, (Target::Panel, id), change).await? {
        let text = match posted_text {
            Some(None) => return Err(PageError::Fallback("form posts without every field")),
            Some(Some(text)) => Some(text),
            None => None,
        };
        check_metadata(&request, text.as_ref())?;
        let shown = match (&query, text) {
            (Some(query), _) => shown_query(query),
            (None, Some(text)) => PanelFields::Text(text),
            (None, None) => PanelFields::Tabs,
        };
        let values = edit_page::Values {
            name,
            view_policy: policies.view,
            edit_policy: policies.edit,
            fields: shown.form_fields(edit_page::QueryInvalid::from_errors(&errors)),
            errors,
        };
        return refused(state, &viewer, &request, panel_form(&panel), values).await;
    }
    Ok(done(
        state,
        request,
        "dashboard.panel",
        &format!("/{}", panel.monogram()),
    ))
}

/// `getArr()`, else `getStrList()`, of a tokenizer.
fn token_list(request: &LoginRequest, key: &str) -> Vec<String> {
    let array = request.array(key);
    if !array.is_empty() {
        return array.into_iter().map(|(_, value)| value).collect();
    }
    request
        .str(key)
        .map(|text| {
            text.split(|character: char| character == ',' || character.is_ascii_whitespace())
                .filter(|item| !item.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// An object's tags, as the form starts with them (`array_reverse()` of
/// the edges, oldest first).
async fn object_tags<S: WebState>(state: &S, phid: &Phid) -> Result<Vec<Phid>, PageError> {
    let mut projects = storage::projects(state.database(), std::slice::from_ref(phid))
        .await?
        .remove(phid)
        .unwrap_or_default();
    projects.reverse();
    Ok(projects)
}

/// `projectPHIDs` posted both as a list and as text (the tokenizer's
/// disabled input, which browsers don't post): PHP's request keeps
/// whichever came last, Rust doesn't order them, so PHP answers.
fn check_tag_fields(request: &LoginRequest) -> Result<(), PageError> {
    for key in ["projectPHIDs", "projectPHIDs.initial"] {
        if !request.array(key).is_empty() && request.str(key).is_some() {
            return Err(PageError::Fallback("tags posted as a list and as text"));
        }
    }
    Ok(())
}

/// The first posted tag `phid_get_type()` doesn't read as a PHID (a
/// hashtag the web form doesn't resolve), when the other tags are PHIDs
/// Rust tags objects with: the editor's exception.
fn unresolved_tag(request: &LoginRequest) -> Option<String> {
    let posted = token_list(request, "projectPHIDs");
    let is_phid = |token: &str| {
        token
            .strip_prefix("PHID-")
            .and_then(|rest| rest.split_once('-'))
            .is_some_and(|(kind, _)| kind.chars().count() == 4)
    };
    let unresolved = posted.iter().find(|token| !is_phid(token))?;
    let others_known = posted
        .iter()
        .filter(|token| is_phid(token))
        .all(|token| is_tag_phid(token));
    (others_known && request.array("projectPHIDs.initial").is_empty()).then(|| unresolved.clone())
}

/// Tags Rust writes: projects, and users (whose edges PHP writes all the
/// same, as the field doesn't check the type).
fn is_tag_phid(phid: &str) -> bool {
    phid.starts_with("PHID-PROJ-") || phid.starts_with("PHID-USER-")
}

/// The tags as the Rust form shows and posts them.
async fn tags<S: WebState>(state: &S, viewer: &WebUser, phids: &[Phid]) -> Result<Tags, PageError> {
    let scope = Scope::new(state, viewer);
    let handles = harbormaster::load_handles(state, &scope, phids).await?;
    Ok(Tags {
        names: phids
            .iter()
            .map(|phid| harbormaster::handle(&handles, phid).name.clone())
            .collect(),
        phids: phids.iter().map(ToString::to_string).collect(),
    })
}

/// The tag change of a post against the object's tags `tags`, as the
/// projects field reads it (`PhabricatorPHIDListEditField`): the posted
/// tags the form didn't show (`.initial`, read with `getArr()`, so none
/// when it isn't posted) are added, those it showed and no longer posts
/// removed; adding a tag the object has or removing one it doesn't has
/// no effect. Tokens which aren't project PHIDs (hashtags, which
/// `PhabricatorProjectPHIDResolver` resolves) are left to PHP.
fn posted_tags(request: &LoginRequest, tags: &[Phid]) -> Result<TagChange, PageError> {
    check_tag_fields(request)?;
    let tags: Vec<String> = tags.iter().map(ToString::to_string).collect();
    let initial: Vec<String> = request
        .array("projectPHIDs.initial")
        .into_iter()
        .map(|(_, value)| value)
        .collect();
    let posted = token_list(request, "projectPHIDs");
    if posted.iter().chain(&initial).any(|phid| !is_tag_phid(phid)) {
        return Err(PageError::Fallback("tags which aren't project PHIDs"));
    }
    let mut change = TagChange::default();
    for phid in &posted {
        if !initial.contains(phid) && !tags.contains(phid) && !change.added.contains(phid) {
            change.added.push(phid.clone());
        }
    }
    for phid in &initial {
        if !posted.contains(phid) && tags.contains(phid) && !change.removed.contains(phid) {
            change.removed.push(phid.clone());
        }
    }
    Ok(change)
}

/// The form of portal `portal` in the Phabricator style, under the
/// Portals crumb of `PhabricatorDashboardPortalController`.
fn portal_form(portal: &storage::Portal) -> edit_page::Form {
    let manage = format!("/portal/view/{}/view/manage/", portal.id);
    edit_page::Form {
        application_crumb: ("Portals", "/portal/", "fa-compass"),
        ..edit_page::Form::edit(
            format!("Edit Portal: {}", portal.name),
            ("Edit Portal", &manage),
            format!("/portal/edit/{}/", portal.id),
            manage.clone(),
            portal.phid.as_str(),
        )
    }
}

/// The PHIDs of tags, as strings.
fn phid_strings(tags: &[Phid]) -> Vec<String> {
    tags.iter().map(ToString::to_string).collect()
}

/// `GET|POST /portal/edit/{id}/`.
pub(crate) async fn portal_edit<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path(id): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    // `edit/nocreate/` (`buildNoCreateResponse()`), which the disabled
    // create crumb opens: logged-out visitors got the login page from
    // `UsersOnly`; users PHP's dialog.
    if id == "nocreate" {
        return Err(PageError::Fallback("the no-create dialog"));
    }
    let state = state.as_ref();
    let id = parse_id(&id)?;
    let portals = storage::load_portals_by_ids(state.database(), &[id]).await?;
    let portal = editable(state, &viewer, portals, &uri).await?;
    let tags = object_tags(state, &portal.phid).await?;
    let request = LoginRequest::new(method, uri.clone(), headers, &body);
    let manage = format!("/portal/view/{id}/view/manage/");
    let values = |name: String, errors: Vec<String>| edit_page::Values {
        name,
        view_policy: portal.view_policy.clone(),
        edit_policy: portal.edit_policy.clone(),
        fields: edit_page::Fields::Portal {
            tags: phid_strings(&tags),
        },
        errors,
    };
    if !request.is_post() && is_phabricator(&request) {
        let values = values(portal.name.clone(), Vec::new());
        let headers = request.headers();
        return edit_page::render(state, &viewer, headers, portal_form(&portal), values).await;
    }
    if !request.is_post() {
        let title = format!("Edit Portal: {}", portal.name);
        let values = vec![
            ("policy.view", "Visible To", portal.view_policy.clone()),
            ("policy.edit", "Editable By", portal.edit_policy.clone()),
        ];
        let tags = self::tags(state, &viewer, &tags).await?;
        return Ok(Page(EditPage {
            shell: Shell::for_user(state.config(), &viewer, &title, current(&uri)),
            title,
            action: format!("/portal/edit/{id}/"),
            name: portal.name.clone(),
            text: None,
            icons: Vec::new(),
            layouts: Vec::new(),
            policies: project_edit::policy_controls(state, &viewer, None, values).await?,
            tags: Some(tags),
            cancel: manage,
            query: None,
            hidden: Vec::new(),
            errors: Vec::new(),
            name_error: None,
            submit: "Save Changes",
        })
        .into_response());
    }
    let (name, policies) = posted_form(state, &viewer, &request)?;
    let tag_change = posted_tags(&request, &tags)?;
    // The editor sets the policies Rust knows the actor keeps
    // (`is_settable_policy()`), as for dashboards and panels.
    let change = Change::Portal {
        name: name.clone(),
        policies: policies.clone(),
        tags: tag_change.clone(),
    };
    if let Err(errors) = apply_or_refuse(state, &viewer, (Target::Portal, id), change).await? {
        // The form again shows the posted tags.
        if !tag_change.is_empty() {
            return Err(PageError::Fallback("tag changes PHP refuses"));
        }
        let values = edit_page::Values {
            view_policy: policies.view,
            edit_policy: policies.edit,
            ..values(name, errors)
        };
        return refused(state, &viewer, &request, portal_form(&portal), values).await;
    }
    Ok(done(state, request, "portal", &manage))
}

/// `GET|POST /portal/edit/` and `/portal/edit/form/default/` (the builtin
/// form's URI, the form's action there): the create form of portals
/// (`PhabricatorDashboardPortalEditEngine`, not configurable), its name,
/// policies (`initializeNewPortal()`: the most open view policy, editable
/// by all users) and tags, and the new portal's page after the post. The
/// form in the modern style is PHP's.
pub(crate) async fn portal_create<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    viewer.require_application(state, APPLICATION).await?;
    check_query(&uri, &[])?;
    let action = create_action(&uri, "/portal/edit/");
    let request = LoginRequest::new(method, uri.clone(), headers, &body);
    let form = || edit_page::Form {
        application_crumb: ("Portals", "/portal/", "fa-compass"),
        ..edit_page::Form::create(
            "Create Portal",
            // `getObjectCreateCancelURI()`: the application's URI.
            (action, "/dashboard/".to_owned()),
            "Create Portal",
            "PRTL",
        )
    };
    let defaults = Policies::new(
        most_open_policy(state).to_owned(),
        phab_policy::POLICY_USER.to_owned(),
    );
    if !request.is_post() {
        if !is_phabricator(&request) {
            return Err(PageError::Fallback("the modern portal form"));
        }
        let values = edit_page::Values {
            name: String::new(),
            view_policy: defaults.view,
            edit_policy: defaults.edit,
            fields: edit_page::Fields::Portal { tags: Vec::new() },
            errors: Vec::new(),
        };
        return edit_page::render(state, &viewer, request.headers(), form(), values).await;
    }
    let (name, policies) = posted_form(state, &viewer, &request)?;
    check_tag_fields(&request)?;
    if unresolved_tag(&request).is_some() {
        return Err(PageError::Fallback("tags which aren't project PHIDs"));
    }
    let tag_change = posted_tags(&request, &[])?;
    let new = NewObject::Portal {
        name: name.clone(),
        policies: policies.clone(),
        tags: tag_change.added.clone(),
    };
    let id = match create_object(state, &viewer, new).await? {
        Ok((id, _)) => id,
        Err(errors) => {
            // The form again shows the posted tags.
            if !tag_change.is_empty() {
                return Err(PageError::Fallback("tag changes PHP refuses"));
            }
            check_create_policies(&viewer, &policies)?;
            let values = edit_page::Values {
                name,
                view_policy: policies.view,
                edit_policy: policies.edit,
                fields: edit_page::Fields::Portal { tags: Vec::new() },
                errors,
            };
            return refused(state, &viewer, &request, form(), values).await;
        }
    };
    Ok(done(
        state,
        request,
        "portal",
        &format!("/portal/view/{id}/"),
    ))
}

/// The action of a create form: the builtin form's URI
/// (`/<application>/edit/form/default/`) where the request is, the
/// engine's create URI `create` otherwise.
fn create_action<'a>(uri: &'a Uri, create: &'a str) -> &'a str {
    if uri.path().ends_with("/edit/form/default/") {
        uri.path()
    } else {
        create
    }
}

/// The form of dashboard `dashboard` in the Phabricator style.
fn dashboard_form(dashboard: &Dashboard) -> edit_page::Form {
    let view = dashboard.uri();
    edit_page::Form::edit(
        format!("Edit Dashboard: {}", dashboard.name),
        ("Edit Dashboard", &view),
        format!("/dashboard/edit/{}/", dashboard.id),
        view.clone(),
        dashboard.phid.as_str(),
    )
}

/// The fields of a dashboard's form: its icon, with its label in the icon
/// set, its layout mode and its tags.
fn dashboard_fields(icon: String, layout: Option<String>, tags: Vec<String>) -> edit_page::Fields {
    let icon_label = ICONS
        .iter()
        .find(|(known, _)| *known == icon)
        .map(|(_, label)| *label);
    edit_page::Fields::Dashboard {
        icon,
        icon_label,
        layout,
        tags,
    }
}

/// The posted layout mode, which must be one PHP's layout transaction
/// accepts for Rust to draw the name's errors: PHP would add its own.
fn known_layout(layout: &str) -> Result<(), PageError> {
    if LAYOUTS.iter().any(|(known, _)| *known == layout) {
        Ok(())
    } else {
        Err(PageError::Fallback("unknown layout modes"))
    }
}

/// `GET|POST /dashboard/edit/{id}/`: the form of
/// `PhabricatorDashboardEditEngine`. Rust writes the name, the icon and
/// the layout mode; the policies and the tags must not change.
pub(crate) async fn dashboard_edit<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path(id): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    // `edit/nocreate/` (`buildNoCreateResponse()`), which the disabled
    // create crumb opens: logged-out visitors got the login page from
    // `UsersOnly`; users PHP's dialog.
    if id == "nocreate" {
        return Err(PageError::Fallback("the no-create dialog"));
    }
    let state = state.as_ref();
    let id = parse_id(&id)?;
    let dashboards = storage::load_dashboards_by_ids(state.database(), &[id]).await?;
    let dashboard: Dashboard = editable(state, &viewer, dashboards, &uri).await?;
    let tags = object_tags(state, &dashboard.phid).await?;
    let request = LoginRequest::new(method, uri.clone(), headers, &body);
    let view = dashboard.uri();
    let layout = dashboard
        .layout_config
        .get("layoutMode")
        .and_then(serde_json::Value::as_str);
    if !request.is_post() && is_phabricator(&request) {
        // `getRawLayoutMode()`.
        let layout = match dashboard.layout_config.get("layoutMode") {
            None | Some(serde_json::Value::Null) => None,
            Some(serde_json::Value::String(mode)) => Some(mode.clone()),
            Some(_) => return Err(PageError::Fallback("unusual layout modes")),
        };
        let values = edit_page::Values {
            name: dashboard.name.clone(),
            view_policy: dashboard.view_policy.clone(),
            edit_policy: dashboard.edit_policy.clone(),
            fields: dashboard_fields(dashboard.icon.clone(), layout, phid_strings(&tags)),
            errors: Vec::new(),
        };
        let form = dashboard_form(&dashboard);
        return edit_page::render(state, &viewer, request.headers(), form, values).await;
    }
    if !request.is_post() {
        let title = format!("Edit Dashboard: {}", dashboard.name);
        let values = vec![
            ("policy.view", "Visible To", dashboard.view_policy.clone()),
            ("policy.edit", "Editable By", dashboard.edit_policy.clone()),
        ];
        return Ok(Page(EditPage {
            shell: Shell::for_user(state.config(), &viewer, &title, current(&uri)),
            title,
            action: format!("/dashboard/edit/{id}/"),
            name: dashboard.name.clone(),
            text: None,
            icons: choices(&ICONS, Some(dashboard.icon.as_str())),
            layouts: choices(&LAYOUTS, layout),
            policies: project_edit::policy_controls(state, &viewer, None, values).await?,
            tags: Some(self::tags(state, &viewer, &tags).await?),
            cancel: view,
            query: None,
            hidden: Vec::new(),
            errors: Vec::new(),
            name_error: None,
            submit: "Save Changes",
        })
        .into_response());
    }
    let (name, policies) = posted_form(state, &viewer, &request)?;
    let tag_change = posted_tags(&request, &tags)?;
    let icon = field(&request, "icon")?;
    // PHP takes any icon its column holds (`varchar(32)`); its form shows
    // only those of the icon set again.
    let known_icon = ICONS.iter().any(|(known, _)| *known == icon);
    if !known_icon && (icon.chars().count() > 32 || icon.is_empty()) {
        return Err(PageError::Fallback("icons not in the icon set"));
    }
    let layout = field(&request, "layout")?;
    let change = Change::Dashboard {
        name: name.clone(),
        icon: icon.clone(),
        layout: layout.clone(),
        policies: policies.clone(),
        tags: tag_change.clone(),
    };
    if let Err(errors) = apply_or_refuse(state, &viewer, (Target::Dashboard, id), change).await? {
        // The form again shows the posted tags.
        if !tag_change.is_empty() {
            return Err(PageError::Fallback("tag changes PHP refuses"));
        }
        known_layout(&layout)?;
        if !known_icon {
            return Err(PageError::Fallback("icons not in the icon set"));
        }
        let values = edit_page::Values {
            name,
            view_policy: policies.view,
            edit_policy: policies.edit,
            fields: dashboard_fields(icon, Some(layout), phid_strings(&tags)),
            errors,
        };
        let form = dashboard_form(&dashboard);
        return refused(state, &viewer, &request, form, values).await;
    }
    Ok(done(state, request, "dashboard", &view))
}

/// `PhabricatorPolicies::getMostOpenPolicy()`, the view policy new
/// objects start with.
fn most_open_policy<S: WebState>(state: &S) -> &'static str {
    if state.config().allow_public() {
        "public"
    } else {
        "users"
    }
}

/// The policies new dashboards and panels start with: the most open
/// view policy, editable by their author.
fn default_policies<S: WebState>(state: &S, viewer: &WebUser) -> Policies {
    Policies::new(
        most_open_policy(state).to_owned(),
        viewer.user.phid.to_string(),
    )
}

/// The project policies of `policies` the viewer keeps their capability
/// with (`validatePolicyTransaction()`: `requireCapabilityWithForcedPolicy()`
/// on objects without automatic capabilities, spaces or object rules),
/// marked as checked for the editor. Projects the viewer can't see, and
/// milestones, stay unchecked: the editor leaves them to PHP, as it does
/// the policies which would exclude the viewer (PHP's errors). "Public"
/// is kept as a view policy of public installs.
async fn keep_project_policies<S: WebState>(
    state: &S,
    viewer: &WebUser,
    policies: &mut Policies,
) -> Result<(), PageError> {
    let mut kept = [false, false];
    for (index, (capability, policy)) in [
        (phab_policy::Capability::VIEW, &policies.view),
        (phab_policy::Capability::EDIT, &policies.edit),
    ]
    .into_iter()
    .enumerate()
    {
        // "Public" as a view policy where the install allows it; as an
        // edit policy (which PHP forces to all users) it stays PHP's.
        if policy == "public" {
            kept[index] =
                capability == phab_policy::Capability::VIEW && state.config().allow_public();
            continue;
        }
        if Phid::new(policy.as_str()).phid_type() != phab_core::PhidType::PROJECT
            || crate::project_profile::project_policy(state, viewer, policy)
                .await?
                .is_none()
        {
            continue;
        }
        kept[index] = !web_edit::forced_policy_excludes(state, viewer, capability, policy).await?;
    }
    [policies.view_kept, policies.edit_kept] = kept;
    Ok(())
}

/// Creates `new` as the viewer, from a web form; PHP's validation errors
/// are returned (nothing was written).
async fn create_object<S: WebState>(
    state: &S,
    viewer: &WebUser,
    new: NewObject,
) -> Result<Result<(i64, Phid), Vec<String>>, PageError> {
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    let mut new = new;
    let (NewObject::Dashboard { policies, .. }
    | NewObject::Panel { policies, .. }
    | NewObject::Portal { policies, .. }) = &mut new;
    keep_project_policies(state, viewer, policies).await?;
    let context = web_edit::context(state);
    let request = web_edit::request(state, &context, viewer, Map::new());
    match edit::create(&request, new, WEB_SOURCE).await {
        Ok(created) => Ok(Ok(created)),
        Err(error) => refusal(error).map(Err),
    }
}

/// Checks that the posted policies of a create form PHP refuses are
/// policies Rust sets: the editor checks the name first, and PHP would
/// add the errors of the others.
fn check_create_policies(viewer: &WebUser, policies: &Policies) -> Result<(), PageError> {
    let as_viewer = viewer.user.viewer();
    if [&policies.view, &policies.edit]
        .iter()
        .all(|policy| edit::is_settable_policy(policy, &as_viewer))
    {
        Ok(())
    } else {
        Err(PageError::Fallback("policies Rust doesn't set"))
    }
}

/// `validatePolicyTransaction()` of a create form's policies when one
/// names a project which doesn't exist: no one is a member, so the
/// viewer would lose the capability (PHP's errors, view first). `None`
/// when no policy names such a project; the other policy must be one
/// Rust sets.
async fn missing_project_errors<S: WebState>(
    state: &S,
    viewer: &WebUser,
    policies: &Policies,
) -> Result<Option<Vec<String>>, PageError> {
    let as_viewer = viewer.user.viewer();
    let mut errors = Vec::new();
    let mut others_settable = true;
    for (capability, policy) in [("view", &policies.view), ("edit", &policies.edit)] {
        if Phid::new(policy.as_str()).phid_type() == phab_core::PhidType::PROJECT
            && !crate::policy_control::project_exists(state, policy).await?
        {
            errors.push(web_edit::excluded_policy_message(capability));
        } else if !edit::is_settable_policy(policy, &as_viewer) {
            others_settable = false;
        }
    }
    if errors.is_empty() {
        return Ok(None);
    }
    if !others_settable {
        return Err(PageError::Fallback("policies Rust doesn't set"));
    }
    Ok(Some(errors))
}

/// The parameters of the request's query, which must all be in `known`:
/// PHP reads others (`template`...) which Rust doesn't.
fn check_query(uri: &Uri, known: &[&str]) -> Result<(), PageError> {
    let query = uri.query().unwrap_or_default();
    if form_urlencoded::parse(query.as_bytes()).any(|(key, _)| !known.contains(&key.as_ref())) {
        return Err(PageError::Fallback("edit forms with parameters"));
    }
    Ok(())
}

/// `GET|POST /dashboard/edit/`: the create form of
/// `PhabricatorDashboardEditEngine`, with PHP's default form (configured
/// forms go to PHP). The new dashboard has the posted name, icon, layout
/// mode, policies and tags (projects and users).
#[expect(
    clippy::too_many_lines,
    reason = "PHP's edit engine in one method: the reads, the refusals and the write"
)]
pub(crate) async fn dashboard_create<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    viewer.require_application(state, APPLICATION).await?;
    check_query(&uri, &[])?;
    if has_configured_forms(state, "dashboard").await? {
        return Err(PageError::Fallback("configured dashboard forms"));
    }
    let action = create_action(&uri, "/dashboard/edit/");
    let request = LoginRequest::new(method, uri.clone(), headers, &body);
    let form = || {
        edit_page::Form::create(
            "Create Dashboard",
            (action, "/dashboard/".to_owned()),
            "Create Dashboard",
            "DSHB",
        )
    };
    if !request.is_post() && is_phabricator(&request) {
        let defaults = default_policies(state, &viewer);
        let values = edit_page::Values {
            name: String::new(),
            view_policy: defaults.view,
            edit_policy: defaults.edit,
            // A new dashboard has no layout mode yet.
            fields: dashboard_fields("fa-dashboard".to_owned(), None, Vec::new()),
            errors: Vec::new(),
        };
        return edit_page::render(state, &viewer, request.headers(), form(), values).await;
    }
    if !request.is_post() {
        let defaults = default_policies(state, &viewer);
        let title = "Create Dashboard".to_owned();
        let values = vec![
            ("policy.view", "Visible To", defaults.view),
            ("policy.edit", "Editable By", defaults.edit),
        ];
        return Ok(Page(EditPage {
            shell: Shell::for_user(state.config(), &viewer, &title, current(&uri)),
            title,
            action: action.to_owned(),
            name: String::new(),
            text: None,
            icons: choices(&ICONS, Some("fa-dashboard")),
            layouts: choices(&LAYOUTS, Some("layout-mode-full")),
            policies: project_edit::policy_controls(state, &viewer, None, values).await?,
            tags: Some(self::tags(state, &viewer, &[]).await?),
            cancel: "/dashboard/".to_owned(),
            query: None,
            hidden: Vec::new(),
            errors: Vec::new(),
            name_error: None,
            submit: "Save Changes",
        })
        .into_response());
    }
    let (name, policies) = posted_form(state, &viewer, &request)?;
    let icon = field(&request, "icon")?;
    // PHP takes any icon its column holds (`varchar(32)`); its form shows
    // only those of the icon set again.
    let known_icon = ICONS.iter().any(|(known, _)| *known == icon);
    if !known_icon && (icon.chars().count() > 32 || icon.is_empty()) {
        return Err(PageError::Fallback("icons not in the icon set"));
    }
    let layout = field(&request, "layout")?;
    check_tag_fields(&request)?;
    if let Some(token) = unresolved_tag(&request) {
        // `checkEdgeList()`'s exception, which the editor raises once the
        // transactions are valid: nothing is written.
        if name.is_empty() || name.len() > 255 || !known_icon {
            return Err(PageError::Fallback("tags which aren't project PHIDs"));
        }
        known_layout(&layout)?;
        check_create_policies(&viewer, &policies)?;
        return Err(unhandled(
            "Exception",
            format!(
                "Edge transactions must have destination PHIDs as in edge lists (found key \"{token}\" on transaction of type \"41\")."
            ),
        ));
    }
    let tag_change = posted_tags(&request, &[])?;
    let new = NewObject::Dashboard {
        name: name.clone(),
        icon: icon.clone(),
        layout: layout.clone(),
        policies: policies.clone(),
        tags: tag_change.added.clone(),
    };
    let id = match create_object(state, &viewer, new).await? {
        Ok((id, _)) => id,
        Err(errors) => {
            // The form again shows the posted tags.
            if !tag_change.is_empty() {
                return Err(PageError::Fallback("tag changes PHP refuses"));
            }
            known_layout(&layout)?;
            if !known_icon {
                return Err(PageError::Fallback("icons not in the icon set"));
            }
            check_create_policies(&viewer, &policies)?;
            let values = edit_page::Values {
                name,
                view_policy: policies.view,
                edit_policy: policies.edit,
                fields: dashboard_fields(icon, Some(layout), Vec::new()),
                errors,
            };
            return refused(state, &viewer, &request, form(), values).await;
        }
    };
    Ok(done(
        state,
        request,
        "dashboard",
        &format!("/dashboard/view/{id}/"),
    ))
}

/// The dashboard a new panel goes on (`contextPHID`), which the viewer
/// sees and edits, and the column it goes in (`columnKey`, or the first;
/// on a post, the error of a column the dashboard doesn't have, which
/// the dashboard editor raises once the panel is created).
async fn panel_context<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
) -> Result<Option<(Dashboard, Result<&'static str, String>)>, PageError> {
    let Some(phid) = request.nonempty_str("contextPHID") else {
        return Ok(None);
    };
    let phid = Phid::new(phid);
    if phid.phid_type() != storage::DASHBOARD {
        return Err(PageError::Fallback("contexts which aren't dashboards"));
    }
    let found = storage::load_dashboards(state.database(), std::slice::from_ref(&phid)).await?;
    let Some((dashboard, true)) = visible(state, viewer, found).await? else {
        // PHP's 404.
        return Err(PageError::Fallback("contexts the viewer can't edit"));
    };
    let columns: Vec<&'static str> = dashboard
        .columns()
        .iter()
        .map(|column| column.key)
        .collect();
    let column = match request.str("columnKey") {
        None => columns.first().copied(),
        Some(key) => columns.iter().copied().find(|column| *column == key),
    };
    let column = match (column, request.str("columnKey")) {
        (Some(column), _) => Ok(column),
        (None, Some(key)) if request.is_post() && !columns.is_empty() => {
            // `PhabricatorDashboardPanelsTransaction::validateTransactions()`
            // of the new panel, after the dashboard's.
            let index = super::adjust::panel_refs(&dashboard).len();
            Err(format!(
                "Panel specification at index \"{index}\" has bad column key \"{key}\", valid \
                 column keys are: {}.",
                columns.join(", ")
            ))
        }
        _ => return Err(PageError::Fallback("columns the dashboard doesn't have")),
    };
    Ok(Some((dashboard, column)))
}

/// `GET|POST /dashboard/panel/edit/`: the create form of
/// `PhabricatorDashboardPanelEditEngine` for text and tab panels
/// (`panelType`), on a dashboard when the form comes from one
/// (`contextPHID`, `columnKey`: `didApplyTransactions()` adds the panel to
/// it, with the dashboard editor). Query panels, the type chooser and
/// panels made in other contexts go to PHP.
#[expect(
    clippy::too_many_lines,
    reason = "the form in both styles and its post, with its context, in PHP's order"
)]
pub(crate) async fn panel_create<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    viewer.require_application(state, APPLICATION).await?;
    check_query(&uri, &["panelType", "contextPHID", "columnKey"])?;
    let request = LoginRequest::new(method, uri.clone(), headers, &body);
    let start = match request.str("panelType") {
        Some("text") => PanelFields::Text(String::new()),
        Some("tabs") => PanelFields::Tabs,
        Some("query") => PanelFields::Query {
            class: String::new(),
            key: String::new(),
            limit: None,
        },
        _ => return super::panel_type::respond(state, &viewer, &request).await,
    };
    let is_text = matches!(start, PanelFields::Text(_));
    let is_query = matches!(start, PanelFields::Query { .. });
    let context = panel_context(state, &viewer, &request).await?;
    let done_uri = context.as_ref().map(|(dashboard, _)| dashboard.uri());
    // The engine's context parameters, in the order PHP adds them.
    let mut hidden = Vec::new();
    if context.is_some() {
        hidden.push(("contextPHID", request.str("contextPHID").map(str::to_owned)));
    }
    hidden.push(("panelType", request.str("panelType").map(str::to_owned)));
    hidden.push(("columnKey", request.str("columnKey").map(str::to_owned)));
    let form = || edit_page::Form {
        hidden: hidden.clone(),
        ..edit_page::Form::create(
            // `getObjectCreateShortText()`, which is PHP's.
            "Edit Panel",
            (
                request.uri.path(),
                done_uri.clone().unwrap_or_else(|| "/dashboard/".to_owned()),
            ),
            "Create Panel",
            "DSHP",
        )
    };
    if !request.is_post() && is_phabricator(&request) {
        if has_configured_forms(state, "dashboard.panel").await? {
            return Err(PageError::Fallback("configured panel forms"));
        }
        let defaults = default_policies(state, &viewer);
        let values = edit_page::Values {
            name: String::new(),
            view_policy: defaults.view,
            edit_policy: defaults.edit,
            fields: start.form_fields(edit_page::QueryInvalid::default()),
            errors: Vec::new(),
        };
        return edit_page::render(state, &viewer, request.headers(), form(), values).await;
    }
    if !request.is_post() && is_query {
        if has_configured_forms(state, "dashboard.panel").await? {
            return Err(PageError::Fallback("configured panel forms"));
        }
        let defaults = default_policies(state, &viewer);
        let values = edit_page::Values {
            name: String::new(),
            view_policy: defaults.view,
            edit_policy: defaults.edit,
            fields: start.form_fields(edit_page::QueryInvalid::default()),
            errors: Vec::new(),
        };
        return modern_page(state, &viewer, &request, form(), values).await;
    }
    if !request.is_post() {
        let defaults = default_policies(state, &viewer);
        let title = "Create Dashboard Panel".to_owned();
        let values = vec![
            ("policy.view", "Visible To", defaults.view),
            ("policy.edit", "Editable By", defaults.edit),
        ];
        return Ok(Page(EditPage {
            shell: Shell::for_user(state.config(), &viewer, &title, current(&uri)),
            title,
            action: current(&uri).to_owned(),
            name: String::new(),
            text: is_text.then(String::new),
            icons: Vec::new(),
            layouts: Vec::new(),
            policies: project_edit::policy_controls(state, &viewer, None, values).await?,
            tags: None,
            cancel: done_uri.unwrap_or_else(|| "/dashboard/panel/".to_owned()),
            query: None,
            hidden: Vec::new(),
            errors: Vec::new(),
            name_error: None,
            submit: "Save Changes",
        })
        .into_response());
    }
    let (name, policies) = posted_form(state, &viewer, &request)?;
    let text = if is_text {
        Some(field(&request, "text")?)
    } else {
        None
    };
    let query = if is_query {
        Some(posted_query(&request)?)
    } else {
        None
    };
    let panel_type = match (&query, &text) {
        (Some(query), _) => NewPanelType::Query(query.clone()),
        (None, Some(text)) => NewPanelType::Text(text.clone()),
        (None, None) => NewPanelType::Tabs,
    };
    // The dashboard's new panel list, checked before the panel is
    // created: nothing may be left to PHP once it is.
    let panel_key = phab_core::random::random_characters(8);
    let with_panel = |panel_phid: &str| {
        context.as_ref().and_then(|(dashboard, column)| {
            let column = *column.as_ref().ok()?;
            let mut refs = super::adjust::panel_refs(dashboard);
            refs.push(super::adjust::Placed {
                panel_phid: panel_phid.to_owned(),
                panel_key: panel_key.clone(),
                column_key: column,
            });
            Some(super::adjust::to_dictionary(&refs))
        })
    };
    if let (Some((dashboard, _)), Some(panels)) = (&context, with_panel("PHID-DSHP-new")) {
        let api_context = web_edit::context(state);
        let api_request = web_edit::request(state, &api_context, &viewer, Map::new());
        edit::check_panels(&api_request, Identifier::Id(dashboard.id), &panels)
            .await
            .map_err(method_error)?;
    }
    let new = NewObject::Panel {
        name: name.clone(),
        panel_type,
        policies: policies.clone(),
    };
    if let Some((_, Err(_))) = &context {
        // What the form shown after the write needs, checked before it.
        check_metadata(&request, text.as_ref())?;
        if has_configured_forms(state, "dashboard.panel").await? {
            return Err(PageError::Fallback("configured panel forms"));
        }
        if !is_phabricator(&request) {
            return Err(PageError::Fallback("columns the dashboard doesn't have"));
        }
    }
    let missing = missing_project_errors(state, &viewer, &policies).await?;
    let outcome = match missing {
        Some(policy_errors) => {
            // PHP refuses the policies; nothing is written.
            let mut errors = edit::field_errors(&new);
            errors.extend(policy_errors);
            Err(errors)
        }
        None => create_object(state, &viewer, new).await?,
    };
    let (id, phid) = match outcome {
        Ok(created) => created,
        Err(errors) => {
            if !errors
                .iter()
                .any(|error| error.starts_with("You can not select this"))
            {
                check_create_policies(&viewer, &policies)?;
            }
            check_metadata(&request, text.as_ref())?;
            if has_configured_forms(state, "dashboard.panel").await? {
                return Err(PageError::Fallback("configured panel forms"));
            }
            let shown = match (&query, text) {
                (Some(query), _) => shown_query(query),
                (None, Some(text)) => PanelFields::Text(text),
                (None, None) => PanelFields::Tabs,
            };
            let values = edit_page::Values {
                name,
                view_policy: policies.view,
                edit_policy: policies.edit,
                fields: shown.form_fields(edit_page::QueryInvalid::from_errors(&errors)),
                errors,
            };
            return refused(state, &viewer, &request, form(), values).await;
        }
    };
    if let Some((_, Err(column_error))) = &context {
        // The panel stays, and the form shows the dashboard editor's
        // error, as the edit form of the panel it now is.
        let shown = match (&query, text) {
            (Some(query), _) => shown_query(query),
            (None, Some(text)) => PanelFields::Text(text),
            (None, None) => PanelFields::Tabs,
        };
        let errors = vec![column_error.clone()];
        let values = edit_page::Values {
            name,
            view_policy: policies.view,
            edit_policy: policies.edit,
            fields: shown.form_fields(edit_page::QueryInvalid::from_errors(&errors)),
            errors,
        };
        let form = edit_page::Form {
            policy_uri: format!("/policy/edit/object/{phid}/"),
            ..form()
        };
        return refused(state, &viewer, &request, form, values).await;
    }
    if let (Some((dashboard, _)), Some(panels)) = (&context, with_panel(phid.as_str())) {
        let change = Change::DashboardPanels(panels);
        apply(state, &viewer, (Target::Dashboard, dashboard.id), change).await?;
    }
    let done_uri = done_uri.unwrap_or_else(|| format!("/W{id}"));
    Ok(done(state, request, "dashboard.panel", &done_uri))
}

/// `POST /dashboard/panel/install/{engineKey}/[{queryKey}/]`
/// (`PhabricatorDashboardQueryPanelInstallController`): the post of the
/// "Add Panel to Dashboard" dialog creates a query panel of the search
/// engine (`engine`, else the URI's) and query (`query`, else the URI's)
/// and adds it to the first column of the dashboard posted
/// (`head(dashboardPHIDs)`). PHP's unhandled exceptions are drawn as PHP
/// draws them: a dashboard which doesn't exist (a `TypeError`), the
/// validation errors of an unknown engine or a long name, and an empty
/// query (no effect).
async fn panel_install<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (engine_key, query_key): (&str, Option<&str>),
    request: &LoginRequest,
) -> Result<Response, PageError> {
    viewer.require_application(state, APPLICATION).await?;
    let engine = request
        .nonempty_str("engine")
        .unwrap_or(engine_key)
        .to_owned();
    let query_value = request.nonempty_str("query").or(query_key);
    let query = query_value.unwrap_or_default().to_owned();
    let dialog = (engine.as_str(), query_value);
    if !dialogs::is_form_post(state, viewer, request).await? {
        // The dialog, named after the query.
        let Some(found) = crate::search_engines::find(&engine) else {
            return Err(PageError::Fallback("search engines Rust doesn't know"));
        };
        let name = install_dialog::query_name(state, viewer, found, &query).await?;
        let shown = install_dialog::Shown {
            name,
            name_error: Some(install_dialog::REQUIRED),
            dashboard: None,
            dashboard_error: None,
            errors: Vec::new(),
        };
        return install_dialog::respond(state, viewer, request, dialog, shown).await;
    }
    // PHP's checks, in its order: the name, then the dashboard.
    let name = request.str("name").map(str::to_owned);
    let mut errors = Vec::new();
    let mut name_error = Some(install_dialog::REQUIRED);
    if !name.as_deref().is_some_and(phab_core::php::is_truthy_str) {
        errors.push("You must provide a name for this panel.".to_owned());
        name_error = Some("Required");
    }
    let posted = request
        .array("dashboardPHIDs")
        .into_iter()
        .map(|(_, value)| value)
        .next();
    let mut dashboard_error = None;
    let mut editable = None;
    match posted.as_deref() {
        Some(phid) if phab_core::php::is_truthy_str(phid) => {
            let phid = Phid::new(phid);
            let found =
                storage::load_dashboards(state.database(), std::slice::from_ref(&phid)).await?;
            match visible(state, viewer, found).await? {
                // PHP's unhandled exception: a policy check of nothing.
                None => return Err(missing_dashboard()),
                Some((_, false)) => errors
                    .push("You must select a dashboard you have permission to edit.".to_owned()),
                Some((dashboard, true)) => editable = Some((phid, dashboard)),
            }
        }
        _ => {
            errors.push("You must select a dashboard.".to_owned());
            dashboard_error = Some("Required");
        }
    }
    let (Some(name), Some((phid, dashboard)), true) = (name.clone(), editable, errors.is_empty())
    else {
        let shown = install_dialog::Shown {
            name,
            name_error,
            dashboard: posted.filter(|phid| phab_core::php::is_truthy_str(phid)),
            dashboard_error,
            errors,
        };
        return install_dialog::respond(state, viewer, request, dialog, shown).await;
    };
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    // `newPanelRef()`: a random key, in the first column.
    let panel_key = phab_core::random::random_characters(8);
    let column_key = dashboard
        .columns()
        .first()
        .map(|column| column.key)
        .ok_or(PageError::Fallback("dashboards without columns"))?;
    let with_panel = |panel_phid: &str| {
        let mut refs = super::adjust::panel_refs(&dashboard);
        refs.push(super::adjust::Placed {
            panel_phid: panel_phid.to_owned(),
            panel_key: panel_key.clone(),
            column_key,
        });
        super::adjust::to_dictionary(&refs)
    };
    let context = web_edit::context(state);
    let api_request = web_edit::request(state, &context, viewer, Map::new());
    edit::install_query_panel(
        &api_request,
        (&engine, &query, &name),
        (&phid, &with_panel),
        WEB_SOURCE,
    )
    .await
    .map_err(install_error)?;
    dialogs::redirect(state, viewer, request, &dashboard.uri()).await
}

/// The `TypeError` of `PhabricatorDashboardQueryPanelInstallController`
/// for a dashboard it didn't load: a policy check of nothing.
fn missing_dashboard() -> PageError {
    unhandled(
        "TypeError",
        format!(
            "PhabricatorPolicyFilter::hasCapability(): Argument #2 ($object) must be of type \
             PhabricatorPolicyInterface, null given, called in {} on line 70",
            phab_core::php::source_path(
                "src/applications/dashboard/controller/\
                 PhabricatorDashboardQueryPanelInstallController.php"
            )
        ),
    )
}

/// The errors of the panel editor, which the install controller doesn't
/// catch: PHP's unhandled exception.
fn install_error(error: MethodError) -> PageError {
    match error {
        MethodError::Conduit {
            info: Some(message),
            ..
        } if message.starts_with("Validation errors:\n") => unhandled(
            "PhabricatorApplicationTransactionValidationException",
            message,
        ),
        MethodError::Conduit {
            info: Some(message),
            ..
        } if message.starts_with("Transactions have no effect:\n") => unhandled(
            "PhabricatorApplicationTransactionNoEffectException",
            message,
        ),
        error => method_error(error),
    }
}

/// PHP's page of an exception a dashboard controller doesn't catch.
fn unhandled(class: &'static str, message: String) -> PageError {
    PageError::Unhandled(Box::new(crate::error_pages::Unhandled {
        class,
        message,
        controller: crate::error_pages::Controller::new(
            &super::phabricator::DASHBOARDS_DIALOG,
            "/dashboard/",
        ),
        node_ids: 0,
        metadata: Vec::new(),
    }))
}

/// `/dashboard/panel/install/{engineKey}/`.
pub(crate) async fn panel_install_engine<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path(engine_key): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let request = LoginRequest::new(method, uri, headers, &body);
    let result = panel_install(state.as_ref(), &viewer, (&engine_key, None), &request).await;
    crate::project_edit_page::workflow_result(&request, result)
}

/// `/dashboard/panel/install/{engineKey}/{queryKey}/`.
pub(crate) async fn panel_install_query<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path((engine_key, query_key)): Path<(String, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let request = LoginRequest::new(method, uri, headers, &body);
    let result = panel_install(
        state.as_ref(),
        &viewer,
        (&engine_key, Some(&query_key)),
        &request,
    )
    .await;
    crate::project_edit_page::workflow_result(&request, result)
}

/// The object an archive action changes: PHP's query requires
/// `CAN_VIEW` and `CAN_EDIT`. It answers 404 for objects the viewer can't
/// see; for those it can see but not edit, the policy exception
/// ("You Shall Not Pass").
async fn archivable<S: WebState, T: Policied + Named + Clone>(
    state: &S,
    viewer: &WebUser,
    rows: Vec<T>,
) -> Result<T, PageError> {
    match visible(state, viewer, rows.clone()).await? {
        Some((row, true)) => Ok(row),
        Some((row, false)) => Err(edit_rejection(state, viewer, &row).await),
        None => Err(view_rejection(state, &rows).await),
    }
}

/// `GET|POST /dashboard/panel/archive/{id}/`
/// (`PhabricatorDashboardPanelArchiveController`).
pub(crate) async fn panel_archive<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path(id): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    let id = parse_id(&id)?;
    let panels = storage::load_panels_by_ids(state.database(), &[id]).await?;
    let request = LoginRequest::new(method, uri.clone(), headers, &body);
    let result = async {
        let panel = archivable(state, &viewer, panels).await?;
        let next = format!("/{}", panel.monogram());
        if dialogs::is_form_post_or_quicksand(state, &viewer, &request).await? {
            let change = Change::PanelArchived(!panel.is_archived);
            apply(state, &viewer, (Target::Panel, id), change).await?;
            return dialogs::redirect(state, &viewer, &request, &next).await;
        }
        let (title, paragraph, submit) = if panel.is_archived {
            (
                "Activate Panel?",
                "This panel will be reactivated and appear in other interfaces as an active \
                 panel.",
                "Activate Panel",
            )
        } else {
            (
                "Archive Panel?",
                "This panel will be archived and no longer appear in lists of active panels.",
                "Archive Panel",
            )
        };
        let dialog = Dialog {
            paragraphs: vec![dialogs::paragraph(paragraph)],
            submit: Some(submit.to_owned()),
            ..dialogs::new_dialog(&request, title, next.clone())
        };
        dialogs::answer(state, &viewer, &request, &dialog, || {
            project_edit::dialog(
                state,
                &viewer,
                &uri,
                (title, vec![paragraph], Some(submit)),
                Vec::new(),
                next,
            )
        })
        .await
    }
    .await;
    crate::project_edit_page::workflow_result(&request, result)
}

/// `GET|POST /dashboard/archive/{id}/`
/// (`PhabricatorDashboardArchiveController`).
pub(crate) async fn dashboard_archive<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path(id): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    let id = parse_id(&id)?;
    let dashboards = storage::load_dashboards_by_ids(state.database(), &[id]).await?;
    let request = LoginRequest::new(method, uri.clone(), headers, &body);
    let result = async {
        let dashboard: Dashboard = archivable(state, &viewer, dashboards).await?;
        let view = dashboard.uri();
        if dialogs::is_form_post_or_quicksand(state, &viewer, &request).await? {
            let status = if dashboard.is_archived() {
                "active"
            } else {
                "archived"
            };
            let change = Change::DashboardStatus(status);
            apply(state, &viewer, (Target::Dashboard, id), change).await?;
            return dialogs::redirect(state, &viewer, &request, &view).await;
        }
        let (title, body) = if dashboard.is_archived() {
            (
                "Activate Dashboard",
                "This dashboard will become active again.",
            )
        } else {
            (
                "Archive Dashboard",
                "This dashboard will be marked as archived.",
            )
        };
        // The text is the dialog's child, not a paragraph.
        let dialog = Dialog {
            children: Some(dialogs::text_child(body)),
            submit: Some(title.to_owned()),
            ..dialogs::new_dialog(&request, title, view.clone())
        };
        dialogs::answer(state, &viewer, &request, &dialog, || {
            project_edit::dialog(
                state,
                &viewer,
                &uri,
                (title, vec![body], Some(title)),
                Vec::new(),
                view,
            )
        })
        .await
    }
    .await;
    crate::project_edit_page::workflow_result(&request, result)
}

/// PHP's routes of the dashboard writes.
pub(crate) fn routes<S: WebState>() -> Router<Arc<S>> {
    Router::new()
        .route(
            "/dashboard/panel/edit/{id}/",
            routing::get(panel_edit::<S>).post(panel_edit::<S>),
        )
        .route(
            "/portal/edit/{id}/",
            routing::get(portal_edit::<S>).post(portal_edit::<S>),
        )
        .route(
            "/dashboard/panel/archive/{id}/",
            routing::get(panel_archive::<S>).post(panel_archive::<S>),
        )
        .route(
            "/dashboard/archive/{id}/",
            routing::get(dashboard_archive::<S>).post(dashboard_archive::<S>),
        )
        .route(
            "/dashboard/edit/{id}/",
            routing::get(dashboard_edit::<S>).post(dashboard_edit::<S>),
        )
        .route(
            "/dashboard/edit/{id}/{*action}",
            routing::any(|| async { crate::fallback_response("dashboard edit actions") }),
        )
        .route(
            "/dashboard/edit/",
            routing::get(dashboard_create::<S>).post(dashboard_create::<S>),
        )
        .route(
            "/dashboard/edit/form/default/",
            routing::get(dashboard_create::<S>).post(dashboard_create::<S>),
        )
        .route(
            "/portal/edit/",
            routing::get(portal_create::<S>).post(portal_create::<S>),
        )
        .route(
            "/portal/edit/form/default/",
            routing::get(portal_create::<S>).post(portal_create::<S>),
        )
        .route(
            "/dashboard/panel/edit/",
            routing::get(panel_create::<S>).post(panel_create::<S>),
        )
        .route(
            "/dashboard/panel/install/{engine}/",
            routing::get(panel_install_engine::<S>).post(panel_install_engine::<S>),
        )
        .route(
            "/dashboard/panel/install/{engine}/{query}/",
            routing::get(panel_install_query::<S>).post(panel_install_query::<S>),
        )
        // The panels of PHP's pages: the Phabricator style renders them.
        .route(
            "/dashboard/panel/render/{id}/",
            routing::get(super::render_route::<S>).post(super::render_route::<S>),
        )
        // Installing adds profile menu items, after PHP's dialogs.
        .route(
            "/dashboard/install/{id}/",
            routing::get(super::install::menu::<S>).post(super::install::menu::<S>),
        )
        .route(
            "/dashboard/install/{id}/{workflow}/",
            routing::get(super::install::workflow::<S>).post(super::install::workflow::<S>),
        )
        .route(
            "/dashboard/install/{id}/{workflow}/{mode}/",
            routing::get(super::install::workflow_mode::<S>)
                .post(super::install::workflow_mode::<S>),
        )
        .merge(super::adjust::routes::<S>())
        .merge(super::tabs::routes::<S>())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_panels_need_their_text() {
        let mut panel = Panel {
            id: 1,
            phid: Phid::new("PHID-DSHP-1"),
            name: "Notes".to_owned(),
            panel_type: "text".to_owned(),
            view_policy: "users".to_owned(),
            edit_policy: "users".to_owned(),
            is_archived: false,
            properties: Map::new(),
        };
        assert!(panel_fields(&panel).is_err());
        panel
            .properties
            .insert("text".to_owned(), serde_json::json!("Hi"));
        assert_eq!(
            panel_fields(&panel).unwrap(),
            PanelFields::Text("Hi".to_owned())
        );
        panel.panel_type = "tabs".to_owned();
        assert_eq!(panel_fields(&panel).unwrap(), PanelFields::Tabs);
        panel.panel_type = "query".to_owned();
        assert_eq!(
            panel_fields(&panel).unwrap(),
            PanelFields::Query {
                class: String::new(),
                key: String::new(),
                limit: None
            }
        );
        panel
            .properties
            .insert("limit".to_owned(), serde_json::json!("5"));
        assert!(panel_fields(&panel).is_err());
    }
}
