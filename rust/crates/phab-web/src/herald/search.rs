//! `/herald/` and its builtin queries in the Phabricator style:
//! `HeraldRuleSearchEngine` on [`crate::search_page`], with the rules as
//! `HeraldRuleListView` lists them.
//!
//! Left to PHP (`421`), on top of what [`crate::search_page`] leaves it:
//! any query string but the pager's cursor (`?after=`, `?before=`, read
//! over the whole list), and authors whose handles [`crate::hovercard::load_handles`]
//! doesn't load (disabled, unreachable or away users).

use axum::http::HeaderMap;
use axum::response::Response;
use phab_core::Phid;

use super::lists::load_rule_list;
use super::{adapter_name, rule_type_name};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::harbormaster::Scope;
use crate::phui::Resources;
use crate::phui::form::{CheckboxLabel, Control};
use crate::phui::page::Application;
use crate::phui::views::{Attribute, CrumbAction, ObjectItem, ObjectList};
use crate::search_page::{self, Engine};
use crate::state::WebState;
use crate::viewer::WebUser;

/// Herald as the chrome of its dialogs' pages, whose titles name no
/// application.
pub(crate) const HERALD_DIALOG: Application = Application {
    name: "",
    glyph: "",
    ..HERALD
};

/// `PhabricatorHeraldApplication`.
pub(super) const HERALD: Application = Application {
    class: super::APPLICATION,
    name: "Herald",
    icon: "fa-bullhorn",
    glyph: "\u{263f}",
    searchable: false,
    help: &[
        (
            "Herald User Guide",
            "https://secure.phabricator.com/diviner/find/?name=Herald%20User%20Guide&type=article&jump=1",
        ),
        (
            "User Guide: Webhooks",
            "https://secure.phabricator.com/diviner/find/?name=User%20Guide%3A%20Webhooks&type=article&jump=1",
        ),
    ],
};

/// `HeraldRuleSearchEngine`, with the utilities and webhooks Herald lists
/// after its queries.
pub(crate) const ENGINE: Engine = Engine {
    class: "HeraldRuleSearchEngine",
    base: "/herald/",
    application_uri: "/herald/",
    parent_crumbs: &[],
    application: &HERALD,
    builtins: crate::search_engines::HERALD_RULES,
    can_export: false,
    can_use_in_panel: true,
    menu_crumb_actions: false,
    application_crumb: None,
    more_navigation: &[
        (
            "Utilities",
            &[
                ("Test Console", "/herald/test/"),
                ("Transcripts", "/herald/transcript/"),
            ],
        ),
        ("Webhooks", &[("Webhooks", "/herald/webhook/")]),
    ],
};

/// `HeraldTranscriptSearchEngine`, whose controller adds the
/// "Transcripts" crumb.
const TRANSCRIPT_ENGINE: Engine = Engine {
    class: "HeraldTranscriptSearchEngine",
    base: "/herald/transcript/",
    application_uri: "/herald/",
    parent_crumbs: &[("Transcripts", "/herald/transcript/")],
    application: &HERALD,
    builtins: &[("all", "All Transcripts")],
    can_export: false,
    can_use_in_panel: false,
    menu_crumb_actions: false,
    application_crumb: None,
    more_navigation: &[],
};

/// The adapters of `getEnabledAdapterMap()` and their application, by
/// name.
const ADAPTERS: [(&str, &str); 7] = [
    (
        "PhabricatorCalendarEventHeraldAdapter",
        "PhabricatorCalendarApplication",
    ),
    ("commit", "PhabricatorDiffusionApplication"),
    ("differential.diff", "PhabricatorDifferentialApplication"),
    ("differential", "PhabricatorDifferentialApplication"),
    ("HeraldRuleAdapter", "PhabricatorHeraldApplication"),
    (
        "PhabricatorMailOutboundMailHeraldAdapter",
        "PhabricatorMetaMTAApplication",
    ),
    (
        "PhabricatorProjectHeraldAdapter",
        "PhabricatorProjectApplication",
    ),
];

/// The application of an adapter of `getEnabledAdapterMap()`.
pub(super) fn adapter_application(content_type: &str) -> Option<&'static str> {
    ADAPTERS
        .iter()
        .find(|(adapter, _)| *adapter == content_type)
        .map(|(_, application)| *application)
}

