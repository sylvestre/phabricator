//! `/conduit/method/<method>/` in the Phabricator style:
//! `PhabricatorConduitConsoleController` as PHP renders it, from the
//! method catalog: the method's properties, its description, the "Call
//! Method" form (posted to `/api/<method>`, which PHP answers) and the
//! examples of `renderExampleBox()` without parameters, in the method's
//! navigation (overview, documentation, call, examples), with the
//! Conduit search engine's queries as the application menu.
//!
//! The documentation pages of the search and edit engines' methods
//! (`getDocumentationPages()`: queries, constraints, orders, fields,
//! attachments, paging, transaction types) are PHP's own, rendered into
//! the `conduitdocs.json` catalog for a user, an administrator and a
//! logged-out visitor ([`documentation_pages()`]).
//!
//! Left to PHP (`421`): documentation pages of an install whose custom
//! fields, subtypes, applications or Spaces differ from the catalog's, of
//! viewers with saved queries of the method's search engine (the
//! "Prebuilt Queries" page lists them), and those PHP fails to render for
//! visitors; viewers with saved Conduit queries (the menu lists
//! them), base URIs `csprintf('%R')` would quote, query strings and
//! what the chrome can't draw.

use std::fmt::Write as _;

use axum::http::HeaderMap;
use axum::response::Response;

use super::catalog::{self, AnonymousPages, DocumentationPage, Method};
use super::phabricator_lists::{CONDUIT, CONDUIT_ENGINE};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::phui::form::{self, Control};
use crate::phui::layout::{Tab, anchor, info_view_icon, tab_group};
use crate::phui::page::{self, Chrome, SideNav};
use crate::phui::views::{Crumb, Header, Icon, ListItem, ObjectBox, property_list};
use crate::phui::{Resources, div};
use crate::state::WebState;
use crate::viewer::WebUser;

/// `buildMethodProperties()`: stability, return type, errors and OAuth
/// scope, as HTML values.
fn properties(resources: &mut Resources, method: &Method) -> Vec<(&'static str, String)> {
    let mut properties = Vec::new();
    let stability = match method.status.as_str() {
        "unstable" => Some((
            "fa-exclamation-triangle yellow",
            "Unstable Method",
            "This method is new and unstable. Its interface is subject to change.",
        )),
        "deprecated" => Some((
            "fa-exclamation-triangle red",
            "Deprecated Method",
            "This method is deprecated.",
        )),
        "frozen" => Some((
            "fa-archive grey",
            "Frozen Method",
            "This method is frozen and will eventually be deprecated.",
        )),
        _ => None,
    };
    if let Some((icon, label, default)) = stability {
        // `nonempty()`: an empty reason or "0" takes the default.
        let reason = method
            .status_description
            .as_deref()
            .filter(|reason| !reason.is_empty() && *reason != "0")
            .unwrap_or(default);
        let icon = Icon::new(icon).render(resources);
        properties.push((
            "Stability",
            format!(
                "{icon} <strong>{}</strong> {}",
                escape(&format!("{label}:")),
                escape(reason)
            ),
        ));
    }
    properties.push((
        "Returns",
        escape(method.return_type.as_deref().unwrap_or_default()),
    ));
    let mut errors = String::new();
    for error in &method.errors {
        let _ = write!(
            errors,
            "<li><strong>{}:</strong> {}</li>",
            escape(&error.code),
            escape(error.meaning.as_deref().unwrap_or_default())
        );
    }
    errors.push_str("<li><strong>ERR-CONDUIT-CORE:</strong> See error message for details.</li>");
    properties.push(("Errors", format!("<ul>{errors}</ul>")));
    let (icon, description) = match method.scope.as_str() {
        "scope.always" => (
            "fa-globe green",
            "OAuth clients may always call this method.".to_owned(),
        ),
        "scope.never" => (
            "fa-ban red",
            "OAuth clients may never call this method.".to_owned(),
        ),
        scope => (
            "fa-unlock-alt blue",
            format!(
                "OAuth clients may call this method after requesting access to the \"{scope}\" \
                 scope."
            ),
        ),
    };
    let icon = Icon::new(icon).render(resources);
    properties.push(("OAuth Scope", format!("{icon} {}", escape(&description))));
    properties
}

/// `phutil_var_export()` of a string: single quotes, with backslashes and
/// quotes escaped.
fn var_export(text: &str) -> String {
    format!("'{}'", text.replace('\\', "\\\\").replace('\'', "\\'"))
}

