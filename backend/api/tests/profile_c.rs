//! Profile C, plain HTTP on trusted networks, through the real router: its two
//! addresses, a session on each, and `421` for any other `Host`.

use std::{fs, net::SocketAddr, path::Path};

use api::{
    accounts::setup_code::SetupCode,
    app::{AppState, Settings, router},
    middleware::CONTENT_SECURITY_POLICY,
    repository::Repository,
    server,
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
use tower::ServiceExt;

const PUBLIC: &str = "100.100.1.1:8080";
const LAN: &str = "kura.local";
const PASSWORD: &str = "correct horse battery staple";

struct Instance {
    state: AppState,
    code: String,
}

impl Instance {
    /// Not set up yet, with a web build.
    async fn at(public_url: &str, lan_url: Option<&str>) -> Self {
        let root =
            Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("profile-c-{}", Id::generate()));
        let web_dir = root.join("web");
        fs::create_dir_all(&web_dir).expect("create the folders");
        fs::write(web_dir.join("index.html"), "<title>Kura</title>").expect("write the web");
        let data = root.join("data");
        let repository = Repository::open(&data).await.expect("open the database");
        let url = |text| PublicUrl::parse(text).expect("an address");
        let settings = Settings {
            public_url: url(public_url),
            lan_url: lan_url.map(url),
            trusted_proxies: vec![],
            upload_limits: UploadLimits::default(),
            limits: Limits::default(),
            trash_retention_days: DEFAULT_TRASH_RETENTION_DAYS,
            web_dir,
        };
        let code = SetupCode::generate();
        let text = code.expose();
        Self {
            state: AppState::new(repository, Store::new(data), settings, Some(code)),
            code: text,
        }
    }

    async fn profile_c() -> Self {
        Self::at(&format!("http://{PUBLIC}"), Some(&format!("http://{LAN}"))).await
    }

    async fn send(&self, request: Request<Body>) -> (Response<Body>, Value) {
        let response = router(self.state.clone())
            .oneshot(request)
            .await
            .expect("the router never fails");
        let (parts, body) = response.into_parts();
        let bytes = body.collect().await.expect("body").to_bytes();
        let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (Response::from_parts(parts, Body::empty()), json)
    }

    /// Creates the owner at `host` and returns the session's cookie.
    async fn set_up(&self, host: &str) -> String {
        let body = json!({ "code": self.code, "name": "Owner", "password": PASSWORD });
        let (response, body) = self.send(post(host, host, "/api/v1/setup", &body)).await;
        assert_eq!(response.status(), StatusCode::NO_CONTENT, "{body}");
        session_cookie(&response)
    }

    async fn sign_in(&self, host: &str, origin: &str) -> (Response<Body>, Value) {
        self.send(post(host, origin, "/api/v1/auth/login", &login()))
            .await
    }
}

fn login() -> Value {
    json!({ "user": "owner", "password": PASSWORD, "kind": "session" })
}

/// A request a page at `http://<origin>` sends to `host`.
fn post(host: &str, origin: &str, uri: &str, body: &Value) -> Request<Body> {
    Request::post(uri)
        .header(header::HOST, host)
        .header(header::ORIGIN, format!("http://{origin}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .expect("request")
}

fn with_cookie(mut request: Request<Body>, cookie: &str) -> Request<Body> {
    let value = cookie.parse().expect("a header value");
    request.headers_mut().insert(header::COOKIE, value);
    request
}

fn get(host: &str, uri: &str) -> Request<Body> {
    Request::get(uri)
        .header(header::HOST, host)
        .body(Body::empty())
        .expect("request")
}

/// The `name=value` part of the response's `Set-Cookie`.
fn session_cookie(response: &Response<Body>) -> String {
    let set_cookie = response.headers()[header::SET_COOKIE]
        .to_str()
        .expect("text");
    assert!(set_cookie.starts_with("kura_session="), "{set_cookie}");
    assert!(!set_cookie.contains("Domain"), "of its host: {set_cookie}");
    set_cookie.split(';').next().expect("a pair").to_owned()
}

#[tokio::test]
async fn each_address_has_a_session_of_its_own() {
    let instance = Instance::profile_c().await;
    instance.set_up(LAN).await;
    let mut cookies = Vec::new();
    for host in [PUBLIC, LAN] {
        let (response, body) = instance.sign_in(host, host).await;
        assert_eq!(response.status(), StatusCode::NO_CONTENT, "{host}: {body}");
        cookies.push(session_cookie(&response));
    }
    assert_ne!(cookies[0], cookies[1], "two sessions");

    for (host, cookie) in [PUBLIC, LAN].into_iter().zip(&cookies) {
        let album = json!({ "name": format!("From {host}") });
        let request = with_cookie(post(host, host, "/api/v1/albums", &album), cookie);
        let (response, body) = instance.send(request).await;
        assert_eq!(response.status(), StatusCode::CREATED, "{host}: {body}");
    }

    // Signing out of one leaves the other.
    let logout = post(PUBLIC, PUBLIC, "/api/v1/auth/logout", &Value::Null);
    let (response, _) = instance.send(with_cookie(logout, &cookies[0])).await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    for (host, cookie, status) in [
        (PUBLIC, &cookies[0], StatusCode::UNAUTHORIZED),
        (LAN, &cookies[1], StatusCode::OK),
    ] {
        let request = with_cookie(get(host, "/api/v1/me"), cookie);
        assert_eq!(instance.send(request).await.0.status(), status, "{host}");
    }
}

#[tokio::test]
async fn an_origin_of_neither_address_is_refused() {
    let instance = Instance::profile_c().await;
    let origins = ["evil.example", "100.100.1.1", "kura.local:8080"];
    let setup = json!({ "code": instance.code, "name": "Owner", "password": PASSWORD });
    for origin in origins {
        let (response, body) = instance
            .send(post(LAN, origin, "/api/v1/setup", &setup))
            .await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "setup: {origin}");
        assert_eq!(body["errors"][0]["code"], "request.origin_invalid");
    }
    let cookie = instance.set_up(PUBLIC).await;
    for origin in origins {
        let (response, _) = instance.sign_in(LAN, origin).await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "login: {origin}");
        let album = post(LAN, origin, "/api/v1/albums", &json!({ "name": "x" }));
        let (response, _) = instance.send(with_cookie(album, &cookie)).await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "write: {origin}");
    }
}

