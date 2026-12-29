//! `/differential/changeset/` (`DifferentialChangesetViewController`): a
//! changeset shown alone (`?ref=<id>`), and the Ajax requests of PHP's
//! revision and diff pages, which load each changeset and its "show more"
//! context there ([`crate::changeset_ajax`]).
//!
//! The modern page is Rust's, with the changeset's published inline
//! comments. In the Phabricator style the page is PHP's
//! (`DifferentialChangesetListView` with the parser), around the
//! rendering of the Ajax answer: what the Ajax answer leaves to PHP goes
//! to PHP there too.
//! The Ajax answers of comparisons between two changesets
//! (`?ref=<id>/<vs>`), which PHP never caches, are computed as PHP does
//! (`newComparisonChangeset()`, the parser's `process()` with Pygments,
//! `diffOriginals()`; [`crate::changeset_parse`]), and so are those of
//! changesets PHP has no parse cache of. Both show the inline comments
//! the viewer sees on their sides ([`crate::changeset_inlines`]), and so
//! does the standalone page, in the renderer the viewer picked.
//! The Ajax requests which change the viewer's view state of a changeset
//! (`?renderer=`, `?highlight=`, whose language skips PHP's cache,
//! `?hidden=`, with `?discard=` when the changeset is hidden or shown) save it as `PhabricatorChangesetViewStateEngine`
//! does (the `differential_viewstate` row of the revision or the diff),
//! once the answer is ready, then answer with the new state, or with
//! nothing for `discard`. A comparison's state is its comparison
//! changeset's (the right side's path, without diff or changeset IDs: the
//! `*` entry), in the view state of the left side's revision or diff, and
//! a language picked for it highlights the comparison.
//! The standalone page saves the view state changes of its parameters on
//! a `GET`, as `newViewStateFromRequest()` does, and ignores those the
//! controller doesn't read (`whitespace`, `large`). Left to PHP (`421`):
//! ranges of the standalone page (`?range=`), notebooks with a language
//! the viewer picked, the Jupyter engine. The raw files
//! (`?view=old|new`) are stored and redirected to as PHP does
//! ([`crate::raw_file`]); a binary file's view goes to its file page, as
//! PHP's does.

use std::collections::BTreeSet;
use std::sync::Arc;

use askama::Template;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use phab_app_differential::diff_search::VisibleDiff;
use phab_app_differential::storage::{self, Revision};
use phab_core::Phid;
use phab_diff::{ChangeType, Changeset, FileType};
use phab_policy::application;
use serde_json::{Map, Value};

use crate::changeset_ajax::{self, ParseCache, Rendering};
use crate::changeset_inlines;
use crate::error::PageError;
use crate::harbormaster::internal;
use crate::login::request::LoginRequest;
use crate::response::Page;
use crate::shell::Shell;
use crate::state::WebState;
use crate::viewer::WebUser;

#[derive(Template)]
#[template(path = "changeset.html")]
pub(crate) struct ChangesetPage {
    shell: Shell,
    revision_id: Option<i64>,
    diff_id: i64,
    path: String,
    changeset: String,
}

/// `ref`: a changeset ID, or `<id>/<vs>`, where `vs` is the changeset
/// compared with (`-1`: its own old file; `0`: none).
fn parse_reference(reference: &str) -> Result<(i64, i64), PageError> {
    let parts: Vec<&str> = reference.split('/').collect();
    let (id, vs) = match parts.as_slice() {
        [id, vs] => (*id, *vs),
        [id, ..] => (*id, "0"),
        [] => ("", "0"),
    };
    let number = |text: &str| -> Result<i64, PageError> {
        let digits = text.strip_prefix('-').unwrap_or(text);
        if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(PageError::Fallback("unusual changeset references"));
        }
        text.parse()
            .map_err(|_| PageError::Fallback("unusual changeset references"))
    };
    let (id, vs) = (number(id)?, number(vs)?);
    if id < 0 || vs < -1 {
        return Err(PageError::Fallback("unusual changeset references"));
    }
    Ok((id, vs))
}

/// The changeset `id` and its diff, if the viewer sees the diff
/// (`DifferentialChangesetQuery` filters the others out).
async fn load<S: WebState>(
    state: &S,
    viewer: &WebUser,
    id: i64,
) -> Result<(Changeset, VisibleDiff), PageError> {
    let changeset = phab_diff::storage::load_changesets_by_id(state.database(), &[id])
        .await
        .map_err(|error| match error {
            phab_diff::storage::StorageError::Database(error) => internal(error),
            _ => PageError::Fallback("hunks Rust can't read"),
        })?
        .pop()
        .ok_or(PageError::NotFound)?;
    let diff = match crate::diff_page::load_diff(state, viewer, changeset.diff_id).await {
        Ok(diff) => diff,
        // The changeset query drops the changesets of hidden diffs.
        Err(PageError::PolicyDenied | PageError::Rejected(_)) => return Err(PageError::NotFound),
        Err(error) => return Err(error),
    };
    Ok((changeset, diff))
}

/// The changeset again, its hunks read in the character encoding the
/// viewer forced (`DifferentialHunk::forceEncoding()`).
async fn reload_as<S: WebState>(
    state: &S,
    changeset: &Changeset,
    encoding: &str,
) -> Result<Changeset, PageError> {
    phab_diff::storage::load_changesets_by_id_as(state.database(), &[changeset.id], Some(encoding))
        .await
        .map_err(|error| match error {
            phab_diff::storage::StorageError::Database(error) => internal(error),
            _ => PageError::Fallback("hunks Rust can't read in that encoding"),
        })?
        .pop()
        .ok_or(PageError::NotFound)
}

/// The diff's revision, if it has one the viewer sees.
async fn revision<S: WebState>(
    state: &S,
    viewer: &WebUser,
    diff: &VisibleDiff,
) -> Result<Option<Revision>, PageError> {
    let Some(id) = diff.revision_id.filter(|id| *id != 0) else {
        return Ok(None);
    };
    let found = storage::load_revisions_by_id(state.database(), &[id]).await?;
    Ok(storage::visible_revisions(
        state.database(),
        state.config(),
        &viewer.user.viewer(),
        found,
        state.now(),
    )
    .await
    .map_err(internal)?
    .pop())
}

/// `GET|POST /differential/changeset/`. Its 404s and unhandled
/// exceptions are the same page for logged-out visitors as for users
/// ([`crate::error_pages::ShownToVisitors`]). Logged-out visitors may
/// post its Ajax requests, as `JX.Request` sends them from PHP's revision
/// and diff pages; their other posts go to PHP.
pub(crate) async fn view<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicPostViewer(viewer): crate::viewer::PublicPostViewer,
    method: Method,
    uri: Uri,
    style: crate::style::Style,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    crate::error_pages::shown_to_visitors(
        view_request(state.as_ref(), viewer, (method, uri, style), headers, body).await,
    )
}

#[expect(
    clippy::too_many_lines,
    reason = "the controller's branches, in PHP's order"
)]
async fn view_request<S: WebState>(
    state: &S,
    viewer: WebUser,
    (method, uri, style): (Method, Uri, crate::style::Style),
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    viewer
        .require_application(state, application::DIFFERENTIAL)
        .await?;
    let request = LoginRequest::new(method, uri.clone(), headers.clone(), &body);
    let is_ajax = request.exists("__ajax__") && !request.exists("__quicksand__");
    // A logged-out visitor (`shouldAllowPublic()`): Rust draws the
    // standalone page in the Phabricator style and the Ajax answers, which
    // save no view state (`saveViewStateStorage()` skips viewers without a
    // PHID: their state is ephemeral) and no parse cache (`saveCache()`
    // skips logged-out viewers). Their other posts stay PHP's.
    // The raw files (`?view=`) are redirects, the same in either style.
    let raw = request.nonempty_str("view").is_some();
    if viewer.is_anonymous()
        && (if is_ajax {
            false
        } else {
            request.is_post() || (style != crate::style::Style::Phabricator && !raw)
        })
    {
        return Err(PageError::Fallback("logged out"));
    }
    let Some(reference) = request.str("ref") else {
        return Err(PageError::NotFound);
    };
    let (id, vs) = parse_reference(reference)?;
    // PHP loads both changesets at once, then answers its 404 (the same
    // page for an Ajax request, in its metadata block) when the viewer
    // doesn't see the first, then the second, before anything else.
    let (changeset, diff) = load(state, &viewer, id).await?;
    if vs > 0 {
        load(state, &viewer, vs).await?;
    }
    if let Some(view) = request.nonempty_str("view") {
        if !phab_core::php::is_truthy_str(view) {
            return Err(PageError::Fallback("a view of \"0\""));
        }
        let versus = if vs > 0 {
            Some(load(state, &viewer, vs).await?)
        } else {
            None
        };
        // PHP tests `idx(…, "$view:binary-phid")` for truthiness: "" and
        // "0" are absent, any other string redirects. Other values (arc
        // writes the metadata) stay PHP's.
        let binary = match changeset.metadata.get(format!("{view}:binary-phid")) {
            None | Some(Value::Null) => None,
            Some(Value::String(phid)) if phid.is_empty() || phid == "0" => None,
            Some(Value::String(phid)) => Some(phid.as_str()),
            Some(_) => return Err(PageError::Fallback("binary file metadata not a string")),
        };
        if let Some(phid) = binary {
            return Ok(redirect(state, &format!("/file/info/{phid}/")));
        }
        return match (view, &versus) {
            ("new", _) => {
                crate::raw_file::changeset(state, &viewer, (&changeset, &diff), true, &headers)
                    .await
            }
            ("old", Some((versus, versus_diff))) => {
                crate::raw_file::changeset(state, &viewer, (versus, versus_diff), true, &headers)
                    .await
            }
            ("old", None) => {
                crate::raw_file::changeset(state, &viewer, (&changeset, &diff), false, &headers)
                    .await
            }
            _ => Err(PageError::Fallback("unknown views of a changeset")),
        };
    }
    let changes = ViewStateChanges::from_request(&request);
    // The standalone page saves the view state of a `GET` too
    // (`newViewStateFromRequest()` writes unguarded, before rendering);
    // other requests with changes which aren't Ajax stay PHP's, and a
    // `discard` answers PHP's empty Ajax response.
    if !changes.is_empty()
        && !is_ajax
        && (request.is_post() || changes.discard || style != crate::style::Style::Phabricator)
    {
        return Err(PageError::Fallback("view state changes"));
    }
    if changes.discard {
        return discard(
            state,
            &viewer,
            (&request, &headers),
            (changeset, diff, vs),
            &changes,
        )
        .await;
    }
    if vs != 0 && !is_ajax {
        if !is_plain_comparison(style, uri.query()) {
            return Err(PageError::Fallback("the standalone page of comparisons"));
        }
        let reference = reference.to_owned();
        return phabricator_comparison_page(
            state,
            &viewer,
            &headers,
            (changeset, diff),
            (vs, reference, &changes),
        )
        .await;
    }
    if is_ajax && vs != 0 {
        let reference = reference.to_owned();
        return comparison_ajax(
            state,
            &viewer,
            (&request, &headers),
            (changeset, diff),
            (vs, reference, &changes),
        )
        .await;
    }
    if is_ajax {
        let reference = reference.to_owned();
        return ajax(
            state,
            &viewer,
            (&request, &headers),
            (changeset, diff),
            (reference, &changes),
        )
        .await;
    }
    if request.nonempty_str("range").is_some() {
        return Err(PageError::Fallback("ranges of a changeset"));
    }
    if style == crate::style::Style::Phabricator {
        if !standalone_parameters(uri.query()) {
            return Err(PageError::Fallback("query parameters"));
        }
        let reference = reference.to_owned();
        return phabricator_page(
            state,
            &viewer,
            &headers,
            (changeset, diff),
            (reference, &changes),
        )
        .await;
    }
    page(state, &viewer, changeset, diff, &uri).await
}

