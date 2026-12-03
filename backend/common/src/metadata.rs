//! The metadata reader: format detection by signature and what ingest needs
//! from an image's or a video's headers, read from untrusted files without
//! trusting them.
//!
//! Every size, offset and count in a file is written by whoever made it, so the
//! reader never allocates from a declared size beyond a fixed cap, skips what it
//! does not need by seeking, counts the elements it reads, and reports anomalies
//! as errors, never as panics.

mod capture;
mod exif;
mod format;
mod image;
mod iso_bmff;
mod jpeg;
mod png;
mod source;
mod webp;

pub use capture::{CaptureDate, FileDates, resolve_capture_date};
pub use format::Format;
pub use image::{Dimensions, ImageMetadata, Orientation, ReadError, read_image};
pub use iso_bmff::VideoMetadata;

use std::io::{Read, Seek};

use source::Source;

/// What ingest reads from a file's headers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Metadata {
    Image(ImageMetadata),
    Video(VideoMetadata),
}

impl Metadata {
    /// The format detected from its signature or its `ftyp` brands.
    #[must_use]
    pub fn format(&self) -> Format {
        match self {
            Self::Image(image) => image.format,
            Self::Video(video) => video.format,
        }
    }

    /// The size it is shown at.
    #[must_use]
    pub fn display_dimensions(&self) -> Dimensions {
        match self {
            Self::Image(image) => image.display_dimensions(),
            Self::Video(video) => video.display_dimensions(),
        }
    }

    /// The size its decoder decodes, which the pixel cap compares: for a
    /// video, the largest coded size of its video tracks.
    #[must_use]
    pub fn decoded_dimensions(&self) -> Dimensions {
        match self {
            Self::Image(image) => image.dimensions,
            Self::Video(video) => video.dimensions,
        }
    }

    /// The dates [`resolve_capture_date`] starts from.
    #[must_use]
    pub fn file_dates(&self) -> FileDates {
        match self {
            Self::Image(image) => image.file_dates(),
            Self::Video(video) => video.file_dates(),
        }
    }

    /// A video's duration in whole milliseconds, from 1 to `i64::MAX`; `None`
    /// for an image and when unknown.
    #[must_use]
    pub fn duration_ms(&self) -> Option<u64> {
        match self {
            Self::Image(_) => None,
            Self::Video(video) => video.duration_ms,
        }
    }
}

/// Reads the format of a file from its signature, then what ingest needs from
/// its headers, seeking past everything else. Blocking: call it off the async
/// workers.
///
/// # Errors
///
/// [`ReadError::Unsupported`] for any other format, [`ReadError::Malformed`]
/// when the dimensions the pixel cap needs cannot be read, [`ReadError::Io`]
/// when reading the file fails.
pub fn read<R: Read + Seek>(file: R) -> Result<Metadata, ReadError> {
    let mut source = Source::new(file)?;
    // A file shorter than any signature is no supported format.
    let head: [u8; Format::SIGNATURE_LEN] = match source.read_array() {
        Ok(head) => head,
        Err(ReadError::Malformed(_)) => return Err(ReadError::Unsupported),
        Err(error) => return Err(error),
    };
    source.rewind()?;
    if let Some(format) = Format::detect(&head) {
        return image::read(&mut source, format).map(Metadata::Image);
    }
    // ISO BMFF starts with its `ftyp` box, whose brands decide the format. An
    // image signature is checked first: a JPEG segment can hold these bytes.
    if &head[4..8] == b"ftyp" {
        return iso_bmff::read(&mut source).map(Metadata::Video);
    }
    Err(ReadError::Unsupported)
}
