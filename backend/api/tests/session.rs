//! Setup, sign-in, sign-out, `/me` and `/server` through the real router, and
//! the rule that every route outside the public list needs a token.

use std::{
    convert::Infallible,
    fs,
    io::{self, Write},
    net::Ipv4Addr,
    path::PathBuf,
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use api::{
    accounts::{
        auth::now_ms, failed_sign_ins::FailedSignIns, reauthentication::Reauthentications,
        setup_code::SetupCode, token::Secret,
    },
    app::{AppState, Settings, router},
    openapi::ApiDoc,
    repository::{NewSession, NewUser, PasswordChange, PasswordChanged, Repository},
};
use argon2::{Algorithm, Argon2, Params, Version, password_hash::PasswordHasher};
use axum::{
    Router,
    body::{Body, Bytes},
};
use common::{
    config::{Limits, PublicUrl, UploadLimits},
    id::Id,
    storage::Store,
};
use futures_util::stream;
use http::{Method, Request, Response, StatusCode, header};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::{Connection, SqliteConnection, sqlite::SqliteConnectOptions};
use tokio::sync::{OnceCell, oneshot};
use tower::ServiceExt;
use utoipa::OpenApi;

const ORIGIN: &str = "https://photos.example.com";
/// Not the default, so the configured value is the one used.
const RETENTION_DAYS: u32 = 7;
const PASSWORD: &str = "correct horse battery staple";
const FIREFOX: &str = "Mozilla/5.0 (X11; Linux x86_64; rv:140.0) Gecko/20100101 Firefox/140.0";

async fn owner_password_hash(state: &AppState) -> String {
    static HASH: OnceCell<String> = OnceCell::const_new();
    HASH.get_or_init(|| async { state.hasher().hash(PASSWORD).await.expect("hash") })
        .await
        .clone()
}

async fn template_db() -> &'static PathBuf {
    static DB: OnceCell<PathBuf> = OnceCell::const_new();
    DB.get_or_init(|| async {
        let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("session-template-{}", Id::generate()));
        let repository = Repository::open(&dir).await.expect("open template db");
        repository.checkpoint().await.expect("checkpoint template");
        repository.close().await;
        dir.join("db/kura.sqlite")
    })
    .await
}

struct Instance {
    state: AppState,
    router: Router,
    data: PathBuf,
    code: String,
}

impl Instance {
    async fn new() -> Self {
        let data = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("session-{}", Id::generate()));
        let db_dir = data.join("db");
        fs::create_dir_all(&db_dir).expect("create db dir");
        fs::copy(template_db().await, db_dir.join("kura.sqlite")).expect("copy template db");
        let repository = Repository::open(&data).await.expect("open the database");
        let settings = Settings {
            public_url: PublicUrl::parse(ORIGIN).expect("public_url"),
            lan_url: None,
            // The router's peer without a connection, so tests can pick the
            // client's address with `X-Forwarded-For`.
            trusted_proxies: vec![Ipv4Addr::UNSPECIFIED.into()],
            upload_limits: UploadLimits::default(),
            limits: Limits::default(),
            trash_retention_days: RETENTION_DAYS,
            web_dir: "no SPA build".into(),
        };
        let code = SetupCode::generate();
        let text = code.expose();
        let state = AppState::new(repository, Store::new(data.clone()), settings, Some(code));
        let router = router(state.clone());
        Self {
            state,
            router,
            data,
            code: text,
        }
    }

    /// An instance whose owner, "Owner", already exists with an initial session
    /// (as left by setup), reusing a real Argon2id hash of [`PASSWORD`].
    async fn with_owner() -> Self {
        let data = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("session-{}", Id::generate()));
        let db_dir = data.join("db");
        fs::create_dir_all(&db_dir).expect("create db dir");
        fs::copy(template_db().await, db_dir.join("kura.sqlite")).expect("copy template db");
        let repository = Repository::open(&data).await.expect("open the database");
        let settings = Settings {
            public_url: PublicUrl::parse(ORIGIN).expect("public_url"),
            lan_url: None,
            trusted_proxies: vec![Ipv4Addr::UNSPECIFIED.into()],
            upload_limits: UploadLimits::default(),
            limits: Limits::default(),
            trash_retention_days: RETENTION_DAYS,
            web_dir: "no SPA build".into(),
        };
        let state = AppState::new(repository, Store::new(data.clone()), settings, None);
        let router = router(state.clone());
        let hash = owner_password_hash(&state).await;
        let owner = Id::generate();
        let now = now_ms();
        state
            .repository()
            .create_owner(NewUser {
                id: owner,
                name: "Owner",
                name_key: "owner",
                password_hash: &hash,
                now,
            })
            .await
            .expect("create the owner");
        let secret = Secret::generate();
        state
            .repository()
            .create_session(NewSession {
                id: Id::generate(),
                user_id: owner,
                secret_hash: &secret.hash(),
                name: "Firefox on Linux",
                now,
                expires_at: now + 30 * 24 * 60 * 60 * 1000,
                keep: 10,
                password_hash: None,
            })
            .await
            .expect("create setup session");
        Self {
            state,
            router,
            data,
            code: String::new(),
        }
    }

    fn app(&self) -> Router {
        self.router.clone()
    }

    async fn send(&self, request: Request<Body>) -> (Response<Body>, Value) {
        let response = self
            .app()
            .oneshot(request)
            .await
            .expect("the router never fails");
        let (parts, body) = response.into_parts();
        let bytes = body.collect().await.expect("body").to_bytes();
        let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (Response::from_parts(parts, Body::empty()), json)
    }

    fn setup_body(&self, name: &str, password: &str) -> Value {
        json!({ "code": self.code, "name": name, "password": password })
    }

    async fn sign_in(&self, user: &str, password: &str) -> (Response<Body>, Value) {
        let body = json!({ "user": user, "password": password, "kind": "session" });
        self.send(post("/api/v1/auth/login", Some(ORIGIN), &body))
            .await
    }

    /// Signs in from the client address `client`.
    async fn sign_in_from(
        &self,
        client: &str,
        user: &str,
        password: &str,
    ) -> (Response<Body>, Value) {
        let body = json!({ "user": user, "password": password, "kind": "session" });
        let mut request = post("/api/v1/auth/login", Some(ORIGIN), &body);
        request
            .headers_mut()
            .insert("x-forwarded-for", client.parse().expect("a header value"));
        self.send(request).await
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

    /// Signs in and returns the session's cookie.
    async fn session(&self) -> String {
        let (response, body) = self.sign_in("owner", PASSWORD).await;
        assert_eq!(response.status(), StatusCode::NO_CONTENT, "{body}");
        session_cookie(&response)
    }

    /// An API key of the owner, as its `Authorization` header.
    async fn api_key(&self) -> String {
        let secret = Secret::generate();
        sqlx::query(
            "INSERT INTO tokens (id, user_id, kind, secret_hash, name, created_at, last_used_at)
             SELECT ?, id, 'api_key', ?, 'nas', 0, 0 FROM users",
        )
        .bind(Id::generate().as_bytes().as_slice())
        .bind(secret.hash().as_slice())
        .execute(&mut self.database().await)
        .await
        .expect("insert an API key");
        format!("Bearer {}", secret.expose())
    }

    /// Whether a cookie or an `Authorization` header still authenticates.
    async fn is_valid(&self, credential: &str) -> bool {
        let request = with_credential(Request::get("/api/v1/me"), credential)
            .body(Body::empty())
            .expect("request");
        self.send(request).await.0.status() == StatusCode::OK
    }

    /// Asks to change the password, from the client address `client`.
    async fn change_password_from(
        &self,
        client: &str,
        credential: &str,
        body: &Value,
    ) -> (Response<Body>, Value) {
        let request = with_credential(Request::post("/api/v1/me/password"), credential)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ORIGIN, ORIGIN)
            .header("x-forwarded-for", client)
            .body(Body::from(body.to_string()))
            .expect("request");
        self.send(request).await
    }

    async fn change_password(&self, credential: &str, body: &Value) -> (Response<Body>, Value) {
        self.change_password_from("203.0.113.1", credential, body)
            .await
    }

    /// Opens an event stream, past its first keepalive.
    async fn open_stream(&self, credential: &str) -> Body {
        let request = with_credential(Request::get("/api/v1/events"), credential)
            .body(Body::empty())
            .expect("request");
        let response = self.app().oneshot(request).await.expect("infallible");
        assert_eq!(response.status(), StatusCode::OK, "the stream opens");
        let mut stream = response.into_body();
        stream.frame().await.expect("a keepalive").expect("a frame");
        stream
    }

    async fn database(&self) -> SqliteConnection {
        let options = SqliteConnectOptions::new().filename(self.data.join("db/kura.sqlite"));
        SqliteConnection::connect_with(&options)
            .await
            .expect("connect")
    }
}

