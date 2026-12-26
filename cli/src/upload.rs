//! `upload` (design/cli.md, "Upload"). One task reads and hashes the files,
//! another asks the server which ones it lacks, and several upload those, all
//! at once and with a bounded number of files between them.

use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    future, io,
    num::NonZeroUsize,
    path::{Path, PathBuf},
    pin::pin,
    process::ExitCode,
    sync::Arc,
    time::Duration,
};

use common::api::{self, ContentHash, ErrorEntry, ExistenceState};
use futures_util::future::try_join_all;
use globset::GlobSet;
use jiff::tz::TimeZone;
use tokio::{
    signal,
    sync::{Mutex, mpsc},
    task,
    time::{self, Instant, MissedTickBehavior},
};

use crate::{
    album::{Album, NotAdded},
    client::{self, Client, Sent, UploadError},
    commands::{self, Error},
    credentials::Credentials,
    files::{self, Content, Found, Search, Skip},
    output::{self, Progress},
    retry::{Patience, Server},
    watch::{self, Notice, Watch},
};

/// Uploads at once, unless the user says otherwise. Measured: photos fill any
/// link with 2, and small files still gain up to 8.
const CONCURRENCY: usize = 8;

/// The most hashes the server takes in one question.
const BATCH: usize = 1000;

/// How long a file waits for others to be asked about together.
const GATHER: Duration = Duration::from_millis(100);

/// How often the progress is redrawn.
const REDRAW: Duration = Duration::from_millis(500);

/// What a shell gives a command that Ctrl-C ended.
const INTERRUPTED: u8 = 130;

/// An `upload` command, as the user wrote it.
#[derive(Debug)]
pub(crate) struct Upload {
    pub(crate) paths: Vec<PathBuf>,
    pub(crate) recursive: bool,
    pub(crate) album: Option<String>,
    pub(crate) ignore: GlobSet,
    pub(crate) concurrency: Option<NonZeroUsize>,
    pub(crate) dry_run: bool,
    /// With `--watch`, how it knows of what arrives.
    pub(crate) watch: Option<Notice>,
}

/// A file with the hash of its content.
#[derive(Debug)]
struct Hashed {
    path: PathBuf,
    hash: ContentHash,
}

/// What happened to a file.
#[derive(Debug, Clone, Copy)]
enum Outcome<'a> {
    Uploaded,
    /// Only with `--dry-run`.
    WouldUpload,
    Present,
    InTrash,
    Skipped(Skip),
    Failed(&'a str),
    /// The run stopped before its turn.
    Left,
}

/// How many files had each outcome.
#[derive(Debug, Default)]
struct Counts {
    /// With `--dry-run`, the ones that would be.
    uploaded: u64,
    present: u64,
    in_trash: u64,
    skipped: u64,
    failed: u64,
    /// In the library, but not in the album.
    not_added: bool,
}

/// What is said of a run while it goes, and what is left to say.
#[derive(Debug)]
struct Report {
    counts: Counts,
    progress: Progress,
}

/// An upload under way.
#[derive(Debug)]
struct Uploading {
    server: Server,
    /// With `--watch`, files keep coming.
    is_endless: bool,
    /// None with `--dry-run`, which changes nothing.
    album: Option<Album>,
    dry_run: bool,
    /// The largest file the server takes.
    max_size: u64,
    /// The system's time zone, if it has one with a name.
    tz: Option<String>,
    sent: Arc<Sent>,
    report: RefCell<Report>,
    /// The contents being asked about or uploaded, each with its other copies,
    /// which wait for what happens to the first.
    in_progress: RefCell<HashMap<ContentHash, Vec<PathBuf>>>,
    /// With `--dry-run`, the contents the server lacks, to count their copies.
    planned: RefCell<HashSet<ContentHash>>,
}

