//! The event stream: what is sent, to whom, in batches, and when a stream
//! ends.

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use api::{
    accounts::{
        auth::{Auth, Transport, now_ms},
        token::Secret,
    },
    app::{AppState, Settings, router},
    background,
    events::{self, Change, Timing},
    jobs::{MAX_ATTEMPTS, Stage},
    repository::{
        AssetMonths, Claim, CodecOutcome, NewSession, NewUser, PurgedAsset, Repository, TokenKind,
    },
    server,
};
use axum::body::{Body, BodyDataStream};
use bytes::Bytes;
use common::{
    config::{DEFAULT_TRASH_RETENTION_DAYS, Limits, PublicUrl, UploadLimits},
    id::Id,
    storage::{DerivedKind, Store},
};
use futures_util::StreamExt;
use http::{Request, Response, StatusCode, header};
use serde_json::{Value, json};
use sqlx::{Connection, SqliteConnection, sqlite::SqliteConnectOptions};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::oneshot,
    time::timeout,
};
use tower::ServiceExt;

const ORIGIN: &str = "https://photos.example.com";
const SOON: Duration = Duration::from_secs(5);
const MOMENT: Duration = Duration::from_millis(150);
/// Batches shorter than [`MOMENT`], so a silent stream has nothing pending.
const SHORT_BATCH: Timing = Timing {
    batch: Duration::from_millis(20),
    keepalive: Duration::from_secs(30),
};

struct Instance {
    state: AppState,
    data: PathBuf,
    owner: Id,
    session: Session,
}

#[derive(Debug, Clone)]
struct Session {
    id: Id,
    user_id: Id,
    cookie: String,
}

impl Instance {
    async fn new() -> Self {
        Self::with_limits(Limits::default()).await
    }

    async fn with_limits(limits: Limits) -> Self {
        let data =
            Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("events-{}", Id::generate()));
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
            upload_limits: UploadLimits::default(),
            limits,
            trash_retention_days: DEFAULT_TRASH_RETENTION_DAYS,
            web_dir: "no SPA build".into(),
        };
        let state = AppState::new(repository, Store::new(data.clone()), settings, None);
        let session = session(&state, owner).await;
        Self {
            state,
            data,
            owner,
            session,
        }
    }

    async fn other_user(&self) -> Session {
        let id = Id::generate();
        sqlx::query(
            "INSERT INTO users (id, name, name_key, password_hash, created_at)
             VALUES (?, 'other', 'other', 'x', 0)",
        )
        .bind(id.as_bytes().as_slice())
        .execute(&mut self.database().await)
        .await
        .expect("insert a user");
        session(&self.state, id).await
    }

    async fn database(&self) -> SqliteConnection {
        let options = SqliteConnectOptions::new().filename(self.data.join("db/kura.sqlite"));
        SqliteConnection::connect_with(&options)
            .await
            .expect("connect")
    }

    async fn send(&self, request: Request<Body>) -> Response<Body> {
        router(self.state.clone())
            .oneshot(request)
            .await
            .expect("the router never fails")
    }

    /// Opens a stream over the router, past its first keepalive.
    async fn open(&self, session: &Session) -> Events {
        let response = self.send(get(session, "/api/v1/events")).await;
        assert_eq!(response.status(), StatusCode::OK, "the stream opens");
        let mut events = Events(response.into_body().into_data_stream());
        events.assert_keepalive().await;
        events
    }

    /// Opens a stream with that timing, past its first keepalive.
    async fn open_with(&self, timing: Timing) -> Events {
        let auth = Auth {
            token_id: self.session.id,
            user_id: self.session.user_id,
            kind: TokenKind::Session,
            is_owner: true,
            transport: Transport::Cookie,
        };
        let stream = events::stream(self.state.clone(), auth, timing);
        let response =
            axum::response::IntoResponse::into_response(axum::response::Sse::new(stream));
        let mut events = Events(response.into_body().into_data_stream());
        events.assert_keepalive().await;
        events
    }

    /// Uploads a fixture, returning its id.
    async fn upload(&self, session: &Session, file: &str) -> Id {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../common/tests/fixtures")
            .join(file);
        let bytes = std::fs::read(path).expect("read the fixture");
        // 2024-06-15T10:30:05.250Z, for the files without a date of their own.
        let request = Request::post("/api/v1/assets?filename=a.jpg&mtime=1718447405250&tz=UTC")
            .header(header::ORIGIN, ORIGIN)
            .header(header::COOKIE, &session.cookie)
            .header(header::CONTENT_LENGTH, bytes.len())
            .body(Body::from(bytes))
            .expect("request");
        let response = self.send(request).await;
        assert_eq!(response.status(), StatusCode::CREATED, "upload {file}");
        let body = http_body_util::BodyExt::collect(response.into_body())
            .await
            .expect("body")
            .to_bytes();
        let body: Value = serde_json::from_slice(&body).expect("json");
        body["id"].as_str().expect("id").parse().expect("an id")
    }

    async fn claim(&self, lease: &Secret, now: i64) -> Id {
        let claim = Claim {
            stage: Stage::Codec,
            worker_id: "w",
            slots: 1,
            lease_hash: &lease.hash(),
            now,
        };
        let jobs = self
            .state
            .repository()
            .claim_jobs(claim)
            .await
            .expect("claim");
        jobs[0].id
    }
}

