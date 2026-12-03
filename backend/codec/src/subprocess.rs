//! The child processes a job runs (design/architecture.md, instances and
//! concurrency): each in a process group and a `TMPDIR` of its own, more
//! likely than `codec` to be picked by the OOM killer, with an address-space
//! and a file-size limit set before it runs anything, and always killed as a
//! group.

use std::{
    env,
    ffi::OsStr,
    fs::{self, DirBuilder},
    io,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    process::{ExitStatus, Stdio},
    time::Duration,
};

use common::id::Id;
use rustix::{
    fs::{Mode, OFlags},
    process::{
        Pid, Resource, Rlimit, Signal, WaitId, WaitIdOptions, getrlimit, kill_process_group,
        setrlimit, waitid,
    },
};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::{Child, Command},
    time,
};

/// How much likelier than `codec` a child is to be picked by the kernel's OOM
/// killer.
const OOM_SCORE_RAISE: i32 = 500;
const MAX_OOM_SCORE: i32 = 1000;
const OOM_SCORE_ADJ: &std::ffi::CStr = c"/proc/self/oom_score_adj";
/// How often a child that closed its outputs is checked to have ended.
const EXIT_POLL: Duration = Duration::from_millis(5);
/// How often, and how far apart, a `TMPDIR` is removed again while a killed
/// group still writes in it.
const MAX_REMOVE_TRIES: u32 = 10;
const REMOVE_RETRY: Duration = Duration::from_millis(1);
/// Most of what a child writes to its standard error that is kept.
pub const MAX_ERROR: usize = 2048;

/// The limits a child runs under.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// `RLIMIT_AS`, in bytes.
    pub address_space: u64,
    /// `RLIMIT_FSIZE`, in bytes.
    pub file_size: u64,
}

/// A running child: its process group, and the `TMPDIR` only it uses.
#[derive(Debug)]
pub struct Subprocess {
    child: Child,
    tmp: PathBuf,
}

/// What a child wrote until it closed its outputs.
#[derive(Debug)]
pub struct Output {
    pub stdout: Vec<u8>,
    /// Its first [`MAX_ERROR`] bytes.
    pub stderr: Vec<u8>,
}

