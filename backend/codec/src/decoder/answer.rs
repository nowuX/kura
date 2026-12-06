//! What the decoder writes to its standard output when it succeeds: the JSON
//! payload and the thumbnail, each after its length, and then the preview.

use common::worker::CodecResult;

use crate::images::{DecodeBench, Derived};

#[cfg(feature = "bench-timing")]
const TIMING_BYTES: usize = 5 * size_of::<u64>();

/// Writes an answer, prepending serialized stage timings when `bench-timing`
/// is enabled.
pub(super) fn encode(derived: &Derived, bench: &DecodeBench) -> serde_json::Result<Vec<u8>> {
    let body = encode_body(derived)?;
    #[cfg(not(feature = "bench-timing"))]
    {
        let _ = bench;
        Ok(body)
    }
    #[cfg(feature = "bench-timing")]
    {
        let mut bytes = Vec::with_capacity(TIMING_BYTES + body.len());
        bench.with_slots(|slots| {
            for value in slots {
                bytes.extend_from_slice(&value.to_le_bytes());
            }
        });
        bytes.extend_from_slice(&body);
        Ok(bytes)
    }
}

fn encode_body(derived: &Derived) -> serde_json::Result<Vec<u8>> {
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

/// Reads an answer produced by [`encode`], which a compromised decoder could
/// have written; `None` when it is not one.
pub(super) fn decode(bytes: &[u8]) -> Option<(Derived, DecodeBench)> {
    #[cfg(not(feature = "bench-timing"))]
    {
        decode_body(bytes).map(|derived| (derived, DecodeBench::start()))
    }
    #[cfg(feature = "bench-timing")]
    {
        let (header, rest) = bytes.split_at_checked(TIMING_BYTES)?;
        let (chunks, _) = header.as_chunks::<8>();
        let raw_slots: &[[u8; 8]; 5] = chunks.try_into().ok()?;
        let slots = raw_slots.map(u64::from_le_bytes);
        let derived = decode_body(rest)?;
        Some((derived, DecodeBench::from_slots(slots)))
    }
}

fn decode_body(bytes: &[u8]) -> Option<Derived> {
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
        let bench = DecodeBench::start();
        let bytes = encode(&derived(), &bench).expect("encoded");
        let (decoded, _) = decode(&bytes).expect("decoded");
        assert_eq!(decoded, derived(), "decoded answer must match input");
    }

    #[test]
    fn anything_else_is_refused() {
        let bytes = encode(&derived(), &DecodeBench::start()).expect("encoded");
        let preview_start = bytes.len() - b"preview".len();
        for length in 0..preview_start {
            assert!(
                decode(&bytes[..length]).is_none(),
                "cut at {length} must fail"
            );
        }
        assert!(decode(&[0xFF; 80]).is_none(), "lengths past the end");
        let header_len = if cfg!(feature = "bench-timing") {
            5 * size_of::<u64>()
        } else {
            0
        };
        let mut malformed = vec![0_u8; header_len];
        malformed.extend_from_slice(b"\x01\0\0\0{\0\0\0\0");
        assert!(decode(&malformed).is_none(), "malformed JSON");
    }

    #[cfg(feature = "bench-timing")]
    #[test]
    fn timed_answer_round_trips_slots() {
        let expected_slots = [11, 222, 3333, 44444, 555_555];
        let bench = DecodeBench::from_slots(expected_slots);
        let bytes = encode(&derived(), &bench).expect("encoded");
        let (decoded, decoded_bench) = decode(&bytes).expect("decoded timed answer");
        assert_eq!(
            decoded,
            derived(),
            "timed answer derived output must match input"
        );
        let mut got_slots = None;
        decoded_bench.with_slots(|slots| got_slots = Some(*slots));
        assert_eq!(
            got_slots,
            Some(expected_slots),
            "decoded timing slots must round-trip intact"
        );
    }
}