#[tokio::test]
async fn a_foreign_host_gets_421_from_everything_but_health() {
    let instance = Instance::profile_c().await;
    let foreign = "evil.example:8080";
    // Without the check it would create the owner.
    let setup = json!({ "code": instance.code, "name": "Owner", "password": PASSWORD });
    let (response, _) = instance
        .send(post(foreign, LAN, "/api/v1/setup", &setup))
        .await;
    assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST);
    let cookie = instance.set_up(LAN).await;

    let thumb = format!("/api/v1/assets/{}/thumb", Id::generate());
    for (method, uri, at_home, at_home_signed_in) in [
        (Method::GET, "/", 200, 200),
        (Method::GET, "/photos", 200, 200),
        (Method::GET, "/health/", 404, 404),
        (Method::GET, "/api/v1/setup", 200, 200),
        (Method::PUT, "/api/v1/setup", 405, 405),
        (Method::GET, "/api/v1/me", 401, 200),
        (Method::GET, "/api/v1/events", 401, 200),
        (Method::GET, thumb.as_str(), 401, 404),
    ] {
        let request = |host| {
            let mut request = get(host, uri);
            *request.method_mut() = method.clone();
            request
        };
        // The stream of events never ends, so no body is read here.
        let status = |request: Request<Body>| async {
            let app = router(instance.state.clone());
            app.oneshot(request).await.expect("infallible").status()
        };
        assert_eq!(status(request(LAN)).await, at_home, "{uri}");
        let signed_in = with_cookie(request(LAN), &cookie);
        assert_eq!(status(signed_in).await, at_home_signed_in, "{uri}");
        assert_eq!(status(request(foreign)).await, 421, "{uri}");
        let signed_in = with_cookie(request(foreign), &cookie);
        assert_eq!(status(signed_in).await, 421, "{uri}, signed in");
    }
    let (response, _) = instance.sign_in(foreign, LAN).await;
    assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST);
    assert!(response.headers().get(header::SET_COOKIE).is_none());

    let (response, body) = instance.send(get(foreign, "/")).await;
    assert_eq!(body, Value::Null, "no body");
    let headers = response.headers();
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    assert_eq!(
        headers[header::CONTENT_SECURITY_POLICY],
        CONTENT_SECURITY_POLICY
    );
    let (response, _) = instance.send(get(foreign, "/health")).await;
    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn a_host_must_be_there_once_and_whole() {
    let instance = Instance::profile_c().await;
    for (hosts, status) in [
        (vec![PUBLIC.as_bytes()], 200),
        (vec![b"KURA.local:80".as_slice()], 200),
        (vec![b"100.100.1.1".as_slice()], 421),
        (vec![b"kura.local:8080".as_slice()], 421),
        (vec![b"".as_slice()], 421),
        (vec![b"kura.local\xff".as_slice()], 421),
        (vec![LAN.as_bytes(), LAN.as_bytes()], 421),
        (vec![LAN.as_bytes(), b"evil.example"], 421),
        (vec![], 421),
    ] {
        let mut request = Request::get("/api/v1/setup");
        for host in &hosts {
            request = request.header(header::HOST, *host);
        }
        let request = request.body(Body::empty()).expect("request");
        let answer = instance.send(request).await.0.status();
        assert_eq!(answer, status, "{hosts:?}");
    }
}

#[tokio::test]
async fn https_and_localhost_answer_to_any_host() {
    for public_url in ["https://photos.example.com", "http://localhost:8080"] {
        let instance = Instance::at(public_url, None).await;
        for host in ["evil.example", "photos.example.com", "localhost:8080"] {
            for uri in ["/", "/api/v1/setup"] {
                let (response, _) = instance.send(get(host, uri)).await;
                assert_eq!(response.status(), StatusCode::OK, "{public_url}: {host}");
            }
        }
    }
}

#[tokio::test]
async fn the_healthcheck_passes_on_loopback() {
    let instance = Instance::profile_c().await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let SocketAddr::V4(address) = listener.local_addr().expect("address") else {
        panic!("an IPv4 address");
    };
    let server = tokio::spawn(server::run(
        listener,
        instance.state.clone(),
        std::future::pending(),
    ));
    let healthy = tokio::task::spawn_blocking(move || server::healthcheck(address))
        .await
        .expect("healthcheck task");
    assert!(healthy, "whatever its Host");
    server.abort();
}
