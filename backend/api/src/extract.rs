//! Extractors whose rejections follow the error format: a malformed body or
//! query is `400 request.invalid` (with the field when known), a body over the
//! limit `413 request.body_too_large`, and a malformed path a plain `404`.

use axum::extract::{FromRequest, FromRequestParts, Request};
use bytes::Bytes;
use http::{StatusCode, header, request::Parts};
use serde::de::DeserializeOwned;

use crate::error::ApiError;

/// A JSON body, with `Content-Type: application/json`: read from requests,
/// written to responses.
#[derive(Debug, Clone, Copy, Default)]
pub struct Json<T>(pub T);

impl<T: serde::Serialize> axum::response::IntoResponse for Json<T> {
    fn into_response(self) -> axum::response::Response {
        match serde_json::to_vec(&self.0) {
            Ok(body) => ([(header::CONTENT_TYPE, "application/json")], body).into_response(),
            Err(error) => ApiError::internal(error).into_response(),
        }
    }
}

impl<T, S> FromRequest<S> for Json<T>
where
    T: DeserializeOwned,
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request(request: Request, state: &S) -> Result<Self, Self::Rejection> {
        if !is_json(request.headers()) {
            return Err(ApiError::invalid("The body must be JSON", None));
        }
        let bytes = Bytes::from_request(request, state)
            .await
            .map_err(|rejection| {
                if rejection.status() == StatusCode::PAYLOAD_TOO_LARGE {
                    ApiError::body_too_large()
                } else {
                    ApiError::invalid("The body could not be read", None)
                }
            })?;
        let mut deserializer = serde_json::Deserializer::from_slice(&bytes);
        let value = serde_path_to_error::deserialize(&mut deserializer)
            .map_err(|error| invalid_at(error.path(), "The JSON body is malformed"))?;
        deserializer
            .end()
            .map_err(|_| ApiError::invalid("The JSON body is malformed", None))?;
        Ok(Self(value))
    }
}

/// Query parameters.
#[derive(Debug, Clone, Copy, Default)]
pub struct Query<T>(pub T);

impl<T, S> FromRequestParts<S> for Query<T>
where
    T: DeserializeOwned + Send,
    S: Send + Sync,
{
    type Rejection = ApiError;

    fn from_request_parts(
        parts: &mut Parts,
        _state: &S,
    ) -> impl Future<Output = Result<Self, Self::Rejection>> + Send {
        let query = parts.uri.query().unwrap_or_default();
        let deserializer =
            serde_urlencoded::Deserializer::new(form_urlencoded::parse(query.as_bytes()));
        let result = serde_path_to_error::deserialize(deserializer)
            .map(Self)
            .map_err(|error| invalid_at(error.path(), "A query parameter is malformed or missing"));
        std::future::ready(result)
    }
}

/// Path parameters; any that do not parse (a malformed id) answer `404`, like
/// an id that does not exist.
#[derive(Debug, Clone, Copy, Default)]
pub struct Path<T>(pub T);

impl<T, S> FromRequestParts<S> for Path<T>
where
    T: DeserializeOwned + Send,
    S: Send + Sync,
{
    type Rejection = axum::response::Response;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        use axum::{extract::rejection::PathRejection, response::IntoResponse};

        axum::extract::Path::<T>::from_request_parts(parts, state)
            .await
            .map(|axum::extract::Path(value)| Self(value))
            .map_err(|rejection| match rejection {
                PathRejection::FailedToDeserializePathParams(_) => crate::error::not_found(),
                // A route without the parameter its handler asks for is a bug.
                other => ApiError::internal(other).into_response(),
            })
    }
}

/// `application/json`, with or without parameters, in any case.
fn is_json(headers: &http::HeaderMap) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|essence| essence.trim().eq_ignore_ascii_case("application/json"))
}

/// `request.invalid` naming the field at `path`, unless the error is about
/// the whole value (`.`) or at no known place (`?`, a syntax error).
fn invalid_at(path: &serde_path_to_error::Path, message: &str) -> ApiError {
    let field = path.to_string();
    let known = field != "." && !field.contains('?');
    ApiError::invalid(message, known.then_some(field))
}