fn post(uri: &str, origin: Option<&str>, body: &Value) -> Request<Body> {
    let mut builder = Request::post(uri)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::USER_AGENT, FIREFOX);
    if let Some(origin) = origin {
        builder = builder.header(header::ORIGIN, origin);
    }
    builder.body(Body::from(body.to_string())).expect("request")
}

fn get_with_cookie(uri: &str, cookie: &str) -> Request<Body> {
    Request::get(uri)
        .header(header::COOKIE, cookie)
        .body(Body::empty())
        .expect("request")
}

/// The `name=value` part of the response's `Set-Cookie`.
fn session_cookie(response: &Response<Body>) -> String {
    let set_cookie = response.headers()[header::SET_COOKIE]
        .to_str()
        .expect("text");
    assert!(
        set_cookie.starts_with("__Host-kura_session="),
        "{set_cookie}"
    );
    set_cookie.split(';').next().expect("a pair").to_owned()
}

/// Adds a session cookie or an `Authorization: Bearer` header.
fn with_credential(builder: http::request::Builder, credential: &str) -> http::request::Builder {
    let name = if credential.starts_with("Bearer ") {
        header::AUTHORIZATION
    } else {
        header::COOKIE
    };
    builder.header(name, credential)
}

/// Whether the event stream ends soon.
async fn ends(stream: &mut Body) -> bool {
    let next = tokio::time::timeout(Duration::from_millis(500), stream.frame()).await;
    matches!(next, Ok(None))
}

/// A password change that keeps the API keys.
fn change(current: &str, new: &str) -> Value {
    json!({ "current_password": current, "new": new, "revoke_keys": false })
}

/// A password change that revokes the API keys too.
fn change_revoking_keys(current: &str, new: &str) -> Value {
    json!({ "current_password": current, "new": new, "revoke_keys": true })
}

fn code_of(body: &Value) -> &str {
    body["errors"][0]["code"].as_str().unwrap_or_default()
}

#[tokio::test]
async fn setup_is_needed_until_the_owner_exists() {
    let instance = Instance::new().await;
    let status = Request::get("/api/v1/setup")
        .body(Body::empty())
        .expect("request");
    let (response, body) = instance.send(status).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(body, json!({ "needed": true }));

    let (response, _) = instance
        .send(post(
            "/api/v1/setup",
            Some(ORIGIN),
            &instance.setup_body("Owner", PASSWORD),
        ))
        .await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let cookie = session_cookie(&response);

    let status = Request::get("/api/v1/setup")
        .body(Body::empty())
        .expect("request");
    assert_eq!(instance.send(status).await.1, json!({ "needed": false }));
    let (response, _) = instance
        .send(post(
            "/api/v1/setup",
            Some(ORIGIN),
            &instance.setup_body("Other", PASSWORD),
        ))
        .await;
    assert_eq!(
        response.status(),
        StatusCode::NOT_FOUND,
        "setup no longer exists"
    );
    let wrong_code = json!({ "code": "nope", "name": "", "password": "" });
    let (response, _) = instance
        .send(post("/api/v1/setup", Some(ORIGIN), &wrong_code))
        .await;
    assert_eq!(
        response.status(),
        StatusCode::NOT_FOUND,
        "checked before the code"
    );
    let garbage = Request::post("/api/v1/setup")
        .header(header::ORIGIN, ORIGIN)
        .body(Body::from("{not json"))
        .expect("request");
    assert_eq!(
        instance.send(garbage).await.0.status(),
        StatusCode::NOT_FOUND,
        "and the body"
    );

    let (response, body) = instance.send(get_with_cookie("/api/v1/me", &cookie)).await;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "setup signed the owner in"
    );
    assert_eq!(body, json!({ "name": "Owner", "is_owner": true }));
}

