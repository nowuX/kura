//! WebP: the canvas of the VP8X header, or the frame size of a simple VP8 or
//! VP8L file, and the `EXIF` chunk.

use std::io::{Read, Seek};

use super::{
    Dimensions, ReadError,
    exif::MAX_EXIF_LEN,
    image::{Found, finish},
    source::Source,
};

const EXIF_HEADER: &[u8; 6] = b"Exif\0\0";

pub(super) fn read<R: Read + Seek>(source: &mut Source<R>) -> Result<Found, ReadError> {
    source.skip(4)?; // "RIFF", already checked.
    let riff_size = u32::from_le_bytes(source.read_array()?);
    source.skip(4)?; // "WEBP", already checked.
    // Chunks end with the RIFF payload or the file, whichever comes first.
    let end = (8 + u64::from(riff_size)).min(source.len());

    let (kind, size) = chunk_header(source)?;
    match &kind {
        b"VP8 " => vp8(source, size).map(|dimensions| Found {
            dimensions,
            exif: None,
        }),
        b"VP8L" => vp8l(source, size).map(|dimensions| Found {
            dimensions,
            exif: None,
        }),
        b"VP8X" => {
            let dimensions = vp8x(source, size)?;
            let mut exif = None;
            let scan = source
                .skip(padded(size) - 10)
                .and_then(|()| scan(source, end, &mut exif));
            finish(Some(dimensions), exif, scan)
        }
        _ => Err(ReadError::Malformed("unknown first WebP chunk")),
    }
}

/// A lossy key frame: a 3-byte frame tag, the start code, then 14-bit sizes.
fn vp8<R: Read + Seek>(source: &mut Source<R>, size: u32) -> Result<Dimensions, ReadError> {
    if size < 10 {
        return Err(ReadError::Malformed("VP8 chunk too short"));
    }
    let [tag, _, _, s0, s1, s2, w0, w1, h0, h1] = source.read_array()?;
    if tag & 1 != 0 || [s0, s1, s2] != [0x9D, 0x01, 0x2A] {
        return Err(ReadError::Malformed("VP8 chunk without a key frame"));
    }
    Dimensions::new(
        u32::from(u16::from_le_bytes([w0, w1]) & 0x3FFF),
        u32::from(u16::from_le_bytes([h0, h1]) & 0x3FFF),
    )
}

/// A lossless image: the 0x2F signature, then width - 1 and height - 1 in 14 bits each.
fn vp8l<R: Read + Seek>(source: &mut Source<R>, size: u32) -> Result<Dimensions, ReadError> {
    if size < 5 {
        return Err(ReadError::Malformed("VP8L chunk too short"));
    }
    let [signature, b0, b1, b2, b3] = source.read_array()?;
    if signature != 0x2F {
        return Err(ReadError::Malformed("VP8L chunk without its signature"));
    }
    let bits = u32::from_le_bytes([b0, b1, b2, b3]);
    Dimensions::new((bits & 0x3FFF) + 1, ((bits >> 14) & 0x3FFF) + 1)
}

/// The extended header: flags, then canvas width - 1 and height - 1 in 24 bits each.
fn vp8x<R: Read + Seek>(source: &mut Source<R>, size: u32) -> Result<Dimensions, ReadError> {
    if size < 10 {
        return Err(ReadError::Malformed("VP8X chunk too short"));
    }
    let [_flags, _, _, _, w0, w1, w2, h0, h1, h2] = source.read_array()?;
    Dimensions::new(
        u32::from_le_bytes([w0, w1, w2, 0]) + 1,
        u32::from_le_bytes([h0, h1, h2, 0]) + 1,
    )
}

/// Looks for the `EXIF` chunk, which follows the image data.
fn scan<R: Read + Seek>(
    source: &mut Source<R>,
    end: u64,
    exif: &mut Option<Vec<u8>>,
) -> Result<(), ReadError> {
    while end.saturating_sub(source.position()) >= 8 {
        source.count_element()?;
        let (kind, size) = chunk_header(source)?;
        if &kind == b"EXIF" {
            let mut block = source.read_vec(u64::from(size), MAX_EXIF_LEN)?;
            // Some writers keep the JPEG APP1 header.
            if block.starts_with(EXIF_HEADER) {
                block.drain(..EXIF_HEADER.len());
            }
            *exif = Some(block);
            return Ok(());
        }
        source.skip(padded(size))?;
    }
    Ok(())
}

fn chunk_header<R: Read + Seek>(source: &mut Source<R>) -> Result<([u8; 4], u32), ReadError> {
    let kind = source.read_array()?;
    Ok((kind, u32::from_le_bytes(source.read_array()?)))
}

/// Chunk payloads are padded to an even length.
fn padded(size: u32) -> u64 {
    u64::from(size) + u64::from(size & 1)
}
