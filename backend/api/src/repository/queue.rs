//! The `jobs` table (design/pipeline.md): enqueue, claim, leases, failures,
//! release and the sweep of expired leases. The rules (lease length, retry
//! delays) come from [`crate::jobs`].

use std::collections::BTreeSet;

use sqlx::{Sqlite, SqliteConnection, Transaction, pool::PoolConnection};
use tokio::sync::futures::Notified;

use common::{id::Id, metadata::Format, storage::Key};

use super::{
    AdminError, Repository, Requester,
    assets::{format_from, json_ids},
    id_from,
    job_history::{self, Ended},
    purge::unreferenced,
    users::check_requester,
};
use crate::jobs::{self, AfterFailure, LeaseError, Priority, Stage};

/// A job to queue for one content and stage.
#[derive(Debug, Clone, Copy)]
pub struct NewJob<'a> {
    pub id: Id,
    pub content_hash: &'a [u8; 32],
    pub stage: Stage,
    /// The uploading user; `None` for regenerations.
    pub user_id: Option<Id>,
    pub priority: Priority,
    /// Unix milliseconds.
    pub now: i64,
}

/// Whether enqueueing added a row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Enqueued {
    /// A new `queued` row.
    New,
    /// The content already had a row for that stage (pending or failed, from
    /// any user's upload), which the new asset shares unchanged.
    Existing,
}

/// A worker's claim: up to `slots` jobs of `stage`, all leased under one
/// token, whose BLAKE3 is `lease_hash`.
#[derive(Debug, Clone, Copy)]
pub struct Claim<'a> {
    pub stage: Stage,
    pub worker_id: &'a str,
    pub slots: u32,
    pub lease_hash: &'a [u8; 32],
    /// Unix milliseconds.
    pub now: i64,
}

/// A job leased by a claim.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClaimedJob {
    pub id: Id,
    pub content_hash: [u8; 32],
    /// Unix milliseconds.
    pub lease_expires_at: i64,
}

/// What a sweep of expired leases did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Swept {
    /// Jobs queued again, after their retry delay.
    pub retried: u64,
    /// The contents whose job has no attempts left and is now `failed`.
    pub failed: Vec<[u8; 32]>,
}

/// Which failed jobs to retry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Retry {
    /// Those of these jobs that are failed; the rest are skipped.
    Jobs(BTreeSet<Id>),
    AllFailed,
}

/// A failed attempt of a job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FailedJob {
    pub content_hash: [u8; 32],
    pub next: AfterFailure,
}

impl Repository {
    /// Queues a job, or leaves the existing row of that content and stage as
    /// it is.
    ///
    /// # Errors
    ///
    /// Any SQLite error.
    pub async fn enqueue_job(&self, job: NewJob<'_>) -> Result<Enqueued, sqlx::Error> {
        let mut transaction = self.begin_write().await?;
        let enqueued = enqueue(&mut transaction, job).await?;
        transaction.commit().await?;
        self.job_queued.notify_waiters();
        Ok(enqueued)
    }

