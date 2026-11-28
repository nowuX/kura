//! `/health`: `200` while the instance serves and its database answers, `503`
//! otherwise or once it is stopping. It carries no version or details, and
//! needs no authentication.

use axum::extract::State;
use http::StatusCode;

use crate::app::AppState;

/// Whether this instance is serving.
#[utoipa::path(
    get,
    path = "/health",
    responses(
        (status = 200, description = "The instance is serving"),
        (status = 503, description = "The instance is stopping or its database does not answer"),
    ),
)]
pub async fn health(State(state): State<AppState>) -> StatusCode {
    if !state.is_ready() {
        return StatusCode::SERVICE_UNAVAILABLE;
    }
    match state.repository().ping().await {
        Ok(()) => StatusCode::OK,
        Err(error) => {
            tracing::error!(%error, "health check: the database does not answer");
            StatusCode::SERVICE_UNAVAILABLE
        }
    }
}
