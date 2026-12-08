//! Assets (design/api.md): the upload request and the existence check
//! (design/ingest.md), the detail and the bulk actions.

use std::collections::BTreeSet;

use axum::{
    extract::{Request, State},
    response::{IntoResponse, Response},
};
use base64::prelude::{BASE64_STANDARD, Engine};
use common::{id::Id, metadata::Format, storage::stored_file_name};
use http::{HeaderMap, StatusCode, header};
use jiff::Timestamp;
use percent_encoding::percent_decode_str;
use serde::{Deserialize, Deserializer, Serialize, de};
use utoipa::ToSchema;

use crate::{
    access,
    accounts::auth::{Auth, now_ms, unauthorized},
    albums::ENTRIES_PER_USER,
    app::AppState,
    error::{ApiError, REQUEST_ID, request_id},
    events::Change,
    extract::{Json, Path},
    ingest::{self, Refused, Stored, Upload, UploadBench, UploadStage},
    jobs::Priority,
    repository::{
        self, EntriesChange, EntriesOutcome, Membership, PurgedAsset, TimelineItem, TokenKind,
        Trashed,
    },
};

/// Longest decoded file name, in bytes of UTF-8 (design/api.md, conventions).
const MAX_FILE_NAME_BYTES: usize = 1024;
/// Most hashes one existence check takes.
const MAX_HASHES: usize = 1000;
/// Most ids one bulk action takes.
const MAX_BULK_IDS: usize = 1000;

/// An asset as a timeline shows it.
#[derive(Debug, Serialize, ToSchema)]
pub struct Asset {
    pub id: String,
    /// The local capture date-time, `YYYY-MM-DDTHH:MM:SS.sss`.
    pub captured_at: String,
    /// Display width in pixels.
    pub width: u32,
    /// Display height in pixels.
    pub height: u32,
    #[serde(rename = "type")]
    pub kind: AssetType,
    /// A video's duration in whole milliseconds; absent for a photo and when
    /// unknown.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub duration: Option<u64>,
    pub state: AssetState,
    /// The ThumbHash in base64, once `ready`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub thumbhash: Option<String>,
    /// The thumbnail's `v`, once `ready`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub v: Option<String>,
}

/// What an asset is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AssetType {
    Photo,
    Video,
}

impl From<Format> for AssetType {
    fn from(format: Format) -> Self {
        if format.is_video() {
            Self::Video
        } else {
            Self::Photo
        }
    }
}

/// Whether an asset's thumbnail and preview can be shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AssetState {
    Processing,
    Ready,
    Failed,
}

impl From<TimelineItem> for Asset {
    fn from(item: TimelineItem) -> Self {
        let (state, thumb) = match item.state {
            repository::AssetState::Processing => (AssetState::Processing, None),
            repository::AssetState::Ready(thumb) => (AssetState::Ready, Some(thumb)),
            repository::AssetState::Failed => (AssetState::Failed, None),
        };
        let (thumbhash, v) = thumb
            .map(|thumb| (BASE64_STANDARD.encode(thumb.thumbhash), thumb.hash))
            .unzip();
        Self {
            id: item.id.to_string(),
            captured_at: item.captured_at,
            width: item.dimensions.width,
            height: item.dimensions.height,
            kind: item.format.into(),
            duration: item.duration_ms,
            state,
            thumbhash,
            v,
        }
    }
}

impl From<Stored> for Asset {
    fn from(stored: Stored) -> Self {
        Self::from(TimelineItem {
            id: stored.id,
            captured_at: format!("{:.3}", stored.capture_date.local),
            dimensions: stored.dimensions,
            format: stored.format,
            duration_ms: stored.duration_ms,
            state: stored.state,
        })
    }
}

/// An instant in Unix milliseconds as RFC 3339 in UTC, with milliseconds.
///
/// # Errors
///
/// `500 server.internal` for one outside the times jiff holds.
pub fn utc_instant(millis: i64) -> Result<String, ApiError> {
    let time = Timestamp::from_millisecond(millis).map_err(ApiError::internal)?;
    Ok(format!("{time:.3}"))
}

