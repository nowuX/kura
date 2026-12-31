//! Uploads through the real router: the gates, staging, checks, duplicates,
//! the re-check before the insert and what ends up stored.

use std::{
    io,
    net::SocketAddr,
    path::{Path, PathBuf},
    time::Duration,
};

use api::{
    accounts::{auth::now_ms, token::Secret},
    app::{AppState, Settings, router},
    ingest,
    jobs::{MAX_ATTEMPTS, Stage},
    repository::{Claim, NewSession, NewUser, Repository},
};
use axum::body::Body;
use bytes::Bytes;
use common::{
    config::{DEFAULT_TRASH_RETENTION_DAYS, Limits, PublicUrl, UploadLimits},
    id::Id,
    metadata::read_image,
    storage::Store,
};
use futures_util::{StreamExt, stream};
use http::{Request, Response, StatusCode, header};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::{Connection, SqliteConnection, sqlite::SqliteConnectOptions};
use tower::ServiceExt;

const ORIGIN: &str = "https://photos.example.com";
/// 2024-06-15T10:30:05.250Z.
const MTIME: i64 = 1_718_447_405_250;
/// [`MTIME`] in Tokyo, for photos without a date.
const MTIME_IN_TOKYO: &str = "2024-06-15T19:30:05.250";
const QUERY: &str = "filename=IMG_0001.jpg&mtime=1718447405250";

struct Instance {
    state: AppState,
    data: PathBuf,
    owner: Id,
    session: Secret,
}

fn fixture(name: &str) -> Vec<u8> {
    corpus(&format!("../fixtures/{name}"))
}

/// A file of the test corpus, outside the fuzz seeds.
fn corpus(name: &str) -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../common/tests/corpus")
        .join(name);
    std::fs::read(path).expect("read the corpus file")
}

impl Instance {
    async fn new() -> Self {
        Self::with(UploadLimits::default(), Limits::default()).await
    }

    async fn with(upload_limits: UploadLimits, limits: Limits) -> Self {
        let data =
            Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("ingest-{}", Id::generate()));
        let repository = Repository::open(&data).await.expect("open the database");
        let owner = Id::generate();
        repository
            .create_owner(NewUser {
                id: owner,
                name: "owner",
                name_key: "owner",
                password_hash: "not checked by these tests",
                now: now_ms(),
            })
            .await
            .expect("create the owner");
        let settings = Settings {
            public_url: PublicUrl::parse(ORIGIN).expect("public_url"),
            lan_url: None,
            trusted_proxies: vec![],
            upload_limits,
            limits,
            trash_retention_days: DEFAULT_TRASH_RETENTION_DAYS,
            web_dir: "no SPA build".into(),
        };
        let state = AppState::new(repository, Store::new(data.clone()), settings, None);
        let mut instance = Self {
            state,
            data,
            owner,
            session: Secret::generate(),
        };
        instance.session = instance.session(owner).await;
        instance
    }

    async fn session(&self, user_id: Id) -> Secret {
        let secret = Secret::generate();
        let now = now_ms();
        self.state
            .repository()
            .create_session(NewSession {
                id: Id::generate(),
                user_id,
                secret_hash: &secret.hash(),
                name: "Firefox on Linux",
                now,
                expires_at: now + 1_000_000,
                keep: 10,
                password_hash: None,
            })
            .await
            .expect("create a session");
        secret
    }

    /// Another active user with a session.
    async fn other_user(&self) -> (Id, Secret) {
        let id = Id::generate();
        sqlx::query(
            "INSERT INTO users (id, name, name_key, password_hash, created_at)
             VALUES (?, 'other', 'other', 'x', 0)",
        )
        .bind(id.as_bytes().as_slice())
        .execute(&mut self.database().await)
        .await
        .expect("insert a user");
        (id, self.session(id).await)
    }

    async fn send(&self, request: Request<Body>) -> (Response<Body>, Value) {
        send(self.state.clone(), request).await
    }

    async fn upload(&self, query: &str, bytes: Vec<u8>) -> (Response<Body>, Value) {
        self.send(upload_request(&self.session, query, bytes)).await
    }

    async fn database(&self) -> SqliteConnection {
        let options = SqliteConnectOptions::new().filename(self.data.join("db/kura.sqlite"));
        SqliteConnection::connect_with(&options)
            .await
            .expect("connect")
    }

    async fn count(&self, table: &str) -> i64 {
        let query = format!("SELECT COUNT(*) FROM {table}");
        sqlx::query_scalar(sqlx::AssertSqlSafe(query))
            .fetch_one(&mut self.database().await)
            .await
            .expect("count")
    }

    async fn files(&self, prefix: &str) -> Vec<String> {
        let mut files: Vec<String> = self
            .state
            .store()
            .list(prefix)
            .map(|key| key.expect("list").to_string())
            .collect()
            .await;
        files.sort();
        files
    }

    /// Nothing was kept of a refused upload.
    async fn assert_no_staging(&self) {
        assert_eq!(self.files("staging").await, [""; 0], "nothing in staging");
    }

    async fn assert_nothing_stored(&self, case: &str) {
        assert_eq!(self.files("staging").await, [""; 0], "staging, {case}");
        assert_eq!(self.files("library").await, [""; 0], "library, {case}");
        for table in ["assets", "contents", "jobs"] {
            assert_eq!(self.count(table).await, 0, "{table}, {case}");
        }
    }
}

async fn send(state: AppState, request: Request<Body>) -> (Response<Body>, Value) {
    let response = router(state)
        .oneshot(request)
        .await
        .expect("the router never fails");
    let (parts, body) = response.into_parts();
    let bytes = body.collect().await.expect("body").to_bytes();
    let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (Response::from_parts(parts, Body::empty()), json)
}

fn request(session: &Secret, query: &str, length: Option<&str>, body: Body) -> Request<Body> {
    let mut builder = Request::post(format!("/api/v1/assets?{query}"))
        .header(header::ORIGIN, ORIGIN)
        .header(
            header::COOKIE,
            format!("__Host-kura_session={}", session.expose()),
        );
    if let Some(length) = length {
        builder = builder.header(header::CONTENT_LENGTH, length);
    }
    builder.body(body).expect("request")
}

fn upload_request(session: &Secret, query: &str, bytes: Vec<u8>) -> Request<Body> {
    let length = bytes.len().to_string();
    request(session, query, Some(&length), Body::from(bytes))
}

fn code(body: &Value) -> &str {
    body["errors"][0]["code"].as_str().unwrap_or_default()
}

#[derive(Debug, sqlx::FromRow)]
struct StoredAsset {
    id: Vec<u8>,
    key: String,
    file_name: String,
    search_text: String,
    size: i64,
    uploaded_at: i64,
    captured_at: String,
    capture_offset: Option<i64>,
    captured_at_file: String,
    capture_offset_file: Option<i64>,
}

async fn stored_asset(instance: &Instance) -> StoredAsset {
    sqlx::query_as("SELECT * FROM assets")
        .fetch_one(&mut instance.database().await)
        .await
        .expect("the only asset")
}

