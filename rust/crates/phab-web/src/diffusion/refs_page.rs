//! The branches and tags of a repository in the Phabricator style
//! (`DiffusionBranchTableController` with `DiffusionBranchListView`,
//! `DiffusionTagListController` with `DiffusionTagListView`): the header
//! with the branch tag, the tabs, and the list of refs, each with its
//! commit and its "Compare" and "Browse" buttons.
//!
//! Left to PHP (`421`), on top of what [`super::phabricator::check()`]
//! leaves it: more than a page of refs, the branches of a commit, refs
//! whose commits have builds, tags of imported commits whose authors
//! aren't users, and lists without refs.

use axum::http::HeaderMap;
use axum::response::Response;
use phab_app_diffusion::branch_query::{self, BranchQuery};
use phab_app_diffusion::query::Query;
use phab_app_diffusion::tags_query::TagsQuery;
use serde_json::{Value, json};

use super::phabricator::{self, Last};
use super::{Context, Link, PAGE_SIZE};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::phui::views::{Attribute, Button, DeferredPiece, Header, Icon, ObjectItem, ObjectList};
use crate::phui::{Resources, TagView};
use crate::state::WebState;
use crate::viewer::WebUser;

/// The "Compare" and "Browse" buttons of a ref.
fn buttons(compare: Option<String>, browse: String) -> Vec<Button> {
    let button = |icon: &str, tip: &str, href: String| Button {
        icon: Some(Icon::new(icon)),
        tooltip: Some(tip.to_owned()),
        simple: true,
        ..Button::link(href)
    };
    let mut buttons = Vec::new();
    if let Some(compare) = compare {
        let mut compare = button("fa-balance-scale", "Compare", compare);
        compare.view.workflow = true;
        buttons.push(compare);
    }
    buttons.push(button("fa-code", "Browse", browse));
    buttons
}

/// The list in its box (`setTable()`), titled `title`.
fn list_box(resources: &mut Resources, title: &str, list: &ObjectList, mobile: bool) -> String {
    let mut list_box = crate::phui::views::ObjectBox::new();
    list_box.header = Some(Header::new(title));
    list_box.background = Some("phui-box-blue-property".to_owned());
    list_box.collapsed = true;
    if mobile {
        list_box.classes.push("diffusion-mobile-view".to_owned());
    }
    let list = list.clone();
    list_box.children = Box::new(move |resources: &mut Resources| list.render(resources));
    list_box.render(resources)
}

