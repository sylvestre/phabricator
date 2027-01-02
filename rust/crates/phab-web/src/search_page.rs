//! `PhabricatorApplicationSearchController` in the Phabricator style: the
//! page of a builtin query, as `processSearchRequest()` renders it (the
//! hidden "Edit Query" form, the "Use Results" menu, the side navigation
//! of the engine's queries and the crumbs), around the results an
//! engine's list renders.
//!
//! Left to PHP (`421`): any query string (PHP saves a query from it, or
//! pages), viewers who saved, reordered or pinned queries of the engine
//! (whose navigation differs), and what the page's chrome can't draw
//! ([`crate::phui::page::Chrome`]).

use axum::http::HeaderMap;
use axum::response::Response;
use phab_db::DbError;

use crate::error::PageError;
use crate::phui::form::Control;
use crate::phui::page::{self, Application, Chrome, Page, SideNav};
use crate::phui::views::{
    Action, Button, Crumb, CrumbAction, Header, Icon, ListItem, ObjectBox, Render, ShowHide,
};
use crate::phui::{Resources, form};
use crate::state::WebState;
use crate::viewer::WebUser;

/// A search engine, as its pages show it: the engines of an application
/// are constants, those of an object (a diff's changesets) are built for
/// it.
#[derive(Debug)]
pub(crate) struct Engine<'a> {
    /// The engine's class.
    pub(crate) class: &'static str,
    /// `getQueryBaseURI()`'s application URI: `/differential/`.
    pub(crate) base: &'a str,
    /// The controller's application URI (`getApplicationURI()`), which
    /// the application's crumb and "Edit Query" link to: the engine's
    /// base, but for engines of a part of an application (Herald's
    /// transcripts).
    pub(crate) application_uri: &'static str,
    /// The crumbs the controller adds after the application's
    /// (`buildApplicationCrumbs()`): names and links.
    pub(crate) parent_crumbs: &'a [(&'a str, &'a str)],
    pub(crate) application: &'static Application,
    /// `getBuiltinQueryNames()`, for a logged-in viewer who isn't an
    /// administrator: key and name.
    pub(crate) builtins: &'static [(&'static str, &'static str)],
    /// `canExport()`.
    pub(crate) can_export: bool,
    /// `canUseInPanelContext()`: whether "Add to Dashboard" is offered.
    pub(crate) can_use_in_panel: bool,
    /// Whether the application's controller builds the crumb actions in
    /// `buildApplicationCrumbs()`, which `PHUIApplicationMenuView` lists
    /// under "Create" in the mobile menu.
    pub(crate) menu_crumb_actions: bool,
    /// The navigation groups the application adds after the engine's
    /// (`buildSideNavView()`): a label and its links.
    pub(crate) more_navigation:
        &'static [(&'static str, &'static [(&'static str, &'static str)])],
    /// The first crumb of a controller which builds its own instead of the
    /// application's (`buildApplicationCrumbs()`): name, link and icon.
    pub(crate) application_crumb: Option<(&'static str, &'static str, &'static str)>,
}

/// The search engines whose list pages Rust draws for logged-out visitors
/// of a public install, with the builtin queries PHP lists only for
/// logged-in viewers (`getBuiltinQueryNames()` checks `isLoggedIn()`).
/// Other engines' pages are PHP's for them.
pub(crate) const LOGGED_OUT_ENGINES: &[(&str, &[&str])] = &[
    ("PhabricatorFeedSearchEngine", &["projects"]),
    ("PhabricatorFileSearchEngine", &["authored"]),
    ("HeraldRuleSearchEngine", &["authored"]),
    ("PhabricatorProjectSearchEngine", &["joined", "watching"]),
    ("PhabricatorRepositorySearchEngine", &[]),
    (
        "PhabricatorCommitSearchEngine",
        &["active", "authored", "audited"],
    ),
    (
        "DifferentialRevisionSearchEngine",
        &[
            "active",
            "action-with-needs-changes",
            "action-not-accepted",
            "authored",
        ],
    ),
    ("HarbormasterBuildableSearchEngine", &[]),
    // "My Builds" is listed for visitors too, with a null initiator.
    ("HarbormasterBuildSearchEngine", &[]),
    ("DifferentialChangesetSearchEngine", &[]),
    ("HarbormasterBuildPlanSearchEngine", &[]),
    ("PhabricatorDashboardSearchEngine", &["authored"]),
    ("PhabricatorDashboardPanelSearchEngine", &["authored"]),
    ("PhabricatorDashboardPortalSearchEngine", &[]),
    ("PhabricatorAppSearchEngine", &[]),
    ("PhabricatorConduitSearchEngine", &[]),
    ("PhabricatorFlagSearchEngine", &[]),
    ("PhabricatorEditEngineSearchEngine", &[]),
    ("PhabricatorEditEngineConfigurationSearchEngine", &[]),
    ("PhabricatorSpacesNamespaceSearchEngine", &[]),
    ("PhabricatorWorkerBulkJobSearchEngine", &["authored"]),
    ("HeraldWebhookSearchEngine", &[]),
    // `wip/search-tail-6`: the global search's "Saved Queries" page.
    ("PhabricatorSearchApplicationSearchEngine", &[]),
    // `wip/search-tail-7`: the transaction logs' advanced search and
    // "Saved Queries" page.
    ("PhabricatorFeedTransactionSearchEngine", &[]),
];

/// The search engines whose list controllers only call
/// `processSearchRequest()`, which answers 404 for a query key that is
/// neither a builtin nor a saved query: Rust answers it too.
const UNKNOWN_KEYS_NOT_FOUND: &[&str] = &[
    "HarbormasterBuildableSearchEngine",
    "HarbormasterBuildSearchEngine",
    "HarbormasterBuildPlanSearchEngine",
];

