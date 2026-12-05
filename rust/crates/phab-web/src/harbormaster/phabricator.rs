//! Harbormaster's pages in the Phabricator style, as PHP renders them in
//! their order: a buildable (`/B<id>`, `HarbormasterBuildableViewController`)
//! with its lint messages and unit test results
//! (`HarbormasterLintPropertyView`, `HarbormasterUnitSummaryView`) and
//! the list of its builds.
//!
//! Left to PHP (`421`), on top of what the modern pages leave it and what
//! the chrome can't draw ([`crate::phui::page::Chrome`]): query strings,
//! timelines with transactions, referenced files, objects the viewer
//! can't see (their handles), policies other than global and custom ones
//! and lint messages of files with links.

use axum::http::HeaderMap;
use axum::response::Response;
use phab_app_harbormaster::web::{self as harbormaster, Lookup, TransactionTable};
use phab_core::Phid;
use serde_json::json;

use super::status::{self, Status};
use super::unit::UnitSummary;
use super::{Scope, method_error};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::object_curtain;
use crate::page_handles::PageHandles;
use crate::phui::layout::{StatusItem, Table, status_list};
use crate::phui::page::{self, Application, Chrome, Page};
use crate::phui::views::{
    Action, Button, Crumb, Header, Icon, LazyHtml, ObjectBox, ObjectItem, ObjectList, Tag,
    property_list,
};
use crate::phui::{Attrs, Resources, TagView, timeline};
use crate::search_page::Engine;
use crate::state::WebState;
use crate::viewer::WebUser;

/// `PhabricatorHarbormasterApplication`.
pub(crate) const HARBORMASTER: Application = Application {
    class: super::APPLICATION,
    name: "Harbormaster",
    icon: "fa-ship",
    glyph: "\u{267b}",
    searchable: false,
    help: &[(
        "Harbormaster User Guide",
        "https://secure.phabricator.com/diviner/find/?name=Harbormaster%20User%20Guide&type=article&jump=1",
    )],
};

/// `HarbormasterBuildableSearchEngine`, the menu of every Harbormaster
/// controller (`buildApplicationMenu()`).
pub(crate) const ENGINE: Engine = Engine {
    class: "HarbormasterBuildableSearchEngine",
    base: "/harbormaster/",
    application_uri: "/harbormaster/",
    parent_crumbs: &[],
    application: &HARBORMASTER,
    builtins: &[("all", "All Buildables")],
    can_export: false,
    can_use_in_panel: true,
    menu_crumb_actions: false,
    more_navigation: &[],
};

/// The crumbs of a Harbormaster page: the application's, then `crumbs`.
fn crumbs(crumbs: &[(&str, Option<String>)]) -> Vec<Crumb> {
    let mut all = vec![Crumb {
        name: HARBORMASTER.name.to_owned(),
        href: Some("/harbormaster/".to_owned()),
        icon: Some(HARBORMASTER.icon.to_owned()),
    }];
    all.extend(crumbs.iter().map(|(name, href)| Crumb {
        name: (*name).to_owned(),
        href: href.clone(),
        icon: None,
    }));
    all
}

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

/// A Harbormaster object's timeline, which shows no transaction:
/// transactions are left to PHP.
async fn empty_timeline<S: WebState>(
    state: &S,
    table: TransactionTable,
    object: &Phid,
) -> Result<(), PageError> {
    if !harbormaster::transactions(state.database(), table, object)
        .await?
        .is_empty()
    {
        return Err(PageError::Fallback(
            "a Harbormaster timeline with transactions",
        ));
    }
    Ok(())
}

/// The handles of the properties (`renderHandle()`, without hovercards):
/// "Restricted" objects go to PHP.
async fn property_handles<S: WebState>(
    state: &S,
    scope: &Scope,
    phids: &[Phid],
) -> Result<PageHandles, PageError> {
    let loaded = super::load_handles(state, scope, phids).await?;
    let mut handles = PageHandles::default();
    for phid in phids {
        let handle = super::handle(&loaded, phid);
        let uri = handle
            .uri
            .clone()
            .ok_or(PageError::Fallback("objects the viewer can't see"))?;
        handles.insert(
            phid.clone(),
            Some((handle.full_name.clone(), uri, handle.closed)),
            "",
        );
    }
    Ok(handles)
}

