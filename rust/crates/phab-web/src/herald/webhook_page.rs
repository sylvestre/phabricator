//! `/herald/webhook/view/<id>/[request/<requestID>/]` in the Phabricator
//! style: `HeraldWebhookViewController` as PHP renders it, in its order.
//! The main column (the details, the rules calling the webhook, the recent
//! requests as `HeraldWebhookRequestListView` draws them, the timeline of
//! the webhook's transactions) renders first, then the curtain (the
//! controller's four actions, the "Tags" and "Referenced Files" panels of
//! the curtain extensions) and the header, with the status and the view
//! policy.
//!
//! PHP computes the error backoff warning, then throws it away (it sets
//! `$warnings` again before rendering), so the page never shows it.
//!
//! Left to PHP (`421`), on top of what the modern page leaves it (webhooks
//! called by object rules): query strings, silent mode (its warning is
//! remarkup), tags Rust can't render (subprojects, milestones, archived
//! and hidden projects), referenced files, policies other than the
//! global and custom ones, request objects whose handles Rust doesn't
//! load, rule authors the hovercards don't load, timelines with
//! transactions other than the webhook's own and its policies, and what
//! the timeline and the chrome can't draw.

use std::collections::HashSet;

use axum::http::HeaderMap;
use axum::response::Response;
use phab_app_harbormaster::web::{Transaction, TransactionTable};
use phab_app_herald::web::{self as herald, RuleFilter};
use phab_app_herald::webhook::{self, Webhook};
use phab_core::Phid;
use serde_json::{Value, json};

use super::rule::visible_rules;
use super::rule_page::{Piece, author_images, build_events, load_titled_timeline};
use super::search::{ENGINE, HERALD};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::harbormaster::{self, Scope};
use crate::page_handles::PageHandles;
use crate::phui::layout::Table;
use crate::phui::page::{self, Chrome, Page};
use crate::phui::views::{
    Action, Button, Crumb, Header, Icon, ObjectBox, ObjectList, Tag, property_list,
};
use crate::phui::{Attrs, Resources, TagView, div, timeline};
use crate::state::WebState;
use crate::viewer::WebUser;

/// `HeraldWebhook::getStatusSpecifications()`: icon, color and name.
fn status_spec(status: &str) -> Result<(&'static str, &'static str, &'static str), PageError> {
    Ok(match status {
        "firehose" => ("fa-star-o", "orange", "Firehose"),
        "enabled" => ("fa-check", "bluegrey", "Enabled"),
        "disabled" => ("fa-ban", "indigo", "Disabled"),
        _ => return Err(PageError::Fallback("webhooks of an unknown status")),
    })
}

/// The icon and name of a global or custom policy
/// (`PhabricatorPolicy::getShortName()`, as the header shows it).
pub(crate) fn policy_icon_name(policy: &str) -> Result<(&'static str, &'static str), PageError> {
    Ok(match policy {
        "public" => ("fa-globe", "Public"),
        "users" => ("fa-users", "All Users"),
        "admin" => ("fa-eye", "Administrators"),
        "no-one" => ("fa-ban", "No One"),
        _ if policy.starts_with("PHID-PLCY-") => ("fa-certificate", "Custom Policy"),
        _ => {
            return Err(PageError::Fallback(
                "policies other than global and custom ones",
            ));
        }
    })
}

/// `renderPolicyName()` of a global or custom policy in a policy
/// transaction's title (`old` or `new`).
pub(crate) fn policy_title_name(
    policy: &Value,
    state: &str,
    phid: &Phid,
) -> Result<String, PageError> {
    let policy = policy
        .as_str()
        .ok_or(PageError::Fallback("an unusual policy transaction"))?;
    Ok(match policy {
        // `getFullName()`.
        "public" => "Public (No Login Required)".to_owned(),
        "users" => "All Users".to_owned(),
        "admin" => "Administrators".to_owned(),
        "no-one" => "No One".to_owned(),
        _ if policy.starts_with("PHID-PLCY-") => format!(
            "<a href=\"/transactions/{state}/{}/\" data-sigil=\"workflow\">Custom Policy</a>",
            escape(phid.as_str())
        ),
        _ => {
            return Err(PageError::Fallback(
                "policies other than global and custom ones",
            ));
        }
    })
}