#[tokio::test]
async fn an_upload_is_stored_and_queued() {
    let instance = Instance::new().await;
    let bytes = fixture("full-exif.jpg");
    let hash = blake3::hash(&bytes);
    let (response, body) = instance
        .upload(
            "filename=Jose%CC%81.JPG&mtime=0&tz=Asia%2FTokyo",
            bytes.clone(),
        )
        .await;
    assert_eq!(response.status(), StatusCode::CREATED, "{body}");
    assert_eq!(body["type"], "photo");
    assert_eq!(body["state"], "processing");
    assert_eq!(body.get("duration"), None, "a photo has none");

    let asset = stored_asset(&instance).await;
    let id = Id::from_bytes(asset.id.as_slice().try_into().expect("16 bytes"));
    assert_eq!(body["id"], id.to_string());
    assert_eq!(asset.uploaded_at, id.unix_millis());
    assert_eq!(asset.file_name, "José.JPG");
    assert_eq!(asset.search_text, "jose.jpg");
    assert_eq!(asset.size, i64::try_from(bytes.len()).expect("small"));
    assert_eq!(body["captured_at"], asset.captured_at.as_str());
    assert_eq!(asset.captured_at, asset.captured_at_file);
    assert_eq!(asset.capture_offset, asset.capture_offset_file);
    let date = &asset.captured_at[..10];
    assert_eq!(
        asset.key,
        format!("library/{}/{}/{date}/José.JPG", instance.owner, &date[..4]),
        "EXIF wins over mtime"
    );
    assert_ne!(&date[..4], "1970", "EXIF wins over mtime");
    assert_eq!(
        std::fs::read(instance.data.join(&asset.key)).expect("original"),
        bytes
    );
    assert_eq!(instance.files("staging").await, [""; 0], "moved out");

    let (content, format): (Vec<u8>, String) = sqlx::query_as("SELECT hash, format FROM contents")
        .fetch_one(&mut instance.database().await)
        .await
        .expect("the content");
    assert_eq!(
        (content.as_slice(), format.as_str()),
        (hash.as_bytes().as_slice(), "jpeg")
    );
    let (job, priority, user): (Vec<u8>, String, Vec<u8>) =
        sqlx::query_as("SELECT content_hash, priority, user_id FROM jobs")
            .fetch_one(&mut instance.database().await)
            .await
            .expect("the job");
    assert_eq!(job, hash.as_bytes());
    assert_eq!(priority, "interactive", "a session upload");
    assert_eq!(user, instance.owner.as_bytes());
}

#[tokio::test]
async fn an_upload_wakes_the_waiting_claims() {
    let instance = Instance::new().await;
    let mut queued = std::pin::pin!(instance.state.repository().job_queued());
    queued.as_mut().enable();
    instance.upload(QUERY, fixture("full-exif.jpg")).await;
    tokio::time::timeout(Duration::from_secs(5), queued)
        .await
        .expect("woken");
}

#[tokio::test]
async fn a_photo_without_exif_takes_its_mtime_in_the_clients_zone() {
    let instance = Instance::new().await;
    let query = format!("filename=a.png&mtime={MTIME}&tz=Asia%2FTokyo");
    let (response, body) = instance.upload(&query, fixture("plain.png")).await;
    assert_eq!(response.status(), StatusCode::CREATED, "{body}");
    assert_eq!(body["captured_at"], "2024-06-15T19:30:05.250");
    let asset = stored_asset(&instance).await;
    assert_eq!(asset.capture_offset, Some(9 * 3600));
    assert!(
        asset.key.ends_with("/2024/2024-06-15/a.png"),
        "{}",
        asset.key
    );
}

#[tokio::test]
async fn the_size_is_the_displayed_one() {
    let instance = Instance::new().await;
    let (_, plain) = instance.upload(QUERY, fixture("plain.jpg")).await;
    let (_, rotated) = instance.upload(QUERY, fixture("rotated-plain.jpg")).await;
    assert_eq!(plain["width"], rotated["height"], "{plain} {rotated}");
    assert_eq!(plain["height"], rotated["width"], "{plain} {rotated}");
}

#[tokio::test]
async fn every_corpus_photo_is_stored_with_its_displayed_size() {
    let instance = Instance::new().await;
    let corpus = Path::new(env!("CARGO_MANIFEST_DIR")).join("../common/tests");
    let photos = ["fixtures", "corpus/heif"]
        .into_iter()
        .flat_map(|folder| std::fs::read_dir(corpus.join(folder)).expect("the photos"))
        .map(|entry| entry.expect("an entry").path())
        .chain([corpus.join("corpus/large/xiaomi-poco-x8-pro.jpg")]);
    for path in photos {
        let name = path.file_name().expect("a name").to_string_lossy();
        let bytes = std::fs::read(&path).expect("read the photo");
        let display = read_image(io::Cursor::new(&bytes))
            .expect("readable")
            .display_dimensions();
        let query = format!("filename={name}&mtime={MTIME}");
        let (response, body) = instance.upload(&query, bytes).await;
        assert_eq!(response.status(), StatusCode::CREATED, "{name}: {body}");
        assert_eq!(body["type"], "photo", "{name}");
        assert_eq!(body["width"], display.width, "{name}");
        assert_eq!(body["height"], display.height, "{name}");
        if name.starts_with("xiaomi") {
            assert_eq!(body["captured_at"], "2024-06-15T14:30:05.069", "{name}");
        }
    }
}

#[tokio::test]
async fn heic_and_avif_are_stored_with_their_format_shape_and_date() {
    let instance = Instance::new().await;
    for (name, format, width, height, captured_at, offset) in [
        // Its EXIF orientation repeats its own turn, which counts once.
        (
            "apple-iphone-15-pro.heic",
            "heic",
            3024,
            4032,
            "2024-06-15T14:30:05.123",
            -4,
        ),
        // Its EXIF orientation says a turn that it does not have.
        (
            "full-exif.avif",
            "avif",
            64,
            48,
            "2024-06-15T14:30:05.000",
            9,
        ),
        ("cropped-rotated.heic", "heic", 40, 100, MTIME_IN_TOKYO, 9),
        ("rotated-cropped.heic", "heic", 60, 40, MTIME_IN_TOKYO, 9),
        // Its Exif item cannot be read.
        ("cut-exif.heic", "heic", 128, 64, MTIME_IN_TOKYO, 9),
    ] {
        let query = format!("filename={name}&mtime={MTIME}&tz=Asia%2FTokyo");
        let (response, body) = instance
            .upload(&query, corpus(&format!("heif/{name}")))
            .await;
        assert_eq!(response.status(), StatusCode::CREATED, "{name}: {body}");
        assert_eq!(body["type"], "photo", "{name}");
        assert_eq!(body["state"], "processing", "{name}");
        assert_eq!(
            (&body["width"], &body["height"]),
            (&json!(width), &json!(height)),
            "{name}"
        );
        assert_eq!(body["captured_at"], captured_at, "{name}");
        let id = body["id"].as_str().expect("an id").to_owned();
        let (stored_offset, stored_format): (Option<i64>, String) = sqlx::query_as(
            "SELECT a.capture_offset, c.format
                 FROM assets a JOIN contents c ON c.hash = a.content_hash
                 WHERE a.id = unhex(?, '-')",
        )
        .bind(&id)
        .fetch_one(&mut instance.database().await)
        .await
        .expect("the asset");
        assert_eq!(stored_offset, Some(offset * 3600), "{name}");
        assert_eq!(stored_format, format, "{name}");
    }
    assert_eq!(instance.count("jobs").await, 5, "each one queued for codec");
}

#[tokio::test]
async fn name_clashes_get_a_suffix_ignoring_case() {
    let instance = Instance::new().await;
    for (name, file) in [("a.jpg", "plain.jpg"), ("A.jpg", "progressive.jpg")] {
        let query = format!("filename={name}&mtime={MTIME}");
        let (response, body) = instance.upload(&query, fixture(file)).await;
        assert_eq!(response.status(), StatusCode::CREATED, "{body}");
    }
    let names: Vec<String> = instance
        .files("library")
        .await
        .iter()
        .map(|key| key.rsplit('/').next().unwrap_or_default().to_owned())
        .collect();
    assert_eq!(names, ["A_1.jpg", "a.jpg"]);
}

