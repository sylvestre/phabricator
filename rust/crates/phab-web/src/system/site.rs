//! `/robots.txt` (`PhabricatorRobotsPlatformController`, or
//! `PhabricatorRobotsResourceController` on the file domain) and
//! `/favicon.ico` (`PhabricatorFaviconController`), with PHP's bytes and
//! headers.
//!
//! The favicon is the 64x64 icon PHP composes once and stores as a
//! transform of its template (`PhabricatorFaviconRef::newURI()`), whose
//! URI it caches: Rust redirects to that file (the cached URI, or the
//! transform's, then cached as PHP caches it: `phui::page::favicon_uris()`),
//! and leaves its creation (no stored transform or no template file yet)
//! and custom icons (`ui.favicons`) to PHP. A host neither PHP site serves
//! goes to PHP too.

use std::sync::Arc;

use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use phab_core::{Config, hash, php};
use phab_db::phpser::{self, Key, Value};

use super::object::APPLICATION;
use crate::error::PageError;
use crate::php_headers::{self, Options};
use crate::state::WebState;

/// Which of PHP's sites serves a host (`AphrontSite::newSiteForRequest()`,
/// the platform first).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Site {
    Platform,
    Resource,
}

/// `PhutilURI::getDomain()` of a configured URI.
fn domain_of(uri: &str) -> Option<String> {
    reqwest::Url::parse(uri)
        .ok()
        .and_then(|uri| uri.host_str().map(str::to_owned))
}

/// The site of the request's host, or `None` when neither serves it.
fn site(config: &Config, headers: &HeaderMap) -> Option<Site> {
    let base = config.nonempty_string("phabricator.base-uri");
    if base.is_none() {
        return Some(Site::Platform);
    }
    let host = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .and_then(|host| reqwest::Url::parse(&format!("http://{host}")).ok())
        .and_then(|uri| uri.host_str().map(str::to_owned))?;
    let matches = |uri: &str| !uri.is_empty() && domain_of(uri).as_deref() == Some(host.as_str());
    let mut platform: Vec<&str> = base.into_iter().collect();
    platform.extend(config.string("phabricator.production-uri"));
    if let Some(serde_json::Value::Array(allowed)) = config.value("phabricator.allowed-uris") {
        platform.extend(allowed.iter().filter_map(serde_json::Value::as_str));
    }
    if platform.into_iter().any(matches) {
        return Some(Site::Platform);
    }
    match config.string("security.alternate-file-domain") {
        Some(uri) if matches(uri) => Some(Site::Resource),
        _ => None,
    }
}

/// The rules of `newRobotsRules()`, one per line.
fn robots_rules(site: Site) -> &'static str {
    match site {
        Site::Platform => {
            "User-Agent: *\nDisallow: /diffusion/\nDisallow: /source/\nCrawl-delay: 1\n"
        }
        Site::Resource => "User-Agent: *\nDisallow: /\nCrawl-delay: 1\n",
    }
}

/// `GET /robots.txt`: an `AphrontPlainTextResponse`, cached for two hours
/// by anyone. The controllers don't require a login: on the platform, a
/// logged-out visitor of a public install is served with the anonymous
/// session PHP gives them (its cookie set); on the file domain, where PHP
/// sets no cookie, the viewer isn't read.
pub(crate) async fn robots<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: Result<crate::viewer::PublicViewer, PageError>,
    headers: HeaderMap,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    let site = site(state.config(), &headers).ok_or(PageError::Fallback("another site"))?;
    if site == Site::Platform {
        let crate::viewer::PublicViewer(viewer) = viewer?;
        viewer.require_application(state, APPLICATION).await?;
    }
    let mut response = Response::new(axum::body::Body::empty());
    let response_headers = response.headers_mut();
    php_headers::base_headers(response_headers, state.config(), &headers);
    response_headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    // PHP's answer, marked as the pages are so the parity scripts compare
    // it (`wip/system-tail-5`).
    response_headers.insert(
        header::HeaderName::from_static("x-phab-style"),
        HeaderValue::from_static("phabricator"),
    );
    php_headers::cache_headers(
        response_headers,
        &Options {
            cache: Some((2 * 60 * 60, true)),
        },
        state.now(),
    );
    let body = php_headers::compress_output(
        response_headers,
        &headers,
        robots_rules(site).as_bytes().to_vec(),
    );
    *response.body_mut() = axum::body::Body::from(body);
    Ok(response)
}

/// A builtin resource of `PhabricatorFaviconRef::getBuiltinResources()`.
fn builtin_resource(source: &str, size: i64, emblem: Option<&str>) -> Value {
    let mut entries = vec![
        (Key::from("source-type"), Value::str("builtin")),
        (Key::from("source"), Value::str(source)),
        (Key::from("version"), Value::Int(1)),
        (Key::from("width"), Value::Int(size)),
        (Key::from("height"), Value::Int(size)),
    ];
    if let Some(emblem) = emblem {
        entries.push((Key::from("emblem"), Value::str(emblem)));
    }
    entries.push((Key::from("default"), Value::Bool(true)));
    Value::Array(entries)
}

