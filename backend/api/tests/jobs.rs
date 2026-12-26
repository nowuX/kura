//! The job queue through the repository: enqueue, claim order, leases,
//! retries, release, completion and the sweep of expired leases.

use std::path::PathBuf;

use api::{
    accounts::token::Secret,
    jobs::{AfterFailure, LEASE, LEASE_EXPIRED_ERROR, LeaseError, MAX_ATTEMPTS, Priority, Stage},
    repository::{Claim, ClaimedJob, CodecOutcome, Enqueued, NewJob, Repository, Retry, Swept},
};
use common::{id::Id, storage::Key};
use http::StatusCode;
use sqlx::{Connection, SqliteConnection, sqlite::SqliteConnectOptions};

const T0: i64 = 1_800_000_000_000;
const MINUTE_MS: i64 = 60_000;
const HOUR_MS: i64 = 60 * MINUTE_MS;
const LEASE_MS: i64 = 60_000;

/// `state, attempts, run_after, error, worker_id` as read back.
type StoredRow = (String, i64, i64, Option<String>, Option<String>);

struct Queue {
    repository: Repository,
    data: PathBuf,
}

/// One job row as stored.
#[derive(Debug, PartialEq, Eq)]
struct Row {
    state: String,
    attempts: i64,
    run_after: i64,
    error: Option<String>,
    worker_id: Option<String>,
}

impl Queue {
    async fn new() -> Self {
        let data = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("jobs-{}", Id::generate()));
        let repository = Repository::open(&data).await.expect("open the database");
        Self { repository, data }
    }

    async fn connection(&self) -> SqliteConnection {
        let options = SqliteConnectOptions::new().filename(self.data.join("db/kura.sqlite"));
        SqliteConnection::connect_with(&options)
            .await
            .expect("connect")
    }

    async fn user(&self, name: &str) -> Id {
        let id = Id::generate();
        sqlx::query(
            "INSERT INTO users (id, name, name_key, password_hash, created_at) VALUES (?, ?, ?, 'x', 0)",
        )
        .bind(id.as_bytes().as_slice())
        .bind(name)
        .bind(name)
        .execute(&mut self.connection().await)
        .await
        .expect("insert a user");
        id
    }

    async fn enqueue(
        &self,
        content: u8,
        user_id: Option<Id>,
        priority: Priority,
        now: i64,
    ) -> Enqueued {
        let mut connection = self.connection().await;
        sqlx::query("INSERT OR IGNORE INTO contents (hash, format) VALUES (?, 'jpeg')")
            .bind([content; 32].as_slice())
            .execute(&mut connection)
            .await
            .expect("insert the content");
        // Claims take only contents with an asset not marked for purge.
        sqlx::query(
            "INSERT OR IGNORE INTO users (id, name, name_key, password_hash, created_at)
             VALUES (zeroblob(16), 'assets', 'assets', 'x', 0)",
        )
        .execute(&mut connection)
        .await
        .expect("insert the assets' user");
        sqlx::query(
            "INSERT OR IGNORE INTO assets (id, user_id, content_hash, key, file_name, search_text,
                 size, width, height, uploaded_at, captured_at, captured_at_file)
             VALUES (?1, zeroblob(16), ?2, ?3, 'a.jpg', 'a.jpg', 1, 2, 3, 0,
                 '2024-06-15T10:30:05.250', '2024-06-15T10:30:05.250')",
        )
        .bind([content; 16].as_slice())
        .bind([content; 32].as_slice())
        .bind(format!("library/u/{content}.jpg"))
        .execute(&mut connection)
        .await
        .expect("insert an asset");
        self.repository
            .enqueue_job(NewJob {
                id: Id::generate(),
                content_hash: &[content; 32],
                stage: Stage::Codec,
                user_id,
                priority,
                now,
            })
            .await
            .expect("enqueue")
    }

    async fn claim(&self, slots: u32, lease: &Secret, now: i64) -> Vec<ClaimedJob> {
        self.repository
            .claim_jobs(Claim {
                stage: Stage::Codec,
                worker_id: "host-a1b2",
                slots,
                lease_hash: &lease.hash(),
                now,
            })
            .await
            .expect("claim")
    }

    /// The contents of the jobs one claim leased, sorted: a claim's jobs
    /// have no order among themselves.
    async fn claim_contents(&self, slots: u32, now: i64) -> Vec<u8> {
        let mut contents: Vec<u8> = self
            .claim(slots, &Secret::generate(), now)
            .await
            .iter()
            .map(|job| job.content_hash[0])
            .collect();
        contents.sort_unstable();
        contents
    }

    /// Delivers a result for a job.
    async fn complete(&self, id: Id, lease_hash: &[u8; 32], now: i64) -> Result<(), LeaseError> {
        let mut writer = self.repository.result_writer().await?;
        let job = writer.begin_result(id, lease_hash, now).await?;
        job.complete(CodecOutcome {
            thumb_key: &Key::parse("derived/thumbs/a").expect("key"),
            preview_key: &Key::parse("derived/previews/a").expect("key"),
            thumbhash: &[1],
            camera: None,
        })
        .await?;
        Ok(())
    }

    async fn row(&self, content: u8) -> Option<Row> {
        let row: Option<StoredRow> = sqlx::query_as(
            "SELECT state, attempts, run_after, error, worker_id FROM jobs WHERE content_hash = ?",
        )
        .bind([content; 32].as_slice())
        .fetch_optional(&mut self.connection().await)
        .await
        .expect("read the row");
        row.map(|(state, attempts, run_after, error, worker_id)| Row {
            state,
            attempts,
            run_after,
            error,
            worker_id,
        })
    }

    /// The job history: each hour with its photos, videos and failed jobs.
    async fn history(&self) -> Vec<(i64, i64, i64, i64)> {
        sqlx::query_as("SELECT hour, photos, videos, failed FROM job_history ORDER BY hour")
            .fetch_all(&mut self.connection().await)
            .await
            .expect("read the history")
    }

    async fn failed_at(&self, content: u8) -> Option<i64> {
        sqlx::query_scalar("SELECT failed_at FROM jobs WHERE content_hash = ?")
            .bind([content; 32].as_slice())
            .fetch_one(&mut self.connection().await)
            .await
            .expect("read the row")
    }
}

