//! `PhabricatorDashboardPanelRenderingEngine` and the panel types in the
//! Phabricator style: a panel's box, as PHP renders it.
//!
//! PHP renders a panel's content and header as the engine builds the
//! panel (remarkup, dropdown menus, the boxes of a tab panel's tabs), and
//! the box itself when the page renders it: [`PanelEngine::render()`]
//! does the first in PHP's order and returns a [`PanelBox`] whose
//! [`PanelBox::render()`] does the second.
//!
//! Query panels render their placeholders when the engine renders
//! asynchronously, and the results of the active revisions (the home
//! page's panel, `revision_list::Panel`) otherwise.
//!
//! Query panels show their results, with or without a limit, for the
//! engines whose lists Rust draws: revisions and commits (builtin and
//! saved queries), projects, people, repositories, flags, the feed,
//! Harbormaster's buildables, builds and plans, Herald rules and webhooks,
//! notifications, repository identities and portals (builtin queries).
//!
//! Left to PHP (`421`): the results of other query panels and logged-out
//! visitors' panels of most engines, panels nested deeper than
//! PHP allows, tab panels without tabs or whose tabs aren't a list,
//! text panels with remarkup Rust doesn't render like PHP, and query
//! panels of engines Rust doesn't know.

use std::collections::HashMap;

use phab_app_dashboard::storage::{self, Panel};
use phab_core::Phid;
use serde_json::{Value, json};

use super::{HeaderMode, internal};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::phui::page::Chrome;
use crate::phui::views::{Action, Button, Header, Icon, ListItem, ObjectBox, ObjectItem};
use crate::phui::{Attrs, Resources, TagView, phutil_tag};
use crate::state::WebState;
use crate::viewer::WebUser;

/// How deep panels may nest (`detectRenderingCycle()`).
const MAX_DEPTH: usize = 4;

/// What the engine is asked to render (its setters).
pub(super) struct PanelRequest<'p> {
    /// `setPanel()`: the panel, if the viewer can see it.
    pub(super) panel: Option<&'p Panel>,
    /// Whether the panel exists (a missing panel the viewer can't see is
    /// "Restricted", one that doesn't exist "Invalid").
    pub(super) exists: bool,
    /// `setHeaderMode()`, as given (`normal`, `none`, `edit`, or none).
    pub(super) header_mode: Option<String>,
    /// `setContextObject()`'s PHID.
    pub(super) context: Option<Phid>,
    /// `setPanelKey()`.
    pub(super) panel_key: Option<String>,
    /// `setMovable()`.
    pub(super) movable: Option<bool>,
    /// `setParentPanelPHIDs()`.
    pub(super) parents: Vec<Phid>,
    /// `setEditMode()`.
    pub(super) edit_mode: bool,
    /// `setEnableAsyncRendering()`.
    pub(super) async_rendering: bool,
}

impl PanelRequest<'_> {
    fn mode(&self) -> HeaderMode {
        match self.header_mode.as_deref() {
            Some("none") => HeaderMode::None,
            Some("edit") => HeaderMode::Edit,
            _ => HeaderMode::Normal,
        }
    }
}

/// What a panel's box holds.
enum Content<'a> {
    /// HTML rendered as the engine built it.
    Html(String),
    /// `PHUIPropertyListView` with text content (HTML).
    Text(String),
    /// `renderErrorPanel()`'s `PHUIBoxView`: the warning icon, then the
    /// body (HTML).
    Error(String),
    /// Search results, which render with the box.
    Results(Box<dyn FnOnce(&mut Resources) -> String + Send + 'a>),
}

/// `renderPanelDiv()`'s `PHUIObjectBoxView`, which renders when the page
/// renders it.
pub(super) struct PanelBox<'a> {
    id: String,
    header: Option<Header>,
    content: Content<'a>,
    movable: bool,
    /// `{"panelKey": ...}`, for a panel.
    metadata: Option<Value>,
}

impl PanelBox<'_> {
    pub(super) fn render(self, resources: &mut Resources) -> String {
        let mut sigils = vec!["dashboard-panel".to_owned()];
        if self.movable {
            sigils.push("panel-movable".to_owned());
        }
        let content = self.content;
        let mut panel_box = ObjectBox::new();
        panel_box.header = self.header;
        panel_box.classes.push("dashboard-box".to_owned());
        panel_box.view = TagView {
            id: Some(self.id),
            sigils,
            metadata: self.metadata,
            ..TagView::default()
        };
        panel_box.children = Box::new(move |resources: &mut Resources| match content {
            Content::Html(html) => html,
            Content::Results(results) => results(resources),
            Content::Text(html) => {
                resources.require("phui-property-list-view-css");
                crate::phui::div(
                    "phui-property-list-section",
                    &crate::phui::div("phui-property-list-text-content", &html),
                )
            }
            Content::Error(body) => {
                resources.require("phui-box-css");
                TagView {
                    classes: vec!["dashboard-box".to_owned()],
                    ..TagView::default()
                }
                .render_lazy(
                    resources,
                    "div",
                    Attrs::new().with("class", "phui-box ml"),
                    |resources| {
                        let icon = Icon::new("fa-warning red msr").render(resources);
                        Some(format!("{icon}{body}"))
                    },
                )
            }
        });
        panel_box.render(resources)
    }
}

