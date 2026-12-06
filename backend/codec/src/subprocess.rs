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

use common::{
    bench::{Bench, NoopStage, Stage},
    id::Id,
};
use rustix::{
    fs::{Mode, OFlags},
    io::Errno,
    process::{
        Pid, PidfdFlags, Resource, Rlimit, Signal, WaitId, WaitIdOptions, getrlimit,
        kill_process_group, pidfd_open, setrlimit, waitid,
    },
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, Interest, unix::AsyncFd},
    process::{Child, Command},
    sync::watch,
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
    /// Dropped after the group is killed, as every field is.
    _tmp: Tmp,
}

/// A child's `TMPDIR`, removed when it is dropped, even before the child
/// starts.
#[derive(Debug)]
struct Tmp(PathBuf);

/// Turned on by the worker when a job's children must stop (its deadline, a
/// lost lease, a stop): the one running is killed and reaped, and no other
/// one starts.
#[derive(Debug, Clone)]
pub struct Cancel(watch::Receiver<bool>);

/// How a child that was not cancelled ended.
#[derive(Debug)]
pub struct Finished {
    pub output: Result<Output, OutputError>,
    pub status: io::Result<ExitStatus>,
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
        Self::spawn(program, arguments, limits, Tmp::create()?)
    }

    /// Like [`Subprocess::start`], with `input` written first to a file named
    /// `name` in the child's `TMPDIR`, whose path is its last argument: the
    /// child reads it, and it goes with the `TMPDIR`.
    ///
    /// # Errors
    ///
    /// When its `TMPDIR` or the file cannot be written or the process cannot
    /// be started.
    pub async fn start_with_input<I, S>(
        program: &Path,
        arguments: I,
        limits: Limits,
        name: &str,
        input: Vec<u8>,
    ) -> io::Result<Self>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        Self::start_with_input_bench(
            program,
            arguments,
            limits,
            name,
            input,
            &mut Bench::<NoopStage>::start(),
            NoopStage,
        )
        .await
    }

    /// [`Subprocess::start_with_input`] recording how long writing `input` to
    /// `TMPDIR` took into `bench` under `write_stage`.
    ///
    /// # Errors
    ///
    /// Same as [`Subprocess::start_with_input`].
    pub(crate) async fn start_with_input_bench<I, S, B: Stage>(
        program: &Path,
        arguments: I,
        limits: Limits,
        name: &str,
        input: Vec<u8>,
        bench: &mut Bench<B>,
        write_stage: B,
    ) -> io::Result<Self>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let tmp = Tmp::create()?;
        let path = tmp.0.join(name);
        // Off the async workers: it can be a whole decoded frame.
        bench
            .measure_async(write_stage, tokio::fs::write(&path, input))
            .await?;
        let arguments = arguments
            .into_iter()
            .map(|argument| argument.as_ref().to_owned())
            .chain([path.into_os_string()]);
        Self::spawn(program, arguments, limits, tmp)
    }

    fn spawn<I, S>(program: &Path, arguments: I, limits: Limits, tmp: Tmp) -> io::Result<Self>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        // Read here, so the child only writes it: allocating between `fork`
        // and `exec` is not safe.
        let oom_score = raised_oom_score()?;
        let mut command = Command::new(program);
        command
            .args(arguments)
            .env("TMPDIR", &tmp.0)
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
        let child = command.spawn()?;
        Ok(Self { child, _tmp: tmp })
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

    /// Reads the child's output as [`Subprocess::output`] does, unless
    /// `cancel` turns on first, and ends it either way. `None` when it was
    /// cancelled.
    pub async fn finish(mut self, max_stdout: u64, mut cancel: Cancel) -> Option<Finished> {
        let output = tokio::select! {
            output = self.output(max_stdout) => Some(output),
            () = cancel.cancelled() => None,
        };
        let status = self.end().await;
        output.map(|output| Finished { output, status })
    }

    /// Waits until the child itself has ended, without reaping it.
    async fn exited(&self) -> io::Result<()> {
        let options = WaitIdOptions::EXITED | WaitIdOptions::NOWAIT | WaitIdOptions::NOHANG;
        let Some(pid) = self.pid() else {
            return Ok(());
        };
        if waitid(WaitId::Pid(pid), options)?.is_some() {
            return Ok(());
        }
        match pidfd_open(pid, PidfdFlags::empty()) {
            Ok(pidfd) => {
                // SAFETY: `pidfd` is an open `OwnedFd` from `pidfd_open` and
                // remains owned and unmodified by `AsyncFd` until it drops.
                let async_fd =
                    unsafe { AsyncFd::register_with_interest(pidfd, Interest::READABLE) }
                        .map_err(|error| error.into_parts().1)?;
                loop {
                    let mut ready = async_fd.readable().await?;
                    if waitid(WaitId::Pid(pid), options)?.is_some() {
                        return Ok(());
                    }
                    ready.clear_ready();
                }
            }
            // Fallback for kernels, seccomp/LSM policies or FD pressure where
            // `pidfd_open` is unavailable.
            Err(
                Errno::NOSYS
                | Errno::PERM
                | Errno::INVAL
                | Errno::ACCESS
                | Errno::MFILE
                | Errno::NFILE,
            ) => {
                while waitid(WaitId::Pid(pid), options)?.is_none() {
                    time::sleep(EXIT_POLL).await;
                }
                Ok(())
            }
            Err(error) => Err(error.into()),
        }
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
        // The `TMPDIR` goes when `self` is dropped, after this.
        self.child.wait().await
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
}

/// For a job that is dropped (a panic); every other one calls
/// [`Subprocess::end`].
impl Drop for Subprocess {
    fn drop(&mut self) {
        self.kill();
    }
}

impl Cancel {
    /// A cancel, and what turns it on.
    #[must_use]
    pub fn new() -> (watch::Sender<bool>, Self) {
        let (sender, receiver) = watch::channel(false);
        (sender, Self(receiver))
    }

    /// One that never turns on.
    #[must_use]
    pub fn never() -> Self {
        Self::new().1
    }

    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        *self.0.borrow()
    }

    /// Completes once it turns on; never, once nothing can turn it on.
    async fn cancelled(&mut self) {
        if self.0.wait_for(|cancelled| *cancelled).await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

impl Tmp {
    /// A new directory only this user can open.
    fn create() -> io::Result<Self> {
        let path = env::temp_dir().join(format!("codec-{}", Id::generate()));
        DirBuilder::new().mode(0o700).create(&path)?;
        Ok(Self(path))
    }
}

impl Drop for Tmp {
    /// Removes the directory, a few times over while what is left of a group,
    /// killed but not yet gone, still writes in it.
    fn drop(&mut self) {
        let mut tries = 0;
        loop {
            match fs::remove_dir_all(&self.0) {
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
                    tracing::warn!(path = %self.0.display(), %error, "cannot remove a TMPDIR");
                    return;
                }
            }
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
