//! The jobs panel (design/api.md#admin). Every route here is behind
//! [`crate::accounts::auth::owner_only`], and shows neither asset ids nor
//! links to other users' photos.

use std::{
    collections::{BTreeMap, BTreeSet},
    time::{Duration, Instant},
};

use axum::{
    Extension,
    extract::State,
    response::{IntoResponse, Response},
};
use common::{api::AssetType, id::Id};
use http::StatusCode;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::{
    admin::{CurrentPassword, refuse, requester},
    assets::utc_instant,
};
use crate::{
    access::Refused,
    accounts::{
        auth::{Auth, now_ms},
        reauthentication,
    },
    app::AppState,
    client_ip::ClientIp,
    error::ApiError,
    extract::Json,
    ingest,
    repository::{self, Retry},
    workers,
};

/// Most queued jobs listed (design/api.md#admin).
const MAX_QUEUED: u32 = 50;
/// Most failed jobs listed (design/api.md#admin).
const MAX_FAILED: u32 = 200;
/// Most ids one retry takes.
const MAX_RETRY_IDS: usize = 1000;

/// The state of the job queue. The jobs of files being deleted are left out.
#[derive(Debug, Serialize, ToSchema)]
pub struct Jobs {
    pub counts: JobCounts,
    /// Every worker that is alive, by id.
    pub workers: Vec<Worker>,
    /// The jobs in progress, the longest running first.
    pub leased: Vec<LeasedJob>,
    /// The next 50 in the order they would be claimed now, and then those that
    /// wait for another attempt; `counts.queued` has the total.
    pub queued: Vec<QueuedJob>,
    /// The 200 that failed last, latest first; `counts.failed` has the total.
    pub failed: Vec<FailedJob>,
    /// What ended in each hour of the last 8 days, oldest first; an hour in
    /// which nothing did is left out.
    pub history: Vec<HistoryHour>,
    pub speed: Speed,
}

/// How fast files are processed, since this server started.
#[derive(Debug, Serialize, ToSchema)]
pub struct Speed {
    /// Over the last minute; null when nothing was processed in it.
    pub files_per_second: Option<f64>,
    /// The average time per file of the last 100, in milliseconds; null with
    /// none.
    pub average_ms: Option<u64>,
    /// That of the photos among them.
    pub photo_average_ms: Option<u64>,
    /// That of the videos among them.
    pub video_average_ms: Option<u64>,
}

/// What ended in one hour.
#[derive(Debug, Serialize, ToSchema)]
pub struct HistoryHour {
    /// When it starts, a UTC hour: RFC 3339.
    pub hour: String,
    /// The photos processed, again included.
    pub photos: u32,
    /// The videos processed, again included.
    pub videos: u32,
    /// The jobs left with no attempts.
    pub failed: u32,
}

/// How many jobs are in each state.
#[derive(Debug, Serialize, ToSchema)]
pub struct JobCounts {
    pub queued: u32,
    /// The part of `queued` that comes from uploads in the web, claimed first.
    pub queued_interactive: u32,
    /// In progress.
    pub leased: u32,
    pub failed: u32,
}

/// A worker waiting for jobs, with jobs in progress, or both.
#[derive(Debug, PartialEq, Eq, Serialize, ToSchema)]
pub struct Worker {
    pub id: String,
    /// The jobs it is waiting for; 0 while it asks for none.
    pub free_slots: u32,
    /// Its jobs in progress.
    pub leased: u32,
}

/// A job in progress.
#[derive(Debug, Serialize, ToSchema)]
pub struct LeasedJob {
    pub id: String,
    pub worker_id: String,
    pub file_name: String,
    #[serde(rename = "type")]
    pub kind: AssetType,
    /// How long it has been running, in milliseconds.
    pub running_ms: u64,
}

/// A job in the queue.
#[derive(Debug, Serialize, ToSchema)]
pub struct QueuedJob {
    pub id: String,
    pub file_name: String,
    #[serde(rename = "type")]
    pub kind: AssetType,
    /// How long until its next attempt, in milliseconds; null when it can be
    /// claimed now.
    pub retry_in_ms: Option<u64>,
}

