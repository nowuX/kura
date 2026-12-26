//! `--watch` (design/cli.md, "Watch"): the files of a folder, and then the
//! ones that arrive or change, each once it stops changing.
//!
//! What the system tells only says where to look again: what is there is then
//! decided with the rules of any other upload.

use std::{
    collections::{BTreeSet, HashMap, HashSet},
    fs::{self, Metadata},
    io, mem,
    path::{self, Path, PathBuf},
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant, SystemTime},
};

use notify::{
    Config, ErrorKind, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher, WatcherKind,
    event::{AccessKind, AccessMode},
};

use crate::files::{Content, Enough, Found, Search, Visited};

/// How long a file must stay the same before it is read: it may still be being
/// copied.
const QUIET: Duration = Duration::from_secs(5);

/// How often there is a look at what changed.
const TICK: Duration = Duration::from_secs(1);

/// The most changed paths to remember, before looking at the whole folder.
const MAX_CHANGED: usize = 10_000;

/// Why a folder cannot be watched.
#[derive(Debug, thiserror::Error)]
#[error("cannot watch {folder}: {reason}")]
pub(crate) struct Error {
    folder: String,
    reason: String,
}

/// How to know that something changed.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Notice {
    /// The system tells.
    Events,
    /// Looking at the whole folder every so often.
    Poll(Duration),
}

/// A folder being watched.
#[derive(Debug)]
pub(crate) struct Watch {
    folder: PathBuf,
    search: Search,
    source: Source,
    files: Files,
    /// The paths that cannot be read, already told.
    unreadable: HashSet<PathBuf>,
    quiet: Duration,
    tick: Duration,
}

/// What is known of the files.
#[derive(Debug, Default)]
struct Files {
    /// The ones already given, as they were then. What is deleted stays: a
    /// network share that goes away and comes back is not read again.
    given: HashMap<PathBuf, Stamp>,
    /// The ones that may still be changing, and since when they have not.
    settling: HashMap<PathBuf, (Stamp, Instant)>,
}

/// What changes in a file when its content does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Stamp {
    size: u64,
    modified: Option<SystemTime>,
}

#[derive(Debug)]
enum Source {
    Events(Events),
    Poll { every: Duration, next: Instant },
}

/// What the system tells.
#[derive(Debug)]
struct Events {
    watcher: RecommendedWatcher,
    changes: Arc<Mutex<Changes>>,
    /// What the folder was at first.
    identity: Identity,
}

/// What changed since the last look.
#[derive(Debug, Default)]
struct Changes {
    paths: BTreeSet<PathBuf>,
    /// The system lost count, so anything may have.
    anything: bool,
}

/// Checks that `folder` is one.
///
/// # Errors
///
/// When it is not, or cannot be read.
pub(crate) fn check(folder: &Path) -> Result<(), Error> {
    match fs::metadata(folder) {
        Ok(metadata) if metadata.is_dir() => Ok(()),
        Ok(_) => Err(Error::new(folder, "it is not a folder")),
        Err(error) => Err(Error::new(folder, error.to_string())),
    }
}

impl Error {
    fn new(folder: &Path, reason: impl Into<String>) -> Self {
        Self {
            folder: folder.display().to_string(),
            reason: reason.into(),
        }
    }

    fn of(folder: &Path, error: notify::Error) -> Self {
        let reason = match error.kind {
            ErrorKind::MaxFilesWatch => "this system does not let a user watch more folders. \
                Raise fs.inotify.max_user_watches, or use --poll"
                .to_owned(),
            ErrorKind::Io(error) => error.to_string(),
            _ => error.to_string(),
        };
        Self::new(folder, reason)
    }
}

impl Watch {
    /// Watches the only path of `search`, a folder.
    ///
    /// # Errors
    ///
    /// When the system cannot tell what changes in it.
    pub(crate) fn new(search: Search, notice: Notice) -> Result<Self, Error> {
        let folder = search.paths.first().cloned().unwrap_or_default();
        let source = match notice {
            Notice::Events => Source::Events(Events::new(&folder, &search)?),
            Notice::Poll(every) => Source::Poll {
                every,
                next: Instant::now(),
            },
        };
        Ok(Self {
            folder,
            search,
            source,
            files: Files::default(),
            unreadable: HashSet::new(),
            quiet: QUIET,
            tick: TICK,
        })
    }

    pub(crate) fn folder(&self) -> &Path {
        &self.folder
    }

