//! `/differential/`, its builtin queries, the queries people saved and
//! the advanced search (see [`crate::revision_queries`]) in the
//! Phabricator style:
//! `DifferentialRevisionSearchEngine` on [`crate::search_page`], with the
//! results grouped by bucket or listed by `DifferentialRevisionListView`.
//!
//! Left to PHP (`421`), on top of what [`crate::queue`] and
//! [`crate::search_page`] leave it: the new user view of `/differential/`
//! without results, lists with more than a page of results, and handles
//! Rust can't render like PHP (reviewers who aren't users or visible
//! projects, disabled or away users).

use std::collections::{HashMap, HashSet};

use axum::http::HeaderMap;
use axum::response::Response;
use phab_app_differential::buckets::Bucket;
use phab_app_differential::storage::{self, Revision};
use phab_core::Phid;
use phab_db::{DbError, rows};
use serde_json::{Value, json};

use crate::error::PageError;
use crate::hovercard::Handle;
use crate::phui::form::{Control, Token};
use crate::phui::page::{Chrome, DIFFERENTIAL};
use crate::phui::views::{
    Attribute, Button, CrumbAction, DeferredPiece, Icon, ListItem, ObjectBox, ObjectItem,
    ObjectList,
};
use crate::phui::{Attrs, Resources, javelin_tag_lazy, phutil_tag};
use crate::queue;
use crate::revision_queries::RevisionQuery;
use crate::search_page::{self, Engine, Saved};
use crate::state::WebState;
use crate::viewer::WebUser;

/// `PhabricatorObjectHasDraftEdgeType::EDGECONST`.
const HAS_DRAFT: i64 = 64;
/// `DifferentialRevisionDependsOnRevisionEdgeType::EDGECONST`.
const DEPENDS_ON: i64 = 5;

fn internal(error: impl std::error::Error + Send + Sync + 'static) -> PageError {
    PageError::Internal(Box::new(error))
}

/// `DifferentialRevisionSearchEngine`.
pub(crate) const ENGINE: Engine = Engine {
    class: "DifferentialRevisionSearchEngine",
    base: "/differential/",
    application_uri: "/differential/",
    parent_crumbs: &[],
    application: &DIFFERENTIAL,
    builtins: crate::search_engines::REVISIONS,
    can_export: true,
    can_use_in_panel: true,
    menu_crumb_actions: false,
    application_crumb: None,
    more_navigation: &[],
};

/// `buildApplicationMenu()` of Differential's pages: the revision
/// search engine's navigation, with the queries the viewer saved or
/// reordered (`addNavigationItems()`; pinned queries change only the
/// default one).
pub(crate) async fn application_menu<S: WebState>(
    state: &S,
    viewer: &WebUser,
) -> Result<Vec<ListItem>, PageError> {
    let named = search_page::load_named_queries(state, viewer).await?;
    Ok(ENGINE.viewer_navigation(&named, None, viewer.is_anonymous()))
}

/// The bucket of a builtin query.
fn bucket(key: &str) -> Option<Bucket> {
    match key {
        "active" => Some(Bucket::RequiredAction),
        "action-with-needs-changes" => Some(Bucket::WithNeedsChanges),
        "action-not-accepted" => Some(Bucket::NotAccepted),
        _ => None,
    }
}

/// `DifferentialRevisionStatus`: icon, color and name.
pub(crate) fn status(status: &str) -> (&'static str, &'static str, &'static str) {
    match status {
        "needs-review" => ("fa-code", "grey", "Needs Review"),
        "needs-revision" => ("fa-refresh", "red", "Needs Revision"),
        "changes-planned" => ("fa-headphones", "red", "Changes Planned"),
        "accepted" => ("fa-check", "green", "Accepted"),
        "published" => ("fa-check-square-o", "black", "Closed"),
        "abandoned" => ("fa-plane", "black", "Abandoned"),
        _ => ("fa-spinner", "pink", "Draft"),
    }
}

/// What a list shows of a revision, beyond the revision.
struct Facts {
    /// `lines.added` and `lines.removed`, when the revision has them.
    lines: HashMap<Phid, (i64, i64)>,
    drafts: HashSet<Phid>,
    /// The viewer's flags: their color.
    flags: HashMap<Phid, i64>,
    unlanded: HashSet<Phid>,
    conflicts: HashSet<Phid>,
    handles: HashMap<Phid, Handle>,
    /// The reviewers the viewer can't see, with the names their handles
    /// show.
    restricted: HashMap<Phid, String>,
}

/// `getRevisionScaleGlyphs()`.
fn scale_glyphs(added: i64, removed: i64) -> String {
    let all = added + removed;
    if all == 0 {
        return " ".repeat(7);
    }
    let mut n = 1;
    for (size, count) in [(20, 2), (50, 3), (150, 4), (375, 5), (1000, 6), (2500, 7)] {
        if size <= all {
            n = count;
        } else {
            break;
        }
    }
    let ratio = |count: i64| {
        #[expect(clippy::cast_precision_loss, reason = "line counts")]
        let value = (count as f64 / all as f64 * f64::from(n)).ceil();
        #[expect(clippy::cast_possible_truncation, reason = "at most 7")]
        let value = value as i64;
        value
    };
    let mut add_n = ratio(added);
    let mut rem_n = ratio(removed);
    let n = i64::from(n);
    while add_n + rem_n > n {
        if add_n > 1 {
            add_n -= 1;
        } else {
            rem_n -= 1;
        }
    }
    let repeat = |text: &str, count: i64| text.repeat(usize::try_from(count).unwrap_or(0));
    format!(
        "{}{}{}",
        repeat("+", add_n),
        repeat("-", rem_n),
        repeat(" ", 7 - n)
    )
}

