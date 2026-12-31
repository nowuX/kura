//! The worker, against an `api` made for each test and against the real one.

use std::{
    collections::{HashMap, VecDeque},
    env, fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::PathBuf,
    process::Stdio,
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};

use api::{
    accounts::auth::now_ms,
    app::{AppState, Settings},
    jobs::{Priority, Stage},
    repository::{NewJob, Repository},
    server, workers,
};
use axum::{
    Router,
    extract::{Path, State},
    routing::post,
};
use bytes::Bytes;
use codec::worker::Worker;
use common::{
    config::{
        CodecConfig, DEFAULT_TRASH_RETENTION_DAYS, Limits, PublicUrl, UploadLimits, WorkerToken,
    },
    id::Id,
    metadata::Format,
    storage::{Key, Store},
    worker::{ClaimRequest, ClaimResponse, FailRequest, Job, Lease},
};
use http::StatusCode;
use rustix::process::{Pid, Signal, kill_process};
use sqlx::{Connection, SqliteConnection, sqlite::SqliteConnectOptions};
use tokio::{
    net::UnixListener,
    sync::{Notify, watch},
    task::JoinHandle,
    time::timeout,
};

use crate::support::{
    Dir, PROGRAM, SOON, corpus_video, decoder_of, eventually, process_with, tmpdir_of,
};

const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const MOMENT: Duration = Duration::from_millis(300);

/// An `api` that answers what a test tells it to.
#[derive(Clone, Default)]
struct FakeApi(Arc<(Mutex<Script>, Notify)>);

#[derive(Default)]
struct Script {
    /// Jobs the next claims answer with.
    jobs: VecDeque<Vec<Job>>,
    /// Slots of each claim.
    claims: Vec<u32>,
    /// What each report answers, `204` once there is nothing left.
    answers: HashMap<&'static str, VecDeque<StatusCode>>,
    /// The reports received: what, of which job, with which body.
    reports: Vec<(String, Id, Bytes)>,
}

impl FakeApi {
    fn script(&self) -> MutexGuard<'_, Script> {
        self.0.0.lock().expect("lock")
    }

    /// Answers a waiting or later claim.
    fn give(&self, jobs: Vec<Job>) {
        self.script().jobs.push_back(jobs);
        self.0.1.notify_one();
    }

    fn answer(&self, report: &'static str, statuses: &[StatusCode]) {
        self.script()
            .answers
            .insert(report, statuses.iter().copied().collect());
    }

    /// The bodies of the reports of one kind.
    fn reports(&self, kind: &str) -> Vec<Bytes> {
        let script = self.script();
        let reports = script.reports.iter();
        reports
            .filter(|(report, ..)| report == kind)
            .map(|(.., body)| body.clone())
            .collect()
    }

    /// The error of the first failure reported.
    async fn failure(&self) -> String {
        let body = eventually("a failure", || self.reports("fail").into_iter().next()).await;
        let request: FailRequest = serde_json::from_slice(&body).expect("JSON");
        request.error
    }

    /// Serves on `dir`'s socket.
    fn serve(&self, dir: &Dir) {
        let listener = UnixListener::bind(dir.0.join("sock")).expect("listen");
        let router = self.router();
        tokio::spawn(async move { axum::serve(listener, router).await });
    }

    fn router(&self) -> Router {
        Router::new()
            .route("/internal/v1/jobs/claim", post(claim))
            .route("/internal/v1/jobs/{id}/{report}", post(report))
            .layer(axum::extract::DefaultBodyLimit::disable())
            .with_state(self.clone())
    }
}

async fn claim(State(api): State<FakeApi>, body: Bytes) -> Vec<u8> {
    let request: ClaimRequest = serde_json::from_slice(&body).expect("JSON");
    api.script().claims.push(request.slots);
    loop {
        if let Some(jobs) = api.script().jobs.pop_front() {
            return serde_json::to_vec(&ClaimResponse { jobs }).expect("JSON");
        }
        api.0.1.notified().await;
    }
}

async fn report(
    State(api): State<FakeApi>,
    Path((id, report)): Path<(Id, String)>,
    body: Bytes,
) -> StatusCode {
    let mut script = api.script();
    let status = script
        .answers
        .get_mut(report.as_str())
        .and_then(VecDeque::pop_front)
        .unwrap_or(StatusCode::NO_CONTENT);
    script.reports.push((report, id, body));
    status
}

