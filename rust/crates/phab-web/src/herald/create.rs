//! `/herald/new/` and `/herald/create/` (`HeraldNewController`): choosing
//! what a new rule is about, then its type; a global or personal rule goes
//! on to the rule editor (`/herald/edit/?content_type=...&rule_type=...`).
//! Object rules, which ask for their object, are left to PHP.

use std::fmt::Write as _;
use std::sync::Arc;

use askama::Template;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Method, Uri};
use axum::response::{IntoResponse, Response};

use super::APPLICATION;
use crate::error::PageError;
use crate::harbormaster;
use crate::login::request::LoginRequest;
use crate::response::Page;
use crate::shell::Shell;
use crate::state::WebState;
use crate::style::Style;
use crate::viewer::{UsersOnly, WebUser};

/// A Herald adapter, as the menus describe it.
pub(crate) struct Adapter {
    /// `getAdapterContentType()`.
    pub(crate) content_type: &'static str,
    /// `getAdapterContentName()`.
    pub(crate) name: &'static str,
    /// `getAdapterContentDescription()`, whose lines the menu breaks.
    description: &'static str,
    /// `getAdapterApplicationClass()`.
    pub(crate) application: &'static str,
    /// `getAdapterContentIcon()`: the application's icon.
    icon: &'static str,
    /// `supportsRuleType()`: global, object, personal.
    rule_types: &'static [&'static str],
}

/// Every adapter (`HeraldAdapter::getAllAdapters()`).
pub(crate) const ADAPTERS: &[Adapter] = &[
    Adapter {
        content_type: "commit",
        name: "Commits",
        description: "React to new commits appearing in tracked repositories.\nCommit rules can \
                      send email, flag commits, trigger audits, and run build plans.",
        application: "PhabricatorDiffusionApplication",
        icon: "fa-code",
        rule_types: &["global", "object", "personal"],
    },
    Adapter {
        content_type: "PhabricatorProjectHeraldAdapter",
        name: "Projects",
        description: "React to projects being created or updated.",
        application: "PhabricatorProjectApplication",
        icon: "fa-briefcase",
        rule_types: &["global", "personal"],
    },
    Adapter {
        content_type: "PhabricatorMailOutboundMailHeraldAdapter",
        name: "Outbound Mail",
        description: "Route outbound email.",
        application: "PhabricatorMetaMTAApplication",
        icon: "fa-send",
        rule_types: &["global", "personal"],
    },
    Adapter {
        content_type: "PhabricatorCalendarEventHeraldAdapter",
        name: "Calendar Events",
        description: "React to events being created or updated.",
        application: "PhabricatorCalendarApplication",
        icon: "fa-calendar",
        rule_types: &["global", "personal"],
    },
    Adapter {
        content_type: "differential.diff",
        name: "Differential Diffs",
        description: "React to new diffs being uploaded, before writes occur.\nThese rules can \
                      reject diffs before they are written to permanent storage, to prevent \
                      users from accidentally uploading private keys or other sensitive \
                      information.",
        application: "PhabricatorDifferentialApplication",
        icon: "fa-cog",
        rule_types: &["global"],
    },
    Adapter {
        content_type: "differential",
        name: "Differential Revisions",
        description: "React to revisions being created or updated.\nRevision rules can send \
                      email, flag revisions, add reviewers, and run build plans.",
        application: "PhabricatorDifferentialApplication",
        icon: "fa-cog",
        rule_types: &["global", "personal"],
    },
    Adapter {
        content_type: "HeraldRuleAdapter",
        name: "Herald Rules",
        description: "React to Herald rules being created or updated.",
        application: APPLICATION,
        icon: "fa-bullhorn",
        rule_types: &["global", "personal"],
    },
];

impl Adapter {
    /// `supportsRuleType()`.
    pub(crate) fn supports(&self, rule_type: &str) -> bool {
        self.rule_types.contains(&rule_type)
    }
}