impl Engine<'_> {
    /// The builtin queries PHP hides from logged-out visitors, or `None`
    /// when Rust doesn't draw the engine's pages for them.
    pub(crate) fn logged_in_builtins(&self) -> Option<&'static [&'static str]> {
        LOGGED_OUT_ENGINES
            .iter()
            .find(|(class, _)| *class == self.class)
            .map(|(_, keys)| *keys)
    }

    /// A logged-out visitor's request for a builtin query PHP lists only
    /// for logged-in viewers: `processSearchRequest()` looks the key up
    /// among saved queries (`PhabricatorSavedQueryQuery`), PHP's 404 when
    /// none has it (after the application's checks). `Ok(())` for other
    /// requests; a saved query with the key, or a query string, is PHP's.
    pub(crate) async fn check_hidden_builtin<S: WebState>(
        &self,
        state: &S,
        viewer: &WebUser,
        key: Option<&str>,
        query: Option<&str>,
    ) -> Result<(), PageError> {
        let Some(key) = key.filter(|key| {
            viewer.is_anonymous()
                && self
                    .logged_in_builtins()
                    .is_some_and(|hidden| hidden.contains(key))
        }) else {
            return Ok(());
        };
        if query.is_some_and(|query| !query.is_empty()) {
            return Err(PageError::Fallback("logged out"));
        }
        viewer
            .require_application(state, self.application.class)
            .await?;
        match crate::search_form::SavedQuery::load_any(state, self.class, key).await {
            Err(PageError::NotFound) => Err(PageError::NotFound),
            Err(PageError::Internal(error)) => Err(PageError::Internal(error)),
            _ => Err(PageError::Fallback("logged out")),
        }
    }

    /// The builtin queries of the viewer: [`Self::builtins`], without
    /// those PHP lists only for logged-in viewers.
    pub(crate) fn builtins_of(&self, logged_out: bool) -> Vec<(&'static str, &'static str)> {
        let hidden = if logged_out {
            self.logged_in_builtins().unwrap_or_default()
        } else {
            &[]
        };
        self.builtins
            .iter()
            .filter(|(key, _)| !hidden.contains(key))
            .copied()
            .collect()
    }

    /// The builtin query `key`, or the default (the first) one.
    pub(crate) fn builtin(&self, key: Option<&str>) -> Option<(&'static str, &'static str)> {
        match key {
            None => self.builtins.first().copied(),
            Some(key) => self
                .builtins
                .iter()
                .find(|(builtin, _)| *builtin == key)
                .copied(),
        }
    }

    /// The side navigation (`addNavigationItems()`) of a viewer who saved
    /// and reordered no query of the engine, with `selected` selected.
    pub(crate) fn navigation(&self, selected: Option<&str>) -> Vec<ListItem> {
        let builtins: Vec<(String, String)> = self
            .builtins
            .iter()
            .map(|(key, name)| ((*key).to_owned(), (*name).to_owned()))
            .collect();
        self.navigation_of(&builtins, selected, false)
    }

    /// [`Self::navigation()`] of a viewer who may be logged out.
    pub(crate) fn navigation_for(&self, viewer: &WebUser, selected: Option<&str>) -> Vec<ListItem> {
        if viewer.is_anonymous() {
            self.viewer_navigation(&[], selected, true)
        } else {
            self.navigation(selected)
        }
    }

    /// The side navigation of a search page's [`Frame`]: a logged-out
    /// visitor's lists the builtin queries PHP gives them, without "Edit
    /// Queries..." (`addNavigationItems()`).
    pub(crate) fn frame_navigation(&self, frame: &Frame, selected: Option<&str>) -> Vec<ListItem> {
        self.viewer_navigation(&frame.named, selected, frame.logged_out)
    }

    /// The side navigation of a viewer with these named queries
    /// ([`load_named_queries()`], of any engine), who may be logged out.
    pub(crate) fn viewer_navigation(
        &self,
        named: &[NamedQuery],
        selected: Option<&str>,
        logged_out: bool,
    ) -> Vec<ListItem> {
        let queries = enabled_queries(self.class, &self.builtins_of(logged_out), named);
        self.navigation_of(&queries, selected, logged_out)
    }

    /// `loadEnabledNamedQueries()`: the viewer's and the global named
    /// queries of the engine, builtins renamed as the engine names them
    /// (or dropped when it has no such builtin), in their order
    /// (`getNamedQuerySortVector()`: the viewer's own first, then by
    /// sequence and ID), then the builtins no row names; builtins
    /// disabled by a row are left out. Keys and names.
    pub(crate) fn enabled_queries(&self, named: &[NamedQuery]) -> Vec<(String, String)> {
        enabled_queries(self.class, self.builtins, named)
    }

    /// [`Self::navigation()`] listing `queries` (keys and names).
    fn navigation_of(
        &self,
        queries: &[(String, String)],
        selected: Option<&str>,
        logged_out: bool,
    ) -> Vec<ListItem> {
        let mut items = vec![ListItem::label("Queries")];
        for (key, name) in queries {
            let mut item = ListItem::link(name.clone(), format!("{}query/{key}/", self.base));
            if selected == Some(key.as_str()) {
                item.view.classes.push("phui-list-item-selected".to_owned());
            }
            items.push(item);
        }
        if !logged_out {
            items.push(ListItem::link(
                "Edit Queries...",
                format!("{}query/edit/", self.base),
            ));
        }
        items.push(ListItem::label("Search"));
        items.push(ListItem::link(
            "Advanced Search",
            format!("{}query/advanced/", self.base),
        ));
        for (label, links) in self.more_navigation {
            items.push(ListItem::label(*label));
            for (name, href) in *links {
                items.push(ListItem::link(*name, *href));
            }
        }
        items
    }

    /// The side navigation of a saved query's page, with "Advanced
    /// Search" selected (`selectFilter('query/<key>', 'query/advanced')`).
    pub(crate) fn navigation_advanced(&self, frame: &Frame) -> Vec<ListItem> {
        let mut items = self.frame_navigation(frame, None);
        let advanced = format!("{}query/advanced/", self.base);
        for item in &mut items {
            if item.href.as_deref() == Some(advanced.as_str()) {
                item.view.classes.push("phui-list-item-selected".to_owned());
            }
        }
        items
    }

    /// Whether the viewer, or everyone, pinned a query of the engine.
    pub(crate) async fn has_pinned_queries<S: WebState>(
        &self,
        state: &S,
        viewer: &WebUser,
    ) -> Result<bool, PageError> {
        let database = state.database();
        let sql = format!(
            "SELECT 1 FROM {} WHERE engineClassName = ? AND scopePHID IN (?, 'scope.global') \
             LIMIT 1",
            database.table("search", "search_namedqueryconfig")
        );
        Ok(phab_db::sqlx::query(&sql)
            .bind(self.class)
            .bind(viewer.user.phid.as_str())
            .fetch_optional(database.pool())
            .await
            .map_err(DbError::from)?
            .is_some())
    }

    /// `getDefaultQueryKey()` of a logged-in viewer: the first query the
    /// viewer, then everyone, pinned (`search_namedqueryconfig`, by
    /// `getStrengthSortVector()`: personal first, then by ID) which is
    /// one of the enabled queries, or else the first enabled query.
    pub(crate) async fn default_key<S: WebState>(
        &self,
        state: &S,
        viewer: &WebUser,
        named: &[NamedQuery],
    ) -> Result<Option<String>, PageError> {
        let enabled = enabled_queries(self.class, &self.builtins_of(false), named);
        let database = state.database();
        let sql = format!(
            "SELECT id, scopePHID, properties FROM {} WHERE engineClassName = ? \
             AND scopePHID IN (?, 'scope.global')",
            database.table("search", "search_namedqueryconfig")
        );
        let rows = phab_db::sqlx::query(&sql)
            .bind(self.class)
            .bind(viewer.user.phid.as_str())
            .fetch_all(database.pool())
            .await
            .map_err(DbError::from)?;
        let mut configs = Vec::new();
        for row in &rows {
            use phab_db::rows;
            let id = rows::int(row, "id")?;
            let is_global = rows::text(row, "scopePHID")? == "scope.global";
            let properties: serde_json::Value =
                serde_json::from_str(&rows::text(row, "properties")?)
                    .map_err(|_| PageError::Fallback("unusual pinned queries"))?;
            // `getConfigProperty()` of a dictionary; a key which isn't a
            // string is an array key PHP casts (or a warning).
            let pinned = match properties {
                serde_json::Value::Object(map) => match map.get("pinned") {
                    None | Some(serde_json::Value::Null) => None,
                    Some(serde_json::Value::String(key))
                        if !key.is_empty() && !key.bytes().all(|byte| byte.is_ascii_digit()) =>
                    {
                        Some(key.clone())
                    }
                    Some(_) => return Err(PageError::Fallback("unusual pinned queries")),
                },
                serde_json::Value::Array(items) if items.is_empty() => None,
                _ => return Err(PageError::Fallback("unusual pinned queries")),
            };
            configs.push(((is_global, id), pinned));
        }
        configs.sort_by_key(|(order, _)| *order);
        for (_, pinned) in configs {
            if let Some(pinned) = pinned
                && enabled.iter().any(|(key, _)| *key == pinned)
            {
                return Ok(Some(pinned));
            }
        }
        Ok(enabled.into_iter().next().map(|(key, _)| key))
    }

    /// The default query of the engine's page (`key` is `None`, the
    /// request without query data) when it is a query the viewer saved
    /// and named, which the engine shows as that saved query's page
    /// (see [`Self::check_saved()`]); `None` for a builtin default query,
    /// which [`Self::check()`] gives, and for logged-out visitors.
    pub(crate) async fn saved_default<S: WebState>(
        &self,
        state: &S,
        viewer: &WebUser,
        key: Option<&str>,
    ) -> Result<Option<String>, PageError> {
        if key.is_some() || viewer.is_anonymous() {
            return Ok(None);
        }
        viewer
            .require_application(state, self.application.class)
            .await?;
        let named = load_named_queries(state, viewer).await?;
        let default = self.default_key(state, viewer, &named).await?;
        Ok(default.filter(|key| self.builtin(Some(key)).is_none()))
    }

    /// The checks of a page of the engine which isn't a builtin query
    /// (`query/advanced/`, or `query/<saved>/` of a saved query): the
    /// viewer may use the application. A query they named
    /// (`loadEnabledNamedQueries()` holds it) gives its name, which titles
    /// its page (`processSearchRequest()`'s `$named_query`).
    pub(crate) async fn check_saved<S: WebState>(
        &self,
        state: &S,
        viewer: &WebUser,
        saved: Option<&str>,
    ) -> Result<Option<String>, PageError> {
        viewer
            .require_application(state, self.application.class)
            .await?;
        let Some(saved) = saved else {
            return Ok(None);
        };
        let named = load_named_queries(state, viewer).await?;
        Ok(self
            .enabled_queries(&named)
            .into_iter()
            .find(|(key, _)| key == saved)
            .map(|(_, name)| name))
    }

    /// The builtin query of a request for `key` (`None` for the
    /// application's page, the default query): its key and name, or a
    /// fallback for what PHP answers.
    pub(crate) async fn check<S: WebState>(
        &self,
        state: &S,
        viewer: &WebUser,
        key: Option<&str>,
        query: Option<&str>,
    ) -> Result<(&'static str, &'static str), PageError> {
        if let Some(reason) = page::unsupported_request(query) {
            return Err(PageError::Fallback(reason));
        }
        if query.is_some_and(|query| !query.is_empty()) {
            return Err(PageError::Fallback("a search query"));
        }
        viewer
            .require_application(state, self.application.class)
            .await?;
        self.check_hidden_builtin(state, viewer, key, query).await?;
        let builtin = if viewer.is_anonymous() {
            if self.logged_in_builtins().is_none() {
                return Err(PageError::Fallback("logged out"));
            }
            let builtins = self.builtins_of(true);
            match key {
                None => builtins.first().copied(),
                Some(key) => builtins
                    .iter()
                    .find(|(builtin, _)| *builtin == key)
                    .copied(),
            }
        } else {
            self.builtin(key)
        };
        let Some(builtin) = builtin else {
            // `processSearchRequest()` loads a key which isn't a builtin
            // among the saved queries: PHP's 404 when none has it ("advanced"
            // is the advanced search form), for the engines checked.
            if let Some(key) =
                key.filter(|key| *key != "advanced" && UNKNOWN_KEYS_NOT_FOUND.contains(&self.class))
            {
                crate::search_form::SavedQuery::load_any(state, self.class, key).await?;
            }
            return Err(PageError::Fallback("a saved search query"));
        };
        let named = load_named_queries(state, viewer).await?;
        let builtin = if viewer.is_anonymous() {
            // A pinned query is the default one; named queries only change
            // the navigation, which [`Frame`] loads.
            if self.has_pinned_queries(state, viewer).await? {
                return Err(PageError::Fallback("saved search queries"));
            }
            // The default query (`getDefaultQueryKey()`, without a pinned
            // one) is the first enabled query, which may not be the
            // builtin.
            if key.is_none()
                && enabled_queries(self.class, &self.builtins_of(true), &named)
                    .first()
                    .is_none_or(|(first, _)| first != builtin.0)
            {
                return Err(PageError::Fallback("a saved default query"));
            }
            builtin
        } else if key.is_none() {
            // `getDefaultQueryKey()`: a pinned query, or the first enabled
            // one; a query the viewer saved is the engine's to show
            // ([`Self::saved_default()`]).
            let default = self.default_key(state, viewer, &named).await?;
            default
                .and_then(|default| self.builtin(Some(&default)))
                .ok_or(PageError::Fallback("a saved default query"))?
        } else {
            builtin
        };
        // A builtin a named query disabled, or a query of the viewer with
        // the builtin's key: PHP's title and form follow
        // `loadEnabledNamedQueries()`, which doesn't name the builtin.
        if named.iter().any(|row| {
            row.engine == self.class && row.key == builtin.0 && (!row.is_builtin || row.is_disabled)
        }) {
            return Err(PageError::Fallback("saved search queries"));
        }
        Ok(builtin)
    }
}