impl Upload {
    /// Uploads what the server lacks, and says how it went in the exit code.
    ///
    /// # Errors
    ///
    /// When nothing could be tried, or the output cannot be written. A file
    /// that fails is only counted.
    pub(crate) async fn run(self) -> Result<ExitCode, Error> {
        if self.watch.is_some() {
            self.paths.iter().try_for_each(|path| watch::check(path))?;
        }
        let (credentials, source) = Credentials::in_use()?;
        let client = Client::with_key(&credentials, source)?;
        let is_endless = self.watch.is_some();
        let patience = if is_endless {
            Patience::Endless
        } else {
            Patience::Short
        };
        let server = Server::new(client, patience);
        let mut ended = pin!(ended(patience));
        let limits = tokio::select! {
            limits = limits(&server, patience) => limits?,
            () = &mut ended => return Ok(ended_code(patience)),
            () = server.on_outages(warn_outage) => return Ok(ExitCode::FAILURE),
        };
        commands::warn_older(&limits.version);
        let concurrency = concurrency(self.concurrency, limits.uploads_per_user);
        let search = Search {
            paths: self.paths,
            recursive: self.recursive,
            ignore: self.ignore,
            max_size: limits.max_upload_size,
            stopped: server.stopped().clone(),
        };
        let uploading = Uploading {
            server,
            is_endless,
            album: self.album.filter(|_| !self.dry_run).map(Album::new),
            dry_run: self.dry_run,
            max_size: limits.max_upload_size,
            tz: system_zone(),
            sent: Arc::default(),
            report: RefCell::new(Report {
                counts: Counts::default(),
                progress: Progress::new(),
            }),
            in_progress: RefCell::default(),
            planned: RefCell::default(),
        };
        let files: Files = match self.watch {
            Some(notice) => {
                let watch = Watch::new(search, notice)?;
                output::line(format!("Watching {}", watch.folder().display()))?;
                Box::new(move |take| watch.run(take))
            }
            None => Box::new(move |take| search.run(take)),
        };
        let finished = tokio::select! {
            result = uploading.all(files, concurrency) => {
                result?;
                true
            }
            () = ended => false,
            () = uploading.show_progress() => false,
            () = uploading.show_outages() => false,
        };
        uploading.say_what_is_left();
        let has_stopped = uploading.server.reason().is_some();
        let mut report = uploading.report.into_inner();
        report.progress.clear();
        output::line(report.counts.summary(if uploading.dry_run {
            "to upload"
        } else {
            "uploaded"
        }))?;
        let counts = report.counts;
        Ok(if !finished {
            ended_code(patience)
        } else if has_stopped || counts.failed > 0 || counts.not_added {
            ExitCode::FAILURE
        } else {
            ExitCode::SUCCESS
        })
    }
}

/// What finds the files, and gives them until it is told that no more are
/// wanted. Blocking.
type Files = Box<dyn FnOnce(&mut dyn FnMut(Found) -> bool) + Send>;

/// The server's version and limits. With `--watch` it is waited for, since it
/// may start later; without it, a wrong address is better known at once.
async fn limits(server: &Server, patience: Patience) -> Result<api::Server, Error> {
    if patience == Patience::Short {
        return Ok(server.client().server().await?);
    }
    let limits = server.ask(async |client| Ok(client.server().await?)).await;
    limits.map_err(|error| match error {
        UploadError::Client(error) => error.into(),
        error => Error::Stopped(server.reason().unwrap_or_else(|| error.to_string())),
    })
}

impl Uploading {
    async fn all(&self, files_of: Files, concurrency: usize) -> io::Result<()> {
        let (found, files) = mpsc::channel(BATCH);
        let (missing, uploads) = mpsc::channel(BATCH);
        let searching =
            task::spawn_blocking(move || files_of(&mut |file| found.blocking_send(file).is_ok()));
        let uploads = Mutex::new(uploads);
        tokio::try_join!(
            self.check(files, missing),
            try_join_all((0..concurrency).map(|_| self.upload(&uploads))),
        )?;
        searching.await.expect("the search does not panic");
        if let Some(album) = &self.album {
            self.check_added(album.add_waiting(&self.server).await);
        }
        Ok(())
    }

    /// Says why the run stopped, and what an earlier end left out of the album.
    fn say_what_is_left(&self) {
        if let Some(album) = &self.album {
            self.check_added(album.left());
        }
        if let Some(reason) = self.server.reason() {
            self.report.borrow_mut().progress.clear();
            output::error(format!("the upload stopped: {reason}"));
        }
    }

