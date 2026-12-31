//! Sessions and API keys through the real router: the list, creating keys
//! (from a session and by signing in), revoking, and their limits.

use std::{
    net::Ipv4Addr,
    path::{Path, PathBuf},
    time::Duration,
};

use api::{
    accounts::{auth::now_ms, token::Secret},
    app::{AppState, Settings, router},
    repository::{ApiKeyOutcome, NewApiKey, NewSession, NewUser, Repository},
};
use axum::body::Body;
use common::{
    config::{DEFAULT_TRASH_RETENTION_DAYS, Limits, PublicUrl, UploadLimits},
    id::Id,
    storage::Store,
};
use http::{Method, Request, Response, StatusCode, header};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::{Connection, SqliteConnection, sqlite::SqliteConnectOptions};
use tokio::sync::OnceCell;
use tower::ServiceExt;

const ORIGIN: &str = "https://photos.example.com";
const PASSWORD: &str = "correct horse battery staple";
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
    data: PathBuf,
    owner: Id,
    /// The owner's stored hash of [`PASSWORD`].
    hash: String,
}

/// A stored session.
struct Session {
    id: Id,
    cookie: String,
}

impl Instance {
    async fn new() -> Self {
        Self::with_limits(Limits::default(), UploadLimits::default()).await
    }

    async fn with_limits(limits: Limits, upload_limits: UploadLimits) -> Self {
        let data =
            Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("tokens-{}", Id::generate()));
        let repository = Repository::open(&data).await.expect("open the database");
        let settings = Settings {
            public_url: PublicUrl::parse(ORIGIN).expect("public_url"),
            lan_url: None,
            // The router's peer without a connection, so tests can pick the
            // client's address with `X-Forwarded-For`.
            trusted_proxies: vec![Ipv4Addr::UNSPECIFIED.into()],
            upload_limits,
            limits,
            trash_retention_days: DEFAULT_TRASH_RETENTION_DAYS,
            web_dir: "no SPA build".into(),
        };
        let state = AppState::new(repository, Store::new(data.clone()), settings, None);
        let hash = owner_password_hash(&state).await;
        let owner = Id::generate();
        state
            .repository()
            .create_owner(NewUser {
                id: owner,
                name: "Owner",
                name_key: "owner",
                password_hash: &hash,
                now: now_ms(),
            })
            .await
            .expect("create the owner");
        Self {
            state,
            data,
            owner,
            hash,
        }
    }

    async fn other_user(&self) -> Id {
        let id = Id::generate();
        sqlx::query(
            "INSERT INTO users (id, name, name_key, password_hash, created_at)
             VALUES (?, 'other', 'other', 'x', 0)",
        )
        .bind(id.as_bytes().as_slice())
        .execute(&mut self.database().await)
        .await
        .expect("insert a user");
        id
    }

    /// A session of `user_id` last used `age_ms` ago.
    async fn session_of(&self, user_id: Id, name: &str, age_ms: i64) -> Session {
        let secret = Secret::generate();
        let id = Id::generate();
        let now = now_ms() - age_ms;
        self.state
            .repository()
            .create_session(NewSession {
                id,
                user_id,
                secret_hash: &secret.hash(),
                name,
                now,
                expires_at: now + 24 * HOUR_MS,
                keep: 10,
                password_hash: None,
            })
            .await
            .expect("create a session");
        Session {
            id,
            cookie: format!("__Host-kura_session={}", secret.expose()),
        }
    }

    async fn session(&self) -> Session {
        self.session_of(self.owner, "Firefox on Linux", 0).await
    }

    async fn database(&self) -> SqliteConnection {
        let options = SqliteConnectOptions::new().filename(self.data.join("db/kura.sqlite"));
        SqliteConnection::connect_with(&options)
            .await
            .expect("connect")
    }

    /// Sends a request with a cookie or an `Authorization: Bearer` header, or
    /// with neither when `credential` is empty.
    async fn send(
        &self,
        method: Method,
        path: &str,
        credential: &str,
        body: Option<&Value>,
    ) -> (Response<Body>, Value) {
        self.send_from("203.0.113.1", method, path, credential, body)
            .await
    }

    async fn send_from(
        &self,
        client: &str,
        method: Method,
        path: &str,
        credential: &str,
        body: Option<&Value>,
    ) -> (Response<Body>, Value) {
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ACCEPT_ENCODING, "gzip")
            .header("x-forwarded-for", client);
        // Only browsers send `Origin`.
        if credential.starts_with("Bearer ") {
            request = request.header(header::AUTHORIZATION, credential);
        } else if !credential.is_empty() {
            request = request
                .header(header::COOKIE, credential)
                .header(header::ORIGIN, ORIGIN);
        }
        let body = body.map_or_else(Body::empty, |body| Body::from(body.to_string()));
        let response = router(self.state.clone())
            .oneshot(request.body(body).expect("request"))
            .await
            .expect("the router never fails");
        let (parts, body) = response.into_parts();
        let bytes = body.collect().await.expect("body").to_bytes();
        let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (Response::from_parts(parts, Body::empty()), json)
    }

    async fn list(&self, credential: &str) -> Vec<Value> {
        let (response, body) = self
            .send(Method::GET, "/api/v1/tokens", credential, None)
            .await;
        assert_eq!(response.status(), StatusCode::OK, "{body}");
        assert!(
            response.headers().get(header::CONTENT_ENCODING).is_none(),
            "never compressed"
        );
        body["items"].as_array().expect("items").clone()
    }

    /// Asks for an API key with that name and password.
    async fn create(
        &self,
        credential: &str,
        name: &str,
        password: &str,
    ) -> (Response<Body>, Value) {
        let body = json!({ "name": name, "current_password": password });
        self.send(Method::POST, "/api/v1/tokens", credential, Some(&body))
            .await
    }

    /// Signs in for an API key from the client address `client`.
    async fn sign_in(&self, client: &str, body: &Value) -> (Response<Body>, Value) {
        self.send_from(client, Method::POST, "/api/v1/auth/login", "", Some(body))
            .await
    }

    async fn revoke(&self, credential: &str, id: &str) -> Response<Body> {
        let path = format!("/api/v1/tokens/{id}");
        self.send(Method::DELETE, &path, credential, None).await.0
    }

    async fn is_valid(&self, credential: &str) -> bool {
        let (response, _) = self.send(Method::GET, "/api/v1/me", credential, None).await;
        response.status() == StatusCode::OK
    }

    /// Opens an event stream, past its first keepalive.
    async fn open_stream(&self, credential: &str) -> Body {
        let name = if credential.starts_with("Bearer ") {
            header::AUTHORIZATION
        } else {
            header::COOKIE
        };
        let request = Request::get("/api/v1/events")
            .header(name, credential)
            .body(Body::empty())
            .expect("request");
        let response = router(self.state.clone())
            .oneshot(request)
            .await
            .expect("the router never fails");
        assert_eq!(response.status(), StatusCode::OK, "the stream opens");
        let mut stream = response.into_body();
        stream.frame().await.expect("a keepalive").expect("a frame");
        stream
    }
}

