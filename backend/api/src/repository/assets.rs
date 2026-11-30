//! The `contents` and `assets` tables (design/data-model.md).

use sqlx::SqliteConnection;

use common::{
    id::Id,
    metadata::{CaptureDate, Dimensions, Format},
    storage::Key,
};

use super::{Repository, id_from, queue};
use crate::jobs::{Priority, Stage};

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
    pub capture_date: CaptureDate,
    /// Priority of the `codec` job, if one is needed.
    pub priority: Priority,
    /// Unix milliseconds.
    pub now: i64,
}

/// What became of a [`NewAsset`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InsertedAsset {
    Inserted(AssetState),
    /// The token was revoked or expired, or its user is no longer active.
    Unauthorized,
    /// The user already has that content, in this asset.
    Duplicate(Id),
}

/// Where a job reads its content from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobSource {
    pub key: Key,
    /// Detected at ingest.
    pub format: Format,
}

/// What an asset's derived images look like from outside (design/pipeline.md).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssetState {
    /// No result yet and its job is pending.
    Processing,
    /// A result is stored, even while a regeneration is pending or failed.
    Ready,
    /// No result, and its job has no attempts left.
    Failed,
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
        if !is_authorized(&mut transaction, asset.token_id, asset.user_id, asset.now).await? {
            return Ok(InsertedAsset::Unauthorized);
        }
        if let Some(existing) = find(&mut *transaction, asset.user_id, asset.content_hash).await? {
            return Ok(InsertedAsset::Duplicate(existing));
        }
        let content_hash = asset.content_hash.as_slice();
        let format = stored_format(asset.format);
        sqlx::query!(
            "INSERT INTO contents (hash, format) VALUES (?, ?) ON CONFLICT (hash) DO NOTHING",
            content_hash,
            format,
        )
        .execute(&mut *transaction)
        .await?;
        insert_row(&mut transaction, &asset).await?;
        let has_result = sqlx::query_scalar!(
            r#"SELECT thumb_key IS NOT NULL AS "has_result!: bool" FROM contents WHERE hash = ?"#,
            content_hash,
        )
        .fetch_one(&mut *transaction)
        .await?;
        let state = if has_result {
            AssetState::Ready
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

    /// The user's asset with that content, if there is one.
    ///
    /// # Errors
    ///
    /// Any SQLite error.
    pub async fn find_asset_by_content(
        &self,
        user_id: Id,
        content_hash: &[u8; 32],
    ) -> Result<Option<Id>, sqlx::Error> {
        find(&self.reader, user_id, content_hash).await
    }

    /// The original a job on that content reads, any of its copies; `None`
    /// when the content has none left.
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
             WHERE a.content_hash = ? LIMIT 1",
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

/// Whether the token is still valid and its user still active.
async fn is_authorized(
    connection: &mut SqliteConnection,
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
    .fetch_one(connection)
    .await
}

async fn find<'c>(
    executor: impl sqlx::SqliteExecutor<'c>,
    user_id: Id,
    content_hash: &[u8; 32],
) -> Result<Option<Id>, sqlx::Error> {
    let user_id = user_id.as_bytes().as_slice();
    let content_hash = content_hash.as_slice();
    sqlx::query_scalar!(
        r#"SELECT id AS "id: Vec<u8>" FROM assets WHERE user_id = ? AND content_hash = ?"#,
        user_id,
        content_hash,
    )
    .fetch_optional(executor)
    .await?
    .map(|id| id_from(&id))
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
    sqlx::query!(
        "INSERT INTO assets (id, user_id, content_hash, key, file_name, search_text, size, width,
                             height, uploaded_at, captured_at, capture_offset, captured_at_file,
                             capture_offset_file)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?11, ?12)",
        id,
        user_id,
        content_hash,
        key,
        asset.file_name,
        asset.search_text,
        size,
        asset.dimensions.width,
        asset.dimensions.height,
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
    let failed = sqlx::query_scalar!(
        r#"SELECT EXISTS (
               SELECT 1 FROM jobs WHERE content_hash = ? AND stage = ? AND state = 'failed'
           ) AS "failed!: bool""#,
        content_hash,
        stage,
    )
    .fetch_one(connection)
    .await?;
    Ok(if failed {
        AssetState::Failed
    } else {
        AssetState::Processing
    })
}

/// The name stored in `contents.format`.
const fn stored_format(format: Format) -> &'static str {
    match format {
        Format::Jpeg => "jpeg",
        Format::Png => "png",
        Format::Webp => "webp",
    }
}

fn format_from(stored: &str) -> Result<Format, sqlx::Error> {
    match stored {
        "jpeg" => Ok(Format::Jpeg),
        "png" => Ok(Format::Png),
        "webp" => Ok(Format::Webp),
        other => Err(sqlx::Error::Decode(
            format!("unknown format {other:?}").into(),
        )),
    }
}
