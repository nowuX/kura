//! PNG: the IHDR chunk for the decoder dimensions and the `eXIf` chunk.

use std::io::{Read, Seek};

use super::{
    Dimensions, ReadError,
    exif::MAX_EXIF_LEN,
    image::{Found, finish},
    source::Source,
};

/// PNG caps chunk lengths and dimensions at 2^31 - 1.
const MAX_PNG_VALUE: u32 = 0x7FFF_FFFF;
/// Every chunk ends with a 4-byte CRC, which the decoder checks, not the reader.
const CRC_LEN: u64 = 4;

pub(super) fn read<R: Read + Seek>(source: &mut Source<R>) -> Result<Found, ReadError> {
    source.skip(8)?; // The signature, already checked.
    let (length, kind) = chunk_header(source)?;
    if &kind != b"IHDR" || length != 13 {
        return Err(ReadError::Malformed("PNG does not start with IHDR"));
    }
    let width = u32::from_be_bytes(source.read_array()?);
    let height = u32::from_be_bytes(source.read_array()?);
    if width > MAX_PNG_VALUE || height > MAX_PNG_VALUE {
        return Err(ReadError::Malformed("PNG dimension over 2^31 - 1"));
    }
    let dimensions = Dimensions::new(width, height)?;
    let mut exif = None;
    let scan = source
        .skip(5 + CRC_LEN)
        .and_then(|()| scan(source, &mut exif));
    finish(Some(dimensions), exif, scan)
}

/// Looks for `eXIf`, which may come before or after the image data.
fn scan<R: Read + Seek>(
    source: &mut Source<R>,
    exif: &mut Option<Vec<u8>>,
) -> Result<(), ReadError> {
    loop {
        source.count_element()?;
        let (length, kind) = chunk_header(source)?;
        match &kind {
            b"eXIf" => {
                *exif = Some(source.read_vec(u64::from(length), MAX_EXIF_LEN)?);
                return Ok(());
            }
            b"IEND" => return Ok(()),
            _ => source.skip(u64::from(length) + CRC_LEN)?,
        }
    }
}

fn chunk_header<R: Read + Seek>(source: &mut Source<R>) -> Result<(u32, [u8; 4]), ReadError> {
    let length = u32::from_be_bytes(source.read_array()?);
    if length > MAX_PNG_VALUE {
        return Err(ReadError::Malformed("PNG chunk length over 2^31 - 1"));
    }
    Ok((length, source.read_array()?))
}
