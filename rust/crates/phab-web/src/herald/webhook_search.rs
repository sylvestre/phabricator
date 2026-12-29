//! `/herald/webhook/` and its builtin queries in the Phabricator style:
//! `HeraldWebhookSearchEngine` on [`crate::search_page`], the webhooks the
//! viewer can see as `renderResultList()` lists them (their URI, and their
//! status as an icon), under Herald's "Webhooks" crumb, with Herald's
//! application menu.
//!
//! Since `wip/herald-tail-4`, the advanced search (`query/advanced/`, the
//! empty query PHP saves) and the Saved Queries page (`query/edit/`).
//!
//! Left to PHP (`421`), on top of what [`crate::search_page`] leaves it:
//! any query string, more than a page of webhooks, and configured webhook
//! forms for viewers who can create webhooks (the crumb's action).

use axum::http::HeaderMap;
use axum::response::Response;
use phab_app_herald::web as herald;

use super::search::{ENGINE as RULE_ENGINE, HERALD};
use super::webhooks::{status, visible};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::phui::Resources;
use crate::phui::form::{CheckboxLabel, Control};
use crate::phui::views::{Attribute, ObjectItem, ObjectList};
use crate::search_page::{self, Engine};
use crate::state::WebState;
use crate::viewer::WebUser;

/// `HeraldWebhookSearchEngine`, whose controller adds the "Webhooks"
/// crumb and whose "Edit Query" links to Herald's search.
const ENGINE: Engine = Engine {
    class: "HeraldWebhookSearchEngine",
    base: "/herald/webhook/",
    application_uri: "/herald/",
    parent_crumbs: &[("Webhooks", "/herald/webhook/")],
    application: &HERALD,
    builtins: &[("active", "Active"), ("all", "All")],
    can_export: false,
    can_use_in_panel: true,
    menu_crumb_actions: false,
    application_crumb: None,
    more_navigation: &[],
};

/// The page size of `PhabricatorApplicationSearchEngine`.
const PAGE_SIZE: usize = 100;

/// `HeraldWebhook::getStatusDisplayNameMap()`.
const STATUSES: [(&str, &str); 3] = [
    ("firehose", "Firehose"),
    ("enabled", "Enabled"),
    ("disabled", "Disabled"),
];

/// `buildSearchForm()` of a builtin query: the active ones check the
/// statuses which fire.
fn controls(key: &str) -> Vec<Control> {
    let boxes = STATUSES
        .iter()
        .map(|(status, name)| {
            (
                (*status).to_owned(),
                CheckboxLabel::Text((*name).to_owned()),
                key == "active" && *status != "disabled",
            )
        })
        .collect();
    vec![
        Control::Checkboxes {
            label: "Status".to_owned(),
            name: "statuses[]".to_owned(),
            boxes,
        },
        Control::Tokenizer {
            label: "Tags".to_owned(),
            name: "projectPHIDs".to_owned(),
            datasource: "PhabricatorProjectLogicalDatasource".to_owned(),
            placeholder: "Type a project name or function...".to_owned(),
            tokens: Vec::new(),
        },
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
    ]
}

/// `/herald/webhook/` (`key` is `None`) or `/herald/webhook/query/<key>/`
/// in the Phabricator style.
/// The webhooks' crumb action ("Create Webhook").
async fn create_webhook_action<S: WebState>(
    state: &S,
    viewer: &WebUser,
) -> Result<crate::phui::views::CrumbAction, PageError> {
    search_page::CreateForm {
        engine: "herald.webhook",
        application: super::APPLICATION,
        capability: ("herald.webhooks", "admin"),
        name: "Create Webhook",
        edit_uri: "/herald/webhook/edit/",
    }
    .crumb_action(state, viewer)
    .await
}

pub(crate) async fn render<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    path: &str,
    key: Option<&str>,
    query: Option<&str>,
) -> Result<Response, PageError> {
    if key == Some("edit") {
        let create = create_webhook_action(state, viewer).await?;
        return search_page::manage_page(state, viewer, headers, &ENGINE, (query, vec![create]))
            .await;
    }
    if key == Some("advanced") {
        let builtin_controls = |key: &str| controls(key);
        return crate::diffusion::search::empty_advanced(
            state,
            viewer,
            (headers, path, query),
            &ENGINE,
            crate::diffusion::search::Advanced {
                empty: crate::diffusion::search::parameters(serde_json::json!({
                    "statuses": [], "ids": [], "phids": [], "projectPHIDs": [], "order": null,
                })),
                controls: controls(""),
                builtin_controls: Some(&builtin_controls),
                crumb_actions: vec![create_webhook_action(state, viewer).await?],
                navigation: Vec::new(),
            },
        )
        .await;
    }
    let (key, title) = ENGINE.check(state, viewer, key, query).await?;
    let create = create_webhook_action(state, viewer).await?;
    let (items, has_more) = items(state, viewer, key, PAGE_SIZE).await?;
    if has_more {
        return Err(PageError::Fallback("more than a page of webhooks"));
    }
    let frame = search_page::Frame::load(state, viewer, headers).await?;
    let resources = Resources::new(0);
    let query = search_page::Query {
        key,
        title,
        controls: controls(key),
        crumb_actions: vec![create],
        result_actions: Vec::new(),
        table: false,
        // `HeraldController` builds Herald's menu.
        new_user: false,
        application_menu: Some(RULE_ENGINE.frame_navigation(&frame, None)),
        pager: None,
        results: Box::new(move |resources: &mut Resources| {
            ObjectList {
                items,
                no_data: Some("No webhooks found.".to_owned()),
                ..ObjectList::default()
            }
            .render(resources)
        }),
    };
    search_page::render(
        state, viewer, headers, path, &ENGINE, &frame, resources, query,
    )
}

/// The webhooks of the builtin query `key` the viewer can see, a page of
/// `page_size` as `renderResultList()` lists them, and whether there are
/// more (`PhabricatorCursorPagedPolicyAwareQuery`: pages of rows until a
/// page of them, and one more, is visible).
pub(crate) async fn items<S: WebState>(
    state: &S,
    viewer: &WebUser,
    key: &str,
    page_size: usize,
) -> Result<(Vec<ObjectItem>, bool), PageError> {
    let statuses: Option<&[&str]> = (key == "active").then_some(&["firehose", "enabled"]);
    let mut shown = Vec::new();
    let mut before = None;
    loop {
        let rows = herald::webhooks(state.database(), statuses, before, page_size + 1).await?;
        let exhausted = rows.len() <= page_size;
        before = rows.last().map(|row| row.id);
        shown.extend(visible(state, viewer, rows).await?);
        if shown.len() > page_size || exhausted {
            break;
        }
    }
    let has_more = shown.len() > page_size;
    shown.truncate(page_size);
    let items = shown
        .into_iter()
        .map(|hook| {
            let (icon, name) = status(&hook.status);
            ObjectItem {
                object_name: Some(format!("Webhook {}", hook.id)),
                header: hook.name,
                href: Some(format!("/herald/webhook/view/{}/", hook.id)),
                attributes: vec![Attribute::Html(escape(&hook.webhook_uri))],
                icons: vec![(icon.to_owned(), escape(name))],
                disabled: hook.status == "disabled",
                ..ObjectItem::default()
            }
        })
        .collect();
    Ok((items, has_more))
}
