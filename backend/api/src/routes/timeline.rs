//! The grid views (design/api.md#timeline): the months with assets, and each
//! month's assets page by page, for the caller's views and for an album.

use axum::extract::State;
use common::{api::Asset, id::Id};
use jiff::civil::DateTime;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::assets::utc_instant;
use crate::{
    access::{self, Refused},
    accounts::auth::Auth,
    app::AppState,
    error::ApiError,
    extract::{Json, Path, Query},
    repository::{Month, MonthCount, Position, SortValue, View, ViewItem},
};

/// Most assets per page (design/api.md).
const PAGE_SIZE: u32 = 1000;

/// A grid view other than the timeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ViewName {
    Favorites,
    Archive,
    Recent,
    Trash,
}

impl From<Option<ViewName>> for View {
    fn from(name: Option<ViewName>) -> Self {
        match name {
            None => Self::Timeline,
            Some(ViewName::Favorites) => Self::Favorites,
            Some(ViewName::Archive) => Self::Archive,
            Some(ViewName::Recent) => Self::Recent,
            Some(ViewName::Trash) => Self::Trash,
        }
    }
}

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
    pub items: Vec<BucketItem>,
    /// Asks for the next page; null on the last one.
    #[schema(required)]
    pub next_cursor: Option<String>,
}

/// An asset in a grid view.
#[derive(Debug, Serialize, ToSchema)]
pub struct BucketItem {
    #[serde(flatten)]
    pub asset: Asset,
    pub favorite: bool,
    pub archived: bool,
    /// When it was uploaded, RFC 3339 in UTC; only in Recently added.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub uploaded_at: Option<String>,
    /// When it was trashed, RFC 3339 in UTC; only in the trash.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub trashed_at: Option<String>,
}

impl BucketItem {
    fn new(view: View, item: ViewItem) -> Result<Self, ApiError> {
        let uploaded_at = match view {
            View::Recent => Some(utc_instant(item.uploaded_at)?),
            View::Timeline | View::Favorites | View::Archive | View::Trash | View::Album(_) => None,
        };
        let trashed_at = match view {
            View::Trash => {
                Some(utc_instant(item.trashed_at.ok_or_else(|| {
                    ApiError::internal("a trash item without trashed_at")
                })?)?)
            }
            View::Timeline | View::Favorites | View::Archive | View::Recent | View::Album(_) => {
                None
            }
        };
        Ok(Self {
            asset: Asset::from(item.item),
            favorite: item.favorite,
            archived: item.archived,
            uploaded_at,
            trashed_at,
        })
    }
}

/// The query of the months.
#[derive(Debug, Deserialize)]
pub struct BucketsParams {
    view: Option<ViewName>,
    album: Option<Id>,
}

/// The query of a month.
#[derive(Debug, Deserialize)]
pub struct PageParams {
    view: Option<ViewName>,
    album: Option<Id>,
    cursor: Option<String>,
}

/// What a query asks for: one of the caller's views, or an album.
#[derive(Debug, Clone, Copy)]
enum Filter {
    View(Option<ViewName>),
    Album(Id),
}

impl Filter {
    /// # Errors
    ///
    /// `400 request.invalid` naming `album` when both are given.
    fn new(view: Option<ViewName>, album: Option<Id>) -> Result<Self, ApiError> {
        match (view, album) {
            (view, None) => Ok(Self::View(view)),
            (None, Some(album)) => Ok(Self::Album(album)),
            (Some(_), Some(_)) => Err(ApiError::invalid(
                "An album cannot be combined with a view",
                Some("album".to_owned()),
            )),
        }
    }

    /// What its pages sort by.
    const fn sort(self) -> Sort {
        match self {
            Self::View(None | Some(ViewName::Favorites | ViewName::Archive)) | Self::Album(_) => {
                Sort::CaptureDate
            }
            Self::View(Some(ViewName::Recent | ViewName::Trash)) => Sort::Instant,
        }
    }

