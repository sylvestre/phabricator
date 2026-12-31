//! The lists of applications and Conduit methods in the Phabricator style:
//! `PhabricatorAppSearchEngine` and `PhabricatorConduitSearchEngine` on
//! [`crate::search_page`], from the catalogs of PHP's classes
//! ([`super::catalog`]).
//!
//! Left to PHP (`421`), on top of what [`crate::search_page`] leaves it:
//! applications of a group PHP doesn't name.

use axum::http::HeaderMap;
use axum::response::Response;
use phab_policy::ApplicationPolicies;

use super::catalog::Application as Catalogued;
use crate::diff_html::escape;
use crate::error::PageError;
use crate::phui::form::Control;
use crate::phui::page::Application;
use crate::phui::views::{Attribute, Button, DeferredPiece, Icon, ObjectItem, ObjectList, Tag};
use crate::phui::{Attrs, Resources, phutil_tag};
use crate::search_page::{self, Engine, Frame};
use crate::state::WebState;
use crate::viewer::WebUser;

/// `PhabricatorApplicationsApplication`.
pub(super) const APPLICATIONS: Application = Application {
    class: super::applications::APPLICATION,
    name: "Applications",
    icon: "fa-globe",
    glyph: "\u{f04}",
    searchable: false,
    help: &[],
};

/// Applications as the chrome of its dialogs' pages, whose titles name
/// no application.
pub(super) const APPLICATIONS_DIALOG: Application = Application {
    name: "",
    glyph: "",
    ..APPLICATIONS
};

/// `PhabricatorAppSearchEngine`.
pub(super) const APPLICATION_ENGINE: Engine = Engine {
    class: "PhabricatorAppSearchEngine",
    base: "/applications/",
    application_uri: "/applications/",
    parent_crumbs: &[],
    application: &APPLICATIONS,
    builtins: &[("launcher", "Launcher"), ("all", "All Applications")],
    can_export: false,
    can_use_in_panel: true,
    menu_crumb_actions: false,
    application_crumb: None,
    more_navigation: &[],
};

/// A select control of a search form.
fn select(label: &str, name: &str, value: &str, options: &[(&str, &str)]) -> Control {
    Control::Select {
        label: label.to_owned(),
        name: name.to_owned(),
        value: Some(value.to_owned()),
        options: options
            .iter()
            .map(|(key, name)| ((*key).to_owned(), (*name).to_owned()))
            .collect(),
    }
}

/// `buildSearchForm()` of `PhabricatorAppSearchEngine` for a builtin query.
fn application_controls(launcher: bool) -> Vec<Control> {
    let shown = if launcher { "true" } else { "" };
    vec![
        Control::Text {
            label: "Name Contains".to_owned(),
            name: "name".to_owned(),
            value: None,
            placeholder: None,
        },
        select(
            "Installed",
            "installed",
            shown,
            &[
                ("", "Show All Applications"),
                ("true", "Show Installed Applications"),
                ("false", "Show Uninstalled Applications"),
            ],
        ),
        select(
            "Prototypes",
            "prototypes",
            "",
            &[
                ("", "Show All Applications"),
                ("true", "Show Prototype Applications"),
                ("false", "Show Released Applications"),
            ],
        ),
        select(
            "Provenance",
            "firstParty",
            "",
            &[
                ("", "Show All Applications"),
                ("true", "Show First-Party Applications"),
                ("false", "Show Third-Party Applications"),
            ],
        ),
        select(
            "Launchable",
            "launchable",
            shown,
            &[
                ("", "Show All Applications"),
                ("true", "Show Launchable Applications"),
                ("false", "Show Non-Launchable Applications"),
            ],
        ),
        Control::Submit {
            value: "Search".to_owned(),
        },
    ]
}

/// An application of `renderResultList()`.
fn application_item(application: &Catalogued, installed: bool) -> ObjectItem {
    let tag = |name: &str, icon: &str, color: &str| {
        Attribute::Deferred(vec![DeferredPiece::Tag(Box::new(Tag {
            name: name.to_owned(),
            icon: Some(icon.to_owned()),
            color: Some(color.to_owned()),
            slim: true,
            ..Tag::default()
        }))])
    };
    let mut attributes = Vec::new();
    if !application.first_party {
        attributes.push(tag("Extension", "fa-puzzle-piece", "blue"));
    }
    if application.prototype {
        attributes.push(tag("Prototype", "fa-exclamation-circle", "orange"));
    }
    attributes.push(Attribute::Html(escape(
        application.short_description.as_deref().unwrap_or_default(),
    )));
    if !installed {
        attributes.push(Attribute::Html("Uninstalled".to_owned()));
    }
    ObjectItem {
        header: application.name.clone(),
        image_icon: Some(Icon::new(
            application.icon.as_deref().unwrap_or("application"),
        )),
        side_button: Some(Button {
            text: Some("Configure".to_owned()),
            icon: Some(Icon::new("fa-gears")),
            color: Some("grey"),
            ..Button::link(format!("/applications/view/{}/", application.class))
        }),
        attributes,
        href: application.base_uri.clone().filter(|_| installed),
        disabled: !installed,
        ..ObjectItem::default()
    }
}

