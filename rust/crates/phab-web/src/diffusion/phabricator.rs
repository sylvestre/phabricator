//! What the pages of a repository share in the Phabricator style
//! (`DiffusionController`): the crumbs (`buildCrumbList()`), the tabs
//! (`buildTabsView()`), the branch tag of the header (`renderBranchTag()`),
//! the commit tags of the lists, and the page around the two-column view.

use axum::http::HeaderMap;
use axum::response::Response;

use super::search::DIFFUSION;
use super::{Context, Link, local_name, truncate};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::phui::page::{self, Chrome, Page};
use crate::phui::views::{Crumb, Header, ListItem, Tag, list_view};
use crate::phui::{Attrs, Resources, TagView, phutil_tag};
use crate::state::WebState;
use crate::viewer::WebUser;

/// The last crumb of a page (`buildCrumbList()`'s spec).
pub(super) enum Last<'a> {
    /// The repository's home: the repository and its branch, unlinked.
    Home,
    /// The branches or tags: the repository, linked, then the list.
    List(&'a str),
    /// A view of the branch (history, browse): the repository and its
    /// branch, linked, then the view.
    View(&'a str),
}

/// The crumbs of a repository's page.
pub(super) fn crumbs(context: &Context, last: &Last<'_>) -> Vec<Crumb> {
    let repository = &context.repository;
    let mut crumbs = vec![Crumb {
        name: DIFFUSION.name.to_owned(),
        href: Some("/diffusion/".to_owned()),
        icon: Some(DIFFUSION.icon.to_owned()),
    }];
    let with_branch = format!("{} ({})", repository.name, context.branch);
    let home = context.uri(
        "branch",
        Link {
            path: Some("/"),
            ..Link::default()
        },
    );
    match last {
        Last::Home => crumbs.push(Crumb {
            name: with_branch,
            href: None,
            icon: None,
        }),
        Last::View(name) => {
            crumbs.push(Crumb {
                name: with_branch,
                href: Some(home),
                icon: None,
            });
            crumbs.push(Crumb {
                name: (*name).to_owned(),
                href: None,
                icon: None,
            });
        }
        Last::List(name) => {
            crumbs.push(Crumb {
                name: repository.name.clone(),
                href: Some(home),
                icon: None,
            });
            crumbs.push(Crumb {
                name: (*name).to_owned(),
                href: None,
                icon: None,
            });
        }
    }
    crumbs
}

/// `buildTabsView()`: Code, Branches, Tags and History, with `selected`
/// selected.
pub(super) fn tabs(resources: &mut Resources, context: &Context, selected: &str) -> String {
    let items: Vec<ListItem> = context
        .tabs(selected)
        .into_iter()
        .map(|tab| {
            let mut item = ListItem {
                icon: Some(tab.icon.to_owned()),
                selected: tab.selected,
                ..ListItem::link(tab.name, tab.href)
            };
            item.view.sigils.clear();
            item
        })
        .collect();
    list_view(
        resources,
        &items,
        &TagView::default(),
        Some("phui-list-tabbar"),
    )
}

/// `renderBranchTag()`.
pub(super) fn branch_tag(context: &Context) -> Tag {
    Tag {
        name: truncate(&context.branch, 24),
        color: Some("indigo".to_owned()),
        kind: Some("outline"),
        border: Some("border-none"),
        view: TagView {
            classes: vec!["diffusion-header-branch-tag".to_owned()],
            ..TagView::default()
        },
        ..Tag::default()
    }
}

/// The header of the lists and views of a branch: a title with its icon,
/// and the branch tag.
pub(super) fn header(context: &Context, title: &str, icon: &str) -> Header {
    Header {
        icon: Some(icon.to_owned()),
        tags: vec![branch_tag(context)],
        ..Header::new(title)
    }
}

/// `renderSymbolicCommit()`: the symbolic commit, with a tag icon.
pub(super) fn symbolic_tag(commit: &str) -> Tag {
    Tag {
        name: truncate(commit, 24),
        icon: Some("fa-tag".to_owned()),
        color: Some("indigo".to_owned()),
        border: Some("border-none"),
        ..Tag::default()
    }
}

/// `renderCommitHashTag()`: the stable commit, linked.
pub(super) fn commit_hash_tag(context: &Context, hash: &str) -> Tag {
    // `generateURI()` of the "commit" action: the commit's URI.
    let href = context.repository.commit_uri(hash);
    Tag {
        name_html: Some(phutil_tag(
            "a",
            &Attrs::new().with("href", href),
            Some(&escape(&local_name(&context.repository, hash))),
        )),
        color: Some("indigo".to_owned()),
        border: Some("border-none"),
        ..Tag::default()
    }
}

/// `renderPathLinks()`: the repository and each directory of the path,
/// linked to `action`, with PHP's dividers.
pub(super) fn path_links(context: &Context, action: &str) -> String {
    let divider = phutil_tag(
        "span",
        &Attrs::new().with("class", "phui-header-divider"),
        Some("/"),
    );
    let name = escape(&context.repository.display_name());
    // `array_filter()` drops the empty parts, and "0".
    let parts: Vec<&str> = context
        .path
        .trim_matches('/')
        .split('/')
        .filter(|part| !part.is_empty() && *part != "0")
        .collect();
    if parts.is_empty() {
        return format!("{name}{divider}");
    }
    let link = |path: &str, text: &str| {
        let href = context.uri(
            action,
            Link {
                path: Some(path),
                ..Link::default()
            },
        );
        phutil_tag("a", &Attrs::new().with("href", href), Some(text))
    };
    let mut html = format!("{}{divider}", link("", &name));
    let mut accumulated = String::new();
    for (index, part) in parts.iter().enumerate() {
        accumulated = format!("{accumulated}/{part}");
        if index + 1 == parts.len() {
            html.push_str(&escape(part));
        } else {
            html.push_str(&link(&format!("{accumulated}/"), &escape(part)));
            html.push_str(&divider);
        }
    }
    html
}

/// The slim tag of a commit in a list, linked to the commit.
pub(super) fn commit_tag(context: &Context, hash: &str, href: String) -> Tag {
    Tag {
        name: local_name(&context.repository, hash),
        color: Some("indigo".to_owned()),
        slim: true,
        border: Some("border-none"),
        href: Some(href),
        ..Tag::default()
    }
}

/// The page around `body`, titled `title` and the repository's display
/// name, with the crumbs and the page's classes.
pub(super) fn render<S: WebState>(
    state: &S,
    headers: &HeaderMap,
    chrome: &Chrome,
    resources: &mut Resources,
    (context, title, crumbs, classes): (&Context, &str, Vec<Crumb>, Vec<String>),
    body: &str,
) -> Result<Response, PageError> {
    let page = Page {
        title: format!("{title} \u{b7} {}", context.repository.display_name()),
        application: &DIFFUSION,
        crumb_actions: Vec::new(),
        crumbs,
        crumbs_border: true,
        nav: None,
        application_menu: Vec::new(),
        classes,
    };
    let html = chrome.render(resources, state.config(), &page, body, headers)?;
    Ok(page::html_response(
        state.config(),
        headers,
        state.now(),
        html,
    ))
}

/// The checks of the pages of a repository in the Phabricator style:
/// query strings but a first page go to PHP, as do repositories in a
/// space.
pub(super) fn check(context: &Context, query: Option<&str>) -> Result<(), PageError> {
    if let Some(reason) = page::unsupported_request(query) {
        return Err(PageError::Fallback(reason));
    }
    if query.is_some_and(|query| !query.is_empty()) {
        return Err(PageError::Fallback("query parameters"));
    }
    if context
        .repository
        .subject()
        .space
        .clone()
        .flatten()
        .is_some()
    {
        return Err(PageError::Fallback("repositories in spaces"));
    }
    Ok(())
}

/// [`check()`] of a directory's browse page
/// (`DiffusionBrowseController`), whose controller reads only `grep` (a
/// search, when not empty), the pager's `offset` and `lint` (the
/// request's lint commit) of the parameters: the others draw the same
/// page (`view` only shows on an empty listing, which is PHP's), but
/// `AphrontRequest`'s own (`__…`).
pub(super) fn check_browse(context: &Context, query: Option<&str>) -> Result<(), PageError> {
    page::ignored_parameters(query, "query parameters")?;
    for (key, value) in form_urlencoded::parse(query.unwrap_or_default().as_bytes()) {
        match key.as_ref() {
            "grep" if !value.is_empty() => {
                return Err(PageError::Fallback("code searches (grep)"));
            }
            "offset" | "lint" => return Err(PageError::Fallback("query parameters")),
            _ => {}
        }
    }
    check(context, None)
}

/// Loads the chrome of a repository's page for the viewer.
pub(super) async fn chrome<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
) -> Result<Chrome, PageError> {
    Chrome::load(state, viewer, headers).await
}
