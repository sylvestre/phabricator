//! Harbormaster's pages in the Phabricator style, as PHP renders them in
//! their order: a buildable (`/B<id>`, `HarbormasterBuildableViewController`)
//! with its lint messages and unit test results
//! (`HarbormasterLintPropertyView`, `HarbormasterUnitSummaryView`) and
//! the list of its builds; its results; a build with its runs, targets
//! and logs; a build step with its timeline.
//!
//! Left to PHP (`421`), on top of what the modern pages leave it and what
//! the chrome can't draw ([`crate::phui::page::Chrome`]): query strings,
//! transactions their timelines can't title (comments, authors which
//! aren't users), referenced files, objects the viewer
//! can't see (their handles), policies other than global and custom ones
//! and lint messages of files with links.

use std::fmt::Write as _;

use axum::http::HeaderMap;
use axum::response::Response;
use phab_app_harbormaster::web::{self as harbormaster, Lookup, Transaction, TransactionTable};
use phab_core::Phid;
use serde_json::json;

use super::status::{self, Status};
use super::unit::UnitSummary;
use super::{Scope, method_error};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::object_curtain;
use crate::object_curtain::ObjectCurtain;
use crate::page_handles::PageHandles;
use crate::phui::layout::{StatusItem, Tab, Table, status_list, tab_group};
use crate::phui::page::{self, Application, Chrome, Page};
use crate::phui::views::{
    Action, Attribute, Button, Crumb, Header, Icon, LazyHtml, ObjectBox, ObjectItem, ObjectList,
    Tag, property_list,
};
use crate::phui::{Attrs, Resources, TagView, javelin_tag, timeline};
use crate::search_page::Engine;
use crate::state::WebState;
use crate::viewer::WebUser;

/// Harbormaster as the chrome of its dialogs' pages, whose titles name no
/// application.
pub(crate) const HARBORMASTER_DIALOG: Application = Application {
    name: "",
    glyph: "",
    ..HARBORMASTER
};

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
    application_crumb: None,
    more_navigation: &[],
};

/// `HarbormasterBuildPlanSearchEngine`, the menu of the plan controllers
/// (`HarbormasterPlanController`).
pub(crate) const PLAN_ENGINE: Engine = Engine {
    class: "HarbormasterBuildPlanSearchEngine",
    base: "/harbormaster/plan/",
    application_uri: "/harbormaster/",
    parent_crumbs: &[("Build Plans", "/harbormaster/plan/")],
    application: &HARBORMASTER,
    builtins: &[("active", "Active Plans"), ("all", "All Plans")],
    can_export: false,
    can_use_in_panel: true,
    menu_crumb_actions: false,
    application_crumb: None,
    more_navigation: &[],
};

/// The crumbs of a Harbormaster page: the application's, then `crumbs`.
pub(super) fn crumbs(crumbs: &[(&str, Option<String>)]) -> Vec<Crumb> {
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
    crate::herald::webhook_page::policy_icon_name(policy)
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
    let table = lint_table(rows);
    let mut lint_box = ObjectBox::new();
    lint_box.header = Some(header);
    lint_box.background = Some("phui-box-blue-property".to_owned());
    lint_box.collapsed = true;
    lint_box.children = Box::new(move |resources: &mut Resources| table.render(resources));
    lint_box.render(resources)
}

/// `HarbormasterLintPropertyView::render()`.
fn lint_table(rows: &[super::buildable::LintRow]) -> Table {
    Table {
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
    }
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
            let mut details = details.clone();
            if !row.is_text {
                crate::remarkup::number_marks(resources, &mut details);
            }
            let class = if row.is_text {
                "harbormaster-unit-details harbormaster-unit-details-text PhabricatorMonospaced"
            } else {
                "harbormaster-unit-details"
            };
            name.push_str(&crate::phui::div(class, &details));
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
        // `willFilterPage()` drops a buildable whose object the viewer
        // can't see: PHP's 404, for a logged-out visitor too.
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
    let transactions = harbormaster::transactions(
        state.database(),
        TransactionTable::Buildable,
        &buildable.phid,
    )
    .await?;
    let timeline =
        PhuiTimeline::load(state, (&scope, viewer), &transactions, buildable_title).await?;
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
    main.push_str(&timeline.render(&mut resources, &chrome, &buildable.phid)?);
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

/// The checks of a page's request: query strings and the application.
pub(super) async fn check_request<S: WebState>(
    state: &S,
    viewer: &WebUser,
    query: Option<&str>,
) -> Result<(), PageError> {
    if let Some(reason) = page::unsupported_request(query) {
        return Err(PageError::Fallback(reason));
    }
    if query.is_some_and(|query| !query.is_empty()) {
        return Err(PageError::Fallback("query parameters"));
    }
    viewer.require_application(state, super::APPLICATION).await
}

/// The buildable `B<id>` the viewer sees, and the targets of its builds'
/// current runs (`needBuilds()`, `needTargets()`).
/// A build whose plan the viewer can't see raises its policy exception
/// (`needBuilds()` loads the builds with the raising of `executeOne()`).
async fn buildable_targets<S: WebState>(
    state: &S,
    scope: &Scope,
    id: i64,
) -> Result<Vec<Phid>, PageError> {
    let request = scope.request();
    let buildable = match harbormaster::buildable(&request, id)
        .await
        .map_err(method_error)?
    {
        Lookup::Visible(buildable) => buildable,
        Lookup::Missing | Lookup::Denied => return Err(PageError::NotFound),
    };
    let (builds, targets) = super::buildable::builds_and_targets(&request, &buildable).await?;
    let plans: Vec<Phid> = builds.iter().map(|build| build.plan_phid.clone()).collect();
    super::plan::hidden_plans_check(state, &request, &plans).await?;
    Ok(targets.into_iter().map(|target| target.phid).collect())
}

/// A page of the buildable's results: a header and the result's box in
/// the footer of a `PHUITwoColumnView`.
async fn results_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    (id, name, header): (i64, &str, String),
    render: impl FnOnce(&mut Resources) -> String,
) -> Result<Response, PageError> {
    let chrome = Chrome::load(state, viewer, headers).await?;
    let mut resources = Resources::new(0);
    let footer = render(&mut resources);
    let header = Header::new(header).render(&mut resources);
    let body = crate::phui::views::two_column_footer(&mut resources, &header, &footer);
    let page = Page {
        title: format!("B{id} \u{b7} {name}"),
        application: &HARBORMASTER,
        crumb_actions: Vec::new(),
        crumbs: crumbs(&[(&format!("B{id}"), Some(format!("/B{id}"))), (name, None)]),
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

/// `GET /harbormaster/lint/<id>/` in the Phabricator style
/// (`HarbormasterLintMessagesController`): every lint message.
pub(crate) async fn lint_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    id: i64,
    query: Option<&str>,
) -> Result<Response, PageError> {
    check_request(state, viewer, query).await?;
    let scope = Scope::new(state, viewer);
    let targets = buildable_targets(state, &scope, id).await?;
    let lint = if targets.is_empty() {
        Vec::new()
    } else {
        super::buildable::lint(state, &targets, None).await?
    };
    results_page(
        state,
        viewer,
        headers,
        (id, "Lint", format!("B{id}Lint")),
        move |resources| {
            let table = lint_table(&lint);
            let mut lint_box = ObjectBox::new();
            lint_box.header_text = Some("Lint Messages".to_owned());
            lint_box.children = Box::new(move |resources: &mut Resources| table.render(resources));
            lint_box.render(resources)
        },
    )
    .await
}

/// `GET /harbormaster/unit/<id>/` in the Phabricator style
/// (`HarbormasterUnitMessageListController`): every result.
pub(crate) async fn unit_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    id: i64,
    query: Option<&str>,
) -> Result<Response, PageError> {
    check_request(state, viewer, query).await?;
    let scope = Scope::new(state, viewer);
    let targets = buildable_targets(state, &scope, id).await?;
    let messages = if targets.is_empty() {
        Vec::new()
    } else {
        harbormaster::unit_messages(state.database(), &targets).await?
    };
    let summary =
        super::unit::summary_with(state, &scope.viewer(), id, messages, (None, true)).await?;
    results_page(
        state,
        viewer,
        headers,
        (id, "Unit Tests", format!("B{id} Unit Tests")),
        move |resources| unit_box(resources, summary),
    )
    .await
}

