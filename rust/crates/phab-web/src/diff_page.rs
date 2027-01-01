//! The diff pages: `/differential/diff/<id>/` (`DifferentialDiffViewController`),
//! a diff not attached to a revision yet (diffs of revisions redirect to
//! the revision, which shows them with `?id=`), and
//! `/differential/diff/<id>/changesets/` (`DifferentialChangesetListController`),
//! the builtin query of `DifferentialChangesetSearchEngine` listing a
//! diff's files.
//!
//! The diff page's "Attach To" form posts to the page, which redirects to
//! the revision edit form with the diff (`/differential/revision/attach/`),
//! as PHP's does; a post which isn't a form post shows the page in the
//! Phabricator style, and invalid CSRF tokens go to PHP. Left to PHP too: saved and custom changeset queries.
//!
//! In the Phabricator style, the diff page is PHP's: the properties box
//! with the form, the table of contents and the changesets' placeholders
//! (the revision page's, `revision_view::contents`), which load later from
//! `/differential/changeset/`. Files moved or copied within their
//! directory show their old name under the new one. Diffs with buildables
//! are drawn when none of their builds' unit results has coverage (the
//! buildable only feeds `loadCoverageMap()`, the table of contents'
//! coverage columns). Coverage, other moves and copies, more than 100
//! files and query strings but `?revisionID=` go to PHP.

use std::sync::Arc;

use askama::Template;
use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use phab_app_differential::diff_search::{self, DiffLookup, VisibleDiff};
use phab_app_differential::storage;
use phab_diff::{ChangeType, Changeset};
use phab_policy::application;

use crate::error::PageError;
use crate::harbormaster::{self, Scope};
use crate::phui::form::Control;
use crate::phui::page::{self, Chrome, DIFFERENTIAL};
use crate::phui::views::{Crumb, Header, ObjectBox};
use crate::phui::{Attrs, Resources, phutil_tag};
use crate::response::Page;
use crate::revision_view::contents;
use crate::shell::Shell;
use crate::state::WebState;
use crate::style::Style;
use crate::viewer::WebUser;

/// `PhabricatorApplicationSearchEngine` shows this many results a page.
const PAGE_SIZE: usize = 100;

/// `PhutilUTF8StringTruncator` limit of the revision names of the form.
const REVISION_NAME_GLYPHS: usize = 128;

/// A file of the diff.
pub(crate) struct FileItem {
    id: i64,
    path: String,
    change: &'static str,
    added: i64,
    removed: i64,
}

impl FileItem {
    fn new(changeset: &Changeset) -> Self {
        Self {
            id: changeset.id,
            path: changeset.display_filename(),
            change: change_name(changeset.change_type),
            added: changeset.add_lines,
            removed: changeset.del_lines,
        }
    }
}

/// A revision the diff may update.
pub(crate) struct RevisionOption {
    id: i64,
    label: String,
    selected: bool,
}

#[derive(Template)]
#[template(path = "diff_page.html")]
pub(crate) struct DiffPage {
    shell: Shell,
    id: i64,
    revisions: Vec<RevisionOption>,
    files: Vec<FileItem>,
    changesets: Vec<String>,
}

#[derive(Template)]
#[template(path = "diff_changesets.html")]
pub(crate) struct ChangesetList {
    shell: Shell,
    diff_id: i64,
    revision_id: Option<i64>,
    files: Vec<FileItem>,
    next: Option<i64>,
}

/// `DifferentialChangeType::getFullNameForChangeType()`.
pub(crate) fn change_name(change_type: ChangeType) -> &'static str {
    match change_type.value() {
        1 => "Added",
        2 => "Modified",
        3 => "Deleted",
        4 => "Moved Away",
        5 => "Copied Away",
        6 => "Moved Here",
        7 => "Copied Here",
        8 => "Deleted After Multiple Copy",
        9 => "Commit Message",
        10 => "Contents Modified",
        _ => "Unknown",
    }
}

/// The ID of a route's `{id}` (`\d+`); anything else is PHP's 404.
fn parse_id(id: &str) -> Result<i64, PageError> {
    if id.is_empty() || !id.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(PageError::NotFound);
    }
    id.parse().map_err(|_| PageError::NotFound)
}

