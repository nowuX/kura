//! The SPA build as `api` serves it: caching, the `index.html` fallback and
//! the precompressed copies.

use std::{
    fs,
    path::{Path, PathBuf},
};

use api::{
    app::{AppState, Settings, router},
    middleware::CONTENT_SECURITY_POLICY,
    repository::Repository,
};
use axum::body::Body;
use bytes::Bytes;
use common::{
    config::{DEFAULT_TRASH_RETENTION_DAYS, Limits, PublicUrl, UploadLimits},
    id::Id,
    storage::Store,
};
use http::{HeaderMap, Method, Request, StatusCode, header};
use http_body_util::BodyExt;
use tower::ServiceExt;

const INDEX: &str = "<!doctype html><title>Kura</title>";
const SCRIPT: &str = "/assets/index-a1b2c3d4.js";
const IMMUTABLE: &str = "public, max-age=31536000, immutable";

struct Web {
    state: AppState,
    dir: PathBuf,
}

struct Answer {
    status: StatusCode,
    headers: HeaderMap,
    body: Bytes,
}

impl Answer {
    fn header(&self, name: header::HeaderName) -> &str {
        self.headers
            .get(name)
            .map_or("", |value| value.to_str().expect("text"))
    }
}

impl Web {
    /// An instance with a build.
    async fn new() -> Self {
        let web = Self::without_build().await;
        fs::create_dir_all(web.dir.join("assets")).expect("create the folders");
        for (file, content) in [
            ("index.html", INDEX),
            ("favicon.svg", "<svg/>"),
            ("THIRD-PARTY-LICENSES", "MIT ©"),
            (&SCRIPT[1..], "plain"),
            ("assets/index-a1b2c3d4.js.br", "brotli"),
            ("assets/index-a1b2c3d4.js.gz", "gzip"),
        ] {
            fs::write(web.dir.join(file), content).expect("write a file");
        }
        web
    }

    async fn without_build() -> Self {
        let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("web-{}", Id::generate()));
        let dir = root.join("web");
        let data = root.join("data");
        fs::create_dir_all(&root).expect("create the folder");
        fs::write(root.join("secret"), "not the web's").expect("write a file");
        let repository = Repository::open(&data).await.expect("open the database");
        let settings = Settings {
            public_url: PublicUrl::parse("https://photos.example.com").expect("public_url"),
            lan_url: None,
            trusted_proxies: vec![],
            upload_limits: UploadLimits::default(),
            limits: Limits::default(),
            trash_retention_days: DEFAULT_TRASH_RETENTION_DAYS,
            web_dir: dir.clone(),
        };
        let state = AppState::new(repository, Store::new(data), settings, None);
        Self { state, dir }
    }

    async fn send(
        &self,
        method: Method,
        path: &str,
        headers: &[(header::HeaderName, &str)],
    ) -> Answer {
        let mut request = Request::builder().method(method).uri(path);
        for (name, value) in headers {
            request = request.header(name, *value);
        }
        let response = router(self.state.clone())
            .oneshot(request.body(Body::empty()).expect("request"))
            .await
            .expect("the router never fails");
        let (parts, body) = response.into_parts();
        Answer {
            status: parts.status,
            headers: parts.headers,
            body: body.collect().await.expect("body").to_bytes(),
        }
    }

    async fn get(&self, path: &str) -> Answer {
        self.send(Method::GET, path, &[]).await
    }
}

#[tokio::test]
async fn client_side_routes_get_the_index() {
    let web = Web::new().await;
    for path in [
        "/",
        "/index.html",
        "/login?next=%2F",
        "/photos/01936f5e-8c2a-7b3e-9f41-5d2c8a7e1b04",
        "/s/a-public-token",
        "/apiary",
        "/healthy",
        "/nothing.js",
        "/index.html/below",
        "/%FF",
        "/%00",
        "/..%2f..%2fsecret",
        "/../secret",
        &format!("/{}", "a".repeat(300)),
    ] {
        let answer = web.get(path).await;
        assert_eq!(answer.status, StatusCode::OK, "{path}");
        assert_eq!(answer.body, INDEX, "{path}");
        assert_eq!(answer.header(header::CONTENT_TYPE), "text/html", "{path}");
        assert_eq!(answer.header(header::CACHE_CONTROL), "no-cache", "{path}");
        assert_eq!(
            answer.header(header::CONTENT_SECURITY_POLICY),
            CONTENT_SECURITY_POLICY,
            "{path}"
        );
        let head = web.send(Method::HEAD, path, &[]).await;
        assert_eq!(
            (head.status, head.body.len()),
            (StatusCode::OK, 0),
            "{path}"
        );
    }
}

