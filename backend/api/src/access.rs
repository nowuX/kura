//! Access control (design/sharing.md): the only place that decides who may see
//! or change an asset. An asset is seen and changed by its owner; to anyone
//! else it does not exist.

use std::collections::BTreeSet;

use axum::response::{IntoResponse, Response};

use common::id::Id;

use crate::{
    accounts::auth::Auth,
    error::{ApiError, not_found},
    repository::{BulkAction, BulkOutcome, BulkTarget, PurgedAsset, Repository},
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

/// Why the caller gets nothing of an asset.
#[derive(Debug)]
pub enum Refused {
    /// There is no such asset, or the caller may not know there is.
    NotFound,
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

/// Whether the caller may change an asset of `owner`: favorite, archive,
/// trash, restore or purge it.
fn may_change(auth: Auth, owner: Id) -> bool {
    owner == auth.user_id
}

/// The access rule, for an asset of `owner`.
fn may_read(auth: Auth, owner: Id) -> bool {
    owner == auth.user_id
}