/// What the viewer needs of an asset beyond its timeline item.
#[derive(Debug, Serialize, ToSchema)]
pub struct AssetDetail {
    pub file_name: String,
    #[serde(rename = "type")]
    pub kind: AssetType,
    /// The local capture date-time, `YYYY-MM-DDTHH:MM:SS.sss`.
    pub captured_at: String,
    /// When it was uploaded, RFC 3339 in UTC.
    pub uploaded_at: String,
    /// The preview's `v`, once there is one.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub preview_v: Option<String>,
    pub favorite: bool,
    pub archived: bool,
    /// In the trash.
    pub trashed: bool,
    /// When it was trashed, RFC 3339 in UTC; only while it is in the trash.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub trashed_at: Option<String>,
}

/// One asset's detail.
///
/// # Errors
///
/// `404` when the caller may not see it, or `500 server.internal` when the
/// database fails.
#[utoipa::path(
    get,
    path = "/api/v1/assets/{id}",
    params(("id" = String, Path, description = "The asset's id")),
    responses(
        (status = 200, body = AssetDetail),
        (status = 401, description = "No valid token"),
        (status = 404, description = "No such asset, or not the caller's to see"),
    ),
)]
pub async fn detail(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<Id>,
) -> Result<Json<AssetDetail>, access::Refused> {
    let asset = access::readable_asset(state.repository(), auth, id).await?;
    let detail = state
        .repository()
        .asset_detail(asset)
        .await
        .map_err(ApiError::internal)?
        .ok_or(access::Refused::NotFound)?;
    Ok(Json(AssetDetail {
        file_name: detail.file_name,
        kind: detail.format.into(),
        captured_at: detail.captured_at,
        uploaded_at: utc_instant(detail.uploaded_at)?,
        preview_v: detail.preview_hash,
        favorite: detail.favorite,
        archived: detail.archived,
        trashed: detail.trashed_at.is_some(),
        trashed_at: detail.trashed_at.map(utc_instant).transpose()?,
    }))
}

/// One action on several of the caller's assets.
#[derive(Debug, Deserialize, ToSchema)]
pub struct BulkRequest {
    /// Up to 1000, counted as sent; a repeated id counts once.
    #[schema(value_type = Vec<String>, max_items = 1000)]
    pub ids: Vec<Id>,
    pub action: BulkAction,
    /// The album, for `album_add` and `album_remove` only.
    #[serde(default)]
    #[schema(value_type = Option<String>, nullable = false)]
    pub album: Option<Id>,
}

/// What a bulk request does to each asset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum BulkAction {
    Favorite,
    Unfavorite,
    Archive,
    Unarchive,
    Trash,
    Restore,
    Purge,
    AlbumAdd,
    AlbumRemove,
}

/// A bulk request, once its action and `album` agree.
enum BulkChange {
    Assets(repository::BulkAction),
    Album { album: Id, membership: Membership },
}

impl BulkChange {
    /// `album` goes with `album_add` and `album_remove`, and only with them.
    fn new(action: BulkAction, album: Option<Id>) -> Result<Self, ApiError> {
        let invalid = |message: &str| ApiError::invalid(message, Some("album".to_owned()));
        let assets = |action| match album {
            None => Ok(Self::Assets(action)),
            Some(_) => Err(invalid("Only album_add and album_remove take an album")),
        };
        let in_album = |membership| {
            album
                .map(|album| Self::Album { album, membership })
                .ok_or_else(|| invalid("album_add and album_remove need an album"))
        };
        match action {
            BulkAction::Favorite => assets(repository::BulkAction::Favorite),
            BulkAction::Unfavorite => assets(repository::BulkAction::Unfavorite),
            BulkAction::Archive => assets(repository::BulkAction::Archive),
            BulkAction::Unarchive => assets(repository::BulkAction::Unarchive),
            BulkAction::Trash => assets(repository::BulkAction::Trash),
            BulkAction::Restore => assets(repository::BulkAction::Restore),
            BulkAction::Purge => assets(repository::BulkAction::Purge),
            BulkAction::AlbumAdd => in_album(Membership::Add),
            BulkAction::AlbumRemove => in_album(Membership::Remove),
        }
    }
}

