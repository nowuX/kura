//! The web (design/deployment.md): the files of the SPA build, and its
//! `index.html` for every client-side route.

use std::io;

use axum::{
    body::Body,
    extract::{Request, State},
    response::{IntoResponse, Response},
};
use http::{HeaderValue, StatusCode, Uri, header};
use tower_http::services::ServeDir;

use crate::{
    app::AppState,
    error::{ApiError, not_found},
};

/// Vite names these files by the hash of their content.
const HASHED_ASSETS: &str = "assets/";
/// The licenses of what the web includes (design/licensing.md). Its name has no
/// extension to tell its type by.
const NOTICES: &str = "THIRD-PARTY-LICENSES";
const PLAIN_TEXT: HeaderValue = HeaderValue::from_static("text/plain; charset=utf-8");
const IMMUTABLE: HeaderValue = HeaderValue::from_static("public, max-age=31536000, immutable");
/// Kept, but checked with `api` before each use.
const NO_CACHE: HeaderValue = HeaderValue::from_static("no-cache");

const BY_ENCODING: HeaderValue = HeaderValue::from_static("accept-encoding");

/// Answers what no route does: `404` under `/api` and `/health`, and otherwise
/// the file at that path or, when there is none, `index.html`. A missing
/// hashed asset is `404`: it belongs to another release.
pub async fn file(State(state): State<AppState>, request: Request) -> Response {
    // `ServeDir` takes any number of leading slashes as one.
    let path = request.uri().path().trim_start_matches('/');
    if is_or_is_under(path, "api") || is_or_is_under(path, "health") {
        return not_found();
    }
    let is_hashed = path.starts_with(HASHED_ASSETS);
    let is_notices = path == NOTICES;
    let (mut parts, _) = request.into_parts();
    let mut found = find(&state, Request::from_parts(parts.clone(), Body::empty())).await;
    if is_notices
        && let Ok(Some(response)) = &mut found
        && response.headers().contains_key(header::CONTENT_TYPE)
    {
        response
            .headers_mut()
            .insert(header::CONTENT_TYPE, PLAIN_TEXT);
    }
    let found = match found {
        Ok(None) if !is_hashed => {
            parts.uri = Uri::from_static("/");
            find(&state, Request::from_parts(parts, Body::empty())).await
        }
        found => found,
    };
    let mut response = match found {
        Ok(Some(response)) => response,
        Ok(None) => return not_found(),
        Err(error) => return ApiError::internal(error).into_response(),
    };
    if response.status().is_success() || response.status() == StatusCode::NOT_MODIFIED {
        let cache = if is_hashed { IMMUTABLE } else { NO_CACHE };
        response.headers_mut().insert(header::CACHE_CONTROL, cache);
        // `ServeDir` leaves it out of a `304`.
        response.headers_mut().insert(header::VARY, BY_ENCODING);
    }
    response
}

/// The file the request names, in the encoding its client prefers.
async fn find(state: &AppState, request: Request) -> io::Result<Option<Response>> {
    let mut files = ServeDir::new(state.web_dir())
        .redirect_to_trailing_slash(false)
        .precompressed_br()
        .precompressed_gzip();
    match files.try_call(request).await {
        Ok(response) if response.status() == StatusCode::NOT_FOUND => Ok(None),
        Ok(response) => Ok(Some(response.map(Body::new))),
        Err(error) if is_missing(&error) => Ok(None),
        Err(error) => Err(error),
    }
}

/// Whether nothing can be at that path.
fn is_missing(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound
            | io::ErrorKind::NotADirectory
            | io::ErrorKind::InvalidFilename
            // A NUL byte in the path.
            | io::ErrorKind::InvalidInput
    )
}

fn is_or_is_under(path: &str, folder: &str) -> bool {
    path.strip_prefix(folder)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}