/// `GET /harbormaster/unit/view/<id>/` in the Phabricator style
/// (`HarbormasterUnitMessageViewController`): a result, if the viewer
/// sees its target.
#[expect(
    clippy::too_many_lines,
    reason = "PHP renders it in one method, whose order the metadata follows"
)]
pub(crate) async fn unit_view_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    id: i64,
    query: Option<&str>,
) -> Result<Response, PageError> {
    check_request(state, viewer, query).await?;
    let scope = Scope::new(state, viewer);
    let request = scope.request();
    let message = harbormaster::unit_message(state.database(), id)
        .await?
        .ok_or(PageError::NotFound)?;
    let target =
        harbormaster::targets_by_phid(&request, std::slice::from_ref(&message.target_phid))
            .await
            .map_err(method_error)?
            .pop()
            .ok_or(PageError::NotFound)?;
    let build = harbormaster::builds_by_phid(&request, std::slice::from_ref(&target.build_phid))
        .await
        .map_err(method_error)?
        .pop()
        .ok_or(PageError::Fallback("a visible target without its build"))?;
    super::plan::hidden_plans_check(state, &request, std::slice::from_ref(&build.plan_phid))
        .await?;
    let buildable =
        harbormaster::buildables_by_phid(&request, std::slice::from_ref(&build.buildable_phid))
            .await
            .map_err(method_error)?
            .pop()
            .ok_or(PageError::Fallback("a visible build without its buildable"))?;
    let name = super::unit::display_name(&message)?;
    let status = super::unit::result_status(&message.result);
    let (details, is_text) =
        super::unit::full_details_with(state, &scope.viewer(), &message, true).await?;
    object_curtain::refuse_files_and_flags(state, viewer, &build.phid).await?;
    let chrome = Chrome::load(state, viewer, headers).await?;

    let mut resources = Resources::new(0);
    // `buildPropertyListView()` builds the details' view
    // (`newUnitMessageDetailsView()`), which requires its CSS before the
    // page renders.
    resources.require("harbormaster-css");
    let action_list_id = resources.unique_id();
    // The main column: the "TEST RESULT" box (`addPropertyList()`).
    let run_at = chrome.datetime(message.date_created);
    let mut unit_box = ObjectBox::new();
    unit_box.header_text = Some("TEST RESULT".to_owned());
    unit_box.background = Some("phui-box-blue-property".to_owned());
    unit_box.children = Box::new(move |resources: &mut Resources| {
        let mut list = property_list(resources, &[("Run At", escape(&run_at))]);
        let icon = Icon::new("fa-file-text-o bluegrey").render(resources);
        let mut details = details;
        if !is_text {
            crate::remarkup::number_marks(resources, &mut details);
        }
        let class = if is_text {
            "harbormaster-unit-details harbormaster-unit-details-text PhabricatorMonospaced"
        } else {
            "harbormaster-unit-details"
        };
        let section = format!(
            "{}{}",
            crate::phui::div(
                "phui-property-list-section-header",
                &format!(
                    "<span class=\"phui-property-list-section-header-icon\">{icon}Details</span>"
                ),
            ),
            crate::phui::div(
                "phui-property-list-text-content",
                &crate::phui::div(class, &details)
            ),
        );
        // The section's header and text go inside the list's section.
        if let Some(at) = list.rfind("</div>") {
            list.insert_str(at, &section);
        }
        crate::phui::div("phui-property-list-view ", &list)
    });
    let main = unit_box.render(&mut resources);
    let actions = [Action {
        icon: Some("fa-wrench".to_owned()),
        ..Action::link("View Build", format!("/harbormaster/build/{}/", build.id))
    }];
    let side = curtain(&mut resources, &action_list_id, &actions);
    let header = Header {
        action_list_id: Some(action_list_id),
        status: Some(status_tag(&status)),
        ..Header::new(name.clone())
    }
    .render(&mut resources);
    let body = crate::phui::views::two_column(&mut resources, &[], &main, &side, &header);
    let buildable_id = buildable.id;
    let page = Page {
        title: format!("{name} \u{b7} B{buildable_id}"),
        application: &HARBORMASTER,
        crumb_actions: Vec::new(),
        crumbs: crumbs(&[
            (
                &format!("B{buildable_id}"),
                Some(format!("/B{buildable_id}")),
            ),
            (
                "Unit Tests",
                Some(format!("/harbormaster/unit/{buildable_id}/")),
            ),
            (&format!("Unit {id}"), None),
        ]),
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

/// What a target's box shows, loaded before the page renders.
struct TargetBox {
    target: harbormaster::Target,
    links: Vec<String>,
    when: String,
    status: Status,
    /// The step's description, rendered (`PHUIRemarkupView`).
    description: Option<String>,
    /// Whether the step was deleted from the plan since.
    deleted_step: bool,
    details: Vec<(String, String)>,
    variables: Vec<(String, String)>,
    /// Key, type name and summary (HTML).
    artifacts: Vec<(String, &'static str, String)>,
    messages: Vec<harbormaster::Message>,
    /// The logs' boxes: the hidden ones of empty logs render in the
    /// controller, the others with the page.
    logs: Vec<LogBox>,
}

/// A log's box, rendered or to render.
enum LogBox {
    Rendered(String),
    Pending(super::build::LogView),
}

/// `when` of a target: when it was queued, started and completed, in the
/// viewer's format.
fn target_when(chrome: &Chrome, target: &harbormaster::Target, now: i64) -> String {
    let relative = |duration| phab_app_people::profile::relative_time(duration, 2);
    let started = target.started.filter(|started| *started != 0);
    let mut when = Vec::new();
    if let Some(started) = started {
        if let Some(ended) = target.completed.filter(|completed| *completed != 0) {
            when.push(format!("Completed at {}", chrome.datetime(ended)));
            let duration = ended - started;
            if duration == 0 {
                when.push("Built instantly".to_owned());
            } else {
                when.push(format!("Built for {}", relative(duration)));
            }
        } else {
            when.push(format!("Started at {}", chrome.datetime(started)));
            let duration = now - started;
            if duration != 0 {
                when.push(format!("Running for {}", relative(duration)));
            }
        }
    } else {
        // PHP formats the start date, which there isn't.
        when.push(format!(
            "Queued at {}",
            chrome.datetime(target.started.unwrap_or(0))
        ));
        let duration = now - target.dates.0;
        if duration != 0 {
            when.push(format!("Waiting for {}", relative(duration)));
        }
    }
    escape(&when.join(" \u{b7} "))
}

/// A table of `AphrontTableView` with headers, column classes, rows and
/// the text of an empty table.
fn table(
    headers: &[&str],
    column_classes: Vec<&'static str>,
    rows: Vec<Vec<Option<String>>>,
    no_data: Option<&str>,
) -> Table {
    Table {
        headers: headers.iter().map(|header| (*header).to_owned()).collect(),
        column_classes,
        rows,
        zebra: true,
        no_data: no_data.map(str::to_owned),
        ..Table::default()
    }
}

/// The box of a target: its header and the tabs of `PHUITabGroupView`.
#[expect(
    clippy::too_many_lines,
    reason = "the tabs, in the order PHP renders them"
)]
fn target_box(
    resources: &mut Resources,
    chrome: &Chrome,
    handles: &PageHandles,
    target: TargetBox,
) -> Result<String, PageError> {
    let header = Header {
        icon: Some("fa-bullseye".to_owned()),
        ..Header::new(harbormaster::target_name(&target.target))
    };
    let mut messages = Vec::new();
    for message in &target.messages {
        messages.push(vec![
            Some(message.id.to_string()),
            Some(handles.link(resources, &message.author_phid, false)?),
            Some(escape(&message.kind)),
            message.is_consumed.then(|| "Consumed".to_owned()),
            Some(escape(&chrome.datetime(message.date_created))),
        ]);
    }
    let TargetBox {
        target,
        links,
        when,
        status,
        description,
        deleted_step,
        details,
        variables,
        artifacts,
        ..
    } = target;
    let mut target_box = ObjectBox::new();
    target_box.header = Some(header);
    target_box.background = Some("phui-box-blue-property".to_owned());
    if deleted_step {
        target_box.form_errors = Some((
            None,
            vec![
                "This build step has since been deleted on the build plan.  Some information \
                 may be omitted."
                    .to_owned(),
            ],
        ));
    }
    target_box.children = Box::new(move |resources: &mut Resources| {
        let overview: crate::phui::views::Render<'_> = Box::new(move |resources| {
            let mut properties = Vec::new();
            if !links.is_empty() {
                properties.push(("External Link", links.join("<br />")));
            }
            properties.push(("When", when));
            // The status list renders with the property list.
            resources.require("phui-property-list-view-css");
            let status_view = status_list(
                resources,
                &[StatusItem {
                    icon: Some((format!("{} {}", status.icon, status.color), None)),
                    target: escape(&status.name),
                    note: None,
                    highlighted: false,
                }],
            );
            properties.push(("Status", status_view));
            let mut list = property_list(resources, &properties);
            if let Some(description) = description {
                let icon = Icon::new("fa-align-left bluegrey").render(resources);
                let mut description = description;
                crate::remarkup::number_marks(resources, &mut description);
                let section = format!(
                    "{}{}",
                    crate::phui::div(
                        "phui-property-list-section-header",
                        &format!(
                            "<span class=\"phui-property-list-section-header-icon\">{icon}\
                             Description</span>"
                        ),
                    ),
                    crate::phui::div(
                        "phui-property-list-text-content",
                        &crate::phui::div("phabricator-remarkup", &description)
                    ),
                );
                if let Some(at) = list.rfind("</div>") {
                    list.insert_str(at, &section);
                }
            }
            list
        });
        let configuration: crate::phui::views::Render<'_> = Box::new(move |resources| {
            // Without details (the Arcanist steps' targets) the list has
            // no part: PHP renders its section empty.
            if details.is_empty() {
                resources.require("phui-property-list-view-css");
                return crate::phui::div("phui-property-list-section", "");
            }
            let details: Vec<(&str, String)> = details
                .iter()
                .map(|(key, value)| (key.as_str(), escape(value)))
                .collect();
            property_list(resources, &details)
        });
        let variables: crate::phui::views::Render<'_> = Box::new(move |resources| {
            table(
                &["Key", "Value"],
                vec!["pri right", "wide"],
                variables
                    .iter()
                    .map(|(key, value)| vec![Some(escape(key)), Some(escape(value))])
                    .collect(),
                None,
            )
            .render(resources)
        });
        let artifacts: crate::phui::views::Render<'_> = Box::new(move |resources| {
            table(
                &["Key", "Type", "Summary"],
                vec!["pri", "", "wide"],
                artifacts
                    .into_iter()
                    .map(|(key, kind, summary)| {
                        vec![Some(escape(&key)), Some(kind.to_owned()), Some(summary)]
                    })
                    .collect(),
                Some("This target has no associated artifacts."),
            )
            .render(resources)
        });
        let messages: crate::phui::views::Render<'_> = Box::new(move |resources| {
            table(
                &["ID", "From", "Type", "Consumed", "Received"],
                vec!["", "", "wide", "", "date"],
                messages,
                Some("No messages for this build target."),
            )
            .render(resources)
        });
        let target_id = target.id;
        let target_phid = target.phid.as_str().to_owned();
        let metadata: crate::phui::views::Render<'_> = Box::new(move |resources| {
            property_list(
                resources,
                &[
                    ("Build Target ID", target_id.to_string()),
                    ("Build Target PHID", escape(&target_phid)),
                ],
            )
        });
        let tabs = [
            ("overview", "Overview", overview),
            ("configuration", "Configuration", configuration),
            ("variables", "Variables", variables),
            ("artifacts", "Artifacts", artifacts),
            ("messages", "Messages", messages),
            ("metadata", "Metadata", metadata),
        ]
        .into_iter()
        .map(|(key, name, content)| Tab {
            key: key.to_owned(),
            name: name.to_owned(),
            content,
            color: None,
        })
        .collect();
        tab_group(resources, tabs, "overview", false)
    });
    Ok(target_box.render(resources))
}

/// `buildLog()`'s box of a log: its header with the line counts, and its
/// lines (`ShellLogView`).
fn log_box(resources: &mut Resources, log: super::build::LogView) -> String {
    let links: Vec<String> = log
        .limits
        .iter()
        .map(|(label, uri)| match uri {
            None => format!("<strong>{}</strong>", escape(label)),
            Some(uri) => format!("<a href=\"{}\">{}</a>", escape(uri), escape(label)),
        })
        .collect();
    let header = Header {
        action_links: vec![view_all(
            log.uri.clone(),
            "fa-file-text-o",
            "New View (Prototype)",
        )],
        subheader: Some(format!("<span>{} Lines</span>", links.join(" -  "))),
        ..Header::new(log.title.clone())
    };
    let mut log_box = ObjectBox::new();
    log_box.header = Some(header);
    log_box.background = Some("phui-box-blue-property".to_owned());
    log_box.children = Box::new(move |resources: &mut Resources| {
        resources.require("phabricator-source-code-view-css");
        resources.require("syntax-highlighting-css");
        resources.init_behavior("phabricator-oncopy");
        let mut rows = String::new();
        for (number, line) in &log.lines {
            let _ = write!(
                rows,
                "<tr><th class=\"phabricator-source-line\">{number}</th><td \
                 class=\"phabricator-source-code\">{}</td></tr>",
                escape(line)
            );
        }
        crate::phui::div(
            "phabricator-source-code-container",
            &format!(
                "<table class=\"phabricator-source-code-view remarkup-code \
                 PhabricatorMonospaced\">{rows}</table>"
            ),
        )
    });
    log_box.render(resources)
}

