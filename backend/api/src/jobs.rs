//! The job queue's rules (design/pipeline.md): stages, priorities, lease
//! length and retries. The rows live in the `jobs` table, written only by the
//! repository.

use std::time::Duration;

use http::StatusCode;

/// How long a claim's lease lasts unless the worker extends it. Provisional
/// until measured on the reference hardware.
pub const LEASE: Duration = Duration::from_secs(60);
/// Attempts a job gets before its row stays `failed`; a failure and an expired
/// lease each count one.
pub const MAX_ATTEMPTS: u32 = 3;
/// The wait before the second attempt; each later one waits four times longer.
const FIRST_RETRY_DELAY: Duration = Duration::from_secs(60);
/// The error recorded when a lease ends without an answer from its worker.
pub const LEASE_EXPIRED_ERROR: &str = "the worker stopped extending its lease";

/// The work a job does on one content. Each worker kind's token is bound to
/// its stages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Stage {
    /// Metadata, thumbnails and ThumbHash, all from one decode.
    Codec,
}

impl Stage {
    /// The name stored in `jobs.stage`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Codec => "codec",
        }
    }
}

/// Which jobs are claimed first. It comes from the credential of the upload,
/// never from the client.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Priority {
    /// Uploads signed in with a session (the web).
    Interactive,
    /// Uploads with an API key (the CLI), imports and regenerations.
    Bulk,
}

impl Priority {
    /// The name stored in `jobs.priority`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Interactive => "interactive",
            Self::Bulk => "bulk",
        }
    }
}

/// What happens to a job after a failed or expired attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AfterFailure {
    /// Queued again, not claimed before `run_after` (Unix milliseconds).
    Retry { run_after: i64 },
    /// No attempts left: the row stays `failed`.
    Fail,
}

/// The next step for a job that has now used `attempts` attempts, at `now`
/// (Unix milliseconds): another try after a delay growing fourfold each time
/// (one minute, then four), or `failed` after [`MAX_ATTEMPTS`].
#[must_use]
pub fn after_failure(attempts: u32, now: i64) -> AfterFailure {
    if attempts >= MAX_ATTEMPTS {
        return AfterFailure::Fail;
    }
    let delay = FIRST_RETRY_DELAY.saturating_mul(4_u32.saturating_pow(attempts.saturating_sub(1)));
    AfterFailure::Retry {
        run_after: now.saturating_add(millis(delay)),
    }
}

/// When a lease taken or extended at `now` (Unix milliseconds) ends.
#[must_use]
pub fn lease_expiry(now: i64) -> i64 {
    now.saturating_add(millis(LEASE))
}

fn millis(duration: Duration) -> i64 {
    i64::try_from(duration.as_millis()).unwrap_or(i64::MAX)
}

/// Why a lease operation (extend, result, fail, release) was refused.
#[derive(Debug, thiserror::Error)]
pub enum LeaseError {
    /// The lease is no longer active: it expired, was released, the job was
    /// finished or queued again, or the token is not this job's. The worker
    /// discards its work.
    #[error("the lease is no longer active")]
    Expired,
    #[error(transparent)]
    Sqlx(#[from] sqlx::Error),
}

impl LeaseError {
    /// The bare status the worker API answers with (design/errors.md).
    #[must_use]
    pub fn status(&self) -> StatusCode {
        match self {
            Self::Expired => StatusCode::CONFLICT,
            Self::Sqlx(_) => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINUTE_MS: i64 = 60_000;

    #[test]
    fn retries_wait_longer_each_time_until_the_last_attempt() {
        assert_eq!(
            after_failure(1, 0),
            AfterFailure::Retry {
                run_after: MINUTE_MS
            }
        );
        assert_eq!(
            after_failure(2, 1000),
            AfterFailure::Retry {
                run_after: 1000 + 4 * MINUTE_MS
            }
        );
        assert_eq!(after_failure(MAX_ATTEMPTS, 0), AfterFailure::Fail);
        assert_eq!(after_failure(u32::MAX, 0), AfterFailure::Fail);
    }

    #[test]
    fn a_lease_lasts_its_length() {
        assert_eq!(lease_expiry(5), 5 + 60_000);
        assert_eq!(lease_expiry(i64::MAX), i64::MAX);
    }

    #[test]
    fn an_expired_lease_is_a_conflict() {
        assert_eq!(LeaseError::Expired.status(), StatusCode::CONFLICT);
    }
}
