//! Purges in batches through the real router and background pass: marking,
//! then deleting originals, rows, contents and the derived files nothing else
//! uses.

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use api::{
    accounts::{auth::now_ms, token::Secret},
    app::{AppState, Settings, router},
    background,
    jobs::Stage,
    repository::{Claim, CodecOutcome, NewSession, NewUser, Repository},
};
use axum::body::Body;
use bytes::Bytes;
use common::{
    config::{Limits, PublicUrl, UploadLimits},
    id::Id,
    storage::{DerivedKind, Key, Store},
};
use http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::{Connection, SqliteConnection, sqlite::SqliteConnectOptions};
use tokio::time::{sleep, timeout};
use tower::ServiceExt;

const ORIGIN: &str = "https://photos.example.com";
/// Not the default, so the configured value is the one used.
const RETENTION_DAYS: u32 = 7;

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
        let data = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("purge-{}", Id::generate()));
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
            trash_retention_days: RETENTION_DAYS,
            web_dir: "no SPA build".into(),
        };
        let state = AppState::new(repository, Store::new(data.clone()), settings, None);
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

    async fn send(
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
        let body = serde_json::from_slice(&body).unwrap_or(Value::Null);
        (status, body)
    }

    /// Uploads a fixture as `session`'s user, returning the new asset.
    async fn upload(&self, session: &Secret, file: &str) -> Id {
        let (status, body) = self.try_upload(session, file).await;
        assert_eq!(status, StatusCode::CREATED, "upload {file}: {body}");
        body["id"].as_str().expect("id").parse().expect("an id")
    }

    async fn try_upload(&self, session: &Secret, file: &str) -> (StatusCode, Value) {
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
        let status = response.status();
        let body = response
            .into_body()
            .collect()
            .await
            .expect("body")
            .to_bytes();
        (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
    }

    async fn bulk(&self, action: &str, ids: &[Id]) -> StatusCode {
        let ids: Vec<String> = ids.iter().map(Id::to_string).collect();
        let body = json!({ "ids": ids, "action": action });
        self.send(&self.session, "POST", "/api/v1/assets/bulk", Some(body))
            .await
            .0
    }

    /// Completes the next `codec` job with those derived bytes, returning
    /// their keys.
    async fn complete(&self, thumb: &'static [u8], preview: &'static [u8]) -> [Key; 2] {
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
            .put_derived(DerivedKind::Preview, "webp", Bytes::from_static(preview))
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
        [thumb, preview]
    }

    /// The asset's original.
    async fn original(&self, id: Id) -> PathBuf {
        let key: String = sqlx::query_scalar("SELECT key FROM assets WHERE id = ?")
            .bind(id.as_bytes().as_slice())
            .fetch_one(&mut self.database().await)
            .await
            .expect("the asset");
        self.data.join(key)
    }

    fn file(&self, key: &Key) -> PathBuf {
        self.data.join(key.as_str())
    }

    async fn count(&self, sql: &'static str) -> i64 {
        sqlx::query_scalar(sql)
            .fetch_one(&mut self.database().await)
            .await
            .expect("count")
    }

    async fn exists(&self, id: Id) -> bool {
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM assets WHERE id = ?)")
            .bind(id.as_bytes().as_slice())
            .fetch_one(&mut self.database().await)
            .await
            .expect("query")
    }

    /// A new album of the owner holding `ids`.
    async fn album_with(&self, ids: &[Id]) -> Id {
        let album = Id::generate();
        let mut database = self.database().await;
        sqlx::query(
            "INSERT INTO albums (id, user_id, name, name_key, created_at, changed_at)
             VALUES (?, ?, ?, ?, 0, 0)",
        )
        .bind(album.as_bytes().as_slice())
        .bind(self.owner.as_bytes().as_slice())
        .bind(album.to_string())
        .bind(album.to_string())
        .execute(&mut database)
        .await
        .expect("insert an album");
        for id in ids {
            sqlx::query(
                "INSERT INTO album_entries (album_id, asset_id, added_at) VALUES (?, ?, 0)",
            )
            .bind(album.as_bytes().as_slice())
            .bind(id.as_bytes().as_slice())
            .execute(&mut database)
            .await
            .expect("add to the album");
        }
        album
    }

    /// The album entries of an asset.
    async fn entries(&self, id: Id) -> i64 {
        sqlx::query_scalar("SELECT COUNT(*) FROM album_entries WHERE asset_id = ?")
            .bind(id.as_bytes().as_slice())
            .fetch_one(&mut self.database().await)
            .await
            .expect("count")
    }

    async fn trash(&self, ids: &[Id]) {
        assert_eq!(
            self.bulk("trash", ids).await,
            StatusCode::NO_CONTENT,
            "trash"
        );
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
            password_hash: None,
        })
        .await
        .expect("create a session");
    secret
}

