//! Getting a file into a library (design/ingest.md), in two steps: receiving
//! its bytes into `staging/` while hashing them, and a finalize step that
//! checks, places and records the file.

mod progress;

use std::{fs, future::Future, task::Poll};

use axum::body::Body;
use futures_util::{StreamExt, stream};
use http::StatusCode;
use jiff::Timestamp;
use tokio::time::Instant;

use common::{
    api::ContentHash,
    bench::{Bench, Stage, short_hash},
    id::Id,
    metadata::{self, CaptureDate, Dimensions, Format, Metadata, ReadError},
    storage::{Key, PortableName, Store, StoreError},
};

use crate::{
    accounts::auth::now_ms,
    app::AppState,
    error::ApiError,
    events::Change,
    jobs::Priority,
    repository::{AssetState, ExistingAsset, InsertedAsset, NewAsset, Trashed},
    search_text,
    uploads::{self, Refusal, Reservation},
};

use self::progress::Progress;

/// An upload whose bytes are in `staging/`.
#[derive(Debug)]
pub struct Received {
    staging: Key,
    hash: [u8; 32],
    length: u64,
}

/// What finalize needs to know about an upload besides its bytes.
#[derive(Debug, Clone)]
pub struct Upload {
    /// The name to store, already clean ([`common::storage::stored_file_name`]).
    pub file_name: String,
    /// The client's file time, Unix milliseconds.
    pub mtime_ms: i64,
    /// The client's IANA time zone.
    pub tz: Option<String>,
    /// The BLAKE3 the client computed, which the bytes received must have.
    pub declared_hash: Option<ContentHash>,
    pub user_id: Id,
    pub token_id: Id,
    pub priority: Priority,
}

/// An asset just stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stored {
    pub id: Id,
    pub capture_date: CaptureDate,
    /// As displayed.
    pub dimensions: Dimensions,
    pub format: Format,
    /// A video's, in whole milliseconds; `None` for a photo and when unknown.
    pub duration_ms: Option<u64>,
    pub state: AssetState,
}

/// Why finalize refused an upload.
#[derive(Debug)]
pub enum Refused {
    /// The token or its user stopped being valid while the file uploaded.
    Unauthorized,
    Error(ApiError),
}

impl From<ApiError> for Refused {
    fn from(error: ApiError) -> Self {
        Self::Error(error)
    }
}

/// The body ended the upload: it failed, is not as long as declared, or stalled.
#[derive(Debug, thiserror::Error)]
#[error("the upload's body was cut")]
struct BodyCut;

/// How a body ended the upload.
#[derive(Debug, Clone, Copy)]
enum Ended {
    /// It failed, or is not as long as declared.
    Cut,
    /// It brought less than the minimum progress.
    Stalled,
}

/// The gates an upload passes before its body is read, after its token and
/// `Content-Length` (design/ingest.md): `max_upload_size`, the user's uploads
/// in progress, then the free-space reserve. The place it reserves among the
/// uploads in progress lasts as long as the [`Reservation`]: keep it until the
/// insert commits or the upload fails.
///
/// # Errors
///
/// `413 asset.too_large`, `429 asset.too_many_uploads`, `507
/// server.storage_full`, or `500 server.internal` when the free space cannot
/// be measured.
pub async fn admit(state: &AppState, user_id: Id, declared: u64) -> Result<Reservation, ApiError> {
    let limits = *state.upload_limits();
    if declared > limits.max_upload_size {
        return Err(ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "asset.too_large",
            "The file is larger than the server accepts",
        ));
    }
    let request = uploads::Request {
        user_id,
        declared,
        uploads_per_user: state.limits().uploads_per_user,
        declared_per_user: limits.max_upload_size.saturating_mul(2),
        min_free_space: limits.min_free_space,
    };
    // `statvfs` runs under the registry's lock: off the async workers.
    let reserve = {
        let state = state.clone();
        tokio::task::spawn_blocking(move || {
            state
                .uploads()
                .reserve(request, || state.store().free_space())
        })
    };
    reserve
        .await
        .map_err(ApiError::internal)?
        .map_err(|refusal| match refusal {
            Refusal::TooManyUploads => ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "asset.too_many_uploads",
                "Too many uploads in progress",
            ),
            Refusal::Disk(error) => ApiError::internal(error),
            Refusal::StorageFull {
                free_space,
                in_progress,
            } => {
                tracing::warn!(
                    free_space,
                    in_progress,
                    declared,
                    min_free_space = limits.min_free_space,
                    "an upload was refused: it would go below the free-space reserve"
                );
                storage_full()
            }
        })
}