/// Applies one action to every asset of `ids`, all or nothing: a trashed
/// asset allows only `restore` and `purge`, and only a trashed one allows
/// them. Setting a state an asset already has changes nothing. A purged asset
/// disappears at once and is deleted in the background. `album_add` and
/// `album_remove` put the caller's assets in one of their albums or take them
/// out, never past 100,000 entries across their albums.
///
/// # Errors
///
/// `400 request.invalid` for more than 1000 ids, an `album` missing or out of
/// place, or a malformed request; `404` when the album or any asset does not
/// exist, is not the caller's or does not allow the action; `409
/// album.limit_reached`; `507 server.storage_full` for `album_add` below the
/// free-space reserve; or `500 server.internal` when the database fails.
#[utoipa::path(
    post,
    path = "/api/v1/assets/bulk",
    request_body = BulkRequest,
    responses(
        (status = 204, description = "Done, or nothing to do"),
        (status = 400, body = crate::error::ErrorBody, description = "request.invalid"),
        (status = 401, description = "No valid token"),
        (status = 403, body = crate::error::ErrorBody, description = "request.origin_invalid"),
        (status = 404, description = "An album or asset that does not exist, is not the caller's, or does not allow the action"),
        (status = 409, body = crate::error::ErrorBody, description = "album.limit_reached"),
        (status = 413, body = crate::error::ErrorBody, description = "request.body_too_large"),
        (status = 507, body = crate::error::ErrorBody, description = "server.storage_full"),
    ),
)]
pub async fn bulk(
    State(state): State<AppState>,
    auth: Auth,
    Json(BulkRequest { ids, action, album }): Json<BulkRequest>,
) -> Result<StatusCode, access::Refused> {
    let change = BulkChange::new(action, album)?;
    if ids.len() > MAX_BULK_IDS {
        return Err(ApiError::invalid(
            format!("At most {MAX_BULK_IDS} ids"),
            Some("ids".to_owned()),
        )
        .into());
    }
    let ids: BTreeSet<Id> = ids.into_iter().collect();
    if ids.is_empty() {
        return Ok(StatusCode::NO_CONTENT);
    }
    let now = now_ms();
    match change {
        BulkChange::Assets(action) => change_assets(&state, auth, &ids, action, now).await?,
        BulkChange::Album { album, membership } => {
            change_album(&state, auth, &ids, album, membership, now).await?;
        }
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Favorite, archive, trash, restore or purge, with their asset events.
async fn change_assets(
    state: &AppState,
    auth: Auth,
    ids: &BTreeSet<Id>,
    action: repository::BulkAction,
    now: i64,
) -> Result<(), access::Refused> {
    let changed = access::bulk_change(state.repository(), auth, ids, action, now).await?;
    for target in changed {
        let id = target.id;
        let user_id = target.user_id;
        let change = match action {
            repository::BulkAction::Trash => Change::Trashed {
                id,
                trashed_at: now,
            },
            repository::BulkAction::Restore => Change::Restored {
                id,
                // Only a trashed asset is restored.
                trashed_at: target.trashed_at.unwrap_or(now),
            },
            repository::BulkAction::Purge => Change::Purged(PurgedAsset {
                id,
                months: target.months,
            }),
            repository::BulkAction::Favorite
            | repository::BulkAction::Unfavorite
            | repository::BulkAction::Archive
            | repository::BulkAction::Unarchive => Change::Updated(id),
        };
        state.events().publish(user_id, &change);
    }
    Ok(())
}

/// `album_add` or `album_remove`, with `album.changed` when an asset went in
/// or out.
async fn change_album(
    state: &AppState,
    auth: Auth,
    ids: &BTreeSet<Id>,
    album: Id,
    membership: Membership,
    now: i64,
) -> Result<(), access::Refused> {
    if membership == Membership::Add {
        ingest::above_reserve(state).await?;
    }
    let change = EntriesChange {
        album_id: album,
        ids,
        membership,
        now,
    };
    let outcome =
        access::change_album_entries(state.repository(), auth, change, ENTRIES_PER_USER).await?;
    match outcome {
        EntriesOutcome::Done { changed } => {
            if changed {
                state.events().publish(auth.user_id, &Change::Album(album));
            }
            Ok(())
        }
        EntriesOutcome::Refused => Err(access::Refused::NotFound),
        EntriesOutcome::LimitReached => Err(ApiError::new(
            StatusCode::CONFLICT,
            "album.limit_reached",
            format!("At most {ENTRIES_PER_USER} album entries"),
        )
        .into()),
    }
}

/// Marks every asset of the caller's trash for purge, however many: they
/// disappear at once and are deleted in the background, in batches.
///
/// # Errors
///
/// `500 server.internal` when the database fails.
#[utoipa::path(
    post,
    path = "/api/v1/trash/empty",
    responses(
        (status = 202, description = "Marked; deleted in the background"),
        (status = 401, description = "No valid token"),
        (status = 403, body = crate::error::ErrorBody, description = "request.origin_invalid"),
    ),
)]
pub async fn empty_trash(
    State(state): State<AppState>,
    auth: Auth,
) -> Result<StatusCode, ApiError> {
    let purged = access::empty_trash(state.repository(), auth).await?;
    for asset in purged {
        state.events().publish(auth.user_id, &Change::Purged(asset));
    }
    Ok(StatusCode::ACCEPTED)
}

