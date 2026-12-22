//! The small read-only pages of a revision: why a commit closed it
//! (`/differential/revision/closedetails/<phid>/`,
//! `DifferentialRevisionCloseDetailsController`), the list of its inline
//! comments (`/differential/revision/inlines/<id>/`,
//! `DifferentialRevisionInlinesController`) and its affected path index
//! (`/differential/revision/paths/<id>/`,
//! `DifferentialRevisionAffectedPathsController`).
//!
//! PHP's revision page opens the close explanation as a dialog (an Ajax
//! request), which stays with PHP, as do transactions of objects other
//! than revisions and match data Rust doesn't read as PHP would.
//!
//! The affected path index renders in the Phabricator style too, as PHP
//! draws it (its table in a box, under the revision's crumbs); query
//! strings go to PHP.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::{IntoResponse, Response};
use phab_app_differential::storage::{self, Revision};
use phab_app_differential::{diff_search, repository};
use phab_core::{Phid, php};
use phab_policy::application;
use serde_json::Value;

use crate::error::PageError;
use crate::harbormaster::{self, Scope};
use crate::login::request::LoginRequest;
use crate::page_handles::PageHandles;
use crate::phui::layout::Table;
use crate::phui::page::{self, Chrome, DIFFERENTIAL};
use crate::phui::views::{Button, Crumb, Header, Icon, ObjectBox};
use crate::phui::{Resources, phutil_tag};
use crate::response::Page;
use crate::shell::Shell;
use crate::state::WebState;
use crate::style::Style;
use crate::viewer::WebUser;
use crate::{diff_html, transactions};

/// `ArcanistDifferentialRevisionHash`: the hash types a commit and a diff
/// may share.
const HASH_GIT_TREE: &str = "gttr";
const HASH_GIT_COMMIT: &str = "gtcm";
const HASH_MERCURIAL_COMMIT: &str = "hgcm";

/// The current path and query of the request, for the shell.
fn current(uri: &Uri) -> &str {
    uri.path_and_query().map_or("/", |path| path.as_str())
}

/// A value as `pht()` prints it with `%s`; `None` for values Rust doesn't
/// print as PHP would.
fn php_text(value: Option<&Value>) -> Option<String> {
    match value {
        None | Some(Value::Null | Value::Bool(false)) => Some(String::new()),
        Some(Value::Bool(true)) => Some("1".to_owned()),
        Some(Value::String(text)) => Some(text.clone()),
        Some(Value::Number(number)) if number.is_i64() || number.is_u64() => {
            Some(number.to_string())
        }
        Some(_) => None,
    }
}

/// `getRevisionMatchExplanation()`: the paragraph of the dialog, as HTML,
/// with `link` the link to the revision. `None` for match data Rust
/// doesn't read as PHP would.
fn match_explanation(data: Option<&Value>, link: &str) -> Option<String> {
    let data = match data {
        None => return Some(no_match_data()),
        Some(value) if !php::is_truthy(value) => return Some(no_match_data()),
        Some(Value::Object(data)) => data,
        Some(_) => return None,
    };
    let text = |key: &str| php_text(data.get(key)).map(|text| diff_html::escape(&text));
    let raw = |key: &str| php_text(data.get(key));
    if data.get("usedURI").is_some_and(php::is_truthy) {
        return Some(format!(
            "We found a \"Differential Revision\" field with value \"{}\" in the commit message, \
             and the domain on the URI matches this install, so we linked this commit to {link}.",
            text("foundURI")?,
        ));
    }
    // `phutil_implode_html()` escapes the sentences which are text; the
    // one with the revision's link is HTML, whose values `pht()` escaped.
    let mut why = Vec::new();
    if data.get("foundURI").is_some_and(php::is_truthy) {
        why.push(diff_html::escape(&format!(
            "We found a \"Differential Revision\" field with value \"{}\" in the commit message, \
             but the domain on this URI did not match the configured domain for this install, \
             \"{}\", so we ignored it under the assumption that it refers to some third-party \
             revision.",
            raw("foundURI")?,
            raw("validDomain")?,
        )));
    } else {
        why.push(diff_html::escape(
            "We didn't find a \"Differential Revision\" field in the commit message.",
        ));
    }
    // `switch` compares loosely: only strings and null compare as Rust does.
    let hash_type = match data.get("matchHashType") {
        None | Some(Value::Null) => None,
        Some(Value::String(kind)) => match kind.as_str() {
            HASH_GIT_TREE => Some("tree"),
            HASH_GIT_COMMIT | HASH_MERCURIAL_COMMIT => Some("commit"),
            _ => None,
        },
        Some(_) => return None,
    };
    if let Some(hash_type) = hash_type {
        why.push(format!(
            "This commit and the active diff of {link} had the same {hash_type} hash ({}) so we \
             linked this commit to {link}.",
            text("matchHashValue")?,
        ));
    }
    Some(why.join("\n"))
}