/// Whether the event stream ends soon.
async fn ends(stream: &mut Body) -> bool {
    let next = tokio::time::timeout(Duration::from_millis(500), stream.frame()).await;
    matches!(next, Ok(None))
}

fn code(body: &Value) -> (&str, Option<&str>) {
    let error = &body["errors"][0];
    (
        error["code"].as_str().unwrap_or_default(),
        error["field"].as_str(),
    )
}

fn bearer(body: &Value) -> String {
    format!("Bearer {}", body["secret"].as_str().expect("a secret"))
}

fn key_login(password: &str) -> Value {
    json!({ "user": "owner", "password": password, "kind": "api_key", "name": "nas" })
}

fn session_login() -> Value {
    json!({ "user": "owner", "password": PASSWORD, "kind": "session" })
}

fn assert_signed_out(response: &Response<Body>) {
    let set_cookie = response.headers()[header::SET_COOKIE]
        .to_str()
        .expect("text");
    assert!(set_cookie.contains("Max-Age=0"), "{set_cookie}");
    assert_eq!(
        response.headers()["clear-site-data"],
        "\"cache\"",
        "the cache is cleared"
    );
}

fn one_key() -> Limits {
    Limits {
        api_keys_per_user: 1,
        ..Limits::default()
    }
}

fn full_disk() -> UploadLimits {
    UploadLimits {
        min_free_space: u64::MAX,
        ..UploadLimits::default()
    }
}

