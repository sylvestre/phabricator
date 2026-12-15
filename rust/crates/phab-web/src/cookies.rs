//! The cookies PHP sets as `AphrontRequest` does: their `Set-Cookie`
//! lines (`setCookieWithExpiration()`, through PHP's `setcookie()`), the
//! domain they are set on (`getCookieDomainURI()`), the submit cookie of
//! edit forms (`PhabricatorCookies::COOKIE_SUBMIT`) and
//! `updateEphemeralCookies()`, which clears that cookie on every request
//! which sends it, whatever the page.

use std::sync::Arc;

use axum::extract::Request;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::Response;
use phab_core::Config;

use crate::state::WebState;
use crate::time;

/// `PhabricatorCookies::COOKIE_SUBMIT`: the edit engine whose form was
/// just saved, read (and cleared) by the next request.
pub(crate) const SUBMIT_COOKIE: &str = "phfrm";

/// `setClearCookie()`'s expiry: 30 days ago.
const CLEARED_AGE: i64 = 60 * 60 * 24 * 30;

/// `PhabricatorEditEngine::getEditEngineSubmitKey()`.
pub(crate) fn submit_key(engine_key: &str) -> String {
    format!("edit-engine/{engine_key}")
}

/// `rawurldecode()` of the value of the request's first cookie `name`, as
/// `$_COOKIE` holds it, a cookie PHP deleted reading as missing
/// (`getCookie()`).
pub(crate) fn request_cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(key, _)| *key == name)
        .map(|(_, value)| crate::login::request::rawurldecode(value))
        .filter(|value| value != "deleted")
}

/// `isHTTPS()`: nginx says how the client reached it.
fn is_https(headers: &HeaderMap) -> bool {
    headers
        .get("x-forwarded-proto")
        .is_some_and(|value| value.as_bytes().eq_ignore_ascii_case(b"https"))
}

/// `getHost()`: the domain of the `Host` header, parsed like a URI so
/// that `real.example:x@evil.example` gives `evil.example`.
fn host(headers: &HeaderMap) -> Option<String> {
    let host = headers.get(header::HOST)?.to_str().ok()?;
    let parsed = reqwest::Url::parse(&format!("http://{host}")).ok()?;
    parsed.host_str().map(str::to_owned)
}

/// `getCookieDomainURI()`: the domain cookies are set on and whether they
/// are secure, or `None` when PHP refuses to set cookies (it throws "Bad
/// Host Header").
pub(crate) fn cookie_domain(headers: &HeaderMap, config: &Config) -> Option<(String, bool)> {
    if config.truthy("security.require-https") && !is_https(headers) {
        return None;
    }
    let host = host(headers)?;
    let Some(base_uri) = config.nonempty_string("phabricator.base-uri") else {
        return Some((host, false));
    };
    let alternates = config
        .value("phabricator.allowed-uris")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(serde_json::Value::as_str);
    std::iter::once(base_uri)
        .chain(alternates)
        .filter_map(|uri| reqwest::Url::parse(uri).ok())
        .find(|uri| uri.host_str() == Some(host.as_str()))
        .map(|uri| (host, uri.scheme() == "https"))
}

/// The `Set-Cookie` line of PHP's `setcookie($name, $value, $expires,
/// '/', $domain, $secure, true)`: a value set to "" deletes the cookie,
/// an expiry of `None` (0) makes a cookie for the browser session.
pub(crate) fn set_cookie_line(
    (name, value): (&str, &str),
    expires: Option<i64>,
    now: i64,
    (domain, secure): (&str, bool),
) -> String {
    let mut line = if value.is_empty() {
        format!(
            "{name}=deleted; expires={}; Max-Age=0",
            time::format_cookie_expiry(1)
        )
    } else {
        match expires {
            Some(expires) => format!(
                "{name}={}; expires={}; Max-Age={}",
                crate::login::request::rawurlencode(value),
                time::format_cookie_expiry(expires),
                (expires - now).max(0)
            ),
            None => format!("{name}={}", crate::login::request::rawurlencode(value)),
        }
    };
    line.push_str("; path=/; domain=");
    line.push_str(domain);
    if secure {
        line.push_str("; secure");
    }
    line.push_str("; HttpOnly");
    line
}

