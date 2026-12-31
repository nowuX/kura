//! The album routes (design/api.md#albums) through the real router: the list,
//! an album's header, creating, renaming and deleting, adding and removing
//! assets with the bulk actions, and the album view of the timeline.

use std::path::{Path, PathBuf};

use api::{
    accounts::{auth::now_ms, token::Secret},
    app::{AppState, Settings, router},
    jobs::Stage,
    repository::{Claim, CodecOutcome, NewSession, NewUser, Repository},
};
use axum::body::Body;
use bytes::Bytes;
use common::{
    config::{DEFAULT_TRASH_RETENTION_DAYS, Limits, PublicUrl, UploadLimits},
    id::Id,
    storage::DerivedKind,
};
use http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::{Connection, SqliteConnection, sqlite::SqliteConnectOptions};
use tower::ServiceExt;

const ORIGIN: &str = "https://photos.example.com";

struct Instance {
    state: AppState,
    data: PathBuf,
    owner: Id,
    session: Secret,
}

impl Instance {
    async fn new() -> Self {
        Self::with_upload_limits(UploadLimits::default()).await
    }

    async fn with_upload_limits(upload_limits: UploadLimits) -> Self {
        let data =
            Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("album-api-{}", Id::generate()));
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
            upload_limits,
            limits: Limits::default(),
            trash_retention_days: DEFAULT_TRASH_RETENTION_DAYS,
            web_dir: "no SPA build".into(),
        };
        let store = common::storage::Store::new(data.clone());
        let state = AppState::new(repository, store, settings, None);
        let session = session(&state, owner).await;
        Self {
            state,
            data,
            owner,
            session,
        }
    }

    /// Another user, with a session.
    async fn other_user(&self) -> Secret {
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

    async fn send_as(
        &self,
        session: &Secret,
        method: &str,
        path: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::ORIGIN, ORIGIN)
            .header(
                header::COOKIE,
                format!("__Host-kura_session={}", session.expose()),
            );
        if body.is_some() {
            request = request.header(header::CONTENT_TYPE, "application/json");
        }
        let request = request
            .body(body.map_or_else(Body::empty, |body| Body::from(body.to_string())))
            .expect("request");
        let response = router(self.state.clone())
            .oneshot(request)
            .await
            .expect("the router never fails");
        let status = response.status();
        let body = response
            .into_body()
            .collect()
            .await
            .expect("body")
            .to_bytes();
        (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
    }

    async fn send(&self, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        self.send_as(&self.session, method, path, body).await
    }

    /// Creates an album, returning its id.
    async fn create(&self, name: &str) -> Id {
        self.create_as(&self.session, name).await
    }

    /// Creates an album as `session`'s user, returning its id.
    async fn create_as(&self, session: &Secret, name: &str) -> Id {
        let (status, body) = self
            .send_as(
                session,
                "POST",
                "/api/v1/albums",
                Some(json!({ "name": name })),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        body["id"].as_str().expect("id").parse().expect("an id")
    }

    async fn list(&self) -> Vec<Value> {
        let (status, body) = self.send("GET", "/api/v1/albums", None).await;
        assert_eq!(status, StatusCode::OK, "the list: {body}");
        body["items"].as_array().expect("items").clone()
    }

    async fn rename(&self, id: Id, name: &str) -> (StatusCode, Value) {
        self.send(
            "PATCH",
            &format!("/api/v1/albums/{id}"),
            Some(json!({ "name": name })),
        )
        .await
    }

    /// Uploads a fixture, returning the new asset.
    async fn upload(&self, file: &str) -> Id {
        self.upload_as(&self.session, file).await
    }

    /// Uploads a fixture as `session`'s user, returning the new asset.
    async fn upload_as(&self, session: &Secret, file: &str) -> Id {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../common/tests/fixtures")
            .join(file);
        let bytes = std::fs::read(path).expect("read the fixture");
        let request = Request::post("/api/v1/assets?filename=a.jpg&mtime=1718447405250&tz=UTC")
            .header(header::ORIGIN, ORIGIN)
            .header(
                header::COOKIE,
                format!("__Host-kura_session={}", session.expose()),
            )
            .header(header::CONTENT_LENGTH, bytes.len())
            .body(Body::from(bytes))
            .expect("request");
        let response = router(self.state.clone())
            .oneshot(request)
            .await
            .expect("the router never fails");
        assert_eq!(response.status(), StatusCode::CREATED, "upload {file}");
        let body = response
            .into_body()
            .collect()
            .await
            .expect("body")
            .to_bytes();
        let body: Value = serde_json::from_slice(&body).expect("json");
        body["id"].as_str().expect("id").parse().expect("an id")
    }

    /// Completes the only pending `codec` job, returning the thumbnail's `v`.
    async fn complete(&self, thumb: &'static [u8]) -> String {
        let repository = self.state.repository();
        let lease = Secret::generate();
        let jobs = repository
            .claim_jobs(Claim {
                stage: Stage::Codec,
                worker_id: "w",
                slots: 1,
                lease_hash: &lease.hash(),
                now: now_ms(),
            })
            .await
            .expect("claim");
        let store = self.state.store();
        let thumb = store
            .put_derived(DerivedKind::Thumb, "webp", Bytes::from_static(thumb))
            .await
            .expect("store");
        let preview = store
            .put_derived(DerivedKind::Preview, "webp", Bytes::from_static(b"preview"))
            .await
            .expect("store");
        let mut writer = repository.result_writer().await.expect("the writer");
        writer
            .begin_result(jobs[0].id, &lease.hash(), now_ms())
            .await
            .expect("begin")
            .complete(CodecOutcome {
                thumb_key: &thumb,
                preview_key: &preview,
                thumbhash: &[1],
                camera: None,
            })
            .await
            .expect("complete");
        let (hash, _) = thumb.derived_name().expect("a derived key");
        hash.to_owned()
    }

    /// Sets an asset's capture date and puts it in an album.
    async fn put(&self, album: Id, asset: Id, captured_at: &str) {
        let mut database = self.database().await;
        sqlx::query("UPDATE assets SET captured_at = ? WHERE id = ?")
            .bind(captured_at)
            .bind(asset.as_bytes().as_slice())
            .execute(&mut database)
            .await
            .expect("date it");
        sqlx::query("INSERT INTO album_entries (album_id, asset_id, added_at) VALUES (?, ?, 0)")
            .bind(album.as_bytes().as_slice())
            .bind(asset.as_bytes().as_slice())
            .execute(&mut database)
            .await
            .expect("add to the album");
    }

    async fn set_changed_at(&self, album: Id, changed_at: i64) {
        sqlx::query("UPDATE albums SET changed_at = ? WHERE id = ?")
            .bind(changed_at)
            .bind(album.as_bytes().as_slice())
            .execute(&mut self.database().await)
            .await
            .expect("set its last change");
    }

    async fn changed_at(&self, album: Id) -> i64 {
        sqlx::query_scalar("SELECT changed_at FROM albums WHERE id = ?")
            .bind(album.as_bytes().as_slice())
            .fetch_one(&mut self.database().await)
            .await
            .expect("its last change")
    }

    async fn bulk(&self, action: &str, ids: &[Id]) {
        let ids: Vec<String> = ids.iter().map(Id::to_string).collect();
        let (status, _) = self
            .send(
                "POST",
                "/api/v1/assets/bulk",
                Some(json!({ "ids": ids, "action": action })),
            )
            .await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{action}");
    }

    /// `album_add` or `album_remove` as `session`'s user.
    async fn album_bulk_as(
        &self,
        session: &Secret,
        action: &str,
        album: Id,
        ids: &[Id],
    ) -> (StatusCode, Value) {
        let ids: Vec<String> = ids.iter().map(Id::to_string).collect();
        self.send_as(
            session,
            "POST",
            "/api/v1/assets/bulk",
            Some(json!({ "ids": ids, "action": action, "album": album.to_string() })),
        )
        .await
    }

    async fn album_bulk(&self, action: &str, album: Id, ids: &[Id]) -> StatusCode {
        self.album_bulk_as(&self.session, action, album, ids)
            .await
            .0
    }

    /// The assets of an album, in no order.
    async fn entries(&self, album: Id) -> Vec<Id> {
        let rows: Vec<Vec<u8>> = sqlx::query_scalar(
            "SELECT asset_id FROM album_entries WHERE album_id = ? ORDER BY asset_id",
        )
        .bind(album.as_bytes().as_slice())
        .fetch_all(&mut self.database().await)
        .await
        .expect("entries");
        rows.iter()
            .map(|id| Id::from_bytes(id.as_slice().try_into().expect("16 bytes")))
            .collect()
    }

    async fn count(&self, sql: &'static str) -> i64 {
        sqlx::query_scalar(sql)
            .fetch_one(&mut self.database().await)
            .await
            .expect("count")
    }
}

/// The ids of a page's items, in order.
fn item_ids(page: &Value) -> Vec<String> {
    page["items"]
        .as_array()
        .expect("items")
        .iter()
        .map(|item| item["id"].as_str().expect("id").to_owned())
        .collect()
}

async fn session(state: &AppState, user_id: Id) -> Secret {
    let secret = Secret::generate();
    let now = now_ms();
    state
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

fn code(body: &Value) -> (&str, Option<&str>) {
    let error = &body["errors"][0];
    (
        error["code"].as_str().expect("a code"),
        error["field"].as_str(),
    )
}

#[tokio::test]
async fn a_new_album_is_empty_and_the_owners() {
    let instance = Instance::new().await;
    let before = now_ms();
    let (status, created) = instance
        .send(
            "POST",
            "/api/v1/albums",
            Some(json!({ "name": "  Viaje a Jose\u{301}  " })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let id = created["id"].as_str().expect("id").to_owned();
    let changed_at = created["changed_at"].as_str().expect("changed_at");
    let changed_at: jiff::Timestamp = changed_at.parse().expect("RFC 3339");
    assert!(changed_at.as_millisecond() >= before);
    assert_eq!(
        created,
        json!({
            "id": id,
            "name": "Viaje a José",
            "owner": { "id": instance.owner.to_string(), "name": "owner" },
            "item_count": 0,
            "changed_at": created["changed_at"],
            "owned": true,
        }),
        "trimmed and NFC, with no dates or cover"
    );
    assert_eq!(instance.list().await, [created]);
    let (status, header) = instance
        .send("GET", &format!("/api/v1/albums/{id}"), None)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        header,
        json!({
            "id": id,
            "name": "Viaje a José",
            "owner": { "id": instance.owner.to_string(), "name": "owner" },
            "item_count": 0,
            "owned": true,
        })
    );
}

#[tokio::test]
async fn names_follow_the_rules_and_are_unique_per_owner_ignoring_case() {
    let instance = Instance::new().await;
    for (name, expected) in [
        ("", "album.name_invalid"),
        ("   ", "album.name_invalid"),
        ("trip\u{202E}", "album.name_invalid"),
        (&"a".repeat(201), "album.name_too_long"),
    ] {
        let (status, body) = instance
            .send("POST", "/api/v1/albums", Some(json!({ "name": name })))
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{name:?}");
        assert_eq!(code(&body), (expected, Some("name")), "{name:?}");
    }
    instance.create(&"é".repeat(200)).await;
    instance.create("Straße").await;
    let (status, body) = instance
        .send("POST", "/api/v1/albums", Some(json!({ "name": "STRASSE" })))
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(code(&body), ("album.name_taken", Some("name")));
    let (status, _) = instance
        .send("POST", "/api/v1/albums", Some(json!({})))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "no name");

    let other = instance.other_user().await;
    let (status, _) = instance
        .send_as(
            &other,
            "POST",
            "/api/v1/albums",
            Some(json!({ "name": "straße" })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "another owner may repeat it");
    assert_eq!(instance.list().await.len(), 2, "each sees only their own");
}

#[tokio::test]
async fn a_user_owns_at_most_a_thousand_albums() {
    let instance = Instance::new().await;
    let mut database = instance.database().await;
    sqlx::query(
        "WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM n WHERE i < 998)
         INSERT INTO albums (id, user_id, name, name_key, created_at, changed_at)
         SELECT unhex(printf('%032x', i + 1)), ?, 'album ' || i, 'album ' || i, 0, 0 FROM n",
    )
    .bind(instance.owner.as_bytes().as_slice())
    .execute(&mut database)
    .await
    .expect("insert albums");
    instance.create("the last one").await;
    let (status, body) = instance
        .send(
            "POST",
            "/api/v1/albums",
            Some(json!({ "name": "one more" })),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(code(&body).0, "album.limit_reached");
    let other = instance.other_user().await;
    let (status, _) = instance
        .send_as(
            &other,
            "POST",
            "/api/v1/albums",
            Some(json!({ "name": "one more" })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "the cap is per user");
}

#[tokio::test]
async fn below_the_free_space_reserve_albums_are_renamed_but_not_created() {
    let full = Instance::with_upload_limits(UploadLimits {
        min_free_space: u64::MAX,
        ..UploadLimits::default()
    })
    .await;
    let (status, body) = full
        .send("POST", "/api/v1/albums", Some(json!({ "name": "trip" })))
        .await;
    assert_eq!(status, StatusCode::INSUFFICIENT_STORAGE);
    assert_eq!(code(&body).0, "server.storage_full");
    let (status, body) = full
        .send("POST", "/api/v1/albums", Some(json!({ "name": "" })))
        .await;
    assert_eq!(
        (status, code(&body).0),
        (StatusCode::BAD_REQUEST, "album.name_invalid"),
        "the name is checked first"
    );

    let id = Id::generate();
    sqlx::query(
        "INSERT INTO albums (id, user_id, name, name_key, created_at, changed_at)
         VALUES (?, ?, 'trip', 'trip', 0, 0)",
    )
    .bind(id.as_bytes().as_slice())
    .bind(full.owner.as_bytes().as_slice())
    .execute(&mut full.database().await)
    .await
    .expect("insert an album");
    let (status, body) = full
        .send("POST", "/api/v1/albums", Some(json!({ "name": "TRIP" })))
        .await;
    assert_eq!(
        (status, code(&body).0),
        (StatusCode::INSUFFICIENT_STORAGE, "server.storage_full"),
        "the reserve before the name taken"
    );
    assert_eq!(full.rename(id, "holidays").await.0, StatusCode::NO_CONTENT);
    let (status, _) = full
        .send("DELETE", &format!("/api/v1/albums/{id}"), None)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn renaming_moves_the_album_up_only_when_the_name_changes() {
    let instance = Instance::new().await;
    let trip = instance.create("trip").await;
    let other = instance.create("other").await;
    instance.set_changed_at(trip, 1000).await;
    instance.set_changed_at(other, 2000).await;
    let names = |list: Vec<Value>| -> Vec<String> {
        list.iter()
            .map(|album| album["name"].as_str().expect("name").to_owned())
            .collect()
    };
    assert_eq!(names(instance.list().await), ["other", "trip"]);

    assert_eq!(
        instance.rename(trip, "trip").await.0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        instance.changed_at(trip).await,
        1000,
        "the same name changes nothing"
    );
    let (status, body) = instance.rename(other, "TRIP").await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(code(&body), ("album.name_taken", Some("name")));
    let (status, body) = instance.rename(other, "").await;
    assert_eq!(
        (status, code(&body).0),
        (StatusCode::BAD_REQUEST, "album.name_invalid")
    );
    assert_eq!(instance.changed_at(other).await, 2000, "refused: untouched");

    let before = now_ms();
    assert_eq!(
        instance.rename(trip, "Trip").await.0,
        StatusCode::NO_CONTENT
    );
    assert!(
        instance.changed_at(trip).await >= before,
        "a variant of its own name is a change"
    );
    assert_eq!(names(instance.list().await), ["Trip", "other"]);
}

#[tokio::test]
async fn albums_changed_at_the_same_time_are_ordered_by_id() {
    let instance = Instance::new().await;
    let first = instance.create("first").await;
    let second = instance.create("second").await;
    instance.set_changed_at(first, 1000).await;
    instance.set_changed_at(second, 1000).await;
    let ids: Vec<Value> = instance
        .list()
        .await
        .into_iter()
        .map(|album| album["id"].clone())
        .collect();
    assert_eq!(ids, [json!(second.to_string()), json!(first.to_string())]);
}

#[tokio::test]
async fn someone_elses_album_does_not_exist_for_the_caller() {
    let instance = Instance::new().await;
    let id = instance.create("trip").await;
    let other = instance.other_user().await;
    let path = format!("/api/v1/albums/{id}");
    for (method, body) in [
        ("GET", None),
        ("PATCH", Some(json!({ "name": "mine" }))),
        ("DELETE", None),
    ] {
        let (status, body) = instance.send_as(&other, method, &path, body).await;
        assert_eq!(
            (status, body),
            (StatusCode::NOT_FOUND, Value::Null),
            "{method}"
        );
    }
    for path in [
        "/api/v1/albums/not-an-id",
        &format!("/api/v1/albums/{}", Id::generate()),
    ] {
        let (status, _) = instance.send("GET", path, None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
    }
    assert_eq!(instance.list().await.len(), 1, "untouched");
}

#[tokio::test]
async fn deleting_an_album_keeps_its_assets() {
    let instance = Instance::new().await;
    let id = instance.create("trip").await;
    let asset = instance.upload("plain.jpg").await;
    instance.put(id, asset, "2024-06-15T12:00:00.000").await;
    let path = format!("/api/v1/albums/{id}");
    let (status, body) = instance.send("DELETE", &path, None).await;
    assert_eq!((status, body), (StatusCode::NO_CONTENT, Value::Null));
    assert_eq!(
        instance.send("GET", &path, None).await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        instance.send("DELETE", &path, None).await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(instance.list().await.len(), 0, "no album");
    assert_eq!(
        instance.count("SELECT COUNT(*) FROM album_entries").await,
        0
    );
    let (status, _) = instance
        .send("GET", &format!("/api/v1/assets/{asset}"), None)
        .await;
    assert_eq!(status, StatusCode::OK, "the asset stays");
}

#[tokio::test]
async fn counts_dates_and_cover_show_only_what_is_not_trashed() {
    let instance = Instance::new().await;
    let id = instance.create("trip").await;
    let older = instance.upload("plain.jpg").await;
    let older_v = instance.complete(b"older").await;
    let newest_ready = instance.upload("plain.png").await;
    let newest_v = instance.complete(b"newest").await;
    let processing = instance.upload("progressive.jpg").await;
    let trashed = instance.upload("no-date.jpg").await;
    instance.put(id, older, "2023-01-02T03:04:05.000").await;
    instance
        .put(id, newest_ready, "2024-05-01T00:00:00.000")
        .await;
    instance
        .put(id, processing, "2024-06-01T00:00:00.000")
        .await;
    instance.put(id, trashed, "2025-01-01T00:00:00.000").await;
    let (status, _) = instance
        .send(
            "POST",
            "/api/v1/assets/bulk",
            Some(json!({ "ids": [trashed.to_string()], "action": "trash" })),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let album = &instance.list().await[0];
    assert_eq!(album["item_count"], 3, "{album}");
    assert_eq!(album["first_captured_at"], "2023-01-02T03:04:05.000");
    assert_eq!(album["last_captured_at"], "2024-06-01T00:00:00.000");
    assert_eq!(
        album["cover"],
        json!({ "asset_id": newest_ready.to_string(), "v": newest_v }),
        "the newest with a thumbnail; one processing is skipped"
    );
    assert_ne!(older_v, newest_v);
    let (_, header) = instance
        .send("GET", &format!("/api/v1/albums/{id}"), None)
        .await;
    assert_eq!(header["item_count"], 3);
    assert_eq!(header["first_captured_at"], "2023-01-02T03:04:05.000");
    assert_eq!(header["last_captured_at"], "2024-06-01T00:00:00.000");

    // Equal capture times: the newest id wins.
    sqlx::query("UPDATE assets SET captured_at = '2024-05-01T00:00:00.000' WHERE id = ?")
        .bind(older.as_bytes().as_slice())
        .execute(&mut instance.database().await)
        .await
        .expect("date it");
    let album = &instance.list().await[0];
    assert_eq!(album["cover"]["asset_id"], newest_ready.to_string());
}

#[tokio::test]
async fn each_listed_album_has_its_own_newest_cover_by_capture_date() {
    let instance = Instance::new().await;
    let both = instance.create("both").await;
    let single = instance.create("single").await;
    let empty = instance.create("empty").await;
    // Uploaded first, so its id is the lowest, but taken last.
    let taken_last = instance.upload("plain.jpg").await;
    instance.complete(b"taken last").await;
    let taken_first = instance.upload("plain.png").await;
    instance.complete(b"taken first").await;
    let newest = "2024-05-01T00:00:00.000";
    let oldest = "2023-01-01T00:00:00.000";
    instance.put(both, taken_first, oldest).await;
    instance.put(both, taken_last, newest).await;
    instance.put(single, taken_first, oldest).await;

    let albums = instance.list().await;
    let cover_of = |id: Id| {
        let id = id.to_string();
        let album = albums
            .iter()
            .find(|album| album["id"] == id.as_str())
            .expect("the album is listed");
        album["cover"]["asset_id"].as_str().map(str::to_owned)
    };
    assert_eq!(cover_of(both), Some(taken_last.to_string()));
    assert_eq!(cover_of(single), Some(taken_first.to_string()));
    assert_eq!(cover_of(empty), None, "no assets");
}

#[tokio::test]
async fn album_writes_need_the_sites_origin() {
    let instance = Instance::new().await;
    let request = Request::post("/api/v1/albums")
        .header(header::ORIGIN, "https://evil.example.com")
        .header(
            header::COOKIE,
            format!("__Host-kura_session={}", instance.session.expose()),
        )
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(json!({ "name": "trip" }).to_string()))
        .expect("request");
    let response = router(instance.state.clone())
        .oneshot(request)
        .await
        .expect("the router never fails");
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(instance.list().await.len(), 0, "no album");
}

#[tokio::test]
async fn archived_assets_count_and_trashed_ones_never_do() {
    let instance = Instance::new().await;
    let mixed = instance.create("mixed").await;
    let only_trashed = instance.create("only trashed").await;
    let unprocessed = instance.create("unprocessed").await;
    let shown = instance.upload("plain.jpg").await;
    instance.complete(b"shown").await;
    let trashed = instance.upload("plain.png").await;
    instance.complete(b"trashed").await;
    let archived = instance.upload("progressive.jpg").await;
    let archived_v = instance.complete(b"archived").await;
    let processing = instance.upload("no-date.jpg").await;
    instance.put(mixed, shown, "2024-01-01T00:00:00.000").await;
    instance
        .put(mixed, trashed, "2025-01-01T00:00:00.000")
        .await;
    instance
        .put(mixed, archived, "2024-06-01T00:00:00.000")
        .await;
    instance
        .put(only_trashed, trashed, "2025-01-01T00:00:00.000")
        .await;
    instance
        .put(unprocessed, processing, "2023-03-03T00:00:00.000")
        .await;
    instance.bulk("archive", &[archived]).await;
    instance.bulk("trash", &[trashed]).await;

    let (_, mixed) = instance
        .send("GET", &format!("/api/v1/albums/{mixed}"), None)
        .await;
    assert_eq!(mixed["item_count"], 2, "{mixed}");
    assert_eq!(mixed["first_captured_at"], "2024-01-01T00:00:00.000");
    assert_eq!(mixed["last_captured_at"], "2024-06-01T00:00:00.000");
    let list = instance.list().await;
    let item = |name: &str| {
        list.iter()
            .find(|album| album["name"] == name)
            .expect("listed")
            .clone()
    };
    assert_eq!(
        item("mixed")["cover"],
        json!({ "asset_id": archived.to_string(), "v": archived_v }),
        "an archived asset is a cover; a trashed one with a thumbnail is not"
    );
    let empty = item("only trashed");
    assert_eq!(empty["item_count"], 0, "{empty}");
    for field in ["first_captured_at", "last_captured_at", "cover"] {
        assert_eq!(empty.get(field), None, "{field}");
    }
    let waiting = item("unprocessed");
    assert_eq!(waiting["item_count"], 1);
    assert_eq!(waiting["first_captured_at"], "2023-03-03T00:00:00.000");
    assert_eq!(waiting.get("cover"), None, "no thumbnail yet");
}

fn sorted(mut ids: Vec<Id>) -> Vec<Id> {
    ids.sort();
    ids
}

#[tokio::test]
async fn album_add_and_album_remove_change_only_what_they_must() {
    let instance = Instance::new().await;
    let album = instance.create("trip").await;
    let first = instance.upload("plain.jpg").await;
    let second = instance.upload("plain.png").await;
    let archived = instance.upload("progressive.jpg").await;
    instance.bulk("archive", &[archived]).await;
    instance.set_changed_at(album, 1000).await;

    assert_eq!(
        instance
            .album_bulk("album_add", album, &[first, archived, first])
            .await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(instance.entries(album).await, sorted(vec![first, archived]));
    let added = instance.changed_at(album).await;
    assert!(added > 1000, "the last change moved");
    instance.set_changed_at(album, 2000).await;
    assert_eq!(
        instance.album_bulk("album_add", album, &[first]).await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        instance.changed_at(album).await,
        2000,
        "already in: no change"
    );
    assert_eq!(
        instance.album_bulk("album_remove", album, &[second]).await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(instance.changed_at(album).await, 2000, "not in: no change");
    assert_eq!(
        instance
            .album_bulk("album_remove", album, &[first, second])
            .await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(instance.entries(album).await, [archived]);
    assert!(instance.changed_at(album).await > 2000, "removed: a change");
    let (_, header) = instance
        .send("GET", &format!("/api/v1/albums/{album}"), None)
        .await;
    assert_eq!(header["item_count"], 1, "archived assets count: {header}");
    let (status, _) = instance
        .send("GET", &format!("/api/v1/assets/{first}"), None)
        .await;
    assert_eq!(status, StatusCode::OK, "removing never deletes the asset");
}

#[tokio::test]
async fn album_goes_with_the_album_actions_only() {
    let instance = Instance::new().await;
    let album = instance.create("trip").await;
    let asset = instance.upload("plain.jpg").await;
    for body in [
        json!({ "ids": [asset.to_string()], "action": "album_add" }),
        json!({ "ids": [asset.to_string()], "action": "album_remove" }),
        json!({ "ids": [asset.to_string()], "action": "favorite", "album": album.to_string() }),
        json!({ "ids": [], "action": "album_add" }),
    ] {
        let (status, response) = instance
            .send("POST", "/api/v1/assets/bulk", Some(body.clone()))
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(
            code(&response),
            ("request.invalid", Some("album")),
            "{body}"
        );
    }
    let (status, _) = instance
        .send(
            "POST",
            "/api/v1/assets/bulk",
            Some(
                json!({ "ids": [asset.to_string()], "action": "album_add", "album": "not-an-id" }),
            ),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "a malformed album");
    assert_eq!(
        instance.album_bulk("album_add", Id::generate(), &[]).await,
        StatusCode::NO_CONTENT,
        "empty ids: nothing checked"
    );
    assert_eq!(instance.entries(album).await.len(), 0, "empty");
}

#[tokio::test]
async fn an_album_holds_only_its_owners_assets_outside_the_trash() {
    let instance = Instance::new().await;
    let album = instance.create("trip").await;
    let mine = instance.upload("plain.jpg").await;
    let trashed = instance.upload("plain.png").await;
    let other = instance.other_user().await;
    let theirs_album = instance.create_as(&other, "theirs").await;
    let theirs = instance.upload_as(&other, "no-date.jpg").await;
    let member = instance.upload("progressive.jpg").await;
    let purging = instance.upload("full-exif.jpg").await;
    assert_eq!(
        instance
            .album_bulk("album_add", album, &[trashed, member])
            .await,
        StatusCode::NO_CONTENT
    );
    instance.bulk("trash", &[trashed]).await;
    sqlx::query("UPDATE assets SET trashed_at = 1, purging = 1 WHERE id = ?")
        .bind(purging.as_bytes().as_slice())
        .execute(&mut instance.database().await)
        .await
        .expect("mark it for purge");

    for (action, album, ids, why) in [
        ("album_add", Id::generate(), vec![mine], "no such album"),
        (
            "album_add",
            theirs_album,
            vec![mine],
            "someone else's album",
        ),
        (
            "album_remove",
            theirs_album,
            vec![theirs],
            "someone else's album",
        ),
        (
            "album_add",
            album,
            vec![mine, theirs],
            "someone else's asset",
        ),
        (
            "album_add",
            album,
            vec![mine, Id::generate()],
            "no such asset",
        ),
        ("album_add", album, vec![mine, trashed], "a trashed asset"),
        (
            "album_add",
            album,
            vec![mine, purging],
            "an asset being purged",
        ),
        (
            "album_remove",
            album,
            vec![member, trashed],
            "a trashed asset",
        ),
        (
            "album_remove",
            album,
            vec![member, theirs],
            "someone else's asset",
        ),
        (
            "album_remove",
            album,
            vec![member, Id::generate()],
            "no such asset",
        ),
        (
            "album_remove",
            album,
            vec![member, purging],
            "an asset being purged",
        ),
    ] {
        let (status, body) = instance
            .album_bulk_as(&instance.session, action, album, &ids)
            .await;
        assert_eq!(
            (status, body),
            (StatusCode::NOT_FOUND, Value::Null),
            "{action}: {why}"
        );
    }
    assert_eq!(
        instance.entries(album).await,
        sorted(vec![trashed, member]),
        "all or nothing"
    );
    assert_eq!(instance.entries(theirs_album).await.len(), 0, "empty");
}

/// Fills the owner's albums with `count` entries of assets made in SQL.
async fn fill_entries(instance: &Instance, album: Id, count: u32) {
    let mut database = instance.database().await;
    let mut transaction = sqlx::Connection::begin(&mut database).await.expect("begin");
    sqlx::query(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < ?)
         INSERT INTO contents (hash, format) SELECT unhex(printf('%064x', i)), 'jpeg' FROM n",
    )
    .bind(count)
    .execute(&mut *transaction)
    .await
    .expect("contents");
    sqlx::query(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < ?)
         INSERT INTO assets (id, user_id, content_hash, key, file_name, search_text, size,
                             width, height, uploaded_at, captured_at, captured_at_file)
         SELECT unhex(printf('%032x', i)), ?, unhex(printf('%064x', i)), 'library/f' || i,
                'a.jpg', 'a.jpg', 1, 1, 1, 0,
                '2024-06-15T12:00:00.000', '2024-06-15T12:00:00.000'
         FROM n",
    )
    .bind(count)
    .bind(instance.owner.as_bytes().as_slice())
    .execute(&mut *transaction)
    .await
    .expect("assets");
    sqlx::query(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < ?)
         INSERT INTO album_entries (album_id, asset_id, added_at)
         SELECT ?, unhex(printf('%032x', i)), 0 FROM n",
    )
    .bind(count)
    .bind(album.as_bytes().as_slice())
    .execute(&mut *transaction)
    .await
    .expect("entries");
    transaction.commit().await.expect("commit");
}

/// Fills the owner's albums with `count` entries spread across dummy albums so
/// only `1000` contents and assets are needed for a 100k-entry cap test.
async fn fill_user_entries(instance: &Instance, count: u32) {
    const ASSETS: u32 = 1000;
    let albums = count.div_ceil(ASSETS);
    let mut database = instance.database().await;
    let mut transaction = sqlx::Connection::begin(&mut database).await.expect("begin");
    sqlx::query(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < ?)
         INSERT INTO albums (id, user_id, name, name_key, created_at, changed_at)
         SELECT unhex(printf('%032x', i)), ?, 'filler ' || i, 'filler ' || i, 0, 0 FROM n",
    )
    .bind(albums)
    .bind(instance.owner.as_bytes().as_slice())
    .execute(&mut *transaction)
    .await
    .expect("albums");
    sqlx::query(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < ?)
         INSERT INTO contents (hash, format) SELECT unhex(printf('%064x', i)), 'jpeg' FROM n",
    )
    .bind(ASSETS)
    .execute(&mut *transaction)
    .await
    .expect("contents");
    sqlx::query(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < ?)
         INSERT INTO assets (id, user_id, content_hash, key, file_name, search_text, size,
                             width, height, uploaded_at, captured_at, captured_at_file)
         SELECT unhex(printf('%032x', i)), ?, unhex(printf('%064x', i)), 'library/f' || i,
                'a.jpg', 'a.jpg', 1, 1, 1, 0,
                '2024-06-15T12:00:00.000', '2024-06-15T12:00:00.000'
         FROM n",
    )
    .bind(ASSETS)
    .bind(instance.owner.as_bytes().as_slice())
    .execute(&mut *transaction)
    .await
    .expect("assets");
    sqlx::query(
        "WITH RECURSIVE
             a(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM a WHERE i < ?),
             b(j) AS (SELECT 1 UNION ALL SELECT j + 1 FROM b WHERE j < ?)
         INSERT INTO album_entries (album_id, asset_id, added_at)
         SELECT unhex(printf('%032x', a.i)), unhex(printf('%032x', b.j)), 0
         FROM a, b
         LIMIT ?",
    )
    .bind(albums)
    .bind(ASSETS)
    .bind(count)
    .execute(&mut *transaction)
    .await
    .expect("entries");
    transaction.commit().await.expect("commit");
}

#[tokio::test]
async fn a_user_has_at_most_a_hundred_thousand_album_entries() {
    let instance = Instance::new().await;
    let full = instance.create("full").await;
    let album = instance.create("trip").await;
    fill_user_entries(&instance, 99_998).await;
    let first = instance.upload("plain.jpg").await;
    let second = instance.upload("plain.png").await;
    let third = instance.upload("progressive.jpg").await;
    assert_eq!(
        instance
            .album_bulk("album_add", album, &[first, first])
            .await,
        StatusCode::NO_CONTENT,
        "99,999: a repeated id counts once"
    );
    instance.set_changed_at(album, 1000).await;
    let (status, body) = instance
        .album_bulk_as(&instance.session, "album_add", album, &[second, third])
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "100,001");
    assert_eq!(code(&body).0, "album.limit_reached");
    assert_eq!(
        instance.entries(album).await,
        [first],
        "the request fails whole"
    );
    assert_eq!(instance.changed_at(album).await, 1000);
    assert_eq!(
        instance
            .album_bulk("album_add", album, &[first, second])
            .await,
        StatusCode::NO_CONTENT,
        "100,000, the asset already in counting once"
    );
    assert_eq!(
        instance.album_bulk("album_add", full, &[first]).await,
        StatusCode::CONFLICT,
        "an asset in two albums counts twice"
    );
    assert_eq!(
        instance.album_bulk("album_add", album, &[second]).await,
        StatusCode::NO_CONTENT,
        "at the cap, an asset already in changes nothing"
    );
    assert_eq!(
        instance
            .album_bulk("album_add", album, &[third, Id::generate()])
            .await,
        StatusCode::NOT_FOUND,
        "a refused asset answers 404 before the cap"
    );
    let other = instance.other_user().await;
    let (status, body) = instance
        .send_as(
            &other,
            "POST",
            "/api/v1/albums",
            Some(json!({ "name": "theirs" })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let theirs: Id = body["id"].as_str().expect("id").parse().expect("an id");
    let their_asset = instance.upload_as(&other, "plain.jpg").await;
    let (status, _) = instance
        .album_bulk_as(&other, "album_add", theirs, &[their_asset])
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "the cap is of each user");
    assert_eq!(instance.entries(theirs).await, [their_asset]);
    assert_eq!(
        instance.album_bulk("album_remove", album, &[second]).await,
        StatusCode::NO_CONTENT,
        "removing is never capped"
    );
    assert_eq!(
        instance.album_bulk("album_add", album, &[third]).await,
        StatusCode::NO_CONTENT
    );
}

#[tokio::test]
async fn below_the_free_space_reserve_assets_are_removed_but_not_added() {
    let full = Instance::with_upload_limits(UploadLimits {
        min_free_space: u64::MAX,
        ..UploadLimits::default()
    })
    .await;
    let album = Id::generate();
    let mut database = full.database().await;
    sqlx::query(
        "INSERT INTO albums (id, user_id, name, name_key, created_at, changed_at)
         VALUES (?, ?, 'trip', 'trip', 0, 0)",
    )
    .bind(album.as_bytes().as_slice())
    .bind(full.owner.as_bytes().as_slice())
    .execute(&mut database)
    .await
    .expect("insert an album");
    fill_entries(&full, album, 1).await;
    let asset = Id::from_bytes([0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]);
    let (status, body) = full
        .album_bulk_as(&full.session, "album_add", album, &[asset])
        .await;
    assert_eq!(status, StatusCode::INSUFFICIENT_STORAGE);
    assert_eq!(code(&body).0, "server.storage_full");
    assert_eq!(
        full.album_bulk("album_add", album, &[]).await,
        StatusCode::NO_CONTENT,
        "empty ids: no reserve check"
    );
    let (status, body) = full
        .send(
            "POST",
            "/api/v1/assets/bulk",
            Some(json!({ "ids": [asset.to_string()], "action": "album_add" })),
        )
        .await;
    assert_eq!(
        (status, code(&body).0),
        (StatusCode::BAD_REQUEST, "request.invalid"),
        "the request's shape first"
    );
    assert_eq!(
        full.album_bulk("album_remove", album, &[asset]).await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(full.entries(album).await.len(), 0, "empty");
}

#[tokio::test]
async fn the_album_view_shows_its_assets_archived_or_not_outside_the_trash() {
    let instance = Instance::new().await;
    let album = instance.create("trip").await;
    let other = instance.create("other").await;
    let june = instance.upload("plain.jpg").await;
    let archived = instance.upload("plain.png").await;
    let may = instance.upload("progressive.jpg").await;
    let trashed = instance.upload("no-date.jpg").await;
    let elsewhere = instance.upload("full-exif.jpg").await;
    instance.put(album, june, "2024-06-10T00:00:00.000").await;
    instance
        .put(album, archived, "2024-06-20T00:00:00.000")
        .await;
    instance.put(album, may, "2024-05-01T00:00:00.000").await;
    instance
        .put(album, trashed, "2024-04-01T00:00:00.000")
        .await;
    instance
        .put(other, elsewhere, "2024-06-15T00:00:00.000")
        .await;
    instance.bulk("archive", &[archived]).await;
    instance.bulk("favorite", &[june]).await;
    instance.bulk("trash", &[trashed]).await;
    let april = || async {
        let (status, page) = instance
            .send(
                "GET",
                &format!("/api/v1/timeline/buckets/2024-04?album={album}"),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{page}");
        item_ids(&page)
    };
    let months = |expected: Value| {
        let instance = &instance;
        async move {
            let (status, body) = instance
                .send(
                    "GET",
                    &format!("/api/v1/timeline/buckets?album={album}"),
                    None,
                )
                .await;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(body["items"], expected);
        }
    };

    months(json!([
        { "month": "2024-06", "count": 2 },
        { "month": "2024-05", "count": 1 },
    ]))
    .await;
    let (status, page) = instance
        .send(
            "GET",
            &format!("/api/v1/timeline/buckets/2024-06?album={album}"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(
        item_ids(&page),
        [archived.to_string(), june.to_string()],
        "newest first; another album's asset is not here"
    );
    assert_eq!(page["items"][0]["archived"], true, "{page}");
    assert_eq!(page["items"][1]["archived"], false);
    assert_eq!(page["items"][0]["favorite"], false);
    assert_eq!(page["items"][1]["favorite"], true);
    for field in ["uploaded_at", "trashed_at"] {
        assert_eq!(page["items"][0].get(field), None, "{field}");
    }
    assert_eq!(page["next_cursor"], Value::Null);
    assert_eq!(april().await, Vec::<String>::new(), "in the trash");

    instance.bulk("restore", &[trashed]).await;
    assert_eq!(april().await, [trashed.to_string()], "restored");
    months(json!([
        { "month": "2024-06", "count": 2 },
        { "month": "2024-05", "count": 1 },
        { "month": "2024-04", "count": 1 },
    ]))
    .await;
    instance.bulk("trash", &[trashed]).await;
    instance.bulk("purge", &[trashed]).await;
    months(json!([
        { "month": "2024-06", "count": 2 },
        { "month": "2024-05", "count": 1 },
    ]))
    .await;
    assert_eq!(april().await, Vec::<String>::new(), "purged");
}

#[tokio::test]
async fn the_album_view_refuses_malformed_queries_and_unseen_albums() {
    let instance = Instance::new().await;
    let album = instance.create("trip").await;
    let other = instance.other_user().await;
    let theirs = instance.create_as(&other, "theirs").await;
    for path in [
        "/api/v1/timeline/buckets",
        "/api/v1/timeline/buckets/2024-06",
    ] {
        for query in [
            "album=nope".to_owned(),
            "album=".to_owned(),
            format!("album={album}&view=archive"),
            format!("view=trash&album={album}"),
            format!("album={theirs}&view=favorites"),
        ] {
            let (status, body) = instance.send("GET", &format!("{path}?{query}"), None).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{path}?{query}: {body}");
            assert_eq!(code(&body), ("request.invalid", Some("album")), "{query}");
        }
        for unseen in [theirs, Id::generate()] {
            let (status, body) = instance
                .send("GET", &format!("{path}?album={unseen}"), None)
                .await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{path}: {unseen}");
            assert_eq!(body, Value::Null, "a bare 404, as for any unseen album");
        }
        let (status, _) = instance
            .send_as(&other, "GET", &format!("{path}?album={theirs}"), None)
            .await;
        assert_eq!(status, StatusCode::OK, "{path}: the owner sees it");
        let (status, _) = instance
            .send("GET", &format!("{path}?album={album}"), None)
            .await;
        assert_eq!(status, StatusCode::OK, "{path}");
    }
    for (path, field) in [
        (
            format!("/api/v1/timeline/buckets/2024-13?album={album}"),
            "month",
        ),
        (
            format!("/api/v1/timeline/buckets/2024-13?album={theirs}"),
            "month",
        ),
        (
            format!("/api/v1/timeline/buckets/2024-06?album={album}&cursor=x"),
            "cursor",
        ),
        (
            format!("/api/v1/timeline/buckets/2024-06?album={theirs}&cursor=x"),
            "cursor",
        ),
        (
            format!(
                "/api/v1/timeline/buckets/2024-06?album={album}&cursor=2024-07-01T00:00:00.000_{album}"
            ),
            "cursor",
        ),
        (
            format!("/api/v1/timeline/buckets/2024-06?album={album}&cursor=1718447405250_{album}"),
            "cursor",
        ),
    ] {
        let (status, body) = instance.send("GET", &path, None).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}: {body}");
        assert_eq!(code(&body), ("request.invalid", Some(field)), "{path}");
    }
}

#[tokio::test]
async fn album_pages_continue_by_capture_date_then_id() {
    let instance = Instance::new().await;
    let album = instance.create("trip").await;
    let other = instance.create("other").await;
    // 1500 assets with ids 1 to 1500, all captured at 2024-06-15T12:00.
    fill_entries(&instance, album, 1500).await;
    let elsewhere = instance.upload("plain.jpg").await;
    instance
        .put(other, elsewhere, "2024-06-15T12:00:00.000")
        .await;
    let ids = |range: std::ops::RangeInclusive<u128>| -> Vec<String> {
        range
            .rev()
            .map(|i| Id::from_bytes(i.to_be_bytes()).to_string())
            .collect()
    };

    let (_, months) = instance
        .send(
            "GET",
            &format!("/api/v1/timeline/buckets?album={album}"),
            None,
        )
        .await;
    assert_eq!(
        months["items"],
        json!([{ "month": "2024-06", "count": 1500 }])
    );
    let path = format!("/api/v1/timeline/buckets/2024-06?album={album}");
    let (status, first) = instance.send("GET", &path, None).await;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(
        item_ids(&first),
        ids(501..=1500),
        "ties by id, newest first"
    );
    let cursor = first["next_cursor"].as_str().expect("a next page");
    assert_eq!(
        cursor,
        format!("2024-06-15T12:00:00.000_{}", ids(501..=501)[0]),
        "by capture date, like the timeline"
    );
    let (status, second) = instance
        .send("GET", &format!("{path}&cursor={cursor}"), None)
        .await;
    assert_eq!(status, StatusCode::OK, "{second}");
    assert_eq!(item_ids(&second), ids(1..=500));
    assert_eq!(second["next_cursor"], Value::Null, "the last page");
}

#[tokio::test]
async fn numbers_and_cover_follow_trash_restore_purge_and_new_thumbnails() {
    let instance = Instance::new().await;
    let album = instance.create("trip").await;
    let older = instance.upload("plain.jpg").await;
    let older_v = instance.complete(b"older").await;
    let newer = instance.upload("plain.png").await;
    instance.put(album, older, "2024-01-01T00:00:00.000").await;
    instance.put(album, newer, "2024-06-01T00:00:00.000").await;
    let numbers = || async {
        let album = instance.list().await[0].clone();
        let (_, header) = instance
            .send(
                "GET",
                &format!("/api/v1/albums/{}", album["id"].as_str().expect("id")),
                None,
            )
            .await;
        for field in ["item_count", "first_captured_at", "last_captured_at"] {
            assert_eq!(
                header.get(field),
                album.get(field),
                "the header agrees: {field}"
            );
        }
        (
            album["item_count"].clone(),
            album.get("first_captured_at").cloned(),
            album.get("last_captured_at").cloned(),
            album["cover"]["asset_id"].as_str().map(str::to_owned),
        )
    };
    let range = |first: &str, last: &str| (Some(json!(first)), Some(json!(last)));
    let changed_at = instance.changed_at(album).await;

    let (count, first, last, cover) = numbers().await;
    assert_eq!(count, 2);
    assert_eq!(
        (first, last),
        range("2024-01-01T00:00:00.000", "2024-06-01T00:00:00.000")
    );
    assert_eq!(
        cover,
        Some(older.to_string()),
        "the newer one has no thumbnail yet"
    );

    let newer_v = instance.complete(b"newer").await;
    let album_item = instance.list().await[0].clone();
    assert_eq!(
        album_item["cover"],
        json!({ "asset_id": newer.to_string(), "v": newer_v }),
        "a new thumbnail makes it the cover"
    );
    assert_ne!(older_v, newer_v);

    instance.bulk("trash", &[newer]).await;
    let (count, first, last, cover) = numbers().await;
    assert_eq!(count, 1, "trashed");
    assert_eq!(
        (first, last),
        range("2024-01-01T00:00:00.000", "2024-01-01T00:00:00.000")
    );
    assert_eq!(cover, Some(older.to_string()));

    instance.bulk("restore", &[newer]).await;
    let (count, first, last, cover) = numbers().await;
    assert_eq!(count, 2, "restored");
    assert_eq!(
        (first, last),
        range("2024-01-01T00:00:00.000", "2024-06-01T00:00:00.000")
    );
    assert_eq!(cover, Some(newer.to_string()));

    instance.bulk("trash", &[newer]).await;
    instance.bulk("purge", &[newer]).await;
    let (count, first, last, cover) = numbers().await;
    assert_eq!(count, 1, "purged");
    assert_eq!(
        (first, last),
        range("2024-01-01T00:00:00.000", "2024-01-01T00:00:00.000")
    );
    assert_eq!(cover, Some(older.to_string()));
    assert_eq!(instance.entries(album).await, [older], "its entry is gone");

    instance.bulk("trash", &[older]).await;
    let (count, first, last, cover) = numbers().await;
    assert_eq!(count, 0, "all trashed");
    assert_eq!((first, last, cover), (None, None, None));
    assert_eq!(
        instance.changed_at(album).await,
        changed_at,
        "thumbnails, trash, restore and purge never move its last change"
    );
}