fn no_match_data() -> String {
    "This commit was made before this feature was built and thus this information is \
     unavailable."
        .to_owned()
}

/// The dialog of [`close_details()`] (an `AphrontDialogView` without a
/// submit URI), to a workflow request.
async fn close_details_dialog<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
    phid: &str,
) -> Result<Response, PageError> {
    let (transaction, revision) = transactions::load_in(state, viewer, phid, || {
        crate::error_pages::Controller::new(&page::DIFFERENTIAL_DIALOG, "/differential/")
    })
    .await?;
    let revision_uri = format!("/D{}", revision.id);
    let link = format!("<a href=\"{revision_uri}\">D{}</a>", revision.id);
    let explanation_html =
        match_explanation(transaction.metadata_value("revisionMatchData"), &link)
            .ok_or(PageError::Fallback("unusual revision match data"))?;
    let dialog = crate::phui::views::Dialog {
        title: "Commit Close Explanation".to_owned(),
        paragraphs: vec![explanation_html],
        cancel_uri: revision_uri,
        cancel_text: "Cancel".to_owned(),
        ..crate::phui::views::Dialog::default()
    };
    crate::workflow::dialog(state, viewer, request, &dialog).await
}

#[derive(Template)]
#[template(path = "revision_close_details.html")]
pub(crate) struct CloseDetailsPage {
    shell: Shell,
    explanation_html: String,
    revision_uri: String,
}

/// `GET /differential/revision/closedetails/<phid>/`: the explanation of
/// why a commit closed the revision, as a page; and the workflow request
/// of PHP's timeline link, answered with the dialog alone.
pub(crate) async fn close_details<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    style: Style,
    Path(phid): Path<String>,
    (method, uri, headers): (Method, Uri, HeaderMap),
    body: Bytes,
) -> Result<Response, PageError> {
    if let Some(request) =
        transactions::workflow_request(method.clone(), uri.clone(), headers.clone(), &body)
    {
        return close_details_dialog(state.as_ref(), &viewer, &request, &phid)
            .await
            .map_err(|error| transactions::in_workflow(&request, error));
    }
    if method != Method::GET {
        return Err(PageError::Fallback("posts which aren't workflow requests"));
    }
    let query = uri.query().map(str::to_owned);
    if style == Style::Phabricator {
        if let Some(reason) = page::unsupported_request(query.as_deref()) {
            return Err(PageError::Fallback(reason));
        }
        if query.as_deref().is_some_and(|query| !query.is_empty()) {
            return Err(PageError::Fallback("query parameters"));
        }
    }
    let (transaction, revision) = transactions::load_in(state.as_ref(), &viewer, &phid, || {
        crate::error_pages::Controller::new(&page::DIFFERENTIAL_DIALOG, "/differential/")
    })
    .await?;
    let revision_uri = format!("/D{}", revision.id);
    if style == Style::Phabricator {
        // `phutil_tag('a', ...)` of the handle's name, without the closed
        // object's class.
        let link = format!("<a href=\"{revision_uri}\">D{}</a>", revision.id);
        let explanation_html =
            match_explanation(transaction.metadata_value("revisionMatchData"), &link)
                .ok_or(PageError::Fallback("unusual revision match data"))?;
        let dialog = crate::phui::views::Dialog {
            title: "Commit Close Explanation".to_owned(),
            paragraphs: vec![explanation_html],
            cancel_uri: revision_uri,
            cancel_text: "Cancel".to_owned(),
            ..crate::phui::views::Dialog::default()
        };
        let crumbs = vec![Crumb {
            name: DIFFERENTIAL.name.to_owned(),
            href: Some("/differential/".to_owned()),
            icon: Some(DIFFERENTIAL.icon.to_owned()),
        }];
        return crate::revision_edit_page::application_dialog_page(
            state.as_ref(),
            &viewer,
            &headers,
            &dialog,
            (&page::DIFFERENTIAL_DIALOG, crumbs),
        )
        .await;
    }
    let link = harbormaster::link_html(
        &format!("D{}", revision.id),
        Some(&revision_uri),
        revision.is_closed(),
    );
    let explanation_html =
        match_explanation(transaction.metadata_value("revisionMatchData"), &link)
            .ok_or(PageError::Fallback("unusual revision match data"))?;
    Ok(Page(CloseDetailsPage {
        shell: Shell::for_user(
            state.config(),
            &viewer,
            "Commit Close Explanation",
            current(&uri),
        ),
        explanation_html,
        revision_uri,
    })
    .into_response())
}

