//! The two looks of the Rust pages, chosen per user with the `phab_style`
//! cookie:
//!
//! - **Phabricator** (the default, no cookie): PHP's own markup, classes,
//!   CSS and JavaScript, so a page looks and behaves as
//!   PHP's does. A page without such a rendering yet answers `421`, and
//!   nginx shows PHP's page instead: the default is always faithful.
//! - **Modern** (`phab_style=modern`): the Rust interface's own templates
//!   (`templates/layout.html` and `phab.css`).
//!
//! `/rust-ui/style/modern` and `/rust-ui/style/phabricator` switch, then go
//! back to the page the user came from. The style is read once per request
//! by [`resolve`], a middleware every route runs through, which handlers
//! take as the [`Style`] extractor. The same middleware hands the modern
//! pages of viewers in the Phabricator style to PHP: [`crate::response`]
//! marks the pages built on the modern layout.

use std::convert::Infallible;

use axum::extract::{FromRequestParts, RawQuery, Request};
use axum::http::request::Parts;
use axum::http::{HeaderMap, Method};
use axum::middleware::Next;
use axum::response::Response;

use crate::opt_in;
use crate::viewer::cookie;

/// The cookie which holds the style.
pub const COOKIE: &str = "phab_style";
/// The cookie value which selects the modern style.
pub const MODERN: &str = "modern";
const MAX_AGE: u32 = 365 * 24 * 60 * 60;

/// How the pages of a request look.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Style {
    /// PHP's markup and resources.
    #[default]
    Phabricator,
    /// The Rust templates.
    Modern,
}

impl Style {
    /// The style a request's cookies select: `modern`, or else the
    /// Phabricator style (no cookie, or any other value).
    pub fn from_headers(headers: &HeaderMap) -> Self {
        match cookie(headers, COOKIE) {
            Some(MODERN) => Self::Modern,
            _ => Self::Phabricator,
        }
    }
}

/// Marks a response built on the modern layout, which viewers in the
/// Phabricator style get from PHP instead.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ModernPage;

/// Marks a page drawn before anything was written, like the dialog of an
/// action a form refuses: replaying its request can't write twice.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Unwritten;

/// `response`, marked [`Unwritten`].
pub(crate) fn unwritten(mut response: Response) -> Response {
    response.extensions_mut().insert(Unwritten);
    response
}

/// Resolves the request's style once, for the handlers, and sends the
/// modern pages of viewers in the Phabricator style to PHP.
///
/// Only when replaying the request can't write twice: the pages of `GET`
/// and `HEAD` requests, the client errors of forms (`400`, a form Rust
/// refused before writing) and the pages marked [`Unwritten`]. Other
/// answers to a form keep the modern look, as a write may be behind them
/// (a `503` after PHP timed out).
pub async fn resolve(mut request: Request, next: Next) -> Response {
    // PHP saves a query from a request's data only on a `GET`
    // (`isHTTPGet()`): a `HEAD` with a query string is PHP's, before a
    // handler could write.
    if *request.method() == Method::HEAD
        && request.uri().query().is_some_and(|query| !query.is_empty())
    {
        return crate::fallback_response("HEAD requests with query data");
    }
    let style = Style::from_headers(request.headers());
    let safe = matches!(*request.method(), Method::GET | Method::HEAD);
    request.extensions_mut().insert(style);
    let mut response = next.run(request).await;
    if style == Style::Phabricator
        && response.extensions().get::<ModernPage>().is_some()
        && (safe
            || response.status().is_client_error()
            || response.extensions().get::<Unwritten>().is_some())
    {
        return crate::fallback_response("a page without its Phabricator style");
    }
    // A redirect Rust answers to a `GET` (an object name, a search box
    // jump, a menu's configuration, a download) is PHP's answer in either
    // style: marked as the pages are, so the parity scripts compare it
    // (its `Location` and cookies) instead of taking it for PHP's.
    if safe
        && response.status().is_redirection()
        && !response.headers().contains_key(STYLE_HEADER)
        && !response.headers().contains_key(crate::FALLBACK_HEADER)
    {
        response.headers_mut().insert(
            axum::http::HeaderName::from_static(STYLE_HEADER),
            axum::http::HeaderValue::from_static("phabricator"),
        );
    }
    response
}