/// An edit engine's "Create" crumb, as `addActionToCrumbs()` adds it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CreateForm {
    /// The engine's `ENGINECONST`.
    pub(crate) engine: &'static str,
    /// The application whose capability creates the objects, and the
    /// capability with its default policy.
    pub(crate) application: &'static str,
    pub(crate) capability: (&'static str, &'static str),
    /// `getObjectCreateShortText()`, the builtin form's name.
    pub(crate) name: &'static str,
    /// The engine's edit URI (`/diffusion/edit/`).
    pub(crate) edit_uri: &'static str,
}

impl CreateForm {
    /// The crumb action: the builtin form's for viewers who can create
    /// objects, the disabled `nocreate/` link for the others. Configured
    /// forms (renamed, disabled, more than one) go to PHP.
    pub(crate) async fn crumb_action<S: WebState>(
        &self,
        state: &S,
        viewer: &WebUser,
    ) -> Result<CrumbAction, PageError> {
        let can_create = crate::favorites::has_application_capability(
            state,
            &viewer.user.viewer(),
            self.application,
            self.capability,
        )
        .await?;
        if !can_create {
            return Ok(CrumbAction {
                name: self.name.to_owned(),
                href: format!("{}nocreate/", self.edit_uri),
                icon: Some("fa-plus-square".to_owned()),
                workflow: true,
                // PHP leaves it enabled for logged-out visitors, who may
                // create objects once logged in.
                disabled: !viewer.is_anonymous(),
            });
        }
        let database = state.database();
        let sql = format!(
            "SELECT id FROM {} WHERE engineKey = ? LIMIT 1",
            database.table("search", "search_editengineconfiguration")
        );
        if phab_db::sqlx::query(&sql)
            .bind(self.engine)
            .fetch_optional(database.pool())
            .await
            .map_err(DbError::from)?
            .is_some()
        {
            return Err(PageError::Fallback("configured create forms"));
        }
        Ok(CrumbAction {
            name: self.name.to_owned(),
            href: format!("{}form/default/", self.edit_uri),
            icon: Some("fa-plus".to_owned()),
            workflow: false,
            disabled: false,
        })
    }
}

/// The page of a builtin query: what the engine renders of it.
pub(crate) struct Query<'a> {
    pub(crate) key: &'static str,
    pub(crate) title: &'static str,
    /// The fields of `buildSearchForm()`, filled for the query.
    pub(crate) controls: Vec<Control>,
    /// The crumb actions of `buildApplicationCrumbs()`.
    pub(crate) crumb_actions: Vec<CrumbAction>,
    /// The actions of the result list (`PhabricatorApplicationSearchResultView::addAction()`),
    /// before "Use Results".
    pub(crate) result_actions: Vec<Button>,
    /// The results, which render in the box after its header.
    pub(crate) results: Render<'a>,
    /// Whether the results are a table (`setTable()`), which collapses
    /// the box.
    pub(crate) table: bool,
    /// The application menu of a controller which builds its own
    /// (`buildApplicationMenu()`), instead of the engine's navigation.
    pub(crate) application_menu: Option<Vec<ListItem>>,
    /// The links of the cursor pager, when it shows.
    pub(crate) pager: Option<Pager>,
    /// Whether the results are the engine's new user view
    /// (`renderNewUserView()`), which replaces the result list and its
    /// actions.
    pub(crate) new_user: bool,
}

/// `AphrontCursorPagerView`: the links to the first, previous and next
/// pages it shows.
#[derive(Debug, Clone, Default)]
pub(crate) struct Pager {
    pub(crate) first: Option<String>,
    pub(crate) prev: Option<String>,
    pub(crate) next: Option<String>,
}

/// The cursor `AphrontCursorPagerView::readFromRequest()` reads from a
/// builtin query's URI (`?after=<id>` or `?before=<id>`, which PHP's
/// search controller passes to the query without saving one).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PageCursor {
    After(u64),
    Before(u64),
}

impl PageCursor {
    /// The cursor of a query string holding only one, as digits PHP's
    /// query casts back to the same ID. Other parameters (PHP builds and
    /// saves a query from them), both cursors and `0` are PHP's.
    #[cfg(test)]
    pub(crate) fn parse(query: Option<&str>) -> Result<Option<Self>, PageError> {
        Self::parse_digits(query, 18)
    }

    /// [`Self::parse()`] on the page of the query `key` (`path`), and the
    /// URI the pager's links alter (`AphrontCursorPagerView`'s request
    /// URI without `after` and `before`). The page of a named query
    /// ignores other parameters (only the default page builds and saves a
    /// query from them): plain ones are kept in the links, those which
    /// change the page (`nux`, `overheated`, `AphrontRequest`'s own) are
    /// PHP's.
    pub(crate) fn parse_on(
        path: &str,
        key: Option<&str>,
        query: Option<&str>,
    ) -> Result<(Option<Self>, String), PageError> {
        Self::parse_on_digits(path, key, query, 18)
    }

    /// [`Self::parse_on()`] of a query whose cursors are chronological
    /// keys (`%s`, not cast: up to 20 digits, as an unsigned 64-bit key).
    pub(crate) fn parse_key_on(
        path: &str,
        key: Option<&str>,
        query: Option<&str>,
    ) -> Result<(Option<Self>, String), PageError> {
        Self::parse_on_digits(path, key, query, 20)
    }

    fn parse_on_digits(
        path: &str,
        key: Option<&str>,
        query: Option<&str>,
        digits: usize,
    ) -> Result<(Option<Self>, String), PageError> {
        if key.is_none() {
            return Ok((Self::parse_digits(query, digits)?, path.to_owned()));
        }
        if let Some(reason) = page::unsupported_request(query) {
            return Err(PageError::Fallback(reason));
        }
        let plain = |text: &str| {
            text.bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
        };
        let mut cursors = Vec::new();
        let mut others = Vec::new();
        for pair in query
            .unwrap_or_default()
            .split('&')
            .filter(|pair| !pair.is_empty())
        {
            // `PhutilURI` writes a parameter without `=` back with one.
            let Some((name, value)) = pair.split_once('=') else {
                return Err(PageError::Fallback("a search query"));
            };
            if matches!(name, "after" | "before") {
                cursors.push(pair);
            } else if name.is_empty()
                || name.starts_with("__")
                || matches!(name, "nux" | "overheated")
                || !plain(name)
                || !plain(value)
            {
                return Err(PageError::Fallback("a search query"));
            } else {
                others.push(pair);
            }
        }
        let cursor = Self::parse_digits(Some(&cursors.join("&")), digits)?;
        let base = if others.is_empty() {
            path.to_owned()
        } else {
            format!("{path}?{}", others.join("&"))
        };
        Ok((cursor, base))
    }