#[tokio::test]
async fn setup_checks_origin_then_code_then_the_rules() {
    let instance = Instance::new().await;
    let good = instance.setup_body("Owner", PASSWORD);
    let (response, body) = instance.send(post("/api/v1/setup", None, &good)).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(code_of(&body), "request.origin_invalid");
    let garbage = Request::post("/api/v1/setup")
        .body(Body::from("{not json"))
        .expect("request");
    let (response, body) = instance.send(garbage).await;
    assert_eq!(
        response.status(),
        StatusCode::FORBIDDEN,
        "Origin before the body"
    );
    assert_eq!(code_of(&body), "request.origin_invalid");

    // A wrong code wins over a bad name: nobody without it learns the rules.
    let wrong_code = json!({ "code": SetupCode::generate().expose(), "name": "", "password": "x" });
    let (response, body) = instance
        .send(post("/api/v1/setup", Some(ORIGIN), &wrong_code))
        .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(code_of(&body), "setup.invalid_code");
    assert_eq!(body["errors"][0]["field"], "code");

    let cases = [
        (
            instance.setup_body("  ", PASSWORD),
            "user.name_invalid",
            "name",
        ),
        (
            instance.setup_body(&"a".repeat(65), PASSWORD),
            "user.name_too_long",
            "name",
        ),
        (
            instance.setup_body("Owner", "too short"),
            "user.password_too_short",
            "password",
        ),
        (
            instance.setup_body("Owner", &"p".repeat(129)),
            "user.password_too_long",
            "password",
        ),
    ];
    for (body, code, field) in cases {
        let (response, answer) = instance
            .send(post("/api/v1/setup", Some(ORIGIN), &body))
            .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(code_of(&answer), code, "{body}");
        assert_eq!(answer["errors"][0]["field"], field, "{body}");
    }
    let status = Request::get("/api/v1/setup")
        .body(Body::empty())
        .expect("request");
    assert_eq!(
        instance.send(status).await.1,
        json!({ "needed": true }),
        "nothing created"
    );
}

#[tokio::test]
async fn signing_in_with_the_right_password_starts_a_named_session() {
    let instance = Instance::with_owner().await;
    let (response, _) = instance.sign_in("  owner ", PASSWORD).await;
    assert_eq!(
        response.status(),
        StatusCode::NO_CONTENT,
        "trimmed and case-folded"
    );
    let cookie = session_cookie(&response);
    let (response, body) = instance.send(get_with_cookie("/api/v1/me", &cookie)).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(body["name"], "Owner");

    let mut database = instance.database().await;
    let names: Vec<String> = sqlx::query_scalar("SELECT name FROM tokens WHERE kind = 'session'")
        .fetch_all(&mut database)
        .await
        .expect("session names");
    assert!(
        names.iter().all(|name| name == "Firefox on Linux"),
        "{names:?}"
    );
}

#[tokio::test]
async fn wrong_credentials_all_answer_alike() {
    let instance = Instance::with_owner().await;
    for (client, user, password) in [
        ("198.51.100.1", "owner", "wrong password, long enough"),
        ("198.51.100.2", "nobody", PASSWORD),
    ] {
        let (response, body) = instance.sign_in_from(client, user, password).await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{user}");
        assert_eq!(code_of(&body), "auth.invalid_credentials", "{user}");
        assert!(response.headers().get(header::SET_COOKIE).is_none());
    }
    let mut database = instance.database().await;
    for (client, state) in [("198.51.100.3", "disabled"), ("198.51.100.4", "deleting")] {
        sqlx::query("UPDATE users SET state = ?")
            .bind(state)
            .execute(&mut database)
            .await
            .expect("change the state");
        let (response, body) = instance.sign_in_from(client, "owner", PASSWORD).await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{state}");
        assert_eq!(code_of(&body), "auth.invalid_credentials", "{state}");
    }

    // Every one of them counted, the right password of an inactive user too.
    for (client, user) in [
        ("198.51.100.1", "owner"),
        ("198.51.100.2", "nobody"),
        ("198.51.100.3", "owner"),
        ("198.51.100.4", "owner"),
    ] {
        let (response, body) = instance.sign_in_from(client, user, PASSWORD).await;
        assert_eq!(
            response.status(),
            StatusCode::TOO_MANY_REQUESTS,
            "{user} from {client}"
        );
        assert_eq!(code_of(&body), "auth.too_many_attempts");
    }
}

#[tokio::test]
async fn a_failed_sign_in_makes_that_name_and_ip_wait() {
    let instance = Instance::with_owner().await;
    let home = "203.0.113.7";
    let (response, _) = instance
        .sign_in_from(home, " OWNER ", "wrong password, long enough")
        .await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

    // The name as typed is folded, so padding or case cannot dodge the wait.
    let (response, body) = instance.sign_in_from(home, "owner", PASSWORD).await;
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS, "{body}");
    assert_eq!(code_of(&body), "auth.too_many_attempts");
    let retry_after = body["errors"][0]["retry_after"]
        .as_u64()
        .expect("retry_after");
    assert!((1..=5).contains(&retry_after), "{retry_after}");
    assert_eq!(
        response.headers()[header::RETRY_AFTER],
        retry_after.to_string().as_str()
    );
    assert!(response.headers().get(header::SET_COOKIE).is_none());

    let (response, _) = instance
        .sign_in_from("203.0.113.8", "owner", PASSWORD)
        .await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT, "another IP");

    tokio::time::sleep(Duration::from_secs(5)).await;
    let (response, _) = instance.sign_in_from(home, "owner", PASSWORD).await;
    assert_eq!(
        response.status(),
        StatusCode::NO_CONTENT,
        "the wait is over"
    );
    let (response, _) = instance
        .sign_in_from(home, "owner", "wrong password, long enough")
        .await;
    assert_eq!(
        response.status(),
        StatusCode::UNAUTHORIZED,
        "the right password started the count over"
    );
}