#[tokio::test]
async fn uploads_need_a_token_and_the_site_origin() {
    let instance = Instance::new().await;
    let mut no_token = upload_request(&instance.session, QUERY, fixture("plain.jpg"));
    no_token.headers_mut().remove(header::COOKIE);
    assert_eq!(
        instance.send(no_token).await.0.status(),
        StatusCode::UNAUTHORIZED
    );
    let mut foreign = upload_request(&instance.session, QUERY, fixture("plain.jpg"));
    foreign.headers_mut().remove(header::ORIGIN);
    let (response, body) = instance.send(foreign).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(code(&body), "request.origin_invalid");
    instance
        .assert_nothing_stored("refused before the body")
        .await;
}

#[tokio::test]
async fn the_gates_answer_before_the_body_is_read() {
    let instance = Instance::new().await;
    let unread = || Body::from_stream(stream::pending::<Result<Bytes, io::Error>>());
    for (query, length, status, expected) in [
        (
            QUERY,
            None,
            StatusCode::LENGTH_REQUIRED,
            "request.length_required",
        ),
        (QUERY, Some("0"), StatusCode::BAD_REQUEST, "asset.empty"),
        (
            QUERY,
            Some("ten"),
            StatusCode::BAD_REQUEST,
            "request.invalid",
        ),
        (
            "mtime=1",
            Some("9"),
            StatusCode::BAD_REQUEST,
            "request.invalid",
        ),
        (
            "filename=a",
            Some("9"),
            StatusCode::BAD_REQUEST,
            "request.invalid",
        ),
        (
            "filename=a&mtime=1&hash=not-a-hash",
            Some("9"),
            StatusCode::BAD_REQUEST,
            "request.invalid",
        ),
    ] {
        let sent = instance.send(request(&instance.session, query, length, unread()));
        let (response, body) = tokio::time::timeout(Duration::from_secs(5), sent)
            .await
            .expect("answered without the body");
        assert_eq!(
            (response.status(), code(&body)),
            (status, expected),
            "{query} {length:?}"
        );
    }
    instance.assert_nothing_stored("gates").await;
}

#[tokio::test]
async fn a_body_that_is_not_its_declared_length_is_refused() {
    let instance = Instance::new().await;
    let bytes = fixture("plain.jpg");
    for (case, length) in [
        ("too long", bytes.len() - 1),
        ("too short", bytes.len() + 1),
    ] {
        let length = length.to_string();
        let sent = request(
            &instance.session,
            QUERY,
            Some(&length),
            Body::from(bytes.clone()),
        );
        let (response, body) = instance.send(sent).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{case}");
        assert_eq!(code(&body), "request.invalid", "{case}");
        instance.assert_nothing_stored(case).await;
    }
    let length = bytes.len().to_string();
    let broken = Body::from_stream(stream::iter([
        Ok(Bytes::from(bytes)),
        Err(io::Error::other("connection reset")),
    ]));
    let (response, _) = instance
        .send(request(&instance.session, QUERY, Some(&length), broken))
        .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    instance.assert_nothing_stored("broken").await;
}

#[tokio::test]
async fn an_upload_whose_client_goes_away_leaves_nothing() {
    let instance = Instance::new().await;
    let (started, has_started) = tokio::sync::oneshot::channel();
    let mut started = Some(started);
    let body = Body::from_stream(
        stream::once(async { Ok::<_, io::Error>(Bytes::from_static(b"\xFF\xD8\xFF")) }).chain(
            stream::poll_fn(move |_| {
                if let Some(started) = started.take() {
                    let _ = started.send(());
                }
                std::task::Poll::Pending
            }),
        ),
    );
    let sent = request(&instance.session, QUERY, Some("1000"), body);
    let upload = tokio::spawn(send(instance.state.clone(), sent));
    has_started.await.expect("the first chunk was read");
    assert_eq!(instance.files("staging").await.len(), 1, "in progress");
    upload.abort();
    let _ = upload.await;
    instance.assert_nothing_stored("client gone").await;
}

#[tokio::test]
async fn a_stop_waits_for_the_uploads_being_finalized() {
    let instance = Instance::new().await;
    let stopping = instance.state.finish_uploads().await;
    let upload = tokio::spawn(send(
        instance.state.clone(),
        upload_request(&instance.session, QUERY, fixture("plain.jpg")),
    ));
    while instance.files("staging").await.is_empty() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(
        instance.files("library").await,
        [""; 0],
        "nothing is committed once stopping"
    );
    drop(stopping);
    let (response, _) = upload.await.expect("the upload goes on");
    assert_eq!(response.status(), StatusCode::CREATED);
}

#[tokio::test]
async fn unsupported_files_are_refused_whatever_their_name() {
    let instance = Instance::new().await;
    let jpeg = fixture("plain.jpg");
    let mp4 = corpus("videos/h264-utc-date.mp4");
    for (case, bytes) in [
        ("gif", b"GIF89a, not supported".to_vec()),
        ("one byte", vec![0xFF]),
        ("no dimensions", jpeg[..20].to_vec()),
        // `moov` is cut short, so its tracks cannot be read.
        ("a video without dimensions", mp4[..200].to_vec()),
        (
            "a grid of two sizes",
            corpus("refused/grid-of-two-sizes.heic"),
        ),
        (
            "a sequence without a primary image",
            corpus("refused/sequence-without-primary.avif"),
        ),
        // Every brand of its 32-byte `ftyp` swapped for an audio one.
        (
            "an M4A",
            [
                &mp4[..8],
                b"M4A ",
                &mp4[12..16],
                &b"M4A ".repeat(4),
                &mp4[32..],
            ]
            .concat(),
        ),
    ] {
        let (response, body) = instance.upload(QUERY, bytes).await;
        assert_eq!(
            response.status(),
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "{case}"
        );
        assert_eq!(code(&body), "asset.unsupported_format", "{case}");
        instance.assert_nothing_stored(case).await;
    }
}

/// What a client reads that sends `length` bytes, `sent` of them, before it
/// looks at the answer, and how long the connection then stays open.
fn answer_to_a_busy_sender(
    address: SocketAddr,
    head: &str,
    length: usize,
    sent: usize,
) -> (String, Duration) {
    use std::io::{Read, Write};

    let mut connection = std::net::TcpStream::connect(address).expect("connect");
    let patience = Some(Duration::from_secs(20));
    connection.set_read_timeout(patience).expect("a timeout");
    write!(connection, "{head}Content-Length: {length}\r\n\r\n").expect("send the head");
    let chunk = vec![0; 1 << 20];
    for _ in 0..sent / chunk.len() {
        connection.write_all(&chunk).expect("it still reads");
    }
    let start = std::time::Instant::now();
    let mut answer = Vec::new();
    // A reset would lose what was not read yet.
    connection
        .read_to_end(&mut answer)
        .expect("the whole answer");
    (String::from_utf8(answer).expect("text"), start.elapsed())
}

