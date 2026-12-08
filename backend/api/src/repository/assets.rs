//! The `contents` and `assets` tables (design/data-model.md).

use std::collections::{BTreeMap, BTreeSet, HashMap};

use sqlx::SqliteConnection;

use common::{
    id::Id,
    metadata::{CaptureDate, Dimensions, Format},
    storage::{DerivedKind, Key},
    worker::DerivedFormat,
};

use super::{Repository, Trashed, id_from, queue};
use crate::{
    access::ReadableAsset,
    jobs::{Priority, Stage},
};

/// An uploaded asset to store, whose original is already in `library/`.
#[derive(Debug, Clone, Copy)]
pub struct NewAsset<'a> {
    pub id: Id,
    pub user_id: Id,
    /// The token that uploaded it, checked again before the insert.
    pub token_id: Id,
    pub content_hash: &'a [u8; 32],
    pub format: Format,
    pub key: &'a Key,
    /// The name shown and used for downloads.
    pub file_name: &'a str,
    /// The file name as search compares it.
    pub search_text: &'a str,
    /// Bytes.
    pub size: u64,
    /// As displayed.
    pub dimensions: Dimensions,
    /// A video's, in whole milliseconds, at most `i64::MAX`; `None` for a
    /// photo and when unknown.
    pub duration_ms: Option<u64>,
    pub capture_date: CaptureDate,
    /// Priority of the `codec` job, if one is needed.
    pub priority: Priority,
    /// Unix milliseconds.
    pub now: i64,
}

/// What became of a [`NewAsset`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InsertedAsset {
    Inserted(AssetState),
    /// The token was revoked or expired, or its user is no longer active.
    Unauthorized,
    /// The user already has that content, in this asset.
    Duplicate(ExistingAsset),
}

/// The user's asset with some content, not marked for purge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExistingAsset {
    pub id: Id,
    pub trashed: Trashed,
}

/// Where a job reads its content from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobSource {
    pub key: Key,
    /// Detected at ingest.
    pub format: Format,
}

/// What an asset's derived images look like from outside (design/pipeline.md).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AssetState {
    /// No result yet and its job is pending.
    Processing,
    /// A result is stored, even while a regeneration is pending or failed.
    Ready(Thumb),
    /// No result, and its job has no attempts left.
    Failed,
}

/// What a grid needs to show a thumbnail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Thumb {
    /// The hash of the thumbnail's bytes, its `v`.
    pub hash: String,
    pub thumbhash: Vec<u8>,
}

impl AssetState {
    /// `Ready`, from the columns of `contents`; `None` when they hold no result.
    pub(super) fn ready(
        thumb_key: Option<String>,
        thumbhash: Option<Vec<u8>>,
    ) -> Result<Option<Self>, sqlx::Error> {
        thumb_key
            .zip(thumbhash)
            .map(|(key, thumbhash)| {
                let hash = DerivedFile::parse(key)?.hash;
                Ok(Self::Ready(Thumb { hash, thumbhash }))
            })
            .transpose()
    }
}

/// A thumbnail or preview as stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DerivedFile {
    pub key: Key,
    /// The BLAKE3 hex of its bytes.
    pub hash: String,
    pub format: DerivedFormat,
}

impl DerivedFile {
    pub(super) fn parse(key: String) -> Result<Self, sqlx::Error> {
        let key = Key::parse(key).map_err(|error| sqlx::Error::Decode(error.into()))?;
        let name = key.derived_name().and_then(|(hash, extension)| {
            Some((hash.to_owned(), DerivedFormat::from_extension(extension)?))
        });
        let (hash, format) =
            name.ok_or_else(|| sqlx::Error::Decode(format!("not a derived file: {key:?}").into()))?;
        Ok(Self { key, hash, format })
    }
}

/// An asset's original, as its route serves it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OriginalFile {
    pub key: Key,
    /// The BLAKE3 hex of its content.
    pub hash: String,
    /// Detected at ingest.
    pub format: Format,
    /// The name it was uploaded with, as stored.
    pub file_name: String,
}