#[tokio::test]
async fn a_name_no_user_can_have_is_refused_and_leaves_nothing() {
    let instance = Instance::with_owner().await;
    let long = "a".repeat(65);
    for user in ["", "  ", &long, "own\u{1b}er", "owner\u{202e}", "\nowner"] {
        for kind in ["session", "api_key"] {
            let body = json!({ "user": user, "password": PASSWORD, "kind": kind, "name": "nas" });
            let (response, body) = instance
                .send(post("/api/v1/auth/login", Some(ORIGIN), &body))
                .await;
            assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{user:?}");
            assert_eq!(code_of(&body), "request.invalid", "{user:?}");
            assert_eq!(body["errors"][0]["field"], "user", "{user:?}");
        }
    }
    assert_eq!(
        format!("{:?}", instance.state.failed_sign_ins()),
        format!("{:?}", FailedSignIns::default()),
        "as empty as a new one"
    );
    // The longest name a user can have is looked up, and counts.
    let (response, _) = instance.sign_in(&long[1..], PASSWORD).await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn hanging_up_does_not_stop_a_wrong_password_from_counting() {
    const CHECKING: &str = "checking: true";
    async fn until(is_so: impl Fn() -> bool) {
        while !is_so() {
            tokio::task::yield_now().await;
        }
    }
    let instance = Instance::with_owner().await;
    let cookie = instance.session().await;
    let wrong = "wrong password, long enough";
    let login = json!({ "user": "owner", "password": wrong, "kind": "session" });
    let body = change(wrong, "a brand new password");
    let state = &instance.state;
    // Dropped while its password is being checked, as when a client leaves.
    tokio::select! {
        biased;
        () = until(|| format!("{:?}", state.failed_sign_ins()).contains(CHECKING)) => {}
        _ = instance.send(post("/api/v1/auth/login", Some(ORIGIN), &login)) => {
            panic!("answered before it could leave");
        }
    }
    tokio::select! {
        biased;
        () = until(|| format!("{:?}", state.reauthentications()).contains(CHECKING)) => {}
        _ = instance.change_password(&cookie, &body) => {
            panic!("answered before it could leave");
        }
    }

    until(|| {
        !format!("{:?}", state.failed_sign_ins()).contains(CHECKING)
            && !format!("{:?}", state.reauthentications()).contains(CHECKING)
    })
    .await;
    let (response, body) = instance.sign_in("owner", PASSWORD).await;
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS, "{body}");
    let (response, body) = instance
        .change_password(&cookie, &change(PASSWORD, "a brand new password"))
        .await;
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS, "{body}");
}

#[tokio::test]
async fn waits_and_locks_answer_before_any_hashing() {
    let instance = Instance::with_owner().await;
    // Checking any password against this answers 500.
    sqlx::query("UPDATE users SET password_hash = 'not a hash'")
        .execute(&mut instance.database().await)
        .await
        .expect("break the hash");
    instance.lock_sign_in("owner", "198.51.100.1");
    let (response, body) = instance
        .sign_in_from("198.51.100.1", "owner", PASSWORD)
        .await;
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(code_of(&body), "auth.locked");
    let retry_after = body["errors"][0]["retry_after"]
        .as_u64()
        .expect("retry_after");
    assert!((890..=900).contains(&retry_after), "{retry_after}");
    let (response, _) = instance
        .sign_in_from("198.51.100.2", "owner", PASSWORD)
        .await;
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
}

#[tokio::test]
async fn refused_requests_count_no_failure() {
    let instance = Instance::with_owner().await;
    let (response, _) = instance.sign_in("  ", PASSWORD).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST, "an empty name");
    let body = json!({ "user": "owner", "password": "wrong", "kind": "session" });
    let (response, _) = instance
        .send(post(
            "/api/v1/auth/login",
            Some("https://evil.example"),
            &body,
        ))
        .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN, "cross-site");
    let (response, _) = instance.sign_in("owner", PASSWORD).await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT, "nothing counted");
}

#[tokio::test]
async fn ten_failures_from_one_ip_block_it_for_every_name() {
    let instance = Instance::with_owner().await;
    let client = "192.0.2.50";
    for n in 0..10 {
        let (response, _) = instance
            .sign_in_from(client, &format!("guess{n}"), PASSWORD)
            .await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "guess{n}");
    }
    let (response, body) = instance.sign_in_from(client, "owner", PASSWORD).await;
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(code_of(&body), "auth.too_many_attempts");
    assert_eq!(body["errors"][0]["retry_after"], 900);
    let (response, _) = instance.sign_in_from("192.0.2.51", "owner", PASSWORD).await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT, "another IP");
}

#[tokio::test]
async fn sign_in_checks_the_body_then_the_origin() {
    let instance = Instance::with_owner().await;
    let login = json!({ "user": "owner", "password": PASSWORD, "kind": "session" });
    let (response, body) = instance
        .send(post(
            "/api/v1/auth/login",
            Some("https://evil.example"),
            &login,
        ))
        .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(code_of(&body), "request.origin_invalid");

    let malformed = json!({ "user": "owner", "password": PASSWORD, "kind": "oidc" });
    let (response, body) = instance
        .send(post("/api/v1/auth/login", None, &malformed))
        .await;
    assert_eq!(
        response.status(),
        StatusCode::BAD_REQUEST,
        "the body is read first"
    );
    assert_eq!(body["errors"][0]["field"], "kind");

    let empty = json!({ "user": "   ", "password": PASSWORD, "kind": "session" });
    let (response, body) = instance
        .send(post("/api/v1/auth/login", Some(ORIGIN), &empty))
        .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(code_of(&body), "request.invalid");
    assert_eq!(body["errors"][0]["field"], "user");
}

