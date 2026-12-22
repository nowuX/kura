use std::{
    collections::{BTreeSet, HashSet},
    io,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

use bytes::Bytes;
use futures_util::{
    Stream, StreamExt,
    stream::{self, BoxStream},
};
use http::{Request, Response};
use tokio::{
    fs,
    io::{AsyncWriteExt, BufWriter},
    sync::Mutex,
    task,
};
use tower_http::services::{ServeFile, fs::ServeFileSystemResponseBody};

use super::{DerivedKind, InvalidKey, Key};
use crate::id::Id;

/// The body of a [`Store::serve`] response.
pub type ServeBody = ServeFileSystemResponseBody;

/// Extensions of the encoders derived files come from.
const DERIVED_EXTENSIONS: [&str; 2] = ["webp", "avif"];
/// Buffer size for coalescing streamed upload writes into fewer syscalls.
const STAGING_WRITE_BUFFER: usize = 256 * 1024;

/// The local disk under one root, with no storage crate: `tokio::fs`, and
/// `std::fs` on a blocking thread for the steps of a commit. Every write to
/// `library/`, `derived/` and `exports/` is write-once: nothing is ever
/// overwritten, appended or partly written there. `staging/` lives under the same root, so a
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
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        let file = match options.open(&path).await {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                fs::create_dir_all(path.parent().unwrap_or(&self.root)).await?;
                options.open(&path).await?
            }
            Err(error) => return Err(error.into()),
        };
        let guard = RemoveOnDrop::new(path);
        let mut writer = BufWriter::with_capacity(STAGING_WRITE_BUFFER, file);
        let mut body = std::pin::pin!(body);
        while let Some(chunk) = body.next().await {
            let chunk = chunk.map_err(io::Error::other)?;
            writer.write_all(&chunk).await?;
        }
        writer.flush().await?;
        writer.into_inner().sync_all().await?;
        guard.keep();
        Ok(key)
    }

    /// Moves a staging file to its final `library/` or `exports/` key by hard link, failing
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
    /// If `staging` is not a `staging/` key or `key` not a `library/` or
    /// `exports/` one: a swapped call would delete an original.
    pub async fn commit(&self, staging: &Key, key: &Key) -> Result<(), StoreError> {
        // A swapped argument would delete an original: never let it through.
        assert_eq!(
            staging.root(),
            "staging",
            "commit takes a staging key, got {staging}"
        );
        assert!(
            matches!(key.root(), "library" | "exports"),
            "commit writes library and exports keys, got {key}"
        );
        let staging_path = self.path(staging);
        let target = self.path(key);
        let folder = target.parent().unwrap_or(&self.root).to_owned();
        let result = {
            let _lock = self.commit_lock.lock().await;
            let root = self.root.clone();
            let staging_path = staging_path.clone();
            let target = target.clone();
            let folder = folder.clone();
            let key = key.clone();
            task::spawn_blocking(move || {
                link_new_sync(&root, &staging_path, &target, &folder, &key)
            })
            .await
        };
        let result = match result {
            Ok(result) => result,
            Err(error) => return discard_after_join_error(&staging_path, error),
        };
        if matches!(result, Err(StoreError::KeyExists(_))) {
            return result;
        }
        finish_commit_blocking(result.is_ok().then_some((folder, target)), staging_path).await?;
        result
    }

    /// Moves a staging file to the first free `library/` key produced by
    /// `key_with_suffix(suffix)` (ignoring case), creating and syncing parent
    /// folders if absent. The folder scan and hard link run together under the
    /// commit lock so collision retries avoid repeated locks and directory
    /// reads. On any error the staging file is deleted.
    ///
    /// # Errors
    ///
    /// Any I/O error, or when every candidate key is taken or invalid.
    ///
    /// # Panics
    ///
    /// If `staging` is not a `staging/` key or the first candidate key is not
    /// a `library/` key.
    pub async fn commit_unique(
        &self,
        staging: &Key,
        mut key_with_suffix: impl FnMut(u32) -> Key + Send + 'static,
    ) -> Result<Key, StoreError> {
        assert_eq!(
            staging.root(),
            "staging",
            "commit_unique takes a staging key, got {staging}"
        );
        let first = key_with_suffix(0);
        assert_eq!(
            first.root(),
            "library",
            "commit_unique writes library keys, got {first}"
        );
        let staging_path = self.path(staging);
        let folder = self.path(&first).parent().unwrap_or(&self.root).to_owned();
        let linked = {
            let _lock = self.commit_lock.lock().await;
            let root = self.root.clone();
            let staging_path = staging_path.clone();
            let folder = folder.clone();
            task::spawn_blocking(move || {
                link_first_free_sync(&root, &staging_path, &folder, first, key_with_suffix)
            })
            .await
        };
        let linked = match linked {
            Ok(linked) => linked,
            Err(error) => return discard_after_join_error(&staging_path, error),
        };
        match linked {
            Ok(chosen) => {
                let target = self.path(&chosen);
                finish_commit_blocking(Some((folder, target)), staging_path).await?;
                Ok(chosen)
            }
            Err(error) => {
                let _ = finish_commit_blocking(None, staging_path).await;
                Err(error)
            }
        }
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

    /// Puts originals into a deleted user's backup, each a hard link from its
    /// `library/` key to an `exports/` one, and returns those missing from the
    /// disk, which it skips. A link already there to the same file counts as
    /// done. Every folder of the backup it links into is fsynced once before it
    /// returns, so a power cut after the originals are deleted cannot lose the
    /// links; pass the links of one folder together.
    ///
    /// # Errors
    ///
    /// [`StoreError::KeyExists`] when a destination is another file, or any
    /// I/O error; the links made stay.
    ///
    /// # Panics
    ///
    /// If a source is not a `library/` key or a destination not an `exports/`
    /// one.
    pub async fn export(&self, links: Vec<(Key, Key)>) -> Result<Vec<Key>, StoreError> {
        for (key, dest) in &links {
            assert_eq!(key.root(), "library", "export links originals, got {key}");
            assert_eq!(
                dest.root(),
                "exports",
                "export writes exports keys, got {dest}"
            );
        }
        let root = self.root.clone();
        task::spawn_blocking(move || export_sync(&root, links))
            .await
            .map_err(|error| StoreError::Io(io::Error::other(error)))?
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

/// Deletes the staging file of a commit whose blocking task panicked or was
/// cancelled, and returns that failure. The one unlink runs right here: a
/// runtime shutting down would cancel another blocking task before it ran.
fn discard_after_join_error<T>(
    staging_path: &Path,
    error: task::JoinError,
) -> Result<T, StoreError> {
    remove_if_present_sync(staging_path);
    Err(StoreError::Io(io::Error::other(error)))
}

/// Runs the folder sync (cleaning up `target` on failure) and removes `staging_path`
/// in one blocking task after releasing the commit lock.
async fn finish_commit_blocking(
    linked_target: Option<(PathBuf, PathBuf)>,
    staging_path: PathBuf,
) -> Result<(), StoreError> {
    task::spawn_blocking(move || {
        let sync_result = if let Some((folder, target)) = linked_target {
            let synced = sync_folder_sync(&folder);
            if synced.is_err() {
                // Never leave a library file whose name may not survive a power cut.
                remove_if_present_sync(&target);
            }
            synced
        } else {
            Ok(())
        };
        remove_if_present_sync(&staging_path);
        sync_result.map_err(StoreError::from)
    })
    .await
    .map_err(|error| StoreError::Io(io::Error::other(error)))?
}

/// Ensures `folder` exists (creating and syncing parent folders only if absent),
/// checks case-insensitive collision and links `staging_path` to `target`.
fn link_new_sync(
    root: &Path,
    staging_path: &Path,
    target: &Path,
    folder: &Path,
    key: &Key,
) -> Result<(), StoreError> {
    match std::fs::read_dir(folder) {
        Ok(entries) => {
            let lowercase = lowercase_file_name(target);
            for entry in entries {
                if entry?.file_name().to_string_lossy().to_lowercase() == lowercase {
                    return Err(StoreError::KeyExists(key.clone()));
                }
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let created = create_folders_sync(root, folder)?;
            sync_parents_sync(&created)?;
        }
        Err(error) => return Err(error.into()),
    }
    match std::fs::hard_link(staging_path, target) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            Err(StoreError::KeyExists(key.clone()))
        }
        Err(error) => Err(error.into()),
    }
}

/// Links `staging_path` to `first` with O(1) memory when no name in `folder`
/// matches ignoring case; only on a clash does it scan `folder` into a set to
/// find the first free suffixed key.
fn link_first_free_sync(
    root: &Path,
    staging_path: &Path,
    folder: &Path,
    first: Key,
    mut key_with_suffix: impl FnMut(u32) -> Key,
) -> Result<Key, StoreError> {
    let first_target = root.join(first.as_str());
    let first_lower = lowercase_file_name(&first_target);
    let first_taken = match std::fs::read_dir(folder) {
        Ok(entries) => {
            let mut found = false;
            for entry in entries {
                if entry?.file_name().to_string_lossy().to_lowercase() == first_lower {
                    found = true;
                    break;
                }
            }
            found
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let created = create_folders_sync(root, folder)?;
            sync_parents_sync(&created)?;
            false
        }
        Err(error) => return Err(error.into()),
    };
    if !first_taken {
        match std::fs::hard_link(staging_path, &first_target) {
            Ok(()) => return Ok(first),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.into()),
        }
    }
    let mut taken = HashSet::new();
    taken.insert(first_lower);
    for entry in std::fs::read_dir(folder)? {
        taken.insert(entry?.file_name().to_string_lossy().to_lowercase());
    }
    for suffix in 1..u32::MAX {
        let key = key_with_suffix(suffix);
        if key.root() != "library" {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("commit_unique writes library keys, got {key}"),
            )
            .into());
        }
        let target = root.join(key.as_str());
        if target.parent().unwrap_or(root) != folder {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "commit_unique keys must share a parent folder",
            )
            .into());
        }
        let lowercase = lowercase_file_name(&target);
        if taken.contains(&lowercase) {
            continue;
        }
        match std::fs::hard_link(staging_path, &target) {
            Ok(()) => return Ok(key),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                taken.insert(lowercase);
            }
            Err(error) => return Err(error.into()),
        }
    }
    Err(io::Error::other("no free name for the file").into())
}

