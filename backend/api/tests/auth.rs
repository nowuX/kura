//! The authentication layer through the real router: credentials, the CSRF
//! `Origin` check, invalid cookies, expiry, the hourly touch and eviction.

use std::path::PathBuf;

use api::{
    accounts::{
        auth::{Auth, now_ms, protect},
        token::Secret,
    },
    app::{AppState, Settings, with_layers},
    repository::{NewSession, NewUser, Repository},
};
use axum::{
    Router,
    body::Body,
    routing::{get, post},
};
use common::{
    config::{DEFAULT_TRASH_RETENTION_DAYS, Limits, PublicUrl, UploadLimits},
    id::Id,
    storage::Store,
};
use http::{Request, Response, StatusCode, header};
use http_body_util::BodyExt;
use sqlx::{Connection, SqliteConnection, sqlite::SqliteConnectOptions};
use tower::ServiceExt;

const ORIGIN: &str = "https://photos.example.com";
const COOKIE: &str = "__Host-kura_session";
const DAY_MS: i64 = 24 * 60 * 60 * 1000;

struct Instance {
    state: AppState,
    data: PathBuf,
    owner: Id,
}

impl Instance {
    async fn new(limits: Limits) -> Self {
        let data = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("auth-{}", Id::generate()));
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
        Self {
            state: AppState::new(repository, Store::new(data.clone()), settings, None),
            data,
            owner,
        }
    }

    /// A session last used `age_ms` ago that expires `expires_in_ms` from now.
    async fn session(&self, age_ms: i64, expires_in_ms: i64) -> (Secret, Id) {
        let secret = Secret::generate();
        let id = Id::generate();
        let now = now_ms();
        self.state
            .repository()
            .create_session(NewSession {
                id,
                user_id: self.owner,
                secret_hash: &secret.hash(),
                name: "Firefox on Linux",
                now: now - age_ms,
                expires_at: now + expires_in_ms,
                keep: self.state.limits().sessions_per_user,
                password_hash: None,
            })
            .await
            .expect("create a session");
        (secret, id)
    }

    async fn fresh_session(&self) -> Secret {
        self.session(0, 30 * DAY_MS).await.0
    }

    fn app(&self) -> Router {
        let protected = protect(
            Router::new()
                .route(
                    "/whoami",
                    get(|auth: Auth| async move { auth.user_id.to_string() }),
                )
                .route(
                    "/write",
                    post(|auth: Auth| async move { auth.user_id.to_string() }),
                ),
            self.state.clone(),
        );
        let public = Router::new().route("/open", get(|_auth: Auth| async { "unreachable" }));
        with_layers(public.merge(protected), self.state.clone())
    }

    async fn send(&self, request: Request<Body>) -> (Response<Body>, String) {
        let response = self
            .app()
            .oneshot(request)
            .await
            .expect("the router never fails");
        let (parts, body) = response.into_parts();
        let bytes = body.collect().await.expect("body").to_bytes();
        (
            Response::from_parts(parts, Body::empty()),
            String::from_utf8_lossy(&bytes).into_owned(),
        )
    }

    /// How many token rows have this id (0 or 1).
    async fn token_count(&self, id: Id) -> i64 {
        let options = SqliteConnectOptions::new().filename(self.data.join("db/kura.sqlite"));
        let mut connection = SqliteConnection::connect_with(&options)
            .await
            .expect("connect");
        sqlx::query_scalar("SELECT COUNT(*) FROM tokens WHERE id = ?")
            .bind(id.as_bytes().as_slice())
            .fetch_one(&mut connection)
            .await
            .expect("count")
    }

    /// The `(last_used_at, expires_at)` stored for a token.
    async fn token_times(&self, id: Id) -> (i64, Option<i64>) {
        let options = SqliteConnectOptions::new().filename(self.data.join("db/kura.sqlite"));
        let mut connection = SqliteConnection::connect_with(&options)
            .await
            .expect("connect");
        sqlx::query_as("SELECT last_used_at, expires_at FROM tokens WHERE id = ?")
            .bind(id.as_bytes().as_slice())
            .fetch_one(&mut connection)
            .await
            .expect("token row")
    }
}