/// `PhabricatorApplicationTransaction::shouldHide()` of the webhook's
/// transactions.
fn should_hide(transaction: &Transaction) -> bool {
    let kind = transaction.transaction_type.as_str();
    let is_policy = matches!(kind, "core:view-policy" | "core:edit-policy");
    let is_create = transaction.metadata_flag("core.create");
    if is_create && kind != "core:create" && !is_policy {
        let empty = match &transaction.old_value {
            Value::Null => true,
            Value::String(text) => text.is_empty(),
            Value::Array(items) => items.is_empty(),
            Value::Object(map) => map.is_empty(),
            Value::Number(number) => number.as_i64() == Some(0),
            Value::Bool(_) => false,
        };
        if empty {
            return true;
        }
    }
    if is_create && transaction.metadata_flag("core.default") {
        return true;
    }
    // Policy changes from before the "create" flags.
    is_policy && !is_create && transaction.old_value.is_null()
}

/// `renderValue()` of a text.
fn value(text: &str) -> Piece {
    Piece::Html(format!(
        "<span class=\"phui-timeline-value\">{}</span>",
        escape(text)
    ))
}

/// A text value of a transaction (`renderOldValue()`, `renderNewValue()`).
fn text_value(value_json: &Value) -> Result<Piece, PageError> {
    match value_json {
        Value::String(text) => Ok(value(text)),
        Value::Null => Ok(value("")),
        _ => Err(PageError::Fallback("an unusual webhook transaction")),
    }
}

/// `getDisplayNameForStatus()`.
fn status_name(status: &Value) -> Result<String, PageError> {
    let status = status
        .as_str()
        .ok_or(PageError::Fallback("an unusual webhook transaction"))?;
    Ok(match status {
        "firehose" => "Firehose".to_owned(),
        "enabled" => "Enabled".to_owned(),
        "disabled" => "Disabled".to_owned(),
        _ => format!("Unknown (\"{status}\")"),
    })
}

/// `getTitle()` and `getIcon()` of the webhook's transactions.
fn title(
    transaction: &Transaction,
    object: &Phid,
) -> Result<(&'static str, Vec<Piece>), PageError> {
    let author = Piece::Link(transaction.author_phid.clone());
    let text = |html: &str| Piece::Html(html.to_owned());
    let policy = |what: &str| -> Result<(&'static str, Vec<Piece>), PageError> {
        let new = policy_title_name(&transaction.new_value, "new", &transaction.phid)?;
        let sentence = if transaction.metadata_flag("core.create") {
            format!(" created this object with {what} \"{new}\".")
        } else {
            let old = policy_title_name(&transaction.old_value, "old", &transaction.phid)?;
            format!(" changed the {what} from \"{old}\" to \"{new}\".")
        };
        Ok((
            "fa-lock",
            vec![
                Piece::Link(transaction.author_phid.clone()),
                Piece::Html(sentence),
            ],
        ))
    };
    Ok(match transaction.transaction_type.as_str() {
        "core:create" => (
            "fa-pencil",
            vec![
                author,
                Piece::Discard(object.clone()),
                text(" created this webhook."),
            ],
        ),
        "core:view-policy" => return policy("visibility"),
        "core:edit-policy" => return policy("edit policy"),
        "name" => (
            "fa-pencil",
            vec![
                author,
                text(" renamed this webhook from "),
                text_value(&transaction.old_value)?,
                text(" to "),
                text_value(&transaction.new_value)?,
                text("."),
            ],
        ),
        "uri" => (
            "fa-pencil",
            vec![
                author,
                text(" changed the URI for this webhook from "),
                text_value(&transaction.old_value)?,
                text(" to "),
                text_value(&transaction.new_value)?,
                text("."),
            ],
        ),
        "status" => (
            "fa-pencil",
            vec![
                author,
                text(" changed hook status from "),
                value(&status_name(&transaction.old_value)?),
                text(" to "),
                value(&status_name(&transaction.new_value)?),
                text("."),
            ],
        ),
        _ => return Err(PageError::Fallback("a webhook transaction not ported")),
    })
}

/// `HeraldWebhookRequest::getErrorTypeForDisplay()`.
fn error_type_name(error_type: &str) -> &str {
    match error_type {
        "hook" => "Hook Error",
        "http" => "HTTP Status Code",
        "timeout" => "Request Timeout",
        _ => error_type,
    }
}

/// `HeraldWebhookRequest::getErrorCodeForDisplay()`.
fn error_code_name<'a>(error_type: &str, error_code: &'a str) -> &'a str {
    if error_type != "hook" {
        return error_code;
    }
    match error_code {
        "silent" => "In Silent Mode",
        "disabled" => "Hook Disabled",
        "uri" => "Invalid URI",
        "object" => "Invalid Object",
        _ => error_code,
    }
}

