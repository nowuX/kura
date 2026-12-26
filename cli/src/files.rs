//! Which files an upload considers (design/cli.md, "Files considered"), and
//! what it needs to know of each before asking the server.

use std::{
    fs::{self, File, Metadata},
    io,
    path::{Path, PathBuf},
};

use common::{
    api::ContentHash,
    metadata::{self, ReadError},
};
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};

use crate::retry::Stopped;

/// Where to look for files, and which ones to leave out.
#[derive(Debug)]
pub(crate) struct Search {
    pub(crate) paths: Vec<PathBuf>,
    /// Also the folders inside each folder.
    pub(crate) recursive: bool,
    /// What to leave out, relative to each folder of `paths`.
    pub(crate) ignore: GlobSet,
    /// The largest file the server takes.
    pub(crate) max_size: u64,
    /// When the run stops, files are still found, but no longer read.
    pub(crate) stopped: Stopped,
}

/// A file, or a path that could not be read.
#[derive(Debug)]
pub(crate) struct Found {
    pub(crate) path: PathBuf,
    pub(crate) content: Content,
}

/// What a file is for the upload.
#[derive(Debug)]
pub(crate) enum Content {
    /// One the server takes, as far as this machine can tell.
    Hashed(ContentHash),
    Skipped(Skip),
    Failed(io::Error),
    /// The run had stopped.
    NotRead,
}

/// Why a file is not uploaded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub(crate) enum Skip {
    #[error("not a format Kura supports")]
    Unsupported,
    #[error("larger than the server accepts")]
    TooLarge,
    #[error("more pixels than the server accepts")]
    TooManyPixels,
}

/// What [`Search::walk`] comes to.
#[derive(Debug)]
pub(crate) enum Visited<'a> {
    /// A folder, before it is read.
    Folder(&'a Path),
    File(PathBuf, Metadata),
    /// A folder or a file that cannot be read.
    Failed(PathBuf, io::Error),
}

/// Nobody wants more files.
#[derive(Debug)]
pub(crate) struct Enough;

/// Compiles the patterns of `--ignore`. In them `*` matches `/` too, so
/// `*.png` leaves out the ones of every folder.
///
/// # Errors
///
/// Naming the pattern that is not valid.
pub(crate) fn ignoring(patterns: &[String]) -> Result<GlobSet, globset::Error> {
    let mut set = GlobSetBuilder::new();
    for pattern in patterns {
        set.add(GlobBuilder::new(pattern).literal_separator(false).build()?);
    }
    set.build()
}

impl Search {
    /// Gives every file to `take`, one at a time, until it answers that it
    /// wants no more. Blocking: it reads each file whole.
    pub(crate) fn run(&self, mut take: impl FnMut(Found) -> bool) {
        let mut give = |path: PathBuf, content: Content| {
            if take(Found { path, content }) {
                Ok(())
            } else {
                Err(Enough)
            }
        };
        for path in &self.paths {
            // A link named by hand is followed.
            let result = match fs::metadata(path) {
                Ok(metadata) if metadata.is_dir() => {
                    self.walk(path, path, &mut |visited| match visited {
                        Visited::Folder(_) => Ok(()),
                        Visited::File(path, metadata) => {
                            let content = self.content(&path, &metadata);
                            give(path, content)
                        }
                        Visited::Failed(path, error) => give(path, Content::Failed(error)),
                    })
                }
                Ok(metadata) => give(path.clone(), self.content(path, &metadata)),
                Err(error) => give(path.clone(), Content::Failed(error)),
            };
            if result.is_err() {
                return;
            }
        }
    }

    /// Visits `start`, a folder of `root` or `root` itself, holding only the
    /// folders still to read.
    pub(crate) fn walk(
        &self,
        root: &Path,
        start: &Path,
        visit: &mut impl FnMut(Visited<'_>) -> Result<(), Enough>,
    ) -> Result<(), Enough> {
        let mut folders = vec![start.to_owned()];
        while let Some(folder) = folders.pop() {
            visit(Visited::Folder(&folder))?;
            let entries = match fs::read_dir(&folder) {
                Ok(entries) => entries,
                Err(error) => {
                    visit(Visited::Failed(folder, error))?;
                    continue;
                }
            };
            for entry in entries {
                let entry = match entry {
                    Ok(entry) => entry,
                    Err(error) => {
                        // The rest of this folder cannot be read either.
                        visit(Visited::Failed(folder, error))?;
                        break;
                    }
                };
                let path = entry.path();
                if self.leaves_out(root, &path) {
                    continue;
                }
                match entry.metadata() {
                    Ok(metadata) if metadata.is_dir() => {
                        if self.recursive {
                            folders.push(path);
                        }
                    }
                    Ok(metadata) if metadata.is_file() => visit(Visited::File(path, metadata))?,
                    // A symlink, or a socket and the like.
                    Ok(_) => {}
                    Err(error) => visit(Visited::Failed(path, error))?,
                }
            }
        }
        Ok(())
    }

    /// Whether [`Search::walk`] would come to `path`, if it is in `root`.
    pub(crate) fn reaches(&self, root: &Path, path: &Path) -> bool {
        let Ok(relative) = path.strip_prefix(root) else {
            return false;
        };
        (self.recursive || relative.components().count() <= 1)
            && relative
                .ancestors()
                .filter(|part| !part.as_os_str().is_empty())
                .all(|part| !self.leaves_out(root, &root.join(part)))
    }

    fn leaves_out(&self, root: &Path, path: &Path) -> bool {
        let is_hidden = path
            .file_name()
            .is_some_and(|name| name.as_encoded_bytes().starts_with(b"."));
        is_hidden
            || self
                .ignore
                .is_match(path.strip_prefix(root).unwrap_or(path))
    }

    pub(crate) fn content(&self, path: &Path, metadata: &Metadata) -> Content {
        if !metadata.is_file() {
            // Reading one could wait forever.
            return Content::Failed(io::Error::other("not a file or a folder"));
        }
        if self.stopped.is_stopped() {
            return Content::NotRead;
        }
        content(path, self.max_size)
    }
}

/// Reads the file at `path` whole, to know what it is for the upload.
pub(crate) fn content(path: &Path, max_size: u64) -> Content {
    match read(path, max_size) {
        Ok(Ok(hash)) => Content::Hashed(hash),
        Ok(Err(skip)) => Content::Skipped(skip),
        Err(error) => Content::Failed(error),
    }
}

/// The hash of a file, or why it is skipped, decided before reading it whole.
fn read(path: &Path, max_size: u64) -> io::Result<Result<ContentHash, Skip>> {
    let mut file = File::open(path)?;
    match metadata::read(&mut file) {
        Ok(_) => {}
        // The same reader decides on the server, which refuses both alike.
        Err(ReadError::Unsupported | ReadError::Malformed(_)) => {
            return Ok(Err(Skip::Unsupported));
        }
        Err(ReadError::Io(error)) => return Err(error),
    }
    if file.metadata()?.len() > max_size {
        return Ok(Err(Skip::TooLarge));
    }
    io::Seek::rewind(&mut file)?;
    let mut hasher = blake3::Hasher::new();
    hasher.update_reader(file)?;
    Ok(Ok(hasher.finalize().into()))
}