    /// Leases up to `claim.slots` due jobs of the claim's stage whose content
    /// has an asset not marked for purge, in one `UPDATE … RETURNING`:
    /// interactive before bulk, then taking turns
    /// between users (a user's next job ranks after every job they already
    /// have leased or ahead of it in this claim), then oldest first.
    ///
    /// # Errors
    ///
    /// Any SQLite error.
    pub async fn claim_jobs(&self, claim: Claim<'_>) -> Result<Vec<ClaimedJob>, sqlx::Error> {
        if claim.slots == 0 {
            return Ok(Vec::new());
        }
        let stage = claim.stage.as_str();
        let lease_hash = claim.lease_hash.as_slice();
        let expires_at = jobs::lease_expiry(claim.now);
        let slots = i64::from(claim.slots);
        let mut transaction = self.begin_write().await?;
        let rows = sqlx::query!(
            r#"WITH busy AS (
                   SELECT user_id, COUNT(*) AS leased FROM jobs
                   WHERE state = 'leased' AND stage = ?1
                   GROUP BY user_id
               ),
               -- None for the jobs of no user, which take turns as one more.
               takers AS (SELECT id AS user_id FROM users UNION ALL SELECT NULL),
               ranked AS (
                   SELECT j.rowid AS job, j.priority = 'bulk' AS bulk, j.queued_at,
                          COALESCE(b.leased, 0) + ROW_NUMBER() OVER (
                              PARTITION BY j.user_id
                              ORDER BY j.priority = 'bulk', j.queued_at, j.rowid
                          ) AS turn
                   FROM takers t
                   -- A claim cannot take more of a user than its slots, so the
                   -- rest of a long queue is never read.
                   CROSS JOIN jobs j ON j.rowid IN (
                       SELECT q.rowid FROM jobs q INDEXED BY jobs_by_turn
                       WHERE q.state = 'queued' AND q.stage = ?1 AND q.user_id IS t.user_id
                         AND q.run_after <= ?2
                         -- A content whose only assets are being purged waits for
                         -- the purge, which deletes its job, or for a new upload.
                         AND EXISTS (
                             SELECT 1 FROM assets a
                             WHERE a.content_hash = q.content_hash AND a.purging = 0
                         )
                       ORDER BY q.priority DESC, q.queued_at, q.rowid
                       LIMIT ?6
                   )
                   LEFT JOIN busy b ON b.user_id IS j.user_id
               )
               UPDATE jobs
               SET state = 'leased', worker_id = ?3, lease_hash = ?4, leased_at = ?2,
                   lease_expires_at = ?5
               WHERE rowid IN (
                   SELECT job FROM ranked ORDER BY bulk, turn, queued_at, job LIMIT ?6
               )
               RETURNING id AS "id!: Vec<u8>", content_hash AS "content_hash!: Vec<u8>",
                         lease_expires_at AS "lease_expires_at!: i64""#,
            stage,
            claim.now,
            claim.worker_id,
            lease_hash,
            expires_at,
            slots,
        )
        .fetch_all(&mut *transaction)
        .await?;
        transaction.commit().await?;
        rows.into_iter()
            .map(|row| {
                Ok(ClaimedJob {
                    id: id_from(&row.id)?,
                    content_hash: hash_from(&row.content_hash)?,
                    lease_expires_at: row.lease_expires_at,
                })
            })
            .collect()
    }

    /// Extends an active lease by the lease length from `now`, returning the
    /// new expiry.
    ///
    /// # Errors
    ///
    /// [`LeaseError::Expired`] when the lease is no longer active, or an
    /// SQLite error.
    pub async fn extend_lease(
        &self,
        job_id: Id,
        lease_hash: &[u8; 32],
        now: i64,
    ) -> Result<i64, LeaseError> {
        let id = job_id.as_bytes().as_slice();
        let lease_hash = lease_hash.as_slice();
        let expires_at = jobs::lease_expiry(now);
        let mut transaction = self.begin_write().await?;
        let extended = sqlx::query!(
            "UPDATE jobs SET lease_expires_at = ?1
             WHERE id = ?2 AND state = 'leased' AND lease_hash = ?3 AND lease_expires_at > ?4",
            expires_at,
            id,
            lease_hash,
            now,
        )
        .execute(&mut *transaction)
        .await?
        .rows_affected();
        if extended == 0 {
            return Err(LeaseError::Expired);
        }
        transaction.commit().await?;
        Ok(expires_at)
    }

    /// Puts a leased job back in the queue at once, with no attempt counted
    /// and no delay (`codec` shutting down).
    ///
    /// # Errors
    ///
    /// [`LeaseError::Expired`] when the lease is no longer active, or an
    /// SQLite error.
    pub async fn release_job(
        &self,
        job_id: Id,
        lease_hash: &[u8; 32],
        now: i64,
    ) -> Result<(), LeaseError> {
        let id = job_id.as_bytes().as_slice();
        let lease_hash = lease_hash.as_slice();
        let mut transaction = self.begin_write().await?;
        let released = sqlx::query!(
            "UPDATE jobs
             SET state = 'queued', run_after = ?1, worker_id = NULL, lease_hash = NULL,
                 leased_at = NULL, lease_expires_at = NULL
             WHERE id = ?2 AND state = 'leased' AND lease_hash = ?3 AND lease_expires_at > ?1",
            now,
            id,
            lease_hash,
        )
        .execute(&mut *transaction)
        .await?
        .rows_affected();
        if released == 0 {
            return Err(LeaseError::Expired);
        }
        transaction.commit().await?;
        self.job_queued.notify_waiters();
        Ok(())
    }

    /// Records a failed attempt of a leased job: it is queued again after its
    /// retry delay, or stays `failed` with `error` when no attempts are left.
    ///
    /// # Errors
    ///
    /// [`LeaseError::Expired`] when the lease is no longer active, or an
    /// SQLite error.
    pub async fn fail_job(
        &self,
        job_id: Id,
        lease_hash: &[u8; 32],
        error: &str,
        now: i64,
    ) -> Result<FailedJob, LeaseError> {
        let id = job_id.as_bytes().as_slice();
        let lease_hash = lease_hash.as_slice();
        let mut transaction = self.begin_write().await?;
        let job = sqlx::query!(
            "SELECT content_hash, attempts FROM jobs
             WHERE id = ?1 AND state = 'leased' AND lease_hash = ?2 AND lease_expires_at > ?3",
            id,
            lease_hash,
            now,
        )
        .fetch_optional(&mut *transaction)
        .await?
        .ok_or(LeaseError::Expired)?;
        let next = record_failure(&mut transaction, id, job.attempts, error, now).await?;
        transaction.commit().await?;
        self.job_queued.notify_waiters();
        Ok(FailedJob {
            content_hash: hash_from(&job.content_hash)?,
            next,
        })
    }

    /// Queues failed jobs again as new, with every attempt ahead of them; each
    /// keeps its priority and the user it takes turns as.
    ///
    /// # Errors
    ///
    /// Any SQLite error.
    pub async fn retry_jobs(&self, retry: &Retry, now: i64) -> Result<(), sqlx::Error> {
        let ids = match retry {
            Retry::Jobs(ids) => Some(json_ids(ids.iter().copied())?),
            Retry::AllFailed => None,
        };
        let mut transaction = self.begin_write().await?;
        sqlx::query!(
            "UPDATE jobs
             SET state = 'queued', attempts = 0, queued_at = ?1, run_after = ?1, error = NULL,
                 failed_at = NULL
             WHERE state = 'failed'
               AND (?2 IS NULL OR id IN (SELECT unhex(value, '-') FROM json_each(?2)))",
            now,
            ids,
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        self.job_queued.notify_waiters();
        Ok(())
    }

    /// Queues every content that has an asset not marked for purge again as
    /// new, for `requester`: at bulk priority and with no user, unless it has a
    /// row, which keeps both. A leased one loses its lease, so its result is
    /// refused.
    ///
    /// # Errors
    ///
    /// [`AdminError::Unauthorized`] or [`AdminError::Stale`] when the
    /// requester changed since their password was checked, or an SQLite error.
    pub async fn reprocess_all(
        &self,
        requester: Requester<'_>,
        now: i64,
    ) -> Result<(), AdminError> {
        let stage = Stage::Codec.as_str();
        let priority = Priority::Bulk.as_str();
        let mut transaction = self.begin_write().await?;
        check_requester(&mut transaction, requester, now).await?;
        // The ids are UUIDv7 as `Id` makes them: 48 bits of time, the version,
        // 12 random bits, the variant and 62 random bits.
        sqlx::query!(
            "INSERT INTO jobs
                 (id, content_hash, stage, user_id, priority, state, queued_at, run_after)
             SELECT unhex(printf('%012x', ?1) || '7' || substr(hex(randomblob(2)), 2)
                          || substr('89AB', 1 + (random() & 3), 1)
                          || substr(hex(randomblob(8)), 2)),
                    c.hash, ?2, NULL, ?3, 'queued', ?1, ?1
             FROM contents c
             WHERE EXISTS (
                 SELECT 1 FROM assets a WHERE a.content_hash = c.hash AND a.purging = 0
             )
             ON CONFLICT (content_hash, stage) DO UPDATE
             SET state = 'queued', attempts = 0, queued_at = excluded.queued_at,
                 run_after = excluded.run_after, worker_id = NULL, lease_hash = NULL,
                 leased_at = NULL, lease_expires_at = NULL, error = NULL, failed_at = NULL",
            now,
            stage,
            priority,
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        self.job_queued.notify_waiters();
        Ok(())
    }

    /// Takes the writer to store a result; nothing else writes until it is
    /// dropped.
    ///
    /// # Errors
    ///
    /// Any SQLite error.
    pub async fn result_writer(&self) -> Result<ResultWriter, sqlx::Error> {
        Ok(ResultWriter(self.writer.acquire().await?))
    }

    /// Completes when a job is queued or its due time changes.
    pub fn job_queued(&self) -> Notified<'_> {
        self.job_queued.notified()
    }

    /// When the earliest queued job of `stage` is due, in Unix milliseconds.
    ///
    /// # Errors
    ///
    /// Any SQLite error.
    pub async fn next_due(&self, stage: Stage) -> Result<Option<i64>, sqlx::Error> {
        let stage = stage.as_str();
        sqlx::query_scalar!(
            r#"SELECT MIN(run_after) AS "due: i64" FROM jobs j
               WHERE state = 'queued' AND stage = ?
                 AND EXISTS (
                     SELECT 1 FROM assets a
                     WHERE a.content_hash = j.content_hash AND a.purging = 0
                 )"#,
            stage,
        )
        .fetch_one(&self.reader)
        .await
    }

    /// Ends every lease that expired by `now`, counting an attempt for each:
    /// the job is queued again after its retry delay, or stays `failed`.
    ///
    /// # Errors
    ///
    /// Any SQLite error.
    pub async fn sweep_expired_leases(&self, now: i64) -> Result<Swept, sqlx::Error> {
        let mut transaction = self.begin_write().await?;
        let expired = sqlx::query!(
            r#"SELECT id AS "id!: Vec<u8>", content_hash, attempts FROM jobs
               WHERE state = 'leased' AND lease_expires_at <= ?"#,
            now,
        )
        .fetch_all(&mut *transaction)
        .await?;
        let mut swept = Swept::default();
        for row in expired {
            let next = record_failure(
                &mut transaction,
                &row.id,
                row.attempts,
                jobs::LEASE_EXPIRED_ERROR,
                now,
            )
            .await?;
            match next {
                AfterFailure::Retry { .. } => swept.retried += 1,
                AfterFailure::Fail => swept.failed.push(hash_from(&row.content_hash)?),
            }
        }
        transaction.commit().await?;
        if swept.retried > 0 {
            self.job_queued.notify_waiters();
        }
        Ok(swept)
    }
}