/// `/applications/` (`key` is `None`) or `/applications/query/<key>/` in
/// the Phabricator style.
pub(crate) async fn applications<S: WebState>(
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
            &APPLICATION_ENGINE,
            (query, Vec::new()),
        )
        .await;
    }
    if key == Some("advanced") {
        // The empty query's form is the "all" query's: every select on
        // its first option.
        return crate::diffusion::search::empty_advanced(
            state,
            viewer,
            (headers, path, query),
            &APPLICATION_ENGINE,
            crate::diffusion::search::Advanced {
                empty: crate::diffusion::search::parameters(serde_json::json!({
                    "name": null, "installed": null, "prototypes": null,
                    "firstParty": null, "launchable": null,
                })),
                controls: application_controls(false),
                builtin_controls: Some(&|key| application_controls(key == "launcher")),
                crumb_actions: Vec::new(),
                navigation: Vec::new(),
            },
        )
        .await;
    }
    let (key, title) = APPLICATION_ENGINE.check(state, viewer, key, query).await?;
    let groups = super::applications::listed(state, viewer, key).await?;
    let policies = ApplicationPolicies::from_config(state.config());
    let headed = groups.len() > 1;
    let lists: Vec<(&str, ObjectList)> = groups
        .into_iter()
        .map(|(name, members)| {
            let items = members
                .iter()
                .map(|application| {
                    application_item(application, policies.is_installed(&application.class))
                })
                .collect();
            (
                name,
                ObjectList {
                    items,
                    ..ObjectList::default()
                },
            )
        })
        .collect();
    let frame = Frame::load(state, viewer, headers).await?;
    let query = search_page::Query {
        key,
        title,
        controls: application_controls(key == "launcher"),
        crumb_actions: Vec::new(),
        result_actions: Vec::new(),
        table: false,
        new_user: false,
        application_menu: None,
        pager: None,
        results: Box::new(move |resources: &mut Resources| {
            let mut html = String::new();
            for (name, list) in &lists {
                if headed {
                    html.push_str(&phutil_tag(
                        "h1",
                        &Attrs::new().with("class", "phui-oi-list-header"),
                        Some(&escape(name)),
                    ));
                }
                html.push_str(&list.render(resources));
            }
            html
        }),
    };
    search_page::render(
        state,
        viewer,
        headers,
        path,
        &APPLICATION_ENGINE,
        &frame,
        Resources::new(0),
        query,
    )
}

/// `PhabricatorConduitApplication`.
pub(super) const CONDUIT: Application = Application {
    class: super::conduit::APPLICATION,
    name: "Conduit",
    icon: "fa-tty",
    glyph: "\u{21f5}",
    searchable: false,
    help: &[(
        "Conduit API Overview",
        "https://secure.phabricator.com/diviner/find/?name=Conduit%20API%20Overview&type=article&jump=1",
    )],
};

/// Conduit as the chrome of its dialogs' pages, whose titles name no
/// application.
pub(crate) const CONDUIT_DIALOG: Application = Application {
    name: "",
    glyph: "",
    ..CONDUIT
};

/// `PhabricatorConduitSearchEngine`, with the call logs the controller
/// adds to the navigation.
pub(crate) const CONDUIT_ENGINE: Engine = Engine {
    class: "PhabricatorConduitSearchEngine",
    base: "/conduit/",
    application_uri: "/conduit/",
    parent_crumbs: &[],
    application: &CONDUIT,
    builtins: &[("modern", "Modern Methods"), ("all", "All Methods")],
    can_export: false,
    can_use_in_panel: false,
    menu_crumb_actions: false,
    application_crumb: None,
    more_navigation: &[("Logs", &[("Call Logs", "/conduit/log/")])],
};

