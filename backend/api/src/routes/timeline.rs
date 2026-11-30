//! The timeline (design/api.md): the months with assets, and each month's
//! assets page by page.

use axum::extract::State;
use common::id::Id;
use jiff::civil::DateTime;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::assets::Asset;
use crate::{
    accounts::auth::Auth,
    app::AppState,
    error::ApiError,
    extract::{Json, Path, Query},
    repository::{Month, MonthCount, Position},
};

/// Most assets per page (design/api.md).
const PAGE_SIZE: u32 = 1000;

/// Every month with assets, newest first.
#[derive(Debug, Serialize, ToSchema)]
pub struct Buckets {
    pub items: Vec<Bucket>,
}

/// A month with assets.
#[derive(Debug, Serialize, ToSchema)]
pub struct Bucket {
    /// `YYYY-MM`.
    pub month: String,
    pub count: u32,
}

impl From<MonthCount> for Bucket {
    fn from(MonthCount { month, count }: MonthCount) -> Self {
        Self { month, count }
    }
}

/// A page of a month's assets, newest first.
#[derive(Debug, Serialize, ToSchema)]
pub struct BucketPage {
    pub items: Vec<Asset>,
    /// Asks for the next page; null on the last one.
    #[schema(required)]
    pub next_cursor: Option<String>,
}

/// The query of a bucket.
#[derive(Debug, Deserialize)]
pub struct PageParams {
    cursor: Option<String>,
}

/// Every month with its asset count.
///
/// # Errors
///
/// `500 server.internal` when the database fails.
#[utoipa::path(
    get,
    path = "/api/v1/timeline/buckets",
    responses((status = 200, body = Buckets), (status = 401, description = "No valid token")),
)]
pub async fn buckets(State(state): State<AppState>, auth: Auth) -> Result<Json<Buckets>, ApiError> {
    let months = state
        .repository()
        .timeline_months(auth.user_id)
        .await
        .map_err(ApiError::internal)?;
    Ok(Json(Buckets {
        items: months.into_iter().map(Bucket::from).collect(),
    }))
}

/// One month's assets, at most 1000 per page.
///
/// # Errors
///
/// `400 request.invalid` for a malformed month or cursor, or
/// `500 server.internal` when the database fails.
#[utoipa::path(
    get,
    path = "/api/v1/timeline/buckets/{month}",
    params(
        ("month" = String, Path, description = "`YYYY-MM`"),
        ("cursor" = Option<String>, Query, description = "The previous page's next_cursor"),
    ),
    responses(
        (status = 200, body = BucketPage),
        (status = 400, body = crate::error::ErrorBody, description = "request.invalid"),
        (status = 401, description = "No valid token"),
    ),
)]
pub async fn bucket(
    State(state): State<AppState>,
    auth: Auth,
    Path(month): Path<String>,
    Query(params): Query<PageParams>,
) -> Result<Json<BucketPage>, ApiError> {
    let month = Month::parse(&month)
        .ok_or_else(|| ApiError::invalid("The month is malformed", Some("month".to_owned())))?;
    let after = params
        .cursor
        .map(|cursor| {
            read_cursor(&cursor, &month).ok_or_else(|| {
                ApiError::invalid("The cursor is malformed", Some("cursor".to_owned()))
            })
        })
        .transpose()?;
    // One more than a page, to know whether there is a next one.
    let mut items = state
        .repository()
        .timeline_page(auth.user_id, &month, after.as_ref(), PAGE_SIZE + 1)
        .await
        .map_err(ApiError::internal)?;
    let page_size = usize::try_from(PAGE_SIZE).map_err(ApiError::internal)?;
    let has_more = items.len() > page_size;
    items.truncate(page_size);
    let next_cursor = items
        .last()
        .filter(|_| has_more)
        .map(|last| format!("{}_{}", last.captured_at, last.id));
    Ok(Json(BucketPage {
        items: items.into_iter().map(Asset::from).collect(),
        next_cursor,
    }))
}

/// The position a cursor of that month names, `<captured_at>_<id>`.
fn read_cursor(cursor: &str, month: &Month) -> Option<Position> {
    let (captured_at, id) = cursor.split_once('_')?;
    let id: Id = id.parse().ok()?;
    let date: DateTime = captured_at.parse().ok()?;
    // Dates compare as text, so only the form they are stored in will do.
    let as_stored = format!("{date:.3}") == captured_at && captured_at.starts_with(month.as_str());
    as_stored.then(|| Position {
        captured_at: captured_at.to_owned(),
        id,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursors_are_positions_of_their_month() {
        let month = Month::parse("2024-06").expect("month");
        let id = Id::generate();
        let position = Position {
            captured_at: "2024-06-15T10:30:05.250".to_owned(),
            id,
        };
        assert_eq!(
            read_cursor(&format!("2024-06-15T10:30:05.250_{id}"), &month),
            Some(position)
        );
        for cursor in [
            String::new(),
            "_".to_owned(),
            "2024-06-15T10:30:05.250".to_owned(),
            "2024-06-15T10:30:05.250_x".to_owned(),
            format!("2024-06-15T10:30:05.25_{id}"),
            format!("2024-06-15 10:30:05.250_{id}"),
            format!("2024-06-31T10:30:05.250_{id}"),
            format!("2024-07-15T10:30:05.250_{id}"),
            format!("2024-06-15T10:30:05.250_{id}_"),
        ] {
            assert_eq!(read_cursor(&cursor, &month), None, "cursor {cursor:?}");
        }
    }
}
