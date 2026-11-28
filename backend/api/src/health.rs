//! `/health`: `200` while the instance serves, `503` once it is stopping. It
//! carries no version or details, and needs no authentication.

use axum::extract::State;
use http::StatusCode;

use crate::app::AppState;

/// Whether this instance is serving.
#[utoipa::path(
    get,
    path = "/health",
    responses(
        (status = 200, description = "The instance is serving"),
        (status = 503, description = "The instance is stopping"),
    ),
)]
pub async fn health(State(state): State<AppState>) -> StatusCode {
    if state.is_ready() {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    }
}
