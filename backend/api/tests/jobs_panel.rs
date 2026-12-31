//! The jobs panel through the real routers: the counts, the workers, the jobs
//! in progress, the failed ones, retrying them, and reprocessing everything.

use std::{
    collections::BTreeSet,
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

use api::{
    accounts::{auth::now_ms, token::Secret},
    app::{AppState, Settings, router},
    jobs::{LeaseError, Stage},
    repository::{AdminError, Claim, NewSession, NewUser, Repository, Requester},
    workers,
};
use axum::{Router, body::Body};
use common::{
    config::{DEFAULT_TRASH_RETENTION_DAYS, Limits, PublicUrl, UploadLimits, WorkerToken},
    id::Id,
    storage::Store,
    worker::{CodecResult, DerivedFormat, LEASE_HEADER, PREVIEW_PART, RESULT_PART, THUMB_PART},
};
use futures_util::StreamExt;
use http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::{Connection, SqliteConnection, sqlite::SqliteConnectOptions};
use tokio::sync::OnceCell;
use tower::ServiceExt;

const ORIGIN: &str = "https://photos.example.com";
const JOBS: &str = "/api/v1/admin/jobs";
const RETRY: &str = "/api/v1/admin/jobs/retry";
const REPROCESS: &str = "/api/v1/admin/jobs/reprocess-all";
const PASSWORD: &str = "correct horse battery staple";
const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const SOON: Duration = Duration::from_secs(10);
const HOUR_MS: i64 = 60 * 60 * 1000;

async fn owner_password_hash(state: &AppState) -> String {
    static HASH: OnceCell<String> = OnceCell::const_new();
    HASH.get_or_init(|| async { state.hasher().hash(PASSWORD).await.expect("hash") })
        .await
        .clone()
}

struct Instance {
    state: AppState,
    data: PathBuf,
    owner: Id,
    /// The owner's stored hash of [`PASSWORD`].
    hash: String,
    /// The owner's session, and its cookie.
    session: Id,
    cookie: String,
}

impl Instance {
    async fn new() -> Self {
        Self::with(UploadLimits::default()).await
    }

    async fn with(upload_limits: UploadLimits) -> Self {
        let data = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("panel-{}", Id::generate()));
        let repository = Repository::open(&data).await.expect("open the database");
        let settings = Settings {
            public_url: PublicUrl::parse(ORIGIN).expect("public_url"),
            lan_url: None,
            trusted_proxies: vec![],
            upload_limits,
            limits: Limits::default(),
            trash_retention_days: DEFAULT_TRASH_RETENTION_DAYS,
            web_dir: "no SPA build".into(),
        };
        let state = AppState::new(repository, Store::new(data.clone()), settings, None);
        let hash = owner_password_hash(&state).await;
        let owner = Id::generate();
        let session_id = Id::generate();
        let now = now_ms();
        let owner_row = NewUser {
            id: owner,
            name: "Olga",
            name_key: "olga",
            password_hash: &hash,
            now,
        };
        let secret = Secret::generate();
        let secret_hash = secret.hash();
        let session = NewSession {
            id: session_id,
            user_id: owner,
            secret_hash: &secret_hash,
            name: "Firefox on Linux",
            now,
            expires_at: now + HOUR_MS,
            keep: 10,
            password_hash: None,
        };
        let repository = state.repository();
        repository.create_owner(owner_row).await.expect("the owner");
        repository.create_session(session).await.expect("a session");
        Self {
            state,
            data,
            owner,
            hash,
            session: session_id,
            cookie: format!("__Host-kura_session={}", secret.expose()),
        }
    }

    async fn database(&self) -> SqliteConnection {
        let options = SqliteConnectOptions::new().filename(self.data.join("db/kura.sqlite"));
        SqliteConnection::connect_with(&options)
            .await
            .expect("connect")
    }

    /// Another user, who has nothing to do with the panel.
    async fn user(&self, name: &str) -> Id {
        let id = Id::generate();
        sqlx::query(
            "INSERT INTO users (id, name, name_key, password_hash, created_at)
             VALUES (?1, ?2, ?2, 'x', 0)",
        )
        .bind(id.as_bytes().as_slice())
        .bind(name)
        .execute(&mut self.database().await)
        .await
        .expect("insert a user");
        id
    }

    async fn content(&self, content: u8, format: &str) {
        sqlx::query("INSERT INTO contents (hash, format) VALUES (?, ?)")
            .bind([content; 32].as_slice())
            .bind(format)
            .execute(&mut self.database().await)
            .await
            .expect("insert a content");
    }

    /// A user's asset of a content.
    async fn asset(&self, content: u8, user_id: Id, file_name: &str, uploaded_at: i64) {
        let id = Id::generate();
        sqlx::query(
            "INSERT INTO assets (id, user_id, content_hash, key, file_name, search_text, size,
                 width, height, uploaded_at, captured_at, captured_at_file)
             VALUES (?1, ?2, ?3, 'library/' || hex(?1), ?4, ?4, 1, 2, 3, ?5,
                 '2024-06-15T10:30:05.250', '2024-06-15T10:30:05.250')",
        )
        .bind(id.as_bytes().as_slice())
        .bind(user_id.as_bytes().as_slice())
        .bind([content; 32].as_slice())
        .bind(file_name)
        .bind(uploaded_at)
        .execute(&mut self.database().await)
        .await
        .expect("insert an asset");
    }

    /// A job as stored: `state` is `queued`, `leased` (to worker `w`) or
    /// `failed`, and `at` when it became so.
    async fn job(&self, content: u8, priority: &str, state: &str, at: i64) -> Id {
        let id = Id::generate();
        sqlx::query(
            "INSERT INTO jobs (id, content_hash, stage, priority, state, attempts, queued_at,
                 run_after, worker_id, lease_hash, leased_at, lease_expires_at, error, failed_at)
             VALUES (?1, ?2, 'codec', ?3, ?4, iif(?4 = 'failed', 3, 0), 0, 0,
                 iif(?4 = 'leased', 'w', NULL), iif(?4 = 'leased', zeroblob(32), NULL),
                 iif(?4 = 'leased', ?5, NULL), iif(?4 = 'leased', ?5 + 60000, NULL),
                 iif(?4 = 'failed', 'cannot decode', NULL), iif(?4 = 'failed', ?5, NULL))",
        )
        .bind(id.as_bytes().as_slice())
        .bind([content; 32].as_slice())
        .bind(priority)
        .bind(state)
        .bind(at)
        .execute(&mut self.database().await)
        .await
        .expect("insert a job");
        id
    }

    /// A photo of the owner with its job.
    async fn photo(&self, content: u8, priority: &str, state: &str, at: i64) -> Id {
        self.content(content, "jpeg").await;
        self.asset(content, self.owner, &format!("{content}.jpg"), 0)
            .await;
        self.job(content, priority, state, at).await
    }

    /// Sets a column of the assets with that file name.
    async fn mark(&self, column: &str, file_name: &str) {
        let query = format!("UPDATE assets SET {column} = 1 WHERE file_name = ?");
        let marked = sqlx::query(sqlx::AssertSqlSafe(query))
            .bind(file_name)
            .execute(&mut self.database().await)
            .await
            .expect("mark an asset");
        assert_eq!(marked.rows_affected(), 1, "{file_name}");
    }

    async fn panel(&self) -> Value {
        let request = Request::get(JOBS)
            .header(header::COOKIE, &self.cookie)
            .body(Body::empty())
            .expect("request");
        let (status, body) = send(router(self.state.clone()), request).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body
    }

    async fn retry(&self, body: &Value) -> (StatusCode, Value) {
        self.post(RETRY, body).await
    }

    /// Asks to reprocess everything, with that password.
    async fn reprocess(&self, current_password: &str) -> (StatusCode, Value) {
        let body = json!({ "current_password": current_password });
        self.post(REPROCESS, &body).await
    }

    /// A content's job as stored.
    async fn stored(&self, content: u8) -> Option<StoredJob> {
        sqlx::query_as(
            "SELECT id, user_id, priority, state, attempts, queued_at, run_after, worker_id, error,
                 failed_at
             FROM jobs WHERE content_hash = ?",
        )
        .bind([content; 32].as_slice())
        .fetch_optional(&mut self.database().await)
        .await
        .expect("read the job")
    }

    async fn execute(&self, sql: &'static str) {
        sqlx::query(sql)
            .execute(&mut self.database().await)
            .await
            .expect(sql);
    }

    async fn post(&self, path: &str, body: &Value) -> (StatusCode, Value) {
        let request = Request::post(path)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ORIGIN, ORIGIN)
            .header(header::COOKIE, &self.cookie)
            .body(Body::from(body.to_string()))
            .expect("request");
        send(router(self.state.clone()), request).await
    }

    /// The worker API over the same state.
    fn worker_api(&self) -> Router {
        let file = self.data.join("token");
        fs::write(&file, TOKEN).expect("write the token");
        let token = WorkerToken::read("token_file", &file).expect("token");
        workers::router(self.state.clone(), &token)
    }

    /// The derived files on the disk, checking that they are exactly the ones
    /// the contents use.
    async fn derived(&self) -> BTreeSet<String> {
        let used: Vec<String> = sqlx::query_scalar(
            "SELECT thumb_key FROM contents WHERE thumb_key IS NOT NULL
             UNION SELECT preview_key FROM contents WHERE preview_key IS NOT NULL",
        )
        .fetch_all(&mut self.database().await)
        .await
        .expect("read the keys");
        let files: BTreeSet<String> = self
            .state
            .store()
            .list("derived")
            .map(|key| key.expect("list").to_string())
            .collect()
            .await;
        assert_eq!(files, BTreeSet::from_iter(used), "no more and no less");
        files
    }

    /// The states of the assets in the timeline's only month.
    async fn asset_states(&self) -> Vec<String> {
        let request = Request::get("/api/v1/timeline/buckets/2024-06")
            .header(header::COOKIE, &self.cookie)
            .body(Body::empty())
            .expect("request");
        let (status, page) = send(router(self.state.clone()), request).await;
        assert_eq!(status, StatusCode::OK, "{page}");
        let items = page["items"].as_array().expect("items");
        items
            .iter()
            .map(|item| item["state"].as_str().expect("a state").to_owned())
            .collect()
    }

    /// The panel once it lists `count` workers.
    async fn panel_with_workers(&self, count: usize) -> Value {
        tokio::time::timeout(SOON, async {
            loop {
                let panel = self.panel().await;
                if panel["workers"].as_array().expect("workers").len() == count {
                    return panel;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the workers are listed")
    }
}

/// A row of `jobs`, without its content and its lease.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
struct StoredJob {
    id: Vec<u8>,
    user_id: Option<Vec<u8>>,
    priority: String,
    state: String,
    attempts: i64,
    queued_at: i64,
    run_after: i64,
    worker_id: Option<String>,
    error: Option<String>,
    failed_at: Option<i64>,
}

async fn send(router: Router, request: Request<Body>) -> (StatusCode, Value) {
    let response = router.oneshot(request).await.expect("the router answers");
    let status = response.status();
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

fn claim(worker_id: &str, slots: u32) -> Request<Body> {
    Request::post("/internal/v1/jobs/claim")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
        .body(Body::from(
            json!({ "worker_id": worker_id, "slots": slots }).to_string(),
        ))
        .expect("request")
}

/// A claimed job's result, with these bytes as its thumbnail and its preview.
fn result(job: &Value, thumb: &str, preview: &str) -> Request<Body> {
    let payload = CodecResult {
        thumbhash: vec![1, 2, 3, 4, 5],
        camera: None,
        thumb: DerivedFormat::Webp,
        preview: DerivedFormat::Avif,
    };
    let payload = serde_json::to_string(&payload).expect("json");
    let parts = [
        (RESULT_PART, payload.as_str()),
        (THUMB_PART, thumb),
        (PREVIEW_PART, preview),
    ];
    let mut body = String::new();
    for (name, bytes) in parts {
        write!(
            body,
            "--b\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{bytes}\r\n"
        )
        .expect("a String takes it");
    }
    body += "--b--\r\n";
    let id = job["id"].as_str().expect("an id");
    Request::post(format!("/internal/v1/jobs/{id}/result"))
        .header(header::CONTENT_TYPE, "multipart/form-data; boundary=b")
        .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
        .header(LEASE_HEADER, job["lease"].as_str().expect("a lease"))
        .body(Body::from(body))
        .expect("request")
}

/// The speed when nothing was processed.
fn no_speed() -> Value {
    json!({
        "files_per_second": null,
        "average_ms": null,
        "photo_average_ms": null,
        "video_average_ms": null,
    })
}

/// A photo in the queue that can be claimed now, as listed.
fn queued(id: Id, file_name: &str) -> Value {
    json!({ "id": id.to_string(), "file_name": file_name, "type": "photo", "retry_in_ms": null })
}

/// The file names of the failed jobs, in their order.
fn failed_names(panel: &Value) -> Vec<&str> {
    names(panel, "failed")
}

/// The file names of one of the panel's lists, in its order.
fn names<'a>(panel: &'a Value, list: &str) -> Vec<&'a str> {
    let jobs = panel[list].as_array().expect("a list");
    jobs.iter()
        .map(|job| job["file_name"].as_str().expect("a name"))
        .collect()
}

#[tokio::test]
async fn an_idle_queue_shows_nothing() {
    let instance = Instance::new().await;
    assert_eq!(
        instance.panel().await,
        json!({
            "counts": { "queued": 0, "queued_interactive": 0, "leased": 0, "failed": 0 },
            "workers": [],
            "leased": [],
            "queued": [],
            "failed": [],
            "history": [],
            "speed": no_speed(),
        })
    );
}

#[tokio::test]
async fn the_panel_shows_the_queue_and_no_way_to_the_photos() {
    let instance = Instance::new().await;
    let ana = instance.user("ana").await;
    let now = now_ms();
    let first = instance.photo(1, "bulk", "queued", 0).await;
    let second = instance.photo(2, "bulk", "queued", 0).await;
    let web = instance.photo(3, "interactive", "queued", 0).await;
    let recent = instance.photo(4, "bulk", "leased", now - 1000).await;
    let stuck = instance
        .photo(5, "interactive", "leased", now - HOUR_MS)
        .await;
    let photo = instance.photo(6, "interactive", "failed", 10).await;
    instance.content(7, "mp4").await;
    instance.asset(7, ana, "clip.mp4", 0).await;
    let video = instance.job(7, "bulk", "failed", 20).await;

    let mut panel = instance.panel().await;
    let running: Vec<u64> = panel["leased"]
        .as_array_mut()
        .expect("leased")
        .iter_mut()
        .map(|job| job["running_ms"].take().as_u64().expect("milliseconds"))
        .collect();
    assert!((3_600_000..3_700_000).contains(&running[0]), "{running:?}");
    assert!((1000..100_000).contains(&running[1]), "{running:?}");
    assert_eq!(
        panel,
        json!({
            "counts": { "queued": 3, "queued_interactive": 1, "leased": 2, "failed": 2 },
            "workers": [{ "id": "w", "free_slots": 0, "leased": 2 }],
            "leased": [
                {
                    "id": stuck.to_string(),
                    "worker_id": "w",
                    "file_name": "5.jpg",
                    "type": "photo",
                    "running_ms": null,
                },
                {
                    "id": recent.to_string(),
                    "worker_id": "w",
                    "file_name": "4.jpg",
                    "type": "photo",
                    "running_ms": null,
                },
            ],
            "queued": [
                queued(web, "3.jpg"),
                queued(first, "1.jpg"),
                queued(second, "2.jpg"),
            ],
            "failed": [
                {
                    "id": video.to_string(),
                    "file_name": "clip.mp4",
                    "type": "video",
                    "attempts": 3,
                    "error": "cannot decode",
                },
                {
                    "id": photo.to_string(),
                    "file_name": "6.jpg",
                    "type": "photo",
                    "attempts": 3,
                    "error": "cannot decode",
                },
            ],
            "history": [],
            "speed": no_speed(),
        })
    );
}

#[tokio::test]
async fn the_queue_is_listed_in_the_order_it_is_claimed() {
    let instance = Instance::new().await;
    let ana = instance.user("ana").await;
    let bea = instance.user("bea").await;
    let now = now_ms();
    // The owner has a batch and one in progress, Ana a few, Bea one from the
    // web and an older one, and two are of no user.
    let jobs = [
        (1, Some(instance.owner), "bulk", 10),
        (2, Some(instance.owner), "bulk", 10),
        (3, Some(instance.owner), "bulk", 11),
        (4, Some(instance.owner), "interactive", 90),
        (5, Some(ana), "bulk", 50),
        (6, Some(ana), "bulk", 40),
        (7, Some(bea), "interactive", 95),
        (8, Some(bea), "bulk", 5),
        (9, None, "bulk", 1),
        (10, None, "bulk", 60),
        (11, Some(instance.owner), "bulk", 0),
    ];
    for (content, user, priority, queued_at) in jobs {
        let state = if content == 11 { "leased" } else { "queued" };
        let id = instance.photo(content, priority, state, now).await;
        sqlx::query("UPDATE jobs SET user_id = ?, queued_at = ? WHERE id = ?")
            .bind(user.map(|user| user.as_bytes().to_vec()))
            .bind(queued_at)
            .bind(id.as_bytes().as_slice())
            .execute(&mut instance.database().await)
            .await
            .expect("place it in the queue");
    }
    let panel = instance.panel().await;
    let listed = names(&panel, "queued");
    assert_eq!(names(&panel, "leased"), ["11.jpg"]);

    let mut claimed = Vec::new();
    while claimed.len() < listed.len() {
        let lease = Secret::generate();
        let jobs = instance
            .state
            .repository()
            .claim_jobs(Claim {
                stage: Stage::Codec,
                worker_id: "w",
                slots: 1,
                lease_hash: &lease.hash(),
                now,
            })
            .await
            .expect("claim");
        let job = jobs.first().expect("one more");
        claimed.push(format!("{}.jpg", job.content_hash[0]));
    }
    assert_eq!(listed, claimed);
    assert_eq!(listed.len(), 10, "every one: {listed:?}");
}

#[tokio::test]
async fn the_next_50_are_listed_and_what_waits_for_a_retry_comes_last() {
    let instance = Instance::new().await;
    let now = now_ms();
    for content in 1..=51 {
        instance.photo(content, "bulk", "queued", 0).await;
    }
    // The first two wait: the second one for less.
    for (content, minutes) in [(1_u8, 4), (2, 1)] {
        sqlx::query("UPDATE jobs SET run_after = ? WHERE content_hash = ?")
            .bind(now + minutes * 60_000)
            .bind([content; 32].as_slice())
            .execute(&mut instance.database().await)
            .await
            .expect("make it wait");
    }
    let panel = instance.panel().await;
    assert_eq!(panel["counts"]["queued"], 51, "the total");
    let mut expected: Vec<String> = (3..=51).map(|content| format!("{content}.jpg")).collect();
    expected.push("2.jpg".to_owned());
    assert_eq!(names(&panel, "queued"), expected);
    let queued = panel["queued"].as_array().expect("queued");
    assert_eq!(queued[48]["retry_in_ms"], Value::Null, "it can be claimed");
    let wait = queued[49]["retry_in_ms"].as_u64().expect("it waits");
    assert!((1..=60_000).contains(&wait), "{wait}");

    // With more room, the other one follows.
    instance
        .execute("DELETE FROM jobs WHERE hex(content_hash) LIKE '03%'")
        .await;
    let panel = instance.panel().await;
    assert_eq!(names(&panel, "queued")[48..], ["2.jpg", "1.jpg"]);
}

#[tokio::test]
async fn the_speed_is_of_what_was_processed() {
    let instance = Instance::new().await;
    let api = instance.worker_api();
    for (content, format) in [(1, "jpeg"), (2, "mp4"), (3, "webp")] {
        instance.content(content, format).await;
        instance.asset(content, instance.owner, "a", 0).await;
        instance.job(content, "bulk", "queued", 0).await;
    }
    let (_, claimed) = send(api.clone(), claim("w", 3)).await;
    // The photo has run for 2 s and the video for 20.
    instance
        .execute(
            "UPDATE jobs SET leased_at = leased_at
                 - iif(hex(content_hash) LIKE '02%', 20000, 2000)",
        )
        .await;
    assert_eq!(instance.panel().await["speed"], no_speed());
    for job in claimed["jobs"].as_array().expect("jobs") {
        let request = if job["format"] == "webp" {
            // A failure is not a file processed.
            let id = job["id"].as_str().expect("an id");
            Request::post(format!("/internal/v1/jobs/{id}/fail"))
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
                .header(LEASE_HEADER, job["lease"].as_str().expect("a lease"))
                .body(Body::from(json!({ "error": "x" }).to_string()))
                .expect("request")
        } else {
            result(job, "a", "b")
        };
        let (status, body) = send(api.clone(), request).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{job}: {body}");
    }
    let speed = &instance.panel().await["speed"];
    let millis = |average: &str| speed[average].as_u64().expect("an average");
    assert!(
        (2_000..10_000).contains(&millis("photo_average_ms")),
        "{speed}"
    );
    assert!(
        (20_000..28_000).contains(&millis("video_average_ms")),
        "{speed}"
    );
    assert!((11_000..19_000).contains(&millis("average_ms")), "{speed}");
    // Two since the video was claimed, some 20 s ago.
    let rate = speed["files_per_second"].as_f64().expect("a rate");
    assert!((0.07..=0.1).contains(&rate), "{speed}");
}

#[tokio::test]
async fn a_job_is_named_after_its_oldest_asset_not_being_purged() {
    let instance = Instance::new().await;
    let ana = instance.user("ana").await;
    let bea = instance.user("bea").await;
    instance.content(1, "jpeg").await;
    // Not in the order of their ids.
    instance.asset(1, instance.owner, "newest.jpg", 30).await;
    instance.asset(1, ana, "oldest.jpg", 10).await;
    instance.asset(1, bea, "middle.jpg", 20).await;
    instance.job(1, "bulk", "failed", 0).await;
    assert_eq!(failed_names(&instance.panel().await), ["oldest.jpg"]);

    // The trash keeps an asset; a purge does not.
    instance.mark("trashed_at", "oldest.jpg").await;
    assert_eq!(failed_names(&instance.panel().await), ["oldest.jpg"]);
    instance.mark("purging", "oldest.jpg").await;
    assert_eq!(failed_names(&instance.panel().await), ["middle.jpg"]);
}

#[tokio::test]
async fn jobs_whose_every_asset_is_being_purged_are_left_out() {
    let instance = Instance::new().await;
    for (content, state) in [(1, "queued"), (2, "leased"), (3, "failed")] {
        instance.photo(content, "interactive", state, 0).await;
        instance.mark("purging", &format!("{content}.jpg")).await;
    }
    let idle = Instance::new().await;
    assert_eq!(instance.panel().await, idle.panel().await);
}

#[tokio::test]
async fn only_the_200_that_failed_last_are_listed() {
    let instance = Instance::new().await;
    // They fail in the opposite order of their ids.
    let mut database = instance.database().await;
    let mut transaction = sqlx::Connection::begin(&mut database).await.expect("begin");
    sqlx::query(
        "WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM n WHERE i < 204)
         INSERT INTO contents (hash, format)
         SELECT unhex(replace(printf('%064d', 0), '00', printf('%02x', i))), 'jpeg' FROM n",
    )
    .execute(&mut *transaction)
    .await
    .expect("contents");
    sqlx::query(
        "WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM n WHERE i < 204)
         INSERT INTO assets (id, user_id, content_hash, key, file_name, search_text, size,
             width, height, uploaded_at, captured_at, captured_at_file)
         SELECT unhex(printf('%032x', i + 1)), ?1,
             unhex(replace(printf('%064d', 0), '00', printf('%02x', i))),
             'library/' || printf('%032X', i + 1), i || '.jpg', i || '.jpg', 1, 2, 3, 0,
             '2024-06-15T10:30:05.250', '2024-06-15T10:30:05.250'
         FROM n",
    )
    .bind(instance.owner.as_bytes().as_slice())
    .execute(&mut *transaction)
    .await
    .expect("assets");
    sqlx::query(
        "WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM n WHERE i < 204)
         INSERT INTO jobs (id, content_hash, stage, priority, state, attempts, queued_at,
             run_after, worker_id, lease_hash, leased_at, lease_expires_at, error, failed_at)
         SELECT unhex(printf('%032x', i + 1000)),
             unhex(replace(printf('%064d', 0), '00', printf('%02x', i))),
             'codec', 'bulk', 'failed', 3, 0, 0, NULL, NULL, NULL, NULL,
             'cannot decode', 1000 - i
         FROM n",
    )
    .execute(&mut *transaction)
    .await
    .expect("jobs");
    transaction.commit().await.expect("commit");
    let panel = instance.panel().await;
    assert_eq!(panel["counts"]["failed"], 205, "the total");
    let expected: Vec<String> = (0..200).map(|content| format!("{content}.jpg")).collect();
    assert_eq!(failed_names(&panel), expected);

    // Every one is retried, listed or not.
    let (status, body) = instance.retry(&json!({ "all_failed": true })).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let panel = instance.panel().await;
    assert_eq!(panel["counts"]["queued"], 205);
    assert_eq!(panel["counts"]["failed"], 0);
    assert_eq!(panel["failed"], json!([]));
}

#[tokio::test]
async fn a_worker_is_listed_while_it_waits_or_works() {
    let instance = Instance::new().await;
    let api = instance.worker_api();
    let first = tokio::spawn(send(api.clone(), claim("a", 3)));
    let second = tokio::spawn(send(api.clone(), claim("b", 1)));
    let panel = instance.panel_with_workers(2).await;
    assert_eq!(
        panel["workers"],
        json!([
            { "id": "a", "free_slots": 3, "leased": 0 },
            { "id": "b", "free_slots": 1, "leased": 0 },
        ])
    );
    second.abort();
    instance.panel_with_workers(1).await;

    // A retry wakes the claim that waits.
    let job = instance.photo(1, "bulk", "failed", 0).await;
    let (status, body) = instance.retry(&json!({ "ids": [job.to_string()] })).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let (status, claimed) = tokio::time::timeout(SOON, first)
        .await
        .expect("in time")
        .expect("the claim ends");
    assert_eq!(status, StatusCode::OK, "{claimed}");
    assert_eq!(claimed["jobs"][0]["id"], job.to_string());
    let panel = instance.panel().await;
    assert_eq!(
        panel["workers"],
        json!([{ "id": "a", "free_slots": 0, "leased": 1 }])
    );
    assert_eq!(panel["leased"][0]["worker_id"], "a");

    // It asks for more while that job runs.
    let again = tokio::spawn(send(api, claim("a", 2)));
    tokio::time::timeout(SOON, async {
        while instance.panel().await["workers"]
            != json!([{ "id": "a", "free_slots": 2, "leased": 1 }])
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("both are shown");
    again.abort();
}

#[tokio::test]
async fn a_retry_takes_the_failed_jobs_and_skips_the_rest() {
    let instance = Instance::new().await;
    let failed = instance.photo(1, "bulk", "failed", 0).await;
    instance.photo(2, "bulk", "failed", 0).await;
    let queued = instance.photo(3, "bulk", "queued", 0).await;
    let leased = instance.photo(4, "bulk", "leased", now_ms()).await;
    let ids: Vec<String> = [failed, failed, queued, leased, Id::generate()]
        .iter()
        .map(ToString::to_string)
        .collect();
    // The second time there is nothing left to retry.
    for _ in 0..2 {
        let (status, body) = instance.retry(&json!({ "ids": ids })).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
        let panel = instance.panel().await;
        assert_eq!(
            panel["counts"],
            json!({ "queued": 2, "queued_interactive": 0, "leased": 1, "failed": 1 })
        );
        assert_eq!(failed_names(&panel), ["2.jpg"]);
    }
}

#[tokio::test]
async fn a_retry_names_ids_or_every_failed_job() {
    let instance = Instance::new().await;
    instance.photo(1, "bulk", "failed", 0).await;
    let ids =
        |count: usize| -> Vec<String> { (0..count).map(|_| Id::generate().to_string()).collect() };
    for (body, field) in [
        (json!({}), None),
        (json!({ "all_failed": false }), None),
        (json!({ "ids": ids(1), "all_failed": true }), None),
        (json!({ "ids": [], "all_failed": true }), None),
        (json!({ "ids": ids(1001) }), Some("ids")),
        (json!({ "ids": ["1"] }), Some("ids[0]")),
        (json!({ "all_failed": "yes" }), Some("all_failed")),
    ] {
        let (status, answer) = instance.retry(&body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(answer["errors"][0]["code"], "request.invalid", "{answer}");
        assert_eq!(answer["errors"][0]["field"].as_str(), field, "{answer}");
    }
    for body in [json!({ "ids": [] }), json!({ "ids": ids(1000) })] {
        let (status, answer) = instance.retry(&body).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{answer}");
    }
    let panel = instance.panel().await;
    assert_eq!(panel["counts"]["failed"], 1, "nothing was retried");
}

#[tokio::test]
async fn reprocessing_queues_every_content_again_as_new() {
    let instance = Instance::new().await;
    // Done, waiting for its second attempt, in progress, and failed.
    instance.content(1, "jpeg").await;
    instance.asset(1, instance.owner, "1.jpg", 0).await;
    instance.photo(2, "interactive", "queued", 0).await;
    let lease = Secret::generate();
    instance.photo(3, "bulk", "queued", 0).await;
    let claimed = instance
        .state
        .repository()
        .claim_jobs(Claim {
            stage: Stage::Codec,
            worker_id: "w",
            slots: 2,
            lease_hash: &lease.hash(),
            now: 0,
        })
        .await
        .expect("claim");
    assert_eq!(claimed.len(), 2, "both");
    instance
        .execute(
            "UPDATE jobs SET state = 'queued', attempts = 1, run_after = 1 << 60, error = 'x',
                 user_id = (SELECT id FROM users), worker_id = NULL, lease_hash = NULL,
                 leased_at = NULL, lease_expires_at = NULL
             WHERE priority = 'interactive'",
        )
        .await;
    instance.photo(4, "interactive", "failed", 5).await;
    let before = [2, 3, 4].map(|content| instance.stored(content));
    let before = futures_util::future::join_all(before).await;

    let started = now_ms();
    let (status, body) = instance.reprocess(PASSWORD).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");

    let new = instance.stored(1).await.expect("a job");
    assert!((started..=now_ms()).contains(&new.queued_at), "{new:?}");
    let expected = StoredJob {
        id: new.id.clone(),
        user_id: None,
        priority: "bulk".to_owned(),
        state: "queued".to_owned(),
        attempts: 0,
        queued_at: new.queued_at,
        run_after: new.queued_at,
        worker_id: None,
        error: None,
        failed_at: None,
    };
    assert_eq!(new, expected);
    // The rest keep their id, their priority and their user.
    for (content, before) in [2, 3, 4].into_iter().zip(before) {
        let before = before.expect("a job");
        let expected = StoredJob {
            id: before.id,
            user_id: before.user_id,
            priority: before.priority,
            ..expected.clone()
        };
        assert_eq!(instance.stored(content).await, Some(expected), "{content}");
    }
    let job = claimed
        .iter()
        .find(|job| job.content_hash == [3; 32])
        .expect("the one in progress");
    let mut writer = instance
        .state
        .repository()
        .result_writer()
        .await
        .expect("the writer");
    let late = writer.begin_result(job.id, &lease.hash(), 1).await;
    assert!(matches!(late, Err(LeaseError::Expired)), "{late:?}");
}

#[tokio::test]
async fn reprocessing_leaves_what_is_being_purged_to_the_purge() {
    let instance = Instance::new().await;
    let ana = instance.user("ana").await;
    instance.content(1, "jpeg").await;
    instance.asset(1, instance.owner, "1.jpg", 0).await;
    instance.photo(2, "bulk", "failed", 5).await;
    // The other user still has this one.
    instance.content(3, "jpeg").await;
    instance.asset(3, instance.owner, "3.jpg", 0).await;
    instance.asset(3, ana, "ana.jpg", 0).await;
    for name in ["1.jpg", "2.jpg", "3.jpg"] {
        instance.mark("purging", name).await;
    }
    let failed = instance.stored(2).await;
    let (status, body) = instance.reprocess(PASSWORD).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    assert_eq!(instance.stored(1).await, None);
    assert_eq!(instance.stored(2).await, failed, "as it was");
    assert_eq!(instance.stored(3).await.expect("a job").state, "queued");
}

#[tokio::test]
async fn the_ids_of_reprocessed_contents_are_uuids_by_time() {
    let instance = Instance::new().await;
    for content in 0..50 {
        instance.content(content, "jpeg").await;
        instance
            .asset(content, instance.owner, &format!("{content}.jpg"), 0)
            .await;
    }
    let before = Id::generate();
    // Another millisecond: ids of the same one have no order among processes.
    tokio::time::sleep(Duration::from_millis(5)).await;
    let (status, body) = instance.reprocess(PASSWORD).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    tokio::time::sleep(Duration::from_millis(5)).await;
    let after = Id::generate();
    for content in 0..50 {
        let id = instance.stored(content).await.expect("a job").id;
        let id = Id::from_bytes(id.try_into().expect("16 bytes"));
        assert!(before < id && id < after, "{before} {id} {after}");
        let text = id.to_string();
        assert_eq!(&text[14..15], "7", "the version: {text}");
        assert!("89ab".contains(&text[19..20]), "the variant: {text}");
    }
}

#[tokio::test]
async fn reprocessing_wakes_the_claims_that_wait() {
    let instance = Instance::new().await;
    instance.content(1, "jpeg").await;
    instance.asset(1, instance.owner, "1.jpg", 0).await;
    let waiting = tokio::spawn(send(instance.worker_api(), claim("a", 1)));
    instance.panel_with_workers(1).await;
    let (status, body) = instance.reprocess(PASSWORD).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let (status, claimed) = tokio::time::timeout(SOON, waiting)
        .await
        .expect("in time")
        .expect("the claim ends");
    assert_eq!(status, StatusCode::OK, "{claimed}");
    assert_eq!(claimed["jobs"].as_array().expect("jobs").len(), 1);
}

#[tokio::test]
async fn an_asset_stays_ready_while_it_is_reprocessed_and_if_that_fails() {
    let instance = Instance::new().await;
    instance.content(1, "jpeg").await;
    instance.asset(1, instance.owner, "1.jpg", 0).await;
    instance
        .execute(
            "UPDATE contents SET thumb_key = 'derived/thumbs/ab/abc.webp',
                 preview_key = 'derived/previews/ab/abc.webp', thumbhash = x'fb0102'",
        )
        .await;
    let (status, body) = instance.reprocess(PASSWORD).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    for change in [
        "UPDATE jobs SET run_after = 1",
        "UPDATE jobs SET state = 'failed', error = 'x', failed_at = 1",
    ] {
        instance.execute(change).await;
        let request = Request::get("/api/v1/timeline/buckets/2024-06")
            .header(header::COOKIE, &instance.cookie)
            .body(Body::empty())
            .expect("request");
        let (status, page) = send(router(instance.state.clone()), request).await;
        assert_eq!(status, StatusCode::OK, "{page}");
        assert_eq!(page["items"][0]["state"], "ready", "{change}: {page}");
        assert_eq!(page["items"][0]["v"], "abc", "{change}: {page}");
    }
}

#[tokio::test]
async fn reprocessing_replaces_every_derived_file_and_deletes_only_the_unused_ones() {
    let instance = Instance::new().await;
    let api = instance.worker_api();
    for content in 1..=3 {
        instance.content(content, "jpeg").await;
        let name = format!("{content}.jpg");
        instance.asset(content, instance.owner, &name, 0).await;
    }
    // By content, its thumbnail and its preview after each round: some are
    // shared, some stay the same, and some move from one content to another.
    let rounds = [
        [("a", "p"), ("a", "q"), ("b", "r")],
        [("c", "p"), ("a", "s"), ("a", "r")],
        [("d", "t"), ("d", "t"), ("d", "t")],
    ];
    for (round, files) in rounds.into_iter().enumerate() {
        let (status, body) = instance.reprocess(PASSWORD).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
        let (_, late) = send(api.clone(), claim("late", 1)).await;
        // Again, so that job's lease is lost.
        let (status, body) = instance.reprocess(PASSWORD).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
        let before = instance.derived().await;
        let (status, _) = send(api.clone(), result(&late["jobs"][0], "late", "late")).await;
        assert_eq!(status, StatusCode::CONFLICT, "round {round}");
        assert_eq!(instance.derived().await, before, "it leaves nothing");

        // Queued together, they are claimed in the order of their contents.
        for (thumb, preview) in files {
            if round > 0 {
                assert_eq!(instance.asset_states().await, ["ready"; 3], "{round}");
            }
            let (status, claimed) = send(api.clone(), claim("w", 1)).await;
            assert_eq!(status, StatusCode::OK, "{claimed}");
            let (status, _) = send(api.clone(), result(&claimed["jobs"][0], thumb, preview)).await;
            assert_eq!(status, StatusCode::NO_CONTENT, "round {round}");
            instance.derived().await;
        }
        assert_eq!(instance.asset_states().await, ["ready"; 3], "{round}");
        let mut expected = BTreeSet::new();
        for (thumb, preview) in files {
            for (kind, bytes, extension) in
                [("thumbs", thumb, "webp"), ("previews", preview, "avif")]
            {
                let hash = blake3::hash(bytes.as_bytes()).to_hex();
                expected.insert(format!("derived/{kind}/{}/{hash}.{extension}", &hash[..2]));
            }
        }
        assert_eq!(instance.derived().await, expected, "round {round}");
        let counts = &instance.panel().await["counts"];
        assert_eq!(counts["queued"], 0, "round {round}: all done");
    }
}

#[tokio::test]
async fn reprocessing_asks_for_the_password_and_then_for_free_space() {
    // No disk has that much free.
    let instance = Instance::with(UploadLimits {
        min_free_space: u64::MAX,
        ..UploadLimits::default()
    })
    .await;
    instance.content(1, "jpeg").await;
    instance.asset(1, instance.owner, "1.jpg", 0).await;
    let (status, body) = instance.post(REPROCESS, &json!({})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["errors"][0]["code"], "request.invalid");
    let (status, body) = instance.reprocess(PASSWORD).await;
    assert_eq!(status, StatusCode::INSUFFICIENT_STORAGE, "{body}");
    assert_eq!(body["errors"][0]["code"], "server.storage_full");
    let (status, body) = instance.reprocess("wrong password, long enough").await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["errors"][0]["code"], "auth.wrong_password");
    assert_eq!(instance.stored(1).await, None, "nothing was queued");
}

#[tokio::test]
async fn what_changed_since_the_password_was_checked_reprocesses_nothing() {
    let instance = Instance::new().await;
    instance.content(1, "jpeg").await;
    instance.asset(1, instance.owner, "1.jpg", 0).await;
    let repository = instance.state.repository();
    let reprocess = async |password_hash: &str| {
        let requester = Requester {
            user_id: instance.owner,
            token_id: instance.session,
            password_hash,
        };
        repository.reprocess_all(requester, now_ms()).await
    };
    let refused = reprocess("an older hash").await;
    assert!(matches!(refused, Err(AdminError::Stale)), "{refused:?}");
    repository
        .delete_token(instance.owner, instance.session)
        .await
        .expect("revoke the token");
    let refused = reprocess(&instance.hash).await;
    assert!(
        matches!(refused, Err(AdminError::Unauthorized)),
        "{refused:?}"
    );
    assert_eq!(instance.stored(1).await, None, "nothing was queued");
}

#[tokio::test]
async fn the_history_counts_what_ended_and_shows_the_last_8_days() {
    let instance = Instance::new().await;
    let api = instance.worker_api();
    let now = now_ms();
    let hour = now - now.rem_euclid(HOUR_MS);
    for (age, photos) in [(8 * 24 + 1, 7), (8 * 24 - 1, 5), (30, 3)] {
        sqlx::query("INSERT INTO job_history (hour, photos, videos, failed) VALUES (?, ?, 2, 1)")
            .bind(hour - age * HOUR_MS)
            .bind(photos)
            .execute(&mut instance.database().await)
            .await
            .expect("an earlier hour");
    }
    for (content, format) in [(1, "jpeg"), (2, "mp4"), (3, "webp")] {
        instance.content(content, format).await;
        instance.asset(content, instance.owner, "a", 0).await;
        instance.job(content, "bulk", "queued", 0).await;
    }
    // The third fails for the last time.
    instance
        .execute("UPDATE jobs SET attempts = 2 WHERE hex(content_hash) LIKE '03%'")
        .await;
    let (_, claimed) = send(api.clone(), claim("w", 3)).await;
    for job in claimed["jobs"].as_array().expect("jobs") {
        let request = if job["format"] == "webp" {
            let id = job["id"].as_str().expect("an id");
            Request::post(format!("/internal/v1/jobs/{id}/fail"))
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
                .header(LEASE_HEADER, job["lease"].as_str().expect("a lease"))
                .body(Body::from(json!({ "error": "x" }).to_string()))
                .expect("request")
        } else {
            result(job, "a", "b")
        };
        let (status, body) = send(api.clone(), request).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{job}: {body}");
    }

    let panel = instance.panel().await;
    let history = panel["history"].as_array().expect("history");
    let sums = |hours: &[Value]| {
        ["photos", "videos", "failed"].map(|count| {
            let counts = hours.iter().map(|hour| hour[count].as_u64());
            counts.sum::<Option<u64>>().expect("counts")
        })
    };
    assert_eq!(sums(&history[..1]), [5, 2, 1], "nothing older: {panel}");
    assert_eq!(sums(&history[1..2]), [3, 2, 1]);
    // One hour, or two when it changed meanwhile.
    assert_eq!(sums(&history[2..]), [1, 1, 1]);
    let instant = |millis| {
        let time = jiff::Timestamp::from_millisecond(millis).expect("a time");
        format!("{time:.3}")
    };
    assert_eq!(history[1]["hour"], instant(hour - 30 * HOUR_MS));
    assert_eq!(panel["counts"]["failed"], 1);
}