/// `renderRevisionSize()`.
fn revision_size(resources: &mut Resources, added: i64, removed: i64) -> String {
    let glyphs = scale_glyphs(added, removed);
    let plus_count = glyphs.matches('+').count();
    let total = added + removed;
    let mut classes = vec!["differential-revision-size"];
    let mut tip = vec![format!("{} Lines", crate::system::thousands(total))];
    if plus_count <= 1 {
        classes.push("differential-revision-small");
        tip.push("Smaller Change".to_owned());
    }
    if plus_count >= 4 {
        classes.push("differential-revision-large");
        tip.push("Larger Change".to_owned());
    }
    javelin_tag_lazy(
        resources,
        "span",
        Attrs::new()
            .with("class", classes.join(" "))
            .with("sigil", "has-tooltip")
            .with(
                "meta",
                json!({ "tip": tip.join(" \u{b7} "), "align": "E", "size": 400 }),
            ),
        |resources| {
            Some(
                glyphs
                    .chars()
                    .map(|glyph| {
                        Icon::new(match glyph {
                            '+' => "fa-plus",
                            '-' => "fa-minus",
                            _ => "fa-square-o invisible",
                        })
                        .render(resources)
                    })
                    .collect(),
            )
        },
    )
}

/// `DifferentialRevisionListView::render()` up to the items, which render
/// with their list: the sizes and dates render now.
fn build_items(
    resources: &mut Resources,
    chrome: &Chrome,
    revisions: &[Revision],
    facts: &Facts,
) -> Vec<ObjectItem> {
    resources.init_behavior("phabricator-tooltips");
    resources.require("aphront-tooltip-css");
    let mut items = Vec::new();
    for revision in revisions {
        let mut item = ObjectItem::default();
        if let Some(color) = facts.flags.get(&revision.phid) {
            item.head_icons = phutil_tag(
                "div",
                &Attrs::new().with(
                    "class",
                    format!("phabricator-flag-icon phabricator-flag-color-{color}"),
                ),
                Some(""),
            );
        }
        item.object_name = Some(format!("D{}", revision.id));
        item.header.clone_from(&revision.title);
        item.href = Some(format!("/D{}", revision.id));
        if let Some((added, removed)) = facts.lines.get(&revision.phid) {
            item.attributes
                .push(Attribute::Html(revision_size(resources, *added, *removed)));
        }
        if facts.drafts.contains(&revision.phid) {
            let icon = Icon::new("fa-comment yellow")
                .sigil("has-tooltip")
                .metadata(json!({ "tip": "Unsubmitted Comments" }));
            item.attributes
                .push(Attribute::Deferred(vec![DeferredPiece::Icon(Box::new(
                    icon,
                ))]));
        }
        // `load_facts()` checked every handle is there.
        if let Some(author) = revision
            .author_phid
            .as_ref()
            .and_then(|author| facts.handles.get(author))
        {
            item.bylines.push(format!(
                "Author: {}",
                crate::hovercard::handle_link(resources, author, false)
            ));
        }
        if facts.unlanded.contains(&revision.phid) {
            item.attributes.push(Attribute::Deferred(vec![
                DeferredPiece::Icon(Box::new(Icon::new("fa-chain-broken red"))),
                DeferredPiece::Html(" Open Dependencies".to_owned()),
            ]));
        }
        if facts.conflicts.contains(&revision.phid) {
            item.attributes.push(Attribute::Deferred(vec![
                DeferredPiece::Icon(Box::new(Icon::new("fa-code-fork red"))),
                DeferredPiece::Html(" Merge Conflict".to_owned()),
            ]));
        }
        let reviewers: Vec<&Phid> = revision
            .reviewers
            .iter()
            .filter(|reviewer| reviewer.status != "resigned")
            .map(|reviewer| &reviewer.phid)
            .collect();
        if reviewers.is_empty() {
            item.attributes
                .push(Attribute::Html("<em>No Reviewers</em>".to_owned()));
        } else {
            let more = reviewers.len() > 7;
            let mut pieces = vec![DeferredPiece::Html(
                "Reviewers: <span class=\"\">".to_owned(),
            )];
            for (index, phid) in reviewers.iter().take(7).enumerate() {
                if index > 0 {
                    pieces.push(DeferredPiece::Html(", ".to_owned()));
                }
                if let Some(handle) = facts.handles.get(*phid) {
                    pieces.push(DeferredPiece::Handle(handle.clone()));
                } else if let Some(name) = facts.restricted.get(*phid) {
                    pieces.push(DeferredPiece::Restricted((*phid).clone(), name.clone()));
                }
            }
            pieces.push(DeferredPiece::Html("</span>".to_owned()));
            if more {
                pieces.push(DeferredPiece::Html(", ...".to_owned()));
            }
            item.attributes.push(Attribute::Deferred(pieces));
        }
        item.icons.push((
            "none".to_owned(),
            chrome.dual_datetime(resources, revision.date_modified),
        ));
        item.disabled = revision.is_closed();
        let (icon, color, name) = status(&revision.status);
        item.status_icon = Some((format!("{icon} {color}"), name.to_owned()));
        items.push(item);
    }
    items
}

