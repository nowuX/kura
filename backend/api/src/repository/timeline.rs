//! The timeline: a user's assets by month of capture (design/api.md).

use std::fmt;

use common::{
    id::Id,
    metadata::{Dimensions, Format},
};

use super::{
    Repository,
    assets::{AssetState, format_from},
    id_from,
};
use crate::jobs::Stage;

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
}

impl fmt::Display for Month {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A month with assets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonthCount {
    /// `YYYY-MM`.
    pub month: String,
    pub count: u32,
}

/// Where an asset is in a timeline: pages continue after one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Position {
    /// The local capture date-time as stored.
    pub captured_at: String,
    pub id: Id,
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

impl Repository {
    /// Every month the user has timeline assets in (not archived, trashed or
    /// marked for purge), newest first.
    ///
    /// # Errors
    ///
    /// Any SQLite error.
    pub async fn timeline_months(&self, user_id: Id) -> Result<Vec<MonthCount>, sqlx::Error> {
        let user_id = user_id.as_bytes().as_slice();
        sqlx::query_as!(
            MonthCount,
            r#"SELECT substr(captured_at, 1, 7) AS "month!: String", COUNT(*) AS "count!: u32"
               FROM assets
               WHERE user_id = ? AND archived = 0 AND trashed_at IS NULL AND purging = 0
               GROUP BY 1 ORDER BY 1 DESC"#,
            user_id,
        )
        .fetch_all(&self.reader)
        .await
    }

    /// At most `limit` of the user's timeline assets of that month, newest first, ties
    /// by id, after `after` when there is one.
    ///
    /// # Errors
    ///
    /// Any SQLite error.
    pub async fn timeline_page(
        &self,
        user_id: Id,
        month: &Month,
        after: Option<&Position>,
        limit: u32,
    ) -> Result<Vec<TimelineItem>, sqlx::Error> {
        let user_id = user_id.as_bytes().as_slice();
        let stage = Stage::Codec.as_str();
        // Stored dates compare as text: no day sorts before `-01` or after `-31`.
        let start = format!("{month}-01");
        let end = format!("{month}-32");
        let (before, before_id) = after.map_or((end.as_str(), [].as_slice()), |position| {
            (
                position.captured_at.as_str(),
                position.id.as_bytes().as_slice(),
            )
        });
        let rows = sqlx::query!(
            r#"SELECT a.id, a.captured_at, a.width AS "width: u32", a.height AS "height: u32",
                      a.duration AS "duration: u64", c.format, c.thumb_key, c.thumbhash,
                      EXISTS (
                          SELECT 1 FROM jobs j
                          WHERE j.content_hash = a.content_hash AND j.stage = ?
                            AND j.state = 'failed'
                      ) AS "job_failed!: bool"
               FROM assets a JOIN contents c ON c.hash = a.content_hash
               WHERE a.user_id = ? AND a.archived = 0 AND a.trashed_at IS NULL AND a.purging = 0
                 AND a.captured_at >= ? AND (a.captured_at, a.id) < (?, ?)
               ORDER BY a.captured_at DESC, a.id DESC LIMIT ?"#,
            stage,
            user_id,
            start,
            before,
            before_id,
            limit,
        )
        .fetch_all(&self.reader)
        .await?;
        rows.into_iter()
            .map(|row| {
                let pending = if row.job_failed {
                    AssetState::Failed
                } else {
                    AssetState::Processing
                };
                Ok(TimelineItem {
                    id: id_from(&row.id)?,
                    captured_at: row.captured_at,
                    dimensions: Dimensions {
                        width: row.width,
                        height: row.height,
                    },
                    format: format_from(&row.format)?,
                    duration_ms: row.duration,
                    state: AssetState::ready(row.thumb_key, row.thumbhash)?.unwrap_or(pending),
                })
            })
            .collect()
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
}
