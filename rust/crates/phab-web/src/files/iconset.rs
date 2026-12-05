//! `/file/iconset/<key>/select/` (`PhabricatorFileIconSetSelectController`):
//! the icon picker of PHP's forms (projects, users, dashboards, profile
//! menu items).
//!
//! A form post naming an icon of the set gets PHP's Ajax answer, byte for
//! byte: the icon's key and how the control shows it (a `PHUIIconView`
//! and the label, with the icon's metadata and static resources). The
//! dialog itself is shown as a page.
//!
//! In the Phabricator style, the dialog is PHP's as a page, under the
//! Files crumb ([`phabricator_dialog()`]).
//!
//! Left to PHP (`421`): the Calendar icons (the application is dropped),
//! project icons configured with values which aren't strings, the dialog
//! in a workflow (Ajax) request, posts with an invalid CSRF token (PHP's
//! error dialog), viewers with another language or postprocessor
//! (`hovercard::viewer_time_zone()`) and unusual metadata blocks; in the
//! Phabricator style, query strings (a selected icon).

use std::fmt::Write as _;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};

use super::{APPLICATION, FileDialog};
use crate::celerity::{self, Resources};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::login::request::LoginRequest;
use crate::response::Page;
use crate::shell::Shell;
use crate::state::WebState;
use crate::style::Style;
use crate::viewer::WebUser;
use crate::{datasource, hovercard};

/// An icon of a set (`PhabricatorIconSetIcon`).
struct Icon {
    key: String,
    /// The Font Awesome class.
    class: String,
    label: String,
    disabled: bool,
}

/// A set (`PhabricatorIconSet`): its title and icons.
struct IconSet {
    title: &'static str,
    icons: Vec<Icon>,
}

/// Icons whose key is the Font Awesome class.
fn plain(icons: &[(&str, &str, &str)]) -> Vec<Icon> {
    icons
        .iter()
        .map(|(key, icon, label)| Icon {
            key: (*key).to_owned(),
            class: (*icon).to_owned(),
            label: (*label).to_owned(),
            disabled: false,
        })
        .collect()
}

/// `PhabricatorPeopleIconSet`.
const PEOPLE: &[(&str, &str, &str)] = &[
    ("person", "fa-user", "User"),
    ("engineering", "fa-code", "Engineering"),
    ("operations", "fa-space-shuttle", "Operations"),
    ("resources", "fa-heart", "Resources"),
    ("camera", "fa-camera-retro", "Design"),
    ("music", "fa-headphones", "Musician"),
    ("spy", "fa-user-secret", "Spy"),
    ("android", "fa-android", "Bot"),
    ("relationships", "fa-glass", "Relationships"),
    ("administration", "fa-fax", "Administration"),
    ("security", "fa-shield", "Security"),
    ("logistics", "fa-truck", "Logistics"),
    ("research", "fa-flask", "Research"),
    ("analysis", "fa-bar-chart-o", "Analysis"),
    ("executive", "fa-angle-double-up", "Executive"),
    ("animal", "fa-paw", "Animal"),
];

/// `PhabricatorProfileMenuItemIconSet`.
const MENU_ITEMS: &[(&str, &str, &str)] = &[
    ("link", "fa-link", "Link"),
    ("maniphest", "fa-anchor", "Maniphest"),
    ("feed", "fa-newspaper-o", "Feed"),
    ("phriction", "fa-book", "Phriction"),
    ("conpherence", "fa-comments", "Conpherence"),
    ("differential", "fa-cog", "Differential"),
    ("diffusion", "fa-code", "Diffusion"),
    ("calendar", "fa-calendar", "Calendar"),
    ("create", "fa-plus", "Create"),
];

/// `PhabricatorDashboardIconSet`: the key is the icon.
const DASHBOARDS: &[(&str, &str)] = &[
    ("fa-home", "Home"),
    ("fa-dashboard", "Dashboard"),
    ("fa-th-large", "Blocks"),
    ("fa-columns", "Columns"),
    ("fa-bookmark", "Page Saver"),
    ("fa-book", "Knowledge"),
    ("fa-bomb", "Kaboom"),
    ("fa-pie-chart", "Apple Blueberry"),
    ("fa-bar-chart", "Serious Business"),
    ("fa-briefcase", "Project"),
    ("fa-bell", "Ding Ding"),
    ("fa-credit-card", "Plastic Debt"),
    ("fa-code", "PHP is Life"),
    ("fa-sticky-note", "To Self"),
    ("fa-newspaper-o", "Stay Woke"),
    ("fa-server", "Metallica"),
    ("fa-hashtag", "Corned Beef"),
    ("fa-anchor", "Tasks"),
    ("fa-calendar", "Calendar"),
    ("fa-compass", "Wayfinding"),
    ("fa-futbol-o", "Sports"),
    ("fa-flag", "Flag"),
    ("fa-ship", "Water Vessel"),
    ("fa-feed", "Wireless"),
    ("fa-bullhorn", "Announcement"),
];

