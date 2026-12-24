//! `/object/<name>/` (`PhabricatorSystemObjectController`): a redirect to
//! the object a name (`D123`, `@alice`, `#tag`, `rXYZ`, `R1`, `F1`, `B1`,
//! `H1`, `W1`, a PHID) refers to, as the header's search box jumps
//! ([`crate::datasource::object_jump()`]). Other names (commits, spaces and
//! events which exist), and the Ajax (workflow) requests PHP answers with a
//! redirect in JSON, go to PHP.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::Uri;
use axum::response::Response;

use super::no_query;
use crate::error::PageError;
use crate::state::WebState;

/// `PhabricatorSystemApplication`.
pub(crate) const APPLICATION: &str = "PhabricatorSystemApplication";

/// `GET /object/<name>/`. Its 404 is the same page for logged-out
/// visitors as for users ([`crate::error_pages::ShownToVisitors`]).
pub(crate) async fn redirect<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    Path(name): Path<String>,
    uri: Uri,
) -> Result<Response, PageError> {
    crate::error_pages::shown_to_visitors(
        redirect_request(state.as_ref(), &viewer, &name, &uri).await,
    )
}

async fn redirect_request<S: WebState>(
    state: &S,
    viewer: &crate::viewer::WebUser,
    name: &str,
    uri: &Uri,
) -> Result<Response, PageError> {
    viewer.require_application(state, APPLICATION).await?;
    // Any parameter, `__ajax__` included (PHP's workflow answer).
    no_query(uri)?;
    let uri = crate::datasource::object_jump(state, viewer, name)
        .await?
        .ok_or(PageError::NotFound)?;
    if uri.is_empty() {
        // PHP's "No Object URI" dialog.
        return Err(PageError::Fallback("an object without a URI"));
    }
    Ok(crate::diffusion::redirect(state.config(), &uri))
}
