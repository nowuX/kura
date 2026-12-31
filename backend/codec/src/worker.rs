//! The worker: claims as many jobs as it has free slots, runs each in its
//! children (ffprobe and ffmpeg for a video's frame, then a decoder), extends
//! their leases and reports on them (design/pipeline.md).

mod backoff;

use std::{path::PathBuf, sync::Arc, time::Duration};

use common::{
    bench::{Bench, Stage},
    config::CodecConfig,
    id::Id,
    metadata::Format,
    storage::Store,
    text::replace_control_or_bidi,
    worker::{ClaimRequest, ClientError, Job, WorkerClient},
};
use http::StatusCode;
use tokio::{
    sync::watch,
    task::{JoinError, JoinSet},
    time,
};

use self::backoff::Backoff;
use crate::{
    decoder::Decoder,
    images::{DecodeBench, DecodeStage, Derived},
    subprocess::Cancel,
    video::{self, VideoBench, VideoStage},
};

/// How long a release may take while stopping, inside Docker's grace period
/// and the time `api` accepts releases for.
const RELEASE_TIMEOUT: Duration = Duration::from_secs(3);
/// What a cancelled job gives, which is discarded.
const CANCELLED: &str = "the job was cancelled";
/// Longest host name kept in a worker id.
const MAX_HOST_NAME: usize = 100;

/// `codec`'s claim loop.
#[derive(Debug)]
pub struct Worker {
    client: WorkerClient,
    store: Store,
    /// This binary, run again as the decoder.
    program: PathBuf,
    id: String,
    concurrency: usize,
}

/// How a job's work ended.
#[derive(Debug)]
enum Outcome {
    Delivered,
    /// The error to report, which counts an attempt.
    Failed(String),
    /// Its lease is no longer this worker's: the work is discarded.
    LeaseLost,
    /// The worker is stopping: the job goes back to the queue.
    Stopped,
}

#[derive(Clone, Copy, Debug)]
struct FrameWriteStage;

impl Stage for FrameWriteStage {
    type Slots = [u64; 1];

    fn index(self) -> usize {
        0
    }
}

#[derive(Clone, Copy, Debug)]
enum JobStage {
    Ffprobe,
    Ffmpeg,
    FrameWrite,
    DecodeWall,
    DecodeInternal,
    Metadata,
    PreviewDecode,
    PreviewEncode,
    ThumbEncode,
    Thumbhash,
    Deliver,
}

impl Stage for JobStage {
    type Slots = [u64; 11];

    fn index(self) -> usize {
        match self {
            Self::Ffprobe => 0,
            Self::Ffmpeg => 1,
            Self::FrameWrite => 2,
            Self::DecodeWall => 3,
            Self::DecodeInternal => 4,
            Self::Metadata => 5,
            Self::PreviewDecode => 6,
            Self::PreviewEncode => 7,
            Self::ThumbEncode => 8,
            Self::Thumbhash => 9,
            Self::Deliver => 10,
        }
    }
}

fn merge_decode_bench(bench: &mut Bench<JobStage>, decode_bench: &DecodeBench) {
    decode_bench.with_slots(|slots| {
        let internal_sum = slots.iter().copied().fold(0_u64, u64::saturating_add);
        bench.add(JobStage::DecodeInternal, internal_sum);
        bench.add(JobStage::Metadata, slots[DecodeStage::Metadata.index()]);
        bench.add(
            JobStage::PreviewDecode,
            slots[DecodeStage::PreviewDecode.index()],
        );
        bench.add(
            JobStage::PreviewEncode,
            slots[DecodeStage::PreviewEncode.index()],
        );
        bench.add(
            JobStage::ThumbEncode,
            slots[DecodeStage::ThumbEncode.index()],
        );
        bench.add(JobStage::Thumbhash, slots[DecodeStage::Thumbhash.index()]);
    });
}