/// A BLAKE3 hash in lowercase hex.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(transparent)]
#[schema(value_type = String, pattern = "^[0-9a-f]{64}$")]
pub struct ContentHash(String);

impl<'de> Deserialize<'de> for ContentHash {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let hash = String::deserialize(deserializer)?;
        let is_hash = hash.len() == 64
            && hash
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'));
        if is_hash {
            Ok(Self(hash))
        } else {
            Err(de::Error::custom("not a BLAKE3 hash in lowercase hex"))
        }
    }
}

/// The hashes of files to look for in the caller's library.
#[derive(Debug, Deserialize, ToSchema)]
pub struct ExistsRequest {
    /// Up to 1000; an empty list is allowed.
    #[schema(max_items = 1000)]
    pub hashes: Vec<ContentHash>,
}

/// Each hash of the request, in its order.
#[derive(Debug, Serialize, ToSchema)]
pub struct Existences {
    pub items: Vec<Existence>,
}

/// Whether the caller's library has a file.
#[derive(Debug, Serialize, ToSchema)]
pub struct Existence {
    pub hash: ContentHash,
    pub state: ExistenceState,
    /// The asset with that content, in the library or the trash; absent when
    /// `missing`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub asset_id: Option<String>,
}

/// Where a file is in the caller's library.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ExistenceState {
    Missing,
    Present,
    InTrash,
}

/// Which of those files the caller's library already has, looking only at
/// the caller's own assets, never the whole server's.
///
/// # Errors
///
/// `400 request.invalid` for a malformed hash or more than 1000, or `500
/// server.internal` when the database fails.
#[utoipa::path(
    post,
    path = "/api/v1/assets/exists",
    request_body = ExistsRequest,
    responses(
        (status = 200, body = Existences),
        (status = 400, body = crate::error::ErrorBody, description = "request.invalid"),
        (status = 401, description = "No valid token"),
        (status = 403, body = crate::error::ErrorBody, description = "request.origin_invalid"),
        (status = 413, body = crate::error::ErrorBody, description = "request.body_too_large"),
    ),
)]
pub async fn exists(
    State(state): State<AppState>,
    auth: Auth,
    Json(ExistsRequest { hashes }): Json<ExistsRequest>,
) -> Result<Json<Existences>, ApiError> {
    if hashes.len() > MAX_HASHES {
        return Err(ApiError::invalid(
            format!("At most {MAX_HASHES} hashes"),
            Some("hashes".to_owned()),
        ));
    }
    let hex: Vec<&str> = hashes.iter().map(|hash| hash.0.as_str()).collect();
    let found = state
        .repository()
        .assets_by_content(auth.user_id, &hex)
        .await
        .map_err(ApiError::internal)?;
    let items = hashes
        .into_iter()
        .map(|hash| {
            let asset = found.get(&hash.0);
            Existence {
                state: match asset.map(|asset| asset.trashed) {
                    None => ExistenceState::Missing,
                    Some(Trashed::No) => ExistenceState::Present,
                    Some(Trashed::Yes) => ExistenceState::InTrash,
                },
                asset_id: asset.map(|asset| asset.id.to_string()),
                hash,
            }
        })
        .collect();
    Ok(Json(Existences { items }))
}

