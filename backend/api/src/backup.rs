//! The backup of a user being deleted (design/deletion.md#deleting-a-user):
//! `exports/<user id>-<date>/`, with hard links to their originals and a
//! `user.json` that says what they were. `user.json` appears last, so its
//! presence marks a complete backup.

use std::{fmt::Write as _, io};

use bytes::Bytes;
use common::{
    id::Id,
    storage::{InvalidKey, Key, StoreError},
};
use futures_util::stream;
use jiff::Timestamp;
use serde::Serialize;
use tokio::sync::mpsc;

use crate::{
    app::AppState,
    repository::{BackupAsset, CapturedAt, DeletedUser},
};

/// Assets linked and recorded at a time.
const PAGE: u32 = 1000;

/// Why a backup is not complete.
#[derive(Debug, thiserror::Error)]
pub enum BackupError {
    /// It goes on when `api` starts again.
    #[error("the instance is stopping")]
    Stopping,
    #[error(transparent)]
    Sqlx(#[from] sqlx::Error),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Key(#[from] InvalidKey),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Time(#[from] jiff::Error),
    /// Writing `user.json` ended first; its own error says why.
    #[error("user.json could not be written")]
    Closed,
}

/// The folder of the backup of a user whose deletion is asked for at `now`
/// (Unix milliseconds), dated in UTC.
///
/// # Errors
///
/// A time outside those jiff holds.
pub fn folder(user_id: Id, now: i64) -> Result<Key, BackupError> {
    let date = Timestamp::from_millisecond(now)?.strftime("%Y-%m-%d");
    Ok(Key::parse(format!("exports/{user_id}-{date}"))?)
}

/// Writes the backup of `user` to `folder`, from their assets and albums as
/// they are. One cut short is written again: the links already there count as
/// done. A complete one stays as it is.
///
/// # Errors
///
/// [`BackupError`]; the backup is not complete then.
pub async fn write(state: &AppState, user: &DeletedUser, folder: &Key) -> Result<(), BackupError> {
    let store = state.store();
    let (chunks, mut written) = mpsc::channel(1);
    let body = stream::poll_fn(move |context| written.poll_recv(context));
    let linking = async move {
        let linked = link_and_record(state, user, folder, &chunks).await;
        if linked.is_err() {
            // Cuts the body, so that its staging file is deleted.
            let _ = chunks.send(Err(io::Error::other("cut short"))).await;
        }
        linked
    };
    let staging = match tokio::join!(store.write_staging(Id::generate(), body), linking) {
        (Ok(staging), Ok(())) => staging,
        (Err(error), Ok(()) | Err(BackupError::Closed)) => return Err(error.into()),
        (_, Err(error)) => return Err(error),
    };
    let path = store.local_file(folder);
    match store
        .commit(&staging, &Key::parse(format!("{folder}/user.json"))?)
        .await
    {
        Ok(()) => {
            tracing::info!(user_id = %user.id, path = %path.display(), "backup of a deleted user written");
            Ok(())
        }
        // Written before a restart, and complete.
        Err(StoreError::KeyExists(_)) => Ok(store.delete(&staging).await?),
        Err(error) => Err(error.into()),
    }
}

/// Links every original into the backup while it sends `user.json`, version 1,
/// piece by piece.
async fn link_and_record(
    state: &AppState,
    user: &DeletedUser,
    folder: &Key,
    chunks: &mpsc::Sender<io::Result<Bytes>>,
) -> Result<(), BackupError> {
    let send = async |text: String| {
        let sent = chunks.send(Ok(Bytes::from(text))).await;
        sent.map_err(|_| BackupError::Closed)
    };
    let repository = state.repository();
    let name = serde_json::to_string(&user.name)?;
    send(format!(
        "{{\n\"format\": \"kura.user\", \"version\": 1,\n\"user\": {{ \"name\": {name} }},\n\"assets\": ["
    ))
    .await?;

    let mut after = None;
    let mut items = Items::default();
    loop {
        if !state.is_ready() {
            return Err(BackupError::Stopping);
        }
        let assets = repository
            .backup_assets(user.id, after.as_ref(), PAGE)
            .await?;
        let Some(last) = assets.last() else {
            break;
        };
        after = Some(last.key.clone());
        let mut links = Vec::with_capacity(assets.len());
        let mut text = String::new();
        for asset in &assets {
            let path = path_in_backup(user.id, &asset.key);
            links.push((asset.key.clone(), Key::parse(format!("{folder}/{path}"))?));
            items.push(&mut text, &AssetRecord::new(asset, path)?)?;
        }
        for missing in state.store().export(links).await? {
            tracing::warn!(
                user_id = %user.id,
                key = missing.as_str(),
                "an original is missing: the backup has only its entry in user.json"
            );
        }
        send(text).await?;
    }

    send("\n],\n\"albums\": [".to_owned()).await?;
    let mut items = Items::default();
    for album in repository.backup_albums(user.id).await? {
        let keys = repository.backup_album_keys(album.id).await?;
        let record = AlbumRecord {
            name: &album.name,
            assets: keys
                .iter()
                .map(|key| path_in_backup(user.id, key))
                .collect(),
        };
        let mut text = String::new();
        items.push(&mut text, &record)?;
        send(text).await?;
    }
    send("\n]\n}\n".to_owned()).await
}

/// The items of a JSON array, one per line.
#[derive(Debug, Default)]
struct Items {
    started: bool,
}

impl Items {
    fn push(&mut self, text: &mut String, item: &impl Serialize) -> Result<(), serde_json::Error> {
        text.push_str(if self.started { ",\n" } else { "\n" });
        self.started = true;
        text.push_str(&serde_json::to_string(item)?);
        Ok(())
    }
}

/// An original's library key without its user: `library/<YYYY>/…`.
fn path_in_backup(user_id: Id, key: &Key) -> String {
    let key = key.as_str();
    let rest = key.strip_prefix(&format!("library/{user_id}/"));
    // Every key of the user has it; another one still gets a path of its own.
    rest.map_or_else(|| key.to_owned(), |rest| format!("library/{rest}"))
}

#[derive(Debug, Serialize)]
struct AssetRecord<'a> {
    path: String,
    file_name: &'a str,
    /// BLAKE3, hex.
    content_hash: String,
    captured_at: String,
    captured_at_file: String,
    favorite: bool,
    archived: bool,
    /// RFC 3339 in UTC.
    trashed_at: Option<String>,
}