/// The writer, taken to store a result. Held until the derived files the
/// result replaced are deleted, so no other result can link one of them
/// meanwhile.
#[derive(Debug)]
pub struct ResultWriter(PoolConnection<Sqlite>);

impl ResultWriter {
    /// Starts storing a leased job's result, after checking that the lease is
    /// still active and its content still exists.
    ///
    /// # Errors
    ///
    /// [`LeaseError::Expired`] when the lease is no longer active, or an
    /// SQLite error.
    pub async fn begin_result(
        &mut self,
        job_id: Id,
        lease_hash: &[u8; 32],
        now: i64,
    ) -> Result<LeasedJob<'_>, LeaseError> {
        let id = job_id.as_bytes().as_slice();
        let lease_hash = lease_hash.as_slice();
        let mut transaction = sqlx::Connection::begin_with(&mut *self.0, "BEGIN IMMEDIATE").await?;
        let job = sqlx::query!(
            r#"SELECT content_hash, leased_at AS "leased_at!" FROM jobs
             JOIN contents ON contents.hash = jobs.content_hash
             WHERE id = ?1 AND state = 'leased' AND lease_hash = ?2 AND lease_expires_at > ?3"#,
            id,
            lease_hash,
            now,
        )
        .fetch_optional(&mut *transaction)
        .await?
        .ok_or(LeaseError::Expired)?;
        Ok(LeasedJob {
            transaction,
            id: job_id,
            content_hash: job.content_hash,
            leased_at: job.leased_at,
            now,
        })
    }
}