#[tokio::test]
async fn the_list_has_the_callers_valid_tokens_last_used_first() {
    let instance = Instance::new().await;
    let other = instance.other_user().await;
    let old = instance
        .session_of(instance.owner, "Safari on iOS", HOUR_MS / 2)
        .await;
    let current = instance.session().await;
    let expired = instance
        .session_of(instance.owner, "Chrome on Windows", 25 * HOUR_MS)
        .await;
    instance.session_of(other, "Firefox on Linux", 0).await;
    let (_, key) = instance.create(&current.cookie, " nas ", PASSWORD).await;

    let items = instance.list(&current.cookie).await;
    let summary: Vec<(&str, &str, &str, bool)> = items
        .iter()
        .map(|item| {
            (
                item["id"].as_str().expect("id"),
                item["name"].as_str().expect("name"),
                item["kind"].as_str().expect("kind"),
                item["current"].as_bool().expect("current"),
            )
        })
        .collect();
    let (old_id, current_id) = (old.id.to_string(), current.id.to_string());
    assert_eq!(
        summary,
        [
            (key["id"].as_str().expect("id"), "nas", "api_key", false),
            (&current_id, "Firefox on Linux", "session", true),
            (&old_id, "Safari on iOS", "session", false),
        ],
        "not the expired {}",
        expired.id
    );
    for item in &items {
        for field in ["created_at", "last_used_at"] {
            let text = item[field].as_str().expect("a time");
            assert!(text.parse::<jiff::Timestamp>().is_ok(), "{field}: {text}");
        }
        assert_eq!(item.as_object().expect("an object").len(), 6, "no secret");
    }
    let from_key = instance.list(&bearer(&key)).await;
    assert_eq!(from_key[0]["current"], true, "the key that asks");
}

#[tokio::test]
async fn a_list_over_the_compression_threshold_is_still_plain() {
    let instance = Instance::new().await;
    let current = instance.session().await;
    for _ in 0..9 {
        instance
            .session_of(instance.owner, &"long name ".repeat(20), 0)
            .await;
    }
    // `list` asserts it.
    assert_eq!(instance.list(&current.cookie).await.len(), 10);
}

#[tokio::test]
async fn a_key_is_created_with_the_current_password() {
    let instance = Instance::new().await;
    let session = instance.session().await;
    let (response, key) = instance.create(&session.cookie, "nas", PASSWORD).await;
    assert_eq!(response.status(), StatusCode::CREATED, "{key}");
    assert_eq!(key.as_object().expect("an object").len(), 2, "{key}");
    assert!(instance.is_valid(&bearer(&key)).await);
    // A key may create another one, with the password too.
    let (response, second) = instance.create(&bearer(&key), "nas", PASSWORD).await;
    assert_eq!(response.status(), StatusCode::CREATED, "names may repeat");
    assert_ne!(second["secret"], key["secret"]);

    let expiry: Vec<Option<i64>> =
        sqlx::query_scalar("SELECT expires_at FROM tokens WHERE kind = 'api_key'")
            .fetch_all(&mut instance.database().await)
            .await
            .expect("keys");
    assert_eq!(expiry, [None, None], "they never expire");
}

#[tokio::test]
async fn a_new_key_checks_its_name_then_the_password() {
    let instance = Instance::new().await;
    let session = instance.session().await;
    let long = "n".repeat(256);
    // None of these spends a password attempt.
    for (name, expected) in [
        ("   ", "token.name_invalid"),
        ("na\u{202e}s", "token.name_invalid"),
        (&long, "token.name_too_long"),
    ] {
        let (response, body) = instance.create(&session.cookie, name, WRONG).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{expected}");
        assert_eq!(code(&body), (expected, Some("name")));
    }
    for body in [
        json!({ "current_password": WRONG }),
        json!({ "name": "nas" }),
        json!({ "name": 7, "current_password": WRONG }),
    ] {
        let (response, answer) = instance
            .send(Method::POST, "/api/v1/tokens", &session.cookie, Some(&body))
            .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(code(&answer).0, "request.invalid", "{body}");
    }
    let (response, body) = instance
        .create(&session.cookie, &"n".repeat(255), WRONG)
        .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        code(&body),
        ("auth.wrong_password", Some("current_password"))
    );
    let (response, body) = instance.create(&session.cookie, "nas", PASSWORD).await;
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(code(&body).0, "auth.too_many_attempts");
    assert_eq!(instance.list(&session.cookie).await.len(), 1, "no key");
}