/// Whether `csprintf('%R')` leaves `text` as it is.
fn is_plain_argument(text: &str) -> bool {
    !text.is_empty()
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b":/@._+-".contains(&byte))
}

/// `renderExampleCode()`.
fn example_code(code: &str) -> String {
    div("PhabricatorMonospaced conduit-api-example-code", code)
}

/// The examples of `renderExample()` without parameters: `arc`, cURL and
/// PHP, as HTML. `base` is `PhabricatorEnv::getURI('/')`.
fn examples(method: &str, base: &str) -> [String; 3] {
    let real = |text: &str| format!("<strong class=\"real\">{}</strong>", escape(text));
    let arc = format!(
        "$ echo <strong>&lt;json-parameters&gt;</strong> | arc call-conduit --conduit-uri {} \
         --conduit-token <strong>&lt;conduit-token&gt;</strong> -- {}",
        real(base),
        escape(method)
    );
    let call_uri = format!("{}/api/{method}", base.trim_end_matches('/'));
    let linebreak = "\\<br />    ";
    let curl = format!(
        "$ curl {} {linebreak}-d api.token=<strong>api-token</strong> {linebreak}-d \
         <strong>param</strong>=<strong>value</strong> {linebreak}<strong>...</strong>",
        real(&call_uri)
    );
    let php = format!(
        "&lt;?php\n\nrequire_once {};\n\n$api_token = &quot;<strong>&lt;api-token&gt;</strong>&quot;;\n\
         $api_parameters = array(<strong>&lt;parameters&gt;</strong>);\n\n$client = new \
         ConduitClient({});\n$client-&gt;setConduitToken($api_token);\n\n$result = \
         $client-&gt;callMethodSynchronous({}, $api_parameters);\nprint_r($result);",
        escape(&var_export("path/to/arcanist/support/init/init-script.php")),
        real(&var_export(base)),
        real(&var_export(method)),
    );
    [arc, curl, php].map(|code| example_code(&code))
}

/// `newNavigationView()`: the documentation pages, indented, after
/// "Documentation".
fn navigation(pages: &[DocumentationPage]) -> Vec<ListItem> {
    let link = |name: &str, href: &str, icon: &str| ListItem {
        icon: Some(icon.to_owned()),
        ..ListItem::link(name, href)
    };
    let mut items = vec![
        link("Overview", "#overview", "fa-list"),
        link("Documentation", "#documentation", "fa-book"),
    ];
    for page in pages {
        items.push(ListItem {
            indented: true,
            ..link(&page.name, &format!("#{}", page.anchor), &page.icon)
        });
    }
    items.push(link("Call Method", "#call", "fa-play"));
    items.push(link("Examples", "#examples", "fa-folder-open-o"));
    items
}

/// `getDocumentationPages()` of `method` for the viewer, from the
/// catalog: none for most methods; the search and edit engines' pages
/// when the install is the catalog's (its configuration of custom fields,
/// subtypes and applications, and whether Spaces exist), for a viewer
/// without saved queries of the method's search engine.
async fn documentation_pages<S: WebState>(
    state: &S,
    viewer: &WebUser,
    method: &Method,
) -> Result<&'static [DocumentationPage], PageError> {
    if method.documentation_pages == 0 {
        return Ok(&[]);
    }
    let unsupported = || PageError::Fallback("a method with documentation pages");
    let documentation = catalog::conduit_documentation().ok_or_else(unsupported)?;
    let entry = documentation
        .methods
        .iter()
        .find(|entry| entry.name == method.name)
        .ok_or_else(unsupported)?;
    let config = state.config();
    for (key, value) in &documentation.config {
        if config
            .value(key)
            .is_some_and(|set| !same_php_value(set, value))
        {
            return Err(PageError::Fallback(
                "documentation pages of another configuration",
            ));
        }
    }
    if crate::hovercard::spaces_exist(state).await? != documentation.spaces {
        return Err(PageError::Fallback(
            "documentation pages of another install",
        ));
    }
    if let Some(engine) = &entry.search_engine
        && phab_app_harbormaster::web::has_named_queries(
            state.database(),
            &viewer.user.phid,
            engine,
        )
        .await?
    {
        return Err(PageError::Fallback(
            "saved queries of the method's search engine",
        ));
    }
    let pages = if viewer.is_anonymous() {
        // The configuration the visitor's pages were rendered with.
        for (key, value) in &documentation.anonymous_config {
            if !config
                .value(key)
                .is_some_and(|set| same_php_value(set, value))
            {
                return Err(PageError::Fallback(
                    "documentation pages of another configuration",
                ));
            }
        }
        match &entry.anonymous {
            None => &entry.user,
            Some(AnonymousPages::Pages(pages)) => pages,
            Some(AnonymousPages::Failed(false | true)) => {
                return Err(PageError::Fallback(
                    "documentation pages PHP fails to render for visitors",
                ));
            }
        }
    } else if viewer.user.is_admin {
        entry.admin.as_ref().unwrap_or(&entry.user)
    } else {
        &entry.user
    };
    if pages.iter().any(|page| !page.behaviors.is_empty()) {
        return Err(PageError::Fallback("documentation pages with behaviors"));
    }
    Ok(pages)
}

