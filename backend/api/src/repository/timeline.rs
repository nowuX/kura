//! The grid views: a user's assets by month, page by page (design/api.md#timeline).

use std::fmt;

use common::{
    id::Id,
    metadata::{Dimensions, Format},
};
use jiff::civil::Date;

use super::{
    Repository,
    assets::{AssetState, format_from},
    id_from,
};
use crate::{access::ReadableAlbum, jobs::Stage};

/// A calendar month, `YYYY-MM`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Month(String);

impl Month {
    /// Reads exactly `YYYY-MM`.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let (year, month) = text.split_once('-')?;
        let digits = |text: &str, length| {
            text.len() == length && text.bytes().all(|byte| byte.is_ascii_digit())
        };
        let valid = digits(year, 4)
            && digits(month, 2)
            && month
                .parse()
                .is_ok_and(|month: u8| (1..=12).contains(&month));
        valid.then(|| Self(text.to_owned()))
    }

    /// The month as stored dates start.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The month in UTC, Unix milliseconds: from its first instant, up to the
    /// next month's.
    ///
    /// # Panics
    ///
    /// Never: every `YYYY-MM` is a date jiff holds.
    #[must_use]
    pub fn utc_millis(&self) -> (i64, i64) {
        /// A UTC day has no leap seconds.
        const DAY_MILLIS: i64 = 86_400_000;
        const EPOCH: Date = Date::constant(1970, 1, 1);
        let first: Date = format!("{}-01", self.0)
            .parse()
            .expect("a month's first day is a date");
        // Civil days, not timestamps: jiff's instants stop short of the
        // end of 9999-12 in UTC.
        let millis = |date: Date| {
            i64::try_from(date.duration_since(EPOCH).as_millis())
                .expect("10,000 years of milliseconds fit in an i64")
        };
        (millis(first), millis(first.last_of_month()) + DAY_MILLIS)
    }
}

impl fmt::Display for Month {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A grid view of the user's assets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    /// Not archived or trashed, by capture date.
    Timeline,
    /// Favorites not archived or trashed, by capture date.
    Favorites,
    /// Archived, not trashed, by capture date.
    Archive,
    /// Not archived or trashed, by upload time.
    Recent,
    /// Trashed, by when.
    Trash,
    /// An album's assets, archived or not, not trashed, by capture date.
    Album(ReadableAlbum),
}

impl View {
    /// Where an item is in this view.
    #[must_use]
    pub fn position(self, item: &ViewItem) -> Option<Position> {
        let sort = match self {
            Self::Timeline | Self::Favorites | Self::Archive | Self::Album(_) => {
                SortValue::CapturedAt(item.item.captured_at.clone())
            }
            Self::Recent => SortValue::Millis(item.uploaded_at),
            Self::Trash => SortValue::Millis(item.trashed_at?),
        };
        Some(Position {
            sort,
            id: item.item.id,
        })
    }
}

/// A month with assets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonthCount {
    /// `YYYY-MM`.
    pub month: String,
    pub count: u32,
}

/// Where an asset is in a view: pages continue after one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Position {
    pub sort: SortValue,
    pub id: Id,
}

/// What a view sorts by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SortValue {
    /// The local capture date-time as stored.
    CapturedAt(String),
    /// When it was uploaded or trashed, Unix milliseconds.
    Millis(i64),
}

/// An asset as a grid shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimelineItem {
    pub id: Id,
    /// The local capture date-time as stored.
    pub captured_at: String,
    /// As displayed.
    pub dimensions: Dimensions,
    /// Detected at ingest.
    pub format: Format,
    /// A video's, in whole milliseconds; `None` for a photo and when unknown.
    pub duration_ms: Option<u64>,
    pub state: AssetState,
}

/// An asset in a view, with its flags and instants.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewItem {
    pub item: TimelineItem,
    pub favorite: bool,
    pub archived: bool,
    /// Unix milliseconds.
    pub uploaded_at: i64,
    /// Unix milliseconds, while it is in the trash.
    pub trashed_at: Option<i64>,
}

