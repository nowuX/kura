//! What the backup of a user being deleted holds
//! (design/deletion.md#deleting-a-user), read a page at a time.

use common::{id::Id, storage::Key};

use super::{Repository, id_from};

/// A user being deleted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeletedUser {
    pub id: Id,
    pub name: String,
    /// The folder of the backup to write before anything is purged, if one was
    /// asked for.
    pub backup: Option<Key>,
}

/// An asset as its owner's backup records it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupAsset {
    /// Where its original is.
    pub key: Key,
    pub file_name: String,
    pub content_hash: Vec<u8>,
    /// The effective capture date.
    pub captured_at: CapturedAt,
    /// The one from the file.
    pub captured_at_file: CapturedAt,
    pub favorite: bool,
    pub archived: bool,
    /// Unix milliseconds, while it is in the trash.
    pub trashed_at: Option<i64>,
}

/// A capture date as stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapturedAt {
    /// `YYYY-MM-DDTHH:MM:SS.sss`.
    pub local: String,
    /// The UTC offset in seconds, when known.
    pub offset: Option<i64>,
}

/// An album as its owner's backup records it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupAlbum {
    pub id: Id,
    pub name: String,
}

impl Repository {
    /// The users being deleted, the first asked for first.
    ///
    /// # Errors
    ///
    /// Any SQLite error.
    pub async fn users_being_deleted(&self) -> Result<Vec<DeletedUser>, sqlx::Error> {
        sqlx::query!(
            r#"SELECT id AS "id: Vec<u8>", name, backup_key FROM users
               WHERE state = 'deleting' ORDER BY id"#,
        )
        .fetch_all(&self.reader)
        .await?
        .into_iter()
        .map(|row| {
            Ok(DeletedUser {
                id: id_from(&row.id)?,
                name: row.name,
                backup: row.backup_key.map(key_from).transpose()?,
            })
        })
        .collect()
    }

    /// Up to `limit` assets of the user, but those being purged, in the order
    /// of their keys, so by folder, after `after` when there is one.
    ///
    /// # Errors
    ///
    /// Any SQLite error.
    pub async fn backup_assets(
        &self,
        user_id: Id,
        after: Option<&Key>,
        limit: u32,
    ) -> Result<Vec<BackupAsset>, sqlx::Error> {
        // The user's folder is one range of the index on `key`; `+user_id`
        // keeps SQLite on it, since any other would sort every page.
        let folder = format!("library/{user_id}/");
        let end = format!("library/{user_id}0");
        let after = after.map_or(folder.as_str(), Key::as_str);
        let id = user_id.as_bytes().as_slice();
        sqlx::query!(
            r#"SELECT key, file_name, content_hash, captured_at, capture_offset, captured_at_file,
                      capture_offset_file, favorite AS "favorite: bool",
                      archived AS "archived: bool", trashed_at
               FROM assets
               WHERE key > ? AND key < ? AND +user_id = ? AND +purging = 0
               ORDER BY key LIMIT ?"#,
            after,
            end,
            id,
            limit,
        )
        .fetch_all(&self.reader)
        .await?
        .into_iter()
        .map(|row| {
            Ok(BackupAsset {
                key: key_from(row.key)?,
                file_name: row.file_name,
                content_hash: row.content_hash,
                captured_at: CapturedAt {
                    local: row.captured_at,
                    offset: row.capture_offset,
                },
                captured_at_file: CapturedAt {
                    local: row.captured_at_file,
                    offset: row.capture_offset_file,
                },
                favorite: row.favorite,
                archived: row.archived,
                trashed_at: row.trashed_at,
            })
        })
        .collect()
    }

    /// The user's albums, by name.
    ///
    /// # Errors
    ///
    /// Any SQLite error.
    pub async fn backup_albums(&self, user_id: Id) -> Result<Vec<BackupAlbum>, sqlx::Error> {
        let id = user_id.as_bytes().as_slice();
        sqlx::query!(
            r#"SELECT id AS "id: Vec<u8>", name FROM albums WHERE user_id = ? ORDER BY name_key"#,
            id,
        )
        .fetch_all(&self.reader)
        .await?
        .into_iter()
        .map(|row| {
            Ok(BackupAlbum {
                id: id_from(&row.id)?,
                name: row.name,
            })
        })
        .collect()
    }

    /// The keys of an album's assets, trashed ones included, in order.
    ///
    /// # Errors
    ///
    /// Any SQLite error.
    pub async fn backup_album_keys(&self, album_id: Id) -> Result<Vec<Key>, sqlx::Error> {
        let id = album_id.as_bytes().as_slice();
        sqlx::query_scalar!(
            "SELECT a.key FROM album_entries e JOIN assets a ON a.id = e.asset_id
             WHERE e.album_id = ? AND a.purging = 0
             ORDER BY a.key",
            id,
        )
        .fetch_all(&self.reader)
        .await?
        .into_iter()
        .map(key_from)
        .collect()
    }
}

fn key_from(text: String) -> Result<Key, sqlx::Error> {
    Key::parse(text).map_err(|error| sqlx::Error::Decode(error.into()))
}