#[tokio::test(flavor = "multi_thread")]
async fn an_answer_before_the_end_of_the_body_reaches_the_client() {
    const LENGTH: usize = 32 << 20;
    let limits = UploadLimits {
        max_upload_size: 1 << 20,
        ..UploadLimits::default()
    };
    let instance = Instance::with(limits, Limits::default()).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let address = listener.local_addr().expect("address");
    let state = instance.state.clone();
    let server = tokio::spawn(api::server::run(listener, state, std::future::pending()));

    let anyone =
        format!("POST /api/v1/assets?{QUERY} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n");
    let owner = format!(
        "{anyone}Origin: {ORIGIN}\r\nCookie: __Host-kura_session={}\r\n",
        instance.session.expose()
    );
    let ask = |head: String, sent| {
        tokio::task::spawn_blocking(move || answer_to_a_busy_sender(address, &head, LENGTH, sent))
    };
    // Refused by the authentication, and by the upload's own gates. The last
    // one never sends the rest, which is not waited for long.
    let (stranger, too_large, silent) = tokio::join!(
        ask(anyone, LENGTH),
        ask(owner.clone(), LENGTH),
        ask(owner, 0),
    );
    let (answer, _) = stranger.expect("a client");
    assert!(answer.starts_with("HTTP/1.1 401"), "{answer}");
    for client in [too_large, silent] {
        let (answer, open) = client.expect("a client");
        assert!(answer.starts_with("HTTP/1.1 413"), "{answer}");
        assert!(answer.contains("asset.too_large"), "{answer}");
        assert!(open < Duration::from_secs(10), "open for {open:?}");
    }
    instance.assert_nothing_stored("refused").await;
    server.abort();
}

#[tokio::test]
async fn a_file_that_is_not_the_one_the_client_hashed_is_refused() {
    let instance = Instance::new().await;
    let jpeg = fixture("plain.jpg");
    let right = format!("{QUERY}&hash={}", blake3_hex(&jpeg));
    let wrong = format!("{QUERY}&hash={}", blake3_hex(b"another file"));

    // Before the format: damaged bytes say nothing about the file.
    for (case, bytes) in [
        ("a photo", jpeg.clone()),
        ("not a photo", b"GIF89a".to_vec()),
    ] {
        let (response, body) = instance.upload(&wrong, bytes).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{case}");
        assert_eq!(code(&body), "asset.hash_mismatch", "{case}");
        instance.assert_nothing_stored(case).await;
    }

    let (response, stored) = instance.upload(&right, jpeg.clone()).await;
    assert_eq!(response.status(), StatusCode::CREATED, "{stored}");

    // Before the duplicate too, which stays as it was.
    let (response, body) = instance.upload(&wrong, jpeg.clone()).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(code(&body), "asset.hash_mismatch");
    let (response, body) = instance.upload(&right, jpeg).await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert_eq!(body["errors"][0]["asset_id"], stored["id"]);
    assert_eq!(instance.files("library").await.len(), 1);
    assert_eq!(instance.count("assets").await, 1);
    instance.assert_no_staging().await;
}

#[tokio::test]
async fn a_second_upload_of_the_same_bytes_is_a_duplicate() {
    let instance = Instance::new().await;
    let (_, first) = instance.upload(QUERY, fixture("plain.jpg")).await;
    let (response, body) = instance
        .upload("filename=other.jpg&mtime=1", fixture("plain.jpg"))
        .await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert_eq!(code(&body), "asset.duplicate");
    assert_eq!(body["errors"][0]["asset_id"], first["id"]);
    assert_eq!(instance.files("library").await.len(), 1);
    assert_eq!(instance.files("staging").await, [""; 0]);
}

#[tokio::test]
async fn an_asset_marked_for_purge_is_neither_present_nor_a_duplicate() {
    let instance = Instance::new().await;
    let (_, first) = instance.upload(QUERY, fixture("plain.jpg")).await;
    sqlx::query("UPDATE assets SET purging = 1")
        .execute(&mut instance.database().await)
        .await
        .expect("mark it for purge");
    let jpeg = blake3_hex(&fixture("plain.jpg"));
    let (_, body) = instance
        .send(exists_request(
            &instance.session,
            &json!({ "hashes": [jpeg] }),
        ))
        .await;
    assert_eq!(body["items"][0]["state"], "missing", "{body}");

    let (response, second) = instance.upload(QUERY, fixture("plain.jpg")).await;
    assert_eq!(response.status(), StatusCode::CREATED, "{second}");
    assert_ne!(second["id"], first["id"], "a new asset");
    let (response, body) = instance.upload(QUERY, fixture("plain.jpg")).await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert_eq!(body["errors"][0]["asset_id"], second["id"], "{body}");
}

#[tokio::test]
async fn a_file_in_the_trash_is_a_duplicate_in_trash() {
    let instance = Instance::new().await;
    let (_, first) = instance.upload(QUERY, fixture("plain.jpg")).await;
    sqlx::query("UPDATE assets SET trashed_at = 1")
        .execute(&mut instance.database().await)
        .await
        .expect("trash it");
    let (response, body) = instance.upload(QUERY, fixture("plain.jpg")).await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert_eq!(code(&body), "asset.duplicate_in_trash", "{body}");
    assert_eq!(body["errors"][0]["asset_id"], first["id"], "{body}");
    assert_eq!(instance.files("library").await.len(), 1, "nothing stored");
    instance.assert_no_staging().await;

    let (_, png) = instance.upload(QUERY, fixture("plain.png")).await;
    let (_, other) = instance.other_user().await;
    let (response, theirs) = instance
        .send(upload_request(&other, QUERY, fixture("plain.jpg")))
        .await;
    assert_eq!(response.status(), StatusCode::CREATED, "not in their trash");
    let [jpeg, png_hash] = [
        blake3_hex(&fixture("plain.jpg")),
        blake3_hex(&fixture("plain.png")),
    ];
    let exists =
        |session, hashes| instance.send(exists_request(session, &json!({ "hashes": hashes })));
    let (_, body) = exists(&instance.session, json!([png_hash, jpeg, jpeg])).await;
    assert_eq!(
        body,
        json!({ "items": [
            { "hash": png_hash, "state": "present", "asset_id": png["id"] },
            { "hash": jpeg, "state": "in_trash", "asset_id": first["id"] },
            { "hash": jpeg, "state": "in_trash", "asset_id": first["id"] },
        ] })
    );
    let (_, body) = exists(&other, json!([jpeg])).await;
    assert_eq!(
        body["items"][0],
        json!({ "hash": jpeg, "state": "present", "asset_id": theirs["id"] }),
        "each user sees their own"
    );

    // Restored, it is present again.
    sqlx::query("UPDATE assets SET trashed_at = NULL")
        .execute(&mut instance.database().await)
        .await
        .expect("restore it");
    let (_, body) = exists(&instance.session, json!([jpeg])).await;
    assert_eq!(body["items"][0]["state"], "present", "{body}");
    let (response, body) = instance.upload(QUERY, fixture("plain.jpg")).await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert_eq!(code(&body), "asset.duplicate", "{body}");

    // Marked for purge, it counts in neither.
    sqlx::query("UPDATE assets SET trashed_at = 1, purging = 1")
        .execute(&mut instance.database().await)
        .await
        .expect("mark it for purge");
    let (_, body) = exists(&instance.session, json!([jpeg])).await;
    assert_eq!(
        body["items"][0],
        json!({ "hash": jpeg, "state": "missing" })
    );
    let (response, third) = instance.upload(QUERY, fixture("plain.jpg")).await;
    assert_eq!(response.status(), StatusCode::CREATED, "{third}");

    // The asset marked for purge never shadows the new one.
    let (_, body) = exists(&instance.session, json!([jpeg])).await;
    assert_eq!(
        body["items"][0],
        json!({ "hash": jpeg, "state": "present", "asset_id": third["id"] })
    );
    sqlx::query("UPDATE assets SET trashed_at = 1 WHERE purging = 0")
        .execute(&mut instance.database().await)
        .await
        .expect("trash the new one");
    let (_, body) = exists(&instance.session, json!([jpeg])).await;
    assert_eq!(body["items"][0]["asset_id"], third["id"], "{body}");
    let (response, body) = instance.upload(QUERY, fixture("plain.jpg")).await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert_eq!(code(&body), "asset.duplicate_in_trash", "{body}");
    assert_eq!(body["errors"][0]["asset_id"], third["id"], "{body}");
}

