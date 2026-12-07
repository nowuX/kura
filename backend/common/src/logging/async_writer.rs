//! Non-blocking log writer that formats each event in a caller-owned buffer
//! and ships complete lines over a bounded channel to a background writer
//! thread. When the channel fills, lines are dropped and counted rather than
//! stalling request or worker threads.

use std::{
    io::{self, BufWriter, Write},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TrySendError},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use tracing_subscriber::fmt::MakeWriter;

/// Number of formatted log entries buffered before new entries are dropped.
const DEFAULT_CAPACITY: usize = 8192;
/// Initial buffer size for formatting one log entry.
const EVENT_BUF_CAPACITY: usize = 256;
/// Buffer size for batching writes on the background thread.
const WRITER_BUF_CAPACITY: usize = 64 * 1024;
/// Maximum queued entries drained before flushing and reporting any drops,
/// so a continuous flood still flushes output and surfaces drop warnings.
const MAX_DRAIN_BATCH: usize = 1024;
/// How long shutdown waits for queued entries to be written; past it, a
/// stalled output loses them instead of holding the process at exit.
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(1);
/// How often shutdown retries a full queue.
const SHUTDOWN_RETRY: Duration = Duration::from_millis(1);

#[derive(Debug)]
enum Message {
    Line(Vec<u8>),
    Shutdown,
}

/// [`MakeWriter`] implementation that sends formatted events to a background
/// thread without blocking callers.
#[derive(Debug)]
pub(super) struct AsyncMakeWriter {
    sender: SyncSender<Message>,
    dropped: Arc<AtomicU64>,
}

/// Per-event buffer flushed into the bounded channel when dropped.
#[derive(Debug)]
pub(super) struct EventWriter<'a> {
    sender: &'a SyncSender<Message>,
    dropped: &'a AtomicU64,
    buffer: Vec<u8>,
}

/// Keeps the background writer thread alive until dropped, then flushes the
/// queued log entries and joins the thread, waiting at most
/// [`SHUTDOWN_TIMEOUT`].
#[derive(Debug)]
pub(super) struct Guard {
    sender: SyncSender<Message>,
    dropped: Arc<AtomicU64>,
    /// Disconnects when the writer thread ends.
    done: Receiver<()>,
    thread: Option<JoinHandle<()>>,
}

/// Starts the background writer thread for `writer` using the default queue
/// capacity.
pub(super) fn start<W: Write + Send + 'static>(writer: W) -> (AsyncMakeWriter, Guard) {
    start_with_capacity(writer, DEFAULT_CAPACITY)
}

fn start_with_capacity<W: Write + Send + 'static>(
    writer: W,
    capacity: usize,
) -> (AsyncMakeWriter, Guard) {
    let (sender, receiver) = mpsc::sync_channel(capacity);
    let dropped = Arc::new(AtomicU64::new(0));
    let thread_dropped = Arc::clone(&dropped);
    let (done_sender, done) = mpsc::channel::<()>();
    let handle = thread::Builder::new()
        .name("kura-log".to_owned())
        .spawn(move || {
            let _done = done_sender;
            run(receiver, &thread_dropped, writer, capacity);
        })
        .expect("starting the background log writer thread");
    (
        AsyncMakeWriter {
            sender: sender.clone(),
            dropped: Arc::clone(&dropped),
        },
        Guard {
            sender,
            dropped,
            done,
            thread: Some(handle),
        },
    )
}

#[cfg(test)]
impl AsyncMakeWriter {
    pub(super) fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
}

impl<'a> MakeWriter<'a> for AsyncMakeWriter {
    type Writer = EventWriter<'a>;

    fn make_writer(&'a self) -> Self::Writer {
        EventWriter {
            sender: &self.sender,
            dropped: &self.dropped,
            buffer: Vec::with_capacity(EVENT_BUF_CAPACITY),
        }
    }
}

