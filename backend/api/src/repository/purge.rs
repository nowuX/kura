//! Purges in batches (design/deletion.md#trash-and-purge): assets are marked
//! in one short `UPDATE`, then their originals and rows are deleted a few at a
//! time, so no purge holds the writer for long.

use std::collections::BTreeSet;

use common::{id::Id, storage::Key};
use sqlx::{Sqlite, SqliteConnection, pool::PoolConnection};
use tokio::sync::futures::Notified;

use super::{
    Repository,
    assets::{AssetMonths, json_ids},
    id_from,
};

/// An asset just marked for purge, with the months it was in: its event is
/// sent once it can no longer be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PurgedAsset {
    pub id: Id,
    pub months: AssetMonths,
}

/// An asset of `user_id` the daily purge just marked, past the trash
/// retention.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpiredAsset {
    pub user_id: Id,
    pub asset: PurgedAsset,
}

/// An asset marked for purge, still to be deleted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkedAsset {
    pub id: Id,
    /// Where its original is.
    pub key: Key,
}

/// The derived files a batch left without any content, still to be deleted.
/// Holds the writer until dropped, so no result can link one of them meanwhile.
#[derive(Debug)]
pub struct FreedFiles {
    _writer: PoolConnection<Sqlite>,
    pub derived: Vec<Key>,
}

impl Repository {
    /// Marks every asset of the user's trash for purge.
    ///
    /// # Errors
    ///
    /// Any SQLite error.
    pub(crate) async fn mark_trash_for_purge(
        &self,
        user_id: Id,
    ) -> Result<Vec<PurgedAsset>, sqlx::Error> {
        let user_id = user_id.as_bytes().as_slice();
        let mut transaction = self.begin_write().await?;
        let rows = sqlx::query!(
            r#"UPDATE assets SET purging = 1
               WHERE user_id = ? AND trashed_at IS NOT NULL AND purging = 0
               RETURNING id AS "id: Vec<u8>",
                         substr(captured_at, 1, 7) AS "capture_month!: String",
                         strftime('%Y-%m', uploaded_at / 1000 - (uploaded_at % 1000 < 0), 'unixepoch')
                             AS "upload_month!: String",
                         strftime('%Y-%m', trashed_at / 1000 - (trashed_at % 1000 < 0), 'unixepoch')
                             AS "trashed_month?: String""#,
            user_id,
        )
        .fetch_all(&mut *transaction)
        .await?;
        transaction.commit().await?;
        if !rows.is_empty() {
            self.purge_wanted.notify_one();
        }
        rows.into_iter()
            .map(|row| {
                Ok(PurgedAsset {
                    id: id_from(&row.id)?,
                    months: AssetMonths {
                        capture_month: row.capture_month,
                        upload_month: row.upload_month,
                        trashed_month: row.trashed_month,
                    },
                })
            })
            .collect()
    }

    /// Marks for purge every trashed asset moved to the trash at or before
    /// `trashed_until` (Unix milliseconds), of every user but those being
    /// deleted, whose deletion purges them. Wakes nobody: the daily pass that
    /// marks them deletes them itself.
    ///
    /// # Errors
    ///
    /// Any SQLite error.
    pub async fn mark_expired_trash_for_purge(
        &self,
        trashed_until: i64,
    ) -> Result<Vec<ExpiredAsset>, sqlx::Error> {
        let mut transaction = self.begin_write().await?;
        let rows = sqlx::query!(
            r#"UPDATE assets SET purging = 1
               WHERE trashed_at IS NOT NULL AND trashed_at <= ? AND purging = 0
                 AND user_id NOT IN (SELECT id FROM users WHERE state = 'deleting')
               RETURNING user_id AS "user_id: Vec<u8>",
                         id AS "id: Vec<u8>",
                         substr(captured_at, 1, 7) AS "capture_month!: String",
                         strftime('%Y-%m', uploaded_at / 1000 - (uploaded_at % 1000 < 0), 'unixepoch')
                             AS "upload_month!: String",
                         strftime('%Y-%m', trashed_at / 1000 - (trashed_at % 1000 < 0), 'unixepoch')
                             AS "trashed_month?: String""#,
            trashed_until,
        )
        .fetch_all(&mut *transaction)
        .await?;
        transaction.commit().await?;
        rows.into_iter()
            .map(|row| {
                Ok(ExpiredAsset {
                    user_id: id_from(&row.user_id)?,
                    asset: PurgedAsset {
                        id: id_from(&row.id)?,
                        months: AssetMonths {
                            capture_month: row.capture_month,
                            upload_month: row.upload_month,
                            trashed_month: row.trashed_month,
                        },
                    },
                })
            })
            .collect()
    }