#[tokio::test]
async fn concurrent_uploads_of_the_same_bytes_store_one() {
    let instance = Instance::new().await;
    let bytes = fixture("plain.jpg");
    let answers =
        futures_util::future::join_all((0..8).map(|_| instance.upload(QUERY, bytes.clone()))).await;
    let created = answers
        .iter()
        .filter(|(response, _)| response.status() == StatusCode::CREATED)
        .count();
    let duplicates = answers
        .iter()
        .filter(|(_, body)| code(body) == "asset.duplicate")
        .count();
    assert_eq!((created, duplicates), (1, 7));
    assert_eq!(instance.files("library").await.len(), 1);
    assert_eq!(instance.files("staging").await, [""; 0]);
}

#[tokio::test]
async fn each_user_keeps_a_copy_and_the_processing_is_shared() {
    let instance = Instance::new().await;
    let (other, session) = instance.other_user().await;
    let bytes = fixture("plain.jpg");
    instance.upload(QUERY, bytes.clone()).await;
    let (response, body) = instance.send(upload_request(&session, QUERY, bytes)).await;
    assert_eq!(response.status(), StatusCode::CREATED, "{body}");
    assert_eq!(body["state"], "processing");
    assert_eq!(instance.files(&format!("library/{other}")).await.len(), 1);
    assert_eq!(instance.count("assets").await, 2);
    assert_eq!(instance.count("contents").await, 1);
    assert_eq!(instance.count("jobs").await, 1);
}

#[tokio::test]
async fn a_shared_content_shows_its_result_or_its_failure() {
    let instance = Instance::new().await;
    let (_, session) = instance.other_user().await;
    instance.upload(QUERY, fixture("plain.jpg")).await;
    instance.upload(QUERY, fixture("plain.png")).await;
    let done = blake3::hash(&fixture("plain.jpg"));
    let mut database = instance.database().await;
    sqlx::query(
        "UPDATE contents SET thumb_key = 'derived/thumbs/ab/abc.webp',
                             preview_key = 'derived/previews/de/def.webp',
                             thumbhash = x'fb0102' WHERE hash = ?",
    )
    .bind(done.as_bytes().as_slice())
    .execute(&mut database)
    .await
    .expect("store a result");
    sqlx::query("DELETE FROM jobs WHERE content_hash = ?")
        .bind(done.as_bytes().as_slice())
        .execute(&mut database)
        .await
        .expect("finish its job");
    let mut now = now_ms();
    for _ in 0..MAX_ATTEMPTS {
        let lease = Secret::generate();
        let claim = Claim {
            stage: Stage::Codec,
            worker_id: "host-a1b2",
            slots: 1,
            lease_hash: &lease.hash(),
            now,
        };
        let repository = instance.state.repository();
        let job = repository.claim_jobs(claim).await.expect("claim")[0];
        repository
            .fail_job(job.id, &lease.hash(), "cannot decode", now)
            .await
            .expect("fail");
        now += 60 * 60 * 1000;
    }
    for (file, state, v, thumbhash) in [
        ("plain.jpg", "ready", Some("abc"), Some("+wEC")),
        ("plain.png", "failed", None, None),
    ] {
        let (response, body) = instance
            .send(upload_request(&session, QUERY, fixture(file)))
            .await;
        assert_eq!(response.status(), StatusCode::CREATED, "{body}");
        assert_eq!(body["state"], state, "{file}");
        assert_eq!(body["v"].as_str(), v, "{file}");
        assert_eq!(body["thumbhash"].as_str(), thumbhash, "{file}");
    }
    assert_eq!(instance.count("jobs").await, 1, "nothing was queued again");
}

/// A body that runs `sql` on the database once its bytes are sent.
fn body_then(instance: &Instance, bytes: Vec<u8>, sql: &'static str) -> Body {
    let options = SqliteConnectOptions::new().filename(instance.data.join("db/kura.sqlite"));
    let after = stream::once(async move {
        let mut database = SqliteConnection::connect_with(&options)
            .await
            .expect("connect");
        sqlx::query(sql)
            .execute(&mut database)
            .await
            .expect("execute");
        Ok(Bytes::new())
    });
    Body::from_stream(stream::once(async { Ok::<_, io::Error>(Bytes::from(bytes)) }).chain(after))
}

#[tokio::test]
async fn a_token_or_user_that_stops_being_valid_during_the_upload_is_refused() {
    for sql in [
        "DELETE FROM tokens",
        "UPDATE tokens SET expires_at = 1",
        "UPDATE users SET state = 'disabled'",
    ] {
        let instance = Instance::new().await;
        let bytes = fixture("plain.jpg");
        let length = bytes.len().to_string();
        let body = body_then(&instance, bytes, sql);
        let (response, _) = instance
            .send(request(&instance.session, QUERY, Some(&length), body))
            .await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{sql}");
        let cleared = response.headers()[header::SET_COOKIE]
            .to_str()
            .expect("text");
        assert!(cleared.contains("Max-Age=0"), "{cleared}");
        assert_eq!(response.headers()["clear-site-data"], "\"cache\"", "{sql}");
        instance.assert_nothing_stored(sql).await;
    }
}

#[tokio::test]
async fn an_insert_that_fails_deletes_the_committed_file() {
    let instance = Instance::new().await;
    sqlx::query(
        "CREATE TRIGGER fail BEFORE INSERT ON jobs BEGIN SELECT RAISE(ABORT, 'broken'); END",
    )
    .execute(&mut instance.database().await)
    .await
    .expect("create the trigger");
    let (response, body) = instance.upload(QUERY, fixture("plain.jpg")).await;
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(code(&body), "server.internal");
    instance.assert_nothing_stored("one transaction").await;
}

#[tokio::test]
async fn an_api_key_upload_is_bulk_and_needs_no_origin() {
    let instance = Instance::new().await;
    sqlx::query("UPDATE tokens SET kind = 'api_key', expires_at = NULL")
        .execute(&mut instance.database().await)
        .await
        .expect("turn the session into a key");
    let mut sent = upload_request(&instance.session, QUERY, fixture("plain.jpg"));
    sent.headers_mut().remove(header::COOKIE);
    sent.headers_mut().remove(header::ORIGIN);
    let bearer = format!("Bearer {}", instance.session.expose());
    sent.headers_mut()
        .insert(header::AUTHORIZATION, bearer.parse().expect("header"));
    let (response, body) = instance.send(sent).await;
    assert_eq!(response.status(), StatusCode::CREATED, "{body}");
    let priority: String = sqlx::query_scalar("SELECT priority FROM jobs")
        .fetch_one(&mut instance.database().await)
        .await
        .expect("the job");
    assert_eq!(priority, "bulk");
}

#[tokio::test]
async fn uploads_are_not_held_to_the_request_body_limit() {
    let instance = Instance::new().await;
    let mut bytes = fixture("plain.jpg");
    bytes.resize(api::app::BODY_LIMIT * 4, 0);
    let (response, body) = instance.upload(QUERY, bytes).await;
    assert_eq!(response.status(), StatusCode::CREATED, "{body}");
}

#[tokio::test]
async fn staging_is_emptied_at_start_and_nothing_else() {
    let instance = Instance::new().await;
    instance.upload(QUERY, fixture("plain.jpg")).await;
    let staging = instance.data.join("staging");
    std::fs::write(staging.join(Id::generate().to_string()), b"cut").expect("leftover");
    ingest::empty_staging(instance.state.store())
        .await
        .expect("empty staging");
    assert_eq!(instance.files("staging").await, [""; 0]);
    assert_eq!(instance.files("library").await.len(), 1);
    let fresh = Store::new(instance.data.join("no-such-folder"));
    ingest::empty_staging(&fresh)
        .await
        .expect("nothing to empty");
}