/// `GET /source/<x>/branches/` in the Phabricator style.
#[expect(
    clippy::too_many_lines,
    reason = "the query, then the list view, in PHP's order"
)]
pub(super) async fn branches<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    context: Context,
    query: Option<&str>,
) -> Result<Response, PageError> {
    phabricator::check(&context, query)?;
    if context
        .commit
        .as_deref()
        .is_some_and(|commit| !commit.is_empty())
    {
        return Err(PageError::Fallback("the branches of a commit"));
    }
    let found = context
        .call(
            &Query(BranchQuery),
            json!({"offset": 0, "limit": PAGE_SIZE + 1, "branch": null}),
        )
        .await?;
    let found: Vec<Value> = found.as_array().cloned().unwrap_or_default();
    if found.len() > usize::try_from(PAGE_SIZE).unwrap_or(usize::MAX) {
        return Err(PageError::Fallback("more than a page of branches"));
    }
    let repository = &context.repository;
    let default_branch = context.default_branch();
    let mut branches: Vec<(String, String)> = found
        .iter()
        .filter_map(|branch| {
            Some((
                branch.get("shortName")?.as_str()?.to_owned(),
                branch.get("commitIdentifier")?.as_str()?.to_owned(),
            ))
        })
        .collect();
    if branches.is_empty() {
        return Err(PageError::Fallback("a repository without branches"));
    }
    let publishes = !repository
        .detail("herald-disabled")
        .is_some_and(phab_core::php::is_truthy);
    let mut permanent = std::collections::HashMap::new();
    for (name, _) in &branches {
        let is = publishes
            && branch_query::tracks_branch(repository, name)
                .map_err(crate::harbormaster::method_error)?
            && branch_query::is_permanent_branch(repository, name)
                .map_err(crate::harbormaster::method_error)?;
        permanent.insert(name.clone(), is);
    }
    // `sortBranches()`: the default branch, the permanent ones, the rest.
    branches.sort_by_key(|(name, _)| {
        (
            *name != default_branch,
            !permanent.get(name).copied().unwrap_or(false),
            name.clone(),
        )
    });
    let hashes: Vec<String> = branches.iter().map(|(_, hash)| hash.clone()).collect();
    let (commits, builds) =
        super::refs::commits_and_builds(state, viewer, &context, &hashes).await?;
    if !builds.is_empty() {
        return Err(PageError::Fallback("branches whose commits have builds"));
    }
    let chrome = phabricator::chrome(state, viewer, headers).await?;

    let mut resources = Resources::new(0);
    resources.require("diffusion-repository-css");
    // `DiffusionBranchListView::render()`, as the box renders it.
    let mut items = Vec::new();
    for (name, hash) in &branches {
        let commit = commits.get(hash);
        let link = |action: &str| {
            context.uri(
                action,
                Link {
                    branch: Some(name),
                    ..Link::default()
                },
            )
        };
        let compare = (*name != context.branch).then(|| context.compare_uri(Some(name), None));
        let tag = phabricator::commit_tag(&context, hash, repository.commit_uri(hash));
        let (icon, label) = if *name == default_branch {
            ("fa-star", "Default Branch")
        } else if permanent.get(name).copied().unwrap_or(false) {
            ("fa-code-fork", "Permanent Ref")
        } else {
            ("fa-folder-open-o grey", "Not a Permanent Ref")
        };
        let details = commit.map(|commit| escape(&commit.summary));
        let datetime = commit.map(|commit| chrome.datetime(commit.epoch));
        items.push(ObjectItem {
            header: name.clone(),
            href: Some(link("history")),
            subhead: Some(format!(
                "{} {}",
                tag.render(&mut resources),
                details.unwrap_or_default()
            )),
            status_icon: Some((icon.to_owned(), label.to_owned())),
            attributes: vec![Attribute::Html(escape(&datetime.unwrap_or_default()))],
            side_buttons: buttons(compare, link("browse")),
            ..ObjectItem::default()
        });
    }
    resources.init_behavior("phabricator-tooltips");
    let list = ObjectList {
        items,
        view: TagView {
            classes: vec![
                "diffusion-history-list".to_owned(),
                "diffusion-branch-list".to_owned(),
            ],
            ..TagView::default()
        },
        ..ObjectList::default()
    };
    resources.require("diffusion-css");
    let footer = list_box(&mut resources, &repository.name, &list, true);
    // The two-column view renders its header before its tabs.
    let header = phabricator::header(&context, "Branches", "fa-code-fork").render(&mut resources);
    let tabs = phabricator::tabs(&mut resources, &context, "branch");
    let body = crate::phui::views::two_column_tabs(&mut resources, &header, &tabs, &footer);
    let crumbs = phabricator::crumbs(&context, &Last::List("Branches"));
    phabricator::render(
        state,
        headers,
        &chrome,
        &mut resources,
        (&context, "Branches", crumbs, Vec::new()),
        &body,
    )
}