/// A leased job whose result is being stored.
#[derive(Debug)]
pub struct LeasedJob<'w> {
    transaction: Transaction<'w, Sqlite>,
    id: Id,
    content_hash: Vec<u8>,
    /// Unix milliseconds.
    leased_at: i64,
    /// When its result arrived, Unix milliseconds.
    now: i64,
}

/// What a `codec` job produced, with its files already in the store.
#[derive(Debug, Clone, Copy)]
pub struct CodecOutcome<'a> {
    pub thumb_key: &'a Key,
    pub preview_key: &'a Key,
    pub thumbhash: &'a [u8],
    pub camera: Option<&'a str>,
}

/// A stored result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredResult {
    pub content_hash: [u8; 32],
    pub format: Format,
    /// When its job was claimed, Unix milliseconds.
    pub leased_at: i64,
    /// The content's previous derived files that no content references any
    /// more, for the caller to delete before letting the writer go.
    pub replaced: Vec<Key>,
}

impl LeasedJob<'_> {
    /// Stores the result, in place of the one the content had, counts it in
    /// the history and deletes the job's row, so the content is done.
    ///
    /// # Errors
    ///
    /// Any SQLite error; nothing is stored then.
    pub async fn complete(
        mut self,
        outcome: CodecOutcome<'_>,
    ) -> Result<StoredResult, sqlx::Error> {
        let previous = sqlx::query!(
            "SELECT thumb_key, preview_key, format FROM contents WHERE hash = ?",
            self.content_hash,
        )
        .fetch_one(&mut *self.transaction)
        .await?;
        let thumb_key = outcome.thumb_key.as_str();
        let preview_key = outcome.preview_key.as_str();
        sqlx::query!(
            "UPDATE contents SET thumb_key = ?, preview_key = ?, thumbhash = ?, camera = ?
             WHERE hash = ?",
            thumb_key,
            preview_key,
            outcome.thumbhash,
            outcome.camera,
            self.content_hash,
        )
        .execute(&mut *self.transaction)
        .await?;
        let replaced = unreferenced(
            &mut self.transaction,
            previous.thumb_key,
            previous.preview_key,
        )
        .await?;
        let id = self.id.as_bytes().as_slice();
        sqlx::query!("DELETE FROM jobs WHERE id = ?", id)
            .execute(&mut *self.transaction)
            .await?;
        let format = format_from(&previous.format)?;
        let ended = if format.is_video() {
            Ended::VideoProcessed
        } else {
            Ended::PhotoProcessed
        };
        job_history::count(&mut self.transaction, ended, self.now).await?;
        self.transaction.commit().await?;
        Ok(StoredResult {
            content_hash: hash_from(&self.content_hash)?,
            format,
            leased_at: self.leased_at,
            replaced,
        })
    }
}