#[tokio::test]
async fn videos_are_stored_with_their_type_duration_shape_and_date() {
    let instance = Instance::new().await;
    // The client's zone, which only the UTC sources go through.
    let query = |name: &str| format!("filename={name}&mtime={MTIME}&tz=Asia%2FTokyo");
    for (name, width, height, captured_at, offset) in [
        // mvhd's UTC creation time, through the client's zone.
        ("h264-utc-date.mp4", 64, 48, "2024-06-15T21:30:05.000", 9),
        // The QuickTime local date keeps its own offset.
        ("hevc-quicktime.mov", 64, 48, "2024-06-15T14:30:05.000", 2),
        // Turned by its matrix: shown upright.
        ("rotated.mp4", 48, 64, "2024-06-15T19:30:05.250", 9),
        // No date at all: the mtime.
        ("no-date.mov", 64, 48, "2024-06-15T19:30:05.250", 9),
    ] {
        let (response, body) = instance
            .upload(&query(name), corpus(&format!("videos/{name}")))
            .await;
        assert_eq!(response.status(), StatusCode::CREATED, "{name}: {body}");
        assert_eq!(body["type"], "video", "{name}");
        assert_eq!(body["duration"], 2000, "{name}");
        assert_eq!(body["state"], "processing", "{name}");
        assert_eq!(
            (&body["width"], &body["height"]),
            (&json!(width), &json!(height)),
            "{name}"
        );
        assert_eq!(body["captured_at"], captured_at, "{name}");
        let id = body["id"].as_str().expect("an id").to_owned();
        let (duration, stored_offset, format): (Option<i64>, Option<i64>, String) = sqlx::query_as(
            "SELECT a.duration, a.capture_offset, c.format
                 FROM assets a JOIN contents c ON c.hash = a.content_hash
                 WHERE a.id = unhex(?, '-')",
        )
        .bind(&id)
        .fetch_one(&mut instance.database().await)
        .await
        .expect("the asset");
        assert_eq!(duration, Some(2000), "{name}");
        assert_eq!(stored_offset, Some(offset * 3600), "{name}");
        assert_eq!(format, &name[name.len() - 3..], "{name}");
    }
    assert_eq!(instance.count("jobs").await, 4, "each one queued for codec");
}

#[tokio::test]
async fn a_video_whose_duration_is_unknown_is_stored_without_one() {
    let instance = Instance::new().await;
    let mp4 = corpus("videos/h264-utc-date.mp4");
    // The time scale and duration of its version 0 `mvhd`, at bytes 60 and 64.
    let with_mvhd = |timescale: u32, duration: u32| {
        [
            &mp4[..60],
            &timescale.to_be_bytes(),
            &duration.to_be_bytes(),
            &mp4[68..],
        ]
        .concat()
    };
    for (case, bytes) in [
        ("unknown", with_mvhd(1000, u32::MAX)),
        ("zero", with_mvhd(1000, 0)),
        ("under-1-ms", with_mvhd(90_000, 89)),
    ] {
        let query = format!("filename={case}.mp4&mtime={MTIME}");
        let (response, body) = instance.upload(&query, bytes).await;
        assert_eq!(response.status(), StatusCode::CREATED, "{case}: {body}");
        assert_eq!(body["type"], "video", "{case}");
        assert_eq!(body.get("duration"), None, "{case}");
        let id = body["id"].as_str().expect("an id").to_owned();
        let duration: Option<i64> =
            sqlx::query_scalar("SELECT duration FROM assets WHERE id = unhex(?, '-')")
                .bind(&id)
                .fetch_one(&mut instance.database().await)
                .await
                .expect("the asset");
        assert_eq!(duration, None, "{case}");
    }
}

const MIB: u64 = 1 << 20;

/// An upload whose body never comes, so it stays in progress until its task
/// is aborted; returned once it passed its gates and waits for its body.
async fn hanging(
    instance: &Instance,
    session: &Secret,
    length: u64,
) -> tokio::task::JoinHandle<()> {
    let (polled, waiting) = tokio::sync::oneshot::channel();
    let mut polled = Some(polled);
    let body = Body::from_stream(stream::poll_fn(move |_| {
        if let Some(polled) = polled.take() {
            let _ = polled.send(());
        }
        std::task::Poll::<Option<Result<Bytes, io::Error>>>::Pending
    }));
    let sent = send(
        instance.state.clone(),
        request(session, QUERY, Some(&length.to_string()), body),
    );
    let upload = tokio::spawn(async move {
        let (response, body) = sent.await;
        panic!(
            "a hanging upload was answered: {} {body}",
            response.status()
        );
    });
    tokio::time::timeout(Duration::from_secs(5), waiting)
        .await
        .expect("past its gates in time")
        .expect("past its gates");
    upload
}

/// Aborts a hanging upload and waits until its task, and its reservation, are gone.
async fn abort(upload: tokio::task::JoinHandle<()>) {
    upload.abort();
    assert!(
        upload.await.expect_err("aborted").is_cancelled(),
        "the upload was cancelled, not finished"
    );
}

async fn refused(instance: &Instance, session: &Secret, length: u64) -> (StatusCode, String) {
    let body = Body::from_stream(stream::pending::<Result<Bytes, io::Error>>());
    let sent = instance.send(request(session, QUERY, Some(&length.to_string()), body));
    let (response, body) = tokio::time::timeout(Duration::from_secs(5), sent)
        .await
        .expect("answered before the body");
    (response.status(), code(&body).to_owned())
}

#[tokio::test]
async fn an_upload_over_max_upload_size_is_too_large() {
    let limits = UploadLimits {
        max_upload_size: MIB,
        ..UploadLimits::default()
    };
    let instance = Instance::with(limits, Limits::default()).await;
    assert_eq!(
        refused(&instance, &instance.session, MIB + 1).await,
        (StatusCode::PAYLOAD_TOO_LARGE, "asset.too_large".to_owned())
    );
    instance.assert_nothing_stored("too large").await;
    let (response, body) = instance.upload(QUERY, fixture("plain.jpg")).await;
    assert_eq!(response.status(), StatusCode::CREATED, "{body}");
}

#[tokio::test]
async fn each_user_has_a_number_of_uploads_in_progress() {
    let limits = Limits {
        uploads_per_user: 2,
        ..Limits::default()
    };
    let instance = Instance::with(UploadLimits::default(), limits).await;
    let first = hanging(&instance, &instance.session, 10).await;
    let second = hanging(&instance, &instance.session, 10).await;
    assert_eq!(
        refused(&instance, &instance.session, 10).await,
        (
            StatusCode::TOO_MANY_REQUESTS,
            "asset.too_many_uploads".to_owned()
        )
    );
    let (_, other) = instance.other_user().await;
    let (response, body) = instance
        .send(upload_request(&other, QUERY, fixture("plain.jpg")))
        .await;
    assert_eq!(
        response.status(),
        StatusCode::CREATED,
        "another user: {body}"
    );

    abort(first).await;
    let (response, body) = instance.upload(QUERY, fixture("plain.jpg")).await;
    assert_eq!(
        response.status(),
        StatusCode::CREATED,
        "a place given back: {body}"
    );
    let (response, body) = instance.upload(QUERY, fixture("plain.png")).await;
    assert_eq!(
        response.status(),
        StatusCode::CREATED,
        "the stored one gave its place back: {body}"
    );
    abort(second).await;
}