/// The standalone page in the Phabricator style
/// (`DifferentialChangesetViewController`): the changeset list of the one
/// changeset with the parser's rendering, under the "Changeset View"
/// header.
async fn phabricator_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    (changeset, diff): (Changeset, VisibleDiff),
    (reference, changes): (String, &ViewStateChanges),
) -> Result<Response, PageError> {
    use crate::phui::page::Chrome;

    crate::revision_view::contents::check_changeset(&changeset)?;
    if !is_text(&changeset, true) || !is_text(&changeset, false) {
        return Err(PageError::Fallback("changesets which aren't text"));
    }
    let revision = revision(state, viewer, &diff).await?;
    let container = revision
        .as_ref()
        .map_or_else(|| diff.phid.clone(), |revision| revision.phid.clone());
    // The request's view state changes, which PHP saves for a user before
    // it renders: saved here once the page is drawn, so that nothing is
    // written before a fallback.
    let (view_state, pending) = changed_view_state(
        state,
        viewer,
        &container,
        (ViewKey::of(&changeset), changes),
    )
    .await?;
    // A diff engine the viewer picked goes to PHP; others render as the
    // builtin rendering.
    view_state.picks_builtin_engine()?;
    // `forceEncoding()` of the hunks: read again in the encoding forced.
    let forced_encoding = view_state
        .encoding
        .as_deref()
        .filter(|encoding| !encoding.is_empty() && *encoding != "0");
    let changeset = match forced_encoding {
        Some(encoding) => reload_as(state, &changeset, encoding).await?,
        None => changeset,
    };
    // No device: the viewer's renderer, or the side by side one.
    let one_up = is_one_up(state, viewer, &view_state, None).await?;
    let results = build_results(state, viewer, &diff, &changeset).await?;
    let mut resources = crate::phui::Resources::new(0);
    // The controller marks the comments up before the page renders: their
    // views' metadata are the page's first.
    let found = comments_and_parse(
        state,
        viewer,
        (revision.as_ref(), &changeset),
        (lint_inlines(&changeset, &results, 0)?, true),
        // `$character_encoding !== null`: even an empty one.
        (
            view_state.highlight.as_deref(),
            view_state.encoding.is_some(),
        ),
        &mut resources,
    )
    .await;
    // PHP's exception page when the comments fail as PHP's do, once the
    // view state, which PHP saves first, is unchanged.
    let (comments, cache) = match found {
        Ok(found) => found,
        Err(error) => return comments_failed(state, viewer, pending, error).await,
    };
    check_rendering(&changeset, &cache)?;
    // The renderer's original encoding: the forced one, or the first
    // hunk's.
    let encoding = match forced_encoding {
        Some(forced) => Some(forced.to_owned()),
        None => first_hunk_encoding(state, &changeset).await?,
    };
    let request = changeset_ajax::Request {
        reference,
        range: (None, None, Vec::new()),
    };
    let shown = comments
        .as_ref()
        .map(|(inlines, context)| changeset_ajax::Comments {
            inlines: inlines.clone(),
            context,
        });
    let rendering = Rendering {
        changeset: &changeset,
        cache: &cache,
        request: &request,
        encoding: encoding.as_deref(),
        is_hidden: view_state.is_hidden,
        comparison: None,
        comments: shown.as_ref(),
        one_up,
        coverage: results.coverage.as_deref(),
        notebook: None,
        highlight: view_state.highlight.as_deref(),
        character_encoding: view_state.encoding.as_deref(),
        document_engine: view_state.engine.as_deref(),
    };
    // The list renders with the page (`willRenderPage()` first), the
    // parser first: its metadata come after the comments' views'.
    Chrome::will_render(&mut resources);
    let (rendered, view_state) = changeset_ajax::standalone(&rendering, &mut resources)?;
    let response = standalone_layout(
        state,
        viewer,
        headers,
        resources,
        (rendered, view_state, None),
        (&diff, &changeset),
    )
    .await?;
    if let Some(pending) = pending {
        pending.save(state, viewer).await?;
    }
    Ok(response)
}

/// Whether Rust draws the standalone page of a comparison: in the
/// Phabricator style, with [`standalone_parameters()`].
fn is_plain_comparison(style: crate::style::Style, query: Option<&str>) -> bool {
    style == crate::style::Style::Phabricator && standalone_parameters(query)
}

/// Whether Rust draws the standalone page of a query string: `ref`, the
/// view state changes the page saves (`highlight`, `encoding`, `engine`,
/// `renderer`, `hidden`), and parameters the controller doesn't read
/// (`whitespace`, `large`: ignored like PHP, which draws no link from the
/// request URI there), with plain names. The parameters `AphrontRequest`
/// reads itself (every name starting with `__`), the controller's others
/// (`view`, `range`, `device`, `discard`) and names PHP would read as
/// arrays or rename are PHP's.
fn standalone_parameters(query: Option<&str>) -> bool {
    if crate::phui::page::unsupported_request(query).is_some() {
        return false;
    }
    form_urlencoded::parse(query.unwrap_or_default().as_bytes()).all(|(key, _)| {
        !key.is_empty()
            && !key.starts_with("__")
            && !matches!(key.as_ref(), "view" | "range" | "device" | "discard")
            && key
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    })
}

/// The standalone page of a comparison (`ref=<id>/<vs>`) in the
/// Phabricator style: the comparison changeset of the left side (`vs`,
/// or the changeset's own new file against its old one with `-1`) and
/// the right one, built, parsed and highlighted as for its Ajax answer,
/// with the inline comments of both sides, on the page of the left
/// side's diff (`newComparisonChangeset()` attaches it).
#[expect(
    clippy::too_many_lines,
    reason = "the comparison's page in the controller's order, its view state saved last"
)]
async fn phabricator_comparison_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    (changeset, diff): (Changeset, VisibleDiff),
    (vs, reference, changes): (i64, String, &ViewStateChanges),
) -> Result<Response, PageError> {
    use crate::phui::page::Chrome;

    if state.config().truthy("events.listeners") {
        return Err(PageError::Fallback("event listeners"));
    }
    let (left, left_diff, right) = comparison_sides(state, viewer, (changeset, diff), vs).await?;
    let revision = revision(state, viewer, &left_diff).await?;
    let container = revision
        .as_ref()
        .map_or_else(|| left_diff.phid.clone(), |revision| revision.phid.clone());
    let filename = right
        .as_ref()
        .map_or(&left, |(right, _)| right)
        .filename
        .clone();
    // The request's view state changes, saved once the page is drawn.
    let (view_state, pending) = changed_view_state(
        state,
        viewer,
        &container,
        (ViewKey::comparison(&filename), changes),
    )
    .await?;
    view_state.check_comparison()?;
    let (lint, coverage) = comparison_results(
        state,
        viewer,
        (&left, &left_diff),
        right.as_ref().map(|(right, diff)| (right, diff)),
    )
    .await?;
    let mut resources = crate::phui::Resources::new(0);
    // The controller marks the comments up before the page renders.
    let comments = if let Some(revision) = &revision {
        let found = comparison_comments(
            state,
            viewer,
            (revision, lint),
            (&left, right.as_ref().map(|(right, _)| right)),
            &mut resources,
        )
        .await;
        match found {
            Ok(found) => Some(found),
            Err(error) => return comments_failed(state, viewer, pending, error).await,
        }
    } else {
        lint_without_revision(&lint)?;
        None
    };
    let has_comments = comments
        .as_ref()
        .is_some_and(|(inlines, _)| !inlines.is_empty());
    let prefixes = match &right {
        Some((right, _)) => (format!("C{}NL", left.id), format!("C{}NL", right.id)),
        None => (format!("C{}NL", left.id), format!("C{}OL", left.id)),
    };
    let (comparison, cache, highlights) = spawn_comparison(
        state,
        (&left, right.as_ref().map(|(right, _)| right)),
        (!has_comments, view_state.highlight.as_deref()),
    )
    .await?;
    // No device: the viewer's renderer, or the side by side one.
    let one_up = is_one_up(state, viewer, &view_state, None).await?;
    check_rendering(&comparison, &cache)?;
    let request = changeset_ajax::Request {
        reference: reference.clone(),
        range: (None, None, Vec::new()),
    };
    let comparison_view = changeset_ajax::Comparison {
        prefixes,
        highlights,
    };
    let shown = comments
        .as_ref()
        .map(|(inlines, context)| changeset_ajax::Comments {
            inlines: inlines.clone(),
            context,
        });
    let rendering = Rendering {
        changeset: &comparison,
        cache: &cache,
        request: &request,
        encoding: None,
        is_hidden: view_state.is_hidden,
        comparison: Some(&comparison_view),
        comments: shown.as_ref(),
        one_up,
        coverage: coverage.as_deref(),
        notebook: None,
        highlight: view_state.highlight.as_deref(),
        character_encoding: view_state.encoding.as_deref(),
        document_engine: view_state.engine.as_deref(),
    };
    Chrome::will_render(&mut resources);
    let (rendered, list_state) = changeset_ajax::standalone(&rendering, &mut resources)?;
    let response = standalone_layout(
        state,
        viewer,
        headers,
        resources,
        (rendered, list_state, Some(reference)),
        (&left_diff, &comparison),
    )
    .await?;
    if let Some(pending) = pending {
        pending.save(state, viewer).await?;
    }
    Ok(response)
}

