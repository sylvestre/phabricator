//! `/help/documentation/<class>/` (`PhabricatorHelpDocumentationController`)
//! and `/help/keyboardshortcut/` (`PhabricatorHelpKeyboardShortcutController`):
//! the shortcut dialog PHP's pages open with a workflow request, and the
//! dialog as a page.

use std::fmt::Write as _;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::Response;
use serde_json::Value;

use super::{Body, Item, List, PageBuilder, Section, Table, catalog, no_query};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::login::request::LoginRequest;
use crate::phui::layout::Tab;
use crate::phui::views::{Crumb, Dialog, LazyHtml};
use crate::state::WebState;
use crate::viewer::WebUser;

/// `PhabricatorHelpApplication`.
pub(crate) const APPLICATION: &str = "PhabricatorHelpApplication";

/// `GET /help/documentation/<class>/`.
pub(crate) async fn documentation<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    style: crate::style::Style,
    Path(class): Path<String>,
    (uri, headers): (Uri, axum::http::HeaderMap),
) -> Result<axum::response::Response, PageError> {
    use axum::response::IntoResponse as _;
    // A logged-out visitor: the Phabricator style only.
    if style != crate::style::Style::Phabricator {
        viewer.require_logged_in()?;
    }
    viewer.require_application(&*state, APPLICATION).await?;
    no_query(&uri)?;
    let state = state.as_ref();
    let application = catalog::application(&class).ok_or(PageError::NotFound)?;
    if !viewer
        .can_view_applications(state, &[class.as_str()])
        .await?
        .first()
        .copied()
        .unwrap_or(false)
    {
        return Err(PageError::NotFound);
    }
    if style == crate::style::Style::Phabricator {
        return documentation_phabricator(state, &viewer, &headers, application).await;
    }
    // `getHelpMenuItems()`, without its leading divider.
    let items = application
        .help_articles
        .iter()
        .map(|article| Item {
            name: article.name.clone(),
            uri: Some(article.href.clone()),
            ..Item::default()
        })
        .collect();
    Ok(PageBuilder::new(format!("{} Help", application.name))
        .icon("fa-book")
        .section(Section::untitled(Body::List(List {
            items,
            empty: "No data available.".to_owned(),
        })))
        .build(state, &viewer, &uri)
        .into_response())
}

/// `PhabricatorHelpApplication`, as the chrome of its pages: it has no
/// URI.
const HELP: crate::phui::page::Application = crate::phui::page::Application {
    class: APPLICATION,
    name: "Help",
    icon: "fa-puzzle-piece",
    glyph: "",
    searchable: false,
    help: &[],
};

/// `GET /help/documentation/<class>/` in the Phabricator style: the
/// object list of `getHelpMenuItems()`, whose divider (not a label) is an
/// empty item before the articles.
async fn documentation_phabricator<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &axum::http::HeaderMap,
    application: &catalog::Application,
) -> Result<axum::response::Response, PageError> {
    use crate::phui::page::{self, Chrome};
    use crate::phui::views::{Crumb, ObjectItem, ObjectList};
    let chrome = Chrome::load(state, viewer, headers).await?;
    let mut items = Vec::new();
    if !application.help_articles.is_empty() {
        items.push(ObjectItem::default());
    }
    items.extend(application.help_articles.iter().map(|article| ObjectItem {
        header: article.name.clone(),
        href: Some(article.href.clone()),
        ..ObjectItem::default()
    }));
    let mut resources = crate::phui::Resources::new(0);
    let list = ObjectList {
        items,
        ..ObjectList::default()
    }
    .render(&mut resources);
    let title = format!("{} Help", application.name);
    let page = page::Page {
        title: title.clone(),
        application: &HELP,
        crumb_actions: Vec::new(),
        crumbs: vec![
            Crumb {
                name: HELP.name.to_owned(),
                href: Some(String::new()),
                icon: Some(HELP.icon.to_owned()),
            },
            Crumb {
                name: title,
                href: None,
                icon: None,
            },
        ],
        crumbs_border: false,
        nav: None,
        application_menu: Vec::new(),
        classes: Vec::new(),
    };
    let html = chrome.render(&mut resources, state.config(), &page, &list, headers)?;
    Ok(page::html_response(
        state.config(),
        headers,
        state.now(),
        html,
    ))
}