/// A worker running against an `api`.
struct Running {
    dir: Dir,
    api: FakeApi,
    stop: watch::Sender<bool>,
    worker: JoinHandle<()>,
}

impl Running {
    fn new(concurrency: u32) -> Self {
        let running = Self::without_api(concurrency);
        running.serve();
        running
    }

    /// A worker whose `api` is down.
    fn without_api(concurrency: u32) -> Self {
        let dir = Dir::new();
        let config = config(&dir, concurrency);
        let stop = watch::Sender::new(false);
        let worker = Worker::new(&config, PathBuf::from(PROGRAM));
        Self {
            worker: tokio::spawn(worker.run(stop.subscribe())),
            api: FakeApi::default(),
            dir,
            stop,
        }
    }

    fn serve(&self) {
        self.api.serve(&self.dir);
    }

    async fn stop(self) {
        self.stop.send_replace(true);
        timeout(SOON, self.worker)
            .await
            .expect("it stops")
            .expect("without panicking");
    }

    /// A job on an original that takes forever, and that original.
    fn hanging_job(&self, name: &str) -> (Job, PathBuf) {
        let key = format!("library/u/{name}");
        let path = self.dir.hanging_original(&key);
        (job(&key), path)
    }

    /// A job on a photo.
    fn job(&self) -> Job {
        self.dir.original("library/u/a.jpg", "full-exif.jpg");
        job("library/u/a.jpg")
    }
}

fn config(dir: &Dir, concurrency: u32) -> CodecConfig {
    let token_file = dir.0.join("token");
    fs::write(&token_file, TOKEN).expect("write the token");
    CodecConfig {
        api_socket: dir.0.join("sock"),
        token: WorkerToken::read("token_file", &token_file).expect("token"),
        data_dir: dir.0.clone(),
        concurrency,
    }
}

fn job(key: &str) -> Job {
    Job {
        id: Id::generate(),
        lease: Lease::new("lease".to_owned()),
        lease_ms: 60_000,
        key: Key::parse(key.to_owned()).expect("a key"),
        format: Format::Jpeg,
        job_deadline_ms: 60_000,
        max_image_pixels: UploadLimits::default().max_image_pixels,
    }
}

async fn killed(path: &std::path::Path) {
    eventually("the decoder's death", || {
        decoder_of(path).is_none().then_some(())
    })
    .await;
}

#[tokio::test]
async fn a_result_is_delivered() {
    let running = Running::new(1);
    running.api.give(vec![running.job()]);
    let result = eventually("a result", || {
        running.api.reports("result").into_iter().next()
    })
    .await;
    let text = String::from_utf8_lossy(&result);
    for part in ["result", "thumb", "preview"] {
        assert!(text.contains(&format!("name=\"{part}\"")), "{part}");
    }
    running.stop().await;
}

#[tokio::test]
async fn a_file_that_cannot_be_processed_is_a_failure() {
    let running = Running::new(1);
    let mut job = running.job();
    job.format = Format::Webp;
    running.api.give(vec![job]);
    assert!(!running.api.failure().await.is_empty(), "with its error");
    assert!(running.api.reports("result").is_empty(), "no result");
    running.stop().await;
}

#[tokio::test]
async fn a_job_past_its_deadline_is_killed_and_failed() {
    let running = Running::new(1);
    let (mut job, path) = running.hanging_job("a.jpg");
    job.job_deadline_ms = 1500;
    running.api.give(vec![job]);
    eventually("the decoder", || decoder_of(&path)).await;
    let error = running.api.failure().await;
    assert!(error.contains("deadline"), "{error}");
    killed(&path).await;
    running.stop().await;
}

#[tokio::test]
async fn the_lease_is_extended_until_it_is_lost() {
    let running = Running::new(1);
    let (mut job, path) = running.hanging_job("a.jpg");
    job.lease_ms = 300;
    let ok = StatusCode::NO_CONTENT;
    // An extension that fails otherwise changes nothing.
    running.api.answer(
        "extend",
        &[
            ok,
            StatusCode::INTERNAL_SERVER_ERROR,
            ok,
            StatusCode::CONFLICT,
        ],
    );
    running.api.give(vec![job]);
    eventually("the decoder", || decoder_of(&path)).await;
    eventually("4 extensions", || {
        (running.api.reports("extend").len() == 4).then_some(())
    })
    .await;
    killed(&path).await;
    tokio::time::sleep(MOMENT).await;
    assert_eq!(
        running.api.script().reports.len(),
        4,
        "nothing else is reported"
    );
    running.stop().await;
}