/// A row of [`view_page!`].
struct PageRow {
    id: Vec<u8>,
    captured_at: String,
    uploaded_at: i64,
    trashed_at: Option<i64>,
    width: u32,
    height: u32,
    duration: Option<u64>,
    favorite: bool,
    archived: bool,
    format: String,
    thumb_key: Option<String>,
    thumbhash: Option<Vec<u8>>,
    job_failed: bool,
}

impl TryFrom<PageRow> for ViewItem {
    type Error = sqlx::Error;

    fn try_from(row: PageRow) -> Result<Self, Self::Error> {
        let pending = if row.job_failed {
            AssetState::Failed
        } else {
            AssetState::Processing
        };
        Ok(Self {
            item: TimelineItem {
                id: id_from(&row.id)?,
                captured_at: row.captured_at,
                dimensions: Dimensions {
                    width: row.width,
                    height: row.height,
                },
                format: format_from(&row.format)?,
                duration_ms: row.duration,
                state: AssetState::ready(row.thumb_key, row.thumbhash)?.unwrap_or(pending),
            },
            favorite: row.favorite,
            archived: row.archived,
            uploaded_at: row.uploaded_at,
            trashed_at: row.trashed_at,
        })
    }
}

/// Where a page starts and ends inside its month, by the view's sort value.
struct Bounds<T> {
    /// The month's first value.
    start: T,
    /// Items come before this value and id: the month's end, or the last item
    /// of the previous page.
    before: T,
    before_id: Vec<u8>,
}

impl Bounds<String> {
    /// Stored dates compare as text: no day sorts before `-01` or after `-31`.
    fn captured(month: &Month, after: Option<&Position>) -> Result<Self, sqlx::Error> {
        let (before, before_id) = match after {
            None => (format!("{month}-32"), Vec::new()),
            Some(Position {
                sort: SortValue::CapturedAt(captured_at),
                id,
            }) => (captured_at.clone(), id.as_bytes().to_vec()),
            Some(_) => return Err(other_view()),
        };
        Ok(Self {
            start: format!("{month}-01"),
            before,
            before_id,
        })
    }
}

impl Bounds<i64> {
    /// The UTC month, in Unix milliseconds.
    fn utc(month: &Month, after: Option<&Position>) -> Result<Self, sqlx::Error> {
        let (start, end) = month.utc_millis();
        let (before, before_id) = match after {
            None => (end, Vec::new()),
            Some(Position {
                sort: SortValue::Millis(millis),
                id,
            }) => (*millis, id.as_bytes().to_vec()),
            Some(_) => return Err(other_view()),
        };
        Ok(Self {
            start,
            before,
            before_id,
        })
    }
}

fn other_view() -> sqlx::Error {
    sqlx::Error::InvalidArgument("a position of another view".to_owned())
}

/// The months of a view: `$month` groups the assets `$filter` picks. An
/// instant's month floors its milliseconds, since SQLite's `/` truncates
/// toward zero before 1970.
macro_rules! view_months {
    ($month:literal, $filter:literal, $user_id:expr) => {
        sqlx::query_as!(
            MonthCount,
            r#"SELECT "#
                + $month
                + r#" AS "month!: String", COUNT(*) AS "count!: u32"
               FROM assets a
               WHERE a.user_id = ? AND "#
                + $filter
                + r#"
               GROUP BY 1 ORDER BY 1 DESC"#,
            $user_id,
        )
    };
}

/// A page of a view: the assets `$filter` picks from `$assets`, by `$key` and
/// id, newest first, within `$bounds`.
macro_rules! view_page {
    ($assets:literal, $filter:literal, $key:literal, $stage:expr, $user_id:expr, $bounds:expr, $limit:expr) => {
        view_page!($assets, [], $filter, $key, $stage, $user_id, $bounds, $limit)
    };
    // `$from_args` bind the parameters of `$assets`.
    ($assets:literal, [$($from_arg:expr),*], $filter:literal, $key:literal, $stage:expr, $user_id:expr, $bounds:expr, $limit:expr) => {
        sqlx::query_as!(
            PageRow,
            r#"SELECT a.id, a.captured_at, a.uploaded_at, a.trashed_at,
                      a.width AS "width: u32", a.height AS "height: u32",
                      a.duration AS "duration: u64", a.favorite AS "favorite: bool",
                      a.archived AS "archived: bool", c.format, c.thumb_key, c.thumbhash,
                      EXISTS (
                          SELECT 1 FROM jobs j
                          WHERE j.content_hash = a.content_hash AND j.stage = ?
                            AND j.state = 'failed'
                      ) AS "job_failed!: bool"
               FROM "#
                + $assets
                + r#" JOIN contents c ON c.hash = a.content_hash
               WHERE a.user_id = ? AND "#
                + $filter
                + r#"
                 AND a."#
                + $key
                + r#" >= ? AND (a."#
                + $key
                + r#", a.id) < (?, ?)
               ORDER BY a."#
                + $key
                + r#" DESC, a.id DESC LIMIT ?"#,
            $stage,
            $($from_arg,)*
            $user_id,
            $bounds.start,
            $bounds.before,
            $bounds.before_id,
            $limit,
        )
    };
}

