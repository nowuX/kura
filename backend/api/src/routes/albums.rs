//! Albums (design/api.md#albums): the list, an album's header, creating,
//! renaming and deleting. Adding and removing assets go through the bulk
//! actions.

use axum::{extract::State, http::StatusCode};
use common::id::Id;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::assets::utc_instant;
use crate::{
    access,
    accounts::auth::{Auth, now_ms},
    albums::ALBUMS_PER_USER,
    app::AppState,
    error::ApiError,
    events::Change,
    extract::{Json, Path},
    ingest,
    names::{self, Name},
    repository::{Album, AlbumError, NewAlbum, Renamed},
};

/// The caller's albums.
#[derive(Debug, Serialize, ToSchema)]
pub struct AlbumList {
    /// Last changed first.
    pub items: Vec<AlbumItem>,
}

/// An album as the list shows it. Its numbers count only assets that are not
/// in the trash.
#[derive(Debug, Serialize, ToSchema)]
pub struct AlbumItem {
    pub id: String,
    pub name: String,
    pub owner: AlbumOwner,
    pub item_count: u32,
    /// The oldest local capture date-time, `YYYY-MM-DDTHH:MM:SS.sss`; absent
    /// when the album shows no asset.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub first_captured_at: Option<String>,
    /// The newest local capture date-time; absent like `first_captured_at`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub last_captured_at: Option<String>,
    /// The newest asset that has a thumbnail; absent when none has one yet.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub cover: Option<AlbumCover>,
    /// The last change (assets added or removed, renamed), RFC 3339 in UTC.
    pub changed_at: String,
    /// Whether the caller owns it.
    pub owned: bool,
}

/// An album page's header.
#[derive(Debug, Serialize, ToSchema)]
pub struct AlbumHeader {
    pub id: String,
    pub name: String,
    pub owner: AlbumOwner,
    pub item_count: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub first_captured_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub last_captured_at: Option<String>,
    pub owned: bool,
}

/// Who owns an album.
#[derive(Debug, Serialize, ToSchema)]
pub struct AlbumOwner {
    pub id: String,
    pub name: String,
}

/// An album's cover: an asset and its thumbnail's `v`.
#[derive(Debug, Serialize, ToSchema)]
pub struct AlbumCover {
    pub asset_id: String,
    pub v: String,
}

/// A name for an album.
#[derive(Debug, Deserialize, ToSchema)]
pub struct AlbumName {
    /// Up to 200 characters, unique among the owner's albums ignoring case.
    pub name: String,
}

impl AlbumItem {
    fn new(mut album: Album, auth: Auth) -> Result<Self, ApiError> {
        let changed_at = utc_instant(album.changed_at)?;
        let cover = album.cover.take().map(|cover| AlbumCover {
            asset_id: cover.asset_id.to_string(),
            v: cover.thumb_v,
        });
        let header = AlbumHeader::new(album, auth);
        Ok(Self {
            id: header.id,
            name: header.name,
            owner: header.owner,
            item_count: header.item_count,
            first_captured_at: header.first_captured_at,
            last_captured_at: header.last_captured_at,
            cover,
            changed_at,
            owned: header.owned,
        })
    }
}

impl AlbumHeader {
    fn new(album: Album, auth: Auth) -> Self {
        let (first_captured_at, last_captured_at) = album.captured.unzip();
        Self {
            id: album.id.to_string(),
            name: album.name,
            owned: album.owner_id == auth.user_id,
            owner: AlbumOwner {
                id: album.owner_id.to_string(),
                name: album.owner_name,
            },
            item_count: album.item_count,
            first_captured_at,
            last_captured_at,
        }
    }
}

fn name_taken() -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        "album.name_taken",
        "You already have an album with that name",
    )
    .with_field("name")
}

/// The caller's albums, last changed first.
///
/// # Errors
///
/// `500 server.internal` when the database fails.
#[utoipa::path(
    get,
    path = "/api/v1/albums",
    operation_id = "list_albums",
    responses(
        (status = 200, body = AlbumList),
        (status = 401, description = "No valid token"),
    ),
)]
pub async fn list(State(state): State<AppState>, auth: Auth) -> Result<Json<AlbumList>, ApiError> {
    let albums = access::albums(state.repository(), auth).await?;
    let items = albums
        .into_iter()
        .map(|album| AlbumItem::new(album, auth))
        .collect::<Result<_, _>>()?;
    Ok(Json(AlbumList { items }))
}