/// The facts of the revisions of a page.
#[expect(
    clippy::too_many_lines,
    reason = "one query per fact, as `DifferentialRevisionQuery` attaches them"
)]
async fn load_facts<S: WebState>(
    state: &S,
    viewer: &WebUser,
    revisions: &[Revision],
) -> Result<Facts, PageError> {
    let database = state.database();
    let phids: Vec<Phid> = revisions
        .iter()
        .map(|revision| revision.phid.clone())
        .collect();
    let mut lines = HashMap::new();
    let mut flags = HashMap::new();
    if !phids.is_empty() {
        let sql = format!(
            "SELECT phid, properties FROM {} WHERE phid IN ({})",
            database.table("differential", "differential_revision"),
            phab_db::placeholders(phids.len())
        );
        let found = phab_db::bind_all(phab_db::sqlx::query(&sql), phids.iter().map(Phid::as_str))
            .fetch_all(database.pool())
            .await
            .map_err(DbError::from)?;
        for row in found {
            let properties: Value =
                serde_json::from_str(&rows::text(&row, "properties")?).unwrap_or(Value::Null);
            let count = |key: &str| match properties.get(key) {
                None | Some(Value::Null) => Ok(None),
                Some(Value::Number(number)) => number
                    .as_i64()
                    .map(Some)
                    .ok_or(PageError::Fallback("unusual line counts")),
                Some(_) => Err(PageError::Fallback("unusual line counts")),
            };
            if let Some(added) = count("lines.added")? {
                lines.insert(
                    Phid::new(rows::text(&row, "phid")?),
                    (added, count("lines.removed")?.unwrap_or(0)),
                );
            }
        }
        let sql = format!(
            "SELECT objectPHID, color FROM {} WHERE ownerPHID = ? AND objectPHID IN ({})",
            database.table("flag", "flag"),
            phab_db::placeholders(phids.len())
        );
        let found = phab_db::bind_all(
            phab_db::sqlx::query(&sql).bind(viewer.user.phid.as_str()),
            phids.iter().map(Phid::as_str),
        )
        .fetch_all(database.pool())
        .await
        .map_err(DbError::from)?;
        for row in found {
            flags.insert(
                Phid::new(rows::text(&row, "objectPHID")?),
                rows::int(&row, "color")?,
            );
        }
    }
    let drafts: HashSet<Phid> = phab_db::edges::load_edges(
        database,
        &phids,
        &[HAS_DRAFT],
        Some(std::slice::from_ref(&viewer.user.phid)),
    )
    .await?
    .into_iter()
    .map(|edge| edge.src)
    .collect();
    // `loadUnlandedDependencies()`: accepted revisions with open parents
    // the viewer can see.
    let accepted: Vec<Phid> = revisions
        .iter()
        .filter(|revision| revision.status == "accepted")
        .map(|revision| revision.phid.clone())
        .collect();
    let mut unlanded = HashSet::new();
    let edges = phab_db::edges::load_edges(database, &accepted, &[DEPENDS_ON], None).await?;
    if !edges.is_empty() {
        let parents: Vec<Phid> = edges.iter().map(|edge| edge.dst.clone()).collect();
        let loaded = storage::load_revisions(database, &parents).await?;
        let visible = storage::visible_revisions(
            database,
            state.config(),
            &viewer.user.viewer(),
            loaded,
            state.now(),
        )
        .await
        .map_err(internal)?;
        let open: HashSet<&Phid> = visible
            .iter()
            .filter(|revision| !revision.is_closed())
            .map(|revision| &revision.phid)
            .collect();
        for edge in &edges {
            if open.contains(&edge.dst) {
                unlanded.insert(edge.src.clone());
            }
        }
    }
    let scope = crate::harbormaster::Scope::new(state, viewer);
    let conflicts: HashSet<Phid> =
        phab_app_differential::merge_conflict::conflicted_revision_phids(
            &scope.request(),
            revisions,
        )
        .await
        .map_err(crate::harbormaster::method_error)?
        .into_iter()
        .collect();
    let mut handle_phids: Vec<Phid> = Vec::new();
    for revision in revisions {
        handle_phids.extend(revision.author_phid.iter().cloned());
        handle_phids.extend(
            revision
                .reviewers
                .iter()
                .filter(|reviewer| reviewer.status != "resigned")
                .map(|reviewer| reviewer.phid.clone()),
        );
    }
    let mut handles = crate::hovercard::load_handles(state, viewer, &handle_phids).await?;
    // The objects the viewer can't see: "Restricted Project" and the like
    // (users are always visible).
    let mut missing: Vec<Phid> = handle_phids
        .iter()
        .filter(|phid| !handles.contains_key(*phid))
        .cloned()
        .collect();
    missing.sort();
    missing.dedup();
    let mut restricted = HashMap::new();
    if !missing.is_empty() {
        let page = crate::page_handles::PageHandles::load(state, viewer, &missing).await?;
        for phid in missing {
            if let Some(handle) = page.visible(&phid) {
                handles.insert(phid, handle.clone());
            } else {
                let name = page
                    .restricted_name(&phid)
                    .ok_or(PageError::Fallback("handles Rust can't render"))?
                    .to_owned();
                restricted.insert(phid, name);
            }
        }
    }
    if revisions.iter().any(|revision| {
        revision
            .author_phid
            .as_ref()
            .is_none_or(|author| !handles.contains_key(author))
    }) {
        return Err(PageError::Fallback("handles Rust can't render"));
    }
    Ok(Facts {
        lines,
        drafts,
        flags,
        unlanded,
        conflicts,
        handles,
        restricted,
    })
}

/// The controls of the search form (`buildSearchForm()`).
#[expect(
    clippy::too_many_lines,
    reason = "the fields of `buildSearchForm()`, in order"
)]
fn controls(viewer: &WebUser, key: &str, bucket: Option<Bucket>) -> Vec<Control> {
    let user = &viewer.user;
    let viewer_token = || Token {
        key: user.phid.as_str().to_owned(),
        value: if user.real_name.is_empty() {
            user.user_name.clone()
        } else {
            format!("{} ({})", user.user_name, user.real_name)
        },
        icon: Some("fa-user".to_owned()),
        color: Some("blue".to_owned()),
        kind: "object",
    };
    let tokenizer =
        |label: &str, name: &str, datasource: &str, placeholder: &str| Control::Tokenizer {
            label: label.to_owned(),
            name: name.to_owned(),
            datasource: datasource.to_owned(),
            placeholder: placeholder.to_owned(),
            tokens: Vec::new(),
        };
    let with_tokens = |control: Control, tokens: Vec<Token>| match control {
        Control::Tokenizer {
            label,
            name,
            datasource,
            placeholder,
            ..
        } => Control::Tokenizer {
            label,
            name,
            datasource,
            placeholder,
            tokens,
        },
        other => other,
    };
    let bucketed = bucket.is_some();
    let open_token = Token {
        key: "open()".to_owned(),
        value: "Any Open Status".to_owned(),
        icon: Some("fa-asterisk".to_owned()),
        color: None,
        kind: "function",
    };
    let date = |label: &str, name: &str| Control::Text {
        label: label.to_owned(),
        name: name.to_owned(),
        value: None,
        placeholder: Some("\"2022-12-25\" or \"7 days ago\"...".to_owned()),
    };
    vec![
        Control::Text {
            label: "Query".to_owned(),
            name: "query".to_owned(),
            value: Some(String::new()),
            placeholder: None,
        },
        with_tokens(
            tokenizer(
                "Responsible Users",
                "responsiblePHIDs",
                "DifferentialResponsibleDatasource",
                "Type a user or project name, or function...",
            ),
            if bucketed {
                vec![viewer_token()]
            } else {
                Vec::new()
            },
        ),
        with_tokens(
            tokenizer(
                "Authors",
                "authorPHIDs",
                "PhabricatorPeopleUserFunctionDatasource",
                "Type a username or function...",
            ),
            if key == "authored" {
                vec![viewer_token()]
            } else {
                Vec::new()
            },
        ),
        tokenizer(
            "Reviewers",
            "reviewerPHIDs",
            "DifferentialReviewerFunctionDatasource",
            "Type a user, project, package name or function...",
        ),
        tokenizer(
            "Repositories",
            "repositoryPHIDs",
            "DiffusionRepositoryFunctionDatasource",
            "Type a repository name or function...",
        ),
        with_tokens(
            tokenizer(
                "Statuses",
                "statuses",
                "DifferentialRevisionStatusFunctionDatasource",
                "Type a revision status name or function...",
            ),
            if bucketed {
                vec![open_token]
            } else {
                Vec::new()
            },
        ),
        date("Created After", "createdStart"),
        date("Created Before", "createdEnd"),
        tokenizer(
            "Subscribers",
            "subscriberPHIDs",
            "PhabricatorMetaMTAMailableFunctionDatasource",
            "Type a username, project, mailing list, package, or function...",
        ),
        tokenizer(
            "Tags",
            "projectPHIDs",
            "PhabricatorProjectLogicalDatasource",
            "Type a project name or function...",
        ),
        Control::Select {
            label: "Order By".to_owned(),
            name: "order".to_owned(),
            value: None,
            options: [
                ("newest", "Creation (Newest First)"),
                ("oldest", "Creation (Oldest First)"),
                ("relevance", "Relevance"),
                ("updated", "Date Updated (Latest First)"),
                ("outdated", "Date Updated (Oldest First)"),
            ]
            .iter()
            .map(|(key, label)| ((*key).to_owned(), (*label).to_owned()))
            .collect(),
        },
        Control::Select {
            label: "Bucket".to_owned(),
            name: "bucket".to_owned(),
            value: bucket.map(|bucket| bucket.key().to_owned()),
            options: [
                ("none", "No Bucketing"),
                ("action", "Bucket by Required Action"),
                (
                    "action-with-needs-changes",
                    "Bucket by Required Action (Include Needs Changes)",
                ),
                (
                    "action-not-accepted",
                    "Bucket by Required Action (Exclude Accepted)",
                ),
            ]
            .iter()
            .map(|(key, label)| ((*key).to_owned(), (*label).to_owned()))
            .collect(),
        },
        Control::Submit {
            value: "Search".to_owned(),
        },
    ]
}