/// The header which marks Rust's answers in the Phabricator style.
const STYLE_HEADER: &str = "x-phab-style";

impl<S: Send + Sync> FromRequestParts<S> for Style {
    type Rejection = Infallible;

    fn from_request_parts(
        parts: &mut Parts,
        _state: &S,
    ) -> impl Future<Output = Result<Self, Infallible>> + Send {
        std::future::ready(Ok(parts
            .extensions
            .get::<Self>()
            .copied()
            .unwrap_or_else(|| Self::from_headers(&parts.headers))))
    }
}

/// `GET /rust-ui/style/modern?next=/D123`: the Rust templates from now on.
pub async fn modern(RawQuery(query): RawQuery) -> Response {
    opt_in::switch(
        query.as_deref(),
        &format!("{COOKIE}={MODERN}; Path=/; Max-Age={MAX_AGE}; SameSite=Lax; HttpOnly"),
    )
}

/// `GET /rust-ui/style/phabricator?next=/D123`: back to the default,
/// PHP's look.
pub async fn phabricator(RawQuery(query): RawQuery) -> Response {
    opt_in::switch(
        query.as_deref(),
        &format!("{COOKIE}=; Path=/; Max-Age=0; SameSite=Lax; HttpOnly"),
    )
}

/// The link which shows `current_uri` in the Phabricator style.
pub fn phabricator_uri(current_uri: &str) -> String {
    let next: String = form_urlencoded::byte_serialize(current_uri.as_bytes()).collect();
    format!("/rust-ui/style/phabricator?next={next}")
}