    /// Gives every file to `take`, and then the ones that arrive or change,
    /// until it answers that it wants no more or the run stops. Blocking.
    pub(crate) fn run(mut self, take: &mut dyn FnMut(Found) -> bool) {
        // One that is no longer wanted says so, whatever is being done.
        let _ = self.give(&mut |path, content| {
            if take(Found { path, content }) {
                Ok(())
            } else {
                Err(Enough)
            }
        });
    }

    fn give(
        &mut self,
        give: &mut impl FnMut(PathBuf, Content) -> Result<(), Enough>,
    ) -> Result<(), Enough> {
        while !self.search.stopped.is_stopped() {
            match self.source.changed(&self.folder) {
                Ok(paths) => {
                    for path in paths {
                        self.look(&path, give)?;
                    }
                }
                Err(error) => self.search.stopped.stop(error.to_string()),
            }
            for path in self.files.unchanged_for(self.quiet) {
                if let Some(metadata) = self.files.settle(&path) {
                    let content = self.search.content(&path, &metadata);
                    give(path, content)?;
                }
            }
            thread::sleep(self.tick);
        }
        for (path, _) in self.files.settling.drain() {
            give(path, Content::NotRead)?;
        }
        Ok(())
    }

    /// Looks at a file, or at every file of a folder, for the ones that
    /// changed. Gives what cannot be read, once.
    fn look(
        &mut self,
        path: &Path,
        give: &mut impl FnMut(PathBuf, Content) -> Result<(), Enough>,
    ) -> Result<(), Enough> {
        if path != self.folder {
            if !self.search.reaches(&self.folder, path) {
                return Ok(());
            }
            match fs::symlink_metadata(path) {
                Ok(metadata) if metadata.is_dir() && self.search.recursive => {}
                Ok(metadata) if metadata.is_file() => {
                    self.files.notice(path.to_owned(), &metadata);
                    return Ok(());
                }
                // Among others, deleted or renamed, which changes nothing on
                // the server.
                _ => return Ok(()),
            }
        }
        let mut failed = Vec::new();
        self.search
            .walk(&self.folder, path, &mut |visited| {
                match visited {
                    Visited::Folder(folder) => {
                        if let Source::Events(events) = &mut self.source
                            && let Err(error) = events.watch(folder)
                        {
                            self.search.stopped.stop(error.to_string());
                            return Err(Enough);
                        }
                    }
                    Visited::File(path, metadata) => self.files.notice(path, &metadata),
                    Visited::Failed(path, error) => {
                        // Deleted while it looked.
                        if error.kind() != io::ErrorKind::NotFound || path == self.folder {
                            failed.push((path, error));
                        }
                    }
                }
                Ok(())
            })
            // It stopped the run, which ends by itself.
            .unwrap_or_default();
        let told: HashSet<_> = self
            .unreadable
            .extract_if(|told| told.starts_with(path))
            .collect();
        for (path, error) in failed {
            self.unreadable.insert(path.clone());
            if !told.contains(&path) {
                give(path, Content::Failed(error))?;
            }
        }
        Ok(())
    }
}

impl Files {
    /// Starts to wait for a file, if it is new or has changed.
    fn notice(&mut self, path: PathBuf, metadata: &Metadata) {
        let stamp = Stamp::of(metadata);
        if self.given.get(&path) == Some(&stamp) {
            self.settling.remove(&path);
        } else if self.settling.get(&path).map(|(stamp, _)| stamp) != Some(&stamp) {
            self.settling.insert(path, (stamp, Instant::now()));
        }
    }

    /// The files that were the same for that long, as far as it was told.
    fn unchanged_for(&self, quiet: Duration) -> BTreeSet<PathBuf> {
        self.settling
            .iter()
            .filter(|(_, (_, since))| since.elapsed() >= quiet)
            .map(|(path, _)| path.clone())
            .collect()
    }

    /// Ends the wait for a file, unless it did change or is no longer there.
    fn settle(&mut self, path: &Path) -> Option<Metadata> {
        let (waited, _) = self.settling.remove(path)?;
        let metadata = fs::symlink_metadata(path).ok().filter(Metadata::is_file)?;
        if Stamp::of(&metadata) != waited {
            self.notice(path.to_owned(), &metadata);
            return None;
        }
        // As it was before it is read: a change from now on is another one.
        self.given.insert(path.to_owned(), waited);
        Some(metadata)
    }
}

impl Stamp {
    fn of(metadata: &Metadata) -> Self {
        Self {
            size: metadata.len(),
            modified: metadata.modified().ok(),
        }
    }
}