/// `newCurtainView()` with the controller's actions and the panels of the
/// curtain extensions: "Tags" and "Referenced Files".
fn curtain(
    resources: &mut Resources,
    action_list_id: &str,
    actions: &[Action],
    (tag_handles, tags): (&crate::revision_view::Handles, &[Phid]),
) -> Result<String, PageError> {
    resources.require("phui-curtain-view-css");
    let list = crate::phui::views::action_list_with_id(resources, actions, Some(action_list_id));
    let tag_list = crate::revision_view::tag_list(resources, tag_handles, tags)?;
    let mut panels = String::new();
    for (header, body) in [
        ("Tags", tag_list),
        (
            "Referenced Files",
            crate::object_curtain::ref_list(resources, ""),
        ),
    ] {
        let content = format!(
            "{}{}",
            div("phui-curtain-panel-header", header),
            div("phui-curtain-panel-body", &body)
        );
        panels.push_str(&TagView::default().render(
            resources,
            "div",
            Attrs::new().with("class", "phui-curtain-panel"),
            Some(&content),
        ));
    }
    let mut curtain_box = ObjectBox::new();
    curtain_box
        .classes
        .push("phui-two-column-properties".to_owned());
    curtain_box.children = Box::new(move |_| format!("{list}{panels}"));
    let rendered = curtain_box.render(resources);
    Ok(TagView::default().render(resources, "div", Attrs::new(), Some(&rendered)))
}