    fn parse_digits(query: Option<&str>, digits: usize) -> Result<Option<Self>, PageError> {
        if let Some(reason) = page::unsupported_request(query) {
            return Err(PageError::Fallback(reason));
        }
        let pairs: Vec<(String, String)> =
            form_urlencoded::parse(query.unwrap_or_default().as_bytes())
                .map(|(key, value)| (key.into_owned(), value.into_owned()))
                .collect();
        let [(key, value)] = pairs.as_slice() else {
            return if pairs.is_empty() {
                Ok(None)
            } else {
                Err(PageError::Fallback("a search query"))
            };
        };
        if !matches!(key.as_str(), "after" | "before") {
            return Err(PageError::Fallback("a search query"));
        }
        if value.is_empty()
            || value.starts_with('0')
            || value.len() > digits
            || !value.bytes().all(|byte| byte.is_ascii_digit())
        {
            return Err(PageError::Fallback("an unusual cursor"));
        }
        let id = value
            .parse()
            .map_err(|_| PageError::Fallback("an unusual cursor"))?;
        match key.as_str() {
            "after" => Ok(Some(Self::After(id))),
            "before" => Ok(Some(Self::Before(id))),
            _ => Err(PageError::Fallback("a search query")),
        }
    }

    /// The pager of a query's results (`$pager->setAfterID()`, or
    /// `setBeforeID()`), as `phab_conduit::pager` reads it, `size` at a
    /// time.
    pub(crate) fn paging(cursor: Option<Self>, size: usize) -> phab_conduit::pager::Paging {
        let text = |id: u64| {
            Some(phab_conduit::pager::Cursor {
                text: id.to_string(),
                truthy: true,
            })
        };
        phab_conduit::pager::Paging {
            size: phab_conduit::pager::PageSize {
                shown: size.into(),
                value: size,
            },
            after: match cursor {
                Some(Self::After(id)) => text(id),
                _ => None,
            },
            before: match cursor {
                Some(Self::Before(id)) => text(id),
                _ => None,
            },
        }
    }
}

impl PageCursor {
    /// Adds the cursor to the parameters of a search method's call
    /// (`after` or `before`).
    pub(crate) fn insert_param(
        cursor: Option<Self>,
        params: &mut serde_json::Map<String, serde_json::Value>,
    ) {
        match cursor {
            Some(Self::After(id)) => params.insert("after".to_owned(), id.to_string().into()),
            Some(Self::Before(id)) => params.insert("before".to_owned(), id.to_string().into()),
            None => None,
        };
    }
}

impl Pager {
    /// [`Self::from_cursor()`] with the cursors a search method answered
    /// (`cursor.after` names the next page, `cursor.before` the previous
    /// one, as `buildConduitResponse()` reads them from the same pager).
    pub(crate) fn from_conduit(
        path: &str,
        cursor: Option<PageCursor>,
        result: &serde_json::Value,
    ) -> Option<Self> {
        let id = |key: &str| {
            result
                .pointer(&format!("/cursor/{key}"))
                .and_then(|value| match value {
                    serde_json::Value::String(text) => Some(text.clone()),
                    serde_json::Value::Number(number) => Some(number.to_string()),
                    _ => None,
                })
        };
        Self::from_cursor(path, cursor, id("after"), id("before"))
    }

    /// `AphrontCursorPagerView`'s links on the page of `path` read from
    /// `cursor`, once `executeWithCursorPager()` named the IDs of the next
    /// and previous pages; `None` when `willShowPagingControls()` is false.
    pub(crate) fn from_cursor(
        path: &str,
        cursor: Option<PageCursor>,
        next: Option<String>,
        previous: Option<String>,
    ) -> Option<Self> {
        // getFirstPageURI(): after a cursor, or before one with more
        // results (whose previous page the query then names).
        let first = match cursor {
            Some(PageCursor::After(_)) => true,
            Some(PageCursor::Before(_)) => previous.is_some(),
            None => false,
        };
        // `alter()`: the cursor follows the request's other parameters.
        let separator = if path.contains('?') { '&' } else { '?' };
        let pager = Self {
            first: first.then(|| path.to_owned()),
            prev: previous.map(|id| format!("{path}{separator}before={id}")),
            next: next.map(|id| format!("{path}{separator}after={id}")),
        };
        (pager.first.is_some() || pager.prev.is_some() || pager.next.is_some()).then_some(pager)
    }

    /// [`Self::from_cursor()`] with the page a query sliced, whose items
    /// have IDs.
    pub(crate) fn from_paged<T>(
        path: &str,
        cursor: Option<PageCursor>,
        page: &phab_conduit::pager::Paged<T>,
        id: impl Fn(&T) -> i64,
    ) -> Option<Self> {
        Self::from_cursor(
            path,
            cursor,
            page.next.as_ref().map(|item| id(item).to_string()),
            page.previous.as_ref().map(|item| id(item).to_string()),
        )
    }
}

impl PageCursor {
    /// The ID the cursor names.
    pub(crate) fn id(self) -> u64 {
        match self {
            Self::After(id) | Self::Before(id) => id,
        }
    }
}

/// `executeWithCursorPager()` over the whole result list of a query
/// (`rows`, in the query's order, which pages by the cursor object's
/// paging values: the rows after or before it in that order), `size` at a
/// time, cut as `AphrontCursorPagerView` cuts it. PHP takes any object
/// its query loads by ID as a cursor; one which isn't in the list is left
/// to PHP.
pub(crate) fn page_list<T: Clone>(
    rows: &[T],
    id: impl Fn(&T) -> i64,
    cursor: Option<PageCursor>,
    size: usize,
) -> Result<phab_conduit::pager::Paged<T>, PageError> {
    let position = |cursor: PageCursor| {
        let wanted = i64::try_from(cursor.id()).ok();
        rows.iter()
            .position(|row| Some(id(row)) == wanted)
            .ok_or(PageError::Fallback("a cursor outside the list"))
    };
    let found: Vec<T> = match cursor {
        None => rows.iter().take(size + 1).cloned().collect(),
        Some(after @ PageCursor::After(_)) => {
            let at = position(after)?;
            rows.iter().skip(at + 1).take(size + 1).cloned().collect()
        }
        Some(before @ PageCursor::Before(_)) => {
            let at = position(before)?;
            rows[at.saturating_sub(size + 1)..at].to_vec()
        }
    };
    Ok(PageCursor::paging(cursor, size).pager().slice(found))
}

/// `loadEnabledNamedQueries()` of the engine `class`, whose builtin
/// queries are `builtins`: see [`Engine::enabled_queries()`].
pub(crate) fn enabled_queries(
    class: &str,
    builtins: &[(&'static str, &'static str)],
    named: &[NamedQuery],
) -> Vec<(String, String)> {
    all_queries(class, builtins, named)
        .into_iter()
        .filter(|query| !(query.is_builtin && query.is_disabled))
        .map(|query| (query.key, query.name))
        .collect()
}

/// A query of `loadAllNamedQueries()`: a row of `search_namedquery`, or a
/// builtin query no row names (without ID).
#[derive(Debug, Clone)]
pub(crate) struct ListedQuery {
    pub(crate) id: Option<i64>,
    pub(crate) key: String,
    pub(crate) name: String,
    pub(crate) is_builtin: bool,
    pub(crate) is_disabled: bool,
    /// `isGlobal()`: a builtin, or a row of the global scope.
    pub(crate) is_global: bool,
}

/// `loadAllNamedQueries()` of the engine `class`: the viewer's and the
/// global rows, builtins renamed as the engine names them (or dropped
/// when it has no such builtin), in their order
/// (`getNamedQuerySortVector()`: the viewer's own first, then by sequence
/// and ID), then the builtins no row names.
pub(crate) fn all_queries(
    class: &str,
    builtins: &[(&'static str, &'static str)],
    named: &[NamedQuery],
) -> Vec<ListedQuery> {
    let mut builtins: Vec<(&str, &str)> = builtins.to_vec();
    let mut kept: Vec<(&NamedQuery, String)> = Vec::new();
    for row in named.iter().filter(|row| row.engine == class) {
        let builtin = builtins.iter().position(|(key, _)| *key == row.key);
        if row.is_builtin {
            if let Some(index) = builtin {
                kept.push((row, builtins[index].1.to_owned()));
            }
        } else {
            kept.push((row, row.name.clone()));
        }
        if let Some(index) = builtin {
            builtins.remove(index);
        }
    }
    kept.sort_by_key(|(row, _)| (row.is_global(), row.sequence, row.id));
    kept.into_iter()
        .map(|(row, name)| ListedQuery {
            id: Some(row.id),
            key: row.key.clone(),
            name,
            is_builtin: row.is_builtin,
            is_disabled: row.is_disabled,
            is_global: row.is_global(),
        })
        .chain(builtins.into_iter().map(|(key, name)| ListedQuery {
            id: None,
            key: key.to_owned(),
            name: name.to_owned(),
            is_builtin: true,
            is_disabled: false,
            is_global: true,
        }))
        .collect()
}

