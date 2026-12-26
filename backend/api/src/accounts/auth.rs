//! The authentication layer: every route but the public list (design/security.md)
//! goes through it. One token, from `Authorization: Bearer` or the session
//! cookie (the header when both are sent), hashed and looked up per request.

use axum::{
    Router,
    extract::{FromRequestParts, Request, State},
    middleware::Next,
    response::{IntoResponse, Response},
};
use common::{config::PublicUrl, id::Id};
use http::{HeaderMap, HeaderValue, StatusCode, header, request::Parts};

use super::token::{Secret, clearing_cookie, session_from_cookies};
use crate::{
    app::AppState,
    error::ApiError,
    repository::{TokenKind, TokenOwner},
};

/// `last_used_at`, and a session's expiry, are written at most once an hour
/// per token, so browsing never turns into a stream of writes.
const TOUCH_INTERVAL_MS: i64 = 60 * 60 * 1000;
const DAY_MS: i64 = 24 * 60 * 60 * 1000;

/// How the token reached `api`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transport {
    Cookie,
    Bearer,
}

/// Who made the request; in the extensions of every authenticated request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Auth {
    pub token_id: Id,
    pub user_id: Id,
    pub kind: TokenKind,
    pub is_owner: bool,
    pub transport: Transport,
}

impl<S: Send + Sync> FromRequestParts<S> for Auth {
    type Rejection = Response;

    fn from_request_parts(
        parts: &mut Parts,
        _state: &S,
    ) -> impl Future<Output = Result<Self, Self::Rejection>> + Send {
        let auth = parts.extensions.get::<Self>().copied().ok_or_else(|| {
            // A handler outside the authentication layer asked for it: a bug.
            ApiError::internal("Auth requested on a route without authentication").into_response()
        });
        std::future::ready(auth)
    }
}

/// Puts `routes` behind the authentication layer.
pub fn protect(routes: Router<AppState>, state: AppState) -> Router<AppState> {
    routes.route_layer(axum::middleware::from_fn_with_state(state, authenticate))
}

/// Keeps `routes`, which must also be behind [`protect`], for the owner:
/// anyone else gets `403 user.owner_only` before the request is read.
pub fn owner_only(routes: Router<AppState>) -> Router<AppState> {
    routes.route_layer(axum::middleware::from_fn(require_owner))
}

async fn require_owner(auth: Auth, request: Request, next: Next) -> Response {
    if auth.is_owner {
        next.run(request).await
    } else {
        ApiError::new(
            StatusCode::FORBIDDEN,
            "user.owner_only",
            "Only the owner can do this",
        )
        .into_response()
    }
}

/// Rejects a cookie-authenticated write, a session login or setup whose
/// `Origin` is missing or is none of the instance's addresses.
///
/// # Errors
///
/// `403 request.origin_invalid`.
pub fn check_origin(headers: &HeaderMap, state: &AppState) -> Result<(), ApiError> {
    let mut origins = headers.get_all(header::ORIGIN).iter();
    let origin = origins.next().and_then(|value| value.to_str().ok());
    let known = origin.is_some_and(|origin| state.addresses().any(|url| url.as_str() == origin));
    // Exactly one Origin, and it must be this site.
    if known && origins.next().is_none() {
        Ok(())
    } else {
        Err(ApiError::origin_invalid())
    }
}

/// The current time in Unix milliseconds.
#[must_use]
pub fn now_ms() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

async fn authenticate(State(state): State<AppState>, mut request: Request, next: Next) -> Response {
    let public_url = state.public_url();
    let headers = request.headers();
    let (text, transport) = if let Some(value) = headers.get(header::AUTHORIZATION) {
        let Some(token) = bearer(value) else {
            return unauthorized(Transport::Bearer, public_url);
        };
        (token.to_owned(), Transport::Bearer)
    } else if let Some(cookie) = session_from_cookies(headers, public_url) {
        // Checked before the lookup, so a cross-site request never reaches the DB.
        if !request.method().is_safe()
            && let Err(error) = check_origin(headers, &state)
        {
            return error.into_response();
        }
        (cookie.to_owned(), Transport::Cookie)
    } else {
        return StatusCode::UNAUTHORIZED.into_response();
    };

    let Some(secret) = Secret::parse(&text) else {
        return unauthorized(transport, public_url);
    };
    let now = now_ms();
    let owner = match state.repository().authenticate(&secret.hash(), now).await {
        Ok(Some(owner)) => owner,
        Ok(None) => return unauthorized(transport, public_url),
        Err(error) => return ApiError::internal(error).into_response(),
    };
    touch(&state, &owner, now).await;
    request.extensions_mut().insert(Auth {
        token_id: owner.token_id,
        user_id: owner.user_id,
        kind: owner.kind,
        is_owner: owner.is_owner,
        transport,
    });
    next.run(request).await
}

/// `Bearer <token>`, the scheme in any case.
fn bearer(value: &HeaderValue) -> Option<&str> {
    let (scheme, token) = value.to_str().ok()?.split_once(' ')?;
    scheme.eq_ignore_ascii_case("bearer").then(|| token.trim())
}

/// `401`; a session cookie that no longer works is also cleared, with the
/// browser's cache, so a session ended elsewhere leaves nothing behind.
pub(crate) fn unauthorized(transport: Transport, public_url: &PublicUrl) -> Response {
    let mut response = StatusCode::UNAUTHORIZED.into_response();
    if transport == Transport::Cookie {
        let headers = response.headers_mut();
        headers.insert(header::SET_COOKIE, clearing_cookie(public_url));
        headers.insert("clear-site-data", HeaderValue::from_static("\"cache\""));
    }
    response
}

/// Writes the use of a token at most once an hour; a session's expiry moves
/// to `session_lifetime_days` from now, so regular use never signs anyone out.
async fn touch(state: &AppState, owner: &TokenOwner, now: i64) {
    if now.saturating_sub(owner.last_used_at) < TOUCH_INTERVAL_MS {
        return;
    }
    let expires_at = (owner.kind == TokenKind::Session)
        .then(|| now.saturating_add(i64::from(state.limits().session_lifetime_days) * DAY_MS));
    if let Err(error) = state
        .repository()
        .touch_token(owner.token_id, owner.user_id, now, expires_at)
        .await
    {
        // The request goes on: the next use tries again.
        tracing::warn!(%error, "could not record a token's use");
    }
}
