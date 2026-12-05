//! `/herald/webhook/` and its builtin queries in the Phabricator style:
//! `HeraldWebhookSearchEngine` on [`crate::search_page`], the webhooks the
//! viewer can see as `renderResultList()` lists them (their URI, and their
//! status as an icon), under Herald's "Webhooks" crumb, with Herald's
//! application menu.
//!
//! Left to PHP (`421`), on top of what [`crate::search_page`] leaves it:
//! any query string, more than a page of webhooks, and viewers who can
//! create webhooks (the crumb's action).

use axum::http::HeaderMap;
use axum::response::Response;
use phab_app_herald::web as herald;

use super::search::{ENGINE as RULE_ENGINE, HERALD};
use super::webhooks::{status, visible};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::phui::Resources;
use crate::phui::form::{CheckboxLabel, Control};
use crate::phui::views::{Attribute, CrumbAction, ObjectItem, ObjectList};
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
pub(crate) async fn render<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    path: &str,
    key: Option<&str>,
    query: Option<&str>,
) -> Result<Response, PageError> {
    let (key, title) = ENGINE.check(state, viewer, key, query).await?;
    if crate::favorites::has_application_capability(
        state,
        &viewer.user.viewer(),
        super::APPLICATION,
        ("herald.webhooks", "admin"),
    )
    .await?
    {
        return Err(PageError::Fallback("a viewer who can create webhooks"));
    }
    let statuses: Option<&[&str]> = (key == "active").then_some(&["firehose", "enabled"]);
    // `PhabricatorCursorPagedPolicyAwareQuery`: pages of rows until a page
    // of them is visible.
    let mut shown = Vec::new();
    let mut before = None;
    loop {
        let rows = herald::webhooks(state.database(), statuses, before, PAGE_SIZE + 1).await?;
        let exhausted = rows.len() <= PAGE_SIZE;
        before = rows.last().map(|row| row.id);
        shown.extend(visible(state, viewer, rows).await?);
        if shown.len() > PAGE_SIZE || exhausted {
            break;
        }
    }
    if shown.len() > PAGE_SIZE {
        return Err(PageError::Fallback("more than a page of webhooks"));
    }
    let frame = search_page::Frame::load(state, viewer, headers).await?;
    let resources = Resources::new(0);
    let items: Vec<ObjectItem> = shown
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
    let query = search_page::Query {
        key,
        title,
        controls: controls(key),
        crumb_actions: vec![CrumbAction {
            name: "Create Webhook".to_owned(),
            href: "/herald/webhook/edit/nocreate/".to_owned(),
            icon: Some("fa-plus-square".to_owned()),
            workflow: true,
            disabled: true,
        }],
        result_actions: Vec::new(),
        table: false,
        // `HeraldController` builds Herald's menu.
        new_user: false,
        application_menu: Some(RULE_ENGINE.navigation(None)),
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