impl Repository {
    /// Every month the user has assets of `view` in, with how many, newest
    /// first; the album view counts its owner's assets. Assets marked for
    /// purge are in no view.
    ///
    /// # Errors
    ///
    /// Any SQLite error.
    pub async fn view_months(
        &self,
        user_id: Id,
        view: View,
    ) -> Result<Vec<MonthCount>, sqlx::Error> {
        let user_id = user_id.as_bytes().as_slice();
        match view {
            View::Timeline => {
                view_months!(
                    "substr(a.captured_at, 1, 7)",
                    "a.archived = 0 AND a.trashed_at IS NULL AND a.purging = 0",
                    user_id
                )
                .fetch_all(&self.reader)
                .await
            }
            View::Favorites => {
                view_months!(
                    "substr(a.captured_at, 1, 7)",
                    "a.favorite = 1 AND a.archived = 0 AND a.trashed_at IS NULL AND a.purging = 0",
                    user_id
                )
                .fetch_all(&self.reader)
                .await
            }
            View::Archive => {
                view_months!(
                    "substr(a.captured_at, 1, 7)",
                    "a.archived = 1 AND a.trashed_at IS NULL AND a.purging = 0",
                    user_id
                )
                .fetch_all(&self.reader)
                .await
            }
            View::Recent => view_months!(
                "strftime('%Y-%m', a.uploaded_at / 1000 - (a.uploaded_at % 1000 < 0), 'unixepoch')",
                "a.archived = 0 AND a.trashed_at IS NULL AND a.purging = 0",
                user_id
            )
            .fetch_all(&self.reader)
            .await,
            View::Trash => view_months!(
                "strftime('%Y-%m', a.trashed_at / 1000 - (a.trashed_at % 1000 < 0), 'unixepoch')",
                "a.trashed_at IS NOT NULL AND a.purging = 0",
                user_id
            )
            .fetch_all(&self.reader)
            .await,
            View::Album(album) => {
                let (album_id, owner) = (album.id(), album.owner());
                let (album_id, owner) =
                    (album_id.as_bytes().as_slice(), owner.as_bytes().as_slice());
                // Every entry of the album, each asset by its primary key:
                // it reads the album, not the owner's library.
                sqlx::query_as!(
                    MonthCount,
                    r#"SELECT substr(a.captured_at, 1, 7) AS "month!: String",
                              COUNT(*) AS "count!: u32"
                       FROM album_entries e CROSS JOIN assets a ON a.id = e.asset_id
                       WHERE e.album_id = ? AND a.user_id = ?
                         AND a.trashed_at IS NULL AND a.purging = 0
                       GROUP BY 1 ORDER BY 1 DESC"#,
                    album_id,
                    owner,
                )
                .fetch_all(&self.reader)
                .await
            }
        }
    }