/// `GET /harbormaster/build/<id>/[<run>/]` in the Phabricator style
/// (`HarbormasterBuildViewController`): the build, its runs and the
/// targets of the run shown, with their logs.
#[expect(
    clippy::too_many_lines,
    reason = "PHP renders it in one method, whose order the metadata follows"
)]
pub(crate) async fn build_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    (id, generation): (&str, Option<&str>),
    query: Option<&str>,
) -> Result<Response, PageError> {
    if let Some(reason) = page::unsupported_request(query) {
        return Err(PageError::Fallback(reason));
    }
    // `?l=`, the log lines, is the only parameter.
    if form_urlencoded::parse(query.unwrap_or("").as_bytes()).any(|(key, _)| key != "l") {
        return Err(PageError::Fallback("query parameters"));
    }
    viewer
        .require_application(state, super::APPLICATION)
        .await?;
    let id = super::build::digits(id).ok_or(PageError::NotFound)?;
    let generation = match generation {
        Some(generation) => Some(super::build::digits(generation).ok_or(PageError::NotFound)?),
        None => None,
    };
    let limit = super::build::line_limit(query)?;
    let scope = Scope::new(state, viewer);
    let request = scope.request();
    let build = match harbormaster::build(&request, id)
        .await
        .map_err(method_error)?
    {
        Lookup::Visible(build) => build,
        Lookup::Missing | Lookup::Denied => return Err(PageError::NotFound),
    };
    super::plan::hidden_plans_check(state, &request, std::slice::from_ref(&build.plan_phid))
        .await?;
    let view_policy = policy_name(
        &build
            .policies
            .as_ref()
            .ok_or(PageError::Fallback("builds without policies"))?
            .view,
    )?;
    let plans = harbormaster::plans_by_phid(&request, std::slice::from_ref(&build.plan_phid))
        .await
        .map_err(method_error)?;
    let builds = [build];
    let states = super::build_states(state, &scope, &builds, &plans).await?;
    let build_state = &states[0];
    let build = &builds[0];
    let mut max_generation = build.generation;
    let min_generation = i64::from(max_generation != 0);
    if build_state.pending == Some("x-restarting") {
        max_generation += 1;
    }
    let generation = generation.unwrap_or(max_generation);
    if generation < min_generation || generation > max_generation {
        // The controller required its style sheet first.
        return Err(PageError::NotFoundRequiring(&["harbormaster-css"]));
    }
    let history = super::build::history(min_generation, max_generation, generation);
    let mut actions = Vec::new();
    for command in super::Command::ALL {
        actions.push(Action {
            icon: Some(command.icon().to_owned()),
            disabled: !build_state.can_send(command)?,
            workflow: true,
            ..Action::link(
                command.build_name(),
                format!("/harbormaster/build/{}/{id}/", command.key()),
            )
        });
    }

    // The targets of the run, with their steps, messages, artifacts and
    // logs.
    let targets = harbormaster::targets_of_builds(
        &request,
        std::slice::from_ref(&build.phid),
        Some(generation),
    )
    .await
    .map_err(method_error)?;
    let steps = super::build::steps_of_targets(&scope, &targets).await?;
    let target_phids: Vec<Phid> = targets.iter().map(|target| target.phid.clone()).collect();
    let mut messages = if target_phids.is_empty() {
        Vec::new()
    } else {
        harbormaster::messages(state.database(), &target_phids, false).await?
    };
    // `HarbormasterBuildMessageQuery`: newest first.
    messages.reverse();
    let mut artifacts = if target_phids.is_empty() {
        Vec::new()
    } else {
        harbormaster::artifacts_of_targets(&request, &target_phids)
            .await
            .map_err(method_error)?
    };
    artifacts.sort_by(|left, right| left.key.cmp(&right.key));
    let logs = if target_phids.is_empty() {
        Vec::new()
    } else {
        harbormaster::logs_of_targets(&request, &target_phids)
            .await
            .map_err(method_error)?
    };
    let authors: Vec<Phid> = messages
        .iter()
        .map(|message| message.author_phid.clone())
        .collect();
    let message_handles = PageHandles::load(state, viewer, &authors).await?;
    let handles = property_handles(
        state,
        &scope,
        &[build.buildable_phid.clone(), build.plan_phid.clone()],
    )
    .await?;
    let base_uri = format!("/harbormaster/build/{id}/{generation}/");
    let mut loaded = Vec::new();
    for target in targets {
        let target_artifacts: Vec<&harbormaster::Artifact> = artifacts
            .iter()
            .filter(|artifact| artifact.target_phid == target.phid)
            .collect();
        let mut rows = Vec::new();
        for artifact in &target_artifacts {
            if artifact.kind != "uri" {
                return Err(PageError::Fallback("artifacts other than URIs"));
            }
            rows.push((
                artifact.key.clone(),
                "URI",
                super::build::uri_link(state.config(), &artifact.data)?,
            ));
        }
        // A step deleted from the plan since: the box says so.
        let step = steps.get(&target.step_phid);
        let deleted_step = step.is_none();
        let description = match step {
            None => None,
            Some(step) if step.description.is_empty() => None,
            Some(step) => Some(
                crate::remarkup::render_phui_views(
                    state,
                    &scope.viewer(),
                    &[step.description.as_str()],
                )
                .await?
                .remove(0),
            ),
        };
        let mut variables = target.variables.clone();
        variables
            .entry("target.phid".to_owned())
            .or_insert_with(|| serde_json::Value::String(target.phid.as_str().to_owned()));
        let mut target_logs = Vec::new();
        for log in logs.iter().filter(|log| log.target_phid == target.phid) {
            target_logs.push(super::build::log_view(state, log, limit, &base_uri).await?);
        }
        loaded.push((
            TargetBox {
                links: super::build::external_links(state.config(), &target_artifacts)?,
                when: String::new(),
                status: status::target(&target.status),
                description,
                deleted_step,
                details: super::build::properties(&target.details)?,
                variables: super::build::sorted_variables(super::build::properties(&variables)?)?,
                artifacts: rows,
                messages: messages
                    .iter()
                    .filter(|message| message.receiver_phid == target.phid)
                    .cloned()
                    .collect(),
                logs: Vec::new(),
                target,
            },
            target_logs,
        ));
    }
    let transactions =
        harbormaster::transactions(state.database(), TransactionTable::Build, &build.phid).await?;
    let timeline = PhuiTimeline::load(state, (&scope, viewer), &transactions, build_title).await?;
    object_curtain::refuse_files_and_flags(state, viewer, &build.phid).await?;
    let buildable_id =
        harbormaster::buildables_by_phid(&request, std::slice::from_ref(&build.buildable_phid))
            .await
            .map_err(method_error)?
            .pop()
            .ok_or(PageError::Fallback("a visible build without its buildable"))?
            .id;
    let chrome = Chrome::load(state, viewer, headers).await?;

    // The controller: the curtain's action list, then the logs' IDs.
    let mut resources = Resources::new(0);
    resources.require("harbormaster-css");
    let action_list_id = resources.unique_id();
    // `buildLog()` renders the boxes of empty logs, hidden, and the link
    // showing them.
    let mut boxes = Vec::new();
    for (mut target_box, target_logs) in loaded {
        target_box.when = target_when(&chrome, &target_box.target, state.now());
        let mut shown = Vec::new();
        let mut empty = Vec::new();
        for (log, is_empty) in target_logs {
            if is_empty {
                let id = resources.unique_id();
                let rendered = log_box(&mut resources, log);
                shown.push(LogBox::Rendered(format!(
                    "<div style=\"display: none\" id=\"{id}\">{rendered}</div>"
                )));
                empty.push(id);
            } else {
                shown.push(LogBox::Pending(log));
            }
        }
        let expand = if empty.is_empty() {
            None
        } else {
            let hide_id = resources.unique_id();
            resources.init_behavior("phabricator-reveal-content");
            let count = empty.len();
            let link = javelin_tag(
                &mut resources,
                "a",
                Attrs::new()
                    .with("href", "#")
                    .with("sigil", "reveal-content")
                    .with(
                        "meta",
                        json!({"showIDs": empty, "hideIDs": [hide_id.clone()]}),
                    ),
                Some("Show all logs."),
            );
            // The English translation doesn't pluralize it.
            Some(format!(
                "<div id=\"{hide_id}\" class=\"harbormaster-empty-logs-are-hidden\">{count} \
                 empty logs are hidden. {link}</div>"
            ))
        };
        target_box.logs = shown;
        boxes.push((target_box, expand));
    }

    // The main column: the warning of older runs, the properties, the
    // history, the targets with their logs and the timeline.
    let mut main = String::new();
    if generation < max_generation {
        main.push_str(&crate::phui::layout::info_view_icon(
            &mut resources,
            "warning",
            None,
            Some(&format!(
                "You are viewing an older run of this build. <a \
                 href=\"/harbormaster/build/{id}/\">View Current Build</a>"
            )),
        ));
    }
    let properties = vec![
        (
            "Buildable",
            handles.link(&mut resources, &build.buildable_phid, false)?,
        ),
        (
            "Build Plan",
            handles.link(&mut resources, &build.plan_phid, false)?,
        ),
    ];
    let mut properties_box = ObjectBox::new();
    properties_box.header_text = Some("Properties".to_owned());
    properties_box.background = Some("phui-box-blue-property".to_owned());
    properties_box.children =
        Box::new(move |resources: &mut Resources| property_list(resources, &properties));
    main.push_str(&properties_box.render(&mut resources));
    if !history.is_empty() {
        let table = Table {
            column_classes: vec!["pri wide"],
            rows: history
                .iter()
                .map(|(run, _)| {
                    vec![Some(format!(
                        "<a href=\"/harbormaster/build/{id}/{run}/\">Run {run}</a>"
                    ))]
                })
                .collect(),
            row_classes: history
                .iter()
                .map(|(_, shown)| shown.then(|| "highlighted".to_owned()))
                .collect(),
            zebra: true,
            ..Table::default()
        };
        let mut history_box = ObjectBox::new();
        history_box.header_text = Some("History".to_owned());
        history_box.background = Some("phui-box-blue-property".to_owned());
        history_box.collapsed = true;
        history_box.children = Box::new(move |resources: &mut Resources| table.render(resources));
        main.push_str(&history_box.render(&mut resources));
    }
    for (mut target, expand) in boxes {
        let logs = std::mem::take(&mut target.logs);
        main.push_str(&target_box(
            &mut resources,
            &chrome,
            &message_handles,
            target,
        )?);
        if let Some(expand) = expand {
            main.push_str(&expand);
        }
        for log in logs {
            match log {
                LogBox::Rendered(html) => main.push_str(&html),
                LogBox::Pending(log) => main.push_str(&log_box(&mut resources, log)),
            }
        }
    }
    main.push_str(&timeline.render(&mut resources, &chrome, &build.phid)?);
    let side = curtain(&mut resources, &action_list_id, &actions);
    let header = Header {
        icon: Some("fa-cubes".to_owned()),
        action_list_id: Some(action_list_id),
        status: Some(status_tag(&status::build(build_state.pending_status()))),
        policy: Some((
            build.phid.as_str().to_owned(),
            view_policy.0.to_owned(),
            view_policy.1.to_owned(),
        )),
        ..Header::new(format!("Build {id}"))
    }
    .render(&mut resources);
    let body = crate::phui::views::two_column(&mut resources, &[], &main, &side, &header);
    let page = Page {
        title: format!("Build {id}"),
        application: &HARBORMASTER,
        crumb_actions: Vec::new(),
        crumbs: crumbs(&[
            (
                &format!("B{buildable_id}"),
                Some(format!("/B{buildable_id}")),
            ),
            (&format!("Build {id}"), None),
        ]),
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

/// A transaction's title, by pieces rendered when PHP renders them, with
/// its icon and color.
pub(crate) struct Title {
    /// The author's hovercard link goes first.
    pub(crate) text: String,
    pub(crate) icon: &'static str,
    pub(crate) color: Option<&'static str>,
    /// Whether the title renders the object's hovercard link after the
    /// author's, and throws it away (`getCreateObjectTitle()`).
    pub(crate) discard_object: bool,
    /// Hovercard links of objects after `text`, each followed by its HTML
    /// (`renderHandleList()`: the separators, then the end of the
    /// sentence), rendered with the timeline's object handles
    /// ([`PhuiTimeline::with_object_handles()`]).
    pub(crate) links: Vec<(Phid, String)>,
}

/// A shown transaction and its title.
pub(crate) struct Shown<'a> {
    transaction: &'a Transaction,
    title: Title,
}

/// `shouldHide()` of what the creation set: empty old values (but of the
/// creation and the policies) and defaults.
pub(crate) fn hidden_creation(transaction: &Transaction) -> bool {
    if !transaction.metadata_flag("core.create") {
        return false;
    }
    if transaction.metadata_flag("core.default") {
        return true;
    }
    if matches!(
        transaction.transaction_type.as_str(),
        "core:create"
            | "core:view-policy"
            | "core:edit-policy"
            | "core:join-policy"
            | "core:interact-policy"
            | "core:space"
    ) {
        return false;
    }
    match &transaction.old_value {
        serde_json::Value::Null => true,
        serde_json::Value::String(text) => text.is_empty(),
        serde_json::Value::Array(items) => items.is_empty(),
        serde_json::Value::Object(map) => map.is_empty(),
        serde_json::Value::Number(number) => number.as_i64() == Some(0),
        serde_json::Value::Bool(_) => false,
    }
}

/// `core:subscribers` as [`crate::herald::rule_page::subscribers_title()`]
/// renders it, its handles linked after the text.
fn subscribers_title(transaction: &Transaction) -> Result<Title, PageError> {
    use crate::herald::rule_page::Piece;
    let (icon, pieces) = crate::herald::rule_page::subscribers_title(transaction)?;
    let unusual = || PageError::Fallback("an unusual subscribers transaction");
    let mut pieces = pieces.into_iter().skip(1);
    let Some(Piece::Html(text)) = pieces.next() else {
        return Err(unusual());
    };
    let mut links = Vec::new();
    while let Some(piece) = pieces.next() {
        let (Piece::Link(phid), Some(Piece::Html(after))) = (piece, pieces.next()) else {
            return Err(unusual());
        };
        links.push((phid, after));
    }
    Ok(Title {
        text,
        icon,
        color: None,
        discard_object: false,
        links,
    })
}

/// The subscribers the titles of `core:subscribers` link to.
fn subscriber_phids(transactions: &[Transaction]) -> Vec<Phid> {
    use crate::herald::rule_page::value_phids;
    transactions
        .iter()
        .filter(|transaction| transaction.transaction_type == "core:subscribers")
        .flat_map(|transaction| {
            let mut phids = value_phids(&transaction.old_value).unwrap_or_default();
            phids.extend(value_phids(&transaction.new_value).unwrap_or_default());
            phids
        })
        .collect()
}

/// The options of a select field: key and name.
type Options = &'static [(&'static str, &'static str)];

/// The fields of `HarbormasterHTTPRequestBuildStepImplementation`
/// (`getFieldSpecifications()`): key, name and the options of a select
/// (`array_fuse()`: named as they are), `None` for text.
const HTTP_FIELDS: [(&str, &str, Option<Options>); 4] = [
    ("uri", "URI", None),
    (
        "method",
        "HTTP Method",
        Some(&[
            ("POST", "POST"),
            ("GET", "GET"),
            ("PUT", "PUT"),
            ("DELETE", "DELETE"),
        ]),
    ),
    ("content_type", "Content-Type header", None),
    ("http_body", "HTTP Body", None),
];

/// The "When Complete" select `HarbormasterBuildStepCoreCustomField` adds
/// after them for implementations which wait for messages
/// (`supportsWaitForMessage()`: the HTTP step), under the "Next Steps"
/// header field.
const WAIT_FIELD: (&str, &str, Options) = (
    "builtin.wait-for-message",
    "When Complete",
    &[
        ("continue", "Continue Build Normally"),
        ("wait", "Wait For Message"),
    ],
);

/// A select field's value as its property shows it
/// (`renderPropertyViewValue()`: `idx($options, $value)`, nothing for an
/// empty value or one which isn't an option).
fn option_name(options: Options, value: &str) -> Option<&'static str> {
    options
        .iter()
        .find(|(key, _)| *key == value)
        .map(|(_, name)| *name)
}

