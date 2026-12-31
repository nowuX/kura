//! The owner's administration through the real router: who may use it, the
//! list of users, creating, disabling, enabling and deleting one, resetting a
//! password, unlocking sign-in, and each user's library kept apart.

use std::{
    fs::File,
    future::poll_fn,
    net::Ipv4Addr,
    path::{Path, PathBuf},
    pin::pin,
    task::Poll,
    time::{Duration, Instant},
};

use api::{
    accounts::{auth::now_ms, token::Secret},
    app::{AppState, Settings, router},
    background, ingest,
    openapi::ApiDoc,
    repository::{AdminError, NewSession, NewUser, Repository, Requester, Revoke},
};
use axum::body::Body;
use bytes::Bytes;
use common::{
    config::{DEFAULT_TRASH_RETENTION_DAYS, Limits, PublicUrl, UploadLimits},
    id::Id,
    storage::{DerivedKind, Store},
};
use futures_util::{StreamExt, future, stream};
use http::{Method, Request, Response, StatusCode, header};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::{Connection, SqliteConnection, sqlite::SqliteConnectOptions};
use tokio::sync::OnceCell;
use tower::ServiceExt;
use utoipa::OpenApi;

const ORIGIN: &str = "https://photos.example.com";
const USERS: &str = "/api/v1/admin/users";
const PASSWORD: &str = "correct horse battery staple";
const ANAS: &str = "ana's own long password";
const WRONG: &str = "wrong password, long enough";
const HOUR_MS: i64 = 60 * 60 * 1000;

async fn owner_password_hash(state: &AppState) -> String {
    static HASH: OnceCell<String> = OnceCell::const_new();
    HASH.get_or_init(|| async { state.hasher().hash(PASSWORD).await.expect("hash") })
        .await
        .clone()
}

struct Instance {
    state: AppState,
    router: axum::Router,
    data: PathBuf,
    owner: Id,
    /// The owner's stored hash of [`PASSWORD`].
    hash: String,
    /// The owner's session, not a sign-in of theirs.
    cookie: String,
}

async fn template_db() -> &'static PathBuf {
    static DB: OnceCell<PathBuf> = OnceCell::const_new();
    DB.get_or_init(|| async {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("admin-template-{}", Id::generate()));
        let repository = Repository::open(&dir).await.expect("open template db");
        repository.checkpoint().await.expect("checkpoint template");
        repository.close().await;
        dir.join("db/kura.sqlite")
    })
    .await
}

impl Instance {
    async fn new() -> Self {
        Self::with(UploadLimits::default()).await
    }

    async fn with(upload_limits: UploadLimits) -> Self {
        let data = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("admin-{}", Id::generate()));
        let db_dir = data.join("db");
        std::fs::create_dir_all(&db_dir).expect("create db dir");
        std::fs::copy(template_db().await, db_dir.join("kura.sqlite")).expect("copy template db");
        let repository = Repository::open(&data).await.expect("open the database");
        let state = app(repository, &data, upload_limits);
        let router = router(state.clone());
        let hash = owner_password_hash(&state).await;
        let owner = Id::generate();
        state
            .repository()
            .create_owner(NewUser {
                id: owner,
                name: "Olga",
                name_key: "olga",
                password_hash: &hash,
                now: now_ms(),
            })
            .await
            .expect("create the owner");
        let mut instance = Self {
            state,
            router,
            data,
            owner,
            hash,
            cookie: String::new(),
        };
        instance.cookie = instance.session_of(owner, 0).await.1;
        instance
    }

    /// Starts `api` again on the same data, once the previous one ended.
    async fn restart(&mut self) {
        self.state.repository().close().await;
        let repository = Repository::open(&self.data).await.expect("open again");
        ingest::empty_staging(self.state.store())
            .await
            .expect("empty staging, as api does when it starts");
        self.state = app(repository, &self.data, UploadLimits::default());
        self.router = router(self.state.clone());
    }

    /// A session of `user_id` last used `age_ms` ago: its id and cookie.
    async fn session_of(&self, user_id: Id, age_ms: i64) -> (Id, String) {
        let secret = Secret::generate();
        let id = Id::generate();
        let now = now_ms() - age_ms;
        self.state
            .repository()
            .create_session(NewSession {
                id,
                user_id,
                secret_hash: &secret.hash(),
                name: "Firefox on Linux",
                now,
                expires_at: now + 24 * HOUR_MS,
                keep: 10,
                password_hash: None,
            })
            .await
            .expect("create a session");
        (id, format!("__Host-kura_session={}", secret.expose()))
    }

    /// Stores `assets` photos of `user`, `0.jpg` on, each with its number as
    /// its bytes, and the album "Trip" with them all.
    async fn insert_library(&self, user: Id, assets: usize) {
        let mut database = self.database().await;
        let folder = format!("library/{user}/2024/2024-06-15");
        std::fs::create_dir_all(self.data.join(&folder)).expect("create it");
        for number in 0..assets {
            let file = self.data.join(format!("{folder}/{number}.jpg"));
            std::fs::write(file, number.to_string()).expect("write it");
        }
        let last = i64::try_from(assets).expect("small") - 1;
        sqlx::query(
            "INSERT INTO contents (hash, format)
             WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM n WHERE i < ?)
             SELECT CAST(printf('%032d', i) AS BLOB), 'jpeg' FROM n",
        )
        .bind(last)
        .execute(&mut database)
        .await
        .expect("insert the contents");
        sqlx::query(
            "INSERT INTO assets (id, user_id, content_hash, key, file_name, search_text, size,
                                 width, height, uploaded_at, captured_at, captured_at_file)
             WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM n WHERE i < ?)
             SELECT randomblob(16), ?, CAST(printf('%032d', i) AS BLOB), ? || '/' || i || '.jpg',
                    i || '.jpg', '', 1, 1, 1, 0, '2024-06-15T00:00:00.000',
                    '2024-06-15T00:00:00.000'
             FROM n",
        )
        .bind(last)
        .bind(user.as_bytes().as_slice())
        .bind(&folder)
        .execute(&mut database)
        .await
        .expect("insert the assets");
        let album = Id::generate();
        sqlx::query(
            "INSERT INTO albums (id, user_id, name, name_key, created_at, changed_at)
             VALUES (?, ?, 'Trip', 'trip', 0, 0)",
        )
        .bind(album.as_bytes().as_slice())
        .bind(user.as_bytes().as_slice())
        .execute(&mut database)
        .await
        .expect("insert the album");
        sqlx::query(
            "INSERT INTO album_entries (album_id, asset_id, added_at)
             SELECT ?, id, 0 FROM assets WHERE user_id = ?",
        )
        .bind(album.as_bytes().as_slice())
        .bind(user.as_bytes().as_slice())
        .execute(&mut database)
        .await
        .expect("fill the album");
    }

    /// Stores a user who cannot sign in, in that state.
    async fn insert_user(&self, name: &str, state: &str) -> Id {
        let id = Id::generate();
        sqlx::query(
            "INSERT INTO users (id, name, name_key, password_hash, state, created_at)
             VALUES (?, ?, ?, 'x', ?, 0)",
        )
        .bind(id.as_bytes().as_slice())
        .bind(name)
        .bind(name.to_lowercase())
        .bind(state)
        .execute(&mut self.database().await)
        .await
        .expect("insert a user");
        id
    }

    async fn database(&self) -> SqliteConnection {
        let options = SqliteConnectOptions::new().filename(self.data.join("db/kura.sqlite"));
        SqliteConnection::connect_with(&options)
            .await
            .expect("connect")
    }

    async fn user_count(&self) -> i64 {
        self.count("users").await
    }

    async fn send(&self, request: Request<Body>) -> (Response<Body>, Bytes) {
        let response = self
            .router
            .clone()
            .oneshot(request)
            .await
            .expect("the router never fails");
        let (parts, body) = response.into_parts();
        let bytes = body.collect().await.expect("body").to_bytes();
        (Response::from_parts(parts, Body::empty()), bytes)
    }

    async fn get(&self, cookie: &str, path: &str) -> (StatusCode, Value) {
        let request = Request::get(path)
            .header(header::COOKIE, cookie)
            .body(Body::empty())
            .expect("request");
        let (response, bytes) = self.send(request).await;
        (response.status(), json_of(&bytes))
    }

    async fn post(&self, cookie: &str, path: &str, body: &Value) -> (StatusCode, Value) {
        self.post_from("203.0.113.1", cookie, path, body).await
    }

    async fn post_from(
        &self,
        client: &str,
        cookie: &str,
        path: &str,
        body: &Value,
    ) -> (StatusCode, Value) {
        let (response, bytes) = self.send(post(client, cookie, path, body)).await;
        (response.status(), json_of(&bytes))
    }

    async fn users(&self) -> Vec<Value> {
        let (status, body) = self.get(&self.cookie, USERS).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body["items"].as_array().expect("items").clone()
    }

    /// The user of that name, as in the list.
    async fn user(&self, name: &str) -> Value {
        self.users()
            .await
            .into_iter()
            .find(|user| user["name"] == name)
            .expect("the user is listed")
    }

    /// Creates "Ana" and signs her in: her cookie.
    async fn ana(&self) -> String {
        let (status, body) = self
            .post(&self.cookie, USERS, &new_user("Ana", ANAS, PASSWORD))
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        self.sign_in("ana", ANAS).await
    }

    /// Signs in for a session: its cookie.
    async fn sign_in(&self, user: &str, password: &str) -> String {
        let body = json!({ "user": user, "password": password, "kind": "session" });
        let request = post("203.0.113.1", "", "/api/v1/auth/login", &body);
        let (response, _) = self.send(request).await;
        assert!(response.status().is_success(), "{user} signs in");
        let cookie = response.headers()[header::SET_COOKIE]
            .to_str()
            .expect("text");
        cookie.split(';').next().expect("a pair").to_owned()
    }

    /// Tries a session sign-in as Ana from `client`.
    async fn try_ana(&self, client: &str, password: &str) -> (StatusCode, Value) {
        let body = json!({ "user": "ana", "password": password, "kind": "session" });
        self.post_from(client, "", "/api/v1/auth/login", &body)
            .await
    }

    /// Signs Ana in for an API key: its `Authorization` header.
    async fn anas_key(&self) -> String {
        let body = json!({ "user": "ana", "password": ANAS, "kind": "api_key", "name": "nas" });
        let (status, body) = self.post("", "/api/v1/auth/login", &body).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        format!("Bearer {}", body["secret"].as_str().expect("a secret"))
    }

    /// Whether a session's cookie or a key's `Authorization` works.
    async fn is_valid(&self, credential: &str) -> bool {
        let request = authenticated("/api/v1/me", credential);
        self.send(request).await.0.status() == StatusCode::OK
    }

    /// Opens an event stream, past its first keepalive.
    async fn open_stream(&self, credential: &str) -> Body {
        let response = router(self.state.clone())
            .oneshot(authenticated("/api/v1/events", credential))
            .await
            .expect("the router never fails");
        assert_eq!(response.status(), StatusCode::OK, "the stream opens");
        let mut stream = response.into_body();
        stream.frame().await.expect("a keepalive").expect("a frame");
        stream
    }

    /// Locks a name's sign-in from `client`, as if each wait had passed.
    fn lock_sign_in(&self, name: &str, client: &str) {
        let now = Instant::now();
        for ago in [120, 60, 0] {
            let at = now
                .checked_sub(Duration::from_secs(ago))
                .expect("the machine started before");
            self.state
                .failed_sign_ins()
                .begin(name, client.parse().expect("an address"), at)
                .expect("the wait is over")
                .failed(at);
        }
    }

    /// An action of the owner on a user, `path` after their id.
    async fn act(&self, method: Method, id: &str, path: &str, body: &Value) -> (StatusCode, Value) {
        self.act_from("203.0.113.1", method, id, path, body).await
    }

    async fn act_from(
        &self,
        client: &str,
        method: Method,
        id: &str,
        path: &str,
        body: &Value,
    ) -> (StatusCode, Value) {
        let mut request = post(client, &self.cookie, &format!("{USERS}/{id}{path}"), body);
        *request.method_mut() = method;
        let (response, bytes) = self.send(request).await;
        (response.status(), json_of(&bytes))
    }

    /// Disables or enables a user, with the owner's password.
    async fn set_disabled(&self, id: &str, disabled: &Value) {
        let body = json!({ "disabled": disabled, "current_password": PASSWORD });
        let (status, body) = self.act(Method::PATCH, id, "", &body).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    }

    /// Asks for a user's deletion, which goes on in the background.
    async fn delete(&self, id: &str) {
        let body = json!({ "current_password": PASSWORD });
        let (status, answer) = self.act(Method::POST, id, "/delete", &body).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{answer}");
        assert_eq!(answer, json!({}), "no backup");
    }

    /// Asks for a user's deletion with a backup: the backup's folder.
    async fn delete_with_backup(&self, id: &str) -> PathBuf {
        let body = json!({ "current_password": PASSWORD });
        let (status, answer) = self.act(Method::POST, id, "/delete?backup", &body).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{answer}");
        answer["backup_path"].as_str().expect("a path").into()
    }

    /// Gives a library albums, flags, a trash and something being purged: `first`
    /// is a favorite archived, `second` is trashed and `purged` is marked.
    async fn organize(&self, session: &str, first: &str, second: &str, purged: &str) {
        for (name, ids) in [("Trip", vec![first, second, purged]), ("empty", vec![])] {
            let body = json!({ "name": name });
            let (_, album) = self.post(session, "/api/v1/albums", &body).await;
            let body = json!({ "ids": ids, "action": "album_add", "album": album["id"] });
            let (status, body) = self.post(session, "/api/v1/assets/bulk", &body).await;
            assert!(status.is_success(), "{body}");
        }
        for (id, action) in [
            (first, "favorite"),
            (first, "archive"),
            (second, "trash"),
            (purged, "trash"),
            (purged, "purge"),
        ] {
            let body = json!({ "ids": [id], "action": action });
            let (status, _) = self.post(session, "/api/v1/assets/bulk", &body).await;
            assert_eq!(status, StatusCode::NO_CONTENT, "{action}");
        }
        let mut database = self.database().await;
        sqlx::query(
            "UPDATE assets SET captured_at = '2020-02-03T04:05:06.007', capture_offset = -12600,
                               captured_at_file = '2024-06-15T14:30:00.000', capture_offset_file = NULL
             WHERE favorite = 1",
        )
        .execute(&mut database)
        .await
        .expect("another date than the file's");
        sqlx::query("UPDATE assets SET trashed_at = 1718447405250 WHERE trashed_at IS NOT NULL")
            .execute(&mut database)
            .await
            .expect("a known time");
    }

    /// Runs a purge pass, which must end by itself; the limit only catches one
    /// that hangs, however busy the machine.
    async fn purge(&self) {
        tokio::time::timeout(
            Duration::from_secs(60),
            background::purge(self.state.clone()),
        )
        .await
        .expect("the pass ends");
    }

    /// Ends `api` as `end` says as soon as `reached` holds during a purge pass.
    async fn end_purge_when(&self, end: End, reached: impl Fn() -> bool) {
        let mut pass = pin!(background::purge(self.state.clone()));
        // Asked again each time the pass goes on.
        let reached = poll_fn(|_| {
            if reached() {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        });
        let ending = async {
            tokio::select! {
                biased;
                () = reached => {}
                () = &mut pass => panic!("the pass ended first"),
            }
            if end == End::Stopped {
                self.state.stop();
                pass.await;
            }
        };
        tokio::time::timeout(Duration::from_secs(60), ending)
            .await
            .expect("the pass gets there");
    }

    /// Waits until the background loop has left only the owner.
    async fn until_only_the_owner(&self) {
        tokio::time::timeout(Duration::from_secs(30), async {
            while self.user_count().await > 1 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("deleted without waiting for another retry");
    }

    async fn count(&self, table: &str) -> i64 {
        let query = format!("SELECT COUNT(*) FROM {table}");
        sqlx::query_scalar(sqlx::AssertSqlSafe(query))
            .fetch_one(&mut self.database().await)
            .await
            .expect("count")
    }

    /// The files under a prefix of the data folder.
    async fn files(&self, prefix: &str) -> Vec<String> {
        self.state
            .store()
            .list(prefix)
            .map(|key| key.expect("list").to_string())
            .collect()
            .await
    }

    async fn id_of(&self, name: &str) -> String {
        let user = self.user(name).await;
        user["id"].as_str().expect("id").to_owned()
    }

    /// Uploads a photo and returns its asset's id.
    async fn upload(&self, cookie: &str, name: &str, photo: &[u8]) -> String {
        let request = Request::post(format!("/api/v1/assets?filename={name}&mtime=0"))
            .header(header::ORIGIN, ORIGIN)
            .header(header::COOKIE, cookie)
            .header(header::CONTENT_LENGTH, photo.len())
            .body(Body::from(photo.to_vec()))
            .expect("request");
        let (response, bytes) = self.send(request).await;
        let body = json_of(&bytes);
        assert_eq!(response.status(), StatusCode::CREATED, "{body}");
        body["id"].as_str().expect("an id").to_owned()
    }

    /// The ids in every month of the timeline or, with `query`, of a view.
    async fn assets(&self, cookie: &str, query: &str) -> Vec<String> {
        let (_, months) = self
            .get(cookie, &format!("/api/v1/timeline/buckets{query}"))
            .await;
        let mut ids = Vec::new();
        for month in months["items"].as_array().expect("months") {
            let month = month["month"].as_str().expect("month");
            let (_, page) = self
                .get(cookie, &format!("/api/v1/timeline/buckets/{month}{query}"))
                .await;
            for item in page["items"].as_array().expect("assets") {
                ids.push(item["id"].as_str().expect("id").to_owned());
            }
        }
        ids
    }
}

/// How `api` ends in the middle of a pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum End {
    /// On `SIGTERM`: the pass sees it and leaves the rest.
    Stopped,
    /// Killed: nothing after that point runs.
    Killed,
}

/// `api` over that data folder.
fn app(repository: Repository, data: &Path, upload_limits: UploadLimits) -> AppState {
    let settings = Settings {
        public_url: PublicUrl::parse(ORIGIN).expect("public_url"),
        lan_url: None,
        // The router's peer without a connection, so tests can pick the
        // client's address with `X-Forwarded-For`.
        trusted_proxies: vec![Ipv4Addr::UNSPECIFIED.into()],
        upload_limits,
        limits: Limits::default(),
        trash_retention_days: DEFAULT_TRASH_RETENTION_DAYS,
        web_dir: "no SPA build".into(),
    };
    AppState::new(repository, Store::new(data.to_owned()), settings, None)
}

fn post(client: &str, cookie: &str, path: &str, body: &Value) -> Request<Body> {
    let mut request = Request::post(path)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ORIGIN, ORIGIN)
        .header("x-forwarded-for", client);
    if !cookie.is_empty() {
        request = request.header(header::COOKIE, cookie);
    }
    request.body(Body::from(body.to_string())).expect("request")
}

