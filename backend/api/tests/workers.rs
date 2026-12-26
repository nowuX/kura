//! The worker API over its real Unix socket, with the workers' own client.

use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

use api::{
    accounts::{
        auth::{Auth, Transport, now_ms},
        token::Secret,
    },
    app::{AppState, Settings},
    events::{self, Timing},
    jobs::{LEASE, Priority, Stage},
    repository::{Enqueued, NewJob, Repository, TokenKind},
    server, workers,
};
use axum::response::{IntoResponse, sse::Sse};
use bytes::Bytes;
use common::{
    config::{DEFAULT_TRASH_RETENTION_DAYS, Limits, PublicUrl, UploadLimits, WorkerToken},
    id::Id,
    metadata::Format,
    storage::Store,
    worker::{
        ClaimRequest, ClientError, CodecResult, DerivedFormat, Job, LEASE_HEADER, Lease,
        WorkerClient,
    },
};
use futures_util::StreamExt;
use http::StatusCode;
use sqlx::{Connection, SqliteConnection, sqlite::SqliteConnectOptions};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
    task::JoinHandle,
    time::timeout,
};

const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const SOON: Duration = Duration::from_secs(5);
const MOMENT: Duration = Duration::from_millis(150);

/// A multipart part: its name and its bytes.
type Part<'a> = (&'a str, &'a [u8]);

struct Instance {
    state: AppState,
    data: PathBuf,
    socket: PathBuf,
    client: WorkerClient,
    server: JoinHandle<()>,
}

impl Instance {
    async fn new() -> Self {
        Self::with(UploadLimits::default()).await
    }