/// `getEnabledAdapterMap()`: the adapters whose application the viewer
/// can use.
pub(crate) async fn enabled_adapters<S: WebState>(
    state: &S,
    viewer: &WebUser,
) -> Result<Vec<&'static Adapter>, PageError> {
    let mut enabled = Vec::new();
    for adapter in ADAPTERS {
        if harbormaster::can_use(state, viewer, adapter.application).await? {
            enabled.push(adapter);
        }
    }
    Ok(enabled)
}

/// An item of a menu.
pub(crate) struct MenuItem {
    name: &'static str,
    /// The image icon of the Phabricator style.
    icon: &'static str,
    /// The paragraphs of the description, as HTML.
    description_html: Vec<String>,
    /// The link, or none for a disabled item.
    href: Option<String>,
}

#[derive(Template)]
#[template(path = "herald_new.html")]
pub(crate) struct MenuPage {
    shell: Shell,
    title: String,
    items: Vec<MenuItem>,
    /// "Back to Content Types".
    back: Option<&'static str>,
}

/// `phutil_escape_html_newlines()`.
fn lines_html(text: &str) -> String {
    text.split('\n')
        .map(crate::diff_html::escape)
        .collect::<Vec<_>>()
        .join("<br />\n")
}

/// `rawurlencode()`.
fn encode(value: &str) -> String {
    let mut encoded = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            encoded.push(char::from(byte));
        } else {
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    encoded
}

/// `newAdapterMenu()`: the adapters, by name.
fn adapter_menu(mut adapters: Vec<&'static Adapter>) -> Vec<MenuItem> {
    adapters.sort_by_key(|adapter| adapter.name);
    adapters
        .into_iter()
        .map(|adapter| MenuItem {
            name: adapter.name,
            icon: adapter.icon,
            description_html: vec![lines_html(adapter.description)],
            href: Some(format!(
                "/herald/create/?adapter={}",
                encode(adapter.content_type)
            )),
        })
        .collect()
}

/// `newTypeMenu()`.
fn type_menu(adapter: &Adapter, can_global: bool) -> Vec<MenuItem> {
    let global_note = if can_global {
        "<em>You have permission to create and manage global rules.</em>"
    } else {
        "<em>You do not have permission to create or manage global rules.</em>"
    };
    let specs: [(&str, &str, &str, Vec<String>, bool); 3] = [
        (
            "personal",
            "Personal Rule",
            "fa-user",
            vec![
                "Personal rules notify you about events. You own them, but they can only affect \
                 you. Personal rules only trigger for objects you have permission to see."
                    .to_owned(),
            ],
            true,
        ),
        (
            "object",
            "Object Rule",
            "fa-cube",
            vec![
                "Object rules notify anyone about events. They are bound to an object (like a \
                 repository) and can only act on that object. You must be able to edit an \
                 object to create object rules for it. Other users who can edit the object can \
                 edit its rules."
                    .to_owned(),
            ],
            true,
        ),
        (
            "global",
            "Global Rule",
            "fa-globe",
            vec![
                "Global rules notify anyone about events. Global rules can bypass access \
                 control policies and act on any object."
                    .to_owned(),
                global_note.to_owned(),
            ],
            can_global,
        ),
    ];
    specs
        .into_iter()
        .map(|(rule_type, name, icon, mut description_html, enabled)| {
            let enabled = enabled && {
                let supported = adapter.supports(rule_type);
                if !supported {
                    description_html.push(
                        "<em>This rule type is not supported by the selected content type.</em>"
                            .to_owned(),
                    );
                }
                supported
            };
            MenuItem {
                name,
                icon,
                description_html: vec![description_html.join("<br /><br />")],
                href: enabled.then(|| {
                    format!(
                        "/herald/create/?adapter={}&type={rule_type}",
                        encode(adapter.content_type)
                    )
                }),
            }
        })
        .collect()
}

