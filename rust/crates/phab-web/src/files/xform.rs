//! `/file/xform/...` (`PhabricatorFileTransformController`): a thumbnail
//! of a file, as a redirect to the file the transform made.
//!
//! As for file data, the secret key in the URI is the only check: files
//! are loaded as the omnipotent viewer, deleted ones included. Rust
//! answers the transforms made already, with PHP's redirect to the
//! transformed file. PHP keeps the others (421): unknown files and wrong
//! keys (PHP's 404 and 403 pages), `?regenerate=true`, and transforms not
//! made yet, which PHP makes with `gd` and stores as a new file and a
//! `file_transformedfile` row; Rust can't make the same image bytes.

use std::sync::Arc;

use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use phab_core::Phid;
use phab_db::{DbError, rows};

use crate::error::fallback_response;
use crate::php_headers;
use crate::state::WebState;

/// The parts of the URI the controller reads.
#[derive(Debug, PartialEq, Eq)]
struct TransformUri<'a> {
    transform: &'a str,
    phid: &'a str,
    key: &'a str,
}

/// The route's pattern after `/file/xform/`, anchored:
/// `(?:@(?P<instance>[^/]+)/)?(?P<transform>[^/]+)/(?P<phid>[^/]+)/
/// (?P<key>[^/]+)/`.
fn parse_uri(rest: &str) -> Option<TransformUri<'_>> {
    let segments: Vec<&str> = rest.strip_suffix('/')?.split('/').collect();
    if segments.iter().any(|segment| segment.is_empty()) {
        return None;
    }
    let parts = match segments.as_slice() {
        [transform, phid, key] => (*transform, *phid, *key),
        [instance, transform, phid, key] if instance.starts_with('@') && instance.len() > 1 => {
            (*transform, *phid, *key)
        }
        _ => return None,
    };
    Some(TransformUri {
        transform: parts.0,
        phid: parts.1,
        key: parts.2,
    })
}

/// `loadTransform()`: the PHID of the file `transform` made of the file.
async fn load_transform(
    database: &phab_db::Database,
    original: &str,
    transform: &str,
) -> Result<Option<Phid>, DbError> {
    let sql = format!(
        "SELECT transformedPHID FROM {} WHERE originalPHID = ? AND transform = ? LIMIT 1",
        database.table("file", "file_transformedfile"),
    );
    phab_db::sqlx::query(&sql)
        .bind(original)
        .bind(transform)
        .fetch_optional(database.pool())
        .await?
        .map(|row| Ok(Phid::new(rows::text(&row, "transformedPHID")?)))
        .transpose()
}

/// `GET /file/xform/...`.
pub(crate) async fn xform<S: WebState>(
    State(state): State<Arc<S>>,
    method: Method,
    headers: HeaderMap,
    Path(rest): Path<String>,
    RawQuery(query): RawQuery,
    pending: Option<axum::Extension<crate::viewer::PendingAnonymousSession>>,
) -> Response {
    let answer = match serve(&*state, &method, &headers, &rest, query.as_deref()).await {
        Ok(answer) => answer,
        Err(reason) => return fallback_response(reason),
    };
    match anonymous_session(&*state, &headers, pending.as_ref().map(|found| &found.0)) {
        Ok(()) => answer,
        Err(reason) => fallback_response(reason),
    }
}

/// `willBeginExecution()` before the controller runs (`wip/system-tail-5`):
/// a request without a session cookie gets an anonymous session, set as a
/// cookie when the host may set cookies (`canSetCookies()`: not on the
/// file domain), whether or not the install is public. Rust sets the token
/// [`crate::viewer::anonymous_session()`] gave the request of a public
/// install; a private install's is PHP's.
fn anonymous_session<S: WebState>(
    state: &S,
    headers: &HeaderMap,
    pending: Option<&crate::viewer::PendingAnonymousSession>,
) -> Result<(), &'static str> {
    if crate::cookies::request_cookie(headers, phab_auth::session::SESSION_COOKIE)
        .is_some_and(|token| !token.is_empty())
        || crate::cookies::cookie_domain(headers, state.config()).is_none()
    {
        return Ok(());
    }
    pending
        .ok_or("the anonymous session of a private install")?
        .mark_used();
    Ok(())
}

async fn serve<S: WebState>(
    state: &S,
    method: &Method,
    request: &HeaderMap,
    rest: &str,
    query: Option<&str>,
) -> Result<Response, &'static str> {
    if method != Method::GET && method != Method::HEAD {
        return Err("a transform request which is not a GET");
    }
    let uri = parse_uri(rest).ok_or("a transform URI PHP doesn't route")?;
    let database = state.database();
    let config = state.config();
    let file = phab_app_files::load_by_phids(database, &[Phid::new(uri.phid)])
        .await
        .map_err(|_| "a file which could not be loaded")?
        .into_iter()
        .next()
        .ok_or("an unknown file")?;
    if file.secret_key != uri.key {
        return Err("a transform URI with a wrong key");
    }
    if form_urlencoded::parse(query.unwrap_or("").as_bytes()).any(|(key, _)| key == "regenerate") {
        return Err("a transform to regenerate");
    }
    let transformed = load_transform(database, file.phid.as_str(), uri.transform)
        .await
        .map_err(|_| "a transform which could not be loaded")?
        .ok_or("a transform not made yet")?;
    let transformed = phab_app_files::load_by_phids(database, &[transformed])
        .await
        .map_err(|_| "a file which could not be loaded")?
        .into_iter()
        .next()
        .ok_or("a transform whose file is gone")?;

    // `getRedirectResponse()`: the best URI, made absolute when it is a
    // path on the install.
    let best = transformed.best_uri(config);
    let location = if best.starts_with('/') {
        config.uri(&best).unwrap_or(best)
    } else {
        best
    };
    let mut response = StatusCode::FOUND.into_response();
    let headers = response.headers_mut();
    php_headers::base_headers(headers, config, request);
    headers.insert(
        header::LOCATION,
        HeaderValue::from_str(&location).map_err(|_| "a location which is not a header")?,
    );
    php_headers::cache_headers(headers, &php_headers::Options { cache: None }, state.now());
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uris_are_parsed_like_the_route() {
        let parsed = TransformUri {
            transform: "thumb",
            phid: "PHID-FILE-1",
            key: "key",
        };
        assert_eq!(parse_uri("thumb/PHID-FILE-1/key/"), Some(parsed));
        assert_eq!(
            parse_uri("@x/thumb/PHID-FILE-1/key/").map(|uri| uri.key),
            Some("key")
        );
        // Three segments: "@x" is the transform.
        assert_eq!(
            parse_uri("@x/PHID-FILE-1/key/").map(|uri| uri.transform),
            Some("@x")
        );
        assert_eq!(parse_uri("thumb/PHID-FILE-1/key"), None);
        assert_eq!(parse_uri("thumb/PHID-FILE-1/key/x/"), None);
        assert_eq!(parse_uri("thumb//key/"), None);
    }
}
