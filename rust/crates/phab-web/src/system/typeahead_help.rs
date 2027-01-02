//! `/typeahead/help/<class>/` (`PhabricatorTypeaheadFunctionHelpController`):
//! the functions a typeahead control accepts, as PHP's remarkup document,
//! for every datasource of `catalog/typeahead.json` (PHP's own and
//! composite datasources' functions, filtered by the view policies of the
//! components' applications as `getUsableDatasources()` does). Classes PHP
//! doesn't know and custom field proxies without parameters are PHP's 404;
//! the test datasource and datasource parameters go to PHP.
//!
//! In the Phabricator style, the document is a `PHUIRemarkupView` in a
//! `PHUIDocumentView`, rendered as PHP's markup cache holds the one-off,
//! or as PHP renders it when it fills the cache
//! ([`crate::remarkup::render_phui_view_uncached_too()`]).

use std::sync::{Arc, OnceLock};

use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, Uri};
use axum::response::{IntoResponse as _, Response};
use serde::Deserialize;

use super::{Body, PageBuilder, Section};
use crate::error::PageError;
use crate::phui::Resources;
use crate::phui::page::{self, Application, Chrome};
use crate::phui::views::{Crumb, Header};
use crate::state::WebState;
use crate::style::Style;
use crate::viewer::WebUser;

/// `PhabricatorTypeaheadApplication`.
const APPLICATION: &str = "PhabricatorTypeaheadApplication";

/// `PhabricatorTypeaheadApplication`, as the chrome of its pages.
const TYPEAHEAD: Application = Application {
    class: APPLICATION,
    name: "Typeahead",
    icon: "fa-puzzle-piece",
    glyph: "",
    searchable: false,
    help: &[],
};

/// A function of `getDatasourceFunctions()`.
#[derive(Debug, Clone, Deserialize)]
struct Function {
    key: String,
    name: Option<String>,
    arguments: Option<String>,
    summary: Option<String>,
    description: String,
}

/// A `PhabricatorTypeaheadDatasource`, as `catalog/typeahead.json`
/// (`rust/scripts/generate-typeahead-catalog.php`) describes it.
#[derive(Debug, Clone, Deserialize)]
struct Datasource {
    class: String,
    /// `getDatasourceApplicationClass()`.
    application: Option<String>,
    /// `getDatasourceFunctions()`, in PHP's order.
    functions: Vec<Function>,
    /// `getComponentDatasources()` of a composite datasource.
    components: Option<Vec<String>>,
}

/// Every datasource of the catalog.
fn catalog() -> &'static [Datasource] {
    static CATALOG: OnceLock<Vec<Datasource>> = OnceLock::new();
    CATALOG.get_or_init(|| {
        serde_json::from_str(include_str!("../../catalog/typeahead.json"))
            .expect("typeahead.json is a list of datasources")
    })
}

/// The datasource `class`, if the catalog has it.
fn datasource(class: &str) -> Option<&'static Datasource> {
    catalog().iter().find(|source| source.class == class)
}

/// The custom field proxy datasource, whose application PHP can't name
/// without parameters.
const CUSTOM_FIELD_PROXY: &str = "PhabricatorCustomFieldApplicationSearchDatasource";

/// Whether PHP has a datasource named `class` (`PhutilClassMapQuery`'s
/// map): the catalog's, and the two its script leaves out.
pub(crate) fn is_php_datasource(class: &str) -> bool {
    matches!(class, CUSTOM_FIELD_PROXY | TEST_DATASOURCE) || datasource(class).is_some()
}

/// The test datasource, whose functions have no description.
const TEST_DATASOURCE: &str = "PhabricatorTypeaheadTestNumbersDatasource";

/// The help of the test datasource: People's (a 404 for viewers who can't
/// see it), whose functions have no description, which the controller
/// reads when it writes the document: PHP's warning, raised as a
/// `RuntimeException` (`PhutilErrorHandler`), the controller's unhandled
/// exception page.
async fn test_datasource<S: WebState>(state: &S, viewer: &WebUser) -> Result<Response, PageError> {
    let people = "PhabricatorPeopleApplication";
    if !viewer
        .can_view_applications(state, &[people])
        .await?
        .first()
        .copied()
        .unwrap_or(false)
    {
        return Err(PageError::NotFound);
    }
    Err(crate::error_pages::Unhandled::raised(
        "RuntimeException",
        "Undefined array key \"description\"",
        crate::error_pages::Controller::new(&TYPEAHEAD, ""),
    ))
}

/// The applications whose view policy decides which functions `source`
/// lists: its components', recursively.
fn component_applications(source: &Datasource, out: &mut Vec<&'static str>) -> Option<()> {
    for class in source.components.iter().flatten() {
        let component = datasource(class)?;
        if let Some(application) = component.application.as_deref()
            && !out.contains(&application)
        {
            out.push(application);
        }
        component_applications(component, out)?;
    }
    Some(())
}