    async fn with(upload_limits: UploadLimits) -> Self {
        let id = Id::generate().to_string();
        let data = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("workers-{id}"));
        let repository = Repository::open(&data).await.expect("open the database");
        // A socket path holds about 100 bytes, less than a target directory may.
        let socket = std::env::temp_dir().join(format!("k-{}.sock", &id[id.len() - 12..]));
        let token_file = data.join("token");
        fs::write(&token_file, TOKEN).expect("write the token");
        let token = WorkerToken::read("token_file", &token_file).expect("token");
        let settings = Settings {
            public_url: PublicUrl::parse("https://photos.example.com").expect("public_url"),
            lan_url: None,
            trusted_proxies: vec![],
            upload_limits,
            limits: Limits::default(),
            trash_retention_days: DEFAULT_TRASH_RETENTION_DAYS,
            web_dir: "no SPA build".into(),
        };
        let state = AppState::new(repository, Store::new(data.clone()), settings, None);
        // Not `workers::bind`: its umask is the whole process's, and the other
        // tests create directories meanwhile (tests/worker_socket.rs).
        let listener = UnixListener::bind(&socket).expect("listen");
        let server = tokio::spawn(server::run_workers(
            listener,
            workers::router(state.clone(), &token),
            state.stopping(),
        ));
        Self {
            state,
            data,
            client: WorkerClient::new(&socket, token),
            socket,
            server,
        }
    }

    async fn database(&self) -> SqliteConnection {
        let options = SqliteConnectOptions::new().filename(self.data.join("db/kura.sqlite"));
        SqliteConnection::connect_with(&options)
            .await
            .expect("connect")
    }

    async fn execute(&self, sql: &'static str, content: u8) {
        sqlx::query(sql)
            .bind([content; 32].as_slice())
            .execute(&mut self.database().await)
            .await
            .expect("execute");
    }

    /// A content with its asset, without a job.
    async fn content(&self, content: u8) {
        let hash = [content; 32];
        let mut database = self.database().await;
        sqlx::query(
            "INSERT OR IGNORE INTO users (id, name, name_key, password_hash, created_at)
             VALUES (zeroblob(16), 'u', 'u', 'x', 0)",
        )
        .execute(&mut database)
        .await
        .expect("insert the user");
        sqlx::query("INSERT INTO contents (hash, format) VALUES (?, 'png')")
            .bind(hash.as_slice())
            .execute(&mut database)
            .await
            .expect("insert the content");
        sqlx::query(
            "INSERT INTO assets (id, user_id, content_hash, key, file_name, search_text, size,
                 width, height, uploaded_at, captured_at, captured_at_file)
             VALUES (?, zeroblob(16), ?, ?, 'a.png', 'a.png', 1, 2, 3, 0,
                 '2024-06-15T10:30:05.250', '2024-06-15T10:30:05.250')",
        )
        .bind(Id::generate().as_bytes().as_slice())
        .bind(hash.as_slice())
        .bind(format!("library/u/{content}.png"))
        .execute(&mut database)
        .await
        .expect("insert the asset");
    }

    async fn enqueue(&self, content: u8) {
        let enqueued = self
            .state
            .repository()
            .enqueue_job(NewJob {
                id: Id::generate(),
                content_hash: &[content; 32],
                stage: Stage::Codec,
                user_id: None,
                priority: Priority::Bulk,
                now: now_ms(),
            })
            .await
            .expect("enqueue");
        assert_eq!(enqueued, Enqueued::New, "a new job");
    }

    /// A content with a queued job.
    async fn job(&self, content: u8) {
        self.content(content).await;
        self.enqueue(content).await;
    }

    /// A content whose job is leased.
    async fn leased(&self, content: u8) -> Job {
        self.job(content).await;
        self.claim("w").await
    }

    async fn claim(&self, worker_id: &str) -> Job {
        let jobs = timeout(SOON, self.client.claim(&slots(worker_id, 1)))
            .await
            .expect("an answer")
            .expect("a claim");
        jobs.into_iter().next().expect("a job")
    }

    /// A claim left waiting for a job.
    async fn waiting(&self, worker_id: &str) -> JoinHandle<Result<Vec<Job>, ClientError>> {
        let client = self.client.clone();
        let request = slots(worker_id, 1);
        let claim = tokio::spawn(async move { client.claim(&request).await });
        tokio::time::sleep(MOMENT).await;
        assert!(!claim.is_finished(), "the claim waits");
        claim
    }

    async fn derived(&self) -> Vec<String> {
        let mut files: Vec<String> = self
            .state
            .store()
            .list("derived")
            .map(|key| key.expect("list").to_string())
            .collect()
            .await;
        files.sort();
        files
    }

    /// State, attempts and last error of the only job.
    async fn row(&self) -> (String, i64, Option<String>) {
        sqlx::query_as("SELECT state, attempts, error FROM jobs")
            .fetch_one(&mut self.database().await)
            .await
            .expect("the only job")
    }

    /// The status of a request with `headers` (whole lines) and `body`.
    async fn status(&self, method: &str, path: &str, headers: &str, body: &[u8]) -> u16 {
        self.answer(method, path, headers, body).await.0
    }

    /// The status and the body of the answer.
    async fn answer(&self, method: &str, path: &str, headers: &str, body: &[u8]) -> (u16, String) {
        let mut stream = UnixStream::connect(&self.socket).await.expect("connect");
        let head = format!(
            "{method} {path} HTTP/1.1\r\nHost: api\r\nConnection: close\r\n\
             Content-Length: {}\r\n{headers}\r\n",
            body.len()
        );
        stream.write_all(head.as_bytes()).await.expect("head");
        // `api` may answer, and close, before it reads a refused body.
        let _ = stream.write_all(body).await;
        let mut answer = Vec::new();
        let _ = timeout(SOON, stream.read_to_end(&mut answer))
            .await
            .expect("an answer");
        let answer = String::from_utf8_lossy(&answer).into_owned();
        let status = answer
            .get(9..12)
            .and_then(|status| status.parse().ok())
            .expect("a status");
        let body = answer
            .split_once("\r\n\r\n")
            .map_or("", |(_, body)| body)
            .to_owned();
        (status, body)
    }

    async fn send_parts(&self, job: &Job, parts: &[Part<'_>]) -> (u16, String) {
        let mut body = Vec::new();
        for (name, bytes) in parts {
            body.extend_from_slice(
                format!("--b\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n")
                    .as_bytes(),
            );
            body.extend_from_slice(bytes);
            body.extend_from_slice(b"\r\n");
        }
        body.extend_from_slice(b"--b--\r\n");
        let headers = format!(
            "{}Content-Type: multipart/form-data; boundary=b\r\n",
            with_lease(job)
        );
        self.answer("POST", &path(job, "result"), &headers, &body)
            .await
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.socket);
    }
}

fn slots(worker_id: &str, slots: u32) -> ClaimRequest {
    ClaimRequest {
        worker_id: worker_id.to_owned(),
        slots,
    }
}

fn path(job: &Job, action: &str) -> String {
    format!("/internal/v1/jobs/{}/{action}", job.id)
}

fn authorization() -> String {
    format!("Authorization: Bearer {TOKEN}\r\n")
}

