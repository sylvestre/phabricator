//! The panel type chooser (`buildPanelTypeResponse()` of
//! `PhabricatorDashboardPanelEditController`): `/dashboard/panel/edit/`
//! without a known `panelType` answers a "Choose Panel Type" dialog, a big
//! flush list of the panel types (`getAllPanelTypes()`), each linking to
//! the request's URI with its `panelType`. To a workflow request, the
//! dialog as JSON; in the Phabricator style, PHP's page of the dialog. The
//! chooser writes nothing and reads no form, so a post shows it as a get
//! does; posts with an invalid CSRF token are left to PHP. The modern
//! style lists the same links in its own dialog.

use axum::http::Uri;
use axum::response::{IntoResponse, Response};
use phab_core::Phid;

use phab_app_dashboard::storage;

use super::dialogs;
use crate::diff_html::escape;
use crate::error::PageError;
use crate::login::request::LoginRequest;
use crate::modern_dialog::{DialogLink, ModernDialog};
use crate::phui::views::{Attribute, Icon, LazyHtml, ObjectItem, ObjectList};
use crate::state::WebState;
use crate::viewer::WebUser;
use crate::workflow;

/// `PhabricatorDashboardPanelType`s in the class map's order: key, name,
/// icon and description.
const PANEL_TYPES: [(&str, &str, &str, &str); 3] = [
    (
        "query",
        "Query Panel",
        "fa-search",
        "Show results of a search query, like the most recently filed tasks or revisions you \
         need to review.",
    ),
    (
        "tabs",
        "Tab Panel",
        "fa-columns",
        "Use tabs to switch between several other panels.",
    ),
    (
        "text",
        "Text Panel",
        "fa-file-text-o",
        "Add a text panel to the dashboard to provide instructions or context.",
    ),
];

/// The request's URI (`getRequestURI()`) with `panelType` replaced
/// (`replaceQueryParam()`: removed, then appended), encoded as
/// `PhutilURI` encodes its query (`rawurlencode()`).
fn type_uri(uri: &Uri, panel_type: &str) -> String {
    let mut pairs: Vec<(String, String)> =
        form_urlencoded::parse(uri.query().unwrap_or_default().as_bytes())
            .filter(|(key, _)| key != "panelType")
            .map(|(key, value)| (key.into_owned(), value.into_owned()))
            .collect();
    pairs.push(("panelType".to_owned(), panel_type.to_owned()));
    let query: Vec<String> = pairs
        .iter()
        .map(|(key, value)| {
            format!(
                "{}={}",
                phab_auth::oauth::rawurlencode(key),
                phab_auth::oauth::rawurlencode(value)
            )
        })
        .collect();
    format!("{}?{}", uri.path(), query.join("&"))
}

/// The cancel URI: the context's (`contextPHID`, a dashboard the viewer
/// sees and edits), or the panel list.
async fn cancel_uri<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
) -> Result<String, PageError> {
    let Some(phid) = request.nonempty_str("contextPHID") else {
        return Ok("/dashboard/panel/".to_owned());
    };
    let phid = Phid::new(phid);
    if phid.phid_type() != storage::DASHBOARD {
        return Err(PageError::Fallback("contexts which aren't dashboards"));
    }
    let found = storage::load_dashboards(state.database(), std::slice::from_ref(&phid)).await?;
    if found.is_empty() {
        // PHP's 404.
        return Err(PageError::NotFound);
    }
    match super::edit::visible(state, viewer, found).await? {
        Some((dashboard, true)) => Ok(dashboard.uri()),
        // The object query's policy exception.
        _ => Err(PageError::Fallback("contexts the viewer can't edit")),
    }
}

/// The chooser's dialog, in PHP's markup.
pub(super) async fn respond<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
) -> Result<Response, PageError> {
    if workflow::is_quicksand(request) {
        return Err(PageError::Fallback("a workflow request"));
    }
    if request.is_post() && !workflow::has_valid_csrf(state, viewer, request)? {
        return Err(PageError::Fallback("invalid CSRF tokens"));
    }
    let cancel = cancel_uri(state, viewer, request).await?;
    if !dialogs::is_php_markup(request) {
        let links = PANEL_TYPES
            .iter()
            .map(|(key, name, _, description)| DialogLink {
                label: (*name).to_owned(),
                href: type_uri(&request.uri, key),
                description: (*description).to_owned(),
            })
            .collect();
        let title = "Choose Panel Type".to_owned();
        let dialog = ModernDialog::new(state, viewer, &request.uri, title, cancel).links(links);
        return Ok(dialog.response());
    }
    let items: Vec<ObjectItem> = PANEL_TYPES
        .iter()
        .map(|(key, name, icon, description)| ObjectItem {
            header: (*name).to_owned(),
            image_icon: Some(Icon::new(*icon)),
            attributes: vec![Attribute::Html(escape(description))],
            clickable: true,
            href: Some(type_uri(&request.uri, key)),
            ..ObjectItem::default()
        })
        .collect();
    let list = ObjectList {
        items,
        flush: true,
        big: true,
        ..ObjectList::default()
    };
    let mut dialog = dialogs::new_dialog(request, "Choose Panel Type", cancel);
    dialog.width_form = true;
    dialog.children = Some(LazyHtml(std::sync::Arc::new(move |resources| {
        list.render(resources)
    })));
    dialogs::answer(state, viewer, request, &dialog, || {
        PageError::Fallback("the panel type chooser").into_response()
    })
    .await
}