/// The content types of `getEnabledAdapterMap()`: the adapters of the
/// applications the viewer can use, as checkboxes.
async fn content_types<S: WebState>(
    state: &S,
    viewer: &WebUser,
) -> Result<Vec<(String, CheckboxLabel, bool)>, PageError> {
    let classes: Vec<&str> = ADAPTERS
        .iter()
        .map(|(_, application)| *application)
        .collect();
    let installed = viewer.can_see_applications(state, &classes).await?;
    Ok(ADAPTERS
        .iter()
        .zip(installed)
        .filter(|(_, installed)| *installed)
        .map(|((content_type, _), _)| {
            (
                (*content_type).to_owned(),
                CheckboxLabel::Text(adapter_name(content_type).unwrap_or_default().to_owned()),
                false,
            )
        })
        .collect())
}

/// `buildSearchForm()` of a builtin query.
async fn controls<S: WebState>(
    state: &S,
    viewer: &WebUser,
    key: &str,
) -> Result<Vec<Control>, PageError> {
    let content_types = content_types(state, viewer).await?;
    let rule_types = ["personal", "object", "global"]
        .iter()
        .map(|rule_type| {
            (
                (*rule_type).to_owned(),
                CheckboxLabel::Text(rule_type_name(rule_type).unwrap_or_default().to_owned()),
                false,
            )
        })
        .collect();
    let three_state = |label: &str, name: &str, value: &str, options: [&str; 3]| Control::Select {
        label: label.to_owned(),
        name: name.to_owned(),
        value: Some(value.to_owned()),
        options: ["", "true", "false"]
            .iter()
            .zip(options)
            .map(|(key, name)| ((*key).to_owned(), name.to_owned()))
            .collect(),
    };
    let active = if key == "active" { "true" } else { "" };
    let disabled = if key == "authored" { "false" } else { "" };
    let authors = if key == "authored" {
        vec![crate::phui::form::Token {
            key: viewer.user.phid.as_str().to_owned(),
            value: format!("{} ({})", viewer.user.user_name, viewer.user.real_name),
            icon: Some("fa-user".to_owned()),
            color: Some("blue".to_owned()),
            kind: "object",
        }]
    } else {
        Vec::new()
    };
    Ok(vec![
        Control::Tokenizer {
            label: "Authors".to_owned(),
            name: "authorPHIDs".to_owned(),
            datasource: "PhabricatorPeopleUserFunctionDatasource".to_owned(),
            placeholder: "Type a username or function...".to_owned(),
            tokens: authors,
        },
        Control::Checkboxes {
            label: "Rule Type".to_owned(),
            name: "ruleTypes[]".to_owned(),
            boxes: rule_types,
        },
        Control::Checkboxes {
            label: "Content Type".to_owned(),
            name: "contentTypes[]".to_owned(),
            boxes: content_types,
        },
        three_state(
            "Active Rules",
            "active",
            active,
            [
                "(Show All)",
                "Show Only Active Rules",
                "Show Only Inactive Rules",
            ],
        ),
        three_state(
            "Disabled Rules",
            "disabled",
            disabled,
            [
                "(Show All)",
                "Show Only Disabled Rules",
                "Show Only Enabled Rules",
            ],
        ),
        Control::Tokenizer {
            label: "Subscribers".to_owned(),
            name: "subscriberPHIDs".to_owned(),
            datasource: "PhabricatorMetaMTAMailableFunctionDatasource".to_owned(),
            placeholder: "Type a username, project, mailing list, package, or function..."
                .to_owned(),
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
    ])
}

/// `/herald/` (`key` is `None`) or `/herald/query/<key>/` in the
/// Phabricator style.
/// Herald's crumb action (`buildApplicationCrumbs()`).
fn create_rule_action() -> CrumbAction {
    CrumbAction {
        name: "Create Herald Rule".to_owned(),
        href: "/herald/create/".to_owned(),
        icon: Some("fa-plus-square".to_owned()),
        workflow: false,
        disabled: false,
    }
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
        return search_page::manage_page(
            state,
            viewer,
            headers,
            &ENGINE,
            (query, vec![create_rule_action()]),
        )
        .await;
    }
    if key == Some("advanced") {
        let mut forms = Vec::new();
        for (builtin, _) in ENGINE.builtins {
            forms.push((*builtin, controls(state, viewer, builtin).await?));
        }
        let builtin_controls = move |key: &str| {
            forms
                .iter()
                .find(|(builtin, _)| *builtin == key)
                .map(|(_, controls)| controls.clone())
                .unwrap_or_default()
        };
        return crate::diffusion::search::empty_advanced(
            state,
            viewer,
            (headers, path, query),
            &ENGINE,
            crate::diffusion::search::Advanced {
                empty: crate::diffusion::search::parameters(serde_json::json!({
                    "authorPHIDs": [], "ruleTypes": [], "contentTypes": [], "active": null,
                    "disabled": null, "affectedPHIDs": [], "ids": [], "phids": [],
                    "subscriberPHIDs": [], "order": null,
                })),
                controls: controls(state, viewer, "").await?,
                builtin_controls: Some(&builtin_controls),
                crumb_actions: vec![create_rule_action()],
                navigation: Vec::new(),
            },
        )
        .await;
    }
    if key.is_none() && search_page::has_query_data(query) {
        // PHP builds and saves a query from the parameters, then shows
        // it; what Rust leaves to PHP is checked before writing.
        ENGINE.check_saved(state, viewer, None).await?;
        search_page::request_cursor(path, query)?;
        let saved = save_from_get(state, viewer, query).await?;
        return render_saved(state, viewer, headers, (path, &saved, true), query).await;
    }
    if let Some(saved) = key
        .filter(|key| !matches!(*key, "advanced" | "edit") && ENGINE.builtin(Some(key)).is_none())
    {
        return render_saved(state, viewer, headers, (path, saved, false), query).await;
    }
    // The default query is one the viewer saved (pinned, or first).
    if let Some(saved) = ENGINE.saved_default(state, viewer, key).await? {
        search_page::require_objects(state, ("herald", "herald_rule")).await?;
        return render_saved(state, viewer, headers, (path, &saved, false), query).await;
    }
    // `?after=` and `?before=`: the pager's pages.
    let (cursor, base) = search_page::PageCursor::parse_on(path, key, query)?;
    let (key, title) = ENGINE.check(state, viewer, key, None).await?;
    let scope = Scope::new(state, viewer);
    let page = load_rule_list(state, &scope, viewer, key).await?;
    let controls = controls(state, viewer, key).await?;
    render_rules(
        state,
        viewer,
        headers,
        (path, &base, cursor),
        page,
        (key, title, controls),
        search_page::Saved::default(),
    )
    .await
}