    /// Completes when assets are marked for purge or a user is to be deleted;
    /// what happens while nobody waits completes the next wait.
    pub fn purge_wanted(&self) -> Notified<'_> {
        self.purge_wanted.notified()
    }

    /// Up to `limit` assets marked for purge, oldest first, after `after`
    /// when there is one.
    ///
    /// # Errors
    ///
    /// Any SQLite error.
    pub async fn marked_assets(
        &self,
        after: Option<Id>,
        limit: u32,
    ) -> Result<Vec<MarkedAsset>, sqlx::Error> {
        // Every id sorts after the empty blob.
        let after = after
            .as_ref()
            .map_or(&[][..], |id| id.as_bytes().as_slice());
        let rows = sqlx::query!(
            r#"SELECT id AS "id!: Vec<u8>", key FROM assets
               WHERE purging = 1 AND id > ? ORDER BY id LIMIT ?"#,
            after,
            limit,
        )
        .fetch_all(&self.reader)
        .await?;
        rows.into_iter()
            .map(|row| {
                Ok(MarkedAsset {
                    id: id_from(&row.id)?,
                    key: Key::parse(row.key).map_err(|error| sqlx::Error::Decode(error.into()))?,
                })
            })
            .collect()
    }

    /// Deletes the rows of those marked assets whose originals are gone; a
    /// content left without any asset goes with them, with its job, and so do
    /// its derived files that no other content references. Returns those files
    /// holding the writer, for the caller to delete them before letting it go.
    ///
    /// # Errors
    ///
    /// Any SQLite error; nothing is deleted then.
    pub async fn delete_marked(&self, ids: &[Id]) -> Result<FreedFiles, sqlx::Error> {
        let json = json_ids(ids.iter().copied())?;
        let mut writer = self.writer.acquire().await?;
        let mut transaction = sqlx::Connection::begin_with(&mut *writer, "BEGIN IMMEDIATE").await?;
        let hashes: BTreeSet<Vec<u8>> = sqlx::query_scalar!(
            "DELETE FROM assets
             WHERE id IN (SELECT unhex(value, '-') FROM json_each(?)) AND purging = 1
             RETURNING content_hash",
            json,
        )
        .fetch_all(&mut *transaction)
        .await?
        .into_iter()
        .collect();
        let mut derived = Vec::new();
        for hash in hashes {
            // Any asset uploaded again meanwhile keeps the content.
            let content = sqlx::query!(
                "DELETE FROM contents
                 WHERE hash = ?1 AND NOT EXISTS (SELECT 1 FROM assets WHERE content_hash = ?1)
                 RETURNING thumb_key, preview_key",
                hash,
            )
            .fetch_optional(&mut *transaction)
            .await?;
            let Some(content) = content else {
                continue;
            };
            sqlx::query!("DELETE FROM jobs WHERE content_hash = ?", hash)
                .execute(&mut *transaction)
                .await?;
            derived.extend(
                unreferenced(&mut transaction, content.thumb_key, content.preview_key).await?,
            );
        }
        transaction.commit().await?;
        Ok(FreedFiles {
            _writer: writer,
            derived,
        })
    }
}

/// Which of the derived files a content just stopped using no content
/// references, so they can be deleted: two contents may share one.
pub(super) async fn unreferenced(
    connection: &mut SqliteConnection,
    thumb_key: Option<String>,
    preview_key: Option<String>,
) -> Result<Vec<Key>, sqlx::Error> {
    let mut unreferenced = Vec::new();
    if let Some(key) = thumb_key {
        let used = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM contents WHERE thumb_key = ?) AS "used!: bool""#,
            key,
        )
        .fetch_one(&mut *connection)
        .await?;
        if !used {
            unreferenced.push(key);
        }
    }
    if let Some(key) = preview_key {
        let used = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM contents WHERE preview_key = ?) AS "used!: bool""#,
            key,
        )
        .fetch_one(&mut *connection)
        .await?;
        if !used {
            unreferenced.push(key);
        }
    }
    unreferenced
        .into_iter()
        .map(|key| Key::parse(key).map_err(|error| sqlx::Error::Decode(error.into())))
        .collect()
}