#[tokio::test]
async fn a_result_waits_for_an_api_that_cannot_take_it() {
    let running = Running::new(1);
    running
        .api
        .answer("result", &[StatusCode::SERVICE_UNAVAILABLE]);
    running.api.give(vec![running.job()]);
    let results = eventually("2 tries", || {
        let results = running.api.reports("result");
        (results.len() == 2).then_some(results)
    })
    .await;
    assert_eq!(results[0].len(), results[1].len(), "the same result");
    assert!(running.api.reports("fail").is_empty(), "not a failure");
    running.stop().await;
}

#[tokio::test]
async fn a_photo_over_the_job_s_pixels_is_a_failure() {
    let running = Running::new(1);
    let mut job = running.job();
    job.max_image_pixels = 1;
    running.api.give(vec![job]);
    let error = running.api.failure().await;
    assert!(error.contains("more than max_image_pixels (1)"), "{error}");
    assert!(running.api.reports("result").is_empty(), "nothing decoded");
    running.stop().await;
}

#[tokio::test]
async fn a_refused_result_is_a_failure() {
    let running = Running::new(1);
    running
        .api
        .answer("result", &[StatusCode::PAYLOAD_TOO_LARGE]);
    running.api.give(vec![running.job()]);
    let error = running.api.failure().await;
    assert!(error.contains("413"), "{error}");
    assert_eq!(running.api.reports("result").len(), 1, "sent once");
    running.stop().await;
}

#[tokio::test]
async fn a_result_for_a_lost_lease_is_discarded() {
    let running = Running::new(1);
    running.api.answer("result", &[StatusCode::CONFLICT]);
    running.api.give(vec![running.job()]);
    eventually("the result", || running.api.reports("result").pop()).await;
    // Its slot is free again.
    eventually("another claim", || {
        (running.api.script().claims.len() == 2).then_some(())
    })
    .await;
    assert_eq!(running.api.script().reports.len(), 1, "nothing else");
    running.stop().await;
}

#[tokio::test]
async fn it_claims_as_many_jobs_as_it_has_free_slots() {
    let running = Running::new(2);
    let (first, first_path) = running.hanging_job("a.jpg");
    let (mut second, second_path) = running.hanging_job("b.jpg");
    second.job_deadline_ms = 2000;
    running.api.give(vec![first]);
    running.api.give(vec![second]);
    eventually("both decoders", || {
        decoder_of(&first_path).zip(decoder_of(&second_path))
    })
    .await;
    tokio::time::sleep(MOMENT).await;
    assert_eq!(running.api.script().claims, [2, 1], "none while it is full");
    eventually("a claim", || {
        (running.api.script().claims == [2, 1, 1]).then_some(())
    })
    .await;
    running.stop().await;
}

#[tokio::test]
async fn it_waits_for_an_api_that_is_down() {
    let running = Running::without_api(1);
    tokio::time::sleep(MOMENT).await;
    running.serve();
    running.api.give(vec![running.job()]);
    eventually("a result", || running.api.reports("result").pop()).await;
    running.stop().await;
}

#[tokio::test]
async fn a_stop_kills_and_releases_every_job() {
    let running = Running::new(3);
    let (first, first_path) = running.hanging_job("a.jpg");
    let (second, second_path) = running.hanging_job("b.jpg");
    let ids = [first.id, second.id];
    running.api.give(vec![first, second]);
    eventually("both decoders", || {
        decoder_of(&first_path).zip(decoder_of(&second_path))
    })
    .await;
    let api = running.api.clone();
    running.stop().await;
    assert_eq!(decoder_of(&first_path), None, "killed");
    assert_eq!(decoder_of(&second_path), None, "killed");
    let script = api.script();
    let mut released: Vec<Id> = script.reports.iter().map(|(_, id, _)| *id).collect();
    released.sort_unstable();
    assert_eq!(released, ids);
    assert!(
        script
            .reports
            .iter()
            .all(|(report, ..)| report == "release"),
        "only released"
    );
}

