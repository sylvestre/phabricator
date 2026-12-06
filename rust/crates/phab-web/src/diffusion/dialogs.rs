//! The dialogs of Diffusion's repository pages in the Phabricator style,
//! as pages: "Clone Repository" (`DiffusionCloneController`), with the
//! URIs to show (`DiffusionCloneURIView`) or "Repository has no URIs
//! set.", and "Compare Against" (`DiffusionCompareController`) before a
//! request names both refs.
//!
//! Left to PHP (`421`): URIs `PhutilURI` may read differently, ambiguous
//! refs, query strings, and the comparisons themselves.

use axum::http::HeaderMap;
use axum::response::Response;
use phab_app_diffusion::php::Key;

use super::search::DIFFUSION;
use super::{Context, Link};
use crate::error::PageError;
use crate::harbormaster::method_error;
use crate::phui::form::Control;
use crate::phui::page::{self, Application};
use crate::phui::views::{Crumb, Dialog, LazyHtml};
use crate::state::WebState;
use crate::viewer::WebUser;

/// Diffusion, as its dialogs' pages name it: no application in the
/// title.
const DIFFUSION_DIALOG: Application = Application {
    name: "",
    glyph: "",
    ..DIFFUSION
};

/// The application's crumb, before the dialog's title.
fn crumbs() -> Vec<Crumb> {
    vec![Crumb {
        name: DIFFUSION.name.to_owned(),
        href: Some("/diffusion/".to_owned()),
        icon: Some(DIFFUSION.icon.to_owned()),
    }]
}

/// The dialog as a page: Diffusion's controllers require the
/// repository's CSS first, and then the controller's (`css`).
async fn dialog_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    (dialog, css): (&Dialog, &[&str]),
) -> Result<Response, PageError> {
    let mut resources = crate::phui::Resources::new(0);
    resources.require("diffusion-repository-css");
    for symbol in css {
        resources.require(symbol);
    }
    crate::revision_edit_page::application_dialog_page_in(
        state,
        viewer,
        headers,
        (resources, dialog),
        (&DIFFUSION_DIALOG, crumbs()),
        None,
    )
    .await
}

fn check_query(query: Option<&str>) -> Result<(), PageError> {
    if let Some(reason) = page::unsupported_request(query) {
        return Err(PageError::Fallback(reason));
    }
    if query.is_some_and(|query| !query.is_empty()) {
        return Err(PageError::Fallback("a query string"));
    }
    Ok(())
}

/// `DiffusionCloneURIView` of an external URI, as `display` shows it.
fn clone_uri_view(resources: &mut crate::phui::Resources, display: &str) -> String {
    use crate::phui::views::{Button, Icon};
    use crate::phui::{Attrs, javelin_tag, phutil_tag};
    resources.require("diffusion-icons-css");
    resources.init_behavior("select-content");
    let uri_id = resources.unique_id();
    let input = javelin_tag(
        resources,
        "input",
        Attrs::new()
            .with("id", uri_id.as_str())
            .with("type", "text")
            .with("value", display)
            .with("class", "diffusion-clone-uri")
            .with("readonly", "true"),
        None,
    );
    let mut io = Button {
        color: Some("grey"),
        icon: Some(Icon::new("fa-cloud")),
        ..Button::link("#")
    };
    io.view
        .sigils
        .extend(["select-content".to_owned(), "has-tooltip".to_owned()]);
    io.view.metadata = Some(serde_json::json!({ "tip": "External", "selectID": uri_id }));
    let io = io.render(resources);
    let credentials = Button {
        color: Some("grey"),
        icon: Some(Icon::new("fa-key")),
        tooltip: Some("External".to_owned()),
        disabled: true,
        ..Button::link("#")
    }
    .render(resources);
    let cells = format!(
        "{}{}{}",
        phutil_tag("td", &Attrs::new(), Some(&input)),
        phutil_tag("th", &Attrs::new(), Some(&io)),
        phutil_tag("th", &Attrs::new(), Some(&credentials)),
    );
    phutil_tag(
        "table",
        &Attrs::new().with("class", "diffusion-clone-uri-table"),
        Some(&phutil_tag("tr", &Attrs::new(), Some(&cells))),
    )
}

