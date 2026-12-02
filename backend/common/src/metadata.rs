//! The metadata reader: format detection by signature and what ingest needs
//! from an image's headers, read from untrusted files without trusting them.
//!
//! Every size, offset and count in a file is written by whoever made it, so the
//! reader never allocates from a declared size beyond a fixed cap, skips what it
//! does not need by seeking, counts the elements it reads, and reports anomalies
//! as errors, never as panics.

mod capture;
mod exif;
mod format;
mod image;
mod jpeg;
mod png;
mod source;
mod webp;

pub use capture::{CaptureDate, resolve_capture_date};
pub use format::Format;
pub use image::{Dimensions, ImageMetadata, Orientation, ReadError, read_image};