/// The revision with this ID, if the viewer can see it: a policy
/// exception otherwise (`executeOne()`).
async fn visible_revision<S: WebState>(
    state: &S,
    viewer: &WebUser,
    id: i64,
) -> Result<Revision, PageError> {
    viewer
        .require_application(state, application::DIFFERENTIAL)
        .await?;
    let database = state.database();
    let revision = storage::load_revisions_by_id(database, &[id])
        .await?
        .pop()
        .ok_or(PageError::NotFound)?;
    crate::revision::visible_or_rejected(state, viewer, revision, || {
        crate::error_pages::Controller::new(
            &crate::phui::page::DIFFERENTIAL_DIALOG,
            "/differential/",
        )
    })
    .await
}

/// Appends the replies to `phid`, each followed by its own replies.
fn descend(
    replies: &mut HashMap<Phid, Vec<storage::RevisionInline>>,
    phid: &Phid,
    results: &mut Vec<storage::RevisionInline>,
) {
    for reply in replies.remove(phid).unwrap_or_default() {
        let child = reply.phid.clone();
        results.push(reply);
        descend(replies, &child, results);
    }
}

/// `PHUIDiffInlineThreader::reorderAndThreadCommments()`: each comment
/// followed by its replies, depth first; replies to comments not in the
/// list stay where they are, and cycles go last.
fn thread(inlines: Vec<storage::RevisionInline>) -> Vec<storage::RevisionInline> {
    let mut inlines = inlines;
    inlines.sort_by_key(|inline| inline.id);
    let known: HashSet<Phid> = inlines.iter().map(|inline| inline.phid.clone()).collect();
    let mut replies: HashMap<Phid, Vec<storage::RevisionInline>> = HashMap::new();
    let mut order: Vec<Phid> = Vec::new();
    let mut top = Vec::new();
    for inline in &inlines {
        order.push(inline.phid.clone());
    }
    for inline in inlines {
        match inline
            .reply_to
            .clone()
            .filter(|parent| known.contains(parent))
        {
            Some(parent) => replies.entry(parent).or_default().push(inline),
            None => top.push(inline),
        }
    }
    let mut results = Vec::new();
    for inline in top {
        let phid = inline.phid.clone();
        results.push(inline);
        descend(&mut replies, &phid, &mut results);
    }
    // The cycles, in the order of the comments they reply to.
    for phid in order {
        results.extend(replies.remove(&phid).unwrap_or_default());
    }
    results
}

/// A row of the inline comment list.
pub(crate) struct InlineRow {
    /// "Current", or the diff the comment is on.
    diff: Option<i64>,
    /// The icon and what it means.
    status: (&'static str, &'static str),
    author: Phid,
    author_html: String,
    is_reply: bool,
    uri: String,
    content: String,
    age: String,
}

#[derive(Template)]
#[template(path = "revision_inlines.html")]
pub(crate) struct InlinesPage {
    shell: Shell,
    revision_uri: String,
    monogram: String,
    title: String,
    rows: Vec<InlineRow>,
}