fn export_sync(root: &Path, links: Vec<(Key, Key)>) -> Result<Vec<Key>, StoreError> {
    let mut missing = Vec::new();
    // With every folder above, whose own names an earlier run cut short may
    // not have synced.
    let mut folders = BTreeSet::new();
    for (key, dest) in links {
        let original = root.join(key.as_str());
        let target = root.join(dest.as_str());
        let folder = target.parent().unwrap_or(root);
        if !folders.contains(folder) {
            std::fs::create_dir_all(folder)?;
            let above = folder.ancestors().take_while(|path| path.starts_with(root));
            folders.extend(above.map(Path::to_owned));
        }
        match std::fs::hard_link(&original, &target) {
            Ok(()) => {}
            // The folder is there, so it is the original that is not.
            Err(error) if error.kind() == io::ErrorKind::NotFound => missing.push(key),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                if !is_same_file(&original, &target)? {
                    return Err(StoreError::KeyExists(dest));
                }
            }
            Err(error) => return Err(error.into()),
        }
    }
    for folder in &folders {
        sync_folder_sync(folder)?;
    }
    Ok(missing)
}

fn is_same_file(a: &Path, b: &Path) -> io::Result<bool> {
    let (a, b) = (std::fs::symlink_metadata(a)?, std::fs::symlink_metadata(b)?);
    Ok(a.dev() == b.dev() && a.ino() == b.ino())
}

fn lowercase_file_name(path: &Path) -> String {
    path.file_name()
        .map_or_else(String::new, |name| name.to_string_lossy().to_lowercase())
}

fn create_folders_sync(root: &Path, folder: &Path) -> io::Result<Vec<PathBuf>> {
    let relative = folder.strip_prefix(root).unwrap_or(folder);
    let mut current = root.to_owned();
    let mut created = Vec::new();
    for component in relative.components() {
        current.push(component);
        match std::fs::create_dir(&current) {
            Ok(()) => created.push(current.clone()),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Ok(created)
}

fn sync_parents_sync(created: &[PathBuf]) -> io::Result<()> {
    for path in created {
        if let Some(parent) = path.parent() {
            sync_folder_sync(parent)?;
        }
    }
    Ok(())
}

fn sync_folder_sync(path: &Path) -> io::Result<()> {
    std::fs::File::open(path)?.sync_all()
}

fn remove_if_present_sync(path: &Path) {
    if let Err(error) = std::fs::remove_file(path)
        && error.kind() != io::ErrorKind::NotFound
    {
        tracing::warn!(path = %path.display(), %error, "could not remove a temporary file");
    }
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