#[tokio::test]
async fn each_user_has_twice_max_upload_size_in_progress() {
    let limits = UploadLimits {
        max_upload_size: MIB,
        ..UploadLimits::default()
    };
    let instance = Instance::with(limits, Limits::default()).await;
    let first = hanging(&instance, &instance.session, MIB).await;
    let second = hanging(&instance, &instance.session, MIB - 10).await;
    assert_eq!(
        refused(&instance, &instance.session, 11).await,
        (
            StatusCode::TOO_MANY_REQUESTS,
            "asset.too_many_uploads".to_owned()
        )
    );
    let plain = fixture("plain.jpg");
    assert!(plain.len() > 10, "past what is left");
    abort(second).await;
    let (response, body) = instance.upload(QUERY, plain).await;
    assert_eq!(response.status(), StatusCode::CREATED, "{body}");
    abort(first).await;
}

#[tokio::test]
async fn the_free_space_reserve_counts_the_uploads_in_progress() {
    let probe = Instance::new().await;
    let free = probe.state.store().free_space().expect("free space");
    assert!(
        free > 2 << 30,
        "this test needs more than 2 GiB free, got {free}"
    );
    // 1 GiB above the reserve, measured now; each check has a margin of at
    // least 224 MiB for what other tests write or delete meanwhile.
    let limits = UploadLimits {
        min_free_space: free - (1 << 30),
        ..UploadLimits::default()
    };
    let instance = Instance::with(limits, Limits::default()).await;
    let storage_full = (
        StatusCode::INSUFFICIENT_STORAGE,
        "server.storage_full".to_owned(),
    );
    assert_eq!(
        refused(&instance, &instance.session, 2 << 30).await,
        storage_full
    );
    instance.assert_nothing_stored("storage full").await;

    let first = hanging(&instance, &instance.session, 512 * MIB).await;
    let (_, other) = instance.other_user().await;
    assert_eq!(
        refused(&instance, &other, 800 * MIB).await,
        storage_full,
        "another user's upload in progress counts as written"
    );
    abort(first).await;
    let given_back = hanging(&instance, &other, 800 * MIB).await;
    abort(given_back).await;
    let (response, body) = instance
        .send(upload_request(&other, QUERY, fixture("plain.jpg")))
        .await;
    assert_eq!(response.status(), StatusCode::CREATED, "{body}");
    instance.assert_no_staging().await;
}

#[tokio::test]
async fn the_pixel_cap_counts_the_decoded_dimensions() {
    // The fixture photos decode to 7 × 5; the larger photo and the test
    // videos to 64 × 48.
    let at_the_photos = UploadLimits {
        max_image_pixels: 7 * 5,
        ..UploadLimits::default()
    };
    let instance = Instance::with(at_the_photos, Limits::default()).await;
    for (case, bytes) in [
        ("a larger photo", fixture("xiaomi-poco-x8-pro.jpg")),
        ("a video", corpus("videos/h264-utc-date.mp4")),
        ("a turned video", corpus("videos/rotated.mp4")),
    ] {
        let (response, body) = instance.upload(QUERY, bytes).await;
        assert_eq!(
            response.status(),
            StatusCode::PAYLOAD_TOO_LARGE,
            "{case}: {body}"
        );
        assert_eq!(code(&body), "asset.too_many_pixels", "{case}");
        instance.assert_nothing_stored(case).await;
    }
    let (response, body) = instance.upload(QUERY, fixture("plain.jpg")).await;
    assert_eq!(
        response.status(),
        StatusCode::CREATED,
        "exactly at it: {body}"
    );

    let at_the_videos = UploadLimits {
        max_image_pixels: 64 * 48,
        ..UploadLimits::default()
    };
    let instance = Instance::with(at_the_videos, Limits::default()).await;
    let (response, body) = instance
        .upload(QUERY, corpus("videos/h264-utc-date.mp4"))
        .await;
    assert_eq!(
        response.status(),
        StatusCode::CREATED,
        "exactly at it: {body}"
    );
    // Shown 64 × 48, from its first track; its second one is coded 128 × 96.
    let (response, body) = instance
        .upload(QUERY, corpus("videos/two-video-tracks.mp4"))
        .await;
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE, "{body}");
    assert_eq!(code(&body), "asset.too_many_pixels");
    assert_eq!(instance.count("assets").await, 1, "only the first video");
}

#[tokio::test]
async fn a_small_file_that_declares_too_many_pixels_is_refused() {
    let instance = Instance::new().await;
    let mut png = fixture("plain.png");
    // IHDR's width and height: 30,000 × 30,000, in a file of a few KB.
    png[16..24].copy_from_slice(&[0, 0, 0x75, 0x30, 0, 0, 0x75, 0x30]);
    let (response, body) = instance.upload(QUERY, png).await;
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE, "{body}");
    assert_eq!(code(&body), "asset.too_many_pixels");
    instance.assert_nothing_stored("30,000 × 30,000").await;
    // A grid of 20,480 × 12,288, and a photo of that size cropped to 100 × 40.
    for name in ["grid-over-the-pixel-cap", "crop-over-the-pixel-cap"] {
        let heic = corpus(&format!("refused/{name}.heic"));
        let (response, body) = instance.upload(QUERY, heic).await;
        assert_eq!(
            response.status(),
            StatusCode::PAYLOAD_TOO_LARGE,
            "{name}: {body}"
        );
        assert_eq!(code(&body), "asset.too_many_pixels", "{name}");
        instance.assert_nothing_stored(name).await;
    }
}

/// A body whose chunks each come after a wait, in seconds, then ends.
fn paced(chunks: &[(u64, usize)]) -> impl futures_util::Stream<Item = io::Result<Bytes>> + use<> {
    stream::iter(chunks.to_vec()).then(|(wait, length)| async move {
        tokio::time::sleep(Duration::from_secs(wait)).await;
        Ok(Bytes::from(vec![0; length]))
    })
}

/// Receives a paced body into a store of its own: what it answered, after
/// how long, and what is left in `staging/`.
async fn receive_paced(
    body: Body,
    declared_length: u64,
) -> (Result<(), (StatusCode, String)>, Duration, usize) {
    let data = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("stall-{}", Id::generate()));
    let store = Store::new(data);
    let started = tokio::time::Instant::now();
    let received = ingest::receive(&store, body, declared_length).await;
    let elapsed = started.elapsed();
    let staging: Vec<_> = store.list("staging").collect().await;
    let answer = match received {
        Ok(_) => Ok(()),
        Err(error) => {
            let response = axum::response::IntoResponse::into_response(error);
            let status = response.status();
            let bytes = response.into_body().collect().await.expect("body");
            let body: Value = serde_json::from_slice(&bytes.to_bytes()).expect("JSON");
            Err((status, code(&body).to_owned()))
        }
    };
    (answer, elapsed, staging.len())
}

const KIB: usize = 1024;

fn stalled() -> Result<(), (StatusCode, String)> {
    Err((
        StatusCode::REQUEST_TIMEOUT,
        "asset.upload_stalled".to_owned(),
    ))
}

#[tokio::test(start_paused = true)]
async fn a_body_that_stops_is_cut_after_a_window() {
    let hangs = paced(&[(0, 100 * KIB)]).chain(stream::pending());
    let (answer, elapsed, staging) = receive_paced(Body::from_stream(hangs), MIB).await;
    assert_eq!(answer, stalled());
    assert_eq!(elapsed.as_secs(), 60, "{elapsed:?}");
    assert_eq!(staging, 0, "its staging file is deleted");
}

