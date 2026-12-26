//! What the jobs panel shows (design/api.md#admin). Jobs of contents whose
//! every asset is marked for purge are left out, as claims skip them.

use common::{id::Id, metadata::Format};

use super::{
    Repository,
    assets::format_from,
    id_from,
    job_history::{self, HistoryHour},
};

/// The queue at one moment.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JobsPanel {
    pub counts: JobCounts,
    /// The longest running first.
    pub running: Vec<RunningJob>,
    /// The ones that failed last, latest first.
    pub failures: Vec<Failure>,
    /// What ended in each of the last hours, oldest first.
    pub history: Vec<HistoryHour>,
}

/// How many jobs are in each state.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct JobCounts {
    pub queued: u32,
    /// The part of `queued` that is claimed first.
    pub queued_interactive: u32,
    pub leased: u32,
    pub failed: u32,
}

/// A leased job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningJob {
    pub id: Id,
    pub worker_id: String,
    /// Unix milliseconds.
    pub leased_at: i64,
}

/// A failed job, named after its content's oldest asset not marked for purge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub id: Id,
    pub file_name: String,
    pub format: Format,
    pub attempts: u32,
    pub error: String,
}

impl Repository {
    /// The queue as the jobs panel shows it, with at most `max_failures`
    /// failed jobs and the history up to `now`.
    ///
    /// # Errors
    ///
    /// Any SQLite error.
    pub async fn jobs_panel(&self, max_failures: u32, now: i64) -> Result<JobsPanel, sqlx::Error> {
        // One snapshot, so the counts and the lists agree.
        let mut snapshot = self.reader.begin().await?;
        let counts = sqlx::query_as!(
            JobCounts,
            r#"SELECT COUNT(*) FILTER (WHERE state = 'queued') AS "queued!: u32",
                      COUNT(*) FILTER (WHERE state = 'queued' AND priority = 'interactive')
                          AS "queued_interactive!: u32",
                      COUNT(*) FILTER (WHERE state = 'leased') AS "leased!: u32",
                      COUNT(*) FILTER (WHERE state = 'failed') AS "failed!: u32"
               FROM jobs j
               WHERE EXISTS (
                   SELECT 1 FROM assets a WHERE a.content_hash = j.content_hash AND a.purging = 0
               )"#,
        )
        .fetch_one(&mut *snapshot)
        .await?;
        let running = sqlx::query!(
            r#"SELECT id AS "id!: Vec<u8>", worker_id AS "worker_id!", leased_at AS "leased_at!"
               FROM jobs j
               WHERE state = 'leased' AND EXISTS (
                   SELECT 1 FROM assets a WHERE a.content_hash = j.content_hash AND a.purging = 0
               )
               ORDER BY leased_at, id"#,
        )
        .fetch_all(&mut *snapshot)
        .await?;
        let failures = sqlx::query!(
            r#"SELECT j.id AS "id!: Vec<u8>", a.file_name, c.format,
                      j.attempts AS "attempts: u32", j.error AS "error!"
               FROM jobs j
               JOIN contents c ON c.hash = j.content_hash
               JOIN assets a ON a.id = (
                   SELECT o.id FROM assets o
                   WHERE o.content_hash = j.content_hash AND o.purging = 0
                   ORDER BY o.uploaded_at, o.id LIMIT 1
               )
               WHERE j.state = 'failed'
               ORDER BY j.failed_at DESC, j.id DESC
               LIMIT ?"#,
            max_failures,
        )
        .fetch_all(&mut *snapshot)
        .await?;
        let history = job_history::hours(&mut snapshot, now).await?;
        Ok(JobsPanel {
            history,
            counts,
            running: running
                .into_iter()
                .map(|row| {
                    Ok(RunningJob {
                        id: id_from(&row.id)?,
                        worker_id: row.worker_id,
                        leased_at: row.leased_at,
                    })
                })
                .collect::<Result<_, sqlx::Error>>()?,
            failures: failures
                .into_iter()
                .map(|row| {
                    Ok(Failure {
                        id: id_from(&row.id)?,
                        file_name: row.file_name,
                        format: format_from(&row.format)?,
                        attempts: row.attempts,
                        error: row.error,
                    })
                })
                .collect::<Result<_, sqlx::Error>>()?,
        })
    }
}