/// Creates an empty album.
///
/// # Errors
///
/// `400 album.name_invalid` or `album.name_too_long`, `409 album.name_taken`,
/// `409 album.limit_reached` past 1000 albums, `507 server.storage_full`
/// below the free-space reserve, or `500 server.internal`.
#[utoipa::path(
    post,
    path = "/api/v1/albums",
    operation_id = "create_album",
    request_body = AlbumName,
    responses(
        (status = 201, body = AlbumItem),
        (status = 400, body = crate::error::ErrorBody, description = "album.name_invalid, album.name_too_long, request.invalid"),
        (status = 401, description = "No valid token"),
        (status = 403, body = crate::error::ErrorBody, description = "request.origin_invalid"),
        (status = 409, body = crate::error::ErrorBody, description = "album.name_taken, album.limit_reached"),
        (status = 413, body = crate::error::ErrorBody, description = "request.body_too_large"),
        (status = 507, body = crate::error::ErrorBody, description = "server.storage_full"),
    ),
)]
pub async fn create(
    State(state): State<AppState>,
    auth: Auth,
    Json(AlbumName { name }): Json<AlbumName>,
) -> Result<(StatusCode, Json<AlbumItem>), ApiError> {
    let name = Name::parse(&name, &names::ALBUM, "name")?;
    ingest::above_reserve(&state).await?;
    let id = Id::generate();
    let album = NewAlbum {
        id,
        user_id: auth.user_id,
        name: &name.display,
        name_key: &name.key,
        now: now_ms(),
    };
    let album = match state
        .repository()
        .create_album(album, ALBUMS_PER_USER)
        .await
    {
        Ok(album) => album,
        Err(AlbumError::NameTaken) => return Err(name_taken()),
        Err(AlbumError::LimitReached) => {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "album.limit_reached",
                format!("At most {ALBUMS_PER_USER} albums"),
            ));
        }
        Err(AlbumError::Database(error)) => return Err(ApiError::internal(error)),
    };
    state.events().publish(auth.user_id, &Change::Album(id));
    Ok((StatusCode::CREATED, Json(AlbumItem::new(album, auth)?)))
}

/// An album page's header. Its assets come from the timeline endpoints with
/// `?album=<id>`.
///
/// # Errors
///
/// `404` when the caller may not see it, or `500 server.internal`.
#[utoipa::path(
    get,
    path = "/api/v1/albums/{id}",
    operation_id = "album_header",
    params(("id" = String, Path, description = "The album's id")),
    responses(
        (status = 200, body = AlbumHeader),
        (status = 401, description = "No valid token"),
        (status = 404, description = "No such album, or not the caller's to see"),
    ),
)]
pub async fn header(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<Id>,
) -> Result<Json<AlbumHeader>, access::Refused> {
    let album = access::readable_album(state.repository(), auth, id).await?;
    Ok(Json(AlbumHeader::new(album, auth)))
}

/// Renames an album. A variant of its own name (case, normalization) is
/// allowed; the same name changes nothing.
///
/// # Errors
///
/// `400 album.name_invalid` or `album.name_too_long`, `404` when the caller
/// does not own it, `409 album.name_taken`, or `500 server.internal`.
#[utoipa::path(
    patch,
    path = "/api/v1/albums/{id}",
    operation_id = "rename_album",
    params(("id" = String, Path, description = "The album's id")),
    request_body = AlbumName,
    responses(
        (status = 204, description = "Renamed, or it already had that name"),
        (status = 400, body = crate::error::ErrorBody, description = "album.name_invalid, album.name_too_long, request.invalid"),
        (status = 401, description = "No valid token"),
        (status = 403, body = crate::error::ErrorBody, description = "request.origin_invalid"),
        (status = 404, description = "No such album, or not the caller's"),
        (status = 409, body = crate::error::ErrorBody, description = "album.name_taken"),
        (status = 413, body = crate::error::ErrorBody, description = "request.body_too_large"),
    ),
)]
pub async fn rename(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<Id>,
    Json(AlbumName { name }): Json<AlbumName>,
) -> Result<StatusCode, access::Refused> {
    let name = Name::parse(&name, &names::ALBUM, "name")?;
    match access::rename_album(state.repository(), auth, id, &name, now_ms()).await? {
        Some(Renamed::Changed) => {
            state.events().publish(auth.user_id, &Change::Album(id));
            Ok(StatusCode::NO_CONTENT)
        }
        Some(Renamed::Unchanged) => Ok(StatusCode::NO_CONTENT),
        Some(Renamed::NameTaken) => Err(name_taken().into()),
        None => Err(access::Refused::NotFound),
    }
}

/// Deletes an album; its assets stay.
///
/// # Errors
///
/// `404` when the caller does not own it, or `500 server.internal`.
#[utoipa::path(
    delete,
    path = "/api/v1/albums/{id}",
    operation_id = "delete_album",
    params(("id" = String, Path, description = "The album's id")),
    responses(
        (status = 204, description = "Deleted"),
        (status = 401, description = "No valid token"),
        (status = 403, body = crate::error::ErrorBody, description = "request.origin_invalid"),
        (status = 404, description = "No such album, or not the caller's"),
    ),
)]
pub async fn delete(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<Id>,
) -> Result<StatusCode, access::Refused> {
    access::delete_album(state.repository(), auth, id).await?;
    state.events().publish(auth.user_id, &Change::Album(id));
    Ok(StatusCode::NO_CONTENT)
}