#[tokio::test]
async fn a_hash_with_old_parameters_is_replaced_on_sign_in() {
    let instance = Instance::with_owner().await;
    let old = {
        use argon2::{Algorithm, Argon2, Params, Version, password_hash::PasswordHasher};
        let params = Params::new(8 * 1024, 1, 1, None).expect("params");
        Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
            .hash_password(PASSWORD.as_bytes())
            .expect("hash")
            .to_string()
    };
    let mut database = instance.database().await;
    sqlx::query("UPDATE users SET password_hash = ?")
        .bind(&old)
        .execute(&mut database)
        .await
        .expect("set an old hash");
    let (response, _) = instance.sign_in("owner", PASSWORD).await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let stored: String = sqlx::query_scalar("SELECT password_hash FROM users")
        .fetch_one(&mut database)
        .await
        .expect("hash");
    assert!(
        stored.starts_with("$argon2id$v=19$m=19456,t=2,p=1$"),
        "{stored}"
    );
}

#[tokio::test]
async fn signing_out_revokes_the_session_and_clears_the_browser() {
    let instance = Instance::with_owner().await;
    let (response, _) = instance.sign_in("owner", PASSWORD).await;
    let cookie = session_cookie(&response);
    let logout = Request::post("/api/v1/auth/logout")
        .header(header::COOKIE, &cookie)
        .header(header::ORIGIN, ORIGIN)
        .body(Body::empty())
        .expect("request");
    let (response, _) = instance.send(logout).await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let set_cookie = response.headers()[header::SET_COOKIE]
        .to_str()
        .expect("text");
    assert!(set_cookie.contains("Max-Age=0"), "{set_cookie}");
    assert_eq!(response.headers()["clear-site-data"], "\"cache\"");

    let (response, _) = instance.send(get_with_cookie("/api/v1/me", &cookie)).await;
    assert_eq!(
        response.status(),
        StatusCode::UNAUTHORIZED,
        "the session is gone"
    );
}

#[tokio::test]
async fn the_server_reports_its_version_limits_and_retention_to_signed_in_users() {
    let instance = Instance::with_owner().await;
    let (response, _) = instance.sign_in("owner", PASSWORD).await;
    let cookie = session_cookie(&response);
    let (response, body) = instance
        .send(get_with_cookie("/api/v1/server", &cookie))
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        body,
        json!({
            "version": env!("CARGO_PKG_VERSION"),
            "max_upload_size": UploadLimits::default().max_upload_size,
            "uploads_per_user": Limits::default().uploads_per_user,
            "trash_retention_days": RETENTION_DAYS,
        })
    );
}

#[tokio::test]
async fn the_openapi_document_is_served_to_a_session_and_to_a_key() {
    let instance = Instance::with_owner().await;
    let committed: Value =
        serde_json::from_str(include_str!("../openapi.json")).expect("the committed document");
    for credential in [instance.session().await, instance.api_key().await] {
        let request = with_credential(Request::get("/api/v1/openapi.json"), &credential)
            .body(Body::empty())
            .expect("request");
        let (response, body) = instance.send(request).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
        assert_eq!(body, committed);
    }
}

#[tokio::test]
async fn resetting_the_owner_password_revokes_every_owner_token() {
    let instance = Instance::with_owner().await;
    let (response, _) = instance.sign_in("owner", PASSWORD).await;
    let cookie = session_cookie(&response);
    let new_password = "a brand new owner password";
    let hash = instance
        .state
        .hasher()
        .hash(new_password)
        .await
        .expect("hash");
    instance
        .state
        .repository()
        .reset_owner_password(&hash)
        .await
        .expect("reset");
    let (response, _) = instance.send(get_with_cookie("/api/v1/me", &cookie)).await;
    assert_eq!(
        response.status(),
        StatusCode::UNAUTHORIZED,
        "sessions revoked"
    );
    assert_eq!(
        instance.sign_in("owner", PASSWORD).await.0.status(),
        StatusCode::UNAUTHORIZED
    );
    // From another IP: the old password just counted a failure on this one.
    assert_eq!(
        instance
            .sign_in_from("198.51.100.9", "owner", new_password)
            .await
            .0
            .status(),
        StatusCode::NO_CONTENT
    );
}

#[tokio::test]
async fn the_recovery_command_says_that_locks_stay() {
    let instance = Instance::with_owner().await;
    let token_file = instance.data.join("codec.token");
    fs::write(&token_file, "a".repeat(64)).expect("write the token");
    let config = instance.data.join("kura.toml");
    fs::write(
        &config,
        format!(
            "public_url = {ORIGIN:?}\ndata_dir = {:?}\n[workers.codec]\ntoken_file = {token_file:?}\n",
            instance.data
        ),
    )
    .expect("write the configuration");
    let new_password = "a brand new owner password";
    let mut command = Command::new(env!("CARGO_BIN_EXE_api"))
        .arg("--config")
        .arg(&config)
        .arg("reset-owner-password")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("run it");
    writeln!(command.stdin.take().expect("its input"), "{new_password}").expect("type it");
    let output = command.wait_with_output().expect("its output");
    let log = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{log}");
    assert!(
        log.contains("sign-in waits and locks are not cleared: restart api to clear them"),
        "{log}"
    );
    let (response, _) = instance.sign_in("owner", new_password).await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn recovery_opens_only_an_existing_database() {
    let instance = Instance::with_owner().await;
    let recovery = Repository::open_for_recovery(&instance.data)
        .await
        .expect("open");
    let hash = instance
        .state
        .hasher()
        .hash("a recovered owner password")
        .await
        .expect("hash");
    recovery.reset_owner_password(&hash).await.expect("reset");
    recovery.close().await;
    assert_eq!(
        instance
            .sign_in("owner", "a recovered owner password")
            .await
            .0
            .status(),
        StatusCode::NO_CONTENT
    );
    let missing =
        std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("none-{}", Id::generate()));
    assert!(
        Repository::open_for_recovery(&missing).await.is_err(),
        "nothing is created"
    );
    assert!(!missing.join("db/kura.sqlite").exists());
}

