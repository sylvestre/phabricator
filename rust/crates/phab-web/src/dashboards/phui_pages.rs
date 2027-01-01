//! The pages of dashboards and panels in the Phabricator style:
//! `/W<id>` (`PhabricatorDashboardPanelViewController`),
//! `/dashboard/view/<id>/` (`PhabricatorDashboardViewController`, with its
//! arrange mode for editors) and `/dashboard/panel/render/<id>/`
//! (`PhabricatorDashboardPanelRenderController`, the standalone page and
//! the Ajax answers of asynchronous panels), with the panel rendering
//! engine of [`super::phui_panels`] and `PhabricatorDashboardRenderingEngine`.
//!
//! The "Used By" tables list what PHP's indexer recorded: the dashboards
//! and tab panels holding a panel, the menus showing a dashboard.
//!
//! Left to PHP (`421`), on top of what the panel engine leaves it: view
//! policies other than global, custom and user ones, dashboards and
//! panels the viewer flagged, with referenced files or tags, "Used By"
//! rows of hidden or archived objects, transactions without a ported
//! title (mentions, panel properties) or comments, and requests with
//! parameters Rust doesn't know.

use std::collections::HashMap;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, RawQuery, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse as _, Response};
use phab_app_dashboard::storage::{self, Dashboard, Panel};
use phab_core::Phid;
use serde_json::{Value, json};

use super::phabricator::DASHBOARDS;
use super::phui_panels::{PanelEngine, PanelRequest};
use super::{APPLICATION, Panels, internal};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::harbormaster::{PhuiTimeline, Scope, TimelineTitle, hidden_creation};
use crate::phui::layout::Table;
use crate::phui::page::{self, Chrome, Page};
use crate::phui::views::{Action, Button, Crumb, Header, Icon, ObjectBox, Tag};
use crate::phui::{Attrs, Resources, TagView, div, javelin_tag, javelin_tag_lazy, phutil_tag};
use crate::state::WebState;
use crate::style::Style;
use crate::viewer::WebUser;

/// The users and projects whose PHIDs are policies, by PHID, as the
/// viewer's handles name them.
#[derive(Default)]
struct PolicyUsers {
    users: HashMap<Phid, phab_auth::User>,
    /// Global policies and projects the viewer sees
    /// (`crate::project_profile::project_policy()`).
    projects: HashMap<String, crate::project_profile::ProjectPolicy>,
    /// Projects the viewer can't see ("Restricted Project").
    restricted: Vec<String>,
}

/// A user's handle name (`getFullName()`).
fn user_full_name(user: &phab_auth::User) -> String {
    if user.real_name.is_empty() {
        user.user_name.clone()
    } else {
        format!("{} ({})", user.user_name, user.real_name)
    }
}

/// The icon and short name of a view policy in a header
/// (`PhabricatorPolicy::getShortName()`): global, custom, user and
/// project policies (a project's handle name and icon; one the viewer
/// can't see goes to PHP).
fn policy_name(policy: &str, users: &PolicyUsers) -> Result<(String, String), PageError> {
    let named = |icon: &str, name: &str| Ok((icon.to_owned(), name.to_owned()));
    match policy {
        "public" => named("fa-globe", "Public"),
        "users" => named("fa-users", "All Users"),
        _ if policy.starts_with("PHID-PLCY-") => named("fa-certificate", "Custom Policy"),
        _ => {
            if let Some(user) = users.users.get(&Phid::new(policy)) {
                return Ok(("fa-user".to_owned(), user_full_name(user)));
            }
            match users.projects.get(policy) {
                Some(project) => Ok((project.icon.clone(), project.name.clone())),
                None => Err(PageError::Fallback(
                    "policies other than global, custom and user ones",
                )),
            }
        }
    }
}

/// The users and projects the policies of an object and of its
/// transactions name.
async fn policy_users<S: WebState>(
    state: &S,
    viewer: &WebUser,
    policies: &[&str],
    transactions: &[phab_app_harbormaster::web::Transaction],
) -> Result<PolicyUsers, PageError> {
    let mut named: Vec<&str> = policies.to_vec();
    for transaction in transactions {
        if matches!(
            transaction.transaction_type.as_str(),
            "core:view-policy" | "core:edit-policy"
        ) {
            for value in [&transaction.old_value, &transaction.new_value] {
                if let Some(policy) = value.as_str() {
                    named.push(policy);
                }
            }
        }
    }
    named.sort_unstable();
    named.dedup();
    let phids: Vec<Phid> = named
        .iter()
        .filter(|policy| policy.starts_with("PHID-USER-"))
        .map(|policy| Phid::new(*policy))
        .collect();
    let users = phab_auth::user::load_users_by_phid(state.database(), &phids)
        .await?
        .into_iter()
        .map(|user| (user.phid.clone(), user))
        .collect();
    let mut projects = HashMap::new();
    let mut restricted = Vec::new();
    for policy in named {
        if matches!(policy, "admin" | "no-one") || policy.starts_with("PHID-PROJ-") {
            if let Some(project) =
                crate::project_profile::project_policy(state, viewer, policy).await?
            {
                projects.insert(policy.to_owned(), project);
            } else if policy.starts_with("PHID-PROJ-")
                && hidden_project(state, viewer, policy).await?
            {
                restricted.push(policy.to_owned());
            }
        }
    }
    Ok(PolicyUsers {
        users,
        projects,
        restricted,
    })
}

/// Whether `policy` is a project (not a milestone) the viewer can't see.
async fn hidden_project<S: WebState>(
    state: &S,
    viewer: &WebUser,
    policy: &str,
) -> Result<bool, PageError> {
    let database = state.database();
    let Some(project) = phab_app_project::storage::load_by_phid(database, &[Phid::new(policy)])
        .await?
        .into_iter()
        .next()
    else {
        return Ok(false);
    };
    if project.is_milestone() {
        return Ok(false);
    }
    let visible = phab_app_project::policy::has_capability(
        database,
        state.config(),
        &viewer.user.viewer(),
        &project,
        phab_policy::Capability::VIEW,
        state.now(),
    )
    .await
    .map_err(internal)?;
    Ok(!visible)
}

/// `renderPolicyName()`: `PhabricatorPolicyRef::newTransactionLink()` of
/// a global, custom, user or project policy, in `state` (`old` or
/// `new`): a project's handle link, "(Project)" after it.
fn policy_link(
    policy: &Value,
    state: &str,
    transaction: &phab_app_harbormaster::web::Transaction,
    users: &PolicyUsers,
) -> Result<String, PageError> {
    let policy = policy
        .as_str()
        .ok_or(PageError::Fallback("an unusual policy transaction"))?;
    Ok(match policy {
        // `getName()`, not the header's short name.
        "public" => "Public (No Login Required)".to_owned(),
        "users" => "All Users".to_owned(),
        "admin" => "Administrators".to_owned(),
        "no-one" => "No One".to_owned(),
        _ if policy.starts_with("PHID-PLCY-") => format!(
            "<a href=\"/transactions/{state}/{}/\" data-sigil=\"workflow\">Custom Policy</a>",
            transaction.phid.as_str()
        ),
        _ => {
            // A project the viewer can't see: its restricted handle, no
            // link.
            if users.restricted.iter().any(|phid| phid == policy) {
                return Ok("Restricted Project (Project)".to_owned());
            }
            if let Some(project) = users.projects.get(policy)
                && let Some(href) = &project.href
            {
                return Ok(format!(
                    "<a href=\"{}\">{}</a> (Project)",
                    escape(href),
                    escape(&project.name)
                ));
            }
            let user = users
                .users
                .get(&Phid::new(policy))
                .ok_or(PageError::Fallback("policies of other objects"))?;
            format!(
                "<a href=\"/p/{}/\">{}</a>",
                escape(&user.user_name),
                escape(&user_full_name(user))
            )
        }
    })
}