fn expired(result: Result<impl std::fmt::Debug, LeaseError>) {
    match result {
        Err(error @ LeaseError::Expired) => {
            assert_eq!(
                error.status(),
                StatusCode::CONFLICT,
                "the worker API answers 409"
            );
        }
        other => panic!("expected an expired lease, got {other:?}"),
    }
}

#[tokio::test]
async fn a_content_has_one_row_per_stage() {
    let queue = Queue::new().await;
    let first = queue.user("first").await;
    let second = queue.user("second").await;
    assert_eq!(
        queue.enqueue(1, Some(first), Priority::Bulk, T0).await,
        Enqueued::New
    );
    assert_eq!(
        queue
            .enqueue(1, Some(second), Priority::Interactive, T0 + 1)
            .await,
        Enqueued::Existing
    );
    let (user_id, priority, queued_at): (Vec<u8>, String, i64) =
        sqlx::query_as("SELECT user_id, priority, queued_at FROM jobs")
            .fetch_one(&mut queue.connection().await)
            .await
            .expect("the only row");
    assert_eq!(
        (user_id.as_slice(), priority.as_str(), queued_at),
        (first.as_bytes().as_slice(), "bulk", T0),
        "the existing row is shared unchanged"
    );
}

#[tokio::test]
async fn a_claim_leases_at_most_its_free_slots() {
    let queue = Queue::new().await;
    for content in 1..=3 {
        queue
            .enqueue(content, None, Priority::Bulk, T0 + i64::from(content))
            .await;
    }
    assert_eq!(
        queue.claim_contents(0, T0 + 10).await,
        Vec::<u8>::new(),
        "nothing to claim"
    );
    let lease = Secret::generate();
    let jobs = queue.claim(2, &lease, T0 + 10).await;
    assert_eq!(jobs.len(), 2);
    assert!(
        jobs.iter()
            .all(|job| job.lease_expires_at == T0 + 10 + LEASE_MS)
    );
    assert_eq!(LEASE.as_millis(), 60_000);
    let row = queue.row(jobs[0].content_hash[0]).await.expect("row");
    assert_eq!(
        (row.state.as_str(), row.worker_id.as_deref()),
        ("leased", Some("host-a1b2"))
    );
    assert_eq!(
        queue.claim_contents(5, T0 + 10).await,
        [3],
        "leased jobs are not claimed again"
    );
    assert_eq!(
        queue.claim_contents(5, T0 + 10).await,
        Vec::<u8>::new(),
        "nothing to claim"
    );
}