#[tokio::test]
async fn resetting_before_setup_says_there_is_no_owner() {
    let instance = Instance::new().await;
    let result = instance.state.repository().reset_owner_password("x").await;
    assert!(
        matches!(result, Err(api::repository::ResetOwnerError::NoOwner)),
        "{result:?}"
    );
}

const NEW_PASSWORD: &str = "a brand new owner password";
const WRONG: &str = "wrong password, long enough";

#[tokio::test]
async fn changing_the_password_ends_the_other_sessions_and_keeps_the_keys() {
    let instance = Instance::with_owner().await;
    let current = instance.session().await;
    let other = instance.session().await;
    let key = instance.api_key().await;
    let mut current_stream = instance.open_stream(&current).await;
    let mut other_stream = instance.open_stream(&other).await;

    let (response, body) = instance
        .change_password(&current, &change(PASSWORD, NEW_PASSWORD))
        .await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT, "{body}");
    assert!(response.headers().get(header::SET_COOKIE).is_none());

    assert!(instance.is_valid(&current).await, "the one that asked");
    assert!(!instance.is_valid(&other).await, "another session");
    assert!(instance.is_valid(&key).await, "an API key");
    assert!(ends(&mut other_stream).await, "the ended session's stream");
    assert!(!ends(&mut current_stream).await, "the current one's");

    let (response, _) = instance
        .sign_in_from("198.51.100.1", "owner", PASSWORD)
        .await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "the old one");
    let (response, _) = instance
        .sign_in_from("198.51.100.2", "owner", NEW_PASSWORD)
        .await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT, "the new one");
}

#[tokio::test]
async fn revoking_the_keys_spares_the_one_that_asked() {
    let instance = Instance::with_owner().await;
    let session = instance.session().await;
    let (key, other_key) = (instance.api_key().await, instance.api_key().await);
    let (response, body) = instance
        .change_password(&key, &change_revoking_keys(PASSWORD, NEW_PASSWORD))
        .await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT, "{body}");
    assert!(instance.is_valid(&key).await, "the key that asked");
    assert!(!instance.is_valid(&other_key).await, "another key");
    assert!(!instance.is_valid(&session).await, "a session");
}

#[tokio::test]
async fn changing_the_password_leaves_other_users_signed_in() {
    let instance = Instance::with_owner().await;
    let current = instance.session().await;
    let other = Secret::generate();
    let mut database = instance.database().await;
    let user_id = Id::generate();
    sqlx::query(
        "INSERT INTO users (id, name, name_key, password_hash, created_at)
         VALUES (?, 'other', 'other', 'x', 0)",
    )
    .bind(user_id.as_bytes().as_slice())
    .execute(&mut database)
    .await
    .expect("insert a user");
    sqlx::query(
        "INSERT INTO tokens (id, user_id, kind, secret_hash, name, created_at, last_used_at)
         VALUES (?, ?, 'api_key', ?, 'nas', 0, 0)",
    )
    .bind(Id::generate().as_bytes().as_slice())
    .bind(user_id.as_bytes().as_slice())
    .bind(other.hash().as_slice())
    .execute(&mut database)
    .await
    .expect("insert an API key");
    let (response, _) = instance
        .change_password(&current, &change_revoking_keys(PASSWORD, NEW_PASSWORD))
        .await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert!(
        instance
            .is_valid(&format!("Bearer {}", other.expose()))
            .await
    );
}

#[tokio::test]
async fn a_password_change_checks_the_form_then_the_password_then_that_it_differs() {
    let instance = Instance::with_owner().await;
    let session = instance.session().await;
    let long = "p".repeat(129);
    // None of these spends a password attempt.
    for (body, code, field) in [
        (
            json!({ "current_password": WRONG, "new": NEW_PASSWORD }),
            "request.invalid",
            None,
        ),
        (
            change(WRONG, "too short"),
            "user.password_too_short",
            Some("new"),
        ),
        (change(WRONG, &long), "user.password_too_long", Some("new")),
    ] {
        let (response, answer) = instance.change_password(&session, &body).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{code}");
        assert_eq!(code_of(&answer), code);
        assert_eq!(answer["errors"][0]["field"].as_str(), field, "{code}");
    }
    let (response, answer) = instance
        .change_password(&session, &change(PASSWORD, PASSWORD))
        .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(code_of(&answer), "user.password_unchanged");
    assert_eq!(answer["errors"][0]["field"], "new");

    let (response, answer) = instance
        .change_password(&session, &change(WRONG, WRONG))
        .await;
    assert_eq!(
        response.status(),
        StatusCode::FORBIDDEN,
        "a wrong password wins over an unchanged one"
    );
    assert_eq!(code_of(&answer), "auth.wrong_password");
    assert_eq!(answer["errors"][0]["field"], "current_password");
}

#[tokio::test]
async fn a_wrong_current_password_changes_nothing() {
    let instance = Instance::with_owner().await;
    let session = instance.session().await;
    let (other, key) = (instance.session().await, instance.api_key().await);
    let (response, _) = instance
        .change_password(&session, &change_revoking_keys(WRONG, NEW_PASSWORD))
        .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    for credential in [&session, &other, &key] {
        assert!(instance.is_valid(credential).await, "{credential}");
    }
    instance.session().await;
}