#[tokio::test]
async fn hashed_assets_are_immutable_and_other_files_are_not() {
    let web = Web::new().await;
    let script = web.get(SCRIPT).await;
    assert_eq!(script.status, StatusCode::OK);
    assert_eq!(script.body, "plain");
    assert_eq!(script.header(header::CONTENT_TYPE), "text/javascript");
    assert_eq!(script.header(header::CACHE_CONTROL), IMMUTABLE);
    let doubled = web.get(&format!("/{SCRIPT}")).await;
    assert_eq!(doubled.header(header::CACHE_CONTROL), IMMUTABLE);

    let icon = web.get("/favicon.svg").await;
    assert_eq!(icon.body, "<svg/>");
    assert_eq!(icon.header(header::CONTENT_TYPE), "image/svg+xml");
    assert_eq!(icon.header(header::CACHE_CONTROL), "no-cache");
}

#[tokio::test]
async fn the_notices_are_text() {
    let web = Web::new().await;
    let notices = web.get("/THIRD-PARTY-LICENSES").await;
    assert_eq!(notices.body, "MIT ©");
    assert_eq!(
        notices.header(header::CONTENT_TYPE),
        "text/plain; charset=utf-8"
    );

    let missing = web.get("/THIRD-PARTY-LICENSES.md").await;
    assert_eq!(missing.header(header::CONTENT_TYPE), "text/html");
    fs::remove_file(web.dir.join("THIRD-PARTY-LICENSES")).expect("remove the file");
    let absent = web.get("/THIRD-PARTY-LICENSES").await;
    assert_eq!(absent.body, INDEX);
    assert_eq!(absent.header(header::CONTENT_TYPE), "text/html");
}

#[tokio::test]
async fn a_hashed_asset_of_another_release_is_a_404() {
    let web = Web::new().await;
    for path in [
        "/assets/index-00000000.js",
        "/assets/",
        "/assets/a/b",
        "/assets/%00",
        "//assets/index-00000000.js",
        "//api/v1/me",
    ] {
        let answer = web.get(path).await;
        assert_eq!(answer.status, StatusCode::NOT_FOUND, "{path}");
        let head = web.send(Method::HEAD, path, &[]).await;
        assert_eq!(head.status, StatusCode::NOT_FOUND, "{path}");
        assert_eq!(answer.body, "", "{path}");
        assert_eq!(answer.header(header::CACHE_CONTROL), "no-store", "{path}");
    }
}

#[tokio::test]
async fn the_index_is_checked_again_and_not_sent_twice() {
    let web = Web::new().await;
    let first = web.get("/photos/1").await;
    let etag = first.header(header::ETAG);
    let again = web
        .send(Method::GET, "/photos/2", &[(header::IF_NONE_MATCH, etag)])
        .await;
    assert_eq!(again.status, StatusCode::NOT_MODIFIED);
    assert_eq!(again.header(header::CACHE_CONTROL), "no-cache");
    assert_eq!(again.header(header::VARY), "accept-encoding");
}

#[tokio::test]
async fn precompressed_copies_are_sent_to_those_who_accept_them() {
    let web = Web::new().await;
    for (accepted, encoding, body) in [
        ("gzip, deflate, br, zstd", "br", "brotli"),
        ("gzip", "gzip", "gzip"),
        ("identity", "", "plain"),
    ] {
        let headers = [(header::ACCEPT_ENCODING, accepted)];
        let answer = web.send(Method::GET, SCRIPT, &headers).await;
        assert_eq!(answer.body, body, "{accepted}");
        assert_eq!(
            answer.header(header::CONTENT_ENCODING),
            encoding,
            "{accepted}"
        );
        assert_eq!(answer.header(header::CONTENT_TYPE), "text/javascript");
        assert_eq!(answer.header(header::VARY), "accept-encoding", "{accepted}");
        assert_eq!(
            answer.header(header::CACHE_CONTROL),
            IMMUTABLE,
            "{accepted}"
        );
    }
    // A file without copies.
    let headers = [(header::ACCEPT_ENCODING, "gzip, br")];
    let index = web.send(Method::GET, "/", &headers).await;
    assert_eq!(index.body, INDEX);
    assert_eq!(index.header(header::CONTENT_ENCODING), "");
}

#[tokio::test]
async fn the_api_never_answers_with_the_web() {
    let web = Web::new().await;
    for path in ["/api", "/api/", "/api/v1", "/api/v1/nothing", "/health/x"] {
        let answer = web.get(path).await;
        assert_eq!(answer.status, StatusCode::NOT_FOUND, "{path}");
        assert_eq!(answer.body, "", "{path}");
    }
    assert_eq!(web.get("/health").await.body, "");
    let post = web.send(Method::POST, "/login", &[]).await;
    assert_eq!(post.status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(post.body, "");
}

#[tokio::test]
async fn without_a_build_the_web_is_not_found() {
    let web = Web::without_build().await;
    for path in ["/", "/login", SCRIPT] {
        assert_eq!(web.get(path).await.status, StatusCode::NOT_FOUND, "{path}");
    }
}