/// Whether two configuration values are the same PHP value: an empty
/// JSON list and an empty JSON object are both PHP's empty array (the
/// catalog has PHP's `[]` where the defaults of Rust's configuration may
/// have `{}`).
fn same_php_value(left: &serde_json::Value, right: &serde_json::Value) -> bool {
    use serde_json::Value;
    match (left, right) {
        (Value::Array(list), Value::Object(map)) | (Value::Object(map), Value::Array(list)) => {
            list.is_empty() && map.is_empty()
        }
        (Value::Array(left), Value::Array(right)) => {
            left.len() == right.len() && left.iter().zip(right).all(|(a, b)| same_php_value(a, b))
        }
        (Value::Object(left), Value::Object(right)) => {
            left.len() == right.len()
                && left
                    .iter()
                    .zip(right)
                    .all(|((ka, a), (kb, b))| ka == kb && same_php_value(a, b))
        }
        _ => left == right,
    }
}

/// A documentation page as `newView()` renders it on the page: its
/// resources required in order, its metadata added to the page's, which
/// its `data-meta` attributes name.
fn render_documentation_page(resources: &mut Resources, page: &DocumentationPage) -> String {
    const ATTRIBUTE: &str = "data-meta=\"0_";
    for name in &page.resources {
        resources.require(name);
    }
    let ids: Vec<String> = page
        .metadata
        .iter()
        .map(|metadata| resources.add_metadata(metadata.clone()))
        .collect();
    if ids.is_empty() {
        return page.html.clone();
    }
    let mut html = String::with_capacity(page.html.len());
    let mut rest = page.html.as_str();
    while let Some(at) = rest.find(ATTRIBUTE) {
        html.push_str(&rest[..at]);
        let after = &rest[at + ATTRIBUTE.len()..];
        let digits = after.bytes().take_while(u8::is_ascii_digit).count();
        match after[..digits]
            .parse::<usize>()
            .ok()
            .and_then(|index| ids.get(index))
        {
            Some(id) if after[digits..].starts_with('"') => {
                html.push_str("data-meta=\"");
                html.push_str(id);
                rest = &after[digits..];
            }
            _ => {
                html.push_str(ATTRIBUTE);
                rest = after;
            }
        }
    }
    html.push_str(rest);
    html
}