fn with_lease(job: &Job) -> String {
    format!(
        "{}{LEASE_HEADER}: {}\r\n",
        authorization(),
        job.lease.expose()
    )
}

fn codec_result(camera: Option<&str>) -> CodecResult {
    CodecResult {
        thumbhash: vec![1, 2, 3, 4, 5],
        camera: camera.map(str::to_owned),
        thumb: DerivedFormat::Webp,
        preview: DerivedFormat::Avif,
    }
}

fn payload() -> Vec<u8> {
    serde_json::to_vec(&codec_result(None)).expect("json")
}

fn is_status(error: &ClientError, expected: StatusCode) -> bool {
    matches!(error, ClientError::Status(status) if *status == expected)
}

#[tokio::test]
async fn results_and_last_failures_are_sent_as_events() {
    let instance = Instance::new().await;
    let job = instance.leased(1).await;
    sqlx::query(
        "INSERT INTO tokens (id, user_id, kind, secret_hash, name, created_at, last_used_at,
             expires_at)
         VALUES (zeroblob(16), zeroblob(16), 'session', zeroblob(32), 's', 0, 0, 1 << 60)",
    )
    .execute(&mut instance.database().await)
    .await
    .expect("insert a session");
    let auth = Auth {
        token_id: Id::from_bytes([0; 16]),
        user_id: Id::from_bytes([0; 16]),
        kind: TokenKind::Session,
        is_owner: false,
        transport: Transport::Cookie,
    };
    let timing = Timing {
        batch: Duration::ZERO,
        ..Timing::default()
    };
    let response = Sse::new(events::stream(instance.state.clone(), auth, timing)).into_response();
    let mut stream = response.into_body().into_data_stream();
    let mut next = async || {
        let chunk = timeout(SOON, stream.next()).await.expect("in time");
        let chunk = chunk.expect("open").expect("the body does not fail");
        String::from_utf8(chunk.to_vec()).expect("text")
    };
    assert_eq!(next().await, ": keepalive\n\n");

    instance
        .client
        .result(&job, &codec_result(None), b"t", b"p")
        .await
        .expect("result");
    let updated = next().await;
    assert!(updated.starts_with("event: asset.updated\n"), "{updated}");

    instance.job(2).await;
    instance
        .execute(
            "UPDATE jobs SET attempts = 2 WHERE content_hash = ? AND attempts = 0",
            2,
        )
        .await;
    let job = instance.claim("w").await;
    instance
        .client
        .fail(&job, "cannot decode")
        .await
        .expect("fail");
    let failed = next().await;
    assert!(failed.starts_with("event: asset.updated\n"), "{failed}");
    assert_ne!(failed, updated, "another asset");

    // A failure with attempts left changes nothing to show.
    let job = instance.leased(3).await;
    instance
        .client
        .fail(&job, "cannot decode")
        .await
        .expect("fail");
    assert!(
        timeout(MOMENT, stream.next()).await.is_err(),
        "no event for a retry"
    );
}

#[tokio::test]
async fn every_route_needs_the_token() {
    let instance = Instance::new().await;
    let job = instance.leased(1).await;
    let wrong = format!("Authorization: Bearer {}\r\n", TOKEN.replace('0', "1"));
    for headers in ["", &wrong, &format!("Authorization: Basic {TOKEN}\r\n")] {
        for path in [
            "/internal/v1/jobs/claim",
            &path(&job, "extend"),
            &path(&job, "fail"),
            &path(&job, "release"),
            &path(&job, "result"),
            "/elsewhere",
        ] {
            let answer = instance.answer("POST", path, headers, b"").await;
            assert_eq!(answer, (401, String::new()), "{path} with {headers:?}");
        }
    }
    let status = instance
        .status("POST", "/elsewhere", &authorization(), b"")
        .await;
    assert_eq!(status, 404);
}