/// A job with no attempts left.
#[derive(Debug, Serialize, ToSchema)]
pub struct FailedJob {
    pub id: String,
    pub file_name: String,
    #[serde(rename = "type")]
    pub kind: AssetType,
    pub attempts: u32,
    /// The last failure, in the worker's words.
    pub error: String,
}

/// The failed jobs to retry: `ids` or `all_failed`, exactly one of them.
#[derive(Debug, Deserialize, ToSchema)]
pub struct RetryRequest {
    /// Up to 1000; those that are not failed jobs are skipped.
    #[serde(default)]
    #[schema(value_type = Option<Vec<String>>, nullable = false, max_items = 1000)]
    pub ids: Option<Vec<Id>>,
    /// True to retry every failed job, listed or not.
    #[serde(default)]
    pub all_failed: bool,
}

/// The job queue: how many jobs are in each state, the workers, the jobs in
/// progress, the next ones, the ones that failed last, how many ended in each
/// hour and how fast they are processed.
///
/// # Errors
///
/// `500 server.internal` when the database fails.
#[utoipa::path(
    get,
    path = "/api/v1/admin/jobs",
    operation_id = "list_jobs",
    responses(
        (status = 200, body = Jobs),
        (status = 401, description = "No valid token"),
        (status = 403, body = crate::error::ErrorBody, description = "user.owner_only"),
    ),
)]
pub async fn list(State(state): State<AppState>) -> Result<Json<Jobs>, ApiError> {
    // Before the jobs: a claim answered in between shows twice, as free slots
    // and as jobs, instead of its worker missing.
    let free_slots = state.open_claims().free_slots();
    let now = now_ms();
    let repository::JobsPanel {
        counts,
        running,
        next,
        failures,
        history,
    } = state
        .repository()
        .jobs_panel(MAX_QUEUED, MAX_FAILED, now)
        .await
        .map_err(ApiError::internal)?;
    Ok(Json(Jobs {
        counts: JobCounts {
            queued: counts.queued,
            queued_interactive: counts.queued_interactive,
            leased: counts.leased,
            failed: counts.failed,
        },
        workers: workers(free_slots, &running),
        leased: running
            .into_iter()
            .map(|job| LeasedJob {
                id: job.id.to_string(),
                worker_id: job.worker_id,
                file_name: job.file_name,
                kind: job.format.into(),
                // 0 when the clock went back.
                running_ms: u64::try_from(now.saturating_sub(job.leased_at)).unwrap_or(0),
            })
            .collect(),
        queued: next
            .into_iter()
            .map(|job| QueuedJob {
                id: job.id.to_string(),
                file_name: job.file_name,
                kind: job.format.into(),
                retry_in_ms: u64::try_from(job.run_after.saturating_sub(now))
                    .ok()
                    .filter(|&left| left > 0),
            })
            .collect(),
        failed: failures
            .into_iter()
            .map(|job| FailedJob {
                id: job.id.to_string(),
                file_name: job.file_name,
                kind: job.format.into(),
                attempts: job.attempts,
                error: job.error,
            })
            .collect(),
        history: history
            .into_iter()
            .map(|ended| {
                Ok(HistoryHour {
                    hour: utc_instant(ended.hour)?,
                    photos: ended.photos,
                    videos: ended.videos,
                    failed: ended.failed,
                })
            })
            .collect::<Result<_, ApiError>>()?,
        speed: speed(state.processed().speed(Instant::now())),
    }))
}

fn speed(speed: workers::Speed) -> Speed {
    let millis = |average: Option<Duration>| {
        average.map(|average| u64::try_from(average.as_millis()).unwrap_or(u64::MAX))
    };
    Speed {
        files_per_second: speed.files_per_second,
        average_ms: millis(speed.average),
        photo_average_ms: millis(speed.photo_average),
        video_average_ms: millis(speed.video_average),
    }
}

