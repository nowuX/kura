use std::{fs, io, os::unix::fs::FileTypeExt, path::Path};

use rustix::{fs::Mode, process::umask};
use tokio::net::UnixListener;

/// Listens on the worker API's socket at `path`, created with mode `0600` so
/// only the uid `api` shares with its workers can open it. A socket left there
/// by an earlier run is removed first; anything else is never touched.
///
/// The umask is the whole process's, so this is called at start, before other
/// tasks that create files or directories.
///
/// # Errors
///
/// Something that is not a socket at `path`, or any I/O error.
pub fn bind(path: &Path) -> io::Result<UnixListener> {
    match fs::symlink_metadata(path) {
        Ok(existing) if existing.file_type().is_socket() => fs::remove_file(path)?,
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "it exists and is not a socket",
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    // The mode comes from the umask at creation, never from a later chmod by
    // path, so there is no moment when others could connect.
    let previous = umask(Mode::from_raw_mode(0o177));
    let listener = UnixListener::bind(path);
    umask(previous);
    listener
}