/// A tab of a tab panel (`getPanelConfiguration()`).
struct TabSpec {
    panel_id: Option<i64>,
    name: Option<String>,
}

/// The tabs of a tab panel, from a list (or its JSON): other shapes are
/// PHP's.
fn tab_specs(panel: &Panel) -> Result<Vec<TabSpec>, PageError> {
    let decoded;
    let config = match panel.property("config") {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::String(text)) => {
            decoded = serde_json::from_str::<Value>(text)
                .map_err(|_| PageError::Fallback("an unusual tab panel"))?;
            &decoded
        }
        Some(other) => other,
    };
    let Value::Array(specs) = config else {
        return Err(PageError::Fallback("tab panels whose tabs aren't a list"));
    };
    specs
        .iter()
        .map(|spec| {
            let spec = spec
                .as_object()
                .ok_or(PageError::Fallback("an unusual tab panel"))?;
            let panel_id = match spec.get("panelID") {
                Some(Value::Number(number)) => number.as_i64(),
                Some(Value::String(text)) => text.parse().ok(),
                _ => None,
            };
            let name = match spec.get("name") {
                None | Some(Value::Null) => None,
                Some(Value::String(text)) => Some(text.clone()),
                Some(_) => return Err(PageError::Fallback("an unusual tab name")),
            };
            Ok(TabSpec { panel_id, name })
        })
        .collect()
}

/// A URI with query parameters, as `PhutilURI` builds it: unset ones are
/// left out.
fn uri(path: &str, params: &[(&str, Option<&str>)]) -> String {
    let query: Vec<String> = params
        .iter()
        .filter_map(|(key, value)| {
            let value = (*value)?;
            Some(format!(
                "{key}={}",
                form_urlencoded::byte_serialize(value.as_bytes()).collect::<String>()
            ))
        })
        .collect();
    if query.is_empty() {
        path.to_owned()
    } else {
        format!("{path}?{}", query.join("&"))
    }
}

/// The search engine of a query panel (`getSearchEngine()`): engines Rust
/// knows the URIs of and which panels may use.
fn query_engine(panel: &Panel) -> Result<&'static crate::search_engines::SearchEngine, PageError> {
    let class = panel
        .property("class")
        .and_then(Value::as_str)
        .ok_or(PageError::Fallback("a query panel without its engine"))?;
    crate::search_engines::find(class)
        .filter(|engine| engine.class != "HeraldTranscriptSearchEngine")
        .ok_or(PageError::Fallback("a query panel of an engine not ported"))
}

/// The results of a search engine whose result view is an object list
/// (`setObjectList()`, `setNoDataString()`): the list, with the "View All
/// Results" button of the query's page (`newTailButton()`) when the pager
/// has more.
fn object_list_results<'a>(
    items: Vec<ObjectItem>,
    no_data: &str,
    more: Option<String>,
) -> Box<dyn FnOnce(&mut Resources) -> String + Send + 'a> {
    let list = crate::phui::views::ObjectList {
        items,
        no_data: Some(no_data.to_owned()),
        tail: more
            .map(|href| vec![("View All Results".to_owned(), href)])
            .unwrap_or_default(),
        ..crate::phui::views::ObjectList::default()
    };
    Box::new(move |resources: &mut Resources| list.render(resources))
}

/// The list PHP adds after the results of engines which return no object
/// list, for its "View All Results" button (`newTailButton()`), when the
/// pager has more.
fn more_list(resources: &mut Resources, more: Option<&str>) -> String {
    match more {
        Some(href) => crate::phui::views::ObjectList {
            allow_empty: true,
            tail: vec![("View All Results".to_owned(), href.to_owned())],
            ..crate::phui::views::ObjectList::default()
        }
        .render(resources),
        None => String::new(),
    }
}

/// A query panel's limit, which replaces the pager's page size
/// (`(int)$panel->getProperty('limit')` when the property is truthy):
/// positive integers, as numbers or digits; other values are PHP's.
fn panel_limit(panel: &Panel) -> Result<Option<usize>, PageError> {
    let Some(value) = panel.property("limit") else {
        return Ok(None);
    };
    if !phab_core::php::is_truthy(value) {
        return Ok(None);
    }
    let limit = match value {
        Value::Number(number) => number.as_u64(),
        Value::String(text)
            if text.bytes().all(|byte| byte.is_ascii_digit()) && text.len() < 10 =>
        {
            text.parse().ok()
        }
        _ => None,
    };
    limit
        .filter(|limit| *limit > 0 && *limit < 0xffff)
        .and_then(|limit| usize::try_from(limit).ok())
        .map(Some)
        .ok_or(PageError::Fallback("query panels with unusual limits"))
}