impl Source {
    /// Where to look now: at first, the whole folder.
    fn changed(&mut self, folder: &Path) -> Result<BTreeSet<PathBuf>, Error> {
        let is_everything = match self {
            Self::Events(events) => {
                if identity(folder).ok() != Some(events.identity) {
                    return Err(Error::new(folder, "it was deleted, moved or unmounted"));
                }
                let changes = mem::take(&mut *events.changes.lock().expect("lock poisoned"));
                if !changes.anything {
                    return Ok(changes.paths);
                }
                true
            }
            Self::Poll { every, next } => {
                let is_time = *next <= Instant::now();
                if is_time {
                    *next = Instant::now() + *every;
                }
                is_time
            }
        };
        let everything = is_everything.then(|| folder.to_owned());
        Ok(everything.into_iter().collect())
    }
}

impl Events {
    fn new(folder: &Path, search: &Search) -> Result<Self, Error> {
        let because = |error: io::Error| Error::new(folder, error.to_string());
        let changes = Arc::new(Mutex::new(Changes {
            anything: true,
            ..Changes::default()
        }));
        // The paths come from one of these, whatever way the folder was
        // written: the second in macOS.
        let roots = [path::absolute(folder), fs::canonicalize(folder)];
        let [absolute, canonical] = roots.map(|root| root.map_err(because));
        let roots = [absolute?, canonical?];
        let handler = {
            let (changes, folder) = (Arc::clone(&changes), folder.to_owned());
            move |event| {
                let mut changes = changes.lock().expect("lock poisoned");
                changes.add(event, &roots, &folder);
            }
        };
        let config = Config::default().with_follow_symlinks(false);
        let identity = identity(folder).map_err(because)?;
        let mut watcher =
            RecommendedWatcher::new(handler, config).map_err(|error| Error::of(folder, error))?;
        let mode = if search.recursive && !Self::is_by_folder() {
            RecursiveMode::Recursive
        } else {
            RecursiveMode::NonRecursive
        };
        watcher
            .watch(folder, mode)
            .map_err(|error| Error::of(folder, error))?;
        Ok(Self {
            watcher,
            changes,
            identity,
        })
    }

    /// Whether the system watches single folders. Each is then watched before
    /// it is read, so that nothing that arrives in between is missed, and the
    /// ones to leave out are not watched.
    fn is_by_folder() -> bool {
        RecommendedWatcher::kind() == WatcherKind::Inotify
    }

    /// Watches a folder that is about to be read.
    fn watch(&mut self, folder: &Path) -> Result<(), Error> {
        if !Self::is_by_folder() {
            return Ok(());
        }
        match self.watcher.watch(folder, RecursiveMode::NonRecursive) {
            Err(error) if !is_of_the_folder(&error) => Err(Error::of(folder, error)),
            // Reading it says what is wrong with it.
            _ => Ok(()),
        }
    }
}

/// Whether a folder cannot be watched because it cannot be read either.
fn is_of_the_folder(error: &notify::Error) -> bool {
    match &error.kind {
        ErrorKind::PathNotFound => true,
        ErrorKind::Io(error) => matches!(
            error.kind(),
            io::ErrorKind::NotFound
                | io::ErrorKind::PermissionDenied
                | io::ErrorKind::NotADirectory
        ),
        _ => false,
    }
}

impl Changes {
    /// Adds what the system told of one of the `roots`, which are `folder`.
    fn add(&mut self, event: notify::Result<Event>, roots: &[PathBuf], folder: &Path) {
        let Ok(event) = event else {
            self.anything = true;
            return;
        };
        self.anything |= event.need_rescan();
        // Reading a file or a folder is told too.
        if let EventKind::Access(access) = event.kind
            && access != AccessKind::Close(AccessMode::Write)
        {
            return;
        }
        for path in event.paths {
            match roots.iter().find_map(|root| path.strip_prefix(root).ok()) {
                Some(path) if path.as_os_str().is_empty() => self.anything = true,
                Some(path) => {
                    self.paths.insert(folder.join(path));
                }
                None => self.anything = true,
            }
        }
        if self.anything || self.paths.len() > MAX_CHANGED {
            self.paths.clear();
            self.anything = true;
        }
    }
}

/// What tells a folder from another one at the same path.
#[cfg(unix)]
type Identity = (u64, u64);

#[cfg(unix)]
fn identity(folder: &Path) -> io::Result<Identity> {
    use std::os::unix::fs::MetadataExt;

    let metadata = fs::metadata(folder)?;
    Ok((metadata.dev(), metadata.ino()))
}

/// Nothing does here without `unsafe`: only that there is one.
#[cfg(not(unix))]
type Identity = ();

#[cfg(not(unix))]
fn identity(folder: &Path) -> io::Result<Identity> {
    fs::metadata(folder).map(drop)
}