/// A `GET` with a session's cookie or a key's `Authorization`.
fn authenticated(path: &str, credential: &str) -> Request<Body> {
    let name = if credential.starts_with("Bearer ") {
        header::AUTHORIZATION
    } else {
        header::COOKIE
    };
    Request::get(path)
        .header(name, credential)
        .body(Body::empty())
        .expect("request")
}

/// Whether the event stream ends soon.
async fn ends(stream: &mut Body) -> bool {
    let next = tokio::time::timeout(Duration::from_millis(500), stream.frame()).await;
    matches!(next, Ok(None))
}

/// Every action on a user: its method, its path after their id, and a valid
/// body with that password of the owner.
fn actions(current_password: &str) -> [(Method, &'static str, Value); 5] {
    [
        (Method::PATCH, "", json!({ "disabled": true })),
        (
            Method::PATCH,
            "",
            json!({ "disabled": false, "current_password": current_password }),
        ),
        (
            Method::POST,
            "/password",
            reset(ANAS, &json!(true), current_password),
        ),
        (
            Method::POST,
            "/unlock",
            json!({ "current_password": current_password }),
        ),
        (
            Method::POST,
            "/delete",
            json!({ "current_password": current_password }),
        ),
    ]
}

fn reset(password: &str, revoke_keys: &Value, current_password: &str) -> Value {
    json!({
        "password": password,
        "revoke_keys": revoke_keys,
        "current_password": current_password,
    })
}

fn json_of(bytes: &[u8]) -> Value {
    serde_json::from_slice(bytes).unwrap_or(Value::Null)
}

fn new_user(name: &str, password: &str, current_password: &str) -> Value {
    json!({ "name": name, "password": password, "current_password": current_password })
}

/// The code and the field of an error.
fn error(body: &Value) -> (&str, Option<&str>) {
    let error = &body["errors"][0];
    (
        error["code"].as_str().unwrap_or_default(),
        error["field"].as_str(),
    )
}

fn fixture(name: &str) -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../common/tests/fixtures")
        .join(name);
    std::fs::read(path).expect("read the fixture")
}

#[tokio::test]
async fn only_the_owner_passes_whatever_the_request() {
    let instance = Instance::new().await;
    let other = instance.insert_user("other", "active").await;
    let (_, cookie) = instance.session_of(other, 0).await;

    let (status, body) = instance.get(&cookie, USERS).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(error(&body), ("user.owner_only", None));
    // Answered before the body is looked at, and its password never checked.
    for body in [json!("not an object"), new_user("", "short", WRONG)] {
        for _ in 0..2 {
            let (status, answer) = instance.post(&cookie, USERS, &body).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
            assert_eq!(error(&answer), ("user.owner_only", None), "{body}");
        }
    }
    assert_eq!(instance.user_count().await, 2, "nobody was created");
}