#[tokio::test]
async fn a_stop_releases_a_job_whose_report_is_pending() {
    for report in ["result", "fail"] {
        let running = Running::new(1);
        running
            .api
            .answer(report, &[StatusCode::SERVICE_UNAVAILABLE; 10]);
        let mut job = running.job();
        if report == "fail" {
            job.format = Format::Webp;
        }
        running.api.give(vec![job]);
        eventually("the report", || running.api.reports(report).pop()).await;
        let api = running.api.clone();
        running.stop().await;
        assert_eq!(api.reports("release").len(), 1, "{report}");
    }
}

#[tokio::test]
async fn a_stop_with_the_api_gone_ends_too() {
    let running = Running::without_api(1);
    tokio::time::sleep(MOMENT).await;
    let started = Instant::now();
    running.stop().await;
    assert!(started.elapsed() < Duration::from_secs(1), "at once");
}

/// The binary itself against the real worker API, until `SIGTERM`.
#[tokio::test]
async fn the_binary_processes_the_queue_and_stops() {
    let dir = Dir::new();
    let config = config(&dir, 2);
    let (repository, mut database) = real_database(&dir).await;
    let store = Store::new(dir.0.clone());
    serve_real_api(&config, &repository, UploadLimits::default());

    dir.original("library/u/a.jpg", "full-exif.jpg");
    queue(&repository, &mut database, 1, "library/u/a.jpg", "jpeg").await;
    let hanging = dir.hanging_original("library/u/b.jpg");
    queue(&repository, &mut database, 2, "library/u/b.jpg", "jpeg").await;

    let codec = start_codec(&dir, 2, None);

    eventually("the decoder", || decoder_of(&hanging)).await;
    let (thumb, camera) = processed(&mut database, 1).await;
    let thumb = store.local_file(&Key::parse(thumb).expect("a key"));
    assert!(fs::exists(thumb).expect("stat"), "the thumbnail");
    assert!(camera.is_some(), "the camera");

    stop_codec(codec).await;
    assert_eq!(decoder_of(&hanging), None, "killed");
    let (job, attempts): (String, i64) = sqlx::query_as("SELECT state, attempts FROM jobs")
        .fetch_one(&mut database)
        .await
        .expect("the only job left");
    assert_eq!((job.as_str(), attempts), ("queued", 0), "released");
}

