//! The album tables (design/data-model.md#albums): names unique per owner,
//! and entries that go with their album, their asset, or its purge mark.

use std::path::Path;

use api::repository::Repository;
use common::id::Id;
use sqlx::{Connection, SqliteConnection, sqlite::SqliteConnectOptions};

struct Database {
    connection: SqliteConnection,
}

impl Database {
    /// A database migrated by `api`, opened directly to write rows.
    async fn new() -> Self {
        let data =
            Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("albums-{}", Id::generate()));
        Repository::open(&data).await.expect("open").close().await;
        let options = SqliteConnectOptions::new().filename(data.join("db/kura.sqlite"));
        let connection = SqliteConnection::connect_with(&options)
            .await
            .expect("connect");
        Self { connection }
    }

    async fn user(&mut self, name: &str) -> Id {
        let id = Id::generate();
        sqlx::query(
            "INSERT INTO users (id, name, name_key, password_hash, created_at)
             VALUES (?, ?, ?, 'x', 0)",
        )
        .bind(id.as_bytes().as_slice())
        .bind(name)
        .bind(name)
        .execute(&mut self.connection)
        .await
        .expect("insert a user");
        id
    }

    async fn asset(&mut self, user: Id) -> Id {
        let id = Id::generate();
        let hash = blake3::hash(id.as_bytes());
        sqlx::query("INSERT INTO contents (hash, format) VALUES (?, 'jpeg')")
            .bind(hash.as_bytes().as_slice())
            .execute(&mut self.connection)
            .await
            .expect("insert a content");
        sqlx::query(
            "INSERT INTO assets (id, user_id, content_hash, key, file_name, search_text, size,
                                 width, height, uploaded_at, captured_at, captured_at_file)
             VALUES (?, ?, ?, ?, 'a.jpg', 'a.jpg', 1, 1, 1, 0,
                     '2024-06-15T12:00:00.000', '2024-06-15T12:00:00.000')",
        )
        .bind(id.as_bytes().as_slice())
        .bind(user.as_bytes().as_slice())
        .bind(hash.as_bytes().as_slice())
        .bind(format!("library/{id}.jpg"))
        .execute(&mut self.connection)
        .await
        .expect("insert an asset");
        id
    }

    async fn try_album(&mut self, user: Id, name_key: &str) -> Result<Id, sqlx::Error> {
        let id = Id::generate();
        sqlx::query(
            "INSERT INTO albums (id, user_id, name, name_key, created_at, changed_at)
             VALUES (?, ?, ?, ?, 0, 0)",
        )
        .bind(id.as_bytes().as_slice())
        .bind(user.as_bytes().as_slice())
        .bind(name_key)
        .bind(name_key)
        .execute(&mut self.connection)
        .await
        .map(|_| id)
    }

    async fn album(&mut self, user: Id, name_key: &str) -> Id {
        self.try_album(user, name_key)
            .await
            .expect("insert an album")
    }

    async fn add(&mut self, album: Id, asset: Id) {
        sqlx::query("INSERT INTO album_entries (album_id, asset_id, added_at) VALUES (?, ?, 0)")
            .bind(album.as_bytes().as_slice())
            .bind(asset.as_bytes().as_slice())
            .execute(&mut self.connection)
            .await
            .expect("add to the album");
    }

    async fn run(&mut self, sql: &'static str, id: Id) {
        sqlx::query(sql)
            .bind(id.as_bytes().as_slice())
            .execute(&mut self.connection)
            .await
            .expect("run");
    }

    async fn count(&mut self, sql: &'static str) -> i64 {
        sqlx::query_scalar(sql)
            .fetch_one(&mut self.connection)
            .await
            .expect("count")
    }
}

#[tokio::test]
async fn names_are_unique_per_owner_only() {
    let mut db = Database::new().await;
    let alice = db.user("alice").await;
    let bob = db.user("bob").await;
    db.album(alice, "trip").await;
    let taken = db.try_album(alice, "trip").await;
    assert!(taken.is_err(), "the owner already uses that name");
    db.album(bob, "trip").await;
    db.album(alice, "trips").await;
}

#[tokio::test]
async fn deleting_an_album_keeps_its_assets() {
    let mut db = Database::new().await;
    let alice = db.user("alice").await;
    let asset = db.asset(alice).await;
    let album = db.album(alice, "trip").await;
    let other = db.album(alice, "other").await;
    db.add(album, asset).await;
    db.add(other, asset).await;

    db.run("DELETE FROM albums WHERE id = ?", album).await;
    assert_eq!(db.count("SELECT COUNT(*) FROM album_entries").await, 1);
    assert_eq!(db.count("SELECT COUNT(*) FROM assets").await, 1);
}

#[tokio::test]
async fn an_asset_leaves_every_album_when_marked_for_purge() {
    let mut db = Database::new().await;
    let alice = db.user("alice").await;
    let marked = db.asset(alice).await;
    let kept = db.asset(alice).await;
    let album = db.album(alice, "trip").await;
    let other = db.album(alice, "other").await;
    for (album, asset) in [(album, marked), (other, marked), (album, kept)] {
        db.add(album, asset).await;
    }

    db.run(
        "UPDATE assets SET trashed_at = 1, purging = 1 WHERE id = ?",
        marked,
    )
    .await;
    assert_eq!(
        db.count("SELECT COUNT(*) FROM album_entries").await,
        1,
        "gone with the mark, before its row"
    );
    assert_eq!(db.count("SELECT COUNT(*) FROM albums").await, 2);
    db.run("UPDATE assets SET purging = 0 WHERE id = ?", kept)
        .await;
    db.run("UPDATE assets SET trashed_at = 1 WHERE id = ?", kept)
        .await;
    assert_eq!(
        db.count("SELECT COUNT(*) FROM album_entries").await,
        1,
        "no other change takes it out"
    );
    db.run("DELETE FROM assets WHERE id = ?", kept).await;
    assert_eq!(
        db.count("SELECT COUNT(*) FROM album_entries").await,
        0,
        "and with a deleted row"
    );
}

#[tokio::test]
async fn deleting_a_user_deletes_their_albums() {
    let mut db = Database::new().await;
    let alice = db.user("alice").await;
    let bob = db.user("bob").await;
    db.album(alice, "trip").await;
    db.album(bob, "trip").await;

    db.run("DELETE FROM users WHERE id = ?", alice).await;
    assert_eq!(db.count("SELECT COUNT(*) FROM albums").await, 1);
}
