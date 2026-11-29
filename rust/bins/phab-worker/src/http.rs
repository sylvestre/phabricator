//! `HTTPSFuture`, for the task classes which call other services: a
//! request goes through an [`HttpClient`] so tests can see what is sent
//! and choose the answer, and the worker sends it with [`ReqwestClient`].

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

/// cURL's `CURLE_COULDNT_CONNECT`, the status of a request no server
/// accepted.
pub const CURLE_COULDNT_CONNECT: u32 = 7;
/// cURL's `CURLE_OPERATION_TIMEDOUT` (`HTTPFutureCURLResponseStatus::isTimeout()`).
pub const CURLE_OPERATION_TIMEDOUT: u32 = 28;

/// A request, as an `HTTPSFuture` is set up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpRequest {
    /// `setMethod()`.
    pub method: String,
    /// The URI.
    pub uri: String,
    /// `addHeader()`, in order.
    pub headers: Vec<(String, String)>,
    /// `setData()`.
    pub body: Vec<u8>,
    /// `setTimeout()`.
    pub timeout: Option<Duration>,
}

/// What `HTTPSFuture::resolve()` gives back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    /// The HTTP status, or cURL's error number when there was no answer.
    pub status: u32,
    /// Whether `status` is cURL's error number
    /// (`HTTPFutureCURLResponseStatus`).
    pub transport_error: bool,
    /// The body.
    pub body: Vec<u8>,
}

impl HttpResponse {
    /// `isTimeout()`.
    pub fn is_timeout(&self) -> bool {
        self.transport_error && self.status == CURLE_OPERATION_TIMEDOUT
    }

    /// `isError()`: no answer, or one which is not 2xx.
    pub fn is_error(&self) -> bool {
        self.transport_error || !(200..=299).contains(&self.status)
    }
}

/// The future [`HttpClient::send`] returns; `None` when the request
/// failed in a way cURL's error number can't be told (it is then left to
/// PHP, if nothing was written yet).
pub type HttpFuture<'a> = Pin<Box<dyn Future<Output = Option<HttpResponse>> + Send + 'a>>;

/// Sends requests.
pub trait HttpClient: Send + Sync {
    /// Sends `request`.
    fn send<'a>(&'a self, request: &'a HttpRequest) -> HttpFuture<'a>;
}

/// [`HttpClient`] with `reqwest`, which follows redirects as cURL does
/// for `HTTPSFuture` (`setFollowLocation(true)`, the default) and sends
/// cURL's `Accept: */*`.
#[derive(Debug, Clone, Default)]
pub struct ReqwestClient {
    client: reqwest::Client,
}

impl HttpClient for ReqwestClient {
    fn send<'a>(&'a self, request: &'a HttpRequest) -> HttpFuture<'a> {
        Box::pin(async move {
            let method = reqwest::Method::from_bytes(request.method.as_bytes()).ok()?;
            let mut builder = self
                .client
                .request(method, &request.uri)
                .header("Accept", "*/*")
                .body(request.body.clone());
            for (name, value) in &request.headers {
                builder = builder.header(name, value);
            }
            if let Some(timeout) = request.timeout {
                builder = builder.timeout(timeout);
            }
            let answer = match builder.send().await {
                Ok(answer) => answer,
                Err(error) => return transport(&error),
            };
            let status = u32::from(answer.status().as_u16());
            match answer.bytes().await {
                Ok(body) => Some(HttpResponse {
                    status,
                    transport_error: false,
                    body: body.to_vec(),
                }),
                Err(error) => transport(&error),
            }
        })
    }
}

/// The cURL error of a failed request, when it is one of those Rust can
/// tell.
fn transport(error: &reqwest::Error) -> Option<HttpResponse> {
    let status = if error.is_timeout() {
        CURLE_OPERATION_TIMEDOUT
    } else if error.is_connect() {
        CURLE_COULDNT_CONNECT
    } else {
        return None;
    };
    Some(HttpResponse {
        status,
        transport_error: true,
        body: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tells_errors_and_timeouts() {
        let answer = |status, transport_error| HttpResponse {
            status,
            transport_error,
            body: Vec::new(),
        };
        assert!(!answer(204, false).is_error());
        assert!(answer(302, false).is_error());
        assert!(answer(500, false).is_error());
        assert!(!answer(28, false).is_timeout());
        assert!(answer(28, true).is_timeout());
        assert!(answer(7, true).is_error());
    }
}