fn get_with(header_name: &str, value: &str) -> Request<Body> {
    Request::get("/whoami")
        .header(header_name, value)
        .body(Body::empty())
        .expect("request")
}

fn cookie(secret: &Secret) -> String {
    format!("{COOKIE}={}", secret.expose())
}

fn bearer(secret: &Secret) -> String {
    format!("Bearer {}", secret.expose())
}

fn assert_cleared(response: &Response<Body>) {
    let set_cookie = response.headers()[header::SET_COOKIE]
        .to_str()
        .expect("text");
    assert!(
        set_cookie.starts_with(&format!("{COOKIE}=;")),
        "{set_cookie}"
    );
    assert!(set_cookie.contains("Max-Age=0"), "{set_cookie}");
    assert_eq!(
        response.headers()["clear-site-data"],
        "\"cache\"",
        "the cache is cleared"
    );
}

#[tokio::test]
async fn no_credentials_are_a_bare_401() {
    let instance = Instance::new(Limits::default()).await;
    let request = Request::get("/whoami")
        .body(Body::empty())
        .expect("request");
    let (response, body) = instance.send(request).await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert!(body.is_empty(), "{body}");
    assert!(response.headers().get(header::SET_COOKIE).is_none());
}

#[tokio::test]
async fn a_bearer_token_authenticates() {
    let instance = Instance::new(Limits::default()).await;
    let secret = instance.fresh_session().await;
    for value in [bearer(&secret), format!("bearer {}", secret.expose())] {
        let (response, body) = instance.send(get_with("authorization", &value)).await;
        assert_eq!(response.status(), StatusCode::OK, "{value}");
        assert_eq!(body, instance.owner.to_string());
    }
}

#[tokio::test]
async fn a_bad_bearer_token_is_401_without_touching_cookies() {
    let instance = Instance::new(Limits::default()).await;
    for value in [
        "Bearer nope",
        "Basic dXNlcjpwYXNz",
        &bearer(&Secret::generate()),
    ] {
        let (response, _) = instance.send(get_with("authorization", value)).await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{value}");
        assert!(
            response.headers().get(header::SET_COOKIE).is_none(),
            "{value}"
        );
        assert!(
            response.headers().get("clear-site-data").is_none(),
            "{value}"
        );
    }
}

#[tokio::test]
async fn a_session_cookie_authenticates_reads() {
    let instance = Instance::new(Limits::default()).await;
    let secret = instance.fresh_session().await;
    let (response, body) = instance.send(get_with("cookie", &cookie(&secret))).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(body, instance.owner.to_string());
}

fn write_request(cookie_value: &str, origin: Option<&str>) -> Request<Body> {
    let mut builder = Request::post("/write").header(header::COOKIE, cookie_value);
    if let Some(origin) = origin {
        builder = builder.header(header::ORIGIN, origin);
    }
    builder.body(Body::empty()).expect("request")
}

