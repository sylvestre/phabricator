//! The history of a branch in the Phabricator style
//! (`DiffusionHistoryController` with `DiffusionCommitGraphView`): the
//! graph of the commits next to their items, one list per commit with the
//! day's header on the first commit of each day, each item with its menu
//! ("Browse Repository", the builds and the audit), its author and the
//! revisions the viewer sees.
//!
//! The history of a path has the path's links as its header and no graph.
//!
//! The comparisons of two refs (`DiffusionCompareController`) show the
//! same graph, of the commits on the head but not on the other ref
//! ([`compare()`]).
//!
//! Left to PHP (`421`), on top of what [`super::phabricator::check()`]
//! leaves it: query strings but `?offset=` (whose pager is
//! `PHUIPagerView`'s), commits which are still importing, and authors who aren't users. Commits
//! Diffusion hasn't discovered yet read "Discovering…", as in PHP.

use std::collections::HashMap;

use axum::http::HeaderMap;
use axum::response::Response;
use phab_app_diffusion::history_query::HistoryQuery;
use phab_app_diffusion::query::Query;
use phab_core::{Phid, PhidType};
use serde_json::{Value, json};

use super::commits::{self, Commit, Identifiers};
use super::phabricator::{self, Last};
use super::{Context, Link, PAGE_SIZE, local_name};
use crate::error::PageError;
use crate::harbormaster::status;
use crate::phui::fuel::{HandleItem, MapItem, MapValue, MenuItem};
use crate::phui::page::Chrome;
use crate::phui::views::{Icon, ObjectItem, ObjectList};
use crate::phui::{Attrs, Resources, TagView, javelin_tag, phutil_tag};
use crate::state::WebState;
use crate::viewer::WebUser;

/// `addBuildAction()`: the buildable's status, or "No Builds".
fn build_item(buildable: Option<&(String, i64)>) -> MenuItem {
    let (status, uri) = match buildable {
        Some((name, id)) => (status::buildable(name), Some(format!("/B{id}"))),
        None => (status::no_builds(), None),
    };
    MenuItem {
        name: status.name,
        disabled: uri.is_none(),
        uri,
        icon: Some(Icon::new(format!("{} {}", status.icon, status.color))),
        background: None,
    }
}

/// `addAuditAction()`: the commit's audit status, disabled without
/// audits.
fn audit_item(context: &Context, commit: &Commit) -> MenuItem {
    let (name, icon, color) = commits::audit_status(&commit.audit_status);
    let none = commit.audit_status == "none";
    let (color, uri) = if none {
        ("grey", None)
    } else {
        (
            color,
            Some(context.repository.commit_uri(&commit.identifier)),
        )
    };
    MenuItem {
        name: name.to_owned(),
        uri,
        icon: Some(Icon::new(format!("{icon} {color}"))),
        disabled: none,
        background: Some(color),
    }
}

