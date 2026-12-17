//! Signing in and out (design/api.md, "Session and server").

use std::{fmt, time::Instant};

use axum::{
    Extension,
    extract::State,
    response::{IntoResponse, Response},
};
use common::id::Id;
use http::{HeaderMap, HeaderValue, StatusCode, header};
use serde::Deserialize;
use utoipa::ToSchema;

use crate::{
    accounts::{
        auth::{Auth, check_origin, now_ms},
        device,
        password::DUMMY_HASH,
        token::{Secret, clearing_cookie, session_cookie},
    },
    app::AppState,
    client_ip::ClientIp,
    error::ApiError,
    extract::Json,
    names,
    repository::NewSession,
};

const DAY_MS: i64 = 24 * 60 * 60 * 1000;

/// What a sign-in creates. API keys (`api_key`, for the CLI) come later.
#[derive(Debug, Clone, Copy, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum LoginKind {
    /// A browser session, carried by the session cookie.
    Session,
}

/// A sign-in with a user name and password. `Debug` never shows the password.
#[derive(Deserialize, ToSchema)]
pub struct LoginRequest {
    pub user: String,
    pub password: String,
    pub kind: LoginKind,
    /// A label for an API key; a session is named from its `User-Agent`.
    #[serde(default)]
    pub name: Option<String>,
}

impl fmt::Debug for LoginRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LoginRequest")
            .field("user", &self.user)
            .field("password", &"<redacted>")
            .field("kind", &self.kind)
            .field("name", &self.name)
            .finish()
    }
}

/// Signs in. Wrong user name, wrong password and an inactive user all answer
/// the same `401 auth.invalid_credentials` in the same time: an unknown or
/// inactive user is checked against a fixed dummy hash. Each of those counts
/// as a failed sign-in for the name as typed and the client's IP, whose waits
/// and locks answer before any password hashing.
///
/// # Errors
///
/// `400 request.invalid`, `401 auth.invalid_credentials`, `403
/// request.origin_invalid`, `429 auth.too_many_attempts`, `auth.locked` or
/// `auth.busy`, or `500 server.internal`.
#[utoipa::path(
    post,
    path = "/api/v1/auth/login",
    request_body = LoginRequest,
    responses(
        (status = 204, description = "Signed in (session cookie set)"),
        (status = 400, body = crate::error::ErrorBody, description = "request.invalid"),
        (status = 401, body = crate::error::ErrorBody, description = "auth.invalid_credentials"),
        (status = 403, body = crate::error::ErrorBody, description = "request.origin_invalid"),
        (status = 429, body = crate::error::ErrorBody, description = "auth.too_many_attempts, auth.locked or auth.busy"),
    ),
)]
pub async fn login(
    State(state): State<AppState>,
    Extension(ClientIp(client)): Extension<ClientIp>,
    headers: HeaderMap,
    Json(body): Json<LoginRequest>,
) -> Result<Response, ApiError> {
    let LoginKind::Session = body.kind;
    // A session sets a cookie, so it passes the same check as cookie writes.
    check_origin(&headers, state.public_url())?;
    let key = names::lookup_key(&body.user)
        .ok_or_else(|| ApiError::invalid("The user name is empty", Some("user".to_owned())))?;
    let attempt = state
        .failed_sign_ins()
        .begin(&key, client, Instant::now())?;
    let user = state
        .repository()
        .find_user_for_login(&key)
        .await
        .map_err(ApiError::internal)?;
    let user = match user {
        Some(user) if user.active => user,
        _ => {
            state.hasher().verify(DUMMY_HASH, &body.password).await?;
            // Even with the right password, so the waits never tell it apart.
            attempt.failed(Instant::now());
            return Err(invalid_credentials());
        }
    };
    let verification = state
        .hasher()
        .verify(&user.password_hash, &body.password)
        .await?;
    if !verification.matches {
        attempt.failed(Instant::now());
        return Err(invalid_credentials());
    }
    attempt.succeeded();
    if let Some(rehash) = verification.rehash
        && let Err(error) = state
            .repository()
            .update_password_hash(user.id, &rehash)
            .await
    {
        // The sign-in goes on; the next one tries again.
        tracing::warn!(%error, "could not store a rehashed password");
    }
    let user_agent = headers
        .get(header::USER_AGENT)
        .and_then(|value| value.to_str().ok());
    signed_in(&state, user.id, user_agent).await
}

fn invalid_credentials() -> ApiError {
    ApiError::new(
        StatusCode::UNAUTHORIZED,
        "auth.invalid_credentials",
        "Wrong user name or password",
    )
}

/// Creates a session for `user_id` and answers `204` with its cookie. A user
/// already at `sessions_per_user` loses the least recently used one, with its
/// event streams.
pub(crate) async fn signed_in(
    state: &AppState,
    user_id: Id,
    user_agent: Option<&str>,
) -> Result<Response, ApiError> {
    let secret = Secret::generate();
    let now = now_ms();
    let limits = state.limits();
    let name = device::session_name(user_agent);
    let ended = state
        .repository()
        .create_session(NewSession {
            id: Id::generate(),
            user_id,
            secret_hash: &secret.hash(),
            name: &name,
            now,
            expires_at: now.saturating_add(i64::from(limits.session_lifetime_days) * DAY_MS),
            keep: limits.sessions_per_user,
        })
        .await
        .map_err(ApiError::internal)?;
    for token_id in ended {
        state.events().close_session(token_id);
    }
    let mut response = StatusCode::NO_CONTENT.into_response();
    response.headers_mut().insert(
        header::SET_COOKIE,
        session_cookie(state.public_url(), &secret),
    );
    Ok(response)
}

/// Signs out: revokes the token that made the request (session or API key),
/// closes its event streams, clears the cookie and the browser's cache, so cached thumbnails do not stay
/// on a shared computer.
///
/// # Errors
///
/// `500 server.internal` when the database fails.
#[utoipa::path(
    post,
    path = "/api/v1/auth/logout",
    responses(
        (status = 204, description = "Signed out"),
        (status = 401, description = "No valid token"),
        (status = 403, body = crate::error::ErrorBody, description = "request.origin_invalid"),
    ),
)]
pub async fn logout(State(state): State<AppState>, auth: Auth) -> Result<Response, ApiError> {
    state
        .repository()
        .delete_token(auth.token_id)
        .await
        .map_err(ApiError::internal)?;
    state.events().close_session(auth.token_id);
    let mut response = StatusCode::NO_CONTENT.into_response();
    let headers = response.headers_mut();
    headers.insert(header::SET_COOKIE, clearing_cookie(state.public_url()));
    headers.insert("clear-site-data", HeaderValue::from_static("\"cache\""));
    Ok(response)
}