    /// Asks the server about the files as they come, many at a time, and passes
    /// on the ones it lacks.
    async fn check(
        &self,
        mut files: mpsc::Receiver<Found>,
        missing: mpsc::Sender<Hashed>,
    ) -> io::Result<()> {
        loop {
            self.add_when_idle().await;
            let Some(first) = files.recv().await else {
                return Ok(());
            };
            let mut batch = Vec::new();
            batch.extend(self.take(first)?);
            let until = Instant::now() + GATHER;
            while batch.len() < BATCH
                && let Ok(Some(file)) = time::timeout_at(until, files.recv()).await
            {
                batch.extend(self.take(file)?);
            }
            if batch.is_empty() {
                continue;
            }
            let hashes: Vec<_> = batch.iter().map(|file| file.hash.clone()).collect();
            let answers = self
                .server
                .ask(async |client| Ok(client.exists(hashes.clone()).await?))
                .await;
            let answers = match answers {
                Ok(answers) => answers,
                Err(error) => {
                    self.settle_all(&batch, &error)?;
                    continue;
                }
            };
            // Before the first upload, which would be in vain if the album is
            // refused.
            if let Some(album) = &self.album
                && answers.iter().any(|it| it.state != ExistenceState::InTrash)
                && let Err(error) = album.settle(&self.server).await
            {
                let name = album.name();
                self.server
                    .stopped()
                    .stop(format!("the album {name:?} cannot be used: {error}"));
                self.settle_all(&batch, &UploadError::Stopped)?;
                continue;
            }
            for (file, answer) in batch.into_iter().zip(answers) {
                match answer.state {
                    ExistenceState::Present => {
                        self.settle(&file, Outcome::Present)?;
                        self.add_to_album(answer.asset_id.as_deref()).await;
                    }
                    ExistenceState::InTrash => self.settle(&file, Outcome::InTrash)?,
                    ExistenceState::Missing if self.dry_run => {
                        self.settle(&file, Outcome::WouldUpload)?;
                    }
                    // It fails only when the uploads have ended with an error.
                    ExistenceState::Missing => drop(missing.send(file).await),
                }
            }
        }
    }

    /// The file to ask the server about, unless what happens to it is already
    /// known or depends on another with the same content.
    fn take(&self, Found { path, content }: Found) -> io::Result<Option<Hashed>> {
        let hash = match content {
            Content::Hashed(hash) => hash,
            Content::Skipped(skip) => {
                self.say(&path, Outcome::Skipped(skip))?;
                return Ok(None);
            }
            Content::Failed(error) => {
                let error = UploadError::File(error).to_string();
                self.say(&path, Outcome::Failed(&error))?;
                return Ok(None);
            }
            Content::NotRead => {
                self.say(&path, Outcome::Left)?;
                return Ok(None);
            }
        };
        if self.planned.borrow().contains(&hash) {
            self.say(&path, Outcome::Present)?;
            return Ok(None);
        }
        let mut in_progress = self.in_progress.borrow_mut();
        if let Some(copies) = in_progress.get_mut(&hash) {
            copies.push(path);
            return Ok(None);
        }
        in_progress.insert(hash.clone(), Vec::new());
        Ok(Some(Hashed { path, hash }))
    }

    /// Uploads files until there are no more.
    async fn upload(&self, files: &Mutex<mpsc::Receiver<Hashed>>) -> io::Result<()> {
        loop {
            let next = files.lock().await.recv().await;
            let Some(mut file) = next else {
                return Ok(());
            };
            while let Some(copy) = self.upload_one(file).await? {
                file = copy;
            }
        }
    }

    /// Uploads a file. If its content is no longer the one that was hashed,
    /// gives a copy of that one, to upload in its place.
    async fn upload_one(&self, file: Hashed) -> io::Result<Option<Hashed>> {
        let mut result = self.send(&file.path, &file.hash).await;
        let mut has_changed = false;
        if let Err(UploadError::Client(error)) = &result
            && error.code() == Some("asset.hash_mismatch")
        {
            match self.hash_again(&file.path).await {
                Content::Hashed(hash) => {
                    has_changed = hash != file.hash;
                    result = self.send(&file.path, &hash).await;
                }
                Content::Skipped(skip) => {
                    self.say(&file.path, Outcome::Skipped(skip))?;
                    return Ok(self.next_copy(file.hash));
                }
                Content::Failed(error) => result = Err(UploadError::File(error)),
                Content::NotRead => result = Err(UploadError::Stopped),
            }
        }
        let error = match &result {
            Err(error) => error.to_string(),
            Ok(_) => String::new(),
        };
        let (outcome, asset) = match &result {
            Ok(asset) => (Outcome::Uploaded, Some(asset.as_str())),
            Err(UploadError::Client(client::Error::Refused(entry))) => refused(entry, &error),
            Err(UploadError::Stopped) => (Outcome::Left, None),
            Err(_) => (Outcome::Failed(&error), None),
        };
        let is_of_the_file = has_changed || matches!(result, Err(UploadError::File(_)));
        let copy = if is_of_the_file {
            self.say(&file.path, outcome)?;
            self.next_copy(file.hash)
        } else {
            self.settle(&file, outcome)?;
            None
        };
        self.add_to_album(asset).await;
        self.add_when_idle().await;
        Ok(copy)
    }

