//! Setup, sign-in, sign-out, `/me` and `/server` through the real router, and
//! the rule that every route outside the public list needs a token.

use std::{net::Ipv4Addr, path::PathBuf, time::Duration};

use api::{
    accounts::setup_code::SetupCode,
    app::{AppState, Settings, router},
    openapi::ApiDoc,
    repository::Repository,
};
use axum::{Router, body::Body};
use common::{
    config::{Limits, PublicUrl, UploadLimits},
    id::Id,
    storage::Store,
};
use http::{Method, Request, Response, StatusCode, header};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::{Connection, SqliteConnection, sqlite::SqliteConnectOptions};
use tower::ServiceExt;
use utoipa::OpenApi;

const ORIGIN: &str = "https://photos.example.com";
/// Not the default, so the configured value is the one used.
const RETENTION_DAYS: u32 = 7;
const PASSWORD: &str = "correct horse battery staple";
const FIREFOX: &str = "Mozilla/5.0 (X11; Linux x86_64; rv:140.0) Gecko/20100101 Firefox/140.0";

struct Instance {
    state: AppState,
    data: PathBuf,
    code: String,
}

impl Instance {
    async fn new() -> Self {
        let data = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("session-{}", Id::generate()));
        let repository = Repository::open(&data).await.expect("open the database");
        let settings = Settings {
            public_url: PublicUrl::parse(ORIGIN).expect("public_url"),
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
        Self {
            state: AppState::new(repository, Store::new(data.clone()), settings, Some(code)),
            data,
            code: text,
        }
    }

    /// An instance whose owner, "Owner", was created through setup.
    async fn with_owner() -> Self {
        let instance = Self::new().await;
        let (response, body) = instance
            .send(post(
                "/api/v1/setup",
                Some(ORIGIN),
                &instance.setup_body("Owner", PASSWORD),
            ))
            .await;
        assert_eq!(response.status(), StatusCode::NO_CONTENT, "{body}");
        instance
    }

    fn app(&self) -> Router {
        router(self.state.clone())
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
    sqlx::query("UPDATE users SET state = 'disabled'")
        .execute(&mut database)
        .await
        .expect("disable");
    let (response, body) = instance
        .sign_in_from("198.51.100.3", "owner", PASSWORD)
        .await;
    assert_eq!(
        response.status(),
        StatusCode::UNAUTHORIZED,
        "a disabled user"
    );
    assert_eq!(code_of(&body), "auth.invalid_credentials");

    // Every one of them counted, the right password of a disabled user too.
    for (client, user) in [
        ("198.51.100.1", "owner"),
        ("198.51.100.2", "nobody"),
        ("198.51.100.3", "owner"),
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

    let malformed = json!({ "user": "owner", "password": PASSWORD, "kind": "api_key" });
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
