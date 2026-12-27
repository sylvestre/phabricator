//! `/transactions/showolder/<phid>/`
//! (`PhabricatorApplicationTransactionShowOlderController`): the older
//! events of a timeline, which PHP's pages load when the viewer clicks
//! "Show Older Changes" (`phabricator-show-older-transactions`), as an
//! Ajax answer (`AphrontAjaxResponse`) byte for byte with PHP's.
//!
//! Ported: revisions, with the revision page's timeline
//! (`revision_view::timeline`), Herald rules, with the rule page's
//! (`herald::rule_older_events()`), build plans and steps, with their
//! pages' (`harbormaster::phabricator::plan_older_events()`,
//! `step_older_events()`), builds and buildables
//! (`build_older_events()`), dashboards and panels
//! (`dashboards::phui_pages::older_events()`) and files
//! (`files::page::older_events()`); each page holds 100
//! transactions and links to the next. A revision which doesn't exist is
//! PHP's 404, one the viewer can't see its policy exception (the "Login
//! Required" dialog of a logged-out visitor). Left to PHP (`421`): other
//! objects, other objects which don't load or the viewer can't see, both
//! cursors at once,
//! requests without the quote target the pages send, view data unlike the
//! revision page's, what the timeline leaves to PHP, and viewers whose
//! resources PHP serves otherwise.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, RawQuery, State};
use axum::http::HeaderMap;
use axum::response::Response;
use phab_app_differential::storage;
use phab_core::Phid;
use phab_policy::application;
use serde_json::{Value, json};

use crate::error::PageError;
use crate::herald::rule_page::TimelineCursor;
use crate::state::WebState;

/// `PhabricatorTransactionsApplication`, the controller's.
const TRANSACTIONS: &str = "PhabricatorTransactionsApplication";

/// `GET` or `POST /transactions/showolder/<phid>/`. Its 404 (a revision
/// which doesn't exist) is the same page for logged-out visitors as for
/// users ([`crate::error_pages::ShownToVisitors`]), in the workflow
/// request's metadata block.
pub(crate) async fn show_older<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicPostViewer(viewer): crate::viewer::PublicPostViewer,
    Path(phid): Path<String>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    crate::error_pages::shown_to_visitors(
        show_older_request(
            state.as_ref(),
            viewer,
            &phid,
            query.as_deref(),
            headers,
            &body,
        )
        .await,
    )
}

