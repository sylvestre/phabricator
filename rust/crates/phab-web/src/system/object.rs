//! `/object/<name>/` (`PhabricatorSystemObjectController`): a redirect to
//! the object a name (`D123`, `@alice`, `#tag`, a PHID) refers to, for the
//! names and objects `phid.lookup` reads. Other names, and the Ajax
//! (workflow) requests PHP answers with a redirect in JSON, go to PHP.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::Uri;
use axum::response::Response;
use phab_app_phid::handles;
use phab_conduit::Method as _;
use phab_core::Phid;
use serde_json::{Map, Value, json};

use super::no_query;
use crate::error::PageError;
use crate::harbormaster::{Scope, method_error};
use crate::state::WebState;
use crate::viewer::WebUser;

/// `PhabricatorSystemApplication`.
pub(crate) const APPLICATION: &str = "PhabricatorSystemApplication";

/// `GET /object/<name>/`.
pub(crate) async fn redirect<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path(name): Path<String>,
    uri: Uri,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    viewer.require_application(state, APPLICATION).await?;
    // Any parameter, `__ajax__` included (PHP's workflow answer).
    no_query(&uri)?;
    let scope = Scope::new(state, &viewer);
    let mut params = Map::new();
    params.insert("names".to_owned(), json!([name]));
    let found = phab_app_phid::methods::PhidLookup
        .execute(&scope.request_with(params))
        .await
        .map_err(method_error)?;
    let Some(phid) = found
        .get(&name)
        .and_then(|handle| handle.get("phid"))
        .and_then(Value::as_str)
    else {
        return Err(PageError::NotFound);
    };
    let phid = Phid::new(phid.to_owned());
    let loaded = handles::load(&scope.request(), std::slice::from_ref(&phid))
        .await
        .map_err(method_error)?;
    let handle = loaded.get(&phid).ok_or(PageError::NotFound)?;
    if handle.uri.is_empty() {
        // PHP's "No Object URI" dialog.
        return Err(PageError::Fallback("an object without a URI"));
    }
    Ok(crate::diffusion::redirect(state.config(), &handle.uri))
}
