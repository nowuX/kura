//! Logging setup: structured `tracing` events written to stdout, where
//! `docker logs` reads them.

#[cfg(feature = "async-logging")]
mod async_writer;

use std::io::{self, IsTerminal};

use tracing::Level;

/// Keeps the logger's background writer alive until dropped, then flushes
/// remaining entries. A no-op unless the `async-logging` feature is enabled.
#[derive(Debug)]
#[must_use = "dropping the guard stops and flushes the background log writer"]
pub struct LogGuard {
    #[cfg(feature = "async-logging")]
    _inner: async_writer::Guard,
}

/// Installs the process-wide subscriber: `INFO` and above, to stdout, with
/// colors only on a terminal.
///
/// # Panics
///
/// If a global subscriber is already installed, or (with `async-logging`) if
/// the background writer thread cannot be spawned; call it once, first thing in
/// `main`.
pub fn init() -> LogGuard {
    let ansi = io::stdout().is_terminal();
    #[cfg(not(feature = "async-logging"))]
    {
        tracing_subscriber::fmt()
            .with_writer(io::stdout)
            .with_ansi(ansi)
            .with_max_level(Level::INFO)
            .init();
        LogGuard {}
    }
    #[cfg(feature = "async-logging")]
    {
        let (writer, guard) = async_writer::start(io::stdout());
        tracing_subscriber::fmt()
            .with_writer(writer)
            .with_ansi(ansi)
            .with_max_level(Level::INFO)
            .init();
        LogGuard { _inner: guard }
    }
}
