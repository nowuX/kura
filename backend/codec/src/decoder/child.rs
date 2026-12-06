//! The decoder's own side: it processes one original and answers on its
//! standard output. `codec` starts it already limited.

use std::{
    io::{self, Write},
    path::Path,
    process::ExitCode,
};

use common::metadata::Format;

use super::answer;
use crate::images::{self, DecodeBench};

/// `codec decode`: writes the result, or the error and a failure status.
pub fn run(format: Format, max_image_pixels: u64, path: &Path) -> ExitCode {
    let mut bench = DecodeBench::start();
    let answer = images::process_with_bench(path, format, max_image_pixels, &mut bench)
        .map_err(|error| error.to_string())
        .and_then(|derived| answer::encode(&derived, &bench).map_err(|error| error.to_string()));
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