    /// Sends a file, and gives the id of its asset.
    async fn send(&self, path: &Path, hash: &ContentHash) -> Result<String, UploadError> {
        self.server
            .ask(async |client| {
                let asset = client.upload(path, hash, self.tz.as_deref(), &self.sent);
                Ok(asset.await?.id)
            })
            .await
    }

    async fn hash_again(&self, path: &Path) -> Content {
        let (path, max_size) = (path.to_owned(), self.max_size);
        task::spawn_blocking(move || files::content(&path, max_size))
            .await
            .expect("reading a file does not panic")
    }

    /// Takes the place of the file that had this content for its next copy.
    fn next_copy(&self, hash: ContentHash) -> Option<Hashed> {
        let mut in_progress = self.in_progress.borrow_mut();
        let copy = in_progress.get_mut(&hash).and_then(Vec::pop);
        if copy.is_none() {
            in_progress.remove(&hash);
        }
        copy.map(|path| Hashed { path, hash })
    }

    /// Adds an asset of the library to the album, if there is one.
    async fn add_to_album(&self, asset: Option<&str>) {
        if let (Some(album), Some(asset)) = (&self.album, asset) {
            self.check_added(album.add(&self.server, asset).await);
        }
    }

    /// With `--watch` there is no end to add the last files at, so they go
    /// into the album whenever nothing else is on its way.
    async fn add_when_idle(&self) {
        if let Some(album) = &self.album
            && self.is_endless
            && self.in_progress.borrow().is_empty()
        {
            self.check_added(album.add_waiting(&self.server).await);
        }
    }

    fn check_added(&self, added: Result<(), NotAdded>) {
        if let Err(error) = added {
            let mut report = self.report.borrow_mut();
            report.counts.not_added = true;
            report.progress.clear();
            output::error(error);
        }
    }

    fn settle_all(&self, files: &[Hashed], error: &UploadError) -> io::Result<()> {
        let text = error.to_string();
        let outcome = match error {
            UploadError::Stopped => Outcome::Left,
            _ => Outcome::Failed(&text),
        };
        files.iter().try_for_each(|file| self.settle(file, outcome))
    }

    /// Says what happened to a file, and so to its copies.
    fn settle(&self, file: &Hashed, outcome: Outcome<'_>) -> io::Result<()> {
        let copies = self.in_progress.borrow_mut().remove(&file.hash);
        if matches!(outcome, Outcome::WouldUpload) {
            self.planned.borrow_mut().insert(file.hash.clone());
        }
        self.say(&file.path, outcome)?;
        let why = format!("the same content as {}, which failed", file.path.display());
        let outcome = match outcome {
            Outcome::Uploaded | Outcome::WouldUpload => Outcome::Present,
            Outcome::Failed(_) => Outcome::Failed(&why),
            outcome => outcome,
        };
        for copy in copies.unwrap_or_default() {
            self.say(&copy, outcome)?;
        }
        Ok(())
    }

    fn say(&self, path: &Path, outcome: Outcome<'_>) -> io::Result<()> {
        self.report.borrow_mut().say(path, outcome)
    }

    /// Says when the server is down or full, until the run ends.
    async fn show_outages(&self) {
        let tell = |reason: &str| {
            self.report.borrow_mut().progress.clear();
            warn_outage(reason);
        };
        self.server.on_outages(tell).await;
    }

    /// Redraws the progress until the run ends.
    async fn show_progress(&self) {
        let mut ticks = time::interval(REDRAW);
        ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            ticks.tick().await;
            let Report { counts, progress } = &mut *self.report.borrow_mut();
            progress.show(&format!(
                "Files done: {}, sent: {}",
                counts.total(),
                size(self.sent.bytes())
            ));
        }
    }
}