#[tokio::test]
async fn interactive_jobs_are_claimed_before_bulk_ones() {
    let queue = Queue::new().await;
    queue.enqueue(1, None, Priority::Bulk, T0).await;
    queue.enqueue(2, None, Priority::Interactive, T0 + 1).await;
    queue.enqueue(3, None, Priority::Bulk, T0 + 2).await;
    queue.enqueue(4, None, Priority::Interactive, T0 + 3).await;
    assert_eq!(queue.claim_contents(1, T0 + 10).await, [2]);
    assert_eq!(queue.claim_contents(2, T0 + 10).await, [1, 4]);
    assert_eq!(queue.claim_contents(2, T0 + 10).await, [3]);
}

#[tokio::test]
async fn claims_take_turns_between_users() {
    let queue = Queue::new().await;
    let busy = queue.user("busy").await;
    let other = queue.user("other").await;
    // A large drop from one user, then one file from another.
    for content in 1..=4 {
        queue
            .enqueue(
                content,
                Some(busy),
                Priority::Interactive,
                T0 + i64::from(content),
            )
            .await;
    }
    queue
        .enqueue(10, Some(other), Priority::Interactive, T0 + 100)
        .await;
    queue
        .enqueue(11, Some(other), Priority::Interactive, T0 + 101)
        .await;
    assert_eq!(
        queue.claim_contents(2, T0 + 200).await,
        [1, 10],
        "one job each before a second one for anyone"
    );
    assert_eq!(queue.claim_contents(1, T0 + 200).await, [2]);
    assert_eq!(
        queue.claim_contents(1, T0 + 200).await,
        [11],
        "the user with fewer leased jobs goes first"
    );
    assert_eq!(queue.claim_contents(5, T0 + 200).await, [3, 4]);
}

#[tokio::test]
async fn regenerations_take_their_own_turn() {
    let queue = Queue::new().await;
    let user = queue.user("user").await;
    queue.enqueue(1, None, Priority::Bulk, T0).await;
    queue.enqueue(2, None, Priority::Bulk, T0 + 1).await;
    queue.enqueue(3, Some(user), Priority::Bulk, T0 + 2).await;
    assert_eq!(queue.claim_contents(1, T0 + 10).await, [1]);
    assert_eq!(queue.claim_contents(1, T0 + 10).await, [3]);
    assert_eq!(queue.claim_contents(1, T0 + 10).await, [2]);
}

#[tokio::test]
async fn a_claim_looks_past_the_jobs_it_cannot_take() {
    let queue = Queue::new().await;
    let user = queue.user("user").await;
    for taker in [Some(user), None] {
        // Ahead in the line: more than the claim's slots, not due yet, and one
        // whose only asset is being purged.
        for content in 1..=3 {
            queue
                .enqueue(content, taker, Priority::Interactive, T0 + 1000)
                .await;
        }
        queue.enqueue(4, taker, Priority::Bulk, T0).await;
        queue.enqueue(5, taker, Priority::Bulk, T0 + 1).await;
        let mut connection = queue.connection().await;
        sqlx::query("UPDATE assets SET purging = 1 WHERE content_hash = ?")
            .bind([4; 32].as_slice())
            .execute(&mut connection)
            .await
            .expect("mark for purge");
        assert_eq!(queue.claim_contents(1, T0 + 10).await, [5], "{taker:?}");
        for table in ["DELETE FROM jobs", "DELETE FROM assets"] {
            sqlx::query(table)
                .execute(&mut connection)
                .await
                .expect("start again");
        }
    }
}