/// `getAllDatasourceFunctions()`: the source's own functions, then those of
/// each component whose application the viewer sees
/// (`getUsableDatasources()`), the first of a key winning (PHP's `+=`),
/// sorted by key as the controller's `ksort()`.
fn all_functions(
    source: &'static Datasource,
    usable: &dyn Fn(&str) -> bool,
) -> Vec<&'static Function> {
    fn collect(
        source: &'static Datasource,
        usable: &dyn Fn(&str) -> bool,
        out: &mut Vec<&'static Function>,
    ) {
        for function in &source.functions {
            if !out.iter().any(|known| known.key == function.key) {
                out.push(function);
            }
        }
        for class in source.components.iter().flatten() {
            let Some(component) = datasource(class) else {
                continue;
            };
            if component
                .application
                .as_deref()
                .is_some_and(|app| !usable(app))
            {
                continue;
            }
            collect(component, usable, out);
        }
    }
    let mut out = Vec::new();
    collect(source, usable, &mut out);
    out.sort_by(|a, b| a.key.as_bytes().cmp(b.key.as_bytes()));
    out
}

/// The remarkup document PHP renders.
fn document(functions: &[&Function]) -> String {
    let mut content = vec![
        "= Overview".to_owned(),
        "Typeahead functions are an advanced feature which allow you to build more powerful \
         queries. This document explains functions available for the selected control.\n\n\
         For general help with search, see the [[ \
         https://secure.phabricator.com/diviner/find/?name=Search%20User%20Guide&type=article&jump=1 \
         | Search User Guide ]] in the documentation.\n\n\
         Note that different controls support //different// functions (depending on what the \
         control is doing), so these specific functions may not work everywhere. You can always \
         check the help for a control to review which functions are available for that \
         control."
            .to_owned(),
    ];
    let mut table = vec![
        "| Function | Token Name | Summary |".to_owned(),
        "|---|---|---|".to_owned(),
    ];
    for function in functions {
        // `idx($spec, 'arguments')` as a condition: PHP's truthiness.
        let signature = match function.arguments.as_deref() {
            Some(arguments) if !arguments.is_empty() && arguments != "0" => {
                format!("**{}(**//{arguments}//**)**", function.key)
            }
            _ => format!("**{}()**", function.key),
        };
        table.push(format!(
            "| {signature} | {} | {} |",
            function.name.as_deref().unwrap_or_default(),
            function.summary.as_deref().unwrap_or_default()
        ));
    }
    content.push("= Function Quick Reference".to_owned());
    content.push(
        "This table briefly describes available functions for this control. For details on a \
         particular function, see the corresponding section below."
            .to_owned(),
    );
    content.push(table.join("\n"));
    content.push("= Using Typeahead Functions".to_owned());
    content.push(
        "In addition to typing user and project names to build queries, you can also type the \
         names of special functions which give you more options and the ability to express \
         more complex queries.\n\n\
         Functions have an internal name (like `viewer()`) and a human-readable name, like \
         `Current Viewer`. In general, you can type either one to select the function. You can \
         also click the {nav icon=search} button on any typeahead control to browse available \
         functions and find this documentation.\n\n\
         This documentation uses the internal names to make it clear where tokens begin and \
         end. Specifically, you will find queries written out like this in the \
         documentation:\n\n> viewer(), alincoln\n\n\
         When this query is actually shown in the control, it will look more like this:\n\n\
         > {nav Current Viewer} {nav alincoln (Abraham Lincoln)}"
            .to_owned(),
    );
    for function in functions {
        content.push(format!(
            "= {}({}) \u{b7} {}",
            function.key,
            function.arguments.as_deref().unwrap_or_default(),
            function.name.as_deref().unwrap_or_default()
        ));
        content.push(function.description.clone());
    }
    content.join("\n\n")
}

/// `GET /typeahead/help/<class>/`. Its 404 and unhandled exception are
/// the same pages for logged-out visitors as for users.
pub(crate) async fn show<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    style: Style,
    Path(class): Path<String>,
    RawQuery(query): RawQuery,
    (uri, headers): (Uri, HeaderMap),
) -> Result<Response, PageError> {
    // A `GET` (the route's only method): the test datasource's exception
    // is drawn without a token check, for visitors too.
    crate::error_pages::shown_to_visitors(crate::error_pages::raised_on_public_page(
        show_request(
            state.as_ref(),
            &viewer,
            style,
            &class,
            query,
            (&uri, &headers),
        )
        .await,
        false,
    ))
}