/// The diff `id`, as `DifferentialDiffQuery::executeOne()` loads it for
/// the viewer.
pub(crate) async fn load_diff<S: WebState>(
    state: &S,
    viewer: &WebUser,
    id: i64,
) -> Result<VisibleDiff, PageError> {
    let scope = Scope::new(state, viewer);
    match diff_search::lookup(&scope.request(), id)
        .await
        .map_err(harbormaster::method_error)?
    {
        DiffLookup::Visible(diff) => Ok(diff),
        DiffLookup::NotFound => Err(PageError::NotFound),
        DiffLookup::Denied { policy } => Err(crate::error_pages::view_rejection(
            state,
            "Differential Diff",
            &policy,
            &["The author of a diff can see it."],
            dialog(),
        )
        .await),
    }
}

/// The controller of Differential's policy exceptions.
fn dialog() -> crate::error_pages::Controller {
    crate::error_pages::Controller::new(&crate::phui::page::DIFFERENTIAL_DIALOG, "/differential/")
}

fn current(uri: &Uri) -> &str {
    uri.path_and_query().map_or("/", |path| path.as_str())
}

/// An `AphrontRedirectResponse` to a local path.
fn redirect<S: WebState>(state: &S, path: &str) -> Response {
    let location = state.config().uri(path).unwrap_or_else(|_| path.to_owned());
    let mut response = StatusCode::FOUND.into_response();
    if let Ok(value) = HeaderValue::from_str(&location) {
        response.headers_mut().insert(header::LOCATION, value);
    }
    response
}

/// `PhutilUTF8StringTruncator`: `glyphs` characters at most, the last one
/// an ellipsis when cut.
fn truncate(text: &str, glyphs: usize) -> String {
    if text.chars().count() <= glyphs {
        return text.to_owned();
    }
    let mut cut: String = text.chars().take(glyphs - 1).collect();
    cut.push('…');
    cut
}

/// `loadSelectableRevisions()`: the viewer's open revisions they may edit,
/// most recently updated first, and the selected one (`?revisionID=`)
/// first even if closed.
async fn selectable_revisions<S: WebState>(
    state: &S,
    viewer: &WebUser,
    selected: Option<i64>,
) -> Result<Vec<RevisionOption>, PageError> {
    let database = state.database();
    let as_viewer = viewer.user.viewer();
    // No limit: `u32::MAX` revisions is as good as none.
    let authored =
        storage::load_revisions_by_author(database, &viewer.user.phid, None, u32::MAX as usize)
            .await?;
    let is_open = |revision: &storage::Revision| !revision.is_closed();
    let mut candidates: Vec<storage::Revision> = Vec::new();
    // A selected revision which isn't open comes first.
    if let Some(selected) = selected
        && !authored
            .iter()
            .any(|revision| revision.id == selected && is_open(revision))
    {
        candidates.extend(
            authored
                .iter()
                .filter(|revision| revision.id == selected)
                .cloned(),
        );
    }
    candidates.extend(authored.into_iter().filter(is_open));
    let visible = storage::visible_revisions(
        database,
        state.config(),
        &as_viewer,
        candidates,
        state.now(),
    )
    .await
    .map_err(harbormaster::internal)?;
    let mut options = Vec::new();
    for revision in visible {
        let can_edit =
            storage::can_edit(database, state.config(), &as_viewer, &revision, state.now())
                .await
                .map_err(harbormaster::internal)?;
        if !can_edit {
            continue;
        }
        options.push(RevisionOption {
            id: revision.id,
            label: truncate(
                &format!("D{} {}", revision.id, revision.title),
                REVISION_NAME_GLYPHS,
            ),
            selected: Some(revision.id) == selected,
        });
    }
    Ok(options)
}

/// `?revisionID=`, the revision the form selects.
fn selected_revision(query: Option<&str>) -> Option<i64> {
    form_urlencoded::parse(query.unwrap_or("").as_bytes())
        .filter(|(key, _)| key == "revisionID")
        .last()
        .and_then(|(_, value)| value.parse().ok())
        .filter(|id| *id != 0)
}