/// The results of a query: the groups of a bucket, or a list.
enum Results {
    Groups(Vec<(&'static str, Option<&'static str>, Vec<Revision>)>),
    List(Vec<Revision>),
}

/// What a logged-out visitor gets of [`render()`]: the builtin query
/// "all", the "Saved Queries" page and the empty advanced search; their
/// other keys are PHP's.
fn check_visitor(
    viewer: &WebUser,
    key: Option<&str>,
    query: Option<&str>,
) -> Result<(), PageError> {
    // The advanced search, empty or of the builtin query "all" (the list's
    // "Edit Query": [`render_builtin_advanced()`]).
    let plain_advanced =
        key == Some("advanced") && (query.is_none_or(str::is_empty) || query == Some("query=all"));
    if viewer.is_anonymous()
        && key.is_some_and(|key| !matches!(key, "all" | "edit"))
        && !plain_advanced
    {
        return Err(PageError::Fallback("logged out"));
    }
    Ok(())
}

/// `/differential/` (`key` is `None`) or `/differential/query/<key>/` in
/// the Phabricator style.
pub(crate) async fn render<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    path: &str,
    key: Option<&str>,
    query: Option<&str>,
) -> Result<Response, PageError> {
    // A logged-out visitor: the builtin queries PHP gives them ("All
    // Revisions") and their pages, PHP's 404 for the builtin queries of
    // logged-in viewers, queries built from the parameters (which PHP
    // saves for them too), the "Saved Queries" page
    // ([`search_page::manage()`]) and the advanced search without a query
    // to edit (PHP saves its empty query for them as for users); saved
    // queries and the other forms are PHP's.
    ENGINE
        .check_hidden_builtin(state, viewer, key, query)
        .await?;
    check_visitor(viewer, key, query)?;
    if let Some(saved) = key
        .filter(|key| ENGINE.builtin(Some(key)).is_none() && !matches!(*key, "advanced" | "edit"))
    {
        return render_saved(state, viewer, headers, path, saved, query).await;
    }
    if key.is_none() && search_page::has_query_data(query) {
        // PHP builds and saves a query from the parameters, then shows it;
        // what Rust leaves to PHP is checked before writing.
        ENGINE.check_saved(state, viewer, None).await?;
        search_page::request_cursor(path, query)?;
        let saved =
            crate::revision_queries::save_from_get(state, viewer, query.unwrap_or_default())
                .await?;
        return render_saved_of(state, viewer, headers, (path, &saved, true), query).await;
    }
    // The default query is one the viewer saved (pinned, or first).
    if let Some(saved) = ENGINE.saved_default(state, viewer, key).await? {
        return render_saved_of(state, viewer, headers, (path, &saved, false), query).await;
    }
    if key == Some("advanced") {
        return render_advanced(state, viewer, headers, path, query).await;
    }
    if key == Some("edit") {
        return render_manage(state, viewer, headers, query).await;
    }
    // `?after=` and `?before=`: the pager's pages.
    let (cursor, base) = search_page::PageCursor::parse_on(path, key, query)?;
    let (key, title) = ENGINE.check(state, viewer, key, None).await?;
    let bucket = bucket(key);
    let mut pager = None;
    let errors = search_page::invalid_cursor(
        state,
        cursor,
        ("differential", "differential_revision"),
        "DifferentialRevisionQuery",
    )
    .await?;
    let results = if bucket.is_some() && !errors.is_empty() {
        Results::Groups(Vec::new())
    } else if let Some(bucket) = bucket {
        // A bucketed query pages by the bucket's page size, before
        // bucketing.
        let (groups, next, previous) =
            queue::bucket_groups_paged(state, viewer, bucket, cursor).await?;
        pager = search_page::Pager::from_cursor(
            &base,
            cursor,
            next.map(|id| id.to_string()),
            previous.map(|id| id.to_string()),
        );
        Results::Groups(groups)
    } else if !errors.is_empty() {
        Results::List(Vec::new())
    } else {
        let scope = crate::harbormaster::Scope::new(state, viewer);
        let author = (key == "authored").then_some(&viewer.user.phid);
        let page = phab_app_differential::search::list_paged(
            &scope.request(),
            author,
            &search_page::PageCursor::paging(cursor, 100),
        )
        .await
        .map_err(crate::harbormaster::method_error)?;
        pager = search_page::Pager::from_cursor(
            &base,
            cursor,
            page.next.as_ref().map(|revision| revision.id.to_string()),
            page.previous
                .as_ref()
                .map(|revision| revision.id.to_string()),
        );
        Results::List(page.items)
    };
    if matches!(&results, Results::List(revisions) if revisions.is_empty())
        && path == "/differential/"
        && errors.is_empty()
    {
        return Err(PageError::Fallback("the new user view"));
    }
    let controls = controls(viewer, key, bucket);
    render_results(
        state,
        viewer,
        headers,
        (
            path,
            key,
            title,
            Saved {
                query_errors: errors,
                ..Saved::default()
            },
        ),
        controls,
        (results, pager),
    )
    .await
}