async fn show_request<S: WebState>(
    state: &S,
    viewer: &WebUser,
    style: Style,
    class: &str,
    query: Option<String>,
    (uri, headers): (&Uri, &HeaderMap),
) -> Result<Response, PageError> {
    // A logged-out visitor: the Phabricator style only.
    if style != Style::Phabricator {
        viewer.require_logged_in()?;
    }
    viewer.require_application(state, APPLICATION).await?;
    let has_parameters = form_urlencoded::parse(query.as_deref().unwrap_or_default().as_bytes())
        .any(|(key, value)| key == "parameters" && !value.is_empty());
    if has_parameters || super::is_workflow(query.as_deref()) {
        return Err(PageError::Fallback("datasource parameters"));
    }
    // A class PHP's class map doesn't have, and a custom field proxy
    // without parameters (`getDatasourceApplicationClass()` throws): PHP's
    // 404.
    if !is_php_datasource(class) || class == CUSTOM_FIELD_PROXY {
        return Err(PageError::NotFound);
    }
    if class == TEST_DATASOURCE {
        return test_datasource(state, viewer).await;
    }
    let source = datasource(class).ok_or(PageError::Fallback("a datasource not ported"))?;
    let mut applications: Vec<&str> = source.application.as_deref().into_iter().collect();
    component_applications(source, &mut applications)
        .ok_or(PageError::Fallback("a datasource not ported"))?;
    // `PhabricatorApplicationQuery` without `withInstalled()`: the view
    // policy alone, installed or not.
    let visible = viewer.can_view_applications(state, &applications).await?;
    let usable = |class: &str| {
        applications
            .iter()
            .zip(&visible)
            .any(|(application, visible)| *application == class && *visible)
    };
    if source
        .application
        .as_deref()
        .is_some_and(|app| !usable(app))
    {
        return Err(PageError::NotFound);
    }
    let functions = all_functions(source, &usable);
    if style == Style::Phabricator {
        if let Some(reason) = page::unsupported_request(query.as_deref()) {
            return Err(PageError::Fallback(reason));
        }
        return phabricator(state, viewer, headers, &document(&functions)).await;
    }
    let html = super::remarkup_html(state, viewer, &document(&functions)).await?;
    Ok(PageBuilder::new("Typeahead Function Help")
        .icon("fa-book")
        .section(Section::untitled(Body::Html(html)))
        .build(state, viewer, uri)
        .into_response())
}

/// The page in the Phabricator style: the remarkup in a `PHUIDocumentView`.
async fn phabricator<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    text: &str,
) -> Result<Response, PageError> {
    let title = "Typeahead Function Help";
    let chrome = Chrome::load(state, viewer, headers).await?;
    let mut resources = Resources::new(0);
    crate::phui::layout::document_view_resources(&mut resources);
    // PHP renders the navigation sequences of a help it hasn't cached as
    // it fills the cache.
    let content = crate::remarkup::render_phui_view_uncached_too(
        state,
        &viewer.user.viewer(),
        &mut resources,
        text,
    )
    .await?;
    let body = crate::phui::layout::document_view(&mut resources, &Header::new(title), &content);
    let page = page::Page {
        title: title.to_owned(),
        application: &TYPEAHEAD,
        crumb_actions: Vec::new(),
        crumbs: vec![
            Crumb {
                name: TYPEAHEAD.name.to_owned(),
                href: Some(String::new()),
                icon: Some(TYPEAHEAD.icon.to_owned()),
            },
            Crumb {
                name: "Function Help".to_owned(),
                href: None,
                icon: None,
            },
        ],
        crumbs_border: true,
        nav: None,
        application_menu: Vec::new(),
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
    fn functions_are_listed_and_described() {
        let blocking = datasource("DifferentialBlockingReviewerDatasource").unwrap();
        let text = document(&blocking.functions.iter().collect::<Vec<_>>());
        assert!(text.contains(
            "| **blocking(**//reviewer//**)** | Blocking: ... | Select a blocking reviewer. |"
        ));
        assert!(text.contains("= blocking(reviewer) \u{b7} Blocking: ...\n\nThis function"));
        let empty = document(&[]);
        assert!(empty.contains("|---|---|---|\n\n= Using Typeahead Functions"));
    }

    #[test]
    fn composites_merge_their_usable_components_functions() {
        let logical = datasource("PhabricatorProjectLogicalDatasource").unwrap();
        let keys = |usable: &dyn Fn(&str) -> bool| {
            all_functions(logical, usable)
                .iter()
                .map(|function| function.key.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            keys(&|_| true),
            ["any", "not", "null", "only", "projects", "viewerprojects"]
        );
        assert_eq!(
            keys(&|app| app != "PhabricatorProjectApplication"),
            Vec::<&str>::new()
        );
        // The first function of a key wins: the owner datasource's viewer()
        // is `PhabricatorViewerDatasource`'s.
        let owner = datasource("PhabricatorPeopleOwnerDatasource").unwrap();
        let viewer = all_functions(owner, &|_| true)
            .into_iter()
            .find(|function| function.key == "viewer")
            .unwrap();
        assert!(
            viewer
                .description
                .starts_with("This function allows you to change")
        );
        let mut applications = Vec::new();
        component_applications(owner, &mut applications).unwrap();
        assert_eq!(
            applications,
            [
                "PhabricatorPeopleApplication",
                "PhabricatorProjectApplication"
            ]
        );
        assert!(datasource("PhabricatorTypeaheadTestNumbersDatasource").is_none());
        assert!(datasource("PhabricatorCustomFieldApplicationSearchDatasource").is_none());
    }
}