/// The free-space reserve for a user write that adds rows other than an
/// upload, such as creating an album: the data disk's actual free space
/// against `min_free_space`, without subtracting the uploads in progress
/// (design/ingest.md#upload-gates).
///
/// # Errors
///
/// `507 server.storage_full` below the reserve, or `500 server.internal` when
/// the free space cannot be measured.
pub async fn above_reserve(state: &AppState) -> Result<(), ApiError> {
    let measure = {
        let state = state.clone();
        tokio::task::spawn_blocking(move || state.store().free_space())
    };
    let free_space = measure
        .await
        .map_err(ApiError::internal)?
        .map_err(ApiError::internal)?;
    let min_free_space = state.upload_limits().min_free_space;
    if free_space < min_free_space {
        tracing::warn!(
            free_space,
            min_free_space,
            "a write was refused: the data disk is below the free-space reserve"
        );
        return Err(storage_full());
    }
    Ok(())
}

fn storage_full() -> ApiError {
    ApiError::new(
        StatusCode::INSUFFICIENT_STORAGE,
        "server.storage_full",
        "The server is out of storage",
    )
}

/// Streams `body` into `staging/` while computing its BLAKE3. If the body
/// fails, is not `declared_length` long or stalls (less than 256 KiB in any
/// 60 s window), or this future is dropped (the client went away), nothing is
/// left in `staging/`.
///
/// # Errors
///
/// `400 request.invalid` for a cut body, `408 asset.upload_stalled` for a
/// stalled one, `500 server.internal` when the disk fails.
pub async fn receive(
    store: &Store,
    body: Body,
    declared_length: u64,
) -> Result<Received, ApiError> {
    let mut hasher = blake3::Hasher::new();
    let mut length: u64 = 0;
    let mut ended = None;
    let mut progress = Progress::new(Instant::now());
    let mut stall = std::pin::pin!(tokio::time::sleep_until(progress.deadline()));
    let mut body = body.into_data_stream();
    let chunks = stream::poll_fn(|context| {
        // Bytes already waiting are counted before the deadline is looked at,
        // so a chunk that brings the window back to 256 KiB keeps the body.
        let chunk = match body.poll_next_unpin(context) {
            Poll::Pending => {
                if stall.as_mut().poll(context).is_ready() {
                    ended = Some(Ended::Stalled);
                    return Poll::Ready(Some(Err(BodyCut)));
                }
                return Poll::Pending;
            }
            Poll::Ready(None) if length == declared_length => return Poll::Ready(None),
            Poll::Ready(Some(Ok(chunk))) => chunk,
            Poll::Ready(None | Some(Err(_))) => {
                ended = Some(Ended::Cut);
                return Poll::Ready(Some(Err(BodyCut)));
            }
        };
        let chunk_length = u64::try_from(chunk.len()).unwrap_or(u64::MAX);
        length = length.saturating_add(chunk_length);
        if length > declared_length {
            ended = Some(Ended::Cut);
            return Poll::Ready(Some(Err(BodyCut)));
        }
        let now = Instant::now();
        progress.record(now, chunk_length);
        let deadline = progress.deadline();
        // A body that is never pending must still keep its pace.
        if now >= deadline {
            ended = Some(Ended::Stalled);
            return Poll::Ready(Some(Err(BodyCut)));
        }
        if deadline != stall.deadline() {
            stall.as_mut().reset(deadline);
        }
        hasher.update(&chunk);
        Poll::Ready(Some(Ok(chunk)))
    });
    match (store.write_staging(Id::generate(), chunks).await, ended) {
        (Ok(staging), _) => Ok(Received {
            staging,
            hash: *hasher.finalize().as_bytes(),
            length,
        }),
        (Err(_), Some(Ended::Cut)) => Err(wrong_length()),
        (Err(_), Some(Ended::Stalled)) => Err(ApiError::new(
            StatusCode::REQUEST_TIMEOUT,
            "asset.upload_stalled",
            "The upload stopped making progress",
        )),
        (Err(error), None) => Err(ApiError::internal(error)),
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum UploadStage {
    Receive,
    Metadata,
    Commit,
    DbInsert,
}

impl Stage for UploadStage {
    type Slots = [u64; 4];

    fn index(self) -> usize {
        match self {
            Self::Receive => 0,
            Self::Metadata => 1,
            Self::Commit => 2,
            Self::DbInsert => 3,
        }
    }
}

pub(crate) type UploadBench = Bench<UploadStage>;

/// Everything after the bytes: checks the file, commits it to `library/` and
/// records it. A refused upload leaves nothing behind. Run it in its own task:
/// dropped halfway, it could leave a file in `library/` with no row. Stage
/// timings go into `bench`.
///
/// # Errors
///
/// [`Refused`], with `400 asset.hash_mismatch`, `409 asset.duplicate` or
/// `asset.duplicate_in_trash`, `413 asset.too_many_pixels`, `415
/// asset.unsupported_format` or `500 server.internal`.
///
/// # Panics
///
/// Never in practice: a UUIDv7 carries a valid time.
pub(crate) async fn finalize(
    state: &AppState,
    received: Received,
    upload: Upload,
    mut bench: UploadBench,
) -> Result<Stored, Refused> {
    let _finalizing = state.finalizing().await;
    let metadata = match check(state, &received, &upload, &mut bench).await {
        Ok(metadata) => metadata,
        Err(error) => {
            discard(state.store(), &received.staging).await;
            return Err(error.into());
        }
    };
    let id = Id::generate();
    let uploaded_at = Timestamp::from_millisecond(id.unix_millis())
        .expect("the milliseconds of a UUIDv7 made from the clock are a valid time");
    let capture_date = metadata::resolve_capture_date(
        metadata.file_dates(),
        upload.mtime_ms,
        upload.tz.as_deref(),
        uploaded_at,
    );
    let name = PortableName::new(&upload.file_name, id);
    let user_id = upload.user_id;
    let date = capture_date.local.date();
    let key = bench
        .measure_async(
            UploadStage::Commit,
            state
                .store()
                .commit_unique(&received.staging, move |suffix| {
                    name.library_key(user_id, date, suffix)
                }),
        )
        .await
        .map_err(ApiError::internal)?;

    let dimensions = metadata.display_dimensions();
    let format = metadata.format();
    let duration_ms = metadata.duration_ms();
    let inserted = bench
        .measure_async(
            UploadStage::DbInsert,
            state.repository().insert_asset(NewAsset {
                id,
                user_id: upload.user_id,
                token_id: upload.token_id,
                content_hash: &received.hash,
                format,
                key: &key,
                file_name: &upload.file_name,
                search_text: &search_text::normalize(&upload.file_name),
                size: received.length,
                dimensions,
                duration_ms,
                capture_date,
                priority: upload.priority,
                now: now_ms(),
            }),
        )
        .await;
    match inserted {
        Ok(InsertedAsset::Inserted(asset_state)) => {
            state.events().publish(upload.user_id, &Change::Created(id));
            bench.emit_with(|slots, total_us| {
                tracing::info!(
                    target: "bench",
                    asset_id = %id,
                    content_hash = %short_hash(&received.hash),
                    format = format.as_str(),
                    bytes = received.length,
                    receive_us = slots[UploadStage::Receive.index()],
                    metadata_us = slots[UploadStage::Metadata.index()],
                    commit_us = slots[UploadStage::Commit.index()],
                    db_insert_us = slots[UploadStage::DbInsert.index()],
                    total_us,
                    "bench.upload"
                );
            });
            Ok(Stored {
                id,
                capture_date,
                dimensions,
                format,
                duration_ms,
                state: asset_state,
            })
        }
        Ok(InsertedAsset::Unauthorized) => {
            discard(state.store(), &key).await;
            Err(Refused::Unauthorized)
        }
        Ok(InsertedAsset::Duplicate(existing)) => {
            discard(state.store(), &key).await;
            Err(duplicate(existing).into())
        }
        Err(error) => {
            discard_unrecorded(state, id, &key).await;
            Err(ApiError::internal(error).into())
        }
    }
}

/// Deletes what uploads cut by a crash left in `staging/`. Only safe at start,
/// before any upload: there is exactly one `api`.
///
/// # Errors
///
/// Any I/O error.
pub async fn empty_staging(store: &Store) -> Result<(), StoreError> {
    let mut leftovers = store.list("staging");
    while let Some(key) = leftovers.next().await {
        store.delete(&key?).await?;
    }
    Ok(())
}

/// The checks before the file takes its place: the client's hash, its format,
/// the pixel cap on its decoder dimensions, and that the user does not have it.
async fn check(
    state: &AppState,
    received: &Received,
    upload: &Upload,
    bench: &mut UploadBench,
) -> Result<Metadata, ApiError> {
    let received_hash = ContentHash::from(blake3::Hash::from_bytes(received.hash));
    if upload
        .declared_hash
        .as_ref()
        .is_some_and(|declared| *declared != received_hash)
    {
        return Err(ApiError::bad_request(
            "asset.hash_mismatch",
            "The file received is not the one the client hashed",
        ));
    }
    let path = state.store().local_file(&received.staging);
    // Blocking and over an untrusted file: off the async workers.
    let read = bench
        .measure_async(
            UploadStage::Metadata,
            tokio::task::spawn_blocking(move || metadata::read(fs::File::open(path)?)),
        )
        .await
        .map_err(ApiError::internal)?;
    let metadata = match read {
        Ok(metadata) => metadata,
        Err(ReadError::Io(error)) => return Err(ApiError::internal(error)),
        Err(ReadError::Unsupported | ReadError::Malformed(_)) => {
            return Err(ApiError::new(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "asset.unsupported_format",
                "The file is not a supported format",
            ));
        }
    };
    // Before anything is queued: a few-MB PNG can declare 30,000 × 30,000.
    if metadata.decoded_dimensions().pixels() > state.upload_limits().max_image_pixels {
        return Err(ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "asset.too_many_pixels",
            "The file has more pixels than the server accepts",
        ));
    }
    let existing = state
        .repository()
        .find_asset_by_content(upload.user_id, &received.hash)
        .await
        .map_err(ApiError::internal)?;
    match existing {
        Some(existing) => Err(duplicate(existing)),
        None => Ok(metadata),
    }
}

/// `409`, with the asset the user already has: `asset.duplicate_in_trash`
/// when it is in the trash, so the web can offer to restore it.
fn duplicate(existing: ExistingAsset) -> ApiError {
    match existing.trashed {
        Trashed::Yes => ApiError::duplicate_in_trash(existing.id),
        Trashed::No => ApiError::duplicate(existing.id),
    }
}

/// Deletes the committed file of an insert that failed, unless its row is
/// there after all or that cannot be told: an orphan file is better than a
/// row whose original is gone.
async fn discard_unrecorded(state: &AppState, id: Id, key: &Key) {
    match state.repository().asset_exists(id).await {
        Ok(false) => discard(state.store(), key).await,
        Ok(true) => {}
        Err(error) => {
            tracing::error!(%key, %error, "an upload failed and its file may have no row");
        }
    }
}

async fn discard(store: &Store, key: &Key) {
    if let Err(error) = store.delete(key).await {
        tracing::error!(%key, %error, "could not delete the file of a refused upload");
    }
}

fn wrong_length() -> ApiError {
    ApiError::invalid("The body does not have its declared length", None)
}
