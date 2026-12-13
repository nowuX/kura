//! Albums (design/data-model.md#albums, design/api.md#albums): a user's own
//! albums, with what the album list and an album's header show.

use std::collections::BTreeSet;

use common::id::Id;

use super::{
    Repository,
    assets::{DerivedFile, json_ids},
    id_from,
};

/// An album as the list and its header show it. Its numbers count only the
/// assets that are not trashed or being purged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Album {
    pub id: Id,
    pub name: String,
    pub owner_id: Id,
    pub owner_name: String,
    pub item_count: u32,
    /// The oldest and newest local capture date-times as stored; `None` when
    /// no asset is visible.
    pub captured: Option<(String, String)>,
    /// The newest asset that has a thumbnail.
    pub cover: Option<Cover>,
    /// The last change, Unix milliseconds.
    pub changed_at: i64,
}

/// An album's cover.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cover {
    pub asset_id: Id,
    /// The thumbnail's `v`.
    pub thumb_v: String,
}

/// A new album's name, already checked.
#[derive(Debug, Clone, Copy)]
pub struct NewAlbum<'a> {
    pub id: Id,
    pub user_id: Id,
    pub name: &'a str,
    pub name_key: &'a str,
    pub now: i64,
}

/// Why an album was not created or renamed.
#[derive(Debug)]
pub enum AlbumError {
    /// The owner already has an album with that name.
    NameTaken,
    /// The owner already has `max` albums.
    LimitReached,
    Database(sqlx::Error),
}

impl From<sqlx::Error> for AlbumError {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error)
    }
}

/// What a rename did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Renamed {
    /// The name changed.
    Changed,
    /// It already had exactly that name.
    Unchanged,
    /// Another album of the owner has that name; nothing changed.
    NameTaken,
}

/// Whether a bulk request puts assets in an album or takes them out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Membership {
    Add,
    Remove,
}

/// Assets to add to an album or remove from it.
#[derive(Debug, Clone, Copy)]
pub struct EntriesChange<'a> {
    pub album_id: Id,
    pub ids: &'a BTreeSet<Id>,
    pub membership: Membership,
    pub now: i64,
}

/// What became of adding assets to an album or removing them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntriesOutcome {
    /// Done; `true` when an asset actually went in or out.
    Done { changed: bool },
    /// The album or an asset does not exist, is not the caller's, is
    /// someone else's than the album's owner, or is in the trash; nothing
    /// changed.
    Refused,
    /// The owner's entries would pass the cap; nothing changed.
    LimitReached,
}

impl Repository {
    /// The albums of `user_id`, last changed first, ties by id.
    ///
    /// # Errors
    ///
    /// Any SQLite error.
    pub async fn albums_of(&self, user_id: Id) -> Result<Vec<Album>, sqlx::Error> {
        self.read_albums(user_id, None).await
    }

    /// One album of `user_id`, if it is theirs.
    ///
    /// # Errors
    ///
    /// Any SQLite error.
    pub async fn album_of(&self, user_id: Id, album_id: Id) -> Result<Option<Album>, sqlx::Error> {
        Ok(self
            .read_albums(user_id, Some(album_id))
            .await?
            .into_iter()
            .next())
    }

    /// Who owns the album; `None` when there is no such album.
    ///
    /// # Errors
    ///
    /// Any SQLite error.
    pub(crate) async fn album_owner(&self, album_id: Id) -> Result<Option<Id>, sqlx::Error> {
        let id = album_id.as_bytes().as_slice();
        sqlx::query_scalar!(
            r#"SELECT user_id AS "user_id: Vec<u8>" FROM albums WHERE id = ?"#,
            id
        )
        .fetch_optional(&self.reader)
        .await?
        .map(|owner| id_from(&owner))
        .transpose()
    }