#[tokio::test]
async fn one_key_past_the_limit_is_refused_and_none_is_ended() {
    let instance = Instance::with_limits(one_key(), UploadLimits::default()).await;
    let session = instance.session().await;
    let (_, key) = instance.create(&session.cookie, "nas", PASSWORD).await;

    let (response, body) = instance.create(&session.cookie, "two", PASSWORD).await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert_eq!(code(&body), ("token.limit_reached", None));
    let (response, body) = instance.create(&session.cookie, "two", WRONG).await;
    assert_eq!(
        (response.status(), code(&body).0),
        (StatusCode::FORBIDDEN, "auth.wrong_password"),
        "the password first"
    );
    let (response, body) = instance.sign_in("192.0.2.1", &key_login(PASSWORD)).await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert_eq!(code(&body), ("token.limit_reached", None));
    assert!(instance.is_valid(&bearer(&key)).await);

    // Revoking it makes room.
    let id = key["id"].as_str().expect("id");
    let response = instance.revoke(&session.cookie, id).await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let (response, _) = instance.sign_in("192.0.2.1", &key_login(PASSWORD)).await;
    assert_eq!(response.status(), StatusCode::CREATED);
}

#[tokio::test]
async fn below_the_free_space_reserve_sessions_start_but_no_key_is_created() {
    // No room for one more key either, which is only looked at after.
    let limits = Limits {
        api_keys_per_user: 0,
        ..Limits::default()
    };
    let instance = Instance::with_limits(limits, full_disk()).await;
    let session = instance.session().await;
    let (response, body) = instance.create(&session.cookie, "nas", PASSWORD).await;
    assert_eq!(response.status(), StatusCode::INSUFFICIENT_STORAGE);
    assert_eq!(code(&body).0, "server.storage_full");
    let (response, body) = instance.sign_in("192.0.2.1", &key_login(PASSWORD)).await;
    assert_eq!(response.status(), StatusCode::INSUFFICIENT_STORAGE);
    assert_eq!(code(&body).0, "server.storage_full");
    let (response, _) = instance.sign_in("192.0.2.2", &key_login(WRONG)).await;
    assert_eq!(
        response.status(),
        StatusCode::UNAUTHORIZED,
        "only told to who has the password"
    );

    let (response, _) = instance
        .send(
            Method::POST,
            "/api/v1/auth/login",
            &session.cookie,
            Some(&session_login()),
        )
        .await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT, "a session");
    let id = session.id.to_string();
    let response = instance.revoke(&session.cookie, &id).await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT, "a revocation");
}

#[tokio::test]
async fn signing_in_for_a_key_needs_no_origin_and_sets_no_cookie() {
    let instance = Instance::new().await;
    let (response, body) = instance.sign_in("192.0.2.1", &key_login(PASSWORD)).await;
    assert_eq!(response.status(), StatusCode::CREATED, "{body}");
    assert_eq!(body.as_object().expect("an object").len(), 1, "{body}");
    assert!(response.headers().get(header::SET_COOKIE).is_none());
    let items = instance.list(&bearer(&body)).await;
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["name"], "nas");
    assert_eq!(items[0]["kind"], "api_key");
}