#[tokio::test]
async fn a_purged_asset_is_gone_at_once_and_its_files_after() {
    let instance = Instance::new().await;
    let id = instance.upload(&instance.session, "plain.jpg").await;
    let [thumb, preview] = instance.complete(b"thumb", b"preview").await;
    let original = instance.original(id).await;
    instance.trash(&[id]).await;

    assert_eq!(instance.bulk("purge", &[id]).await, StatusCode::NO_CONTENT);
    let detail = format!("/api/v1/assets/{id}");
    let (status, _) = instance.send(&instance.session, "GET", &detail, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "gone at once");
    assert_eq!(
        instance.bulk("restore", &[id]).await,
        StatusCode::NOT_FOUND,
        "nothing can restore it"
    );
    let (_, months) = instance
        .send(
            &instance.session,
            "GET",
            "/api/v1/timeline/buckets?view=trash",
            None,
        )
        .await;
    assert_eq!(months, json!({ "items": [] }));
    assert!(original.exists(), "deleted in the background");

    background::purge(instance.state.clone()).await;
    assert!(!original.exists());
    assert!(!instance.exists(id).await);
    assert_eq!(instance.count("SELECT COUNT(*) FROM contents").await, 0);
    assert_eq!(instance.count("SELECT COUNT(*) FROM jobs").await, 0);
    assert!(!instance.file(&thumb).exists());
    assert!(!instance.file(&preview).exists());
}

#[tokio::test]
async fn only_a_trashed_asset_is_purged() {
    let instance = Instance::new().await;
    let kept = instance.upload(&instance.session, "plain.jpg").await;
    let trashed = instance.upload(&instance.session, "progressive.jpg").await;
    instance.trash(&[trashed]).await;
    assert_eq!(
        instance.bulk("purge", &[trashed, kept]).await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        instance
            .count("SELECT COUNT(*) FROM assets WHERE purging = 1")
            .await,
        0,
        "nothing is marked"
    );
}

#[tokio::test]
async fn emptying_the_trash_takes_only_the_callers_trash() {
    let instance = Instance::new().await;
    let other = instance.other_user().await;
    let kept = instance.upload(&instance.session, "plain.jpg").await;
    let first = instance.upload(&instance.session, "progressive.jpg").await;
    let second = instance.upload(&instance.session, "no-date.jpg").await;
    instance.trash(&[first, second]).await;
    let theirs = instance.upload(&other, "plain.jpg").await;
    let (status, _) = instance
        .send(
            &other,
            "POST",
            "/api/v1/assets/bulk",
            Some(json!({ "ids": [theirs.to_string()], "action": "trash" })),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, body) = instance
        .send(&instance.session, "POST", "/api/v1/trash/empty", None)
        .await;
    assert_eq!((status, body), (StatusCode::ACCEPTED, Value::Null));
    background::purge(instance.state.clone()).await;
    assert!(!instance.exists(first).await);
    assert!(!instance.exists(second).await);
    assert!(instance.exists(kept).await);
    assert!(instance.exists(theirs).await);

    let (status, _) = instance
        .send(&instance.session, "POST", "/api/v1/trash/empty", None)
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "an empty trash too");
}

#[tokio::test]
async fn a_content_another_asset_has_stays() {
    let instance = Instance::new().await;
    let other = instance.other_user().await;
    let mine = instance.upload(&instance.session, "plain.jpg").await;
    let theirs = instance.upload(&other, "plain.jpg").await;
    let [thumb, preview] = instance.complete(b"thumb", b"preview").await;
    let my_original = instance.original(mine).await;
    let their_original = instance.original(theirs).await;
    instance.trash(&[mine]).await;
    assert_eq!(
        instance.bulk("purge", &[mine]).await,
        StatusCode::NO_CONTENT
    );
    background::purge(instance.state.clone()).await;

    assert!(!my_original.exists());
    assert!(their_original.exists());
    assert_eq!(instance.count("SELECT COUNT(*) FROM contents").await, 1);
    assert!(instance.file(&thumb).exists());
    assert!(instance.file(&preview).exists());
}