/// Why a child's output could not be read.
#[derive(Debug, thiserror::Error)]
pub enum OutputError {
    #[error(transparent)]
    Io(#[from] io::Error),
    /// It wrote more than it may to its standard output.
    #[error("it wrote more than {0} bytes")]
    TooLarge(u64),
}

impl Subprocess {
    /// Starts `program` with `arguments` under `limits`, with no standard
    /// input and its outputs read by [`Subprocess::output`].
    ///
    /// # Errors
    ///
    /// When its `TMPDIR` cannot be created or the process cannot be started,
    /// its limits included.
    pub fn start<I, S>(program: &Path, arguments: I, limits: Limits) -> io::Result<Self>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        // Read here, so the child only writes it: allocating between `fork`
        // and `exec` is not safe.
        let oom_score = raised_oom_score()?;
        let tmp = env::temp_dir().join(format!("codec-{}", Id::generate()));
        DirBuilder::new().mode(0o700).create(&tmp)?;
        let mut command = Command::new(program);
        command
            .args(arguments)
            .env("TMPDIR", &tmp)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0);
        // SAFETY: the closure runs in the child between `fork` and `exec`. It
        // allocates nothing and only makes system calls, through rustix, on
        // values prepared before the fork.
        unsafe {
            command.pre_exec(move || apply(&oom_score, limits));
        }
        match command.spawn() {
            Ok(child) => Ok(Self { child, tmp }),
            Err(error) => {
                let _ = fs::remove_dir_all(&tmp);
                Err(error)
            }
        }
    }

    /// Reads what the child writes until it closes its outputs and ends:
    /// up to `max_stdout` bytes of its standard output.
    ///
    /// # Errors
    ///
    /// Any I/O error, or more than `max_stdout` bytes.
    pub async fn output(&mut self, max_stdout: u64) -> Result<Output, OutputError> {
        let (stdout, stderr) =
            tokio::try_join!(read(self.child.stdout.take(), max_stdout), async {
                let mut pipe = self.child.stderr.take();
                let mut kept = Vec::new();
                if let Some(pipe) = &mut pipe {
                    let limit = u64::try_from(MAX_ERROR).unwrap_or(u64::MAX);
                    pipe.take(limit).read_to_end(&mut kept).await?;
                    // The rest is read too, so the child never blocks on it.
                    tokio::io::copy(pipe, &mut tokio::io::sink()).await?;
                }
                Ok(kept)
            })?;
        self.exited().await?;
        Ok(Output { stdout, stderr })
    }

    /// Waits until the child itself has ended, without reaping it.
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

    /// Kills the child's whole process group, if it still runs, and removes
    /// its `TMPDIR`. Always called, so nothing it started outlives the job:
    /// the group is killed before the child is reaped, while its id cannot be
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

    /// The child's process and group id, until it is reaped.
    fn pid(&self) -> Option<Pid> {
        let id = i32::try_from(self.child.id()?).ok()?;
        Pid::from_raw(id)
    }

    /// Removes the `TMPDIR`, a few times over while what is left of the group,
    /// killed but not yet gone, still writes in it.
    fn remove_tmp(&self) {
        let mut tries = 0;
        loop {
            match fs::remove_dir_all(&self.tmp) {
                Ok(()) => return,
                Err(error) if error.kind() == io::ErrorKind::NotFound => return,
                Err(error)
                    if error.kind() == io::ErrorKind::DirectoryNotEmpty
                        && tries < MAX_REMOVE_TRIES =>
                {
                    tries += 1;
                    std::thread::sleep(REMOVE_RETRY);
                }
                Err(error) => {
                    tracing::warn!(path = %self.tmp.display(), %error, "cannot remove a TMPDIR");
                    return;
                }
            }
        }
    }
}

/// For a job that is dropped (its deadline, a stop, a panic); every other one
/// calls [`Subprocess::end`].
impl Drop for Subprocess {
    fn drop(&mut self) {
        if self.child.id().is_some() {
            self.kill();
            self.remove_tmp();
        }
    }
}

/// This process's OOM score raised by [`OOM_SCORE_RAISE`], as the child writes
/// it to `/proc/self/oom_score_adj`.
fn raised_oom_score() -> io::Result<Vec<u8>> {
    let current = fs::read_to_string("/proc/self/oom_score_adj")?;
    let current: i32 = current.trim().parse().map_err(io::Error::other)?;
    Ok((current + OOM_SCORE_RAISE)
        .min(MAX_OOM_SCORE)
        .to_string()
        .into_bytes())
}

/// Sets the child's OOM score and limits. Runs between `fork` and `exec`:
/// system calls only, no allocation.
fn apply(oom_score: &[u8], limits: Limits) -> io::Result<()> {
    let file = rustix::fs::open(OOM_SCORE_ADJ, OFlags::WRONLY, Mode::empty())?;
    rustix::io::write(&file, oom_score)?;
    drop(file);
    for (resource, limit) in [
        (Resource::As, limits.address_space),
        (Resource::Fsize, limits.file_size),
    ] {
        // A lower limit that is already there stays: it cannot be raised.
        let current = getrlimit(resource);
        let limit = current
            .current
            .into_iter()
            .chain(current.maximum)
            .fold(limit, u64::min);
        setrlimit(
            resource,
            Rlimit {
                current: Some(limit),
                maximum: Some(limit),
            },
        )?;
    }
    Ok(())
}

async fn read(pipe: Option<impl AsyncRead + Unpin>, limit: u64) -> Result<Vec<u8>, OutputError> {
    let mut bytes = Vec::new();
    if let Some(pipe) = pipe {
        let read = pipe
            .take(limit.saturating_add(1))
            .read_to_end(&mut bytes)
            .await?;
        if u64::try_from(read).is_ok_and(|read| read > limit) {
            return Err(OutputError::TooLarge(limit));
        }
    }
    Ok(bytes)
}