#[tokio::test]
async fn signing_in_for_a_key_checks_its_name_with_the_body() {
    let instance = Instance::new().await;
    let named = |name: Value| {
        let mut body = key_login(WRONG);
        body["name"] = name;
        body
    };
    let mut missing = key_login(WRONG);
    missing.as_object_mut().expect("an object").remove("name");
    for (body, expected) in [
        (missing, "request.invalid"),
        (named(Value::Null), "request.invalid"),
        (named(json!(" ")), "token.name_invalid"),
        (named(json!("n".repeat(256))), "token.name_too_long"),
    ] {
        let (response, answer) = instance.sign_in("192.0.2.1", &body).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(code(&answer), (expected, Some("name")), "{body}");
    }
    let (response, _) = instance.sign_in("192.0.2.1", &key_login(PASSWORD)).await;
    assert_eq!(response.status(), StatusCode::CREATED, "nothing counted");

    // A session ignores it.
    let mut session = session_login();
    session["name"] = json!("n".repeat(256));
    let cookie = instance.session().await.cookie;
    let (response, _) = instance
        .send(Method::POST, "/api/v1/auth/login", &cookie, Some(&session))
        .await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn failed_key_sign_ins_wait_like_the_others() {
    let instance = Instance::new().await;
    let (response, body) = instance.sign_in("192.0.2.1", &key_login(WRONG)).await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(code(&body).0, "auth.invalid_credentials");
    let (response, body) = instance.sign_in("192.0.2.1", &key_login(PASSWORD)).await;
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(code(&body).0, "auth.too_many_attempts");
}

#[tokio::test]
async fn revoking_a_token_closes_its_streams() {
    let instance = Instance::new().await;
    let current = instance.session().await;
    let other = instance.session().await;
    let (_, key) = instance.create(&current.cookie, "nas", PASSWORD).await;
    for (id, credential) in [
        (other.id.to_string(), other.cookie),
        (key["id"].as_str().expect("id").to_owned(), bearer(&key)),
    ] {
        let mut stream = instance.open_stream(&credential).await;
        let response = instance.revoke(&current.cookie, &id).await;
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        assert!(
            response.headers().get(header::SET_COOKIE).is_none(),
            "the browser stays signed in"
        );
        assert!(!instance.is_valid(&credential).await);
        assert!(ends(&mut stream).await);
        let again = instance.revoke(&current.cookie, &id).await;
        assert_eq!(again.status(), StatusCode::NOT_FOUND, "already gone");
    }
    assert!(instance.is_valid(&current.cookie).await);
}

#[tokio::test]
async fn revoking_the_current_session_is_a_sign_out() {
    let instance = Instance::new().await;
    let session = instance.session().await;
    let mut stream = instance.open_stream(&session.cookie).await;
    let response = instance
        .revoke(&session.cookie, &session.id.to_string())
        .await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert_signed_out(&response);
    assert!(!instance.is_valid(&session.cookie).await);
    assert!(ends(&mut stream).await);
}

#[tokio::test]
async fn nobody_revokes_another_users_token() {
    let instance = Instance::new().await;
    let session = instance.session().await;
    let other = instance.other_user().await;
    let theirs = instance.session_of(other, "Firefox on Linux", 0).await;
    let unknown = Id::generate().to_string();
    for id in [theirs.id.to_string(), unknown, "not-an-id".to_owned()] {
        let response = instance.revoke(&session.cookie, &id).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{id}");
    }
    assert!(instance.is_valid(&theirs.cookie).await);
}

#[tokio::test]
async fn ending_the_other_sessions_keeps_the_current_one_and_the_keys() {
    let instance = Instance::new().await;
    let other_user = instance.other_user().await;
    let theirs = instance.session_of(other_user, "Firefox on Linux", 0).await;
    let current = instance.session().await;
    let other = instance.session().await;
    let (_, key) = instance.create(&current.cookie, "nas", PASSWORD).await;
    let mut current_stream = instance.open_stream(&current.cookie).await;
    let mut other_stream = instance.open_stream(&other.cookie).await;

    let path = "/api/v1/tokens/revoke-sessions";
    let (response, _) = instance
        .send(Method::POST, path, &current.cookie, None)
        .await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert!(instance.is_valid(&current.cookie).await);
    assert!(!instance.is_valid(&other.cookie).await);
    assert!(instance.is_valid(&bearer(&key)).await);
    assert!(instance.is_valid(&theirs.cookie).await, "another user's");
    assert!(ends(&mut other_stream).await);
    assert!(!ends(&mut current_stream).await);

    // A key has no session of its own to keep.
    let (response, _) = instance.send(Method::POST, path, &bearer(&key), None).await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert!(!instance.is_valid(&current.cookie).await);
}

#[tokio::test]
async fn a_revocation_ends_the_streams_even_if_who_asked_hangs_up() {
    async fn run_case(path: &'static str, body: Option<&Value>) {
        let instance = Instance::new().await;
        let current = instance.session().await;
        let other = instance.session().await;
        let mut stream = instance.open_stream(&other.cookie).await;
        // Another connection has the writer, so the request waits.
        let mut database = instance.database().await;
        let writing = database
            .begin_with("BEGIN IMMEDIATE")
            .await
            .expect("take the writer");
        let request = instance.send(Method::POST, path, &current.cookie, body);
        let answered = tokio::time::timeout(Duration::from_secs(1), request).await;
        assert!(answered.is_err(), "{path} waits");
        writing.commit().await.expect("commit");
        assert!(ends(&mut stream).await, "{path}");
        assert!(!instance.is_valid(&other.cookie).await, "{path}");
    }
    let password = json!({
        "current_password": PASSWORD,
        "new": "a brand new owner password",
        "revoke_keys": false,
    });
    tokio::join!(
        run_case("/api/v1/tokens/revoke-sessions", None),
        run_case("/api/v1/me/password", Some(&password)),
    );
}

#[tokio::test]
async fn a_key_whose_token_or_password_is_no_longer_current_is_not_created() {
    let instance = Instance::new().await;
    let session = instance.session().await;
    let secret_hash = Secret::generate().hash();
    let valid = NewApiKey {
        id: Id::generate(),
        user_id: instance.owner,
        secret_hash: &secret_hash,
        name: "nas",
        now: now_ms(),
        limit: 50,
        password_hash: &instance.hash,
        requested_by: Some(session.id),
    };
    for (key, expected) in [
        (
            NewApiKey {
                requested_by: Some(Id::generate()),
                ..valid
            },
            ApiKeyOutcome::Unauthorized,
        ),
        (
            NewApiKey {
                password_hash: "an older one",
                ..valid
            },
            ApiKeyOutcome::Stale,
        ),
        (
            NewApiKey {
                password_hash: "an older one",
                requested_by: None,
                ..valid
            },
            ApiKeyOutcome::Stale,
        ),
    ] {
        let outcome = instance
            .state
            .repository()
            .create_api_key(key)
            .await
            .expect("create");
        assert_eq!(outcome, expected);
    }
    assert_eq!(instance.list(&session.cookie).await.len(), 1, "no key");
}

#[tokio::test]
async fn what_changes_after_the_password_check_stops_the_action() {
    const CHECKING: &str = "checking: true";
    let new_password = "a brand new owner password";
    let actions = [
        (
            "/api/v1/tokens",
            json!({ "name": "nas", "current_password": PASSWORD }),
        ),
        (
            "/api/v1/me/password",
            json!({ "current_password": PASSWORD, "new": new_password, "revoke_keys": true }),
        ),
    ];
    let changes = [
        ("DELETE FROM tokens", StatusCode::UNAUTHORIZED, ""),
        (
            "UPDATE users SET password_hash = 'another'",
            StatusCode::FORBIDDEN,
            "auth.wrong_password",
        ),
    ];
    for (path, body) in &actions {
        for (change, status, expected) in changes {
            let instance = Instance::new().await;
            let session = instance.session().await;
            let is_checking =
                || format!("{:?}", instance.state.reauthentications()).contains(CHECKING);
            // Holds the one writer, so the action waits for it once the
            // password is checked, and finds what changed.
            let mut database = instance.database().await;
            let mut writing = database
                .begin_with("BEGIN IMMEDIATE")
                .await
                .expect("take the writer");
            sqlx::query(change)
                .execute(&mut *writing)
                .await
                .expect("change");
            let ((response, answer), ()) = tokio::join!(
                instance.send(Method::POST, path, &session.cookie, Some(body)),
                async {
                    for expected in [true, false] {
                        while is_checking() != expected {
                            tokio::task::yield_now().await;
                        }
                    }
                    writing.commit().await.expect("commit");
                }
            );
            assert_eq!(response.status(), status, "{path} after {change}");
            assert_eq!(code(&answer).0, expected, "{path} after {change}");
            let (keys, hash): (i64, String) = sqlx::query_as(
                "SELECT (SELECT COUNT(*) FROM tokens WHERE kind = 'api_key'), password_hash
                 FROM users",
            )
            .fetch_one(&mut database)
            .await
            .expect("what is stored");
            assert_eq!(keys, 0, "{path} after {change}");
            let kept = if expected.is_empty() {
                &instance.hash
            } else {
                "another"
            };
            assert_eq!(hash, kept, "{path} after {change}");
        }
    }
}
