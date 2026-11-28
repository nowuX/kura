//! The `jobs` table (design/pipeline.md): enqueue, claim, leases, failures,
//! release and the sweep of expired leases. The rules (lease length, retry
//! delays) come from [`crate::jobs`].

use sqlx::SqliteConnection;

use common::id::Id;

use super::{Repository, id_from};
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
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Swept {
    /// Jobs queued again, after their retry delay.
    pub retried: u64,
    /// Jobs with no attempts left, now `failed`.
    pub failed: u64,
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
        Ok(enqueued)
    }

    /// Leases up to `claim.slots` due jobs of the claim's stage in one
    /// `UPDATE … RETURNING`: interactive before bulk, then taking turns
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
               ranked AS (
                   SELECT j.id, j.priority = 'bulk' AS bulk, j.queued_at,
                          COALESCE(b.leased, 0) + ROW_NUMBER() OVER (
                              PARTITION BY j.user_id ORDER BY j.priority = 'bulk', j.queued_at, j.id
                          ) AS turn
                   FROM jobs j LEFT JOIN busy b ON b.user_id IS j.user_id
                   WHERE j.state = 'queued' AND j.stage = ?1 AND j.run_after <= ?2
               )
               UPDATE jobs
               SET state = 'leased', worker_id = ?3, lease_hash = ?4, leased_at = ?2,
                   lease_expires_at = ?5
               WHERE id IN (SELECT id FROM ranked ORDER BY bulk, turn, queued_at, id LIMIT ?6)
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
    ) -> Result<AfterFailure, LeaseError> {
        let id = job_id.as_bytes().as_slice();
        let lease_hash = lease_hash.as_slice();
        let mut transaction = self.begin_write().await?;
        let attempts = sqlx::query_scalar!(
            "SELECT attempts FROM jobs
             WHERE id = ?1 AND state = 'leased' AND lease_hash = ?2 AND lease_expires_at > ?3",
            id,
            lease_hash,
            now,
        )
        .fetch_optional(&mut *transaction)
        .await?
        .ok_or(LeaseError::Expired)?;
        let next = record_failure(&mut transaction, id, attempts, error, now).await?;
        transaction.commit().await?;
        Ok(next)
    }

    /// Finishes a leased job: its row is deleted, so the content counts as
    /// done.
    ///
    /// # Errors
    ///
    /// [`LeaseError::Expired`] when the lease is no longer active, or an
    /// SQLite error.
    pub async fn complete_job(
        &self,
        job_id: Id,
        lease_hash: &[u8; 32],
        now: i64,
    ) -> Result<(), LeaseError> {
        let id = job_id.as_bytes().as_slice();
        let lease_hash = lease_hash.as_slice();
        let mut transaction = self.begin_write().await?;
        let deleted = sqlx::query!(
            "DELETE FROM jobs
             WHERE id = ?1 AND state = 'leased' AND lease_hash = ?2 AND lease_expires_at > ?3",
            id,
            lease_hash,
            now,
        )
        .execute(&mut *transaction)
        .await?
        .rows_affected();
        if deleted == 0 {
            return Err(LeaseError::Expired);
        }
        transaction.commit().await?;
        Ok(())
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
            r#"SELECT id AS "id!: Vec<u8>", attempts FROM jobs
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
                AfterFailure::Fail => swept.failed += 1,
            }
        }
        transaction.commit().await?;
        Ok(swept)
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
/// with `error`: queued again after the retry delay, or `failed`.
async fn record_failure(
    connection: &mut SqliteConnection,
    id: &[u8],
    attempts: i64,
    error: &str,
    now: i64,
) -> Result<AfterFailure, sqlx::Error> {
    let attempts = u32::try_from(attempts.saturating_add(1)).unwrap_or(u32::MAX);
    let next = jobs::after_failure(attempts, now);
    let (state, run_after) = match next {
        AfterFailure::Retry { run_after } => ("queued", Some(run_after)),
        AfterFailure::Fail => ("failed", None),
    };
    let stored_attempts = i64::from(attempts);
    sqlx::query!(
        "UPDATE jobs
         SET state = ?1, attempts = ?2, run_after = COALESCE(?3, run_after), error = ?4,
             worker_id = NULL, lease_hash = NULL, leased_at = NULL, lease_expires_at = NULL
         WHERE id = ?5",
        state,
        stored_attempts,
        run_after,
        error,
        id,
    )
    .execute(connection)
    .await?;
    Ok(next)
}

/// A content hash stored as a 32-byte blob.
fn hash_from(bytes: &[u8]) -> Result<[u8; 32], sqlx::Error> {
    <[u8; 32]>::try_from(bytes)
        .map_err(|_| sqlx::Error::Decode("a content hash is not 32 bytes".into()))
}