impl<'a> AssetRecord<'a> {
    fn new(asset: &'a BackupAsset, path: String) -> Result<Self, BackupError> {
        let trashed_at = asset
            .trashed_at
            .map(|at| Timestamp::from_millisecond(at).map(|time| format!("{time:.3}")))
            .transpose()?;
        Ok(Self {
            path,
            file_name: &asset.file_name,
            content_hash: hex(&asset.content_hash),
            captured_at: capture_date(&asset.captured_at),
            captured_at_file: capture_date(&asset.captured_at_file),
            favorite: asset.favorite,
            archived: asset.archived,
            trashed_at,
        })
    }
}

#[derive(Debug, Serialize)]
struct AlbumRecord<'a> {
    name: &'a str,
    /// By their `path`.
    assets: Vec<String>,
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut text, byte| {
        let _ = write!(text, "{byte:02x}");
        text
    })
}

/// A local date-time with its offset when known, `2024-06-15T14:30:00.000+02:00`.
/// Offsets from before time zones also have seconds.
fn capture_date(CapturedAt { local, offset }: &CapturedAt) -> String {
    let Some(offset) = offset else {
        return local.clone();
    };
    let sign = if *offset < 0 { '-' } else { '+' };
    let seconds = offset.unsigned_abs();
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    let mut text = format!("{local}{sign}{hours:02}:{minutes:02}");
    if seconds > 0 {
        let _ = write!(text, ":{seconds:02}");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_capture_date_carries_its_offset_when_known() {
        for (offset, expected) in [
            (None, "2024-06-15T14:30:00.000"),
            (Some(7200), "2024-06-15T14:30:00.000+02:00"),
            (Some(0), "2024-06-15T14:30:00.000+00:00"),
            (Some(-12_600), "2024-06-15T14:30:00.000-03:30"),
            (Some(-884), "2024-06-15T14:30:00.000-00:14:44"),
        ] {
            let date = CapturedAt {
                local: "2024-06-15T14:30:00.000".to_owned(),
                offset,
            };
            assert_eq!(capture_date(&date), expected);
        }
    }

    #[test]
    fn the_folder_is_dated_in_utc() {
        let user = Id::from_bytes([7; 16]);
        // 2024-06-15T23:59:59.999Z, then a millisecond later.
        for (now, date) in [
            (1_718_495_999_999, "2024-06-15"),
            (1_718_496_000_000, "2024-06-16"),
        ] {
            let folder = folder(user, now).expect("a folder");
            assert_eq!(folder.as_str(), format!("exports/{user}-{date}"));
        }
    }
}