#[cfg(test)]
mod tests {
    use std::{
        env, process,
        sync::{
            atomic::{AtomicU32, Ordering},
            mpsc::{self, Receiver},
        },
        thread::JoinHandle,
    };

    use super::*;
    use crate::{files, retry::Stopped};

    const QUIET: Duration = Duration::from_millis(400);

    /// Every how much it looks without events.
    const POLL: Notice = Notice::Poll(Duration::from_millis(100));

    const PHOTO: &[u8] = include_bytes!("../../backend/common/tests/fixtures/plain.jpg");

    /// A folder being watched, and what it gives.
    struct Watched {
        folder: PathBuf,
        stopped: Stopped,
        found: Receiver<Found>,
        running: Option<JoinHandle<()>>,
    }

    fn new_folder() -> PathBuf {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let folder = env::temp_dir().join(format!("kura-watch-{}-{count}", process::id()));
        fs::create_dir_all(&folder).expect("a folder");
        folder
    }

    fn photo(seed: u8) -> Vec<u8> {
        [PHOTO, &[seed]].concat()
    }

    impl Watched {
        fn new(folder: PathBuf, notice: Notice) -> Self {
            Self::with(folder, notice, |_| {})
        }

        fn with(folder: PathBuf, notice: Notice, change: impl FnOnce(&mut Search)) -> Self {
            let stopped = Stopped::new();
            let mut search = Search {
                paths: vec![folder.clone()],
                recursive: false,
                ignore: files::ignoring(&[]).expect("patterns"),
                max_size: 1 << 20,
                stopped: stopped.clone(),
            };
            change(&mut search);
            let watch = Watch {
                quiet: QUIET,
                tick: Duration::from_millis(10),
                ..Watch::new(search, notice).expect("a watch")
            };
            let (sender, found) = mpsc::channel();
            let running = thread::spawn(move || {
                watch.run(&mut |file| sender.send(file).is_ok());
            });
            Self {
                folder,
                stopped,
                found,
                running: Some(running),
            }
        }

        fn write(&self, path: &str, content: &[u8]) {
            let path = self.folder.join(path);
            fs::create_dir_all(path.parent().expect("a folder")).expect("the folder");
            fs::write(path, content).expect("the file");
        }

        /// The next file it gives, relative to the folder.
        fn next(&self) -> (String, Content) {
            let Found { path, content } = self
                .found
                .recv_timeout(Duration::from_secs(20))
                .expect("a file");
            let path = path.strip_prefix(&self.folder).expect("in the folder");
            let path = path.to_str().expect("text").replace('\\', "/");
            (path, content)
        }

        fn expect(&self, path: &str, content: &[u8]) {
            let (found, read) = self.next();
            assert_eq!(found, path);
            let hash = blake3::hash(content).into();
            assert!(
                matches!(&read, Content::Hashed(it) if *it == hash),
                "{path}: {read:?}"
            );
        }

        fn expect_nothing(&self) {
            let found = self.found.recv_timeout(QUIET * 3);
            assert!(found.is_err(), "{found:?}");
        }
    }

    impl Drop for Watched {
        fn drop(&mut self) {
            self.stopped.stop("the test ended".to_owned());
            let ended = self.running.take().expect("it runs").join();
            let _ = fs::remove_dir_all(&self.folder);
            assert!(ended.is_ok() || thread::panicking(), "it panicked");
        }
    }

    #[test]
    fn a_file_is_given_once_it_is_whole() {
        for notice in [Notice::Events, POLL] {
            let watched = Watched::new(new_folder(), notice);
            let whole = PHOTO.repeat(8);
            for end in 1..=8 {
                watched.write("slow.jpg", &whole[..PHOTO.len() * end]);
                thread::sleep(QUIET / 4);
            }
            watched.expect("slow.jpg", &whole);
            watched.expect_nothing();
        }
    }

    #[test]
    fn a_changed_file_is_given_again_and_a_deleted_or_renamed_one_is_not() {
        for notice in [Notice::Events, POLL] {
            let folder = new_folder();
            fs::write(folder.join("a.jpg"), photo(1)).expect("the file");
            let watched = Watched::new(folder, notice);
            watched.expect("a.jpg", &photo(1));
            watched.write("a.jpg", &[&photo(1)[..], b"more"].concat());
            watched.expect("a.jpg", &[&photo(1)[..], b"more"].concat());

            // Gone before it is read, for whoever moves it elsewhere.
            watched.write("b.jpg", &photo(2));
            fs::remove_file(watched.folder.join("b.jpg")).expect("deleted");
            fs::remove_file(watched.folder.join("a.jpg")).expect("deleted");
            watched.expect_nothing();

            // As many programs save: whole, under its name at last.
            watched.write(".c.jpg.part", &photo(3));
            let [from, to] = [".c.jpg.part", "c.jpg"].map(|name| watched.folder.join(name));
            fs::rename(from, to).expect("renamed");
            watched.expect("c.jpg", &photo(3));
            watched.expect_nothing();
        }
    }

