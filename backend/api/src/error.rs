//! The error format every API error answers with (design/api.md, conventions):
//! `{ "errors": [{ "code", "field"?, "message", … }] }`. Clients branch on
//! `code` only; `message` is English for logs and the CLI.

use std::{fmt::Display, future::Future};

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

/// Runs `work` in its own task, under the current request's id, so a client
/// that goes away never stops it halfway.
///
/// # Errors
///
/// What `work` answers, or `500 server.internal` when it panics.
pub async fn run_to_end<T, E>(
    work: impl Future<Output = Result<T, E>> + Send + 'static,
) -> Result<T, E>
where
    T: Send + 'static,
    E: From<ApiError> + Send + 'static,
{
    tokio::spawn(REQUEST_ID.scope(request_id(), work))
        .await
        .map_err(ApiError::internal)?
}

/// An API error: a status and the one entry of the body.
#[derive(Debug)]
pub struct ApiError {
    status: StatusCode,
    entry: Box<ErrorEntry>,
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
    /// Only on `auth.*` waits: seconds to wait before trying again.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_after: Option<u64>,
    /// Only on `asset.duplicate` and `asset.duplicate_in_trash`: the asset
    /// the user already has.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asset_id: Option<String>,
}

impl ApiError {
    /// An error with a code listed in design/errors.md.
    #[must_use]
    pub fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self::build(status, code, message, None)
    }

    /// A `400` with the given code.
    #[must_use]
    pub fn bad_request(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, code, message)
    }

    /// Names the form field the error belongs to.
    #[must_use]
    pub fn with_field(mut self, field: &str) -> Self {
        self.entry.field = Some(field.to_owned());
        self
    }

    /// Adds `retry_after` (seconds) to the entry and the `Retry-After` header.
    #[must_use]
    pub fn with_retry_after(mut self, seconds: u64) -> Self {
        self.entry.retry_after = Some(seconds);
        self
    }

    /// `403 request.origin_invalid`: a cookie-authenticated write, session
    /// login or setup whose `Origin` is missing or foreign.
    #[must_use]
    pub fn origin_invalid() -> Self {
        Self::new(
            StatusCode::FORBIDDEN,
            "request.origin_invalid",
            "The request does not come from this site",
        )
    }

    /// `400 request.invalid`: a malformed request (bad JSON, a wrong type or a
    /// malformed or missing parameter), naming the field when there is one.
    #[must_use]
    pub fn invalid(message: impl Into<String>, field: Option<String>) -> Self {
        Self::build(StatusCode::BAD_REQUEST, "request.invalid", message, field)
    }

    /// The error code.
    #[must_use]
    pub fn code(&self) -> &'static str {
        self.entry.code
    }

    /// The English message, for logs and the command line.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.entry.message
    }

    /// The field the error names, if it belongs to one.
    #[must_use]
    pub fn field(&self) -> Option<&str> {
        self.entry.field.as_deref()
    }

    /// `409 asset.duplicate`: the user already has that content, in `asset`.
    #[must_use]
    pub fn duplicate(asset: Id) -> Self {
        Self::with_asset(
            "asset.duplicate",
            "The library already has this file",
            asset,
        )
    }

    /// `409 asset.duplicate_in_trash`: the user has that content in the
    /// trash, in `asset`, which they can restore.
    #[must_use]
    pub fn duplicate_in_trash(asset: Id) -> Self {
        Self::with_asset(
            "asset.duplicate_in_trash",
            "The library has this file in the trash",
            asset,
        )
    }

    fn with_asset(code: &'static str, message: &str, asset: Id) -> Self {
        let mut error = Self::new(StatusCode::CONFLICT, code, message);
        error.entry.asset_id = Some(asset.to_string());
        error
    }

    /// `413 request.body_too_large`: a body over the 256 KiB request limit.
    #[must_use]
    pub fn body_too_large() -> Self {
        Self::build(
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
            entry: Box::new(ErrorEntry {
                code: "server.internal",
                field: None,
                message: "Internal server error".to_owned(),
                request_id: Some(request_id),
                retry_after: None,
                asset_id: None,
            }),
        }
    }

    fn build(
        status: StatusCode,
        code: &'static str,
        message: impl Into<String>,
        field: Option<String>,
    ) -> Self {
        Self {
            status,
            entry: Box::new(ErrorEntry {
                code,
                field,
                message: message.into(),
                request_id: None,
                retry_after: None,
                asset_id: None,
            }),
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
        let retry_after = self.entry.retry_after;
        let body = ErrorBody {
            errors: vec![*self.entry],
        };
        let json = serde_json::to_vec(&body).expect("an error body always serializes");
        let mut response = (
            self.status,
            [(header::CONTENT_TYPE, "application/json")],
            json,
        )
            .into_response();
        if let Some(seconds) = retry_after {
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, http::HeaderValue::from(seconds));
        }
        response
    }
}

/// `404` with no body: what does not exist, or what the caller cannot see.
#[must_use]
pub fn not_found() -> Response {
    StatusCode::NOT_FOUND.into_response()
}