/// The page around a changeset rendered alone (`rendered`, with its
/// state): `DifferentialChangesetListView` of the one changeset under the
/// "Changeset View" header, with the crumbs of `diff`.
async fn standalone_layout<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    mut resources: crate::phui::Resources,
    (rendered, view_state, comparison): (String, Value, Option<String>),
    (diff, changeset): (&VisibleDiff, &Changeset),
) -> Result<Response, PageError> {
    use crate::phui::page::{self, Chrome, DIFFERENTIAL};
    use crate::phui::views::Header;

    let chrome = Chrome::load(state, viewer, headers).await?;
    let application_menu = crate::revision_list::application_menu(state, viewer).await?;
    let revision_id = diff.revision_id.filter(|id| *id != 0);
    let list = crate::revision_view::contents::changeset_list(
        &mut resources,
        &crate::revision_view::contents::ListSource::Standalone {
            revision_id,
            rendered,
            state: view_state,
            comparison,
        },
        None,
        std::slice::from_ref(changeset),
        &mut None,
        viewer.is_anonymous(),
    );
    let header = Header {
        icon: Some("fa-gear".to_owned()),
        ..Header::new("Changeset View")
    }
    .render(&mut resources);
    let body = crate::phui::views::two_column_footer(&mut resources, &header, &list);
    let crumbs = standalone_crumbs(revision_id, diff.id, changeset);
    let page = page::Page {
        title: "Changeset View".to_owned(),
        application: &DIFFERENTIAL,
        crumb_actions: Vec::new(),
        crumbs,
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

/// The crumbs of a changeset shown alone: Differential, the revision, the
/// diff and the file.
fn standalone_crumbs(
    revision_id: Option<i64>,
    diff_id: i64,
    changeset: &Changeset,
) -> Vec<crate::phui::views::Crumb> {
    use crate::phui::page::DIFFERENTIAL;
    use crate::phui::views::Crumb;

    let mut crumbs = vec![Crumb {
        name: DIFFERENTIAL.name.to_owned(),
        href: Some("/differential/".to_owned()),
        icon: Some(DIFFERENTIAL.icon.to_owned()),
    }];
    if let Some(id) = revision_id {
        crumbs.push(Crumb {
            name: format!("D{id}"),
            href: Some(format!("/D{id}")),
            icon: None,
        });
    }
    crumbs.push(Crumb {
        name: format!("Diff {diff_id}"),
        href: Some(format!("/differential/diff/{diff_id}")),
        icon: None,
    });
    crumbs.push(Crumb {
        name: changeset.display_filename(),
        href: None,
        icon: None,
    });
    crumbs
}

/// The inline comments the viewer sees on a changeset (its left side is
/// its old file, its right side its new one), with the synthetic comments
/// of its lint messages, then its parse: PHP's cache, or the parse PHP
/// makes (and caches when Pygments highlighted it; a top-level render
/// without comments skips highlighting shielded files).
async fn comments_and_parse<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (revision, changeset): (Option<&Revision>, &Changeset),
    (lint, top_level): (Vec<changeset_inlines::Inline>, bool),
    (highlight, forced_encoding): (Option<&str>, bool),
    resources: &mut crate::phui::Resources,
) -> Result<(Option<ShownComments>, ParseCache), PageError> {
    let comments = if let Some(revision) = revision {
        let side = [changeset_inlines::Side::of(changeset)];
        Some(
            inline_comments(
                state,
                viewer,
                (revision, lint),
                (&side, &side),
                ((changeset.id, false), (changeset.id, true)),
                resources,
            )
            .await?,
        )
    } else {
        lint_without_revision(&lint)?;
        None
    };
    let has_comments = comments
        .as_ref()
        .is_some_and(|(inlines, _)| !inlines.is_empty());
    // `tryCacheStuff()`: a language or an encoding the viewer picked skips
    // the cache.
    let cache = match parse_cache(state, changeset).await? {
        Some(data) if highlight.is_none() && !forced_encoding => {
            ParseCache::decode(&data, top_level && !has_comments)?
        }
        _ => None,
    };
    let cache = match cache {
        Some(cache) => cache,
        None => {
            process_changeset(state, changeset, (top_level && !has_comments, highlight)).await?
        }
    };
    Ok((comments, cache))
}

/// The lint messages of a diff without a revision show without the
/// views' context Rust builds from the revision: PHP's, unless they are
/// all void (without a description), which PHP doesn't render.
fn lint_without_revision(lint: &[changeset_inlines::Inline]) -> Result<(), PageError> {
    if lint.iter().any(|inline| !inline.content.is_empty()) {
        return Err(PageError::Fallback(
            "lint messages of diffs without revisions",
        ));
    }
    Ok(())
}

/// The inline comments shown, with their sides, and what their views need.
type ShownComments = (
    Vec<(changeset_inlines::Inline, bool)>,
    changeset_inlines::Context,
);

/// An `AphrontRedirectResponse` to a local path.
fn redirect<S: WebState>(state: &S, path: &str) -> Response {
    let location = state.config().uri(path).unwrap_or_else(|_| path.to_owned());
    let mut response = StatusCode::FOUND.into_response();
    if let Ok(value) = HeaderValue::from_str(&location) {
        response.headers_mut().insert(header::LOCATION, value);
    }
    response
}

/// The standalone page.
async fn page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    changeset: Changeset,
    diff: VisibleDiff,
    uri: &Uri,
) -> Result<Response, PageError> {
    let as_viewer = viewer.user.viewer();
    let mut inlines = crate::revision::inlines(state, &as_viewer, &[changeset.id]).await?;
    let inlines = inlines.remove(&changeset.id).unwrap_or_default();
    let options = phab_diff::view::ViewOptions {
        diff_command: crate::revision::diff_command(),
        ..phab_diff::view::ViewOptions::default()
    };
    let path = changeset.display_filename();
    let rendered =
        tokio::task::spawn_blocking(move || match phab_diff::view::build(&changeset, &options) {
            Ok(view) => crate::diff_html::changeset_with_inlines(&view, &inlines, None),
            Err(error) => {
                tracing::warn!(%error, changeset = changeset.id, "changeset failed to render");
                "<section class=\"changeset\"><p class=\"changeset-shield\">This file could not \
                 be shown.</p></section>"
                    .to_owned()
            }
        })
        .await
        .map_err(internal)?;
    let current = uri.path_and_query().map_or("/", |path| path.as_str());
    Ok(Page(ChangesetPage {
        shell: Shell::for_user(state.config(), viewer, "Changeset View", current),
        revision_id: diff.revision_id.filter(|id| *id != 0),
        diff_id: diff.id,
        path,
        changeset: rendered,
    })
    .into_response())
}

/// What keys a changeset's entries in a view state
/// (`DifferentialViewState`): its path, its diff's ID and its own, which
/// the comparison changesets of two diffs (`newComparisonChangeset()`,
/// ephemeral) lack.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ViewKey<'a> {
    filename: &'a str,
    diff_id: Option<i64>,
    id: Option<i64>,
}

impl<'a> ViewKey<'a> {
    /// A stored changeset's.
    fn of(changeset: &'a Changeset) -> Self {
        Self {
            filename: &changeset.filename,
            diff_id: Some(changeset.diff_id),
            id: Some(changeset.id),
        }
    }

    /// A comparison's (`getFilename()`: the right side's path, or the
    /// left side's against its own old file), without IDs.
    fn comparison(filename: &'a str) -> Self {
        Self {
            filename,
            diff_id: None,
            id: None,
        }
    }

    /// `getChangesetPathHash()`: `PhabricatorHash::digestForIndex()` of
    /// the path.
    fn path_hash(&self) -> String {
        phab_core::hash::digest_for_index(self.filename.as_bytes())
    }

    /// `getChangesetKey()`: the ID, or `*`.
    fn entry_key(&self) -> String {
        self.id.map_or_else(|| "*".to_owned(), |id| id.to_string())
    }
}

/// What the viewer's stored view state says about the changeset: the
/// renderer they picked and whether they hid it
/// (`PhabricatorChangesetViewStateEngine`, read-only).
#[derive(Debug, Default, PartialEq, Eq)]
struct ViewState {
    renderer: Option<String>,
    is_hidden: bool,
    /// The language the viewer picked for the file's highlighting.
    highlight: Option<String>,
    /// The character encoding the viewer forced (`getCharacterEncoding()`).
    encoding: Option<String>,
    /// The document engine the viewer picked (`getDocumentEngineKey()`),
    /// as stored: the state answers it as `requestDocumentEngineKey`.
    engine: Option<String>,
}

impl ViewState {
    /// Whether the viewer's document engine makes the changeset render
    /// with the builtin rendering, as without one: an empty key is no
    /// engine (`phutil_nonempty_string()`), and a key no shared engine
    /// has (`source`, which "View Options" offers, is not a diff engine)
    /// falls through to the builtin rendering. Only the Jupyter engine
    /// diffs documents: picking it, and changesets which it renders by
    /// default, go to PHP.
    fn picks_builtin_engine(&self) -> Result<bool, PageError> {
        match self.engine.as_deref() {
            None | Some("") => Ok(false),
            Some("jupyter") => Err(PageError::Fallback("document engines the viewer picks")),
            Some(_) => Ok(true),
        }
    }

    /// The view state a comparison renders with: the Jupyter engine is
    /// PHP's. A forced encoding changes nothing but the state's
    /// `characterEncoding`: `process()` forces it on the comparison's
    /// synthetic hunks, whose lines `newEphemeralFromRawChanges()` has
    /// already split (`getSplitLines()` caches them), so their text is
    /// never read again.
    fn check_comparison(&self) -> Result<(), PageError> {
        self.picks_builtin_engine()?;
        Ok(())
    }
}