/// `GET /differential/diff/{id}/`.
pub(crate) async fn show<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    Path(id): Path<String>,
    uri: Uri,
    RawQuery(query): RawQuery,
    style: Style,
    headers: HeaderMap,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    // A logged-out visitor (`shouldAllowPublic()`): the Phabricator style
    // only, the modern one is for users.
    if style != Style::Phabricator {
        viewer.require_logged_in()?;
    }
    // Its 404 is the same page for logged-out visitors as for users.
    crate::error_pages::shown_to_visitors(
        show_diff(
            state,
            &viewer,
            &id,
            (style, query.as_deref()),
            (&uri, &headers),
        )
        .await,
    )
}

/// [`show()`] of a viewer who may see it.
async fn show_diff<S: WebState>(
    state: &S,
    viewer: &WebUser,
    id: &str,
    (style, query): (Style, Option<&str>),
    (uri, headers): (&Uri, &HeaderMap),
) -> Result<Response, PageError> {
    viewer
        .require_application_or_reject(state, application::DIFFERENTIAL, dialog)
        .await?;
    let id = parse_id(id)?;
    let diff = load_diff(state, viewer, id).await?;
    if let Some(revision_id) = diff.revision_id.filter(|id| *id != 0) {
        return Ok(redirect(state, &format!("/D{revision_id}?id={}", diff.id)));
    }
    if style == Style::Phabricator {
        return phabricator_page(state, viewer, &diff, headers, query).await;
    }
    let revisions = selectable_revisions(state, viewer, selected_revision(query)).await?;
    let mut changesets = phab_diff::storage::load_changeset_list(state.database(), diff.id)
        .await
        .map_err(harbormaster::internal)?;
    phab_diff::sort_for_display(&mut changesets);
    let files = changesets.iter().map(FileItem::new).collect();
    let (_, rendered) =
        crate::revision::changesets(state, &viewer.user.viewer(), &diff.phid, None).await?;
    let title = format!("Diff {}", diff.id);
    Ok(Page(DiffPage {
        shell: Shell::for_user(state.config(), viewer, &title, current(uri)),
        id: diff.id,
        revisions,
        files,
        changesets: rendered,
    })
    .into_response())
}

/// `POST /differential/diff/{id}/`: the "Attach To" form, which PHP
/// answers with a redirect to the revision edit form with the diff, for
/// the revision picked (`getInt('revisionID')`) or a new one. Diffs of
/// revisions redirect to the revision first, as for a `GET`.
pub(crate) async fn attach<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path(id): Path<String>,
    uri: Uri,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    viewer
        .require_application_or_reject(state, application::DIFFERENTIAL, dialog)
        .await?;
    let page_headers = headers.clone();
    let request =
        crate::login::request::LoginRequest::new(axum::http::Method::POST, uri, headers, &body);
    let id = parse_id(&id)?;
    let diff = load_diff(state, &viewer, id).await?;
    if let Some(revision_id) = diff.revision_id.filter(|id| *id != 0) {
        return Ok(redirect(state, &format!("/D{revision_id}?id={}", diff.id)));
    }
    if !crate::workflow::is_form_post(&request) {
        // `isFormPost()` is false: the page, its select on the posted
        // revision (`getInt('revisionID')` reads the post too).
        if Style::from_headers(&page_headers) != Style::Phabricator
            || request.uri.query().is_some()
            || !request.array("revisionID").is_empty()
        {
            return Err(PageError::Fallback("posts which aren't form posts"));
        }
        let query = match request.str("revisionID") {
            None => None,
            Some(value) if !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()) => {
                Some(format!("revisionID={value}"))
            }
            Some(_) => return Err(PageError::Fallback("unusual revision IDs")),
        };
        let page = phabricator_page(state, &viewer, &diff, &page_headers, query.as_deref()).await?;
        return Ok(crate::style::unwritten(page));
    }
    crate::workflow::validate_csrf_in(state, &viewer, &request, dialog)?;
    if crate::workflow::is_ajax(&request) || crate::workflow::is_workflow(&request) {
        return Err(PageError::Fallback("workflow requests"));
    }
    if !request.array("revisionID").is_empty() {
        return Err(PageError::Fallback("unusual revision IDs"));
    }
    // `getInt()`: `(int)` of the select's value, which is empty or an ID.
    let revision_id = match request.str("revisionID") {
        None => 0,
        Some(value) => {
            int_of_leading_digits(value).ok_or(PageError::Fallback("unusual revision IDs"))?
        }
    };
    let path = if revision_id == 0 {
        format!("/differential/revision/attach/{}/to/", diff.id)
    } else {
        format!(
            "/differential/revision/attach/{}/to/{revision_id}/",
            diff.id
        )
    };
    Ok(redirect(state, &path))
}

