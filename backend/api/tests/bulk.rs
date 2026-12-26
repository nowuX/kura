//! Bulk actions through the real router: what each action allows, all or
//! nothing, and the limits of a request.

use std::path::{Path, PathBuf};

use api::{
    accounts::{auth::now_ms, token::Secret},
    app::{AppState, Settings, router},
    repository::{NewSession, NewUser, Repository},
};
use axum::body::Body;
use common::{
    config::{DEFAULT_TRASH_RETENTION_DAYS, Limits, PublicUrl, UploadLimits},
    id::Id,
    storage::Store,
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
    /// Another user's session.
    other: Secret,
    other_id: Id,
}

/// An asset's flags as stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Flags {
    favorite: bool,
    archived: bool,
    trashed: bool,
}

const PLAIN: Flags = Flags {
    favorite: false,
    archived: false,
    trashed: false,
};

impl Instance {
    async fn new() -> Self {
        let data = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("bulk-{}", Id::generate()));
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
            limits: Limits::default(),
            trash_retention_days: DEFAULT_TRASH_RETENTION_DAYS,
            web_dir: "no SPA build".into(),
        };
        let state = AppState::new(repository, Store::new(data.clone()), settings, None);
        let other_id = Id::generate();
        let mut instance = Self {
            state,
            data,
            owner,
            session: Secret::generate(),
            other: Secret::generate(),
            other_id,
        };
        sqlx::query(
            "INSERT INTO users (id, name, name_key, password_hash, created_at)
             VALUES (?, 'other', 'other', 'x', 0)",
        )
        .bind(other_id.as_bytes().as_slice())
        .execute(&mut instance.database().await)
        .await
        .expect("insert a user");
        instance.session = instance.session(owner).await;
        instance.other = instance.session(other_id).await;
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

    /// An asset of `user`'s, with a content of its own.
    async fn asset(&self, user: Id) -> Id {
        let id = Id::generate();
        let hash = blake3::hash(id.as_bytes());
        let mut database = self.database().await;
        sqlx::query("INSERT INTO contents (hash, format) VALUES (?, 'jpeg')")
            .bind(hash.as_bytes().as_slice())
            .execute(&mut database)
            .await
            .expect("insert the content");
        sqlx::query(
            "INSERT INTO assets (id, user_id, content_hash, key, file_name, search_text, size,
                 width, height, uploaded_at, captured_at, captured_at_file)
             VALUES (?1, ?2, ?3, ?4, 'a.jpg', 'a.jpg', 1, 40, 30, 0,
                 '2024-06-15T10:30:05.250', '2024-06-15T10:30:05.250')",
        )
        .bind(id.as_bytes().as_slice())
        .bind(user.as_bytes().as_slice())
        .bind(hash.as_bytes().as_slice())
        .bind(format!("library/u/{id}.jpg"))
        .execute(&mut database)
        .await
        .expect("insert the asset");
        id
    }

    async fn flags(&self, id: Id) -> Flags {
        let (favorite, archived, trashed): (bool, bool, bool) = sqlx::query_as(
            "SELECT favorite, archived, trashed_at IS NOT NULL FROM assets WHERE id = ?",
        )
        .bind(id.as_bytes().as_slice())
        .fetch_one(&mut self.database().await)
        .await
        .expect("the asset");
        Flags {
            favorite,
            archived,
            trashed,
        }
    }

    async fn trashed_at(&self, id: Id) -> Option<i64> {
        sqlx::query_scalar("SELECT trashed_at FROM assets WHERE id = ?")
            .bind(id.as_bytes().as_slice())
            .fetch_one(&mut self.database().await)
            .await
            .expect("the asset")
    }

    async fn execute(&self, sql: &'static str, id: Id) {
        sqlx::query(sql)
            .bind(id.as_bytes().as_slice())
            .execute(&mut self.database().await)
            .await
            .expect("execute");
    }

    async fn send(&self, session: &Secret, body: &Value) -> (StatusCode, Value) {
        let request = Request::post("/api/v1/assets/bulk")
            .header(header::ORIGIN, ORIGIN)
            .header(
                header::COOKIE,
                format!("__Host-kura_session={}", session.expose()),
            )
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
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
        let body = if body.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&body).expect("json")
        };
        (status, body)
    }

    async fn bulk(&self, action: &str, ids: &[Id]) -> StatusCode {
        let ids: Vec<String> = ids.iter().map(Id::to_string).collect();
        let (status, body) = self
            .send(&self.session, &json!({ "ids": ids, "action": action }))
            .await;
        if status == StatusCode::NOT_FOUND {
            assert_eq!(body, Value::Null, "a 404 has no code");
        }
        status
    }
}

