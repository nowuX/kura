//! What the tests that run decoders share.

use std::{
    env, fs,
    path::{Path, PathBuf},
    time::Duration,
};

use common::id::Id;
use rustix::fs::{CWD, FileType, Mode, mknodat};

pub(crate) const PROGRAM: &str = env!("CARGO_BIN_EXE_codec");
pub(crate) const SOON: Duration = Duration::from_secs(20);

/// A directory deleted at the end of its test, with a short path: a socket
/// goes in it.
pub(crate) struct Dir(pub(crate) PathBuf);

impl Dir {
    pub(crate) fn new() -> Self {
        let id = Id::generate().to_string();
        let dir = env::temp_dir().join(format!("kc-{}", &id[id.len() - 12..]));
        fs::create_dir_all(dir.join("library/u")).expect("create the directory");
        Self(dir)
    }

    /// Copies a fixture to a key.
    pub(crate) fn original(&self, key: &str, fixture: &str) -> PathBuf {
        let path = self.0.join(key);
        fs::copy(self::fixture(fixture), &path).expect("copy the fixture");
        path
    }

    /// Copies a corpus video to a key.
    pub(crate) fn video(&self, key: &str, name: &str) -> PathBuf {
        let path = self.0.join(key);
        fs::copy(corpus_video(name), &path).expect("copy the video");
        path
    }

    /// An original whose decoder never gets to read it.
    pub(crate) fn hanging_original(&self, key: &str) -> PathBuf {
        let path = self.0.join(key);
        mknodat(CWD, &path, FileType::Fifo, Mode::RUSR | Mode::WUSR, 0).expect("make a FIFO");
        path
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub(crate) fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../common/tests/fixtures")
        .join(name)
}

/// A video of the generated corpus.
pub(crate) fn corpus_video(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../common/tests/corpus/videos")
        .join(name)
}

/// The process decoding an original, if there is one.
pub(crate) fn decoder_of(path: &Path) -> Option<u32> {
    let path = path.to_str().expect("UTF-8");
    fs::read_dir("/proc")
        .expect("list /proc")
        .find_map(|entry| {
            let pid = entry.ok()?.file_name().to_str()?.parse().ok()?;
            let arguments = fs::read(format!("/proc/{pid}/cmdline")).ok()?;
            let arguments = String::from_utf8_lossy(&arguments);
            (arguments.contains("\0decode\0") && arguments.contains(path)).then_some(pid)
        })
}

/// The `TMPDIR` a process runs with.
pub(crate) fn tmpdir_of(pid: u32) -> PathBuf {
    let environment = fs::read_to_string(format!("/proc/{pid}/environ")).expect("read");
    let tmp = environment
        .split('\0')
        .find_map(|variable| variable.strip_prefix("TMPDIR="))
        .expect("TMPDIR");
    PathBuf::from(tmp)
}

/// The process whose arguments hold `argument`, if there is one.
pub(crate) fn process_with(argument: &str) -> Option<u32> {
    fs::read_dir("/proc")
        .expect("list /proc")
        .find_map(|entry| {
            let pid = entry.ok()?.file_name().to_str()?.parse().ok()?;
            let arguments = fs::read(format!("/proc/{pid}/cmdline")).ok()?;
            let arguments = String::from_utf8_lossy(&arguments);
            arguments
                .split('\0')
                .any(|each| each == argument)
                .then_some(pid)
        })
}

/// Waits until `check` gives a value.
pub(crate) async fn eventually<T>(what: &str, mut check: impl FnMut() -> Option<T>) -> T {
    let waiting = async {
        loop {
            if let Some(value) = check() {
                return value;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(SOON, waiting)
        .await
        .unwrap_or_else(|_| panic!("waited too long for {what}"))
}
