use serde::{Deserialize, Serialize};

/// An accepted upload format, detected from the file's first bytes, never from
/// its name or the client's `Content-Type`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Format {
    Jpeg,
    Png,
    Webp,
}

impl Format {
    /// Bytes [`Format::detect`] needs to decide.
    pub const SIGNATURE_LEN: usize = 12;

    /// The format whose signature starts `head`, or `None` for anything else,
    /// which is unsupported.
    #[must_use]
    pub fn detect(head: &[u8]) -> Option<Self> {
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
