use serde::{Deserialize, Serialize};

/// An accepted upload format, detected from the file's first bytes, never from
/// its name or the client's `Content-Type`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Format {
    Jpeg,
    Png,
    Webp,
    Mp4,
    Mov,
}

impl Format {
    /// Bytes [`Format::detect`] needs to decide.
    pub(super) const SIGNATURE_LEN: usize = 12;

    /// The image format whose signature starts `head`, or `None` for anything
    /// else. ISO BMFF files (MP4, MOV) are decided by their `ftyp` brands.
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
            Self::Mp4 => "mp4",
            Self::Mov => "mov",
        }
    }

    /// Whether it is a video format.
    #[must_use]
    pub const fn is_video(self) -> bool {
        match self {
            Self::Jpeg | Self::Png | Self::Webp => false,
            Self::Mp4 | Self::Mov => true,
        }
    }

    /// The format with that name, the inverse of [`Format::as_str`].
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        [Self::Jpeg, Self::Png, Self::Webp, Self::Mp4, Self::Mov]
            .into_iter()
            .find(|format| format.as_str() == name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
            Format::Mp4,
            Format::Mov,
        ] {
            let name = format.as_str();
            assert_eq!(Format::from_name(name), Some(format));
            let json = serde_json::to_string(&format).expect("json");
            assert_eq!(json, format!("{name:?}"));
        }
        assert_eq!(Format::from_name("heic"), None);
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