/// `GET <repository>/clone/` in the Phabricator style: the URIs to clone
/// from, or "Repository has no URIs set.", with "Close" back to the
/// branch's root.
pub(crate) async fn clone<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    context: Context,
    query: Option<&str>,
) -> Result<Response, PageError> {
    check_query(query)?;
    let uris = crate::diffusion::uris::shown_display_uris(state, &context).await?;
    if !context.ref_alternatives().await?.is_empty() {
        return Err(PageError::Fallback("ambiguous refs"));
    }
    let close = context.uri(
        "branch",
        Link {
            path: Some("/"),
            ..Link::default()
        },
    );
    let dialog = Dialog {
        title: "Clone Repository".to_owned(),
        submit_uri: Some(context.uri("clone", Link::default())),
        width_form: true,
        children: Some(LazyHtml(std::sync::Arc::new(move |resources| {
            if uris.is_empty() {
                return crate::phui::layout::info_view_icon(
                    resources,
                    "notice",
                    None,
                    Some("Repository has no URIs set."),
                );
            }
            // `PHUIPropertyListView` renders its values as it renders.
            resources.require("phui-property-list-view-css");
            let properties: Vec<(String, String)> = uris
                .iter()
                .map(|display| {
                    (
                        crate::phui::div("diffusion-clone-label", "Clone"),
                        clone_uri_view(resources, display),
                    )
                })
                .collect();
            crate::phui::views::property_list_view_html(resources, &properties, false)
        }))),
        cancel_uri: close,
        cancel_text: "Close".to_owned(),
        ..Dialog::default()
    };
    dialog_page(state, viewer, headers, (&dialog, &[])).await
}

/// `GET <repository>/compare/` in the Phabricator style, without refs:
/// the "Compare Against" dialog with the branch as the head.
pub(crate) async fn compare<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    context: Context,
    query: Option<&str>,
) -> Result<Response, PageError> {
    check_query(query)?;
    let head = context
        .commit
        .clone()
        .filter(|commit| !commit.is_empty())
        .unwrap_or_else(|| context.branch.clone());
    // Without `against`, the default branch is proposed unless it is the
    // head: then PHP compares nothing and asks.
    if context.default_branch() != head {
        return Err(PageError::Fallback(
            "comparisons against the default branch",
        ));
    }
    let resolved = context
        .drequest
        .resolve_refs(&context.scope.request(), std::slice::from_ref(&head), &[])
        .await
        .map_err(method_error)?;
    if !resolved.contains_key(&Key::from_text(&head)) {
        return Err(PageError::Fallback("a head which doesn't resolve"));
    }
    let user_name = viewer.user.user_name.clone();
    let controls = vec![
        Control::Text {
            label: "Head".to_owned(),
            name: "head".to_owned(),
            value: Some(head),
            placeholder: None,
        },
        Control::Text {
            label: "Against".to_owned(),
            name: "against".to_owned(),
            value: Some(String::new()),
            placeholder: None,
        },
    ];
    let dialog = Dialog {
        title: "Compare Against".to_owned(),
        submit_uri: Some(context.uri("compare", Link::default())),
        width_form: true,
        children: Some(LazyHtml(std::sync::Arc::new(move |resources| {
            crate::phui::form::layout_view(resources, &user_name, &controls)
        }))),
        submit: Some("Compare".to_owned()),
        cancel_uri: format!("{}browse/", context.repository.uri()),
        cancel_text: "Cancel".to_owned(),
        ..Dialog::default()
    };
    dialog_page(state, viewer, headers, (&dialog, &["diffusion-css"])).await
}
