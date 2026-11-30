//! Access control (design/sharing.md): the only place that decides who may see
//! an asset. An asset is seen by its owner; to anyone else it does not exist.

use axum::response::{IntoResponse, Response};

use common::id::Id;

use crate::{
    accounts::auth::Auth,
    error::{ApiError, not_found},
    repository::Repository,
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
    if owner == Some(auth.user_id) {
        Ok(ReadableAsset(asset_id))
    } else {
        Err(Refused::NotFound)
    }
}
