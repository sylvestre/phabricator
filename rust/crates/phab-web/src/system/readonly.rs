//! `/readonly/<reason>/` (`PhabricatorSystemReadOnlyController`): why the
//! install is in read-only mode, as a page. Ajax (workflow) requests,
//! which PHP answers with its dialog, go to PHP.

use std::sync::Arc;

use axum::extract::{Path, RawQuery, State};
use axum::http::Uri;

use super::object::APPLICATION;
use super::{Body, Link, PageBuilder, Section};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::state::WebState;

/// The title, the paragraphs (HTML) and the button of a reason.
fn explanation(reason: &str) -> Option<(&'static str, Vec<String>, &'static str)> {
    let (title, paragraphs, button): (&str, Vec<&str>, &str) = match reason {
        "config" => (
            "Administrative Read-Only Mode",
            vec![
                "An administrator has placed this server into read-only mode.",
                "This mode may be used to perform temporary maintenance, test configuration, \
                 or archive an installation permanently.",
                "Read-only mode was enabled by the explicit action of a human administrator, \
                 so you can get more information about why it has been turned on by rolling \
                 your chair away from your desk and yelling \"Hey! Why is Phabricator in \
                 read-only mode??!\" using your very loudest outside voice.",
                "This mode is active because it is enabled in the configuration option \
                 \"\u{1}cluster.read-only\u{2}\".",
            ],
            "Wait Patiently",
        ),
        "masterless" => (
            "No Writable Database",
            vec![
                "This server is currently configured with no writable (\"master\") database, \
                 so it can not write new information anywhere. This server will run in \
                 read-only mode until an administrator reconfigures it with a writable \
                 database.",
                "This usually occurs when an administrator is actively working on fixing a \
                 temporary configuration or deployment problem.",
                "This mode is active because no database has a \"\u{1}master\u{2}\" role in \
                 the configuration option \"\u{1}cluster.databases\u{2}\".",
            ],
            "Wait Patiently",
        ),
        "unreachable" => (
            "Unable to Reach Master",
            vec![
                "This server was unable to connect to the writable (\"master\") database \
                 while handling this request, and automatically degraded into read-only mode.",
                "This may happen if there is a temporary network anomaly on the server side, \
                 like cosmic radiation or spooky ghosts. If this failure was caused by a \
                 transient service interruption, this server will recover momentarily.",
                "This may also indicate that a more serious failure has occurred. If this \
                 interruption does not resolve on its own, this server will soon detect the \
                 persistent disruption and degrade into read-only mode until the issue is \
                 resolved.",
            ],
            "Quite Unsettling",
        ),
        "severed" => (
            "Severed From Master",
            vec![
                "This server has consistently been unable to reach the writable (\"master\") \
                 database while processing recent requests.",
                "This likely indicates a severe misconfiguration or major service \
                 interruption.",
                "This server will periodically retry the connection and recover once service \
                 is restored. Most causes of persistent service interruption will require \
                 administrative intervention in order to restore service.",
                "Although this may be the result of a misconfiguration or operational error, \
                 this is also the state you reach if a meteor recently obliterated a \
                 datacenter.",
            ],
            "Panic!",
        ),
        _ => return None,
    };
    // `\u{1}` and `\u{2}` stand for `<tt>` and `</tt>`: `pht()` with an
    // HTML argument leaves its format as it is, and escapes the others.
    let mut paragraphs: Vec<String> = paragraphs
        .into_iter()
        .map(|paragraph| {
            if paragraph.contains('\u{1}') {
                paragraph.replace('\u{1}', "<tt>").replace('\u{2}', "</tt>")
            } else {
                escape(paragraph)
            }
        })
        .collect();
    if matches!(reason, "unreachable" | "severed") {
        paragraphs.push(escape(
            "This request was served from a replica database. Replica databases may lag \
             behind the master, so very recent activity may not be reflected in the UI. This \
             data will be restored if the master database is restored, but may have been lost \
             if the master database has been reduced to a pile of ash.",
        ));
    }
    paragraphs.push(escape(
        "In read-only mode you can read existing information, but you will not be able to \
         edit objects or create new objects until this mode is disabled.",
    ));
    Some((title, paragraphs, button))
}