/// `PHUICurtainView` of an object which isn't subscribable or
/// flaggable: the controller's actions, then "Referenced Files".
fn curtain(resources: &mut Resources, action_list_id: &str, actions: &[Action]) -> String {
    resources.require("phui-curtain-view-css");
    let list = crate::phui::views::action_list_with_id(resources, actions, Some(action_list_id));
    let files = object_curtain::ref_list(resources, "");
    let content = format!(
        "{}{}",
        crate::phui::div("phui-curtain-panel-header", "Referenced Files"),
        crate::phui::div("phui-curtain-panel-body", &files)
    );
    let panel = TagView::default().render(
        resources,
        "div",
        Attrs::new().with("class", "phui-curtain-panel"),
        Some(&content),
    );
    let mut curtain_box = ObjectBox::new();
    curtain_box
        .classes
        .push("phui-two-column-properties".to_owned());
    curtain_box.children = Box::new(move |_| format!("{list}{panel}"));
    let rendered = curtain_box.render(resources);
    TagView::default().render(resources, "div", Attrs::new(), Some(&rendered))
}

/// A header's "View All" button.
fn view_all(href: String, icon: &str, text: &str) -> Button {
    Button {
        text: Some(text.to_owned()),
        icon: Some(Icon::new(icon)),
        ..Button::link(href)
    }
}

/// A status tag of a header (`setStatus()`, `PHUITagView::TYPE_SHADE`).
fn status_tag(status: &Status) -> Tag {
    Tag {
        name: status.name.clone(),
        icon: Some(status.icon.to_owned()),
        color: Some(status.color.to_owned()),
        ..Tag::default()
    }
}

/// The "Lint Messages" box: the first messages (`setLimit(10)`) and the
/// link to all of them.
fn lint_box(
    resources: &mut Resources,
    buildable_id: i64,
    rows: &[super::buildable::LintRow],
) -> String {
    let header = Header {
        action_links: vec![view_all(
            format!("/harbormaster/lint/{buildable_id}/"),
            "fa-list-ul",
            "View All",
        )],
        ..Header::new("Lint Messages")
    };
    let table = Table {
        headers: ["Severity", "Location", "Code", "Message"]
            .map(str::to_owned)
            .to_vec(),
        column_classes: vec!["", "pri", "", "wide"],
        rows: rows
            .iter()
            .map(|row| {
                vec![
                    Some(escape(&row.severity)),
                    Some(escape(&row.location)),
                    Some(escape(&row.code)),
                    Some(escape(&row.name)),
                ]
            })
            .collect(),
        zebra: true,
        ..Table::default()
    };
    let mut lint_box = ObjectBox::new();
    lint_box.header = Some(header);
    lint_box.background = Some("phui-box-blue-property".to_owned());
    lint_box.collapsed = true;
    lint_box.children = Box::new(move |resources: &mut Resources| table.render(resources));
    lint_box.render(resources)
}

/// `HarbormasterUnitSummaryView`: the "Unit Tests" box with the worst
/// result's tag, its "View All" button (`setShowViewAll()`) and the table
/// of `HarbormasterUnitPropertyView`, whose icons render with it.
pub(crate) fn unit_box(resources: &mut Resources, summary: UnitSummary) -> String {
    let mut header = Header {
        text_tag: Some(status_tag(&summary.status)),
        ..Header::new("Unit Tests")
    };
    if let Some(uri) = &summary.view_all_uri {
        header
            .action_links
            .push(view_all(uri.clone(), "fa-list-ul", "View All"));
    }
    let mut unit_box = ObjectBox::new();
    unit_box.header = Some(header);
    unit_box.background = Some("phui-box-blue-property".to_owned());
    unit_box.collapsed = true;
    unit_box.children = Box::new(move |resources: &mut Resources| unit_table(resources, &summary));
    unit_box.render(resources)
}

/// `HarbormasterUnitPropertyView::render()`.
fn unit_table(resources: &mut Resources, summary: &UnitSummary) -> String {
    // The details render as the rows are built (`newUnitMessageDetailsView()`
    // requires its CSS), the icons with the table.
    let mut names = Vec::new();
    for row in &summary.rows {
        let mut name = format!("<a href=\"{}\">{}</a>", escape(&row.uri), escape(&row.name));
        if let Some(details) = &row.details_html {
            resources.require("harbormaster-css");
            let class = if row.is_text {
                "harbormaster-unit-details harbormaster-unit-details-text PhabricatorMonospaced"
            } else {
                "harbormaster-unit-details"
            };
            name.push_str(&crate::phui::div(class, details));
        }
        names.push(name);
    }
    let mut rows = Vec::new();
    for (row, name) in summary.rows.iter().zip(names) {
        let icon = Icon::new(format!("{} {}", row.status.icon, row.status.color))
            .sigil("has-tooltip")
            .metadata(json!({ "tip": row.status.name }))
            .render(resources);
        rows.push(vec![Some(icon), row.duration.clone(), Some(name)]);
    }
    if let (Some(text), Some(uri)) = (&summary.full_results, &summary.view_all_uri) {
        let icon = Icon::new("fa-ellipsis-h lightgreytext").render(resources);
        rows.push(vec![
            Some(icon),
            None,
            Some(format!("<a href=\"{}\">{}</a>", escape(uri), escape(text))),
        ]);
    }
    Table {
        headers: vec![String::new(), "Time".to_owned(), "Test".to_owned()],
        column_classes: vec!["top center", "top right", "top wide"],
        visible: vec![true, summary.any_duration],
        widths: vec!["32px", "64px"],
        rows,
        zebra: true,
        ..Table::default()
    }
    .render(resources)
}