/// `PhabricatorIconSet::getIconSetByKey()`: `Ok(None)` for PHP's 404.
fn icon_set(config: &phab_core::Config, key: &str) -> Result<Option<IconSet>, PageError> {
    Ok(Some(match key {
        "people" => IconSet {
            title: "Choose User Icon",
            icons: plain(PEOPLE),
        },
        "profilemenuitem" => IconSet {
            title: "Choose Item Icon",
            icons: plain(MENU_ITEMS),
        },
        "dashboards" => IconSet {
            title: "Choose Dashboard Icon",
            icons: DASHBOARDS
                .iter()
                .map(|(icon, label)| Icon {
                    key: (*icon).to_owned(),
                    class: (*icon).to_owned(),
                    label: (*label).to_owned(),
                    disabled: false,
                })
                .collect(),
        },
        "projects" => IconSet {
            title: "Choose Project Icon",
            icons: phab_app_project::web::set_icons(config)
                .ok_or(PageError::Fallback("unusual project icons"))?
                .into_iter()
                .map(|icon| Icon {
                    key: icon.key,
                    class: icon.icon,
                    label: icon.label,
                    disabled: icon.disabled,
                })
                .collect(),
        },
        "calendar" => return Err(PageError::Fallback("the Calendar icons")),
        _ => return Ok(None),
    }))
}

/// Whether the post is `isFormPost()` with a valid CSRF token, from the
/// form or the header Javelin sends.
fn check_csrf<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
) -> Result<(), PageError> {
    let token = request
        .nonempty_str("__csrf__")
        .or_else(|| request.header(axum::http::HeaderName::from_static("x-phabricator-csrf")))
        .unwrap_or_default();
    if viewer.is_valid_csrf_token(token, state.now())? {
        Ok(())
    } else {
        Err(PageError::Fallback("invalid CSRF tokens"))
    }
}

/// `GET|POST /file/iconset/{key}/select/`.
#[expect(clippy::too_many_arguments, reason = "the request's extractors")]
pub(crate) async fn select<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    style: Style,
    Path(key): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    viewer.require_application(state, APPLICATION).await?;
    let set = icon_set(state.config(), &key)?.ok_or(PageError::NotFound)?;
    let request = LoginRequest::new(method, uri.clone(), headers.clone(), &body);
    let selected = request.str("icon").unwrap_or_default().to_owned();
    let is_form_post =
        request.is_post() && request.exists("__form__") && !request.exists("__getmethod__");
    if is_form_post {
        check_csrf(state, &viewer, &request)?;
        if let Some(icon) = set.icons.iter().find(|icon| icon.key == selected) {
            return answer(state, &viewer, &request, &headers, icon).await;
        }
    }
    if request.exists("__ajax__") && !request.exists("__quicksand__") {
        return Err(PageError::Fallback("a workflow request"));
    }
    if request.exists("__quicksand__") {
        return Err(PageError::Fallback("a Quicksand request"));
    }
    if style == Style::Phabricator {
        if request.is_post() || uri.query().is_some() {
            return Err(PageError::Fallback("query parameters"));
        }
        return phabricator_dialog(state, &viewer, &headers, &set, uri.path()).await;
    }

    // The dialog: the icons, without the disabled ones unless selected.
    let mut buttons = String::from("<div class=\"icon-grid\">");
    for icon in &set.icons {
        let is_selected = icon.key == selected;
        if icon.disabled && !is_selected {
            continue;
        }
        let _ = write!(
            buttons,
            "<button class=\"icon-button{}\" name=\"icon\" value=\"{}\" type=\"submit\" \
             title=\"{label}\"><span class=\"fa {}\" aria-hidden=\"true\"></span> \
             Choose &quot;{label}&quot; Icon</button>",
            if is_selected { " selected" } else { "" },
            escape(&icon.key),
            escape(&icon.class),
            label = escape(&icon.label),
        );
    }
    buttons.push_str("</div>");
    let current = uri.path_and_query().map_or("/", |path| path.as_str());
    let shell = Shell::for_user(state.config(), &viewer, set.title, current);
    let dialog = FileDialog::new(shell, set.title, uri.path(), ("Cancel", "/")).body(buttons);
    Ok(Page(dialog).into_response())
}