/// `/differential/query/edit/`: the "Saved Queries" page
/// (`processEditRequest()`, which a post shows too).
pub(crate) async fn render_manage<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    query: Option<&str>,
) -> Result<Response, PageError> {
    if let Some(reason) = crate::phui::page::unsupported_request(query) {
        return Err(PageError::Fallback(reason));
    }
    if query.is_some_and(|query| !query.is_empty()) {
        return Err(PageError::Fallback("a search query"));
    }
    search_page::manage(state, viewer, headers, &ENGINE, vec![create_diff()]).await
}

/// Differential's crumb action (`buildApplicationCrumbs()`).
fn create_diff() -> CrumbAction {
    CrumbAction {
        name: "Create Diff".to_owned(),
        href: "/differential/diff/create/".to_owned(),
        icon: Some("fa-plus-square".to_owned()),
        workflow: false,
        disabled: false,
    }
}

/// `/differential/query/<key>/` of a query somebody saved without naming
/// it, which PHP shows as an "Advanced Search" with its form open.
async fn render_saved<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    path: &str,
    key: &str,
    query: Option<&str>,
) -> Result<Response, PageError> {
    render_saved_of(state, viewer, headers, (path, key, false), query).await
}

/// [`render_saved()`], or the default page of a query built from the
/// request (`from_request`), whose parameters stay in the pager's links.
async fn render_saved_of<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    (path, key, from_request): (&str, &str, bool),
    query: Option<&str>,
) -> Result<Response, PageError> {
    // The checks of the builtin queries, but the key's, and the pager's
    // pages.
    // The default page of a query the viewer saved reads only cursors.
    let is_default = !from_request && path == ENGINE.base;
    let (cursor, base) = if from_request {
        search_page::request_cursor(path, query)?
    } else {
        search_page::PageCursor::parse_on(path, (!is_default).then_some(key), query)?
    };
    let name = ENGINE.check_saved(state, viewer, Some(key)).await?;
    let saved = RevisionQuery::load_any(state, key).await?;
    let scope = crate::harbormaster::Scope::new(state, viewer);
    let mut constraints = saved.constraints(
        &viewer.user.phid,
        state.config().truthy("differential.close-on-accept"),
    );
    constraints.created = saved.created_epochs(state, viewer).await?;
    // A bucketed query pages by the bucket's page size, then groups the
    // page by the responsible users' required action.
    let bucket = saved.result_bucket();
    let responsible = match bucket {
        Some(_) => {
            let phids =
                queue::evaluated_responsibles(state, viewer, saved.tokens_of("responsiblePHIDs"))
                    .await?;
            if phids.is_empty() {
                // `buildResultGroups()`' exception.
                return Err(PageError::Fallback(
                    "bucketed saved queries without responsible users",
                ));
            }
            phids
        }
        None => Vec::new(),
    };
    let size = if bucket.is_some() {
        queue::BUCKET_PAGE_SIZE
    } else {
        100
    };
    let page = phab_app_differential::search::saved_query_paged(
        &scope.request(),
        constraints,
        Some(saved.query_order()),
        &search_page::PageCursor::paging(cursor, size),
    )
    .await
    .map_err(crate::harbormaster::method_error)?;
    let pager = search_page::Pager::from_cursor(
        &base,
        cursor,
        page.next.as_ref().map(|revision| revision.id.to_string()),
        page.previous
            .as_ref()
            .map(|revision| revision.id.to_string()),
    );
    if pager.is_some() && base.is_empty() {
        return Err(PageError::Fallback("pager links Rust can't write"));
    }
    let revisions = page.items;
    if is_default && revisions.is_empty() {
        search_page::require_objects(state, ("differential", "differential_revision")).await?;
    }
    let results = match bucket {
        Some(bucket) => {
            let sticky_accept = state
                .config()
                .value("differential.sticky-accept")
                .is_none_or(phab_core::php::is_truthy);
            Results::Groups(
                phab_app_differential::buckets::group(
                    revisions,
                    &responsible,
                    &viewer.user.phid,
                    bucket,
                    sticky_accept,
                )
                .into_iter()
                .map(|group| (group.name, group.no_data, group.revisions))
                .collect(),
            )
        }
        None => Results::List(revisions),
    };
    // `$user->isLoggedIn()`: visitors get no "Save Query".
    let filled = saved_controls(state, viewer, &saved, !viewer.is_anonymous()).await?;
    render_results(
        state,
        viewer,
        headers,
        (
            path,
            "advanced",
            "Advanced Search",
            Saved {
                key: Some(key.to_owned()),
                name,
                from_request,
                ..Saved::default()
            },
        ),
        filled,
        (results, pager),
    )
    .await
}

