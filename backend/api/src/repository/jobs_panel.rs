//! What the jobs panel shows (design/api.md#admin). Jobs of contents whose
//! every asset is marked for purge are left out, as claims skip them.

use common::{id::Id, metadata::Format};
use sqlx::SqliteConnection;

use super::{
    Repository,
    assets::format_from,
    id_from,
    job_history::{self, HistoryHour},
};
use crate::jobs::Stage;

/// The queue at one moment.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JobsPanel {
    pub counts: JobCounts,
    /// The longest running first.
    pub running: Vec<RunningJob>,
    /// The next ones, in the order they would be claimed now; the ones that
    /// wait for another attempt come last, the soonest first.
    pub next: Vec<QueuedJob>,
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

/// A leased job, named as a [`Failure`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningJob {
    pub id: Id,
    pub worker_id: String,
    pub file_name: String,
    pub format: Format,
    /// Unix milliseconds.
    pub leased_at: i64,
}

/// A queued job, named as a [`Failure`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueuedJob {
    pub id: Id,
    pub file_name: String,
    pub format: Format,
    /// When it may be claimed, Unix milliseconds.
    pub run_after: i64,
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
    /// The queue as the jobs panel shows it, with at most `max_next` queued
    /// and `max_failures` failed jobs, and the history up to `now`.
    ///
    /// # Errors
    ///
    /// Any SQLite error.
    pub async fn jobs_panel(
        &self,
        max_next: u32,
        max_failures: u32,
        now: i64,
    ) -> Result<JobsPanel, sqlx::Error> {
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
        Ok(JobsPanel {
            counts,
            running: running(&mut snapshot).await?,
            next: next(&mut snapshot, max_next, now).await?,
            failures: failures(&mut snapshot, max_failures).await?,
            history: job_history::hours(&mut snapshot, now).await?,
        })
    }
}

async fn running(connection: &mut SqliteConnection) -> Result<Vec<RunningJob>, sqlx::Error> {
    sqlx::query!(
        r#"SELECT j.id AS "id!: Vec<u8>", j.worker_id AS "worker_id!",
                  j.leased_at AS "leased_at!", a.file_name, c.format
           FROM jobs j
           JOIN contents c ON c.hash = j.content_hash
           JOIN assets a ON a.id = (
               SELECT o.id FROM assets o
               WHERE o.content_hash = j.content_hash AND o.purging = 0
               ORDER BY o.uploaded_at, o.id LIMIT 1
           )
           WHERE j.state = 'leased'
           ORDER BY j.leased_at, j.id"#,
    )
    .fetch_all(connection)
    .await?
    .into_iter()
    .map(|row| {
        Ok(RunningJob {
            id: id_from(&row.id)?,
            worker_id: row.worker_id,
            file_name: row.file_name,
            format: format_from(&row.format)?,
            leased_at: row.leased_at,
        })
    })
    .collect()
}

/// At most `max` queued jobs. The due ones are ranked as
/// [`Repository::claim_jobs`] does, reading as little of a long queue.
async fn next(
    connection: &mut SqliteConnection,
    max: u32,
    now: i64,
) -> Result<Vec<QueuedJob>, sqlx::Error> {
    let stage = Stage::Codec.as_str();
    let mut jobs = sqlx::query!(
        r#"WITH busy AS (
               SELECT user_id, COUNT(*) AS leased FROM jobs
               WHERE state = 'leased' AND stage = ?1
               GROUP BY user_id
           ),
           takers AS (SELECT id AS user_id FROM users UNION ALL SELECT NULL),
           ranked AS (
               SELECT j.rowid AS job, j.priority = 'bulk' AS bulk, j.queued_at,
                      COALESCE(b.leased, 0) + ROW_NUMBER() OVER (
                          PARTITION BY j.user_id
                          ORDER BY j.priority = 'bulk', j.queued_at, j.rowid
                      ) AS turn
               FROM takers t
               CROSS JOIN jobs j ON j.rowid IN (
                   SELECT q.rowid FROM jobs q INDEXED BY jobs_by_turn
                   WHERE q.state = 'queued' AND q.stage = ?1 AND q.user_id IS t.user_id
                     AND q.run_after <= ?2
                     AND EXISTS (
                         SELECT 1 FROM assets a
                         WHERE a.content_hash = q.content_hash AND a.purging = 0
                     )
                   ORDER BY q.priority DESC, q.queued_at, q.rowid
                   LIMIT ?3
               )
               LEFT JOIN busy b ON b.user_id IS j.user_id
           ),
           next AS (SELECT * FROM ranked ORDER BY bulk, turn, queued_at, job LIMIT ?3)
           SELECT j.id AS "id!: Vec<u8>", a.file_name AS "file_name!", c.format AS "format!",
                  j.run_after AS "run_after!"
           FROM next n
           JOIN jobs j ON j.rowid = n.job
           JOIN contents c ON c.hash = j.content_hash
           JOIN assets a ON a.id = (
               SELECT o.id FROM assets o
               WHERE o.content_hash = j.content_hash AND o.purging = 0
               ORDER BY o.uploaded_at, o.id LIMIT 1
           )
           ORDER BY n.bulk, n.turn, n.queued_at, n.job"#,
        stage,
        now,
        max,
    )
    .fetch_all(&mut *connection)
    .await?
    .into_iter()
    .map(|row| queued_job(&row.id, row.file_name, &row.format, row.run_after))
    .collect::<Result<Vec<_>, _>>()?;
    let left = max.saturating_sub(u32::try_from(jobs.len()).unwrap_or(u32::MAX));
    let waiting = sqlx::query!(
        r#"SELECT j.id AS "id!: Vec<u8>", a.file_name, c.format, j.run_after
           FROM jobs j INDEXED BY jobs_claimable
           JOIN contents c ON c.hash = j.content_hash
           JOIN assets a ON a.id = (
               SELECT o.id FROM assets o
               WHERE o.content_hash = j.content_hash AND o.purging = 0
               ORDER BY o.uploaded_at, o.id LIMIT 1
           )
           WHERE j.state = 'queued' AND j.stage = ?1 AND j.run_after > ?2
           ORDER BY j.run_after, j.rowid
           LIMIT ?3"#,
        stage,
        now,
        left,
    )
    .fetch_all(connection)
    .await?;
    for row in waiting {
        jobs.push(queued_job(
            &row.id,
            row.file_name,
            &row.format,
            row.run_after,
        )?);
    }
    Ok(jobs)
}

fn queued_job(
    id: &[u8],
    file_name: String,
    format: &str,
    run_after: i64,
) -> Result<QueuedJob, sqlx::Error> {
    Ok(QueuedJob {
        id: id_from(id)?,
        file_name,
        format: format_from(format)?,
        run_after,
    })
}

async fn failures(
    connection: &mut SqliteConnection,
    max: u32,
) -> Result<Vec<Failure>, sqlx::Error> {
    sqlx::query!(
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
        max,
    )
    .fetch_all(connection)
    .await?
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
    .collect()
}