/// A row of `search_namedquery` the viewer sees
/// (`PhabricatorNamedQueryQuery` of their PHID and the global scope: the
/// rows' automatic capabilities let them see both).
#[derive(Debug, Clone)]
pub(crate) struct NamedQuery {
    pub(crate) id: i64,
    pub(crate) engine: String,
    pub(crate) key: String,
    pub(crate) name: String,
    pub(crate) user_phid: String,
    pub(crate) is_builtin: bool,
    pub(crate) is_disabled: bool,
    pub(crate) sequence: i64,
}

impl NamedQuery {
    /// `isGlobal()`.
    fn is_global(&self) -> bool {
        self.is_builtin || self.user_phid == "scope.global"
    }
}

/// The named queries of the viewer and the global ones, of every engine.
pub(crate) async fn load_named_queries<S: WebState>(
    state: &S,
    viewer: &WebUser,
) -> Result<Vec<NamedQuery>, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT id, engineClassName, queryKey, queryName, userPHID, isBuiltin, isDisabled, \
         sequence FROM {} WHERE userPHID IN (?, 'scope.global') ORDER BY id DESC",
        database.table("search", "search_namedquery")
    );
    let rows = phab_db::sqlx::query(&sql)
        .bind(viewer.user.phid.as_str())
        .fetch_all(database.pool())
        .await
        .map_err(DbError::from)?;
    let mut named = Vec::new();
    for row in &rows {
        use phab_db::rows;
        named.push(NamedQuery {
            id: rows::int(row, "id")?,
            engine: rows::text(row, "engineClassName")?,
            key: rows::text(row, "queryKey")?,
            name: rows::text(row, "queryName")?,
            user_phid: rows::text(row, "userPHID")?,
            is_builtin: rows::flag(row, "isBuiltin")?,
            is_disabled: rows::flag(row, "isDisabled")?,
            sequence: rows::int(row, "sequence")?,
        });
    }
    // `mpull()` by key keeps one row of a key the viewer and the global
    // scope both have: PHP's.
    let mut keys = std::collections::HashSet::new();
    if !named
        .iter()
        .all(|row| keys.insert((row.engine.as_str(), row.key.as_str())))
    {
        return Err(PageError::Fallback("named queries sharing a key"));
    }
    Ok(named)
}

/// The chrome of a search page, whether it offers to add the results to a
/// dashboard, and the viewer's named queries, which its navigation lists.
pub(crate) struct Frame {
    pub(crate) chrome: Chrome,
    can_use_dashboards: bool,
    pub(crate) named: Vec<NamedQuery>,
    /// A logged-out visitor of a public install.
    pub(crate) logged_out: bool,
}

impl Frame {
    pub(crate) async fn load<S: WebState>(
        state: &S,
        viewer: &WebUser,
        headers: &HeaderMap,
    ) -> Result<Self, PageError> {
        Ok(Self {
            chrome: Chrome::load(state, viewer, headers).await?,
            can_use_dashboards: crate::harbormaster::can_use(
                state,
                viewer,
                "PhabricatorDashboardApplication",
            )
            .await?,
            named: load_named_queries(state, viewer).await?,
            logged_out: viewer.is_anonymous(),
        })
    }
}

/// What differs on the page of a saved query (`/<app>/query/<key>/` of a
/// `search_savedquery` row) and with an offset pager.
#[derive(Debug, Clone, Default)]
pub(crate) struct Saved {
    /// The saved query's key: the page is titled by the caller ("Advanced
    /// Search"), its form shows, and "Advanced Search" is selected.
    pub(crate) key: Option<String>,
    /// The name of the saved query `key` when the viewer named it
    /// ([`Engine::check_saved()`]): it titles the page, the form is
    /// hidden as a builtin query's, without "Save Query", and its
    /// navigation item is selected.
    pub(crate) name: Option<String>,
    /// `PHUIPagerView`'s links, when it shows: label, URI and whether it
    /// is the current page.
    pub(crate) offset_pager: Option<Vec<(String, String, bool)>>,
    /// The default page's query, which PHP built from the request's
    /// parameters and saved: "Edit Query" links to the advanced page
    /// without a key (the controller has none).
    pub(crate) from_request: bool,
    /// `query/advanced/`: the form alone (`setForm()`), without results,
    /// "Use Results" or anchor (PHP runs no query), "Advanced Search"
    /// selected.
    pub(crate) advanced: bool,
    /// The errors the query raised (`PhabricatorInvalidQueryCursorException`
    /// and the like): PHP shows them as the box's "Query Errors", without
    /// results, result actions, "Use Results" or pager.
    pub(crate) query_errors: Vec<String>,
    /// The controller's navigation items (`setNavigationItems()`), after
    /// the engine's.
    pub(crate) navigation: Vec<ListItem>,
}

/// The pager's cursor of a default page with query data, and the URI its
/// links alter: the request's, without `after` and `before`, as
/// `PhutilURI` writes it back (plain parameters only).
pub(crate) fn request_cursor(
    path: &str,
    query: Option<&str>,
) -> Result<(Option<PageCursor>, String), PageError> {
    let plain = |text: &str| {
        text.bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
    };
    let mut cursors = Vec::new();
    let mut others = Vec::new();
    for pair in query
        .unwrap_or_default()
        .split('&')
        .filter(|pair| !pair.is_empty())
    {
        match pair.split_once('=') {
            Some(("after" | "before", _)) => cursors.push(pair),
            Some((name, value)) if plain(name) && plain(value) => others.push(pair),
            _ => others.push(""),
        }
    }
    let (cursor, _) = PageCursor::parse_on(path, None, Some(&cursors.join("&")))?;
    let base = if others.iter().all(|pair| !pair.is_empty()) {
        format!("{path}?{}", others.join("&"))
    } else {
        // Links Rust can't write like `PhutilURI`: only without a pager.
        String::new()
    };
    Ok((cursor, base))
}

/// Whether a `GET` of the default page has query data
/// (`getPassthroughRequestData()` but the pager's and NUX's exempt keys).
pub(crate) fn has_query_data(query: Option<&str>) -> bool {
    form_urlencoded::parse(query.unwrap_or_default().as_bytes()).any(|(key, _)| {
        !matches!(key.as_ref(), "before" | "after" | "nux" | "overheated") && !key.starts_with("__")
    })
}

/// `renderNewUserView()` on an engine's default page (no query key): an
/// engine with a new user view shows it instead of an empty result list
/// when its omnipotent query loads no object at all (`table`, as
/// `(database, table)`, is empty), which is left to PHP.
pub(crate) async fn require_objects<S: WebState>(
    state: &S,
    (database_name, table): (&str, &str),
) -> Result<(), PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT 1 FROM {} LIMIT 1",
        database.table(database_name, table)
    );
    if phab_db::sqlx::query(&sql)
        .fetch_optional(database.pool())
        .await
        .map_err(DbError::from)?
        .is_none()
    {
        return Err(PageError::Fallback("the new user view"));
    }
    Ok(())
}

/// The message of `PhabricatorInvalidQueryCursorException` for a cursor
/// which names no object the query `class` loads.
pub(crate) fn invalid_cursor_message(cursor: PageCursor, class: &str) -> String {
    format!(
        "Cursor \"{}\" does not identify a valid object in query \"{class}\".",
        cursor.id()
    )
}

/// The errors of a query paged by a cursor which names no row of `table`
/// (`(database, table)`) by ID: PHP's subquery (`withIDs()`) loads
/// nothing whoever the viewer is, and its query (`class`) raises
/// `PhabricatorInvalidQueryCursorException`. An object the viewer can't
/// see, or which the list leaves out, is left to the pager.
pub(crate) async fn invalid_cursor<S: WebState>(
    state: &S,
    cursor: Option<PageCursor>,
    table: (&str, &str),
    class: &str,
) -> Result<Vec<String>, PageError> {
    invalid_cursor_by(state, cursor, (table, "id"), class).await
}

/// [`invalid_cursor()`] of a query whose cursors name `column` (like a
/// chronological key) instead of the ID.
pub(crate) async fn invalid_cursor_by<S: WebState>(
    state: &S,
    cursor: Option<PageCursor>,
    ((database_name, table), column): ((&str, &str), &str),
    class: &str,
) -> Result<Vec<String>, PageError> {
    let Some(cursor) = cursor else {
        return Ok(Vec::new());
    };
    let database = state.database();
    let sql = format!(
        "SELECT 1 FROM {} WHERE {column} = ? LIMIT 1",
        database.table(database_name, table)
    );
    let found = phab_db::sqlx::query(&sql)
        .bind(cursor.id())
        .fetch_optional(database.pool())
        .await
        .map_err(DbError::from)?
        .is_some();
    Ok(if found {
        Vec::new()
    } else {
        vec![invalid_cursor_message(cursor, class)]
    })
}

