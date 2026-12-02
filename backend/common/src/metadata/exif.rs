//! The fields ingest needs from a raw EXIF (TIFF) block.

use std::collections::HashSet;

use ::exif::{Exif, In, Reader, Tag, Value};

use super::{CaptureDate, Orientation, capture};

/// Largest EXIF block read; a bigger one makes the metadata unreadable.
pub(super) const MAX_EXIF_LEN: usize = 256 * 1024;
/// Most directory entries in one block; real photos carry a few hundred at most.
const MAX_ENTRIES: usize = 1_000;
/// Most directories (IFDs) in one block.
const MAX_IFDS: usize = 32;
/// Tags that point to another directory: Exif, GPS and Interoperability.
const IFD_POINTERS: [u16; 3] = [0x8769, 0x8825, 0xA005];

/// What ingest reads from EXIF. Each field is `None` when missing or malformed.
#[derive(Debug, Default)]
pub(super) struct Fields {
    pub(super) orientation: Option<Orientation>,
    pub(super) capture_date: Option<CaptureDate>,
    pub(super) camera: Option<String>,
}

/// Reads the fields from a raw EXIF block. A block that cannot be parsed gives
/// no field; a malformed entry only hides itself.
pub(super) fn read(block: Vec<u8>) -> Fields {
    if !within_limits(&block) {
        return Fields::default();
    }
    let exif = match Reader::new().continue_on_error(true).read_raw(block) {
        Ok(exif) => exif,
        Err(::exif::Error::PartialResult(partial)) => partial.into_inner().0,
        Err(_) => return Fields::default(),
    };
    Fields {
        orientation: exif
            .get_field(Tag::Orientation, In::PRIMARY)
            .and_then(|field| field.value.get_uint(0))
            .and_then(Orientation::from_exif),
        capture_date: ascii(&exif, Tag::DateTimeOriginal).and_then(|date_time| {
            // A malformed offset counts as absent, so the next one is tried.
            let offset = [Tag::OffsetTimeOriginal, Tag::OffsetTime]
                .into_iter()
                .find_map(|tag| ascii(&exif, tag).and_then(capture::parse_offset));
            capture::exif_date(date_time, ascii(&exif, Tag::SubSecTimeOriginal), offset)
        }),
        camera: camera(ascii(&exif, Tag::Make), ascii(&exif, Tag::Model)),
    }
}

/// The first string of an ASCII field in the primary image.
fn ascii(exif: &Exif, tag: Tag) -> Option<&[u8]> {
    match &exif.get_field(tag, In::PRIMARY)?.value {
        Value::Ascii(strings) => strings.first().map(Vec::as_slice),
        _ => None,
    }
}

/// One camera name from a make and a model (EXIF `Make` and `Model`, or a
/// video's `com.apple.quicktime` keys), without repeating the make when the model already
/// starts with it (`Canon` + `Canon EOS R5` → `Canon EOS R5`). The text comes
/// from the file: `api` cleans and cuts it before storing it.
pub(super) fn camera(make: Option<&[u8]>, model: Option<&[u8]>) -> Option<String> {
    let clean = |bytes: Option<&[u8]>| {
        let text = String::from_utf8_lossy(bytes.unwrap_or_default());
        text.trim_matches(|c: char| c == '\0' || c.is_whitespace())
            .to_owned()
    };
    let make = clean(make);
    let model = clean(model);
    let starts_with_make = model
        .get(..make.len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(&make));
    let name = if make.is_empty() || starts_with_make {
        model
    } else if model.is_empty() {
        make
    } else {
        format!("{make} {model}")
    };
    (!name.is_empty()).then_some(name)
}

/// Walks every directory the EXIF parser could reach, each offset once, and
/// checks the entry and directory caps before the parser allocates anything.
/// Directories that overlap in a crafted block would otherwise multiply the
/// entries a few hundred KiB can declare.
fn within_limits(block: &[u8]) -> bool {
    let little_endian = match block.get(..2) {
        Some(b"II") => true,
        Some(b"MM") => false,
        _ => return false,
    };
    let u16_at = |offset: usize| -> Option<u16> {
        let bytes = block.get(offset..offset.checked_add(2)?)?;
        let bytes = [bytes[0], bytes[1]];
        Some(if little_endian {
            u16::from_le_bytes(bytes)
        } else {
            u16::from_be_bytes(bytes)
        })
    };
    let u32_at = |offset: usize| -> Option<usize> {
        let bytes = block.get(offset..offset.checked_add(4)?)?;
        let bytes = [bytes[0], bytes[1], bytes[2], bytes[3]];
        let value = if little_endian {
            u32::from_le_bytes(bytes)
        } else {
            u32::from_be_bytes(bytes)
        };
        usize::try_from(value).ok()
    };

    let mut visited = HashSet::new();
    let mut pending: Vec<usize> = u32_at(4).into_iter().collect();
    let mut entries = 0;
    while let Some(offset) = pending.pop() {
        if offset == 0 || !visited.insert(offset) {
            continue;
        }
        if visited.len() > MAX_IFDS {
            return false;
        }
        let Some(declared) = u16_at(offset) else {
            continue;
        };
        let first_entry = offset.saturating_add(2);
        // Only the entries that fit in the block can be parsed.
        let room = block.len().saturating_sub(first_entry) / 12;
        let count = usize::from(declared).min(room);
        entries += count;
        if entries > MAX_ENTRIES {
            return false;
        }
        for index in 0..count {
            // In bounds: `index` < `room`, which fits in the block.
            let entry = first_entry + index * 12;
            if u16_at(entry).is_some_and(|tag| IFD_POINTERS.contains(&tag)) {
                let pointer = match u16_at(entry + 2) {
                    Some(3) => u16_at(entry + 8).map(usize::from),
                    Some(4 | 13) => u32_at(entry + 8),
                    _ => None,
                };
                pending.extend(pointer);
            }
        }
        pending.extend(u32_at(first_entry + count * 12));
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(make: &[u8], model: &[u8]) -> Option<String> {
        camera(Some(make), Some(model))
    }

    #[test]
    fn camera_names_do_not_repeat_the_make() {
        assert_eq!(
            name(b"Canon", b"Canon EOS R5").as_deref(),
            Some("Canon EOS R5")
        );
        assert_eq!(
            name(b"canon", b"Canon EOS R5").as_deref(),
            Some("Canon EOS R5")
        );
        assert_eq!(
            name(b"Apple", b"iPhone 15 Pro").as_deref(),
            Some("Apple iPhone 15 Pro")
        );
        assert_eq!(
            name(b"NIKON CORPORATION", b"NIKON D850").as_deref(),
            Some("NIKON CORPORATION NIKON D850")
        );
    }

    #[test]
    fn camera_names_ignore_padding_and_missing_parts() {
        assert_eq!(
            name(b"Canon\0\0  ", b" Canon EOS R5\0").as_deref(),
            Some("Canon EOS R5")
        );
        assert_eq!(
            camera(None, Some(b"PowerShot")).as_deref(),
            Some("PowerShot")
        );
        assert_eq!(camera(Some(b"Sony"), None).as_deref(), Some("Sony"));
        assert_eq!(name(b"  \0", b"\0"), None);
        assert_eq!(camera(None, None), None);
    }

    #[test]
    fn camera_names_survive_invalid_utf8() {
        assert_eq!(name(b"Ma\xFFke", b"X1").as_deref(), Some("Ma\u{FFFD}ke X1"));
    }
}
