//! The signed-in user and the server (design/api.md).

use std::fmt;

use axum::{
    Extension,
    extract::State,
    response::{IntoResponse, Response},
};
use http::StatusCode;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::{
    access::Refused,
    accounts::{
        auth::{Auth, now_ms, unauthorized},
        password, reauthentication,
    },
    app::AppState,
    client_ip::ClientIp,
    error::ApiError,
    extract::Json,
    repository::{PasswordChange, PasswordChanged},
};

/// The signed-in user, for the web to decide which screens to show.
#[derive(Debug, Serialize, ToSchema)]
pub struct Me {
    pub name: String,
    pub is_owner: bool,
}

/// What clients need from the server.
#[derive(Debug, Serialize, ToSchema)]
pub struct Server {
    /// The exact release, shown only to signed-in users.
    pub version: &'static str,
    /// The largest upload accepted, in bytes.
    pub max_upload_size: u64,
    /// Uploads a user may have in progress at once.
    pub uploads_per_user: u32,
    /// Days an asset stays in the trash before it is deleted for good.
    pub trash_retention_days: u32,
}

/// The signed-in user.
///
/// # Errors
///
/// `500 server.internal` when the database fails.
#[utoipa::path(
    get,
    path = "/api/v1/me",
    responses((status = 200, body = Me), (status = 401, description = "No valid token")),
)]
pub async fn me(State(state): State<AppState>, auth: Auth) -> Result<Json<Me>, ApiError> {
    let profile = state
        .repository()
        .profile(auth.user_id)
        .await
        .map_err(ApiError::internal)?
        .ok_or_else(|| ApiError::internal("an authenticated user has no row"))?;
    Ok(Json(Me {
        name: profile.name,
        is_owner: profile.is_owner,
    }))
}

/// A change of one's own password. `Debug` never shows the passwords.
#[derive(Deserialize, ToSchema)]
pub struct ChangePasswordRequest {
    pub current_password: String,
    /// 15 to 128 characters, different from the current one.
    pub new: String,
    /// Whether to revoke the user's API keys too.
    pub revoke_keys: bool,
}

impl fmt::Debug for ChangePasswordRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChangePasswordRequest")
            .field("current_password", &"<redacted>")
            .field("new", &"<redacted>")
            .field("revoke_keys", &self.revoke_keys)
            .finish()
    }
}

/// Changes the caller's password, asking for the current one, and ends their
/// other sessions, with their event streams, and their API keys too when
/// `revoke_keys` is true. The token that made the request stays, whatever its
/// kind.
///
/// # Errors
///
/// `400 request.invalid`, `user.password_too_short`, `user.password_too_long`
/// or `user.password_unchanged`, `403 auth.wrong_password`, `429
/// auth.too_many_attempts`, `auth.locked` or `auth.busy`, or `500
/// server.internal`.
#[utoipa::path(
    post,
    path = "/api/v1/me/password",
    request_body = ChangePasswordRequest,
    responses(
        (status = 204, description = "Changed"),
        (status = 400, body = crate::error::ErrorBody, description = "request.invalid, user.password_too_short, user.password_too_long or user.password_unchanged"),
        (status = 401, description = "No valid token, or it stopped being valid meanwhile"),
        (status = 403, body = crate::error::ErrorBody, description = "request.origin_invalid or auth.wrong_password"),
        (status = 429, body = crate::error::ErrorBody, description = "auth.too_many_attempts, auth.locked or auth.busy"),
    ),
)]
pub async fn change_password(
    State(state): State<AppState>,
    auth: Auth,
    Extension(ClientIp(client)): Extension<ClientIp>,
    Json(body): Json<ChangePasswordRequest>,
) -> Result<Response, Refused> {
    password::check_new(&body.new, "new")?;
    let current_hash =
        reauthentication::check_password(&state, auth, client, &body.current_password).await?;
    if body.new == body.current_password {
        return Err(ApiError::bad_request(
            "user.password_unchanged",
            "The new password is the current one",
        )
        .with_field("new")
        .into());
    }
    let new_hash = state
        .hasher()
        .hash(&body.new)
        .await
        .map_err(ApiError::from)?;
    let changed = state
        .repository()
        .change_password(PasswordChange {
            user_id: auth.user_id,
            token_id: auth.token_id,
            current_hash: &current_hash,
            new_hash: &new_hash,
            revoke_keys: body.revoke_keys,
            now: now_ms(),
        })
        .await
        .map_err(ApiError::internal)?;
    match changed {
        PasswordChanged::Done { ended } => {
            for token_id in ended {
                state.token_ended(token_id);
            }
            Ok(StatusCode::NO_CONTENT.into_response())
        }
        PasswordChanged::Unauthorized => Ok(unauthorized(auth.transport, state.public_url())),
        PasswordChanged::Stale => Err(reauthentication::wrong_password().into()),
    }
}

/// The server's version, the upload limits clients stay below and the trash
/// retention.
#[utoipa::path(
    get,
    path = "/api/v1/server",
    responses((status = 200, body = Server), (status = 401, description = "No valid token")),
)]
pub async fn server(State(state): State<AppState>, _auth: Auth) -> Json<Server> {
    Json(Server {
        version: env!("CARGO_PKG_VERSION"),
        max_upload_size: state.upload_limits().max_upload_size,
        uploads_per_user: state.limits().uploads_per_user,
        trash_retention_days: state.trash_retention_days(),
    })
}
