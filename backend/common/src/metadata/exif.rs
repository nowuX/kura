//! The fields ingest needs from a raw EXIF (TIFF) block.

use std::collections::HashSet;

use ::exif::{In, Reader, Tag};

use super::Orientation;

/// Largest EXIF block read; a bigger one makes the metadata unreadable.
pub(super) const MAX_EXIF_LEN: usize = 256 * 1024;
/// Most directory entries in one block; real photos carry a few hundred at most.
const MAX_ENTRIES: usize = 1_000;
/// Most directories (IFDs) in one block.
const MAX_IFDS: usize = 32;
/// Tags that point to another directory: Exif, GPS and Interoperability.
const IFD_POINTERS: [u16; 3] = [0x8769, 0x8825, 0xA005];

/// The orientation in the primary image, or `None` when the block cannot be
/// parsed or carries no valid value. A malformed entry elsewhere in the block
/// does not hide a valid orientation.
pub(super) fn orientation(block: Vec<u8>) -> Option<Orientation> {
    if !within_limits(&block) {
        return None;
    }
    let exif = match Reader::new().continue_on_error(true).read_raw(block) {
        Ok(exif) => exif,
        Err(::exif::Error::PartialResult(partial)) => partial.into_inner().0,
        Err(_) => return None,
    };
    let value = exif
        .get_field(Tag::Orientation, In::PRIMARY)?
        .value
        .get_uint(0)?;
    Orientation::from_exif(value)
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