/// Each worker with an open claim or jobs in progress, by id.
fn workers(free_slots: BTreeMap<String, u32>, running: &[repository::RunningJob]) -> Vec<Worker> {
    let mut workers: BTreeMap<String, (u32, u32)> = free_slots
        .into_iter()
        .map(|(id, free_slots)| (id, (free_slots, 0)))
        .collect();
    for job in running {
        workers.entry(job.worker_id.clone()).or_default().1 += 1;
    }
    workers
        .into_iter()
        .map(|(id, (free_slots, leased))| Worker {
            id,
            free_slots,
            leased,
        })
        .collect()
}

/// Puts failed jobs back in the queue as new: those of `ids`, or every one
/// with `all_failed`. Ids that are not failed jobs are skipped.
///
/// # Errors
///
/// `400 request.invalid` with both, neither or more than 1000 ids, or `500
/// server.internal` when the database fails.
#[utoipa::path(
    post,
    path = "/api/v1/admin/jobs/retry",
    operation_id = "retry_jobs",
    request_body = RetryRequest,
    responses(
        (status = 204, description = "Queued again, or nothing to retry"),
        (status = 400, body = crate::error::ErrorBody, description = "request.invalid"),
        (status = 401, description = "No valid token"),
        (status = 403, body = crate::error::ErrorBody, description = "request.origin_invalid or user.owner_only"),
    ),
)]
pub async fn retry(
    State(state): State<AppState>,
    Json(RetryRequest { ids, all_failed }): Json<RetryRequest>,
) -> Result<StatusCode, ApiError> {
    let retry = match (ids, all_failed) {
        (Some(ids), false) if ids.len() > MAX_RETRY_IDS => {
            return Err(ApiError::invalid(
                format!("At most {MAX_RETRY_IDS} ids"),
                Some("ids".to_owned()),
            ));
        }
        (Some(ids), false) => Retry::Jobs(ids.into_iter().collect::<BTreeSet<_>>()),
        (None, true) => Retry::AllFailed,
        (Some(_), true) | (None, false) => {
            return Err(ApiError::invalid(
                "Either ids or all_failed: true is needed, not both",
                None,
            ));
        }
    };
    state
        .repository()
        .retry_jobs(&retry, now_ms())
        .await
        .map_err(ApiError::internal)?;
    Ok(StatusCode::NO_CONTENT)
}

/// Queues every file to be processed again, asking for the owner's current
/// password: each keeps the thumbnail and preview it has until the new ones
/// replace them. Files being deleted are left out.
///
/// # Errors
///
/// `400 request.invalid`, `403 auth.wrong_password`, `429
/// auth.too_many_attempts`, `auth.locked` or `auth.busy`, `507
/// server.storage_full` below the free-space reserve, or `500
/// server.internal`.
#[utoipa::path(
    post,
    path = "/api/v1/admin/jobs/reprocess-all",
    operation_id = "reprocess_all",
    request_body = CurrentPassword,
    responses(
        (status = 204, description = "Queued"),
        (status = 400, body = crate::error::ErrorBody, description = "request.invalid"),
        (status = 401, description = "No valid token, or it stopped being valid meanwhile"),
        (status = 403, body = crate::error::ErrorBody, description = "request.origin_invalid, user.owner_only or auth.wrong_password"),
        (status = 429, body = crate::error::ErrorBody, description = "auth.too_many_attempts, auth.locked or auth.busy"),
        (status = 507, body = crate::error::ErrorBody, description = "server.storage_full"),
    ),
)]
pub async fn reprocess_all(
    State(state): State<AppState>,
    auth: Auth,
    Extension(ClientIp(client)): Extension<ClientIp>,
    Json(body): Json<CurrentPassword>,
) -> Result<Response, Refused> {
    let current_hash =
        reauthentication::check_password(&state, auth, client, &body.current_password).await?;
    ingest::above_reserve(&state).await?;
    let queued = state
        .repository()
        .reprocess_all(requester(auth, &current_hash), now_ms())
        .await;
    match queued {
        Ok(()) => Ok(StatusCode::NO_CONTENT.into_response()),
        Err(error) => refuse(&state, auth, error),
    }
}
