//! The application: shared state, routes and the layers every response passes.

use std::{
    net::IpAddr,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use axum::{Router, extract::DefaultBodyLimit, routing::get};
use http::{HeaderValue, header};
use tower_http::set_header::SetResponseHeaderLayer;

use crate::{error::not_found, health, middleware, repository::Repository};

/// Largest request body outside uploads (design/api.md, conventions).
pub const BODY_LIMIT: usize = 256 * 1024;

/// State shared by every request. Cheap to clone.
#[derive(Debug, Clone)]
pub struct AppState(Arc<Inner>);

#[derive(Debug)]
struct Inner {
    ready: AtomicBool,
    trusted_proxies: Vec<IpAddr>,
    repository: Repository,
}

impl AppState {
    /// A ready state over `repository`, trusting `X-Forwarded-For` only from
    /// `trusted_proxies`.
    #[must_use]
    pub fn new(repository: Repository, trusted_proxies: Vec<IpAddr>) -> Self {
        Self(Arc::new(Inner {
            ready: AtomicBool::new(true),
            trusted_proxies,
            repository,
        }))
    }

    /// The database.
    #[must_use]
    pub fn repository(&self) -> &Repository {
        &self.0.repository
    }

    /// Whether `/health` answers `200`.
    #[must_use]
    pub fn is_ready(&self) -> bool {
        self.0.ready.load(Ordering::Relaxed)
    }

    /// Marks the instance as stopping: `/health` answers `503` from now on.
    pub fn stop(&self) {
        self.0.ready.store(false, Ordering::Relaxed);
    }

    pub(crate) fn trusted_proxies(&self) -> &[IpAddr] {
        &self.0.trusted_proxies
    }
}

/// Every route of the public port, with its layers.
pub fn router(state: AppState) -> Router {
    with_layers(Router::new().route("/health", get(health::health)), state)
}

/// Wraps `routes` in what every response needs: the request id, client
/// address and request log; the security headers; the body limit; `500
/// server.internal` for a panic; `404` with no body for a path that does not
/// exist and `405` with no body for a method a route does not have.
pub fn with_layers(routes: Router<AppState>, state: AppState) -> Router {
    routes
        .fallback(|| async { not_found() })
        .layer(middleware::catch_panic())
        .layer(DefaultBodyLimit::max(BODY_LIMIT))
        // A response that set one of these keeps its own (media: `sandbox`).
        .layer(SetResponseHeaderLayer::if_not_present(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static(middleware::CONTENT_SECURITY_POLICY),
        ))
        .layer(SetResponseHeaderLayer::if_not_present(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        ))
        .layer(SetResponseHeaderLayer::if_not_present(
            header::REFERRER_POLICY,
            HeaderValue::from_static("same-origin"),
        ))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            middleware::request_context,
        ))
        .with_state(state)
}
