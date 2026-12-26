//! Access control (design/sharing.md): the only place that decides who may see
//! or change an asset or an album. Each is seen and changed by its owner; to
//! anyone else it does not exist.

use std::collections::BTreeSet;

use axum::response::{IntoResponse, Response};

use common::id::Id;

use crate::{
    accounts::auth::Auth,
    error::{ApiError, not_found},
    names::Name,
    repository::{
        Album, BulkAction, BulkOutcome, BulkTarget, EntriesChange, EntriesOutcome, PurgedAsset,
        Renamed, Repository,
    },
};

/// An asset the caller may see. Only [`readable_asset`] makes one, and reading
/// one asset from the repository takes it, so no route can skip the check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadableAsset(Id);

impl ReadableAsset {
    /// The asset's id.
    #[must_use]
    pub const fn id(self) -> Id {
        self.0
    }
}

/// An album the caller may see. Only [`album_view`] makes one, and the album
/// view of the timeline takes it, so no route can skip the check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadableAlbum {
    id: Id,
    owner: Id,
}

impl ReadableAlbum {
    /// The album's id.
    #[must_use]
    pub const fn id(self) -> Id {
        self.id
    }

    /// Whose assets it holds.
    #[must_use]
    pub const fn owner(self) -> Id {
        self.owner
    }
}

/// Why the caller gets nothing of an asset or an album.
#[derive(Debug)]
pub enum Refused {
    /// There is no such asset or album, or the caller may not know there is.
    NotFound,
    /// The caller's token stopped being valid since the request was
    /// authenticated; holds the `401` to answer.
    Unauthorized(Box<Response>),
    Error(ApiError),
}

impl From<ApiError> for Refused {
    fn from(error: ApiError) -> Self {
        Self::Error(error)
    }
}

impl IntoResponse for Refused {
    fn into_response(self) -> Response {
        match self {
            Self::NotFound => not_found(),
            Self::Unauthorized(response) => *response,
            Self::Error(error) => error.into_response(),
        }
    }
}

/// The asset, if the caller may see it.
///
/// # Errors
///
/// [`Refused::NotFound`] when it does not exist or is someone else's, or
/// `500 server.internal` when the database fails.
pub async fn readable_asset(
    repository: &Repository,
    auth: Auth,
    asset_id: Id,
) -> Result<ReadableAsset, Refused> {
    let owner = repository
        .asset_owner(asset_id)
        .await
        .map_err(ApiError::internal)?;
    owner
        .filter(|owner| may_read(auth, *owner))
        .map(|_| ReadableAsset(asset_id))
        .ok_or(Refused::NotFound)
}

/// The assets of `asset_ids` the caller may see; the others are left out.
///
/// # Errors
///
/// `500 server.internal` when the database fails.
pub async fn readable_assets(
    repository: &Repository,
    auth: Auth,
    asset_ids: &BTreeSet<Id>,
) -> Result<Vec<ReadableAsset>, ApiError> {
    let assets = repository
        .asset_owners(asset_ids)
        .await
        .map_err(ApiError::internal)?;
    Ok(assets
        .into_iter()
        .filter(|asset| may_read(auth, asset.user_id))
        .map(|asset| ReadableAsset(asset.id))
        .collect())
}

/// Applies a bulk action to `asset_ids`, all or nothing, once the caller may
/// change every one of them. Returns the assets it changed, as they were
/// before.
///
/// # Errors
///
/// [`Refused::NotFound`] when an asset does not exist, is someone else's or
/// does not allow the action, or `500 server.internal` when the database
/// fails.
pub async fn bulk_change(
    repository: &Repository,
    auth: Auth,
    asset_ids: &BTreeSet<Id>,
    action: BulkAction,
    now: i64,
) -> Result<Vec<BulkTarget>, Refused> {
    let outcome = repository
        .bulk_change(asset_ids, action, now, |target| {
            may_change(auth, target.user_id)
        })
        .await
        .map_err(ApiError::internal)?;
    match outcome {
        BulkOutcome::Changed(changed) => Ok(changed),
        BulkOutcome::Refused => Err(Refused::NotFound),
    }
}