/// The page of a query of rules (`page`, the whole list in the query's
/// order), paged from `cursor` (`base` is the URI the pager's links
/// alter), with the form's `controls`; `saved` says what differs on a
/// saved query's page.
async fn render_rules<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    (path, base, cursor): (&str, &str, Option<search_page::PageCursor>),
    mut page: super::lists::RulePage,
    (key, title, controls): (&'static str, &'static str, Vec<Control>),
    mut saved: search_page::Saved,
) -> Result<Response, PageError> {
    let errors =
        search_page::invalid_cursor(state, cursor, ("herald", "herald_rule"), "HeraldRuleQuery")
            .await?;
    let rules = std::mem::take(&mut page.rules);
    let sliced = if errors.is_empty() {
        search_page::page_list(
            &rules,
            |rule| rule.id,
            cursor,
            crate::search_form::PAGE_SIZE,
        )?
    } else {
        phab_conduit::pager::Paged {
            items: Vec::new(),
            next: None,
            previous: None,
        }
    };
    let pager = search_page::Pager::from_paged(base, cursor, &sliced, |rule| rule.id);
    if pager.is_some() && base.is_empty() {
        return Err(PageError::Fallback("pager links Rust can't write"));
    }
    page.rules = sliced.items;
    let authors: Vec<Phid> = page
        .rules
        .iter()
        .filter(|rule| rule.rule_type == "personal")
        .map(|rule| rule.author_phid.clone())
        .collect();
    let handles = crate::hovercard::load_handles(state, viewer, &authors).await?;
    if authors.iter().any(|author| !handles.contains_key(author)) {
        return Err(PageError::Fallback("rule authors Rust can't render"));
    }
    let frame = search_page::Frame::load(state, viewer, headers).await?;

    let mut resources = Resources::new(0);
    let mut items = Vec::new();
    for rule in &page.rules {
        items.push(rule_item(
            &mut resources,
            rule,
            &handles,
            page.has_valid_author(rule),
        ));
    }
    let query = search_page::Query {
        key,
        title,
        controls,
        crumb_actions: vec![create_rule_action()],
        result_actions: Vec::new(),
        table: false,
        new_user: false,
        application_menu: None,
        pager,
        results: Box::new(move |resources: &mut Resources| {
            ObjectList {
                items,
                no_data: Some("No rules found.".to_owned()),
                ..ObjectList::default()
            }
            .render(resources)
        }),
    };
    saved.query_errors = errors;
    search_page::render_saved(
        state, viewer, headers, path, &ENGINE, &frame, resources, query, saved,
    )
}

