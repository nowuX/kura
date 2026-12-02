//! Thumbnails and previews (design/media.md): access check, then a current
//! `v`, then `If-None-Match`, then the file.

use std::io;

use axum::{
    body::Body,
    extract::{Request, State},
    response::{IntoResponse, Response},
};
use common::{
    id::Id,
    storage::{DerivedKind, StoreError},
};
use http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use serde::Deserialize;
use tower_http::set_header::SetResponseHeaderLayer;

use crate::{
    access::{self, Refused},
    accounts::auth::Auth,
    app::AppState,
    error::ApiError,
    extract::{Path, Query},
    repository::DerivedFile,
};

/// The same URL always has the same bytes, for this caller only.
const IMMUTABLE: HeaderValue = HeaderValue::from_static("private, max-age=31536000, immutable");
const NO_STORE: HeaderValue = HeaderValue::from_static("no-store");

/// Conditions `ServeFile` would check against the file's size and time.
const CONDITIONS: [HeaderName; 5] = [
    header::IF_MATCH,
    header::IF_NONE_MATCH,
    header::IF_MODIFIED_SINCE,
    header::IF_UNMODIFIED_SINCE,
    header::IF_RANGE,
];

/// The `Content-Security-Policy` of media, so it is never run as a page.
#[must_use]
pub fn sandbox() -> SetResponseHeaderLayer<HeaderValue> {
    SetResponseHeaderLayer::overriding(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("sandbox"),
    )
}

/// The query of a media URL.
#[derive(Debug, Deserialize)]
pub struct Version {
    v: Option<String>,
}

/// An asset's thumbnail.
///
/// # Errors
///
/// `404` when the caller may not see it or there is no thumbnail yet, or
/// `500 server.internal` when the database fails.
#[utoipa::path(
    get,
    path = "/api/v1/assets/{id}/thumb",
    params(
        ("id" = String, Path, description = "The asset's id"),
        ("v" = Option<String>, Query, description = "The hash of the thumbnail"),
    ),
    responses(
        (status = 200, description = "The image, WebP or AVIF", content_type = "image/*"),
        (status = 206, description = "The range asked for", content_type = "image/*"),
        (status = 302, description = "`v` is missing or stale: to the current URL"),
        (status = 304, description = "`If-None-Match` names the image"),
        (status = 401, description = "No valid token"),
        (status = 404, description = "No such asset, not the caller's to see, or no image yet"),
        (status = 416, description = "The range is outside the image"),
    ),
)]
pub async fn thumb(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<Id>,
    Query(version): Query<Version>,
    request: Request,
) -> Result<Response, Refused> {
    serve(&state, auth, id, DerivedKind::Thumb, &version, request).await
}

/// An asset's preview.
///
/// # Errors
///
/// `404` when the caller may not see it or there is no preview yet, or
/// `500 server.internal` when the database fails.
#[utoipa::path(
    get,
    path = "/api/v1/assets/{id}/preview",
    params(
        ("id" = String, Path, description = "The asset's id"),
        ("v" = Option<String>, Query, description = "The hash of the preview"),
    ),
    responses(
        (status = 200, description = "The image, WebP or AVIF", content_type = "image/*"),
        (status = 206, description = "The range asked for", content_type = "image/*"),
        (status = 302, description = "`v` is missing or stale: to the current URL"),
        (status = 304, description = "`If-None-Match` names the image"),
        (status = 401, description = "No valid token"),
        (status = 404, description = "No such asset, not the caller's to see, or no image yet"),
        (status = 416, description = "The range is outside the image"),
    ),
)]
pub async fn preview(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<Id>,
    Query(version): Query<Version>,
    request: Request,
) -> Result<Response, Refused> {
    serve(&state, auth, id, DerivedKind::Preview, &version, request).await
}