/// The search form filled with the saved query `saved`, with its "Save
/// Query" button when PHP runs the query.
async fn saved_controls<S: WebState>(
    state: &S,
    viewer: &WebUser,
    saved: &RevisionQuery,
    save_button: bool,
) -> Result<Vec<Control>, PageError> {
    let mut filled = Vec::new();
    for control in controls(viewer, "", None) {
        filled.push(match control {
            Control::Tokenizer {
                label,
                name,
                datasource,
                placeholder,
                ..
            } => {
                let tokens = saved.render_tokens(state, viewer, &name).await?;
                Control::Tokenizer {
                    label,
                    name,
                    datasource,
                    placeholder,
                    tokens,
                }
            }
            Control::Text {
                label,
                name,
                placeholder,
                value,
            } => {
                let value = match name.as_str() {
                    "createdStart" => saved.created[0].clone(),
                    "createdEnd" => saved.created[1].clone(),
                    "query" => Some(saved.query.clone().unwrap_or_default()),
                    _ => value,
                };
                Control::Text {
                    label,
                    name,
                    value,
                    placeholder,
                }
            }
            Control::Select {
                label,
                name,
                options,
                ..
            } => {
                let value = if name == "order" {
                    saved.form_order()
                } else {
                    saved.bucket.clone()
                };
                Control::Select {
                    label,
                    name,
                    value,
                    options,
                }
            }
            Control::Submit { value } if save_button => Control::SubmitButton {
                value,
                button: Box::new(Button {
                    text: Some("Save Query".to_owned()),
                    icon: Some(Icon::new("fa-bookmark")),
                    color: Some("grey"),
                    ..Button::link(format!("/search/edit/key/{}/", saved.key))
                }),
            },
            other => other,
        });
    }
    Ok(filled)
}

/// `/differential/query/advanced/[?query=<key>]`: the search form, of a
/// saved query or empty. PHP saves the empty query it shows (on a `GET`),
/// which Rust saves the same way. The form of a builtin query goes to PHP.
async fn render_advanced<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    path: &str,
    query: Option<&str>,
) -> Result<Response, PageError> {
    let edited = crate::search_form::edited_key(query)?;
    ENGINE.check_saved(state, viewer, None).await?;
    let controls = match edited {
        Some(key) if ENGINE.builtin(Some(&key)).is_some() => {
            return render_builtin_advanced(state, viewer, headers, path, &key).await;
        }
        Some(key) => {
            let saved = RevisionQuery::load(state, viewer, &key).await?;
            saved_controls(state, viewer, &saved, false).await?
        }
        None => {
            if state.config().is_read_only() {
                return Err(PageError::Fallback("writes on a read-only install"));
            }
            crate::revision_queries::save_empty_query(state).await?;
            controls(viewer, "", None)
        }
    };
    render_results(
        state,
        viewer,
        headers,
        (
            path,
            "advanced",
            "Advanced Search",
            Saved {
                advanced: true,
                ..Saved::default()
            },
        ),
        controls,
        (Results::List(Vec::new()), None),
    )
    .await
}

/// `/differential/query/advanced/?query=<builtin>`, the list's "Edit
/// Query": the builtin query (`buildSavedQueryFromBuiltin()`, nothing
/// saved) as the viewer's named query (`loadEnabledNamedQueries()`:
/// titled with its name, renamed or not, its item selected), its form
/// hidden behind "Edit Query" and no results (`$run_query` is false).
/// Builtins a visitor doesn't have and builtins the viewer disabled (no
/// named query: PHP's form alone, "Advanced Search" selected) are PHP's.
async fn render_builtin_advanced<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    path: &str,
    key: &str,
) -> Result<Response, PageError> {
    if !ENGINE
        .builtins_of(viewer.is_anonymous())
        .iter()
        .any(|(builtin, _)| *builtin == key)
    {
        return Err(PageError::Fallback(
            "the advanced search of a builtin query visitors don't have",
        ));
    }
    let Some(name) = ENGINE.check_saved(state, viewer, Some(key)).await? else {
        return Err(PageError::Fallback(
            "the advanced search of a disabled builtin query",
        ));
    };
    let controls = controls(viewer, key, bucket(key));
    render_results(
        state,
        viewer,
        headers,
        (
            path,
            "advanced",
            "Advanced Search",
            Saved {
                key: Some(key.to_owned()),
                name: Some(name),
                advanced: true,
                ..Saved::default()
            },
        ),
        controls,
        (Results::List(Vec::new()), None),
    )
    .await
}

/// `/differential/query/advanced/` posted without `__form__`: PHP builds
/// the query from the request and saves it, as a `GET` does, then shows
/// its form; `key` is the query Rust saved the same way.
pub(crate) async fn render_advanced_saved<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    key: &str,
) -> Result<Response, PageError> {
    ENGINE.check_saved(state, viewer, None).await?;
    let saved = RevisionQuery::load(state, viewer, key).await?;
    let controls = saved_controls(state, viewer, &saved, false).await?;
    render_results(
        state,
        viewer,
        headers,
        (
            "/differential/query/advanced/",
            "advanced",
            "Advanced Search",
            Saved {
                advanced: true,
                ..Saved::default()
            },
        ),
        controls,
        (Results::List(Vec::new()), None),
    )
    .await
}

/// The page of a query's results, with its form.
async fn render_results<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    (path, key, title, saved): (&str, &'static str, &'static str, Saved),
    controls: Vec<Control>,
    (results, pager): (Results, Option<search_page::Pager>),
) -> Result<Response, PageError> {
    let all: Vec<Revision> = match &results {
        Results::Groups(groups) => groups
            .iter()
            .flat_map(|(_, _, revisions)| revisions.iter().cloned())
            .collect(),
        Results::List(revisions) => revisions.clone(),
    };
    let facts = load_facts(state, viewer, &all).await?;
    // The viewer's own token, which PHP renders from their handle.
    crate::hovercard::load_handles(state, viewer, std::slice::from_ref(&viewer.user.phid)).await?;
    let frame = search_page::Frame::load(state, viewer, headers).await?;
    let chrome = &frame.chrome;

    let mut resources = Resources::new(0);
    // `renderResultList()`: a list without buckets renders its sizes now.
    let mut list_items = None;
    // The advanced search runs no query: it renders no results.
    if let Results::List(revisions) = &results
        && !saved.advanced
        && saved.query_errors.is_empty()
    {
        list_items = Some(build_items(&mut resources, chrome, revisions, &facts));
    }
    let facts_ref = &facts;
    let results_ref = &results;
    // `newOverflowingView()`: a bucketed query with paging controls.
    let overflowing = matches!(results, Results::Groups(_)) && pager.is_some();
    let children = Box::new(move |resources: &mut Resources| {
        match results_ref {
            Results::List(_) => ObjectList {
                items: list_items.unwrap_or_default(),
                ..ObjectList::default()
            }
            .render(resources),
            Results::Groups(groups) => {
                let mut html = String::new();
                if overflowing {
                    html.push_str(&crate::phui::layout::info_list_flush(
                        resources,
                        "warning",
                        Some("Buckets Overflowing"),
                        &[crate::diffusion::commit_list::OVERFLOWING.to_owned()],
                    ));
                }
                for (name, no_data, revisions) in groups {
                    // A list view with a header, in its own box.
                    let items = build_items(resources, chrome, revisions, facts_ref);
                    let mut group_box = ObjectBox::new();
                    group_box.header_text = Some((*name).to_owned());
                    group_box.object_list = Some(ObjectList {
                        items,
                        flush: true,
                        no_data: no_data.map(str::to_owned),
                        ..ObjectList::default()
                    });
                    html.push_str(&group_box.render(resources));
                }
                html
            }
        }
    });
    let query = search_page::Query {
        result_actions: Vec::new(),
        key,
        title,
        controls,
        crumb_actions: vec![create_diff()],
        table: false,
        new_user: false,
        application_menu: None,
        pager,
        results: children,
    };
    search_page::render_saved(
        state, viewer, headers, path, &ENGINE, &frame, resources, query, saved,
    )
}

