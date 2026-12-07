//! The signed-in user and the server (design/api.md).

use axum::extract::State;
use serde::Serialize;
use utoipa::ToSchema;

use crate::{accounts::auth::Auth, app::AppState, error::ApiError, extract::Json};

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