#[tokio::test]
async fn cookie_writes_need_this_sites_origin() {
    let instance = Instance::new(Limits::default()).await;
    let secret = instance.fresh_session().await;
    for origin in [
        None,
        Some("https://evil.example"),
        Some("null"),
        Some("https://photos.example.com:444"),
    ] {
        let (response, body) = instance.send(write_request(&cookie(&secret), origin)).await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{origin:?}");
        assert!(body.contains("request.origin_invalid"), "{body}");
    }
    let (response, _) = instance
        .send(write_request(&cookie(&secret), Some(ORIGIN)))
        .await;
    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn the_origin_is_checked_before_the_token() {
    let instance = Instance::new(Limits::default()).await;
    let unknown = cookie(&Secret::generate());
    let (response, _) = instance.send(write_request(&unknown, None)).await;
    assert_eq!(
        response.status(),
        StatusCode::FORBIDDEN,
        "no lookup for a cross-site write"
    );
}

#[tokio::test]
async fn an_invalid_cookie_is_cleared_with_the_cache() {
    let instance = Instance::new(Limits::default()).await;
    for value in [format!("{COOKIE}=garbage"), cookie(&Secret::generate())] {
        let (response, body) = instance.send(get_with("cookie", &value)).await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{value}");
        assert_eq!(body, "");
        assert_cleared(&response);
    }
}

#[tokio::test]
async fn the_bearer_header_wins_over_the_cookie_and_skips_the_origin_check() {
    let instance = Instance::new(Limits::default()).await;
    let secret = instance.fresh_session().await;
    let request = Request::post("/write")
        .header(header::AUTHORIZATION, bearer(&secret))
        .header(header::COOKIE, cookie(&Secret::generate()))
        .body(Body::empty())
        .expect("request");
    let (response, body) = instance.send(request).await;
    assert_eq!(response.status(), StatusCode::OK, "{body}");
    assert!(response.headers().get(header::SET_COOKIE).is_none());
}

#[tokio::test]
async fn a_bad_bearer_header_never_falls_back_to_the_cookie() {
    let instance = Instance::new(Limits::default()).await;
    let secret = instance.fresh_session().await;
    let request = Request::get("/whoami")
        .header(header::AUTHORIZATION, "Basic dXNlcjpwYXNz")
        .header(header::COOKIE, cookie(&secret))
        .body(Body::empty())
        .expect("request");
    let (response, _) = instance.send(request).await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert!(response.headers().get(header::SET_COOKIE).is_none());
    assert!(response.headers().get("clear-site-data").is_none());
}

#[tokio::test]
async fn two_origin_headers_are_refused() {
    let instance = Instance::new(Limits::default()).await;
    let secret = instance.fresh_session().await;
    let request = Request::post("/write")
        .header(header::COOKIE, cookie(&secret))
        .header(header::ORIGIN, ORIGIN)
        .header(header::ORIGIN, "https://evil.example")
        .body(Body::empty())
        .expect("request");
    let (response, _) = instance.send(request).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn an_expired_session_no_longer_works() {
    let instance = Instance::new(Limits::default()).await;
    let (secret, _) = instance.session(31 * DAY_MS, -1).await;
    let (response, _) = instance.send(get_with("cookie", &cookie(&secret))).await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_cleared(&response);
}

#[tokio::test]
async fn a_disabled_user_no_longer_authenticates() {
    let instance = Instance::new(Limits::default()).await;
    let secret = instance.fresh_session().await;
    let options = SqliteConnectOptions::new().filename(instance.data.join("db/kura.sqlite"));
    let mut connection = SqliteConnection::connect_with(&options)
        .await
        .expect("connect");
    sqlx::query("UPDATE users SET state = 'disabled'")
        .execute(&mut connection)
        .await
        .expect("disable");
    let (response, _) = instance
        .send(get_with("authorization", &bearer(&secret)))
        .await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn use_is_recorded_at_most_hourly_and_slides_the_expiry() {
    let instance = Instance::new(Limits::default()).await;
    let (stale, stale_id) = instance.session(2 * 60 * 60 * 1000, DAY_MS).await;
    let (recent, recent_id) = instance.session(10 * 60 * 1000, DAY_MS).await;
    let before_recent = instance.token_times(recent_id).await;

    let started = now_ms();
    instance.send(get_with("cookie", &cookie(&stale))).await;
    instance.send(get_with("cookie", &cookie(&recent))).await;

    let (last_used, expires_at) = instance.token_times(stale_id).await;
    assert!(last_used >= started, "the stale session was touched");
    let expires_at = expires_at.expect("a session expires");
    assert!(
        expires_at >= started + 30 * DAY_MS,
        "the expiry slid 30 days ahead"
    );
    assert_eq!(
        instance.token_times(recent_id).await,
        before_recent,
        "no write within the hour"
    );
}

#[tokio::test]
async fn a_new_session_ends_the_least_recently_used_past_the_limit() {
    let limits = Limits {
        sessions_per_user: 2,
        ..Limits::default()
    };
    let instance = Instance::new(limits).await;
    let (oldest, _) = instance.session(3_000, DAY_MS).await;
    let (middle, _) = instance.session(2_000, DAY_MS).await;
    let (newest, _) = instance.session(1_000, DAY_MS).await;
    let status = |secret: Secret| {
        let instance = &instance;
        async move {
            instance
                .send(get_with("cookie", &cookie(&secret)))
                .await
                .0
                .status()
        }
    };
    assert_eq!(status(oldest).await, StatusCode::UNAUTHORIZED, "ended");
    assert_eq!(status(middle).await, StatusCode::OK);
    assert_eq!(status(newest).await, StatusCode::OK);
}

#[tokio::test]
async fn expired_sessions_are_removed_without_counting_against_the_limit() {
    let limits = Limits {
        sessions_per_user: 2,
        ..Limits::default()
    };
    let instance = Instance::new(limits).await;
    let (expired, expired_id) = instance.session(40 * DAY_MS, -DAY_MS).await;
    let (older, _) = instance.session(2_000, DAY_MS).await;
    let (newer, _) = instance.session(1_000, DAY_MS).await;
    let status = |secret: Secret| {
        let instance = &instance;
        async move {
            instance
                .send(get_with("cookie", &cookie(&secret)))
                .await
                .0
                .status()
        }
    };
    assert_eq!(
        status(older).await,
        StatusCode::OK,
        "the expired one did not count"
    );
    assert_eq!(status(newer).await, StatusCode::OK);
    assert_eq!(status(expired).await, StatusCode::UNAUTHORIZED);
    assert_eq!(
        instance.token_count(expired_id).await,
        0,
        "the expired row is gone"
    );
}

#[tokio::test]
async fn an_api_key_is_touched_without_expiring_and_never_evicted() {
    let limits = Limits {
        sessions_per_user: 1,
        ..Limits::default()
    };
    let instance = Instance::new(limits).await;
    let key = Secret::generate();
    let key_id = Id::generate();
    let long_ago = now_ms() - 2 * 60 * 60 * 1000;
    let options = SqliteConnectOptions::new().filename(instance.data.join("db/kura.sqlite"));
    let mut connection = SqliteConnection::connect_with(&options)
        .await
        .expect("connect");
    sqlx::query(
        "INSERT INTO tokens (id, user_id, kind, secret_hash, name, created_at, last_used_at, expires_at)
         VALUES (?, ?, 'api_key', ?, 'kura-cli on nas', ?, ?, NULL)",
    )
    .bind(key_id.as_bytes().as_slice())
    .bind(instance.owner.as_bytes().as_slice())
    .bind(key.hash().as_slice())
    .bind(long_ago)
    .bind(long_ago)
    .execute(&mut connection)
    .await
    .expect("insert an API key");

    instance.fresh_session().await;
    instance.fresh_session().await;
    let started = now_ms();
    let (response, _) = instance
        .send(get_with("authorization", &bearer(&key)))
        .await;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "sessions never evict a key"
    );
    let (last_used, expires_at) = instance.token_times(key_id).await;
    assert!(last_used >= started, "touched");
    assert_eq!(expires_at, None, "an API key does not expire");
}

#[tokio::test]
async fn asking_for_auth_outside_the_layer_is_a_bug() {
    let instance = Instance::new(Limits::default()).await;
    let request = Request::get("/open").body(Body::empty()).expect("request");
    let (response, body) = instance.send(request).await;
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert!(body.contains("server.internal"), "{body}");
}

#[tokio::test]
async fn a_second_owner_is_refused() {
    let instance = Instance::new(Limits::default()).await;
    let second = instance
        .state
        .repository()
        .create_owner(NewUser {
            id: Id::generate(),
            name: "other",
            name_key: "other",
            password_hash: "x",
            now: now_ms(),
        })
        .await;
    assert!(
        matches!(second, Err(api::repository::CreateOwnerError::UsersExist)),
        "{second:?}"
    );
}