#[tokio::test]
async fn a_derived_file_another_content_uses_stays() {
    let instance = Instance::new().await;
    let purged = instance.upload(&instance.session, "plain.jpg").await;
    let [thumb, purged_preview] = instance.complete(b"same thumb", b"one preview").await;
    instance.upload(&instance.session, "progressive.jpg").await;
    let [same_thumb, kept_preview] = instance.complete(b"same thumb", b"another").await;
    assert_eq!(
        thumb, same_thumb,
        "byte-identical derived files share a key"
    );
    instance.trash(&[purged]).await;
    assert_eq!(
        instance.bulk("purge", &[purged]).await,
        StatusCode::NO_CONTENT
    );
    background::purge(instance.state.clone()).await;

    assert!(instance.file(&thumb).exists());
    assert!(!instance.file(&purged_preview).exists());
    assert!(instance.file(&kept_preview).exists());
}

#[tokio::test]
async fn a_missing_original_counts_as_deleted() {
    let instance = Instance::new().await;
    let id = instance.upload(&instance.session, "plain.jpg").await;
    std::fs::remove_file(instance.original(id).await).expect("remove the original");
    instance.trash(&[id]).await;
    assert_eq!(instance.bulk("purge", &[id]).await, StatusCode::NO_CONTENT);
    background::purge(instance.state.clone()).await;
    assert!(!instance.exists(id).await);
}

#[tokio::test]
async fn many_marked_assets_go_in_several_batches() {
    let instance = Instance::new().await;
    let count = i64::from(background::PURGE_BATCH) * 2 + 1;
    let mut database = instance.database().await;
    let mut transaction = database.begin().await.expect("begin");
    for n in 0..count {
        let id = Id::generate();
        let hash = blake3::hash(id.as_bytes());
        sqlx::query("INSERT INTO contents (hash, format) VALUES (?, 'jpeg')")
            .bind(hash.as_bytes().as_slice())
            .execute(&mut *transaction)
            .await
            .expect("insert the content");
        // Their originals were never written: missing counts as deleted.
        sqlx::query(
            "INSERT INTO assets (id, user_id, content_hash, key, file_name, search_text, size,
                 width, height, uploaded_at, captured_at, captured_at_file, trashed_at, purging)
             VALUES (?1, ?2, ?3, ?4, 'a.jpg', 'a.jpg', 1, 40, 30, 0,
                 '2024-06-15T10:30:05.250', '2024-06-15T10:30:05.250', 1, 1)",
        )
        .bind(id.as_bytes().as_slice())
        .bind(instance.owner.as_bytes().as_slice())
        .bind(hash.as_bytes().as_slice())
        .bind(format!("library/u/{n}.jpg"))
        .execute(&mut *transaction)
        .await
        .expect("insert the asset");
    }
    transaction.commit().await.expect("commit");
    background::purge(instance.state.clone()).await;
    assert_eq!(instance.count("SELECT COUNT(*) FROM assets").await, 0);
    assert_eq!(instance.count("SELECT COUNT(*) FROM contents").await, 0);
}