/// `getTitle()` of a build step's transactions
/// (`HarbormasterBuildStepTransaction`, and the custom fields of HTTP
/// steps), after the author's link; `None` for those PHP hides.
pub(super) fn step_title(
    transaction: &Transaction,
    is_http: bool,
) -> Result<Option<Title>, PageError> {
    if hidden_creation(transaction) {
        return Ok(None);
    }
    let edit = |text: String| Title {
        text,
        icon: "fa-pencil",
        color: None,
        discard_object: false,
        links: Vec::new(),
    };
    Ok(Some(match transaction.transaction_type.as_str() {
        "harbormaster:step:create" => Title {
            text: " created this build step.".to_owned(),
            icon: "fa-plus",
            color: Some("green"),
            discard_object: false,
            links: Vec::new(),
        },
        "harbormaster:step:name"
        | "harbormaster:step:depends"
        | "harbormaster:step:description" => edit(" edited this Build Step.".to_owned()),
        "core:customfield" if is_http => {
            let key = transaction
                .metadata
                .get("customfield:key")
                .and_then(serde_json::Value::as_str)
                .and_then(|key| key.strip_prefix("std:harbormaster:core:"))
                .ok_or(PageError::Fallback("a build step field not ported"))?;
            let (name, options) = HTTP_FIELDS
                .iter()
                .map(|&(field, name, options)| (field, name, options))
                .chain(std::iter::once((
                    WAIT_FIELD.0,
                    WAIT_FIELD.1,
                    Some(WAIT_FIELD.2),
                )))
                .find(|(field, _, _)| *field == key)
                .map(|(_, name, options)| (name, options))
                .ok_or(PageError::Fallback("a build step field not ported"))?;
            // A select's values are named by their options
            // (`idx($options, $value, $value)`), others as they are.
            let text = |value: &serde_json::Value| match value {
                serde_json::Value::Null => Ok(String::new()),
                serde_json::Value::String(text) => Ok(options
                    .and_then(|options| option_name(options, text))
                    .map_or_else(|| text.clone(), str::to_owned)),
                _ => Err(PageError::Fallback("an unusual build step field value")),
            };
            let (old, new) = (text(&transaction.old_value)?, text(&transaction.new_value)?);
            let truthy = |value: &str| !value.is_empty() && value != "0";
            edit(if !truthy(&old) {
                format!(" set {} to {}.", escape(name), escape(&new))
            } else if !truthy(&new) {
                format!(" removed {}.", escape(name))
            } else {
                format!(
                    " changed {} from {} to {}.",
                    escape(name),
                    escape(&old),
                    escape(&new)
                )
            })
        }
        _ => return Err(PageError::Fallback("a build step transaction not ported")),
    }))
}

/// `groupDisplayTransactions()`: by author and content source, within
/// two minutes of each other; each group sorted by ID (they all have the
/// same strength).
fn group(shown: Vec<Shown<'_>>) -> Vec<Vec<Shown<'_>>> {
    let mut groups: Vec<Vec<Shown<'_>>> = Vec::new();
    for item in shown {
        let joins = groups.last().is_some_and(|group| {
            group.iter().all(|other| {
                other.transaction.author_phid == item.transaction.author_phid
                    && other.transaction.content_source == item.transaction.content_source
                    && (other.transaction.date_created - item.transaction.date_created).abs() <= 120
            })
        });
        match groups.last_mut() {
            Some(last) if joins => last.push(item),
            _ => groups.push(vec![item]),
        }
    }
    for group in &mut groups {
        group.sort_by_key(|item| item.transaction.id);
    }
    groups
}

/// A Harbormaster object's timeline in the Phabricator style: its
/// transactions the viewer sees, titled, grouped, with their authors'
/// handles and images.
pub(crate) struct PhuiTimeline<'a> {
    groups: Vec<Vec<Shown<'a>>>,
    handles: PageHandles,
    images: std::collections::HashMap<Phid, (String, String)>,
    /// The next page's cursor, when the timeline is longer than a page.
    next_page: Option<i64>,
    /// The handles of the objects the titles link to.
    object_handles: Option<crate::revision_view::Handles>,
}

impl<'a> PhuiTimeline<'a> {
    pub(crate) async fn load<S: WebState>(
        state: &S,
        (scope, viewer): (&Scope, &WebUser),
        transactions: &'a [Transaction],
        title: impl Fn(&Transaction) -> Result<Option<Title>, PageError>,
    ) -> Result<Self, PageError> {
        Self::load_page(state, (scope, viewer), (transactions, None), title).await
    }