/// Inserts a `queued` row unless the content already has one for that stage.
/// Runs inside the caller's write transaction, so the job is stored with
/// whatever made it necessary.
pub(super) async fn enqueue(
    connection: &mut SqliteConnection,
    job: NewJob<'_>,
) -> Result<Enqueued, sqlx::Error> {
    let id = job.id.as_bytes().as_slice();
    let content_hash = job.content_hash.as_slice();
    let stage = job.stage.as_str();
    let user_id = job.user_id.as_ref().map(|id| id.as_bytes().as_slice());
    let priority = job.priority.as_str();
    let inserted = sqlx::query!(
        "INSERT INTO jobs (id, content_hash, stage, user_id, priority, state, queued_at, run_after)
         VALUES (?1, ?2, ?3, ?4, ?5, 'queued', ?6, ?6)
         ON CONFLICT (content_hash, stage) DO NOTHING",
        id,
        content_hash,
        stage,
        user_id,
        priority,
        job.now,
    )
    .execute(connection)
    .await?
    .rows_affected();
    Ok(if inserted == 0 {
        Enqueued::Existing
    } else {
        Enqueued::New
    })
}

/// Ends the lease of row `id` after its attempt number `attempts + 1` failed
/// with `error`: queued again after the retry delay, or `failed`, which the
/// history counts.
async fn record_failure(
    connection: &mut SqliteConnection,
    id: &[u8],
    attempts: i64,
    error: &str,
    now: i64,
) -> Result<AfterFailure, sqlx::Error> {
    let attempts = u32::try_from(attempts.saturating_add(1)).unwrap_or(u32::MAX);
    let next = jobs::after_failure(attempts, now);
    let (state, run_after, failed_at) = match next {
        AfterFailure::Retry { run_after } => ("queued", Some(run_after), None),
        AfterFailure::Fail => ("failed", None, Some(now)),
    };
    let stored_attempts = i64::from(attempts);
    sqlx::query!(
        "UPDATE jobs
         SET state = ?1, attempts = ?2, run_after = COALESCE(?3, run_after), error = ?4,
             failed_at = ?5, worker_id = NULL, lease_hash = NULL, leased_at = NULL,
             lease_expires_at = NULL
         WHERE id = ?6",
        state,
        stored_attempts,
        run_after,
        error,
        failed_at,
        id,
    )
    .execute(&mut *connection)
    .await?;
    if next == AfterFailure::Fail {
        job_history::count(connection, Ended::Failed, now).await?;
    }
    Ok(next)
}

/// A content hash stored as a 32-byte blob.
fn hash_from(bytes: &[u8]) -> Result<[u8; 32], sqlx::Error> {
    <[u8; 32]>::try_from(bytes)
        .map_err(|_| sqlx::Error::Decode("a content hash is not 32 bytes".into()))
}
