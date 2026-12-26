//! How many jobs ended in each hour (design/pipeline.md): what the jobs
//! panel's chart draws, since a finished job leaves no row.

use sqlx::SqliteConnection;

use super::Repository;

const HOUR_MS: i64 = 60 * 60 * 1000;
/// How long an hour is kept: the last 7 local days in any time zone.
const KEPT_MS: i64 = 8 * 24 * HOUR_MS;

/// How a job ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Ended {
    PhotoProcessed,
    VideoProcessed,
    /// With no attempts left.
    Failed,
}

/// What ended in one hour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HistoryHour {
    /// The start of the UTC hour, Unix milliseconds.
    pub hour: i64,
    pub photos: u32,
    pub videos: u32,
    pub failed: u32,
}

/// Adds one to the hour of `now`. Runs inside the write transaction that ends
/// the job, so both are stored or neither is.
pub(super) async fn count(
    connection: &mut SqliteConnection,
    ended: Ended,
    now: i64,
) -> Result<(), sqlx::Error> {
    let hour = now - now.rem_euclid(HOUR_MS);
    let (photos, videos, failed) = match ended {
        Ended::PhotoProcessed => (1, 0, 0),
        Ended::VideoProcessed => (0, 1, 0),
        Ended::Failed => (0, 0, 1),
    };
    sqlx::query!(
        "INSERT INTO job_history (hour, photos, videos, failed) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (hour) DO UPDATE
         SET photos = photos + excluded.photos, videos = videos + excluded.videos,
             failed = failed + excluded.failed",
        hour,
        photos,
        videos,
        failed,
    )
    .execute(connection)
    .await?;
    Ok(())
}

/// The hours not past [`KEPT_MS`], oldest first.
pub(super) async fn hours(
    connection: &mut SqliteConnection,
    now: i64,
) -> Result<Vec<HistoryHour>, sqlx::Error> {
    let oldest = now - KEPT_MS;
    sqlx::query_as!(
        HistoryHour,
        r#"SELECT hour, photos AS "photos: u32", videos AS "videos: u32", failed AS "failed: u32"
           FROM job_history WHERE hour >= ? ORDER BY hour"#,
        oldest,
    )
    .fetch_all(connection)
    .await
}

impl Repository {
    /// Deletes the hours of the job history past the 8 days it keeps.
    ///
    /// # Errors
    ///
    /// Any SQLite error.
    pub async fn trim_job_history(&self, now: i64) -> Result<(), sqlx::Error> {
        let oldest = now - KEPT_MS;
        sqlx::query!("DELETE FROM job_history WHERE hour < ?", oldest)
            .execute(&self.writer)
            .await?;
        Ok(())
    }
}