#[tokio::test]
async fn an_active_lease_is_extended_and_an_expired_one_is_refused() {
    let queue = Queue::new().await;
    queue.enqueue(1, None, Priority::Bulk, T0).await;
    let lease = Secret::generate();
    let job = queue.claim(1, &lease, T0).await[0];
    let extended = queue
        .repository
        .extend_lease(job.id, &lease.hash(), T0 + 50_000)
        .await
        .expect("extend");
    assert_eq!(extended, T0 + 50_000 + LEASE_MS);
    expired(
        queue
            .repository
            .extend_lease(job.id, &Secret::generate().hash(), T0 + 50_000)
            .await,
    );
    expired(
        queue
            .repository
            .extend_lease(job.id, &lease.hash(), extended)
            .await,
    );
    expired(queue.complete(job.id, &lease.hash(), extended).await);
    expired(
        queue
            .repository
            .release_job(job.id, &lease.hash(), extended)
            .await,
    );
    expired(
        queue
            .repository
            .fail_job(job.id, &lease.hash(), "too late", extended)
            .await,
    );
    assert_eq!(
        queue.row(1).await.expect("row").state,
        "leased",
        "until the sweep ends it"
    );
}

#[tokio::test]
async fn a_claim_spanning_both_priorities_still_takes_turns() {
    let queue = Queue::new().await;
    let busy = queue.user("busy").await;
    let other = queue.user("other").await;
    queue.enqueue(1, Some(busy), Priority::Bulk, T0).await;
    queue
        .enqueue(2, Some(busy), Priority::Interactive, T0 + 1)
        .await;
    queue.enqueue(3, Some(other), Priority::Bulk, T0 + 2).await;
    assert_eq!(
        queue.claim_contents(2, T0 + 10).await,
        [2, 3],
        "the interactive job counts as the busy user's turn"
    );
}

#[tokio::test]
async fn a_release_requeues_at_once_without_counting_an_attempt() {
    let queue = Queue::new().await;
    queue.enqueue(1, None, Priority::Bulk, T0).await;
    let lease = Secret::generate();
    let job = queue.claim(1, &lease, T0).await[0];
    queue
        .repository
        .release_job(job.id, &lease.hash(), T0 + 5)
        .await
        .expect("release");
    let row = queue.row(1).await.expect("row");
    assert_eq!(
        row,
        Row {
            state: "queued".into(),
            attempts: 0,
            run_after: T0 + 5,
            error: None,
            worker_id: None,
        }
    );
    expired(
        queue
            .repository
            .release_job(job.id, &lease.hash(), T0 + 6)
            .await,
    );
    assert_eq!(queue.claim_contents(1, T0 + 6).await, [1]);
}

#[tokio::test]
async fn failures_retry_with_growing_delays_then_stay_failed() {
    let queue = Queue::new().await;
    queue.enqueue(1, None, Priority::Bulk, T0).await;
    let mut now = T0;
    let mut delays = Vec::new();
    for attempt in 1..=MAX_ATTEMPTS {
        let lease = Secret::generate();
        let job = queue.claim(1, &lease, now).await[0];
        let next = queue
            .repository
            .fail_job(job.id, &lease.hash(), "decode failed", now)
            .await
            .expect("fail");
        assert_eq!(next.content_hash, job.content_hash);
        let next = next.next;
        let row = queue.row(1).await.expect("row");
        assert_eq!(row.attempts, i64::from(attempt));
        assert_eq!(row.error.as_deref(), Some("decode failed"));
        expired(
            queue
                .repository
                .fail_job(job.id, &lease.hash(), "again", now)
                .await,
        );
        match next {
            AfterFailure::Retry { run_after } => {
                assert_eq!((row.state.as_str(), row.run_after), ("queued", run_after));
                assert_eq!(queue.failed_at(1).await, None, "it may still work");
                delays.push(run_after - now);
                assert!(
                    queue
                        .claim(1, &Secret::generate(), run_after - 1)
                        .await
                        .is_empty(),
                    "not before its delay"
                );
                now = run_after;
            }
            AfterFailure::Fail => {
                assert_eq!(attempt, MAX_ATTEMPTS);
                assert_eq!(row.state, "failed");
                assert_eq!(queue.failed_at(1).await, Some(now));
            }
        }
    }
    assert_eq!(delays, [MINUTE_MS, 4 * MINUTE_MS]);
    assert!(
        queue
            .claim(1, &Secret::generate(), now + 60 * MINUTE_MS)
            .await
            .is_empty(),
        "a failed row is never claimed"
    );
}