#[tokio::test]
async fn every_admin_route_is_the_owners_alone() {
    let instance = Instance::new().await;
    let other = instance.insert_user("other", "active").await;
    let (_, cookie) = instance.session_of(other, 0).await;
    let mut checked = 0;
    for (path, item) in &ApiDoc::openapi().paths.paths {
        if !path.starts_with("/api/v1/admin/") {
            continue;
        }
        for (method, present) in [
            (Method::GET, item.get.is_some()),
            (Method::POST, item.post.is_some()),
            (Method::PATCH, item.patch.is_some()),
            (Method::DELETE, item.delete.is_some()),
        ] {
            if !present {
                continue;
            }
            let mut request = post("203.0.113.1", &cookie, path, &Value::Null);
            *request.method_mut() = method.clone();
            let (response, bytes) = instance.send(request).await;
            assert_eq!(response.status(), StatusCode::FORBIDDEN, "{method} {path}");
            let body = json_of(&bytes);
            assert_eq!(error(&body).0, "user.owner_only", "{method} {path}");
            checked += 1;
        }
    }
    assert!(checked >= 9, "the admin routes were found: {checked}");
}

#[tokio::test]
async fn the_list_has_the_owner_first_then_the_others_by_name() {
    let instance = Instance::new().await;
    let started = now_ms();
    instance.insert_user("zoe", "disabled").await;
    instance.insert_user("Bea", "deleting").await;
    let ana = instance.insert_user("ana", "active").await;

    let users = instance.users().await;
    let summary: Vec<(&str, bool, &str)> = users
        .iter()
        .map(|user| {
            (
                user["name"].as_str().expect("name"),
                user["is_owner"].as_bool().expect("is_owner"),
                user["state"].as_str().expect("state"),
            )
        })
        .collect();
    assert_eq!(
        summary,
        [
            ("Olga", true, "active"),
            ("ana", false, "active"),
            ("Bea", false, "deleting"),
            ("zoe", false, "disabled"),
        ]
    );
    assert_eq!(users[0]["id"], instance.owner.to_string());
    let last_used: jiff::Timestamp = users[0]["last_used_at"]
        .as_str()
        .expect("the owner's last use")
        .parse()
        .expect("RFC 3339");
    assert!(
        (last_used.as_millisecond() - started).abs() < HOUR_MS,
        "{last_used}"
    );
    assert_eq!(
        users[1],
        json!({
            "id": ana.to_string(),
            "name": "ana",
            "is_owner": false,
            "state": "active",
            "last_used_at": null,
            "sign_in_locked": false,
        }),
        "every field, and nothing else"
    );
}

#[tokio::test]
async fn every_sign_in_and_the_hourly_write_set_the_last_use() {
    let instance = Instance::new().await;
    let cookie = instance.ana().await;
    let signed_in = instance.user("Ana").await["last_used_at"].clone();
    assert!(signed_in.is_string(), "a session sign-in: {signed_in}");

    let forget = "UPDATE users SET last_used_at = NULL WHERE name = 'Ana'";
    let mut database = instance.database().await;
    sqlx::query(forget)
        .execute(&mut database)
        .await
        .expect("forget the last use");
    let key = json!({ "user": "ana", "password": ANAS, "kind": "api_key", "name": "nas" });
    let (status, body) = instance.post("", "/api/v1/auth/login", &key).await;
    assert!(status.is_success(), "{body}");
    assert!(
        instance.user("Ana").await["last_used_at"].is_string(),
        "an API key sign-in"
    );

    sqlx::query(forget)
        .execute(&mut database)
        .await
        .expect("forget the last use");
    instance.get(&cookie, "/api/v1/me").await;
    assert_eq!(
        instance.user("Ana").await["last_used_at"],
        Value::Null,
        "no write within the hour"
    );
    sqlx::query("UPDATE tokens SET last_used_at = last_used_at - 7200000")
        .execute(&mut database)
        .await
        .expect("age the tokens");
    instance.get(&cookie, "/api/v1/me").await;
    let used = instance.user("Ana").await["last_used_at"].clone();
    assert!(used.is_string(), "the token's hourly write");

    sqlx::query("DELETE FROM tokens WHERE user_id = (SELECT id FROM users WHERE name = 'Ana')")
        .execute(&mut database)
        .await
        .expect("delete Ana's tokens");
    assert_eq!(
        instance.user("Ana").await["last_used_at"],
        used,
        "it outlives the tokens"
    );
}

#[tokio::test]
async fn a_locked_sign_in_shows_whatever_its_network() {
    let instance = Instance::new().await;
    instance.ana().await;
    assert_eq!(instance.user("Ana").await["sign_in_locked"], false);
    instance.lock_sign_in("ana", "198.51.100.7");
    instance.lock_sign_in("bea", "198.51.100.8");
    assert_eq!(instance.user("Ana").await["sign_in_locked"], true);
    assert_eq!(instance.user("Olga").await["sign_in_locked"], false);

    // Locked before anyone had the name: the new user has it from the start.
    let (status, body) = instance
        .post(&instance.cookie, USERS, &new_user("Bea", ANAS, PASSWORD))
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["sign_in_locked"], true);
    assert_eq!(instance.user("Bea").await, body, "as in the list");
}

#[tokio::test]
async fn a_user_is_created_as_in_the_list_and_signs_in() {
    let instance = Instance::new().await;
    let (status, body) = instance
        .post(
            &instance.cookie,
            USERS,
            &new_user("  Jose\u{301} ", ANAS, PASSWORD),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["name"], "José", "NFC and trimmed");
    assert_eq!(body["is_owner"], false);
    assert_eq!(body["state"], "active");
    assert_eq!(body["last_used_at"], Value::Null);
    assert_eq!(body["sign_in_locked"], false);
    assert_eq!(instance.users().await[1], body, "as in the list");

    let cookie = instance.sign_in("JOSÉ", ANAS).await;
    let (_, me) = instance.get(&cookie, "/api/v1/me").await;
    assert_eq!(me, json!({ "name": "José", "is_owner": false }));
    let (status, _) = instance.get(&cookie, USERS).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "not an owner");
}

#[tokio::test]
async fn a_form_error_spends_no_password_attempt() {
    let instance = Instance::new().await;
    let long_name = "a".repeat(65);
    let long_password = "p".repeat(129);
    for (body, expected) in [
        (json!({ "name": "Ana" }), ("request.invalid", None)),
        (
            new_user(" ", ANAS, WRONG),
            ("user.name_invalid", Some("name")),
        ),
        (
            new_user(&long_name, ANAS, WRONG),
            ("user.name_too_long", Some("name")),
        ),
        (
            new_user("Ana", "short", WRONG),
            ("user.password_too_short", Some("password")),
        ),
        (
            new_user("Ana", &long_password, WRONG),
            ("user.password_too_long", Some("password")),
        ),
    ] {
        let (status, answer) = instance.post(&instance.cookie, USERS, &body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        let (code, field) = error(&answer);
        assert_eq!(code, expected.0, "{body}");
        if expected.1.is_some() {
            assert_eq!(field, expected.1, "{body}");
        }
    }
    // None of them counted: this is the first wrong password.
    let body = new_user("Ana", ANAS, WRONG);
    let (status, answer) = instance.post(&instance.cookie, USERS, &body).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        error(&answer),
        ("auth.wrong_password", Some("current_password"))
    );
    let body = new_user("Ana", ANAS, PASSWORD);
    let (status, answer) = instance.post(&instance.cookie, USERS, &body).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "now it waits");
    assert_eq!(error(&answer).0, "auth.too_many_attempts");
    assert_eq!(instance.user_count().await, 1, "nobody was created");
}

#[tokio::test]
async fn a_name_is_taken_ignoring_case_even_while_its_user_is_deleted() {
    let instance = Instance::new().await;
    instance.insert_user("Ana", "disabled").await;
    instance.insert_user("Bea", "deleting").await;
    for name in ["OLGA", "aNA", "bea"] {
        let (status, body) = instance
            .post(&instance.cookie, USERS, &new_user(name, ANAS, PASSWORD))
            .await;
        assert_eq!(status, StatusCode::CONFLICT, "{name}");
        assert_eq!(error(&body), ("user.name_taken", Some("name")), "{name}");
    }
    assert_eq!(instance.user_count().await, 3, "nobody was created");
}

#[tokio::test]
async fn below_the_reserve_no_user_is_created() {
    let instance = Instance::with(UploadLimits {
        min_free_space: u64::MAX,
        ..UploadLimits::default()
    })
    .await;
    // After the password, and before what is stored.
    let body = new_user("Ana", ANAS, WRONG);
    let (status, _) = instance
        .post_from("203.0.113.2", &instance.cookie, USERS, &body)
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    for name in ["Ana", "olga"] {
        let (status, body) = instance
            .post(&instance.cookie, USERS, &new_user(name, ANAS, PASSWORD))
            .await;
        assert_eq!(status, StatusCode::INSUFFICIENT_STORAGE, "{name}");
        assert_eq!(error(&body), ("server.storage_full", None), "{name}");
    }
    assert_eq!(instance.user_count().await, 1, "nobody was created");
}

#[tokio::test]
async fn what_changed_since_the_password_was_checked_creates_nobody() {
    let instance = Instance::new().await;
    let (token_id, _) = instance.session_of(instance.owner, 0).await;
    let create = async |password_hash: &str| {
        let user = NewUser {
            id: Id::generate(),
            name: "Ana",
            name_key: "ana",
            password_hash: "x",
            now: now_ms(),
        };
        let requester = Requester {
            user_id: instance.owner,
            token_id,
            password_hash,
        };
        instance
            .state
            .repository()
            .create_user(user, requester)
            .await
    };
    let refused = create("an older hash").await;
    assert!(matches!(refused, Err(AdminError::Stale)), "{refused:?}");
    instance
        .state
        .repository()
        .delete_token(instance.owner, token_id)
        .await
        .expect("revoke the token");
    let refused = create(&instance.hash).await;
    assert!(
        matches!(refused, Err(AdminError::Unauthorized)),
        "{refused:?}"
    );
    assert_eq!(instance.user_count().await, 1, "nobody was created");
}

#[tokio::test]
async fn each_user_has_their_own_library_and_the_owner_no_access_to_it() {
    let instance = Instance::new().await;
    let ana = instance.ana().await;
    let olga = instance.cookie.clone();
    let shared = fixture("full-exif.jpg");
    let hers = fixture("plain.jpg");
    let olgas = instance.upload(&olga, "olga.jpg", &shared).await;
    assert_eq!(
        instance.assets(&ana, "").await,
        [""; 0],
        "a new library is empty"
    );
    // The same file is no duplicate in another library.
    let anas = instance.upload(&ana, "ana.jpg", &shared).await;
    let only_anas = instance.upload(&ana, "private.jpg", &hers).await;

    assert_eq!(instance.assets(&olga, "").await, [olgas.as_str()]);
    let mut listed = instance.assets(&ana, "").await;
    listed.sort();
    let mut expected = [anas.clone(), only_anas];
    expected.sort();
    assert_eq!(listed, expected);

    let hash = blake3::hash(&hers).to_hex().to_string();
    let (_, found) = instance
        .post(&olga, "/api/v1/assets/exists", &json!({ "hashes": [hash] }))
        .await;
    assert_eq!(
        found["items"][0]["state"], "missing",
        "not told that Ana has it: {found}"
    );

    // Emptying one trash leaves the other alone.
    let trash = json!({ "ids": [&anas], "action": "trash" });
    let (status, _) = instance.post(&ana, "/api/v1/assets/bulk", &trash).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(instance.assets(&olga, "?view=trash").await, [""; 0]);
    let (status, _) = instance
        .post(&olga, "/api/v1/trash/empty", &json!({}))
        .await;
    assert!(status.is_success(), "{status}");
    assert_eq!(instance.assets(&ana, "?view=trash").await, [anas]);
    assert_eq!(instance.assets(&olga, "").await, [olgas]);
}

