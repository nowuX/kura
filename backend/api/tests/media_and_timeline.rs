//! Reading the library through the real router: who sees what, thumbnails and
//! previews, the detail, the timeline and the compression of JSON.

use std::{
    fs,
    path::{Path, PathBuf},
};

use api::{
    accounts::{auth::now_ms, token::Secret},
    app::{AppState, Settings, router},
    repository::{NewSession, NewUser, Repository},
};
use axum::body::Body;
use bytes::Bytes;
use common::{
    config::{DEFAULT_TRASH_RETENTION_DAYS, Limits, PublicUrl, UploadLimits},
    id::Id,
    storage::{DerivedKind, Key, Store},
};
use http::{HeaderMap, HeaderValue, Method, Request, StatusCode, header};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::{Connection, SqliteConnection, sqlite::SqliteConnectOptions};
use tower::ServiceExt;

const IMMUTABLE: &str = "private, max-age=31536000, immutable";
const THUMB: &[u8] = b"the bytes of a thumbnail";
const PREVIEW: &[u8] = b"the bytes of a preview";
const DATE: &str = "2024-06-15T10:30:05.250";

struct Instance {
    state: AppState,
    data: PathBuf,
    owner: Id,
    session: Secret,
    /// Another user's session.
    other: Secret,
}

struct Answer {
    status: StatusCode,
    headers: HeaderMap,
    body: Bytes,
}

impl Answer {
    fn header(&self, name: impl header::AsHeaderName) -> &str {
        self.headers
            .get(name)
            .map_or("", |value| value.to_str().expect("text"))
    }

    fn json(&self) -> Value {
        assert_eq!(self.status, StatusCode::OK, "{:?}", self.body);
        serde_json::from_slice(&self.body).expect("json")
    }

    fn ids(&self) -> Vec<String> {
        self.json()["items"]
            .as_array()
            .expect("items")
            .iter()
            .map(|item| item["id"].as_str().expect("id").to_owned())
            .collect()
    }
}

impl Instance {
    async fn new() -> Self {
        let data =
            Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("library-{}", Id::generate()));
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
            public_url: PublicUrl::parse("https://photos.example.com").expect("public_url"),
            lan_url: None,
            trusted_proxies: vec![],
            upload_limits: UploadLimits::default(),
            limits: Limits::default(),
            trash_retention_days: DEFAULT_TRASH_RETENTION_DAYS,
            web_dir: "no SPA build".into(),
        };
        let state = AppState::new(repository, Store::new(data.clone()), settings, None);
        let other = Id::generate();
        let mut instance = Self {
            state,
            data,
            owner,
            session: Secret::generate(),
            other: Secret::generate(),
        };
        sqlx::query(
            "INSERT INTO users (id, name, name_key, password_hash, created_at)
             VALUES (?, 'other', 'other', 'x', 0)",
        )
        .bind(other.as_bytes().as_slice())
        .execute(&mut instance.database().await)
        .await
        .expect("insert a user");
        instance.session = instance.session(owner).await;
        instance.other = instance.session(other).await;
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

    async fn database(&self) -> SqliteConnection {
        let options = SqliteConnectOptions::new().filename(self.data.join("db/kura.sqlite"));
        SqliteConnection::connect_with(&options)
            .await
            .expect("connect")
    }

    /// An asset of the owner's, with a content of its own and no result.
    async fn asset(&self, captured_at: &str) -> Id {
        let id = Id::generate();
        let mut database = self.database().await;
        insert_asset(&mut database, id, self.owner, captured_at).await;
        id
    }

    /// Runs `sql` with the asset's id as its parameter.
    async fn update(&self, id: Id, sql: &'static str) {
        sqlx::query(sql)
            .bind(id.as_bytes().as_slice())
            .execute(&mut self.database().await)
            .await
            .expect("update the asset");
    }

    /// A video asset of that format and duration.
    async fn video(&self, captured_at: &str, format: &str, duration: Option<i64>) -> Id {
        let id = self.asset(captured_at).await;
        let mut database = self.database().await;
        sqlx::query(
            "UPDATE contents SET format = ?
             WHERE hash = (SELECT content_hash FROM assets WHERE id = ?)",
        )
        .bind(format)
        .bind(id.as_bytes().as_slice())
        .execute(&mut database)
        .await
        .expect("make it a video");
        sqlx::query("UPDATE assets SET duration = ? WHERE id = ?")
            .bind(duration)
            .bind(id.as_bytes().as_slice())
            .execute(&mut database)
            .await
            .expect("set its duration");
        id
    }

    /// Gives the asset's content a result.
    async fn complete(&self, id: Id, thumb: &'static [u8], preview: &'static [u8]) -> Key {
        let store = self.state.store();
        let thumb = store
            .put_derived(DerivedKind::Thumb, "webp", Bytes::from_static(thumb))
            .await
            .expect("thumb");
        let preview = store
            .put_derived(DerivedKind::Preview, "avif", Bytes::from_static(preview))
            .await
            .expect("preview");
        sqlx::query(
            "UPDATE contents SET thumb_key = ?, preview_key = ?, thumbhash = x'fb0102'
             WHERE hash = (SELECT content_hash FROM assets WHERE id = ?)",
        )
        .bind(thumb.as_str())
        .bind(preview.as_str())
        .bind(id.as_bytes().as_slice())
        .execute(&mut self.database().await)
        .await
        .expect("store the result");
        thumb
    }

    /// Writes the asset's original with `bytes`, gives it that name and
    /// format, and answers its `ETag`: the content's hash.
    async fn original(&self, id: Id, bytes: &[u8], file_name: &str, format: &str) -> String {
        let key = Key::parse(format!("library/u/{id}.jpg")).expect("a key");
        let path = self.state.store().local_file(&key);
        fs::create_dir_all(path.parent().expect("a folder")).expect("create the folder");
        fs::write(&path, bytes).expect("write the original");
        let mut database = self.database().await;
        sqlx::query("UPDATE assets SET file_name = ? WHERE id = ?")
            .bind(file_name)
            .bind(id.as_bytes().as_slice())
            .execute(&mut database)
            .await
            .expect("name it");
        sqlx::query(
            "UPDATE contents SET format = ?
             WHERE hash = (SELECT content_hash FROM assets WHERE id = ?)",
        )
        .bind(format)
        .bind(id.as_bytes().as_slice())
        .execute(&mut database)
        .await
        .expect("set its format");
        format!("\"{}\"", blake3::hash(id.as_bytes()).to_hex())
    }

    /// Moves the asset's original to `key`, as an upload with that name would
    /// have placed it.
    async fn move_original(&self, id: Id, key: &str) {
        let store = self.state.store();
        let from = store.local_file(&Key::parse(format!("library/u/{id}.jpg")).expect("a key"));
        let to = store.local_file(&Key::parse(key.to_owned()).expect("a key"));
        fs::rename(from, to).expect("move the original");
        sqlx::query("UPDATE assets SET key = ? WHERE id = ?")
            .bind(key)
            .bind(id.as_bytes().as_slice())
            .execute(&mut self.database().await)
            .await
            .expect("move its key");
    }

    /// An asset with both derived files.
    async fn ready(&self) -> Id {
        let id = self.asset(DATE).await;
        self.complete(id, THUMB, PREVIEW).await;
        id
    }

    /// Queues the asset's job in that state.
    async fn job(&self, id: Id, state: &str) {
        sqlx::query(
            "INSERT INTO jobs (id, content_hash, stage, priority, state, queued_at, run_after,
                 error)
             SELECT randomblob(16), content_hash, 'codec', 'bulk', ?, 0, 0, 'broken'
             FROM assets WHERE id = ?",
        )
        .bind(state)
        .bind(id.as_bytes().as_slice())
        .execute(&mut self.database().await)
        .await
        .expect("insert the job");
    }

    async fn send(&self, request: Request<Body>) -> Answer {
        let response = router(self.state.clone())
            .oneshot(request)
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
        self.get_with(path, &[]).await
    }

    async fn get_with(&self, path: &str, headers: &[(header::HeaderName, &str)]) -> Answer {
        let mut request = request(&self.session, Method::GET, path);
        for (name, value) in headers {
            request
                .headers_mut()
                .append(name, HeaderValue::from_str(value).expect("header"));
        }
        self.send(request).await
    }
}

