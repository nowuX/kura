//! The event stream (design/events.md).

use axum::{
    extract::State,
    response::{IntoResponse, sse::Sse},
};

use crate::{
    accounts::auth::Auth,
    app::AppState,
    events::{Timing, stream},
};

/// Nginx would otherwise hold the stream back.
const NO_BUFFERING: (&str, &str) = ("x-accel-buffering", "no");

/// The events of the caller's assets, until the stream is closed. Each
/// `asset.created` and `asset.updated` carries
/// `{ "assets": [{ "id", "capture_month", "upload_month" }] }`.
#[utoipa::path(
    get,
    path = "/api/v1/events",
    responses(
        (status = 200, description = "The stream", content_type = "text/event-stream", body = String),
        (status = 401, description = "No valid token"),
    ),
)]
pub async fn events(State(state): State<AppState>, auth: Auth) -> impl IntoResponse {
    (
        [NO_BUFFERING],
        Sse::new(stream(state, auth, Timing::default())),
    )
}