/// A query panel's query key.
fn query_key(panel: &Panel) -> Result<String, PageError> {
    match panel.property("key") {
        // Builtin keys and saved queries' hashes (`digestForIndex()`:
        // letters, digits, `.` and `_`): anything else, and keys of dots
        // only, which "View All Results" would put in a URI, are PHP's.
        Some(Value::String(key))
            if key.bytes().any(|byte| byte != b'.')
                && key.bytes().all(|byte| {
                    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.')
                }) =>
        {
            Ok(key.clone())
        }
        Some(Value::String(_)) => Err(PageError::Fallback("query panels with unusual keys")),
        _ => Err(PageError::Fallback("a query panel without a query")),
    }
}

/// `PhabricatorDashboardPanelRenderingEngine` for a viewer, with the
/// page's chrome when query panels may render their results.
pub(super) struct PanelEngine<'a, S> {
    pub(super) state: &'a S,
    pub(super) viewer: &'a WebUser,
    pub(super) chrome: Option<&'a Chrome>,
}

impl<'a, S: WebState> PanelEngine<'a, S> {
    /// `renderPanel()`.
    pub(super) async fn render(
        &self,
        resources: &mut Resources,
        request: &PanelRequest<'_>,
    ) -> Result<PanelBox<'a>, PageError> {
        let Some(panel) = request.panel else {
            let (title, body) = if request.exists {
                (
                    "Restricted Panel",
                    "You do not have permission to see this panel.",
                )
            } else {
                (
                    "Invalid Panel",
                    "This panel is invalid or does not exist. It may have been deleted.",
                )
            };
            return Self::error_panel(resources, request, title, &escape(body));
        };
        if !matches!(panel.panel_type.as_str(), "text" | "query" | "tabs") {
            let body = format!(
                "This panel has type \"{}\", but that panel type is unknown.",
                panel.panel_type
            );
            return Self::error_panel(resources, request, &panel.name, &escape(&body));
        }
        // `detectRenderingCycle()` throws: PHP shows the exception.
        if request.parents.len() >= MAX_DEPTH || request.parents.contains(&panel.phid) {
            return Err(PageError::Fallback("nested dashboard panels"));
        }
        if request.async_rendering && panel.panel_type == "query" {
            return Self::async_panel(resources, request, panel);
        }
        // `renderNormalPanel()`: the content, then the header.
        if panel.panel_type == "query"
            && let Some(message) = self.query_exception(panel)?
        {
            return Self::error_panel(resources, request, &panel.name, &message);
        }
        let content = match panel.panel_type.as_str() {
            "text" => Content::Text(self.text(resources, panel).await?),
            "tabs" => Content::Html(Box::pin(self.tabs(resources, request, panel)).await?),
            _ => Content::Results(self.query(resources, panel).await?),
        };
        let header = Self::header(resources, request, panel)?;
        Ok(PanelBox {
            id: resources.unique_id(),
            header,
            content,
            movable: request.movable == Some(true),
            metadata: Some(json!({ "panelKey": request.panel_key })),
        })
    }

    /// `renderAsyncPanel()`: the box says "Loading...", and its behavior
    /// asks `/dashboard/panel/render/<id>/` for the panel.
    fn async_panel(
        resources: &mut Resources,
        request: &PanelRequest<'_>,
        panel: &Panel,
    ) -> Result<PanelBox<'a>, PageError> {
        let id = resources.unique_id();
        let parents: Vec<&str> = request.parents.iter().map(Phid::as_str).collect();
        resources.init_behavior_with(
            "dashboard-async-panel",
            json!({
                "panelID": id,
                "parentPanelPHIDs": parents,
                "headerMode": request.header_mode,
                "contextPHID": request.context.as_ref().map(Phid::as_str),
                "panelKey": request.panel_key,
                "movable": request.movable,
                "uri": format!("/dashboard/panel/render/{}/", panel.id),
            }),
        );
        let header = Self::header(resources, request, panel)?;
        Ok(PanelBox {
            id,
            header,
            content: Content::Text("Loading...".to_owned()),
            movable: request.movable == Some(true),
            metadata: Some(json!({ "panelKey": request.panel_key })),
        })
    }

    /// `renderErrorPanel()`: `body` is HTML.
    fn error_panel(
        resources: &mut Resources,
        request: &PanelRequest<'_>,
        title: &str,
        body: &str,
    ) -> Result<PanelBox<'a>, PageError> {
        let header = match request.mode() {
            HeaderMode::None => None,
            HeaderMode::Edit => Some(Self::header_actions(
                resources,
                request,
                request.panel,
                Header::new(title),
            )?),
            HeaderMode::Normal => Some(Header::new(title)),
        };
        Ok(PanelBox {
            id: resources.unique_id(),
            header,
            content: Content::Error(body.to_owned()),
            movable: request.movable == Some(true),
            metadata: request
                .panel
                .map(|_| json!({ "panelKey": request.panel_key })),
        })
    }

    /// The exception `renderPanelContent()` throws, which the panel shows
    /// (`renderPanel()`'s catch, as HTML): a builtin query of logged-in
    /// viewers isn't a builtin query for a logged-out visitor, nor a saved
    /// one.
    fn query_exception(&self, panel: &Panel) -> Result<Option<String>, PageError> {
        if !self.viewer.is_anonymous() {
            return Ok(None);
        }
        let engine = query_engine(panel)?;
        let key = query_key(panel)?;
        if !crate::search_engines::logged_in_only(engine.class, &key) {
            return Ok(None);
        }
        let message = format!(
            "Query \"{key}\" is unknown to application search engine \"{}\"!",
            engine.class
        );
        Ok(Some(format!(
            "<strong>Exception</strong>: {}",
            escape(&message)
        )))
    }

    /// `renderPanelHeader()`.
    fn header(
        resources: &mut Resources,
        request: &PanelRequest<'_>,
        panel: &Panel,
    ) -> Result<Option<Header>, PageError> {
        Ok(match request.mode() {
            HeaderMode::None => None,
            HeaderMode::Edit => {
                let header = Header::new(format!("{} {}", panel.monogram(), panel.name));
                Some(Self::header_actions(
                    resources,
                    request,
                    Some(panel),
                    header,
                )?)
            }
            HeaderMode::Normal => {
                let mut header = Header::new(panel.name.clone());
                if panel.panel_type == "query" {
                    // `adjustPanelHeader()`: "View All".
                    let engine = query_engine(panel)?;
                    let href = format!("{}query/{}/", engine.uri, query_key(panel)?);
                    header.action_links.push(Button {
                        text: Some("View All".to_owned()),
                        icon: Some(Icon::new("fa-search")),
                        color: Some("grey"),
                        ..Button::link(href)
                    });
                }
                Some(header)
            }
        })
    }

    /// `addPanelHeaderActions()`: the "Manage Panel" menu, rendered now.
    fn header_actions(
        resources: &mut Resources,
        request: &PanelRequest<'_>,
        panel: Option<&Panel>,
        mut header: Header,
    ) -> Result<Header, PageError> {
        let context = request
            .context
            .as_ref()
            .map(Phid::as_str)
            .ok_or(PageError::Fallback("panel commands without a context"))?;
        let mut actions = Vec::new();
        if let Some(panel) = panel {
            if panel.panel_type == "query" {
                // `newHeaderEditActions()`.
                let engine = query_engine(panel)?;
                let customize = uri(
                    &format!("{}query/{}/customize/", engine.uri, query_key(panel)?),
                    &[
                        ("search.objectPHID", Some(panel.phid.as_str())),
                        ("search.contextPHID", Some(context)),
                    ],
                );
                actions.push(Action {
                    icon: Some("fa-pencil-square-o".to_owned()),
                    workflow: true,
                    ..Action::link("Customize Query", customize)
                });
                actions.push(Action::divider());
            }
            actions.push(Action {
                icon: Some("fa-pencil".to_owned()),
                ..Action::link(
                    "Edit Panel",
                    uri(
                        &format!("/dashboard/panel/edit/{}/", panel.id),
                        &[("contextPHID", Some(context))],
                    ),
                )
            });
            actions.push(Action {
                icon: Some("fa-window-maximize".to_owned()),
                ..Action::link("View Panel Details", format!("/{}", panel.monogram()))
            });
        }
        actions.push(Action {
            icon: Some("fa-times".to_owned()),
            workflow: true,
            ..Action::link(
                "Remove Panel",
                uri(
                    "/dashboard/adjust/remove/",
                    &[
                        ("contextPHID", Some(context)),
                        ("panelKey", request.panel_key.as_deref()),
                    ],
                ),
            )
        });
        let button = Button {
            text: Some("Manage Panel".to_owned()),
            icon: Some(Icon::new("fa-cog")),
            tag: "a",
            ..Button::default()
        }
        .dropdown_menu(resources, &actions);
        header.action_links.push(button);
        Ok(header)
    }

    /// `PhabricatorDashboardQueryPanelType::renderPanelContent()`: the
    /// results of the engines Rust runs, as each engine renders them.
    #[expect(
        clippy::too_many_lines,
        reason = "one arm per engine, as `renderResultList()` differs per engine"
    )]
    async fn query(
        &self,
        resources: &mut Resources,
        panel: &Panel,
    ) -> Result<Box<dyn FnOnce(&mut Resources) -> String + Send + 'a>, PageError> {
        let engine = query_engine(panel)?;
        let chrome = self
            .chrome
            .ok_or(PageError::Fallback("the results of query panels"))?;
        let (state, viewer) = (self.state, self.viewer);
        // `canViewerUseQueryApplication()`: the query finds nothing for a
        // viewer who can't use its application.
        let application = match engine.class {
            "DifferentialRevisionSearchEngine" => "PhabricatorDifferentialApplication",
            "PhabricatorPeopleSearchEngine" => "PhabricatorPeopleApplication",
            "PhabricatorRepositorySearchEngine"
            | "PhabricatorCommitSearchEngine"
            | "DiffusionRepositoryIdentitySearchEngine" => "PhabricatorDiffusionApplication",
            "PhabricatorProjectSearchEngine" => "PhabricatorProjectApplication",
            "PhabricatorFlagSearchEngine" => "PhabricatorFlagsApplication",
            "PhabricatorFeedSearchEngine" => "PhabricatorFeedApplication",
            "HarbormasterBuildableSearchEngine"
            | "HarbormasterBuildSearchEngine"
            | "HarbormasterBuildPlanSearchEngine" => "PhabricatorHarbormasterApplication",
            "HeraldRuleSearchEngine" | "HeraldWebhookSearchEngine" => {
                "PhabricatorHeraldApplication"
            }
            "PhabricatorNotificationSearchEngine" => "PhabricatorNotificationsApplication",
            "PhabricatorDashboardPortalSearchEngine" => "PhabricatorDashboardApplication",
            _ => return Err(PageError::Fallback("the results of query panels")),
        };
        if !crate::harbormaster::can_use(state, viewer, application).await? {
            return Err(PageError::Fallback(
                "query panels of applications the viewer can't use",
            ));
        }
        let key = query_key(panel)?;
        let limit = panel_limit(panel)?;
        // `getQueryResultsPageURI()`, for "View All Results".
        let more = |has_more: bool| has_more.then(|| format!("{}query/{key}/", engine.uri));
        match engine.class {
            "PhabricatorPeopleSearchEngine" => return self.people_query(panel, chrome).await,
            "PhabricatorRepositorySearchEngine" => {
                return self.repository_query(resources, panel, chrome).await;
            }
            "DifferentialRevisionSearchEngine" => {}
            "PhabricatorProjectSearchEngine" => {
                let (items, has_more) =
                    crate::project_search::panel_results(state, viewer, &key, limit).await?;
                return Ok(object_list_results(
                    items,
                    "No projects found.",
                    more(has_more),
                ));
            }
            // Saved flag queries filter by color and group: only the
            // builtin query, as the other engines.
            "PhabricatorFlagSearchEngine" if key == "all" => {
                let (items, has_more) =
                    crate::flag_search::panel_results(state, viewer, chrome, limit).await?;
                return Ok(object_list_results(
                    items,
                    "No flags found.",
                    more(has_more),
                ));
            }
            "PhabricatorCommitSearchEngine" => {
                let (lists, has_more) = crate::diffusion::commit_list::panel_results(
                    state, viewer, resources, &key, limit,
                )
                .await?;
                let tail = more(has_more);
                return Ok(Box::new(move |resources: &mut Resources| {
                    let mut html: String =
                        lists.iter().map(|list| list.render(resources)).collect();
                    html.push_str(&more_list(resources, tail.as_deref()));
                    html
                }));
            }
            "PhabricatorFeedSearchEngine" => {
                return self.feed_query(resources, chrome, &key, limit).await;
            }
            "HarbormasterBuildableSearchEngine" if key == "all" => {
                let paging = crate::search_page::PageCursor::paging(None, limit.unwrap_or(100));
                let (items, page) =
                    crate::harbormaster::list_pages::buildable_items(state, viewer, &paging)
                        .await?;
                return Ok(object_list_results(
                    items,
                    "No buildables found.",
                    more(page.next.is_some()),
                ));
            }
            "HarbormasterBuildSearchEngine"
                if crate::search_engines::BUILDS.iter().any(|(k, _)| *k == key) =>
            {
                let paging = crate::search_page::PageCursor::paging(None, limit.unwrap_or(100));
                let (items, page) = crate::harbormaster::list_pages::build_items(
                    state,
                    viewer,
                    (chrome, resources),
                    &key,
                    &paging,
                )
                .await?;
                return Ok(object_list_results(
                    items,
                    "No builds found.",
                    more(page.next.is_some()),
                ));
            }
            "HarbormasterBuildPlanSearchEngine" if matches!(key.as_str(), "active" | "all") => {
                let (items, ids) = crate::harbormaster::list_pages::plan_items(
                    state,
                    viewer,
                    &key,
                    (None, limit.unwrap_or(100)),
                )
                .await?;
                return Ok(object_list_results(
                    items,
                    "No build plans found.",
                    more(ids.next.is_some()),
                ));
            }
            "HeraldRuleSearchEngine" => {
                let (items, has_more) =
                    crate::herald::panel_results(state, viewer, resources, &key, limit).await?;
                return Ok(object_list_results(
                    items,
                    "No rules found.",
                    more(has_more),
                ));
            }
            "HeraldWebhookSearchEngine" if matches!(key.as_str(), "active" | "all") => {
                let (items, has_more) = crate::herald::webhook_items(
                    state,
                    viewer,
                    &key,
                    limit.unwrap_or(crate::search_form::PAGE_SIZE),
                )
                .await?;
                return Ok(object_list_results(
                    items,
                    "No webhooks found.",
                    more(has_more),
                ));
            }
            "PhabricatorNotificationSearchEngine" => {
                let (list, has_more) = crate::notification_search::panel_results(
                    state, viewer, resources, &key, limit,
                )
                .await?;
                let tail = more(has_more);
                return Ok(Box::new(move |resources: &mut Resources| {
                    let mut html = crate::notification_search::notification_box(resources, &list);
                    html.push_str(&more_list(resources, tail.as_deref()));
                    html
                }));
            }
            "DiffusionRepositoryIdentitySearchEngine" if key == "all" => {
                let (items, has_more) =
                    crate::diffusion::identity_search::panel_results(state, viewer, limit).await?;
                return Ok(object_list_results(
                    items,
                    "No Identities found.",
                    more(has_more),
                ));
            }
            "PhabricatorDashboardPortalSearchEngine" if key == "all" => {
                let (items, has_more) =
                    super::phabricator::portal_panel_results(state, viewer, limit).await?;
                return Ok(object_list_results(
                    items,
                    "No portals found.",
                    more(has_more),
                ));
            }
            _ => return Err(PageError::Fallback("the results of query panels")),
        }
        let results = crate::revision_list::QueryPanel::load(state, viewer, &key, limit).await?;
        Ok(results.render_results(resources, chrome))
    }

    /// The results of a query panel of `PhabricatorPeopleSearchEngine`: a
    /// builtin query's users, as its list shows them, a page of the
    /// panel's limit.
    async fn people_query(
        &self,
        panel: &Panel,
        chrome: &'a Chrome,
    ) -> Result<Box<dyn FnOnce(&mut Resources) -> String + Send + 'a>, PageError> {
        let key = query_key(panel)?;
        let key = crate::people_search::engine(self.viewer.user.is_admin)
            .builtin(Some(&key))
            .ok_or(PageError::Fallback("the results of saved queries"))?
            .0;
        let limit = panel_limit(panel)?;
        // A logged-out visitor who can't browse the user directory
        // (`people.browse`, "users" unless configured): the query is
        // restricted to their own PHID, which they don't have (none).
        if self.viewer.is_anonymous() {
            let can_browse = crate::favorites::has_application_capability(
                self.state,
                &self.viewer.user.viewer(),
                "PhabricatorPeopleApplication",
                ("people.browse", phab_policy::POLICY_USER),
            )
            .await?;
            if !can_browse {
                return Ok(object_list_results(Vec::new(), "No accounts found.", None));
            }
            return Err(PageError::Fallback("logged out"));
        }
        let (items, has_more) =
            crate::people_search::items(self.state, self.viewer, chrome, key, limit).await?;
        Ok(object_list_results(
            items,
            "No accounts found.",
            has_more.then(|| format!("/people/query/{key}/")),
        ))
    }

    /// The results of a query panel of `PhabricatorRepositorySearchEngine`:
    /// the repositories of the `active` or `all` query, as the list shows
    /// them, a page of the panel's limit.
    async fn repository_query(
        &self,
        resources: &mut Resources,
        panel: &Panel,
        chrome: &'a Chrome,
    ) -> Result<Box<dyn FnOnce(&mut Resources) -> String + Send + 'a>, PageError> {
        let key = query_key(panel)?;
        if !matches!(key.as_str(), "active" | "all") {
            return Err(PageError::Fallback("the results of saved queries"));
        }
        let limit = panel_limit(panel)?.unwrap_or(100);
        let (items, ids) = crate::diffusion::list::panel_items(
            self.state,
            self.viewer,
            resources,
            chrome,
            (limit, None),
            key == "all",
        )
        .await?;
        Ok(object_list_results(
            items,
            "No repositories found for this query.",
            ids.next
                .is_some()
                .then(|| format!("/diffusion/query/{key}/")),
        ))
    }

    /// The results of a query panel of `PhabricatorFeedSearchEngine`: the
    /// stories of the builtin query `key` (the viewer's projects' for
    /// "Tags", every story when they have none), the first page of the
    /// panel's limit, in the feed's frame, as the home page shows them.
    async fn feed_query(
        &self,
        resources: &mut Resources,
        chrome: &'a Chrome,
        key: &str,
        limit: Option<usize>,
    ) -> Result<Box<dyn FnOnce(&mut Resources) -> String + Send + 'a>, PageError> {
        let references = match key {
            "all" => Vec::new(),
            "projects" => crate::feed::viewer_projects(self.state, self.viewer).await?,
            _ => return Err(PageError::Fallback("the results of saved queries")),
        };
        let mut feed = crate::feed_builder::load(
            self.state,
            self.viewer,
            crate::feed_builder::Query {
                keys: None,
                references: (!references.is_empty()).then_some(&references[..]),
                after: None,
                before: None,
                limit: limit.unwrap_or(100),
                pager: true,
            },
        )
        .await?;
        feed.render_markup(resources);
        let feed_box = feed.build_view(resources, chrome, "No Stories.")?;
        let frame = crate::phui::div("phabricator-feed-frame", &feed_box.render(resources));
        let tail = feed.has_more.then(|| format!("/feed/query/{key}/"));
        Ok(Box::new(move |resources: &mut Resources| {
            let mut html = frame;
            html.push_str(&more_list(resources, tail.as_deref()));
            html
        }))
    }

    /// `PhabricatorDashboardTextPanelType::renderPanelContent()`: the
    /// remarkup, with the panel as the markup engine's context object.
    async fn text(&self, resources: &mut Resources, panel: &Panel) -> Result<String, PageError> {
        let text = match panel.property("text") {
            None | Some(Value::Null) => "",
            Some(Value::String(text)) => text.as_str(),
            Some(_) => return Err(PageError::Fallback("an unusual text panel")),
        };
        // Mentioned users who can't see the panel are marked as such.
        if !matches!(panel.view_policy.as_str(), "users" | "public") && text.contains('@') {
            return Err(PageError::Fallback("mentions in a panel not everyone sees"));
        }
        let mut output =
            crate::remarkup::render_phui_oneoff(self.state, &self.viewer.user.viewer(), text)
                .await?;
        crate::remarkup::number_all_marks(
            resources,
            std::slice::from_mut(&mut output),
            Some(&panel.phid),
        );
        // `PhabricatorMarkupOneOff::didMarkupText()`.
        resources.require("phabricator-remarkup-css");
        Ok(crate::phui::div("phabricator-remarkup", &output))
    }

    /// `PhabricatorDashboardTabsPanelType::renderPanelContent()`: the
    /// navbar of the tabs and their panels, each rendered now.
    #[expect(
        clippy::too_many_lines,
        reason = "PHP renders the tabs in one method, whose order the metadata follows"
    )]
    async fn tabs(
        &self,
        resources: &mut Resources,
        request: &PanelRequest<'_>,
        panel: &Panel,
    ) -> Result<String, PageError> {
        let is_edit = request.edit_mode;
        let tabs = tab_specs(panel)?;
        if tabs.is_empty() {
            return Err(PageError::Fallback("tab panels without tabs"));
        }
        let context = request
            .context
            .clone()
            .unwrap_or_else(|| panel.phid.clone());
        let context_phid = context.as_str();
        let state = self.state;
        let as_viewer = self.viewer.user.viewer();
        let ids: Vec<i64> = tabs.iter().filter_map(|tab| tab.panel_id).collect();
        let loaded = storage::load_panels_by_ids(state.database(), &ids).await?;
        let subpanels: HashMap<i64, Panel> = storage::visible(
            state.database(),
            state.config(),
            &as_viewer,
            loaded,
            state.now(),
        )
        .await
        .map_err(internal)?
        .into_iter()
        .map(|subpanel| (subpanel.id, subpanel))
        .collect();
        let mut editable: HashMap<i64, bool> = HashMap::new();
        if is_edit {
            for subpanel in subpanels.values() {
                let can_edit = storage::can_edit(
                    state.database(),
                    state.config(),
                    &as_viewer,
                    subpanel,
                    state.now(),
                )
                .await
                .map_err(internal)?;
                editable.insert(subpanel.id, can_edit);
            }
        }

        let id = panel.id;
        let tab_uri = |action: &str, params: &[(&str, Option<&str>)]| {
            uri(&format!("/dashboard/panel/tabs/{id}/{action}/"), params)
        };
        let mut items = Vec::new();
        for (index, tab) in tabs.iter().enumerate() {
            let subpanel = tab.panel_id.and_then(|panel_id| subpanels.get(&panel_id));
            let name = match (&tab.name, subpanel) {
                (Some(name), _) if !name.is_empty() => name.clone(),
                (_, Some(subpanel)) if !subpanel.name.is_empty() => subpanel.name.clone(),
                _ => "Unnamed Tab".to_owned(),
            };
            let mut item = ListItem {
                selected: index == 0,
                ..ListItem::link(name, "#")
            };
            item.view.sigils.push("dashboard-tab-panel-tab".to_owned());
            item.view.metadata = Some(json!({ "panelKey": index }));
            if is_edit {
                let target = index.to_string();
                let prev = index.checked_sub(1).map(|prev| prev.to_string());
                let next = (index + 1 < tabs.len()).then(|| (index + 1).to_string());
                let panel_id = tab
                    .panel_id
                    .ok_or(PageError::Fallback("a tab without its panel"))?;
                let can_edit = subpanel.is_some_and(|subpanel| editable[&subpanel.id]);
                let move_uri = |after: Option<&str>, direction: &str| {
                    tab_uri(
                        "move",
                        &[
                            ("target", Some(&target)),
                            ("after", after),
                            ("move", Some(direction)),
                            ("contextPHID", Some(context_phid)),
                        ],
                    )
                };
                let actions = vec![
                    Action {
                        icon: Some("fa-pencil".to_owned()),
                        workflow: true,
                        ..Action::link(
                            "Rename Tab",
                            tab_uri(
                                "rename",
                                &[
                                    ("contextPHID", Some(context_phid)),
                                    ("target", Some(&target)),
                                ],
                            ),
                        )
                    },
                    Action {
                        icon: Some("fa-chevron-left".to_owned()),
                        workflow: true,
                        disabled: prev.is_none() || !can_edit,
                        ..Action::link("Move Tab Left", move_uri(prev.as_deref(), "prev"))
                    },
                    Action {
                        icon: Some("fa-chevron-right".to_owned()),
                        workflow: true,
                        disabled: next.is_none() || !can_edit,
                        ..Action::link("Move Tab Right", move_uri(next.as_deref(), "next"))
                    },
                    Action {
                        icon: Some("fa-times".to_owned()),
                        workflow: true,
                        ..Action::link(
                            "Remove Tab",
                            tab_uri(
                                "remove",
                                &[
                                    ("contextPHID", Some(context_phid)),
                                    ("target", Some(&target)),
                                ],
                            ),
                        )
                    },
                    Action::divider(),
                    Action {
                        icon: Some("fa-pencil".to_owned()),
                        workflow: true,
                        disabled: !can_edit,
                        ..Action::link("Edit Panel", format!("/dashboard/panel/edit/{panel_id}/"))
                    },
                    Action {
                        name: "View Panel Details".to_owned(),
                        href: subpanel.map(|subpanel| format!("/{}", subpanel.monogram())),
                        icon: Some("fa-window-maximize".to_owned()),
                        disabled: subpanel.is_none(),
                        ..Action::default()
                    },
                ];
                item.action_icon = Some(("fa-caret-down", "#".to_owned()));
                item.dropdown = Some(actions);
            }
            items.push(item);
        }
        if is_edit {
            let last = (tabs.len() - 1).to_string();
            // `if ($last_idx)`: the first key is falsy.
            let after = (tabs.len() > 1).then_some(last.as_str());
            let mut actions = vec![Action {
                icon: Some("fa-window-maximize".to_owned()),
                workflow: true,
                ..Action::link(
                    "Add Existing Panel",
                    tab_uri(
                        "add",
                        &[("contextPHID", Some(context_phid)), ("after", after)],
                    ),
                )
            }];
            // `setDropdownMenu()` renders the menu at once.
            let mut item = ListItem::link("Add Tab...", "#");
            resources.init_behavior("phui-dropdown-menu");
            item.view.sigils.push("phui-dropdown-menu".to_owned());
            item.view.metadata = Some(crate::phui::views::dropdown_metadata_keeping_ids(
                resources,
                &mut actions,
            ));
            item.dropdown = Some(actions);
            items.push(item);
        }

        let mut parents = request.parents.clone();
        parents.push(panel.phid.clone());
        let mut contents = String::new();
        let mut panel_list = Vec::new();
        for (index, tab) in tabs.iter().enumerate() {
            let subpanel = tab.panel_id.and_then(|panel_id| subpanels.get(&panel_id));
            let rendered = match subpanel {
                Some(subpanel) => {
                    let subrequest = PanelRequest {
                        panel: Some(subpanel),
                        exists: true,
                        header_mode: Some("none".to_owned()),
                        context: Some(context.clone()),
                        panel_key: None,
                        movable: None,
                        parents: parents.clone(),
                        edit_mode: false,
                        async_rendering: true,
                    };
                    Some(Box::pin(self.render(resources, &subrequest)).await?)
                }
                None => None,
            };
            let content_id = resources.unique_id();
            let rendered = match rendered {
                Some(panel_box) => panel_box.render(resources),
                None => escape("(Invalid Panel)"),
            };
            contents.push_str(&phutil_tag(
                "div",
                &Attrs::new()
                    .with("id", content_id.clone())
                    .with("style", (index != 0).then_some("display: none")),
                Some(&rendered),
            ));
            panel_list.push(json!({
                "panelKey": index.to_string(),
                "panelContentID": content_id,
            }));
        }
        resources.init_behavior("dashboard-tab-panel");
        Ok(crate::phui::javelin_tag_lazy(
            resources,
            "div",
            Attrs::new()
                .with("sigil", "dashboard-tab-panel-container")
                .with("meta", json!({ "panels": panel_list })),
            |resources| {
                let list = crate::phui::views::list_view(
                    resources,
                    &items,
                    &TagView::default(),
                    Some("phui-list-navbar phui-list-navbar-horizontal"),
                );
                Some(format!("{list}{contents}"))
            },
        ))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn panel(config: &Value) -> Panel {
        Panel {
            id: 3,
            phid: Phid::new("PHID-DSHP-tabs"),
            name: "Tabs".to_owned(),
            panel_type: "tabs".to_owned(),
            view_policy: "users".to_owned(),
            edit_policy: "users".to_owned(),
            is_archived: false,
            properties: json!({ "config": config }).as_object().unwrap().clone(),
        }
    }

    #[test]
    fn tabs_are_a_list() {
        let tabs = tab_specs(&panel(
            &json!([{"panelID": 1, "name": null}, {"panelID": "2", "name": "B"}]),
        ))
        .unwrap();
        assert_eq!(tabs[0].panel_id, Some(1));
        assert_eq!(tabs[0].name, None);
        assert_eq!(tabs[1].panel_id, Some(2));
        assert_eq!(tabs[1].name.as_deref(), Some("B"));
        assert!(tab_specs(&panel(&json!({"a": {"panelID": 1}}))).is_err());
        assert!(tab_specs(&panel(&Value::Null)).unwrap().is_empty());
    }

    #[test]
    fn uris_leave_unset_parameters_out() {
        assert_eq!(
            uri("/x/", &[("a", Some("1")), ("b", None), ("c", Some("P D"))]),
            "/x/?a=1&c=P+D"
        );
        assert_eq!(uri("/x/", &[("b", None)]), "/x/");
    }
}