#[tokio::test]
async fn refusals_are_bare_statuses() {
    let instance = Instance::new().await;
    let job = instance.leased(1).await;
    let json = format!("{}Content-Type: application/json\r\n", authorization());
    let too_large = vec![b' '; 300 * 1024];
    let malformed_lease = format!("{}{LEASE_HEADER}: x\r\n", authorization());
    for (method, path, headers, body, expected) in [
        ("GET", "/internal/v1/jobs/claim", &*json, &b""[..], 405),
        ("POST", "/internal/v1/jobs/claim", &json, b"{", 400),
        (
            "POST",
            "/internal/v1/jobs/claim",
            &authorization(),
            b"{\"worker_id\":\"w\",\"slots\":1}",
            400,
        ),
        (
            "POST",
            "/internal/v1/jobs/claim",
            &json,
            b"{\"worker_id\":\"w\",\"slots\":-1}",
            400,
        ),
        ("POST", "/internal/v1/jobs/claim", &json, &too_large, 413),
        ("POST", &path(&job, "release"), &json, b"", 400),
        ("POST", &path(&job, "release"), &malformed_lease, b"", 400),
        (
            "POST",
            "/internal/v1/jobs/x/release",
            &with_lease(&job),
            b"",
            404,
        ),
        ("POST", &path(&job, "result"), &with_lease(&job), b"", 400),
        ("POST", &path(&job, "fail"), &with_lease(&job), b"", 400),
    ] {
        let answer = instance.answer(method, path, headers, body).await;
        assert_eq!(answer, (expected, String::new()), "{method} {path}");
    }
    assert_eq!(instance.row().await.0, "leased", "nothing changed");
}

#[tokio::test]
async fn a_claim_names_its_worker_and_1_to_64_slots() {
    let instance = Instance::new().await;
    for request in [
        slots("", 1),
        slots("a b", 1),
        slots(&"x".repeat(129), 1),
        slots("w", 0),
        slots("w", 65),
    ] {
        let error = instance.client.claim(&request).await.expect_err("refused");
        assert!(is_status(&error, StatusCode::BAD_REQUEST), "{request:?}");
    }
}

#[tokio::test]
async fn a_job_carries_what_the_worker_needs() {
    let instance = Instance::new().await;
    for content in 1..=3 {
        instance.job(content).await;
    }
    let jobs = instance
        .client
        .claim(&slots("w", 2))
        .await
        .expect("a claim");
    assert_eq!(jobs.len(), 2, "as many as its slots");
    assert_eq!(jobs[0].key.as_str(), "library/u/1.png");
    assert_eq!(jobs[0].format, Format::Png);
    assert_eq!(jobs[0].lease_length(), LEASE);
    assert_eq!(jobs[0].deadline(), Limits::default().job_deadline);
    assert_eq!(
        jobs[0].max_image_pixels,
        UploadLimits::default().max_image_pixels
    );

    let instance = Instance::with(UploadLimits {
        max_image_pixels: 1_234_567,
        ..UploadLimits::default()
    })
    .await;
    assert_eq!(
        instance.leased(1).await.max_image_pixels,
        1_234_567,
        "from api's configuration"
    );
}

#[tokio::test]
async fn a_job_without_an_asset_is_never_claimed() {
    let instance = Instance::new().await;
    instance.content(1).await;
    instance
        .execute("DELETE FROM assets WHERE content_hash = ?", 1)
        .await;
    instance.enqueue(1).await;
    instance.waiting("w").await.abort();
    assert_eq!(instance.row().await, ("queued".to_owned(), 0, None));
}

#[tokio::test]
async fn a_job_whose_content_is_being_purged_waits() {
    let instance = Instance::new().await;
    instance.content(1).await;
    instance
        .execute("UPDATE assets SET purging = 1 WHERE content_hash = ?", 1)
        .await;
    instance.enqueue(1).await;
    // Its only copy is being purged.
    let waiting = instance.waiting("w").await;
    assert_eq!(
        instance.row().await,
        ("queued".to_owned(), 0, None),
        "no attempt counted"
    );
    // Uploaded again before the purge deleted it.
    let mut database = instance.database().await;
    sqlx::query(
        "INSERT INTO assets (id, user_id, content_hash, key, file_name, search_text, size,
             width, height, uploaded_at, captured_at, captured_at_file)
         VALUES (?, zeroblob(16), ?, 'library/u/again.png', 'a.png', 'a.png', 1, 2, 3, 0,
             '2024-06-15T10:30:05.250', '2024-06-15T10:30:05.250')",
    )
    .bind(Id::generate().as_bytes().as_slice())
    .bind([1_u8; 32].as_slice())
    .execute(&mut database)
    .await
    .expect("insert the new copy");
    waiting.abort();
    assert_eq!(
        instance.claim("w").await.key.as_str(),
        "library/u/again.png"
    );
}