    /// The view, once the caller may see the album.
    ///
    /// # Errors
    ///
    /// [`Refused::NotFound`] for an album the caller cannot see, or
    /// `500 server.internal`.
    async fn view(self, state: &AppState, auth: Auth) -> Result<View, Refused> {
        match self {
            Self::View(view) => Ok(View::from(view)),
            Self::Album(album) => Ok(View::Album(
                access::album_view(state.repository(), auth, album).await?,
            )),
        }
    }
}

/// Every month of the view or album with its asset count.
///
/// # Errors
///
/// `400 request.invalid` for an unknown view, a malformed album id, or both
/// an album and a view; `404` for an album the caller cannot see; or
/// `500 server.internal` when the database fails.
#[utoipa::path(
    get,
    path = "/api/v1/timeline/buckets",
    params(
        ("view" = Option<ViewName>, Query, description = "The view; the timeline without it"),
        ("album" = Option<String>, Query, description = "An album's id: its assets, archived or not, not trashed; not with `view`"),
    ),
    responses(
        (status = 200, body = Buckets),
        (status = 400, body = crate::error::ErrorBody, description = "request.invalid"),
        (status = 401, description = "No valid token"),
        (status = 404, description = "No such album, or not the caller's to see"),
    ),
)]
pub async fn buckets(
    State(state): State<AppState>,
    auth: Auth,
    Query(params): Query<BucketsParams>,
) -> Result<Json<Buckets>, Refused> {
    let view = Filter::new(params.view, params.album)?
        .view(&state, auth)
        .await?;
    let months = state
        .repository()
        .view_months(auth.user_id, view)
        .await
        .map_err(ApiError::internal)?;
    Ok(Json(Buckets {
        items: months.into_iter().map(Bucket::from).collect(),
    }))
}

/// One month of the view or album, at most 1000 assets per page.
///
/// # Errors
///
/// `400 request.invalid` for a malformed month or cursor, an unknown view, a
/// malformed album id, or both an album and a view; `404` for an album the
/// caller cannot see; or `500 server.internal` when the database fails.
#[utoipa::path(
    get,
    path = "/api/v1/timeline/buckets/{month}",
    params(
        ("month" = String, Path, description = "`YYYY-MM`"),
        ("view" = Option<ViewName>, Query, description = "The view; the timeline without it"),
        ("album" = Option<String>, Query, description = "An album's id: its assets, archived or not, not trashed; not with `view`"),
        ("cursor" = Option<String>, Query, description = "The previous page's next_cursor"),
    ),
    responses(
        (status = 200, body = BucketPage),
        (status = 400, body = crate::error::ErrorBody, description = "request.invalid"),
        (status = 401, description = "No valid token"),
        (status = 404, description = "No such album, or not the caller's to see"),
    ),
)]
pub async fn bucket(
    State(state): State<AppState>,
    auth: Auth,
    Path(month): Path<String>,
    Query(params): Query<PageParams>,
) -> Result<Json<BucketPage>, Refused> {
    let filter = Filter::new(params.view, params.album)?;
    let month = Month::parse(&month)
        .ok_or_else(|| ApiError::invalid("The month is malformed", Some("month".to_owned())))?;
    let after = params
        .cursor
        .map(|cursor| {
            read_cursor(filter.sort(), &cursor, &month).ok_or_else(|| {
                ApiError::invalid("The cursor is malformed", Some("cursor".to_owned()))
            })
        })
        .transpose()?;
    // The shape of the request first, then whether the album may be seen.
    let view = filter.view(&state, auth).await?;
    // One more than a page, to know whether there is a next one.
    let mut items = state
        .repository()
        .view_page(auth.user_id, view, &month, after.as_ref(), PAGE_SIZE + 1)
        .await
        .map_err(ApiError::internal)?;
    let page_size = usize::try_from(PAGE_SIZE).map_err(ApiError::internal)?;
    let has_more = items.len() > page_size;
    items.truncate(page_size);
    let next_cursor = items
        .last()
        .filter(|_| has_more)
        .map(|last| {
            view.position(last)
                .map(|position| write_cursor(&position))
                .ok_or_else(|| ApiError::internal("a trash item without trashed_at"))
        })
        .transpose()?;
    Ok(Json(BucketPage {
        items: items
            .into_iter()
            .map(|item| BucketItem::new(view, item))
            .collect::<Result<_, _>>()?,
        next_cursor,
    }))
}

