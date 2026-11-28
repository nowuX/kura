//! The error format every API error answers with (design/api.md, conventions):
//! `{ "errors": [{ "code", "field"?, "message", … }] }`. Clients branch on
//! `code` only; `message` is English for logs and the CLI.

use std::fmt::Display;

use axum::response::{IntoResponse, Response};
use http::{StatusCode, header};
use serde::Serialize;
use utoipa::ToSchema;

use common::id::Id;

tokio::task_local! {
    /// The id of the request being served, set by the request middleware.
    pub(crate) static REQUEST_ID: String;
}

/// The current request's id, or a new one outside a request.
#[must_use]
pub fn request_id() -> String {
    REQUEST_ID
        .try_with(Clone::clone)
        .unwrap_or_else(|_| Id::generate().to_string())
}

/// An API error: a status and the one entry of the body.
#[derive(Debug)]
pub struct ApiError {
    status: StatusCode,
    entry: ErrorEntry,
}

/// The body of every error answer.
#[derive(Debug, Serialize, ToSchema)]
pub struct ErrorBody {
    pub errors: Vec<ErrorEntry>,
}

/// One error: a stable `code` (listed in design/errors.md), the form `field`
/// it belongs to when there is one, and an English `message`.
#[derive(Debug, Serialize, ToSchema)]
pub struct ErrorEntry {
    pub code: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    pub message: String,
    /// Only on `server.internal`: the id the details are logged under.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
}

impl ApiError {
    /// `400 request.invalid`: a malformed request (bad JSON, a wrong type or a
    /// malformed or missing parameter), naming the field when there is one.
    #[must_use]
    pub fn invalid(message: impl Into<String>, field: Option<String>) -> Self {
        Self::with_field(StatusCode::BAD_REQUEST, "request.invalid", message, field)
    }

    /// `413 request.body_too_large`: a body over the 256 KiB request limit.
    #[must_use]
    pub fn body_too_large() -> Self {
        Self::with_field(
            StatusCode::PAYLOAD_TOO_LARGE,
            "request.body_too_large",
            "The request body is too large",
            None,
        )
    }

    /// `500 server.internal`: logs `error` under the request id and answers
    /// only a generic message with that id, never the details.
    #[must_use]
    pub fn internal(error: impl Display) -> Self {
        let request_id = request_id();
        tracing::error!(%request_id, %error, "internal error");
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            entry: ErrorEntry {
                code: "server.internal",
                field: None,
                message: "Internal server error".to_owned(),
                request_id: Some(request_id),
            },
        }
    }

    fn with_field(
        status: StatusCode,
        code: &'static str,
        message: impl Into<String>,
        field: Option<String>,
    ) -> Self {
        Self {
            status,
            entry: ErrorEntry {
                code,
                field,
                message: message.into(),
                request_id: None,
            },
        }
    }

    /// The HTTP status it answers with.
    #[must_use]
    pub fn status(&self) -> StatusCode {
        self.status
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let body = ErrorBody {
            errors: vec![self.entry],
        };
        let json = serde_json::to_vec(&body).expect("an error body always serializes");
        (
            self.status,
            [(header::CONTENT_TYPE, "application/json")],
            json,
        )
            .into_response()
    }
}

/// `404` with no body: what does not exist, or what the caller cannot see.
#[must_use]
pub fn not_found() -> Response {
    StatusCode::NOT_FOUND.into_response()
}
