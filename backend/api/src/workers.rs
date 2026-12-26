//! The worker API (design/pipeline.md): workers claim jobs and report on them
//! over a Unix socket, with the token of their kind. It answers with bare
//! statuses: its only clients are Kura's own workers.

mod claims;
mod result;
mod socket;
mod speed;

pub(crate) use claims::OpenClaims;
pub use socket::bind;
pub(crate) use speed::{Processed, Speed};

use std::time::{Duration, Instant};

use axum::{
    Extension, Router,
    extract::{DefaultBodyLimit, Multipart, Request, State, multipart::MultipartRejection},
    middleware::Next,
    response::{IntoResponse, Response},
    routing::post,
};
use common::{
    bench::{Bench, Stage as BenchStage, short_hash},
    config::WorkerToken,
    id::Id,
    storage::DerivedKind,
    text::replace_control_or_bidi,
    worker::{
        ClaimRequest, ClaimResponse, FailRequest, Job, LEASE_HEADER, Lease, MAX_SLOTS,
        is_valid_worker_id,
    },
};
use http::{HeaderMap, StatusCode, header};

use self::result::Delivery;
use crate::{
    accounts::{auth::now_ms, token::Secret},
    app::{AppState, BODY_LIMIT},
    background,
    error::ApiError,
    events,
    extract::{Json, Path},
    jobs::{self, AfterFailure, LeaseError, Stage},
    middleware,
    repository::{Claim, CodecOutcome, FailedJob, StoredResult},
};

/// Longest wait between two looks at the queue, so a change of the clock
/// cannot leave a claim asleep past a job's due time for long.
const LONGEST_WAIT: Duration = Duration::from_secs(60);
/// Shortest one, so a job about to be due never makes a claim spin.
const SHORTEST_WAIT: Duration = Duration::from_millis(10);
/// Longest `/fail` error stored, in bytes of UTF-8.
const MAX_ERROR_BYTES: usize = 1024;
/// Longest camera name stored, in characters.
const MAX_CAMERA_CHARS: usize = 128;

/// State of the worker API. Cheap to clone.
#[derive(Debug, Clone)]
struct Workers {
    state: AppState,
    /// BLAKE3 of the `codec` token: hashes compare in constant time.
    codec_token: blake3::Hash,
}

/// The kind of worker a request comes from, by its token; it bounds the stages
/// the worker may touch.
#[derive(Debug, Clone, Copy)]
struct WorkerKind {
    stage: Stage,
}

/// Every route of the worker API, all behind a worker token.
pub fn router(state: AppState, codec_token: &WorkerToken) -> Router {
    let workers = Workers {
        state,
        codec_token: blake3::hash(codec_token.as_str().as_bytes()),
    };
    Router::new()
        .route("/internal/v1/jobs/claim", post(claim))
        .route("/internal/v1/jobs/{id}/extend", post(extend))
        .route("/internal/v1/jobs/{id}/fail", post(fail))
        .route("/internal/v1/jobs/{id}/release", post(release))
        .layer(DefaultBodyLimit::max(BODY_LIMIT))
        .merge(
            Router::new()
                .route("/internal/v1/jobs/{id}/result", post(result))
                .layer(DefaultBodyLimit::max(result::BODY_LIMIT)),
        )
        .fallback(|| async { StatusCode::NOT_FOUND })
        .layer(axum::middleware::from_fn_with_state(
            workers.clone(),
            authenticate,
        ))
        .layer(middleware::catch_panic_bare())
        .with_state(workers)
}

