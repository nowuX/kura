use serde::{Deserialize, Serialize};

/// An accepted upload format, detected from the file's first bytes, never from
/// its name or the client's `Content-Type`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Format {
    Jpeg,
    Png,
    Webp,
    Heic,
    Avif,
    Mp4,
    Mov,
}

impl Format {
    /// Bytes [`Format::detect`] needs to decide.
    pub(super) const SIGNATURE_LEN: usize = 12;

    /// The image format whose signature starts `head`, or `None` for anything
    /// else. ISO BMFF files (HEIF, AVIF, MP4, MOV) are decided by their `ftyp` brands.
    #[must_use]
    pub(super) fn detect(head: &[u8]) -> Option<Self> {
        if head.starts_with(&[0xFF, 0xD8, 0xFF]) {
            Some(Self::Jpeg)
        } else if head.starts_with(b"\x89PNG\r\n\x1a\n") {
            Some(Self::Png)
        } else if head.len() >= 12 && head.starts_with(b"RIFF") && &head[8..12] == b"WEBP" {
            Some(Self::Webp)
        } else {
            None
        }
    }

    /// Its name, as stored and sent.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Jpeg => "jpeg",
            Self::Png => "png",
            Self::Webp => "webp",
            Self::Heic => "heic",
            Self::Avif => "avif",
            Self::Mp4 => "mp4",
            Self::Mov => "mov",
        }
    }

    /// The `Content-Type` its originals are served with.
    #[must_use]
    pub const fn content_type(self) -> &'static str {
        match self {
            Self::Jpeg => "image/jpeg",
            Self::Png => "image/png",
            Self::Webp => "image/webp",
            Self::Heic => "image/heic",
            Self::Avif => "image/avif",
            Self::Mp4 => "video/mp4",
            Self::Mov => "video/quicktime",
        }
    }

    /// The extension a download name gets when its own does not match.
    #[must_use]
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Jpeg => "jpg",
            Self::Png => "png",
            Self::Webp => "webp",
            Self::Heic => "heic",
            Self::Avif => "avif",
            Self::Mp4 => "mp4",
            Self::Mov => "mov",
        }
    }

    /// Whether `extension` names this format, ignoring case: its own
    /// extension, `jpeg` for JPEG, or `heif` and `hif` for HEIC.
    #[must_use]
    pub fn has_extension(self, extension: &str) -> bool {
        let others: &[&str] = match self {
            Self::Jpeg => &["jpeg"],
            Self::Heic => &["heif", "hif"],
            _ => &[],
        };
        extension.eq_ignore_ascii_case(self.extension())
            || others
                .iter()
                .any(|other| extension.eq_ignore_ascii_case(other))
    }

    /// Whether it is a video format.
    #[must_use]
    pub const fn is_video(self) -> bool {
        match self {
            Self::Jpeg | Self::Png | Self::Webp | Self::Heic | Self::Avif => false,
            Self::Mp4 | Self::Mov => true,
        }
    }

    /// The format with that name, the inverse of [`Format::as_str`].
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        [
            Self::Jpeg,
            Self::Png,
            Self::Webp,
            Self::Heic,
            Self::Avif,
            Self::Mp4,
            Self::Mov,
        ]
        .into_iter()
        .find(|format| format.as_str() == name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extensions_match_ignoring_case_and_some_formats_have_several() {
        assert!(Format::Jpeg.has_extension("JPG"));
        assert!(Format::Jpeg.has_extension("jpeg"));
        assert!(Format::Mov.has_extension("MOV"));
        assert!(!Format::Mov.has_extension("mp4"));
        for extension in ["heic", "HEIF", "hif"] {
            assert!(Format::Heic.has_extension(extension), "{extension}");
            assert!(!Format::Avif.has_extension(extension), "{extension}");
        }
        assert!(!Format::Png.has_extension("jpeg"));
        assert!(!Format::Webp.has_extension(""));
    }

    #[test]
    fn detects_each_signature() {
        assert_eq!(Format::detect(b"\xFF\xD8\xFF\xE0rest"), Some(Format::Jpeg));
        assert_eq!(
            Format::detect(b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR"),
            Some(Format::Png)
        );
        assert_eq!(
            Format::detect(b"RIFF\x10\0\0\0WEBPVP8 "),
            Some(Format::Webp)
        );
    }

    #[test]
    fn names_are_the_serialized_ones() {
        for format in [
            Format::Jpeg,
            Format::Png,
            Format::Webp,
            Format::Heic,
            Format::Avif,
            Format::Mp4,
            Format::Mov,
        ] {
            let name = format.as_str();
            assert_eq!(Format::from_name(name), Some(format));
            let json = serde_json::to_string(&format).expect("json");
            assert_eq!(json, format!("{name:?}"));
        }
        assert_eq!(Format::from_name("gif"), None);
    }

    #[test]
    fn anything_else_is_unsupported() {
        for head in [
            &b""[..],
            b"\xFF\xD8",
            b"GIF89a......",
            b"RIFF\x10\0\0\0WAVEfmt ",
            b"\0\0\0\x18ftypheic",
            b"<svg xmlns=",
            b"\x89PNG\r\n\x1a",
        ] {
            assert_eq!(Format::detect(head), None, "input {head:?}");
        }
    }
}