#[tokio::test]
async fn a_completed_job_leaves_no_row() {
    let queue = Queue::new().await;
    queue.enqueue(1, None, Priority::Interactive, T0).await;
    let lease = Secret::generate();
    let job = queue.claim(1, &lease, T0).await[0];
    queue
        .complete(job.id, &lease.hash(), T0 + 1)
        .await
        .expect("complete");
    assert_eq!(queue.row(1).await, None);
    expired(queue.complete(job.id, &lease.hash(), T0 + 2).await);
}

#[tokio::test]
async fn the_sweep_requeues_expired_leases_and_counts_an_attempt() {
    let queue = Queue::new().await;
    queue.enqueue(1, None, Priority::Bulk, T0).await;
    queue.enqueue(2, None, Priority::Bulk, T0 + 1).await;
    let stale = Secret::generate();
    let stale_job = queue.claim(1, &stale, T0).await[0];
    let fresh = Secret::generate();
    let fresh_job = queue.claim(1, &fresh, T0 + 30_000).await[0];
    let swept = queue
        .repository
        .sweep_expired_leases(T0 + LEASE_MS)
        .await
        .expect("sweep");
    assert_eq!(
        swept,
        Swept {
            retried: 1,
            failed: vec![]
        }
    );
    let row = queue.row(1).await.expect("row");
    assert_eq!(
        row,
        Row {
            state: "queued".into(),
            attempts: 1,
            run_after: T0 + LEASE_MS + MINUTE_MS,
            error: Some(LEASE_EXPIRED_ERROR.into()),
            worker_id: None,
        }
    );
    assert_eq!(
        queue.row(2).await.expect("row").state,
        "leased",
        "an active lease stays"
    );
    expired(
        queue
            .complete(stale_job.id, &stale.hash(), T0 + LEASE_MS)
            .await,
    );
    queue
        .complete(fresh_job.id, &fresh.hash(), T0 + LEASE_MS)
        .await
        .expect("the active lease still completes");
}

#[tokio::test]
async fn a_job_whose_leases_keep_expiring_ends_failed() {
    let queue = Queue::new().await;
    queue.enqueue(1, None, Priority::Bulk, T0).await;
    let mut now = T0;
    for _ in 0..MAX_ATTEMPTS {
        let job = queue.claim(1, &Secret::generate(), now).await;
        assert_eq!(job.len(), 1);
        now = job[0].lease_expires_at;
        queue
            .repository
            .sweep_expired_leases(now)
            .await
            .expect("sweep");
        now = queue.row(1).await.expect("row").run_after.max(now);
    }
    let row = queue.row(1).await.expect("row");
    assert_eq!(
        (row.state.as_str(), row.attempts, row.error.as_deref()),
        ("failed", i64::from(MAX_ATTEMPTS), Some(LEASE_EXPIRED_ERROR))
    );
    assert_eq!(queue.failed_at(1).await, Some(now));
}

#[tokio::test]
async fn a_retried_job_is_as_new_with_its_priority_and_user() {
    let queue = Queue::new().await;
    let ana = queue.user("ana").await;
    queue.enqueue(1, Some(ana), Priority::Interactive, T0).await;
    sqlx::query(
        "UPDATE jobs SET state = 'failed', attempts = 3, error = 'x', failed_at = ?1, run_after = ?1",
    )
    .bind(T0 + MINUTE_MS)
    .execute(&mut queue.connection().await)
    .await
    .expect("a failed job");

    let now = T0 + 10 * MINUTE_MS;
    queue
        .repository
        .retry_jobs(&Retry::AllFailed, now)
        .await
        .expect("retry");
    let row = queue.row(1).await.expect("row");
    let expected = Row {
        state: "queued".to_owned(),
        attempts: 0,
        run_after: now,
        error: None,
        worker_id: None,
    };
    assert_eq!(row, expected);
    assert_eq!(queue.failed_at(1).await, None);
    let kept: (Vec<u8>, String, i64) =
        sqlx::query_as("SELECT user_id, priority, queued_at FROM jobs")
            .fetch_one(&mut queue.connection().await)
            .await
            .expect("read the row");
    assert_eq!(
        kept,
        (ana.as_bytes().to_vec(), "interactive".to_owned(), now)
    );
    assert_eq!(queue.claim_contents(1, now).await, [1], "due at once");
}

