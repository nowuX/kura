//! The decoder's own side: it limits itself, processes one original and
//! answers on its standard output.

use std::{
    fs,
    io::{self, Write},
    path::Path,
    process::ExitCode,
};

use common::metadata::Format;
use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};

use super::answer;
use crate::images;

/// Most address space a decoder may use, so a runaway decode fails on its own.
/// The largest original (200 MP progressive 4:4:4 JPEG) takes 1.9 GiB.
const MAX_ADDRESS_SPACE: u64 = 2 * 1024 * 1024 * 1024;
/// Largest file a decoder may write, so it cannot fill the shared `/tmp`:
/// libvips writes none for these formats, and the answer goes to a pipe.
const MAX_FILE_SIZE: u64 = 0;
/// How much likelier than `codec` a decoder is to be picked by the kernel's
/// OOM killer.
const OOM_SCORE_RAISE: i32 = 500;
const MAX_OOM_SCORE: i32 = 1000;

/// `codec decode`: writes the result, or the error and a failure status.
pub fn run(format: Format, max_image_pixels: u64, path: &Path) -> ExitCode {
    let answer = limit()
        .map_err(|error| format!("cannot limit the decoder: {error}"))
        .and_then(|()| {
            images::process(path, format, max_image_pixels).map_err(|error| error.to_string())
        })
        .and_then(|derived| answer::encode(&derived).map_err(|error| error.to_string()));
    let (bytes, status) = match answer {
        Ok(bytes) => (bytes, ExitCode::SUCCESS),
        Err(error) => (error.into_bytes(), ExitCode::FAILURE),
    };
    let mut stdout = io::stdout().lock();
    match stdout.write_all(&bytes).and_then(|()| stdout.flush()) {
        Ok(()) => status,
        Err(_) => ExitCode::FAILURE,
    }
}

/// Sets this process's limits, before it reads anything.
fn limit() -> io::Result<()> {
    let path = "/proc/self/oom_score_adj";
    let current = fs::read_to_string(path)?;
    let current: i32 = current.trim().parse().map_err(io::Error::other)?;
    let raised = (current + OOM_SCORE_RAISE).min(MAX_OOM_SCORE);
    fs::write(path, raised.to_string())?;
    for (resource, limit) in [
        (Resource::As, MAX_ADDRESS_SPACE),
        (Resource::Fsize, MAX_FILE_SIZE),
    ] {
        // A lower limit that is already there stays: it cannot be raised.
        let current = getrlimit(resource);
        let limit = current
            .current
            .into_iter()
            .chain(current.maximum)
            .fold(limit, u64::min);
        let limit = Some(limit);
        setrlimit(
            resource,
            Rlimit {
                current: limit,
                maximum: limit,
            },
        )?;
    }
    Ok(())
}
