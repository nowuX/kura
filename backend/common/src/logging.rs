//! Logging setup: structured `tracing` events written to stdout, where
//! `docker logs` reads them.

use std::io::{self, IsTerminal};

use tracing::Level;

/// Installs the process-wide subscriber: `INFO` and above, to stdout, with
/// colors only on a terminal.
///
/// # Panics
///
/// If a global subscriber is already installed; call it once, first thing in `main`.
pub fn init() {
    tracing_subscriber::fmt()
        .with_writer(io::stdout)
        .with_ansi(io::stdout().is_terminal())
        .with_max_level(Level::INFO)
        .init();
}