/// The entries of a property, by epoch (`isort()`), last one last.
fn property_entries<'a>(properties: &'a Value, key: &str) -> Vec<&'a Value> {
    let mut entries: Vec<&Value> = match properties.get(key) {
        Some(Value::Object(map)) => map.values().collect(),
        Some(Value::Array(list)) => list.iter().collect(),
        _ => Vec::new(),
    };
    let epoch = |entry: &Value| entry.get("epoch").and_then(Value::as_i64).unwrap_or(0);
    entries.sort_by_key(|entry| epoch(entry));
    entries
}

/// The viewer's `differential_viewstate` row of a revision or a diff.
struct StoredViewState {
    id: i64,
    value: Value,
    date_created: i64,
}

async fn load_view_state<S: WebState>(
    state: &S,
    viewer: &WebUser,
    container: &Phid,
) -> Result<Option<StoredViewState>, PageError> {
    // `loadViewStateStorage()`: none for a viewer without a PHID.
    if viewer.is_anonymous() {
        return Ok(None);
    }
    let database = state.database();
    let sql = format!(
        "SELECT id, viewState, dateCreated FROM {} WHERE viewerPHID = ? AND objectPHID = ?",
        database.table("differential", "differential_viewstate")
    );
    let Some(row) = phab_db::sqlx::query(&sql)
        .bind(viewer.user.phid.as_str())
        .bind(container.as_str())
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?
    else {
        return Ok(None);
    };
    Ok(Some(StoredViewState {
        id: phab_db::rows::int(&row, "id")?,
        value: phab_db::rows::json(&row, "viewState")?,
        date_created: phab_db::rows::int(&row, "dateCreated")?,
    }))
}

/// The view state of `changeset` in a stored `viewState`.
fn read_view_state(stored: &Value, key: ViewKey<'_>) -> Result<ViewState, PageError> {
    let properties = stored
        .get("changesets")
        .and_then(|changesets| changesets.get(key.path_hash()))
        .cloned()
        .unwrap_or(Value::Null);
    let value = |key: &str| property_value(&properties, key);
    let engine = match value("engine") {
        Value::Null => None,
        Value::String(engine) => Some(engine),
        _ => return Err(PageError::Fallback("unusual view states")),
    };
    let encoding = match value("encoding") {
        Value::Null => None,
        Value::String(encoding) => Some(encoding),
        _ => return Err(PageError::Fallback("unusual view states")),
    };
    let highlight = match value("highlight") {
        Value::Null => None,
        Value::String(language) => Some(language),
        _ => return Err(PageError::Fallback("unusual view states")),
    };
    let renderer = match value("renderer") {
        Value::Null => None,
        Value::String(renderer) => Some(renderer),
        _ => return Err(PageError::Fallback("unusual view states")),
    };
    // `updateHiddenState()`: hidden for this diff and later ones.
    let is_hidden = property_entries(&properties, "hidden")
        .last()
        .is_some_and(|entry| {
            let value = entry.get("value").is_some_and(phab_core::php::is_truthy);
            let version = entry.get("diffID").and_then(Value::as_i64).unwrap_or(0);
            value && version >= key.diff_id.unwrap_or(0)
        });
    Ok(ViewState {
        renderer,
        is_hidden,
        highlight,
        encoding,
        engine,
    })
}

/// `getChangesetProperty()`: the value of the last entry by epoch, or
/// null.
fn property_value(properties: &Value, key: &str) -> Value {
    property_entries(properties, key)
        .last()
        .filter(|entry| entry.is_object())
        .and_then(|entry| entry.get("value"))
        .cloned()
        .unwrap_or(Value::Null)
}

/// The view state changes of a request (`newViewStateFromRequest()`):
/// the highlighting, the encoding, the document engine, the renderer and
/// whether the changeset is hidden, which PHP saves for the viewer before
/// it renders, and `discard`, which answers nothing.
#[derive(Debug, Default, PartialEq, Eq)]
struct ViewStateChanges {
    highlight: Option<String>,
    encoding: Option<String>,
    engine: Option<String>,
    renderer: Option<String>,
    /// `(int)$hidden`.
    hidden: Option<i64>,
    discard: bool,
}

impl ViewStateChanges {
    fn from_request(request: &LoginRequest) -> Self {
        Self {
            highlight: request.str("highlight").map(str::to_owned),
            encoding: request.str("encoding").map(str::to_owned),
            engine: request.str("engine").map(str::to_owned),
            renderer: request.str("renderer").map(str::to_owned),
            hidden: request.str("hidden").map(crate::search_form::int_cast),
            discard: request.str("discard").is_some(),
        }
    }

    fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Applies the changes to a stored `viewState` (`[]` without a row),
    /// as `setChangesetProperty()` does: whether it changed.
    fn apply(
        &self,
        stored: &mut Value,
        changeset: ViewKey<'_>,
        now: i64,
    ) -> Result<bool, PageError> {
        let mut modified = false;
        if let Some(highlight) = &self.highlight {
            modified |= set_property(
                stored,
                changeset,
                "highlight",
                Value::String(highlight.clone()),
                now,
            )?;
        }
        if let Some(encoding) = &self.encoding {
            modified |= set_property(
                stored,
                changeset,
                "encoding",
                Value::String(encoding.clone()),
                now,
            )?;
        }
        if let Some(engine) = &self.engine {
            modified |= set_property(
                stored,
                changeset,
                "engine",
                Value::String(engine.clone()),
                now,
            )?;
        }
        if let Some(renderer) = &self.renderer {
            modified |= set_property(
                stored,
                changeset,
                "renderer",
                Value::String(renderer.clone()),
                now,
            )?;
        }
        if let Some(hidden) = self.hidden {
            modified |= set_property(stored, changeset, "hidden", Value::from(hidden), now)?;
        }
        Ok(modified)
    }
}

/// A PHP array, which `json_decode()` gives as a list when it is empty
/// or a map: the map, made one when empty.
fn php_array(value: &mut Value) -> Result<&mut Map<String, Value>, PageError> {
    match value {
        Value::Array(list) if list.is_empty() => *value = Value::Object(Map::new()),
        Value::Null => *value = Value::Object(Map::new()),
        _ => {}
    }
    match value {
        Value::Object(map) => Ok(map),
        _ => Err(PageError::Fallback("unusual view states")),
    }
}

/// `DifferentialViewState::setChangesetProperty()`: a new entry for the
/// changeset unless the value is already `value` (`===`).
fn set_property(
    stored: &mut Value,
    changeset: ViewKey<'_>,
    key: &str,
    value: Value,
    now: i64,
) -> Result<bool, PageError> {
    let hash = changeset.path_hash();
    let current = stored
        .get("changesets")
        .and_then(|changesets| changesets.get(&hash))
        .map_or(Value::Null, |properties| property_value(properties, key));
    if current == value {
        return Ok(false);
    }
    let mut properties = Map::new();
    properties.insert("value".to_owned(), value);
    properties.insert("epoch".to_owned(), Value::from(now));
    if let Some(diff_id) = changeset.diff_id {
        properties.insert("diffID".to_owned(), Value::from(diff_id));
    }
    if let Some(id) = changeset.id {
        properties.insert("changesetID".to_owned(), Value::from(id));
    }
    let root = php_array(stored)?;
    let changesets = php_array(root.entry("changesets").or_insert(Value::Null))?;
    let path = php_array(changesets.entry(hash).or_insert(Value::Null))?;
    let entries = php_array(path.entry(key.to_owned()).or_insert(Value::Null))?;
    entries.insert(changeset.entry_key(), Value::Object(properties));
    Ok(true)
}

/// `saveViewStateStorage()`: the row inserted, or updated, as Lisk saves
/// it; a row another request inserted first is left as it is.
async fn save_view_state<S: WebState>(
    state: &S,
    viewer: &WebUser,
    container: &Phid,
    (stored, value): (Option<&StoredViewState>, &Value),
) -> Result<(), PageError> {
    let database = state.database();
    let table = database.table("differential", "differential_viewstate");
    let encoded = phab_core::php::json_encode(&phab_core::php::round_trip(value));
    let now = state.now();
    let result = if let Some(stored) = stored {
        let sql = format!(
            "UPDATE {table} SET viewerPHID = ?, objectPHID = ?, viewState = ?, dateCreated = ?, \
             dateModified = ? WHERE id = ?"
        );
        phab_db::sqlx::query(&sql)
            .bind(viewer.user.phid.as_str())
            .bind(container.as_str())
            .bind(&encoded)
            .bind(stored.date_created)
            .bind(now)
            .bind(stored.id)
            .execute(database.pool())
            .await
    } else {
        let sql = format!(
            "INSERT INTO {table} (viewerPHID, objectPHID, viewState, dateCreated, dateModified) \
             VALUES (?, ?, ?, ?, ?)"
        );
        phab_db::sqlx::query(&sql)
            .bind(viewer.user.phid.as_str())
            .bind(container.as_str())
            .bind(&encoded)
            .bind(now)
            .bind(now)
            .execute(database.pool())
            .await
    };
    match result {
        Ok(_) => Ok(()),
        // `AphrontDuplicateKeyQueryException`: another request saved first.
        Err(phab_db::sqlx::Error::Database(error)) if error.is_unique_violation() => Ok(()),
        Err(error) => Err(PageError::from(phab_db::DbError::from(error))),
    }
}

