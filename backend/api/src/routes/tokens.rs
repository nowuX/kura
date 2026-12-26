//! The caller's sessions and API keys (design/api.md, "Account and tokens").

use std::fmt;

use axum::{
    Extension,
    extract::State,
    response::{IntoResponse, Response},
};
use common::id::Id;
use http::StatusCode;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::{assets::utc_instant, session::signed_out};
use crate::{
    access::Refused,
    accounts::{
        auth::{Auth, now_ms, unauthorized},
        reauthentication,
        token::{Secret, serialize_exposed},
    },
    app::AppState,
    client_ip::ClientIp,
    error::ApiError,
    extract::{Json, Path},
    ingest,
    names::{self, Name},
    repository::{self, ApiKeyOutcome, NewApiKey},
};

/// What a token is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum TokenKind {
    /// A browser session, carried by the session cookie.
    Session,
    /// A key for `kura-cli` and scripts, sent as `Authorization: Bearer`.
    ApiKey,
}

impl From<repository::TokenKind> for TokenKind {
    fn from(kind: repository::TokenKind) -> Self {
        match kind {
            repository::TokenKind::Session => Self::Session,
            repository::TokenKind::ApiKey => Self::ApiKey,
        }
    }
}

/// The caller's sessions and API keys.
#[derive(Debug, Serialize, ToSchema)]
pub struct TokenList {
    /// Last used first.
    pub items: Vec<Token>,
}

/// A session or an API key; its secret is never shown again.
#[derive(Debug, Serialize, ToSchema)]
pub struct Token {
    pub id: String,
    /// The device (`Firefox on Linux`) or the key's label.
    pub name: String,
    pub kind: TokenKind,
    /// RFC 3339 in UTC.
    pub created_at: String,
    /// RFC 3339 in UTC, precise to the hour.
    pub last_used_at: String,
    /// Whether it made this request.
    pub current: bool,
}

/// An API key to create. `Debug` never shows the password.
#[derive(Deserialize, ToSchema)]
pub struct NewKeyRequest {
    /// A label, up to 255 characters.
    pub name: String,
    pub current_password: String,
}

impl fmt::Debug for NewKeyRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NewKeyRequest")
            .field("name", &self.name)
            .field("current_password", &"<redacted>")
            .finish()
    }
}

/// A new API key.
#[derive(Debug, Serialize, ToSchema)]
pub struct NewKey {
    pub id: String,
    /// Shown only here.
    #[serde(serialize_with = "serialize_exposed")]
    #[schema(value_type = String)]
    pub secret: Secret,
}

/// The caller's sessions and API keys, last used first. Expired sessions are
/// not listed.
///
/// # Errors
///
/// `500 server.internal` when the database fails.
#[utoipa::path(
    get,
    path = "/api/v1/tokens",
    operation_id = "list_tokens",
    responses(
        (status = 200, body = TokenList),
        (status = 401, description = "No valid token"),
    ),
)]
pub async fn list(State(state): State<AppState>, auth: Auth) -> Result<Json<TokenList>, ApiError> {
    let tokens = state
        .repository()
        .tokens_of(auth.user_id, now_ms())
        .await
        .map_err(ApiError::internal)?;
    let items = tokens
        .into_iter()
        .map(|token| {
            Ok(Token {
                id: token.id.to_string(),
                name: token.name,
                kind: token.kind.into(),
                created_at: utc_instant(token.created_at)?,
                last_used_at: utc_instant(token.last_used_at)?,
                current: token.id == auth.token_id,
            })
        })
        .collect::<Result<_, ApiError>>()?;
    Ok(Json(TokenList { items }))
}

/// Creates an API key, asking for the current password, so a stolen session
/// cannot turn itself into a key that never expires.
///
/// # Errors
///
/// `400 request.invalid`, `token.name_invalid` or `token.name_too_long`, `403
/// auth.wrong_password`, `409 token.limit_reached` at `api_keys_per_user`,
/// `429 auth.too_many_attempts`, `auth.locked` or `auth.busy`, `507
/// server.storage_full` below the free-space reserve, or `500
/// server.internal`.
#[utoipa::path(
    post,
    path = "/api/v1/tokens",
    operation_id = "create_api_key",
    request_body = NewKeyRequest,
    responses(
        (status = 201, body = NewKey, description = "Created; the secret is shown only here"),
        (status = 400, body = crate::error::ErrorBody, description = "request.invalid, token.name_invalid or token.name_too_long"),
        (status = 401, description = "No valid token, or it stopped being valid meanwhile"),
        (status = 403, body = crate::error::ErrorBody, description = "request.origin_invalid or auth.wrong_password"),
        (status = 409, body = crate::error::ErrorBody, description = "token.limit_reached"),
        (status = 429, body = crate::error::ErrorBody, description = "auth.too_many_attempts, auth.locked or auth.busy"),
        (status = 507, body = crate::error::ErrorBody, description = "server.storage_full"),
    ),
)]
pub async fn create(
    State(state): State<AppState>,
    auth: Auth,
    Extension(ClientIp(client)): Extension<ClientIp>,
    Json(body): Json<NewKeyRequest>,
) -> Result<Response, Refused> {
    let name = Name::parse(&body.name, &names::TOKEN, "name")?;
    let password_hash =
        reauthentication::check_password(&state, auth, client, &body.current_password).await?;
    let request = KeyRequest {
        user_id: auth.user_id,
        name: &name.display,
        password_hash: &password_hash,
        requested_by: Some(auth.token_id),
    };
    match create_key(&state, request).await? {
        KeyCreated::Done(key) => Ok((StatusCode::CREATED, Json(key)).into_response()),
        KeyCreated::Unauthorized => Ok(unauthorized(auth.transport, state.public_url())),
        KeyCreated::Stale => Err(reauthentication::wrong_password().into()),
    }
}