/// The raw bytes of a file, streamed as the request body.
#[derive(Debug, ToSchema)]
#[schema(value_type = String, format = Binary)]
pub struct FileBytes(());

/// Uploads one file, the raw request body, into the caller's library.
#[utoipa::path(
    post,
    path = "/api/v1/assets",
    params(
        ("filename" = String, Query, description = "The file's name, up to 1024 bytes of UTF-8"),
        ("mtime" = i64, Query, description = "The file's modification time, Unix milliseconds"),
        ("tz" = Option<String>, Query, description = "The client's IANA time zone"),
    ),
    request_body(content = FileBytes, content_type = "application/octet-stream"),
    responses(
        (status = 201, body = Asset, description = "Stored"),
        (status = 400, body = crate::error::ErrorBody, description = "request.invalid, asset.empty or asset.filename_too_long"),
        (status = 401, description = "No valid token, or it stopped being valid during the upload"),
        (status = 403, body = crate::error::ErrorBody, description = "request.origin_invalid"),
        (status = 408, body = crate::error::ErrorBody, description = "asset.upload_stalled"),
        (status = 409, body = crate::error::ErrorBody, description = "asset.duplicate or asset.duplicate_in_trash"),
        (status = 411, body = crate::error::ErrorBody, description = "request.length_required"),
        (status = 413, body = crate::error::ErrorBody, description = "asset.too_large or asset.too_many_pixels"),
        (status = 415, body = crate::error::ErrorBody, description = "asset.unsupported_format"),
        (status = 429, body = crate::error::ErrorBody, description = "asset.too_many_uploads"),
        (status = 507, body = crate::error::ErrorBody, description = "server.storage_full"),
    ),
)]
pub async fn upload(State(state): State<AppState>, auth: Auth, request: Request) -> Response {
    match store_upload(&state, auth, request).await {
        Ok(stored) => (StatusCode::CREATED, Json(Asset::from(stored))).into_response(),
        Err(Refused::Unauthorized) => unauthorized(auth.transport, state.public_url()),
        Err(Refused::Error(error)) => error.into_response(),
    }
}

async fn store_upload(state: &AppState, auth: Auth, request: Request) -> Result<Stored, Refused> {
    let mut bench = UploadBench::start();
    let declared_length = declared_length(request.headers())?;
    let params = Params::parse(request.uri().query().unwrap_or_default())?;
    // Nothing is written to `staging/` before every gate passes.
    let reservation = ingest::admit(state, auth.user_id, declared_length).await?;
    let upload = Upload {
        file_name: stored_file_name(&params.file_name),
        mtime_ms: params.mtime_ms,
        tz: params.tz,
        user_id: auth.user_id,
        token_id: auth.token_id,
        priority: match auth.kind {
            TokenKind::Session => Priority::Interactive,
            TokenKind::ApiKey => Priority::Bulk,
        },
    };
    // The 256 KiB body limit is for the extractors; an upload streams the body.
    let received = bench
        .measure_async(
            UploadStage::Receive,
            ingest::receive(state.store(), request.into_body(), declared_length),
        )
        .await?;
    // Its own task: a client that goes away never stops it halfway. It owns
    // the reservation, given back once the insert commits or fails.
    let finalize = {
        let state = state.clone();
        async move {
            let _reservation = reservation;
            ingest::finalize(&state, received, upload, bench).await
        }
    };
    tokio::spawn(REQUEST_ID.scope(request_id(), finalize))
        .await
        .map_err(ApiError::internal)?
}

/// The length the client declared, at least 1.
fn declared_length(headers: &HeaderMap) -> Result<u64, ApiError> {
    let value = headers.get(header::CONTENT_LENGTH).ok_or_else(|| {
        ApiError::new(
            StatusCode::LENGTH_REQUIRED,
            "request.length_required",
            "An upload needs Content-Length",
        )
    })?;
    let length = value
        .to_str()
        .ok()
        .and_then(|text| text.parse().ok())
        .ok_or_else(|| ApiError::invalid("Content-Length is malformed", None))?;
    if length == 0 {
        return Err(ApiError::bad_request("asset.empty", "The file is empty"));
    }
    Ok(length)
}

