//! The HTTP foundation through the real router and middleware.

use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};

use api::{
    app::{AppState, BODY_LIMIT, Settings, router, with_layers},
    client_ip::ClientIp,
    extract::{Json, Path, Query},
    middleware::CONTENT_SECURITY_POLICY,
    repository::Repository,
    server,
};
use axum::{
    Extension, Router,
    body::Body,
    extract::ConnectInfo,
    routing::{get, post},
};
use common::{
    config::{DEFAULT_TRASH_RETENTION_DAYS, Limits, PublicUrl, UploadLimits},
    metadata::Format,
    storage::Store,
};
use http::{Request, Response, StatusCode, header};
use http_body_util::BodyExt;
use serde::Deserialize;
use tower::ServiceExt;

/// A ready state over a fresh database in cargo's test scratch folder.
async fn state(trusted_proxies: Vec<IpAddr>) -> AppState {
    let data = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("http-{}", common::id::Id::generate()));
    let repository = Repository::open(&data).await.expect("open the database");
    let settings = Settings {
        public_url: PublicUrl::parse("https://photos.example.com").expect("public_url"),
        lan_url: None,
        trusted_proxies,
        upload_limits: UploadLimits::default(),
        limits: Limits::default(),
        trash_retention_days: DEFAULT_TRASH_RETENTION_DAYS,
        web_dir: "no SPA build".into(),
    };
    AppState::new(repository, Store::new(data), settings, None)
}

async fn send(app: Router, request: Request<Body>) -> (Response<Body>, Vec<u8>) {
    let response = app.oneshot(request).await.expect("the router never fails");
    let (parts, body) = response.into_parts();
    let bytes = body.collect().await.expect("body").to_bytes().to_vec();
    (Response::from_parts(parts, Body::empty()), bytes)
}

fn get_request(uri: &str) -> Request<Body> {
    Request::get(uri).body(Body::empty()).expect("request")
}

fn json(bytes: &[u8]) -> serde_json::Value {
    serde_json::from_slice(bytes).expect("a JSON body")
}

/// The single error entry of an error body.
fn error_entry(bytes: &[u8]) -> serde_json::Value {
    let body = json(bytes);
    let errors = body["errors"].as_array().expect("an errors array");
    assert_eq!(errors.len(), 1, "{body}");
    errors[0].clone()
}

#[derive(Debug, Deserialize)]
struct Echo {
    name: String,
    count: u32,
}

#[derive(Debug, Deserialize)]
struct Upload {
    mtime: i64,
}

/// Routes that exercise the extractors and the panic layer.
fn test_app(state: AppState) -> Router {
    let routes = Router::new()
        .route(
            "/echo",
            post(|Json(echo): Json<Echo>| async move { format!("{} {}", echo.name, echo.count) }),
        )
        .route(
            "/query",
            get(|Query(upload): Query<Upload>| async move { upload.mtime.to_string() }),
        )
        .route(
            "/items/{id}",
            get(|Path(id): Path<u64>| async move { id.to_string() }),
        )
        .route(
            "/client",
            get(|Extension(ClientIp(ip)): Extension<ClientIp>| async move { ip.to_string() }),
        )
        .route("/boom", get(|| async { panic!("kaboom") }))
        .route(
            "/sandboxed",
            get(|| async { ([(header::CONTENT_SECURITY_POLICY, "sandbox")], "media") }),
        );
    with_layers(routes, state)
}