/// A user signed in, with one asset only they have, one everybody has and one
/// in the trash, an album with the first and an API key.
struct Library {
    who: &'static str,
    cookie: String,
    mine: String,
    /// The BLAKE3 of `mine`, as clients send it.
    hash: String,
    common: String,
    trashed: String,
    album: String,
    key: String,
}

impl Library {
    /// Fills the library of whoever has `cookie` and `password`.
    async fn fill(
        instance: &Instance,
        who: &'static str,
        cookie: String,
        password: &str,
        [mine, trashed]: [&str; 2],
    ) -> Self {
        let photo = fixture(mine);
        let hash = blake3::hash(&photo).to_hex().to_string();
        let mine = instance.upload(&cookie, "mine.jpg", &photo).await;
        let common = fixture("full-exif.jpg");
        let common = instance.upload(&cookie, "common.jpg", &common).await;
        let trashed = fixture(trashed);
        let trashed = instance.upload(&cookie, "trashed.jpg", &trashed).await;
        let album = json!({ "name": "Trip" });
        let (_, album) = instance.post(&cookie, "/api/v1/albums", &album).await;
        let key = json!({ "name": "nas", "current_password": password });
        let (_, key) = instance.post(&cookie, "/api/v1/tokens", &key).await;
        let id = |body: &Value| body["id"].as_str().expect("an id").to_owned();
        let library = Self {
            who,
            cookie,
            mine,
            hash,
            common,
            trashed,
            album: id(&album),
            key: id(&key),
        };
        for body in [
            json!({ "ids": [library.mine], "action": "album_add", "album": library.album }),
            json!({ "ids": [library.mine], "action": "favorite" }),
            json!({ "ids": [library.trashed], "action": "trash" }),
        ] {
            let (status, _) = instance
                .post(&library.cookie, "/api/v1/assets/bulk", &body)
                .await;
            assert_eq!(status, StatusCode::NO_CONTENT, "{who}: {body}");
        }
        library
    }

    /// Everything that names something of theirs.
    fn ids(&self) -> [&str; 5] {
        [
            &self.mine,
            &self.common,
            &self.trashed,
            &self.album,
            &self.key,
        ]
    }

    /// All they see: every view, their albums and their tokens.
    async fn seen(&self, instance: &Instance) -> String {
        let album = format!("?album={}", self.album);
        let mut seen = Vec::new();
        for query in [
            "",
            "?view=favorites",
            "?view=archive",
            "?view=recent",
            "?view=trash",
            &album,
        ] {
            seen.push(json!({ query: instance.assets(&self.cookie, query).await }));
        }
        for id in [&self.mine, &self.common, &self.trashed] {
            let path = format!("/api/v1/assets/{id}");
            seen.push(instance.get(&self.cookie, &path).await.1);
        }
        for path in ["/api/v1/me", "/api/v1/albums", "/api/v1/tokens"] {
            seen.push(instance.get(&self.cookie, path).await.1);
        }
        Value::from(seen).to_string()
    }

    /// The requests of a route that name something of `victim`, with their
    /// bodies: every way to reach it. None for a route that names nothing,
    /// which acts only on the caller.
    fn attacks(&self, method: &Method, path: &str, victim: &Self) -> Vec<(String, Value)> {
        let with_id = |id: &str| path.replace("{id}", id);
        let ids = |ids: &[&String], action: &str| json!({ "ids": ids, "action": action });
        let in_album = |id: &String, action: &str, album: &String| json!({ "ids": [id], "action": action, "album": album });
        match (method.as_str(), path) {
            (
                "GET",
                "/api/v1/assets/{id}"
                | "/api/v1/assets/{id}/original"
                | "/api/v1/assets/{id}/thumb"
                | "/api/v1/assets/{id}/preview",
            ) => [&victim.mine, &victim.common, &victim.trashed]
                .into_iter()
                .map(|id| (with_id(id), Value::Null))
                .collect(),
            ("GET" | "PATCH" | "DELETE", "/api/v1/albums/{id}") => {
                vec![(with_id(&victim.album), json!({ "name": "Taken" }))]
            }
            ("DELETE", "/api/v1/tokens/{id}") => vec![(with_id(&victim.key), Value::Null)],
            ("GET", "/api/v1/timeline/buckets" | "/api/v1/timeline/buckets/{month}") => {
                let path = path.replace("{month}", "2024-06");
                vec![(format!("{path}?album={}", victim.album), Value::Null)]
            }
            ("POST", "/api/v1/assets/bulk") => {
                let mut bodies = Vec::new();
                for action in ["favorite", "unfavorite", "archive", "unarchive", "trash"] {
                    bodies.push(ids(&[&victim.mine], action));
                    bodies.push(ids(&[&self.mine, &victim.mine], action));
                }
                for action in ["restore", "purge"] {
                    bodies.push(ids(&[&victim.trashed], action));
                    bodies.push(ids(&[&self.trashed, &victim.trashed], action));
                }
                for action in ["album_add", "album_remove"] {
                    bodies.push(in_album(&victim.mine, action, &victim.album));
                    bodies.push(in_album(&self.mine, action, &victim.album));
                    bodies.push(in_album(&victim.mine, action, &self.album));
                }
                bodies
                    .into_iter()
                    .map(|body| (path.to_owned(), body))
                    .collect()
            }
            (
                "GET",
                "/api/v1/albums"
                | "/api/v1/events"
                | "/api/v1/me"
                | "/api/v1/openapi.json"
                | "/api/v1/server"
                | "/api/v1/tokens",
            )
            | (
                "POST",
                "/api/v1/albums"
                | "/api/v1/assets"
                | "/api/v1/assets/exists"
                | "/api/v1/auth/logout"
                | "/api/v1/me/password"
                | "/api/v1/tokens"
                | "/api/v1/tokens/revoke-sessions"
                | "/api/v1/trash/empty",
            ) => Vec::new(),
            _ => panic!("say here how {method} {path} is kept apart"),
        }
    }
}

const BEAS: &str = "bea's own long password";

/// The libraries of the owner, of Ana and of Bea, their photos processed.
async fn three_libraries(instance: &Instance) -> [Library; 3] {
    let ana = instance.ana().await;
    let (status, _) = instance
        .post(&instance.cookie, USERS, &new_user("Bea", BEAS, PASSWORD))
        .await;
    assert_eq!(status, StatusCode::CREATED, "Bea");
    let bea = instance.sign_in("bea", BEAS).await;
    let olga = instance.cookie.clone();
    let (olga, ana, bea) = tokio::join!(
        Library::fill(
            instance,
            "olga",
            olga,
            PASSWORD,
            ["plain.jpg", "orientation-2.jpg"],
        ),
        Library::fill(
            instance,
            "ana",
            ana,
            ANAS,
            ["progressive.jpg", "orientation-3.jpg"],
        ),
        Library::fill(
            instance,
            "bea",
            bea,
            BEAS,
            ["orientation-6.jpg", "orientation-4.jpg"],
        ),
    );
    let libraries = [olga, ana, bea];
    // Thumbnails and previews, so that a 404 is not for want of them.
    let mut derived = Vec::new();
    for (kind, extension) in [(DerivedKind::Thumb, "webp"), (DerivedKind::Preview, "avif")] {
        let bytes = Bytes::from_static(b"an image");
        let key = instance.state.store().put_derived(kind, extension, bytes);
        derived.push(key.await.expect("store it").as_str().to_owned());
    }
    sqlx::query("UPDATE contents SET thumb_key = ?, preview_key = ?, thumbhash = x'fb0102'")
        .bind(&derived[0])
        .bind(&derived[1])
        .execute(&mut instance.database().await)
        .await
        .expect("store the results");
    libraries
}

/// Tries every route of the API with what `victim` has, as `caller`.
async fn attack_every_route(
    instance: &Instance,
    openapi: &utoipa::openapi::OpenApi,
    caller: &Library,
    victim: &Library,
) {
    let who = format!("{} against {}", caller.who, victim.who);
    let (seen, before) = (caller.seen(instance).await, victim.seen(instance).await);
    for id in victim.ids() {
        assert!(before.contains(id), "{who}: {id} is there to be seen");
        assert!(!seen.contains(id), "{who}: {id}");
    }
    let body = json!({ "hashes": [victim.hash] });
    let (_, found) = instance
        .post(&caller.cookie, "/api/v1/assets/exists", &body)
        .await;
    assert_eq!(found["items"][0]["state"], "missing", "{who}: {found}");

    let mut attacks = 0;
    for (path, item) in &openapi.paths.paths {
        // Public, or the owner's alone, which have their own tests.
        if ["/health", "/api/v1/setup", "/api/v1/auth/login"].contains(&path.as_str())
            || path.starts_with("/api/v1/admin/")
        {
            continue;
        }
        for (method, present) in [
            (Method::GET, item.get.is_some()),
            (Method::POST, item.post.is_some()),
            (Method::PATCH, item.patch.is_some()),
            (Method::DELETE, item.delete.is_some()),
        ] {
            if !present {
                continue;
            }
            for (path, body) in caller.attacks(&method, path, victim) {
                let mut request = post("203.0.113.1", &caller.cookie, &path, &body);
                *request.method_mut() = method.clone();
                let (response, bytes) = instance.send(request).await;
                let status = response.status();
                assert_eq!(
                    status,
                    StatusCode::NOT_FOUND,
                    "{who}: {method} {path} {body}"
                );
                assert!(bytes.is_empty(), "{who}: {method} {path} {body}");
                attacks += 1;
            }
            // The same reads of their own things do answer.
            if method == Method::GET {
                for (path, _) in caller.attacks(&method, path, caller) {
                    let (status, _) = instance.get(&caller.cookie, &path).await;
                    assert!(
                        [StatusCode::OK, StatusCode::FOUND].contains(&status),
                        "{who}: {path} of their own: {status}"
                    );
                }
            }
        }
    }
    assert!(attacks > 30, "the routes were found: {attacks}");
    assert_eq!(caller.seen(instance).await, seen, "{who}: all or nothing");
    assert_eq!(victim.seen(instance).await, before, "{who}");
}