/// What the viewer needs of an asset beyond its timeline item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetDetail {
    pub file_name: String,
    /// Detected at ingest.
    pub format: Format,
    /// The local capture date-time as stored.
    pub captured_at: String,
    /// Unix milliseconds.
    pub uploaded_at: i64,
    /// The preview's hash, once there is one.
    pub preview_hash: Option<String>,
    pub favorite: bool,
    pub archived: bool,
    /// Unix milliseconds, while it is in the trash.
    pub trashed_at: Option<i64>,
}

/// The timeline months an asset is in, `YYYY-MM`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetMonths {
    pub capture_month: String,
    /// In UTC.
    pub upload_month: String,
    /// In UTC, while it is in the trash.
    pub trashed_month: Option<String>,
}

/// An asset and its owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OwnedAsset {
    pub id: Id,
    pub user_id: Id,
}

impl Repository {
    /// Stores an asset, its content and, unless the content has a result or a
    /// job already, its `codec` job, in one transaction that first checks the
    /// token and user again and that the user does not have the content.
    ///
    /// # Errors
    ///
    /// Any SQLite error.
    pub async fn insert_asset(&self, asset: NewAsset<'_>) -> Result<InsertedAsset, sqlx::Error> {
        let mut transaction = self.begin_write().await?;
        if !is_authorized(&mut *transaction, asset.token_id, asset.user_id, asset.now).await? {
            return Ok(InsertedAsset::Unauthorized);
        }
        if let Some(existing) = find(&mut *transaction, asset.user_id, asset.content_hash).await? {
            return Ok(InsertedAsset::Duplicate(existing));
        }
        let content_hash = asset.content_hash.as_slice();
        let format = asset.format.as_str();
        sqlx::query!(
            "INSERT INTO contents (hash, format) VALUES (?, ?) ON CONFLICT (hash) DO NOTHING",
            content_hash,
            format,
        )
        .execute(&mut *transaction)
        .await?;
        insert_row(&mut transaction, &asset).await?;
        let content = sqlx::query!(
            "SELECT thumb_key, thumbhash FROM contents WHERE hash = ?",
            content_hash,
        )
        .fetch_one(&mut *transaction)
        .await?;
        let ready = AssetState::ready(content.thumb_key, content.thumbhash)?;
        let state = if let Some(ready) = ready {
            ready
        } else {
            queue::enqueue(
                &mut transaction,
                queue::NewJob {
                    id: Id::generate(),
                    content_hash: asset.content_hash,
                    stage: Stage::Codec,
                    user_id: Some(asset.user_id),
                    priority: asset.priority,
                    now: asset.now,
                },
            )
            .await?;
            pending_state(&mut transaction, content_hash).await?
        };
        transaction.commit().await?;
        self.job_queued.notify_waiters();
        Ok(InsertedAsset::Inserted(state))
    }

    /// The user's asset with that content, if there is one not marked for
    /// purge, and whether it is in the trash.
    ///
    /// # Errors
    ///
    /// Any SQLite error.
    pub async fn find_asset_by_content(
        &self,
        user_id: Id,
        content_hash: &[u8; 32],
    ) -> Result<Option<ExistingAsset>, sqlx::Error> {
        find(&self.reader, user_id, content_hash).await
    }

    /// The user's assets with any of those contents, not marked for purge, by
    /// content: each hash a BLAKE3 in lowercase hex, as the existence check
    /// takes them.
    ///
    /// # Errors
    ///
    /// Any SQLite error.
    pub async fn assets_by_content(
        &self,
        user_id: Id,
        hashes_hex: &[&str],
    ) -> Result<HashMap<String, ExistingAsset>, sqlx::Error> {
        if hashes_hex.is_empty() {
            return Ok(HashMap::new());
        }
        let user_id = user_id.as_bytes().as_slice();
        let hashes =
            serde_json::to_string(hashes_hex).map_err(|error| sqlx::Error::Encode(error.into()))?;
        let rows = sqlx::query!(
            r#"SELECT lower(hex(content_hash)) AS "hash!: String", id AS "id: Vec<u8>",
                      trashed_at
               FROM assets
               WHERE user_id = ? AND content_hash IN (SELECT unhex(value) FROM json_each(?))
                 AND purging = 0"#,
            user_id,
            hashes,
        )
        .fetch_all(&self.reader)
        .await?;
        rows.into_iter()
            .map(|row| {
                let existing = ExistingAsset {
                    id: id_from(&row.id)?,
                    trashed: Trashed::since(row.trashed_at),
                };
                Ok((row.hash, existing))
            })
            .collect()
    }

