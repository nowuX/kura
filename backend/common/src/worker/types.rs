use std::{fmt, time::Duration};

use serde::{Deserialize, Serialize};

use crate::{id::Id, metadata::Format, storage::Key};

/// The header that carries a job's lease token on every request about it.
pub const LEASE_HEADER: &str = "kura-lease";
/// Most jobs one claim may ask for.
pub const MAX_SLOTS: u32 = 64;
/// Longest worker id, in characters.
const MAX_WORKER_ID: usize = 128;

/// The result part with the JSON payload, a [`CodecResult`].
pub const RESULT_PART: &str = "result";
/// The result part with the thumbnail.
pub const THUMB_PART: &str = "thumb";
/// The result part with the preview.
pub const PREVIEW_PART: &str = "preview";

/// Whether `id` can name a worker: 1 to 128 characters of `[A-Za-z0-9._-]`.
#[must_use]
pub fn is_valid_worker_id(id: &str) -> bool {
    (1..=MAX_WORKER_ID).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// `POST /internal/v1/jobs/claim`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimRequest {
    /// Host name plus a random suffix generated at start.
    pub worker_id: String,
    /// Free slots, 1 to [`MAX_SLOTS`]: the most jobs to answer with.
    pub slots: u32,
}

/// The jobs a claim leased, at least one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimResponse {
    pub jobs: Vec<Job>,
}

/// One leased job.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Job {
    pub id: Id,
    pub lease: Lease,
    /// How long the lease lasts from the answer, and from each extension.
    pub lease_ms: u64,
    /// The original to process.
    pub key: Key,
    /// Its format detected at ingest, which picks the decoder.
    pub format: Format,
    /// Maximum run time of the job.
    pub job_deadline_ms: u64,
    /// `max_image_pixels`, checked again on the decoder dimensions before
    /// decoding.
    pub max_image_pixels: u64,
}

impl Job {
    /// How long the lease lasts from the answer, and from each extension.
    #[must_use]
    pub const fn lease_length(&self) -> Duration {
        Duration::from_millis(self.lease_ms)
    }

    /// Maximum run time of the job.
    #[must_use]
    pub const fn deadline(&self) -> Duration {
        Duration::from_millis(self.job_deadline_ms)
    }
}

/// A lease token: whoever holds it may report on its jobs. `Debug` never shows it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Lease(String);

impl Lease {
    /// Wraps the token as sent on the wire.
    #[must_use]
    pub fn new(token: String) -> Self {
        Self(token)
    }

    /// The token as sent on the wire.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Lease {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Lease(<redacted>)")
    }
}

/// The JSON payload of a `codec` result; the images travel beside it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodecResult {
    pub thumbhash: Vec<u8>,
    /// The camera name from the file, which `api` cleans before storing it.
    pub camera: Option<String>,
    pub thumb: DerivedFormat,
    pub preview: DerivedFormat,
}

/// The format of a derived file: one per known encoder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DerivedFormat {
    Webp,
    Avif,
}

impl DerivedFormat {
    /// The extension of its derived keys.
    #[must_use]
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Webp => "webp",
            Self::Avif => "avif",
        }
    }

    /// The format with that extension, if there is one.
    #[must_use]
    pub fn from_extension(extension: &str) -> Option<Self> {
        [Self::Webp, Self::Avif]
            .into_iter()
            .find(|format| format.extension() == extension)
    }

    /// The `Content-Type` its files are served with.
    #[must_use]
    pub const fn content_type(self) -> &'static str {
        match self {
            Self::Webp => "image/webp",
            Self::Avif => "image/avif",
        }
    }
}

/// `POST /internal/v1/jobs/<id>/fail`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailRequest {
    /// Free text for the jobs panel, which `api` cleans and cuts.
    pub error: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worker_ids_are_short_and_plain() {
        for id in ["a", "kura-codec.1_f00", &"x".repeat(128)] {
            assert!(is_valid_worker_id(id), "{id}");
        }
        for id in ["", "a b", "a/b", "é", "a\n", &"x".repeat(129)] {
            assert!(!is_valid_worker_id(id), "{id:?}");
        }
    }

    #[test]
    fn derived_formats_are_found_by_their_extension() {
        for format in [DerivedFormat::Webp, DerivedFormat::Avif] {
            assert_eq!(
                DerivedFormat::from_extension(format.extension()),
                Some(format)
            );
        }
        assert_eq!(DerivedFormat::from_extension("svg"), None);
    }

    #[test]
    fn debug_never_shows_the_lease() {
        assert!(!format!("{:?}", Lease::new("c0ffee".to_owned())).contains("c0ffee"));
    }
}
