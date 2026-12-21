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
pub(super) const ENGINE: Engine = Engine {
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
pub(crate) async fn render<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    path: &str,
    key: Option<&str>,
    query: Option<&str>,
) -> Result<Response, PageError> {
    // `?after=` and `?before=`: the pager's pages.
    let (cursor, base) = search_page::PageCursor::parse_on(path, key, query)?;
    let (key, title) = ENGINE.check(state, viewer, key, None).await?;
    let scope = Scope::new(state, viewer);
    let errors =
        search_page::invalid_cursor(state, cursor, ("herald", "herald_rule"), "HeraldRuleQuery")
            .await?;
    let mut page = load_rule_list(state, &scope, viewer, key).await?;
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
    let pager = search_page::Pager::from_paged(&base, cursor, &sliced, |rule| rule.id);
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
    let controls = controls(state, viewer, key).await?;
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
        crumb_actions: vec![CrumbAction {
            name: "Create Herald Rule".to_owned(),
            href: "/herald/create/".to_owned(),
            icon: Some("fa-plus-square".to_owned()),
            workflow: false,
            disabled: false,
        }],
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
    search_page::render_errors(
        state, viewer, headers, path, &ENGINE, &frame, resources, query, errors,
    )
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
