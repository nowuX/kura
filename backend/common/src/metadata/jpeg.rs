//! JPEG: the frame header (SOF) for the decoder dimensions and the APP1 EXIF block.

use std::io::{Read, Seek};

use super::{
    Dimensions, ReadError,
    exif::MAX_EXIF_LEN,
    image::{Found, finish},
    source::Source,
};

const EXIF_HEADER: &[u8; 6] = b"Exif\0\0";

pub(super) fn read<R: Read + Seek>(source: &mut Source<R>) -> Result<Found, ReadError> {
    if source.read_array::<2>()? != [0xFF, 0xD8] {
        return Err(ReadError::Malformed("missing JPEG start of image"));
    }
    let mut dimensions = None;
    let mut exif = None;
    let scan = scan(source, &mut dimensions, &mut exif);
    finish(dimensions, exif, scan)
}

/// Walks the segments up to the start of the scan, where every header has been seen.
fn scan<R: Read + Seek>(
    source: &mut Source<R>,
    dimensions: &mut Option<Dimensions>,
    exif: &mut Option<Vec<u8>>,
) -> Result<(), ReadError> {
    loop {
        source.count_element()?;
        if source.read_u8()? != 0xFF {
            return Err(ReadError::Malformed("expected a JPEG marker"));
        }
        let mut marker = source.read_u8()?;
        while marker == 0xFF {
            // Fill bytes before a marker.
            source.count_element()?;
            marker = source.read_u8()?;
        }
        match marker {
            // Markers without a length: TEM, RST0-7 and a stray SOI.
            0x01 | 0xD0..=0xD8 => continue,
            // Start of scan or end of image: no header comes after.
            0xD9 | 0xDA => return Ok(()),
            // Byte stuffing belongs inside scan data, never among the headers.
            0x00 => return Err(ReadError::Malformed("invalid JPEG marker")),
            _ => {}
        }
        let length = u16::from_be_bytes(source.read_array()?);
        let body = u64::from(
            length
                .checked_sub(2)
                .ok_or(ReadError::Malformed("JPEG segment length under 2"))?,
        );
        match marker {
            // Every start-of-frame marker; C4 (DHT), C8 (JPG) and CC (DAC) are not.
            0xC0..=0xCF if !matches!(marker, 0xC4 | 0xC8 | 0xCC) && dimensions.is_none() => {
                if body < 5 {
                    return Err(ReadError::Malformed("JPEG frame header too short"));
                }
                let [_precision, h1, h0, w1, w0] = source.read_array()?;
                *dimensions = Some(Dimensions::new(
                    u32::from(u16::from_be_bytes([w1, w0])),
                    u32::from(u16::from_be_bytes([h1, h0])),
                )?);
                source.skip(body - 5)?;
            }
            0xE1 if exif.is_none() && body >= 6 => {
                if source.read_array::<6>()? == *EXIF_HEADER {
                    *exif = Some(source.read_vec(body - 6, MAX_EXIF_LEN)?);
                } else {
                    source.skip(body - 6)?;
                }
            }
            _ => source.skip(body)?,
        }
        if dimensions.is_some() && exif.is_some() {
            return Ok(());
        }
    }
}