/// `GET /readonly/<reason>/`.
pub(crate) async fn show<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    style: crate::style::Style,
    Path(reason): Path<String>,
    RawQuery(query): RawQuery,
    (uri, headers): (Uri, axum::http::HeaderMap),
) -> Result<axum::response::Response, PageError> {
    use axum::response::IntoResponse as _;
    // A logged-out visitor: the Phabricator style only.
    if style != crate::style::Style::Phabricator {
        viewer.require_logged_in()?;
    }
    let state = state.as_ref();
    viewer.require_application(state, APPLICATION).await?;
    if super::is_workflow(query.as_deref()) {
        return Err(PageError::Fallback("a workflow request"));
    }
    // An unknown reason: PHP's 404, the same page for logged-out visitors
    // ([`crate::error_pages::ShownToVisitors`]).
    let Some((title, mut paragraphs, button)) = explanation(&reason) else {
        return crate::error_pages::shown_to_visitors(Err(PageError::NotFound));
    };
    if viewer.user.is_admin {
        paragraphs.push(
            "As an administrator, you can review status information from the <a \
             href=\"/config/cluster/databases/\">Cluster Database Status</a> control panel. \
             This may provide more information about the current state of affairs."
                .to_owned(),
        );
    }
    if style == crate::style::Style::Phabricator {
        if let Some(reason) = crate::phui::page::unsupported_request(query.as_deref()) {
            return Err(PageError::Fallback(reason));
        }
        if query.is_some_and(|query| !query.is_empty()) {
            return Err(PageError::Fallback("query parameters"));
        }
        let dialog = crate::phui::views::Dialog {
            title: title.to_owned(),
            submit_uri: Some(uri.path().to_owned()),
            width_form: true,
            paragraphs,
            cancel_uri: "/".to_owned(),
            cancel_text: button.to_owned(),
            ..crate::phui::views::Dialog::default()
        };
        let crumbs = vec![crate::phui::views::Crumb {
            name: "System".to_owned(),
            href: Some(String::new()),
            icon: Some(SYSTEM_DIALOG.icon.to_owned()),
        }];
        return crate::revision_edit_page::application_dialog_page(
            state,
            &viewer,
            &headers,
            &dialog,
            (&SYSTEM_DIALOG, crumbs),
        )
        .await;
    }
    let body: String = paragraphs
        .iter()
        .flat_map(|paragraph| ["<p>", paragraph.as_str(), "</p>"])
        .collect();
    Ok(PageBuilder::new(title)
        .section(Section::untitled(Body::Html(body)))
        .side(Link::new(button, "/"))
        .build(state, &viewer, &uri)
        .into_response())
}

/// `PhabricatorSystemApplication`, as the chrome of its dialogs' pages.
pub(super) const SYSTEM_DIALOG: crate::phui::page::Application = crate::phui::page::Application {
    class: APPLICATION,
    name: "",
    icon: "fa-puzzle-piece",
    glyph: "",
    searchable: false,
    help: &[],
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reasons_have_their_explanations() {
        let (title, paragraphs, button) = explanation("config").unwrap();
        assert_eq!(title, "Administrative Read-Only Mode");
        assert_eq!(button, "Wait Patiently");
        assert!(paragraphs[3].contains("<tt>cluster.read-only</tt>"));
        assert!(paragraphs[2].contains("&quot;Hey! Why is Phabricator"));
        assert_eq!(paragraphs.len(), 5);
        assert_eq!(explanation("severed").unwrap().1.len(), 6);
        assert!(explanation("other").is_none());
    }
}
