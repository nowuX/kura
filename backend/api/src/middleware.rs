//! Layers around every request: context and logging, the `Host` check,
//! security headers and panic handling.

use std::{
    any::Any,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    time::Instant,
};

use axum::{
    extract::{ConnectInfo, Request, State},
    middleware::Next,
    response::{IntoResponse, Response},
};
use http::{HeaderValue, StatusCode, header};
use tower_http::{
    catch_panic::CatchPanicLayer,
    compression::{CompressionLayer, predicate::SizeAbove},
};

use crate::{
    app::AppState,
    client_ip::{self, ClientIp},
    error::{ApiError, REQUEST_ID, run_to_end},
};
use common::id::Id;

/// The `Content-Security-Policy` of every response (design/security.md): no
/// external origins; `data:`/`blob:` images for ThumbHash placeholders; inline
/// styles for the virtualized grid and the viewer, while scripts stay strict.
pub const CONTENT_SECURITY_POLICY: &str = "default-src 'self'; script-src 'self'; \
    img-src 'self' data: blob:; media-src 'self'; style-src 'self' 'unsafe-inline'; \
    object-src 'none'; base-uri 'self'; frame-ancestors 'none'";

/// Smallest body compressed: anything above 1 KiB (design/deployment.md).
const MIN_COMPRESSED: u64 = 1024 + 1;

/// Gzip for the JSON API routes, when the client accepts it.
#[must_use]
pub fn compress_json() -> CompressionLayer<SizeAbove> {
    CompressionLayer::new().compress_when(SizeAbove::new(MIN_COMPRESSED))
}

/// `Cache-Control: no-store` for a `4xx` or `5xx`, nothing otherwise.
pub fn no_store_on_errors<B>(response: &http::Response<B>) -> Option<HeaderValue> {
    let status = response.status();
    (status.is_client_error() || status.is_server_error())
        .then(|| HeaderValue::from_static("no-store"))
}

/// Gives the request an id and its client address, runs it with that id in
/// scope, and logs one line for it: method, path (redacted, never the query),
/// status, duration and client. Headers are never logged.
pub async fn request_context(
    State(state): State<AppState>,
    mut request: Request,
    next: Next,
) -> Response {
    let request_id = Id::generate().to_string();
    let peer = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED), |info| info.0.ip());
    let forwarded = request
        .headers()
        .get_all("x-forwarded-for")
        .iter()
        .map(|value| value.to_str().ok());
    let client = client_ip::resolve(peer, forwarded, state.trusted_proxies());
    request.extensions_mut().insert(ClientIp(client));

    let method = request.method().clone();
    let path = loggable_path(request.uri().path());
    let started = Instant::now();
    let response = REQUEST_ID
        .scope(request_id.clone(), next.run(request))
        .await;
    tracing::info!(
        %request_id,
        %method,
        %path,
        status = response.status().as_u16(),
        elapsed_ms = started.elapsed().as_millis(),
        %client,
        "request"
    );
    response
}

/// In Profile C, answers `421` to a request whose `Host` is none of the
/// instance's addresses, before anything else looks at it, so a web page that
/// points its own domain at `api` (DNS rebinding) gets nothing from a visitor's
/// browser. `/health` answers to any: the healthcheck calls it on loopback.
pub async fn known_host(State(state): State<AppState>, request: Request, next: Next) -> Response {
    if state.public_url().is_profile_c() && request.uri().path() != "/health" {
        let mut hosts = request.headers().get_all(header::HOST).iter();
        let host = hosts.next().and_then(|value| value.to_str().ok());
        let known = host.is_some_and(|host| state.addresses().any(|url| url.matches_host(host)));
        // Exactly one Host, and it must be this instance.
        if !known || hosts.next().is_some() {
            return StatusCode::MISDIRECTED_REQUEST.into_response();
        }
    }
    next.run(request).await
}

/// Runs a request to its end even if the client goes away, so nothing that
/// follows a change is left out: the event streams of a revoked token always
/// close with it.
pub async fn to_the_end(request: Request, next: Next) -> Response {
    run_to_end(async { Ok::<_, ApiError>(next.run(request).await) })
        .await
        .unwrap_or_else(IntoResponse::into_response)
}

/// Longest path logged, in bytes, so a crafted path cannot flood the log.
const MAX_LOGGED_PATH: usize = 256;

/// The path as logged: public link tokens, which are credentials, are
/// redacted, and the result is cut to [`MAX_LOGGED_PATH`].
#[must_use]
pub fn loggable_path(path: &str) -> String {
    let mut logged = path.to_owned();
    for prefix in ["/s/", "/api/v1/public/"] {
        if let Some(rest) = path.strip_prefix(prefix) {
            let after_token = rest.find('/').map_or("", |slash| &rest[slash..]);
            logged = format!("{prefix}<redacted>{after_token}");
            break;
        }
    }
    if logged.len() > MAX_LOGGED_PATH {
        let mut end = MAX_LOGGED_PATH;
        while !logged.is_char_boundary(end) {
            end -= 1;
        }
        logged.truncate(end);
        logged.push('…');
    }
    logged
}

/// A panic in a request answers `500 server.internal` and is logged under the
/// request id; `api` keeps serving.
#[must_use]
pub fn catch_panic() -> CatchPanicLayer<PanicHandler> {
    let handler: PanicHandler = panic_response;
    CatchPanicLayer::custom(handler)
}

/// [`catch_panic`] for the worker API, which answers with bare statuses.
#[must_use]
pub fn catch_panic_bare() -> CatchPanicLayer<PanicHandler> {
    let handler: PanicHandler = |payload| panic_response(payload).status().into_response();
    CatchPanicLayer::custom(handler)
}

/// What [`catch_panic`] calls with the panic payload.
pub type PanicHandler = fn(Box<dyn Any + Send + 'static>) -> Response;

#[expect(
    clippy::needless_pass_by_value,
    reason = "CatchPanicLayer hands the payload over by value"
)]
fn panic_response(payload: Box<dyn Any + Send + 'static>) -> Response {
    let message = payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "non-text panic".to_owned());
    ApiError::internal(format!("panic: {message}")).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_link_tokens_are_redacted() {
        assert_eq!(loggable_path("/s/abc123"), "/s/<redacted>");
        assert_eq!(
            loggable_path("/s/abc123/photos/x"),
            "/s/<redacted>/photos/x"
        );
        assert_eq!(
            loggable_path("/api/v1/public/tok/assets/1/thumb"),
            "/api/v1/public/<redacted>/assets/1/thumb"
        );
        assert_eq!(
            loggable_path("/api/v1/timeline/buckets"),
            "/api/v1/timeline/buckets"
        );
    }

    #[test]
    fn long_paths_are_cut() {
        let logged = loggable_path(&format!("/{}", "é".repeat(500)));
        assert!(
            logged.len() <= 256 + '…'.len_utf8(),
            "{} bytes",
            logged.len()
        );
        assert!(logged.ends_with('…'));
    }
}