#[tokio::test]
async fn marked_assets_are_purged_when_api_starts() {
    let instance = Instance::new().await;
    let id = instance.upload(&instance.session, "plain.jpg").await;
    // Marked before a restart.
    sqlx::query("UPDATE assets SET trashed_at = 1, purging = 1 WHERE id = ?")
        .bind(id.as_bytes().as_slice())
        .execute(&mut instance.database().await)
        .await
        .expect("mark it");
    let passes = tokio::spawn(background::run(instance.state.clone()));
    timeout(Duration::from_secs(5), async {
        while instance.exists(id).await {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("purged on start");
    instance.state.stop();
    passes.await.expect("the background loop");
}

/// Unix milliseconds `days` days ago, `plus` milliseconds after.
fn days_ago(days: u32, plus: i64) -> i64 {
    now_ms() - i64::from(days) * 86_400_000 + plus
}

#[tokio::test]
async fn the_daily_pass_purges_the_trash_past_its_retention() {
    let instance = Instance::new().await;
    let other = instance.other_user().await;
    let expired = instance.upload(&instance.session, "plain.jpg").await;
    let recent = instance.upload(&instance.session, "plain.png").await;
    let kept = instance.upload(&instance.session, "progressive.jpg").await;
    let theirs = instance.upload(&other, "plain.jpg").await;
    let retention = RETENTION_DAYS;
    for (id, trashed_at) in [
        (expired, Some(days_ago(retention, -1000))),
        (recent, Some(days_ago(retention, 60_000))),
        (kept, None),
        (theirs, Some(days_ago(retention + 400, 0))),
    ] {
        sqlx::query("UPDATE assets SET trashed_at = ? WHERE id = ?")
            .bind(trashed_at)
            .bind(id.as_bytes().as_slice())
            .execute(&mut instance.database().await)
            .await
            .expect("trash it");
    }

    background::daily(instance.state.clone()).await;
    assert!(
        !instance.exists(expired).await,
        "deleted by the pass itself"
    );
    assert!(!instance.exists(theirs).await, "of every user");
    assert!(instance.exists(recent).await, "not past it yet");
    assert!(instance.exists(kept).await, "not in the trash");
    let detail = format!("/api/v1/assets/{recent}");
    let (status, body) = instance.send(&instance.session, "GET", &detail, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["trashed"], true, "still in the trash: {body}");
}

#[tokio::test]
async fn the_daily_pass_trims_the_job_history() {
    let instance = Instance::new().await;
    let hour = days_ago(8, 0).div_euclid(3_600_000) * 3_600_000;
    for hour in [0, hour, hour + 2 * 3_600_000] {
        sqlx::query("INSERT INTO job_history (hour, photos, videos, failed) VALUES (?, 1, 0, 0)")
            .bind(hour)
            .execute(&mut instance.database().await)
            .await
            .expect("an hour");
    }
    background::daily(instance.state.clone()).await;
    let left: Vec<i64> = sqlx::query_scalar("SELECT hour FROM job_history")
        .fetch_all(&mut instance.database().await)
        .await
        .expect("read the history");
    assert_eq!(left, [hour + 2 * 3_600_000], "only what is not past 8 days");
}

#[tokio::test]
async fn every_purge_takes_the_asset_out_of_its_albums_when_it_marks_it() {
    let instance = Instance::new().await;
    let deleted = instance.upload(&instance.session, "plain.jpg").await;
    let emptied = instance.upload(&instance.session, "plain.png").await;
    let expired = instance.upload(&instance.session, "progressive.jpg").await;
    let kept = instance.upload(&instance.session, "no-date.jpg").await;
    let all = [deleted, emptied, expired, kept];
    instance.album_with(&all).await;
    instance.album_with(&all).await;
    instance.trash(&[deleted, emptied]).await;
    assert_eq!(instance.entries(deleted).await, 2, "the trash keeps them");

    assert_eq!(
        instance.bulk("purge", &[deleted]).await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(instance.entries(deleted).await, 0, "Delete permanently");
    assert!(
        instance.exists(deleted).await,
        "marked, its row still there"
    );
    let (status, _) = instance
        .send(&instance.session, "POST", "/api/v1/trash/empty", None)
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(instance.entries(emptied).await, 0, "Empty trash");
    assert!(
        instance.exists(emptied).await,
        "marked, its row still there"
    );
    sqlx::query("UPDATE assets SET trashed_at = ? WHERE id = ?")
        .bind(days_ago(RETENTION_DAYS + 1, 0))
        .bind(expired.as_bytes().as_slice())
        .execute(&mut instance.database().await)
        .await
        .expect("trash it long ago");
    // The daily pass's mark alone, without the deletion that follows it.
    instance
        .state
        .repository()
        .mark_expired_trash_for_purge(days_ago(RETENTION_DAYS, 0))
        .await
        .expect("mark");
    assert_eq!(instance.entries(expired).await, 0, "the daily purge");
    assert!(
        instance.exists(expired).await,
        "marked, its row still there"
    );
    assert_eq!(instance.entries(kept).await, 2);
    assert_eq!(instance.count("SELECT COUNT(*) FROM albums").await, 2);
}

#[tokio::test]
async fn the_daily_pass_runs_when_api_starts() {
    let instance = Instance::new().await;
    let id = instance.upload(&instance.session, "plain.jpg").await;
    sqlx::query("UPDATE assets SET trashed_at = 1 WHERE id = ?")
        .bind(id.as_bytes().as_slice())
        .execute(&mut instance.database().await)
        .await
        .expect("trash it long ago");
    let passes = tokio::spawn(background::run(instance.state.clone()));
    timeout(Duration::from_secs(5), async {
        while instance.exists(id).await {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("purged on start");
    instance.state.stop();
    passes.await.expect("the background loop");
}

#[tokio::test]
async fn a_mark_wakes_the_background_loop() {
    let instance = Instance::new().await;
    let passes = tokio::spawn(background::run(instance.state.clone()));
    let id = instance.upload(&instance.session, "plain.jpg").await;
    instance.trash(&[id]).await;
    let (status, _) = instance
        .send(&instance.session, "POST", "/api/v1/trash/empty", None)
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    timeout(Duration::from_secs(5), async {
        while instance.exists(id).await {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("purged soon, not at the next retry");
    instance.state.stop();
    passes.await.expect("the background loop");
}

#[tokio::test]
async fn uploading_again_during_a_purge_makes_a_new_asset() {
    let instance = Instance::new().await;
    let old = instance.upload(&instance.session, "plain.jpg").await;
    instance.trash(&[old]).await;
    assert_eq!(instance.bulk("purge", &[old]).await, StatusCode::NO_CONTENT);
    let new = instance.upload(&instance.session, "plain.jpg").await;
    assert_ne!(new, old);
    let original = instance.original(new).await;
    background::purge(instance.state.clone()).await;

    assert!(!instance.exists(old).await);
    assert!(instance.exists(new).await);
    assert!(original.exists());
    assert_eq!(
        instance.count("SELECT COUNT(*) FROM contents").await,
        1,
        "the new asset keeps the content"
    );
    let detail = format!("/api/v1/assets/{new}");
    let (status, _) = instance.send(&instance.session, "GET", &detail, None).await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn an_original_that_cannot_be_deleted_waits_without_holding_back_others() {
    let instance = Instance::new().await;
    let stuck = instance.upload(&instance.session, "plain.jpg").await;
    let other = instance.upload(&instance.session, "progressive.jpg").await;
    // A directory where the original was: removing it as a file fails.
    let original = instance.original(stuck).await;
    std::fs::remove_file(&original).expect("remove the original");
    std::fs::create_dir(&original).expect("make it a directory");
    std::fs::write(original.join("inside"), b"x").expect("fill it");
    instance.trash(&[stuck, other]).await;
    assert_eq!(
        instance.bulk("purge", &[stuck, other]).await,
        StatusCode::NO_CONTENT
    );
    timeout(
        Duration::from_secs(5),
        background::purge(instance.state.clone()),
    )
    .await
    .expect("the pass ends");
    assert!(!instance.exists(other).await);
    assert!(instance.exists(stuck).await, "tried again on the next pass");
    assert_eq!(
        instance
            .count("SELECT COUNT(*) FROM assets WHERE purging = 1")
            .await,
        1
    );
}

#[tokio::test]
async fn a_derived_file_two_purged_contents_used_goes() {
    let instance = Instance::new().await;
    let first = instance.upload(&instance.session, "plain.jpg").await;
    let [thumb, _] = instance.complete(b"same thumb", b"one preview").await;
    let second = instance.upload(&instance.session, "progressive.jpg").await;
    instance.complete(b"same thumb", b"another").await;
    instance.trash(&[first, second]).await;
    assert_eq!(
        instance.bulk("purge", &[first, second]).await,
        StatusCode::NO_CONTENT
    );
    background::purge(instance.state.clone()).await;
    assert!(!instance.file(&thumb).exists());
    assert_eq!(instance.count("SELECT COUNT(*) FROM contents").await, 0);
}

#[tokio::test]
async fn only_the_owner_purges_and_only_once() {
    let instance = Instance::new().await;
    let other = instance.other_user().await;
    let id = instance.upload(&instance.session, "plain.jpg").await;
    instance.trash(&[id]).await;
    let body = json!({ "ids": [id.to_string()], "action": "purge" });
    let (status, _) = instance
        .send(&other, "POST", "/api/v1/assets/bulk", Some(body))
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "not theirs");
    let (status, _) = instance
        .send(&other, "POST", "/api/v1/trash/empty", None)
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(
        instance
            .count("SELECT COUNT(*) FROM assets WHERE purging = 1")
            .await,
        0,
        "their trash is not mine"
    );
    assert_eq!(instance.bulk("purge", &[id]).await, StatusCode::NO_CONTENT);
    assert_eq!(
        instance.bulk("purge", &[id]).await,
        StatusCode::NOT_FOUND,
        "already marked"
    );
}

#[tokio::test]
async fn emptying_the_trash_needs_a_token_and_the_site_origin() {
    let instance = Instance::new().await;
    let id = instance.upload(&instance.session, "plain.jpg").await;
    instance.trash(&[id]).await;
    for (origin, cookie, expected) in [
        (
            Some("https://evil.example.com"),
            true,
            StatusCode::FORBIDDEN,
        ),
        (None, true, StatusCode::FORBIDDEN),
        (Some(ORIGIN), false, StatusCode::UNAUTHORIZED),
    ] {
        let mut request = Request::post("/api/v1/trash/empty");
        if let Some(origin) = origin {
            request = request.header(header::ORIGIN, origin);
        }
        if cookie {
            request = request.header(
                header::COOKIE,
                format!("__Host-kura_session={}", instance.session.expose()),
            );
        }
        let response = router(instance.state.clone())
            .oneshot(request.body(Body::empty()).expect("request"))
            .await
            .expect("the router never fails");
        assert_eq!(response.status(), expected, "{origin:?} {cookie}");
    }
    assert_eq!(
        instance
            .count("SELECT COUNT(*) FROM assets WHERE purging = 1")
            .await,
        0,
        "nothing is marked"
    );
}

/// The daily copy in the instance's `db/backups/`.
fn daily_copy(instance: &Instance) -> PathBuf {
    instance.data.join("db/backups/kura-latest.sqlite")
}

#[tokio::test]
async fn the_daily_pass_copies_the_database_after_the_purge() {
    let instance = Instance::new().await;
    let kept = instance.upload(&instance.session, "plain.jpg").await;
    let expired = instance.upload(&instance.session, "plain.png").await;
    sqlx::query("UPDATE assets SET trashed_at = 1 WHERE id = ?")
        .bind(expired.as_bytes().as_slice())
        .execute(&mut instance.database().await)
        .await
        .expect("trash it long ago");
    background::daily(instance.state.clone()).await;
    let options = SqliteConnectOptions::new()
        .filename(daily_copy(&instance))
        .read_only(true);
    let mut copy = SqliteConnection::connect_with(&options)
        .await
        .expect("open the copy");
    let ids: Vec<Vec<u8>> = sqlx::query_scalar("SELECT id FROM assets")
        .fetch_all(&mut copy)
        .await
        .expect("the copy's assets");
    assert_eq!(
        ids,
        [kept.as_bytes().to_vec()],
        "a consistent copy, without what the pass purged"
    );
    let free: i64 = sqlx::query_scalar("PRAGMA freelist_count")
        .fetch_one(&mut copy)
        .await
        .expect("free pages");
    assert_eq!(free, 0, "the copy is compact");
}

#[tokio::test]
async fn the_daily_copy_waits_for_free_space() {
    let instance = Instance::with_upload_limits(UploadLimits {
        min_free_space: u64::MAX,
        ..UploadLimits::default()
    })
    .await;
    let backups = instance.data.join("db/backups");
    std::fs::create_dir_all(&backups).expect("backups");
    std::fs::write(daily_copy(&instance), b"previous").expect("previous copy");
    std::fs::write(backups.join("kura-latest.sqlite.tmp"), b"crash").expect("leftover");
    background::daily(instance.state.clone()).await;
    assert_eq!(
        std::fs::read(daily_copy(&instance)).expect("the copy"),
        b"previous",
        "the previous copy stays"
    );
    assert!(
        !backups.join("kura-latest.sqlite.tmp").exists(),
        "a leftover is deleted even then"
    );
}