#[tokio::test]
async fn each_action_sets_its_flag() {
    let instance = Instance::new().await;
    let ids = [
        instance.asset(instance.owner).await,
        instance.asset(instance.owner).await,
    ];
    let steps = [
        (
            "favorite",
            Flags {
                favorite: true,
                ..PLAIN
            },
        ),
        (
            "archive",
            Flags {
                favorite: true,
                archived: true,
                ..PLAIN
            },
        ),
        (
            "unfavorite",
            Flags {
                archived: true,
                ..PLAIN
            },
        ),
        ("unarchive", PLAIN),
        (
            "trash",
            Flags {
                trashed: true,
                ..PLAIN
            },
        ),
        ("restore", PLAIN),
    ];
    for (action, flags) in steps {
        assert_eq!(
            instance.bulk(action, &ids).await,
            StatusCode::NO_CONTENT,
            "{action}"
        );
        for id in ids {
            assert_eq!(instance.flags(id).await, flags, "after {action}");
        }
    }
}

#[tokio::test]
async fn trashing_keeps_the_flags_and_records_when() {
    let instance = Instance::new().await;
    let id = instance.asset(instance.owner).await;
    instance.bulk("favorite", &[id]).await;
    instance.bulk("archive", &[id]).await;
    let before = now_ms();
    assert_eq!(instance.bulk("trash", &[id]).await, StatusCode::NO_CONTENT);
    let trashed_at = instance.trashed_at(id).await.expect("in the trash");
    assert!((before..=now_ms()).contains(&trashed_at), "{trashed_at}");
    instance.bulk("restore", &[id]).await;
    assert_eq!(
        instance.flags(id).await,
        Flags {
            favorite: true,
            archived: true,
            trashed: false
        },
        "back where it was"
    );
}

#[tokio::test]
async fn a_state_it_already_has_changes_nothing() {
    let instance = Instance::new().await;
    let id = instance.asset(instance.owner).await;
    for action in ["favorite", "favorite", "unarchive", "archive", "archive"] {
        assert_eq!(
            instance.bulk(action, &[id]).await,
            StatusCode::NO_CONTENT,
            "{action}"
        );
    }
    instance.bulk("trash", &[id]).await;
    let trashed_at = instance.trashed_at(id).await;
    assert_eq!(
        instance.bulk("trash", &[id]).await,
        StatusCode::NOT_FOUND,
        "a trashed asset is not trashed again"
    );
    assert_eq!(instance.trashed_at(id).await, trashed_at);
}

#[tokio::test]
async fn a_trashed_asset_allows_only_restore_and_purge() {
    let instance = Instance::new().await;
    let id = instance.asset(instance.owner).await;
    instance.bulk("favorite", &[id]).await;
    instance.bulk("trash", &[id]).await;
    let flags = instance.flags(id).await;
    for action in ["favorite", "unfavorite", "archive", "unarchive", "trash"] {
        assert_eq!(
            instance.bulk(action, &[id]).await,
            StatusCode::NOT_FOUND,
            "{action}"
        );
        assert_eq!(instance.flags(id).await, flags, "{action}");
    }
    let kept = instance.asset(instance.owner).await;
    assert_eq!(
        instance.bulk("restore", &[kept]).await,
        StatusCode::NOT_FOUND,
        "only a trashed asset is restored"
    );
}