/// Checks a request: no parameters but those PHP's pages ignore.
fn check_query(query: Option<&str>) -> Result<(), PageError> {
    if let Some(reason) = page::unsupported_request(query) {
        return Err(PageError::Fallback(reason));
    }
    if query.is_some_and(|query| !query.is_empty()) {
        return Err(PageError::Fallback("a query string"));
    }
    Ok(())
}

/// The curtain of a dashboard or a panel: the viewer must be able to use
/// Files and Flags, and not have flagged it, nor may it reference files.
async fn check_curtain<S: WebState>(
    state: &S,
    viewer: &WebUser,
    phid: &Phid,
) -> Result<(), PageError> {
    let usable = viewer
        .can_see_applications(
            state,
            &["PhabricatorFilesApplication", "PhabricatorFlagsApplication"],
        )
        .await?;
    if usable.iter().any(|usable| !usable) {
        return Err(PageError::Fallback("viewers who can't use files or flags"));
    }
    crate::object_curtain::refuse_files_and_flags(state, viewer, phid).await
}

/// Draws a curtain's Tags panel when the curtain renders it.
type TagsPanel<'a> = &'a dyn Fn(&mut Resources) -> Result<String, PageError>;

/// `PHUICurtainView` of an object which isn't subscribable: the actions,
/// "Flag For Later" for flaggable objects (disabled for a logged-out
/// visitor), then the panels ("Tags" for objects with projects) and
/// "Referenced Files".
fn curtain(
    resources: &mut Resources,
    action_list_id: &str,
    mut actions: Vec<Action>,
    flag: Option<(&Phid, bool)>,
    tags: Option<TagsPanel<'_>>,
) -> Result<String, PageError> {
    resources.require("phui-curtain-view-css");
    if let Some((phid, logged_out)) = flag {
        actions.push(Action {
            icon: Some("fa-flag".to_owned()),
            workflow: true,
            disabled: logged_out,
            ..Action::link("Flag For Later", format!("/flag/edit/{}/", phid.as_str()))
        });
    }
    let list = crate::phui::views::action_list_with_id(resources, &actions, Some(action_list_id));
    let mut panels = Vec::new();
    if let Some(tags) = tags {
        panels.push(("Tags", tags(resources)?));
    }
    panels.push((
        "Referenced Files",
        crate::object_curtain::ref_list(resources, ""),
    ));
    let mut panels_html = String::new();
    for (header, body) in panels {
        let content = format!(
            "{}{}",
            div("phui-curtain-panel-header", header),
            div("phui-curtain-panel-body", &body)
        );
        panels_html.push_str(&TagView::default().render(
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
    curtain_box.children = Box::new(move |_| format!("{list}{panels_html}"));
    let rendered = curtain_box.render(resources);
    Ok(TagView::default().render(resources, "div", Attrs::new(), Some(&rendered)))
}

/// `renderValue()` of a title: a string, or an empty value for `null`
/// (the layout mode of a dashboard which stored none, which the first
/// edit form post writes).
fn value(value: &Value) -> Result<String, PageError> {
    let text = match value {
        Value::String(text) => escape(text),
        Value::Null => String::new(),
        _ => return Err(PageError::Fallback("a dashboard transaction not ported")),
    };
    Ok(phutil_tag(
        "span",
        &Attrs::new().with("class", "phui-timeline-value"),
        Some(&text),
    ))
}

/// `getTitle()` of the transactions of dashboards, panels and portals,
/// after the author's link; `None` for those PHP hides.
fn title(
    transaction: &phab_app_harbormaster::web::Transaction,
    users: &PolicyUsers,
) -> Result<Option<TimelineTitle>, PageError> {
    if hidden_creation(transaction) {
        return Ok(None);
    }
    let policy = |what: &str| -> Result<TimelineTitle, PageError> {
        let new = policy_link(&transaction.new_value, "new", transaction, users)?;
        let text = if transaction.metadata_flag("core.create") {
            format!(" created this object with {what} \"{new}\".")
        } else {
            let old = policy_link(&transaction.old_value, "old", transaction, users)?;
            format!(" changed the {what} from \"{old}\" to \"{new}\".")
        };
        Ok(TimelineTitle {
            text,
            icon: "fa-lock",
            color: None,
            discard_object: false,
            links: Vec::new(),
        })
    };
    let edit = |text: String| TimelineTitle {
        text,
        icon: "fa-pencil",
        color: None,
        discard_object: false,
        links: Vec::new(),
    };
    let (old, new) = (&transaction.old_value, &transaction.new_value);
    let renamed = |what: &str| -> Result<TimelineTitle, PageError> {
        Ok(edit(format!(
            " renamed this {what} from {} to {}.",
            value(old)?,
            value(new)?
        )))
    };
    Ok(Some(match transaction.transaction_type.as_str() {
        // `PhabricatorDashboardPortalEditor::getCreateObjectTitle()`.
        "core:create" if transaction.phid.as_str().starts_with("PHID-XACT-PRTL-") => {
            TimelineTitle {
                discard_object: true,
                links: Vec::new(),
                ..edit(" created this portal.".to_owned())
            }
        }
        "core:create" => TimelineTitle {
            discard_object: true,
            links: Vec::new(),
            ..edit(" created this object.".to_owned())
        },
        "dashboard:name" => renamed("dashboard")?,
        "dashpanel:name" => renamed("panel")?,
        "name" => renamed("portal")?,
        "dashboard:icon" => edit(format!(
            " changed the icon for this dashboard from {} to {}.",
            value(old)?,
            value(new)?
        )),
        "dashboard:layoutmode" => edit(format!(
            " changed the layout mode for this dashboard from {} to {}.",
            value(old)?,
            value(new)?
        )),
        "panels" => edit(" changed the panels on this dashboard.".to_owned()),
        // The properties of query, text and tab panels (only panels have
        // them) have no title of their own: `getTitle()`'s default, outside
        // developer mode (which the timeline leaves to PHP), with the
        // panel's PHID type name.
        "query.application" | "search.query" | "search.limit" | "text.text" | "tabs.tabs" => {
            edit(" edited this Panel.".to_owned())
        }
        "core:edge" => project_edge_title(transaction)?,
        "core:view-policy" => policy("visibility")?,
        "core:edit-policy" => policy("edit policy")?,
        "dashboard:status" => match new.as_str() {
            Some("active") => edit(" activated this dashboard.".to_owned()),
            Some("archived") => edit(" archived this dashboard.".to_owned()),
            _ => return Err(PageError::Fallback("an unusual dashboard status")),
        },
        "dashpanel:archive" => {
            if phab_core::php::is_truthy(new) {
                edit(" archived this panel.".to_owned())
            } else {
                edit(" activated this panel.".to_owned())
            }
        }
        _ => return Err(PageError::Fallback("a dashboard transaction not ported")),
    }))
}

/// The destinations an edge transaction adds and removes
/// (`PhabricatorEdgeChangeRecord`): its values are lists of PHIDs (the
/// modern storage, of the changes only) or older maps of edges (their
/// `dst`).
fn edge_changes(
    transaction: &phab_app_harbormaster::web::Transaction,
) -> Result<(Vec<Phid>, Vec<Phid>), PageError> {
    let unreadable = || PageError::Fallback("edge values Rust can't read");
    let destinations = |value: &Value| -> Result<Vec<String>, PageError> {
        let items: Vec<&Value> = match value {
            Value::Object(entries) => entries.values().collect(),
            Value::Array(items) => items.iter().collect(),
            Value::Null => Vec::new(),
            _ => return Err(unreadable()),
        };
        let mut phids: Vec<String> = Vec::new();
        for item in items {
            let phid = match item {
                Value::String(phid) => phid.clone(),
                Value::Object(edge) => edge
                    .get("dst")
                    .and_then(Value::as_str)
                    .ok_or_else(unreadable)?
                    .to_owned(),
                _ => return Err(unreadable()),
            };
            if !phids.contains(&phid) {
                phids.push(phid);
            }
        }
        Ok(phids)
    };
    let old = destinations(&transaction.old_value)?;
    let new = destinations(&transaction.new_value)?;
    Ok((
        new.iter()
            .filter(|phid| !old.contains(phid))
            .map(Phid::new)
            .collect(),
        old.iter()
            .filter(|phid| !new.contains(phid))
            .map(Phid::new)
            .collect(),
    ))
}

/// The projects the edge transactions of a timeline name, for their
/// handles.
fn edge_projects(transactions: &[phab_app_harbormaster::web::Transaction]) -> Vec<Phid> {
    let mut phids = Vec::new();
    for transaction in transactions {
        if transaction.transaction_type == "core:edge"
            && let Ok((added, removed)) = edge_changes(transaction)
        {
            phids.extend(added);
            phids.extend(removed);
        }
    }
    phids.sort();
    phids.dedup();
    phids
}

/// `getTitle()` of a tag change (`PhabricatorProjectObjectHasProjectEdgeType`'s
/// add and remove strings, as the US English translation words them): the
/// projects' hovercard links, separated by commas; a change which adds
/// and removes is the edit string's. Other edges, and changes which
/// neither add nor remove, are PHP's.
fn project_edge_title(
    transaction: &phab_app_harbormaster::web::Transaction,
) -> Result<TimelineTitle, PageError> {
    let edge_type = match transaction.metadata.get("edge:type") {
        Some(Value::Number(number)) => number.as_i64(),
        Some(Value::String(text)) => text.parse().ok(),
        _ => None,
    };
    if edge_type != Some(phab_db::edges::OBJECT_HAS_PROJECT) {
        return Err(PageError::Fallback("a dashboard transaction not ported"));
    }
    let (added, removed) = edge_changes(transaction)?;
    // `renderHandleList()`: the links, separated by commas, `last` after
    // the last one.
    let listed = |list: Vec<Phid>, last: &str| -> Vec<(Phid, String)> {
        let count = list.len();
        list.into_iter()
            .enumerate()
            .map(|(index, phid)| {
                let after = if index + 1 == count { last } else { ", " };
                (phid, after.to_owned())
            })
            .collect()
    };
    let what = |list: &[Phid]| {
        if list.len() == 1 {
            "a project"
        } else {
            "projects"
        }
    };
    let (text, links) = match (added.is_empty(), removed.is_empty()) {
        (false, true) => (format!(" added {}: ", what(&added)), listed(added, ".")),
        (true, false) => (
            format!(" removed {}: ", what(&removed)),
            listed(removed, "."),
        ),
        // `getTransactionEditString()`: "%s edited projects, added %4$s;
        // removed %6$s." in the US English translation.
        (false, false) => {
            let mut links = listed(added, "; removed ");
            links.extend(listed(removed, "."));
            (" edited projects, added ".to_owned(), links)
        }
        (true, true) => return Err(PageError::Fallback("a dashboard transaction not ported")),
    };
    Ok(TimelineTitle {
        text,
        icon: "fa-link",
        color: None,
        discard_object: false,
        links,
    })
}

/// The transactions of an object, as the timeline reads them.
async fn transactions<S: WebState>(
    state: &S,
    table: &str,
    object: &Phid,
) -> Result<Vec<phab_app_harbormaster::web::Transaction>, PageError> {
    Ok(
        storage::object_transactions(state.database(), ("dashboard", table), object)
            .await?
            .into_iter()
            .map(|transaction| phab_app_harbormaster::web::Transaction {
                id: transaction.id,
                phid: transaction.phid,
                author_phid: transaction.author_phid,
                view_policy: transaction.view_policy,
                edit_policy: transaction.edit_policy,
                comment_phid: transaction.comment_phid,
                transaction_type: transaction.transaction_type,
                old_value: transaction.old_value,
                new_value: transaction.new_value,
                metadata: transaction.metadata,
                content_source: transaction.content_source,
                date_created: transaction.date_created,
            })
            .collect(),
    )
}

/// The crumbs of the application, then `crumbs` (name, link).
fn crumbs(more: &[(&str, Option<String>)]) -> Vec<Crumb> {
    let mut crumbs = vec![Crumb {
        name: DASHBOARDS.name.to_owned(),
        href: Some("/dashboard/".to_owned()),
        icon: Some(DASHBOARDS.icon.to_owned()),
    }];
    crumbs.extend(more.iter().map(|(name, href)| Crumb {
        name: (*name).to_owned(),
        href: href.clone(),
        icon: None,
    }));
    crumbs
}

/// A row of a "Used By" table: the handle's icon, then HTML cells.
struct UsageRow {
    icon: String,
    cells: Vec<String>,
}

/// `renderLink()` of an open handle.
fn handle_link(uri: &str, name: &str) -> String {
    phutil_tag(
        "a",
        &Attrs::new().with("href", uri).with("class", "phui-handle"),
        Some(&escape(name)),
    )
}

/// A "Used By" box: its header, and its table, whose icons render with
/// it.
fn usage_box(
    resources: &mut Resources,
    title: &str,
    mut table: Table,
    rows: Vec<UsageRow>,
) -> String {
    let mut usage = ObjectBox::new();
    usage.header = Some(Header::new(title));
    usage.collapsed = true;
    usage.children = Box::new(move |resources: &mut Resources| {
        for row in rows {
            let mut cells = vec![Some(Icon::new(row.icon).render(resources))];
            cells.extend(row.cells.into_iter().map(Some));
            table.rows.push(cells);
        }
        table.render(resources)
    });
    usage.render(resources)
}

/// `newUsageView()` of a panel: the dashboards and panels which hold it
/// (`PhabricatorDashboardPanelUsedByObjectEdgeType`), as their handles
/// show them; hidden, archived or other objects are PHP's.
async fn panel_usage<S: WebState>(
    state: &S,
    viewer: &WebUser,
    panel: &Panel,
) -> Result<Vec<UsageRow>, PageError> {
    let database = state.database();
    let as_viewer = viewer.user.viewer();
    let mut rows = Vec::new();
    for phid in storage::panel_users(database, &panel.phid).await? {
        let row = match phid.phid_type() {
            storage::DASHBOARD => {
                let found = storage::load_dashboards(database, std::slice::from_ref(&phid)).await?;
                let dashboard =
                    storage::visible(database, state.config(), &as_viewer, found, state.now())
                        .await
                        .map_err(internal)?
                        .pop()
                        .filter(|dashboard| !dashboard.is_archived())
                        .ok_or(PageError::Fallback(
                            "panels on hidden or archived dashboards",
                        ))?;
                UsageRow {
                    icon: "fa-dashboard".to_owned(),
                    cells: vec![
                        "Dashboard".to_owned(),
                        handle_link(&dashboard.uri(), &dashboard.name),
                    ],
                }
            }
            storage::PANEL => {
                let found = storage::load_panels(database, std::slice::from_ref(&phid)).await?;
                let container =
                    storage::visible(database, state.config(), &as_viewer, found, state.now())
                        .await
                        .map_err(internal)?
                        .pop()
                        .filter(|container| !container.is_archived)
                        .ok_or(PageError::Fallback("panels in hidden or archived panels"))?;
                let monogram = container.monogram();
                UsageRow {
                    icon: "fa-window-maximize".to_owned(),
                    cells: vec![
                        "Panel".to_owned(),
                        handle_link(
                            &format!("/{monogram}"),
                            &format!("{monogram} {}", container.name),
                        ),
                    ],
                }
            }
            _ => return Err(PageError::Fallback("panels in other objects")),
        };
        rows.push(row);
    }
    Ok(rows)
}

/// The handle link of the owner of a personal item (`renderLink()`),
/// disabled owners and owners who can't be reached with their
/// availability; owners who are away are PHP's.
async fn owner_link<S: WebState>(state: &S, owner: &Phid) -> Result<String, PageError> {
    let database = state.database();
    let user = phab_auth::user::load_users_by_phid(database, std::slice::from_ref(owner))
        .await?
        .pop()
        .ok_or(PageError::Fallback("personal items of other objects"))?;
    if phab_auth::user::any_away(database, std::slice::from_ref(owner), state.now()).await?
        != Some(false)
    {
        return Err(PageError::Fallback("owners PHP marks"));
    }
    Ok(crate::hovercard::Handle {
        phid: user.phid.clone(),
        uri: format!("/p/{}/", user.user_name),
        availability: crate::hovercard::Availability::of(&user),
        name: user.user_name,
        closed: false,
        is_user: true,
    }
    .plain_link())
}

/// `newUsageView()` of a dashboard: the menus with an item showing it,
/// global or the viewer's, as their handles show them; archived or other
/// menus, and owners PHP marks, are PHP's.
async fn dashboard_usage<S: WebState>(
    state: &S,
    viewer: &WebUser,
    dashboard: &Dashboard,
) -> Result<Vec<UsageRow>, PageError> {
    let database = state.database();
    let as_viewer = viewer.user.viewer();
    // `withCustomPHIDs()`: a logged-out visitor's are none, the global
    // items only.
    let mut items = phab_app_dashboard::menu::items_affecting(
        database,
        &dashboard.phid,
        (!viewer.is_anonymous()).then_some(&viewer.user.phid),
    )
    .await?;
    // `newUsageSortVector()`: global, then personal, by ID.
    items.sort_by_key(|item| (item.custom_phid.is_some(), item.id));
    let mut rows = Vec::new();
    for item in &items {
        let profile = &item.profile_phid;
        let (icon, kind, menu) = match profile.as_str() {
            "PHID-APPS-PhabricatorHomeApplication" => (
                "fa-home".to_owned(),
                "Home Menu",
                handle_link("/home/", "Home"),
            ),
            "PHID-APPS-PhabricatorFavoritesApplication" => (
                "fa-bookmark".to_owned(),
                "Favorites Menu",
                handle_link("/favorites/", "Favorites"),
            ),
            _ if profile.phid_type() == storage::PORTAL => {
                let found = storage::load_portals(database, std::slice::from_ref(profile)).await?;
                // The query drops the items of menus the viewer can't see.
                let Some(portal) =
                    storage::visible(database, state.config(), &as_viewer, found, state.now())
                        .await
                        .map_err(internal)?
                        .pop()
                else {
                    continue;
                };
                if portal.status == "archived" {
                    return Err(PageError::Fallback("dashboards in archived portals"));
                }
                (
                    "fa-compass".to_owned(),
                    "Portal Menu",
                    handle_link(&portal.uri(), &portal.name),
                )
            }
            _ if profile.phid_type() == phab_core::PhidType::PROJECT => {
                let found = phab_app_project::storage::load_by_phid(
                    database,
                    std::slice::from_ref(profile),
                )
                .await?;
                let (mut visible, _) = phab_app_project::policy::visible_projects(
                    database,
                    state.config(),
                    &as_viewer,
                    found,
                    state.now(),
                )
                .await
                .map_err(internal)?;
                let Some(project) = visible.pop() else {
                    continue;
                };
                if project.is_archived() || project.parent_phid.is_some() {
                    return Err(PageError::Fallback(
                        "dashboards in archived projects or subprojects",
                    ));
                }
                // The handle's icon: `getDisplayIconIcon()`.
                let icons = phab_app_project::typeahead::Icons::load(state.config());
                let Some(Value::String(icon)) = icons.display_icon(&project) else {
                    return Err(PageError::Fallback("unusual project icons"));
                };
                (
                    icon,
                    "Project Menu",
                    handle_link(&project.uri(), &project.name),
                )
            }
            _ => return Err(PageError::Fallback("dashboards in other menus")),
        };
        let owner = match &item.custom_phid {
            None => "Global".to_owned(),
            Some(owner) => owner_link(state, owner).await?,
        };
        rows.push(UsageRow {
            icon,
            cells: vec![kind.to_owned(), menu, owner],
        });
    }
    Ok(rows)
}

/// The panel with this ID, if the viewer can see it.
async fn visible_panel<S: WebState>(
    state: &S,
    viewer: &WebUser,
    id: i64,
) -> Result<Panel, PageError> {
    let panel = storage::load_panels_by_ids(state.database(), &[id])
        .await?
        .pop()
        .ok_or(PageError::NotFound)?;
    let visible = storage::visible(
        state.database(),
        state.config(),
        &viewer.user.viewer(),
        vec![panel.clone()],
        state.now(),
    )
    .await
    .map_err(internal)?
    .pop();
    match visible {
        Some(panel) => Ok(panel),
        None => Err(view_rejection(state, "Panel", &panel.view_policy).await),
    }
}

/// The policy exception of a panel or dashboard the viewer can't see, as
/// the dashboard controllers raise it (`executeOne()`).
async fn view_rejection<S: WebState>(state: &S, type_name: &str, view_policy: &str) -> PageError {
    let controller =
        crate::error_pages::Controller::new(&super::phabricator::DASHBOARDS_DIALOG, "/dashboard/");
    // `PhabricatorDashboardProfileController`'s crumbs have a border,
    // the panels' controllers' don't.
    let controller = match type_name {
        "Dashboard" => controller.with_border(),
        _ => controller,
    };
    crate::error_pages::view_rejection(state, type_name, view_policy, &[], controller).await
}

/// `GET /W<id>` in the Phabricator style
/// (`PhabricatorDashboardPanelViewController`): the panel rendered in
/// edit mode, what uses it and its timeline.
#[expect(
    clippy::too_many_lines,
    reason = "PHP renders it in one method, whose order the metadata follows"
)]
pub(crate) async fn panel_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    id: i64,
    query: Option<&str>,
) -> Result<Response, PageError> {
    check_query(query)?;
    viewer.require_application(state, APPLICATION).await?;
    let panel = visible_panel(state, viewer, id).await?;
    let can_edit = storage::can_edit(
        state.database(),
        state.config(),
        &viewer.user.viewer(),
        &panel,
        state.now(),
    )
    .await
    .map_err(internal)?;
    check_curtain(state, viewer, &panel.phid).await?;
    let usage = panel_usage(state, viewer, &panel).await?;
    let scope = Scope::new(state, viewer);
    let transactions = transactions(state, "dashboard_paneltransaction", &panel.phid).await?;
    let users = policy_users(state, viewer, &[&panel.view_policy], &transactions).await?;
    let policy = policy_name(&panel.view_policy, &users)?;
    let timeline = PhuiTimeline::load(state, (&scope, viewer), &transactions, |transaction| {
        title(transaction, &users)
    })
    .await?;
    let chrome = Chrome::load(state, viewer, headers).await?;

    // The controller: the curtain's action list, then the panel.
    let mut resources = Resources::new(0);
    let action_list_id = resources.unique_id();
    let engine = PanelEngine {
        state,
        viewer,
        chrome: Some(&chrome),
    };
    let request = PanelRequest {
        panel: Some(&panel),
        exists: true,
        header_mode: Some("normal".to_owned()),
        context: Some(panel.phid.clone()),
        panel_key: None,
        movable: None,
        parents: Vec::new(),
        edit_mode: true,
        async_rendering: false,
    };
    let rendered = engine.render(&mut resources, &request).await?;

    let mut main = rendered.render(&mut resources);
    let table = Table {
        column_classes: vec!["center", "", "pri wide"],
        zebra: true,
        no_data: Some(
            "This panel is not used on any dashboard or inside any other panel container."
                .to_owned(),
        ),
        ..Table::default()
    };
    main.push_str(&usage_box(&mut resources, "Panel Used By", table, usage));
    main.push_str(&timeline.render(&mut resources, &chrome, &panel.phid)?);

    let (archive_name, archive_icon) = if panel.is_archived {
        ("Activate Panel", "fa-check")
    } else {
        ("Archive Panel", "fa-ban")
    };
    let actions = vec![
        Action {
            icon: Some("fa-pencil".to_owned()),
            disabled: !can_edit,
            workflow: !can_edit,
            ..Action::link("Edit Panel", format!("/dashboard/panel/edit/{id}/"))
        },
        Action {
            icon: Some(archive_icon.to_owned()),
            disabled: !can_edit,
            workflow: true,
            ..Action::link(archive_name, format!("/dashboard/panel/archive/{id}/"))
        },
    ];
    let side = curtain(
        &mut resources,
        &action_list_id,
        actions,
        Some((&panel.phid, viewer.is_anonymous())),
        None,
    )?;
    let status = if panel.is_archived {
        Tag {
            name: "Archived".to_owned(),
            icon: Some("fa-ban".to_owned()),
            color: Some("red".to_owned()),
            ..Tag::default()
        }
    } else {
        Tag {
            name: "Active".to_owned(),
            icon: Some("fa-check".to_owned()),
            color: Some("bluegrey".to_owned()),
            ..Tag::default()
        }
    };
    let header = Header {
        icon: Some("fa-window-maximize".to_owned()),
        action_list_id: Some(action_list_id),
        status: Some(status),
        policy: Some((panel.phid.as_str().to_owned(), policy.0, policy.1)),
        ..Header::new(panel.name.clone())
    }
    .render(&mut resources);
    let body = crate::phui::views::two_column(&mut resources, &[], &main, &side, &header);
    let monogram = panel.monogram();
    let page = Page {
        title: format!("{monogram} {}", panel.name),
        application: &DASHBOARDS,
        crumb_actions: Vec::new(),
        crumbs: crumbs(&[
            ("Panels", Some("/dashboard/panel/".to_owned())),
            (&monogram, None),
        ]),
        crumbs_border: true,
        nav: None,
        application_menu: Vec::new(),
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

/// `PhabricatorDashboardRenderingEngine::renderDashboard()`: the columns
/// with their panels, rendered now (with the column's "Create Panel" and
/// "Add Existing Panel" in arrange mode), in the dashboard's box.
pub(crate) async fn render_dashboard<S: WebState>(
    state: &S,
    viewer: &WebUser,
    resources: &mut Resources,
    dashboard: &Dashboard,
) -> Result<String, PageError> {
    render_dashboard_in(state, viewer, resources, dashboard, false).await
}

/// [`render_dashboard()`], in arrange mode when `arrange`.
#[expect(
    clippy::too_many_lines,
    reason = "PHP renders it in one method, whose order the metadata follows"
)]
async fn render_dashboard_in<S: WebState>(
    state: &S,
    viewer: &WebUser,
    resources: &mut Resources,
    dashboard: &Dashboard,
    arrange: bool,
) -> Result<String, PageError> {
    let panels = Panels::load(state, &viewer.user.viewer(), &dashboard.panel_phids()).await?;
    let dashboard_id = resources.unique_id();
    let engine = PanelEngine {
        state,
        viewer,
        chrome: None,
    };
    let context = dashboard.phid.as_str();
    let columns = dashboard.columns();
    let count = columns.len();
    let mut rendered_columns = String::new();
    for (index, column) in columns.iter().enumerate() {
        let mut boxes = Vec::new();
        for panel_ref in &column.panels {
            let request = PanelRequest {
                panel: panels.visible.get(&panel_ref.panel_phid),
                exists: panels.existing.contains(&panel_ref.panel_phid),
                header_mode: Some(if arrange { "edit" } else { "normal" }.to_owned()),
                context: Some(dashboard.phid.clone()),
                panel_key: Some(panel_ref.panel_key.clone()),
                movable: Some(true),
                parents: Vec::new(),
                edit_mode: arrange,
                async_rendering: true,
            };
            boxes.push(engine.render(resources, &request).await?);
        }
        let mut tail = String::new();
        if arrange {
            // `renderAddPanelPlaceHolder()` and `renderAddPanelUI()`.
            tail.push_str(&javelin_tag(
                resources,
                "span",
                Attrs::new()
                    .with("sigil", "workflow")
                    .with("class", "drag-ghost dashboard-panel-placeholder"),
                Some("This column does not have any panels yet."),
            ));
            let button = |text: &str, icon: &str, path: &str| {
                let mut button = Button {
                    text: Some(text.to_owned()),
                    icon: Some(Icon::new(icon)),
                    color: Some("grey"),
                    ..Button::link(format!(
                        "{path}?contextPHID={context}&columnKey={}",
                        column.key
                    ))
                }
                .class("mm");
                button.view.workflow = true;
                button
            };
            let create = button("Create Panel", "fa-plus", "/dashboard/panel/edit/");
            let add = button(
                "Add Existing Panel",
                "fa-window-maximize",
                "/dashboard/adjust/add/",
            );
            let buttons = format!("{}{}", create.render(resources), add.render(resources));
            tail.push_str(&phutil_tag(
                "div",
                &Attrs::new().with("style", "text-align: center;"),
                Some(&buttons),
            ));
        }
        let column_view = javelin_tag_lazy(
            resources,
            "div",
            Attrs::new()
                .with("sigil", "dashboard-column")
                .with("meta", json!({ "columnKey": column.key })),
            |resources| {
                Some(
                    boxes
                        .into_iter()
                        .map(|panel_box| panel_box.render(resources))
                        .collect(),
                )
            },
        );
        // `AphrontMultiColumnView::render()`.
        let last = index + 1 == count;
        let mut inner_classes = vec!["aphront-multi-column-column", "mlr"];
        let mut outer_classes = vec!["aphront-multi-column-column-outer"];
        if last {
            inner_classes.push("aphront-multi-column-column-last");
            outer_classes.push("aphront-multi-colum-column-outer-last");
        }
        if let Some(class) = column.class {
            outer_classes.push(class);
        }
        let inner = div(&inner_classes.join(" "), &format!("{column_view}{tail}"));
        rendered_columns.push_str(&div(&outer_classes.join(" "), &inner));
    }
    if arrange {
        resources.init_behavior_with(
            "dashboard-move-panels",
            json!({
                "dashboardNodeID": dashboard_id,
                "moveURI": format!("/dashboard/adjust/move/?contextPHID={context}"),
            }),
        );
    }
    resources.require("phabricator-dashboard-css");
    resources.require("aphront-multi-column-view-css");
    let view = div(
        &format!("aphront-multi-column-inner grouped aphront-multi-column-{count}-up"),
        &rendered_columns,
    );
    let board = div(
        "aphront-multi-column-outer aphront-multi-column-fluid",
        &view,
    );
    let multi_column = javelin_tag(
        resources,
        "div",
        Attrs::new()
            .with("class", "aphront-multi-column-view")
            .with("id", dashboard_id)
            .with("sigil", "aphront-multi-column-view"),
        Some(&board),
    );
    resources.require("phui-box-css");
    Ok(div("phui-box dashboard-view", &multi_column))
}