/// The view state a request renders with: the stored one with the
/// request's changes, and what to save once the answer is ready
/// (`None` when nothing changed).
async fn changed_view_state<S: WebState>(
    state: &S,
    viewer: &WebUser,
    container: &Phid,
    (changeset, changes): (ViewKey<'_>, &ViewStateChanges),
) -> Result<(ViewState, Option<PendingViewState>), PageError> {
    let stored = load_view_state(state, viewer, container).await?;
    if changes.is_empty() {
        let view_state = match &stored {
            Some(stored) => read_view_state(&stored.value, changeset)?,
            None => ViewState::default(),
        };
        return Ok((view_state, None));
    }
    let mut value = stored
        .as_ref()
        .map_or_else(|| Value::Array(Vec::new()), |stored| stored.value.clone());
    let modified = changes.apply(&mut value, changeset, state.now())?;
    let view_state = read_view_state(&value, changeset)?;
    // A logged-out visitor's state is ephemeral (`makeEphemeral()`): the
    // changes apply to this answer only.
    if !modified || viewer.is_anonymous() {
        return Ok((view_state, None));
    }
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    Ok((
        view_state,
        Some(PendingViewState {
            container: container.clone(),
            stored,
            value,
        }),
    ))
}

/// The answer of a changeset whose comments failed with `error`. PHP saves
/// the request's view state (`newViewStateFromRequest()`) before it loads
/// the comments: when they fail as PHP's do
/// ([`changeset_inlines::DELETED_FILE_CONTEXT`], D9124), the state is
/// saved, then PHP's exception drawn; other failures write nothing and go
/// to PHP.
async fn comments_failed<S: WebState>(
    state: &S,
    viewer: &WebUser,
    pending: Option<PendingViewState>,
    error: PageError,
) -> Result<Response, PageError> {
    let php_fails = matches!(&error, PageError::Fallback(reason) if *reason == changeset_inlines::DELETED_FILE_CONTEXT);
    match pending {
        Some(pending) if php_fails => pending.save(state, viewer).await?,
        Some(_) => return Err(error),
        None => {}
    }
    changeset_inlines::page_answer(error)
}

/// A view state to save.
struct PendingViewState {
    container: Phid,
    stored: Option<StoredViewState>,
    value: Value,
}

impl PendingViewState {
    async fn save<S: WebState>(self, state: &S, viewer: &WebUser) -> Result<(), PageError> {
        save_view_state(
            state,
            viewer,
            &self.container,
            (self.stored.as_ref(), &self.value),
        )
        .await
    }
}

/// A request with `discard` (hiding or showing a changeset or a
/// comparison): the view state saved, and PHP's empty
/// `AphrontAjaxResponse`. A comparison's state is the comparison
/// changeset's, in the view state of the left side's revision or diff.
async fn discard<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (request, request_headers): (&LoginRequest, &HeaderMap),
    (changeset, diff, vs): (Changeset, VisibleDiff, i64),
    changes: &ViewStateChanges,
) -> Result<Response, PageError> {
    let block = ajax_block(state, viewer, request)?;
    let resources = crate::phui::Resources::new(block);
    let (key_changeset, key_diff, is_comparison) = if vs == 0 {
        (changeset, diff, false)
    } else {
        let (left, left_diff, right) =
            comparison_sides(state, viewer, (changeset, diff), vs).await?;
        // `getFilename()` of the comparison.
        let named = right.map_or(left, |(right, _)| right);
        (named, left_diff, true)
    };
    let revision = revision(state, viewer, &key_diff).await?;
    let container = revision
        .as_ref()
        .map_or_else(|| key_diff.phid.clone(), |revision| revision.phid.clone());
    let key = if is_comparison {
        ViewKey::comparison(&key_changeset.filename)
    } else {
        ViewKey::of(&key_changeset)
    };
    let (_, pending) = changed_view_state(state, viewer, &container, (key, changes)).await?;
    let response = ajax_answer(state, request_headers, &resources, Value::Null)?;
    if let Some(pending) = pending {
        pending.save(state, viewer).await?;
    }
    Ok(response)
}

/// Whether the viewer picked unified diffs for every display
/// (`PhabricatorUnifiedDiffsSetting`).
async fn prefers_unified<S: WebState>(state: &S, viewer: &WebUser) -> Result<bool, PageError> {
    let database = state.database();
    let preferences = phab_app_settings::preferences::load(database, &viewer.user.phid)
        .await
        .map_err(internal)?;
    let mut value = preferences.get("diff-unified").clone();
    if value.is_null() {
        value = phab_app_settings::preferences::load_global(database)
            .await
            .map_err(internal)?
            .and_then(|global| global.get("diff-unified").cloned())
            .unwrap_or(Value::Null);
    }
    Ok(value == Value::String("unified".to_owned()))
}

/// What Harbormaster reported on a changeset's file: its lint messages
/// (`buildLintInlineComments()`) and its merged test coverage
/// (`loadCoverage()`, `ArcanistUnitTestResult::mergeCoverage()`).
#[derive(Debug, Default)]
struct BuildResults {
    /// The lint messages' lines, names and descriptions, by ID.
    lint: Vec<(Option<i64>, String, Option<String>)>,
    coverage: Option<String>,
}

/// The results of the build targets of the diff's buildable
/// (`getBuildTargetPHIDs()`) on the changeset's file. PHP loads the
/// buildable through `HarbormasterBuildableQuery` with the viewer: none for
/// a viewer who can't see Harbormaster.
async fn build_results<S: WebState>(
    state: &S,
    viewer: &WebUser,
    diff: &VisibleDiff,
    changeset: &Changeset,
) -> Result<BuildResults, PageError> {
    if !viewer
        .can_see_applications(state, &["PhabricatorHarbormasterApplication"])
        .await?
        .into_iter()
        .all(|visible| visible)
    {
        return Ok(BuildResults::default());
    }
    let database = state.database();
    let sql = format!(
        "SELECT t.phid FROM {} t JOIN {} b ON b.phid = t.buildPHID JOIN {} a ON a.phid = \
         b.buildablePHID WHERE a.buildablePHID = ? AND a.isManualBuildable = 0",
        database.table("harbormaster", "harbormaster_buildtarget"),
        database.table("harbormaster", "harbormaster_build"),
        database.table("harbormaster", "harbormaster_buildable"),
    );
    let targets: Vec<String> = phab_db::sqlx::query(&sql)
        .bind(diff.phid.as_str())
        .fetch_all(database.pool())
        .await
        .map_err(phab_db::DbError::from)?
        .iter()
        .map(|row| phab_db::rows::text(row, "phid"))
        .collect::<Result<_, _>>()?;
    if targets.is_empty() {
        return Ok(BuildResults::default());
    }
    let unusual = || PageError::Fallback("unusual build results");
    let lint = format!(
        "SELECT line, name, properties FROM {} WHERE buildTargetPHID IN ({}) AND path = ? \
         ORDER BY id",
        database.table("harbormaster", "harbormaster_buildlintmessage"),
        phab_db::placeholders(targets.len()),
    );
    let rows = phab_db::bind_all(
        phab_db::sqlx::query(&lint),
        targets.iter().map(String::as_str),
    )
    .bind(changeset.filename.as_str())
    .fetch_all(database.pool())
    .await
    .map_err(phab_db::DbError::from)?;
    let mut results = BuildResults::default();
    for row in &rows {
        let properties: Value = phab_db::rows::json(row, "properties")?;
        let description = match properties.get("description") {
            None | Some(Value::Null) => None,
            Some(Value::String(text)) => Some(text.clone()),
            Some(_) => return Err(unusual()),
        };
        results.lint.push((
            phab_db::rows::opt_int(row, "line")?,
            phab_db::rows::text(row, "name")?,
            description,
        ));
    }
    // `HarbormasterBuildUnitMessageQuery`: newest first.
    let unit = format!(
        "SELECT properties FROM {} WHERE buildTargetPHID IN ({}) ORDER BY id DESC",
        database.table("harbormaster", "harbormaster_buildunitmessage"),
        phab_db::placeholders(targets.len()),
    );
    let rows = phab_db::bind_all(
        phab_db::sqlx::query(&unit),
        targets.iter().map(String::as_str),
    )
    .fetch_all(database.pool())
    .await
    .map_err(phab_db::DbError::from)?;
    let mut coverage = Vec::new();
    for row in &rows {
        let properties: Value = phab_db::rows::json(row, "properties")?;
        match properties.get("coverage") {
            None | Some(Value::Null) => {}
            Some(Value::Object(files)) => match files.get(&changeset.filename) {
                None | Some(Value::Null) => {}
                Some(Value::String(data)) if data.is_empty() => {}
                Some(Value::String(data)) => coverage.push(data.clone()),
                Some(_) => return Err(unusual()),
            },
            Some(Value::Array(entries)) if entries.is_empty() => {}
            Some(_) => return Err(unusual()),
        }
    }
    results.coverage = merge_coverage(&coverage);
    Ok(results)
}

/// `ArcanistUnitTestResult::mergeCoverage()`: the first report, with the
/// lines another covers marked covered, and the lines past its end which
/// a longer one has.
pub(crate) fn merge_coverage(coverage: &[String]) -> Option<String> {
    let mut base = coverage.first()?.clone().into_bytes();
    for more in coverage {
        let more = more.as_bytes();
        let base_len = base.len();
        for (index, byte) in more.iter().enumerate().take(base_len) {
            if *byte == b'C' {
                base[index] = b'C';
            }
        }
        if more.len() > base_len {
            base.extend_from_slice(&more[base_len..]);
        }
    }
    String::from_utf8(base).ok()
}

/// The synthetic comments of a changeset's lint messages, after `first`
/// others: on its new side, or its old one when it was deleted.
fn lint_inlines(
    changeset: &Changeset,
    results: &BuildResults,
    first: usize,
) -> Result<Vec<changeset_inlines::Inline>, PageError> {
    let is_new = !changeset.change_type.is_delete();
    results
        .lint
        .iter()
        .enumerate()
        .map(|(index, (line, name, description))| {
            let line = line.ok_or(PageError::Fallback("lint messages without lines"))?;
            Ok(changeset_inlines::lint_inline(
                first + index,
                changeset.id,
                is_new,
                line,
                name,
                description.as_deref().unwrap_or_default(),
            ))
        })
        .collect()
}

/// The stored parse of the changeset, if PHP rendered it already.
async fn parse_cache<S: WebState>(
    state: &S,
    changeset: &Changeset,
) -> Result<Option<Vec<u8>>, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT cache FROM {} WHERE cacheIndex = ?",
        database.table("differential", "differential_changeset_parse_cache")
    );
    let key = phab_core::hash::digest_for_index(changeset.id.to_string().as_bytes());
    let row = phab_db::sqlx::query(&sql)
        .bind(key.as_bytes())
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    row.map(|row| phab_db::sqlx::Row::try_get::<Vec<u8>, _>(&row, "cache"))
        .transpose()
        .map_err(|error| internal(phab_db::DbError::from(error)))
}