#[tokio::test]
async fn each_result_counts_once_in_its_hour() {
    let queue = Queue::new().await;
    let hour = T0 - T0.rem_euclid(HOUR_MS);
    let ends = [
        (1, hour),
        (2, hour + HOUR_MS - 1),
        (3, hour + 1),
        (1, hour + HOUR_MS),
    ];
    for (content, now) in ends {
        // The first content comes again, reprocessed.
        queue.enqueue(content, None, Priority::Bulk, now).await;
        if content == 3 {
            sqlx::query("UPDATE contents SET format = 'mov' WHERE hash = ?")
                .bind([content; 32].as_slice())
                .execute(&mut queue.connection().await)
                .await
                .expect("make it a video");
        }
        let lease = Secret::generate();
        let job = queue.claim(1, &lease, now).await[0];
        queue
            .complete(job.id, &lease.hash(), now)
            .await
            .expect("complete");
        expired(queue.complete(job.id, &lease.hash(), now).await);
    }
    assert_eq!(
        queue.history().await,
        [(hour, 2, 1, 0), (hour + HOUR_MS, 1, 0, 0)]
    );
}

#[tokio::test]
async fn a_failed_job_counts_once_when_no_attempt_is_left() {
    let queue = Queue::new().await;
    for content in [1, 2] {
        let mut now = T0;
        queue.enqueue(content, None, Priority::Bulk, now).await;
        for attempt in 1..=MAX_ATTEMPTS {
            let before = queue.history().await;
            let lease = Secret::generate();
            let job = queue.claim(1, &lease, now).await[0];
            // One is reported by its worker, the other loses its leases.
            if content == 1 {
                let hash = lease.hash();
                let failed = queue.repository.fail_job(job.id, &hash, "x", now);
                failed.await.expect("fail");
            } else {
                now = job.lease_expires_at;
                let swept = queue.repository.sweep_expired_leases(now);
                swept.await.expect("sweep");
            }
            let row = queue.row(content).await.expect("row");
            if attempt < MAX_ATTEMPTS {
                assert_eq!(row.state, "queued");
                assert_eq!(queue.history().await, before, "it may still work");
            } else {
                assert_eq!(row.state, "failed");
            }
            now = row.run_after.max(now);
        }
        let total: i64 = queue.history().await.iter().map(|hour| hour.3).sum();
        assert_eq!(total, i64::from(content), "content {content}");
    }
    let processed: i64 = queue.history().await.iter().map(|h| h.1 + h.2).sum();
    assert_eq!(processed, 0, "a failure processes nothing");
}

#[tokio::test]
async fn an_end_that_is_not_stored_does_not_count() {
    let queue = Queue::new().await;
    queue.enqueue(1, None, Priority::Bulk, T0).await;
    sqlx::raw_sql(
        "UPDATE jobs SET attempts = 2;
         CREATE TRIGGER no_result BEFORE DELETE ON jobs
             BEGIN SELECT RAISE(ABORT, 'no'); END;
         CREATE TRIGGER no_count AFTER INSERT ON job_history
             BEGIN SELECT RAISE(ABORT, 'no'); END;",
    )
    .execute(&mut queue.connection().await)
    .await
    .expect("make every end fail");
    let lease = Secret::generate();
    let job = queue.claim(1, &lease, T0).await[0];
    let completed = queue.complete(job.id, &lease.hash(), T0).await;
    assert!(
        matches!(completed, Err(LeaseError::Sqlx(_))),
        "{completed:?}"
    );
    // Nor is an end stored that could not be counted.
    let hash = lease.hash();
    let failed = queue.repository.fail_job(job.id, &hash, "x", T0);
    failed.await.expect_err("not counted");
    assert_eq!(queue.row(1).await.expect("row").state, "leased");
    assert_eq!(queue.history().await, []);
}