/// An API key whose user's password was just checked.
#[derive(Debug)]
pub(super) struct KeyRequest<'a> {
    pub user_id: Id,
    pub name: &'a str,
    /// The stored hash the password was checked against.
    pub password_hash: &'a str,
    /// The token that asked for it; `None` at a sign-in.
    pub requested_by: Option<Id>,
}

/// What became of a [`KeyRequest`].
#[derive(Debug)]
pub(super) enum KeyCreated {
    Done(NewKey),
    /// The token that asked for it is no longer valid.
    Unauthorized,
    /// The password checked is no longer the user's.
    Stale,
}

/// Creates an API key, for the token list and for an `api_key` sign-in.
///
/// # Errors
///
/// `409 token.limit_reached`, `507 server.storage_full` or `500
/// server.internal`.
pub(super) async fn create_key(
    state: &AppState,
    request: KeyRequest<'_>,
) -> Result<KeyCreated, ApiError> {
    ingest::above_reserve(state).await?;
    let id = Id::generate();
    let secret = Secret::generate();
    let limit = state.limits().api_keys_per_user;
    let outcome = state
        .repository()
        .create_api_key(NewApiKey {
            id,
            user_id: request.user_id,
            secret_hash: &secret.hash(),
            name: request.name,
            now: now_ms(),
            limit,
            password_hash: request.password_hash,
            requested_by: request.requested_by,
        })
        .await
        .map_err(ApiError::internal)?;
    match outcome {
        ApiKeyOutcome::Created => Ok(KeyCreated::Done(NewKey {
            id: id.to_string(),
            secret,
        })),
        ApiKeyOutcome::LimitReached => Err(ApiError::new(
            StatusCode::CONFLICT,
            "token.limit_reached",
            format!("At most {limit} API keys; revoke one first"),
        )),
        ApiKeyOutcome::Unauthorized => Ok(KeyCreated::Unauthorized),
        ApiKeyOutcome::Stale => Ok(KeyCreated::Stale),
    }
}

/// Ends a session or revokes an API key of the caller, with its event streams.
/// The one that made the request is a sign-out.
///
/// # Errors
///
/// `404` for another user's or an unknown one, or `500 server.internal`.
#[utoipa::path(
    delete,
    path = "/api/v1/tokens/{id}",
    operation_id = "revoke_token",
    params(("id" = String, Path, description = "The token's id")),
    responses(
        (status = 204, description = "Revoked; the one that made the request also clears the session cookie"),
        (status = 401, description = "No valid token"),
        (status = 403, body = crate::error::ErrorBody, description = "request.origin_invalid"),
        (status = 404, description = "No such token, or not the caller's"),
    ),
)]
pub async fn delete(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<Id>,
) -> Result<Response, Refused> {
    let deleted = state
        .repository()
        .delete_token(auth.user_id, id)
        .await
        .map_err(ApiError::internal)?;
    if !deleted {
        return Err(Refused::NotFound);
    }
    state.token_ended(id);
    Ok(if id == auth.token_id {
        signed_out(&state)
    } else {
        StatusCode::NO_CONTENT.into_response()
    })
}

/// Ends every session of the caller but the one that made the request, with
/// their event streams. API keys are not touched.
///
/// # Errors
///
/// `500 server.internal` when the database fails.
#[utoipa::path(
    post,
    path = "/api/v1/tokens/revoke-sessions",
    responses(
        (status = 204, description = "Ended"),
        (status = 401, description = "No valid token"),
        (status = 403, body = crate::error::ErrorBody, description = "request.origin_invalid"),
    ),
)]
pub async fn revoke_sessions(
    State(state): State<AppState>,
    auth: Auth,
) -> Result<StatusCode, ApiError> {
    let ended = state
        .repository()
        .end_other_sessions(auth.user_id, auth.token_id)
        .await
        .map_err(ApiError::internal)?;
    for token_id in ended {
        state.token_ended(token_id);
    }
    Ok(StatusCode::NO_CONTENT)
}