/// The groups of the shortcut dialog, in order: key, name and icon.
const GROUPS: [(&str, &str, &str); 6] = [
    ("default", "Page Shortcuts", "fa-keyboard-o"),
    ("diff-nav", "Diff Navigation", "fa-arrows"),
    ("diff-vis", "Hiding Content", "fa-eye-slash"),
    ("inline", "Editing Inline Comments", "fa-pencil"),
    ("xactions", "Comments", "fa-comments-o"),
    ("global", "Global Shortcuts", "fa-globe"),
];

/// How keys are shown.
fn stroke(key: &str) -> &str {
    match key {
        "left" => "\u{2190}",
        "right" => "\u{2192}",
        "up" => "\u{2191}",
        "down" => "\u{2193}",
        "return" => "\u{23ce}",
        "tab" => "\u{21e5}",
        "delete" => "\u{232b}",
        other => other,
    }
}

/// A shortcut of the `keys` parameter.
struct Shortcut {
    keys: Vec<String>,
    description: String,
    /// The index of its group in [`GROUPS`].
    group: usize,
}

/// The shortcuts of the `keys` parameter (JSON), with the one PHP adds
/// for "Esc": a list of objects with a list of strings as `keys`, a
/// string as `description` and `group` a string or absent, as the pages'
/// `JX.KeyboardShortcut`s send them. Others go to PHP (its notices and
/// casts, and its 400 for text which isn't JSON).
fn shortcuts(keys: Option<&str>) -> Result<Vec<Shortcut>, PageError> {
    let Some(keys) = keys else {
        return Err(PageError::Fallback("keyboard shortcuts without keys"));
    };
    let list = match serde_json::from_str::<Value>(keys) {
        Ok(Value::Array(list)) => list,
        Ok(_) => {
            return Err(PageError::Fallback(
                "keyboard shortcuts which aren't a list",
            ));
        }
        // PHP's 400.
        Err(_) => return Err(PageError::Fallback("keyboard shortcuts which aren't JSON")),
    };
    let unusual = || PageError::Fallback("an unusual keyboard shortcut");
    let mut shortcuts = Vec::new();
    for shortcut in &list {
        let shortcut = shortcut.as_object().ok_or_else(unusual)?;
        let keys = shortcut
            .get("keys")
            .and_then(Value::as_array)
            .ok_or_else(unusual)?
            .iter()
            .map(|key| key.as_str().map(str::to_owned).ok_or_else(unusual))
            .collect::<Result<Vec<_>, _>>()?;
        let description = shortcut
            .get("description")
            .and_then(Value::as_str)
            .ok_or_else(unusual)?
            .to_owned();
        let group = match shortcut.get("group") {
            None | Some(Value::Null) => "",
            Some(Value::String(group)) => group.as_str(),
            Some(_) => return Err(unusual()),
        };
        shortcuts.push(Shortcut {
            keys,
            description,
            group: GROUPS
                .iter()
                .position(|(key, _, _)| *key == group)
                .unwrap_or(0),
        });
    }
    shortcuts.push(Shortcut {
        keys: vec!["Esc".to_owned()],
        description: "Close any dialog, including this one.".to_owned(),
        group: GROUPS.len() - 1,
    });
    Ok(shortcuts)
}

/// The dialog of `PhabricatorHelpKeyboardShortcutController`: a vertical
/// tab group of the groups which have shortcuts, each a table.
fn shortcut_dialog(shortcuts: Vec<Shortcut>) -> Dialog {
    let mut rows = vec![String::new(); GROUPS.len()];
    for shortcut in shortcuts {
        let strokes = shortcut
            .keys
            .iter()
            .map(|key| {
                format!(
                    "<span class=\"keyboard-shortcut-key\">{}</span>",
                    escape(stroke(key))
                )
            })
            .collect::<Vec<_>>()
            .join(" or ");
        let _ = write!(
            rows[shortcut.group],
            "<tr><th>{strokes}</th><td>{}</td></tr>",
            escape(&shortcut.description)
        );
    }
    let children = LazyHtml(Arc::new(move |resources| {
        let tabs = GROUPS
            .iter()
            .zip(&rows)
            .filter(|(_, rows)| !rows.is_empty())
            .map(|((key, name, icon), rows)| {
                let table = format!("<table class=\"keyboard-shortcut-help\">{rows}</table>");
                (
                    Tab {
                        key: (*key).to_owned(),
                        name: (*name).to_owned(),
                        content: Box::new(move |_: &mut crate::phui::Resources| table),
                        color: None,
                    },
                    *icon,
                )
            })
            .collect::<Vec<_>>();
        let selected = tabs
            .first()
            .map(|(tab, _)| tab.key.clone())
            .unwrap_or_default();
        crate::phui::layout::vertical_tab_group(resources, tabs, &selected)
    }));
    Dialog {
        title: "Keyboard Shortcuts".to_owned(),
        submit_uri: Some("/help/keyboardshortcut/".to_owned()),
        width_full: true,
        flush: true,
        children: Some(children),
        cancel_uri: "#".to_owned(),
        cancel_text: "Close".to_owned(),
        ..Dialog::default()
    }
}