#[tokio::test]
async fn nobody_reaches_anothers_library_through_any_route() {
    let instance = Instance::new().await;
    let libraries = three_libraries(&instance).await;
    let openapi = ApiDoc::openapi();
    // The owner against a user, a user against the owner, and between users.
    future::join_all(
        [(0, 1), (0, 2), (1, 0), (1, 2), (2, 0), (2, 1)]
            .into_iter()
            .map(|(caller, victim)| {
                attack_every_route(&instance, &openapi, &libraries[caller], &libraries[victim])
            }),
    )
    .await;
}

#[tokio::test]
async fn what_acts_on_all_of_ones_own_leaves_the_others_alone() {
    const NEW: &str = "another password of their own";
    let instance = Instance::new().await;
    let mut libraries = three_libraries(&instance).await;
    for (caller, password) in [(0, PASSWORD), (1, ANAS), (2, BEAS)] {
        let others = [(caller + 1) % 3, (caller + 2) % 3];
        let mut before = Vec::new();
        for other in others {
            before.push(libraries[other].seen(&instance).await);
        }
        let Library { who, cookie, .. } = &libraries[caller];
        let who = *who;
        let new_password = json!({ "current_password": password, "new": NEW, "revoke_keys": true });
        for (path, body) in [
            ("/api/v1/trash/empty", &Value::Null),
            ("/api/v1/tokens/revoke-sessions", &Value::Null),
            ("/api/v1/me/password", &new_password),
            ("/api/v1/auth/logout", &Value::Null),
        ] {
            let (status, answer) = instance.post(cookie, path, body).await;
            assert!(status.is_success(), "{who}: {path}: {answer}");
        }
        for (other, before) in others.into_iter().zip(before) {
            let library = &libraries[other];
            let after = library.seen(&instance).await;
            assert_eq!(after, before, "{who} on {}", library.who);
        }
        libraries[caller].cookie = instance.sign_in(who, NEW).await;
    }
}

#[tokio::test]
async fn no_action_reaches_the_owner_or_an_unknown_user() {
    let instance = Instance::new().await;
    let unknown = Id::generate().to_string();
    let owner = instance.owner.to_string();
    // The target comes before the password, so a wrong one does not count.
    for id in [owner.as_str(), &unknown, "malformed"] {
        for (method, path, body) in actions(WRONG) {
            let (status, answer) = instance.act(method, id, path, &body).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{id}{path}");
            assert_eq!(answer, Value::Null, "{id}{path}");
        }
    }
    assert!(instance.is_valid(&instance.cookie).await, "still signed in");
    assert_eq!(instance.user("Olga").await["state"], "active");
    instance.sign_in("olga", PASSWORD).await;
}

#[tokio::test]
async fn every_action_on_a_user_being_deleted_is_refused() {
    let instance = Instance::new().await;
    let id = instance.insert_user("Bea", "deleting").await.to_string();
    for (method, path, body) in actions(WRONG) {
        let (status, answer) = instance.act(method, &id, path, &body).await;
        assert_eq!(status, StatusCode::CONFLICT, "{path} {body}");
        assert_eq!(error(&answer), ("user.deleting", None), "{path} {body}");
    }
    assert_eq!(instance.user("Bea").await["state"], "deleting");
}

#[tokio::test]
async fn a_form_error_comes_before_the_target() {
    let instance = Instance::new().await;
    let unknown = Id::generate().to_string();
    let long = "p".repeat(129);
    for (method, path, body, expected) in [
        (
            Method::PATCH,
            "",
            json!({ "current_password": PASSWORD }),
            ("request.invalid", None),
        ),
        (
            Method::PATCH,
            "",
            json!({ "disabled": false }),
            ("request.invalid", Some("current_password")),
        ),
        (
            Method::POST,
            "/password",
            reset("short", &json!(true), PASSWORD),
            ("user.password_too_short", Some("password")),
        ),
        (
            Method::POST,
            "/password",
            reset(&long, &json!(true), PASSWORD),
            ("user.password_too_long", Some("password")),
        ),
        (
            Method::POST,
            "/password",
            json!({ "password": ANAS, "current_password": PASSWORD }),
            ("request.invalid", None),
        ),
        (
            Method::POST,
            "/unlock",
            json!({}),
            ("request.invalid", None),
        ),
        (
            Method::POST,
            "/delete",
            json!({}),
            ("request.invalid", None),
        ),
    ] {
        let (status, answer) = instance.act(method, &unknown, path, &body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path} {body}");
        assert_eq!(error(&answer).0, expected.0, "{path} {body}");
        if expected.1.is_some() {
            assert_eq!(error(&answer).1, expected.1, "{path} {body}");
        }
    }
}

#[tokio::test]
async fn a_reset_password_goes_to_its_end_even_if_the_owner_hangs_up() {
    let instance = Instance::new().await;
    let session = instance.ana().await;
    let id = instance.id_of("Ana").await;
    let mut stream = instance.open_stream(&session).await;
    instance.lock_sign_in("ana", "192.0.2.1");
    // Another connection has the writer, so the request waits.
    let mut database = instance.database().await;
    let writing = database
        .begin_with("BEGIN IMMEDIATE")
        .await
        .expect("take the writer");
    let body = reset("a new password for ana", &json!(false), PASSWORD);
    let request = instance.act(Method::POST, &id, "/password", &body);
    let answered = tokio::time::timeout(Duration::from_secs(1), request).await;
    assert!(answered.is_err(), "it waits");
    writing.commit().await.expect("commit");
    assert!(ends(&mut stream).await, "their stream closes");
    assert!(!instance.is_valid(&session).await, "the session ended");
    assert_eq!(instance.user("Ana").await["sign_in_locked"], false);
}

#[tokio::test]
async fn disabling_ends_every_access_at_once_and_keeps_the_library() {
    let instance = Instance::new().await;
    let session = instance.ana().await;
    let key = instance.anas_key().await;
    let asset = instance
        .upload(&session, "ana.jpg", &fixture("full-exif.jpg"))
        .await;
    let id = instance.id_of("Ana").await;
    let last_used = instance.user("Ana").await["last_used_at"].clone();
    let mut streams = [
        instance.open_stream(&session).await,
        instance.open_stream(&key).await,
    ];
    let mut owners = instance.open_stream(&instance.cookie).await;

    // Twice: the second changes nothing. Neither asks for the password.
    for _ in 0..2 {
        let body = json!({ "disabled": true });
        let (status, answer) = instance.act(Method::PATCH, &id, "", &body).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{answer}");
        let ana = instance.user("Ana").await;
        assert_eq!(ana["state"], "disabled");
        assert_eq!(ana["last_used_at"], last_used, "it outlives the tokens");
    }
    for stream in &mut streams {
        assert!(ends(stream).await, "their streams close");
    }
    assert!(!ends(&mut owners).await, "the owner's stays open");
    assert!(!instance.is_valid(&session).await, "the session ended");
    assert!(!instance.is_valid(&key).await, "the key is revoked");
    let (status, body) = instance.try_ana("192.0.2.1", ANAS).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(error(&body).0, "auth.invalid_credentials");

    instance.set_disabled(&id, &json!(false)).await;
    assert_eq!(instance.user("Ana").await["state"], "active");
    assert!(
        !instance.is_valid(&session).await,
        "the old tokens stay deleted"
    );
    let session = instance.sign_in("ana", ANAS).await;
    assert_eq!(instance.assets(&session, "").await, [asset]);

    // Enabling an active user changes nothing.
    instance.set_disabled(&id, &json!(false)).await;
    assert!(instance.is_valid(&session).await, "still signed in");
}

#[tokio::test]
async fn a_sign_in_under_way_does_not_outlive_a_disable_or_a_reset() {
    let session = json!({ "user": "ana", "password": ANAS, "kind": "session" });
    let mut key = session.clone();
    key["kind"] = json!("api_key");
    key["name"] = json!("nas");
    let cases = [
        (
            1,
            "UPDATE users SET state = 'disabled' WHERE name = 'Ana'",
            &session,
        ),
        (
            2,
            "UPDATE users SET state = 'disabled' WHERE name = 'Ana'",
            &key,
        ),
        (
            3,
            "UPDATE users SET password_hash = 'another' WHERE name = 'Ana'",
            &session,
        ),
        (
            4,
            "UPDATE users SET password_hash = 'another' WHERE name = 'Ana'",
            &key,
        ),
    ];
    future::join_all(cases.into_iter().map(|(network, change, body)| async move {
        let instance = Instance::new().await;
        instance.ana().await;
        let mut database = instance.database().await;
        // Holds the one writer, as the owner's action would, so the
        // sign-in has read who Ana was but cannot store its token.
        let mut writing = database
            .begin_with("BEGIN IMMEDIATE")
            .await
            .expect("take the writer");
        for sql in [change, "DELETE FROM tokens"] {
            sqlx::query(sql)
                .execute(&mut *writing)
                .await
                .expect("change");
        }
        let client = format!("192.0.2.{network}");
        let sign_in = instance.post_from(&client, "", "/api/v1/auth/login", body);
        let ((status, answer), ()) = tokio::join!(sign_in, async {
            // Long enough to check the password, four at a time.
            tokio::time::sleep(Duration::from_secs(1)).await;
            writing.commit().await.expect("commit");
        });
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{change}: {answer}");
        assert_eq!(error(&answer).0, "auth.invalid_credentials", "{change}");
        assert_eq!(instance.count("tokens").await, 0, "{change}");
    }))
    .await;
}

#[tokio::test]
async fn enabling_asks_for_the_password_even_when_already_active() {
    let instance = Instance::new().await;
    let disabled = instance.insert_user("ana", "disabled").await.to_string();
    let active = instance.insert_user("bea", "active").await.to_string();
    for (client, id) in [("192.0.2.1", &disabled), ("192.0.2.2", &active)] {
        let body = json!({ "disabled": false, "current_password": WRONG });
        let (status, answer) = instance
            .act_from(client, Method::PATCH, id, "", &body)
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(
            error(&answer),
            ("auth.wrong_password", Some("current_password"))
        );
    }
    assert_eq!(instance.user("ana").await["state"], "disabled");
}

#[tokio::test]
async fn resetting_a_password_ends_the_sessions_and_the_keys_only_when_asked() {
    const NEW: &str = "a new password from the owner";
    let instance = Instance::new().await;
    let session = instance.ana().await;
    let key = instance.anas_key().await;
    let id = instance.id_of("Ana").await;
    let mut stream = instance.open_stream(&session).await;
    let mut key_stream = instance.open_stream(&key).await;

    let body = reset(NEW, &json!(false), WRONG);
    let (status, answer) = instance
        .act_from("192.0.2.9", Method::POST, &id, "/password", &body)
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(error(&answer).0, "auth.wrong_password");
    assert!(instance.is_valid(&session).await, "nothing changed");

    let body = reset(NEW, &json!(false), PASSWORD);
    let (status, answer) = instance.act(Method::POST, &id, "/password", &body).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{answer}");
    assert!(ends(&mut stream).await, "the session's stream closes");
    assert!(!instance.is_valid(&session).await, "the session ended");
    assert!(!ends(&mut key_stream).await, "the key's stream stays open");
    assert!(instance.is_valid(&key).await, "the key stays");
    assert!(
        instance.is_valid(&instance.cookie).await,
        "and so does the owner's session"
    );
    let (status, _) = instance.try_ana("192.0.2.1", ANAS).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "the old password");
    let session = instance.sign_in("ana", NEW).await;

    // The same password again: the owner is not told that it was theirs.
    let body = reset(NEW, &json!(true), PASSWORD);
    let (status, answer) = instance.act(Method::POST, &id, "/password", &body).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{answer}");
    assert!(!instance.is_valid(&session).await, "the session ended");
    assert!(!instance.is_valid(&key).await, "the key is revoked");
    assert!(ends(&mut key_stream).await, "with its stream");
}