async fn session(state: &AppState, user_id: Id) -> Session {
    let secret = Secret::generate();
    let id = Id::generate();
    let now = now_ms();
    state
        .repository()
        .create_session(NewSession {
            id,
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
    Session {
        id,
        user_id,
        cookie: format!("__Host-kura_session={}", secret.expose()),
    }
}

fn get(session: &Session, path: &str) -> Request<Body> {
    Request::get(path)
        .header(header::COOKIE, &session.cookie)
        .body(Body::empty())
        .expect("request")
}

/// The client's end of a stream.
struct Events(BodyDataStream);

impl Events {
    /// The next message as sent; `None` at the end.
    async fn text(&mut self) -> Option<String> {
        let chunk = timeout(SOON, self.0.next()).await.expect("in time")?;
        let chunk = chunk.expect("the body does not fail");
        Some(String::from_utf8(chunk.to_vec()).expect("text"))
    }

    /// The next message's event and data.
    async fn message(&mut self) -> (String, Value) {
        let text = self.text().await.expect("a message");
        let (event, data) = text
            .strip_prefix("event: ")
            .and_then(|text| text.strip_suffix("\n\n"))
            .and_then(|text| text.split_once("\ndata: "))
            .unwrap_or_else(|| panic!("not an event: {text:?}"));
        let data = serde_json::from_str(data).expect("json");
        (event.to_owned(), data)
    }

    async fn assert_keepalive(&mut self) {
        let text = self.text().await;
        assert_eq!(text.as_deref(), Some(": keepalive\n\n"), "a keepalive");
    }

    async fn assert_silent(&mut self) {
        let next = timeout(MOMENT, self.0.next()).await;
        assert!(next.is_err(), "{next:?}");
    }

    async fn assert_open(&mut self) {
        let next = timeout(Duration::from_millis(1), self.0.next()).await;
        assert!(next.is_err(), "{next:?}");
    }

    async fn assert_ended(&mut self) {
        assert_eq!(self.text().await, None, "the stream ends");
    }
}

fn asset(id: Id, capture_month: &str) -> Value {
    let now = jiff::Timestamp::from_millisecond(id.unix_millis()).expect("a time");
    json!({
        "id": id.to_string(),
        "capture_month": capture_month,
        "upload_month": now.to_string()[..7],
    })
}

#[tokio::test]
async fn the_stream_is_not_buffered_compressed_or_cached() {
    let instance = Instance::new().await;
    let mut request = get(&instance.session, "/api/v1/events");
    request.headers_mut().insert(
        header::ACCEPT_ENCODING,
        header::HeaderValue::from_static("gzip"),
    );
    let response = instance.send(request).await;
    assert_eq!(response.status(), StatusCode::OK);
    let headers = response.headers();
    assert_eq!(headers[header::CONTENT_TYPE], "text/event-stream");
    assert_eq!(headers[header::CACHE_CONTROL], "no-cache");
    assert_eq!(headers["x-accel-buffering"], "no");
    assert!(
        !headers.contains_key(header::CONTENT_ENCODING),
        "{headers:?}"
    );

    let anonymous = Request::get("/api/v1/events")
        .body(Body::empty())
        .expect("request");
    assert_eq!(
        instance.send(anonymous).await.status(),
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn an_upload_and_its_result_reach_only_its_owner() {
    let instance = Instance::new().await;
    let other = instance.other_user().await;
    let mut events = instance.open(&instance.session).await;
    let mut second = instance.open(&instance.session).await;
    let mut others = instance.open(&other).await;

    let id = instance.upload(&instance.session, "plain.jpg").await;
    let expected = json!({ "assets": [asset(id, "2024-06")] });
    for stream in [&mut events, &mut second] {
        let created = stream.message().await;
        assert_eq!(created, ("asset.created".to_owned(), expected.clone()));
    }

    let lease = Secret::generate();
    let job = instance.claim(&lease, now_ms()).await;
    complete(&instance, job, &lease).await;
    for stream in [&mut events, &mut second] {
        let updated = stream.message().await;
        assert_eq!(updated, ("asset.updated".to_owned(), expected.clone()));
    }
    others.assert_silent().await;
}

/// Delivers a result through what the worker API does.
async fn complete(instance: &Instance, job: Id, lease: &Secret) {
    let store = instance.state.store();
    let mut keys = Vec::new();
    for kind in [DerivedKind::Thumb, DerivedKind::Preview] {
        keys.push(
            store
                .put_derived(kind, "webp", Bytes::from_static(b"image"))
                .await
                .expect("store"),
        );
    }
    let repository = instance.state.repository();
    let mut writer = repository.result_writer().await.expect("the writer");
    let stored = writer
        .begin_result(job, &lease.hash(), now_ms())
        .await
        .expect("begin")
        .complete(CodecOutcome {
            thumb_key: &keys[0],
            preview_key: &keys[1],
            thumbhash: &[1],
            camera: None,
        })
        .await
        .expect("complete");
    drop(writer);
    events::content_changed(&instance.state, &stored.content_hash).await;
}

#[tokio::test]
async fn a_content_update_reaches_each_of_its_owners_with_their_own_asset() {
    let instance = Instance::new().await;
    let other = instance.other_user().await;
    let mine = instance.upload(&instance.session, "plain.jpg").await;
    let theirs = instance.upload(&other, "plain.jpg").await;
    let mut events = instance.open(&instance.session).await;
    let mut others = instance.open(&other).await;
    let lease = Secret::generate();
    let job = instance.claim(&lease, now_ms()).await;
    complete(&instance, job, &lease).await;
    for (stream, id) in [(&mut events, mine), (&mut others, theirs)] {
        assert_eq!(
            stream.message().await,
            (
                "asset.updated".to_owned(),
                json!({ "assets": [asset(id, "2024-06")] })
            )
        );
    }
}

#[tokio::test]
async fn an_asset_marked_for_purge_gets_no_events() {
    let instance = Instance::new().await;
    let other = instance.other_user().await;
    let mine = instance.upload(&instance.session, "plain.jpg").await;
    let theirs = instance.upload(&other, "plain.jpg").await;
    sqlx::query("UPDATE assets SET purging = 1 WHERE id = ?")
        .bind(mine.as_bytes().as_slice())
        .execute(&mut instance.database().await)
        .await
        .expect("mark it for purge");
    let mut events = instance.open(&instance.session).await;
    let mut others = instance.open(&other).await;
    let lease = Secret::generate();
    let job = instance.claim(&lease, now_ms()).await;
    complete(&instance, job, &lease).await;
    assert_eq!(
        others.message().await.1,
        json!({ "assets": [asset(theirs, "2024-06")] }),
        "the other copy still changes"
    );
    let hub = instance.state.events();
    hub.publish(instance.owner, &Change::Updated(mine));
    hub.publish(instance.owner, &Change::Created(mine));
    events.assert_silent().await;
}

#[tokio::test]
async fn a_lease_that_expires_for_the_last_time_is_an_update() {
    let instance = Instance::new().await;
    let id = instance.upload(&instance.session, "plain.jpg").await;
    let mut now = now_ms();
    for _ in 1..MAX_ATTEMPTS {
        let lease = Secret::generate();
        let job = instance.claim(&lease, now).await;
        instance
            .state
            .repository()
            .fail_job(job, &lease.hash(), "cannot decode", now)
            .await
            .expect("fail");
        now += 60 * 60 * 1000;
    }
    instance.claim(&Secret::generate(), now).await;
    sqlx::query("UPDATE jobs SET lease_expires_at = 1")
        .execute(&mut instance.database().await)
        .await
        .expect("expire the lease");

    let mut events = instance.open(&instance.session).await;
    let passes = tokio::spawn(background::run(instance.state.clone()));
    assert_eq!(
        events.message().await,
        (
            "asset.updated".to_owned(),
            json!({ "assets": [asset(id, "2024-06")] })
        )
    );
    instance.state.stop();
    passes.await.expect("the background loop");
}

#[tokio::test]
async fn changes_are_sent_in_batches() {
    let instance = Instance::new().await;
    let first = instance.upload(&instance.session, "plain.jpg").await;
    let second = instance.upload(&instance.session, "progressive.jpg").await;
    let mut events = instance.open_with(Timing::default()).await;
    let hub = instance.state.events();
    hub.publish(instance.owner, &Change::Created(first));
    assert_eq!(
        events.message().await.1,
        json!({ "assets": [asset(first, "2024-06")] }),
        "right away"
    );
    for change in [
        Change::Created(second),
        Change::Updated(first),
        Change::Updated(second),
    ] {
        hub.publish(instance.owner, &change);
        hub.publish(instance.owner, &change);
    }
    events.assert_silent().await;
    assert_eq!(
        events.message().await,
        (
            "asset.created".to_owned(),
            json!({ "assets": [asset(second, "2024-06")] })
        )
    );
    assert_eq!(
        events.message().await,
        (
            "asset.updated".to_owned(),
            json!({ "assets": [asset(first, "2024-06"), asset(second, "2024-06")] }),
        ),
        "once each"
    );
}

#[tokio::test]
async fn access_is_checked_when_an_event_is_sent() {
    let instance = Instance::new().await;
    let other = instance.other_user().await;
    let theirs = instance.upload(&other, "plain.jpg").await;
    let mut events = instance.open(&instance.session).await;
    let hub = instance.state.events();
    hub.publish(instance.owner, &Change::Updated(theirs));
    hub.publish(instance.owner, &Change::Created(Id::generate()));
    events.assert_silent().await;
    // What it may not see does not hold back what it may.
    let mine = instance.upload(&instance.session, "progressive.jpg").await;
    assert_eq!(
        events.message().await.1,
        json!({ "assets": [asset(mine, "2024-06")] })
    );
}

#[tokio::test]
async fn logging_out_closes_the_sessions_streams_at_once() {
    let instance = Instance::new().await;
    let kept = session(&instance.state, instance.owner).await;
    let mut events = instance.open(&instance.session).await;
    let mut others = instance.open(&kept).await;
    let logout = Request::post("/api/v1/auth/logout")
        .header(header::ORIGIN, ORIGIN)
        .header(header::COOKIE, &instance.session.cookie)
        .body(Body::empty())
        .expect("request");
    assert_eq!(instance.send(logout).await.status(), StatusCode::NO_CONTENT);
    events.assert_ended().await;
    others.assert_silent().await;
}

#[tokio::test]
async fn a_session_revoked_while_its_stream_opens_gets_nothing() {
    let instance = Instance::new().await;
    let response = instance
        .send(get(&instance.session, "/api/v1/events"))
        .await;
    instance
        .state
        .repository()
        .delete_token(instance.owner, instance.session.id)
        .await
        .expect("revoke");
    Events(response.into_body().into_data_stream())
        .assert_ended()
        .await;
}

#[tokio::test]
async fn each_keepalive_checks_the_session_again() {
    for sql in [
        "DELETE FROM tokens",
        "UPDATE tokens SET expires_at = 1",
        "UPDATE users SET state = 'disabled'",
    ] {
        let instance = Instance::new().await;
        let timing = Timing {
            keepalive: Duration::from_millis(50),
            ..Timing::default()
        };
        let mut events = instance.open_with(timing).await;
        events.assert_keepalive().await;
        sqlx::query(sql)
            .execute(&mut instance.database().await)
            .await
            .expect("execute");
        // One may have been checked already.
        let next = events.text().await;
        if next.is_some() {
            events.assert_ended().await;
        }
    }
}

#[tokio::test]
async fn one_stream_too_many_closes_the_users_oldest() {
    let limits = Limits {
        sse_streams_per_user: 2,
        ..Limits::default()
    };
    let instance = Instance::with_limits(limits).await;
    let mut first = instance.open(&instance.session).await;
    let mut second = instance.open(&instance.session).await;
    let mut third = instance.open(&instance.session).await;
    first.assert_ended().await;
    second.assert_silent().await;
    third.assert_silent().await;
}

#[tokio::test]
async fn a_sign_in_that_ends_a_session_closes_its_streams() {
    let instance = Instance::new().await;
    let mut events = instance.open(&instance.session).await;
    let hash = api::accounts::password::Hasher::default()
        .hash("correct horse battery staple")
        .await
        .expect("hash");
    sqlx::query("UPDATE users SET password_hash = ?")
        .bind(hash)
        .execute(&mut instance.database().await)
        .await
        .expect("set the password");
    sqlx::query("UPDATE tokens SET last_used_at = 1")
        .execute(&mut instance.database().await)
        .await
        .expect("make it the least recently used");
    for _ in 0..10 {
        events.assert_open().await;
        let body = json!({
            "user": "owner",
            "password": "correct horse battery staple",
            "kind": "session",
        });
        let login = Request::post("/api/v1/auth/login")
            .header(header::ORIGIN, ORIGIN)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .expect("request");
        assert_eq!(instance.send(login).await.status(), StatusCode::NO_CONTENT);
    }
    events.assert_ended().await;
}

#[tokio::test]
async fn stopping_ends_the_streams_so_the_server_drains() {
    let instance = Instance::new().await;
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("listen");
    let address = listener.local_addr().expect("address");
    let (stop, stopped) = oneshot::channel::<()>();
    let server = tokio::spawn(server::run(listener, instance.state.clone(), async {
        let _ = stopped.await;
    }));
    let mut client = TcpStream::connect(address).await.expect("connect");
    let request = format!(
        "GET /api/v1/events HTTP/1.1\r\nHost: x\r\nCookie: {}\r\n\r\n",
        instance.session.cookie
    );
    client.write_all(request.as_bytes()).await.expect("send");
    let mut received = String::new();
    while !received.contains(": keepalive") {
        let mut buffer = [0; 1024];
        let length = timeout(SOON, client.read(&mut buffer))
            .await
            .expect("in time")
            .expect("read");
        assert_ne!(length, 0, "the stream is open: {received}");
        received.push_str(&String::from_utf8_lossy(&buffer[..length]));
    }
    stop.send(()).expect("the server runs");
    // Well before the drain period ends.
    timeout(Duration::from_secs(2), server)
        .await
        .expect("in time")
        .expect("no panic")
        .expect("a clean stop");
    let mut rest = Vec::new();
    timeout(SOON, client.read_to_end(&mut rest))
        .await
        .expect("in time")
        .expect("closed");
    assert!(rest.ends_with(b"0\r\n\r\n"), "the stream ended: {rest:?}");
}

/// Sends a bulk action on one asset.
async fn bulk(instance: &Instance, action: &str, id: Id) {
    let request = Request::post("/api/v1/assets/bulk")
        .header(header::ORIGIN, ORIGIN)
        .header(header::COOKIE, &instance.session.cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            json!({ "ids": [id.to_string()], "action": action }).to_string(),
        ))
        .expect("request");
    let response = instance.send(request).await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT, "{action}");
}

/// The asset's detail in an event, with the UTC month it entered the trash.
async fn in_trash(instance: &Instance, id: Id) -> Value {
    let trashed_at: i64 = sqlx::query_scalar("SELECT trashed_at FROM assets WHERE id = ?")
        .bind(id.as_bytes().as_slice())
        .fetch_one(&mut instance.database().await)
        .await
        .expect("in the trash");
    let time = jiff::Timestamp::from_millisecond(trashed_at).expect("a time");
    let mut asset = asset(id, "2024-06");
    asset["trashed_month"] = json!(time.to_string()[..7]);
    json!({ "assets": [asset] })
}

#[tokio::test]
async fn bulk_actions_update_flags_and_remove_on_trash() {
    let instance = Instance::new().await;
    let id = instance.upload(&instance.session, "plain.jpg").await;
    let mut events = instance.open_with(SHORT_BATCH).await;
    let plain = json!({ "assets": [asset(id, "2024-06")] });
    for action in ["favorite", "archive"] {
        bulk(&instance, action, id).await;
        assert_eq!(
            events.message().await,
            ("asset.updated".to_owned(), plain.clone()),
            "{action}"
        );
    }
    bulk(&instance, "trash", id).await;
    let trashed = in_trash(&instance, id).await;
    assert_eq!(
        events.message().await,
        ("asset.removed".to_owned(), trashed.clone())
    );
    bulk(&instance, "restore", id).await;
    assert_eq!(
        events.message().await,
        ("asset.updated".to_owned(), trashed),
        "with the month it left"
    );
    bulk(&instance, "favorite", id).await;
    events.assert_silent().await;
}

#[tokio::test]
async fn a_result_for_a_trashed_asset_names_its_trash_month() {
    let instance = Instance::new().await;
    let id = instance.upload(&instance.session, "plain.jpg").await;
    bulk(&instance, "trash", id).await;
    let mut events = instance.open(&instance.session).await;
    let lease = Secret::generate();
    let job = instance.claim(&lease, now_ms()).await;
    complete(&instance, job, &lease).await;
    assert_eq!(
        events.message().await,
        ("asset.updated".to_owned(), in_trash(&instance, id).await)
    );
}

#[tokio::test]
async fn a_restore_names_the_month_it_left() {
    let instance = Instance::new().await;
    let id = instance.upload(&instance.session, "plain.jpg").await;
    // Trashed in 2024-01.
    sqlx::query("UPDATE assets SET trashed_at = 1704067200000 WHERE id = ?")
        .bind(id.as_bytes().as_slice())
        .execute(&mut instance.database().await)
        .await
        .expect("trash it");
    let mut events = instance.open(&instance.session).await;
    bulk(&instance, "restore", id).await;
    let mut expected = asset(id, "2024-06");
    expected["trashed_month"] = json!("2024-01");
    assert_eq!(
        events.message().await,
        ("asset.updated".to_owned(), json!({ "assets": [expected] }))
    );
}

#[tokio::test]
async fn a_batch_names_each_trash_month_and_the_last_state() {
    let instance = Instance::new().await;
    let id = instance.upload(&instance.session, "plain.jpg").await;
    let mut events = instance.open_with(Timing::default()).await;
    let hub = instance.state.events();
    let january = 1_704_067_200_000;
    let march = 1_709_251_200_000;
    // Sent at once, so the next ones wait for a batch.
    hub.publish(instance.owner, &Change::Updated(id));
    events.message().await;

    // Trashed and restored: it is back, so it is not removed.
    hub.publish(
        instance.owner,
        &Change::Trashed {
            id,
            trashed_at: january,
        },
    );
    hub.publish(
        instance.owner,
        &Change::Restored {
            id,
            trashed_at: january,
        },
    );
    let mut in_january = asset(id, "2024-06");
    in_january["trashed_month"] = json!("2024-01");
    assert_eq!(
        events.message().await,
        (
            "asset.updated".to_owned(),
            json!({ "assets": [in_january.clone()] })
        )
    );

    // Restored, then trashed again in another month: both months refetched,
    // though the asset is in the second one now.
    hub.publish(
        instance.owner,
        &Change::Restored {
            id,
            trashed_at: january,
        },
    );
    hub.publish(
        instance.owner,
        &Change::Trashed {
            id,
            trashed_at: march,
        },
    );
    let mut in_march = asset(id, "2024-06");
    in_march["trashed_month"] = json!("2024-03");
    assert_eq!(
        events.message().await,
        (
            "asset.updated".to_owned(),
            json!({ "assets": [in_january] })
        )
    );
    assert_eq!(
        events.message().await,
        ("asset.removed".to_owned(), json!({ "assets": [in_march] }))
    );
}

#[tokio::test]
async fn a_purge_removes_with_the_months_the_asset_had() {
    let instance = Instance::new().await;
    let id = instance.upload(&instance.session, "plain.jpg").await;
    let other = instance.upload(&instance.session, "progressive.jpg").await;
    bulk(&instance, "trash", id).await;
    bulk(&instance, "trash", other).await;
    let expected = in_trash(&instance, id).await;
    let other_expected = in_trash(&instance, other).await;
    let mut events = instance.open_with(SHORT_BATCH).await;

    bulk(&instance, "purge", id).await;
    assert_eq!(
        events.message().await,
        ("asset.removed".to_owned(), expected)
    );
    let request = Request::post("/api/v1/trash/empty")
        .header(header::ORIGIN, ORIGIN)
        .header(header::COOKIE, &instance.session.cookie)
        .body(Body::empty())
        .expect("request");
    assert_eq!(instance.send(request).await.status(), StatusCode::ACCEPTED);
    assert_eq!(
        events.message().await,
        ("asset.removed".to_owned(), other_expected)
    );
    // The batches that delete them send nothing more.
    background::purge(instance.state.clone()).await;
    events.assert_silent().await;
}

#[tokio::test]
async fn the_daily_purge_removes_from_each_owner_with_the_months() {
    let instance = Instance::new().await;
    let other = instance.other_user().await;
    let id = instance.upload(&instance.session, "plain.jpg").await;
    let theirs = instance.upload(&other, "plain.jpg").await;
    // 2024-01-01, long past the retention.
    sqlx::query("UPDATE assets SET trashed_at = 1704067200000")
        .execute(&mut instance.database().await)
        .await
        .expect("trash them");
    let mut events = instance.open_with(SHORT_BATCH).await;
    let mut others = instance.open(&other).await;

    background::daily(instance.state.clone()).await;
    let removed = |id: Id| {
        let mut asset = asset(id, "2024-06");
        asset["trashed_month"] = json!("2024-01");
        ("asset.removed".to_owned(), json!({ "assets": [asset] }))
    };
    assert_eq!(events.message().await, removed(id));
    assert_eq!(others.message().await, removed(theirs));
    // Already marked, they are not marked or announced again.
    background::daily(instance.state.clone()).await;
    events.assert_silent().await;
    others.assert_silent().await;
}

#[tokio::test]
async fn a_purge_reaches_only_its_owner() {
    let instance = Instance::new().await;
    let other = instance.other_user().await;
    let id = instance.upload(&instance.session, "plain.jpg").await;
    bulk(&instance, "trash", id).await;
    let mut others = instance.open(&other).await;
    bulk(&instance, "purge", id).await;
    others.assert_silent().await;
}

#[tokio::test]
async fn a_batch_names_a_purged_asset_once_with_every_trash_month() {
    let instance = Instance::new().await;
    let id = instance.upload(&instance.session, "plain.jpg").await;
    let other = instance.upload(&instance.session, "progressive.jpg").await;
    let mut events = instance.open_with(Timing::default()).await;
    let hub = instance.state.events();
    let january = 1_704_067_200_000;
    // Sent at once, so the next ones wait for a batch.
    hub.publish(instance.owner, &Change::Updated(id));
    events.message().await;

    let mut march = asset(id, "2024-06");
    march["trashed_month"] = json!("2024-03");
    let mut other_march = asset(other, "2024-06");
    other_march["trashed_month"] = json!("2024-03");
    let purged = |id: Id| {
        Change::Purged(PurgedAsset {
            id,
            months: AssetMonths {
                capture_month: "2024-06".to_owned(),
                upload_month: asset(id, "2024-06")["upload_month"]
                    .as_str()
                    .expect("upload month")
                    .to_owned(),
                trashed_month: Some("2024-03".to_owned()),
            },
        })
    };
    // Trashed then purged: removed once. Restored from January, trashed again
    // and purged: January is refetched too.
    hub.publish(
        instance.owner,
        &Change::Trashed {
            id: other,
            trashed_at: 1_709_251_200_000,
        },
    );
    hub.publish(instance.owner, &purged(other));
    hub.publish(
        instance.owner,
        &Change::Restored {
            id,
            trashed_at: january,
        },
    );
    hub.publish(
        instance.owner,
        &Change::Trashed {
            id,
            trashed_at: 1_709_251_200_000,
        },
    );
    hub.publish(instance.owner, &purged(id));
    let mut in_january = asset(id, "2024-06");
    in_january["trashed_month"] = json!("2024-01");
    assert_eq!(
        events.message().await,
        (
            "asset.updated".to_owned(),
            json!({ "assets": [in_january] })
        )
    );
    let mut removed = vec![(id, march), (other, other_march)];
    removed.sort_by_key(|(id, _)| *id);
    let removed: Vec<Value> = removed.into_iter().map(|(_, asset)| asset).collect();
    assert_eq!(
        events.message().await,
        ("asset.removed".to_owned(), json!({ "assets": removed }))
    );
}

/// Sends an album request as the owner.
async fn album_request(
    instance: &Instance,
    method: &str,
    path: &str,
    body: Option<Value>,
) -> Response<Body> {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header(header::ORIGIN, ORIGIN)
        .header(header::COOKIE, &instance.session.cookie);
    if body.is_some() {
        request = request.header(header::CONTENT_TYPE, "application/json");
    }
    let request = request
        .body(body.map_or_else(Body::empty, |body| Body::from(body.to_string())))
        .expect("request");
    instance.send(request).await
}

#[tokio::test]
async fn creating_renaming_and_deleting_an_album_reach_only_its_owner() {
    let instance = Instance::new().await;
    let other = instance.other_user().await;
    let mut events = instance.open_with(SHORT_BATCH).await;
    let mut others = instance.open(&other).await;

    let response = album_request(
        &instance,
        "POST",
        "/api/v1/albums",
        Some(json!({ "name": "trip" })),
    )
    .await;
    assert_eq!(response.status(), StatusCode::CREATED);
    let body = http_body_util::BodyExt::collect(response.into_body())
        .await
        .expect("body")
        .to_bytes();
    let body: Value = serde_json::from_slice(&body).expect("json");
    let id = body["id"].as_str().expect("id").to_owned();
    let changed = (
        "album.changed".to_owned(),
        json!({ "albums": [{ "id": id }] }),
    );
    assert_eq!(events.message().await, changed, "created");

    let path = format!("/api/v1/albums/{id}");
    let response = album_request(&instance, "PATCH", &path, Some(json!({ "name": "trip" }))).await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    events.assert_silent().await;
    let response = album_request(
        &instance,
        "POST",
        "/api/v1/albums",
        Some(json!({ "name": "TRIP" })),
    )
    .await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    events.assert_silent().await;
    let response = album_request(&instance, "PATCH", &path, Some(json!({ "name": "Trip" }))).await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert_eq!(events.message().await, changed, "renamed");
    let response = album_request(&instance, "DELETE", &path, None).await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert_eq!(events.message().await, changed, "deleted");
    let response = album_request(&instance, "DELETE", &path, None).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    events.assert_silent().await;
    others.assert_silent().await;
}

#[tokio::test]
async fn album_changes_are_sent_in_one_message() {
    let instance = Instance::new().await;
    let mut events = instance.open(&instance.session).await;
    let (first, second) = (Id::generate(), Id::generate());
    for id in [second, first, second] {
        instance
            .state
            .events()
            .publish(instance.owner, &Change::Album(id));
    }
    let mut ids = [first.to_string(), second.to_string()];
    ids.sort();
    assert_eq!(
        events.message().await,
        (
            "album.changed".to_owned(),
            json!({ "albums": [{ "id": ids[0] }, { "id": ids[1] }] })
        )
    );
}

#[tokio::test]
async fn adding_and_removing_assets_tell_the_owner_only_when_the_album_changes() {
    let instance = Instance::new().await;
    let asset = instance.upload(&instance.session, "plain.jpg").await;
    let response = album_request(
        &instance,
        "POST",
        "/api/v1/albums",
        Some(json!({ "name": "trip" })),
    )
    .await;
    let body = http_body_util::BodyExt::collect(response.into_body())
        .await
        .expect("body")
        .to_bytes();
    let body: Value = serde_json::from_slice(&body).expect("json");
    let album = body["id"].as_str().expect("id").to_owned();
    let mut events = instance.open_with(SHORT_BATCH).await;
    let other = instance.other_user().await;
    let mut others = instance.open(&other).await;
    let changed = (
        "album.changed".to_owned(),
        json!({ "albums": [{ "id": album }] }),
    );
    let refused =
        json!({ "ids": [Id::generate().to_string()], "action": "album_add", "album": album });
    let response = album_request(&instance, "POST", "/api/v1/assets/bulk", Some(refused)).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    events.assert_silent().await;
    let bulk = |action: &'static str| json!({ "ids": [asset.to_string()], "action": action, "album": album });
    for (action, sends) in [
        ("album_add", true),
        ("album_add", false),
        ("album_remove", true),
        ("album_remove", false),
    ] {
        let response =
            album_request(&instance, "POST", "/api/v1/assets/bulk", Some(bulk(action))).await;
        assert_eq!(response.status(), StatusCode::NO_CONTENT, "{action}");
        if sends {
            assert_eq!(events.message().await, changed, "{action}");
        } else {
            events.assert_silent().await;
        }
    }
    others.assert_silent().await;
}