async fn authenticate(
    State(workers): State<Workers>,
    mut request: Request,
    next: Next,
) -> Response {
    let token = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "));
    let Some(token) = token else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    if blake3::hash(token.as_bytes()) != workers.codec_token {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    request.extensions_mut().insert(WorkerKind {
        stage: Stage::Codec,
    });
    next.run(request).await
}

/// Answers with up to `slots` jobs, waiting until there is one. While `api`
/// is stopping it answers `503`, open claims included.
async fn claim(
    State(workers): State<Workers>,
    Extension(kind): Extension<WorkerKind>,
    request: Result<Json<ClaimRequest>, ApiError>,
) -> Result<Json<ClaimResponse>, StatusCode> {
    let Json(request) = request.map_err(|error| error.status())?;
    if !is_valid_worker_id(&request.worker_id) || !(1..=MAX_SLOTS).contains(&request.slots) {
        return Err(StatusCode::BAD_REQUEST);
    }
    let mut stopping = workers.state.stopping();
    if *stopping.borrow() {
        return Err(StatusCode::SERVICE_UNAVAILABLE);
    }
    let _open = workers
        .state
        .open_claims()
        .open(&request.worker_id, request.slots)
        .ok_or(StatusCode::TOO_MANY_REQUESTS)?;
    let repository = workers.state.repository();
    loop {
        if *stopping.borrow() {
            return Err(StatusCode::SERVICE_UNAVAILABLE);
        }
        // Listening before looking, so a job queued in between is not missed.
        let mut queued = std::pin::pin!(repository.job_queued());
        queued.as_mut().enable();
        let jobs = lease_jobs(&workers.state, kind, &request).await?;
        if !jobs.is_empty() {
            return Ok(Json(ClaimResponse { jobs }));
        }
        let due = repository.next_due(kind.stage).await.map_err(internal)?;
        let wait = due.map_or(LONGEST_WAIT, |due| {
            let millis = u64::try_from(due.saturating_sub(now_ms())).unwrap_or(0);
            Duration::from_millis(millis).clamp(SHORTEST_WAIT, LONGEST_WAIT)
        });
        tokio::select! {
            () = queued => {}
            () = tokio::time::sleep(wait) => {}
            _ = stopping.wait_for(|stopping| *stopping) => {}
        }
    }
}

/// Leases due jobs under one new lease token.
async fn lease_jobs(
    state: &AppState,
    kind: WorkerKind,
    request: &ClaimRequest,
) -> Result<Vec<Job>, StatusCode> {
    let repository = state.repository();
    let lease = Secret::generate();
    let now = now_ms();
    let claimed = repository
        .claim_jobs(Claim {
            stage: kind.stage,
            worker_id: &request.worker_id,
            slots: request.slots,
            lease_hash: &lease.hash(),
            now,
        })
        .await
        .map_err(internal)?;
    let mut jobs = Vec::with_capacity(claimed.len());
    for job in claimed {
        let source = repository
            .job_source(&job.content_hash)
            .await
            .map_err(internal)?;
        let Some(source) = source else {
            tracing::error!(job = %job.id, "a job's content has no original");
            let error = "the content has no original";
            if let Err(error) = repository.fail_job(job.id, &lease.hash(), error, now).await {
                tracing::error!(job = %job.id, %error, "could not fail it");
            }
            continue;
        };
        jobs.push(Job {
            id: job.id,
            lease: Lease::new(lease.expose()),
            lease_ms: millis(jobs::LEASE),
            key: source.key,
            format: source.format,
            job_deadline_ms: millis(state.limits().job_deadline),
            max_image_pixels: state.upload_limits().max_image_pixels,
        });
    }
    Ok(jobs)
}

async fn extend(
    State(workers): State<Workers>,
    Path(id): Path<Id>,
    headers: HeaderMap,
) -> Result<StatusCode, StatusCode> {
    let lease = lease(&headers)?;
    workers
        .state
        .repository()
        .extend_lease(id, &lease.hash(), now_ms())
        .await
        .map_err(refused)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn release(
    State(workers): State<Workers>,
    Path(id): Path<Id>,
    headers: HeaderMap,
) -> Result<StatusCode, StatusCode> {
    let lease = lease(&headers)?;
    workers
        .state
        .repository()
        .release_job(id, &lease.hash(), now_ms())
        .await
        .map_err(refused)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn fail(
    State(workers): State<Workers>,
    Path(id): Path<Id>,
    headers: HeaderMap,
    request: Result<Json<FailRequest>, ApiError>,
) -> Result<StatusCode, StatusCode> {
    let lease = lease(&headers)?;
    let Json(request) = request.map_err(|error| error.status())?;
    let error = clean_error(&request.error);
    let FailedJob { content_hash, next } = workers
        .state
        .repository()
        .fail_job(id, &lease.hash(), &error, now_ms())
        .await
        .map_err(refused)?;
    tracing::warn!(job = %id, %error, ?next, "a job failed");
    if next == AfterFailure::Fail {
        events::content_changed(&workers.state, &content_hash).await;
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Stages timed while storing a result.
#[derive(Clone, Copy, Debug)]
enum ResultStage {
    StoreDerived,
    DbComplete,
}

impl BenchStage for ResultStage {
    type Slots = [u64; 2];

    fn index(self) -> usize {
        match self {
            Self::StoreDerived => 0,
            Self::DbComplete => 1,
        }
    }
}

/// Stores a result. It goes on in its own task, so a worker that hangs up
/// meanwhile leaves no derived file without its content.
async fn result(
    State(workers): State<Workers>,
    Path(id): Path<Id>,
    headers: HeaderMap,
    body: Result<Multipart, MultipartRejection>,
) -> Result<StatusCode, StatusCode> {
    let bench = Bench::<ResultStage>::start();
    let lease = lease(&headers)?;
    let body = body.map_err(|rejection| rejection.status())?;
    let delivery = result::read(body).await?;
    tokio::spawn(store_result(
        workers.state,
        id,
        lease.hash(),
        delivery,
        bench,
    ))
    .await
    .map_err(internal)??;
    Ok(StatusCode::NO_CONTENT)
}

/// Links a result's derived files, commits it and deletes the files it
/// replaced, all while the writer connection is held, and only if the lease is
/// still active and the disk above the free-space reserve, so a rejected
/// result leaves nothing behind.
async fn store_result(
    state: AppState,
    id: Id,
    lease_hash: [u8; 32],
    delivery: Delivery,
    mut bench: Bench<ResultStage>,
) -> Result<(), StatusCode> {
    let Delivery {
        result,
        thumb,
        preview,
    } = delivery;
    let camera = result.camera.as_deref().and_then(clean_camera);
    let store = state.store();
    let mut writer = bench
        .measure_async(ResultStage::DbComplete, state.repository().result_writer())
        .await
        .map_err(internal)?;
    let job = bench
        .measure_async(
            ResultStage::DbComplete,
            writer.begin_result(id, &lease_hash, now_ms()),
        )
        .await
        .map_err(refused)?;
    // After the lease, so a result for a lost lease gets `409` and is discarded.
    above_reserve(&state).await?;
    let thumb_key = bench
        .measure_async(
            ResultStage::StoreDerived,
            store.put_derived(DerivedKind::Thumb, result.thumb.extension(), thumb),
        )
        .await
        .map_err(internal)?;
    let preview_key = bench
        .measure_async(
            ResultStage::StoreDerived,
            store.put_derived(DerivedKind::Preview, result.preview.extension(), preview),
        )
        .await
        .map_err(internal)?;
    let StoredResult {
        content_hash,
        format,
        leased_at,
        replaced,
    } = bench
        .measure_async(
            ResultStage::DbComplete,
            job.complete(CodecOutcome {
                thumb_key: &thumb_key,
                preview_key: &preview_key,
                thumbhash: &result.thumbhash,
                camera: camera.as_deref(),
            }),
        )
        .await
        .map_err(internal)?;
    // 0 when the clock went back.
    let took = u64::try_from(now_ms().saturating_sub(leased_at)).unwrap_or(0);
    let took = Duration::from_millis(took);
    state.processed().add(format, took, Instant::now());
    background::delete_derived(store, &replaced).await;
    drop(writer);
    events::content_changed(&state, &content_hash).await;
    bench.emit_with(|slots, total_us| {
        tracing::info!(
            target: "bench",
            job_id = %id,
            content_hash = %short_hash(&content_hash),
            store_derived_us = slots[ResultStage::StoreDerived.index()],
            db_complete_us = slots[ResultStage::DbComplete.index()],
            total_us,
            "bench.result"
        );
    });
    Ok(())
}

/// `503` while the data disk's actual free space is below `min_free_space`,
/// without subtracting the uploads in progress: the worker retries later, so
/// derived files never eat the space that keeps SQLite writing.
async fn above_reserve(state: &AppState) -> Result<(), StatusCode> {
    let measure = {
        let state = state.clone();
        tokio::task::spawn_blocking(move || state.store().free_space())
    };
    let free_space = measure.await.map_err(internal)?.map_err(internal)?;
    let min_free_space = state.upload_limits().min_free_space;
    if free_space < min_free_space {
        tracing::warn!(
            free_space,
            min_free_space,
            "a result was refused: the data disk is below the free-space reserve; processing is paused"
        );
        return Err(StatusCode::SERVICE_UNAVAILABLE);
    }
    Ok(())
}

/// The lease token of a request about a job; `400` without a well-formed one.
fn lease(headers: &HeaderMap) -> Result<Secret, StatusCode> {
    headers
        .get(LEASE_HEADER)
        .and_then(|value| value.to_str().ok())
        .and_then(Secret::parse)
        .ok_or(StatusCode::BAD_REQUEST)
}

fn refused(error: LeaseError) -> StatusCode {
    match error {
        LeaseError::Expired => error.status(),
        LeaseError::Sqlx(error) => internal(error),
    }
}

fn internal(error: impl std::fmt::Display) -> StatusCode {
    ApiError::internal(error).status()
}

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

/// A `/fail` error as stored: it can echo bytes from the file, so control and
/// bidirectional override characters become `_`, cut to 1 KiB.
fn clean_error(error: &str) -> String {
    let mut cleaned: String = error
        .chars()
        .take(MAX_ERROR_BYTES)
        .map(replace_control_or_bidi)
        .collect();
    let mut end = MAX_ERROR_BYTES.min(cleaned.len());
    while !cleaned.is_char_boundary(end) {
        end -= 1;
    }
    cleaned.truncate(end);
    cleaned
}

/// A camera name as stored: control and bidirectional override characters
/// become `_`, cut to 128 characters; nothing left is no camera.
fn clean_camera(camera: &str) -> Option<String> {
    let cleaned: String = camera
        .trim()
        .chars()
        .take(MAX_CAMERA_CHARS)
        .map(replace_control_or_bidi)
        .collect();
    (!cleaned.is_empty()).then_some(cleaned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_are_cleaned_and_cut() {
        assert_eq!(clean_error("a\u{1b}[31m\nb\u{202E}c"), "a_[31m_b_c");
        assert_eq!(clean_error(&"x".repeat(2000)).len(), 1024);
        let cut = clean_error(&format!("x{}", "é".repeat(1000)));
        assert_eq!(cut.len(), 1023, "cut at a character boundary");
    }

    #[test]
    fn cameras_are_cleaned_and_cut() {
        assert_eq!(clean_camera("  Canon EOS R5 "), Some("Canon EOS R5".into()));
        assert_eq!(clean_camera("a\u{0}\u{2066}b"), Some("a__b".into()));
        assert_eq!(clean_camera(" \n "), None);
        let cut = clean_camera(&"é".repeat(200)).expect("a name");
        assert_eq!(cut.chars().count(), 128);
    }
}