    /// The original a job on that content reads, any of its copies not marked
    /// for purge; `None` when the content has none left.
    ///
    /// # Errors
    ///
    /// Any SQLite error.
    pub async fn job_source(
        &self,
        content_hash: &[u8; 32],
    ) -> Result<Option<JobSource>, sqlx::Error> {
        let content_hash = content_hash.as_slice();
        let row = sqlx::query!(
            "SELECT a.key, c.format FROM assets a JOIN contents c ON c.hash = a.content_hash
             WHERE a.content_hash = ? AND a.purging = 0 LIMIT 1",
            content_hash,
        )
        .fetch_optional(&self.reader)
        .await?;
        row.map(|row| {
            Ok(JobSource {
                key: Key::parse(row.key).map_err(|error| sqlx::Error::Decode(error.into()))?,
                format: format_from(&row.format)?,
            })
        })
        .transpose()
    }

    /// Whose asset it is; `None` when there is no such asset or it is marked
    /// for purge. For
    /// [`crate::access`], which decides who may see it.
    ///
    /// # Errors
    ///
    /// Any SQLite error.
    pub(crate) async fn asset_owner(&self, asset_id: Id) -> Result<Option<Id>, sqlx::Error> {
        let id = asset_id.as_bytes().as_slice();
        sqlx::query_scalar!(
            "SELECT user_id FROM assets WHERE id = ? AND purging = 0",
            id
        )
        .fetch_optional(&self.reader)
        .await?
        .map(|owner| id_from(&owner))
        .transpose()
    }

    /// The asset's detail; `None` when it was just marked for purge or purged.
    ///
    /// # Errors
    ///
    /// Any SQLite error.
    pub async fn asset_detail(
        &self,
        asset: ReadableAsset,
    ) -> Result<Option<AssetDetail>, sqlx::Error> {
        let id = asset.id();
        let id = id.as_bytes().as_slice();
        let row = sqlx::query!(
            r#"SELECT a.file_name, a.captured_at, a.uploaded_at, c.format, c.preview_key,
                      a.favorite AS "favorite: bool", a.archived AS "archived: bool",
                      a.trashed_at
               FROM assets a JOIN contents c ON c.hash = a.content_hash
               WHERE a.id = ? AND a.purging = 0"#,
            id,
        )
        .fetch_optional(&self.reader)
        .await?;
        row.map(|row| {
            let preview = row.preview_key.map(DerivedFile::parse).transpose()?;
            Ok(AssetDetail {
                file_name: row.file_name,
                format: format_from(&row.format)?,
                captured_at: row.captured_at,
                uploaded_at: row.uploaded_at,
                preview_hash: preview.map(|preview| preview.hash),
                favorite: row.favorite,
                archived: row.archived,
                trashed_at: row.trashed_at,
            })
        })
        .transpose()
    }

    /// The owners of those assets that exist and are not marked for purge. For
    /// [`crate::access`], as
    /// [`Self::asset_owner`].
    ///
    /// # Errors
    ///
    /// Any SQLite error.
    pub(crate) async fn asset_owners(
        &self,
        asset_ids: &BTreeSet<Id>,
    ) -> Result<Vec<OwnedAsset>, sqlx::Error> {
        let ids = json_ids(asset_ids.iter().copied())?;
        let rows = sqlx::query!(
            r#"SELECT a.id, a.user_id
               FROM json_each(?) ids JOIN assets a ON a.id = unhex(ids.value, '-')
               WHERE a.purging = 0"#,
            ids,
        )
        .fetch_all(&self.reader)
        .await?;
        rows.into_iter()
            .map(|row| {
                Ok(OwnedAsset {
                    id: id_from(&row.id)?,
                    user_id: id_from(&row.user_id)?,
                })
            })
            .collect()
    }