/// The upload's query parameters, decoded.
#[derive(Debug, PartialEq, Eq)]
struct Params {
    file_name: String,
    mtime_ms: i64,
    tz: Option<String>,
}

impl Params {
    /// Reads them from the query string. Unlike [`crate::extract::Query`],
    /// invalid UTF-8 is refused instead of replaced.
    fn parse(query: &str) -> Result<Self, ApiError> {
        let mut file_name = None;
        let mut mtime = None;
        let mut tz = None;
        for pair in query.split('&') {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            let (name, target) = match name {
                "filename" => ("filename", &mut file_name),
                "mtime" => ("mtime", &mut mtime),
                "tz" => ("tz", &mut tz),
                _ => continue,
            };
            if target.replace(decode(value, name)?).is_some() {
                return Err(invalid(name));
            }
        }
        let file_name = file_name
            .filter(|name| !name.is_empty())
            .ok_or_else(|| invalid("filename"))?;
        if file_name.len() > MAX_FILE_NAME_BYTES {
            return Err(ApiError::bad_request(
                "asset.filename_too_long",
                "The file name is too long",
            )
            .with_field("filename"));
        }
        let mtime_ms = mtime
            .and_then(|mtime| mtime.parse().ok())
            .ok_or_else(|| invalid("mtime"))?;
        Ok(Self {
            file_name,
            mtime_ms,
            tz,
        })
    }
}

/// Decodes a query value once: `+` is a space, as in any query string.
fn decode(value: &str, name: &str) -> Result<String, ApiError> {
    let spaced = value.replace('+', " ");
    percent_decode_str(&spaced)
        .decode_utf8()
        .map(std::borrow::Cow::into_owned)
        .map_err(|_| invalid(name))
}

fn invalid(parameter: &str) -> ApiError {
    ApiError::invalid(
        "A query parameter is malformed or missing",
        Some(parameter.to_owned()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refused(query: &str) -> (&'static str, Option<String>) {
        let error = Params::parse(query).expect_err(query);
        (error.code(), error.field().map(str::to_owned))
    }

    #[test]
    fn parameters_are_decoded_once() {
        assert_eq!(
            Params::parse("filename=a%2Bb%20%C3%B1%2525.jpg&mtime=-5&tz=Europe%2FMadrid&x=1")
                .expect("valid"),
            Params {
                file_name: "a+b ñ%25.jpg".to_owned(),
                mtime_ms: -5,
                tz: Some("Europe/Madrid".to_owned()),
            }
        );
        let bare = Params::parse("mtime=0&filename=a+b.jpg").expect("valid");
        assert_eq!((bare.file_name.as_str(), bare.tz), ("a b.jpg", None));
    }

    #[test]
    fn malformed_or_missing_parameters_are_named() {
        for (query, field) in [
            ("", "filename"),
            ("mtime=1", "filename"),
            ("filename=&mtime=1", "filename"),
            ("filename=%FF.jpg&mtime=1", "filename"),
            ("filename=a&filename=b&mtime=1", "filename"),
            ("filename=a", "mtime"),
            ("filename=a&mtime=", "mtime"),
            ("filename=a&mtime=1.5", "mtime"),
            ("filename=a&mtime=99999999999999999999", "mtime"),
            ("filename=a&mtime=1&tz=%FF", "tz"),
        ] {
            assert_eq!(
                refused(query),
                ("request.invalid", Some(field.to_owned())),
                "query {query:?}"
            );
        }
    }

    #[test]
    fn the_name_limit_applies_to_the_decoded_name() {
        let longest = format!("filename={}&mtime=1", "%C3%B1".repeat(512));
        assert_eq!(
            Params::parse(&longest).expect("1024 bytes").file_name.len(),
            1024
        );
        let longer = format!("filename={}a&mtime=1", "%C3%B1".repeat(512));
        assert_eq!(
            refused(&longer),
            ("asset.filename_too_long", Some("filename".to_owned()))
        );
    }
}