#[tokio::test]
async fn one_refused_id_changes_nothing() {
    let instance = Instance::new().await;
    let mine = instance.asset(instance.owner).await;
    let theirs = instance.asset(instance.other_id).await;
    let purging = instance.asset(instance.owner).await;
    instance
        .execute("UPDATE assets SET purging = 1 WHERE id = ?", purging)
        .await;
    let trashed = instance.asset(instance.owner).await;
    instance.bulk("trash", &[trashed]).await;
    for refused in [theirs, purging, Id::generate()] {
        assert_eq!(
            instance.bulk("favorite", &[mine, refused]).await,
            StatusCode::NOT_FOUND,
            "{refused}"
        );
    }
    assert_eq!(
        instance.bulk("archive", &[mine, trashed]).await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        instance.bulk("restore", &[trashed, mine]).await,
        StatusCode::NOT_FOUND
    );
    assert!(instance.flags(trashed).await.trashed, "still in the trash");
    assert_eq!(instance.flags(mine).await, PLAIN, "nothing changed");
    let (status, _) = instance
        .send(
            &instance.other,
            &json!({ "ids": [mine.to_string()], "action": "trash" }),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "not theirs to change");
    assert_eq!(instance.flags(mine).await, PLAIN);
}

#[tokio::test]
async fn ids_count_once_up_to_1000_as_sent() {
    let instance = Instance::new().await;
    let id = instance.asset(instance.owner).await;
    assert_eq!(
        instance.bulk("favorite", &[id, id, id]).await,
        StatusCode::NO_CONTENT
    );
    assert!(instance.flags(id).await.favorite);
    assert_eq!(instance.bulk("trash", &[]).await, StatusCode::NO_CONTENT);

    let ids: Vec<Id> = std::iter::repeat_n(id, 1000).collect();
    assert_eq!(
        instance.bulk("unfavorite", &ids).await,
        StatusCode::NO_CONTENT
    );
    let ids: Vec<String> = std::iter::repeat_n(id.to_string(), 1001).collect();
    let (status, body) = instance
        .send(
            &instance.session,
            &json!({ "ids": ids, "action": "favorite" }),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["errors"][0]["code"], "request.invalid");
    assert_eq!(body["errors"][0]["field"], "ids");
    assert!(!instance.flags(id).await.favorite, "nothing changed");
}

#[tokio::test]
async fn malformed_requests_are_invalid() {
    let instance = Instance::new().await;
    let id = instance.asset(instance.owner).await.to_string();
    for body in [
        json!({ "ids": [id], "action": "album_move" }),
        json!({ "ids": [id] }),
        json!({ "ids": ["not an id"], "action": "favorite" }),
        json!({ "action": "favorite" }),
    ] {
        let (status, answer) = instance.send(&instance.session, &body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(answer["errors"][0]["code"], "request.invalid", "{body}");
    }
}

#[tokio::test]
async fn a_cookie_write_needs_the_site_origin() {
    let instance = Instance::new().await;
    let id = instance.asset(instance.owner).await;
    let request = Request::post("/api/v1/assets/bulk")
        .header(header::ORIGIN, "https://evil.example.com")
        .header(
            header::COOKIE,
            format!("__Host-kura_session={}", instance.session.expose()),
        )
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            json!({ "ids": [id.to_string()], "action": "trash" }).to_string(),
        ))
        .expect("request");
    let response = router(instance.state.clone())
        .oneshot(request)
        .await
        .expect("the router never fails");
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let body = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    let body: Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(body["errors"][0]["code"], "request.origin_invalid");
    assert_eq!(instance.flags(id).await, PLAIN);
}