#[tokio::test]
async fn wrong_current_passwords_wait_apart_from_sign_ins() {
    let instance = Instance::with_owner().await;
    let session = instance.session().await;
    let home = "203.0.113.7";
    let right = change(PASSWORD, NEW_PASSWORD);

    // A failed sign-in never makes a re-authentication wait.
    let (response, _) = instance.sign_in_from(home, "owner", WRONG).await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let (response, _) = instance
        .change_password_from(home, &session, &change(WRONG, NEW_PASSWORD))
        .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    let other = instance.session().await;
    let (response, body) = instance.change_password_from(home, &other, &right).await;
    assert_eq!(
        response.status(),
        StatusCode::TOO_MANY_REQUESTS,
        "with another session too"
    );
    assert_eq!(code_of(&body), "auth.too_many_attempts");
    let retry_after = body["errors"][0]["retry_after"]
        .as_u64()
        .expect("retry_after");
    assert!((1..=5).contains(&retry_after), "{retry_after}");
    assert_eq!(
        response.headers()[header::RETRY_AFTER],
        retry_after.to_string().as_str()
    );

    // Nor does a wrong current password make a sign-in wait.
    let clean = "203.0.113.8";
    let (response, _) = instance
        .change_password_from(clean, &session, &change(WRONG, NEW_PASSWORD))
        .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let (response, _) = instance.sign_in_from(clean, "owner", PASSWORD).await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);

    tokio::time::sleep(Duration::from_secs(5)).await;
    let (response, body) = instance.change_password_from(home, &session, &right).await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT, "{body}");
}

#[tokio::test]
async fn five_wrong_passwords_in_a_row_revoke_the_token() {
    let instance = Instance::with_owner().await;
    let other = instance.session().await;
    // One IP each, so no wait comes in between.
    for (network, credential) in [
        ("192.0.2", instance.session().await),
        ("198.51.100", instance.api_key().await),
    ] {
        let mut stream = instance.open_stream(&credential).await;
        for n in 1..=5 {
            assert!(instance.is_valid(&credential).await, "before {n}");
            let (response, body) = instance
                .change_password_from(
                    &format!("{network}.{n}"),
                    &credential,
                    &change(WRONG, NEW_PASSWORD),
                )
                .await;
            assert_eq!(response.status(), StatusCode::FORBIDDEN, "wrong {n}");
            assert_eq!(code_of(&body), "auth.wrong_password", "wrong {n}");
        }
        assert!(!instance.is_valid(&credential).await, "revoked");
        assert!(ends(&mut stream).await, "with its event stream");
    }
    assert!(instance.is_valid(&other).await, "only the one that asked");
}

#[tokio::test]
async fn a_request_held_back_buys_no_guess_once_its_token_is_revoked() {
    let instance = Instance::with_owner().await;
    // Not even the right password is told apart.
    for password in [WRONG, PASSWORD] {
        let session = instance.session().await;
        let (authenticated, is_authenticated) = oneshot::channel();
        let (send_body, body_sent) = oneshot::channel();
        let body = Bytes::from(change(password, NEW_PASSWORD).to_string());
        // Read only once the request is authenticated.
        let body = Body::from_stream(stream::once(async move {
            authenticated.send(()).expect("the test waits");
            body_sent.await.expect("the test sends it");
            Ok::<_, Infallible>(body)
        }));
        let request = with_credential(Request::post("/api/v1/me/password"), &session)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ORIGIN, ORIGIN)
            .body(body)
            .expect("request");
        let answer = tokio::spawn(instance.app().oneshot(request));
        is_authenticated.await.expect("it asks for the body");
        let (response, _) = instance
            .send(
                with_credential(Request::post("/api/v1/auth/logout"), &session)
                    .header(header::ORIGIN, ORIGIN)
                    .body(Body::empty())
                    .expect("request"),
            )
            .await;
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        send_body.send(()).expect("the request waits");

        let response = answer.await.expect("no panic").expect("infallible");
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        let cookie = response.headers()[header::SET_COOKIE]
            .to_str()
            .expect("text");
        assert!(cookie.contains("Max-Age=0"), "{cookie}");
        assert_eq!(
            format!("{:?}", instance.state.reauthentications()),
            format!("{:?}", Reauthentications::default()),
            "nothing was counted"
        );
    }
    instance.session().await;
}

#[tokio::test]
async fn the_right_password_works_for_all_who_bring_its_rehash_at_once() {
    let instance = Instance::with_owner().await;
    let session = instance.session().await;
    // As stored by a release with other parameters.
    let old = Params::new(8 * 1024, 1, 1, None).expect("parameters");
    let old = Argon2::new(Algorithm::Argon2id, Version::V0x13, old)
        .hash_password(PASSWORD.as_bytes())
        .expect("hash")
        .to_string();
    let mut database = instance.database().await;
    sqlx::query("UPDATE users SET password_hash = ?")
        .bind(&old)
        .execute(&mut database)
        .await
        .expect("store the old hash");
    // Holds the one writer, so all of them check the password against the old
    // hash before the first one stores its own.
    let writing = database
        .begin_with("BEGIN IMMEDIATE")
        .await
        .expect("take the writer");
    let key = json!({ "name": "nas", "current_password": PASSWORD });
    let new_key = with_credential(Request::post("/api/v1/tokens"), &session)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ORIGIN, ORIGIN)
        .body(Body::from(key.to_string()))
        .expect("request");
    let (first, second, key, ()) = tokio::join!(
        instance.sign_in_from("198.51.100.1", "owner", PASSWORD),
        instance.sign_in_from("198.51.100.2", "owner", PASSWORD),
        instance.send(new_key),
        async {
            tokio::time::sleep(Duration::from_secs(1)).await;
            writing.commit().await.expect("commit");
        }
    );
    assert_eq!(first.0.status(), StatusCode::NO_CONTENT, "{}", first.1);
    assert_eq!(second.0.status(), StatusCode::NO_CONTENT, "{}", second.1);
    assert_eq!(key.0.status(), StatusCode::CREATED, "{}", key.1);
    let stored: String = sqlx::query_scalar("SELECT password_hash FROM users")
        .fetch_one(&mut database)
        .await
        .expect("the hash");
    assert_ne!(stored, old, "with the release's parameters");
}