/// `buildSearchForm()` of `PhabricatorConduitSearchEngine` for a builtin
/// query (stable and unstable methods checked, deprecated ones too for
/// "all"), or the empty query (nothing checked).
fn method_controls(current: bool, deprecated: bool) -> Vec<Control> {
    use crate::phui::form::CheckboxLabel;
    let label = |name: &str, text: &str| {
        CheckboxLabel::Html(format!(
            "<strong>{}</strong>: {}",
            escape(name),
            escape(text)
        ))
    };
    vec![
        Control::Text {
            label: "Name Contains".to_owned(),
            name: "nameContains".to_owned(),
            value: None,
            placeholder: None,
        },
        Control::NamedCheckboxes {
            label: "Stability".to_owned(),
            boxes: vec![
                (
                    "isStable".to_owned(),
                    "1".to_owned(),
                    label(
                        "Stable Methods",
                        "Show established API methods with stable interfaces.",
                    ),
                    current,
                ),
                (
                    "isUnstable".to_owned(),
                    "1".to_owned(),
                    label(
                        "Unstable Methods",
                        "Show new methods which are subject to change.",
                    ),
                    current,
                ),
                (
                    "isDeprecated".to_owned(),
                    "1".to_owned(),
                    label(
                        "Deprecated Methods",
                        "Show old methods which will be deleted in a future version of this \
                         software.",
                    ),
                    deprecated,
                ),
            ],
        },
        Control::Submit {
            value: "Search".to_owned(),
        },
    ]
}

/// A method of `renderResultList()`, with the icons of its status.
fn method_item(method: &super::catalog::Method) -> ObjectItem {
    let status = match method.status.as_str() {
        "unstable" => Some(("fa-warning", "Unstable", "fa-warning yellow")),
        "deprecated" => Some(("fa-warning", "Deprecated", "fa-warning red")),
        "frozen" => Some(("fa-archive", "Frozen", "fa-archive grey")),
        _ => None,
    };
    let mut item = ObjectItem {
        header: method.name.clone(),
        href: Some(format!("/conduit/method/{}/", method.name)),
        attributes: vec![Attribute::Html(escape(
            method.summary.as_deref().unwrap_or_default(),
        ))],
        ..ObjectItem::default()
    };
    if let Some((icon, label, status_icon)) = status {
        item.icons.push((icon.to_owned(), escape(label)));
        item.status_icon = Some((status_icon.to_owned(), String::new()));
    }
    item
}

/// `/conduit/` (`key` is `None`) or `/conduit/query/<key>/` in the
/// Phabricator style.
pub(crate) async fn methods<S: WebState>(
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
            &CONDUIT_ENGINE,
            (query, Vec::new()),
        )
        .await;
    }
    if key == Some("advanced") {
        // The empty query checks no stability.
        return crate::diffusion::search::empty_advanced(
            state,
            viewer,
            (headers, path, query),
            &CONDUIT_ENGINE,
            crate::diffusion::search::Advanced {
                empty: crate::diffusion::search::parameters(serde_json::json!({
                    "isStable": null, "isUnstable": null, "isDeprecated": null,
                    "nameContains": null,
                })),
                controls: method_controls(false, false),
                builtin_controls: Some(&|key| method_controls(true, key == "all")),
                crumb_actions: Vec::new(),
                navigation: Vec::new(),
            },
        )
        .await;
    }
    let (key, title) = CONDUIT_ENGINE.check(state, viewer, key, query).await?;
    let methods = super::conduit::visible_methods(state, viewer, key == "all").await?;
    // A list per run of methods of one application name.
    let mut lists: Vec<ObjectList> = Vec::new();
    for method in methods {
        match lists.last_mut() {
            Some(list) if list.header.as_deref() == Some(method.application_name.as_str()) => {
                list.items.push(method_item(method));
            }
            _ => lists.push(ObjectList {
                header: Some(method.application_name.clone()),
                items: vec![method_item(method)],
                ..ObjectList::default()
            }),
        }
    }
    let frame = Frame::load(state, viewer, headers).await?;
    let query = search_page::Query {
        key,
        title,
        controls: method_controls(true, key == "all"),
        crumb_actions: Vec::new(),
        result_actions: Vec::new(),
        table: false,
        new_user: false,
        application_menu: None,
        pager: None,
        results: Box::new(move |resources: &mut Resources| {
            lists.iter().map(|list| list.render(resources)).collect()
        }),
    };
    search_page::render(
        state,
        viewer,
        headers,
        path,
        &CONDUIT_ENGINE,
        &frame,
        Resources::new(0),
        query,
    )
}