/// `DifferentialRevisionListView` of revisions without a header
/// (`setNoBox(true)`), as Diffusion's "Recent Open Revisions" show them.
pub(crate) struct RevisionList {
    revisions: Vec<Revision>,
    facts: Facts,
    /// `setNoDataString()`.
    no_data: Option<String>,
}

impl RevisionList {
    /// Loads what the list shows of `revisions`, or a fallback for what
    /// Rust can't show like PHP.
    pub(crate) async fn load<S: WebState>(
        state: &S,
        viewer: &WebUser,
        revisions: Vec<Revision>,
    ) -> Result<Self, PageError> {
        let mut facts = load_facts(state, viewer, &revisions).await?;
        // Only the search engine's lists show open dependencies and merge
        // conflicts (`setUnlandedDependencies()`, `setMergeConflicts()`).
        facts.unlanded.clear();
        facts.conflicts.clear();
        Ok(Self {
            revisions,
            facts,
            no_data: None,
        })
    }

    /// `setNoDataString()`: what an empty list says.
    pub(crate) fn with_no_data(mut self, text: &str) -> Self {
        self.no_data = Some(text.to_owned());
        self
    }

    /// `render()`: the sizes and dates render, then the list.
    pub(crate) fn render(&self, resources: &mut Resources, chrome: &Chrome) -> String {
        let items = build_items(resources, chrome, &self.revisions, &self.facts);
        ObjectList {
            items,
            no_data: self.no_data.clone(),
            ..ObjectList::default()
        }
        .render(resources)
    }
}

/// The "Active Revisions" panel of the home page: the `active` query's
/// groups which have revisions (`renderResultList()` in a panel context
/// shows no empty group), with what their lists show.
pub(crate) struct Panel {
    groups: Vec<(&'static str, Vec<Revision>)>,
    facts: Facts,
}

impl Panel {
    /// Loads the panel, or a fallback for what Rust can't show like PHP.
    pub(crate) async fn load<S: WebState>(state: &S, viewer: &WebUser) -> Result<Self, PageError> {
        let groups: Vec<(&'static str, Vec<Revision>)> =
            queue::bucket_groups(state, viewer, Bucket::RequiredAction)
                .await?
                .into_iter()
                .filter(|(_, _, revisions)| !revisions.is_empty())
                .map(|(name, _, revisions)| (name, revisions))
                .collect();
        let all: Vec<Revision> = groups
            .iter()
            .flat_map(|(_, revisions)| revisions.iter().cloned())
            .collect();
        // The pager's page.
        if all.len() > 100 {
            return Err(PageError::Fallback("more than a page of revisions"));
        }
        let facts = load_facts(state, viewer, &all).await?;
        Ok(Self { groups, facts })
    }

    /// `renderResultList()`: a single list renders its revisions now (it
    /// is reduced to a list view), several lists when the panel renders,
    /// through the returned closure.
    pub(crate) fn render_results<'a>(
        self,
        resources: &mut Resources,
        chrome: &'a Chrome,
    ) -> Box<dyn FnOnce(&mut Resources) -> String + Send + 'a> {
        let Self { groups, facts } = self;
        if groups.is_empty() {
            // The single "No revisions found." list renders now (`head($views)
            // ->render()`), before the panels after it build their results.
            resources.init_behavior("phabricator-tooltips");
            resources.require("aphront-tooltip-css");
            return Box::new(|resources: &mut Resources| {
                ObjectList {
                    no_data: Some("No revisions found.".to_owned()),
                    ..ObjectList::default()
                }
                .render(resources)
            });
        }
        if groups.len() == 1 {
            let (name, revisions) = &groups[0];
            let items = build_items(resources, chrome, revisions, &facts);
            let list = ObjectList {
                items,
                header: Some((*name).to_owned()),
                ..ObjectList::default()
            };
            return Box::new(move |resources: &mut Resources| list.render(resources));
        }
        Box::new(move |resources: &mut Resources| {
            let mut html = String::new();
            for (name, revisions) in &groups {
                let items = build_items(resources, chrome, revisions, &facts);
                html.push_str(
                    &ObjectList {
                        items,
                        header: Some((*name).to_owned()),
                        ..ObjectList::default()
                    }
                    .render(resources),
                );
            }
            html
        })
    }
}

/// The results of a query panel of `DifferentialRevisionSearchEngine`
/// (`PhabricatorDashboardQueryPanelType::renderPanelContent()` in the
/// panel context): a builtin query or a query somebody saved, a page of
/// the panel's limit (or the query's page size), its groups which have
/// revisions, and the "View All Results" button when there are more.
pub(crate) struct QueryPanel {
    /// The list views: a header and what an empty one says.
    views: Vec<(Option<&'static str>, Option<&'static str>, Vec<Revision>)>,
    facts: Facts,
    /// `getQueryResultsPageURI()`, when the pager has more results.
    more: Option<String>,
}