/// The events of a dashboard's or a panel's timeline as
/// `/transactions/showolder/` answers them: the page the cursor names,
/// with the link to the next one. Objects which don't load or the viewer
/// can't see (PHP's 404) are PHP's.
pub(crate) async fn older_events<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    (phid, cursor, quote): (
        &Phid,
        Option<crate::herald::rule_page::TimelineCursor>,
        (Option<&str>, Option<&str>),
    ),
    resources: &mut Resources,
) -> Result<String, PageError> {
    viewer.require_application(state, APPLICATION).await?;
    let is_panel = phid.as_str().starts_with("PHID-DSHP-");
    let database = state.database();
    let sql = format!(
        "SELECT id FROM {} WHERE phid = ?",
        database.table(
            "dashboard",
            if is_panel {
                "dashboard_panel"
            } else {
                "dashboard"
            }
        )
    );
    let row = phab_db::sqlx::query(&sql)
        .bind(phid.as_str())
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?
        .ok_or(PageError::Fallback("objects which don't load"))?;
    let id = phab_db::rows::int(&row, "id")?;
    let not_loaded = |error: PageError| match error {
        PageError::Internal(error) => PageError::Internal(error),
        _ => PageError::Fallback("objects which don't load"),
    };
    let (table, view_policy) = if is_panel {
        let panel = visible_panel(state, viewer, id).await.map_err(not_loaded)?;
        ("dashboard_paneltransaction", panel.view_policy)
    } else {
        let dashboard = visible_dashboard(state, viewer, id)
            .await
            .map_err(not_loaded)?;
        ("dashboard_transaction", dashboard.view_policy)
    };
    let scope = Scope::new(state, viewer);
    let transactions = transactions(state, table, phid).await?;
    let users = policy_users(state, viewer, &[&view_policy], &transactions).await?;
    let handles =
        crate::revision_view::load_handles(state, viewer, &edge_projects(&transactions)).await?;
    let timeline = PhuiTimeline::load_page(
        state,
        (&scope, viewer),
        (&transactions, cursor),
        |transaction| title(transaction, &users),
    )
    .await?
    .with_object_handles(handles);
    let chrome = Chrome::load(state, viewer, headers).await?;
    timeline.render_older(resources, &chrome, phid, quote)
}