impl Write for EventWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.buffer.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for EventWriter<'_> {
    fn drop(&mut self) {
        if self.buffer.is_empty() {
            return;
        }
        let line = std::mem::take(&mut self.buffer);
        if self.sender.try_send(Message::Line(line)).is_err() {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        let deadline = Instant::now() + SHUTDOWN_TIMEOUT;
        let mut message = Message::Shutdown;
        while let Err(TrySendError::Full(back)) = self.sender.try_send(message) {
            if Instant::now() >= deadline {
                break;
            }
            message = back;
            thread::sleep(SHUTDOWN_RETRY);
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        let stalled = matches!(
            self.done.recv_timeout(remaining),
            Err(RecvTimeoutError::Timeout)
        );
        // A stalled output may be stderr too, and writing to it would block:
        // the queued entries are then lost without a report.
        if stalled {
            return;
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        // Entries lost after the writer thread stopped reporting them.
        let lost = self.dropped.swap(0, Ordering::Relaxed);
        if lost > 0 {
            let _ = writeln!(
                io::stderr(),
                "WARN async-logging: dropped {lost} log entries"
            );
        }
    }
}

fn flush_dropped<W: Write>(out: &mut BufWriter<W>, dropped: &AtomicU64) -> io::Result<()> {
    let lost = dropped.swap(0, Ordering::Relaxed);
    if lost > 0 {
        writeln!(out, "WARN async-logging: dropped {lost} log entries")?;
    }
    Ok(())
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "moving the receiver ensures it drops immediately on write failure"
)]
fn run<W: Write>(receiver: Receiver<Message>, dropped: &AtomicU64, writer: W, capacity: usize) {
    let mut out = BufWriter::with_capacity(WRITER_BUF_CAPACITY, writer);
    while let Ok(first) = receiver.recv() {
        let mut shutdown = false;
        match first {
            Message::Line(bytes) => {
                if out.write_all(&bytes).is_err() {
                    return;
                }
            }
            Message::Shutdown => shutdown = true,
        }
        if !shutdown {
            let mut drained = 1_usize;
            while drained < MAX_DRAIN_BATCH
                && let Ok(next) = receiver.try_recv()
            {
                match next {
                    Message::Line(bytes) => {
                        if out.write_all(&bytes).is_err() {
                            return;
                        }
                        drained += 1;
                    }
                    Message::Shutdown => {
                        shutdown = true;
                        break;
                    }
                }
            }
        }
        if shutdown {
            // Entries sent while shutting down, at most one full queue.
            for next in receiver.try_iter().take(capacity) {
                if let Message::Line(bytes) = next
                    && out.write_all(&bytes).is_err()
                {
                    return;
                }
            }
            let _ = flush_dropped(&mut out, dropped);
            let _ = out.flush();
            return;
        }
        if flush_dropped(&mut out, dropped).is_err() || out.flush().is_err() {
            return;
        }
    }
    let _ = flush_dropped(&mut out, dropped);
    let _ = out.flush();
}

#[cfg(test)]
mod tests {
    use std::{
        collections::BTreeSet,
        sync::{Condvar, Mutex, PoisonError},
        time::Duration,
    };

    use super::*;

    #[derive(Clone, Default)]
    struct SharedSink(Arc<Mutex<Vec<u8>>>);

    impl SharedSink {
        fn into_string(self) -> String {
            let bytes = self
                .0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
            String::from_utf8(bytes).expect("log output is valid UTF-8")
        }
    }

    impl Write for SharedSink {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[derive(Default)]
    struct BlockingState {
        entered_first_write: bool,
        release: bool,
        written: Vec<u8>,
    }

    #[derive(Clone, Default)]
    struct BlockingSink(Arc<(Mutex<BlockingState>, Condvar)>);

    impl BlockingSink {
        fn wait_until_blocked(&self) {
            let (lock, cvar) = &*self.0;
            let mut state = lock.lock().unwrap_or_else(PoisonError::into_inner);
            while !state.entered_first_write {
                state = cvar.wait(state).unwrap_or_else(PoisonError::into_inner);
            }
        }

        fn release(&self) {
            let (lock, cvar) = &*self.0;
            let mut state = lock.lock().unwrap_or_else(PoisonError::into_inner);
            state.release = true;
            cvar.notify_all();
        }

        fn written_string(&self) -> String {
            let (lock, _) = &*self.0;
            let bytes = lock
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .written
                .clone();
            String::from_utf8(bytes).expect("log output is valid UTF-8")
        }
    }

    impl Write for BlockingSink {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let (lock, cvar) = &*self.0;
            let mut state = lock.lock().unwrap_or_else(PoisonError::into_inner);
            if !state.entered_first_write {
                state.entered_first_write = true;
                cvar.notify_all();
                while !state.release {
                    state = cvar.wait(state).unwrap_or_else(PoisonError::into_inner);
                }
            }
            state.written.extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    struct BrokenSink;

    impl Write for BrokenSink {
        fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
            Err(io::Error::new(io::ErrorKind::BrokenPipe, "closed"))
        }

        fn flush(&mut self) -> io::Result<()> {
            Err(io::Error::new(io::ErrorKind::BrokenPipe, "closed"))
        }
    }

    fn write_entry(writer: &AsyncMakeWriter, bytes: &[u8]) {
        let mut handle = writer.make_writer();
        handle.write_all(bytes).expect("event buffer write");
    }

    #[test]
    fn flushes_all_entries_in_order_on_drop() {
        let sink = SharedSink::default();
        let (writer, guard) = start(sink.clone());

        for i in 0..200_u32 {
            write_entry(&writer, format!("line-{i:04}\n").as_bytes());
        }
        assert_eq!(writer.dropped(), 0, "no lines should be dropped");
        drop(guard);

        let output = sink.into_string();
        let lines: Vec<&str> = output.lines().collect();
        let expected: Vec<String> = (0..200_u32).map(|i| format!("line-{i:04}")).collect();
        assert_eq!(lines.len(), expected.len(), "all lines flushed on drop");
        for (actual, want) in lines.iter().zip(&expected) {
            assert_eq!(actual, want, "lines stay in order");
        }
        assert!(
            !output.contains("dropped"),
            "no dropped warning when nothing was lost"
        );
    }

    #[test]
    fn concurrent_writers_do_not_interleave_lines() {
        let sink = SharedSink::default();
        let (writer, guard) = start(sink.clone());
        let threads = 8_u32;
        let per_thread = 50_u32;

        thread::scope(|scope| {
            for tid in 0..threads {
                let writer = &writer;
                scope.spawn(move || {
                    for seq in 0..per_thread {
                        let mut handle = writer.make_writer();
                        handle.write_all(b"t=").expect("prefix");
                        handle
                            .write_all(tid.to_string().as_bytes())
                            .expect("thread id");
                        handle.write_all(b" seq=").expect("separator");
                        handle
                            .write_all(seq.to_string().as_bytes())
                            .expect("sequence");
                        handle.write_all(b"\n").expect("newline");
                    }
                });
            }
        });
        assert_eq!(writer.dropped(), 0, "default capacity fits 400 lines");
        drop(guard);

        let output = sink.into_string();
        let lines: BTreeSet<&str> = output.lines().collect();
        assert_eq!(
            lines.len(),
            usize::try_from(threads * per_thread).expect("fits in usize"),
            "every thread line arrived intact without interleaving"
        );
        for tid in 0..threads {
            for seq in 0..per_thread {
                let expected = format!("t={tid} seq={seq}");
                assert!(
                    lines.contains(expected.as_str()),
                    "missing line {expected:?}"
                );
            }
        }
    }

    #[test]
    fn drops_without_blocking_when_channel_is_full_and_reports_count() {
        let sink = BlockingSink::default();
        let (writer, guard) = start_with_capacity(sink.clone(), 2);

        write_entry(&writer, b"first\n");
        sink.wait_until_blocked();

        write_entry(&writer, b"queued-1\n");
        write_entry(&writer, b"queued-2\n");
        for i in 0..5_u32 {
            write_entry(&writer, format!("dropped-{i}\n").as_bytes());
        }
        assert_eq!(writer.dropped(), 5, "five entries dropped past capacity");

        sink.release();
        drop(guard);

        let output = sink.written_string();
        let lines: Vec<&str> = output.lines().collect();
        assert_eq!(
            lines,
            vec![
                "first",
                "queued-1",
                "queued-2",
                "WARN async-logging: dropped 5 log entries",
            ],
            "accepted entries and dropped summary written before exit"
        );
    }

    #[test]
    fn shutdown_gives_up_on_a_stalled_output() {
        let sink = BlockingSink::default();
        let (writer, guard) = start_with_capacity(sink.clone(), 2);

        write_entry(&writer, b"first\n");
        sink.wait_until_blocked();
        write_entry(&writer, b"queued-1\n");
        write_entry(&writer, b"queued-2\n");

        let started = Instant::now();
        drop(guard);
        let waited = started.elapsed();
        sink.release();
        assert!(
            waited >= SHUTDOWN_TIMEOUT && waited < SHUTDOWN_TIMEOUT * 3,
            "shutdown waits about {SHUTDOWN_TIMEOUT:?} for a stalled output, waited {waited:?}"
        );
    }

    #[test]
    fn broken_pipe_exits_cleanly_without_hanging() {
        let (writer, guard) = start(BrokenSink);

        write_entry(&writer, b"triggers-broken-pipe\n");
        drop(guard);

        for i in 0..5_u32 {
            write_entry(&writer, format!("after-disconnect-{i}\n").as_bytes());
        }
        assert_eq!(
            writer.dropped(),
            5,
            "writes after receiver exits fail without blocking"
        );
    }

    #[test]
    fn works_with_tracing_subscriber_fmt() {
        let sink = SharedSink::default();
        let (writer, guard) = start(sink.clone());

        let subscriber = tracing_subscriber::fmt()
            .with_writer(writer)
            .with_ansi(false)
            .finish();
        tracing::subscriber::with_default(subscriber, || {
            tracing::info!(asset = 42, "logged asynchronously");
        });
        drop(guard);

        let output = sink.into_string();
        assert!(
            output.contains("logged asynchronously"),
            "missing message in {output:?}"
        );
        assert!(
            output.contains("asset=42"),
            "missing structured field in {output:?}"
        );
    }

    #[test]
    fn dropped_entries_are_reported_during_runtime_without_double_reporting() {
        let sink = BlockingSink::default();
        let (writer, guard) = start_with_capacity(sink.clone(), 2);

        write_entry(&writer, b"first\n");
        sink.wait_until_blocked();

        write_entry(&writer, b"queued-1\n");
        write_entry(&writer, b"queued-2\n");
        for i in 0..3_u32 {
            write_entry(&writer, format!("dropped-{i}\n").as_bytes());
        }
        assert_eq!(writer.dropped(), 3, "three entries dropped while blocked");

        sink.release();
        for _ in 0..2_000 {
            if sink.written_string().contains("queued-2\n") {
                break;
            }
            thread::sleep(Duration::from_millis(1));
        }
        let runtime_output = sink.written_string();
        assert!(
            runtime_output.contains("WARN async-logging: dropped 3 log entries"),
            "dropped warning must be emitted during runtime before shutdown: {runtime_output:?}"
        );

        write_entry(&writer, b"after-recovery\n");
        drop(guard);

        let final_output = sink.written_string();
        assert!(
            final_output.contains("after-recovery\n"),
            "entries after recovery must still flush: {final_output:?}"
        );
        assert_eq!(
            final_output.matches("WARN async-logging: dropped").count(),
            1,
            "dropped warning must not be duplicated on shutdown: {final_output:?}"
        );
    }
}
