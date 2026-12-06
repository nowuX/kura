//! `codec`'s side of a decoder: starting it, reading its answer and ending it.

use std::{io, path::Path, process::ExitStatus};

use common::{
    bench::{Bench, Stage},
    metadata::Format,
};

use super::answer;
use crate::{
    images::{DecodeBench, Derived},
    subprocess::{self, Cancel, Finished, Limits, OutputError, Subprocess},
};

/// Largest answer read, above what `api` accepts in a result.
const MAX_ANSWER: u64 = 16 * 1024 * 1024;
/// A decoder's limits: the largest original (200 MP progressive 4:4:4 JPEG)
/// takes 1.9 GiB, and libvips writes no file for these formats.
const LIMITS: Limits = Limits {
    address_space: 2 * 1024 * 1024 * 1024,
    file_size: 0,
};

/// A running decoder.
#[derive(Debug)]
pub struct Decoder(Subprocess);

/// What a decoder wrote until it closed its outputs.
#[derive(Debug)]
pub struct Output(subprocess::Output);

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
        let max_image_pixels = max_image_pixels.to_string();
        let arguments = [
            "decode".as_ref(),
            format.as_str().as_ref(),
            max_image_pixels.as_ref(),
            path.as_os_str(),
        ];
        Subprocess::start(program, arguments, LIMITS).map(Self)
    }

    /// Starts `program decode png` on a video's frame, written to the
    /// decoder's `TMPDIR`, so the frame goes through the same image step as a
    /// photo.
    ///
    /// # Errors
    ///
    /// When its `TMPDIR` or the frame cannot be written or the process cannot
    /// be started.
    pub async fn start_frame(
        program: &Path,
        max_image_pixels: u64,
        png: Vec<u8>,
    ) -> io::Result<Self> {
        let max_image_pixels = max_image_pixels.to_string();
        let arguments = ["decode", Format::Png.as_str(), &max_image_pixels];
        Subprocess::start_with_input(program, arguments, LIMITS, "frame.png", png)
            .await
            .map(Self)
    }

    /// [`Decoder::start_frame`] recording how long writing `frame.png` took into
    /// `bench` under `write_stage`.
    ///
    /// # Errors
    ///
    /// Same as [`Decoder::start_frame`].
    pub(crate) async fn start_frame_bench<S: Stage>(
        program: &Path,
        max_image_pixels: u64,
        png: Vec<u8>,
        bench: &mut Bench<S>,
        write_stage: S,
    ) -> io::Result<Self> {
        let max_image_pixels = max_image_pixels.to_string();
        let arguments = ["decode", Format::Png.as_str(), &max_image_pixels];
        Subprocess::start_with_input_bench(
            program,
            arguments,
            LIMITS,
            "frame.png",
            png,
            bench,
            write_stage,
        )
        .await
        .map(Self)
    }

    /// Reads what the decoder writes until it ends.
    ///
    /// # Errors
    ///
    /// Any I/O error, or an answer that is too large.
    pub async fn output(&mut self) -> io::Result<Output> {
        match self.0.output(MAX_ANSWER).await {
            Ok(output) => Ok(Output(output)),
            Err(OutputError::Io(error)) => Err(error),
            Err(OutputError::TooLarge(_)) => {
                Err(io::Error::other("the decoder's answer is too large"))
            }
        }
    }

    /// Reads the decoder's answer, unless `cancel` turns on first, and ends
    /// it either way: the result or why there is none, the message able to
    /// echo bytes from the original; `None` when it was cancelled.
    pub async fn finish(self, cancel: Cancel) -> Option<Result<Derived, String>> {
        self.finish_with_bench(cancel)
            .await
            .map(|result| result.map(|(derived, _)| derived))
    }

    /// [`Decoder::finish`] also returning internal stage timings collected by
    /// the child process.
    pub(crate) async fn finish_with_bench(
        self,
        cancel: Cancel,
    ) -> Option<Result<(Derived, DecodeBench), String>> {
        self.finish_raw(cancel).await.map(|result| {
            result.and_then(|(status, output)| output.into_derived_with_bench(status))
        })
    }

    async fn finish_raw(self, cancel: Cancel) -> Option<Result<(ExitStatus, Output), String>> {
        let Finished { output, status } = self.0.finish(MAX_ANSWER, cancel).await?;
        let output = match output {
            Ok(output) => Output(output),
            Err(OutputError::Io(error)) => return Some(Err(error.to_string())),
            Err(OutputError::TooLarge(_)) => {
                return Some(Err("the decoder's answer is too large".to_owned()));
            }
        };
        Some(
            status
                .map_err(|error| error.to_string())
                .map(|status| (status, output)),
        )
    }

    /// Kills the decoder's whole process group, if it still runs, and removes
    /// its `TMPDIR`.
    ///
    /// # Errors
    ///
    /// When waiting for the process fails.
    pub async fn end(self) -> io::Result<ExitStatus> {
        self.0.end().await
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
        self.into_derived_with_bench(status)
            .map(|(derived, _)| derived)
    }

    /// [`Output::into_derived`] also decoding child stage timings.
    ///
    /// # Errors
    ///
    /// Same as [`Output::into_derived`].
    pub(crate) fn into_derived_with_bench(
        self,
        status: ExitStatus,
    ) -> Result<(Derived, DecodeBench), String> {
        let subprocess::Output { stdout, stderr } = self.0;
        if status.success() {
            return answer::decode(&stdout)
                .ok_or_else(|| "the decoder answered something else".to_owned());
        }
        if status.code() == Some(1) && !stdout.is_empty() {
            let error = &stdout[..stdout.len().min(subprocess::MAX_ERROR)];
            return Err(String::from_utf8_lossy(error).into_owned());
        }
        let stderr = String::from_utf8_lossy(&stderr);
        Err(format!(
            "the decoder ended with {status}: {}",
            stderr.trim()
        ))
    }
}