/// [`render()`] of a query which raised `errors` instead of results (as
/// [`render()`] when there are none).
#[expect(
    clippy::too_many_arguments,
    reason = "the request, the engine and what it rendered, in PHP's order"
)]
pub(crate) fn render_errors<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    path: &str,
    engine: &Engine<'_>,
    frame: &Frame,
    resources: Resources,
    query: Query<'_>,
    errors: Vec<String>,
) -> Result<Response, PageError> {
    render_saved(
        state,
        viewer,
        headers,
        path,
        engine,
        frame,
        resources,
        query,
        Saved {
            query_errors: errors,
            ..Saved::default()
        },
    )
}

/// Renders the page of `query` with `resources`, in which the engine
/// rendered what PHP renders before the page (`renderResultList()`).
#[expect(
    clippy::too_many_arguments,
    reason = "the request, the engine and what it rendered, in PHP's order"
)]
pub(crate) fn render<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    path: &str,
    engine: &Engine<'_>,
    frame: &Frame,
    resources: Resources,
    query: Query<'_>,
) -> Result<Response, PageError> {
    render_saved(
        state,
        viewer,
        headers,
        path,
        engine,
        frame,
        resources,
        query,
        Saved::default(),
    )
}

/// [`render`] of a saved query or with an offset pager.
#[expect(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "the request, the engine and what it rendered, in PHP's order"
)]
pub(crate) fn render_saved<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    path: &str,
    engine: &Engine<'_>,
    frame: &Frame,
    mut resources: Resources,
    query: Query<'_>,
    saved: Saved,
) -> Result<Response, PageError> {
    let Query {
        key,
        title,
        controls,
        crumb_actions,
        result_actions,
        results,
        table,
        application_menu: controller_menu,
        pager,
        new_user,
    } = query;
    let query_key = saved.key.clone().unwrap_or_else(|| key.to_owned());
    // A named saved query: titled with its name, its form without "Save
    // Query" (`!$named_query`).
    let named = saved.key.is_some() && saved.name.is_some();
    let title: String = match &saved.name {
        Some(name) if named => name.clone(),
        _ => title.to_owned(),
    };
    let controls: Vec<Control> = if named {
        controls
            .into_iter()
            .map(|control| match control {
                Control::SubmitButton { value, button }
                    if button.text.as_deref() == Some("Save Query") =>
                {
                    Control::Submit { value }
                }
                other => other,
            })
            .collect()
    } else {
        controls
    };
    // "Use Results" (`newBuiltinUseActions()`).
    let run = !saved.advanced;
    // The query raised an exception: no results, actions or pager.
    let failed = !saved.query_errors.is_empty();
    let (results, pager, new_user): (Render<'_>, _, _) = if failed {
        (Box::new(|_: &mut Resources| String::new()), None, true)
    } else {
        (results, pager, new_user)
    };
    let mut use_actions = Vec::new();
    if run && frame.can_use_dashboards && engine.can_use_in_panel && !new_user {
        use_actions.push(Action {
            icon: Some("fa-dashboard".to_owned()),
            workflow: true,
            ..Action::link(
                "Add to Dashboard",
                format!("/dashboard/panel/install/{}/{query_key}/", engine.class),
            )
        });
    }
    // `canExport()`: never for a logged-out visitor.
    if run && engine.can_export && !new_user && !frame.logged_out {
        use_actions.push(Action {
            icon: Some("fa-download".to_owned()),
            workflow: true,
            ..Action::link(
                "Export Data",
                format!("{}query/{query_key}/export/", engine.base),
            )
        });
    }
    let mut action_links = if new_user || !run {
        Vec::new()
    } else {
        result_actions
    };
    if !use_actions.is_empty() {
        action_links.push(
            Button {
                text: Some("Use Results".to_owned()),
                icon: Some(Icon::new("fa-bars")),
                ..Button::link("#")
            }
            .dropdown_menu(&mut resources, &use_actions)
            .class("dropdown"),
        );
    }
    let header = Header {
        text: title.clone(),
        profile: true,
        action_links,
        ..Header::default()
    };
    let mut search_box = ObjectBox::new();
    search_box.header = Some(header);
    search_box
        .classes
        .push("application-search-results".to_owned());
    let csrf_token = viewer.csrf_token.clone();
    let user_name = viewer.user.user_name.clone();
    let form = Box::new(move |resources: &mut Resources| {
        form::form_view(resources, &csrf_token, &user_name, path, &controls)
    });
    if run {
        search_box.anchor = Some("R".to_owned());
        search_box.show_hide = Some((
            ShowHide {
                show: "Edit Query".to_owned(),
                hide: "Hide Query".to_owned(),
                href: format!(
                    "{}query/advanced/?query={}",
                    engine.application_uri,
                    if saved.from_request { "" } else { &query_key }
                ),
                open: saved.key.is_some() && !named,
            },
            form,
        ));
        search_box.children = results;
        if failed {
            search_box.form_errors = Some((Some("Query Errors".to_owned()), saved.query_errors));
        }
    } else if named {
        // The advanced search of a named query (`$named_query` without
        // `$run_query`): its form hidden behind "Edit Query", no anchor and
        // no results.
        search_box.show_hide = Some((
            ShowHide {
                show: "Edit Query".to_owned(),
                hide: "Hide Query".to_owned(),
                href: format!(
                    "{}query/advanced/?query={query_key}",
                    engine.application_uri
                ),
                open: false,
            },
            form,
        ));
        search_box.children = Box::new(|_: &mut Resources| String::new());
    } else {
        search_box.children = form;
    }
    search_box.collapsed = table;
    let mut body = search_box.render(&mut resources);
    if let Some(pager) = pager {
        // `AphrontCursorPagerView` in a grey `PHUIBoxView`.
        resources.require("phui-box-css");
        let links = [
            ("First", "fa-fast-backward", false, pager.first),
            ("Prev", "fa-backward", false, pager.prev),
            ("Next", "fa-forward", true, pager.next),
        ];
        let mut buttons = String::new();
        for (text, icon, icon_last, href) in links {
            let Some(href) = href else {
                continue;
            };
            buttons.push_str(
                &Button {
                    text: Some(text.to_owned()),
                    icon: Some(Icon::new(icon)),
                    icon_last,
                    color: Some("grey"),
                    ..Button::link(href)
                }
                .class("mml")
                .render(&mut resources),
            );
        }
        let pager = crate::phui::div("phui-pager-view", &buttons);
        body.push_str(&crate::phui::div(
            "phui-box phui-box-grey application-search-pager",
            &pager,
        ));
    }
    if let Some(links) = saved.offset_pager {
        // `PHUIPagerView` in a grey `PHUIBoxView`.
        resources.require("phui-pager-css");
        let mut buttons = String::new();
        for (label, href, current) in links {
            // Without an icon, `iconFirst` is unset: "icon-last"; the
            // link's class is empty but for the current page.
            let button = Button {
                text: Some(label),
                color: Some("grey"),
                icon_last: true,
                ..Button::link(href)
            }
            .class("mml")
            .class(if current { "current" } else { "" });
            buttons.push_str(&button.render(&mut resources));
        }
        resources.require("phui-box-css");
        let pager = crate::phui::div("phui-pager-view", &buttons);
        body.push_str(&crate::phui::div(
            "phui-box phui-box-grey application-search-pager",
            &pager,
        ));
    }
    resources.require("application-search-view-css");

    let application = engine.application;
    let mut application_menu = Vec::new();
    if engine.menu_crumb_actions && !crumb_actions.is_empty() {
        application_menu.push(ListItem::label("Create"));
        for action in &crumb_actions {
            application_menu.push(ListItem::link(action.name.clone(), action.href.clone()));
        }
    }
    if let Some(menu) = controller_menu {
        application_menu.extend(menu);
    } else if let Some(menu) = controller_menu_of(engine, frame) {
        application_menu.extend(menu);
    } else {
        application_menu.extend(engine.frame_navigation(frame, None));
        application_menu.extend(saved.navigation.iter().cloned());
    }
    let page = Page {
        title: format!("Query: {title}"),
        application,
        crumb_actions,
        crumbs: std::iter::once(match engine.application_crumb {
            Some((name, href, icon)) => Crumb {
                name: name.to_owned(),
                href: Some(href.to_owned()),
                icon: Some(icon.to_owned()),
            },
            None => Crumb {
                name: application.name.to_owned(),
                href: Some(engine.application_uri.to_owned()),
                icon: Some(application.icon.to_owned()),
            },
        })
        .chain(engine.parent_crumbs.iter().map(|(name, href)| Crumb {
            name: (*name).to_owned(),
            href: Some((*href).to_owned()),
            icon: None,
        }))
        .chain(std::iter::once(Crumb {
            name: title.clone(),
            href: None,
            icon: None,
        }))
        .collect(),
        crumbs_border: true,
        nav: Some(SideNav {
            items: if named {
                engine.frame_navigation(frame, Some(&query_key))
            } else if saved.key.is_some() || saved.advanced {
                engine.navigation_advanced(frame)
            } else {
                engine.frame_navigation(frame, Some(key))
            }
            .into_iter()
            .chain(saved.navigation)
            .collect(),
            profile_menu: false,
        }),
        application_menu,
        classes: vec!["application-search-view".to_owned()],
    };
    let html = frame
        .chrome
        .render(&mut resources, state.config(), &page, &body, headers)?;
    Ok(page::html_response(
        state.config(),
        headers,
        state.now(),
        html,
    ))
}