/// Whether the viewer has `HeraldManageGlobalRulesCapability`.
pub(crate) async fn can_manage_global<S: WebState>(
    state: &S,
    viewer: &WebUser,
) -> Result<bool, PageError> {
    let policy = phab_app_herald::web::global_rules_policy(state.config());
    let subject = phab_policy::PolicySubject::new(None, phab_policy::ObjectKind::Other)
        .with_policy(phab_policy::Capability::EDIT, policy);
    let as_viewer = viewer.user.viewer();
    let facts = phab_policy::loader::load_facts(
        state.database(),
        state.config(),
        &as_viewer,
        &[&subject],
        &phab_policy::loader::NoExtendedObjects,
        state.now(),
    )
    .await
    .map_err(harbormaster::internal)?;
    phab_policy::has_capability(&as_viewer, &subject, phab_policy::Capability::EDIT, &facts)
        .map_err(harbormaster::internal)
}

/// The menus and the object form in the Phabricator style: a launcher of
/// big items, or the box of the form, in the footer of a two column view
/// under the "Create Rule" crumb, with Herald's application menu.
#[expect(
    clippy::too_many_lines,
    reason = "the menus and the form, then the page, as the controller renders them"
)]
async fn phabricator_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    title: &str,
    content: PhabricatorContent,
) -> Result<Response, PageError> {
    use crate::phui::page::{self, Chrome};
    use crate::phui::views::{
        Attribute, Button, Crumb, Icon, ObjectBox, ObjectItem, ObjectList,
        two_column_without_header,
    };

    let chrome = Chrome::load(state, viewer, headers).await?;
    let mut resources = crate::phui::Resources::new(0);
    let mut content_box = ObjectBox::new();
    content_box.header_text = Some(title.to_owned());
    content_box.background = Some("phui-box-white-config".to_owned());
    let footer = match content {
        PhabricatorContent::Menu(items, back) => {
            let items = items
                .into_iter()
                .map(|item| ObjectItem {
                    header: item.name.to_owned(),
                    image_icon: Some(Icon::new(item.icon)),
                    attributes: vec![Attribute::Html(item.description_html.join(""))],
                    disabled: item.href.is_none(),
                    clickable: item.href.is_some(),
                    href: item.href,
                    ..ObjectItem::default()
                })
                .collect();
            content_box.object_list = Some(ObjectList {
                items,
                big: true,
                ..ObjectList::default()
            });
            if let Some(back) = back {
                content_box.tail_buttons.push(Button {
                    text: Some("Back to Content Types".to_owned()),
                    icon: Some(Icon::new("fa-chevron-left")),
                    color: Some("grey"),
                    ..Button::link(back)
                });
            }
            let content_box = content_box.render(&mut resources);
            // `PHUILauncherView`.
            crate::phui::TagView::default().render(
                &mut resources,
                "div",
                crate::phui::Attrs::new().with("class", "phui-launcher-view"),
                Some(&content_box),
            )
        }
        PhabricatorContent::Form(adapter, posted) => {
            use crate::phui::form::Control;

            content_box.validation_errors = posted.errors;
            let object = Control::Text {
                label: "Object".to_owned(),
                name: "objectName".to_owned(),
                value: posted.object_name,
                placeholder: None,
            };
            let object = match posted.error {
                Some(error) => Control::Error(Box::new(object), error.to_owned()),
                None => object,
            };

            let explain = if adapter.supports("object") {
                "<p>This rule can trigger for <strong>repositories</strong> and \
                 <strong>projects</strong>.</p>"
            } else {
                "<p>This adapter can not trigger on objects.</p>"
            };
            let controls = vec![
                Control::Static {
                    label: "Rule for".to_owned(),
                    html: format!(
                        "<strong>{}</strong>",
                        crate::diff_html::escape(adapter.name)
                    ),
                },
                Control::Static {
                    label: "Rule Type".to_owned(),
                    html: "<strong>Object</strong>".to_owned(),
                },
                Control::Instructions(
                    "<p>Choose the object this rule will act on (for example, enter \
                     <tt class=\"remarkup-monospaced\">rX</tt> to act on the \
                     <tt class=\"remarkup-monospaced\">rX</tt> repository, or \
                     <tt class=\"remarkup-monospaced\">#project</tt> to act on a project).</p>"
                        .to_owned(),
                ),
                Control::Instructions(explain.to_owned()),
                object,
                Control::SubmitCancelText {
                    value: "Continue".to_owned(),
                    cancel_uri: format!(
                        "/herald/new/?adapter={}&type=object",
                        encode(adapter.content_type)
                    ),
                    cancel_text: "Back".to_owned(),
                },
            ];
            let csrf_token = viewer.csrf_token.clone();
            let user_name = viewer.user.user_name.clone();
            let content_type = adapter.content_type;
            content_box.children = Box::new(move |resources: &mut crate::phui::Resources| {
                crate::phui::form::form_view_with(
                    resources,
                    &csrf_token,
                    &user_name,
                    None,
                    &[("adapter", content_type), ("type", "object")],
                    &controls,
                )
            });
            content_box.render(&mut resources)
        }
    };
    let body = two_column_without_header(&mut resources, &footer);
    let page = page::Page {
        title: title.to_owned(),
        application: &super::search::HERALD,
        crumb_actions: Vec::new(),
        crumbs: vec![
            Crumb {
                name: "Herald".to_owned(),
                href: Some("/herald/".to_owned()),
                icon: Some(super::search::HERALD.icon.to_owned()),
            },
            Crumb {
                name: "Create Rule".to_owned(),
                href: None,
                icon: None,
            },
        ],
        crumbs_border: true,
        nav: None,
        // `HeraldController` builds Herald's menu.
        application_menu: super::search::ENGINE.navigation(None),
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

/// What the Phabricator style's page shows: a menu (with the link back to
/// the content types), or the object form of an adapter.
enum PhabricatorContent {
    Menu(Vec<MenuItem>, Option<&'static str>),
    Form(&'static Adapter, TargetForm),
}

/// What the object form shows again after a post: the posted name, the
/// errors and the control's error.
#[derive(Default)]
struct TargetForm {
    object_name: Option<String>,
    errors: Vec<String>,
    error: Option<&'static str>,
}

/// The errors of a posted object name which no object can have; the
/// names of objects are left to PHP (its object query, the edit policy and
/// the adapter's objects decide).
fn target_errors(object_name: Option<&str>) -> Result<TargetForm, PageError> {
    let Some(object_name) = object_name else {
        // `strlen(null)`.
        return Err(PageError::Fallback("object forms without a name"));
    };
    let (error, control) = if object_name.is_empty() {
        (
            "You must choose an object to associate this rule with.",
            "Required",
        )
    } else if phab_conduit::edit::names_no_object(object_name) {
        ("No object exists by that name.", "Invalid")
    } else {
        return Err(PageError::Fallback("object rules' objects"));
    };
    Ok(TargetForm {
        object_name: Some(object_name.to_owned()),
        errors: vec![error.to_owned()],
        error: Some(control),
    })
}

/// `GET|POST /herald/new/` and `/herald/create/`.
pub(crate) async fn new_rule<S: WebState>(
    State(state): State<Arc<S>>,
    UsersOnly(viewer): UsersOnly,
    style: Style,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    viewer.require_application(&*state, APPLICATION).await?;
    let state = state.as_ref();
    let phabricator = style == Style::Phabricator;
    if phabricator && let Some(reason) = crate::phui::page::unsupported_request(uri.query()) {
        return Err(PageError::Fallback(reason));
    }
    // Posts only redirect to the editor (global and personal rules), which
    // checks no CSRF token, or without an adapter show the adapter menu of
    // a GET; PHP draws the other pages.
    let is_get = method == Method::GET;
    let page_headers = headers.clone();
    let request = LoginRequest::new(method, uri.clone(), headers, &body);
    if phabricator
        && !is_get
        && request
            .str("adapter")
            .is_some_and(|adapter| !adapter.is_empty())
        && !matches!(request.str("type"), Some("global" | "personal" | "object"))
    {
        return Err(PageError::Fallback("posts"));
    }
    let adapters = enabled_adapters(state, &viewer).await?;
    let adapter = request
        .str("adapter")
        .filter(|adapter| !adapter.is_empty())
        .and_then(|key| adapters.iter().find(|adapter| adapter.content_type == key))
        .copied();
    let current = uri.path_and_query().map_or("/", |path| path.as_str());
    let Some(adapter) = adapter else {
        if phabricator && !is_get && request.str("adapter").is_some_and(|key| !key.is_empty()) {
            return Err(PageError::Fallback("posts"));
        }
        let title = "Create Herald Rule".to_owned();
        if phabricator {
            let content = PhabricatorContent::Menu(adapter_menu(adapters), None);
            return phabricator_page(state, &viewer, &page_headers, &title, content).await;
        }
        return Ok(Page(MenuPage {
            shell: Shell::for_user(state.config(), &viewer, &title, current),
            title,
            items: adapter_menu(adapters),
            back: None,
        })
        .into_response());
    };
    match request.str("type") {
        Some(rule_type @ ("global" | "personal")) => {
            let next = format!(
                "/herald/edit/?content_type={}&rule_type={rule_type}",
                encode(adapter.content_type)
            );
            Ok(request.redirect(state.config(), &next))
        }
        Some("object") if phabricator => {
            let posted = if request.exists("__form__") && !is_get {
                crate::web_edit::check_form_post(state, &viewer, &request)?;
                target_errors(request.str("objectName"))?
            } else {
                TargetForm {
                    object_name: request.str("objectName").map(str::to_owned),
                    ..TargetForm::default()
                }
            };
            phabricator_page(
                state,
                &viewer,
                &page_headers,
                "Choose Object",
                PhabricatorContent::Form(adapter, posted),
            )
            .await
        }
        Some("object") => Err(PageError::Fallback("the object form of object rules")),
        _ => {
            let title = format!("Create Herald Rule: {}", adapter.name);
            let can_global = can_manage_global(state, &viewer).await?;
            if phabricator {
                let content = PhabricatorContent::Menu(
                    type_menu(adapter, can_global),
                    Some("/herald/create/"),
                );
                return phabricator_page(state, &viewer, &page_headers, &title, content).await;
            }
            Ok(Page(MenuPage {
                shell: Shell::for_user(state.config(), &viewer, &title, current),
                title,
                items: type_menu(adapter, can_global),
                back: Some("/herald/create/"),
            })
            .into_response())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menus_read_like_php() {
        let menu = adapter_menu(ADAPTERS.iter().collect());
        let names: Vec<&str> = menu.iter().map(|item| item.name).collect();
        assert_eq!(names[0], "Calendar Events");
        assert_eq!(names[1], "Commits");
        assert_eq!(names[2], "Differential Diffs");
        let revisions = menu
            .iter()
            .find(|item| item.name == "Differential Revisions")
            .unwrap();
        assert_eq!(
            revisions.href.as_deref(),
            Some("/herald/create/?adapter=differential")
        );
        assert!(revisions.description_html[0].contains("updated.<br />\nRevision"));
        let adapter = ADAPTERS
            .iter()
            .find(|a| a.content_type == "differential")
            .unwrap();
        let types = type_menu(adapter, false);
        assert_eq!(
            types[0].href.as_deref(),
            Some("/herald/create/?adapter=differential&type=personal")
        );
        assert_eq!(types[1].href, None);
        assert!(types[1].description_html[0].ends_with("content type.</em>"));
        assert_eq!(types[2].href, None);
        assert!(types[2].description_html[0].ends_with("global rules.</em>"));
        assert_eq!(encode("differential.diff"), "differential.diff");
    }
}
