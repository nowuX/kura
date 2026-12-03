//! `codec`'s side of a decoder: starting it, reading its answer and ending it.

use std::{
    env,
    fs::{self, DirBuilder},
    io,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    process::{ExitStatus, Stdio},
    time::Duration,
};

use common::{id::Id, metadata::Format};
use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, kill_process_group, waitid};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::{Child, Command},
    time,
};

use super::answer;
use crate::images::Derived;

/// Largest answer read, above what `api` accepts in a result.
const MAX_ANSWER: u64 = 16 * 1024 * 1024;
/// How often a decoder that closed its outputs is checked to have ended.
const EXIT_POLL: Duration = Duration::from_millis(5);
/// Most of an error, or of what a decoder complained about, kept.
const MAX_ERROR: usize = 2048;

/// A running decoder: its process group, and the `TMPDIR` only it uses.
#[derive(Debug)]
pub struct Decoder {
    child: Child,
    tmp: PathBuf,
}

/// What a decoder wrote until it closed its outputs.
#[derive(Debug)]
pub struct Output {
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

impl Decoder {
    /// Starts `program decode` on an original, which refuses one whose
    /// decoder dimensions hold more than `max_image_pixels`.
    ///
    /// # Errors
    ///
    /// When its `TMPDIR` cannot be created or the process cannot be started.
    pub fn start(
        program: &Path,
        format: Format,
        max_image_pixels: u64,
        path: &Path,
    ) -> io::Result<Self> {
        let tmp = env::temp_dir().join(format!("codec-{}", Id::generate()));
        DirBuilder::new().mode(0o700).create(&tmp)?;
        let child = Command::new(program)
            .arg("decode")
            .arg(format.as_str())
            .arg(max_image_pixels.to_string())
            .arg(path)
            .env("TMPDIR", &tmp)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .spawn();
        match child {
            Ok(child) => Ok(Self { child, tmp }),
            Err(error) => {
                let _ = fs::remove_dir_all(&tmp);
                Err(error)
            }
        }
    }

    /// Reads what the decoder writes until it ends.
    ///
    /// # Errors
    ///
    /// Any I/O error, or an answer that is too large.
    pub async fn output(&mut self) -> io::Result<Output> {
        let (stdout, stderr) =
            tokio::try_join!(read(self.child.stdout.take(), MAX_ANSWER), async {
                let mut pipe = self.child.stderr.take();
                let mut kept = Vec::new();
                if let Some(pipe) = &mut pipe {
                    let limit = u64::try_from(MAX_ERROR).unwrap_or(u64::MAX);
                    pipe.take(limit).read_to_end(&mut kept).await?;
                    // The rest is read too, so the decoder never blocks on it.
                    tokio::io::copy(pipe, &mut tokio::io::sink()).await?;
                }
                Ok(kept)
            })?;
        self.exited().await?;
        Ok(Output { stdout, stderr })
    }

    /// Waits until the decoder itself has ended, without reaping it.
    async fn exited(&self) -> io::Result<()> {
        let options = WaitIdOptions::EXITED | WaitIdOptions::NOWAIT | WaitIdOptions::NOHANG;
        while let Some(pid) = self.pid() {
            if waitid(WaitId::Pid(pid), options)?.is_some() {
                break;
            }
            // It already closed its outputs, so it is about to.
            time::sleep(EXIT_POLL).await;
        }
        Ok(())
    }

    /// Kills the decoder's whole process group, if it still runs, and removes
    /// its `TMPDIR`. Always called, so nothing it started outlives the job: the
    /// group is killed before the decoder is reaped, while its id cannot be
    /// anyone else's.
    ///
    /// # Errors
    ///
    /// When waiting for the process fails.
    pub async fn end(mut self) -> io::Result<ExitStatus> {
        self.kill();
        let status = self.child.wait().await;
        self.remove_tmp();
        status
    }

    fn kill(&self) {
        if let Some(group) = self.pid() {
            // It fails only when the group is already gone.
            let _ = kill_process_group(group, Signal::KILL);
        }
    }

    /// The decoder's process and group id, until it is reaped.
    fn pid(&self) -> Option<Pid> {
        let id = i32::try_from(self.child.id()?).ok()?;
        Pid::from_raw(id)
    }

    fn remove_tmp(&self) {
        if let Err(error) = fs::remove_dir_all(&self.tmp)
            && error.kind() != io::ErrorKind::NotFound
        {
            tracing::warn!(path = %self.tmp.display(), %error, "cannot remove a TMPDIR");
        }
    }
}

/// For a job that panics; every other one calls [`Decoder::end`].
impl Drop for Decoder {
    fn drop(&mut self) {
        if self.child.id().is_some() {
            self.kill();
            self.remove_tmp();
        }
    }
}

impl Output {
    /// The result of a decoder that ended with `status`, or why there is none;
    /// the message can echo bytes from the original.
    ///
    /// # Errors
    ///
    /// The decoder's own error, or how it ended.
    pub fn into_derived(self, status: ExitStatus) -> Result<Derived, String> {
        if status.success() {
            return answer::decode(&self.stdout)
                .ok_or_else(|| "the decoder answered something else".to_owned());
        }
        if status.code() == Some(1) && !self.stdout.is_empty() {
            let error = &self.stdout[..self.stdout.len().min(MAX_ERROR)];
            return Err(String::from_utf8_lossy(error).into_owned());
        }
        let stderr = String::from_utf8_lossy(&self.stderr);
        Err(format!(
            "the decoder ended with {status}: {}",
            stderr.trim()
        ))
    }
}

async fn read(pipe: Option<impl AsyncRead + Unpin>, limit: u64) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    if let Some(pipe) = pipe {
        let read = pipe.take(limit + 1).read_to_end(&mut bytes).await?;
        if u64::try_from(read).is_ok_and(|read| read > limit) {
            return Err(io::Error::other("the decoder's answer is too large"));
        }
    }
    Ok(bytes)
}