#[tokio::test]
async fn resetting_the_password_of_a_disabled_user_does_not_enable_them() {
    const NEW: &str = "a new password from the owner";
    let instance = Instance::new().await;
    let id = instance.insert_user("ana", "disabled").await.to_string();
    let body = reset(NEW, &json!(false), PASSWORD);
    let (status, answer) = instance.act(Method::POST, &id, "/password", &body).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{answer}");
    assert_eq!(instance.user("ana").await["state"], "disabled");
    let (status, _) = instance.try_ana("192.0.2.1", NEW).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    instance.set_disabled(&id, &json!(false)).await;
    let (status, _) = instance.try_ana("192.0.2.2", NEW).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "the new password works");
}

#[tokio::test]
async fn unlocking_and_resetting_clear_the_locks_on_the_name() {
    const HOME: &str = "198.51.100.7";
    let instance = Instance::new().await;
    instance.ana().await;
    let id = instance.id_of("Ana").await;
    instance.lock_sign_in("ana", HOME);
    instance.lock_sign_in("ana", "198.51.100.8");
    instance.lock_sign_in("bea", "198.51.100.9");
    let (status, body) = instance.try_ana(HOME, ANAS).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(error(&body).0, "auth.locked");

    let wrong = json!({ "current_password": WRONG });
    let (status, _) = instance
        .act_from("192.0.2.9", Method::POST, &id, "/unlock", &wrong)
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(instance.user("Ana").await["sign_in_locked"], true);

    // The second time there is none left.
    let right = json!({ "current_password": PASSWORD });
    for _ in 0..2 {
        let (status, answer) = instance.act(Method::POST, &id, "/unlock", &right).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{answer}");
        assert_eq!(instance.user("Ana").await["sign_in_locked"], false);
    }
    let (status, _) = instance.try_ana(HOME, ANAS).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "from the locked network");
    let (status, body) = instance
        .post_from(
            "198.51.100.9",
            "",
            "/api/v1/auth/login",
            &json!({ "user": "bea", "password": ANAS, "kind": "session" }),
        )
        .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    assert_eq!(error(&body).0, "auth.locked", "another name stays locked");

    instance.lock_sign_in("ana", HOME);
    let body = reset(ANAS, &json!(false), PASSWORD);
    let (status, _) = instance.act(Method::POST, &id, "/password", &body).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(instance.user("Ana").await["sign_in_locked"], false);
    let (status, _) = instance.try_ana(HOME, ANAS).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "a reset unlocks too");
}

#[tokio::test]
async fn what_changed_since_the_password_was_checked_changes_nobody() {
    let instance = Instance::new().await;
    let (token_id, _) = instance.session_of(instance.owner, 0).await;
    let ana = instance.insert_user("ana", "disabled").await;
    let bea = instance.insert_user("bea", "deleting").await;
    let repository = instance.state.repository();
    let attempt = async |user_id: Id, password_hash: &str| {
        let requester = Requester {
            user_id: instance.owner,
            token_id,
            password_hash,
        };
        let now = now_ms();
        [
            repository.enable_user(user_id, requester, now).await.err(),
            repository
                .reset_password(user_id, "new", Revoke::SessionsAndKeys, requester, now)
                .await
                .err(),
            repository
                .start_deleting_user(user_id, None, requester, now)
                .await
                .err(),
        ]
    };
    for refused in attempt(ana, "an older hash").await {
        assert!(matches!(refused, Some(AdminError::Stale)), "{refused:?}");
    }
    // Their deletion may have been asked for, or ended, in between.
    for refused in attempt(bea, &instance.hash).await {
        assert!(matches!(refused, Some(AdminError::Deleting)), "{refused:?}");
    }
    for refused in attempt(Id::generate(), &instance.hash).await {
        assert!(matches!(refused, Some(AdminError::NotFound)), "{refused:?}");
    }
    repository
        .delete_token(instance.owner, token_id)
        .await
        .expect("revoke the token");
    for refused in attempt(ana, &instance.hash).await {
        assert!(
            matches!(refused, Some(AdminError::Unauthorized)),
            "{refused:?}"
        );
    }
    assert_eq!(instance.user("ana").await["state"], "disabled");
    let hashes: Vec<String> =
        sqlx::query_scalar("SELECT password_hash FROM users WHERE is_owner = 0")
            .fetch_all(&mut instance.database().await)
            .await
            .expect("hashes");
    assert_eq!(hashes, ["x", "x"], "no password was set");
}

#[tokio::test]
async fn deleting_a_user_ends_their_access_at_once_and_removes_everything_after() {
    let instance = Instance::new().await;
    let olga = instance.cookie.clone();
    let session = instance.ana().await;
    let key = instance.anas_key().await;
    let shared = fixture("full-exif.jpg");
    // Hers first, so the content's job is hers.
    instance.upload(&session, "ana.jpg", &shared).await;
    let olgas = instance.upload(&olga, "olga.jpg", &shared).await;
    let trashed = instance
        .upload(&session, "trashed.jpg", &fixture("plain.jpg"))
        .await;
    let in_album = instance
        .upload(&session, "album.jpg", &fixture("no-date.jpg"))
        .await;
    let trash = json!({ "ids": [trashed], "action": "trash" });
    let (status, _) = instance.post(&session, "/api/v1/assets/bulk", &trash).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, album) = instance
        .post(&session, "/api/v1/albums", &json!({ "name": "Trip" }))
        .await;
    let add = json!({ "ids": [in_album], "action": "album_add", "album": album["id"] });
    let (status, body) = instance.post(&session, "/api/v1/assets/bulk", &add).await;
    assert!(status.is_success(), "{body}");
    let id = instance.id_of("Ana").await;
    let mut streams = [
        instance.open_stream(&session).await,
        instance.open_stream(&key).await,
    ];

    let wrong = json!({ "current_password": WRONG });
    let (status, _) = instance
        .act_from("192.0.2.9", Method::POST, &id, "/delete", &wrong)
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(instance.is_valid(&session).await, "nothing changed");

    instance.delete(&id).await;
    for stream in &mut streams {
        assert!(ends(stream).await, "their streams close");
    }
    assert!(!instance.is_valid(&session).await, "the session ended");
    assert!(!instance.is_valid(&key).await, "the key is revoked");
    let (status, _) = instance.try_ana("192.0.2.1", ANAS).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(instance.user("Ana").await["state"], "deleting");
    let again = json!({ "current_password": PASSWORD });
    let (status, body) = instance.act(Method::POST, &id, "/delete", &again).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(error(&body).0, "user.deleting");
    let ana = new_user("ana", ANAS, PASSWORD);
    let (status, _) = instance.post(&olga, USERS, &ana).await;
    assert_eq!(status, StatusCode::CONFLICT, "the name is still taken");

    instance.purge().await;
    assert_eq!(instance.users().await.len(), 1, "only the owner is left");
    for table in ["assets", "contents", "jobs"] {
        assert_eq!(instance.count(table).await, 1, "the owner's {table}");
    }
    let nobodys = instance.count("jobs WHERE user_id IS NULL").await;
    assert_eq!(nobodys, 1, "the job goes on without her");
    assert!(
        !instance.data.join("exports").exists(),
        "no backup was asked for"
    );
    for table in ["albums", "album_entries"] {
        assert_eq!(instance.count(table).await, 0, "{table}");
    }
    let left = instance.files("library").await;
    assert_eq!(left.len(), 1, "{left:?}");
    assert!(
        left[0].starts_with(&format!("library/{}/", instance.owner)),
        "{left:?}"
    );
    let (status, _) = instance
        .get(&olga, &format!("/api/v1/assets/{olgas}/original"))
        .await;
    assert_eq!(status, StatusCode::OK, "the owner's copy stays");
    assert!(
        instance.is_valid(&olga).await,
        "and so does the owner's session"
    );
    let (status, _) = instance.act(Method::POST, &id, "/delete", &again).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "no such user any more");

    // The name is free, for someone with nothing of the old one.
    let session = instance.ana().await;
    assert_ne!(instance.id_of("Ana").await, id);
    assert_eq!(instance.assets(&session, "").await, [""; 0]);
}