/// Files, as the dialog's page shows it: PHP's title has no glyph.
const FILES_DIALOG: crate::phui::page::Application = crate::phui::page::Application {
    glyph: "",
    ..super::search::FILES
};

/// The dialog in the Phabricator style, as a page: the buttons of the
/// icons (without the disabled ones), a line break after each row of a
/// square grid, with their labels as tooltips.
async fn phabricator_dialog<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    set: &IconSet,
    path: &str,
) -> Result<Response, PageError> {
    use crate::phui::{Attrs, javelin_tag, javelin_tag_lazy};

    let mut resources = crate::phui::Resources::new(0);
    resources.require("phui-icon-set-selector-css");
    resources.init_behavior("phabricator-tooltips");
    // `ceil(sqrt(count($icons)))`, of all the icons.
    let mut breakpoint = 1;
    while breakpoint * breakpoint < set.icons.len() {
        breakpoint += 1;
    }
    let mut buttons = String::new();
    let mut shown = 0;
    for icon in set.icons.iter().filter(|icon| !icon.disabled) {
        let aural = javelin_tag(
            &mut resources,
            "span",
            Attrs::new().with("aural", true),
            Some(&escape(&format!("Choose \"{}\" Icon", icon.label))),
        );
        let class = icon.class.clone();
        buttons.push_str(&javelin_tag_lazy(
            &mut resources,
            "button",
            Attrs::new()
                .with("class", "icon-button")
                .with("name", "icon")
                .with("value", icon.key.as_str())
                .with("type", "submit")
                .with("sigil", "has-tooltip")
                .with("meta", crate::phui::A::Meta(json!({ "tip": icon.label }))),
            move |resources| {
                Some(format!(
                    "{aural}{}",
                    crate::phui::views::Icon::new(class).render(resources)
                ))
            },
        ));
        shown += 1;
        if shown % breakpoint == 0 {
            buttons.push_str("<br />");
        }
    }
    let buttons = format!("<div class=\"icon-grid\">{buttons}</div>");
    let dialog = crate::phui::views::Dialog {
        title: set.title.to_owned(),
        submit_uri: Some(path.to_owned()),
        children: Some(crate::phui::views::LazyHtml(Arc::new(move |_| {
            buttons.clone()
        }))),
        cancel_uri: "/".to_owned(),
        cancel_text: "Cancel".to_owned(),
        ..crate::phui::views::Dialog::default()
    };
    let crumbs = vec![crate::phui::views::Crumb {
        name: "Files".to_owned(),
        href: Some("/file/".to_owned()),
        icon: Some("fa-file".to_owned()),
    }];
    crate::revision_edit_page::application_dialog_page_in(
        state,
        viewer,
        headers,
        (resources, &dialog),
        (&FILES_DIALOG, crumbs),
        None,
    )
    .await
}

/// The Ajax answer to a chosen icon: its key, and
/// `renderIconForControl()`.
async fn answer<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
    headers: &HeaderMap,
    icon: &Icon,
) -> Result<Response, PageError> {
    // English and the default postprocessor, as for hovercards.
    hovercard::viewer_time_zone(state, viewer).await?;
    let block =
        hovercard::metadata_block(request.str("__metablock__").map(str::to_owned).as_ref())?;
    let map = celerity::load().ok_or(PageError::Fallback("a Celerity map Rust can't read"))?;
    let mut resources = Resources::new(block);
    let display = format!(
        "<span>{} {}</span>",
        hovercard::icon_html(&mut resources, &icon.class, None),
        escape(&icon.label)
    );
    let answer = resources
        .ajax_answer(
            &map,
            state.config(),
            "default",
            json!({"value": icon.key, "display": display}),
        )
        .ok_or(PageError::Fallback(
            "resources missing from the Celerity map",
        ))?;
    let body = format!(
        "for (;;);{}",
        phab_conduit::json::encode(&Value::Object(answer))
    );
    Ok(datasource::ajax_response(state, headers, body))
}