/// The binary on `dir`'s socket and data, with `path` first in its `PATH`.
fn start_codec(
    dir: &Dir,
    concurrency: u32,
    path: Option<&std::path::Path>,
) -> tokio::process::Child {
    let config_file = dir.0.join("codec.toml");
    let [socket, token, data] = [dir.0.join("sock"), dir.0.join("token"), dir.0.clone()]
        .map(|path| path.to_str().expect("UTF-8").to_owned());
    fs::write(
        &config_file,
        format!(
            "api_socket = {socket:?}\ntoken_file = {token:?}\ndata_dir = {data:?}\nconcurrency = {concurrency}\n"
        ),
    )
    .expect("write the configuration");
    let mut command = tokio::process::Command::new(PROGRAM);
    if let Some(path) = path {
        let paths = env::var_os("PATH").unwrap_or_default();
        let paths = [path.to_owned()]
            .into_iter()
            .chain(env::split_paths(&paths));
        command.env("PATH", env::join_paths(paths).expect("a PATH"));
    }
    command
        .arg("--config")
        .arg(&config_file)
        .stdout(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .expect("start codec")
}

/// Stops the binary with `SIGTERM`, as Docker does.
async fn stop_codec(mut codec: tokio::process::Child) {
    let pid = codec.id().and_then(|id| i32::try_from(id).ok());
    let pid = pid.and_then(Pid::from_raw).expect("a pid");
    kill_process(pid, Signal::TERM).expect("signal");
    let status = timeout(SOON, codec.wait()).await.expect("it stops");
    assert!(status.expect("wait").success(), "cleanly");
}

/// Video jobs with the real worker API: each from its frame, with its own
/// camera, while a broken or truncated video fails only its own job.
#[tokio::test]
async fn videos_are_processed_and_a_broken_one_fails_alone() {
    let dir = Dir::new();
    let config = config(&dir, 3);
    let (repository, mut database) = real_database(&dir).await;
    let store = Store::new(dir.0.clone());
    serve_real_api(&config, &repository, UploadLimits::default());

    dir.video("library/u/a.mov", "hevc-quicktime.mov");
    queue(&repository, &mut database, 1, "library/u/a.mov", "mov").await;
    // `moov` is intact, but every sample is zeros: ffmpeg decodes nothing.
    let mut broken = fs::read(corpus_video("h264-utc-date.mp4")).expect("read");
    let samples = broken
        .windows(4)
        .position(|window| window == b"mdat")
        .expect("an mdat")
        + 4;
    broken[samples..].fill(0);
    fs::write(dir.0.join("library/u/b.mp4"), broken).expect("write");
    queue(&repository, &mut database, 2, "library/u/b.mp4", "mp4").await;
    dir.original("library/u/c.jpg", "full-exif.jpg");
    queue(&repository, &mut database, 3, "library/u/c.jpg", "jpeg").await;
    let truncated = fs::read(corpus_video("h264-utc-date.mp4")).expect("read");
    fs::write(dir.0.join("library/u/d.mp4"), &truncated[..200]).expect("write");
    queue(&repository, &mut database, 4, "library/u/d.mp4", "mp4").await;
    dir.video("library/u/e.mp4", "rotated.mp4");
    queue(&repository, &mut database, 5, "library/u/e.mp4", "mp4").await;

    let stop = watch::Sender::new(false);
    let worker = tokio::spawn(Worker::new(&config, PathBuf::from(PROGRAM)).run(stop.subscribe()));
    let (thumb, camera) = processed(&mut database, 1).await;
    assert_eq!(
        camera.as_deref(),
        Some("Apple iPhone 15 Pro"),
        "the video's"
    );
    let thumb = fs::read(store.local_file(&Key::parse(thumb).expect("a key"))).expect("read");
    assert_eq!(webp_size(&thumb), (64, 48), "its frame, never upscaled");
    let (preview, thumbhash): (String, Vec<u8>) =
        sqlx::query_as("SELECT preview_key, thumbhash FROM contents WHERE hash = ?")
            .bind([1_u8; 32].as_slice())
            .fetch_one(&mut database)
            .await
            .expect("the content");
    let preview = fs::read(store.local_file(&Key::parse(preview).expect("a key"))).expect("read");
    assert_eq!(&preview[4..12], b"ftypavif", "an AVIF preview");
    assert!(!thumbhash.is_empty(), "a ThumbHash");
    let (thumb, camera) = processed(&mut database, 5).await;
    assert_eq!(camera, None);
    let thumb = fs::read(store.local_file(&Key::parse(thumb).expect("a key"))).expect("read");
    assert_eq!(webp_size(&thumb), (48, 64), "turned by its display matrix");
    processed(&mut database, 3).await;
    // Its samples are broken; it is cut inside `moov`, before any child runs.
    for (content, error) in [(2, "ffmpeg failed"), (4, "unreadable file")] {
        let (attempts, failure) = failed(&mut database, content).await;
        assert_eq!(attempts, 1, "content {content}");
        assert!(failure.contains(error), "content {content}: {failure}");
    }

    stop.send_replace(true);
    timeout(SOON, worker)
        .await
        .expect("it stops")
        .expect("without panicking");
}

/// The binary with a stand-in ffprobe or ffmpeg that never ends, nor what it
/// starts: the lease is extended while it runs, and the deadline kills it
/// with its group, its `TMPDIR` gone before the failure is reported.
#[tokio::test]
async fn the_deadline_and_the_lease_cover_a_video_s_children() {
    async fn run_case(case: usize, hanging: &str, ffprobe: &std::path::Path) {
        let dir = Dir::new();
        let api = FakeApi::default();
        api.serve(&dir);
        let _ = config(&dir, 1);
        let bin = dir.0.join("bin");
        fs::create_dir(&bin).expect("create");
        let seconds = format!("1000.{}{case}", std::process::id());
        let program = bin.join(hanging);
        fs::write(&program, format!("#!/bin/sh\nsleep {seconds} &\nwait\n")).expect("write");
        fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).expect("chmod");
        if hanging == "ffmpeg" {
            symlink(ffprobe, bin.join("ffprobe")).expect("link");
        }
        dir.video("library/u/a.mp4", "h264-utc-date.mp4");
        let mut job = job("library/u/a.mp4");
        job.format = Format::Mp4;
        job.lease_ms = 300;
        job.job_deadline_ms = 1500;

        let codec = start_codec(&dir, 1, Some(&bin));
        api.give(vec![job]);
        let left = eventually(hanging, || process_with(&seconds)).await;
        let tmp = tmpdir_of(left);
        let error = api.failure().await;
        assert!(error.contains("deadline"), "{hanging}: {error}");
        assert!(!tmp.exists(), "{hanging}: its TMPDIR is gone");
        assert!(api.reports("extend").len() >= 2, "{hanging}: extended");
        eventually("its death", || {
            process_with(&seconds).is_none().then_some(())
        })
        .await;
        stop_codec(codec).await;
    }
    let paths = env::var_os("PATH").unwrap_or_default();
    let ffprobe = env::split_paths(&paths)
        .map(|path| path.join("ffprobe"))
        .find(|path| path.exists())
        .expect("ffprobe on the PATH");
    tokio::join!(
        run_case(0, "ffprobe", &ffprobe),
        run_case(1, "ffmpeg", &ffprobe),
    );
}

