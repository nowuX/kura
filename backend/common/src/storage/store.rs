use std::{
    io,
    path::{Path, PathBuf},
};

use bytes::Bytes;
use futures_util::{
    Stream, StreamExt,
    stream::{self, BoxStream},
};
use http::{Request, Response};
use tokio::{fs, io::AsyncWriteExt, sync::Mutex};
use tower_http::services::{ServeFile, fs::ServeFileSystemResponseBody};

use super::{DerivedKind, InvalidKey, Key};
use crate::id::Id;

/// The body of a [`Store::serve`] response.
pub type ServeBody = ServeFileSystemResponseBody;

/// Extensions of the encoders derived files come from.
const DERIVED_EXTENSIONS: [&str; 2] = ["webp", "avif"];

/// The local disk under one root, over plain `tokio::fs`. Every write to
/// `library/` and `derived/` is write-once: nothing is ever overwritten,
/// appended or partly written there. `staging/` lives under the same root, so a
/// commit is a hard link on one filesystem.
#[derive(Debug)]
pub struct Store {
    root: PathBuf,
    /// Serializes the case-insensitive name check with the link it guards.
    commit_lock: Mutex<()>,
}

/// Why a storage operation failed.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// The key, or a name equal to it ignoring case, is taken; try another name.
    #[error("{0} already exists")]
    KeyExists(Key),
    /// A derived file whose extension belongs to no known encoder.
    #[error("unknown derived file extension {0:?}")]
    UnknownExtension(String),
    /// A listing prefix outside the layout.
    #[error(transparent)]
    InvalidPrefix(#[from] InvalidKey),
    #[error(transparent)]
    Io(#[from] io::Error),
}

impl Store {
    /// A store over the data folder `root` (`data_dir` in `kura.toml`).
    #[must_use]
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            commit_lock: Mutex::new(()),
        }
    }

    /// Streams an upload into a new `staging/<id>`, then fsyncs it. If the body
    /// fails, or this future is dropped (the client went away), the staging
    /// file is deleted.
    ///
    /// # Errors
    ///
    /// The body's own error, or any I/O error, as [`StoreError::Io`].
    pub async fn write_staging<S, E>(&self, id: Id, body: S) -> Result<Key, StoreError>
    where
        S: Stream<Item = Result<Bytes, E>>,
        E: Into<Box<dyn std::error::Error + Send + Sync>>,
    {
        let key = Key::staging(id);
        let path = self.path(&key);
        fs::create_dir_all(path.parent().unwrap_or(&self.root)).await?;
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .await?;
        let guard = RemoveOnDrop::new(path);
        let mut body = std::pin::pin!(body);
        while let Some(chunk) = body.next().await {
            let chunk = chunk.map_err(io::Error::other)?;
            file.write_all(&chunk).await?;
        }
        file.sync_all().await?;
        guard.keep();
        Ok(key)
    }

    /// Moves a staging file to its final `library/` key by hard link, failing
    /// with [`StoreError::KeyExists`] when the key, or a name in that folder
    /// equal to it ignoring case, is taken; the staging file then stays, so the
    /// caller can retry with the next name. The key's folder, and the parent of
    /// every folder created for it, are fsynced before it returns, so a power
    /// cut can never keep the database row and lose the file's name. On any
    /// other error the staging file is deleted.
    ///
    /// # Errors
    ///
    /// [`StoreError::KeyExists`], or any I/O error.
    ///
    /// # Panics
    ///
    /// If `staging` is not a `staging/` key or `key` not a `library/` one: a
    /// swapped call would delete an original.
    pub async fn commit(&self, staging: &Key, key: &Key) -> Result<(), StoreError> {
        // A swapped argument would delete an original: never let it through.
        assert_eq!(
            staging.root(),
            "staging",
            "commit takes a staging key, got {staging}"
        );
        assert_eq!(
            key.root(),
            "library",
            "commit writes library keys, got {key}"
        );
        let staging_path = self.path(staging);
        let result = self.link_new(&staging_path, key).await;
        match &result {
            Err(StoreError::KeyExists(_)) => {}
            Ok(()) | Err(_) => remove_if_present(&staging_path).await,
        }
        result
    }

    async fn link_new(&self, staging_path: &Path, key: &Key) -> Result<(), StoreError> {
        let target = self.path(key);
        let folder = target.parent().unwrap_or(&self.root).to_owned();
        {
            let _lock = self.commit_lock.lock().await;
            // Folders are created and made durable under the lock, so a commit
            // into a folder another commit just created waits for its fsync.
            let created = self.create_folders(&folder).await?;
            sync_parents(&created).await?;
            let name = target
                .file_name()
                .map_or_else(String::new, |name| name.to_string_lossy().to_lowercase());
            if name_taken_ignoring_case(&folder, &name).await? {
                return Err(StoreError::KeyExists(key.clone()));
            }
            match fs::hard_link(staging_path, &target).await {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    return Err(StoreError::KeyExists(key.clone()));
                }
                Err(error) => return Err(error.into()),
            }
        }
        if let Err(error) = sync_folder(&folder).await {
            // Never leave a library file whose name may not survive a power cut.
            remove_if_present(&target).await;
            return Err(error.into());
        }
        Ok(())
    }

    /// Writes a derived file under the BLAKE3 hex of its own bytes,
    /// `derived/<kind>/<h[0..2]>/<h>.<ext>`, and returns its key. An existing
    /// key counts as success: same bytes, same key. Called only by `api`, with
    /// the bytes a worker sent, so every derived file is a regular file `api`
    /// wrote itself.
    ///
    /// # Errors
    ///
    /// [`StoreError::UnknownExtension`] unless `extension` is `webp` or `avif`,
    /// or any I/O error.
    pub async fn put_derived(
        &self,
        kind: DerivedKind,
        extension: &str,
        bytes: Bytes,
    ) -> Result<Key, StoreError> {
        if !DERIVED_EXTENSIONS.contains(&extension) {
            return Err(StoreError::UnknownExtension(extension.to_owned()));
        }
        let staging_path = self.path(&Key::staging(Id::generate()));
        let guard = RemoveOnDrop::new(staging_path.clone());
        let result = self
            .put_derived_from(&staging_path, kind, extension, &bytes)
            .await;
        remove_if_present(&staging_path).await;
        guard.keep();
        result
    }

    async fn put_derived_from(
        &self,
        staging_path: &Path,
        kind: DerivedKind,
        extension: &str,
        bytes: &[u8],
    ) -> Result<Key, StoreError> {
        fs::create_dir_all(staging_path.parent().unwrap_or(&self.root)).await?;
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(staging_path)
            .await?;
        file.write_all(bytes).await?;
        file.sync_all().await?;

        let key = Key::derived(kind, blake3::hash(bytes).to_hex().as_str(), extension);
        let target = self.path(&key);
        let folder = target.parent().unwrap_or(&self.root).to_owned();
        let created = self.create_folders(&folder).await?;
        match fs::hard_link(staging_path, &target).await {
            Ok(()) => {
                let synced = match sync_parents(&created).await {
                    Ok(()) => sync_folder(&folder).await,
                    Err(error) => Err(error),
                };
                if let Err(error) = synced {
                    remove_if_present(&target).await;
                    return Err(error.into());
                }
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.into()),
        }
        Ok(key)
    }

    /// The bytes free on the data disk for an unprivileged writer. Blocking:
    /// call it off the async workers.
    ///
    /// # Errors
    ///
    /// Any I/O error from `statvfs`.
    pub fn free_space(&self) -> io::Result<u64> {
        let stat = rustix::fs::statvfs(&self.root)?;
        Ok(stat.f_bavail.saturating_mul(stat.f_frsize))
    }

    /// The real path of a key, for tools that need one (libvips, ffmpeg). No copy.
    #[must_use]
    pub fn local_file(&self, key: &Key) -> PathBuf {
        self.path(key)
    }

    /// Answers `request` with the file, Range requests included. Media routes
    /// set their own `ETag` and must remove `If-None-Match` before calling it.
    ///
    /// # Errors
    ///
    /// Any I/O error, the file not existing included.
    pub async fn serve<B>(
        &self,
        key: &Key,
        request: Request<B>,
    ) -> Result<Response<ServeBody>, StoreError>
    where
        B: Send + 'static,
    {
        let response = ServeFile::new(self.path(key)).try_call(request).await?;
        Ok(response)
    }

    /// Deletes a file; one already missing counts as deleted.
    ///
    /// # Errors
    ///
    /// Any I/O error other than the file not existing.
    pub async fn delete(&self, key: &Key) -> Result<(), StoreError> {
        match fs::remove_file(self.path(key)).await {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        }
    }

    /// Every regular file under `prefix` (`staging`, `library/<user>`…), as
    /// keys, depth first. Symbolic links are neither followed nor listed, the
    /// prefix included; a missing prefix lists nothing, and one outside the
    /// layout yields [`StoreError::InvalidPrefix`].
    pub fn list(&self, prefix: &str) -> BoxStream<'_, Result<Key, StoreError>> {
        let start = match Key::check_prefix(prefix) {
            Ok(prefix) => self.root.join(prefix),
            Err(error) => return stream::once(async { Err(error.into()) }).boxed(),
        };
        let walk = Walk {
            start: Some(start),
            pending: Vec::new(),
            current: None,
        };
        stream::unfold(walk, move |mut walk| async move {
            let item = self.next_listed(&mut walk).await?;
            Some((item, walk))
        })
        .boxed()
    }

    /// One step of [`Store::list`]: the next file key, or `None` when done.
    async fn next_listed(&self, walk: &mut Walk) -> Option<Result<Key, StoreError>> {
        if let Some(start) = walk.start.take() {
            match fs::symlink_metadata(&start).await {
                Ok(metadata) if metadata.is_dir() => walk.pending.push(start),
                Ok(_) => return None,
                Err(error) if error.kind() == io::ErrorKind::NotFound => return None,
                Err(error) => return Some(Err(error.into())),
            }
        }
        loop {
            if walk.current.is_none() {
                let folder = walk.pending.pop()?;
                match fs::read_dir(&folder).await {
                    Ok(entries) => walk.current = Some(entries),
                    Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                    Err(error) => return Some(Err(error.into())),
                }
            }
            let Some(entries) = walk.current.as_mut() else {
                continue;
            };
            match entries.next_entry().await {
                Ok(None) => walk.current = None,
                Ok(Some(entry)) => match entry.file_type().await {
                    Ok(kind) if kind.is_dir() => walk.pending.push(entry.path()),
                    Ok(kind) if kind.is_file() => {
                        if let Some(key) = self.key_of(&entry.path()) {
                            return Some(Ok(key));
                        }
                    }
                    Ok(_) => {}
                    Err(error) => return Some(Err(error.into())),
                },
                Err(error) => {
                    walk.current = None;
                    return Some(Err(error.into()));
                }
            }
        }
    }

    fn path(&self, key: &Key) -> PathBuf {
        self.root.join(key.as_str())
    }

    /// The key of a path under the root, if it is a valid one.
    fn key_of(&self, path: &Path) -> Option<Key> {
        let relative = path.strip_prefix(&self.root).ok()?.to_str()?;
        Key::parse(relative).ok()
    }

    /// Creates the missing folders down to `folder` and returns the ones it created.
    async fn create_folders(&self, folder: &Path) -> io::Result<Vec<PathBuf>> {
        let relative = folder.strip_prefix(&self.root).unwrap_or(folder);
        let mut current = self.root.clone();
        let mut created = Vec::new();
        for component in relative.components() {
            current.push(component);
            match fs::create_dir(&current).await {
                Ok(()) => created.push(current.clone()),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
        Ok(created)
    }
}

/// Whether `folder` already holds an entry named `lowercase_name` ignoring case,
/// so a copy of the library on a case-insensitive filesystem never merges two files.
async fn name_taken_ignoring_case(folder: &Path, lowercase_name: &str) -> io::Result<bool> {
    let mut entries = fs::read_dir(folder).await?;
    while let Some(entry) = entries.next_entry().await? {
        if entry.file_name().to_string_lossy().to_lowercase() == lowercase_name {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Fsyncs the parent of every folder just created, so their names are durable.
async fn sync_parents(created: &[PathBuf]) -> io::Result<()> {
    for path in created {
        if let Some(parent) = path.parent() {
            sync_folder(parent).await?;
        }
    }
    Ok(())
}

async fn sync_folder(path: &Path) -> io::Result<()> {
    fs::File::open(path).await?.sync_all().await
}

async fn remove_if_present(path: &Path) {
    if let Err(error) = fs::remove_file(path).await
        && error.kind() != io::ErrorKind::NotFound
    {
        tracing::warn!(path = %path.display(), %error, "could not remove a temporary file");
    }
}

/// Where [`Store::list`] is: the prefix still to check, the folders still to
/// read and the one being read.
struct Walk {
    start: Option<PathBuf>,
    pending: Vec<PathBuf>,
    current: Option<fs::ReadDir>,
}

/// Deletes a staging file unless [`RemoveOnDrop::keep`] is called, so an upload
/// whose future is dropped leaves nothing behind.
struct RemoveOnDrop {
    path: Option<PathBuf>,
}

impl RemoveOnDrop {
    fn new(path: PathBuf) -> Self {
        Self { path: Some(path) }
    }

    fn keep(mut self) {
        self.path = None;
    }
}

impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        if let Some(path) = self.path.take() {
            // Blocking, but a single unlink; the future that owned it is gone.
            let _ = std::fs::remove_file(path);
        }
    }
}