/// `renderInlineTable()`'s rows: the published inline comments of
/// `revision` the viewer can see, threaded, with the diff each is on, its
/// status and its author; authors which aren't users or projects go to
/// PHP. The modern page links the authors (`author_html`).
async fn inline_rows<S: WebState>(
    state: &S,
    viewer: &WebUser,
    revision: &Revision,
) -> Result<Vec<InlineRow>, PageError> {
    let database = state.database();
    let found = storage::load_revision_inlines(database, &revision.phid).await?;
    let subjects: Vec<_> = found.iter().map(storage::RevisionInline::subject).collect();
    let visible = storage::visible_subjects(
        database,
        state.config(),
        &viewer.user.viewer(),
        &subjects,
        state.now(),
    )
    .await
    .map_err(harbormaster::internal)?;
    let shown: Vec<_> = found
        .into_iter()
        .zip(visible)
        .filter_map(|(inline, visible)| visible.then_some(inline))
        .collect();
    let shown = thread(shown);

    let scope = Scope::new(state, viewer);
    let diffs = diff_search::revision_diffs(&scope.request(), revision.id)
        .await
        .map_err(harbormaster::method_error)?;
    let newest = diffs.iter().map(|diff| diff.id).max();
    let visible_diffs: HashSet<i64> = diffs.iter().map(|diff| diff.id).collect();
    let mut changeset_ids: Vec<i64> = shown.iter().map(|inline| inline.changeset_id).collect();
    changeset_ids.sort_unstable();
    changeset_ids.dedup();
    let changesets = storage::load_changeset_diff_ids(database, &changeset_ids).await?;
    let authors: Vec<Phid> = shown
        .iter()
        .map(|inline| inline.author_phid.clone())
        .collect();
    if !authors.iter().all(harbormaster::is_supported) {
        return Err(PageError::Fallback("a comment by an object not ported"));
    }
    let handles = harbormaster::load_handles(state, &scope, &authors).await?;

    let mut rows = Vec::with_capacity(shown.len());
    for inline in shown {
        // PHP fails on a changeset it can't load.
        let diff_id = changesets
            .get(&inline.changeset_id)
            .copied()
            .filter(|diff| visible_diffs.contains(diff))
            .ok_or(PageError::Fallback(
                "an inline comment on a changeset the viewer can't load",
            ))?;
        let status = if inline.fixed_state.as_deref() == Some("done") {
            ("fa-check green", "Done")
        } else if inline.reply_to.is_some()
            && Some(&inline.author_phid) == revision.author_phid.as_ref()
        {
            ("fa-commenting-o blue", "Replied to by the author")
        } else {
            ("fa-circle-o grey", "Not done")
        };
        rows.push(InlineRow {
            diff: (Some(diff_id) != newest).then_some(diff_id),
            status,
            author_html: harbormaster::handle(&handles, &inline.author_phid).link_html(),
            author: inline.author_phid,
            is_reply: inline.reply_to.is_some(),
            uri: format!("/D{}#inline-{}", revision.id, inline.id),
            content: inline.content,
            age: crate::system::relative_time(state.now() - inline.date_modified),
        });
    }
    Ok(rows)
}

/// `GET /differential/revision/inlines/<id>/`.
pub(crate) async fn inlines<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    Path(id): Path<i64>,
    uri: Uri,
    style: Style,
    headers: HeaderMap,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    // A logged-out visitor (`shouldAllowPublic()`): the Phabricator style.
    if style == Style::Phabricator {
        return inlines_page(state, &viewer, id, &headers, uri.query()).await;
    }
    viewer.require_logged_in()?;
    let revision = visible_revision(state, &viewer, id).await?;
    let rows = inline_rows(state, &viewer, &revision).await?;
    let monogram = format!("D{}", revision.id);
    Ok(Page(InlinesPage {
        shell: Shell::for_user(
            state.config(),
            &viewer,
            &format!("{monogram} {} \u{b7} Inlines", revision.title),
            current(&uri),
        ),
        revision_uri: format!("/D{}", revision.id),
        monogram,
        title: revision.title,
        rows,
    })
    .into_response())
}

