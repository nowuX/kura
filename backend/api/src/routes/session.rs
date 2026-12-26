//! Signing in and out (design/api.md, "Session and server").

use std::{fmt, net::IpAddr, time::Instant};

use axum::{
    Extension,
    extract::State,
    response::{IntoResponse, Response},
};
use common::id::Id;
use http::{HeaderMap, HeaderValue, StatusCode, header};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::tokens::{KeyCreated, KeyRequest, TokenKind, create_key};
use crate::{
    accounts::{
        auth::{Auth, check_origin, now_ms},
        device,
        password::{DUMMY_HASH, store_rehash},
        token::{Secret, clearing_cookie, serialize_exposed, session_cookie},
    },
    app::AppState,
    client_ip::ClientIp,
    error::{ApiError, run_to_end},
    extract::Json,
    names::{self, Name},
    repository::NewSession,
};

const DAY_MS: i64 = 24 * 60 * 60 * 1000;

/// A sign-in with a user name and password. `Debug` never shows the password.
#[derive(Deserialize, ToSchema)]
pub struct LoginRequest {
    pub user: String,
    pub password: String,
    /// What to create: a session, or an API key (for `kura-cli`).
    pub kind: TokenKind,
    /// A label for an API key, required for one; a session ignores it and is
    /// named from its `User-Agent`.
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

/// The API key an `api_key` sign-in creates.
#[derive(Debug, Serialize, ToSchema)]
pub struct LoginKey {
    /// Shown only here.
    #[serde(serialize_with = "serialize_exposed")]
    #[schema(value_type = String)]
    pub secret: Secret,
}

/// Signs in, with a session or a new API key. Wrong user name, wrong password
/// and an inactive user all answer the same `401 auth.invalid_credentials` in
/// the same time: an unknown or inactive user is checked against a fixed dummy
/// hash. Each of those counts as a failed sign-in for the name as typed and
/// the client's IP, whose waits and locks answer before any password hashing.
///
/// # Errors
///
/// `400 request.invalid`, `401 auth.invalid_credentials`, `403
/// request.origin_invalid`, `429 auth.too_many_attempts`, `auth.locked` or
/// `auth.busy`, or `500 server.internal`; for an API key also `400
/// token.name_invalid` or `token.name_too_long`, `409 token.limit_reached` and
/// `507 server.storage_full`.
#[utoipa::path(
    post,
    path = "/api/v1/auth/login",
    request_body = LoginRequest,
    responses(
        (status = 201, body = LoginKey, description = "The new API key (`kind: api_key`)"),
        (status = 204, description = "Signed in (`kind: session`, session cookie set)"),
        (status = 400, body = crate::error::ErrorBody, description = "request.invalid, token.name_invalid or token.name_too_long"),
        (status = 401, body = crate::error::ErrorBody, description = "auth.invalid_credentials"),
        (status = 403, body = crate::error::ErrorBody, description = "request.origin_invalid"),
        (status = 409, body = crate::error::ErrorBody, description = "token.limit_reached"),
        (status = 429, body = crate::error::ErrorBody, description = "auth.too_many_attempts, auth.locked or auth.busy"),
        (status = 507, body = crate::error::ErrorBody, description = "server.storage_full"),
    ),
)]
pub async fn login(
    State(state): State<AppState>,
    Extension(ClientIp(client)): Extension<ClientIp>,
    headers: HeaderMap,
    Json(body): Json<LoginRequest>,
) -> Result<Response, ApiError> {
    let key_name = match body.kind {
        TokenKind::Session => {
            // It sets a cookie, so it passes the same check as cookie writes.
            check_origin(&headers, state.public_url())?;
            None
        }
        TokenKind::ApiKey => {
            let name = body.name.as_deref().ok_or_else(|| {
                ApiError::invalid("An API key needs a name", Some("name".to_owned()))
            })?;
            Some(Name::parse(name, &names::TOKEN, "name")?)
        }
    };
    // A name no user can have is refused before anything is kept of it.
    let user = Name::parse(&body.user, &names::USER, "user")
        .map_err(|error| ApiError::invalid(error.message(), Some("user".to_owned())))?;
    let sign_in = SignIn {
        user_key: user.key,
        password: body.password,
        key_name,
        client,
        user_agent: headers
            .get(header::USER_AGENT)
            .and_then(|value| value.to_str().ok())
            .map(ToOwned::to_owned),
    };
    // To the end even if the client goes away: a wrong password that was
    // hashed always counts, so hanging up early cannot buy free hashing.
    run_to_end(sign_in.run(state)).await
}