    async fn read_albums(
        &self,
        user_id: Id,
        album_id: Option<Id>,
    ) -> Result<Vec<Album>, sqlx::Error> {
        let user_id = user_id.as_bytes().as_slice();
        let album_id = album_id.map(|id| id.as_bytes().to_vec());
        // Every request shares the readers, so this reads each entry once and
        // looks for thumbnails from the newest asset back, stopping at the
        // first. SQLite drops a subquery's order without a `LIMIT` and may
        // swap the tables of a plain join.
        let rows = sqlx::query!(
            r#"WITH visible AS MATERIALIZED (
                   SELECT e.album_id, a.id, a.captured_at, a.content_hash
                   FROM albums al
                   JOIN album_entries e ON e.album_id = al.id
                   JOIN assets a ON a.id = e.asset_id
                   WHERE al.user_id = ?1 AND (?2 IS NULL OR al.id = ?2)
                     AND a.trashed_at IS NULL AND a.purging = 0
               ),
               counted AS (
                   SELECT album_id, COUNT(*) AS item_count,
                          MIN(captured_at) AS first_captured, MAX(captured_at) AS last_captured
                   FROM visible GROUP BY album_id
               )
               SELECT al.id AS "id: Vec<u8>", al.name, al.user_id AS "owner_id: Vec<u8>",
                      u.name AS owner_name, al.changed_at,
                      COALESCE(n.item_count, 0) AS "item_count!: i64",
                      n.first_captured AS "first_captured?: String",
                      n.last_captured AS "last_captured?: String",
                      cv.id AS "cover_id?: Vec<u8>", c.thumb_key AS "cover_key?: String"
               FROM albums al
               JOIN users u ON u.id = al.user_id
               LEFT JOIN counted n ON n.album_id = al.id
               LEFT JOIN assets cv ON cv.id = (
                   SELECT newest.id
                   FROM (
                       SELECT v.id, v.content_hash FROM visible v WHERE v.album_id = al.id
                       ORDER BY v.captured_at DESC, v.id DESC LIMIT -1
                   ) newest
                   CROSS JOIN contents t ON t.hash = newest.content_hash
                   WHERE t.thumb_key IS NOT NULL LIMIT 1
               )
               LEFT JOIN contents c ON c.hash = cv.content_hash
               WHERE al.user_id = ?1 AND (?2 IS NULL OR al.id = ?2)
               ORDER BY al.changed_at DESC, al.id DESC"#,
            user_id,
            album_id,
        )
        .fetch_all(&self.reader)
        .await?;
        rows.into_iter()
            .map(|row| {
                let cover = row
                    .cover_id
                    .zip(row.cover_key)
                    .map(|(id, key)| {
                        Ok::<_, sqlx::Error>(Cover {
                            asset_id: id_from(&id)?,
                            thumb_v: DerivedFile::parse(key)?.hash,
                        })
                    })
                    .transpose()?;
                Ok(Album {
                    id: id_from(&row.id)?,
                    name: row.name,
                    owner_id: id_from(&row.owner_id)?,
                    owner_name: row.owner_name,
                    item_count: u32::try_from(row.item_count)
                        .map_err(|error| sqlx::Error::Decode(error.into()))?,
                    captured: row.first_captured.zip(row.last_captured),
                    cover,
                    changed_at: row.changed_at,
                })
            })
            .collect()
    }

    /// Creates an album, refused when the owner already uses the name or
    /// already has `max` albums. Returns it, empty, as committed.
    ///
    /// # Errors
    ///
    /// [`AlbumError::NameTaken`], [`AlbumError::LimitReached`], or an SQLite
    /// error.
    pub async fn create_album(&self, album: NewAlbum<'_>, max: u32) -> Result<Album, AlbumError> {
        let id = album.id.as_bytes().as_slice();
        let user_id = album.user_id.as_bytes().as_slice();
        let mut transaction = self.begin_write().await?;
        // The single writer makes these checks and the insert one step.
        let taken = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM albums WHERE user_id = ? AND name_key = ?)
                   AS "taken!: bool""#,
            user_id,
            album.name_key,
        )
        .fetch_one(&mut *transaction)
        .await?;
        if taken {
            return Err(AlbumError::NameTaken);
        }
        let owned = sqlx::query_scalar!(
            r#"SELECT COUNT(*) AS "count!: i64" FROM albums WHERE user_id = ?"#,
            user_id
        )
        .fetch_one(&mut *transaction)
        .await?;
        if owned >= i64::from(max) {
            return Err(AlbumError::LimitReached);
        }
        sqlx::query!(
            "INSERT INTO albums (id, user_id, name, name_key, created_at, changed_at)
             VALUES (?, ?, ?, ?, ?, ?)",
            id,
            user_id,
            album.name,
            album.name_key,
            album.now,
            album.now,
        )
        .execute(&mut *transaction)
        .await?;
        let owner_name = sqlx::query_scalar!("SELECT name FROM users WHERE id = ?", user_id)
            .fetch_one(&mut *transaction)
            .await?;
        transaction.commit().await?;
        Ok(Album {
            id: album.id,
            name: album.name.to_owned(),
            owner_id: album.user_id,
            owner_name,
            item_count: 0,
            captured: None,
            cover: None,
            changed_at: album.now,
        })
    }

    /// Renames an album of `user_id`. A variant of its own name (case,
    /// normalization) is allowed; the last change moves only when the name
    /// changes. `None` when the album is not theirs.
    ///
    /// # Errors
    ///
    /// Any SQLite error.
    pub async fn rename_album(
        &self,
        user_id: Id,
        album_id: Id,
        name: &str,
        name_key: &str,
        now: i64,
    ) -> Result<Option<Renamed>, sqlx::Error> {
        let id = album_id.as_bytes().as_slice();
        let user_id = user_id.as_bytes().as_slice();
        let mut transaction = self.begin_write().await?;
        let current = sqlx::query_scalar!(
            "SELECT name FROM albums WHERE id = ? AND user_id = ?",
            id,
            user_id,
        )
        .fetch_optional(&mut *transaction)
        .await?;
        let Some(current) = current else {
            return Ok(None);
        };
        if current == name {
            return Ok(Some(Renamed::Unchanged));
        }
        let taken = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM albums WHERE user_id = ? AND name_key = ? AND id <> ?)
                   AS "taken!: bool""#,
            user_id,
            name_key,
            id,
        )
        .fetch_one(&mut *transaction)
        .await?;
        if taken {
            return Ok(Some(Renamed::NameTaken));
        }
        sqlx::query!(
            "UPDATE albums SET name = ?, name_key = ?, changed_at = ? WHERE id = ?",
            name,
            name_key,
            now,
            id,
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(Some(Renamed::Changed))
    }

    /// Deletes an album of `user_id` and its entries; its assets stay.
    /// Whether it was theirs and existed.
    ///
    /// # Errors
    ///
    /// Any SQLite error.
    pub async fn delete_album(&self, user_id: Id, album_id: Id) -> Result<bool, sqlx::Error> {
        let id = album_id.as_bytes().as_slice();
        let user_id = user_id.as_bytes().as_slice();
        let mut transaction = self.begin_write().await?;
        let deleted = sqlx::query!(
            "DELETE FROM albums WHERE id = ? AND user_id = ?",
            id,
            user_id
        )
        .execute(&mut *transaction)
        .await?
        .rows_affected();
        transaction.commit().await?;
        Ok(deleted > 0)
    }

    /// Adds the assets of `change` to its album or removes them, all or nothing,
    /// once `may_change_album` accepts the album's owner, every asset is the
    /// album owner's and `may_change_asset` accepts it, and none is in the
    /// trash or being purged. Adding never passes `max_entries` across the
    /// owner's albums. Assets already in (or not in) the album change nothing;
    /// the last change moves only when one does.
    ///
    /// Only [`crate::access::change_album_entries`] calls it.
    ///
    /// # Errors
    ///
    /// Any SQLite error.
    pub(crate) async fn change_album_entries(
        &self,
        change: EntriesChange<'_>,
        max_entries: u32,
        may_change_album: impl Fn(Id) -> bool,
        may_change_asset: impl Fn(Id) -> bool,
    ) -> Result<EntriesOutcome, sqlx::Error> {
        let EntriesChange {
            album_id,
            ids,
            membership,
            now,
        } = change;
        let album = album_id.as_bytes().as_slice();
        let json = json_ids(ids.iter().copied())?;
        let mut transaction = self.begin_write().await?;
        let owner = sqlx::query_scalar!(
            r#"SELECT user_id AS "user_id: Vec<u8>" FROM albums WHERE id = ?"#,
            album
        )
        .fetch_optional(&mut *transaction)
        .await?
        .map(|owner| id_from(&owner))
        .transpose()?;
        let Some(owner) = owner.filter(|owner| may_change_album(*owner)) else {
            return Ok(EntriesOutcome::Refused);
        };
        let assets = sqlx::query!(
            r#"SELECT a.user_id AS "user_id: Vec<u8>", a.trashed_at
               FROM json_each(?) ids JOIN assets a ON a.id = unhex(ids.value, '-')
               WHERE a.purging = 0"#,
            json,
        )
        .fetch_all(&mut *transaction)
        .await?;
        let mut allowed = assets.len() == ids.len();
        for asset in &assets {
            let user_id = id_from(&asset.user_id)?;
            allowed &= asset.trashed_at.is_none() && user_id == owner && may_change_asset(user_id);
        }
        if !allowed {
            return Ok(EntriesOutcome::Refused);
        }
        let changed = match membership {
            Membership::Add => {
                let owner = owner.as_bytes().as_slice();
                let counts = sqlx::query!(
                    r#"SELECT
                           (SELECT COUNT(*) FROM json_each(?1) ids
                            WHERE NOT EXISTS (SELECT 1 FROM album_entries
                                              WHERE album_id = ?2
                                                AND asset_id = unhex(ids.value, '-')))
                               AS "new!: i64",
                           (SELECT COUNT(*) FROM album_entries e
                            JOIN albums al ON al.id = e.album_id WHERE al.user_id = ?3)
                               AS "entries!: i64""#,
                    json,
                    album,
                    owner,
                )
                .fetch_one(&mut *transaction)
                .await?;
                if counts.entries + counts.new > i64::from(max_entries) {
                    return Ok(EntriesOutcome::LimitReached);
                }
                sqlx::query!(
                    "INSERT OR IGNORE INTO album_entries (album_id, asset_id, added_at)
                     SELECT ?, unhex(value, '-'), ? FROM json_each(?)",
                    album,
                    now,
                    json,
                )
                .execute(&mut *transaction)
                .await?
                .rows_affected()
            }
            Membership::Remove => sqlx::query!(
                "DELETE FROM album_entries
                 WHERE album_id = ? AND asset_id IN (SELECT unhex(value, '-') FROM json_each(?))",
                album,
                json,
            )
            .execute(&mut *transaction)
            .await?
            .rows_affected(),
        };
        if changed > 0 {
            sqlx::query!("UPDATE albums SET changed_at = ? WHERE id = ?", now, album)
                .execute(&mut *transaction)
                .await?;
        }
        transaction.commit().await?;
        Ok(EntriesOutcome::Done {
            changed: changed > 0,
        })
    }
}
