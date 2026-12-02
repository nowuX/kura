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

/// What clients need from the server; more fields arrive with their keys.
#[derive(Debug, Serialize, ToSchema)]
pub struct Server {
    /// The exact release, shown only to signed-in users.
    pub version: &'static str,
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

/// The server's version.
#[utoipa::path(
    get,
    path = "/api/v1/server",
    responses((status = 200, body = Server), (status = 401, description = "No valid token")),
)]
pub async fn server(_auth: Auth) -> Json<Server> {
    Json(Server {
        version: env!("CARGO_PKG_VERSION"),
    })
}