    /// The timeline months of each asset, without the ones marked for purge or
    /// just purged.
    ///
    /// # Errors
    ///
    /// Any SQLite error.
    pub async fn asset_months(
        &self,
        assets: &[ReadableAsset],
    ) -> Result<BTreeMap<Id, AssetMonths>, sqlx::Error> {
        let ids = json_ids(assets.iter().map(|asset| asset.id()))?;
        let rows = sqlx::query!(
            r#"SELECT a.id, substr(a.captured_at, 1, 7) AS "capture_month!: String",
                      strftime('%Y-%m', a.uploaded_at / 1000 - (a.uploaded_at % 1000 < 0), 'unixepoch')
                          AS "upload_month!: String",
                      strftime('%Y-%m', a.trashed_at / 1000 - (a.trashed_at % 1000 < 0), 'unixepoch')
                          AS "trashed_month?: String"
               FROM json_each(?) ids JOIN assets a ON a.id = unhex(ids.value, '-')
               WHERE a.purging = 0"#,
            ids,
        )
        .fetch_all(&self.reader)
        .await?;
        rows.into_iter()
            .map(|row| {
                let months = AssetMonths {
                    capture_month: row.capture_month,
                    upload_month: row.upload_month,
                    trashed_month: row.trashed_month,
                };
                Ok((id_from(&row.id)?, months))
            })
            .collect()
    }

    /// Every asset with that content, of any user, with its owner, except those
    /// marked for purge.
    ///
    /// # Errors
    ///
    /// Any SQLite error.
    pub async fn assets_of_content(
        &self,
        content_hash: &[u8; 32],
    ) -> Result<Vec<OwnedAsset>, sqlx::Error> {
        let content_hash = content_hash.as_slice();
        let rows = sqlx::query!(
            "SELECT id, user_id FROM assets WHERE content_hash = ? AND purging = 0",
            content_hash,
        )
        .fetch_all(&self.reader)
        .await?;
        rows.into_iter()
            .map(|row| {
                Ok(OwnedAsset {
                    id: id_from(&row.id)?,
                    user_id: id_from(&row.user_id)?,
                })
            })
            .collect()
    }

    /// The asset's current thumbnail or preview; `None` until there is one, or
    /// once it is marked for purge.
    ///
    /// # Errors
    ///
    /// Any SQLite error.
    pub async fn derived_file(
        &self,
        asset: ReadableAsset,
        kind: DerivedKind,
    ) -> Result<Option<DerivedFile>, sqlx::Error> {
        let id = asset.id();
        let id = id.as_bytes().as_slice();
        let row = sqlx::query!(
            "SELECT c.thumb_key, c.preview_key
             FROM assets a JOIN contents c ON c.hash = a.content_hash
             WHERE a.id = ? AND a.purging = 0",
            id,
        )
        .fetch_optional(&self.reader)
        .await?;
        row.and_then(|row| match kind {
            DerivedKind::Thumb => row.thumb_key,
            DerivedKind::Preview => row.preview_key,
        })
        .map(DerivedFile::parse)
        .transpose()
    }

    /// The asset's original; `None` once it is marked for purge or purged.
    ///
    /// # Errors
    ///
    /// Any SQLite error.
    pub async fn original_file(
        &self,
        asset: ReadableAsset,
    ) -> Result<Option<OriginalFile>, sqlx::Error> {
        let id = asset.id();
        let id = id.as_bytes().as_slice();
        let row = sqlx::query!(
            r#"SELECT a.key, lower(hex(a.content_hash)) AS "hash!: String", c.format, a.file_name
               FROM assets a JOIN contents c ON c.hash = a.content_hash
               WHERE a.id = ? AND a.purging = 0"#,
            id,
        )
        .fetch_optional(&self.reader)
        .await?;
        row.map(|row| {
            Ok(OriginalFile {
                key: Key::parse(row.key).map_err(|error| sqlx::Error::Decode(error.into()))?,
                hash: row.hash,
                format: format_from(&row.format)?,
                file_name: row.file_name,
            })
        })
        .transpose()
    }

    /// Whether the asset has a row.
    ///
    /// # Errors
    ///
    /// Any SQLite error.
    pub async fn asset_exists(&self, asset_id: Id) -> Result<bool, sqlx::Error> {
        let id = asset_id.as_bytes().as_slice();
        sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM assets WHERE id = ?) AS "exists!: bool""#,
            id,
        )
        .fetch_one(&self.reader)
        .await
    }
}