/// A WebP's width and height, from its lossy `VP8 ` chunk.
fn webp_size(webp: &[u8]) -> (u16, u16) {
    assert_eq!(
        (&webp[..4], &webp[8..16]),
        (&b"RIFF"[..], &b"WEBPVP8 "[..]),
        "a lossy WebP"
    );
    let word = |at: usize| u16::from_le_bytes([webp[at], webp[at + 1]]) & 0x3fff;
    (word(26), word(28))
}

/// Waits until a content's job has failed once: its attempts and error.
async fn failed(database: &mut SqliteConnection, content: u8) -> (i64, String) {
    for _ in 0..1400 {
        let (attempts, error): (i64, Option<String>) =
            sqlx::query_as("SELECT attempts, error FROM jobs WHERE content_hash = ?")
                .bind([content; 32].as_slice())
                .fetch_one(&mut *database)
                .await
                .expect("the job");
        if let Some(error) = error {
            return (attempts, error);
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    panic!("content {content} has not failed");
}

/// A result below `api`'s free-space reserve gets `503`, and the worker keeps
/// it, retrying with backoff, until `api` takes it.
#[tokio::test]
async fn a_result_below_the_free_space_reserve_waits_for_space() {
    let dir = Dir::new();
    let config = config(&dir, 1);
    let (repository, mut database) = real_database(&dir).await;
    dir.original("library/u/a.jpg", "full-exif.jpg");
    queue(&repository, &mut database, 1, "library/u/a.jpg", "jpeg").await;
    // No disk has that much free.
    let full = UploadLimits {
        min_free_space: u64::MAX,
        ..UploadLimits::default()
    };
    let (below, refused) = serve_real_api(&config, &repository, full);
    let stop = watch::Sender::new(false);
    let worker = tokio::spawn(Worker::new(&config, PathBuf::from(PROGRAM)).run(stop.subscribe()));

    eventually("a result refused and tried again", || {
        (*refused.lock().expect("lock") >= 2).then_some(())
    })
    .await;
    let (state, thumb): (String, Option<String>) = sqlx::query_as(
        "SELECT jobs.state, contents.thumb_key FROM jobs
         JOIN contents ON contents.hash = jobs.content_hash",
    )
    .fetch_one(&mut database)
    .await
    .expect("the job");
    assert_eq!(
        (state.as_str(), thumb),
        ("leased", None),
        "kept, not failed"
    );

    // Space comes back: the same database behind an `api` with the default reserve.
    below.abort();
    let _ = below.await;
    fs::remove_file(&config.api_socket).expect("remove the socket");
    let room = UploadLimits {
        min_free_space: 0,
        ..UploadLimits::default()
    };
    let (_api, refused) = serve_real_api(&config, &repository, room);
    processed(&mut database, 1).await;
    let jobs: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM jobs")
        .fetch_one(&mut database)
        .await
        .expect("count");
    assert_eq!(jobs, 0, "done, never failed");
    assert_eq!(*refused.lock().expect("lock"), 0, "taken at once");

    stop.send_replace(true);
    timeout(SOON, worker)
        .await
        .expect("it stops")
        .expect("without panicking");
}

/// The database of a real `api`, with its one user.
async fn real_database(dir: &Dir) -> (Repository, SqliteConnection) {
    let repository = Repository::open(&dir.0).await.expect("open the database");
    let options = SqliteConnectOptions::new().filename(dir.0.join("db/kura.sqlite"));
    let mut database = SqliteConnection::connect_with(&options)
        .await
        .expect("connect");
    sqlx::query(
        "INSERT INTO users (id, name, name_key, password_hash, created_at)
         VALUES (zeroblob(16), 'u', 'u', 'x', 0)",
    )
    .execute(&mut database)
    .await
    .expect("insert the user");
    (repository, database)
}

/// The real worker API on `config`'s socket, and how many times it answered
/// `503`.
fn serve_real_api(
    config: &CodecConfig,
    repository: &Repository,
    upload_limits: UploadLimits,
) -> (JoinHandle<()>, Arc<Mutex<u32>>) {
    let settings = Settings {
        public_url: PublicUrl::parse("https://photos.example.com").expect("public_url"),
        lan_url: None,
        trusted_proxies: vec![],
        upload_limits,
        limits: Limits::default(),
        trash_retention_days: DEFAULT_TRASH_RETENTION_DAYS,
        web_dir: "no SPA build".into(),
    };
    let data = config.data_dir.clone();
    let state = AppState::new(repository.clone(), Store::new(data), settings, None);
    let refused = Arc::new(Mutex::new(0_u32));
    let counting = {
        let refused = Arc::clone(&refused);
        axum::middleware::from_fn(
            move |request: axum::extract::Request, next: axum::middleware::Next| {
                let refused = Arc::clone(&refused);
                async move {
                    let response = next.run(request).await;
                    if response.status() == StatusCode::SERVICE_UNAVAILABLE {
                        *refused.lock().expect("lock") += 1;
                    }
                    response
                }
            },
        )
    };
    let router = workers::router(state.clone(), &config.token).layer(counting);
    let listener = UnixListener::bind(&config.api_socket).expect("listen");
    let server = tokio::spawn(server::run_workers(listener, router, state.stopping()));
    (server, refused)
}

/// Waits until a content has its thumbnail: its key and camera.
async fn processed(database: &mut SqliteConnection, content: u8) -> (String, Option<String>) {
    // Past `codec`'s longest waits between the first tries.
    for _ in 0..1400 {
        let (thumb, camera): (Option<String>, Option<String>) =
            sqlx::query_as("SELECT thumb_key, camera FROM contents WHERE hash = ?")
                .bind([content; 32].as_slice())
                .fetch_one(&mut *database)
                .await
                .expect("the content");
        if let Some(thumb) = thumb {
            return (thumb, camera);
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    panic!("content {content} is not processed");
}

/// A content with its asset and its job.
async fn queue(
    repository: &Repository,
    database: &mut SqliteConnection,
    content: u8,
    key: &str,
    format: &str,
) {
    let hash = [content; 32];
    sqlx::query("INSERT INTO contents (hash, format) VALUES (?, ?)")
        .bind(hash.as_slice())
        .bind(format)
        .execute(&mut *database)
        .await
        .expect("insert the content");
    sqlx::query(
        "INSERT INTO assets (id, user_id, content_hash, key, file_name, search_text, size,
             width, height, uploaded_at, captured_at, captured_at_file)
         VALUES (?, zeroblob(16), ?, ?, 'a.jpg', 'a.jpg', 1, 2, 3, 0,
             '2024-06-15T10:30:05.250', '2024-06-15T10:30:05.250')",
    )
    .bind(Id::generate().as_bytes().as_slice())
    .bind(hash.as_slice())
    .bind(key)
    .execute(&mut *database)
    .await
    .expect("insert the asset");
    repository
        .enqueue_job(NewJob {
            id: Id::generate(),
            content_hash: &hash,
            stage: Stage::Codec,
            user_id: None,
            priority: Priority::Interactive,
            now: now_ms(),
        })
        .await
        .expect("enqueue");
}