impl Report {
    /// Counts a file, and writes its line unless it was already present.
    fn say(&mut self, path: &Path, outcome: Outcome<'_>) -> io::Result<()> {
        let path = path.display();
        let counts = &mut self.counts;
        let (count, line) = match outcome {
            Outcome::Uploaded => (&mut counts.uploaded, format!("Uploaded: {path}")),
            Outcome::WouldUpload => (&mut counts.uploaded, format!("Would upload: {path}")),
            Outcome::InTrash => (&mut counts.in_trash, format!("In the trash: {path}")),
            Outcome::Skipped(why) => (&mut counts.skipped, format!("Skipped: {path}: {why}")),
            Outcome::Present => {
                counts.present += 1;
                return Ok(());
            }
            // Said once, when the run ends.
            Outcome::Left => {
                counts.failed += 1;
                return Ok(());
            }
            Outcome::Failed(why) => {
                counts.failed += 1;
                self.progress.clear();
                output::error(format!("{path}: {why}"));
                return Ok(());
            }
        };
        *count += 1;
        self.progress.clear();
        output::line(line)
    }
}

impl Counts {
    fn total(&self) -> u64 {
        self.uploaded + self.present + self.in_trash + self.skipped + self.failed
    }

    fn summary(&self, uploaded: &str) -> String {
        format!(
            "{} {uploaded}, {} already present, {} in the trash, {} skipped, {} failed",
            self.uploaded, self.present, self.in_trash, self.skipped, self.failed
        )
    }
}

/// What an upload the server refused means for its file, and the asset that
/// already has its content.
fn refused<'a>(entry: &'a ErrorEntry, error: &'a str) -> (Outcome<'a>, Option<&'a str>) {
    let outcome = match entry.code.as_str() {
        "asset.duplicate" => return (Outcome::Present, entry.asset_id.as_deref()),
        "asset.duplicate_in_trash" => Outcome::InTrash,
        "asset.unsupported_format" => Outcome::Skipped(Skip::Unsupported),
        "asset.too_large" => Outcome::Skipped(Skip::TooLarge),
        "asset.too_many_pixels" => Outcome::Skipped(Skip::TooManyPixels),
        _ => Outcome::Failed(error),
    };
    (outcome, None)
}

/// How many files to upload at once: what the user asks for, up to what the
/// server lets them.
fn concurrency(asked: Option<NonZeroUsize>, limit: u32) -> usize {
    let limit = usize::try_from(limit).unwrap_or(usize::MAX).max(1);
    match asked.map(NonZeroUsize::get) {
        None => CONCURRENCY.min(limit),
        Some(asked) if asked > limit => {
            output::warning(format!(
                "the server takes {limit} uploads at once from each user, so --concurrency is {limit}"
            ));
            limit
        }
        Some(asked) => asked,
    }
}

/// The system's time zone, or `TZ`, by its IANA name.
fn system_zone() -> Option<String> {
    let zone = TimeZone::system();
    if zone.is_unknown() {
        return None;
    }
    zone.iana_name().map(ToOwned::to_owned)
}

fn warn_outage(reason: &str) {
    output::warning(format!("{reason}. The upload goes on as soon as it can"));
}

/// Ends when the user presses Ctrl-C and, with `--watch`, on `SIGTERM` too.
async fn ended(patience: Patience) {
    let terminated = async {
        match patience {
            Patience::Short => future::pending().await,
            Patience::Endless => terminated().await,
        }
    };
    tokio::select! {
        // When it cannot be listened to, it ends the program by itself.
        Ok(()) = signal::ctrl_c() => {}
        () = terminated => {}
    }
}

#[cfg(unix)]
async fn terminated() {
    if let Ok(mut terminate) = signal::unix::signal(signal::unix::SignalKind::terminate()) {
        terminate.recv().await;
    } else {
        future::pending::<()>().await;
    }
}

#[cfg(not(unix))]
async fn terminated() {
    future::pending().await
}

/// `--watch` has no other end.
fn ended_code(patience: Patience) -> ExitCode {
    match patience {
        Patience::Short => INTERRUPTED.into(),
        Patience::Endless => ExitCode::SUCCESS,
    }
}

/// A number of bytes, short.
fn size(bytes: u64) -> String {
    const UNITS: [(&str, u64); 3] = [("GB", 1_000_000_000), ("MB", 1_000_000), ("kB", 1000)];
    let (unit, divisor) = UNITS
        .into_iter()
        .find(|(_, divisor)| bytes >= *divisor)
        .unwrap_or(("kB", 1000));
    let tenths = bytes / (divisor / 10);
    format!("{}.{} {unit}", tenths / 10, tenths % 10)
}