#[tokio::test]
async fn health_answers_200_then_503_once_stopping() {
    let state = state(vec![]).await;
    let (response, body) = send(router(state.clone()), get_request("/health")).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(body.is_empty(), "no version or details");
    state.stop();
    let (response, _) = send(router(state), get_request("/health")).await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn health_answers_503_when_the_database_does_not() {
    let state = state(vec![]).await;
    state.repository().close().await;
    let (response, _) = send(router(state), get_request("/health")).await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn unknown_routes_are_a_bare_404_and_wrong_methods_a_bare_405() {
    let (response, body) = send(
        router(state(vec![]).await),
        Request::post("/health")
            .body(Body::empty())
            .expect("request"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(body, Vec::<u8>::new());
    for request in [get_request("/api/v1/nothing"), get_request("/")] {
        let (response, body) = send(router(state(vec![]).await), request).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert!(body.is_empty(), "a 404 says nothing more");
    }
}

#[tokio::test]
async fn every_response_carries_the_security_headers() {
    let app = test_app(state(vec![]).await);
    for uri in ["/health", "/nothing", "/boom", "/query"] {
        let (response, _) = send(app.clone(), get_request(uri)).await;
        let headers = response.headers();
        assert_eq!(
            headers[header::CONTENT_SECURITY_POLICY],
            CONTENT_SECURITY_POLICY,
            "{uri}"
        );
        assert_eq!(headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff", "{uri}");
        assert_eq!(headers[header::REFERRER_POLICY], "same-origin", "{uri}");
    }
}

#[tokio::test]
async fn a_response_keeps_its_own_content_security_policy() {
    let (response, _) = send(test_app(state(vec![]).await), get_request("/sandboxed")).await;
    assert_eq!(
        response.headers()[header::CONTENT_SECURITY_POLICY],
        "sandbox"
    );
    assert_eq!(
        response.headers()[header::X_CONTENT_TYPE_OPTIONS],
        "nosniff"
    );
}

#[tokio::test]
async fn a_panic_answers_server_internal_with_a_request_id() {
    let app = test_app(state(vec![]).await);
    let (response, body) = send(app.clone(), get_request("/boom")).await;
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
    let entry = error_entry(&body);
    assert_eq!(entry["code"], "server.internal");
    assert_eq!(entry["message"], "Internal server error", "no details leak");
    let request_id = entry["request_id"].as_str().expect("a request id");
    assert_eq!(request_id.len(), 36, "a UUID: {request_id}");
    assert!(
        !body.windows(6).any(|w| w == b"kaboom"),
        "the panic message stays in the log"
    );

    let (response, _) = send(app, get_request("/items/1")).await;
    assert_eq!(response.status(), StatusCode::OK, "still serving");
}

fn post_json(uri: &str, content_type: Option<&str>, body: impl Into<Body>) -> Request<Body> {
    let mut builder = Request::post(uri);
    if let Some(content_type) = content_type {
        builder = builder.header(header::CONTENT_TYPE, content_type);
    }
    builder.body(body.into()).expect("request")
}

#[tokio::test]
async fn json_bodies_are_parsed() {
    let app = test_app(state(vec![]).await);
    let request = post_json(
        "/echo",
        Some("application/json; charset=utf-8"),
        r#"{"name":"a","count":3}"#,
    );
    let (response, body) = send(app, request).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(body, b"a 3");
}

#[tokio::test]
async fn malformed_bodies_are_request_invalid() {
    let app = test_app(state(vec![]).await);
    let cases = [
        (None, r#"{"name":"a","count":3}"#, None),
        (Some("text/plain"), r#"{"name":"a","count":3}"#, None),
        (Some("application/json"), "{not json", None),
        (
            Some("application/json"),
            r#"{"name":"a","count":3} trailing"#,
            None,
        ),
        (
            Some("application/json"),
            r#"{"name":"a","count":"three"}"#,
            Some("count"),
        ),
        (
            Some("application/json"),
            r#"{"name":"a","count":-1}"#,
            Some("count"),
        ),
        (Some("application/json"), r#"{"name":"a"}"#, None),
    ];
    for (content_type, body, field) in cases {
        let (response, bytes) = send(app.clone(), post_json("/echo", content_type, body)).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{body}");
        let entry = error_entry(&bytes);
        assert_eq!(entry["code"], "request.invalid", "{body}");
        assert_eq!(entry["field"].as_str(), field, "{body}");
    }
}

#[tokio::test]
async fn bodies_over_the_limit_are_too_large() {
    let app = test_app(state(vec![]).await);
    let big = format!(r#"{{"name":"{}","count":1}}"#, "x".repeat(BODY_LIMIT));
    let (response, bytes) = send(app, post_json("/echo", Some("application/json"), big)).await;
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(error_entry(&bytes)["code"], "request.body_too_large");
}

#[tokio::test]
async fn malformed_query_parameters_name_their_field() {
    let app = test_app(state(vec![]).await);
    let (response, bytes) = send(app.clone(), get_request("/query?mtime=soon")).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let entry = error_entry(&bytes);
    assert_eq!(entry["code"], "request.invalid");
    assert_eq!(entry["field"], "mtime");

    let (response, bytes) = send(app.clone(), get_request("/query")).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST, "missing");
    assert_eq!(error_entry(&bytes)["code"], "request.invalid");

    let (response, body) = send(app, get_request("/query?mtime=1700000000000")).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(body, b"1700000000000");
}

#[tokio::test]
async fn malformed_path_ids_are_a_bare_404() {
    let app = test_app(state(vec![]).await);
    let (response, body) = send(app.clone(), get_request("/items/not-a-number")).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(body, Vec::<u8>::new());
    let (response, body) = send(app, get_request("/items/42")).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(body, b"42");
}

#[tokio::test]
async fn the_client_address_comes_from_trusted_proxies_only() {
    let proxy = SocketAddr::from(([10, 0, 0, 1], 40_000));
    let forwarded = |app: Router| async move {
        let mut request = Request::get("/client")
            .header("x-forwarded-for", "6.6.6.6, 198.51.100.7")
            .body(Body::empty())
            .expect("request");
        request.extensions_mut().insert(ConnectInfo(proxy));
        send(app, request).await.1
    };
    let trusting = test_app(state(vec![IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1))]).await);
    assert_eq!(forwarded(trusting).await, b"198.51.100.7");
    let not_trusting = test_app(state(vec![]).await);
    assert_eq!(forwarded(not_trusting).await, b"10.0.0.1");
}

#[tokio::test]
async fn the_server_answers_the_healthcheck_and_stops_on_its_signal() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let SocketAddr::V4(address) = listener.local_addr().expect("address") else {
        panic!("an IPv4 address");
    };
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(server::run(listener, state(vec![]).await, async move {
        let _ = stopped.await;
    }));

    let healthy = tokio::task::spawn_blocking(move || server::healthcheck(address))
        .await
        .expect("healthcheck task");
    assert!(healthy, "the healthcheck sees 200");
    let unspecified = SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, address.port());
    let healthy = tokio::task::spawn_blocking(move || server::healthcheck(unspecified))
        .await
        .expect("healthcheck task");
    assert!(healthy, "0.0.0.0 is checked on loopback");

    stop.send(()).expect("stop");
    server.await.expect("server task").expect("a clean stop");
    let healthy = tokio::task::spawn_blocking(move || server::healthcheck(address))
        .await
        .expect("healthcheck task");
    assert!(!healthy, "nothing answers once stopped");
}

#[test]
fn the_openapi_document_lists_every_media_type_of_an_original() {
    let document: serde_json::Value =
        serde_json::from_str(&api::openapi::document()).expect("JSON");
    let answers = &document["paths"]["/api/v1/assets/{id}/original"]["get"]["responses"];
    for format in [
        Format::Jpeg,
        Format::Png,
        Format::Webp,
        Format::Heic,
        Format::Avif,
        Format::Mp4,
        Format::Mov,
    ] {
        let media_type = format.content_type();
        for status in ["200", "206"] {
            assert!(
                answers[status]["content"][media_type].is_object(),
                "{status} without {media_type}"
            );
        }
    }
}

#[test]
fn the_committed_openapi_document_is_up_to_date() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/openapi.json");
    let generated = api::openapi::document();
    if std::env::var_os("UPDATE_OPENAPI").is_some_and(|value| value == "1") {
        std::fs::write(path, &generated).expect("write openapi.json");
        return;
    }
    let committed = std::fs::read_to_string(path).unwrap_or_default();
    assert!(
        committed == generated,
        "backend/api/openapi.json is stale: run `UPDATE_OPENAPI=1 cargo test -p api --test http`"
    );
}