impl QueryPanel {
    /// Runs the query `key` with pages of `limit` revisions, when the
    /// panel has one, or a fallback for what Rust doesn't run like PHP.
    #[expect(
        clippy::too_many_lines,
        reason = "builtin, bucketed and saved queries, as `renderPanelContent()` runs them"
    )]
    pub(crate) async fn load<S: WebState>(
        state: &S,
        viewer: &WebUser,
        key: &str,
        limit: Option<usize>,
    ) -> Result<Self, PageError> {
        // A logged-out visitor's panels: the builtin query they have ("All
        // Revisions") and saved queries (below, without `viewer()` or
        // buckets).
        if viewer.is_anonymous() && key != "all" && ENGINE.builtin(Some(key)).is_some() {
            return Err(PageError::Fallback("logged out"));
        }
        let (bucketed, revisions, has_more) = if ENGINE.builtin(Some(key)).is_some() {
            if let Some(bucket) = bucket(key) {
                let size = limit.unwrap_or(queue::BUCKET_PAGE_SIZE);
                let (groups, next, _) =
                    queue::bucket_groups_sized(state, viewer, bucket, None, size).await?;
                (Some(groups), Vec::new(), next.is_some())
            } else {
                let scope = crate::harbormaster::Scope::new(state, viewer);
                let author = (key == "authored").then_some(&viewer.user.phid);
                let page = phab_app_differential::search::list_paged(
                    &scope.request(),
                    author,
                    &search_page::PageCursor::paging(None, limit.unwrap_or(100)),
                )
                .await
                .map_err(crate::harbormaster::method_error)?;
                (None, page.items, page.next.is_some())
            }
        } else {
            // `PhabricatorSavedQueryQuery`: a query PHP doesn't find is
            // the panel's exception.
            let saved = match RevisionQuery::load_any(state, key).await {
                Err(PageError::NotFound) => {
                    return Err(PageError::Fallback("query panels of unknown queries"));
                }
                other => other?,
            };
            // `viewer()` of a visitor, who has no PHID, and the buckets of
            // their responsibilities are PHP's.
            if viewer.is_anonymous() && (saved.uses_viewer() || saved.result_bucket().is_some()) {
                return Err(PageError::Fallback("logged out"));
            }
            let scope = crate::harbormaster::Scope::new(state, viewer);
            let mut constraints = saved.constraints(
                &viewer.user.phid,
                state.config().truthy("differential.close-on-accept"),
            );
            constraints.created = saved.created_epochs(state, viewer).await?;
            let bucket = saved.result_bucket();
            let responsible = match bucket {
                Some(_) => {
                    let phids = queue::evaluated_responsibles(
                        state,
                        viewer,
                        saved.tokens_of("responsiblePHIDs"),
                    )
                    .await?;
                    if phids.is_empty() {
                        return Err(PageError::Fallback(
                            "bucketed saved queries without responsible users",
                        ));
                    }
                    phids
                }
                None => Vec::new(),
            };
            let size = limit.unwrap_or(if bucket.is_some() {
                queue::BUCKET_PAGE_SIZE
            } else {
                100
            });
            let page = phab_app_differential::search::saved_query_paged(
                &scope.request(),
                constraints,
                Some(saved.query_order()),
                &search_page::PageCursor::paging(None, size),
            )
            .await
            .map_err(crate::harbormaster::method_error)?;
            let has_more = page.next.is_some();
            match bucket {
                Some(bucket) => {
                    let sticky_accept = state
                        .config()
                        .value("differential.sticky-accept")
                        .is_none_or(phab_core::php::is_truthy);
                    let groups = phab_app_differential::buckets::group(
                        page.items,
                        &responsible,
                        &viewer.user.phid,
                        bucket,
                        sticky_accept,
                    )
                    .into_iter()
                    .map(|group| (group.name, group.no_data, group.revisions))
                    .collect();
                    (Some(groups), Vec::new(), has_more)
                }
                None => (None, page.items, has_more),
            }
        };
        let mut views: Vec<(Option<&'static str>, Option<&'static str>, Vec<Revision>)> =
            match bucketed {
                // Panels show no empty group.
                Some(groups) => groups
                    .into_iter()
                    .filter(|(_, _, revisions)| !revisions.is_empty())
                    .map(|(name, no_data, revisions)| (Some(name), no_data, revisions))
                    .collect(),
                None => vec![(None, None, revisions)],
            };
        if views.is_empty() {
            views.push((None, Some("No revisions found."), Vec::new()));
        }
        let all: Vec<Revision> = views
            .iter()
            .flat_map(|(_, _, revisions)| revisions.iter().cloned())
            .collect();
        let facts = load_facts(state, viewer, &all).await?;
        Ok(Self {
            views,
            facts,
            more: has_more.then(|| format!("/differential/query/{key}/")),
        })
    }

    /// `renderResultList()`, then the panel's "View All Results" list:
    /// a single view renders now (it is reduced to a list view), several
    /// when the panel renders them.
    pub(crate) fn render_results<'a>(
        self,
        resources: &mut Resources,
        chrome: &'a Chrome,
    ) -> Box<dyn FnOnce(&mut Resources) -> String + Send + 'a> {
        let Self { views, facts, more } = self;
        let tail = move |resources: &mut Resources| match &more {
            Some(href) => ObjectList {
                allow_empty: true,
                tail: vec![("View All Results".to_owned(), href.clone())],
                ..ObjectList::default()
            }
            .render(resources),
            None => String::new(),
        };
        let list = |resources: &mut Resources,
                    (header, no_data, revisions): &(
            Option<&'static str>,
            Option<&'static str>,
            Vec<Revision>,
        ),
                    facts: &Facts| ObjectList {
            items: build_items(resources, chrome, revisions, facts),
            header: header.map(str::to_owned),
            no_data: no_data.map(str::to_owned),
            ..ObjectList::default()
        };
        if views.len() == 1 {
            let single = list(resources, &views[0], &facts);
            return Box::new(move |resources: &mut Resources| {
                let mut html = single.render(resources);
                html.push_str(&tail(resources));
                html
            });
        }
        Box::new(move |resources: &mut Resources| {
            let mut html = String::new();
            for view in &views {
                html.push_str(&list(resources, view, &facts).render(resources));
            }
            html.push_str(&tail(resources));
            html
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scale_glyphs_are_php_s() {
        assert_eq!(scale_glyphs(0, 0), "       ");
        assert_eq!(scale_glyphs(2, 0), "+      ");
        assert_eq!(scale_glyphs(30, 30), "+--    ");
        assert_eq!(scale_glyphs(10, 0), "+      ");
        assert_eq!(scale_glyphs(3000, 1), "++++++-");
    }
}