/// One list of `processEditRequest()`'s page (`newQueryListView()`):
/// the viewer's personal queries, or the global ones (builtins and the
/// global scope's rows). `can_edit` gives the list its ID and the reorder
/// behavior, and the items their "Delete", "Disable" or "Enable",
/// "Edit" or "Builtin" actions and their grip; a disabled query is shown
/// disabled to those who can edit it and left out for the others.
fn query_list_box(
    resources: &mut Resources,
    engine: &Engine<'_>,
    (name, queries): (&str, &[ListedQuery]),
    default_key: Option<&str>,
    can_edit: bool,
) -> String {
    use crate::phui::TagView;
    use crate::phui::views::{ObjectItem, ObjectList};
    use serde_json::json;

    let mut list = ObjectList {
        no_data: Some("No saved queries.".to_owned()),
        ..ObjectList::default()
    };
    if can_edit {
        let list_id = resources.unique_id();
        resources.init_behavior_with(
            "search-reorder-queries",
            json!({
                "listID": list_id,
                "orderURI": format!("/search/order/{}/", engine.class),
            }),
        );
        list.view.id = Some(list_id);
    }
    let class = engine.class;
    for query in queries {
        let key = query.key.as_str();
        if query.is_disabled && !can_edit {
            continue;
        }
        let action = |name: &str, icon: String, href: Option<String>| ListItem {
            kind: "type-link",
            name: Some(name.to_owned()),
            href,
            icon: Some(icon),
            ..ListItem::default()
        };
        let mut actions = Vec::new();
        if can_edit {
            let (icon, disable_name) = if query.is_builtin && query.is_disabled {
                ("fa-plus", "Enable")
            } else if query.is_builtin {
                ("fa-times", "Disable")
            } else {
                ("fa-times", "Delete")
            };
            let disable_href = match query.id {
                Some(id) => format!("/search/delete/id/{id}/"),
                None => format!("/search/delete/key/{key}/{class}/"),
            };
            actions.push(ListItem {
                view: TagView {
                    workflow: true,
                    ..TagView::default()
                },
                ..action(disable_name, icon.to_owned(), Some(disable_href))
            });
        }
        let color = if default_key == Some(key) {
            "green"
        } else {
            ""
        };
        actions.push(ListItem {
            view: TagView {
                workflow: true,
                ..TagView::default()
            },
            disabled: query.is_disabled,
            ..action(
                "Make Default",
                format!("fa-thumb-tack {color}"),
                Some(format!("/search/default/{key}/{class}/")),
            )
        });
        if can_edit {
            actions.push(match query.id.filter(|_| !query.is_builtin) {
                None => ListItem {
                    disabled: true,
                    ..action("Builtin", "fa-lock lightgreytext".to_owned(), None)
                },
                Some(id) => action(
                    "Edit",
                    "fa-pencil".to_owned(),
                    Some(format!("/search/edit/id/{id}/")),
                ),
            });
        }
        list.items.push(ObjectItem {
            header: query.name.clone(),
            href: Some(format!("{}query/{key}/", engine.base)),
            disabled: query.is_disabled,
            actions,
            grippable: Some(can_edit),
            sigils: vec!["named-query".to_owned()],
            metadata: Some(json!({ "queryKey": key })),
            ..ObjectItem::default()
        });
    }
    let mut object_box = ObjectBox::new();
    object_box.header_text = Some(name.to_owned());
    object_box.background = Some("phui-box-blue-property".to_owned());
    object_box.object_list = Some(list);
    object_box.render(resources)
}

/// The query string of a `GET` of `/<app>/query/edit/`: PHP's page
/// ignores it, but the parameters the page chrome reads (Ajax, Quicksand)
/// and any other are left to PHP.
pub(crate) fn check_manage_request(query: Option<&str>) -> Result<(), PageError> {
    if let Some(reason) = page::unsupported_request(query) {
        return Err(PageError::Fallback(reason));
    }
    if query.is_some_and(|query| !query.is_empty()) {
        return Err(PageError::Fallback("a search query"));
    }
    Ok(())
}

/// `/<app>/query/edit/` of a list page's controller, for users: the
/// "Saved Queries" page ([`manage()`]) with the list's crumb actions; a
/// logged-out visitor's, and any query string, are PHP's.
pub(crate) async fn manage_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    engine: &Engine<'_>,
    (query, crumb_actions): (Option<&str>, Vec<CrumbAction>),
) -> Result<Response, PageError> {
    check_manage_request(query)?;
    manage(state, viewer, headers, engine, crumb_actions).await
}

/// The application menu of controllers which build another engine's
/// (`buildApplicationMenu()`): `HeraldWebhookController`'s is Herald's,
/// the rules' engine and its utilities.
/// `PhabricatorConduitLogController`'s is Conduit's: the methods' engine
/// and the call logs. `DifferentialChangesetListController`'s is the
/// revisions'.
fn controller_menu_of(engine: &Engine<'_>, frame: &Frame) -> Option<Vec<ListItem>> {
    match engine.class {
        "HeraldWebhookSearchEngine" => {
            Some(crate::herald::RULE_SEARCH_ENGINE.frame_navigation(frame, None))
        }
        "PhabricatorConduitLogSearchEngine" => {
            Some(crate::system::phabricator_lists::CONDUIT_ENGINE.frame_navigation(frame, None))
        }
        // `DifferentialController`'s: the revisions' queries.
        "DifferentialChangesetSearchEngine" => {
            Some(crate::revision_list::ENGINE.frame_navigation(frame, None))
        }
        _ => None,
    }
}

/// `/<app>/query/edit/` (`processEditRequest()`): the "Saved Queries"
/// page, with the viewer's personal queries and the global ones
/// (`loadAllNamedQueries()`), the default query's pin green
/// (`getDefaultQueryKey()`). A logged-out visitor of a public install
/// gets the page of the builtin queries PHP gives them, for the engines
/// whose pages Rust draws for them ([`LOGGED_OUT_ENGINES`]) and while no
/// global query of the engine is named or pinned; the others are PHP's.
pub(crate) async fn manage<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    engine: &Engine<'_>,
    crumb_actions: Vec<CrumbAction>,
) -> Result<Response, PageError> {
    manage_with(state, viewer, headers, engine, (crumb_actions, Vec::new())).await
}

/// The default query of the "Saved Queries" page: a logged-out
/// visitor's is the first builtin query PHP gives them, while no global
/// query of the engine is named or pinned (the others are PHP's).
async fn manage_default_key<S: WebState>(
    state: &S,
    viewer: &WebUser,
    engine: &Engine<'_>,
    frame: &Frame,
) -> Result<Option<String>, PageError> {
    if !viewer.is_anonymous() {
        return engine.default_key(state, viewer, &frame.named).await;
    }
    if frame.named.iter().any(|row| row.engine == engine.class)
        || engine.has_pinned_queries(state, viewer).await?
    {
        return Err(PageError::Fallback("saved search queries"));
    }
    Ok(engine
        .builtins_of(true)
        .first()
        .map(|(key, _)| (*key).to_owned()))
}

/// The crumbs of the "Saved Queries" page.
fn manage_crumbs(engine: &Engine<'_>, management_uri: String) -> Vec<Crumb> {
    // `buildApplicationCrumbs()` of the delegating controller: the
    // application's (or the controller's own first crumb, as the list
    // pages draw it), then the engine's parents (Diffusion's "Commits").
    let application = engine.application;
    let mut crumbs = vec![match engine.application_crumb {
        Some((name, href, icon)) => Crumb {
            name: name.to_owned(),
            href: Some(href.to_owned()),
            icon: Some(icon.to_owned()),
        },
        None => Crumb {
            name: application.name.to_owned(),
            href: Some(engine.application_uri.to_owned()),
            icon: Some(application.icon.to_owned()),
        },
    }];
    crumbs.extend(engine.parent_crumbs.iter().map(|(name, href)| Crumb {
        name: (*name).to_owned(),
        href: Some((*href).to_owned()),
        icon: None,
    }));
    crumbs.push(Crumb {
        name: "Saved Queries".to_owned(),
        href: Some(management_uri),
        icon: None,
    });
    crumbs
}