#[tokio::test]
async fn a_job_reads_a_copy_not_marked_for_purge() {
    let instance = Instance::new().await;
    instance.content(1).await;
    instance
        .execute("UPDATE assets SET purging = 1 WHERE content_hash = ?", 1)
        .await;
    let mut database = instance.database().await;
    sqlx::query(
        "INSERT INTO assets (id, user_id, content_hash, key, file_name, search_text, size,
             width, height, uploaded_at, captured_at, captured_at_file)
         VALUES (?, zeroblob(16), ?, 'library/u/kept.png', 'a.png', 'a.png', 1, 2, 3, 0,
             '2024-06-15T10:30:05.250', '2024-06-15T10:30:05.250')",
    )
    .bind(Id::generate().as_bytes().as_slice())
    .bind([1_u8; 32].as_slice())
    .execute(&mut database)
    .await
    .expect("insert a second copy");
    instance.enqueue(1).await;
    assert_eq!(instance.claim("w").await.key.as_str(), "library/u/kept.png");
}

#[tokio::test]
async fn a_claim_waits_for_a_job() {
    let instance = Instance::new().await;
    let claim = instance.waiting("w").await;
    instance.job(1).await;
    let jobs = timeout(SOON, claim).await.expect("woken").expect("task");
    let job = jobs.expect("a claim").remove(0);

    let claim = instance.waiting("w").await;
    instance.client.release(&job).await.expect("release");
    let jobs = timeout(SOON, claim).await.expect("woken").expect("task");
    let again = jobs.expect("a claim").remove(0);
    assert_eq!(again.id, job.id, "released to the other claim");
    assert_ne!(again.lease, job.lease, "each claim has its own lease");
}

#[tokio::test]
async fn a_claim_wakes_when_a_retry_is_due() {
    let instance = Instance::new().await;
    instance.job(1).await;
    sqlx::query("UPDATE jobs SET run_after = ?")
        .bind(now_ms() + 600)
        .execute(&mut instance.database().await)
        .await
        .expect("delay it");
    let claim = instance.waiting("w").await;
    let jobs = timeout(SOON, claim).await.expect("woken").expect("task");
    assert_eq!(jobs.expect("a claim").len(), 1);
}

#[tokio::test]
async fn a_worker_waits_on_one_claim_at_a_time() {
    let instance = Instance::new().await;
    let claim = instance.waiting("w").await;
    let error = instance
        .client
        .claim(&slots("w", 1))
        .await
        .expect_err("it has one");
    assert!(is_status(&error, StatusCode::TOO_MANY_REQUESTS), "{error}");

    claim.abort();
    tokio::time::sleep(MOMENT).await;
    instance.job(1).await;
    instance.claim("w").await;
}

#[tokio::test]
async fn at_most_64_claims_wait() {
    let instance = Instance::new().await;
    let mut claims = Vec::new();
    for n in 0..64 {
        let client = instance.client.clone();
        claims.push(tokio::spawn(async move {
            client.claim(&slots(&format!("w{n}"), 1)).await
        }));
    }
    tokio::time::sleep(MOMENT * 4).await;
    let error = instance
        .client
        .claim(&slots("another", 1))
        .await
        .expect_err("64 wait");
    assert!(is_status(&error, StatusCode::TOO_MANY_REQUESTS), "{error}");
    assert!(
        claims.iter().all(|claim| !claim.is_finished()),
        "all 64 still wait"
    );
}

#[tokio::test]
async fn a_result_is_stored_with_its_files() {
    let instance = Instance::new().await;
    let job = instance.leased(1).await;
    instance
        .client
        .result(
            &job,
            &codec_result(Some(" Canon\u{202E} EOS\u{0} ")),
            b"thumb",
            b"preview",
        )
        .await
        .expect("accepted");

    let (thumb_key, preview_key, thumbhash, camera): (String, String, Vec<u8>, Option<String>) =
        sqlx::query_as("SELECT thumb_key, preview_key, thumbhash, camera FROM contents")
            .fetch_one(&mut instance.database().await)
            .await
            .expect("the content");
    let thumb = blake3::hash(b"thumb").to_hex();
    assert_eq!(
        thumb_key,
        format!("derived/thumbs/{}/{thumb}.webp", &thumb[..2])
    );
    let preview = blake3::hash(b"preview").to_hex();
    assert_eq!(
        preview_key,
        format!("derived/previews/{}/{preview}.avif", &preview[..2])
    );
    assert_eq!(thumbhash, [1, 2, 3, 4, 5]);
    assert_eq!(camera.as_deref(), Some("Canon_ EOS_"));
    let mut keys = vec![thumb_key, preview_key];
    keys.sort();
    assert_eq!(instance.derived().await, keys);
    let jobs: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM jobs")
        .fetch_one(&mut instance.database().await)
        .await
        .expect("count");
    assert_eq!(jobs, 0, "no row means done");
    let error = instance
        .client
        .result(&job, &codec_result(None), b"thumb", b"preview")
        .await
        .expect_err("already delivered");
    assert!(matches!(error, ClientError::LeaseLost), "{error}");
}