/// PHP's `(int)` of a string, when Rust casts it the same: its leading
/// digits (`"12x"` is 12), or 0 when it starts with a letter. Numbers PHP
/// reads as floats (a fraction or an exponent after the digits), signs,
/// whitespace and digits beyond `i64` are `None`.
fn int_of_leading_digits(value: &str) -> Option<i64> {
    let end = value
        .find(|character: char| !character.is_ascii_digit())
        .unwrap_or(value.len());
    if end == 0 {
        return (value.is_empty() || value.starts_with(|c: char| c.is_ascii_alphabetic()))
            .then_some(0);
    }
    if end > 18 || matches!(value[end..].chars().next(), Some('.' | 'e' | 'E')) {
        return None;
    }
    value[..end].parse().ok()
}

/// Whether the diff has a buildable, whose builds and coverage the page
/// shows.
/// Whether a unit result of a build of one of the diff's automatic
/// buildables has coverage, which `loadCoverageMap()` would show. Policies
/// are ignored: hidden builds can only make PHP's map smaller, so when no
/// result has coverage, the viewer's map is empty too.
async fn has_coverage<S: WebState>(state: &S, diff: &VisibleDiff) -> Result<bool, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT m.properties FROM {buildable} b JOIN {build} d ON d.buildablePHID = b.phid \
         JOIN {target} t ON t.buildPHID = d.phid JOIN {unit} m ON m.buildTargetPHID = t.phid \
         WHERE b.buildablePHID = ? AND b.isManualBuildable = 0",
        buildable = database.table("harbormaster", "harbormaster_buildable"),
        build = database.table("harbormaster", "harbormaster_build"),
        target = database.table("harbormaster", "harbormaster_buildtarget"),
        unit = database.table("harbormaster", "harbormaster_buildunitmessage"),
    );
    let found = phab_db::sqlx::query(&sql)
        .bind(diff.phid.as_str())
        .fetch_all(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    for row in &found {
        let properties = phab_db::rows::json(row, "properties")?;
        let empty = match properties.get("coverage") {
            None | Some(serde_json::Value::Null) => true,
            Some(serde_json::Value::Array(items)) => items.is_empty(),
            Some(serde_json::Value::Object(map)) => map.is_empty(),
            // Anything else is PHP's to read.
            Some(_) => false,
        };
        if !empty {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `loadCoverageMap()`, read only when some result has coverage.
async fn coverage_map<S: WebState>(
    state: &S,
    viewer: &WebUser,
    diff: &VisibleDiff,
) -> Result<std::collections::HashMap<String, String>, PageError> {
    if !has_coverage(state, diff).await? {
        return Ok(std::collections::HashMap::new());
    }
    harbormaster::revision::coverage_map(state, viewer, &diff.phid).await
}

/// The "Attach To" select: a new revision, or one of the viewer's
/// (`<optgroup>`s, which `AphrontFormSelectControl` lacks).
fn attach_select(revisions: &[RevisionOption]) -> String {
    let escape = crate::diff_html::escape;
    let mut options = String::from(
        "<optgroup label=\"Create New Revision\"><option value=\"\">Create a new \
         Revision...</option></optgroup>",
    );
    if !revisions.is_empty() {
        options.push_str("<optgroup label=\"Update Existing Revision\">");
        for revision in revisions {
            options.push_str(&phutil_tag(
                "option",
                &Attrs::new()
                    .with("value", revision.id.to_string())
                    .with("selected", revision.selected.then_some("selected")),
                Some(&escape(&revision.label)),
            ));
        }
        options.push_str("</optgroup>");
    }
    phutil_tag(
        "select",
        &Attrs::new().with("name", "revisionID"),
        Some(&options),
    )
}

/// `DifferentialDiffViewController` in the Phabricator style: the header,
/// then the properties box with the form, the table of contents and the
/// changesets.
async fn phabricator_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    diff: &VisibleDiff,
    headers: &HeaderMap,
    query: Option<&str>,
) -> Result<Response, PageError> {
    if let Some(reason) = page::unsupported_request(query) {
        return Err(PageError::Fallback(reason));
    }
    if form_urlencoded::parse(query.unwrap_or_default().as_bytes())
        .any(|(key, _)| key != "revisionID")
    {
        return Err(PageError::Fallback("query parameters"));
    }
    let coverage = coverage_map(state, viewer, diff).await?;
    let changesets = contents::load_changesets_with_moves(state, diff.id).await?;
    if changesets.len() > 100 {
        return Err(PageError::Fallback("large diffs"));
    }
    let revisions = selectable_revisions(state, viewer, selected_revision(query)).await?;
    let instructions = crate::remarkup::render_instructions(
        state,
        &viewer.user.viewer(),
        &[
            "Review the diff for correctness. When you are satisfied, either **create a new \
             revision** or **update an existing revision**.",
        ],
    )
    .await?
    .remove(0);
    let chrome = Chrome::load(state, viewer, headers).await?;
    let application_menu = crate::revision_list::application_menu(state, viewer).await?;

    let mut resources = Resources::new(0);
    // `PHUITwoColumnView` renders its footer, then its header.
    let form = crate::phui::form::form_view_with(
        &mut resources,
        &viewer.csrf_token,
        &viewer.user.user_name,
        None,
        &[],
        &[
            Control::Instructions(String::from_utf8_lossy(instructions.as_bytes()).into_owned()),
            Control::Markup {
                label: "Attach To".to_owned(),
                html: attach_select(&revisions),
            },
            Control::Submit {
                value: "Continue".to_owned(),
            },
        ],
    );
    // An empty `PHUIPropertyListView` after the form.
    resources.require("phui-property-list-view-css");
    let properties = "<div class=\"phui-property-list-view \"><div \
                      class=\"phui-property-list-section\"></div></div>";
    let mut properties_box = ObjectBox::new();
    properties_box.header = Some(Header::new("Properties"));
    properties_box.background = Some("phui-box-blue-property".to_owned());
    properties_box.children = Box::new(move |_: &mut Resources| format!("{form}{properties}"));
    let mut footer = properties_box.render(&mut resources);
    footer.push_str(&contents::table_of_contents(
        &mut resources,
        &changesets,
        None,
        &coverage,
    ));
    footer.push_str(&contents::changeset_list(
        &mut resources,
        &contents::ListSource::Diff { id: diff.id },
        None,
        &changesets,
        &mut None,
        viewer.is_anonymous(),
    ));
    let title = format!("Diff {}", diff.id);
    let header = Header::new(title.clone()).render(&mut resources);
    let body = crate::phui::views::two_column_footer(&mut resources, &header, &footer);
    let page = page::Page {
        title: "Diff View".to_owned(),
        application: &DIFFERENTIAL,
        crumb_actions: Vec::new(),
        crumbs: vec![
            Crumb {
                name: DIFFERENTIAL.name.to_owned(),
                href: Some("/differential/".to_owned()),
                icon: Some(DIFFERENTIAL.icon.to_owned()),
            },
            Crumb {
                name: title,
                href: None,
                icon: None,
            },
        ],
        crumbs_border: true,
        nav: None,
        application_menu,
        classes: Vec::new(),
    };
    let html = chrome.render(&mut resources, state.config(), &page, &body, headers)?;
    Ok(page::html_response(
        state.config(),
        headers,
        state.now(),
        html,
    ))
}

/// The `after` cursor of the list; other parameters are a query PHP
/// builds.
fn cursor(query: Option<&str>) -> Result<Option<i64>, PageError> {
    crate::herald::cursor(query)
}

/// `PhabricatorDataNotAttachedException`'s message for a diff's revision.
const NOT_ATTACHED: &str = "Attempting to access attached data on DifferentialDiff \
    (via getRevision()), but the data is not actually attached. Before accessing \
    attachable data on an object, you must load and attach it.\n\nData is normally \
    attached by calling the corresponding needX() method on the Query class when the \
    object is loaded. You can also call the corresponding attachX() method explicitly.";

/// `DifferentialChangesetListController` in the Phabricator style: the
/// "All Changesets" query of `DifferentialChangesetSearchEngine`, whose
/// URIs are the diff's (`/differential/diff/<id>/changesets/`), its
/// "Edit Query" Differential's, with the revision and the diff in the
/// crumbs, and its results a table of the changesets' icons, change types
/// and paths. More than a page of changesets is PHP's.
#[expect(
    clippy::too_many_lines,
    reason = "the engine of the diff, then its results, in PHP's order"
)]
async fn changeset_list_phabricator<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    (id, path): (&str, &str),
    query: Option<&str>,
) -> Result<Response, PageError> {
    use crate::phui::layout::Table;
    use crate::search_page;
    let id = parse_id(id)?;
    let diff = load_diff(state, viewer, id).await?;
    let base = format!("/differential/diff/{}/changesets/", diff.id);
    // PHP fails on the crumbs of a diff without a revision (its query
    // attaches no revision), then again building the exception's page:
    // the bare page of both, once the engine has checked the query.
    let revision = diff.revision_id.filter(|id| *id != 0);
    let Some(revision) = revision else {
        let key = path
            .strip_prefix(base.as_str())
            .and_then(|rest| rest.strip_prefix("query/"))
            .and_then(|rest| rest.strip_suffix('/'));
        let engine = search_page::Engine {
            class: "DifferentialChangesetSearchEngine",
            base: &base,
            application_uri: "/differential/",
            parent_crumbs: &[],
            application: &DIFFERENTIAL,
            builtins: &[("all", "All Changesets")],
            can_export: false,
            can_use_in_panel: false,
            menu_crumb_actions: false,
            application_crumb: None,
            more_navigation: &[],
        };
        engine.check(state, viewer, key, query).await?;
        let exception = ("PhabricatorDataNotAttachedException", NOT_ATTACHED);
        return Ok(crate::error_pages::standalone_aggregate_exception(
            state.config(),
            headers,
            state.now(),
            &[exception, exception],
        ));
    };
    let crumbs = [
        (format!("D{revision}"), format!("/D{revision}")),
        (
            format!("Diff {}", diff.id),
            format!("/differential/diff/{}/", diff.id),
        ),
    ];
    let crumbs: Vec<(&str, &str)> = crumbs
        .iter()
        .map(|(name, href)| (name.as_str(), href.as_str()))
        .collect();
    let engine = search_page::Engine {
        class: "DifferentialChangesetSearchEngine",
        base: &base,
        application_uri: "/differential/",
        parent_crumbs: &crumbs,
        application: &DIFFERENTIAL,
        builtins: &[("all", "All Changesets")],
        can_export: false,
        can_use_in_panel: false,
        menu_crumb_actions: false,
        application_crumb: None,
        more_navigation: &[],
    };
    let key = path
        .strip_prefix(base.as_str())
        .and_then(|rest| rest.strip_prefix("query/"))
        .and_then(|rest| rest.strip_suffix('/'));
    let (key, title) = engine.check(state, viewer, key, query).await?;
    let changesets = phab_diff::storage::load_changeset_list(state.database(), diff.id)
        .await
        .map_err(harbormaster::internal)?;
    if changesets.len() > PAGE_SIZE {
        return Err(PageError::Fallback("more than a page of changesets"));
    }
    let rows: Vec<(&'static str, &'static str, &'static str, i64, String)> = changesets
        .iter()
        .map(|changeset| {
            let (icon, color) = contents::path_icon(changeset);
            (
                icon,
                color,
                change_name(changeset.change_type),
                changeset.id,
                changeset.display_filename(),
            )
        })
        .collect();
    let frame = search_page::Frame::load(state, viewer, headers).await?;
    // `DifferentialController::buildApplicationMenu()`: the revisions'.
    let application_menu = crate::revision_list::application_menu(state, viewer).await?;
    let query = search_page::Query {
        key,
        title,
        controls: vec![
            Control::Select {
                label: "Order By".to_owned(),
                name: "order".to_owned(),
                value: Some("oldest".to_owned()),
                options: vec![
                    ("newest".to_owned(), "Creation (Newest First)".to_owned()),
                    ("oldest".to_owned(), "Creation (Oldest First)".to_owned()),
                ],
            },
            Control::Submit {
                value: "Search".to_owned(),
            },
        ],
        crumb_actions: Vec::new(),
        result_actions: Vec::new(),
        table: true,
        new_user: false,
        application_menu: Some(application_menu),
        pager: None,
        results: Box::new(move |resources: &mut Resources| {
            let rows = rows
                .iter()
                .map(|(icon, color, change, id, filename)| {
                    vec![
                        Some(
                            crate::phui::views::Icon::new(format!("{icon} {color}"))
                                .render(resources),
                        ),
                        Some((*change).to_owned()),
                        Some(phutil_tag(
                            "a",
                            &Attrs::new()
                                .with("href", format!("/differential/changeset/?ref={id}")),
                            Some(&crate::diff_html::escape(filename)),
                        )),
                    ]
                })
                .collect();
            Table {
                headers: vec![String::new(), "Change".to_owned(), "Path".to_owned()],
                column_classes: vec!["", "", "pri wide"],
                rows,
                zebra: true,
                ..Table::default()
            }
            .render(resources)
        }),
    };
    search_page::render(
        state,
        viewer,
        headers,
        path,
        &engine,
        &frame,
        Resources::new(0),
        query,
    )
}

async fn changeset_list<S: WebState>(
    state: &S,
    viewer: &WebUser,
    id: &str,
    uri: &Uri,
    query: Option<&str>,
) -> Result<Response, PageError> {
    viewer
        .require_application(state, application::DIFFERENTIAL)
        .await?;
    let id = parse_id(id)?;
    let diff = load_diff(state, viewer, id).await?;
    let after = cursor(query)?;
    let mut changesets: Vec<Changeset> =
        phab_diff::storage::load_changeset_list(state.database(), diff.id)
            .await
            .map_err(harbormaster::internal)?
            .into_iter()
            .filter(|changeset| after.is_none_or(|after| changeset.id > after))
            .collect();
    let next = (changesets.len() > PAGE_SIZE).then(|| changesets[PAGE_SIZE - 1].id);
    changesets.truncate(PAGE_SIZE);
    let files = changesets.iter().map(FileItem::new).collect();
    Ok(Page(ChangesetList {
        shell: Shell::for_user(
            state.config(),
            viewer,
            "Differential Changesets",
            current(uri),
        ),
        diff_id: diff.id,
        revision_id: diff.revision_id.filter(|id| *id != 0),
        files,
        next,
    })
    .into_response())
}

/// `GET /differential/diff/{id}/changesets/`: the default query, "All
/// Changesets".
pub(crate) async fn changesets<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    style: Style,
    Path(id): Path<String>,
    (uri, headers): (Uri, HeaderMap),
    RawQuery(query): RawQuery,
) -> Result<Response, PageError> {
    // A logged-out visitor (`shouldAllowPublic()`): the Phabricator style.
    if viewer.is_anonymous() && style != Style::Phabricator {
        viewer.require_logged_in()?;
    }
    if style == Style::Phabricator {
        return crate::error_pages::shown_to_visitors(
            changeset_list_phabricator(
                state.as_ref(),
                &viewer,
                &headers,
                (&id, uri.path()),
                query.as_deref(),
            )
            .await,
        );
    }
    changeset_list(state.as_ref(), &viewer, &id, &uri, query.as_deref()).await
}

