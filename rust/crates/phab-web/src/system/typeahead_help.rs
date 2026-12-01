//! `/typeahead/help/<class>/` (`PhabricatorTypeaheadFunctionHelpController`):
//! the functions a typeahead control accepts, as PHP's remarkup document,
//! for the datasources Rust implements. Other classes (PHP answers those it
//! doesn't know with a 404, which Rust can't tell apart) and datasource
//! parameters go to PHP.

use std::sync::Arc;

use axum::extract::{Path, RawQuery, State};
use axum::http::Uri;

use super::{Body, PageBuilder, Section, SystemPage};
use crate::error::PageError;
use crate::response::Page;
use crate::state::WebState;
use crate::viewer::WebUser;

/// `PhabricatorTypeaheadApplication`.
const APPLICATION: &str = "PhabricatorTypeaheadApplication";

/// A function of `getDatasourceFunctions()`.
struct Function {
    key: &'static str,
    name: &'static str,
    arguments: &'static str,
    summary: &'static str,
    description: &'static str,
}

/// `DifferentialBlockingReviewerDatasource::getDatasourceFunctions()`.
const BLOCKING: Function = Function {
    key: "blocking",
    name: "Blocking: ...",
    arguments: "reviewer",
    summary: "Select a blocking reviewer.",
    description: "This function allows you to add a reviewer as a blocking reviewer. For \
                  example, this will add `alincoln` as a blocking reviewer: \n\n> \
                  blocking(alincoln)\n\n",
};

/// The application and the functions (`getAllDatasourceFunctions()`, by
/// key) of the datasources Rust implements.
fn datasource(class: &str) -> Option<(&'static str, &'static [Function])> {
    Some(match class {
        "PhabricatorPeopleDatasource" => ("PhabricatorPeopleApplication", &[]),
        "PhabricatorProjectDatasource" => ("PhabricatorProjectApplication", &[]),
        "DifferentialReviewerDatasource" | "DifferentialBlockingReviewerDatasource" => {
            ("PhabricatorDifferentialApplication", &[BLOCKING])
        }
        _ => return None,
    })
}

/// The remarkup document PHP renders.
fn document(functions: &[Function]) -> String {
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
        let signature = if function.arguments.is_empty() {
            format!("**{}()**", function.key)
        } else {
            format!("**{}(**//{}//**)**", function.key, function.arguments)
        };
        table.push(format!(
            "| {signature} | {} | {} |",
            function.name, function.summary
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
            function.key, function.arguments, function.name
        ));
        content.push(function.description.to_owned());
    }
    content.join("\n\n")
}

/// `GET /typeahead/help/<class>/`.
pub(crate) async fn show<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path(class): Path<String>,
    RawQuery(query): RawQuery,
    uri: Uri,
) -> Result<Page<SystemPage>, PageError> {
    let state = state.as_ref();
    viewer.require_application(state, APPLICATION).await?;
    let has_parameters = form_urlencoded::parse(query.as_deref().unwrap_or_default().as_bytes())
        .any(|(key, value)| key == "parameters" && !value.is_empty());
    if has_parameters || super::is_workflow(query.as_deref()) {
        return Err(PageError::Fallback("datasource parameters"));
    }
    let (application, functions) =
        datasource(&class).ok_or(PageError::Fallback("a datasource not ported"))?;
    if !viewer
        .can_see_applications(state, &[application])
        .await?
        .first()
        .copied()
        .unwrap_or(false)
    {
        return Err(PageError::NotFound);
    }
    let html = super::remarkup_html(state, &viewer, &document(functions)).await?;
    Ok(PageBuilder::new("Typeahead Function Help")
        .icon("fa-book")
        .section(Section::untitled(Body::Html(html)))
        .build(state, &viewer, &uri))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn functions_are_listed_and_described() {
        let text = document(&[BLOCKING]);
        assert!(text.contains(
            "| **blocking(**//reviewer//**)** | Blocking: ... | Select a blocking reviewer. |"
        ));
        assert!(text.contains("= blocking(reviewer) \u{b7} Blocking: ...\n\nThis function"));
        let empty = document(&[]);
        assert!(empty.contains("|---|---|---|\n\n= Using Typeahead Functions"));
    }
}