/// The keys of a thumbnail and a preview, as `derived` lists them.
fn derived_keys(thumb: &[u8], preview: &[u8]) -> Vec<String> {
    let key = |kind, bytes, extension| {
        let hash = blake3::hash(bytes).to_hex();
        format!("derived/{kind}/{}/{hash}.{extension}", &hash[..2])
    };
    vec![
        key("previews", preview, "avif"),
        key("thumbs", thumb, "webp"),
    ]
}

#[tokio::test]
async fn a_new_result_replaces_the_files_of_the_one_before() {
    let instance = Instance::new().await;
    instance.content(1).await;
    for (thumb, preview) in [
        (&b"thumb"[..], &b"preview"[..]),
        (b"new thumb", b"new preview"),
        (b"new thumb", b"another preview"),
        // The same files again.
        (b"new thumb", b"another preview"),
    ] {
        instance.enqueue(1).await;
        let job = instance.claim("w").await;
        instance
            .client
            .result(&job, &codec_result(None), thumb, preview)
            .await
            .expect("accepted");
        let keys = derived_keys(thumb, preview);
        assert_eq!(instance.derived().await, keys, "only the current ones");
        let stored: (String, String) =
            sqlx::query_as("SELECT preview_key, thumb_key FROM contents")
                .fetch_one(&mut instance.database().await)
                .await
                .expect("the content");
        assert_eq!([stored.0, stored.1], keys[..]);
    }
}

#[tokio::test]
async fn a_replaced_file_another_content_uses_stays() {
    let instance = Instance::new().await;
    for content in [1, 2] {
        let job = instance.leased(content).await;
        instance
            .client
            .result(&job, &codec_result(None), b"thumb", b"preview")
            .await
            .expect("accepted");
    }
    let mut old = derived_keys(b"thumb", b"preview");
    let new = derived_keys(b"new thumb", b"new preview");
    old.extend(new.clone());
    old.sort();
    for (content, left) in [(1, old), (2, new)] {
        instance.enqueue(content).await;
        let job = instance.claim("w").await;
        instance
            .client
            .result(&job, &codec_result(None), b"new thumb", b"new preview")
            .await
            .expect("accepted");
        assert_eq!(instance.derived().await, left, "after content {content}");
    }
}

#[tokio::test]
async fn a_result_is_stored_whole_even_if_its_worker_hangs_up() {
    let instance = Instance::new().await;
    let job = instance.leased(1).await;
    // Another connection has the writer, so the result waits.
    let mut busy = instance.database().await;
    sqlx::query("BEGIN IMMEDIATE")
        .execute(&mut busy)
        .await
        .expect("begin");
    let client = instance.client.clone();
    let result = tokio::spawn(async move {
        client
            .result(&job, &codec_result(None), b"thumb", b"preview")
            .await
    });
    tokio::time::sleep(MOMENT).await;
    assert!(!result.is_finished(), "it waits");
    result.abort();
    tokio::time::sleep(MOMENT).await;
    sqlx::query("COMMIT")
        .execute(&mut busy)
        .await
        .expect("commit");
    timeout(SOON, async {
        let mut left = 1;
        while left > 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
            left = sqlx::query_scalar("SELECT COUNT(*) FROM jobs")
                .fetch_one(&mut busy)
                .await
                .expect("count");
        }
    })
    .await
    .expect("it is stored");
    assert_eq!(instance.derived().await, derived_keys(b"thumb", b"preview"));
}