/// `GET /differential/diff/{id}/changesets/query/{key}/`: the builtin
/// query; saved queries are PHP's.
pub(crate) async fn changeset_query<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    style: Style,
    Path((id, key)): Path<(String, String)>,
    (uri, headers): (Uri, HeaderMap),
    RawQuery(query): RawQuery,
) -> Result<Response, PageError> {
    if style == Style::Phabricator
        && !viewer.is_anonymous()
        && matches!(key.as_str(), "advanced" | "edit")
    {
        return changeset_query_pages(
            state.as_ref(),
            &viewer,
            &headers,
            (&id, &key, uri.path()),
            query.as_deref(),
        )
        .await;
    }
    if key != "all" {
        return Err(PageError::Fallback("saved changeset queries"));
    }
    if viewer.is_anonymous() && style != Style::Phabricator {
        viewer.require_logged_in()?;
    }
    if style == Style::Phabricator {
        return crate::error_pages::shown_to_visitors(
            changeset_list_phabricator(
                state.as_ref(),
                &viewer,
                &headers,
                (&id, uri.path()),
                query.as_deref(),
            )
            .await,
        );
    }
    changeset_list(state.as_ref(), &viewer, &id, &uri, query.as_deref()).await
}

/// A user's `query/advanced/` and `query/edit/` of a diff's changesets
/// (`wip/differential-tail-9`): the empty query's form PHP saves, then
/// the "Saved Queries" page, as the other engines draw them
/// ([`crate::diffusion::search::empty_advanced()`],
/// [`crate::search_page::manage_page()`]), under the revision's and the
/// diff's crumbs, the revisions' queries as the application menu. A diff
/// without a revision (whose crumbs PHP fails on) and other queries are
/// PHP's.
async fn changeset_query_pages<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    (id, key, path): (&str, &str, &str),
    query: Option<&str>,
) -> Result<Response, PageError> {
    let id = parse_id(id)?;
    let diff = load_diff(state, viewer, id).await?;
    let Some(revision) = diff.revision_id.filter(|id| *id != 0) else {
        return Err(PageError::Fallback(
            "saved changeset queries of a diff without revision",
        ));
    };
    let base = format!("/differential/diff/{}/changesets/", diff.id);
    let crumbs = [
        (format!("D{revision}"), format!("/D{revision}")),
        (
            format!("Diff {}", diff.id),
            format!("/differential/diff/{}/", diff.id),
        ),
    ];
    let crumbs: Vec<(&str, &str)> = crumbs
        .iter()
        .map(|(name, href)| (name.as_str(), href.as_str()))
        .collect();
    let engine = crate::search_page::Engine {
        class: "DifferentialChangesetSearchEngine",
        base: &base,
        application_uri: "/differential/",
        parent_crumbs: &crumbs,
        application: &DIFFERENTIAL,
        builtins: &[("all", "All Changesets")],
        can_export: false,
        can_use_in_panel: false,
        menu_crumb_actions: false,
        application_crumb: None,
        more_navigation: &[],
    };
    if key == "edit" {
        return crate::search_page::manage_page(
            state,
            viewer,
            headers,
            &engine,
            (query, Vec::new()),
        )
        .await;
    }
    // `buildSavedQueryFromRequest()` without parameters: the diffs' PHIDs,
    // the IDs and PHIDs, the order.
    let mut empty = serde_json::Map::new();
    for name in ["diffPHIDs", "ids", "phids"] {
        empty.insert(name.to_owned(), serde_json::json!([]));
    }
    empty.insert("order".to_owned(), serde_json::Value::Null);
    let controls = vec![
        Control::Select {
            label: "Order By".to_owned(),
            name: "order".to_owned(),
            value: None,
            options: vec![
                ("newest".to_owned(), "Creation (Newest First)".to_owned()),
                ("oldest".to_owned(), "Creation (Oldest First)".to_owned()),
            ],
        },
        Control::Submit {
            value: "Search".to_owned(),
        },
    ];
    crate::diffusion::search::empty_advanced(
        state,
        viewer,
        (headers, path, query),
        &engine,
        crate::diffusion::search::Advanced {
            empty,
            controls,
            builtin_controls: None,
            crumb_actions: Vec::new(),
            navigation: Vec::new(),
        },
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn revision_ids_are_cast_as_php() {
        for (value, cast) in [
            ("", Some(0)),
            ("12", Some(12)),
            ("1x", Some(1)),
            ("007 ", Some(7)),
            ("x1", Some(0)),
            ("1e3", None),
            ("1.5", None),
            (" 1", None),
            ("-1", None),
            ("1234567890123456789", None),
        ] {
            assert_eq!(int_of_leading_digits(value), cast, "{value}");
        }
    }

    #[test]
    fn change_types_are_named_like_php() {
        assert_eq!(change_name(ChangeType::from_value(2)), "Modified");
        assert_eq!(change_name(ChangeType::from_value(10)), "Contents Modified");
        assert_eq!(change_name(ChangeType::from_value(77)), "Unknown");
    }

    #[test]
    fn revision_names_are_truncated() {
        assert_eq!(truncate("abc", 3), "abc");
        assert_eq!(truncate("abcd", 3), "ab…");
    }

    #[test]
    fn the_selected_revision_is_read() {
        assert_eq!(selected_revision(Some("revisionID=12")), Some(12));
        assert_eq!(selected_revision(Some("revisionID=0")), None);
        assert_eq!(selected_revision(None), None);
    }
}