/// A build of the buildable's list, with the targets of its current run.
struct BuildItem {
    id: i64,
    name: String,
    status: Status,
    targets: Vec<(i64, String, Status)>,
}

/// `buildBuildList()`: the builds, with their targets' statuses in a
/// box.
fn build_list(resources: &mut Resources, builds: &[BuildItem]) -> String {
    let items = builds
        .iter()
        .map(|build| {
            let mut item = ObjectItem {
                object_name: Some(format!("Build {}", build.id)),
                header: build.name.clone(),
                href: Some(format!("/harbormaster/build/{}/", build.id)),
                status_icon: Some((
                    format!("{} {}", build.status.icon, build.status.color),
                    build.status.name.clone(),
                )),
                ..ObjectItem::default()
            };
            if !build.targets.is_empty() {
                let targets: Vec<StatusItem> = build
                    .targets
                    .iter()
                    .map(|(id, name, status)| StatusItem {
                        icon: Some((
                            format!("{} {}", status.icon, status.color),
                            Some(status.name.clone()),
                        )),
                        target: format!("Target {id}"),
                        note: Some(escape(name)),
                        highlighted: false,
                    })
                    .collect();
                item.children.push(LazyHtml(std::sync::Arc::new(
                    move |resources: &mut Resources| {
                        // `PHUIBoxView` with `PADDING_SMALL`.
                        resources.require("phui-box-css");
                        let list = status_list(resources, &targets);
                        TagView::default().render(
                            resources,
                            "div",
                            Attrs::new().with("class", "phui-box ps"),
                            Some(&list),
                        )
                    },
                )));
            }
            item
        })
        .collect();
    let list = ObjectList {
        items,
        flush: true,
        ..ObjectList::default()
    };
    let mut builds_box = ObjectBox::new();
    builds_box.header_text = Some("Builds".to_owned());
    builds_box.background = Some("phui-box-blue-property".to_owned());
    builds_box.children = Box::new(move |resources: &mut Resources| list.render(resources));
    builds_box.render(resources)
}