/// The data encoding of the first hunk (`getDataEncoding()`).
async fn first_hunk_encoding<S: WebState>(
    state: &S,
    changeset: &Changeset,
) -> Result<Option<String>, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT dataEncoding FROM {} WHERE changesetID = ? ORDER BY id LIMIT 1",
        database.table("differential", "differential_hunk")
    );
    let row = phab_db::sqlx::query(&sql)
        .bind(changeset.id)
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    Ok(match row {
        Some(row) => phab_db::rows::opt_text(&row, "dataEncoding")?,
        None => None,
    })
}

/// The Ajax answer, from PHP's parse cache.
#[expect(
    clippy::too_many_lines,
    reason = "the Ajax answer in the controller's order: the comments, the view state, then the render"
)]
async fn ajax<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (request, request_headers): (&LoginRequest, &HeaderMap),
    (changeset, diff): (Changeset, VisibleDiff),
    (reference, changes): (String, &ViewStateChanges),
) -> Result<Response, PageError> {
    if changeset.file_type != FileType::Text
        || ["old:binary-phid", "new:binary-phid"].iter().any(|key| {
            changeset
                .metadata
                .get(*key)
                .is_some_and(|phid| !phid.is_null())
        })
    {
        return Err(PageError::Fallback("changesets which aren't text"));
    }
    let revision = revision(state, viewer, &diff).await?;
    let container = revision
        .as_ref()
        .map_or_else(|| diff.phid.clone(), |revision| revision.phid.clone());
    let block = ajax_block(state, viewer, request)?;
    let (view_state, pending) = changed_view_state(
        state,
        viewer,
        &container,
        (ViewKey::of(&changeset), changes),
    )
    .await?;
    // `forceEncoding()` of the hunks: read again in the encoding forced.
    let changeset = match view_state.encoding.as_deref() {
        Some(encoding) if !encoding.is_empty() && encoding != "0" => {
            reload_as(state, &changeset, encoding).await?
        }
        _ => changeset,
    };
    let forced_encoding = view_state
        .encoding
        .as_deref()
        .filter(|encoding| !encoding.is_empty() && *encoding != "0");
    let one_up = is_one_up(state, viewer, &view_state, request.str("device")).await?;
    let results = build_results(state, viewer, &diff, &changeset).await?;
    let mut resources = crate::phui::Resources::new(block);
    let range = changeset_ajax::parse_range(request.str("range"));
    let is_top_level = range.0.is_none() && range.1.is_none();
    let found = comments_and_parse(
        state,
        viewer,
        (revision.as_ref(), &changeset),
        (lint_inlines(&changeset, &results, 0)?, is_top_level),
        // `$character_encoding !== null`: even an empty one.
        (
            view_state.highlight.as_deref(),
            view_state.encoding.is_some(),
        ),
        &mut resources,
    )
    .await;
    // PHP's exception (its dialog) when the comments fail as PHP's do,
    // once the view state, which PHP saves first, is unchanged.
    let (comments, cache) = match found {
        Err(error) => return comments_failed(state, viewer, pending, error).await,
        Ok(found) => found,
    };
    let builtin_engine = view_state.picks_builtin_engine()?;
    let notebook = match changeset_ajax::notebook_sides(&changeset, &cache)? {
        Some(_) if builtin_engine => {
            return Err(PageError::Fallback(
                "notebooks the viewer shows with another engine",
            ));
        }
        Some(_)
            if comments
                .as_ref()
                .is_some_and(|(inlines, _)| !inlines.is_empty()) =>
        {
            return Err(PageError::Fallback("inline comments on notebooks"));
        }
        Some(_) if view_state.highlight.is_some() || view_state.encoding.is_some() => {
            return Err(PageError::Fallback(
                "notebooks with the highlighting or encoding the viewer picked",
            ));
        }
        Some(sides) => Some(load_notebook(state, sides).await?),
        None => None,
    };
    // The renderer's original encoding: the forced one, or the first
    // hunk's.
    let encoding = match forced_encoding {
        Some(forced) => Some(forced.to_owned()),
        None => first_hunk_encoding(state, &changeset).await?,
    };
    let request = changeset_ajax::Request { reference, range };
    let shown = comments
        .as_ref()
        .map(|(inlines, context)| changeset_ajax::Comments {
            inlines: inlines.clone(),
            context,
        });
    let rendering = Rendering {
        changeset: &changeset,
        cache: &cache,
        request: &request,
        encoding: encoding.as_deref(),
        is_hidden: view_state.is_hidden,
        comparison: None,
        comments: shown.as_ref(),
        one_up,
        coverage: results.coverage.as_deref(),
        notebook: notebook.as_ref(),
        highlight: view_state.highlight.as_deref(),
        character_encoding: view_state.encoding.as_deref(),
        document_engine: view_state.engine.as_deref(),
    };
    let payload = changeset_ajax::response(&rendering, &mut resources)?;
    // PHP saves the view state before it renders: the answer is made
    // before writing, so that it can't fall back to PHP afterwards.
    let response = ajax_answer(state, request_headers, &resources, payload)?;
    if let Some(pending) = pending {
        pending.save(state, viewer).await?;
    }
    Ok(response)
}

/// `process()` of a changeset PHP has no usable parse cache of: the
/// parse PHP computes before it caches it. A top-level render
/// (`top_level`, without inline comments) skips highlighting shielded
/// files.
async fn process_changeset<S: WebState>(
    state: &S,
    changeset: &Changeset,
    (top_level, language): (bool, Option<&str>),
) -> Result<ParseCache, PageError> {
    if state.config().truthy("events.listeners") {
        return Err(PageError::Fallback("event listeners"));
    }
    let engine = crate::syntax::engine(state.config())?;
    let command = crate::revision::diff_command();
    let generated_path = is_generated_path(state, &changeset.filename)?;
    let changeset = changeset.clone();
    let language = language.map(str::to_owned);
    tokio::task::spawn_blocking(move || {
        let parse = crate::changeset_parse::Parse {
            changeset: &changeset,
            is_text: matches!(changeset.file_type, FileType::Text | FileType::Symlink),
            generated_path,
            top_level,
            language: language.as_deref(),
        };
        crate::changeset_parse::process(&parse, &engine, &command)
    })
    .await
    .map_err(|error| PageError::Internal(Box::new(error)))?
}

/// Whether PHP picks the unified renderer (`newRenderer()`): the viewer's
/// renderer for the changeset, unified diffs everywhere, or the device's.
async fn is_one_up<S: WebState>(
    state: &S,
    viewer: &WebUser,
    view_state: &ViewState,
    device: Option<&str>,
) -> Result<bool, PageError> {
    let renderer = match &view_state.renderer {
        Some(renderer) => Some(renderer.clone()),
        None if prefers_unified(state, viewer).await? => Some("1up".to_owned()),
        None => device.map(str::to_owned),
    };
    Ok(renderer.as_deref() == Some("1up"))
}

/// The blocks of a notebook the Jupyter engine renders, from the texts
/// of its sides: highlighted with Pygments and aligned with `diff`.
async fn load_notebook<S: WebState>(
    state: &S,
    (old, new): (Option<String>, Option<String>),
) -> Result<changeset_ajax::Notebook, PageError> {
    let engine = crate::syntax::engine(state.config())?;
    let command = crate::revision::diff_command();
    tokio::task::spawn_blocking(move || {
        changeset_ajax::notebook(&engine, &command, (old.as_deref(), new.as_deref()))
    })
    .await
    .map_err(|error| PageError::Internal(Box::new(error)))?
}

/// What the parse shows Rust doesn't render: document engines (Jupyter
/// notebooks), before anything renders.
fn check_rendering(changeset: &Changeset, cache: &ParseCache) -> Result<(), PageError> {
    changeset_ajax::document_engine_keys(changeset, cache).map(|_| ())
}

/// The Ajax answer of a payload, with the metadata and the resources the
/// rendering used (`buildAjaxResponse()`).
fn ajax_answer<S: WebState>(
    state: &S,
    request_headers: &HeaderMap,
    resources: &crate::phui::Resources,
    payload: Value,
) -> Result<Response, PageError> {
    let map =
        crate::celerity::load().ok_or(PageError::Fallback("a Celerity map Rust can't read"))?;
    let answer = resources
        .ajax_answer(&map, state.config(), "default", payload)
        .ok_or(PageError::Fallback("resources Rust can't find"))?;
    let body = format!(
        "for (;;);{}",
        phab_conduit::json::encode(&Value::Object(answer))
    );
    let mut response = crate::datasource::ajax_response(state, request_headers, body);
    // PHP's markup, which the parity scripts compare.
    response.headers_mut().insert(
        header::HeaderName::from_static("x-phab-style"),
        HeaderValue::from_static("phabricator"),
    );
    Ok(response)
}

/// The inline comments the parser shows on a rendering of the changesets
/// `old` and `new` (as the adjustment engine gets them) whose left side
/// is `left` and right side `right` (a changeset and whether the side is
/// its new file: `setLeftSideCommentMapping()`,
/// `setRightSideCommentMapping()`), with the side each shows on, in the
/// order the controller found them; their markup (whose views number
/// their metadata in `resources` first, as the controller's markup engine
/// renders before the parser), the authors' names and what the views
/// need. The synthetic comments of lint messages (`lint`) come last.
async fn inline_comments<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (revision, lint): (&Revision, Vec<changeset_inlines::Inline>),
    (old, new): (&[changeset_inlines::Side], &[changeset_inlines::Side]),
    (left, right): ((i64, bool), (i64, bool)),
    resources: &mut crate::phui::Resources,
) -> Result<
    (
        Vec<(changeset_inlines::Inline, bool)>,
        changeset_inlines::Context,
    ),
    PageError,