async fn insert_asset(database: &mut SqliteConnection, id: Id, user: Id, captured_at: &str) {
    let hash = blake3::hash(id.as_bytes());
    sqlx::query("INSERT INTO contents (hash, format) VALUES (?, 'jpeg')")
        .bind(hash.as_bytes().as_slice())
        .execute(&mut *database)
        .await
        .expect("insert the content");
    sqlx::query(
        "INSERT INTO assets (id, user_id, content_hash, key, file_name, search_text, size,
             width, height, uploaded_at, captured_at, captured_at_file)
         VALUES (?1, ?2, ?3, ?4, 'José.jpg', 'jose.jpg', 1, 40, 30, 1718447405250, ?5, ?5)",
    )
    .bind(id.as_bytes().as_slice())
    .bind(user.as_bytes().as_slice())
    .bind(hash.as_bytes().as_slice())
    .bind(format!("library/u/{id}.jpg"))
    .bind(captured_at)
    .execute(database)
    .await
    .expect("insert the asset");
}

fn request(session: &Secret, method: Method, path: &str) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(path)
        .header(
            header::COOKIE,
            format!("__Host-kura_session={}", session.expose()),
        )
        .body(Body::empty())
        .expect("request")
}

fn hash(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

fn thumb_url(id: Id) -> String {
    format!("/api/v1/assets/{id}/thumb?v={}", hash(THUMB))
}

#[tokio::test]
async fn thumbnails_and_previews_are_served_for_good() {
    let instance = Instance::new().await;
    let id = instance.ready().await;
    for (name, bytes, content_type) in [
        ("thumb", THUMB, "image/webp"),
        ("preview", PREVIEW, "image/avif"),
    ] {
        let hash = hash(bytes);
        let url = format!("/api/v1/assets/{id}/{name}?v={hash}");
        let head = instance
            .send(request(&instance.session, Method::HEAD, &url))
            .await;
        let get = instance.get(&url).await;
        assert_eq!(get.body, bytes, "{name}");
        assert_eq!(head.body, "", "{name}");
        for answer in [get, head] {
            assert_eq!(answer.status, StatusCode::OK, "{name}");
            assert_eq!(answer.header(header::CONTENT_TYPE), content_type);
            assert_eq!(answer.header(header::CACHE_CONTROL), IMMUTABLE);
            assert_eq!(answer.header(header::ETAG), format!("\"{hash}\""));
            assert_eq!(answer.header(header::CONTENT_SECURITY_POLICY), "sandbox");
            assert_eq!(answer.header(header::X_CONTENT_TYPE_OPTIONS), "nosniff");
            assert_eq!(answer.header(header::ACCEPT_RANGES), "bytes");
            assert_eq!(answer.header(header::LAST_MODIFIED), "");
            assert_eq!(
                answer.header(header::CONTENT_LENGTH),
                bytes.len().to_string()
            );
        }
    }
}

#[tokio::test]
async fn a_stale_or_missing_v_redirects_to_the_current_url() {
    let instance = Instance::new().await;
    let id = instance.ready().await;
    for (name, bytes) in [("thumb", THUMB), ("preview", PREVIEW)] {
        let current = format!("/api/v1/assets/{id}/{name}?v={}", hash(bytes));
        let upper = format!("?v={}", hash(bytes).to_uppercase());
        for query in ["", "?v=", "?v=0000", "?other=1", &upper] {
            let path = format!("/api/v1/assets/{id}/{name}{query}");
            // The current ETag does not make a stale URL a 304.
            let etag = format!("\"{}\"", hash(bytes));
            let answer = instance
                .get_with(&path, &[(header::IF_NONE_MATCH, &etag)])
                .await;
            assert_eq!(answer.status, StatusCode::FOUND, "{path}");
            assert_eq!(answer.header(header::LOCATION), current, "{path}");
            assert_eq!(answer.header(header::CACHE_CONTROL), "no-store", "{path}");
        }
    }
    // Never new bytes under an old URL.
    let old = thumb_url(id);
    instance.complete(id, b"regenerated", PREVIEW).await;
    let answer = instance.get(&old).await;
    assert_eq!(answer.status, StatusCode::FOUND);
    assert_eq!(
        answer.header(header::LOCATION),
        format!("/api/v1/assets/{id}/thumb?v={}", hash(b"regenerated"))
    );
}

#[tokio::test]
async fn a_known_etag_is_a_304() {
    let instance = Instance::new().await;
    let id = instance.ready().await;
    let etag = format!("\"{}\"", hash(THUMB));
    for value in [etag.clone(), format!("W/{etag}"), "*".to_owned()] {
        let answer = instance
            .get_with(&thumb_url(id), &[(header::IF_NONE_MATCH, &value)])
            .await;
        assert_eq!(answer.status, StatusCode::NOT_MODIFIED, "{value}");
        assert_eq!(answer.header(header::CACHE_CONTROL), IMMUTABLE);
        assert_eq!(answer.header(header::ETAG), etag);
        assert_eq!(answer.header(header::CONTENT_SECURITY_POLICY), "sandbox");
        assert_eq!(answer.body, "");
    }
    // Conditions on the file's own size and time never apply.
    let future = "Fri, 01 Jan 2100 00:00:00 GMT";
    for (name, value) in [
        (header::IF_NONE_MATCH, "\"other\""),
        (header::IF_MODIFIED_SINCE, future),
        (header::IF_UNMODIFIED_SINCE, "Thu, 01 Jan 1970 00:00:00 GMT"),
        (header::IF_MATCH, &etag),
    ] {
        let answer = instance
            .get_with(&thumb_url(id), &[(name.clone(), value)])
            .await;
        assert_eq!(answer.status, StatusCode::OK, "{name}");
    }
}

#[tokio::test]
async fn ranges_are_served() {
    let instance = Instance::new().await;
    let id = instance.ready().await;
    let etag = format!("\"{}\"", hash(THUMB));
    for if_range in [None, Some(etag.as_str())] {
        let mut headers = vec![(header::RANGE, "bytes=4-8")];
        headers.extend(if_range.map(|value| (header::IF_RANGE, value)));
        let answer = instance.get_with(&thumb_url(id), &headers).await;
        assert_eq!(answer.status, StatusCode::PARTIAL_CONTENT);
        assert_eq!(answer.body, &THUMB[4..=8]);
        assert_eq!(
            answer.header(header::CONTENT_RANGE),
            format!("bytes 4-8/{}", THUMB.len())
        );
        assert_eq!(answer.header(header::CONTENT_TYPE), "image/webp");
        assert_eq!(answer.header(header::CACHE_CONTROL), IMMUTABLE);
        assert_eq!(answer.header(header::ETAG), etag);
    }
    let weak = format!("W/{etag}");
    for if_range in [
        &["\"other\""][..],
        &[&weak],
        &[&etag, "\"other\""],
        &["Fri, 01 Jan 2100 00:00:00 GMT"],
    ] {
        let mut headers = vec![(header::RANGE, "bytes=4-8")];
        headers.extend(if_range.iter().map(|value| (header::IF_RANGE, *value)));
        let answer = instance.get_with(&thumb_url(id), &headers).await;
        assert_eq!(answer.status, StatusCode::OK, "{if_range:?}");
        assert_eq!(answer.body, THUMB, "{if_range:?}");
    }
    let outside = instance
        .get_with(&thumb_url(id), &[(header::RANGE, "bytes=100-")])
        .await;
    assert_eq!(outside.status, StatusCode::RANGE_NOT_SATISFIABLE);
    assert_eq!(outside.header(header::CACHE_CONTROL), "no-store");
    assert_eq!(outside.header(header::ETAG), "");
}

#[tokio::test]
async fn errors_on_media_are_never_stored() {
    let instance = Instance::new().await;
    let processing = instance.asset(DATE).await;
    let ready = instance.ready().await;
    let lost = instance.asset(DATE).await;
    let key = instance.complete(lost, b"lost", PREVIEW).await;
    fs::remove_file(instance.state.store().local_file(&key)).expect("delete the file");

    for (path, status) in [
        (format!("/api/v1/assets/{processing}/thumb"), 404),
        (format!("/api/v1/assets/{}/thumb", Id::generate()), 404),
        ("/api/v1/assets/not-an-id/thumb".to_owned(), 404),
        (format!("/api/v1/assets/{ready}/thumb?v=1&v=2"), 400),
        (
            format!("/api/v1/assets/{lost}/thumb?v={}", hash(b"lost")),
            404,
        ),
        // Its original is gone from the disk.
        (format!("/api/v1/assets/{ready}/original"), 404),
        (format!("/api/v1/assets/{ready}/original?download"), 404),
    ] {
        let answer = instance.get(&path).await;
        assert_eq!(answer.status, status, "{path}");
        assert_eq!(answer.header(header::CACHE_CONTROL), "no-store", "{path}");
        assert_eq!(answer.header(header::ETAG), "", "{path}");
        assert_eq!(answer.header(header::CONTENT_DISPOSITION), "", "{path}");
    }
    let url = thumb_url(ready);
    let mut anonymous = request(&instance.session, Method::GET, &url);
    anonymous.headers_mut().remove(header::COOKIE);
    let mut delete = request(&instance.session, Method::DELETE, &url);
    delete.headers_mut().insert(
        header::ORIGIN,
        HeaderValue::from_static("https://photos.example.com"),
    );
    for (request, status) in [
        (anonymous, 401),
        (request(&Secret::generate(), Method::GET, &url), 401),
        (delete, 405),
    ] {
        let answer = instance.send(request).await;
        assert_eq!(answer.status, status);
        assert_eq!(answer.header(header::CACHE_CONTROL), "no-store", "{status}");
    }
}

#[tokio::test]
async fn an_unreadable_file_is_an_internal_error() {
    let instance = Instance::new().await;
    let id = instance.asset(DATE).await;
    let key = instance.complete(id, THUMB, PREVIEW).await;
    let file = instance.state.store().local_file(&key);
    fs::remove_file(&file).expect("delete the file");
    // Opening a link to itself fails, for root too.
    std::os::unix::fs::symlink(&file, &file).expect("link");
    let answer = instance.get(&thumb_url(id)).await;
    assert_eq!(answer.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(answer.header(header::CACHE_CONTROL), "no-store");
    let body: Value = serde_json::from_slice(&answer.body).expect("json");
    assert_eq!(body["errors"][0]["code"], "server.internal");
}

#[tokio::test]
async fn only_the_owner_sees_an_asset() {
    let instance = Instance::new().await;
    let id = instance.ready().await;
    // On the disk, so only the access check can refuse it.
    instance
        .original(id, b"an original", "José.jpg", "jpeg")
        .await;
    let preview = format!("/api/v1/assets/{id}/preview?v={}", hash(PREVIEW));
    for path in [
        format!("/api/v1/assets/{id}"),
        format!("/api/v1/assets/{id}/thumb"),
        thumb_url(id),
        preview,
        format!("/api/v1/assets/{id}/original"),
        format!("/api/v1/assets/{id}/original?download"),
    ] {
        // Not even with the ETag, or a stale `v`.
        let mut request = request(&instance.other, Method::GET, &path);
        request
            .headers_mut()
            .insert(header::IF_NONE_MATCH, HeaderValue::from_static("*"));
        let answer = instance.send(request).await;
        assert_eq!(answer.status, StatusCode::NOT_FOUND, "{path}");
        assert_eq!(answer.body, "", "{path}");
    }
    for path in [
        "/api/v1/timeline/buckets",
        "/api/v1/timeline/buckets/2024-06",
    ] {
        let answer = instance
            .send(request(&instance.other, Method::GET, path))
            .await;
        assert_eq!(answer.json()["items"], json!([]), "{path}");
    }
}

#[tokio::test]
async fn an_asset_marked_for_purge_does_not_exist() {
    let instance = Instance::new().await;
    let id = instance.ready().await;
    instance
        .original(id, b"an original", "José.jpg", "jpeg")
        .await;
    assert_eq!(instance.get(&thumb_url(id)).await.status, StatusCode::OK);
    sqlx::query("UPDATE assets SET purging = 1 WHERE id = ?")
        .bind(id.as_bytes().as_slice())
        .execute(&mut instance.database().await)
        .await
        .expect("mark it for purge");
    for path in [
        format!("/api/v1/assets/{id}"),
        format!("/api/v1/assets/{id}/thumb"),
        thumb_url(id),
        format!("/api/v1/assets/{id}/preview?v={}", hash(PREVIEW)),
        format!("/api/v1/assets/{id}/original"),
    ] {
        let answer = instance.get(&path).await;
        assert_eq!(answer.status, StatusCode::NOT_FOUND, "{path}");
    }
    for path in [
        "/api/v1/timeline/buckets",
        "/api/v1/timeline/buckets/2024-06",
    ] {
        assert_eq!(
            instance.get(path).await.json()["items"],
            json!([]),
            "{path}"
        );
    }
}

#[tokio::test]
async fn the_timeline_leaves_out_archived_and_trashed_assets() {
    let instance = Instance::new().await;
    let shown = instance.asset(DATE).await;
    for update in [
        "UPDATE assets SET archived = 1 WHERE id = ?",
        "UPDATE assets SET trashed_at = 1 WHERE id = ?",
    ] {
        let id = instance.asset(DATE).await;
        sqlx::query(update)
            .bind(id.as_bytes().as_slice())
            .execute(&mut instance.database().await)
            .await
            .expect("set the flag");
    }
    assert_eq!(
        instance.get("/api/v1/timeline/buckets").await.json(),
        json!({ "items": [{ "month": "2024-06", "count": 1 }] })
    );
    assert_eq!(
        instance.get("/api/v1/timeline/buckets/2024-06").await.ids(),
        [shown.to_string()]
    );
}

#[tokio::test]
async fn the_detail_is_what_the_viewer_needs() {
    let instance = Instance::new().await;
    let id = instance.asset(DATE).await;
    let path = format!("/api/v1/assets/{id}");
    let mut expected = json!({
        "file_name": "José.jpg",
        "type": "photo",
        "captured_at": DATE,
        "uploaded_at": "2024-06-15T10:30:05.250Z",
        "favorite": false,
        "archived": false,
        "trashed": false,
    });
    assert_eq!(instance.get(&path).await.json(), expected);
    instance.complete(id, THUMB, PREVIEW).await;
    expected["preview_v"] = hash(PREVIEW).into();
    assert_eq!(instance.get(&path).await.json(), expected);
    // 2024-07-01T00:00:00.000Z.
    instance
        .update(
            id,
            "UPDATE assets SET favorite = 1, archived = 1, trashed_at = 1719792000000 WHERE id = ?",
        )
        .await;
    expected["favorite"] = true.into();
    expected["archived"] = true.into();
    expected["trashed"] = true.into();
    expected["trashed_at"] = "2024-07-01T00:00:00.000Z".into();
    assert_eq!(instance.get(&path).await.json(), expected);
    for path in [
        format!("/api/v1/assets/{}", Id::generate()),
        "/api/v1/assets/x".to_owned(),
    ] {
        assert_eq!(
            instance.get(&path).await.status,
            StatusCode::NOT_FOUND,
            "{path}"
        );
    }
}

#[tokio::test]
async fn months_are_counted_newest_first() {
    let instance = Instance::new().await;
    for date in [
        "2023-12-31T23:59:59.999",
        "2024-06-01T00:00:00.000",
        "2024-06-30T23:59:59.999",
        "2024-01-01T00:00:00.000",
    ] {
        instance.asset(date).await;
    }
    assert_eq!(
        instance.get("/api/v1/timeline/buckets").await.json(),
        json!({ "items": [
            { "month": "2024-06", "count": 2 },
            { "month": "2024-01", "count": 1 },
            { "month": "2023-12", "count": 1 },
        ]})
    );
    for (month, count) in [("2024-06", 2), ("2023-12", 1), ("2024-02", 0)] {
        let answer = instance
            .get(&format!("/api/v1/timeline/buckets/{month}"))
            .await;
        assert_eq!(answer.ids().len(), count, "{month}");
        assert_eq!(answer.json()["next_cursor"], Value::Null, "{month}");
    }
}

#[tokio::test]
async fn items_carry_their_state() {
    let instance = Instance::new().await;
    let unqueued = instance.asset("2024-06-05T00:00:00.000").await;
    let queued = instance.asset("2024-06-04T00:00:00.000").await;
    instance.job(queued, "queued").await;
    let failed = instance.asset("2024-06-03T00:00:00.000").await;
    instance.job(failed, "failed").await;
    let ready = instance.asset("2024-06-02T00:00:00.000").await;
    instance.complete(ready, THUMB, PREVIEW).await;
    // A regeneration that failed leaves the result in place.
    instance.job(ready, "failed").await;

    let item = |id: Id, date: &str, state: &str| {
        json!({
            "id": id.to_string(),
            "captured_at": date,
            "width": 40,
            "height": 30,
            "type": "photo",
            "state": state,
            "favorite": false,
            "archived": false,
        })
    };
    let mut ready = item(ready, "2024-06-02T00:00:00.000", "ready");
    ready["thumbhash"] = "+wEC".into();
    ready["v"] = hash(THUMB).into();
    assert_eq!(
        instance
            .get("/api/v1/timeline/buckets/2024-06")
            .await
            .json()["items"],
        json!([
            item(unqueued, "2024-06-05T00:00:00.000", "processing"),
            item(queued, "2024-06-04T00:00:00.000", "processing"),
            item(failed, "2024-06-03T00:00:00.000", "failed"),
            ready,
        ])
    );
}

#[tokio::test]
async fn a_month_is_paged_newest_first_with_ties_by_id() {
    let instance = Instance::new().await;
    let mut ids: Vec<Id> = (0..2001).map(|_| Id::generate()).collect();
    let mut database = instance.database().await;
    let mut transaction = database.begin().await.expect("begin");
    for id in &ids {
        insert_asset(&mut transaction, *id, instance.owner, DATE).await;
    }
    transaction.commit().await.expect("commit");
    let newest = instance.asset("2024-06-15T10:30:05.251").await;
    let oldest = instance.asset("2024-06-15T10:30:05.249").await;
    ids.sort();
    let expected: Vec<String> = std::iter::once(newest)
        .chain(ids.into_iter().rev())
        .chain([oldest])
        .map(|id| id.to_string())
        .collect();

    let bucket = "/api/v1/timeline/buckets/2024-06";
    let mut seen = Vec::new();
    let mut path = bucket.to_owned();
    for size in [1000, 1000, 3] {
        let page = instance.get(&path).await;
        let items = page.ids();
        assert_eq!(items.len(), size, "{path}");
        seen.extend(items);
        let cursor = page.json()["next_cursor"].as_str().map(str::to_owned);
        assert_eq!(cursor.is_some(), size == 1000, "{path}");
        path = format!("{bucket}?cursor={}", cursor.unwrap_or_default());
        // What arrives meanwhile moves nothing.
        instance.asset("2024-06-20T00:00:00.000").await;
    }
    assert_eq!(seen, expected);
}

#[tokio::test]
async fn exactly_one_page_has_no_next_one() {
    let instance = Instance::new().await;
    let mut database = instance.database().await;
    let mut transaction = database.begin().await.expect("begin");
    for _ in 0..1000 {
        insert_asset(&mut transaction, Id::generate(), instance.owner, DATE).await;
    }
    transaction.commit().await.expect("commit");
    let page = instance.get("/api/v1/timeline/buckets/2024-06").await;
    assert_eq!(page.ids().len(), 1000);
    assert_eq!(page.json()["next_cursor"], Value::Null);
}

#[tokio::test]
async fn malformed_months_and_cursors_are_named() {
    let instance = Instance::new().await;
    let other_month = format!("2024-07?cursor={DATE}_{}", Id::generate());
    for (path, field) in [
        ("2024-13", "month"),
        ("2024", "month"),
        ("june", "month"),
        ("2024-06?cursor=", "cursor"),
        ("2024-06?cursor=x", "cursor"),
        (&other_month, "cursor"),
    ] {
        let answer = instance
            .get(&format!("/api/v1/timeline/buckets/{path}"))
            .await;
        assert_eq!(answer.status, StatusCode::BAD_REQUEST, "{path}");
        let body: Value = serde_json::from_slice(&answer.body).expect("json");
        assert_eq!(body["errors"][0]["code"], "request.invalid", "{path}");
        assert_eq!(body["errors"][0]["field"], field, "{path}");
    }
}

#[tokio::test]
async fn each_view_shows_its_assets() {
    let instance = Instance::new().await;
    let plain = instance.asset("2024-06-05T00:00:00.000").await;
    let favorite = instance.asset("2024-06-04T00:00:00.000").await;
    instance
        .update(favorite, "UPDATE assets SET favorite = 1 WHERE id = ?")
        .await;
    let archived = instance.asset("2024-05-03T00:00:00.000").await;
    let archived_favorite = instance.asset("2024-05-02T00:00:00.000").await;
    instance
        .update(archived, "UPDATE assets SET archived = 1 WHERE id = ?")
        .await;
    instance
        .update(
            archived_favorite,
            "UPDATE assets SET archived = 1, favorite = 1 WHERE id = ?",
        )
        .await;
    // Trashed on 2024-07-01T00:00:00.000Z, whatever its flags.
    let trashed = instance.asset("2024-06-01T00:00:00.000").await;
    instance
        .update(
            trashed,
            "UPDATE assets SET favorite = 1, archived = 1, trashed_at = 1719792000000 WHERE id = ?",
        )
        .await;
    let purging = instance.asset("2024-06-01T00:00:00.000").await;
    instance
        .update(
            purging,
            "UPDATE assets SET trashed_at = 1719792000000, purging = 1 WHERE id = ?",
        )
        .await;

    // Every test asset was uploaded on 2024-06-15 UTC.
    for (view, months, ids) in [
        ("", vec![("2024-06", 2)], vec![plain, favorite]),
        ("favorites", vec![("2024-06", 1)], vec![favorite]),
        (
            "archive",
            vec![("2024-05", 2)],
            vec![archived, archived_favorite],
        ),
        ("recent", vec![("2024-06", 2)], vec![favorite, plain]),
        ("trash", vec![("2024-07", 1)], vec![trashed]),
    ] {
        let query = if view.is_empty() {
            String::new()
        } else {
            format!("?view={view}")
        };
        let items: Vec<Value> = months
            .iter()
            .map(|(month, count)| json!({ "month": month, "count": count }))
            .collect();
        assert_eq!(
            instance
                .get(&format!("/api/v1/timeline/buckets{query}"))
                .await
                .json(),
            json!({ "items": items }),
            "{view}"
        );
        let (month, _) = months[0];
        let mut expected: Vec<String> = ids.iter().map(Id::to_string).collect();
        if view == "recent" {
            // Same upload time: newest id first.
            expected.sort_unstable_by(|a, b| b.cmp(a));
        }
        let page = instance
            .get(&format!("/api/v1/timeline/buckets/{month}{query}"))
            .await;
        assert_eq!(page.ids(), expected, "{view}");
        let flags: Vec<(bool, bool)> = page.json()["items"]
            .as_array()
            .expect("items")
            .iter()
            .map(|item| {
                let flag = |name: &str| item[name].as_bool().expect(name);
                (flag("favorite"), flag("archived"))
            })
            .collect();
        let expected_flags: Vec<(bool, bool)> = ids
            .iter()
            .map(|id| match *id {
                id if id == favorite => (true, false),
                id if id == archived => (false, true),
                id if id == archived_favorite || id == trashed => (true, true),
                _ => (false, false),
            })
            .collect();
        if view != "recent" {
            assert_eq!(flags, expected_flags, "{view}");
        }
    }
}

#[tokio::test]
async fn recent_and_trash_group_by_their_utc_month_and_add_their_instant() {
    let instance = Instance::new().await;
    // Captured in 2020, uploaded on the last millisecond of May 2024 UTC and
    // on the first of June.
    let may = instance.asset("2020-01-01T00:00:00.000").await;
    instance
        .update(
            may,
            "UPDATE assets SET uploaded_at = 1717199999999 WHERE id = ?",
        )
        .await;
    let june = instance.asset("2020-01-02T00:00:00.000").await;
    instance
        .update(
            june,
            "UPDATE assets SET uploaded_at = 1717200000000 WHERE id = ?",
        )
        .await;
    assert_eq!(
        instance
            .get("/api/v1/timeline/buckets?view=recent")
            .await
            .json(),
        json!({ "items": [
            { "month": "2024-06", "count": 1 },
            { "month": "2024-05", "count": 1 },
        ]})
    );
    let page = instance
        .get("/api/v1/timeline/buckets/2024-05?view=recent")
        .await
        .json();
    assert_eq!(page["items"][0]["id"], may.to_string());
    assert_eq!(page["items"][0]["uploaded_at"], "2024-05-31T23:59:59.999Z");
    assert_eq!(page["items"][0].get("trashed_at"), None);

    // Trashed in that order: what was deleted last comes first.
    instance
        .update(
            may,
            "UPDATE assets SET trashed_at = 1717200000001 WHERE id = ?",
        )
        .await;
    instance
        .update(
            june,
            "UPDATE assets SET trashed_at = 1717200000000 WHERE id = ?",
        )
        .await;
    let page = instance
        .get("/api/v1/timeline/buckets/2024-06?view=trash")
        .await
        .json();
    let items = page["items"].as_array().expect("items");
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["id"], may.to_string());
    assert_eq!(items[0]["trashed_at"], "2024-06-01T00:00:00.001Z");
    assert_eq!(items[1]["trashed_at"], "2024-06-01T00:00:00.000Z");
    assert_eq!(items[0].get("uploaded_at"), None);
    assert_eq!(
        instance
            .get("/api/v1/timeline/buckets?view=recent")
            .await
            .json(),
        json!({ "items": [] }),
        "trashed assets are not recent"
    );
}

#[tokio::test]
async fn the_trash_is_paged_by_its_own_order_with_ties_by_id() {
    let instance = Instance::new().await;
    let mut ids: Vec<Id> = (0..1001).map(|_| Id::generate()).collect();
    let mut database = instance.database().await;
    let mut transaction = database.begin().await.expect("begin");
    for id in &ids {
        insert_asset(&mut transaction, *id, instance.owner, DATE).await;
    }
    // One bulk trash on 2024-06-20T00:00:00.000Z.
    sqlx::query("UPDATE assets SET trashed_at = 1718841600000")
        .execute(&mut *transaction)
        .await
        .expect("trash them");
    transaction.commit().await.expect("commit");
    let last = instance.asset(DATE).await;
    instance
        .update(
            last,
            "UPDATE assets SET trashed_at = 1718841600001 WHERE id = ?",
        )
        .await;
    ids.sort();
    let expected: Vec<String> = std::iter::once(last)
        .chain(ids.into_iter().rev())
        .map(|id| id.to_string())
        .collect();

    let bucket = "/api/v1/timeline/buckets/2024-06?view=trash";
    let first = instance.get(bucket).await;
    let cursor = first.json()["next_cursor"]
        .as_str()
        .expect("a next page")
        .to_owned();
    let second = instance.get(&format!("{bucket}&cursor={cursor}")).await;
    assert_eq!(second.json()["next_cursor"], Value::Null);
    let seen: Vec<String> = first.ids().into_iter().chain(second.ids()).collect();
    assert_eq!(seen, expected);

    // A capture date cursor is not one of the trash.
    let answer = instance
        .get(&format!("{bucket}&cursor={DATE}_{}", Id::generate()))
        .await;
    assert_eq!(answer.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn recently_added_is_paged_by_upload_time_with_ties_by_id() {
    let instance = Instance::new().await;
    // Every test asset was uploaded at the same instant.
    let mut ids: Vec<Id> = (0..1001).map(|_| Id::generate()).collect();
    let mut database = instance.database().await;
    let mut transaction = database.begin().await.expect("begin");
    for id in &ids {
        insert_asset(
            &mut transaction,
            *id,
            instance.owner,
            "2020-01-01T00:00:00.000",
        )
        .await;
    }
    transaction.commit().await.expect("commit");
    let earlier = instance.asset(DATE).await;
    instance
        .update(
            earlier,
            "UPDATE assets SET uploaded_at = 1718447405249 WHERE id = ?",
        )
        .await;
    ids.sort();
    let expected: Vec<String> = ids
        .into_iter()
        .rev()
        .chain([earlier])
        .map(|id| id.to_string())
        .collect();

    let bucket = "/api/v1/timeline/buckets/2024-06?view=recent";
    let first = instance.get(bucket).await;
    let cursor = first.json()["next_cursor"]
        .as_str()
        .expect("a next page")
        .to_owned();
    let second = instance.get(&format!("{bucket}&cursor={cursor}")).await;
    assert_eq!(second.json()["next_cursor"], Value::Null);
    let seen: Vec<String> = first.ids().into_iter().chain(second.ids()).collect();
    assert_eq!(seen, expected);
}

#[tokio::test]
async fn instants_at_the_edges_of_time_fall_in_their_month() {
    let instance = Instance::new().await;
    // 1969-12-31T23:59:59.999Z.
    let id = instance.asset(DATE).await;
    instance
        .update(id, "UPDATE assets SET trashed_at = -1 WHERE id = ?")
        .await;
    assert_eq!(
        instance
            .get("/api/v1/timeline/buckets?view=trash")
            .await
            .json(),
        json!({ "items": [{ "month": "1969-12", "count": 1 }] })
    );
    let page = instance
        .get("/api/v1/timeline/buckets/1969-12?view=trash")
        .await;
    assert_eq!(page.ids(), [id.to_string()]);
    assert_eq!(
        page.json()["items"][0]["trashed_at"],
        "1969-12-31T23:59:59.999Z"
    );

    // 10000-01-01T00:00:00.000Z is past 9999-12.
    let answer = instance
        .get(&format!(
            "/api/v1/timeline/buckets/9999-12?view=recent&cursor=253402300800000_{id}"
        ))
        .await;
    assert_eq!(answer.status, StatusCode::BAD_REQUEST);
    let answer = instance
        .get(&format!(
            "/api/v1/timeline/buckets/9999-12?view=recent&cursor=253402300799999_{id}"
        ))
        .await;
    assert_eq!(answer.status, StatusCode::OK);
}

#[tokio::test]
async fn an_unknown_view_is_named() {
    let instance = Instance::new().await;
    for view in ["timeline", "search", "album", "Trash", ""] {
        for path in [
            format!("/api/v1/timeline/buckets?view={view}"),
            format!("/api/v1/timeline/buckets/2024-06?view={view}"),
        ] {
            let answer = instance.get(&path).await;
            assert_eq!(answer.status, StatusCode::BAD_REQUEST, "{path}");
            let body: Value = serde_json::from_slice(&answer.body).expect("json");
            assert_eq!(body["errors"][0]["code"], "request.invalid", "{path}");
            assert_eq!(body["errors"][0]["field"], "view", "{path}");
        }
    }
}

#[tokio::test]
async fn only_long_json_is_compressed() {
    let instance = Instance::new().await;
    let thumb: &'static [u8] = &[b'a'; 4096];
    let id = instance.asset(DATE).await;
    instance.complete(id, thumb, PREVIEW).await;
    let gzip = [(header::ACCEPT_ENCODING, "gzip, br")];
    let bucket = "/api/v1/timeline/buckets/2024-06";
    let small = instance.get_with(bucket, &gzip).await;
    assert_eq!(small.ids(), [id.to_string()]);
    assert_eq!(small.header(header::CONTENT_ENCODING), "");

    for _ in 0..10 {
        instance.asset(DATE).await;
    }
    let plain = instance.get(bucket).await;
    assert_eq!(plain.ids().len(), 11);
    assert_eq!(plain.header(header::CONTENT_ENCODING), "");
    let compressed = instance.get_with(bucket, &gzip).await;
    assert_eq!(compressed.status, StatusCode::OK);
    assert_eq!(compressed.header(header::CONTENT_ENCODING), "gzip");
    assert_eq!(compressed.header(header::CONTENT_TYPE), "application/json");
    assert_eq!(compressed.header(header::VARY), "accept-encoding");
    assert_eq!(compressed.body[..2], [0x1f, 0x8b], "gzip");
    assert!(
        compressed.body.len() < plain.body.len(),
        "{} of {}",
        compressed.body.len(),
        plain.body.len()
    );

    let url = format!("/api/v1/assets/{id}/thumb?v={}", hash(thumb));
    let media = instance.get_with(&url, &gzip).await;
    assert_eq!(media.header(header::CONTENT_ENCODING), "");
    assert_eq!(media.body, thumb);
}

#[tokio::test]
async fn videos_carry_their_type_and_duration() {
    let instance = Instance::new().await;
    let mp4 = instance
        .video("2024-06-03T00:00:00.000", "mp4", Some(2000))
        .await;
    let mov = instance.video("2024-06-02T00:00:00.000", "mov", None).await;
    let photo = instance.asset("2024-06-01T00:00:00.000").await;
    let items = instance
        .get("/api/v1/timeline/buckets/2024-06")
        .await
        .json()["items"]
        .clone();
    let shown: Vec<(Value, Value, Option<&Value>)> = items
        .as_array()
        .expect("items")
        .iter()
        .map(|item| {
            (
                item["id"].clone(),
                item["type"].clone(),
                item.get("duration"),
            )
        })
        .collect();
    assert_eq!(
        shown,
        [
            (mp4.to_string().into(), "video".into(), Some(&json!(2000))),
            (mov.to_string().into(), "video".into(), None),
            (photo.to_string().into(), "photo".into(), None),
        ],
        "a duration only when known"
    );
    let detail = instance.get(&format!("/api/v1/assets/{mov}")).await.json();
    assert_eq!(detail["type"], "video");
}

const ORIGINAL: &[u8] = b"the bytes of an original";

#[tokio::test]
async fn originals_are_served_inline_for_good() {
    let instance = Instance::new().await;
    let id = instance.asset(DATE).await;
    let etag = instance.original(id, ORIGINAL, "José.jpg", "jpeg").await;
    let url = format!("/api/v1/assets/{id}/original");
    let answer = instance.get(&url).await;
    assert_eq!(answer.status, StatusCode::OK);
    assert_eq!(answer.body, ORIGINAL);
    assert_eq!(answer.header(header::CONTENT_TYPE), "image/jpeg");
    assert_eq!(answer.header(header::ETAG), etag);
    assert_eq!(answer.header(header::CACHE_CONTROL), IMMUTABLE);
    assert_eq!(answer.header(header::CONTENT_SECURITY_POLICY), "sandbox");
    assert_eq!(answer.header(header::X_CONTENT_TYPE_OPTIONS), "nosniff");
    assert_eq!(answer.header(header::ACCEPT_RANGES), "bytes");
    assert_eq!(answer.header(header::CONTENT_DISPOSITION), "", "inline");
    assert_eq!(answer.header(header::LAST_MODIFIED), "");

    for if_range in [None, Some(etag.as_str())] {
        let mut headers = vec![(header::RANGE, "bytes=4-8")];
        headers.extend(if_range.map(|value| (header::IF_RANGE, value)));
        let answer = instance.get_with(&url, &headers).await;
        assert_eq!(answer.status, StatusCode::PARTIAL_CONTENT);
        assert_eq!(answer.body, &ORIGINAL[4..=8]);
        assert_eq!(answer.header(header::CONTENT_TYPE), "image/jpeg");
        assert_eq!(answer.header(header::ETAG), etag);
        assert_eq!(answer.header(header::CACHE_CONTROL), IMMUTABLE);
    }
    let answer = instance
        .get_with(
            &url,
            &[
                (header::RANGE, "bytes=4-8"),
                (header::IF_RANGE, "\"other\""),
            ],
        )
        .await;
    assert_eq!(answer.status, StatusCode::OK, "a range of other bytes");
    assert_eq!(answer.body, ORIGINAL);

    for value in [etag.clone(), format!("W/{etag}"), "*".to_owned()] {
        let answer = instance
            .get_with(&url, &[(header::IF_NONE_MATCH, &value)])
            .await;
        assert_eq!(answer.status, StatusCode::NOT_MODIFIED, "{value}");
        assert_eq!(answer.header(header::ETAG), etag);
        assert_eq!(answer.header(header::CACHE_CONTROL), IMMUTABLE);
        assert_eq!(answer.body, "");
    }
    // Conditions on the file's own size and time never apply.
    for (name, value) in [
        (header::IF_MODIFIED_SINCE, "Fri, 01 Jan 2100 00:00:00 GMT"),
        (header::IF_UNMODIFIED_SINCE, "Thu, 01 Jan 1970 00:00:00 GMT"),
        (header::IF_MATCH, "\"other\""),
    ] {
        let answer = instance.get_with(&url, &[(name.clone(), value)]).await;
        assert_eq!(answer.status, StatusCode::OK, "{name}");
    }
    let outside = instance
        .get_with(&url, &[(header::RANGE, "bytes=100-")])
        .await;
    assert_eq!(outside.status, StatusCode::RANGE_NOT_SATISFIABLE);
    assert_eq!(outside.header(header::CACHE_CONTROL), "no-store");
}

#[tokio::test]
async fn each_format_has_its_own_content_type_whatever_the_name() {
    let instance = Instance::new().await;
    for (format, content_type) in [
        ("jpeg", "image/jpeg"),
        ("png", "image/png"),
        ("heic", "image/heic"),
        ("avif", "image/avif"),
        ("webp", "image/webp"),
        ("mp4", "video/mp4"),
        ("mov", "video/quicktime"),
    ] {
        let id = instance.asset(DATE).await;
        // Bytes and a name that say HTML.
        instance
            .original(id, b"<html><script>alert(1)</script>", "page.html", format)
            .await;
        // Where an upload named so goes, so the file's own guess is `text/html`.
        instance
            .move_original(id, &format!("library/u/{id}-page.html"))
            .await;
        let answer = instance.get(&format!("/api/v1/assets/{id}/original")).await;
        assert_eq!(answer.status, StatusCode::OK, "{format}");
        assert_eq!(
            answer.header(header::CONTENT_TYPE),
            content_type,
            "{format}"
        );
        assert_eq!(answer.header(header::CONTENT_SECURITY_POLICY), "sandbox");
    }
}

#[tokio::test]
async fn a_download_is_named_after_the_upload_with_the_detected_extension() {
    let instance = Instance::new().await;
    for (file_name, format, disposition) in [
        (
            "José.jpg",
            "jpeg",
            "attachment; filename=\"Jos_.jpg\"; filename*=UTF-8''Jos%C3%A9.jpg",
        ),
        (
            "IMG_0001.JPEG",
            "jpeg",
            "attachment; filename=\"IMG_0001.JPEG\"; filename*=UTF-8''IMG_0001.JPEG",
        ),
        (
            "clip.MOV",
            "mov",
            "attachment; filename=\"clip.MOV\"; filename*=UTF-8''clip.MOV",
        ),
        (
            "clip.mp4",
            "mov",
            "attachment; filename=\"clip.mp4.mov\"; filename*=UTF-8''clip.mp4.mov",
        ),
        (
            "IMG_0001.HEIC",
            "heic",
            "attachment; filename=\"IMG_0001.HEIC\"; filename*=UTF-8''IMG_0001.HEIC",
        ),
        (
            "DSC1.HIF",
            "heic",
            "attachment; filename=\"DSC1.HIF\"; filename*=UTF-8''DSC1.HIF",
        ),
        (
            "a.heif",
            "heic",
            "attachment; filename=\"a.heif\"; filename*=UTF-8''a.heif",
        ),
        (
            "a.heic",
            "avif",
            "attachment; filename=\"a.heic.avif\"; filename*=UTF-8''a.heic.avif",
        ),
        (
            "scan",
            "png",
            "attachment; filename=\"scan.png\"; filename*=UTF-8''scan.png",
        ),
        // As stored from `photo<U+202E>gpj.exe`.
        (
            "photo_gpj.exe",
            "webp",
            "attachment; filename=\"photo_gpj.exe.webp\"; filename*=UTF-8''photo_gpj.exe.webp",
        ),
        (
            "a \"b\" 50%\\c.mp4",
            "mp4",
            "attachment; filename=\"a _b_ 50__c.mp4\"; filename*=UTF-8''a%20%22b%22%2050%25%5Cc.mp4",
        ),
        (
            "../x;y.png",
            "png",
            "attachment; filename=\".._x_y.png\"; filename*=UTF-8''..%2Fx%3By.png",
        ),
    ] {
        let id = instance.asset(DATE).await;
        instance.original(id, ORIGINAL, file_name, format).await;
        let answer = instance
            .get(&format!("/api/v1/assets/{id}/original?download"))
            .await;
        assert_eq!(answer.status, StatusCode::OK, "{file_name}");
        assert_eq!(answer.body, ORIGINAL, "{file_name}");
        assert_eq!(
            answer.header(header::CONTENT_DISPOSITION),
            disposition,
            "{file_name}"
        );
        let ranged = instance
            .get_with(
                &format!("/api/v1/assets/{id}/original?download=1"),
                &[(header::RANGE, "bytes=0-3")],
            )
            .await;
        assert_eq!(ranged.status, StatusCode::PARTIAL_CONTENT, "{file_name}");
        assert_eq!(
            ranged.header(header::CONTENT_DISPOSITION),
            disposition,
            "{file_name}: a range of a download"
        );
    }
}

#[tokio::test]
async fn a_head_or_a_refusal_of_an_original_follows_the_same_rules() {
    let instance = Instance::new().await;
    let id = instance.asset(DATE).await;
    let etag = instance.original(id, ORIGINAL, "José.jpg", "jpeg").await;
    let download = format!("/api/v1/assets/{id}/original?download");
    let head = instance
        .send(request(&instance.session, Method::HEAD, &download))
        .await;
    assert_eq!(head.status, StatusCode::OK);
    assert_eq!(head.body, "");
    assert_eq!(
        head.header(header::CONTENT_LENGTH),
        ORIGINAL.len().to_string()
    );
    assert_eq!(head.header(header::CONTENT_TYPE), "image/jpeg");
    assert_eq!(head.header(header::ETAG), etag);
    assert_eq!(head.header(header::CACHE_CONTROL), IMMUTABLE);
    assert!(
        head.header(header::CONTENT_DISPOSITION)
            .starts_with("attachment;"),
        "a HEAD of a download is one too"
    );

    let not_modified = instance
        .get_with(&download, &[(header::IF_NONE_MATCH, &etag)])
        .await;
    assert_eq!(not_modified.status, StatusCode::NOT_MODIFIED);
    assert_eq!(not_modified.header(header::CACHE_CONTROL), IMMUTABLE);
    assert_eq!(not_modified.header(header::CONTENT_DISPOSITION), "");
    let outside = instance
        .get_with(&download, &[(header::RANGE, "bytes=100-")])
        .await;
    assert_eq!(outside.status, StatusCode::RANGE_NOT_SATISFIABLE);
    assert_eq!(outside.header(header::CACHE_CONTROL), "no-store");
    assert_eq!(outside.header(header::CONTENT_DISPOSITION), "");
    let repeated = instance
        .get(&format!(
            "/api/v1/assets/{id}/original?download=1&download=2"
        ))
        .await;
    assert_eq!(repeated.status, StatusCode::BAD_REQUEST);
    assert_eq!(repeated.header(header::CACHE_CONTROL), "no-store");
    assert_eq!(repeated.header(header::CONTENT_DISPOSITION), "");
}