/// `GET /herald/webhook/view/<id>/[request/<requestID>/]` in the
/// Phabricator style, for a webhook the viewer can see.
#[expect(
    clippy::too_many_lines,
    reason = "PHP renders it in one method, whose order the metadata follows"
)]
pub(super) async fn render<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    (hook, can_edit): (&Webhook, bool),
    highlight: Option<i64>,
    query: Option<&str>,
) -> Result<Response, PageError> {
    if let Some(reason) = page::unsupported_request(query) {
        return Err(PageError::Fallback(reason));
    }
    if query.is_some_and(|query| !query.is_empty()) {
        return Err(PageError::Fallback("query parameters"));
    }
    if state
        .config()
        .value("phabricator.silent")
        .is_some_and(phab_core::php::is_truthy)
    {
        return Err(PageError::Fallback("the silent mode warning"));
    }
    let database = state.database();
    let tags = phab_db::edges::load_destination_phids(
        database,
        std::slice::from_ref(&hook.phid),
        &[phab_db::edges::OBJECT_HAS_PROJECT],
        None,
    )
    .await?;
    let tag_handles = crate::revision_view::load_handles(state, viewer, &tags).await?;
    crate::object_curtain::refuse_files_and_flags(state, viewer, &hook.phid).await?;
    let status = status_spec(&hook.status)?;
    let view_policy = policy_icon_name(&hook.view_policy)?;
    let scope = Scope::new(state, viewer);

    // The rules calling the webhook (`HeraldRuleListView`).
    let rule_ids = webhook::calling_rules(database, &hook.phid, 10).await?;
    let rules = herald::load_rules(
        database,
        &RuleFilter {
            ids: Some(&rule_ids),
            ..RuleFilter::default()
        },
    )
    .await?;
    if rules.iter().any(herald::RuleRow::is_object_rule) {
        return Err(PageError::Fallback("webhooks called by object rules"));
    }
    let rules = visible_rules(state, &scope, rules).await?;
    let mut rule_items = Vec::new();
    let authors: Vec<Phid> = rules
        .iter()
        .filter(|rule| rule.rule_type == "personal")
        .map(|rule| rule.author_phid.clone())
        .collect();
    let rule_handles = crate::hovercard::load_handles(state, viewer, &authors).await?;
    if authors
        .iter()
        .any(|author| !rule_handles.contains_key(author))
    {
        return Err(PageError::Fallback("rule authors Rust can't render"));
    }
    let mut valid_authors = Vec::new();
    for rule in &rules {
        valid_authors.push(super::rule::has_valid_author(state, rule).await?);
    }

    // `HeraldWebhookRequestListView`.
    let requests = webhook::requests(database, &hook.phid, 20).await?;
    // Test requests about the webhook itself name it (`HeraldWebhookPHIDType`).
    let objects: Vec<Phid> = requests
        .iter()
        .map(|request| request.object_phid.clone())
        .filter(|object| *object != hook.phid)
        .collect();
    let mut handles = super::load_handles(state, &scope, &objects).await?;
    handles.insert(hook.phid.clone(), super::webhook_view::own_handle(hook));

    let transactions = phab_app_harbormaster::web::transactions(
        database,
        TransactionTable::HeraldWebhook,
        &hook.phid,
    )
    .await?;
    let groups = load_titled_timeline(state, &scope, &transactions, should_hide, |transaction| {
        title(transaction, &hook.phid)
    })
    .await?;
    let timeline_authors: HashSet<Phid> = groups
        .iter()
        .flatten()
        .map(|item| item.transaction.author_phid.clone())
        .collect();
    let timeline_authors: Vec<Phid> = timeline_authors.into_iter().collect();
    let page_handles = PageHandles::load(state, viewer, &timeline_authors).await?;
    let images = author_images(state, &timeline_authors).await?;
    let chrome = Chrome::load(state, viewer, headers).await?;

    let mut resources = Resources::new(0);
    let action_list_id = resources.unique_id();

    let id = hook.id;
    let mut main = String::new();
    let details = vec![
        ("URI", escape(&hook.webhook_uri)),
        ("Status", escape(status.2)),
    ];
    let mut details_box = ObjectBox::new();
    details_box.header = Some(Header::new("Details"));
    details_box.background = Some("phui-box-blue-property".to_owned());
    details_box.children =
        Box::new(move |resources: &mut Resources| property_list(resources, &details));
    main.push_str(&details_box.render(&mut resources));

    for (rule, valid_author) in rules.iter().zip(valid_authors) {
        rule_items.push(super::search::rule_item(
            &mut resources,
            rule,
            &rule_handles,
            valid_author,
        ));
    }
    let more = Button {
        text: Some("View All Rules".to_owned()),
        icon: Some(Icon::new("fa-list-ul")),
        ..Button::link(format!("/herald/?affectedPHID={}", hook.phid.as_str()))
    };
    let mut rules_box = ObjectBox::new();
    rules_box.header = Some(Header {
        action_links: vec![more],
        ..Header::new("Called By Herald Rules")
    });
    rules_box.background = Some("phui-box-blue-property".to_owned());
    rules_box.object_list = Some(ObjectList {
        items: rule_items,
        no_data: Some("No active Herald rules call this webhook.".to_owned()),
        ..ObjectList::default()
    });
    main.push_str(&rules_box.render(&mut resources));

    let mut rows = Vec::new();
    let mut row_classes = Vec::new();
    for request in &requests {
        let (icon, color, tip) = match request.status.as_str() {
            "queued" => ("fa-refresh", "blue", "Queued"),
            "sent" => ("fa-check", "green", "Sent"),
            "failed" => ("fa-times", "red", "Failed"),
            _ => return Err(PageError::Fallback("requests of an unknown status")),
        };
        row_classes.push((highlight == Some(request.id)).then(|| "highlighted".to_owned()));
        let icon = Icon {
            tooltip: Some(tip.to_owned()),
            ..Icon::new(format!("{icon} {color}"))
        }
        .render(&mut resources);
        let error_type = request.error_type.clone().unwrap_or_default();
        let error_code = request.error_code.clone().unwrap_or_default();
        let requested = (request.last_request_epoch != 0)
            .then(|| escape(&chrome.datetime(request.last_request_epoch)));
        rows.push(vec![
            Some(request.id.to_string()),
            Some(icon),
            Some(super::search::handle_link(harbormaster::handle(
                &handles,
                &request.object_phid,
            ))),
            Some(escape(error_type_name(&error_type))),
            Some(escape(error_code_name(&error_type, &error_code))),
            requested,
        ]);
    }
    let table = Table {
        headers: ["ID", "", "Object", "Type", "Code", "Requested At"]
            .into_iter()
            .map(str::to_owned)
            .collect(),
        column_classes: vec!["n", "", "wide", "", "", ""],
        rows,
        row_classes,
        zebra: true,
        ..Table::default()
    };
    let mut requests_box = ObjectBox::new();
    requests_box.header = Some(Header::new("Recent Requests"));
    requests_box.background = Some("phui-box-blue-property".to_owned());
    requests_box.collapsed = true;
    requests_box.children = Box::new(move |resources: &mut Resources| table.render(resources));
    main.push_str(&requests_box.render(&mut resources));

    let events = build_events(&mut resources, &page_handles, &groups, &images)?;
    main.push_str(&timeline::render(
        &mut resources,
        &chrome,
        &events,
        &json!([]),
        true,
    ));

    let actions = [
        (
            "Edit Webhook",
            "fa-pencil",
            format!("/herald/webhook/edit/{id}/"),
            !can_edit,
        ),
        (
            "New Test Request",
            "fa-cloud-upload",
            format!("/herald/webhook/test/{id}/"),
            true,
        ),
        (
            "View HMAC Key",
            "fa-key",
            format!("/herald/webhook/key/view/{id}/"),
            true,
        ),
        (
            "Regenerate HMAC Key",
            "fa-refresh",
            format!("/herald/webhook/key/cycle/{id}/"),
            true,
        ),
    ]
    .into_iter()
    .map(|(name, icon, uri, workflow)| Action {
        icon: Some(icon.to_owned()),
        disabled: !can_edit,
        workflow,
        ..Action::link(name, uri)
    })
    .collect::<Vec<_>>();
    let side = curtain(
        &mut resources,
        &action_list_id,
        &actions,
        (&tag_handles, &tags),
    )?;
    let header = Header {
        icon: Some("fa-cloud-upload".to_owned()),
        action_list_id: Some(action_list_id),
        status: Some(Tag {
            name: status.2.to_owned(),
            icon: Some(status.0.to_owned()),
            color: Some(status.1.to_owned()),
            view: TagView::default(),
            ..Tag::default()
        }),
        policy: Some((
            hook.phid.as_str().to_owned(),
            view_policy.0.to_owned(),
            view_policy.1.to_owned(),
        )),
        ..Header::new(hook.name.clone())
    }
    .render(&mut resources);
    let body = crate::phui::views::two_column(&mut resources, &[], &main, &side, &header);
    let page = Page {
        // `setTitle(array(...))`: joined with the separator.
        title: format!("Webhook {id} \u{b7} {}", hook.name),
        application: &HERALD,
        crumb_actions: Vec::new(),
        crumbs: vec![
            Crumb {
                name: HERALD.name.to_owned(),
                href: Some("/herald/".to_owned()),
                icon: Some(HERALD.icon.to_owned()),
            },
            Crumb {
                name: "Webhooks".to_owned(),
                href: Some("/herald/webhook/".to_owned()),
                icon: None,
            },
            Crumb {
                name: format!("Webhook {id}"),
                href: None,
                icon: None,
            },
        ],
        crumbs_border: true,
        nav: None,
        application_menu: ENGINE.navigation_for(viewer, None),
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
    use super::*;

    fn transaction(kind: &str, old: Value, new: Value, metadata: Value) -> Transaction {
        Transaction {
            id: 1,
            phid: Phid::new("PHID-XACT-HWBH-test000000001"),
            author_phid: Phid::new("PHID-USER-test000000000001"),
            view_policy: "public".to_owned(),
            edit_policy: "PHID-USER-test000000000001".to_owned(),
            comment_phid: None,
            transaction_type: kind.to_owned(),
            old_value: old,
            new_value: new,
            metadata: match metadata {
                Value::Object(map) => map,
                _ => serde_json::Map::new(),
            },
            content_source: "web".to_owned(),
            date_created: 0,
        }
    }

    #[test]
    fn creation_policies_show_unless_default() {
        let create = json!({"core.create": true});
        assert!(!should_hide(&transaction(
            "core:edit-policy",
            Value::Null,
            json!("admin"),
            create.clone()
        )));
        assert!(should_hide(&transaction(
            "core:view-policy",
            Value::Null,
            json!("users"),
            json!({"core.create": true, "core.default": true})
        )));
        assert!(should_hide(&transaction(
            "name",
            Value::Null,
            json!("Hook"),
            create
        )));
        assert!(should_hide(&transaction(
            "core:edit-policy",
            Value::Null,
            json!("admin"),
            json!({})
        )));
        assert!(!should_hide(&transaction(
            "status",
            json!("enabled"),
            json!("disabled"),
            json!({})
        )));
    }

    #[test]
    fn titles_render_values() {
        let object = Phid::new("PHID-HWBH-test000000000001");
        let (icon, pieces) = title(
            &transaction("status", json!("enabled"), json!("bogus"), json!({})),
            &object,
        )
        .unwrap();
        assert_eq!(icon, "fa-pencil");
        let html: String = pieces
            .iter()
            .filter_map(|piece| match piece {
                Piece::Html(html) => Some(html.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            html,
            " changed hook status from <span class=\"phui-timeline-value\">Enabled</span> to \
             <span class=\"phui-timeline-value\">Unknown (&quot;bogus&quot;)</span>."
        );
        let (icon, _) = title(
            &transaction(
                "core:edit-policy",
                Value::Null,
                json!("admin"),
                json!({"core.create": true}),
            ),
            &object,
        )
        .unwrap();
        assert_eq!(icon, "fa-lock");
        assert!(
            title(
                &transaction("core:edge", json!([]), json!([]), json!({})),
                &object
            )
            .is_err()
        );
    }

    #[test]
    fn request_errors_have_names() {
        assert_eq!(error_type_name("hook"), "Hook Error");
        assert_eq!(error_code_name("hook", "silent"), "In Silent Mode");
        assert_eq!(error_code_name("http", "404"), "404");
    }
}