/// The page of `method` in the Phabricator style; the caller checked that
/// the viewer may see it.
#[expect(
    clippy::too_many_lines,
    reason = "PHP builds the page in one method, whose order the metadata follows"
)]
pub(crate) async fn render<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    query: Option<&str>,
    method: &Method,
) -> Result<Response, PageError> {
    if query.is_some_and(|query| !query.is_empty()) {
        return Err(PageError::Fallback("a query string"));
    }
    if phab_app_harbormaster::web::has_named_queries(
        state.database(),
        &viewer.user.phid,
        CONDUIT_ENGINE.class,
    )
    .await?
        || CONDUIT_ENGINE.has_pinned_queries(state, viewer).await?
    {
        return Err(PageError::Fallback("saved Conduit queries"));
    }
    let base = state
        .config()
        .nonempty_string("phabricator.base-uri")
        .ok_or(PageError::Fallback("no phabricator.base-uri"))?;
    let base = format!("{}/", base.trim_end_matches('/'));
    let documentation = documentation_pages(state, viewer, method).await?;
    let call_uri = format!("{}api/{}", base, method.name);
    if !is_plain_argument(&call_uri) {
        return Err(PageError::Fallback("a base URI csprintf() quotes"));
    }

    let chrome = Chrome::load(state, viewer, headers).await?;
    let mut resources = Resources::new(0);
    let description = crate::remarkup::render_phui_view(
        state,
        &viewer.user.viewer(),
        &mut resources,
        method.description.as_deref().unwrap_or_default(),
    )
    .await?;

    let mut controls = vec![Control::Instructions(
        "<p>Enter parameters using <strong>JSON</strong>. For instance, to enter a list, type: \
         <tt class=\"remarkup-monospaced\">[&quot;apple&quot;, &quot;banana&quot;, \
         &quot;cherry&quot;]</tt></p>"
            .to_owned(),
    )];
    for param in &method.params {
        controls.push(Control::EditText {
            label: param.name.clone(),
            name: format!("params[{}]", param.name),
            value: None,
            required: false,
            caption: Some(escape(param.param_type.as_deref().unwrap_or_default())),
        });
    }
    // `$must_login`: a logged-out visitor gets an error instead of the
    // output format and the buttons.
    let must_login = viewer.is_anonymous() && method.requires_authentication;
    if !must_login {
        controls.push(Control::Select {
            label: "Output Format".to_owned(),
            name: "output".to_owned(),
            value: None,
            options: vec![
                ("human".to_owned(), "Human Readable".to_owned()),
                ("json".to_owned(), "JSON".to_owned()),
            ],
        });
        controls.push(Control::SubmitCancel {
            value: "Call Method".to_owned(),
            cancel_uri: "/conduit/".to_owned(),
        });
    }

    let mut footer = anchor(&mut resources, "overview", false);
    let mut info_box = ObjectBox::new();
    info_box.header_text = Some(format!("API Method: {}", method.name));
    info_box.background = Some("phui-box-blue-property".to_owned());
    if must_login {
        info_box.form_errors = Some((
            None,
            vec![
                "Login Required: This method requires authentication. You must log in before \
                 you can make calls to it."
                    .to_owned(),
            ],
        ));
    }
    info_box.children = Box::new(move |resources: &mut Resources| {
        let properties = properties(resources, method);
        property_list(resources, &properties)
    });
    footer.push_str(&info_box.render(&mut resources));

    footer.push_str(&anchor(&mut resources, "documentation", false));
    let mut description_box = ObjectBox::new();
    description_box.header_text = Some("Method Description".to_owned());
    description_box.background = Some("phui-box-blue-property".to_owned());
    description_box.children = Box::new(move |resources: &mut Resources| {
        resources.require("phui-property-list-view-css");
        div(
            "phui-property-list-section",
            &div("phui-property-list-text-content", &description),
        )
    });
    footer.push_str(&description_box.render(&mut resources));
    for page in documentation {
        footer.push_str(&render_documentation_page(&mut resources, page));
    }

    footer.push_str(&anchor(&mut resources, "call", false));
    let csrf_token = viewer.csrf_token.clone();
    let user_name = viewer.user.user_name.clone();
    let action = format!("/api/{}", method.name);
    let mut form_box = ObjectBox::new();
    form_box.header_text = Some("Call Method".to_owned());
    form_box.background = Some("phui-box-blue-property".to_owned());
    form_box.children = Box::new(move |resources: &mut Resources| {
        form::form_view(resources, &csrf_token, &user_name, &action, &controls)
    });
    footer.push_str(&form_box.render(&mut resources));

    footer.push_str(&anchor(&mut resources, "examples", false));
    // `getPanelURI()`: logged-out visitors can't have their name in it.
    let panel_uri = if viewer.is_anonymous() {
        "/settings/panel/apitokens/".to_owned()
    } else {
        format!(
            "/settings/user/{}/page/apitokens/",
            escape(&viewer.user.user_name)
        )
    };
    let notice = format!(
        "<ul class=\"phui-info-view-list\"><li>Use the <strong><a \
         href=\"{panel_uri}\">Conduit API Tokens</a></strong> panel in \
         Settings to generate or manage API tokens.</li><li>If you submit parameters, these \
         examples will update to show exactly how to encode the parameters you submit.</li></ul>"
    );
    let [arc, curl, php] = examples(&method.name, &base);
    let tab = |code: String| -> crate::phui::views::Render<'static> {
        Box::new(move |resources: &mut Resources| {
            resources.require("phui-property-list-view-css");
            div(
                "phui-property-list-section",
                &div("phui-property-list-raw-content", &code),
            )
        })
    };
    let mut examples_box = ObjectBox::new();
    examples_box.header_text = Some("Examples".to_owned());
    examples_box.background = Some("phui-box-blue-property".to_owned());
    examples_box.children = Box::new(move |resources: &mut Resources| {
        // `renderExampleCode()` requires its CSS in the controller, after
        // the packaged CSS PHP's startup requires.
        resources.require("conduit-api-css");
        let info = info_view_icon(resources, "notice", None, Some(&notice));
        let tabs = tab_group(
            resources,
            vec![
                Tab {
                    key: "arc".to_owned(),
                    name: "arc call-conduit".to_owned(),
                    content: tab(arc),
                    color: None,
                },
                Tab {
                    key: "curl".to_owned(),
                    name: "cURL".to_owned(),
                    content: tab(curl),
                    color: None,
                },
                Tab {
                    key: "php".to_owned(),
                    name: "PHP".to_owned(),
                    content: tab(php),
                    color: None,
                },
            ],
            "arc",
            false,
        );
        format!("{info}{tabs}")
    });
    footer.push_str(&examples_box.render(&mut resources));

    let header = Header {
        icon: Some("fa-tty".to_owned()),
        ..Header::new(method.name.clone())
    }
    .render(&mut resources);
    let body = crate::phui::views::two_column_footer(&mut resources, &header, &footer);
    let page = page::Page {
        title: method.name.clone(),
        application: &CONDUIT,
        crumb_actions: Vec::new(),
        crumbs: vec![
            Crumb {
                name: CONDUIT.name.to_owned(),
                href: Some("/conduit/".to_owned()),
                icon: Some(CONDUIT.icon.to_owned()),
            },
            Crumb {
                name: method.name.clone(),
                href: None,
                icon: None,
            },
        ],
        crumbs_border: true,
        nav: Some(SideNav {
            items: navigation(documentation),
            profile_menu: false,
        }),
        // `buildApplicationMenu()`: the search engine's navigation.
        application_menu: CONDUIT_ENGINE.navigation_for(viewer, None),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_configuration_as_php() {
        use serde_json::json;
        assert!(same_php_value(&json!({}), &json!([])));
        assert!(same_php_value(
            &json!({"a": {"b": []}}),
            &json!({"a": {"b": {}}})
        ));
        assert!(!same_php_value(&json!({"a": 1}), &json!({"a": 2})));
        assert!(!same_php_value(&json!(["a"]), &json!({})));
    }

    #[test]
    fn renames_the_metadata_of_pages() {
        let page = DocumentationPage {
            name: "Constraints".to_owned(),
            anchor: "constraints".to_owned(),
            icon: "fa-filter".to_owned(),
            html: "<a data-meta=\"0_1\"></a><b data-meta=\"0_0\"></b><i data-meta=\"0_10\">"
                .to_owned(),
            resources: Vec::new(),
            metadata: (0..11).map(serde_json::Value::from).collect(),
            behaviors: Vec::new(),
        };
        let mut resources = Resources::new(0);
        resources.add_metadata(serde_json::Value::Null);
        assert_eq!(
            render_documentation_page(&mut resources, &page),
            "<a data-meta=\"0_2\"></a><b data-meta=\"0_1\"></b><i data-meta=\"0_11\">"
        );
    }

    #[test]
    fn examples_quote_as_php() {
        let [arc, curl, php] = examples("flag.edit", "http://phab.test/");
        assert!(arc.contains(
            "--conduit-uri <strong class=\"real\">http://phab.test/</strong> --conduit-token"
        ));
        assert!(curl.contains("<strong class=\"real\">http://phab.test/api/flag.edit</strong> \\<br />    -d api.token="));
        assert!(
            php.contains("require_once &#039;path/to/arcanist/support/init/init-script.php&#039;;")
        );
        assert!(php.contains("(<strong class=\"real\">&#039;flag.edit&#039;</strong>, "));
        assert_eq!(var_export("a'b\\c"), "'a\\'b\\\\c'");
    }

    #[test]
    fn only_plain_arguments_stay_unquoted() {
        assert!(is_plain_argument("http://phab.test/api/conduit.ping"));
        assert!(!is_plain_argument("http://phab.test/a b"));
        assert!(!is_plain_argument(""));
    }
}