#[expect(
    clippy::too_many_lines,
    reason = "one page, as PHP's controller draws it"
)]
async fn show_older_request<S: WebState>(
    state: &S,
    viewer: crate::viewer::WebUser,
    phid: &str,
    query: Option<&str>,
    headers: HeaderMap,
    body: &Bytes,
) -> Result<Response, PageError> {
    let parameters = crate::datasource::parameters(query, body);
    if parameters.contains_key("__quicksand__") {
        return Err(PageError::Fallback("Quicksand requests"));
    }
    let is_rule = phid.starts_with("PHID-HRUL-");
    let is_plan = phid.starts_with("PHID-HMCP-");
    let is_step = phid.starts_with("PHID-HMCS-");
    let is_build = phid.starts_with("PHID-HMBD-") || phid.starts_with("PHID-HMBB-");
    let is_dashboard = phid.starts_with("PHID-DSHB-") || phid.starts_with("PHID-DSHP-");
    let is_file = phid.starts_with("PHID-FILE-");
    let other = is_rule || is_plan || is_step || is_build || is_dashboard || is_file;
    if !phid.starts_with("PHID-DREV-") && !other {
        return Err(PageError::Fallback("timelines of objects not ported"));
    }
    // A logged-out visitor (`shouldAllowPublic()`, no write: PHP checks no
    // CSRF token): revisions' older events, as their page's timeline.
    if other && viewer.is_anonymous() {
        return Err(PageError::Fallback("logged out"));
    }
    // The controller is Transactions' (which can't be uninstalled: only
    // the Spaces roadblock of `willBeginExecution()` applies); a viewer
    // who can't use Differential finds no revision, as
    // `PhabricatorPHIDType::loadObjects()` filters the query of an
    // application the viewer can't use: PHP's 404.
    viewer.require_application(state, TRANSACTIONS).await?;
    if !other
        && !viewer
            .can_see_applications(state, &[application::DIFFERENTIAL])
            .await?
            .contains(&true)
    {
        return Err(PageError::NotFound);
    }
    // `AphrontCursorPagerView::readFromRequest()`: `after`, or `before`
    // (newer transactions); both at once slice the page oddly, PHP's.
    let id = |name: &str| match parameters.get(name).map(String::as_str) {
        None | Some("") => Ok(None),
        Some(text) if text.len() < 10 && text.bytes().all(|byte| byte.is_ascii_digit()) => text
            .parse::<i64>()
            .map(Some)
            .map_err(|_| PageError::Fallback("unusual cursors")),
        Some(_) => Err(PageError::Fallback("unusual cursors")),
    };
    let after = match (id("after")?, id("before")?) {
        (Some(_), Some(_)) => return Err(PageError::Fallback("two cursors")),
        (Some(after), None) => Some(TimelineCursor::After(after)),
        (None, Some(before)) => Some(TimelineCursor::Before(before)),
        (None, None) => None,
    };
    if is_step || is_build || is_dashboard || is_file {
        let block = crate::hovercard::metadata_block(parameters.get("__metablock__"))?;
        crate::hovercard::viewer_time_zone(state, &viewer).await?;
        let mut resources = crate::phui::Resources::new(block);
        let target = (
            &Phid::new(phid),
            after,
            (
                parameters.get("quoteTargetID").map(String::as_str),
                parameters.get("quoteRef").map(String::as_str),
            ),
        );
        let timeline = if is_step {
            crate::harbormaster::phabricator::step_older_events(
                state,
                &viewer,
                &headers,
                target,
                &mut resources,
            )
            .await
        } else if is_build {
            crate::harbormaster::phabricator::build_older_events(
                state,
                &viewer,
                &headers,
                target,
                &mut resources,
            )
            .await
        } else if is_file {
            crate::files::page::older_events(state, &viewer, &headers, target, &mut resources).await
        } else {
            crate::dashboards::phui_pages::older_events(
                state,
                &viewer,
                &headers,
                target,
                &mut resources,
            )
            .await
        }
        .map_err(|error| match error {
            PageError::NotFound | PageError::PolicyDenied => {
                PageError::Fallback("objects which don't load")
            }
            other => other,
        })?;
        return answer(state, &headers, &resources, &timeline);
    }
    if is_plan {
        let block = crate::hovercard::metadata_block(parameters.get("__metablock__"))?;
        crate::hovercard::viewer_time_zone(state, &viewer).await?;
        let mut resources = crate::phui::Resources::new(block);
        let timeline = crate::harbormaster::phabricator::plan_older_events(
            state,
            &viewer,
            &headers,
            (
                &Phid::new(phid),
                after,
                (
                    parameters.get("quoteTargetID").map(String::as_str),
                    parameters.get("quoteRef").map(String::as_str),
                ),
            ),
            &mut resources,
        )
        .await
        .map_err(|error| match error {
            PageError::NotFound | PageError::PolicyDenied => {
                PageError::Fallback("objects which don't load")
            }
            other => other,
        })?;
        return answer(state, &headers, &resources, &timeline);
    }
    if is_rule {
        let block = crate::hovercard::metadata_block(parameters.get("__metablock__"))?;
        crate::hovercard::viewer_time_zone(state, &viewer).await?;
        let mut resources = crate::phui::Resources::new(block);
        let timeline = crate::herald::rule_older_events(
            state,
            &viewer,
            &headers,
            (
                &Phid::new(phid),
                after,
                (
                    parameters.get("quoteTargetID").map(String::as_str),
                    parameters.get("quoteRef").map(String::as_str),
                ),
            ),
            &mut resources,
        )
        .await
        .map_err(|error| match error {
            PageError::NotFound | PageError::PolicyDenied => {
                PageError::Fallback("objects which don't load")
            }
            other => other,
        })?;
        return answer(state, &headers, &resources, &timeline);
    }
    let (Some(quote_target), Some(quote_ref)) =
        (parameters.get("quoteTargetID"), parameters.get("quoteRef"))
    else {
        return Err(PageError::Fallback("timelines without quote targets"));
    };
    // `phutil_json_decode()`; PHP fails on the empty view data it falls
    // back to.
    let view_data: Value = parameters
        .get("viewData")
        .and_then(|text| serde_json::from_str(text).ok())
        .filter(Value::is_object)
        .ok_or(PageError::Fallback("unusual view data"))?;
    let block = crate::hovercard::metadata_block(parameters.get("__metablock__"))?;
    // The language and the postprocessor of the answer's resources.
    crate::hovercard::viewer_time_zone(state, &viewer).await?;

    // `PhabricatorObjectQuery`: PHP's 404 for a revision which doesn't
    // exist, the policy exception of `executeOne()` for one the viewer
    // doesn't see (a logged-out visitor's "Login Required" dialog).
    let found = storage::load_revisions(state.database(), &[Phid::new(phid)])
        .await?
        .pop()
        .ok_or(PageError::NotFound)?;
    let revision = crate::revision::visible_or_rejected(state, &viewer, found, || {
        crate::error_pages::Controller::new(&crate::transactions::TRANSACTIONS_DIALOG, "")
    })
    .await?;

    let mut resources = crate::phui::Resources::new(block);
    let timeline = crate::revision_view::older_events(
        state,
        &viewer,
        &headers,
        (&revision, &view_data),
        (after, (quote_target.as_str(), quote_ref.as_str())),
        &mut resources,
    )
    .await?;
    answer(state, &headers, &resources, &timeline)
}

/// PHP's `AphrontAjaxResponse` of the timeline's events.
fn answer<S: WebState>(
    state: &S,
    headers: &HeaderMap,
    resources: &crate::phui::Resources,
    timeline: &str,
) -> Result<Response, PageError> {
    let map =
        crate::celerity::load().ok_or(PageError::Fallback("a Celerity map Rust can't read"))?;
    let answer = resources
        .ajax_answer(
            &map,
            state.config(),
            "default",
            json!({ "timeline": timeline }),
        )
        .ok_or(PageError::Fallback("resources Rust can't find"))?;
    let body = format!(
        "for (;;);{}",
        phab_conduit::json::encode(&Value::Object(answer))
    );
    Ok(crate::datasource::ajax_response(state, headers, body))
}