/// The keys and aliases of the fields which read lists with
/// `getListFromRequest()`.
const REQUEST_LISTS: &[&str] = &[
    "authorPHIDs",
    "author",
    "authors",
    "authorPHID",
    "ruleTypes",
    "ruleType",
    "contentTypes",
    "subscriberPHIDs",
    "subscriber",
    "subscribers",
];

/// `GET /herald/` with parameters: PHP builds the query from them
/// (`buildSavedQueryFromRequest()`, every field of the engine, in its
/// order), saves it and shows its results. Saves the query Rust runs like
/// PHP and returns its key; affected objects, IDs, PHIDs, subscribers,
/// user functions but `viewer()` and other orders are PHP's, before
/// anything is written.
async fn save_from_get<S: WebState>(
    state: &S,
    viewer: &WebUser,
    query: Option<&str>,
) -> Result<String, PageError> {
    let request = crate::search_form::RequestQuery::parse_with_lists(query, REQUEST_LISTS)?;
    let list = |values: Vec<String>| {
        serde_json::Value::Array(values.into_iter().map(serde_json::Value::String).collect())
    };
    let mut parameters = serde_json::Map::new();
    let mut put = |key: &str, value: serde_json::Value| {
        parameters.insert(key.to_owned(), value);
    };
    put(
        "authorPHIDs",
        request
            .users(
                state,
                &["authorPHIDs", "author", "authors", "authorPHID"],
                false,
            )
            .await?,
    );
    put(
        "ruleTypes",
        list(request.list_of(&["ruleTypes", "ruleType"])),
    );
    put("contentTypes", list(request.list_of(&["contentTypes"])));
    put("active", request.three_state(&["active"]));
    put("disabled", request.three_state(&["disabled"]));
    put(
        "affectedPHIDs",
        request.list(&["affectedPHIDs", "affectedPHID"]),
    );
    put("ids", request.list(&["ids"]));
    put("phids", request.list(&["phids"]));
    put(
        "subscriberPHIDs",
        request
            .users(
                state,
                &["subscriberPHIDs", "subscriber", "subscribers"],
                true,
            )
            .await?,
    );
    put("order", request.text(&["order"], serde_json::Value::Null));
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    // What Rust runs and shows like PHP, before saving.
    let saved = crate::search_form::SavedQuery {
        key: String::new(),
        parameters: parameters.clone(),
    };
    RuleQuery::read(&saved, viewer)?;
    crate::saved_query_store::save(
        state.database(),
        ENGINE.class,
        &parameters,
        None,
        state.now(),
    )
    .await
}

/// A saved rule query, as `buildQueryFromParameters()` reads it.
struct RuleQuery {
    /// `withAuthorPHIDs()`, `viewer()` evaluated.
    authors: Vec<Phid>,
    rule_types: Vec<String>,
    content_types: Vec<String>,
    active: Option<bool>,
    disabled: Option<bool>,
    /// `oldest`: by ID ascending.
    oldest: bool,
}