/// `<sort value>_<id>`.
fn write_cursor(position: &Position) -> String {
    match &position.sort {
        SortValue::CapturedAt(captured_at) => format!("{captured_at}_{}", position.id),
        SortValue::Millis(millis) => format!("{millis}_{}", position.id),
    }
}

/// What a view's pages sort by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sort {
    CaptureDate,
    /// When it was uploaded or trashed.
    Instant,
}

/// The position a cursor of that sort and month names: `<captured_at>_<id>`
/// by capture date, `<Unix milliseconds>_<id>` by upload or trash time.
fn read_cursor(sort_by: Sort, cursor: &str, month: &Month) -> Option<Position> {
    let (sort, id) = cursor.split_once('_')?;
    let id: Id = id.parse().ok()?;
    let sort = match sort_by {
        Sort::CaptureDate => {
            let date: DateTime = sort.parse().ok()?;
            // Dates compare as text, so only the form they are stored in will do.
            let as_stored = format!("{date:.3}") == sort && sort.starts_with(month.as_str());
            as_stored.then(|| SortValue::CapturedAt(sort.to_owned()))?
        }
        Sort::Instant => {
            let millis: i64 = sort.parse().ok()?;
            let (start, end) = month.utc_millis();
            let canonical = millis.to_string() == sort && (start..end).contains(&millis);
            canonical.then_some(SortValue::Millis(millis))?
        }
    };
    Some(Position { sort, id })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_view_and_album_sorts_its_pages_by_its_own_value() {
        let by_capture = [
            Filter::View(None),
            Filter::View(Some(ViewName::Favorites)),
            Filter::View(Some(ViewName::Archive)),
            Filter::Album(Id::generate()),
        ];
        for filter in by_capture {
            assert_eq!(filter.sort(), Sort::CaptureDate, "{filter:?}");
        }
        for name in [ViewName::Recent, ViewName::Trash] {
            assert_eq!(Filter::View(Some(name)).sort(), Sort::Instant, "{name:?}");
        }
    }

    #[test]
    fn cursors_are_positions_of_their_view_and_month() {
        let month = Month::parse("2024-06").expect("month");
        let id = Id::generate();
        let captured = Position {
            sort: SortValue::CapturedAt("2024-06-15T10:30:05.250".to_owned()),
            id,
        };
        // 2024-06-15T10:30:05.250Z.
        let uploaded = Position {
            sort: SortValue::Millis(1_718_447_405_250),
            id,
        };
        assert_eq!(
            read_cursor(Sort::CaptureDate, &write_cursor(&captured), &month),
            Some(captured.clone())
        );
        assert_eq!(
            read_cursor(Sort::Instant, &write_cursor(&uploaded), &month),
            Some(uploaded.clone())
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
            format!("1718447405250_{id}"),
        ] {
            assert_eq!(
                read_cursor(Sort::CaptureDate, &cursor, &month),
                None,
                "cursor {cursor:?}"
            );
        }
        for cursor in [
            format!("2024-06-15T10:30:05.250_{id}"),
            format!("01718447405250_{id}"),
            format!("+1718447405250_{id}"),
            // 2024-07-01T00:00:00Z, and the last millisecond of May.
            format!("1719792000000_{id}"),
            format!("1717199999999_{id}"),
            "1718447405250_x".to_owned(),
        ] {
            assert_eq!(
                read_cursor(Sort::Instant, &cursor, &month),
                None,
                "cursor {cursor:?}"
            );
        }
        assert!(read_cursor(Sort::Instant, &format!("1717200000000_{id}"), &month).is_some());
    }
}