    #[test]
    fn new_folders_are_followed_only_when_asked() {
        for notice in [Notice::Events, POLL] {
            for recursive in [true, false] {
                let ignore = ["out", "*.edit.jpg"].map(ToOwned::to_owned);
                let watched = Watched::with(new_folder(), notice, |search| {
                    search.recursive = recursive;
                    search.ignore = files::ignoring(&ignore).expect("patterns");
                });
                watched.write("top.jpg", &photo(0));
                watched.expect("top.jpg", &photo(0));
                for (path, seed) in [
                    (".hidden/a.jpg", 1),
                    ("2025/.b.jpg", 2),
                    ("2025/may/c.edit.jpg", 3),
                    ("2025/may/d.jpg", 4),
                    ("out/e.jpg", 5),
                ] {
                    watched.write(path, &photo(seed));
                }
                if recursive {
                    watched.expect("2025/may/d.jpg", &photo(4));
                    watched.write("2025/may/f.jpg", &photo(6));
                    watched.expect("2025/may/f.jpg", &photo(6));
                }
                watched.expect_nothing();
            }
        }
    }

    #[test]
    fn a_tree_that_grows_fast_is_read_whole() {
        const FOLDERS: u8 = 200;
        let watched = Watched::with(new_folder(), Notice::Events, |it| it.recursive = true);
        for seed in 0..FOLDERS {
            watched.write(&format!("{seed}/in/deep/photo.jpg"), &photo(seed));
        }
        let found: HashSet<_> = (0..FOLDERS).map(|_| watched.next().0).collect();
        assert_eq!(found.len(), usize::from(FOLDERS));
        watched.expect_nothing();
    }

    #[test]
    fn a_file_that_is_skipped_is_not_given_again() {
        let watched = Watched::new(new_folder(), POLL);
        watched.write("notes.txt", b"text");
        let (path, content) = watched.next();
        assert_eq!(path, "notes.txt");
        assert!(matches!(content, Content::Skipped(_)), "{content:?}");
        watched.expect_nothing();
    }

    #[test]
    fn what_was_not_read_when_the_run_stops_is_said() {
        let folder = new_folder();
        fs::write(folder.join("a.jpg"), photo(1)).expect("the file");
        let watched = Watched::new(folder, Notice::Events);
        thread::sleep(QUIET / 4);
        watched.stopped.stop("a reason".to_owned());
        let (path, content) = watched.next();
        assert_eq!(path, "a.jpg");
        assert!(matches!(content, Content::NotRead), "{content:?}");
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_that_goes_away_stops_the_run() {
        let watched = Watched::new(new_folder(), Notice::Events);
        watched.write("a.jpg", &photo(1));
        watched.expect("a.jpg", &photo(1));
        let elsewhere = new_folder();
        fs::rename(&watched.folder, elsewhere.join("moved")).expect("moved");
        // Another one in its place is not the one it watches.
        fs::create_dir(&watched.folder).expect("a folder");
        let end = watched.found.recv_timeout(Duration::from_secs(20));
        assert!(end.is_err(), "{end:?}");
        assert!(watched.stopped.is_stopped(), "it goes on");
        fs::remove_dir_all(elsewhere).expect("deleted");
    }

    #[cfg(unix)]
    #[test]
    fn without_events_a_folder_that_goes_away_is_waited_for() {
        let watched = Watched::new(new_folder(), POLL);
        watched.write("a.jpg", &photo(1));
        watched.expect("a.jpg", &photo(1));
        let elsewhere = new_folder();
        for seed in [2, 3] {
            let away = elsewhere.join("away");
            fs::rename(&watched.folder, &away).expect("moved");
            let (path, content) = watched.next();
            assert_eq!(path, "");
            assert!(matches!(content, Content::Failed(_)), "{content:?}");
            watched.expect_nothing();
            fs::rename(&away, &watched.folder).expect("moved");
            watched.write("b.jpg", &photo(seed));
            watched.expect("b.jpg", &photo(seed));
        }
        watched.expect_nothing();
        fs::remove_dir_all(elsewhere).expect("deleted");
    }
}