/// `PhabricatorEnv::getProductionURI('/')`.
fn production_root(config: &Config) -> Option<String> {
    let base = config
        .value("phabricator.production-uri")
        .filter(|value| php::is_truthy(value))
        .and_then(serde_json::Value::as_str)
        .or_else(|| config.nonempty_string("phabricator.base-uri"))?;
    Some(format!("{}/", base.trim_end_matches('/')))
}

/// `PhabricatorFaviconRef::newConfigurationDigest()` without custom
/// resources, on a PHP with `imagepng()`.
fn configuration_digest(config: &Config) -> Option<String> {
    let resources = Value::list([
        builtin_resource("favicon/default-76x76.png", 76, None),
        builtin_resource("favicon/default-120x120.png", 120, None),
        builtin_resource("favicon/default-128x128.png", 128, None),
        builtin_resource("favicon/default-152x152.png", 152, None),
        builtin_resource("favicon/dot-pink-64x64.png", 64, Some("dot-pink")),
        builtin_resource("favicon/dot-red-64x64.png", 64, Some("dot-red")),
    ]);
    let cdn = config
        .value("security.alternate-file-domain")
        .map_or(Value::Null, phpser::from_json);
    let inputs = Value::Array(vec![
        (Key::from("resources"), resources),
        (Key::from("prod"), Value::str(&production_root(config)?)),
        (Key::from("cdn"), cdn),
        (Key::from("havepng"), Value::Bool(true)),
    ]);
    Some(hash::digest_for_index(&phpser::serialize(&inputs)))
}

/// The cache key of the 64x64 favicon without emblems
/// (`PhabricatorFaviconRefQuery::execute()`).
fn favicon_key(config: &Config) -> Option<String> {
    let reference = Value::Array(vec![
        (Key::from("width"), Value::Int(64)),
        (Key::from("height"), Value::Int(64)),
        (
            Key::from("emblems"),
            Value::list([Value::Null, Value::Null, Value::Null, Value::Null]),
        ),
    ]);
    let digest = hash::digest_for_index(&phpser::serialize(&reference));
    Some(format!(
        "favicon({},{digest},8)",
        configuration_digest(config)?
    ))
}

/// `GET /favicon.ico`: the external redirect to the favicon file, for
/// users and the logged-out visitors of a public install (the controller
/// doesn't require a login).
pub(crate) async fn favicon<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    headers: HeaderMap,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    let config = state.config();
    if site(config, &headers) != Some(Site::Platform) {
        // The file domain has no favicon route.
        return Err(PageError::Fallback("another site"));
    }
    viewer.require_application(state, APPLICATION).await?;
    match config.value("ui.favicons") {
        None | Some(serde_json::Value::Null) => {}
        Some(serde_json::Value::Array(custom)) if custom.is_empty() => {}
        Some(serde_json::Value::Object(custom)) if custom.is_empty() => {}
        Some(_) => return Err(PageError::Fallback("custom favicons")),
    }
    let key = favicon_key(config).ok_or(PageError::Fallback("an install without a base URI"))?;
    let location = crate::phui::page::favicon_uris(state, &[(key, 64, None)])
        .await?
        .remove(0);
    let mut response = StatusCode::FOUND.into_response();
    let response_headers = response.headers_mut();
    php_headers::base_headers(response_headers, config, &headers);
    response_headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=UTF-8"),
    );
    php_headers::cache_headers(response_headers, &Options::default(), state.now());
    let location =
        HeaderValue::from_str(&location).map_err(|error| PageError::Internal(Box::new(error)))?;
    response_headers.insert(header::LOCATION, location);
    Ok(response)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn config(value: serde_json::Value) -> Config {
        let mut config = Config::default();
        if let serde_json::Value::Object(values) = value {
            config.push_layer("test", values);
        }
        config
    }

    #[test]
    fn robots_rules_depend_on_the_site() {
        let config = config(json!({
            "phabricator.base-uri": "http://phab.example/",
            "security.alternate-file-domain": "http://files.example/",
        }));
        let host = |host: &str| {
            let mut headers = HeaderMap::new();
            headers.insert(header::HOST, HeaderValue::from_str(host).unwrap());
            headers
        };
        assert_eq!(site(&config, &host("phab.example")), Some(Site::Platform));
        assert_eq!(
            site(&config, &host("phab.example:8080")),
            Some(Site::Platform)
        );
        assert_eq!(site(&config, &host("files.example")), Some(Site::Resource));
        assert_eq!(site(&config, &host("other.example")), None);
        assert_eq!(
            robots_rules(Site::Resource),
            "User-Agent: *\nDisallow: /\nCrawl-delay: 1\n"
        );
    }

    // The keys PHP stored on the development stack, whose base URI and file
    // domain are both `http://phab-rust-1.tail153c3.ts.net/`.
    #[test]
    fn favicon_keys_match_php() {
        let config = config(json!({
            "phabricator.base-uri": "http://phab-rust-1.tail153c3.ts.net/",
            "security.alternate-file-domain": "http://phab-rust-1.tail153c3.ts.net/",
        }));
        assert_eq!(
            favicon_key(&config).unwrap(),
            "favicon(oHV60zx87RP0,wAK4LaieqDA3,8)"
        );
    }
}