    /// [`Self::load()`] of the page the cursor names (the newest without
    /// one), as `/transactions/showolder/` loads it: the cursor must be a
    /// transaction of the object the viewer sees (PHP fails otherwise).
    pub(crate) async fn load_page<S: WebState>(
        state: &S,
        (scope, viewer): (&Scope, &WebUser),
        (transactions, cursor): (
            &'a [Transaction],
            Option<crate::herald::rule_page::TimelineCursor>,
        ),
        title: impl Fn(&Transaction) -> Result<Option<Title>, PageError>,
    ) -> Result<Self, PageError> {
        if state.config().truthy("phabricator.developer-mode") {
            return Err(PageError::Fallback("developer mode's titles"));
        }
        let subjects: Vec<_> = transactions.iter().map(Transaction::subject).collect();
        let visible = phab_app_differential::storage::visible_subjects(
            state.database(),
            state.config(),
            &scope.viewer(),
            &subjects,
            state.now(),
        )
        .await
        .map_err(super::internal)?;
        let visible: Vec<&Transaction> = transactions
            .iter()
            .zip(visible)
            .filter_map(|(transaction, visible)| visible.then_some(transaction))
            .collect();
        if let Some(cursor) = cursor
            && !visible
                .iter()
                .any(|transaction| transaction.id == cursor.id())
        {
            return Err(PageError::Fallback("a cursor outside the timeline"));
        }
        // The page (`executeWithCursorPager()`).
        let (visible, next_page) = crate::herald::rule_page::page_at(visible, cursor);
        let mut shown = Vec::new();
        for transaction in visible {
            if transaction.comment_phid.is_some() {
                return Err(PageError::Fallback("a comment in a Harbormaster timeline"));
            }
            if ["core.silent", "core.mfa", "core.lock-override"]
                .iter()
                .any(|key| transaction.metadata_flag(key))
            {
                return Err(PageError::Fallback(
                    "silent, MFA or lock override transactions",
                ));
            }
            if transaction.author_phid.phid_type() != phab_core::PhidType::USER {
                return Err(PageError::Fallback("a transaction by an application"));
            }
            if timeline::source_name(&transaction.content_source).is_none() {
                return Err(PageError::Fallback("unusual content sources"));
            }
            if let Some(title) = title(transaction)? {
                shown.push(Shown { transaction, title });
            }
        }
        let groups = group(shown);
        let mut authors: Vec<Phid> = groups
            .iter()
            .flatten()
            .map(|item| item.transaction.author_phid.clone())
            .collect();
        authors.sort();
        authors.dedup();
        let handles = PageHandles::load(state, viewer, &authors).await?;
        let mut images = std::collections::HashMap::new();
        let database = state.database();
        for user in phab_auth::user::load_users_by_phid(database, &authors).await? {
            let image = crate::profile_images::uri(database, state.config(), &user)
                .await?
                .ok_or(PageError::Fallback("profile images PHP must cache"))?;
            images.insert(user.phid.clone(), (user.user_name.clone(), image));
        }
        Ok(Self {
            groups,
            handles,
            images,
            next_page,
            object_handles: None,
        })
    }

    /// The handles the titles' links render with.
    pub(crate) fn with_object_handles(mut self, handles: crate::revision_view::Handles) -> Self {
        self.object_handles = Some(handles);
        self
    }

    /// The titles render, then the timeline (`buildEvents()`), which
    /// terminates.
    pub(crate) fn render(
        &self,
        resources: &mut Resources,
        chrome: &Chrome,
        object: &Phid,
    ) -> Result<String, PageError> {
        self.render_terminated(resources, chrome, object, true)
    }

    /// [`Self::render()`], with `setShouldTerminate()` as given.
    pub(crate) fn render_terminated(
        &self,
        resources: &mut Resources,
        chrome: &Chrome,
        object: &Phid,
        terminate: bool,
    ) -> Result<String, PageError> {
        // The link to older transactions: a page with a comment form
        // (which doesn't terminate) quotes into it, which Rust doesn't
        // name.
        let older = match self.next_page {
            Some(_) if !terminate => {
                return Err(PageError::Fallback("a long timeline with a comment form"));
            }
            Some(next) => Some(timeline::older_href(object.as_str(), next, (None, None))),
            None => None,
        };
        let events = self.events(resources, object)?;
        Ok(timeline::render_paged(
            resources,
            chrome,
            (&events, older.as_deref()),
            &json!([]),
            terminate,
        ))
    }

    /// The timeline of a page with a comment form (which doesn't
    /// terminate), whose link to older transactions names the form's
    /// quote target and the object's monogram (`setQuoteTargetID()`,
    /// `setQuoteRef()`).
    #[allow(
        dead_code,
        reason = "the file page, its only user, moved to `PieceTimeline`; kept for Harbormaster's pages with a comment form"
    )]
    pub(crate) fn render_quoted(
        &self,
        resources: &mut Resources,
        chrome: &Chrome,
        object: &Phid,
        quote: (&str, &str),
    ) -> Result<String, PageError> {
        let older = self.next_page.map(|next| {
            timeline::older_href(object.as_str(), next, (Some(quote.0), Some(quote.1)))
        });
        let events = self.events(resources, object)?;
        Ok(timeline::render_paged(
            resources,
            chrome,
            (&events, older.as_deref()),
            &json!([]),
            false,
        ))
    }

    /// The events as `/transactions/showolder/` answers them, with the
    /// link to the next page, which keeps the request's quote target.
    pub(crate) fn render_older(
        &self,
        resources: &mut Resources,
        chrome: &Chrome,
        object: &Phid,
        quote: (Option<&str>, Option<&str>),
    ) -> Result<String, PageError> {
        let older = self
            .next_page
            .map(|next| timeline::older_href(object.as_str(), next, quote));
        let events = self.events(resources, object)?;
        Ok(timeline::render_older(
            resources,
            chrome,
            (&events, older.as_deref()),
        ))
    }

    /// The timeline's events, their titles rendered.
    fn events(
        &self,
        resources: &mut Resources,
        object: &Phid,
    ) -> Result<Vec<timeline::Event>, PageError> {
        let mut events = Vec::new();
        for group in &self.groups {
            let mut titles = Vec::new();
            for item in group {
                let author = self
                    .handles
                    .link(resources, &item.transaction.author_phid, true)?;
                if item.title.discard_object {
                    resources.init_behavior("phui-hovercards");
                    resources
                        .add_metadata(json!({"hovercardSpec": {"objectPHID": object.as_str()}}));
                }
                let mut html = format!("{author}{}", item.title.text);
                for (phid, after) in &item.title.links {
                    let handles = self
                        .object_handles
                        .as_ref()
                        .ok_or(PageError::Fallback("handles Rust can't render"))?;
                    html.push_str(&handles.hovercard(resources, phid, None)?);
                    html.push_str(after);
                }
                titles.push(timeline::Title {
                    html,
                    icon: item.title.icon,
                    color: item.title.color,
                });
            }
            let first = group[0].transaction;
            events.push(timeline::Event {
                anchor: first.id,
                phid: first.phid.as_str().to_owned(),
                date: group
                    .iter()
                    .map(|item| item.transaction.date_created)
                    .min()
                    .unwrap_or_default(),
                source: timeline::source_name(&first.content_source).unwrap_or_default(),
                author: self.images.get(&first.author_phid).cloned(),
                titles,
            });
        }
        Ok(events)
    }
}

/// The events of a build plan's timeline as `/transactions/showolder/`
/// answers them: the page the cursor names, with the link to the next
/// one.
/// Plans which don't load or the viewer can't see (PHP's 404) are PHP's.
pub(crate) async fn plan_older_events<S: WebState>(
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
    viewer
        .require_application(state, super::APPLICATION)
        .await?;
    let scope = Scope::new(state, viewer);
    let request = scope.request();
    let plan = harbormaster::plans_by_phid(&request, std::slice::from_ref(phid))
        .await
        .map_err(method_error)?
        .remove(phid)
        .ok_or(PageError::Fallback("objects which don't load"))?;
    let transactions =
        harbormaster::transactions(state.database(), TransactionTable::Plan, &plan.phid).await?;
    let subscribers =
        crate::revision_view::load_handles(state, viewer, &subscriber_phids(&transactions)).await?;
    let timeline =
        PhuiTimeline::load_page(state, (&scope, viewer), (&transactions, cursor), plan_title)
            .await?
            .with_object_handles(subscribers);
    let chrome = Chrome::load(state, viewer, headers).await?;
    timeline.render_older(resources, &chrome, &plan.phid, quote)
}

/// The events of a build's or a buildable's timeline as
/// `/transactions/showolder/` answers them: the page the cursor names,
/// with the link to the next one. Objects which don't load or the viewer
/// can't see (PHP's 404) are PHP's.
pub(crate) async fn build_older_events<S: WebState>(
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
    viewer
        .require_application(state, super::APPLICATION)
        .await?;
    let scope = Scope::new(state, viewer);
    let request = scope.request();
    let missing = || PageError::Fallback("objects which don't load");
    let (table, title): (_, TitleOf) = if phid.as_str().starts_with("PHID-HMBB-") {
        harbormaster::buildables_by_phid(&request, std::slice::from_ref(phid))
            .await
            .map_err(method_error)?
            .pop()
            .ok_or_else(missing)?;
        (TransactionTable::Buildable, buildable_title)
    } else {
        let build = harbormaster::builds_by_phid(&request, std::slice::from_ref(phid))
            .await
            .map_err(method_error)?
            .pop()
            .ok_or_else(missing)?;
        // `PhabricatorObjectQuery::executeOne()`: the build query's
        // `didFilterPage()` raises the policy exception of a plan the
        // viewer can't see.
        super::plan::hidden_plans_check(state, &request, std::slice::from_ref(&build.plan_phid))
            .await?;
        (TransactionTable::Build, build_title)
    };
    let transactions = harbormaster::transactions(state.database(), table, phid).await?;
    let timeline =
        PhuiTimeline::load_page(state, (&scope, viewer), (&transactions, cursor), title).await?;
    let chrome = Chrome::load(state, viewer, headers).await?;
    timeline.render_older(resources, &chrome, phid, quote)
}

/// The events of a build step's timeline as `/transactions/showolder/`
/// answers them: the page the cursor names, with the link to the next
/// one. Steps which don't load or the viewer can't see (PHP's 404), and
/// steps of implementations the step page leaves to PHP, are PHP's.
pub(crate) async fn step_older_events<S: WebState>(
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
    viewer
        .require_application(state, super::APPLICATION)
        .await?;
    let database = state.database();
    let sql = format!(
        "SELECT id FROM {} WHERE phid = ?",
        database.table("harbormaster", "harbormaster_buildstep")
    );
    let row = phab_db::sqlx::query(&sql)
        .bind(phid.as_str())
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?
        .ok_or(PageError::Fallback("objects which don't load"))?;
    let id = phab_db::rows::int(&row, "id")?;
    let scope = Scope::new(state, viewer);
    let request = scope.request();
    let Lookup::Visible(step) = harbormaster::step(&request, id)
        .await
        .map_err(method_error)?
    else {
        return Err(PageError::Fallback("objects which don't load"));
    };
    harbormaster::implementation_name(&step.class_name).ok_or(PageError::Fallback(
        "build steps of unknown implementations",
    ))?;
    let is_http = step.class_name == "HarbormasterHTTPRequestBuildStepImplementation";
    let transactions =
        harbormaster::transactions(state.database(), TransactionTable::Step, &step.phid).await?;
    let timeline = PhuiTimeline::load_page(
        state,
        (&scope, viewer),
        (&transactions, cursor),
        |transaction| step_title(transaction, is_http),
    )
    .await?;
    let chrome = Chrome::load(state, viewer, headers).await?;
    timeline.render_older(resources, &chrome, &step.phid, quote)
}