impl RuleQuery {
    fn read(saved: &crate::search_form::SavedQuery, viewer: &WebUser) -> Result<Self, PageError> {
        let empty_only = ["affectedPHIDs", "ids", "phids", "subscriberPHIDs"];
        let mut known = vec![
            "authorPHIDs",
            "ruleTypes",
            "contentTypes",
            "active",
            "disabled",
            "order",
            "limit",
        ];
        known.extend(empty_only);
        saved.only(&known)?;
        for key in empty_only {
            if !saved.list(key)?.is_empty() {
                return Err(PageError::Fallback("saved query parameters not ported"));
            }
        }
        let mut authors = Vec::new();
        for token in saved.list("authorPHIDs")? {
            if token == "viewer()" {
                authors.push(viewer.user.phid.clone());
            } else if crate::search_form::php_function_token(&token) {
                return Err(PageError::Fallback("functions in saved queries"));
            } else {
                authors.push(Phid::new(token.as_str()));
            }
        }
        let oldest = match saved.order()?.as_deref() {
            None | Some("" | "newest") => false,
            Some("oldest") => true,
            Some(_) => return Err(PageError::Fallback("orders Rust doesn't run")),
        };
        Ok(Self {
            authors,
            rule_types: saved.list("ruleTypes")?,
            content_types: saved.list("contentTypes")?,
            active: saved.three_state("active")?,
            disabled: saved.three_state("disabled")?,
            oldest,
        })
    }
}

/// `/herald/query/<key>/` of a query somebody saved without naming it,
/// which PHP shows as an "Advanced Search" with its form open, or the
/// default page of a query built from the request (`from_request`), whose
/// parameters stay in the pager's links.
async fn render_saved<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    (path, key, from_request): (&str, &str, bool),
    query: Option<&str>,
) -> Result<Response, PageError> {
    // The default page of a query the viewer saved reads only cursors.
    let is_default = !from_request && path == ENGINE.base;
    let (cursor, base) = if from_request {
        search_page::request_cursor(path, query)?
    } else {
        search_page::PageCursor::parse_on(path, (!is_default).then_some(key), query)?
    };
    let name = ENGINE.check_saved(state, viewer, Some(key)).await?;
    let saved = crate::search_form::SavedQuery::load_any(state, ENGINE.class, key).await?;
    if saved.page_size() != crate::search_form::PAGE_SIZE {
        return Err(PageError::Fallback("saved queries with a limit"));
    }
    let filter = RuleQuery::read(&saved, viewer)?;
    let scope = Scope::new(state, viewer);
    let mut page = load_rule_list(state, &scope, viewer, "all").await?;
    let rules = std::mem::take(&mut page.rules);
    let mut rules: Vec<_> = rules
        .into_iter()
        .filter(|rule| {
            let active = !rule.is_disabled && page.has_valid_author(rule);
            (filter.authors.is_empty() || filter.authors.contains(&rule.author_phid))
                && (filter.rule_types.is_empty() || filter.rule_types.contains(&rule.rule_type))
                && (filter.content_types.is_empty()
                    || filter.content_types.contains(&rule.content_type))
                && filter.disabled.is_none_or(|disabled| rule.is_disabled == disabled)
                // `isDisabled = !active` in SQL, then the authors.
                && filter
                    .active
                    .is_none_or(|wanted| if wanted { active } else { rule.is_disabled })
        })
        .collect();
    if filter.oldest {
        rules.reverse();
    }
    page.rules = rules;
    let mut controls = controls(state, viewer, "").await?;
    for control in &mut controls {
        match control {
            Control::Tokenizer { name, tokens, .. } => {
                *tokens =
                    crate::search_form::user_tokens(state, viewer, &saved.list(name)?).await?;
            }
            Control::Checkboxes { name, boxes, .. } => {
                let checked = saved.list(name.trim_end_matches("[]"))?;
                for (value, _, on) in boxes.iter_mut() {
                    *on = checked.contains(value);
                }
            }
            Control::Select { name, value, .. } => {
                *value = if name == "order" {
                    saved.order()?
                } else {
                    Some(match saved.three_state(name)? {
                        None => String::new(),
                        Some(true) => "true".to_owned(),
                        Some(false) => "false".to_owned(),
                    })
                };
            }
            _ => {}
        }
    }
    // `$user->isLoggedIn()`: visitors get no "Save Query".
    if let Some(last) = controls.last_mut()
        && !viewer.is_anonymous()
    {
        *last = crate::search_form::save_query_button(key);
    }
    render_rules(
        state,
        viewer,
        headers,
        (path, &base, cursor),
        page,
        ("advanced", "Advanced Search", controls),
        search_page::Saved {
            key: Some(key.to_owned()),
            name,
            from_request,
            ..search_page::Saved::default()
        },
    )
    .await
}