/// `DiffusionPathChange::newFromConduit()` of a history: each change's
/// commit and the epoch of its commit, if any.
pub(super) fn path_changes(changes: &Value) -> Vec<(String, Option<i64>)> {
    changes
        .as_array()
        .map(|changes| {
            changes
                .iter()
                .filter_map(|change| {
                    let hash = change.get("commitIdentifier")?.as_str()?.to_owned();
                    let epoch = change
                        .get("commit")
                        .and_then(|commit| commit.get("epoch"))
                        .and_then(|epoch| match epoch {
                            Value::String(text) => text.parse().ok(),
                            other => other.as_i64(),
                        });
                    Some((hash, epoch))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The handles of the commits' `authors`, by PHID.
async fn author_handles<S: WebState>(
    state: &S,
    viewer: &WebUser,
    authors: &[Phid],
) -> Result<HashMap<Phid, HandleItem>, PageError> {
    let mut unique = authors.to_vec();
    unique.sort();
    unique.dedup();
    let refs = crate::object_curtain::load_user_refs(state, viewer, &unique).await?;
    let refs = unique
        .iter()
        .cloned()
        .zip(refs)
        .map(|(phid, user_ref)| {
            let item = HandleItem {
                icon: Some(Icon::image(user_ref.image.clone(), None)),
                link: user_ref.handle.plain_link(),
            };
            (phid, item)
        })
        .collect();
    Ok(refs)
}

/// `DiffusionCommitGraphView::newObjectItemViews()` of these commits:
/// their items with the menu, the author and the revisions, which render
/// with their list; commits Rust can't show go to PHP.
#[expect(
    clippy::too_many_lines,
    reason = "the items of known commits, then of those Diffusion hasn't discovered"
)]
pub(super) async fn graph_items<S: WebState>(
    state: &S,
    viewer: &WebUser,
    context: &Context,
    hashes: &[String],
) -> Result<Vec<ObjectItem>, PageError> {
    let loaded = commits::load(
        state.database(),
        context.repository.id,
        Identifiers::Exact(hashes),
    )
    .await?;
    let by_hash: HashMap<&str, &Commit> = loaded
        .iter()
        .map(|commit| (commit.identifier.as_str(), commit))
        .collect();
    // Commits Diffusion hasn't discovered yet are `None`.
    let mut entries = Vec::new();
    for hash in hashes {
        let commit = by_hash.get(hash.as_str()).copied();
        if commit.is_some_and(|commit| !commit.has_flags(1 | 2)) {
            return Err(PageError::Fallback("commits still importing"));
        }
        entries.push((hash, commit));
    }
    let commit_phids: Vec<Phid> = entries
        .iter()
        .filter_map(|(_, commit)| commit.map(|commit| commit.phid.clone()))
        .collect();
    let mut revisions = super::commit_list::revision_items(state, viewer, &commit_phids).await?;
    let mut authors = Vec::new();
    for (_, commit) in &entries {
        let Some(commit) = commit else {
            continue;
        };
        // Users and identities; raw names (no identity, as before
        // identities existed) stay PHP's.
        let author = commit
            .author_display_phid()
            .filter(|phid| {
                phid.phid_type() == PhidType::USER || phid.phid_type() == super::hovercard::IDENTITY
            })
            .ok_or(PageError::Fallback(
                "commit authors who aren't users or identities",
            ))?;
        authors.push(author);
    }
    let (users, identities): (Vec<Phid>, Vec<Phid>) = authors
        .iter()
        .cloned()
        .partition(|phid| phid.phid_type() == PhidType::USER);
    let mut identities = identities;
    identities.sort();
    identities.dedup();
    let mut refs = author_handles(state, viewer, &users).await?;
    refs.extend(super::commit_list::identity_items(state, &identities).await?);
    let found: Vec<&Commit> = loaded.iter().collect();
    let builds = super::history::buildables(state, viewer, &context.scope, &found).await?;
    let mut items = Vec::new();
    let mut authors = authors.iter();
    for (hash, commit) in &entries {
        let mut menu = vec![MenuItem {
            name: "Browse Repository".to_owned(),
            uri: Some(context.uri(
                "browse",
                Link {
                    commit: Some(hash),
                    ..Link::default()
                },
            )),
            icon: Some(Icon::new("fa-folder-open-o bluegrey")),
            ..MenuItem::default()
        }];
        let Some(commit) = commit else {
            // `getCommitDescription()` of a commit not discovered yet:
            // disabled, without builds, audit or properties.
            if builds.is_some() {
                menu.push(build_item(None));
            }
            menu.push(MenuItem {
                name: "No Audit".to_owned(),
                uri: None,
                icon: Some(Icon::new("fa-times grey")),
                disabled: true,
                background: Some("grey"),
            });
            items.push(ObjectItem {
                object_name: Some(local_name(&context.repository, hash)),
                header_html: Some("<em>Discovering\u{2026}</em>".to_owned()),
                title_html: true,
                href: Some(context.repository.commit_uri(hash)),
                disabled: true,
                map_views: vec![Vec::new()],
                menu,
                ..ObjectItem::default()
            });
            continue;
        };
        if let Some(builds) = &builds {
            menu.push(build_item(builds.get(&commit.phid)));
        }
        menu.push(audit_item(context, commit));
        let author = authors
            .next()
            .ok_or(PageError::Fallback("commit authors Rust can't show"))?;
        let author = refs
            .get(author)
            .cloned()
            .ok_or(PageError::Fallback("commit authors Rust can't show"))?;
        let mut properties = vec![MapItem {
            name: "Author".to_owned(),
            value: MapValue::Handles(vec![author]),
        }];
        if let Some(revisions) = revisions.remove(&commit.phid) {
            properties.push(MapItem {
                name: "Revisions".to_owned(),
                value: MapValue::Handles(revisions),
            });
        }
        items.push(ObjectItem {
            object_name: Some(local_name(&context.repository, hash)),
            header: commit.summary.clone(),
            href: Some(context.repository.commit_uri(hash)),
            disabled: commit.has_flags(commits::IMPORTED_UNREACHABLE),
            map_views: vec![properties],
            menu,
            ..ObjectItem::default()
        });
    }
    Ok(items)
}

/// Which graph `DiffusionCommitGraphView` draws.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Graph {
    /// Every parent (the history of a branch).
    All,
    /// The parents among the commits shown (`setFilterParents()`, the
    /// comparisons).
    Filtered,
    /// None (`setParents()` not called: the history of a path).
    None,
}

/// `DiffusionCommitGraphView::render()` of a page of `changes`, the
/// first and last ones or not (`setIsHead()`, `setIsTail()`), whose items
/// are `items`: the
/// graph of `result`'s parents (see [`Graph`]), then each commit's list,
/// with the day's header on the first commit of each day.
fn graph_table(
    resources: &mut Resources,
    chrome: &Chrome,
    result: &Value,
    (changes, items): (&[(String, Option<i64>)], Vec<ObjectItem>),
    (graph_kind, is_head, is_tail): (Graph, bool, bool),
) -> String {
    // A commit Diffusion hasn't discovered has no date:
    // `phabricator_date()` is empty, and so is its header.
    let epochs: Vec<Option<i64>> = changes.iter().map(|(_, epoch)| *epoch).collect();
    let mut parents = match graph_kind {
        Graph::None => Vec::new(),
        Graph::All | Graph::Filtered => super::graph::parents_of(result),
    };
    if graph_kind == Graph::Filtered {
        super::graph::filter_parents(&mut parents);
    }
    let mut graph = Vec::new();
    if !parents.is_empty() {
        let (rows, count) = super::graph::render(&parents, is_head, is_tail);
        for row in rows {
            graph.push(javelin_tag(
                resources,
                "div",
                Attrs::new().with("sigil", "commit-graph").with(
                    "meta",
                    json!({"line": row.line, "split": row.split, "join": row.join}),
                ),
                Some(""),
            ));
        }
        resources.init_behavior_with(
            "diffusion-commit-graph",
            json!({"count": count, "height": null}),
        );
    }
    let mut last_date = None;
    let mut rows = String::new();
    for (index, (epoch, item)) in epochs.iter().zip(items).enumerate() {
        let date = epoch
            .filter(|epoch| *epoch != 0)
            .map_or_else(String::new, |epoch| chrome.date(epoch));
        let header = (last_date.as_ref() != Some(&date) && !date.is_empty()).then(|| date.clone());
        last_date = Some(date);
        let list = ObjectList {
            items: vec![item],
            flush: true,
            header,
            ..ObjectList::default()
        }
        .render(resources);
        let mut cells = String::new();
        if let Some(path) = graph.get(index) {
            cells.push_str(&phutil_tag(
                "td",
                &Attrs::new().with("class", "diffusion-commit-graph-path-cell"),
                Some(path),
            ));
        }
        cells.push_str(&phutil_tag(
            "td",
            &Attrs::new().with("class", "diffusion-commit-graph-content-cell"),
            Some(&list),
        ));
        rows.push_str(&phutil_tag("tr", &Attrs::new(), Some(&cells)));
    }
    phutil_tag(
        "table",
        &Attrs::new().with("class", "diffusion-commit-graph-table"),
        Some(&rows),
    )
}

/// The comparison of `head` and `against` in the Phabricator style
/// (`DiffusionCompareController` once both refs resolve to different
/// commits): the commits on `head` but not on `against`, or "Up To
/// Date", with the curtain's "Reverse Comparison" and "Compare
/// Against...".
#[expect(
    clippy::too_many_lines,
    reason = "the controller's steps, then the graph and the pager, in PHP's order"
)]
pub(super) async fn compare<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    context: Context,
    (head, against): (&str, &str),
) -> Result<Response, PageError> {
    let result = context
        .call(
            &Query(HistoryQuery),
            json!({
                "commit": head,
                "against": against,
                "path": context.path,
                "offset": 0,
                "limit": PAGE_SIZE + 1,
            }),
        )
        .await?;
    let changes = path_changes(result.get("pathChanges").unwrap_or(&Value::Null));
    if changes.len() > usize::try_from(PAGE_SIZE).unwrap_or(usize::MAX) {
        return Err(PageError::Fallback("more than a page of commits"));
    }
    let hashes: Vec<String> = changes.iter().map(|(hash, _)| hash.clone()).collect();
    let items = if hashes.is_empty() {
        Vec::new()
    } else {
        graph_items(state, viewer, &context, &hashes).await?
    };
    let chrome = phabricator::chrome(state, viewer, headers).await?;

    let mut resources = Resources::new(0);
    // `loadDiffusionContext()`, then the controller.
    resources.require("diffusion-repository-css");
    resources.require("diffusion-css");
    Chrome::will_render(&mut resources);
    // `newCurtainView()` gives the action list its ID.
    let action_list_id = resources.unique_id();
    let main = if changes.is_empty() {
        // `renderStatusMessage()`.
        let message = format!(
            "There are no commits on <strong>{}</strong> that are not already on <strong>{}</strong>.",
            crate::diff_html::escape(head),
            crate::diff_html::escape(against)
        );
        crate::phui::layout::info_view_icon_flush(
            &mut resources,
            "notice",
            Some("Up To Date"),
            Some(&message),
            true,
        )
    } else {
        let shown = (changes.as_slice(), items);
        graph_table(
            &mut resources,
            &chrome,
            &result,
            shown,
            (Graph::Filtered, true, true),
        )
    };
    let actions = vec![
        crate::phui::views::Action {
            icon: Some("fa-refresh".to_owned()),
            ..crate::phui::views::Action::link(
                "Reverse Comparison",
                context.compare_uri(Some(against), Some(head)),
            )
        },
        crate::phui::views::Action {
            icon: Some("fa-code-fork".to_owned()),
            workflow: true,
            ..crate::phui::views::Action::link(
                "Compare Against...",
                context.compare_uri(Some(head), None),
            )
        },
    ];
    let side = crate::phui::views::curtain(&mut resources, &action_list_id, &actions, &[]);
    let header = crate::phui::views::Header {
        text_html: Some(format!(
            "Changes on <em>{}</em> but not <em>{}</em>",
            crate::diff_html::escape(head),
            crate::diff_html::escape(against)
        )),
        action_list_id: Some(action_list_id),
        ..crate::phui::views::Header::default()
    }
    .render(&mut resources);
    let body = crate::phui::views::two_column(&mut resources, &[], &main, &side, &header);
    let page = crate::phui::page::Page {
        title: format!(
            "{} \u{b7} {}",
            context.repository.name,
            context.repository.display_name()
        ),
        application: &super::search::DIFFUSION,
        crumb_actions: Vec::new(),
        crumbs: phabricator::crumbs(&context, &Last::View("Compare")),
        crumbs_border: true,
        nav: None,
        application_menu: Vec::new(),
        classes: Vec::new(),
    };
    let html = chrome.render(&mut resources, state.config(), &page, &body, headers)?;
    Ok(crate::phui::page::html_response(
        state.config(),
        headers,
        state.now(),
        html,
    ))
}