async fn serve(
    state: &AppState,
    auth: Auth,
    id: Id,
    kind: DerivedKind,
    version: &Version,
    request: Request,
) -> Result<Response, Refused> {
    let asset = access::readable_asset(state.repository(), auth, id).await?;
    let file = state
        .repository()
        .derived_file(asset, kind)
        .await
        .map_err(ApiError::internal)?
        .ok_or(Refused::NotFound)?;
    if version.v.as_deref() != Some(file.hash.as_str()) {
        return to_current(id, kind, &file);
    }
    let etag = HeaderValue::try_from(format!("\"{}\"", file.hash)).map_err(ApiError::internal)?;
    let mut response = if matches_etag(request.headers(), &etag) {
        StatusCode::NOT_MODIFIED.into_response()
    } else {
        send(state, &file, &etag, request).await?
    };
    let status = response.status();
    let headers = response.headers_mut();
    if status.is_success() || status == StatusCode::NOT_MODIFIED {
        headers.insert(header::ETAG, etag);
        headers.insert(header::CACHE_CONTROL, IMMUTABLE);
    }
    Ok(response)
}

/// `302` to the URL that names the current file.
fn to_current(id: Id, kind: DerivedKind, file: &DerivedFile) -> Result<Response, Refused> {
    let name = match kind {
        DerivedKind::Thumb => "thumb",
        DerivedKind::Preview => "preview",
    };
    let location = format!("/api/v1/assets/{id}/{name}?v={}", file.hash);
    let location = HeaderValue::try_from(location).map_err(ApiError::internal)?;
    let headers = [
        (header::LOCATION, location),
        (header::CACHE_CONTROL, NO_STORE),
    ];
    Ok((StatusCode::FOUND, headers).into_response())
}

/// The file, or the part a `Range` asks for.
async fn send(
    state: &AppState,
    file: &DerivedFile,
    etag: &HeaderValue,
    mut request: Request,
) -> Result<Response, Refused> {
    let headers = request.headers_mut();
    // A range of some other bytes is of no use: send them all.
    if headers
        .get_all(header::IF_RANGE)
        .iter()
        .any(|if_range| if_range != etag)
    {
        headers.remove(header::RANGE);
    }
    for condition in &CONDITIONS {
        headers.remove(condition);
    }
    let mut response = match state.store().serve(&file.key, request).await {
        Ok(response) => response.map(Body::new),
        Err(StoreError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {
            return Err(Refused::NotFound);
        }
        Err(error) => return Err(ApiError::internal(error).into()),
    };
    let is_success = response.status().is_success();
    let headers = response.headers_mut();
    headers.remove(header::ETAG);
    headers.remove(header::LAST_MODIFIED);
    if is_success {
        let content_type = HeaderValue::from_static(file.format.content_type());
        headers.insert(header::CONTENT_TYPE, content_type);
    } else {
        headers.remove(header::CONTENT_TYPE);
    }
    Ok(response)
}

/// Whether `If-None-Match` names `etag`, or any (`*`).
fn matches_etag(headers: &HeaderMap, etag: &HeaderValue) -> bool {
    headers
        .get_all(header::IF_NONE_MATCH)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .map(str::trim)
        .any(|tag| tag == "*" || tag.strip_prefix("W/").unwrap_or(tag) == etag)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn if_none_match_is_a_list_compared_weakly() {
        let etag = HeaderValue::from_static("\"abc\"");
        for (values, matches) in [
            (&["\"abc\""][..], true),
            (&["W/\"abc\""], true),
            (&["\"x\", \"abc\""], true),
            (&["\"x\"", "\"abc\""], true),
            (&["*"], true),
            (&[], false),
            (&["\"x\""], false),
            (&["abc"], false),
            (&["\"abc"], false),
        ] {
            let mut headers = HeaderMap::new();
            for value in values {
                headers.append(
                    header::IF_NONE_MATCH,
                    HeaderValue::from_str(value).expect("header"),
                );
            }
            assert_eq!(matches_etag(&headers, &etag), matches, "{values:?}");
        }
    }
}