#[cfg(test)]
mod tests {
    use axum::http::{HeaderValue, StatusCode, header};
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case(&[], Style::Phabricator)]
    #[case(&["phab_style=modern"], Style::Modern)]
    #[case(&["phsid=abc; phab_style=modern; phab_ui=rust"], Style::Modern)]
    #[case(&["phsid=abc", "phab_style=modern"], Style::Modern)]
    #[case(&["phab_style=phabricator"], Style::Phabricator)]
    #[case(&["phab_style="], Style::Phabricator)]
    #[case(&["phab_style=Modern"], Style::Phabricator)]
    #[case(&["my_phab_style=modern"], Style::Phabricator)]
    fn cookies_select_the_style(#[case] cookies: &[&'static str], #[case] expected: Style) {
        let mut headers = HeaderMap::new();
        for value in cookies {
            headers.append(header::COOKIE, HeaderValue::from_static(value));
        }
        assert_eq!(Style::from_headers(&headers), expected);
    }

    fn set_cookie(response: &Response) -> &str {
        response.headers()[header::SET_COOKIE].to_str().unwrap()
    }

    #[tokio::test]
    async fn switching_sets_the_cookie_and_goes_back() {
        let response = modern(RawQuery(Some("next=%2FD1%3Fid%3D2".to_owned()))).await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_eq!(response.headers()[header::LOCATION], "/D1?id=2");
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        assert_eq!(
            set_cookie(&response),
            "phab_style=modern; Path=/; Max-Age=31536000; SameSite=Lax; HttpOnly"
        );

        let response = phabricator(RawQuery(None)).await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_eq!(response.headers()[header::LOCATION], "/");
        assert_eq!(
            set_cookie(&response),
            "phab_style=; Path=/; Max-Age=0; SameSite=Lax; HttpOnly"
        );
    }

    #[rstest]
    #[case("next=%2F%2Fevil.example")]
    #[case("next=https%3A%2F%2Fevil.example")]
    #[case("next=%2F%5Cevil.example")]
    #[case("next=%2Fa%0D%0ASet-Cookie%3Ax")]
    #[tokio::test]
    async fn switching_stays_on_the_site(#[case] query: &str) {
        for response in [
            modern(RawQuery(Some(query.to_owned()))).await,
            phabricator(RawQuery(Some(query.to_owned()))).await,
        ] {
            assert_eq!(response.headers()[header::LOCATION], "/");
        }
    }

    /// A modern page answered with `status`, behind [`resolve`].
    async fn answer(method: Method, status: StatusCode, cookie: Option<&'static str>) -> Response {
        use axum::body::Body;
        use axum::response::IntoResponse;
        use tower::ServiceExt;

        let app = axum::Router::new()
            .route(
                "/",
                axum::routing::any(move || async move {
                    let mut response = status.into_response();
                    response.extensions_mut().insert(ModernPage);
                    response
                }),
            )
            .layer(axum::middleware::from_fn(resolve));
        let mut request = axum::http::Request::builder().method(method).uri("/");
        if let Some(cookie) = cookie {
            request = request.header(header::COOKIE, cookie);
        }
        app.oneshot(request.body(Body::empty()).unwrap())
            .await
            .unwrap()
    }

    #[rstest]
    #[case(Method::GET, StatusCode::OK, StatusCode::MISDIRECTED_REQUEST)]
    #[case(Method::HEAD, StatusCode::NOT_FOUND, StatusCode::MISDIRECTED_REQUEST)]
    #[case(Method::POST, StatusCode::BAD_REQUEST, StatusCode::MISDIRECTED_REQUEST)]
    #[case(Method::POST, StatusCode::OK, StatusCode::OK)]
    #[case(
        Method::POST,
        StatusCode::SERVICE_UNAVAILABLE,
        StatusCode::SERVICE_UNAVAILABLE
    )]
    #[tokio::test]
    async fn modern_pages_go_to_php_when_replaying_is_safe(
        #[case] method: Method,
        #[case] status: StatusCode,
        #[case] expected: StatusCode,
    ) {
        let response = answer(method.clone(), status, None).await;
        assert_eq!(response.status(), expected);
        let response = answer(method, status, Some("phab_style=modern")).await;
        assert_eq!(response.status(), status);
    }

    #[tokio::test]
    async fn unwritten_modern_dialogs_of_posts_go_to_php() {
        use axum::body::Body;
        use axum::response::IntoResponse;
        use tower::ServiceExt;

        let app = axum::Router::new()
            .route(
                "/",
                axum::routing::any(|| async {
                    let mut response = unwritten(StatusCode::OK.into_response());
                    response.extensions_mut().insert(ModernPage);
                    response
                }),
            )
            .layer(axum::middleware::from_fn(resolve));
        let request = axum::http::Request::builder()
            .method(Method::POST)
            .uri("/")
            .body(Body::empty())
            .unwrap();
        let response = app.oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST);
    }

    #[tokio::test]
    async fn head_requests_with_query_data_go_to_php_unhandled() {
        use axum::body::Body;
        use tower::ServiceExt;

        let handled = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = handled.clone();
        let app = axum::Router::new()
            .route(
                "/differential/",
                axum::routing::get(move || {
                    counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    async { StatusCode::OK }
                }),
            )
            .layer(axum::middleware::from_fn(resolve));
        let send = |method: Method, uri: &'static str| {
            let app = app.clone();
            async move {
                let request = axum::http::Request::builder()
                    .method(method)
                    .uri(uri)
                    .body(Body::empty())
                    .unwrap();
                app.oneshot(request).await.unwrap().status()
            }
        };
        assert_eq!(
            send(Method::HEAD, "/differential/?statuses[0]=open()").await,
            StatusCode::MISDIRECTED_REQUEST
        );
        assert_eq!(handled.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert_eq!(send(Method::HEAD, "/differential/").await, StatusCode::OK);
        assert_eq!(
            send(Method::GET, "/differential/?statuses[0]=open()").await,
            StatusCode::OK
        );
        assert_eq!(handled.load(std::sync::atomic::Ordering::SeqCst), 2);
    }

    #[test]
    fn links_reopen_the_page() {
        assert_eq!(
            phabricator_uri("/D1?id=2"),
            "/rust-ui/style/phabricator?next=%2FD1%3Fid%3D2"
        );
    }
}