/// `GET /B<id>` in the Phabricator style.
#[expect(
    clippy::too_many_lines,
    reason = "PHP renders it in one method, whose order the metadata follows"
)]
pub(crate) async fn buildable_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    id: i64,
    query: Option<&str>,
) -> Result<Response, PageError> {
    if let Some(reason) = page::unsupported_request(query) {
        return Err(PageError::Fallback(reason));
    }
    if query.is_some_and(|query| !query.is_empty()) {
        return Err(PageError::Fallback("query parameters"));
    }
    viewer
        .require_application(state, super::APPLICATION)
        .await?;
    let scope = Scope::new(state, viewer);
    let request = scope.request();
    let buildable = match harbormaster::buildable(&request, id)
        .await
        .map_err(method_error)?
    {
        Lookup::Visible(buildable) => buildable,
        Lookup::Missing | Lookup::Denied => return Err(PageError::NotFound),
    };
    let policies = buildable
        .policies
        .clone()
        .ok_or(PageError::Fallback("buildables without policies"))?;
    let view_policy = policy_name(&policies.view)?;
    let (builds, targets) = super::buildable::builds_and_targets(&request, &buildable).await?;
    let target_phids: Vec<Phid> = targets.iter().map(|target| target.phid.clone()).collect();
    // `renderLintAndUnit()`: nothing without targets.
    let (lint, unit) = if target_phids.is_empty() {
        (Vec::new(), None)
    } else {
        let lint = super::buildable::lint(state, &target_phids, Some(10)).await?;
        let messages = harbormaster::unit_messages(state.database(), &target_phids).await?;
        let unit = if messages.is_empty() {
            None
        } else {
            Some(
                super::unit::summary_with(state, &scope.viewer(), id, messages, (Some(5), true))
                    .await?,
            )
        };
        (lint, unit)
    };
    let plans = harbormaster::plans_by_phid(
        &request,
        &builds
            .iter()
            .map(|build| build.plan_phid.clone())
            .collect::<Vec<_>>(),
    )
    .await
    .map_err(method_error)?;
    let states = super::build_states(state, &scope, &builds, &plans).await?;
    let build_items: Vec<BuildItem> = states
        .iter()
        .map(|build_state| {
            let build = build_state.build;
            BuildItem {
                id: build.id,
                name: super::build_name(build, &plans),
                status: status::build(build_state.pending_status()),
                targets: targets
                    .iter()
                    .filter(|target| target.build_phid == build.phid)
                    .map(|target| {
                        (
                            target.id,
                            harbormaster::target_name(target),
                            status::target(&target.status),
                        )
                    })
                    .collect(),
            }
        })
        .collect();
    let can_edit = super::buildable::can_edit(state, &scope, &buildable).await?;
    let mut actions = Vec::new();
    for command in super::Command::ALL {
        let mut can_send = false;
        for build_state in &states {
            if build_state.can_send(command)? {
                can_send = true;
                break;
            }
        }
        actions.push(Action {
            icon: Some(command.icon().to_owned()),
            disabled: !(can_send && can_edit),
            workflow: true,
            ..Action::link(
                command.buildable_name(),
                format!("/harbormaster/buildable/{id}/{}/", command.key()),
            )
        });
    }
    let container = buildable
        .container_phid
        .as_deref()
        .filter(|phid| !phid.is_empty())
        .map(Phid::new);
    let mut phids: Vec<Phid> = container.iter().cloned().collect();
    phids.push(buildable.object_phid.clone());
    let handles = property_handles(state, &scope, &phids).await?;
    empty_timeline(state, TransactionTable::Buildable, &buildable.phid).await?;
    object_curtain::refuse_files_and_flags(state, viewer, &buildable.phid).await?;
    if !viewer
        .can_see_applications(state, &["PhabricatorFilesApplication"])
        .await?
        .iter()
        .all(|usable| *usable)
    {
        return Err(PageError::Fallback("viewers who can't use files"));
    }
    let chrome = Chrome::load(state, viewer, headers).await?;

    let mut resources = Resources::new(0);
    // `newCurtainView()` gives the action list its ID.
    let action_list_id = resources.unique_id();
    // The main column: the properties, lint, unit tests, builds and the
    // timeline.
    let mut properties = Vec::new();
    if let Some(container) = &container {
        properties.push(("Container", handles.link(&mut resources, container, false)?));
    }
    properties.push((
        "Buildable",
        handles.link(&mut resources, &buildable.object_phid, false)?,
    ));
    properties.push((
        "Origin",
        if buildable.is_manual {
            "Manual Buildable"
        } else {
            "Automatic Buildable"
        }
        .to_owned(),
    ));
    let mut properties_box = ObjectBox::new();
    properties_box.header_text = Some("Properties".to_owned());
    properties_box.background = Some("phui-box-blue-property".to_owned());
    properties_box.children =
        Box::new(move |resources: &mut Resources| property_list(resources, &properties));
    let mut main = properties_box.render(&mut resources);
    if !lint.is_empty() {
        main.push_str(&lint_box(&mut resources, id, &lint));
    }
    if let Some(unit) = unit {
        main.push_str(&unit_box(&mut resources, unit));
    }
    main.push_str(&build_list(&mut resources, &build_items));
    main.push_str(&timeline::render(
        &mut resources,
        &chrome,
        &[],
        &json!([]),
        true,
    ));
    let side = curtain(&mut resources, &action_list_id, &actions);
    let header = Header {
        icon: Some("fa-recycle".to_owned()),
        action_list_id: Some(action_list_id),
        status: Some(status_tag(&status::buildable(&buildable.status))),
        policy: Some((
            buildable.phid.as_str().to_owned(),
            view_policy.0.to_owned(),
            view_policy.1.to_owned(),
        )),
        ..Header::new(format!("Buildable {id}"))
    }
    .render(&mut resources);
    let body = crate::phui::views::two_column(&mut resources, &[], &main, &side, &header);
    let page = Page {
        title: format!("Buildable {id}"),
        application: &HARBORMASTER,
        crumb_actions: Vec::new(),
        crumbs: crumbs(&[(&format!("B{id}"), None)]),
        crumbs_border: true,
        nav: None,
        application_menu: ENGINE.navigation(None),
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