/// `DifferentialRevisionInlinesController` in the Phabricator style: the
/// header with "Back to Revision", and the comments in a table.
async fn inlines_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    id: i64,
    headers: &HeaderMap,
    query: Option<&str>,
) -> Result<Response, PageError> {
    if query.is_some_and(|query| !query.is_empty()) {
        return Err(PageError::Fallback("query parameters"));
    }
    let revision = visible_revision(state, viewer, id).await?;
    let rows = inline_rows(state, viewer, &revision).await?;
    let authors: Vec<Phid> = rows.iter().map(|row| row.author.clone()).collect();
    let handles = PageHandles::load(state, viewer, &authors).await?;
    let chrome = Chrome::load(state, viewer, headers).await?;
    let application_menu = crate::revision_list::application_menu(state, viewer).await?;

    let mut resources = Resources::new(0);
    // The loop renders the authors' links and, through
    // `renderSingleDisplayLine()`, the reply icons; the table the rest.
    let mut cells = Vec::with_capacity(rows.len());
    for row in &rows {
        let reviewer = handles.link(&mut resources, &row.author, false)?;
        let mut comment = phutil_tag(
            "a",
            &crate::phui::Attrs::new().with("href", row.uri.as_str()),
            Some(&diff_html::escape(&row.content)),
        );
        if row.is_reply {
            let reply = Icon::new("fa-reply mmr darkgrey").render(&mut resources);
            comment = format!("{reply}{comment}");
        }
        let comment = format!(
            "<div class=\"single-display-line-bounds\"><span \
             class=\"single-display-line-content\">{comment}</span>\u{a0}</div>"
        );
        cells.push((reviewer, comment));
    }
    let mut table_rows = Vec::with_capacity(rows.len());
    for (row, (reviewer, comment)) in rows.iter().zip(cells) {
        let diff = match row.diff {
            None => "<strong>Current</strong>".to_owned(),
            Some(diff) => format!("Diff {diff}"),
        };
        let status = Icon::new(row.status.0).class("mmr").render(&mut resources);
        table_rows.push(vec![
            Some(diff),
            Some(status),
            Some(reviewer),
            Some(comment),
            Some(diff_html::escape(&row.age)),
        ]);
    }
    let table = Table {
        headers: ["Diff", "Status", "Reviewer", "Comment", "Created"]
            .map(str::to_owned)
            .to_vec(),
        column_classes: vec!["", "", "", "wide", "right"],
        rows: table_rows,
        zebra: true,
        ..Table::default()
    };
    // `PHUITwoColumnView` renders its footer, then its header.
    let mut table_box = ObjectBox::new();
    table_box.header_text = Some("Inline Comments".to_owned());
    table_box.background = Some("phui-box-blue-property".to_owned());
    table_box.collapsed = true;
    table_box.children = Box::new(move |resources: &mut Resources| table.render(resources));
    let footer = table_box.render(&mut resources);
    let header = Header {
        icon: Some("fa-cog".to_owned()),
        action_links: vec![Button {
            text: Some("Back to Revision".to_owned()),
            icon: Some(Icon::new("fa-chevron-left")),
            ..Button::link(format!("/D{}", revision.id))
        }],
        ..Header::new(revision.title.clone())
    }
    .render(&mut resources);
    let body = crate::phui::views::two_column_footer(&mut resources, &header, &footer);
    let monogram = format!("D{}", revision.id);
    let page = page::Page {
        title: format!("{monogram} {} \u{b7} Inlines", revision.title),
        application: &DIFFERENTIAL,
        crumb_actions: Vec::new(),
        crumbs: revision_crumbs(&monogram, "Inline Comments"),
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

/// A row of the affected path index.
pub(crate) struct PathRow {
    repository_id: Option<i64>,
    repository_html: Option<String>,
    path_id: i64,
    path: Option<String>,
}

#[derive(Template)]
#[template(path = "revision_paths.html")]
pub(crate) struct PathsPage {
    shell: Shell,
    revision_uri: String,
    monogram: String,
    rows: Vec<PathRow>,
}

/// `GET /differential/revision/paths/<id>/`.
pub(crate) async fn paths<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path(id): Path<i64>,
    uri: Uri,
    style: Style,
    headers: HeaderMap,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    if style == Style::Phabricator {
        return paths_page(state, &viewer, id, &headers, uri.query()).await;
    }
    let revision = visible_revision(state, &viewer, id).await?;
    let database = state.database();
    let affected = storage::load_affected_paths(database, revision.id).await?;
    let mut repository_ids: Vec<i64> = affected.iter().filter_map(|(id, _)| *id).collect();
    repository_ids.sort_unstable();
    repository_ids.dedup();
    let repositories = repository::visible(
        database,
        state.config(),
        &viewer.user.viewer(),
        repository::load_by_ids(database, &repository_ids).await?,
        state.now(),
    )
    .await
    .map_err(harbormaster::internal)?;
    let scope = Scope::new(state, &viewer);
    let phids: Vec<Phid> = repositories
        .iter()
        .map(|repository| repository.phid.clone())
        .collect();
    let handles = harbormaster::load_handles(state, &scope, &phids).await?;
    let repositories: HashMap<i64, Phid> = repositories
        .into_iter()
        .map(|repository| (repository.id, repository.phid))
        .collect();
    let mut path_ids: Vec<i64> = affected.iter().map(|(_, path)| *path).collect();
    path_ids.sort_unstable();
    path_ids.dedup();
    let names = storage::load_path_names(database, &path_ids).await?;
    let mut rows: Vec<PathRow> = affected
        .into_iter()
        .map(|(repository_id, path_id)| PathRow {
            repository_id,
            repository_html: repository_id
                .and_then(|id| repositories.get(&id))
                .map(|phid| harbormaster::handle(&handles, phid).link_html()),
            path_id,
            path: names.get(&path_id).cloned(),
        })
        .collect();
    // isort() by the path; paths begin with "/", so none compares as a
    // number.
    rows.sort_by(|a, b| {
        a.path
            .as_deref()
            .unwrap_or("")
            .cmp(b.path.as_deref().unwrap_or(""))
    });
    let monogram = format!("D{}", revision.id);
    Ok(Page(PathsPage {
        shell: Shell::for_user(
            state.config(),
            &viewer,
            &format!("{monogram} · Affected Path Index"),
            current(&uri),
        ),
        revision_uri: format!("/D{}", revision.id),
        monogram,
        rows,
    })
    .into_response())
}

/// `buildApplicationCrumbs()` of `DifferentialController`, the revision
/// and the page.
fn revision_crumbs(monogram: &str, page: &str) -> Vec<Crumb> {
    vec![
        Crumb {
            name: DIFFERENTIAL.name.to_owned(),
            href: Some("/differential/".to_owned()),
            icon: Some(DIFFERENTIAL.icon.to_owned()),
        },
        Crumb {
            name: monogram.to_owned(),
            href: Some(format!("/{monogram}")),
            icon: None,
        },
        Crumb {
            name: page.to_owned(),
            href: None,
            icon: None,
        },
    ]
}

/// `DifferentialRevisionAffectedPathsController` in the Phabricator style:
/// the repository, path IDs and names of the index, by path, in a box.
async fn paths_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    id: i64,
    headers: &HeaderMap,
    query: Option<&str>,
) -> Result<Response, PageError> {
    if query.is_some_and(|query| !query.is_empty()) {
        return Err(PageError::Fallback("query parameters"));
    }
    let revision = visible_revision(state, viewer, id).await?;
    let database = state.database();
    let affected = storage::load_affected_paths(database, revision.id).await?;
    let mut repository_ids: Vec<i64> = affected.iter().filter_map(|(id, _)| *id).collect();
    repository_ids.sort_unstable();
    repository_ids.dedup();
    // `PhabricatorRepositoryQuery`: the repositories the viewer can see.
    let repositories: HashMap<i64, Phid> = repository::visible(
        database,
        state.config(),
        &viewer.user.viewer(),
        repository::load_by_ids(database, &repository_ids).await?,
        state.now(),
    )
    .await
    .map_err(harbormaster::internal)?
    .into_iter()
    .map(|repository| (repository.id, repository.phid))
    .collect();
    let phids: Vec<Phid> = repositories.values().cloned().collect();
    let handles = PageHandles::load(state, viewer, &phids).await?;
    let mut path_ids: Vec<i64> = affected.iter().map(|(_, path)| *path).collect();
    path_ids.sort_unstable();
    path_ids.dedup();
    let names = storage::load_path_names(database, &path_ids).await?;
    let chrome = Chrome::load(state, viewer, headers).await?;
    let application_menu = crate::revision_list::application_menu(state, viewer).await?;

    let mut resources = Resources::new(0);
    let mut rows = Vec::with_capacity(affected.len());
    for (repository_id, path_id) in affected {
        // `renderLink()` of the repository's handle.
        let repository = match repository_id.and_then(|id| repositories.get(&id)) {
            Some(phid) => Some(handles.link(&mut resources, phid, false)?),
            None => None,
        };
        let path = names.get(&path_id).cloned();
        rows.push((
            path.clone().unwrap_or_default(),
            vec![
                repository_id.map(|id| id.to_string()),
                repository,
                Some(path_id.to_string()),
                path.map(|path| diff_html::escape(&path)),
            ],
        ));
    }
    // `isort()` by the path: paths begin with "/", so none compares as a
    // number.
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    let table = Table {
        headers: ["Repository ID", "Repository", "Path ID", "Path"]
            .map(str::to_owned)
            .to_vec(),
        column_classes: vec!["", "", "", "wide"],
        rows: rows.into_iter().map(|(_, row)| row).collect(),
        no_data: Some("This revision has no indexed affected paths.".to_owned()),
        zebra: true,
        ..Table::default()
    }
    .render(&mut resources);
    let mut table_box = ObjectBox::new();
    table_box.header_text = Some("Affected Path Index".to_owned());
    table_box.collapsed = true;
    table_box.children = Box::new(move |_: &mut Resources| table);
    let monogram = format!("D{}", revision.id);
    let crumbs = revision_crumbs(&monogram, "Affected Path Index");
    let body = table_box.render(&mut resources);
    let page = page::Page {
        title: format!("{monogram} \u{b7} Affected Path Index"),
        application: &DIFFERENTIAL,
        crumb_actions: Vec::new(),
        crumbs,
        crumbs_border: false,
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

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const LINK: &str = "<a href=\"/D1\">D1</a>";

    #[test]
    fn explains_matches_like_php() {
        assert_eq!(
            match_explanation(None, LINK).unwrap(),
            "This commit was made before this feature was built and thus this information is \
             unavailable."
        );
        assert_eq!(
            match_explanation(Some(&json!([])), LINK).unwrap(),
            match_explanation(None, LINK).unwrap()
        );
        assert_eq!(
            match_explanation(
                Some(&json!({"usedURI": true, "foundURI": "https://x/D1<"})),
                LINK
            )
            .unwrap(),
            "We found a \"Differential Revision\" field with value \"https://x/D1&lt;\" in the \
             commit message, and the domain on the URI matches this install, so we linked this \
             commit to <a href=\"/D1\">D1</a>."
        );
        let hashed = match_explanation(
            Some(&json!({
                "usedURI": false, "foundURI": null, "matchHashType": "gttr",
                "matchHashValue": "abc",
            })),
            LINK,
        )
        .unwrap();
        // The sentence which is text is escaped, the one with the link is
        // HTML.
        assert_eq!(
            hashed,
            "We didn&#039;t find a &quot;Differential Revision&quot; field in the commit \
             message.\nThis commit and the active diff of <a href=\"/D1\">D1</a> had the same \
             tree hash (abc) so we linked this commit to <a href=\"/D1\">D1</a>."
        );
        assert_eq!(
            match_explanation(
                Some(&json!({"usedURI": false, "foundURI": "https://x/<", "validDomain": "y"})),
                LINK
            )
            .unwrap(),
            "We found a &quot;Differential Revision&quot; field with value \
             &quot;https://x/&lt;&quot; in the commit message, but the domain on this URI did not \
             match the configured domain for this install, &quot;y&quot;, so we ignored it under \
             the assumption that it refers to some third-party revision."
        );
        assert!(match_explanation(Some(&json!({"matchHashType": true})), LINK).is_none());
        assert!(match_explanation(Some(&json!("x")), LINK).is_none());
    }

    fn inline(id: i64, reply_to: Option<&str>) -> storage::RevisionInline {
        storage::RevisionInline {
            id,
            phid: Phid::new(format!("PHID-XCMT-{id}")),
            author_phid: Phid::new("PHID-USER-a"),
            view_policy: "users".to_owned(),
            edit_policy: "users".to_owned(),
            content: String::new(),
            changeset_id: 1,
            fixed_state: None,
            reply_to: reply_to.map(Phid::new),
            date_modified: 0,
        }
    }

    #[test]
    fn threads_like_php() {
        let threaded = thread(vec![
            inline(4, Some("PHID-XCMT-1")),
            inline(1, None),
            inline(2, None),
            inline(3, Some("PHID-XCMT-2")),
            inline(5, Some("PHID-XCMT-4")),
            inline(6, Some("PHID-XCMT-gone")),
            inline(7, Some("PHID-XCMT-8")),
            inline(8, Some("PHID-XCMT-7")),
        ]);
        let ids: Vec<i64> = threaded.iter().map(|inline| inline.id).collect();
        assert_eq!(ids, [1, 4, 5, 2, 3, 6, 8, 7]);
    }
}
