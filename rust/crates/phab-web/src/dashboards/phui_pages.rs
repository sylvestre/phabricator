//! The pages of dashboards and panels in the Phabricator style:
//! `/W<id>` (`PhabricatorDashboardPanelViewController`),
//! `/dashboard/view/<id>/` (`PhabricatorDashboardViewController`, with its
//! arrange mode for editors) and `/dashboard/panel/render/<id>/`
//! (`PhabricatorDashboardPanelRenderController`, the standalone page and
//! the Ajax answers of asynchronous panels), with the panel rendering
//! engine of [`super::phui_panels`] and `PhabricatorDashboardRenderingEngine`.
//!
//! Left to PHP (`421`), on top of what the panel engine leaves it: view
//! policies other than global and custom ones, dashboards and panels the
//! viewer flagged, with referenced files or tags, the "Used By" tables of
//! dashboards in menus and of panels on dashboards (PHP's indexer fills
//! them), transactions without a ported title (policies, mentions, panel
//! properties) or comments, and requests with parameters Rust doesn't
//! know.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, RawQuery, State};
use axum::http::HeaderMap;
use axum::response::Response;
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

/// The icon and short name of a view policy in a header
/// (`PhabricatorPolicy::getShortName()`): global and custom policies.
fn policy_name(policy: &str) -> Result<(&'static str, &'static str), PageError> {
    match policy {
        "public" => Ok(("fa-globe", "Public")),
        "users" => Ok(("fa-users", "All Users")),
        _ if policy.starts_with("PHID-PLCY-") => Ok(("fa-certificate", "Custom Policy")),
        _ => Err(PageError::Fallback(
            "policies other than global and custom ones",
        )),
    }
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

/// `PHUICurtainView` of an object which isn't subscribable: the actions,
/// "Flag For Later", then the panels ("Tags" for objects with projects)
/// and "Referenced Files".
fn curtain(
    resources: &mut Resources,
    action_list_id: &str,
    mut actions: Vec<Action>,
    phid: &Phid,
    tags: bool,
) -> String {
    resources.require("phui-curtain-view-css");
    actions.push(Action {
        icon: Some("fa-flag".to_owned()),
        workflow: true,
        ..Action::link("Flag For Later", format!("/flag/edit/{}/", phid.as_str()))
    });
    let list = crate::phui::views::action_list_with_id(resources, &actions, Some(action_list_id));
    let mut panels = Vec::new();
    if tags {
        panels.push(("Tags", "<em>None</em>".to_owned()));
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
    TagView::default().render(resources, "div", Attrs::new(), Some(&rendered))
}

/// `renderValue()` of a title.
fn value(value: &Value) -> Result<String, PageError> {
    match value {
        Value::String(text) => Ok(phutil_tag(
            "span",
            &Attrs::new().with("class", "phui-timeline-value"),
            Some(&escape(text)),
        )),
        _ => Err(PageError::Fallback("a dashboard transaction not ported")),
    }
}

/// `getTitle()` of the transactions of dashboards, panels and portals,
/// after the author's link; `None` for those PHP hides.
fn title(
    transaction: &phab_app_harbormaster::web::Transaction,
) -> Result<Option<TimelineTitle>, PageError> {
    if hidden_creation(transaction) {
        return Ok(None);
    }
    let edit = |text: String| TimelineTitle {
        text,
        icon: "fa-pencil",
        color: None,
        discard_object: false,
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
        "core:create" => TimelineTitle {
            discard_object: true,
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

/// A "Used By" box: its header and table.
fn usage_box(resources: &mut Resources, title: &str, table: Table) -> String {
    let mut usage = ObjectBox::new();
    usage.header = Some(Header::new(title));
    usage.collapsed = true;
    usage.children = Box::new(move |resources: &mut Resources| table.render(resources));
    usage.render(resources)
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
    storage::visible(
        state.database(),
        state.config(),
        &viewer.user.viewer(),
        vec![panel],
        state.now(),
    )
    .await
    .map_err(internal)?
    .pop()
    .ok_or(PageError::PolicyDenied)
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
    let policy = policy_name(&panel.view_policy)?;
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
    if !storage::panel_users(state.database(), &panel.phid)
        .await?
        .is_empty()
    {
        return Err(PageError::Fallback("panels on dashboards"));
    }
    let scope = Scope::new(state, viewer);
    let transactions = transactions(state, "dashboard_paneltransaction", &panel.phid).await?;
    let timeline = PhuiTimeline::load(state, (&scope, viewer), &transactions, title).await?;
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
        no_data: Some(
            "This panel is not used on any dashboard or inside any other panel container."
                .to_owned(),
        ),
        ..Table::default()
    };
    main.push_str(&usage_box(&mut resources, "Panel Used By", table));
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
    let side = curtain(&mut resources, &action_list_id, actions, &panel.phid, false);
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
        policy: Some((
            panel.phid.as_str().to_owned(),
            policy.0.to_owned(),
            policy.1.to_owned(),
        )),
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
    storage::visible(
        state.database(),
        state.config(),
        &viewer.user.viewer(),
        vec![dashboard],
        state.now(),
    )
    .await
    .map_err(internal)?
    .pop()
    .ok_or(PageError::PolicyDenied)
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
    let policy = policy_name(&dashboard.view_policy)?;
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
    if storage::projects(state.database(), std::slice::from_ref(&dashboard.phid))
        .await?
        .values()
        .any(|projects| !projects.is_empty())
    {
        return Err(PageError::Fallback("dashboards with tags"));
    }
    if !phab_app_dashboard::menu::items_affecting(
        state.database(),
        &dashboard.phid,
        Some(&viewer.user.phid),
    )
    .await?
    .is_empty()
    {
        return Err(PageError::Fallback("dashboards in menus"));
    }
    let scope = Scope::new(state, viewer);
    let transactions = transactions(state, "dashboard_transaction", &dashboard.phid).await?;
    let timeline = PhuiTimeline::load(state, (&scope, viewer), &transactions, title).await?;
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
        no_data: Some("This dashboard has not been added to any menus.".to_owned()),
        ..Table::default()
    };
    main.push_str(&usage_box(&mut resources, "Dashboard Used By", table));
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
        &dashboard.phid,
        true,
    );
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
        policy: Some((
            dashboard.phid.as_str().to_owned(),
            policy.0.to_owned(),
            policy.1.to_owned(),
        )),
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
        Err(PageError::PolicyDenied) => return Err(PageError::NotFound),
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

/// `GET /dashboard/view/{id}/`, in either style.
pub(crate) async fn dashboard_route<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    style: Style,
    headers: HeaderMap,
    Path(id): Path<String>,
    RawQuery(query): RawQuery,
    uri: axum::http::Uri,
) -> Result<Response, PageError> {
    if style == Style::Phabricator {
        let id = super::parse_id(&id)?;
        return dashboard_page(state.as_ref(), &viewer, &headers, id, query.as_deref()).await;
    }
    super::dashboard::show(State(state), viewer, Path(id), uri)
        .await
        .map(axum::response::IntoResponse::into_response)
}

/// `GET` and `POST /dashboard/panel/render/{id}/`: the Phabricator
/// style's ([`render_page()`]); the modern style has no such page.
pub(crate) async fn render_route<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    style: Style,
    headers: HeaderMap,
    Path(id): Path<String>,
    RawQuery(query): RawQuery,
    body: Bytes,
) -> Result<Response, PageError> {
    if style != Style::Phabricator {
        return Err(PageError::Fallback("panel rendering"));
    }
    let id = super::parse_id(&id)?;
    render_page(
        state.as_ref(),
        &viewer,
        &headers,
        id,
        (query.as_deref(), &body),
    )
    .await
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
        assert_eq!(policy_name("users").unwrap().1, "All Users");
        assert_eq!(policy_name("PHID-PLCY-x").unwrap().0, "fa-certificate");
        assert!(policy_name("PHID-USER-x").is_err());
    }
}