/// The ids as a JSON array, one bound parameter for any number of them.
pub(super) fn json_ids(ids: impl Iterator<Item = Id>) -> Result<String, sqlx::Error> {
    serde_json::to_string(&ids.collect::<Vec<_>>())
        .map_err(|error| sqlx::Error::Encode(error.into()))
}

/// Whether the token is still valid and its user still active.
pub(super) async fn is_authorized<'c>(
    executor: impl sqlx::SqliteExecutor<'c>,
    token_id: Id,
    user_id: Id,
    now: i64,
) -> Result<bool, sqlx::Error> {
    let token_id = token_id.as_bytes().as_slice();
    let user_id = user_id.as_bytes().as_slice();
    sqlx::query_scalar!(
        r#"SELECT EXISTS (
               SELECT 1 FROM tokens t JOIN users u ON u.id = t.user_id
               WHERE t.id = ? AND u.id = ? AND u.state = 'active'
                 AND (t.expires_at IS NULL OR t.expires_at > ?)
           ) AS "valid!: bool""#,
        token_id,
        user_id,
        now,
    )
    .fetch_one(executor)
    .await
}

async fn find<'c>(
    executor: impl sqlx::SqliteExecutor<'c>,
    user_id: Id,
    content_hash: &[u8; 32],
) -> Result<Option<ExistingAsset>, sqlx::Error> {
    let user_id = user_id.as_bytes().as_slice();
    let content_hash = content_hash.as_slice();
    sqlx::query!(
        r#"SELECT id AS "id: Vec<u8>", trashed_at FROM assets
           WHERE user_id = ? AND content_hash = ? AND purging = 0"#,
        user_id,
        content_hash,
    )
    .fetch_optional(executor)
    .await?
    .map(|row| {
        Ok(ExistingAsset {
            id: id_from(&row.id)?,
            trashed: Trashed::since(row.trashed_at),
        })
    })
    .transpose()
}

async fn insert_row(
    connection: &mut SqliteConnection,
    asset: &NewAsset<'_>,
) -> Result<(), sqlx::Error> {
    let id = asset.id.as_bytes().as_slice();
    let user_id = asset.user_id.as_bytes().as_slice();
    let content_hash = asset.content_hash.as_slice();
    let key = asset.key.as_str();
    let size = i64::try_from(asset.size).map_err(|error| sqlx::Error::Encode(error.into()))?;
    let uploaded_at = asset.id.unix_millis();
    let captured_at = format!("{:.3}", asset.capture_date.local);
    let offset = asset.capture_date.offset.map(jiff::tz::Offset::seconds);
    let duration = asset
        .duration_ms
        .map(i64::try_from)
        .transpose()
        .map_err(|error| sqlx::Error::Encode(error.into()))?;
    sqlx::query!(
        "INSERT INTO assets (id, user_id, content_hash, key, file_name, search_text, size, width,
                             height, duration, uploaded_at, captured_at, capture_offset,
                             captured_at_file, capture_offset_file)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?12, ?13)",
        id,
        user_id,
        content_hash,
        key,
        asset.file_name,
        asset.search_text,
        size,
        asset.dimensions.width,
        asset.dimensions.height,
        duration,
        uploaded_at,
        captured_at,
        offset,
    )
    .execute(connection)
    .await?;
    Ok(())
}

/// The state of a content with no result, from its job row.
async fn pending_state(
    connection: &mut SqliteConnection,
    content_hash: &[u8],
) -> Result<AssetState, sqlx::Error> {
    let stage = Stage::Codec.as_str();
    let job_failed = sqlx::query_scalar!(
        r#"SELECT EXISTS (
               SELECT 1 FROM jobs WHERE content_hash = ? AND stage = ? AND state = 'failed'
           ) AS "failed!: bool""#,
        content_hash,
        stage,
    )
    .fetch_one(connection)
    .await?;
    Ok(if job_failed {
        AssetState::Failed
    } else {
        AssetState::Processing
    })
}

/// The format named in `contents.format`.
pub(super) fn format_from(stored: &str) -> Result<Format, sqlx::Error> {
    Format::from_name(stored)
        .ok_or_else(|| sqlx::Error::Decode(format!("unknown format {stored:?}").into()))
}