> {
    let mut inlines = changeset_inlines::load(state, viewer, revision, old, new).await?;
    // The lint messages' comments come after the revision's.
    inlines.extend(lint);
    // `isCommentVisibleOnRenderedDiff()`, and which side.
    let shown: Vec<(changeset_inlines::Inline, bool)> = inlines
        .iter()
        .filter_map(|inline| {
            let at = (inline.changeset_id, inline.is_new_file);
            if at == right {
                Some((inline.clone(), true))
            } else if at == left {
                Some((inline.clone(), false))
            } else {
                None
            }
        })
        .collect();
    let names = changeset_inlines::names(state, &inlines).await?;
    let markup = changeset_inlines::markup(state, viewer, resources, &inlines).await?;
    // `render()` drops the void comments, with the drafts the viewer is
    // editing.
    let visible: Vec<changeset_inlines::Inline> =
        shown.iter().map(|(inline, _)| inline.clone()).collect();
    let drafts = changeset_inlines::versioned_drafts(state, viewer, &visible).await?;
    let shown: Vec<(changeset_inlines::Inline, bool)> = shown
        .into_iter()
        .filter(|(inline, _)| !changeset_inlines::is_void(inline, viewer, &drafts))
        .collect();
    let suggestions = changeset_inlines::suggestions(state, &shown).await?;
    let owner = revision.author_phid.clone();
    let context = changeset_inlines::Context {
        viewer: viewer.user.phid.clone(),
        can_mark_done: owner.as_ref() == Some(&viewer.user.phid),
        owner,
        names,
        markup,
        suggestions,
        side_unknown: false,
    };
    Ok((shown, context))
}

/// The CSRF token of a post, and the metadata block the answer numbers
/// its metadata in. PHP's controller checks no token; Rust leaves a post
/// without a valid one to PHP, as it may save the view state. The token
/// is `validateCSRF()`'s: the `__csrf__` parameter, or else the header
/// `JX.Workflow` sends it in (browsers' changeset loads have no
/// parameter). A logged-out visitor's post is answered whatever its token
/// (none, a stale one, or one of no session, as a crawler's): PHP checks
/// none, and their view state is ephemeral, so nothing is written for
/// them.
fn ajax_block<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
) -> Result<i64, PageError> {
    if request.is_post() && !viewer.is_anonymous() {
        let token = crate::workflow::csrf_token(request);
        if !viewer.is_valid_csrf_token(token, state.now())? {
            return Err(PageError::Fallback("invalid CSRF tokens"));
        }
    }
    request
        .str("__metablock__")
        .map_or(Ok(0), |block| {
            if block.is_empty() {
                Ok(0)
            } else {
                block.parse::<i64>()
            }
        })
        .map_err(|_| PageError::Fallback("unusual metadata blocks"))
}

/// Whether a changeset's file (`new` or old) is text without a binary
/// file.
fn is_text(changeset: &Changeset, new: bool) -> bool {
    let key = if new {
        "new:binary-phid"
    } else {
        "old:binary-phid"
    };
    changeset.file_type == FileType::Text
        && changeset
            .metadata
            .get(key)
            .is_none_or(serde_json::Value::is_null)
}

