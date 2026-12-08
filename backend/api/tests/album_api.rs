//! The album routes (design/api.md#albums) through the real router: the list,
//! an album's header, creating, renaming and deleting.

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
        let (status, body) = self
            .send("POST", "/api/v1/albums", Some(json!({ "name": name })))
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
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../common/tests/fixtures")
            .join(file);
        let bytes = std::fs::read(path).expect("read the fixture");
        let request = Request::post("/api/v1/assets?filename=a.jpg&mtime=1718447405250&tz=UTC")
            .header(header::ORIGIN, ORIGIN)
            .header(
                header::COOKIE,
                format!("__Host-kura_session={}", self.session.expose()),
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
        repository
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

    async fn count(&self, sql: &'static str) -> i64 {
        sqlx::query_scalar(sql)
            .fetch_one(&mut self.database().await)
            .await
            .expect("count")
    }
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
    for n in 0..999 {
        sqlx::query(
            "INSERT INTO albums (id, user_id, name, name_key, created_at, changed_at)
             VALUES (?, ?, ?, ?, 0, 0)",
        )
        .bind(Id::generate().as_bytes().as_slice())
        .bind(instance.owner.as_bytes().as_slice())
        .bind(format!("album {n}"))
        .bind(format!("album {n}"))
        .execute(&mut database)
        .await
        .expect("insert an album");
    }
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