/// A rule of `HeraldRuleListView::newObjectList()`: its type, author,
/// status and adapter; `handles` has the authors of personal rules.
pub(super) fn rule_item(
    resources: &mut Resources,
    rule: &phab_app_herald::web::RuleRow,
    handles: &std::collections::HashMap<Phid, crate::hovercard::Handle>,
    valid_author: bool,
) -> ObjectItem {
    let mut item = ObjectItem {
        object_name: Some(rule.monogram()),
        header: rule.name.clone(),
        href: Some(format!("/{}", rule.monogram())),
        ..ObjectItem::default()
    };
    match rule.rule_type.as_str() {
        "personal" => {
            item.icons
                .push(("fa-user".to_owned(), "Personal Rule".to_owned()));
            let link = handles
                .get(&rule.author_phid)
                .map(|handle| crate::hovercard::handle_link(resources, handle, false))
                .unwrap_or_default();
            item.bylines.push(format!("Authored by {link}"));
        }
        "object" => item
            .icons
            .push(("fa-briefcase".to_owned(), "Object Rule".to_owned())),
        _ => item
            .icons
            .push(("fa-globe".to_owned(), "Global Rule".to_owned())),
    }
    if rule.is_disabled {
        item.disabled = true;
        item.icons
            .push(("fa-lock grey".to_owned(), "Disabled".to_owned()));
    } else if !valid_author {
        item.disabled = true;
        item.icons
            .push(("fa-user grey".to_owned(), "Author Not Active".to_owned()));
    }
    item.attributes.push(Attribute::Html(escape(&format!(
        "Affects: {}",
        adapter_name(&rule.content_type).unwrap_or_default()
    ))));
    item
}

/// `PhabricatorObjectHandle::renderLink()`: the full name, struck when the
/// object is closed.
pub(super) fn handle_link(handle: &crate::harbormaster::Handle) -> String {
    let class = if handle.closed {
        "phui-handle handle-status-closed"
    } else {
        "phui-handle"
    };
    format!(
        "<a href=\"{}\" class=\"{class}\">{}</a>",
        escape(handle.uri.as_deref().unwrap_or_default()),
        escape(&handle.full_name)
    )
}

/// `newInternalCursorFromExternalCursor()`, which loads the cursor's
/// transcript as the viewer: PHP explains one they can't see.
async fn check_cursor<S: WebState>(state: &S, scope: &Scope, after: i64) -> Result<(), PageError> {
    let cursor = phab_app_herald::web::transcripts(state.database(), Some(after + 1), 1)
        .await?
        .into_iter()
        .find(|row| row.id == after)
        .ok_or(PageError::Fallback("cursors the viewer can't load"))?;
    let object = Phid::new(cursor.object_phid.as_str());
    let handles = super::load_handles(state, scope, std::slice::from_ref(&object)).await?;
    if handles
        .get(&object)
        .is_none_or(|handle| handle.uri.is_none())
    {
        return Err(super::transcript::view_rejection(
            state,
            crate::error_pages::Controller::new(&HERALD_DIALOG, "/herald/")
                .with_crumb("Transcripts", Some("/herald/transcript/")),
        )
        .await);
    }
    Ok(())
}

/// `renderResultList()`: an item per transcript.
fn transcript_items(
    chrome: &crate::phui::page::Chrome,
    page: &super::lists::TranscriptPage,
) -> Result<Vec<ObjectItem>, PageError> {
    let mut items = Vec::new();
    for row in &page.rows {
        let handle = page
            .handles
            .get(&Phid::new(row.object_phid.as_str()))
            .ok_or(PageError::Fallback(
                "transcripts of objects Rust can't load",
            ))?;
        let mut item = ObjectItem {
            object_name: Some(row.id.to_string()),
            header_html: Some(format!(
                "<a href=\"/herald/transcript/{}/\">View Full Transcript</a>",
                row.id
            )),
            ..ObjectItem::default()
        };
        if row.dry_run {
            item.attributes.push(Attribute::Html("Dry Run".to_owned()));
        }
        item.attributes.push(Attribute::Html(handle_link(handle)));
        #[expect(
            clippy::cast_possible_truncation,
            reason = "PHP's `(int)` of the milliseconds"
        )]
        let milliseconds = (1000.0 * row.duration) as i64;
        item.attributes.push(Attribute::Html(format!(
            "{} ms",
            super::lists::thousands(milliseconds)
        )));
        item.icons
            .push(("none".to_owned(), escape(&chrome.datetime(row.time))));
        items.push(item);
    }
    Ok(items)
}