fn emit_bench_job(job: &Job, derived: &Derived, bench: &Bench<JobStage>) {
    bench.emit_with(|slots, total_us| {
        let is_video = matches!(job.format, Format::Mp4 | Format::Mov);
        let frame_write = slots[JobStage::FrameWrite.index()];
        let spawn_overhead_us = slots[JobStage::DecodeWall.index()]
            .saturating_sub(frame_write)
            .saturating_sub(slots[JobStage::DecodeInternal.index()]);
        tracing::info!(
            target: "bench",
            job_id = %job.id,
            format = job.format.as_str(),
            thumb_bytes = derived.thumb.len(),
            preview_bytes = derived.preview.len(),
            ffprobe_us = is_video.then_some(slots[JobStage::Ffprobe.index()]),
            ffmpeg_us = is_video.then_some(slots[JobStage::Ffmpeg.index()]),
            frame_write_us = is_video.then_some(frame_write),
            spawn_overhead_us,
            metadata_us = slots[JobStage::Metadata.index()],
            preview_decode_us = slots[JobStage::PreviewDecode.index()],
            preview_encode_us = slots[JobStage::PreviewEncode.index()],
            thumb_encode_us = slots[JobStage::ThumbEncode.index()],
            thumbhash_us = slots[JobStage::Thumbhash.index()],
            deliver_us = slots[JobStage::Deliver.index()],
            total_us,
            "bench.job"
        );
    });
}

impl Worker {
    /// A worker that runs `program`, `codec` itself, as its decoder.
    #[must_use]
    pub fn new(config: &CodecConfig, program: PathBuf) -> Self {
        Self {
            client: WorkerClient::new(&config.api_socket, config.token.clone()),
            store: Store::new(config.data_dir.clone()),
            program,
            id: worker_id(),
            concurrency: usize::try_from(config.concurrency).unwrap_or(1),
        }
    }

    /// Claims and processes jobs until `stop` turns `true`; then it releases
    /// the ones in progress and returns.
    pub async fn run(self, mut stop: watch::Receiver<bool>) {
        tracing::info!(worker = %self.id, concurrency = self.concurrency, "claiming jobs");
        let worker = Arc::new(self);
        let mut running = JoinSet::new();
        let mut backoff = Backoff::default();
        while !*stop.borrow() {
            while let Some(ended) = running.try_join_next() {
                log_panic(ended);
            }
            let free = worker.concurrency.saturating_sub(running.len());
            if free == 0 {
                tokio::select! {
                    () = stopped(&mut stop) => break,
                    Some(ended) = running.join_next() => log_panic(ended),
                }
                continue;
            }
            let request = ClaimRequest {
                worker_id: worker.id.clone(),
                slots: u32::try_from(free).unwrap_or(1),
            };
            let claimed = tokio::select! {
                // An answer that is already here is taken, so its jobs are released.
                biased;
                claimed = worker.client.claim(&request) => claimed,
                () = stopped(&mut stop) => break,
            };
            match claimed {
                Ok(jobs) => {
                    backoff.reset();
                    for job in jobs {
                        running.spawn(Arc::clone(&worker).work(job, stop.clone()));
                    }
                }
                Err(error) => {
                    let delay = backoff.next_delay();
                    tracing::warn!(%error, ?delay, "cannot claim jobs; trying again");
                    tokio::select! {
                        () = time::sleep(delay) => {}
                        () = stopped(&mut stop) => break,
                    }
                }
            }
        }
        while let Some(ended) = running.join_next().await {
            log_panic(ended);
        }
    }

    /// Works on one job until it is reported on.
    async fn work(self: Arc<Self>, job: Job, mut stop: watch::Receiver<bool>) {
        let started = time::Instant::now();
        let outcome = self.process(&job, &mut stop).await;
        let elapsed_ms = started.elapsed().as_millis();
        match outcome {
            Outcome::Delivered => tracing::info!(job = %job.id, elapsed_ms, "job done"),
            Outcome::LeaseLost => {
                tracing::warn!(job = %job.id, "lease lost; its work is discarded");
            }
            Outcome::Stopped => self.release(&job).await,
            Outcome::Failed(error) => {
                let error: String = error.chars().map(replace_control_or_bidi).collect();
                tracing::warn!(job = %job.id, elapsed_ms, %error, "job failed");
                self.report_failure(&job, &error, &mut stop).await;
            }
        }
    }