/// Marks every asset of the caller's trash for purge: a user's trash holds
/// only their own assets.
///
/// # Errors
///
/// `500 server.internal` when the database fails.
pub async fn empty_trash(
    repository: &Repository,
    auth: Auth,
) -> Result<Vec<PurgedAsset>, ApiError> {
    repository
        .mark_trash_for_purge(auth.user_id)
        .await
        .map_err(ApiError::internal)
}

/// The albums the caller may see: their own (albums shared with them arrive
/// in 1.0).
///
/// # Errors
///
/// `500 server.internal` when the database fails.
pub async fn albums(repository: &Repository, auth: Auth) -> Result<Vec<Album>, ApiError> {
    repository
        .albums_of(auth.user_id)
        .await
        .map_err(ApiError::internal)
}

/// The album, if the caller may see it.
///
/// # Errors
///
/// [`Refused::NotFound`] when it does not exist or is someone else's, or
/// `500 server.internal` when the database fails.
pub async fn readable_album(
    repository: &Repository,
    auth: Auth,
    album_id: Id,
) -> Result<Album, Refused> {
    repository
        .album_of(auth.user_id, album_id)
        .await
        .map_err(ApiError::internal)?
        .ok_or(Refused::NotFound)
}

/// The album, if the caller may see it, without reading its numbers: for its
/// assets, page by page.
///
/// # Errors
///
/// [`Refused::NotFound`] when it does not exist or is someone else's, or
/// `500 server.internal` when the database fails.
pub async fn album_view(
    repository: &Repository,
    auth: Auth,
    album_id: Id,
) -> Result<ReadableAlbum, Refused> {
    let owner = repository
        .album_owner(album_id)
        .await
        .map_err(ApiError::internal)?;
    owner
        .filter(|owner| may_read(auth, *owner))
        .map(|owner| ReadableAlbum {
            id: album_id,
            owner,
        })
        .ok_or(Refused::NotFound)
}

/// Renames the album, if the caller owns it. `None` when it does not exist
/// or is someone else's.
///
/// # Errors
///
/// `500 server.internal` when the database fails.
pub async fn rename_album(
    repository: &Repository,
    auth: Auth,
    album_id: Id,
    name: &Name,
    now: i64,
) -> Result<Option<Renamed>, ApiError> {
    repository
        .rename_album(auth.user_id, album_id, &name.display, &name.key, now)
        .await
        .map_err(ApiError::internal)
}

/// Deletes the album, if the caller owns it; its assets stay.
///
/// # Errors
///
/// [`Refused::NotFound`] when it does not exist or is someone else's, or
/// `500 server.internal` when the database fails.
pub async fn delete_album(
    repository: &Repository,
    auth: Auth,
    album_id: Id,
) -> Result<(), Refused> {
    let deleted = repository
        .delete_album(auth.user_id, album_id)
        .await
        .map_err(ApiError::internal)?;
    if deleted {
        Ok(())
    } else {
        Err(Refused::NotFound)
    }
}

/// Adds assets to an album or removes them, all or nothing: only the album's
/// owner changes it, and it holds only their own assets, which `album_add`
/// and `album_remove` change like favorite and archive.
///
/// # Errors
///
/// `500 server.internal` when the database fails.
pub async fn change_album_entries(
    repository: &Repository,
    auth: Auth,
    change: EntriesChange<'_>,
    max_entries: u32,
) -> Result<EntriesOutcome, ApiError> {
    repository
        .change_album_entries(
            change,
            max_entries,
            |owner| owner == auth.user_id,
            |owner| may_change(auth, owner),
        )
        .await
        .map_err(ApiError::internal)
}

/// Whether the caller may change an asset of `owner`: favorite, archive,
/// trash, restore or purge it.
fn may_change(auth: Auth, owner: Id) -> bool {
    owner == auth.user_id
}

/// The access rule, for an asset or an album of `owner`.
fn may_read(auth: Auth, owner: Id) -> bool {
    owner == auth.user_id
}