/// `/herald/transcript/` (`key` is `None`) or
/// `/herald/transcript/query/all/` in the Phabricator style, with its next
/// pages (`?after=`).
pub(crate) async fn render_transcripts<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    path: &str,
    key: Option<&str>,
    query: Option<&str>,
) -> Result<Response, PageError> {
    if let Some(reason) = crate::phui::page::unsupported_request(query) {
        return Err(PageError::Fallback(reason));
    }
    // `?after=` and `?before=`: the pager's pages.
    let (cursor, base) = search_page::PageCursor::parse_on(path, key, query)?;
    let (key, title) = TRANSCRIPT_ENGINE.check(state, viewer, key, None).await?;
    let scope = Scope::new(state, viewer);
    let errors = search_page::invalid_cursor(
        state,
        cursor,
        ("herald", "herald_transcript"),
        "HeraldTranscriptQuery",
    )
    .await?;
    let loaded = if errors.is_empty() {
        if let Some(cursor) = cursor {
            let id =
                i64::try_from(cursor.id()).map_err(|_| PageError::Fallback("an unusual cursor"))?;
            check_cursor(state, &scope, id).await?;
        }
        Some(super::lists::load_transcript_paged(state, &scope, cursor).await?)
    } else {
        None
    };
    let frame = search_page::Frame::load(state, viewer, headers).await?;

    let resources = Resources::new(0);
    let (items, pager) = match &loaded {
        Some((sliced, page)) => (
            transcript_items(&frame.chrome, page)?,
            search_page::Pager::from_paged(&base, cursor, sliced, |row| row.id),
        ),
        None => (Vec::new(), None),
    };
    let query = search_page::Query {
        key,
        title,
        controls: vec![
            Control::Text {
                label: "Object Monograms".to_owned(),
                name: "objectMonograms".to_owned(),
                value: Some(String::new()),
                placeholder: None,
            },
            Control::Text {
                label: "Transcript IDs".to_owned(),
                name: "ids".to_owned(),
                value: Some(String::new()),
                placeholder: None,
            },
            Control::Submit {
                value: "Search".to_owned(),
            },
        ],
        crumb_actions: Vec::new(),
        result_actions: Vec::new(),
        table: false,
        new_user: false,
        application_menu: None,
        pager,
        results: Box::new(move |resources: &mut Resources| {
            ObjectList {
                items,
                no_data: Some("No transcripts found.".to_owned()),
                ..ObjectList::default()
            }
            .render(resources)
        }),
    };
    search_page::render_errors(
        state,
        viewer,
        headers,
        path,
        &TRANSCRIPT_ENGINE,
        &frame,
        resources,
        query,
        errors,
    )
}

/// The results of a query panel of `HeraldRuleSearchEngine` (a builtin
/// query `key`, for a logged-in viewer): the first page of the panel's
/// limit (`limit`, or the engine's page size) of the rules the viewer can
/// see, as `HeraldRuleListView::newObjectList()` lists them, and whether
/// there are more.
pub(crate) async fn panel_results<S: WebState>(
    state: &S,
    viewer: &WebUser,
    resources: &mut Resources,
    key: &str,
    limit: Option<usize>,
) -> Result<(Vec<ObjectItem>, bool), PageError> {
    let key = ENGINE
        .builtin(Some(key))
        .ok_or(PageError::Fallback("the results of saved queries"))?
        .0;
    let scope = Scope::new(state, viewer);
    let page = load_rule_list(state, &scope, viewer, key).await?;
    let sliced = search_page::page_list(
        &page.rules,
        |rule| rule.id,
        None,
        limit.unwrap_or(crate::search_form::PAGE_SIZE),
    )?;
    let authors: Vec<Phid> = sliced
        .items
        .iter()
        .filter(|rule| rule.rule_type == "personal")
        .map(|rule| rule.author_phid.clone())
        .collect();
    let handles = crate::hovercard::load_handles(state, viewer, &authors).await?;
    if authors.iter().any(|author| !handles.contains_key(author)) {
        return Err(PageError::Fallback("rule authors Rust can't render"));
    }
    let items = sliced
        .items
        .iter()
        .map(|rule| rule_item(resources, rule, &handles, page.has_valid_author(rule)))
        .collect();
    Ok((items, sliced.next.is_some()))
}
