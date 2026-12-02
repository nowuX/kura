//! What the decoder writes to its standard output when it succeeds: the JSON
//! payload and the thumbnail, each after its length, and then the preview.

use common::worker::CodecResult;

use crate::images::Derived;

/// Writes an answer.
pub(super) fn encode(derived: &Derived) -> serde_json::Result<Vec<u8>> {
    let payload = serde_json::to_vec(&derived.result)?;
    let mut bytes =
        Vec::with_capacity(8 + payload.len() + derived.thumb.len() + derived.preview.len());
    for part in [&payload, &derived.thumb] {
        let length = u32::try_from(part.len()).unwrap_or(u32::MAX);
        bytes.extend_from_slice(&length.to_le_bytes());
        bytes.extend_from_slice(part);
    }
    bytes.extend_from_slice(&derived.preview);
    Ok(bytes)
}

/// Reads an answer, which a compromised decoder could have written; `None`
/// when it is not one.
pub(super) fn decode(bytes: &[u8]) -> Option<Derived> {
    let (payload, rest) = part(bytes)?;
    let (thumb, preview) = part(rest)?;
    let result: CodecResult = serde_json::from_slice(payload).ok()?;
    Some(Derived {
        result,
        thumb: thumb.to_vec(),
        preview: preview.to_vec(),
    })
}

/// The part at the start of `bytes`, and what follows it.
fn part(bytes: &[u8]) -> Option<(&[u8], &[u8])> {
    let (length, rest) = bytes.split_first_chunk()?;
    let length = usize::try_from(u32::from_le_bytes(*length)).ok()?;
    rest.split_at_checked(length)
}

#[cfg(test)]
mod tests {
    use common::worker::DerivedFormat;

    use super::*;

    fn derived() -> Derived {
        Derived {
            result: CodecResult {
                thumbhash: vec![1, 2, 3],
                camera: Some("Canon".to_owned()),
                thumb: DerivedFormat::Webp,
                preview: DerivedFormat::Avif,
            },
            thumb: b"thumb".to_vec(),
            preview: b"preview".to_vec(),
        }
    }

    #[test]
    fn an_answer_comes_back_as_it_was() {
        let bytes = encode(&derived()).expect("encoded");
        assert_eq!(decode(&bytes), Some(derived()));
    }

    #[test]
    fn anything_else_is_refused() {
        let bytes = encode(&derived()).expect("encoded");
        let preview_start = bytes.len() - b"preview".len();
        for length in 0..preview_start {
            assert_eq!(decode(&bytes[..length]), None, "cut at {length}");
        }
        assert_eq!(decode(&[0xFF; 64]), None, "lengths past the end");
        assert_eq!(decode(b"\x01\0\0\0{\0\0\0\0"), None, "malformed JSON");
    }
}