/// The dashboard with this ID, if the viewer can see it.
async fn visible_dashboard<S: WebState>(
    state: &S,
    viewer: &WebUser,
    id: i64,
) -> Result<Dashboard, PageError> {
    let dashboard = storage::load_dashboards_by_ids(state.database(), &[id])
        .await?
        .pop()
        .ok_or(PageError::NotFound)?;
    let visible = storage::visible(
        state.database(),
        state.config(),
        &viewer.user.viewer(),
        vec![dashboard.clone()],
        state.now(),
    )
    .await
    .map_err(internal)?
    .pop();
    match visible {
        Some(dashboard) => Ok(dashboard),
        None => Err(view_rejection(state, "Dashboard", &dashboard.view_policy).await),
    }
}

/// `GET /dashboard/view/<id>/` in the Phabricator style
/// (`PhabricatorDashboardViewController`): the dashboard, in arrange
/// mode for viewers who can edit it, the menus it is in and its
/// timeline.
#[expect(
    clippy::too_many_lines,
    reason = "PHP renders it in one method, whose order the metadata follows"
)]
pub(crate) async fn dashboard_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    id: i64,
    query: Option<&str>,
) -> Result<Response, PageError> {
    check_query(query)?;
    viewer.require_application(state, APPLICATION).await?;
    let dashboard = visible_dashboard(state, viewer, id).await?;
    let can_edit = storage::can_edit(
        state.database(),
        state.config(),
        &viewer.user.viewer(),
        &dashboard,
        state.now(),
    )
    .await
    .map_err(internal)?;
    check_curtain(state, viewer, &dashboard.phid).await?;
    // `PhabricatorProjectsCurtainExtension`: the dashboard's tags.
    let tags = phab_db::edges::load_destination_phids(
        state.database(),
        std::slice::from_ref(&dashboard.phid),
        &[phab_db::edges::OBJECT_HAS_PROJECT],
        None,
    )
    .await?;
    let usage = dashboard_usage(state, viewer, &dashboard).await?;
    let scope = Scope::new(state, viewer);
    let transactions = transactions(state, "dashboard_transaction", &dashboard.phid).await?;
    let users = policy_users(state, viewer, &[&dashboard.view_policy], &transactions).await?;
    let policy = policy_name(&dashboard.view_policy, &users)?;
    let mut handle_phids = edge_projects(&transactions);
    handle_phids.extend(tags.iter().cloned());
    let handles = crate::revision_view::load_handles(state, viewer, &handle_phids).await?;
    let timeline = PhuiTimeline::load(state, (&scope, viewer), &transactions, |transaction| {
        title(transaction, &users)
    })
    .await?
    .with_object_handles(handles.clone());
    let chrome = Chrome::load(state, viewer, headers).await?;

    // The controller: the curtain's action list, then the dashboard.
    let mut resources = Resources::new(0);
    let action_list_id = resources.unique_id();
    let rendered = render_dashboard_in(state, viewer, &mut resources, &dashboard, can_edit).await?;
    resources.require("phui-box-css");
    let mut main = div("phui-box dashboard-preview-box", &rendered);
    let table = Table {
        headers: vec![
            String::new(),
            "Type".to_owned(),
            "Menu".to_owned(),
            "Global/Personal".to_owned(),
        ],
        column_classes: vec!["center", "", "pri", "wide"],
        zebra: true,
        no_data: Some("This dashboard has not been added to any menus.".to_owned()),
        ..Table::default()
    };
    main.push_str(&usage_box(
        &mut resources,
        "Dashboard Used By",
        table,
        usage,
    ));
    main.push_str(&timeline.render(&mut resources, &chrome, &dashboard.phid)?);

    let mut actions = vec![
        Action {
            icon: Some("fa-pencil".to_owned()),
            disabled: !can_edit,
            workflow: !can_edit,
            ..Action::link("Edit Dashboard", format!("/dashboard/edit/{id}/"))
        },
        Action {
            icon: Some("fa-wrench".to_owned()),
            workflow: true,
            ..Action::link("Add Dashboard to Menu", format!("/dashboard/install/{id}/"))
        },
    ];
    let (archive_name, archive_icon) = if dashboard.is_archived() {
        ("Activate Dashboard", "fa-check")
    } else {
        ("Archive Dashboard", "fa-ban")
    };
    actions.push(Action {
        icon: Some(archive_icon.to_owned()),
        disabled: !can_edit,
        workflow: true,
        ..Action::link(archive_name, format!("/dashboard/archive/{id}/"))
    });
    let side = curtain(
        &mut resources,
        &action_list_id,
        actions,
        Some((&dashboard.phid, viewer.is_anonymous())),
        Some(&|resources: &mut Resources| {
            crate::revision_view::tag_list(resources, &handles, &tags)
        }),
    )?;
    let status = if dashboard.is_archived() {
        // `setStatus()` shows "dark" as indigo.
        ("fa-ban", "indigo", "Archived")
    } else {
        ("fa-check", "bluegrey", "Active")
    };
    let header = Header {
        icon: Some(dashboard.icon.clone()),
        action_list_id: Some(action_list_id),
        status: Some(Tag {
            name: status.2.to_owned(),
            icon: Some(status.0.to_owned()),
            color: Some(status.1.to_owned()),
            ..Tag::default()
        }),
        policy: Some((dashboard.phid.as_str().to_owned(), policy.0, policy.1)),
        ..Header::new(dashboard.name.clone())
    }
    .render(&mut resources);
    let body = crate::phui::views::two_column(&mut resources, &[], &main, &side, &header);
    let page = Page {
        title: dashboard.name.clone(),
        application: &DASHBOARDS,
        crumb_actions: Vec::new(),
        crumbs: crumbs(&[(&dashboard.name, Some(dashboard.uri()))]),
        crumbs_border: true,
        nav: None,
        application_menu: Vec::new(),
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

/// `PhabricatorDashboardPortalMenuItem::newPageContent()`, the "Manage
/// Portal" item's page (a logged-in viewer's: visitors have no view of
/// the item): the header, the curtain ("Edit Portal", the portal's tags,
/// "Referenced Files": portals aren't flaggable) and the portal's
/// timeline, which terminates.
pub(crate) async fn manage_portal<S: WebState>(
    state: &S,
    viewer: &WebUser,
    resources: &mut Resources,
    chrome: &Chrome,
    portal: &storage::Portal,
) -> Result<String, PageError> {
    let can_edit = storage::can_edit(
        state.database(),
        state.config(),
        &viewer.user.viewer(),
        portal,
        state.now(),
    )
    .await
    .map_err(internal)?;
    check_curtain(state, viewer, &portal.phid).await?;
    let tags = phab_db::edges::load_destination_phids(
        state.database(),
        std::slice::from_ref(&portal.phid),
        &[phab_db::edges::OBJECT_HAS_PROJECT],
        None,
    )
    .await?;
    let scope = Scope::new(state, viewer);
    let transactions = transactions(state, "dashboard_portaltransaction", &portal.phid).await?;
    let users = policy_users(state, viewer, &[&portal.view_policy], &transactions).await?;
    let mut handle_phids = edge_projects(&transactions);
    handle_phids.extend(tags.iter().cloned());
    let handles = crate::revision_view::load_handles(state, viewer, &handle_phids).await?;
    let timeline = PhuiTimeline::load(state, (&scope, viewer), &transactions, |transaction| {
        title(transaction, &users)
    })
    .await?
    .with_object_handles(handles.clone());

    let action_list_id = resources.unique_id();
    let main = timeline.render(resources, chrome, &portal.phid)?;
    let actions = vec![Action {
        icon: Some("fa-pencil".to_owned()),
        disabled: !can_edit,
        workflow: !can_edit,
        ..Action::link("Edit Portal", format!("/portal/edit/{}/", portal.id))
    }];
    let side = curtain(
        resources,
        &action_list_id,
        actions,
        None,
        Some(&|resources: &mut Resources| {
            crate::revision_view::tag_list(resources, &handles, &tags)
        }),
    )?;
    let header = Header {
        action_list_id: Some(action_list_id),
        ..Header::new("Manage Portal".to_owned())
    }
    .render(resources);
    Ok(crate::phui::views::two_column(
        resources,
        &[],
        &main,
        &side,
        &header,
    ))
}

/// The parameters of `/dashboard/panel/render/<id>/`.
#[derive(Default)]
struct RenderParameters {
    ajax: bool,
    parents: Option<String>,
    header_mode: Option<String>,
    context: Option<String>,
    panel_key: Option<String>,
    movable: bool,
}

impl RenderParameters {
    /// Reads the query string and the form, or why they are PHP's.
    fn parse(query: Option<&str>, form: &[u8]) -> Result<Self, PageError> {
        let mut parameters = Self::default();
        let pairs = form_urlencoded::parse(query.unwrap_or_default().as_bytes())
            .chain(form_urlencoded::parse(form));
        for (key, value) in pairs {
            let value = value.into_owned();
            match key.as_ref() {
                "__ajax__" => parameters.ajax = !value.is_empty(),
                "__metablock__" | "__wflow__" | "__csrf__" | "__form__" => {}
                "parentPanelPHIDs" => parameters.parents = Some(value),
                "headerMode" => parameters.header_mode = Some(value),
                "contextPHID" => parameters.context = Some(value),
                "panelKey" => parameters.panel_key = Some(value),
                // `getBool()`.
                "movable" => {
                    parameters.movable = !matches!(value.as_str(), "" | "0" | "false");
                }
                _ => return Err(PageError::Fallback("a parameter not ported")),
            }
        }
        Ok(parameters)
    }
}

/// `/dashboard/panel/render/<id>/` in the Phabricator style
/// (`PhabricatorDashboardPanelRenderController`): the panel as a page
/// ("Standalone View"), or the Ajax answer which replaces an asynchronous
/// panel's placeholder (`panelMarkup`).
#[expect(
    clippy::too_many_lines,
    reason = "PHP renders it in one method, whose order the metadata follows"
)]
pub(crate) async fn render_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    id: i64,
    (query, form): (Option<&str>, &[u8]),
) -> Result<Response, PageError> {
    let parameters = RenderParameters::parse(query, form)?;
    let metablock = form_urlencoded::parse(query.unwrap_or_default().as_bytes())
        .chain(form_urlencoded::parse(form))
        .find(|(key, _)| key == "__metablock__")
        .map(|(_, value)| value.into_owned());
    if !parameters.ajax {
        check_query(query)?;
        if !form.is_empty() {
            return Err(PageError::Fallback("a form posted to a panel's page"));
        }
    }
    viewer.require_application(state, APPLICATION).await?;
    let panel = match visible_panel(state, viewer, id).await {
        // The Ajax handler's error, which Rust doesn't answer.
        Err(PageError::Rejected(_)) if parameters.ajax => {
            return Err(PageError::Fallback("panels the viewer can't see"));
        }
        other => other?,
    };
    // `getStrList()`.
    let parents: Vec<Phid> = if parameters.ajax {
        parameters
            .parents
            .as_deref()
            .ok_or(PageError::Fallback("an Ajax request without its parents"))?
            .split(',')
            .map(str::trim)
            .filter(|phid| !phid.is_empty())
            .map(Phid::new)
            .collect()
    } else {
        Vec::new()
    };
    let context = match parameters
        .context
        .as_deref()
        .filter(|phid| !phid.is_empty())
    {
        None => None,
        Some(phid) => {
            let phid = Phid::new(phid);
            let visible = match phid.phid_type() {
                storage::DASHBOARD => !storage::visible(
                    state.database(),
                    state.config(),
                    &viewer.user.viewer(),
                    storage::load_dashboards(state.database(), std::slice::from_ref(&phid)).await?,
                    state.now(),
                )
                .await
                .map_err(internal)?
                .is_empty(),
                storage::PANEL => !storage::visible(
                    state.database(),
                    state.config(),
                    &viewer.user.viewer(),
                    storage::load_panels(state.database(), std::slice::from_ref(&phid)).await?,
                    state.now(),
                )
                .await
                .map_err(internal)?
                .is_empty(),
                _ => return Err(PageError::Fallback("a context other than a dashboard")),
            };
            if !visible {
                return Err(PageError::NotFound);
            }
            Some(phid)
        }
    };
    let request = PanelRequest {
        panel: Some(&panel),
        exists: true,
        header_mode: parameters.header_mode.clone(),
        context,
        panel_key: parameters.panel_key.clone(),
        movable: Some(parameters.movable),
        parents,
        edit_mode: false,
        async_rendering: false,
    };
    let chrome = Chrome::load(state, viewer, headers).await?;
    let engine = PanelEngine {
        state,
        viewer,
        chrome: Some(&chrome),
    };
    if parameters.ajax {
        let block: i64 = metablock
            .as_deref()
            .and_then(|block| block.parse().ok())
            .unwrap_or(0);
        let map =
            crate::celerity::load().ok_or(PageError::Fallback("a Celerity map Rust can't read"))?;
        let mut resources = Resources::new(block);
        let rendered = engine.render(&mut resources, &request).await?;
        let markup = rendered.render(&mut resources);
        let answer = resources
            .ajax_answer(
                &map,
                state.config(),
                "default",
                json!({ "panelMarkup": markup }),
            )
            .ok_or(PageError::Fallback(
                "resources missing from the Celerity map",
            ))?;
        let body = format!(
            "for (;;);{}",
            phab_conduit::json::encode(&Value::Object(answer))
        );
        return Ok(crate::datasource::ajax_response(state, headers, body));
    }
    let mut resources = Resources::new(0);
    let rendered = engine.render(&mut resources, &request).await?;
    let rendered = rendered.render(&mut resources);
    resources.require("phui-box-css");
    let body = div("phui-box dashboard-view", &rendered);
    let monogram = panel.monogram();
    let page = Page {
        title: format!("Panel \u{b7} {}", panel.name),
        application: &DASHBOARDS,
        crumb_actions: Vec::new(),
        crumbs: crumbs(&[
            ("Panels", Some("/dashboard/panel/".to_owned())),
            (&monogram, Some(format!("/{monogram}"))),
            ("Standalone View", None),
        ]),
        crumbs_border: true,
        nav: None,
        application_menu: Vec::new(),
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

/// `/dashboard/panel/render/<id>/` without Ajax in the modern style: the
/// panel the viewer can see ([`visible_panel()`], the same policy check)
/// as the modern panel page draws it, alone ("Standalone View"). The
/// parameters [`RenderParameters`] reads (header mode, context) only
/// matter to the Ajax answer: the page ignores them.
async fn render_modern<S: WebState>(
    state: &S,
    viewer: &WebUser,
    id: i64,
    uri: &axum::http::Uri,
) -> Result<Response, PageError> {
    viewer.require_application(state, APPLICATION).await?;
    let panel = visible_panel(state, viewer, id).await?;
    let as_viewer = viewer.user.viewer();
    let panels = Panels::load(state, &as_viewer, std::slice::from_ref(&panel.phid)).await?;
    let renderer = super::PanelRenderer {
        state,
        viewer: &as_viewer,
    };
    let panel_html = renderer
        .render(
            panels.visible.get(&panel.phid),
            true,
            super::HeaderMode::Normal,
            None,
            &[],
        )
        .await?;
    let monogram = panel.monogram();
    Ok(crate::system::PageBuilder::new(panel.name.clone())
        .title(format!("Panel \u{b7} {}", panel.name))
        .icon("fa-window-maximize")
        .tag("Standalone View")
        .nav(vec![
            crate::system::Link::new("Panels", "/dashboard/panel/"),
            crate::system::Link::new(monogram.clone(), format!("/{monogram}")),
        ])
        .section(crate::system::Section::untitled(crate::system::Body::Html(
            panel_html,
        )))
        .build(state, viewer, uri)
        .into_response())
}

/// `GET /dashboard/view/{id}/`, in either style; public
/// (`shouldAllowPublic()`): a logged-out visitor of a public install gets
/// the Phabricator style's page (and PHP's 404 and policy exceptions), the
/// modern style is PHP's for them.
pub(crate) async fn dashboard_route<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    style: Style,
    headers: HeaderMap,
    Path(id): Path<String>,
    RawQuery(query): RawQuery,
    uri: axum::http::Uri,
) -> Result<Response, PageError> {
    if style == Style::Phabricator {
        let id = super::parse_id(&id)?;
        return crate::error_pages::shown_to_visitors(
            dashboard_page(state.as_ref(), &viewer, &headers, id, query.as_deref()).await,
        );
    }
    viewer.require_logged_in()?;
    super::dashboard::show(State(state), viewer, Path(id), uri)
        .await
        .map(axum::response::IntoResponse::into_response)
}

/// `GET` and `POST /dashboard/panel/render/{id}/`: the Phabricator
/// style's ([`render_page()`]), its Ajax answer in either style, and the
/// modern standalone page ([`render_modern()`]).
///
/// Public (`shouldAllowPublic()`): a logged-out visitor of a public
/// install gets the page and the Ajax answer (the asynchronous panels of
/// a dashboard post to it, writing nothing), and PHP's 404 and policy
/// exceptions of the page; the modern standalone page is PHP's for them.
pub(crate) async fn render_route<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicPostViewer(viewer): crate::viewer::PublicPostViewer,
    style: Style,
    Path(id): Path<String>,
    RawQuery(query): RawQuery,
    (uri, headers): (axum::http::Uri, HeaderMap),
    body: Bytes,
) -> Result<Response, PageError> {
    let id = super::parse_id(&id)?;
    // The Ajax answer is the dashboards' protocol, the same in both
    // styles; the standalone page has a modern rendering.
    if style != Style::Phabricator && !RenderParameters::parse(query.as_deref(), &body)?.ajax {
        viewer.require_logged_in()?;
        return render_modern(state.as_ref(), &viewer, id, &uri).await;
    }
    let rendered = render_page(
        state.as_ref(),
        &viewer,
        &headers,
        id,
        (query.as_deref(), &body),
    )
    .await;
    if RenderParameters::parse(query.as_deref(), &body)?.ajax {
        // The Ajax handler's errors are PHP's.
        if viewer.is_anonymous() {
            return match rendered {
                Err(PageError::NotFound | PageError::Rejected(_)) => {
                    Err(PageError::Fallback("logged out"))
                }
                other => other,
            };
        }
        return rendered;
    }
    crate::error_pages::shown_to_visitors(rendered)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_parameters_are_read_like_php() {
        let parameters = RenderParameters::parse(
            None,
            b"__ajax__=true&__metablock__=1&parentPanelPHIDs=PHID-DSHP-a&headerMode=none\
              &contextPHID=PHID-DSHB-b&movable=",
        )
        .unwrap();
        assert!(parameters.ajax);
        assert_eq!(parameters.parents.as_deref(), Some("PHID-DSHP-a"));
        assert_eq!(parameters.header_mode.as_deref(), Some("none"));
        assert!(!parameters.movable);
        assert!(RenderParameters::parse(Some("x=1"), b"").is_err());
    }

    #[test]
    fn policies_name_global_and_custom_ones() {
        let users = PolicyUsers::default();
        assert_eq!(policy_name("users", &users).unwrap().1, "All Users");
        assert_eq!(
            policy_name("PHID-PLCY-x", &users).unwrap().0,
            "fa-certificate"
        );
        assert!(policy_name("PHID-USER-x", &users).is_err());
    }
}