/// [`manage()`], with the controller's navigation items
/// (`setNavigationItems()`) after the engine's.
pub(crate) async fn manage_with<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    engine: &Engine<'_>,
    (crumb_actions, navigation): (Vec<CrumbAction>, Vec<ListItem>),
) -> Result<Response, PageError> {
    let logged_out = viewer.is_anonymous();
    if logged_out && engine.logged_in_builtins().is_none() {
        return Err(PageError::Fallback("logged out"));
    }
    viewer
        .require_application(state, engine.application.class)
        .await?;
    let frame = Frame::load(state, viewer, headers).await?;
    let mut resources = Resources::new(0);
    let default_key = manage_default_key(state, viewer, engine, &frame).await?;
    let (global, personal): (Vec<ListedQuery>, Vec<ListedQuery>) =
        all_queries(engine.class, &engine.builtins_of(logged_out), &frame.named)
            .into_iter()
            .partition(|query| query.is_global);
    let personal = query_list_box(
        &mut resources,
        engine,
        ("Personal Saved Queries", &personal),
        default_key.as_deref(),
        true,
    );
    let global = query_list_box(
        &mut resources,
        engine,
        ("Global Saved Queries", &global),
        default_key.as_deref(),
        viewer.user.is_admin,
    );
    let header = Header {
        text: "Saved Queries".to_owned(),
        profile: true,
        ..Header::default()
    }
    .render(&mut resources);
    let body = crate::phui::views::two_column_footer(
        &mut resources,
        &header,
        &format!("{personal}{global}"),
    );
    let management_uri = format!("{}query/edit/", engine.base);
    let mut items = engine.frame_navigation(&frame, None);
    for item in &mut items {
        if item.href.as_deref() == Some(management_uri.as_str()) {
            item.view.classes.push("phui-list-item-selected".to_owned());
        }
    }
    items.extend(navigation.iter().cloned());
    let mut application_menu = Vec::new();
    if engine.menu_crumb_actions && !crumb_actions.is_empty() {
        application_menu.push(ListItem::label("Create"));
        for action in &crumb_actions {
            application_menu.push(ListItem::link(action.name.clone(), action.href.clone()));
        }
    }
    if let Some(menu) = controller_menu_of(engine, &frame) {
        application_menu.extend(menu);
    } else {
        application_menu.extend(engine.frame_navigation(&frame, None));
        application_menu.extend(navigation);
    }
    let application = engine.application;
    let crumbs = manage_crumbs(engine, management_uri);
    let page = Page {
        title: "Saved Queries".to_owned(),
        application,
        crumb_actions,
        crumbs,
        crumbs_border: true,
        nav: Some(SideNav {
            items,
            profile_menu: false,
        }),
        application_menu,
        classes: Vec::new(),
    };
    let html = frame
        .chrome
        .render(&mut resources, state.config(), &page, &body, headers)?;
    Ok(page::html_response(
        state.config(),
        headers,
        state.now(),
        html,
    ))
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case(None, true, None)]
    #[case(Some(""), true, None)]
    #[case(Some("after=12"), true, Some(PageCursor::After(12)))]
    #[case(Some("before=9131"), true, Some(PageCursor::Before(9131)))]
    #[case(Some("after=0"), false, None)]
    #[case(Some("after=012"), false, None)]
    #[case(Some("after="), false, None)]
    #[case(Some("after=x"), false, None)]
    #[case(Some("after=1&before=2"), false, None)]
    #[case(Some("order=updated"), false, None)]
    #[case(Some("after=1&__ajax__=1"), false, None)]
    fn reads_only_one_cursor(
        #[case] query: Option<&str>,
        #[case] read: bool,
        #[case] expected: Option<PageCursor>,
    ) {
        match PageCursor::parse(query) {
            Ok(cursor) => assert!(read && cursor == expected),
            Err(error) => assert!(!read && matches!(error, PageError::Fallback(_))),
        }
    }

    #[test]
    fn pager_links_follow_aphront_cursor_pager_view() {
        let path = "/differential/query/all/";
        // The first page: only "Next" when there is more.
        assert!(Pager::from_cursor(path, None, None, None).is_none());
        let pager = Pager::from_cursor(path, None, Some("7".to_owned()), None).unwrap();
        assert_eq!(
            pager.next.as_deref(),
            Some("/differential/query/all/?after=7")
        );
        assert!(pager.first.is_none() && pager.prev.is_none());
        // After a cursor, "First" even without results.
        let pager = Pager::from_cursor(path, Some(PageCursor::After(9)), None, None).unwrap();
        assert_eq!(pager.first.as_deref(), Some(path));
        // Before a cursor, "First" only with more results.
        assert!(Pager::from_cursor(path, Some(PageCursor::Before(9)), None, None).is_none());
        let pager = Pager::from_cursor(
            path,
            Some(PageCursor::Before(9)),
            Some("10".to_owned()),
            Some("20".to_owned()),
        )
        .unwrap();
        assert_eq!(pager.first.as_deref(), Some(path));
        assert_eq!(
            pager.prev.as_deref(),
            Some("/differential/query/all/?before=20")
        );
        assert_eq!(
            pager.next.as_deref(),
            Some("/differential/query/all/?after=10")
        );
    }

    #[test]
    fn named_queries_ignore_plain_parameters() {
        let path = "/differential/query/all/";
        let (cursor, base) =
            PageCursor::parse_on(path, Some("all"), Some("order=updated&after=5")).unwrap();
        assert_eq!(cursor, Some(PageCursor::After(5)));
        assert_eq!(base, "/differential/query/all/?order=updated");
        let pager = Pager::from_cursor(&base, cursor, Some("4".to_owned()), None).unwrap();
        assert_eq!(
            pager.next.as_deref(),
            Some("/differential/query/all/?order=updated&after=4")
        );
        assert_eq!(pager.first.as_deref(), Some(base.as_str()));
        // The default page saves a query from them.
        assert!(PageCursor::parse_on("/differential/", None, Some("order=updated")).is_err());
        for query in ["nux=1", "__ajax__=1", "a%20b=1", "after=1&before=2", "x=<"] {
            assert!(
                PageCursor::parse_on(path, Some("all"), Some(query)).is_err(),
                "{query}"
            );
        }
    }

    #[test]
    fn lists_page_around_their_cursor() {
        let rows: Vec<i64> = (1..=7).rev().collect();
        let ids =
            |page: &phab_conduit::pager::Paged<i64>| (page.items.clone(), page.next, page.previous);
        // The first page, then after 5, then before 3.
        let page = page_list(&rows, |id| *id, None, 3).unwrap();
        assert_eq!(ids(&page), (vec![7, 6, 5], Some(5), None));
        let page = page_list(&rows, |id| *id, Some(PageCursor::After(5)), 3).unwrap();
        assert_eq!(ids(&page), (vec![4, 3, 2], Some(2), Some(4)));
        let page = page_list(&rows, |id| *id, Some(PageCursor::After(2)), 3).unwrap();
        assert_eq!(ids(&page), (vec![1], None, Some(1)));
        let page = page_list(&rows, |id| *id, Some(PageCursor::Before(2)), 3).unwrap();
        assert_eq!(ids(&page), (vec![5, 4, 3], Some(3), Some(5)));
        let page = page_list(&rows, |id| *id, Some(PageCursor::Before(5)), 3).unwrap();
        assert_eq!(ids(&page), (vec![7, 6], Some(6), None));
        // A cursor outside the list.
        assert!(page_list(&rows, |id| *id, Some(PageCursor::After(9)), 3).is_err());
    }

    fn named(
        id: i64,
        key: &str,
        user: &str,
        builtin: bool,
        disabled: bool,
        sequence: i64,
    ) -> NamedQuery {
        NamedQuery {
            id,
            engine: "E".to_owned(),
            key: key.to_owned(),
            name: format!("Mine {key}"),
            user_phid: user.to_owned(),
            is_builtin: builtin,
            is_disabled: disabled,
            sequence,
        }
    }

    #[test]
    fn named_queries_come_first_then_the_other_builtins() {
        const BUILTINS: &[(&str, &str)] = &[
            ("active", "Active"),
            ("authored", "Authored"),
            ("all", "All"),
        ];
        let rows = [
            // A reordered builtin keeps the builtin's name.
            named(5, "authored", "PHID-USER-a", true, false, 1),
            // A disabled builtin is left out.
            named(6, "all", "PHID-USER-a", true, true, 2),
            // The viewer's own queries first, by sequence then ID.
            named(7, "abc", "PHID-USER-a", false, false, 3),
            named(8, "def", "PHID-USER-a", false, false, 0),
            // A global query after them.
            named(2, "glo", "scope.global", false, false, 0),
            // A builtin the engine doesn't have is dropped.
            named(9, "gone", "PHID-USER-a", true, false, 0),
        ];
        let keys: Vec<(String, String)> = enabled_queries("E", BUILTINS, &rows);
        let keys: Vec<(&str, &str)> = keys.iter().map(|(k, n)| (k.as_str(), n.as_str())).collect();
        assert_eq!(
            keys,
            [
                ("def", "Mine def"),
                ("abc", "Mine abc"),
                ("glo", "Mine glo"),
                ("authored", "Authored"),
                ("active", "Active"),
            ]
        );
    }
}