#[tokio::test(start_paused = true)]
async fn a_trickle_is_cut_however_steady() {
    // 256 KiB at once, then 1 KiB every 5 s.
    let mut chunks = vec![(0, 256 * KIB)];
    chunks.extend([(5, KIB); 100]);
    let (answer, elapsed, staging) = receive_paced(Body::from_stream(paced(&chunks)), MIB).await;
    assert_eq!(answer, stalled());
    assert_eq!(elapsed.as_secs(), 60, "{elapsed:?}");
    assert_eq!(staging, 0);
}

#[tokio::test(start_paused = true)]
async fn a_slow_body_with_enough_progress_is_received() {
    // 64 KiB every 10 s: 384 KiB a minute, for 100 s.
    let chunks = [(10, 64 * KIB); 10];
    let (answer, elapsed, staging) =
        receive_paced(Body::from_stream(paced(&chunks)), 640 * 1024).await;
    assert_eq!(answer, Ok(()));
    assert_eq!(elapsed.as_secs(), 100, "{elapsed:?}");
    assert_eq!(staging, 1);

    // Nothing for 59 s, then all of it.
    let late = [(59, 300 * KIB), (0, 300 * KIB)];
    let (answer, _, _) = receive_paced(Body::from_stream(paced(&late)), 600 * 1024).await;
    assert_eq!(answer, Ok(()), "inside the first window");
}

fn exists_request(session: &Secret, body: &Value) -> Request<Body> {
    Request::post("/api/v1/assets/exists")
        .header(header::ORIGIN, ORIGIN)
        .header(
            header::COOKIE,
            format!("__Host-kura_session={}", session.expose()),
        )
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .expect("request")
}

fn blake3_hex(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

#[tokio::test]
async fn the_existence_check_answers_each_hash_in_order() {
    let instance = Instance::new().await;
    let (_, body) = instance.upload(QUERY, fixture("plain.jpg")).await;
    let id = body["id"].as_str().expect("an id").to_owned();
    let (_, other) = instance.other_user().await;
    let (response, _) = instance
        .send(upload_request(&other, QUERY, fixture("plain.png")))
        .await;
    assert_eq!(response.status(), StatusCode::CREATED, "another user's");

    let [jpeg, png, never] = [
        blake3_hex(&fixture("plain.jpg")),
        blake3_hex(&fixture("plain.png")),
        blake3_hex(b"never uploaded"),
    ];
    let hashes = json!({ "hashes": [never, jpeg, png, jpeg] });
    let (response, body) = instance
        .send(exists_request(&instance.session, &hashes))
        .await;
    assert_eq!(response.status(), StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({ "items": [
            { "hash": never, "state": "missing" },
            { "hash": jpeg, "state": "present", "asset_id": id },
            // Only in the other user's library.
            { "hash": png, "state": "missing" },
            { "hash": jpeg, "state": "present", "asset_id": id },
        ] })
    );
    let (response, body) = instance
        .send(exists_request(&other, &json!({ "hashes": [jpeg, png] })))
        .await;
    assert_eq!(response.status(), StatusCode::OK, "{body}");
    assert_eq!(body["items"][0]["state"], "missing", "not theirs");
    assert_eq!(body["items"][1]["state"], "present", "theirs");

    // The same content in both libraries: each user sees their own asset.
    let (response, theirs) = instance
        .send(upload_request(&other, QUERY, fixture("plain.jpg")))
        .await;
    assert_eq!(response.status(), StatusCode::CREATED, "{theirs}");
    let (_, body) = instance
        .send(exists_request(&other, &json!({ "hashes": [jpeg] })))
        .await;
    assert_eq!(body["items"][0]["asset_id"], theirs["id"], "their own copy");
    assert_ne!(body["items"][0]["asset_id"], json!(id));

    let (response, body) = instance
        .send(exists_request(&instance.session, &json!({ "hashes": [] })))
        .await;
    assert_eq!(response.status(), StatusCode::OK, "{body}");
    assert_eq!(body, json!({ "items": [] }));
}

#[tokio::test]
async fn the_existence_check_takes_up_to_1000_well_formed_hashes() {
    let instance = Instance::new().await;
    let hash = blake3_hex(b"a");
    for (case, hashes, field) in [
        (
            "upper case",
            json!([hash, hash.to_uppercase()]),
            "hashes[1]",
        ),
        ("short", json!([&hash[1..]]), "hashes[0]"),
        ("long", json!([format!("{hash}0")]), "hashes[0]"),
        ("not hex", json!([format!("{}g", &hash[1..])]), "hashes[0]"),
        ("not a string", json!([1]), "hashes[0]"),
        ("not a list", json!(hash), "hashes"),
        ("too many", json!(vec![&hash; 1001]), "hashes"),
    ] {
        let (response, body) = instance
            .send(exists_request(
                &instance.session,
                &json!({ "hashes": hashes }),
            ))
            .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{case}: {body}");
        assert_eq!(code(&body), "request.invalid", "{case}");
        assert_eq!(body["errors"][0]["field"], field, "{case}");
    }
    let (response, body) = instance
        .send(exists_request(&instance.session, &json!({})))
        .await;
    assert_eq!(
        response.status(),
        StatusCode::BAD_REQUEST,
        "no hashes: {body}"
    );
    assert_eq!(code(&body), "request.invalid");

    // 1000 hashes, all different, fit the 256 KiB body limit.
    let many: Vec<String> = (0..1000_u32)
        .map(|n| blake3_hex(&n.to_le_bytes()))
        .collect();
    let (response, body) = instance
        .send(exists_request(
            &instance.session,
            &json!({ "hashes": many }),
        ))
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(body["items"].as_array().map(Vec::len), Some(1000));
    let huge = json!({ "hashes": [hash], "padding": "x".repeat(256 * 1024) });
    let (response, body) = instance
        .send(exists_request(&instance.session, &huge))
        .await;
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(code(&body), "request.body_too_large");
}

#[tokio::test]
async fn the_existence_check_needs_a_token_and_the_site_origin() {
    let instance = Instance::new().await;
    let body = json!({ "hashes": [] });
    let mut anonymous = exists_request(&instance.session, &body);
    anonymous.headers_mut().remove(header::COOKIE);
    let (response, _) = instance.send(anonymous).await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let mut cross_site = exists_request(&instance.session, &body);
    cross_site.headers_mut().insert(
        header::ORIGIN,
        http::HeaderValue::from_static("https://evil.example.com"),
    );
    let (response, body) = instance.send(cross_site).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(code(&body), "request.origin_invalid");
}

#[tokio::test]
async fn an_upload_is_served_back_as_its_original() {
    let instance = Instance::new().await;
    let mp4 = corpus("videos/h264-utc-date.mp4");
    let query = format!("filename=clip.MP4&mtime={MTIME}");
    let (_, body) = instance.upload(&query, mp4.clone()).await;
    let id = body["id"].as_str().expect("an id");
    let request = Request::get(format!("/api/v1/assets/{id}/original?download"))
        .header(
            header::COOKIE,
            format!("__Host-kura_session={}", instance.session.expose()),
        )
        .body(Body::empty())
        .expect("request");
    let response = router(instance.state.clone())
        .oneshot(request)
        .await
        .expect("the router never fails");
    assert_eq!(response.status(), StatusCode::OK);
    let headers = response.headers().clone();
    assert_eq!(headers[header::CONTENT_TYPE], "video/mp4");
    assert_eq!(
        headers[header::ETAG].to_str().expect("text"),
        format!("\"{}\"", blake3_hex(&mp4))
    );
    assert_eq!(
        headers[header::CONTENT_DISPOSITION],
        "attachment; filename=\"clip.MP4\"; filename*=UTF-8''clip.MP4"
    );
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    assert_eq!(bytes, mp4, "byte for byte");
}