/// `GET /help/keyboardshortcut/?keys=<json>`, and the workflow requests
/// of PHP's pages (`JX.KeyboardShortcut`'s "?", the keys posted): the
/// dialog, or in the Phabricator style the dialog as a page. The modern
/// style shows the shortcuts as tables.
pub(crate) async fn keyboard_shortcuts<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicPostViewer(viewer): crate::viewer::PublicPostViewer,
    style: crate::style::Style,
    (method, uri, headers): (Method, Uri, HeaderMap),
    body: Bytes,
) -> Result<Response, PageError> {
    use axum::response::IntoResponse as _;
    // A logged-out visitor: the Phabricator style only.
    if style != crate::style::Style::Phabricator {
        viewer.require_logged_in()?;
    }
    viewer.require_application(&*state, APPLICATION).await?;
    let state = state.as_ref();
    let request = LoginRequest::new(method.clone(), uri.clone(), headers.clone(), &body);
    // `phutil_json_decode()` of a missing or empty `keys`: PHP's
    // `Aphront400Response`, to pages and workflows alike.
    let missing_keys = request.str("keys").is_none_or(str::is_empty);
    if crate::workflow::is_workflow(&request) {
        if missing_keys {
            return Ok(crate::flags::bad_request(state, &headers));
        }
        let dialog = shortcut_dialog(shortcuts(request.str("keys"))?);
        return crate::workflow::dialog(state, &viewer, &request, &dialog).await;
    }
    if method != Method::GET {
        return Err(PageError::Fallback("posts which aren't workflow requests"));
    }
    if style == crate::style::Style::Phabricator {
        if let Some(reason) = crate::phui::page::unsupported_request(uri.query()) {
            return Err(PageError::Fallback(reason));
        }
        if request.exists("__dialog__") {
            return Err(PageError::Fallback("dialogs of the dialog parameter"));
        }
        if missing_keys {
            return Ok(crate::flags::bad_request(state, &headers));
        }
        let dialog = shortcut_dialog(shortcuts(request.str("keys"))?);
        let crumbs = vec![Crumb {
            name: HELP.name.to_owned(),
            href: Some(String::new()),
            icon: Some(HELP.icon.to_owned()),
        }];
        return crate::revision_edit_page::application_dialog_page(
            state,
            &viewer,
            &headers,
            &dialog,
            (&HELP, crumbs),
        )
        .await;
    }
    let mut keys = None;
    for (name, value) in form_urlencoded::parse(uri.query().unwrap_or_default().as_bytes()) {
        match name.as_ref() {
            "keys" => keys = Some(value.into_owned()),
            _ => return Err(PageError::Fallback("a workflow request")),
        }
    }
    let shortcuts = match keys.as_deref() {
        None => shortcuts(Some("[]"))?,
        keys => shortcuts(keys)?,
    };
    let mut rows: Vec<Vec<Vec<String>>> = vec![Vec::new(); GROUPS.len()];
    for shortcut in &shortcuts {
        let strokes = shortcut
            .keys
            .iter()
            .map(|key| format!("<kbd>{}</kbd>", escape(stroke(key))))
            .collect::<Vec<_>>()
            .join(" or ");
        rows[shortcut.group].push(vec![strokes, escape(&shortcut.description)]);
    }
    let mut page = PageBuilder::new("Keyboard Shortcuts").icon("fa-keyboard-o");
    for ((_, name, _), rows) in GROUPS.iter().zip(rows) {
        if rows.is_empty() {
            continue;
        }
        page = page.section(Section::new(
            *name,
            Body::Table(Table {
                headers: vec!["Keys", "Action"],
                rows,
                empty: String::new(),
            }),
        ));
    }
    Ok(page.build(state, &viewer, &uri).into_response())
}