/// `GET /source/<x>/history/<branch>/` in the Phabricator style.
#[expect(
    clippy::too_many_lines,
    reason = "the controller's steps, then the graph and the pager, in PHP's order"
)]
pub(super) async fn render<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    context: Context,
    query: Option<&str>,
) -> Result<Response, PageError> {
    // `PHUIPagerView::readFromRequest()`: `?offset=`, the only parameter
    // the page reads.
    let offset = super::offset(query)?;
    if offset > i64::from(i32::MAX) {
        return Err(PageError::Fallback("a huge offset"));
    }
    phabricator::check(&context, None)?;
    let result = context
        .call(
            &Query(HistoryQuery),
            json!({
                "commit": context.commit().await?,
                "path": context.path,
                "offset": offset,
                "limit": PAGE_SIZE + 1,
            }),
        )
        .await?;
    let mut changes = path_changes(result.get("pathChanges").unwrap_or(&Value::Null));
    // `sliceResults()`.
    let page_size = usize::try_from(PAGE_SIZE).unwrap_or(usize::MAX);
    let has_more = changes.len() > page_size;
    changes.truncate(page_size);
    // A history without commits (a path the commit doesn't have yet) draws
    // an empty graph, as PHP's view does; an empty page past the end (its
    // pager) stays PHP's.
    if changes.is_empty() && offset > 0 {
        return Err(PageError::Fallback("a history page past the end"));
    }
    let hashes: Vec<String> = changes.iter().map(|(hash, _)| hash.clone()).collect();
    let items = graph_items(state, viewer, &context, &hashes).await?;
    let chrome = phabricator::chrome(state, viewer, headers).await?;

    let mut resources = Resources::new(0);
    // `loadDiffusionContext()`, then the controller.
    resources.require("diffusion-repository-css");
    resources.require("diffusion-css");
    Chrome::will_render(&mut resources);

    // `render()`: the graph renders first, then the rows.
    // A path's history has no graph: the commits which didn't touch the
    // path are missing from it.
    let graph_kind = if context.path.is_empty() {
        Graph::All
    } else {
        Graph::None
    };
    let mut footer = graph_table(
        &mut resources,
        &chrome,
        &result,
        (&changes, items),
        (graph_kind, offset == 0, !has_more),
    );
    // The pager, in its box.
    resources.require("phui-box-css");
    let pager = {
        resources.require("phui-pager-css");
        // The request's URI, with `offset` replaced.
        let path = context.current.split('?').next().unwrap_or_default();
        let links = crate::system::fulltext::pager_links(
            path,
            usize::try_from(offset).unwrap_or_default(),
            page_size,
            has_more,
        );
        let mut buttons = String::new();
        for (label, href, current) in links {
            // Without an icon, `iconFirst` is unset: "icon-last"; the
            // link's class is empty but for the current page.
            buttons.push_str(
                &crate::phui::views::Button {
                    text: Some(label),
                    color: Some("grey"),
                    icon_last: true,
                    ..crate::phui::views::Button::link(href)
                }
                .class("mml")
                .class(if current { "current" } else { "" })
                .render(&mut resources),
            );
        }
        phutil_tag(
            "div",
            &Attrs::new().with("class", "phui-pager-view"),
            Some(&buttons),
        )
    };
    footer.push_str(
        &TagView {
            classes: vec!["mlb".to_owned()],
            ..TagView::default()
        }
        .render(
            &mut resources,
            "div",
            Attrs::new().with("class", "phui-box"),
            Some(&pager),
        ),
    );

    // The two-column view renders its header before its tabs.
    // `buildHeader()`: the path's links, if any, and the symbolic commit's
    // tag (`renderSymbolicCommit()`) after the branch's.
    let mut header = phabricator::header(&context, "History", "fa-clock-o");
    if !context.path.is_empty() {
        header.text_html = Some(phabricator::path_links(&context, "history"));
    }
    if let Some(commit) = context
        .commit
        .as_deref()
        .filter(|commit| phab_core::php::is_truthy_str(commit))
    {
        header.tags.push(phabricator::symbolic_tag(commit));
    }
    let header = header.render(&mut resources);
    let tabs = phabricator::tabs(&mut resources, &context, "history");
    let body = crate::phui::views::two_column_tabs(&mut resources, &header, &tabs, &footer);
    let crumbs = phabricator::crumbs(&context, &Last::View("History"));
    phabricator::render(
        state,
        headers,
        &chrome,
        &mut resources,
        (
            &context,
            "History",
            crumbs,
            vec!["diffusion-history-view".to_owned()],
        ),
        &body,
    )
}