/// `GET /harbormaster/step/view/<id>/` in the Phabricator style
/// (`HarbormasterStepViewController`): a build step's type, settings and
/// description, and its timeline.
#[expect(
    clippy::too_many_lines,
    reason = "PHP renders it in one method, whose order the metadata follows"
)]
pub(crate) async fn step_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    id: i64,
    query: Option<&str>,
) -> Result<Response, PageError> {
    check_request(state, viewer, query).await?;
    let scope = Scope::new(state, viewer);
    let request = scope.request();
    let step = match harbormaster::step(&request, id)
        .await
        .map_err(method_error)?
    {
        Lookup::Visible(step) => step,
        Lookup::Missing => return Err(PageError::NotFound),
        // PHP's policy exception of its plan.
        Lookup::Denied => {
            return Err(super::plan::view_rejection(state, &request, (id, true)).await);
        }
    };
    let plan = harbormaster::plans_by_phid(&request, std::slice::from_ref(&step.plan_phid))
        .await
        .map_err(method_error)?
        .remove(&step.plan_phid)
        .ok_or(PageError::NotFound)?;
    let can_edit = harbormaster::can_edit_plans(&request, std::slice::from_ref(&plan))
        .await
        .map_err(method_error)?
        .first()
        .copied()
        .unwrap_or(false);
    let is_http = step.class_name == "HarbormasterHTTPRequestBuildStepImplementation";
    let step_type = harbormaster::implementation_name(&step.class_name).ok_or(
        PageError::Fallback("build steps of unknown implementations"),
    )?;
    // `appendFieldsToPropertyList()`: the settings with a value; the
    // other implementations have no setting.
    let mut fields = Vec::new();
    let setting = |key: &str| match step.details.get(key) {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::String(text)) if text.is_empty() => Ok(None),
        Some(serde_json::Value::String(text)) => Ok(Some(text.as_str())),
        Some(_) => Err(PageError::Fallback(
            "a build step setting which is not text",
        )),
    };
    for &(key, name, options) in HTTP_FIELDS.iter().filter(|_| is_http) {
        let Some(text) = setting(key)? else { continue };
        match options {
            None => fields.push((name, escape(text))),
            Some(options) => {
                if let Some(option) = option_name(options, text) {
                    fields.push((name, escape(option)));
                }
            }
        }
    }
    // The "Next Steps" header shows only before a property it heads.
    let next_steps = match setting(WAIT_FIELD.0)?.filter(|_| is_http) {
        Some(text) => option_name(WAIT_FIELD.2, text),
        None => None,
    };
    let description = if step.description.is_empty() {
        None
    } else {
        Some(
            crate::remarkup::render_phui_views(
                state,
                &scope.viewer(),
                &[step.description.as_str()],
            )
            .await?
            .remove(0),
        )
    };
    let transactions =
        harbormaster::transactions(state.database(), TransactionTable::Step, &step.phid).await?;
    let timeline = PhuiTimeline::load(state, (&scope, viewer), &transactions, |transaction| {
        step_title(transaction, is_http)
    })
    .await?;
    object_curtain::refuse_files_and_flags(state, viewer, &step.phid).await?;
    let chrome = Chrome::load(state, viewer, headers).await?;

    let mut resources = Resources::new(0);
    let action_list_id = resources.unique_id();
    let created = chrome.datetime(step.dates.0);
    let mut properties_box = ObjectBox::new();
    properties_box.header_text = Some("Properties".to_owned());
    properties_box.background = Some("phui-box-blue-property".to_owned());
    properties_box.children = Box::new(move |resources: &mut Resources| {
        let mut properties = vec![
            ("Step Type", escape(step_type)),
            ("Created", escape(&created)),
        ];
        properties.extend(fields);
        let mut list = property_list(resources, &properties);
        if let Some(option) = next_steps {
            // `addSectionHeader()`, then a property part of its own.
            let part = format!(
                "{}{}",
                crate::phui::div("phui-property-list-section-header", "Next Steps"),
                crate::phui::views::property_part(resources, &[(WAIT_FIELD.1, escape(option))]),
            );
            if let Some(at) = list.rfind("</div>") {
                list.insert_str(at, &part);
            }
        }
        if let Some(mut description) = description {
            let icon = Icon::new("fa-align-left bluegrey").render(resources);
            crate::remarkup::number_marks(resources, &mut description);
            let section = format!(
                "{}{}",
                crate::phui::div(
                    "phui-property-list-section-header",
                    &format!(
                        "<span class=\"phui-property-list-section-header-icon\">{icon}\
                         Description</span>"
                    ),
                ),
                crate::phui::div(
                    "phui-property-list-text-content",
                    &crate::phui::div("phabricator-remarkup", &description)
                ),
            );
            if let Some(at) = list.rfind("</div>") {
                list.insert_str(at, &section);
            }
        }
        list
    });
    let mut main = properties_box.render(&mut resources);
    main.push_str(&timeline.render(&mut resources, &chrome, &step.phid)?);
    let actions = [
        Action {
            icon: Some("fa-pencil".to_owned()),
            disabled: !can_edit,
            workflow: !can_edit,
            ..Action::link("Edit Step", format!("/harbormaster/step/edit/{id}/"))
        },
        Action {
            icon: Some("fa-times".to_owned()),
            disabled: !can_edit,
            workflow: true,
            ..Action::link("Delete Step", format!("/harbormaster/step/delete/{id}/"))
        },
    ];
    let side = curtain(&mut resources, &action_list_id, &actions);
    let name = harbormaster::step_name(&step).unwrap_or_default();
    let header = Header {
        icon: Some("fa-chevron-circle-right".to_owned()),
        action_list_id: Some(action_list_id),
        ..Header::new(format!("Build Step {id}: {name}"))
    }
    .render(&mut resources);
    let body = crate::phui::views::two_column(&mut resources, &[], &main, &side, &header);
    let plan_id = plan.id;
    let page = Page {
        title: format!("Step {id}"),
        application: &HARBORMASTER,
        crumb_actions: Vec::new(),
        crumbs: crumbs(&[
            ("Build Plans", Some("/harbormaster/plan/".to_owned())),
            (
                &format!("Plan {plan_id}"),
                Some(format!("/harbormaster/plan/{plan_id}/")),
            ),
            (&format!("Step {id}"), None),
        ]),
        crumbs_border: true,
        nav: None,
        application_menu: PLAN_ENGINE.navigation_for(viewer, None),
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

/// `buildDependsOnList()`, which the controller renders: the steps a step
/// depends on, as a status list under a header.
fn depends_on(resources: &mut Resources, depends: &[Option<String>]) -> String {
    resources.require("harbormaster-css");
    let items: Vec<StatusItem> = depends
        .iter()
        .map(|name| match name {
            Some(name) => StatusItem {
                icon: Some((
                    "fa-check-circle green".to_owned(),
                    Some("Valid Input".to_owned()),
                )),
                target: "Build Step".to_owned(),
                note: Some(format!("<strong>{}</strong>", escape(name))),
                highlighted: false,
            },
            None => StatusItem {
                icon: Some((
                    "fa-exclamation-circle red".to_owned(),
                    Some("Missing Dependency".to_owned()),
                )),
                target: "Build Step".to_owned(),
                note: Some(
                    "<strong>ERROR:</strong> This dependency specifies a build step which \
                     doesn&#039;t exist."
                        .to_owned(),
                ),
                highlighted: false,
            },
        })
        .collect();
    let list = status_list(resources, &items);
    crate::phui::div(
        "harbormaster-artifact-io",
        &format!(
            "{}{list}",
            crate::phui::div("harbormaster-artifact-summary-header", "Depends On")
        ),
    )
}

/// A build of a plan's recent builds (`HarbormasterBuildView`), loaded.
struct RecentBuild {
    id: i64,
    name: String,
    object: String,
    initiator: Option<Phid>,
    date: i64,
    status: Status,
}

/// `getTitle()`, `getIcon()` and `getColor()` of a build's transactions
/// (`HarbormasterBuildMessageTransaction`: the commands the build
/// worker applied).
fn build_title(transaction: &Transaction) -> Result<Option<Title>, PageError> {
    let (verb, icon, color) = match transaction.transaction_type.as_str() {
        "message/restart" => ("restarted", "fa-repeat", None),
        "message/abort" => ("aborted", "fa-exclamation-triangle", Some("red")),
        "message/pause" => ("paused", "fa-pause", Some("red")),
        "message/resume" => ("resumed", "fa-play", None),
        _ => return Err(PageError::Fallback("a build transaction not ported")),
    };
    Ok(Some(Title {
        text: format!(" {verb} this build."),
        icon,
        color,
        discard_object: false,
        links: Vec::new(),
    }))
}

/// `getTitle()`, `getIcon()` and `getColor()` of a buildable's
/// transactions (`HarbormasterBuildableMessageTransaction`: the commands
/// sent to every build of the buildable). Other values have the generic
/// title, PHP's.
fn buildable_title(transaction: &Transaction) -> Result<Option<Title>, PageError> {
    if transaction.transaction_type != "harbormaster:buildable:command" {
        return Err(PageError::Fallback("a buildable transaction not ported"));
    }
    let (verb, icon, color) = match transaction.new_value.as_str() {
        Some("restart") => ("restarted", "fa-backward", None),
        Some("resume") => ("resumed", "fa-play", None),
        Some("pause") => ("paused", "fa-pause", Some("red")),
        Some("abort") => ("aborted", "fa-exclamation-triangle", None),
        _ => return Err(PageError::Fallback("a buildable command not ported")),
    };
    Ok(Some(Title {
        text: format!(" {verb} this buildable."),
        icon,
        color,
        discard_object: false,
        links: Vec::new(),
    }))
}

/// `getTitle()` of a build plan's transactions, after the author's link:
/// its creation (`getCreateObjectTitle()`, which renders the plan's
/// hovercard link and throws it away), what the creation set is hidden,
/// the others are PHP's.
/// A timeline's titles, by kind of object.
type TitleOf = fn(&Transaction) -> Result<Option<Title>, PageError>;

fn plan_title(transaction: &Transaction) -> Result<Option<Title>, PageError> {
    if hidden_creation(transaction) || crate::herald::rule_page::hidden_edge(transaction) {
        return Ok(None);
    }
    match transaction.transaction_type.as_str() {
        // `wip/search-tail-6`: the curtain's subscriptions (mutes are
        // hidden above, as `shouldHide()` hides them).
        "core:subscribers" => subscribers_title(transaction).map(Some),
        "core:create" => Ok(Some(Title {
            text: " created this build plan.".to_owned(),
            icon: "fa-pencil",
            color: None,
            discard_object: true,
            links: Vec::new(),
        })),
        // `HarbormasterBuildPlanNameTransaction`, its values quoted.
        "harbormaster:name" => {
            let value = |value: &serde_json::Value| match value {
                serde_json::Value::Null => Ok(String::new()),
                serde_json::Value::String(text) => Ok(escape(text)),
                _ => Err(PageError::Fallback("an unusual build plan name")),
            };
            Ok(Some(Title {
                text: format!(
                    " renamed this build plan from \"<span class=\"phui-timeline-value\">{}\
                     </span>\" to \"<span class=\"phui-timeline-value\">{}</span>\".",
                    value(&transaction.old_value)?,
                    value(&transaction.new_value)?
                ),
                icon: "fa-pencil",
                color: None,
                discard_object: false,
                links: Vec::new(),
            }))
        }
        // `HarbormasterBuildPlanStatusTransaction`.
        "harbormaster:status" => Ok(Some(Title {
            text: if transaction.new_value.as_str() == Some("disabled") {
                " disabled this build plan.".to_owned()
            } else {
                " enabled this build plan.".to_owned()
            },
            icon: "fa-pencil",
            color: None,
            discard_object: false,
            links: Vec::new(),
        })),
        // `HarbormasterBuildPlanBehaviorTransaction`: the behavior and its
        // options by name when they are known, as they are otherwise.
        "behavior" => behavior_title(transaction),
        // Policies (`PhabricatorApplicationTransaction::getTitle()`);
        // changes from before the creation flags without an old value are
        // hidden.
        kind @ ("core:view-policy" | "core:edit-policy") => policy_title(kind, transaction),
        _ => Err(PageError::Fallback("a build plan transaction not ported")),
    }
}

/// `HarbormasterBuildPlanBehaviorTransaction`: the behavior and its
/// options by name when they are known, as they are otherwise.
fn behavior_title(transaction: &Transaction) -> Result<Option<Title>, PageError> {
    let key = transaction.metadata.get("behavior-key");
    let behavior = key
        .and_then(serde_json::Value::as_str)
        .and_then(behavior_name);
    let option = |value: &serde_json::Value| match value {
        serde_json::Value::Null => Ok(String::new()),
        serde_json::Value::String(text) => Ok(behavior
            .and_then(|(_, options)| {
                options
                    .iter()
                    .find(|(known, _)| known == text)
                    .map(|(_, name)| (*name).to_owned())
            })
            .unwrap_or_else(|| text.clone())),
        _ => Err(PageError::Fallback("an unusual build plan behavior")),
    };
    let name = match (behavior, key) {
        (Some((name, _)), _) => name.to_owned(),
        (None, None | Some(serde_json::Value::Null)) => String::new(),
        (None, Some(serde_json::Value::String(key))) => key.clone(),
        (None, Some(_)) => {
            return Err(PageError::Fallback("an unusual build plan behavior"));
        }
    };
    let value = |text: &str| {
        format!(
            "<span class=\"phui-timeline-value\">{}</span>",
            escape(text)
        )
    };
    Ok(Some(Title {
        text: format!(
            " changed the {} behavior for this plan from {} to {}.",
            value(&name),
            value(&option(&transaction.old_value)?),
            value(&option(&transaction.new_value)?)
        ),
        icon: "fa-pencil",
        color: None,
        discard_object: false,
        links: Vec::new(),
    }))
}

/// The title of a plan's view or edit policy transaction (`kind`).
fn policy_title(kind: &str, transaction: &Transaction) -> Result<Option<Title>, PageError> {
    let is_create = transaction.metadata_flag("core.create");
    if !is_create && transaction.old_value.is_null() {
        return Ok(None);
    }
    let what = if kind == "core:view-policy" {
        "visibility"
    } else {
        "edit policy"
    };
    let name = |value, state| {
        crate::herald::webhook_page::policy_title_name(value, state, &transaction.phid)
    };
    let new = name(&transaction.new_value, "new")?;
    Ok(Some(Title {
        text: if is_create {
            format!(" created this object with {what} \"{new}\".")
        } else {
            let old = name(&transaction.old_value, "old")?;
            format!(" changed the {what} from \"{old}\" to \"{new}\".")
        },
        icon: "fa-lock",
        color: None,
        discard_object: false,
        links: Vec::new(),
    }))
}

/// `HarbormasterBuildPlanBehavior::newPlanBehaviors()`: the name of a
/// behavior and of its options.
fn behavior_name(key: &str) -> Option<(&'static str, &'static [(&'static str, &'static str)])> {
    const DRAFTS: &[(&str, &str)] = &[
        ("always", "Always"),
        ("building", "If Building"),
        ("never", "Never"),
    ];
    Some(match key {
        "hold-drafts" => ("Hold Drafts", DRAFTS),
        "arc-land" => (
            "Warn When Landing",
            &[
                ("always", "Always"),
                ("building", "If Building"),
                ("complete", "If Complete"),
                ("never", "Never"),
            ],
        ),
        "buildable" => ("Affects Buildable", DRAFTS),
        "restartable" => (
            "Restartable",
            &[
                ("always", "Always"),
                ("failed", "If Failed"),
                ("never", "Never"),
            ],
        ),
        "runnable" => (
            "Runnable",
            &[("edit", "If Editable"), ("view", "If Viewable")],
        ),
        _ => return None,
    })
}

/// `GET /harbormaster/plan/<id>/` in the Phabricator style
/// (`HarbormasterPlanViewController`): a build plan's steps, behaviors,
/// the Herald rules running it, its recent builds and its timeline.
#[expect(
    clippy::too_many_lines,
    reason = "PHP renders it in one method, whose order the metadata follows"
)]
pub(crate) async fn plan_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    id: &str,
    query: Option<&str>,
) -> Result<Response, PageError> {
    check_request(state, viewer, query).await?;
    let id = super::build::digits(id).ok_or(PageError::NotFound)?;
    let scope = Scope::new(state, viewer);
    let request = scope.request();
    let plan = match harbormaster::plan(&request, id)
        .await
        .map_err(method_error)?
    {
        Lookup::Visible(plan) => plan,
        Lookup::Missing => return Err(PageError::NotFound),
        Lookup::Denied => {
            return Err(super::plan::view_rejection(state, &request, (id, false)).await);
        }
    };
    // An autoplan's policies: the most open one to view, no one to edit.
    let view_policy = policy_name(&harbormaster::effective_plan_view_policy(&request, &plan))?;
    let can_edit = harbormaster::can_edit_plans(&request, std::slice::from_ref(&plan))
        .await
        .map_err(method_error)?
        .first()
        .copied()
        .unwrap_or(false);
    let steps = harbormaster::steps_of_plan(&request, &plan.phid)
        .await
        .map_err(method_error)?;
    let (steps, deadlocks) = super::plan::step_items(&steps)?;
    let error = if steps.is_empty() {
        Some(
            "This build plan does not have any build steps yet, so it will not do anything \
             when run.",
        )
    } else if deadlocks {
        Some(
            "This build plan will deadlock when executed, due to circular dependencies present \
             in the build plan. Examine the step list and resolve the deadlock.",
        )
    } else {
        None
    };
    let (rules, _) = super::plan::rules(state, viewer, &scope, &plan.phid).await?;
    if !rules.is_empty() {
        return Err(PageError::Fallback("plans run by Herald rules"));
    }
    // `newBuildsView()`: the latest builds the viewer sees.
    let page = harbormaster::builds_of_plan(&request, &plan.phid, 10)
        .await
        .map_err(method_error)?;
    // More than the page: the list's tail button.
    let more_builds = page.next.is_some();
    let buildables = harbormaster::buildables_by_phid(
        &request,
        &page
            .items
            .iter()
            .map(|build| build.buildable_phid.clone())
            .collect::<Vec<_>>(),
    )
    .await
    .map_err(method_error)?;
    let objects: Vec<Phid> = buildables
        .iter()
        .map(|buildable| buildable.object_phid.clone())
        .collect();
    let object_handles = super::load_handles(state, &scope, &objects).await?;
    let mut builds = Vec::new();
    for build in &page.items {
        let buildable = buildables
            .iter()
            .find(|buildable| buildable.phid == build.buildable_phid)
            .ok_or(PageError::Fallback("a visible build without its buildable"))?;
        builds.push(RecentBuild {
            id: build.id,
            name: harbormaster::plan_name(&plan),
            object: super::handle(&object_handles, &buildable.object_phid)
                .name
                .clone(),
            initiator: build
                .initiator_phid
                .as_deref()
                .filter(|phid| phab_core::php::is_truthy_str(phid))
                .map(Phid::new),
            date: build.dates.0,
            status: status::build(&build.status),
        });
    }
    let initiators: Vec<Phid> = builds
        .iter()
        .filter_map(|build| build.initiator.clone())
        .collect();
    let initiator_handles = PageHandles::load(state, viewer, &initiators).await?;
    let transactions =
        harbormaster::transactions(state.database(), TransactionTable::Plan, &plan.phid).await?;
    let subscribers =
        crate::revision_view::load_handles(state, viewer, &subscriber_phids(&transactions)).await?;
    let timeline = PhuiTimeline::load(state, (&scope, viewer), &transactions, plan_title)
        .await?
        .with_object_handles(subscribers);
    let curtain_state = ObjectCurtain::load(state, viewer, &plan.phid, false).await?;
    if !phab_db::edges::load_destination_phids(
        state.database(),
        std::slice::from_ref(&plan.phid),
        &[phab_db::edges::OBJECT_HAS_PROJECT],
        None,
    )
    .await?
    .is_empty()
    {
        return Err(PageError::Fallback("plans with tags"));
    }
    let chrome = Chrome::load(state, viewer, headers).await?;

    // The controller: the curtain's action list, then the step list's
    // dependencies, which render at once.
    let mut resources = Resources::new(0);
    let action_list_id = resources.unique_id();
    let items: Vec<ObjectItem> = steps
        .iter()
        .map(|step| {
            let mut item = ObjectItem {
                object_name: Some(step.label.clone()),
                header: step.name.clone(),
                href: Some(format!("/harbormaster/step/view/{}/", step.id)),
                attributes: vec![Attribute::Html(step.description_html.clone())],
                ..ObjectItem::default()
            };
            if !step.depends.is_empty() {
                let html = depends_on(&mut resources, &step.depends);
                item.children
                    .push(LazyHtml(std::sync::Arc::new(move |_: &mut Resources| {
                        html.clone()
                    })));
            }
            if step.warning {
                item.status_icon = Some(("fa-warning red".to_owned(), String::new()));
            }
            item
        })
        .collect();

    // The main column.
    let mut main = String::new();
    if let Some(error) = error {
        main.push_str(&crate::phui::layout::info_view_icon(
            &mut resources,
            "warning",
            None,
            Some(&escape(error)),
        ));
    }
    let plan_id = plan.id;
    let mut add_step = view_all(
        format!("/harbormaster/step/add/{plan_id}/"),
        "fa-plus",
        "Add Build Step",
    );
    add_step.disabled = !can_edit;
    if !can_edit {
        add_step.view.sigils.push("workflow".to_owned());
    }
    let step_list = ObjectList {
        items,
        flush: true,
        no_data: Some("This build plan does not have any build steps yet.".to_owned()),
        ..ObjectList::default()
    };
    let mut steps_box = ObjectBox::new();
    steps_box.header = Some(Header {
        action_links: vec![add_step],
        ..Header::new("Build Steps")
    });
    steps_box.background = Some("phui-box-blue-property".to_owned());
    steps_box.children = Box::new(move |resources: &mut Resources| step_list.render(resources));
    main.push_str(&steps_box.render(&mut resources));
    // `newOptionsView()`.
    let behaviors: Vec<_> = super::plan::BEHAVIORS
        .iter()
        .map(|(key, name, _)| (*key, *name, super::plan::plan_option(&plan, key)))
        .collect();
    let mut options_box = ObjectBox::new();
    options_box.header = Some(Header::new("Plan Behaviors"));
    options_box.background = Some("phui-box-blue-property".to_owned());
    options_box.collapsed = true;
    options_box.children = Box::new(move |resources: &mut Resources| {
        let mut rows = Vec::new();
        for (key, name, (_, option, icon, description)) in behaviors {
            let icon = Icon::new(icon).render(resources);
            let mut edit = Button {
                text: Some("Edit".to_owned()),
                color: Some("grey"),
                size: Some("small"),
                disabled: !can_edit,
                icon_last: true,
                ..Button::link(format!("/harbormaster/plan/behavior/{plan_id}/{key}/"))
            };
            edit.view.sigils.push("workflow".to_owned());
            rows.push(vec![
                Some(icon),
                Some(escape(name)),
                Some(escape(option)),
                Some(escape(description)),
                Some(edit.render(resources)),
            ]);
        }
        table(
            &["", "Name", "Behavior", "Details", ""],
            vec!["", "pri", "", "wide", ""],
            rows,
            None,
        )
        .render(resources)
    });
    main.push_str(&options_box.render(&mut resources));
    // `newRulesView()`: no rule runs the plan.
    let plan_phid = plan.phid.as_str().to_owned();
    let rule_list = ObjectList {
        no_data: Some("No active Herald rules trigger this build.".to_owned()),
        ..ObjectList::default()
    };
    let mut rules_box = ObjectBox::new();
    rules_box.header = Some(Header {
        action_links: vec![view_all(
            format!("/herald/?affectedPHID={plan_phid}"),
            "fa-list-ul",
            "View All Rules",
        )],
        ..Header::new("Run By Herald Rules")
    });
    rules_box.background = Some("phui-box-blue-property".to_owned());
    rules_box.children = Box::new(move |resources: &mut Resources| rule_list.render(resources));
    main.push_str(&rules_box.render(&mut resources));
    // `newBuildsView()`: the items' dates render as they are built.
    let mut build_items = Vec::new();
    for build in &builds {
        let date = chrome.dual_datetime(&mut resources, build.date);
        let mut item = ObjectItem {
            object_name: Some(format!("Build {}", build.id)),
            header: build.name.clone(),
            href: Some(format!("/harbormaster/build/{}/", build.id)),
            icons: vec![("none".to_owned(), date)],
            attributes: vec![Attribute::Html(escape(&build.object))],
            status_icon: Some((
                format!("{} {}", build.status.icon, build.status.color),
                build.status.name.clone(),
            )),
            ..ObjectItem::default()
        };
        if let Some(initiator) = &build.initiator {
            item.bylines
                .push(initiator_handles.link(&mut resources, initiator, false)?);
        }
        build_items.push(item);
    }
    let builds_uri = format!("/harbormaster/build/?plan={plan_phid}");
    let build_list = ObjectList {
        items: build_items,
        no_data: Some("No recent builds.".to_owned()),
        tail: if more_builds {
            vec![("View All Results".to_owned(), builds_uri.clone())]
        } else {
            Vec::new()
        },
        ..ObjectList::default()
    };
    let mut builds_box = ObjectBox::new();
    builds_box.header = Some(Header {
        action_links: vec![view_all(builds_uri, "fa-list-ul", "View All Builds")],
        ..Header::new("Recent Builds")
    });
    builds_box.background = Some("phui-box-blue-property".to_owned());
    builds_box.children = Box::new(move |resources: &mut Resources| build_list.render(resources));
    main.push_str(&builds_box.render(&mut resources));
    main.push_str(&timeline.render(&mut resources, &chrome, &plan.phid)?);

    // `buildCurtainView()`, the subscription actions (plans aren't
    // flaggable) and the panels: tags, referenced files, subscribers.
    let can_run = (super::plan::can_run_without_edit_capability(&plan) || can_edit)
        && plan.auto_key.is_none();
    let (toggle_name, toggle_icon) = if plan.status == "disabled" {
        ("Enable Plan", "fa-check")
    } else {
        ("Disable Plan", "fa-ban")
    };
    let mut actions = vec![
        Action {
            icon: Some("fa-pencil".to_owned()),
            disabled: !can_edit,
            workflow: !can_edit,
            ..Action::link("Edit Plan", format!("/harbormaster/plan/edit/{plan_id}/"))
        },
        Action {
            icon: Some(toggle_icon.to_owned()),
            disabled: !can_edit,
            workflow: true,
            ..Action::link(
                toggle_name,
                format!("/harbormaster/plan/disable/{plan_id}/"),
            )
        },
        Action {
            icon: Some("fa-play-circle".to_owned()),
            disabled: !can_run,
            workflow: true,
            ..Action::link(
                "Run Plan Manually",
                format!("/harbormaster/plan/run/{plan_id}/"),
            )
        },
    ];
    let mut extension_actions = curtain_state.actions();
    extension_actions.truncate(2);
    actions.extend(extension_actions);
    let side = curtain_state.render(
        &mut resources,
        &action_list_id,
        &actions,
        vec![("Tags".to_owned(), "<em>None</em>".to_owned())],
    );
    let name = harbormaster::plan_name(&plan);
    let header = Header {
        icon: Some("fa-ship".to_owned()),
        action_list_id: Some(action_list_id),
        policy: Some((
            plan.phid.as_str().to_owned(),
            view_policy.0.to_owned(),
            view_policy.1.to_owned(),
        )),
        ..Header::new(name.clone())
    }
    .render(&mut resources);
    let body = crate::phui::views::two_column(&mut resources, &[], &main, &side, &header);
    let page = Page {
        title: name,
        application: &HARBORMASTER,
        crumb_actions: Vec::new(),
        crumbs: crumbs(&[
            ("Build Plans", Some("/harbormaster/plan/".to_owned())),
            (&format!("Plan {plan_id}"), None),
        ]),
        crumbs_border: true,
        nav: None,
        application_menu: PLAN_ENGINE.navigation_for(viewer, None),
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

/// `GET /harbormaster/log/view/<id>/[$<lines>]` in the Phabricator style
/// (`HarbormasterBuildLogViewController`): the log's box, whose lines its
/// behavior loads from `/harbormaster/log/render/<id>/`, first from
/// `/harbormaster/log/render/<id>/$<lines>` when the URI names a line
/// range (`setHighlightedLineRange()`, `getRenderURI()`: the route's
/// `lines`, as they are).
pub(crate) async fn log_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    (id, lines): (i64, Option<&str>),
    query: Option<&str>,
) -> Result<Response, PageError> {
    check_request(state, viewer, query).await?;
    let scope = Scope::new(state, viewer);
    let request = scope.request();
    let log = match harbormaster::log(&request, id)
        .await
        .map_err(method_error)?
    {
        Lookup::Visible(log) => log,
        Lookup::Missing | Lookup::Denied => return Err(PageError::NotFound),
    };
    // Older logs without a line map: PHP's form errors.
    let layout = harbormaster::log_layout(state.database(), log.id).await?;
    if !phab_core::php::is_truthy(&layout.line_map) {
        return Err(PageError::Fallback("logs without a line map"));
    }
    let target = harbormaster::targets_by_phid(&request, std::slice::from_ref(&log.target_phid))
        .await
        .map_err(method_error)?
        .pop()
        .ok_or(PageError::Fallback("a visible log without its target"))?;
    let build = harbormaster::builds_by_phid(&request, &[target.build_phid])
        .await
        .map_err(method_error)?
        .pop()
        .ok_or(PageError::Fallback("a visible target without its build"))?;
    super::plan::hidden_plans_check(state, &request, std::slice::from_ref(&build.plan_phid))
        .await?;
    let build_id = build.id;
    let chrome = Chrome::load(state, viewer, headers).await?;

    let mut resources = Resources::new(0);
    // The view renders with the page, after its own resources.
    Chrome::will_render(&mut resources);
    // `HarbormasterBuildLogView::render()`.
    let can_download = log
        .file_phid
        .as_deref()
        .is_some_and(|phid| !phid.is_empty());
    let mut download = view_all(
        format!("/harbormaster/log/download/{id}/"),
        "fa-download",
        "Download Log",
    );
    download.disabled = !can_download;
    if !can_download {
        download.view.sigils.push("workflow".to_owned());
    }
    resources.init_behavior("phabricator-line-linker");
    let content_id = resources.unique_id();
    resources.require("harbormaster-css");
    resources.init_behavior_with(
        "harbormaster-log",
        json!({
            "contentNodeID": content_id,
            "initialURI": match lines {
                Some(lines) => format!("/harbormaster/log/render/{id}/${lines}"),
                None => format!("/harbormaster/log/render/{id}/"),
            },
            "renderURI": format!("/harbormaster/log/render/{id}/"),
        }),
    );
    let mut log_box = ObjectBox::new();
    log_box.header = Some(Header {
        action_links: vec![download],
        ..Header::new(format!("Build Log {id}"))
    });
    log_box.background = Some("phui-box-blue-property".to_owned());
    log_box.children = Box::new(move |_: &mut Resources| {
        format!("<div id=\"{content_id}\" class=\"harbormaster-log-view-loading\">Loading...</div>")
    });
    let footer = log_box.render(&mut resources);
    let header = Header::new(format!("Build Log {id}")).render(&mut resources);
    let body = crate::phui::views::two_column_footer(&mut resources, &header, &footer);
    let page = Page {
        title: format!("Build Log {id}"),
        application: &HARBORMASTER,
        crumb_actions: Vec::new(),
        crumbs: crumbs(&[
            ("Build Logs", None),
            (
                &format!("Build {build_id}"),
                Some(format!("/harbormaster/build/{build_id}/")),
            ),
            (&format!("Build Log {id}"), None),
        ]),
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
