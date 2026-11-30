//! The worker API between `api` and its workers (design/pipeline.md): the
//! requests, jobs and results both sides compile against, and the client.

mod client;
mod types;

pub use client::{ClientError, WorkerClient};
pub use types::{
    ClaimRequest, ClaimResponse, CodecResult, DerivedFormat, FailRequest, Job, LEASE_HEADER, Lease,
    MAX_SLOTS, PREVIEW_PART, RESULT_PART, THUMB_PART, is_valid_worker_id,
};