/// `clearCookie()`'s line.
pub(crate) fn clear_cookie_line(name: &str, now: i64, domain: (&str, bool)) -> String {
    set_cookie_line((name, ""), Some(now - CLEARED_AGE), now, domain)
}

/// What every web request does with cookies before its controller runs
/// (`AphrontApplicationConfiguration::buildRequest()`), as a middleware:
///
/// - `phabricator.cookie-prefix` renames every cookie PHP reads and sets;
///   Rust reads and sets them unprefixed, so PHP answers every request of
///   such an install.
/// - `updateEphemeralCookies()`: a request which sends the submit cookie
///   gets it cleared, its `Set-Cookie` before any other of the answer.
///   On a host PHP sets no cookies on, PHP fails the request ("Bad Host
///   Header"): PHP answers it.
///
/// Answers left to PHP (421) are untouched: PHP clears the cookie then.
pub async fn ephemeral<S: WebState>(request: Request, next: Next) -> Response {
    let state = request.extensions().get::<Arc<S>>().cloned();
    if let Some(state) = &state
        && state
            .config()
            .nonempty_string("phabricator.cookie-prefix")
            .is_some()
    {
        return crate::fallback_response("phabricator.cookie-prefix");
    }
    let submitted = request_cookie(request.headers(), SUBMIT_COOKIE).filter(|key| !key.is_empty());
    if submitted.is_none() {
        return next.run(request).await;
    }
    let cleared = state.as_ref().and_then(|state| {
        let (domain, secure) = cookie_domain(request.headers(), state.config())?;
        Some(clear_cookie_line(
            SUBMIT_COOKIE,
            state.now(),
            (&domain, secure),
        ))
    });
    let Some(cleared) = cleared.and_then(|line| HeaderValue::from_str(&line).ok()) else {
        return crate::fallback_response("a submit cookie on a host without cookies");
    };
    let mut response = next.run(request).await;
    if response.status() == StatusCode::MISDIRECTED_REQUEST {
        return response;
    }
    let headers = response.headers_mut();
    let later: Vec<HeaderValue> = headers
        .get_all(header::SET_COOKIE)
        .iter()
        .cloned()
        .collect();
    headers.remove(header::SET_COOKIE);
    headers.append(header::SET_COOKIE, cleared);
    for value in later {
        headers.append(header::SET_COOKIE, value);
    }
    response
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn submit_keys() {
        assert_eq!(
            submit_key("search.profilemenu"),
            "edit-engine/search.profilemenu"
        );
    }

    #[test]
    fn request_cookies_read_like_php() {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::COOKIE,
            HeaderValue::from_static("phsid=x; phfrm=edit-engine%2Fdashboard; gone=deleted"),
        );
        assert_eq!(
            request_cookie(&headers, SUBMIT_COOKIE).as_deref(),
            Some("edit-engine/dashboard")
        );
        assert_eq!(request_cookie(&headers, "gone"), None);
        assert_eq!(request_cookie(&headers, "missing"), None);
    }

    // PHP 8.4's `setcookie('phfrm', '', time() - 30 days, '/', ...)`.
    #[test]
    fn cleared_lines_match_php() {
        assert_eq!(
            clear_cookie_line(SUBMIT_COOKIE, 1_700_000_000, ("phabricator.test", false)),
            "phfrm=deleted; expires=Thu, 01 Jan 1970 00:00:01 GMT; Max-Age=0; path=/; \
             domain=phabricator.test; HttpOnly"
        );
    }

    #[test]
    fn domains_need_a_known_host() {
        let mut config = Config::default();
        config.push_layer(
            "test",
            json!({"phabricator.base-uri": "http://phabricator.test/"})
                .as_object()
                .unwrap()
                .clone(),
        );
        let mut headers = HeaderMap::new();
        assert_eq!(cookie_domain(&headers, &config), None);
        headers.insert(header::HOST, HeaderValue::from_static("phabricator.test"));
        assert_eq!(
            cookie_domain(&headers, &config),
            Some(("phabricator.test".to_owned(), false))
        );
    }
}