#[tokio::test]
async fn a_deletion_starts_by_itself_and_resumes_after_a_restart() {
    let instance = Instance::new().await;
    let session = instance.ana().await;
    instance
        .upload(&session, "ana.jpg", &fixture("plain.jpg"))
        .await;
    // Asked for before a restart, with nothing marked yet; one user disabled
    // and one active stay.
    instance.insert_user("bea", "deleting").await;
    instance.insert_user("eva", "disabled").await;
    let passes = tokio::spawn(background::run(instance.state.clone()));
    let until = async |users: i64| {
        tokio::time::timeout(Duration::from_secs(5), async {
            while instance.user_count().await > users {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("deleted without waiting for the next retry");
    };
    until(3).await;
    assert_eq!(instance.user("Ana").await["state"], "active");
    assert_eq!(instance.user("eva").await["state"], "disabled");
    assert_eq!(instance.count("assets").await, 1, "Ana's");

    instance.delete(&instance.id_of("Ana").await).await;
    until(2).await;
    assert_eq!(instance.files("library").await, [""; 0]);
    instance.state.stop();
    passes.await.expect("the background loop");
}

#[tokio::test]
async fn a_user_stays_while_anything_of_theirs_is_left() {
    let instance = Instance::new().await;
    let session = instance.ana().await;
    instance
        .upload(&session, "stuck.jpg", &fixture("plain.jpg"))
        .await;
    let files = instance.files("library").await;
    let original = instance.data.join(&files[0]);
    instance
        .upload(&session, "other.jpg", &fixture("no-date.jpg"))
        .await;
    // A directory where the original was: removing it as a file fails.
    std::fs::remove_file(&original).expect("remove the original");
    std::fs::create_dir(&original).expect("make it a directory");

    instance.delete(&instance.id_of("Ana").await).await;
    instance.purge().await;
    assert_eq!(instance.count("assets").await, 1, "the stuck one");
    assert_eq!(instance.user("Ana").await["state"], "deleting");

    std::fs::remove_dir(&original).expect("remove the directory");
    instance.purge().await;
    assert_eq!(instance.count("assets").await, 0);
    assert_eq!(instance.user_count().await, 1, "deleted by a later pass");
}

#[tokio::test]
async fn an_upload_in_progress_when_its_user_is_deleted_leaves_nothing() {
    let instance = Instance::new().await;
    let session = instance.ana().await;
    let photo = fixture("plain.jpg");
    let (first, rest) = photo.split_at(100);
    let (first, rest) = (Bytes::copy_from_slice(first), Bytes::copy_from_slice(rest));
    let (started, is_started) = tokio::sync::oneshot::channel();
    let (go_on, may_go_on) = tokio::sync::oneshot::channel();
    let body = stream::once(async move {
        started.send(()).expect("the test waits");
        Ok::<_, std::io::Error>(first)
    })
    .chain(stream::once(async move {
        may_go_on.await.expect("the test goes on");
        Ok(rest)
    }));
    let request = Request::post("/api/v1/assets?filename=a.jpg&mtime=0")
        .header(header::ORIGIN, ORIGIN)
        .header(header::COOKIE, &session)
        .header(header::CONTENT_LENGTH, photo.len())
        .body(Body::from_stream(body))
        .expect("request");
    let upload = tokio::spawn(router(instance.state.clone()).oneshot(request));
    is_started.await.expect("the upload started");

    instance.delete(&instance.id_of("Ana").await).await;
    // Even once the user is gone.
    instance.purge().await;
    assert_eq!(instance.user_count().await, 1);
    go_on.send(()).expect("the upload waits");
    let response = upload
        .await
        .expect("the upload's task")
        .expect("the router never fails");
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(instance.count("assets").await, 0);
    for prefix in ["staging", "library"] {
        assert_eq!(instance.files(prefix).await, [""; 0], "{prefix}");
    }
}

#[tokio::test]
async fn the_daily_purge_skips_users_being_deleted() {
    let instance = Instance::new().await;
    let session = instance.ana().await;
    let anas = instance
        .upload(&session, "ana.jpg", &fixture("plain.jpg"))
        .await;
    let olgas = instance
        .upload(&instance.cookie, "olga.jpg", &fixture("plain.jpg"))
        .await;
    sqlx::query("UPDATE assets SET trashed_at = 1")
        .execute(&mut instance.database().await)
        .await
        .expect("trash them long ago");
    instance.delete(&instance.id_of("Ana").await).await;
    // Its mark alone, without the deletions that follow it.
    let marked: Vec<String> = instance
        .state
        .repository()
        .mark_expired_trash_for_purge(now_ms())
        .await
        .expect("mark")
        .into_iter()
        .map(|expired| expired.asset.id.to_string())
        .collect();
    assert_eq!(marked, [olgas], "not {anas}");
}

fn record(folder: &Path) -> Value {
    let text = std::fs::read(folder.join("user.json")).expect("user.json");
    serde_json::from_slice(&text).expect("valid JSON")
}

/// Every file under `folder`, sorted, by its path inside it.
fn files_in(folder: &Path) -> Vec<String> {
    let mut files = Vec::new();
    let mut pending = vec![folder.to_owned()];
    while let Some(next) = pending.pop() {
        for entry in std::fs::read_dir(next).expect("a folder") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                pending.push(path);
            } else {
                let inside = path.strip_prefix(folder).expect("inside");
                files.push(inside.to_str().expect("UTF-8").to_owned());
            }
        }
    }
    files.sort();
    files
}

#[tokio::test]
async fn a_backup_has_the_whole_library_and_outlives_the_user() {
    let instance = Instance::new().await;
    let session = instance.ana().await;
    let (dated, plain, gone) = (
        fixture("full-exif.jpg"),
        fixture("plain.jpg"),
        fixture("no-date.jpg"),
    );
    instance
        .upload(&instance.cookie, "olga.jpg", &fixture("progressive.jpg"))
        .await;
    let first = instance.upload(&session, "Jose%CC%81.jpg", &dated).await;
    let second = instance.upload(&session, "what%3F.jpg", &plain).await;
    let purged = instance.upload(&session, "gone.jpg", &gone).await;
    instance.organize(&session, &first, &second, &purged).await;
    let id = instance.id_of("Ana").await;

    let folder = instance.delete_with_backup(&id).await;
    let today = jiff::Timestamp::now().strftime("%Y-%m-%d").to_string();
    // The date may change between the request and here.
    let name = folder.file_name().expect("a name").to_str().expect("UTF-8");
    let date = name.strip_prefix(&format!("{id}-")).expect("the user's id");
    assert!(date <= today.as_str() && date.len() == 10, "{name}");
    assert_eq!(folder, instance.data.join("exports").join(name));
    assert!(!folder.exists(), "written in the background");

    instance.purge().await;
    assert_eq!(instance.user_count().await, 1, "the user is deleted");
    let library = instance.files("library").await;
    assert_eq!(library.len(), 1, "only the owner's: {library:?}");
    assert_eq!(instance.files("staging").await, [""; 0]);

    let record = record(&folder);
    let assets = record["assets"].as_array().expect("assets");
    let find = |name: &str| {
        assets
            .iter()
            .find(|asset| asset["file_name"] == name)
            .expect("the asset is recorded")
    };
    let (jose, what) = (find("José.jpg"), find("what?.jpg"));
    let path = |asset: &Value| asset["path"].as_str().expect("a path").to_owned();
    let hash = |bytes: &[u8]| blake3::hash(bytes).to_hex().to_string();
    assert_eq!(
        *jose,
        json!({
            "path": path(jose),
            "file_name": "José.jpg",
            "content_hash": hash(&dated),
            "captured_at": "2020-02-03T04:05:06.007-03:30",
            "captured_at_file": "2024-06-15T14:30:00.000",
            "favorite": true,
            "archived": true,
            "trashed_at": null,
        })
    );
    assert_eq!(what["content_hash"], hash(&plain));
    assert_eq!(what["trashed_at"], "2024-06-15T10:30:05.250Z");
    assert!(path(what).starts_with("library/1970/1970-01-01/"));
    assert!(path(what).ends_with("/what_.jpg"), "the name on disk");
    let mut paths = [path(jose), path(what)];
    paths.sort();
    assert_eq!(
        record,
        json!({
            "format": "kura.user",
            "version": 1,
            "user": { "name": "Ana" },
            "assets": assets,
            "albums": [
                { "name": "empty", "assets": [] },
                { "name": "Trip", "assets": paths },
            ],
        }),
        "nothing else"
    );
    assert_eq!(assets.len(), 2, "not the one already being purged");
    let mut expected = vec![path(jose), path(what), "user.json".to_owned()];
    expected.sort();
    assert_eq!(files_in(&folder), expected);
    let saved = |asset: &Value| std::fs::read(folder.join(path(asset))).expect("read");
    assert_eq!(saved(jose), dated);
    assert_eq!(saved(what), plain);
}

#[tokio::test]
async fn a_backup_goes_on_after_a_restart_in_the_same_folder() {
    let instance = Instance::new().await;
    let session = instance.ana().await;
    instance
        .upload(&session, "a.jpg", &fixture("plain.jpg"))
        .await;
    instance
        .upload(&session, "b.jpg", &fixture("no-date.jpg"))
        .await;
    let id = instance.id_of("Ana").await;
    instance.delete_with_backup(&id).await;
    // Asked for on another day, and cut after its first link.
    let folder = format!("exports/{id}-2020-01-01");
    sqlx::query("UPDATE users SET backup_key = ? WHERE state = 'deleting'")
        .bind(&folder)
        .execute(&mut instance.database().await)
        .await
        .expect("an older request");
    let folder = instance.data.join(folder);
    let mut originals = instance.files("library").await;
    originals.sort();
    let inside = originals[0].replace(&format!("library/{id}/"), "library/");
    let link = folder.join(&inside);
    std::fs::create_dir_all(link.parent().expect("a folder")).expect("create it");
    std::fs::hard_link(instance.data.join(&originals[0]), &link).expect("link it");

    let passes = tokio::spawn(background::run(instance.state.clone()));
    tokio::time::timeout(Duration::from_secs(10), async {
        while instance.user_count().await > 1 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("deleted");
    instance.state.stop();
    passes.await.expect("the background loop");
    assert_eq!(files_in(&folder).len(), 3, "both files and user.json");
    assert_eq!(
        record(&folder)["assets"].as_array().map(Vec::len),
        Some(2),
        "both recorded"
    );
    let exports = std::fs::read_dir(instance.data.join("exports")).expect("exports");
    assert_eq!(exports.count(), 1, "one folder");
}

#[tokio::test]
async fn a_complete_backup_is_not_written_again() {
    let instance = Instance::new().await;
    let session = instance.ana().await;
    instance
        .upload(&session, "stuck.jpg", &fixture("plain.jpg"))
        .await;
    let folder = instance
        .delete_with_backup(&instance.id_of("Ana").await)
        .await;
    // As if `api` had stopped right after completing it.
    std::fs::create_dir_all(&folder).expect("create it");
    std::fs::write(folder.join("user.json"), b"complete").expect("write it");
    instance.purge().await;
    assert_eq!(instance.user_count().await, 1, "the purge goes on");
    let kept = std::fs::read(folder.join("user.json")).expect("read");
    assert_eq!(kept, b"complete");
    assert_eq!(instance.files("staging").await, [""; 0], "the new one goes");
}

#[tokio::test]
async fn nothing_is_deleted_without_the_backup_asked_for() {
    let instance = Instance::new().await;
    let session = instance.ana().await;
    let photo = fixture("plain.jpg");
    instance.upload(&session, "a.jpg", &photo).await;
    let folder = instance
        .delete_with_backup(&instance.id_of("Ana").await)
        .await;
    let blocked = instance.insert_user("bea", "deleting").await.to_string();
    let other = instance.insert_user("eva", "deleting").await;
    sqlx::query(
        "UPDATE users SET backup_key = 'exports/' || name || '-2020-01-01' WHERE name = 'bea'",
    )
    .execute(&mut instance.database().await)
    .await
    .expect("a backup for a user with an empty library");
    // Another file where the photo goes, and a file where Bea's folder goes.
    let original = instance.files("library").await.remove(0);
    let (_, inside) = original
        .strip_prefix("library/")
        .and_then(|rest| rest.split_once('/'))
        .expect("a user's folder");
    let taken = folder.join("library").join(inside);
    std::fs::create_dir_all(taken.parent().expect("a folder")).expect("create it");
    std::fs::write(&taken, b"another file").expect("write it");
    let beas = instance.data.join("exports/bea-2020-01-01");
    std::fs::write(&beas, b"in the way").expect("write it");

    instance.purge().await;
    let users = instance.users().await;
    let names: Vec<&str> = users
        .iter()
        .filter_map(|user| user["name"].as_str())
        .collect();
    assert_eq!(names, ["Olga", "Ana", "bea"], "not {other}, with no backup");
    assert!(!folder.join("user.json").exists(), "not complete");
    assert_eq!(
        std::fs::read(instance.data.join(&original)).expect("the original"),
        photo
    );
    assert_eq!(std::fs::read(&taken).expect("read"), b"another file");
    let marked = instance.count("assets WHERE purging = 1").await;
    assert_eq!(marked, 0, "nor marked");
    assert_eq!(instance.files("staging").await, [""; 0]);

    std::fs::remove_file(&taken).expect("out of the way");
    std::fs::remove_file(&beas).expect("out of the way");
    instance.purge().await;
    assert_eq!(instance.user_count().await, 1, "a later pass does both");
    assert_eq!(std::fs::read(&taken).expect("read"), photo);
    assert_eq!(
        record(&beas),
        json!({
            "format": "kura.user", "version": 1, "user": { "name": "bea" },
            "assets": [], "albums": [],
        }),
        "an empty library too, of {blocked}"
    );
}

#[tokio::test]
async fn an_original_missing_from_the_disk_stays_only_in_the_record() {
    let instance = Instance::new().await;
    let session = instance.ana().await;
    instance
        .upload(&session, "lost.jpg", &fixture("plain.jpg"))
        .await;
    let original = instance.files("library").await.remove(0);
    std::fs::remove_file(instance.data.join(original)).expect("lose it");
    instance
        .upload(&session, "kept.jpg", &fixture("no-date.jpg"))
        .await;
    let folder = instance
        .delete_with_backup(&instance.id_of("Ana").await)
        .await;
    instance.purge().await;
    assert_eq!(instance.user_count().await, 1, "the deletion goes on");
    let files = files_in(&folder);
    assert_eq!(files.len(), 2, "{files:?}");
    assert!(files[0].ends_with("/kept.jpg"), "{files:?}");
    let record = record(&folder);
    assert_eq!(record["assets"].as_array().map(Vec::len), Some(2));
}

#[tokio::test]
async fn a_library_of_several_pages_is_backed_up_whole() {
    // Two whole pages and one more.
    const ASSETS: usize = 2001;
    let instance = Instance::new().await;
    let ana = instance.insert_user("ana", "active").await;
    instance.insert_library(ana, ASSETS).await;
    let backup = instance.delete_with_backup(&ana.to_string()).await;
    instance.purge().await;
    assert_eq!(instance.user_count().await, 1);
    let record = record(&backup);
    let mut paths: Vec<String> = record["assets"]
        .as_array()
        .expect("assets")
        .iter()
        .map(|asset| asset["path"].as_str().expect("a path").to_owned())
        .collect();
    assert_eq!(paths.len(), ASSETS, "each one once");
    paths.push("user.json".to_owned());
    paths.sort();
    assert_eq!(files_in(&backup), paths);
}

#[tokio::test]
async fn a_stopping_instance_leaves_the_backup_for_the_next_start() {
    let instance = Instance::new().await;
    let session = instance.ana().await;
    instance
        .upload(&session, "a.jpg", &fixture("plain.jpg"))
        .await;
    let folder = instance
        .delete_with_backup(&instance.id_of("Ana").await)
        .await;
    instance.state.stop();
    instance.purge().await;
    assert!(!folder.join("user.json").exists(), "not complete");
    assert_eq!(instance.count("assets WHERE purging = 0").await, 1);
    assert_eq!(instance.user_count().await, 2);
    assert_eq!(instance.files("staging").await, [""; 0]);
}

#[tokio::test]
async fn a_backup_and_a_purge_cut_short_end_well_after_a_restart() {
    // More than a page of the backup, and than a batch of the purge.
    const ASSETS: usize = 1001;
    for end in [End::Stopped, End::Killed] {
        let mut instance = Instance::new().await;
        let ana = instance.insert_user("ana", "active").await;
        instance.insert_library(ana, ASSETS).await;
        let originals = instance.data.join(format!("library/{ana}"));
        let folder = instance.delete_with_backup(&ana.to_string()).await;
        let (links, complete) = (folder.join("library"), folder.join("user.json"));

        // During the backup.
        instance
            .end_purge_when(end, || links.exists() && !files_in(&links).is_empty())
            .await;
        assert!(!complete.exists(), "{end:?}: cut short");
        assert_eq!(files_in(&originals).len(), ASSETS, "{end:?}: all in place");
        for table in ["assets WHERE purging = 0", "album_entries"] {
            let left = usize::try_from(instance.count(table).await).expect("a count");
            assert_eq!(left, ASSETS, "{end:?}: {table}");
        }

        // During the purge, at its first original.
        instance.restart().await;
        instance
            .end_purge_when(end, || files_in(&originals).len() < ASSETS)
            .await;
        let written = std::fs::read(&complete).expect("complete before any original goes");
        let rows = usize::try_from(instance.count("assets").await).expect("a count");
        let gone = ASSETS - files_in(&originals).len();
        match end {
            // The batch under way ends, and no other one starts.
            End::Stopped => assert_eq!((gone, rows), (100, ASSETS - 100), "{end:?}"),
            // The originals of the batch go before its rows: one or, on a
            // busy machine, a few of them.
            End::Killed => {
                assert!((1..=100).contains(&gone), "{end:?}: {gone} gone");
                assert_eq!(rows, ASSETS, "{end:?}: {gone} gone");
            }
        }
        assert_eq!(instance.user("ana").await["state"], "deleting");

        instance.restart().await;
        let passes = tokio::spawn(background::run(instance.state.clone()));
        instance.until_only_the_owner().await;
        instance.state.stop();
        passes.await.expect("the background loop");
        for table in ["assets", "contents", "albums"] {
            assert_eq!(instance.count(table).await, 0, "{end:?}: {table}");
        }
        for prefix in ["library", "staging"] {
            assert_eq!(instance.files(prefix).await, [""; 0], "{end:?}: {prefix}");
        }
        let kept = std::fs::read(&complete).expect("read");
        assert_eq!(kept, written, "{end:?}: written once");
        let mut expected: Vec<String> = (0..ASSETS)
            .map(|number| format!("library/2024/2024-06-15/{number}.jpg"))
            .collect();
        expected.sort();
        let record = record(&folder);
        assert_eq!(
            record["albums"],
            json!([{ "name": "Trip", "assets": expected }])
        );
        assert_eq!(record["assets"].as_array().map(Vec::len), Some(ASSETS));
        for path in &expected {
            let number = std::fs::read_to_string(folder.join(path)).expect("a photo");
            assert!(path.ends_with(&format!("/{number}.jpg")), "{path}");
        }
        expected.push("user.json".to_owned());
        assert_eq!(files_in(&folder), expected, "{end:?}");
        let exports = std::fs::read_dir(instance.data.join("exports")).expect("exports");
        assert_eq!(exports.count(), 1, "{end:?}: one folder");
    }
}

#[tokio::test]
async fn a_failed_backup_is_logged_and_tried_again_by_itself() {
    const FAILED: &str = "the backup of a user failed";
    let instance = Instance::new().await;
    let session = instance.ana().await;
    let photo = instance
        .upload(&session, "a.jpg", &fixture("plain.jpg"))
        .await;
    let trip = json!({ "name": "Trip" });
    let (_, album) = instance.post(&session, "/api/v1/albums", &trip).await;
    let add = json!({ "ids": [photo], "action": "album_add", "album": album["id"] });
    let (status, body) = instance.post(&session, "/api/v1/assets/bulk", &add).await;
    assert!(status.is_success(), "{body}");
    let id = instance.id_of("Ana").await;
    let originals = instance.files("library").await;
    // A file where the folder of the backups goes.
    let in_the_way = instance.data.join("exports");
    std::fs::write(&in_the_way, b"in the way").expect("write it");

    let log = instance.data.join("log");
    let subscriber = tracing_subscriber::fmt()
        .with_writer(File::create(&log).expect("create the log"))
        .with_ansi(false)
        .finish();
    // With only one subscriber, the first thread to reach a log line decides for
    // all whether it is logged: a test without one would silence it.
    let _second = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());
    // The runtime has one thread, so it also covers the background loop.
    let _logging = tracing::subscriber::set_default(subscriber);
    let logged = || std::fs::read_to_string(&log).expect("read the log");
    let passes = tokio::spawn(background::run(instance.state.clone()));
    let folder = instance.delete_with_backup(&id).await;
    tokio::time::timeout(Duration::from_secs(10), async {
        while !logged().contains(FAILED) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("it fails and says so");
    // One more, which waits for the loop's own to end.
    instance.purge().await;
    let line = logged();
    let line = line.lines().find(|line| line.contains(FAILED));
    let line = line.expect("the failure");
    for part in ["ERROR", &format!("user_id={id}"), "folder=\"exports/"] {
        assert!(line.contains(part), "{part}: {line}");
    }
    assert_eq!(instance.user("Ana").await["state"], "deleting");
    assert_eq!(instance.files("library").await, originals);
    for table in ["assets WHERE purging = 0", "albums", "album_entries"] {
        assert_eq!(instance.count(table).await, 1, "{table}");
    }

    std::fs::remove_file(&in_the_way).expect("out of the way");
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(instance.user_count().await, 2, "not before its minute");
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(60)).await;
    tokio::time::resume();
    instance.until_only_the_owner().await;
    instance.state.stop();
    passes.await.expect("the background loop");
    let inside = originals[0].replace(&format!("library/{id}/"), "library/");
    assert_eq!(files_in(&folder), [inside.as_str(), "user.json"]);
    assert_eq!(
        record(&folder)["albums"],
        json!([{ "name": "Trip", "assets": [inside] }])
    );
    assert_eq!(instance.files("library").await, [""; 0]);
}

#[tokio::test]
async fn a_backups_record_is_the_example_of_the_spec() {
    let spec = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../design/deletion.md");
    let spec = std::fs::read_to_string(spec).expect("the spec");
    let (_, example) = spec.split_once("```json").expect("an example");
    let (example, _) = example.split_once("```").expect("its end");
    let photo = fixture("full-exif.jpg");
    let hash = blake3::hash(&photo).to_hex();
    let example = example.replace("<BLAKE3, hex>", &hash);
    let example: Value = serde_json::from_str(&example).expect("valid JSON");

    let instance = Instance::new().await;
    let session = instance.ana().await;
    let asset = instance.upload(&session, "IMG_0001.jpg", &photo).await;
    let trip = json!({ "name": "Trip" });
    let (_, album) = instance.post(&session, "/api/v1/albums", &trip).await;
    let add = json!({ "ids": [asset], "action": "album_add", "album": album["id"] });
    let (status, body) = instance.post(&session, "/api/v1/assets/bulk", &add).await;
    assert!(status.is_success(), "{body}");
    // The fixture's date, but for its seconds.
    let changed = sqlx::query(
        "UPDATE assets SET captured_at = '2024-06-15T14:30:00.000',
                           captured_at_file = '2024-06-15T14:30:00.000'
         WHERE capture_offset = 7200 AND capture_offset_file = 7200",
    )
    .execute(&mut instance.database().await)
    .await
    .expect("the example's date");
    assert_eq!(changed.rows_affected(), 1, "the offset is the file's");
    let folder = instance
        .delete_with_backup(&instance.id_of("Ana").await)
        .await;
    instance.purge().await;
    assert_eq!(record(&folder), example);
    let path = example["assets"][0]["path"].as_str().expect("a path");
    assert_eq!(files_in(&folder), [path, "user.json"]);
}
