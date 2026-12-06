//! `/source/<x>/refs/<blob>` (`DiffusionRefTableController`): how the
//! page's ref resolves, from the database caches
//! (`DiffusionCachedResolveRefsQuery`) and from the working copy
//! (`diffusion.resolverefs`), side by side.

use axum::response::{IntoResponse, Response};
use phab_app_diffusion::refs;
use serde_json::Value;

use super::{Context, local_name};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::harbormaster::method_error;
use crate::state::WebState;
use crate::system::{self, Body, PageBuilder, Section, Table};
use crate::viewer::WebUser;

/// The cached and the working copy's answers for one ref and match.
#[derive(Default)]
struct Row {
    cache: Option<Value>,
    vcs: Option<Value>,
}

/// `DiffusionView::linkCommit()`.
fn link_commit(context: &Context, hash: &str) -> String {
    format!(
        "<a href=\"{}\">{}</a>",
        escape(&context.repository.commit_uri(hash)),
        escape(&local_name(&context.repository, hash))
    )
}

fn text<'a>(info: Option<&'a Value>, key: &str) -> Option<&'a str> {
    info.and_then(|info| info.get(key)).and_then(Value::as_str)
}

fn open_state(info: Option<&Value>) -> String {
    match info {
        None => String::new(),
        Some(info) if info.get("closed").is_some_and(phab_core::php::is_truthy) => {
            "Closed".to_owned()
        }
        Some(_) => "Open".to_owned(),
    }
}

/// `GET <repository>/refs/<blob>`, in the Phabricator style when
/// `phabricator` holds the request's headers.
pub(crate) async fn page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    context: Context,
    (phabricator, query): (Option<&axum::http::HeaderMap>, Option<&str>),
) -> Result<Response, PageError> {
    if phabricator.is_some() {
        super::phabricator::check(&context, query)?;
    }
    let reference = context.branch.clone();
    let names = std::slice::from_ref(&reference);
    let cached = refs::resolve_cached(state.database(), &context.drequest.repository, names, None)
        .await
        .map_err(method_error)?;
    let vcs = refs::resolve(&context.drequest.copy, names, None)
        .await
        .map_err(method_error)?;
    // $all[$ref][$type/$identifier], caches first.
    let mut all: Vec<(String, Vec<(String, Row)>)> = Vec::new();
    for (source, resolved) in [(true, cached), (false, vcs)] {
        for (key, matches) in resolved {
            let name = key.text();
            let index = if let Some(index) = all.iter().position(|(known, _)| *known == name) {
                index
            } else {
                all.push((name, Vec::new()));
                all.len() - 1
            };
            for (_, info) in matches.iter() {
                let id = format!(
                    "{}/{}",
                    text(Some(info), "type").unwrap_or_default(),
                    text(Some(info), "identifier").unwrap_or_default()
                );
                let rows = &mut all[index].1;
                let position =
                    if let Some(position) = rows.iter().position(|(known, _)| *known == id) {
                        position
                    } else {
                        rows.push((id, Row::default()));
                        rows.len() - 1
                    };
                let row = &mut rows[position].1;
                if source {
                    row.cache = Some(info.clone());
                } else {
                    row.vcs = Some(info.clone());
                }
            }
        }
    }
    let mut table = Vec::new();
    for (name, rows) in &all {
        for (_, row) in rows {
            let (cache, vcs) = (row.cache.as_ref(), row.vcs.as_ref());
            let kind = text(vcs, "type")
                .filter(|kind| phab_core::php::is_truthy_str(kind))
                .or_else(|| text(cache, "type"))
                .unwrap_or_default();
            let link = |info: Option<&Value>, key: &str| {
                text(info, key)
                    .map(|hash| link_commit(&context, hash))
                    .unwrap_or_default()
            };
            table.push(vec![
                escape(name),
                escape(kind),
                link(vcs, "identifier"),
                link(cache, "identifier"),
                open_state(vcs),
                open_state(cache),
                link(vcs, "alternate"),
            ]);
        }
    }
    if let Some(headers) = phabricator {
        return phabricator_page(state, viewer, headers, &context, table).await;
    }
    let repository = &context.repository;
    let page = PageBuilder::new(format!("Ref \"{reference}\""))
        .title(format!("{reference} · Ref · {}", repository.display_name()))
        .nav(vec![
            system::Link::new(repository.display_name(), repository.uri()),
            system::Link::new("Refs", context.current.clone()).inactive(true),
        ])
        .section(Section::new(
            format!("Ref \"{reference}\""),
            Body::Table(Table {
                headers: vec![
                    "Ref",
                    "Type",
                    "Hash",
                    "Cached Hash",
                    "State",
                    "Cached State",
                    "Alternate",
                ],
                rows: table,
                empty: "No data available.".to_owned(),
            }),
        ));
    let current = context.current.parse().unwrap_or_default();
    Ok(page.build(state, viewer, &current).into_response())
}

/// The page in the Phabricator style: the table in a collapsed box under
/// `buildCrumbs()` (the repository and its branch, unlinked) and "Refs".
async fn phabricator_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &axum::http::HeaderMap,
    context: &Context,
    rows: Vec<Vec<String>>,
) -> Result<Response, PageError> {
    use crate::phui::Resources;
    use crate::phui::layout::Table as PhuiTable;
    use crate::phui::views::{Crumb, ObjectBox};

    let chrome = super::phabricator::chrome(state, viewer, headers).await?;
    let mut resources = Resources::new(0);
    // `loadDiffusionContext()`.
    resources.require("diffusion-repository-css");
    let reference = context.branch.clone();
    let table = PhuiTable {
        headers: [
            "Ref",
            "Type",
            "Hash",
            "Cached Hash",
            "State",
            "Cached State",
            "Alternate",
        ]
        .map(str::to_owned)
        .to_vec(),
        rows: rows
            .into_iter()
            .map(|row| row.into_iter().map(Some).collect())
            .collect(),
        ..PhuiTable::default()
    };
    let mut table_box = ObjectBox::new();
    table_box.header_text = Some(format!("Ref \"{reference}\""));
    table_box.collapsed = true;
    table_box.children = Box::new(move |resources: &mut Resources| table.render(resources));
    let body = table_box.render(&mut resources);
    let mut crumbs = super::phabricator::crumbs(context, &super::phabricator::Last::Home);
    crumbs.push(Crumb {
        name: "Refs".to_owned(),
        href: None,
        icon: None,
    });
    let page = crate::phui::page::Page {
        title: format!(
            "{reference} \u{b7} Ref \u{b7} {}",
            context.repository.display_name()
        ),
        application: &super::search::DIFFUSION,
        crumb_actions: Vec::new(),
        crumbs,
        crumbs_border: false,
        nav: None,
        application_menu: Vec::new(),
        classes: Vec::new(),
    };
    let config = state.config();
    let html = chrome.render(&mut resources, config, &page, &body, headers)?;
    Ok(crate::phui::page::html_response(
        config,
        headers,
        state.now(),
        html,
    ))
}