/// A log kept in memory.
#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl Write for Log {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().expect("lock poisoned").write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn re_authentication_locks_and_revocations_are_logged_without_the_password() {
    let instance = Instance::with_owner().await;
    let session = instance.session().await;
    let (user, token): (Vec<u8>, Vec<u8>) =
        sqlx::query_as("SELECT user_id, id FROM tokens ORDER BY id DESC LIMIT 1")
            .fetch_one(&mut instance.database().await)
            .await
            .expect("the session");
    let id = |bytes: Vec<u8>| Id::from_bytes(bytes.try_into().expect("16 bytes"));
    let (user, token) = (id(user), id(token));
    // Two wrong passwords from one IP and two from others, their waits over.
    let ago = |seconds| {
        Instant::now()
            .checked_sub(Duration::from_secs(seconds))
            .expect("the machine started before")
    };
    for (client, at) in [
        ("203.0.113.7", ago(120)),
        ("203.0.113.7", ago(60)),
        ("192.0.2.1", ago(60)),
        ("192.0.2.2", ago(60)),
    ] {
        let failure = instance
            .state
            .reauthentications()
            .begin(user, token, client.parse().expect("an address"), at)
            .expect("the wait is over")
            .failed(at);
        assert!(!failure.revoke_token);
    }

    let log = Log::default();
    let writer = log.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(move || writer.clone())
        .with_ansi(false)
        .finish();
    // With only one subscriber, the first thread to reach a log line decides for
    // all whether it is logged: a test without one would silence it.
    let _second = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());
    // The runtime has one thread, so it also covers the check's own task.
    let logging = tracing::subscriber::set_default(subscriber);
    let (response, _) = instance
        .change_password_from("203.0.113.7", &session, &change(WRONG, NEW_PASSWORD))
        .await;
    drop(logging);
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let log = String::from_utf8(log.0.lock().expect("lock poisoned").clone()).expect("text");
    let line = |text: &str| {
        log.lines()
            .find(|line| line.contains(text))
            .unwrap_or_else(|| panic!("{text}: {log}"))
    };
    let locked = line("re-authentication locked");
    let revoked = line("a token was revoked after 5 wrong passwords in a row");
    for part in ["WARN", "name=Owner", "client=203.0.113.7"] {
        assert!(locked.contains(part), "{part}: {locked}");
        assert!(revoked.contains(part), "{part}: {revoked}");
    }
    assert!(locked.contains("minutes=15"), "{locked}");
    assert!(revoked.contains(&format!("token={token}")), "{revoked}");
    assert!(!log.contains(WRONG), "{log}");
}

#[tokio::test]
async fn a_change_whose_token_or_password_is_no_longer_current_does_nothing() {
    let instance = Instance::with_owner().await;
    instance.session().await;
    let mut database = instance.database().await;
    let (user, token, hash): (Vec<u8>, Vec<u8>, String) = sqlx::query_as(
        "SELECT u.id, t.id, u.password_hash FROM users u JOIN tokens t ON t.user_id = u.id",
    )
    .fetch_one(&mut database)
    .await
    .expect("a session");
    let id = |bytes: Vec<u8>| Id::from_bytes(bytes.try_into().expect("16 bytes"));
    let (user_id, token_id) = (id(user), id(token));
    let valid = PasswordChange {
        user_id,
        token_id,
        current_hash: &hash,
        new_hash: "new",
        revoke_keys: true,
        now: 0,
    };
    let repository = instance.state.repository();
    for (change, outcome) in [
        (
            PasswordChange {
                token_id: Id::generate(),
                ..valid
            },
            PasswordChanged::Unauthorized,
        ),
        (
            PasswordChange {
                current_hash: "an older one",
                ..valid
            },
            PasswordChanged::Stale,
        ),
    ] {
        let changed = repository.change_password(change).await.expect("change");
        assert_eq!(changed, outcome);
    }
    let (stored, tokens): (String, i64) =
        sqlx::query_as("SELECT password_hash, (SELECT COUNT(*) FROM tokens) FROM users")
            .fetch_one(&mut database)
            .await
            .expect("the user");
    assert_eq!((stored, tokens), (hash, 2), "setup's session and this one");

    let rehashed = repository
        .replace_password_hash(user_id, "an older one", "its rehash")
        .await
        .expect("replace");
    assert!(!rehashed, "a rehash never undoes a change");
    let session = repository
        .create_session(NewSession {
            id: Id::generate(),
            user_id,
            secret_hash: &Secret::generate().hash(),
            name: "Firefox on Linux",
            now: 0,
            expires_at: i64::MAX,
            keep: 10,
            password_hash: Some("an older one"),
        })
        .await
        .expect("create");
    assert_eq!(session, None, "nor does the old password sign in");
}

/// The public list of design/security.md (0.1 routes).
const PUBLIC: [(&str, &str); 4] = [
    ("GET", "/health"),
    ("GET", "/api/v1/setup"),
    ("POST", "/api/v1/setup"),
    ("POST", "/api/v1/auth/login"),
];

#[tokio::test]
async fn every_route_outside_the_public_list_needs_a_token() {
    let instance = Instance::with_owner().await;
    let document = ApiDoc::openapi();
    let mut checked = 0;
    for (path, item) in &document.paths.paths {
        let operations = [
            ("GET", item.get.is_some()),
            ("POST", item.post.is_some()),
            ("PUT", item.put.is_some()),
            ("PATCH", item.patch.is_some()),
            ("DELETE", item.delete.is_some()),
        ];
        for (method, present) in operations {
            if !present || PUBLIC.contains(&(method, path.as_str())) {
                continue;
            }
            let request = Request::builder()
                .method(Method::from_bytes(method.as_bytes()).expect("method"))
                .uri(path)
                .header(header::ORIGIN, ORIGIN)
                .body(Body::empty())
                .expect("request");
            let (response, _) = instance.send(request).await;
            assert_eq!(
                response.status(),
                StatusCode::UNAUTHORIZED,
                "{method} {path}"
            );
            checked += 1;
        }
    }
    assert!(checked >= 3, "the protected routes were found: {checked}");
}