/// `GET /source/<x>/tags/` in the Phabricator style.
#[expect(
    clippy::too_many_lines,
    reason = "the query, then the list view, in PHP's order"
)]
pub(super) async fn tags<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    context: Context,
    query: Option<&str>,
) -> Result<Response, PageError> {
    phabricator::check(&context, query)?;
    if context
        .commit
        .as_deref()
        .is_some_and(|commit| !commit.is_empty())
    {
        return Err(PageError::Fallback("the tags of a commit"));
    }
    let found = context
        .call(
            &Query(TagsQuery),
            json!({"limit": PAGE_SIZE + 1, "offset": 0}),
        )
        .await?;
    let found: Vec<Value> = found.as_array().cloned().unwrap_or_default();
    if found.len() > usize::try_from(PAGE_SIZE).unwrap_or(usize::MAX) {
        return Err(PageError::Fallback("more than a page of tags"));
    }
    if found.is_empty() {
        return Err(PageError::Fallback("a repository without tags"));
    }
    let text = |tag: &Value, key: &str| {
        tag.get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let hashes: Vec<String> = found
        .iter()
        .map(|tag| text(tag, "commitIdentifier"))
        .collect();
    let (commits, builds) =
        super::refs::commits_and_builds(state, viewer, &context, &hashes).await?;
    if !builds.is_empty() {
        return Err(PageError::Fallback("tags whose commits have builds"));
    }
    // `renderAuthor()`: the users the import matched, as handles.
    let mut authors = Vec::new();
    for commit in commits.values() {
        authors.push(commit.author_phid.clone().ok_or(PageError::Fallback(
            "tags of commits without an author user",
        ))?);
    }
    let author_handles = crate::hovercard::load_handles(state, viewer, &authors).await?;
    if authors
        .iter()
        .any(|author| !author_handles.contains_key(author))
    {
        return Err(PageError::Fallback("commit authors Rust can't show"));
    }
    let chrome = phabricator::chrome(state, viewer, headers).await?;

    let mut resources = Resources::new(0);
    resources.require("diffusion-repository-css");
    resources.require("diffusion-css");
    let repository = &context.repository;
    let mut items = Vec::new();
    for tag in &found {
        let name = text(tag, "name");
        let hash = text(tag, "commitIdentifier");
        let link = |action: &str| {
            context.uri(
                action,
                Link {
                    commit: Some(&name),
                    ..Link::default()
                },
            )
        };
        // `generateURI()` of the "commit" action: the commit's URI.
        let commit_href = repository.commit_uri(&hash);
        let commit = commits.get(&hash);
        // A real tag's message, or else the commit's summary.
        let description = match commit {
            Some(commit) if text(tag, "type") != "git/tag" => escape(&commit.summary),
            _ => tag
                .get("description")
                .and_then(Value::as_str)
                .map(escape)
                .unwrap_or_default(),
        };
        let mut attributes = vec![
            Attribute::Deferred(vec![DeferredPiece::Tag(Box::new(phabricator::commit_tag(
                &context,
                &hash,
                commit_href,
            )))]),
            Attribute::Html(description),
        ];
        if let Some(handle) = commit
            .and_then(|commit| commit.author_phid.as_ref())
            .and_then(|author| author_handles.get(author))
        {
            let author = crate::hovercard::handle_link(&mut resources, handle, false);
            attributes.push(Attribute::Html(format!(
                "<strong class=\"diffusion-history-author-name\">{author}</strong> on {}.",
                escape(&chrome.datetime(commit.map_or(0, |commit| commit.epoch)))
            )));
        }
        items.push(ObjectItem {
            href: Some(link("history")),
            attributes,
            side_buttons: buttons(Some(context.compare_uri(Some(&name), None)), link("browse")),
            header: name,
            ..ObjectItem::default()
        });
    }
    let list = ObjectList {
        items,
        flush: true,
        view: TagView {
            classes: vec!["diffusion-history-list".to_owned()],
            ..TagView::default()
        },
        ..ObjectList::default()
    };
    let footer = list_box(&mut resources, &repository.display_name(), &list, false);
    // The two-column view renders its header before its tabs.
    let header = phabricator::header(&context, "Tags", "fa-tags").render(&mut resources);
    let tabs = phabricator::tabs(&mut resources, &context, "tags");
    let body = crate::phui::views::two_column_tabs(&mut resources, &header, &tabs, &footer);
    let crumbs = phabricator::crumbs(&context, &Last::List("Tags"));
    phabricator::render(
        state,
        headers,
        &chrome,
        &mut resources,
        (
            &context,
            "Tags",
            crumbs,
            vec!["diffusion-history-view".to_owned()],
        ),
        &body,
    )
}
