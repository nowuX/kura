//! Originals, thumbnails and previews (design/media.md): access check, then a
//! current `v` (derived files only), then `If-None-Match`, then the file.

use std::io;

use axum::{
    body::Body,
    extract::{Request, State},
    response::{IntoResponse, Response},
};
use common::{
    id::Id,
    metadata::Format,
    storage::{DerivedKind, Key, StoreError},
};
use http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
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

/// What RFC 8187 leaves unencoded in an `ext-value`: `attr-char`.
const ATTR_CHAR: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'!')
    .remove(b'#')
    .remove(b'$')
    .remove(b'&')
    .remove(b'+')
    .remove(b'-')
    .remove(b'.')
    .remove(b'^')
    .remove(b'_')
    .remove(b'`')
    .remove(b'|')
    .remove(b'~');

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

/// The query of an original's URL.
#[derive(Debug, Deserialize)]
pub struct Download {
    /// Present, with any value or none, to download the file.
    download: Option<String>,
}

/// An asset's original, inline, or as a download with `?download`.
///
/// # Errors
///
/// `404` when the caller may not see it or its file is gone, or `500
/// server.internal` when the database fails.
#[utoipa::path(
    get,
    path = "/api/v1/assets/{id}/original",
    params(
        ("id" = String, Path, description = "The asset's id"),
        ("download" = Option<String>, Query,
            description = "Present to download it: `Content-Disposition: attachment`"),
    ),
    responses(
        (status = 200, description = "The original, of the format detected at ingest",
            content(("image/jpeg"), ("image/png"), ("image/webp"), ("image/heic"), ("image/avif"),
                ("video/mp4"), ("video/quicktime"))),
        (status = 206, description = "The range asked for",
            content(("image/jpeg"), ("image/png"), ("image/webp"), ("image/heic"), ("image/avif"),
                ("video/mp4"), ("video/quicktime"))),
        (status = 304, description = "`If-None-Match` names the content"),
        (status = 401, description = "No valid token"),
        (status = 404, description = "No such asset, or not the caller's to see"),
        (status = 416, description = "The range is outside the file"),
    ),
)]
pub async fn original(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<Id>,
    Query(download): Query<Download>,
    request: Request,
) -> Result<Response, Refused> {
    let asset = access::readable_asset(state.repository(), auth, id).await?;
    let file = state
        .repository()
        .original_file(asset)
        .await
        .map_err(ApiError::internal)?
        .ok_or(Refused::NotFound)?;
    let etag = etag(&file.hash)?;
    let mut response = respond(
        &state,
        &file.key,
        file.format.content_type(),
        &etag,
        request,
    )
    .await?;
    if download.download.is_some() && response.status().is_success() {
        let name = download_name(&file.file_name, file.format);
        response
            .headers_mut()
            .insert(header::CONTENT_DISPOSITION, attachment(&name)?);
    }
    Ok(response)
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
    let etag = etag(&file.hash)?;
    respond(state, &file.key, file.format.content_type(), &etag, request).await
}

/// The `ETag` of a file named by its hash.
fn etag(hash: &str) -> Result<HeaderValue, Refused> {
    Ok(HeaderValue::try_from(format!("\"{hash}\"")).map_err(ApiError::internal)?)
}

/// `304` when `If-None-Match` names `etag`, else the file: cached for good
/// either way, as the same URL always has the same bytes.
async fn respond(
    state: &AppState,
    key: &Key,
    content_type: &'static str,
    etag: &HeaderValue,
    request: Request,
) -> Result<Response, Refused> {
    let mut response = if matches_etag(request.headers(), etag) {
        StatusCode::NOT_MODIFIED.into_response()
    } else {
        send(state, key, content_type, etag, request).await?
    };
    let status = response.status();
    let headers = response.headers_mut();
    if status.is_success() || status == StatusCode::NOT_MODIFIED {
        headers.insert(header::ETAG, etag.clone());
        headers.insert(header::CACHE_CONTROL, IMMUTABLE);
    }
    Ok(response)
}

/// The name a download is saved as: the stored name, with the detected
/// format's extension appended when its own does not match, so a name made to
/// look like something else is never saved with an executable extension.
fn download_name(file_name: &str, format: Format) -> String {
    let matches = file_name
        .rsplit_once('.')
        .is_some_and(|(_, extension)| format.has_extension(extension));
    if matches {
        file_name.to_owned()
    } else {
        format!("{file_name}.{}", format.extension())
    }
}

/// `Content-Disposition: attachment` for `name` (RFC 6266): the UTF-8 name,
/// and a plain ASCII one for clients that do not read it.
fn attachment(name: &str) -> Result<HeaderValue, Refused> {
    let fallback: String = name
        .chars()
        .map(|c| match c {
            ' ' => ' ',
            // Quotes, escapes, path separators and what old parsers misread.
            '"' | '\\' | '/' | '%' | ';' => '_',
            c if c.is_ascii_graphic() => c,
            _ => '_',
        })
        .collect();
    let encoded = utf8_percent_encode(name, ATTR_CHAR);
    let value = format!("attachment; filename=\"{fallback}\"; filename*=UTF-8''{encoded}");
    Ok(HeaderValue::try_from(value).map_err(ApiError::internal)?)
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
    key: &Key,
    content_type: &'static str,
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
    let mut response = match state.store().serve(key, request).await {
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
        headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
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