/// A sign-in whose request was fine: its name and password are still to check.
struct SignIn {
    user_key: String,
    password: String,
    /// The name of the API key to create, or `None` for a session.
    key_name: Option<Name>,
    client: IpAddr,
    user_agent: Option<String>,
}

impl SignIn {
    async fn run(self, state: AppState) -> Result<Response, ApiError> {
        let attempt = state
            .failed_sign_ins()
            .begin(&self.user_key, self.client, Instant::now())?;
        let user = state
            .repository()
            .find_user_for_login(&self.user_key)
            .await
            .map_err(ApiError::internal)?;
        let user = match user {
            Some(user) if user.active => user,
            _ => {
                state.hasher().verify(DUMMY_HASH, &self.password).await?;
                // Even with the right password, so the waits never tell it apart.
                attempt.failed(Instant::now());
                return Err(invalid_credentials());
            }
        };
        let verification = state
            .hasher()
            .verify(&user.password_hash, &self.password)
            .await?;
        if !verification.matches {
            attempt.failed(Instant::now());
            return Err(invalid_credentials());
        }
        let password_hash = store_rehash(
            &state,
            user.id,
            user.password_hash,
            &self.password,
            verification,
        )
        .await?;
        let signed_in = match self.key_name {
            None => signed_in(&state, user.id, &password_hash, self.user_agent.as_deref()).await,
            Some(name) => signed_in_with_key(&state, user.id, &password_hash, &name.display).await,
        };
        let Some(response) = signed_in.transpose() else {
            // The password was changed since it was checked.
            attempt.failed(Instant::now());
            return Err(invalid_credentials());
        };
        // The password was right, even when there is no room for one more key.
        attempt.succeeded();
        response
    }
}

/// Creates an API key for `user_id` and answers `201` with its secret. `None`
/// when `password_hash` is no longer the user's.
async fn signed_in_with_key(
    state: &AppState,
    user_id: Id,
    password_hash: &str,
    name: &str,
) -> Result<Option<Response>, ApiError> {
    let request = KeyRequest {
        user_id,
        name,
        password_hash,
        requested_by: None,
    };
    Ok(match create_key(state, request).await? {
        KeyCreated::Done(key) => {
            let body = Json(LoginKey { secret: key.secret });
            Some((StatusCode::CREATED, body).into_response())
        }
        KeyCreated::Unauthorized | KeyCreated::Stale => None,
    })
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
/// event streams. `None` when `password_hash`, the stored hash the password was
/// checked against, is no longer the user's.
pub(crate) async fn signed_in(
    state: &AppState,
    user_id: Id,
    password_hash: &str,
    user_agent: Option<&str>,
) -> Result<Option<Response>, ApiError> {
    let secret = Secret::generate();
    let now = now_ms();
    let limits = state.limits();
    let name = device::session_name(user_agent);
    let Some(ended) = state
        .repository()
        .create_session(NewSession {
            id: Id::generate(),
            user_id,
            secret_hash: &secret.hash(),
            name: &name,
            now,
            expires_at: now.saturating_add(i64::from(limits.session_lifetime_days) * DAY_MS),
            keep: limits.sessions_per_user,
            password_hash: Some(password_hash),
        })
        .await
        .map_err(ApiError::internal)?
    else {
        return Ok(None);
    };
    state.tokens_ended(&ended);
    let mut response = StatusCode::NO_CONTENT.into_response();
    response.headers_mut().insert(
        header::SET_COOKIE,
        session_cookie(state.public_url(), &secret),
    );
    Ok(Some(response))
}

/// Signs out: revokes the token that made the request (session or API key),
/// closes its event streams, clears the cookie and the browser's cache, so
/// cached thumbnails do not stay on a shared computer.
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
        .delete_token(auth.user_id, auth.token_id)
        .await
        .map_err(ApiError::internal)?;
    state.tokens_ended(&[auth.token_id]);
    Ok(signed_out(&state))
}

/// `204` that clears the session cookie and the browser's cache.
pub(super) fn signed_out(state: &AppState) -> Response {
    let mut response = StatusCode::NO_CONTENT.into_response();
    let headers = response.headers_mut();
    headers.insert(header::SET_COOKIE, clearing_cookie(state.public_url()));
    headers.insert("clear-site-data", HeaderValue::from_static("\"cache\""));
    response
}