/// `getNewStateMetadata()` or `getOldStateMetadata()`: the metadata of
/// one side, without its prefix.
fn state_metadata(changeset: &Changeset, prefix: &str) -> Vec<(String, Value)> {
    changeset
        .metadata
        .as_object()
        .map(|map| {
            map.iter()
                .filter_map(|(key, value)| {
                    key.strip_prefix(prefix)
                        .map(|key| (key.to_owned(), value.clone()))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// `newComparisonChangeset()`: the changeset comparing `left`'s new file
/// with `right`'s, or with `left`'s old file. Its hunks come from
/// `diff`: call it from a blocking task.
pub(crate) fn comparison_changeset(
    left: &Changeset,
    right: Option<&Changeset>,
    command: &phab_diff::realign::DiffCommand,
) -> Result<Changeset, PageError> {
    let (right_data, right_properties, right_metadata, shared, filename) = match right {
        Some(right) => (
            right.make_new_file(),
            right.new_properties.clone(),
            state_metadata(right, "new:"),
            right,
            right.filename.clone(),
        ),
        None => (
            left.make_old_file(),
            left.old_properties.clone(),
            state_metadata(left, "old:"),
            left,
            left.filename.clone(),
        ),
    };
    let hunks = phab_diff::realign::changeset_hunks(&left.make_new_file(), &right_data, command)
        .map_err(|_| PageError::Fallback("comparisons whose diff fails"))?;
    let mut metadata = serde_json::Map::new();
    for (key, value) in state_metadata(left, "new:") {
        metadata.insert(format!("old:{key}"), value);
    }
    for (key, value) in right_metadata {
        metadata.insert(format!("new:{key}"), value);
    }
    // `$metadata + $shared_metadata`.
    if let Some(shared) = shared.metadata.as_object() {
        for (key, value) in shared {
            metadata.entry(key.clone()).or_insert_with(|| value.clone());
        }
    }
    Ok(Changeset {
        id: right.unwrap_or(left).id,
        phid: None,
        // The comparison has no diff ID: view states compare with 0.
        diff_id: 0,
        old_file: Some(left.filename.clone()),
        filename,
        away_paths: Vec::new(),
        change_type: ChangeType::Unknown(0),
        file_type: FileType::Unknown(0),
        metadata: Value::Object(metadata),
        old_properties: left.new_properties.clone(),
        new_properties: right_properties,
        add_lines: 0,
        del_lines: 0,
        hunks,
    })
}

/// Whether `differential.generated-paths` matches the path.
pub(crate) fn is_generated_path<S: WebState>(state: &S, path: &str) -> Result<bool, PageError> {
    let patterns = match state.config().value("differential.generated-paths") {
        None | Some(Value::Null) => return Ok(false),
        Some(Value::Array(patterns)) => patterns,
        Some(_) => {
            return Err(PageError::Fallback(
                "an unusual differential.generated-paths",
            ));
        }
    };
    for pattern in patterns {
        let regex = pattern
            .as_str()
            .and_then(|pattern| phab_remarkup::preg::compile_php(pattern.as_bytes()))
            .ok_or(PageError::Fallback("generated paths PHP can't compile"))?;
        if phab_remarkup::preg::captures_regex(&regex, path.as_bytes()).is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// What a comparison's parse gives: the comparison changeset, its parse
/// and `diffOriginals()`.
type ParsedComparison = (
    Changeset,
    ParseCache,
    Option<(BTreeSet<i64>, BTreeSet<i64>)>,
);

/// The comparison changeset of `left` and `right` and its parse, then
/// `diffOriginals()` of two diffs' changesets. Runs `diff` and Pygments:
/// call it from a blocking task.
fn parse_comparison(
    left: &Changeset,
    right: Option<&Changeset>,
    (engine, command): (
        &phab_remarkup::syntax::Engine,
        &phab_diff::realign::DiffCommand,
    ),
    (generated_path, top_level, language): (bool, bool, Option<&str>),
) -> Result<ParsedComparison, PageError> {
    let comparison = comparison_changeset(left, right, command)?;
    let parse = crate::changeset_parse::Parse {
        changeset: &comparison,
        is_text: false,
        generated_path,
        top_level,
        language,
    };
    let cache = crate::changeset_parse::process(&parse, engine, command)?;
    let Some(right) = right else {
        return Ok((comparison, cache, None));
    };
    // `diffOriginals()`: the hunks' texts compared.
    let text = |changeset: &Changeset| -> String {
        changeset
            .hunks
            .iter()
            .map(|hunk| hunk.changes.as_str())
            .collect()
    };
    let hunks = phab_diff::realign::changeset_hunks(&text(left), &text(right), command)
        .map_err(|_| PageError::Fallback("comparisons whose diff fails"))?;
    let highlights = phab_diff::parser::highlight_masks(&hunks, &left.hunks, &right.hunks)
        .map_err(|_| PageError::Fallback("comparisons PHP can't highlight"))?;
    Ok((comparison, cache, Some(highlights)))
}

/// [`parse_comparison()`] in a blocking task, with the highlighter and
/// the generated paths of the configuration; a top-level render
/// (`top_level`, without comments) skips highlighting shielded files.
async fn spawn_comparison<S: WebState>(
    state: &S,
    (left, right): (&Changeset, Option<&Changeset>),
    (top_level, language): (bool, Option<&str>),
) -> Result<ParsedComparison, PageError> {
    let engine = crate::syntax::engine(state.config())?;
    let command = crate::revision::diff_command();
    let filename = right.unwrap_or(left).filename.clone();
    let generated_path = is_generated_path(state, &filename)?;
    let (left, right) = (left.clone(), right.cloned());
    let language = language.map(str::to_owned);
    tokio::task::spawn_blocking(move || {
        parse_comparison(
            &left,
            right.as_ref(),
            (&engine, &command),
            (generated_path, top_level, language.as_deref()),
        )
    })
    .await
    .map_err(|error| PageError::Internal(Box::new(error)))?
}

/// What Harbormaster reported on the sides of a comparison: the lint
/// messages of the left side (a new file either way) then of the right,
/// and the right side's coverage.
async fn comparison_results<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (left, left_diff): (&Changeset, &VisibleDiff),
    right: Option<(&Changeset, &VisibleDiff)>,
) -> Result<(Vec<changeset_inlines::Inline>, Option<String>), PageError> {
    let results = build_results(state, viewer, left_diff, left).await?;
    let mut lint = lint_inlines(left, &results, 0)?;
    let Some((right, right_diff)) = right else {
        return Ok((lint, None));
    };
    let results = build_results(state, viewer, right_diff, right).await?;
    lint.extend(lint_inlines(right, &results, lint.len())?);
    Ok((lint, results.coverage))
}

/// The inline comments of both sides of a comparison: against its own old
/// file, the changeset shows its new file on the left and its old one on
/// the right; against another, both new files, which the adjustment
/// engine gets as new changesets only.
async fn comparison_comments<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (revision, lint): (&Revision, Vec<changeset_inlines::Inline>),
    (left, right): (&Changeset, Option<&Changeset>),
    resources: &mut crate::phui::Resources,
) -> Result<
    (
        Vec<(changeset_inlines::Inline, bool)>,
        changeset_inlines::Context,
    ),
    PageError,
> {
    let left_side = changeset_inlines::Side::of(left);
    let (old, new, mapping) = match right {
        None => (
            vec![left_side.clone()],
            vec![left_side],
            ((left.id, true), (left.id, false)),
        ),
        Some(right) => (
            Vec::new(),
            vec![left_side, changeset_inlines::Side::of(right)],
            ((left.id, true), (right.id, true)),
        ),
    };
    inline_comments(
        state,
        viewer,
        (revision, lint),
        (&old, &new),
        mapping,
        resources,
    )
    .await
}

/// The sides of a comparison (`$left` and `$right`, with the diffs of
/// the sides): the changeset `vs` against `changeset`, or `changeset`
/// against its own old file (`vs` of `-1`). Both must be text.
async fn comparison_sides<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (changeset, diff): (Changeset, VisibleDiff),
    vs: i64,
) -> Result<(Changeset, VisibleDiff, Option<(Changeset, VisibleDiff)>), PageError> {
    let (left, left_diff, right) = if vs == -1 {
        (changeset, diff, None)
    } else {
        let (vs_changeset, vs_diff) = load(state, viewer, vs).await?;
        (vs_changeset, vs_diff, Some((changeset, diff)))
    };
    if !is_text(&left, true)
        || right
            .as_ref()
            .map_or(!is_text(&left, false), |(right, _)| !is_text(right, true))
    {
        return Err(PageError::Fallback("changesets which aren't text"));
    }
    Ok((left, left_diff, right))
}

/// The Ajax answer of a comparison (`ref=<id>/<vs>`): the changeset `id`
/// against changeset `vs`, or against its own old file (`vs` of `-1`),
/// parsed and highlighted as PHP does on every request.
#[expect(
    clippy::too_many_lines,
    reason = "the comparison's Ajax answer in the controller's order"
)]
async fn comparison_ajax<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (request, request_headers): (&LoginRequest, &HeaderMap),
    (changeset, diff): (Changeset, VisibleDiff),
    (vs, reference, changes): (i64, String, &ViewStateChanges),
) -> Result<Response, PageError> {
    let block = ajax_block(state, viewer, request)?;
    if state.config().truthy("events.listeners") {
        return Err(PageError::Fallback("event listeners"));
    }
    let (left, left_diff, right) = comparison_sides(state, viewer, (changeset, diff), vs).await?;
    // The comparison belongs to the left side's diff.
    let revision = revision(state, viewer, &left_diff).await?;
    let container = revision
        .as_ref()
        .map_or_else(|| left_diff.phid.clone(), |revision| revision.phid.clone());
    // The comparison changeset's view state, with the request's changes,
    // saved once the answer is ready; the language the viewer picked
    // highlights the comparison.
    let filename = right
        .as_ref()
        .map_or(&left, |(right, _)| right)
        .filename
        .clone();
    let (view_state, pending) = changed_view_state(
        state,
        viewer,
        &container,
        (ViewKey::comparison(&filename), changes),
    )
    .await?;
    view_state.check_comparison()?;
    let (lint, coverage) = comparison_results(
        state,
        viewer,
        (&left, &left_diff),
        right.as_ref().map(|(right, diff)| (right, diff)),
    )
    .await?;
    let mut resources = crate::phui::Resources::new(block);
    let comments = if let Some(revision) = &revision {
        let found = comparison_comments(
            state,
            viewer,
            (revision, lint),
            (&left, right.as_ref().map(|(right, _)| right)),
            &mut resources,
        )
        .await;
        // PHP's exception, as for the changeset's own answer.
        Some(match found {
            Err(error) => return comments_failed(state, viewer, pending, error).await,
            Ok(found) => found,
        })
    } else {
        lint_without_revision(&lint)?;
        None
    };
    let has_comments = comments
        .as_ref()
        .is_some_and(|(inlines, _)| !inlines.is_empty());
    let prefixes = match &right {
        Some((right, _)) => (format!("C{}NL", left.id), format!("C{}NL", right.id)),
        None => (format!("C{}NL", left.id), format!("C{}OL", left.id)),
    };
    let range = changeset_ajax::parse_range(request.str("range"));
    let is_top_level = range.0.is_none() && range.1.is_none();
    let (comparison, cache, highlights) = spawn_comparison(
        state,
        (&left, right.as_ref().map(|(right, _)| right)),
        (
            is_top_level && !has_comments,
            view_state.highlight.as_deref(),
        ),
    )
    .await?;
    let one_up = is_one_up(state, viewer, &view_state, request.str("device")).await?;
    check_rendering(&comparison, &cache)?;
    let request = changeset_ajax::Request { reference, range };
    let comparison_view = changeset_ajax::Comparison {
        prefixes,
        highlights,
    };
    let shown = comments
        .as_ref()
        .map(|(inlines, context)| changeset_ajax::Comments {
            inlines: inlines.clone(),
            context,
        });
    let rendering = Rendering {
        changeset: &comparison,
        cache: &cache,
        request: &request,
        encoding: None,
        is_hidden: view_state.is_hidden,
        comparison: Some(&comparison_view),
        comments: shown.as_ref(),
        one_up,
        coverage: coverage.as_deref(),
        notebook: None,
        highlight: view_state.highlight.as_deref(),
        character_encoding: view_state.encoding.as_deref(),
        document_engine: view_state.engine.as_deref(),
    };
    let payload = changeset_ajax::response(&rendering, &mut resources)?;
    let response = ajax_answer(state, request_headers, &resources, payload)?;
    if let Some(pending) = pending {
        pending.save(state, viewer).await?;
    }
    Ok(response)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn references_name_one_changeset() {
        assert_eq!(parse_reference("12").unwrap(), (12, 0));
        assert_eq!(parse_reference("12/0").unwrap(), (12, 0));
        assert_eq!(parse_reference("12/13").unwrap(), (12, 13));
        assert_eq!(parse_reference("12/-1").unwrap(), (12, -1));
        assert!(parse_reference("12/-2").is_err());
        assert!(parse_reference("x").is_err());
    }

    fn changeset(id: i64, diff_id: i64, filename: &str) -> Changeset {
        Changeset {
            id,
            phid: None,
            diff_id,
            old_file: None,
            filename: filename.to_owned(),
            away_paths: Vec::new(),
            change_type: ChangeType::Change,
            file_type: FileType::Text,
            metadata: Value::Null,
            old_properties: Value::Null,
            new_properties: Value::Null,
            add_lines: 0,
            del_lines: 0,
            hunks: Vec::new(),
        }
    }

    #[test]
    fn engines_the_viewer_picks_are_saved_and_render_as_builtin() {
        let first = changeset(1, 1, "dom/base/Element.cpp");
        let mut stored = json!([]);
        let pick = |engine: &str| ViewStateChanges {
            engine: Some(engine.to_owned()),
            ..ViewStateChanges::default()
        };
        assert!(
            pick("source")
                .apply(&mut stored, ViewKey::of(&first), 100)
                .unwrap()
        );
        let state = read_view_state(&stored, ViewKey::of(&first)).unwrap();
        assert_eq!(state.engine.as_deref(), Some("source"));
        assert!(state.picks_builtin_engine().unwrap());
        // An empty key is no engine; Jupyter's, which diffs, is PHP's.
        assert!(
            pick("")
                .apply(&mut stored, ViewKey::of(&first), 200)
                .unwrap()
        );
        let state = read_view_state(&stored, ViewKey::of(&first)).unwrap();
        assert_eq!(state.engine.as_deref(), Some(""));
        assert!(!state.picks_builtin_engine().unwrap());
        assert!(
            pick("jupyter")
                .apply(&mut stored, ViewKey::of(&first), 300)
                .unwrap()
        );
        let state = read_view_state(&stored, ViewKey::of(&first)).unwrap();
        assert!(state.picks_builtin_engine().is_err());
        // A value PHP never stores goes to PHP.
        let odd =
            json!({"changesets": {"QGKStjd4dOvU": {"engine": {"1": {"value": 1, "epoch": 1}}}}});
        assert!(read_view_state(&odd, ViewKey::of(&first)).is_err());
    }

    #[test]
    fn view_state_changes_are_saved_as_php_saves_them() {
        let first = changeset(1, 1, "dom/base/Element.cpp");
        let changes = ViewStateChanges {
            renderer: Some("1up".to_owned()),
            hidden: Some(1),
            discard: true,
            ..ViewStateChanges::default()
        };
        let mut stored = json!([]);
        assert!(
            changes
                .apply(&mut stored, ViewKey::of(&first), 100)
                .unwrap()
        );
        // `PhabricatorHash::digestForIndex('dom/base/Element.cpp')`.
        assert_eq!(
            phab_core::php::json_encode(&stored),
            "{\"changesets\":{\"QGKStjd4dOvU\":{\"renderer\":{\"1\":{\"value\":\"1up\",\
             \"epoch\":100,\"diffID\":1,\"changesetID\":1}},\"hidden\":{\"1\":{\"value\":1,\
             \"epoch\":100,\"diffID\":1,\"changesetID\":1}}}}}"
        );
        let state = read_view_state(&stored, ViewKey::of(&first)).unwrap();
        assert_eq!(state.renderer.as_deref(), Some("1up"));
        assert!(state.is_hidden);
        // The same values again change nothing.
        assert!(
            !changes
                .apply(&mut stored, ViewKey::of(&first), 200)
                .unwrap()
        );
        // A later diff's changeset of the same path adds its own entry,
        // and the hidden state of the older diff no longer hides it.
        let later = changeset(5, 3, "dom/base/Element.cpp");
        assert!(
            !read_view_state(&stored, ViewKey::of(&later))
                .unwrap()
                .is_hidden
        );
        let show = ViewStateChanges {
            hidden: Some(0),
            ..ViewStateChanges::default()
        };
        assert!(show.apply(&mut stored, ViewKey::of(&later), 300).unwrap());
        assert_eq!(
            stored["changesets"]["QGKStjd4dOvU"]["hidden"]
                .as_object()
                .unwrap()
                .keys()
                .collect::<Vec<_>>(),
            ["1", "5"]
        );
        // Stored states PHP keeps elsewhere stay as they are.
        let mut other = json!({"engine": "default"});
        assert!(show.apply(&mut other, ViewKey::of(&first), 300).unwrap());
        assert_eq!(other["engine"], "default");
        assert!(
            show.apply(&mut json!("text"), ViewKey::of(&first), 300)
                .is_err()
        );
    }

    #[test]
    fn the_last_entry_by_epoch_wins() {
        let properties = json!({"renderer": {
            "5": {"value": "1up", "epoch": 20},
            "4": {"value": "2up", "epoch": 10},
        }});
        let entries = property_entries(&properties, "renderer");
        assert_eq!(entries.last().unwrap()["value"], "1up");
    }
}