    /// Runs a job's decoder and delivers its result, extending the lease all
    /// the while.
    async fn process(&self, job: &Job, stop: &mut watch::Receiver<bool>) -> Outcome {
        if *stop.borrow() {
            return Outcome::Stopped;
        }
        let mut bench = Bench::<JobStage>::start();
        let mut lease_lost = std::pin::pin!(self.keep_lease(job));
        let derived = match self
            .decode(job, stop, lease_lost.as_mut(), &mut bench)
            .await
        {
            Ok(derived) => derived,
            Err(outcome) => return outcome,
        };
        let outcome = tokio::select! {
            outcome = bench.measure_async(JobStage::Deliver, self.deliver(job, &derived)) => outcome,
            () = lease_lost => Outcome::LeaseLost,
            () = stopped(stop) => Outcome::Stopped,
        };
        if matches!(outcome, Outcome::Delivered) {
            emit_bench_job(job, &derived, &bench);
        }
        outcome
    }

    /// Runs the job's children until the decoder answers, or until they must
    /// be killed: the deadline covers them all, and the one running is
    /// killed with its group and reaped before the job is reported on.
    async fn decode(
        &self,
        job: &Job,
        stop: &mut watch::Receiver<bool>,
        lease_lost: impl Future<Output = ()>,
        bench: &mut Bench<JobStage>,
    ) -> Result<Derived, Outcome> {
        let (cancel, cancelled) = Cancel::new();
        let mut derive = std::pin::pin!(self.derive(job, cancelled, bench));
        let outcome = tokio::select! {
            derived = &mut derive => return derived.map_err(Outcome::Failed),
            () = time::sleep(job.deadline()) => Outcome::Failed(format!(
                "the job ran past its deadline of {} s",
                job.deadline().as_secs()
            )),
            () = lease_lost => Outcome::LeaseLost,
            () = stopped(stop) => Outcome::Stopped,
        };
        cancel.send_replace(true);
        // What it gives once cancelled is discarded.
        let _ = derive.await;
        Err(outcome)
    }

    /// What the job's original gives: a photo straight from its decoder, a
    /// video from its frame, with the camera from its own metadata.
    async fn derive(
        &self,
        job: &Job,
        cancel: Cancel,
        bench: &mut Bench<JobStage>,
    ) -> Result<Derived, String> {
        let path = self.store.local_file(&job.key);
        let max_image_pixels = job.max_image_pixels;
        let (frame, camera) = match job.format {
            Format::Jpeg | Format::Png | Format::Webp | Format::Heic | Format::Avif => (None, None),
            Format::Mp4 | Format::Mov => {
                let mut video_bench = VideoBench::start();
                let frame =
                    video::frame_with_bench(&path, max_image_pixels, &cancel, &mut video_bench)
                        .await
                        .map_err(|error| error.to_string())?;
                video_bench.with_slots(|slots| {
                    bench.add(JobStage::Metadata, slots[VideoStage::Metadata.index()]);
                    bench.add(JobStage::Ffprobe, slots[VideoStage::Ffprobe.index()]);
                    bench.add(JobStage::Ffmpeg, slots[VideoStage::Ffmpeg.index()]);
                });
                if cancel.is_cancelled() {
                    return Err(CANCELLED.to_owned());
                }
                (Some(frame.png), Some(frame.camera))
            }
        };
        let mut write_bench = Bench::<FrameWriteStage>::start();
        let (mut derived, decode_bench) = bench
            .measure_async(JobStage::DecodeWall, async {
                let decoder = match frame {
                    Some(png) => {
                        Decoder::start_frame(
                            &self.program,
                            max_image_pixels,
                            png,
                            &mut write_bench,
                            FrameWriteStage,
                        )
                        .await
                    }
                    None => Decoder::start(&self.program, job.format, max_image_pixels, &path),
                }
                .map_err(|error| format!("cannot start the decoder: {error}"))?;
                decoder
                    .finish(cancel)
                    .await
                    .ok_or_else(|| CANCELLED.to_owned())?
            })
            .await?;
        write_bench.with_slots(|slots| bench.add(JobStage::FrameWrite, slots[0]));
        merge_decode_bench(bench, &decode_bench);
        if let Some(camera) = camera {
            derived.result.camera = camera;
        }
        Ok(derived)
    }