#[tokio::test]
async fn a_result_has_exactly_its_parts_within_their_caps() {
    const THUMB_CAP: usize = 2 * 1024 * 1024;
    const PREVIEW_CAP: usize = 8 * 1024 * 1024;
    let instance = Instance::new().await;
    let job = instance.leased(1).await;
    let payload = payload();
    let result = ("result", payload.as_slice());
    let thumb = ("thumb", &b"t"[..]);
    let preview = ("preview", &b"p"[..]);
    let big_thumb = vec![0; THUMB_CAP + 1];
    let big_preview = vec![0; PREVIEW_CAP + 1];
    let cases: [(&str, &[Part<'_>], u16); 14] = [
        ("no parts", &[], 400),
        ("no payload", &[thumb, preview], 400),
        ("no thumbnail", &[result, preview], 400),
        ("no preview", &[result, thumb], 400),
        ("two payloads", &[result, result, thumb, preview], 400),
        ("two thumbnails", &[result, thumb, thumb, preview], 400),
        ("two previews", &[result, thumb, preview, preview], 400),
        (
            "an extra part",
            &[result, thumb, preview, ("more", b"m")],
            400,
        ),
        (
            "an empty thumbnail",
            &[result, ("thumb", b""), preview],
            400,
        ),
        ("not JSON", &[("result", b"{"), thumb, preview], 400),
        (
            "an unknown encoder",
            &[
                (
                    "result",
                    br#"{"thumbhash":[1],"camera":null,"thumb":"svg","preview":"webp"}"#,
                ),
                thumb,
                preview,
            ],
            400,
        ),
        (
            "no ThumbHash",
            &[
                (
                    "result",
                    br#"{"thumbhash":[],"camera":null,"thumb":"webp","preview":"webp"}"#,
                ),
                thumb,
                preview,
            ],
            400,
        ),
        (
            "a big thumbnail",
            &[result, ("thumb", &big_thumb), preview],
            413,
        ),
        (
            "a big preview",
            &[result, thumb, ("preview", &big_preview)],
            413,
        ),
    ];
    for (case, parts, expected) in cases {
        let answer = instance.send_parts(&job, parts).await;
        assert_eq!(answer, (expected, String::new()), "{case}");
    }
    assert_eq!(instance.derived().await, [""; 0], "nothing is stored");
    assert_eq!(instance.row().await.0, "leased");

    // At its caps and in another order, it is accepted.
    let answer = instance
        .send_parts(
            &job,
            &[
                ("preview", &big_preview[1..]),
                ("thumb", &big_thumb[1..]),
                result,
            ],
        )
        .await;
    assert_eq!(answer, (204, String::new()));
}

#[tokio::test]
async fn a_lost_lease_answers_409_and_stores_nothing() {
    let instance = Instance::new().await;
    let job = instance.leased(1).await;
    let mut stolen = job.clone();
    stolen.lease = Lease::new(Secret::generate().expose());
    let mut unknown = job.clone();
    unknown.id = Id::generate();
    for job in [&stolen, &unknown] {
        assert_lease_lost(&instance, job).await;
    }
    assert_eq!(instance.row().await.0, "leased");

    instance
        .execute(
            "UPDATE jobs SET lease_expires_at = 1 WHERE content_hash = ?",
            1,
        )
        .await;
    assert_lease_lost(&instance, &job).await;
}

#[tokio::test]
async fn a_result_below_the_free_space_reserve_answers_503_and_stores_nothing() {
    // No disk has that much free.
    let instance = Instance::with(UploadLimits {
        min_free_space: u64::MAX,
        ..UploadLimits::default()
    })
    .await;
    let job = instance.leased(1).await;
    for _ in 0..2 {
        let error = instance
            .client
            .result(&job, &codec_result(None), b"thumb", b"preview")
            .await
            .expect_err("below the reserve");
        assert!(
            is_status(&error, StatusCode::SERVICE_UNAVAILABLE),
            "{error}"
        );
    }
    assert_eq!(instance.derived().await, [""; 0], "nothing is stored");
    assert_eq!(
        instance.row().await.0,
        "leased",
        "still leased: it is retried"
    );
    instance
        .client
        .extend(&job)
        .await
        .expect("the lease is extended as usual");
    // A lost lease is told apart, so its result is discarded, not retried.
    let mut stolen = job.clone();
    stolen.lease = Lease::new(Secret::generate().expose());
    let error = instance
        .client
        .result(&stolen, &codec_result(None), b"thumb", b"preview")
        .await
        .expect_err("lost");
    assert!(matches!(error, ClientError::LeaseLost), "{error}");
}

async fn assert_lease_lost(instance: &Instance, job: &Job) {
    let client = &instance.client;
    let result = codec_result(None);
    for (request, answer) in [
        ("extend", client.extend(job).await),
        ("fail", client.fail(job, "x").await),
        ("release", client.release(job).await),
        ("result", client.result(job, &result, b"t", b"p").await),
    ] {
        assert!(
            matches!(answer, Err(ClientError::LeaseLost)),
            "{request}: {answer:?}"
        );
    }
    assert_eq!(instance.derived().await, [""; 0], "nothing is stored");
}

#[tokio::test]
async fn a_purged_content_stores_nothing() {
    let instance = Instance::new().await;
    let job = instance.leased(1).await;
    // Purged while the worker processes it: the job goes with the content.
    instance
        .execute(
            "UPDATE assets SET trashed_at = 1, purging = 1 WHERE content_hash = ?",
            1,
        )
        .await;
    let repository = instance.state.repository();
    let marked: Vec<Id> = repository
        .marked_assets(None, 10)
        .await
        .expect("marked")
        .into_iter()
        .map(|asset| asset.id)
        .collect();
    drop(repository.delete_marked(&marked).await.expect("purge"));
    let error = instance
        .client
        .result(&job, &codec_result(None), b"t", b"p")
        .await
        .expect_err("purged");
    assert!(matches!(error, ClientError::LeaseLost), "{error}");
    assert_eq!(instance.derived().await, [""; 0], "nothing is stored");
}

#[tokio::test]
async fn an_extension_lengthens_the_lease() {
    let instance = Instance::new().await;
    let job = instance.leased(1).await;
    let expires = "SELECT lease_expires_at FROM jobs";
    sqlx::query("UPDATE jobs SET lease_expires_at = ?")
        .bind(now_ms() + 5_000)
        .execute(&mut instance.database().await)
        .await
        .expect("shorten it");
    instance.client.extend(&job).await.expect("extended");
    let expires: i64 = sqlx::query_scalar(expires)
        .fetch_one(&mut instance.database().await)
        .await
        .expect("the lease");
    assert!(expires > now_ms() + 50_000, "its full length from now");
}

#[tokio::test]
async fn a_failure_is_cleaned_and_counted() {
    let instance = Instance::new().await;
    let job = instance.leased(1).await;
    let error = format!("bad\u{1b}[31m\n{}", "é".repeat(2000));
    instance.client.fail(&job, &error).await.expect("recorded");
    let (state, attempts, error) = instance.row().await;
    assert_eq!((state.as_str(), attempts), ("queued", 1));
    let error = error.expect("an error");
    assert!(error.starts_with("bad_[31m_é"), "{error}");
    assert!((1023..=1024).contains(&error.len()), "{}", error.len());
}

#[tokio::test]
async fn a_release_counts_no_attempt() {
    let instance = Instance::new().await;
    let job = instance.leased(1).await;
    instance.client.release(&job).await.expect("released");
    let (state, attempts, error) = instance.row().await;
    assert_eq!((state.as_str(), attempts, error), ("queued", 0, None));
}

#[tokio::test]
async fn a_stop_ends_the_claims_and_still_takes_releases() {
    let mut instance = Instance::new().await;
    let job = instance.leased(1).await;
    let claim = instance.waiting("another").await;
    instance.state.stop();

    let answer = timeout(SOON, claim).await.expect("ended").expect("task");
    let error = answer.expect_err("no job");
    assert!(
        is_status(&error, StatusCode::SERVICE_UNAVAILABLE),
        "{error}"
    );
    instance.client.release(&job).await.expect("released");
    let error = instance
        .client
        .claim(&slots("w", 1))
        .await
        .expect_err("stopping");
    assert!(
        is_status(&error, StatusCode::SERVICE_UNAVAILABLE),
        "{error}"
    );
    assert_eq!(instance.row().await.0, "queued");

    timeout(SOON, &mut instance.server)
        .await
        .expect("the worker API ends")
        .expect("without panicking");
    let error = instance.client.release(&job).await.expect_err("stopped");
    assert!(matches!(error, ClientError::Unreachable(_)), "{error}");
}

#[tokio::test]
async fn a_stop_is_not_held_by_an_idle_connection() {
    let mut instance = Instance::new().await;
    let mut stream = UnixStream::connect(&instance.socket)
        .await
        .expect("connect");
    let head = Bytes::from(format!(
        "POST /internal/v1/jobs/{}/result HTTP/1.1\r\nHost: api\r\n{}Content-Length: 9\r\n\r\n",
        Id::generate(),
        authorization()
    ));
    stream.write_all(&head).await.expect("half a request");
    instance.state.stop();
    timeout(SOON, &mut instance.server)
        .await
        .expect("the worker API ends")
        .expect("without panicking");
}