    /// At most `limit` of the user's assets of `view` in that month, newest
    /// first, ties by id, after `after` when there is one; the album view
    /// shows its owner's assets.
    ///
    /// # Errors
    ///
    /// Any SQLite error, or [`sqlx::Error::InvalidArgument`] for a position
    /// of another view.
    pub async fn view_page(
        &self,
        user_id: Id,
        view: View,
        month: &Month,
        after: Option<&Position>,
        limit: u32,
    ) -> Result<Vec<ViewItem>, sqlx::Error> {
        let user_id = user_id.as_bytes().as_slice();
        let stage = Stage::Codec.as_str();
        let rows = match view {
            View::Timeline => {
                let bounds = Bounds::captured(month, after)?;
                view_page!(
                    // assets_not_trashed matches this filter too, and SQLite
                    // would pick it and read the month's archived assets.
                    "assets a INDEXED BY assets_timeline",
                    "a.archived = 0 AND a.trashed_at IS NULL AND a.purging = 0",
                    "captured_at",
                    stage,
                    user_id,
                    bounds,
                    limit
                )
                .fetch_all(&self.reader)
                .await?
            }
            View::Favorites => {
                let bounds = Bounds::captured(month, after)?;
                view_page!(
                    // Without statistics SQLite would read the whole month
                    // through assets_timeline.
                    "assets a INDEXED BY assets_favorites",
                    "a.favorite = 1 AND a.archived = 0 AND a.trashed_at IS NULL AND a.purging = 0",
                    "captured_at",
                    stage,
                    user_id,
                    bounds,
                    limit
                )
                .fetch_all(&self.reader)
                .await?
            }
            View::Archive => {
                let bounds = Bounds::captured(month, after)?;
                view_page!(
                    // Likewise, or it would read the month's whole library.
                    "assets a INDEXED BY assets_archive",
                    "a.archived = 1 AND a.trashed_at IS NULL AND a.purging = 0",
                    "captured_at",
                    stage,
                    user_id,
                    bounds,
                    limit
                )
                .fetch_all(&self.reader)
                .await?
            }
            View::Recent => {
                let bounds = Bounds::utc(month, after)?;
                view_page!(
                    "assets a",
                    "a.archived = 0 AND a.trashed_at IS NULL AND a.purging = 0",
                    "uploaded_at",
                    stage,
                    user_id,
                    bounds,
                    limit
                )
                .fetch_all(&self.reader)
                .await?
            }
            View::Trash => {
                let bounds = Bounds::utc(month, after)?;
                view_page!(
                    "assets a",
                    "a.trashed_at IS NOT NULL AND a.purging = 0",
                    "trashed_at",
                    stage,
                    user_id,
                    bounds,
                    limit
                )
                .fetch_all(&self.reader)
                .await?
            }
            View::Album(album) => {
                let bounds = Bounds::captured(month, after)?;
                let (album_id, owner) = (album.id(), album.owner());
                let (album_id, owner) =
                    (album_id.as_bytes().as_slice(), owner.as_bytes().as_slice());
                view_page!(
                    // The owner's month in the view's order, each asset looked
                    // up in the album by asset and album: a page reads at most
                    // its month, whatever the album's size.
                    "assets a INDEXED BY assets_not_trashed
                     CROSS JOIN album_entries e ON e.album_id = ? AND e.asset_id = a.id",
                    [album_id],
                    "a.trashed_at IS NULL AND a.purging = 0",
                    "captured_at",
                    stage,
                    owner,
                    bounds,
                    limit
                )
                .fetch_all(&self.reader)
                .await?
            }
        };
        rows.into_iter().map(ViewItem::try_from).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn months_are_exactly_year_and_month() {
        for text in ["2024-01", "2024-12", "0001-06"] {
            assert_eq!(Month::parse(text).expect(text).as_str(), text);
        }
        for text in [
            "",
            "2024",
            "2024-",
            "2024-0",
            "2024-00",
            "2024-13",
            "2024-1",
            "2024-001",
            "24-01",
            "2024-+1",
            "+024-01",
            "2024-01-",
            "2024-01-01",
            " 2024-01",
            "2024/01",
            "２024-01",
        ] {
            assert!(Month::parse(text).is_none(), "input {text:?}");
        }
    }

    #[test]
    fn a_utc_month_runs_up_to_the_next_one() {
        let month = |text| Month::parse(text).expect(text).utc_millis();
        // 2024-01-01T00:00:00Z, 2024-02-01T00:00:00Z, 2025-01-01T00:00:00Z.
        assert_eq!(month("2024-01"), (1_704_067_200_000, 1_706_745_600_000));
        assert_eq!(month("2024-12").1, 1_735_689_600_000);
        // 10000-01-01T00:00:00Z.
        assert_eq!(month("9999-12").1, 253_402_300_800_000);
        assert!(month("0000-01").0 < 0);
    }
}