    /// Extends the job's lease until it is lost.
    async fn keep_lease(&self, job: &Job) {
        loop {
            time::sleep(job.lease_length() / 3).await;
            match self.client.extend(job).await {
                Ok(()) => {}
                Err(ClientError::LeaseLost) => return,
                // The lease may outlast the problem.
                Err(error) => tracing::warn!(job = %job.id, %error, "cannot extend a lease"),
            }
        }
    }

    /// Delivers a result, until `api` accepts or refuses it.
    async fn deliver(&self, job: &Job, derived: &Derived) -> Outcome {
        let Derived {
            result,
            thumb,
            preview,
        } = derived;
        let mut backoff = Backoff::default();
        loop {
            match self.client.result(job, result, thumb, preview).await {
                Ok(()) => return Outcome::Delivered,
                Err(ClientError::LeaseLost) => return Outcome::LeaseLost,
                Err(error) if is_final(&error) => {
                    return Outcome::Failed(format!("api refused the result: {error}"));
                }
                Err(error) => retry(job, &error, &mut backoff).await,
            }
        }
    }

    /// Reports a failure, until `api` takes it; a stopping worker gives up, and
    /// the job runs again.
    async fn report_failure(&self, job: &Job, error: &str, stop: &mut watch::Receiver<bool>) {
        let report = async {
            let mut backoff = Backoff::default();
            loop {
                match self.client.fail(job, error).await {
                    Ok(()) | Err(ClientError::LeaseLost) => return,
                    Err(error) if is_final(&error) => {
                        tracing::error!(job = %job.id, %error, "api refused a failure report");
                        return;
                    }
                    Err(error) => retry(job, &error, &mut backoff).await,
                }
            }
        };
        let gave_up = tokio::select! {
            () = report => false,
            () = stopped(stop) => true,
        };
        if gave_up {
            self.release(job).await;
        }
    }

    /// Gives a job back, once: otherwise its lease expires.
    async fn release(&self, job: &Job) {
        match time::timeout(RELEASE_TIMEOUT, self.client.release(job)).await {
            Ok(Ok(()) | Err(ClientError::LeaseLost)) => {}
            Ok(Err(error)) => tracing::warn!(job = %job.id, %error, "cannot release a job"),
            Err(_) => tracing::warn!(job = %job.id, "releasing a job took too long"),
        }
    }
}

/// Waits before trying a report again.
async fn retry(job: &Job, error: &ClientError, backoff: &mut Backoff) {
    let delay = backoff.next_delay();
    tracing::warn!(job = %job.id, %error, ?delay, "cannot report on a job; trying again");
    time::sleep(delay).await;
}

/// Whether `api` would refuse the same request again.
fn is_final(error: &ClientError) -> bool {
    matches!(
        error,
        ClientError::Status(StatusCode::BAD_REQUEST | StatusCode::PAYLOAD_TOO_LARGE)
    )
}

/// Completes once the worker is stopping.
async fn stopped(stop: &mut watch::Receiver<bool>) {
    // An error means nothing can stop it any more: it is over too.
    let _ = stop.wait_for(|stopping| *stopping).await;
}

fn log_panic(ended: Result<(), JoinError>) {
    if let Err(error) = ended {
        tracing::error!(%error, "a job panicked; its lease will expire");
    }
}

/// The host name and a random suffix, new at each start.
fn worker_id() -> String {
    let host: String = rustix::system::uname()
        .nodename()
        .to_string_lossy()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        .take(MAX_HOST_NAME)
        .collect();
    // The end of an id is random.
    let id = Id::generate().to_string();
    let suffix = &id[id.len() - 12..];
    if host.is_empty() {
        format!("codec-{suffix}")
    } else {
        format!("{host}-{suffix}")
    }
}

#[cfg(test)]
mod tests {
    use common::worker::is_valid_worker_id;

    use super::*;

    #[test]
    fn worker_ids_are_valid_and_new_each_time() {
        let id = worker_id();
        assert!(is_valid_worker_id(&id), "{id}");
        assert_ne!(id, worker_id());
    }
}
