//! HEIF and AVIF: the primary image's decoder dimensions, the size it is shown
//! at once its own crop, rotation and mirroring are applied, and its Exif item
//! (design/ingest.md).
//!
//! `meta` at the top of the file describes a set of numbered items: `pitm`
//! names the primary one, `iinf` gives each one's type, `iprp` its properties
//! (its size and what to do to show it) and `iloc` where its data is. An image
//! made of others, such as a phone's grid of tiles, keeps its own size in its
//! data too.

use std::io::{Read, Seek};

use super::{
    super::{
        Dimensions, Format, ImageMetadata, Orientation, ReadError,
        exif::{self, MAX_EXIF_LEN},
        source::Source,
    },
    BoxHeader, Seen, be_u16, be_u32, children, optional, payload, skip_rest,
};

/// Largest data of a grid or an overlay read: its size is at its start.
const MAX_DERIVED_LEN: usize = 1024 * 1024;
/// Where the TIFF block starts, before the rest of an Exif item.
const EXIF_OFFSET_LEN: usize = 4;

/// Reads the rest of a file whose `ftyp` was read.
pub(super) fn read<R: Read + Seek>(
    source: &mut Source<R>,
    file: &BoxHeader,
    format: Format,
) -> Result<ImageMetadata, ReadError> {
    let mut parts = None;
    match scan(source, file, &mut parts) {
        Err(error @ ReadError::Io(_)) => return Err(error),
        // A second `meta`, or a `mini`, could be past the last box counted.
        Err(error) if source.over_element_cap() || parts.is_none() => return Err(error),
        // Such as a file cut in its image data.
        Ok(()) | Err(_) => {}
    }
    let parts = parts.ok_or(ReadError::Malformed("no meta box"))?;
    let primary = primary_id(source, parts.pitm)?;
    let items = item_types(source, parts.iinf, primary)?;
    let geometry = geometry(source, parts.iprp, primary)?;
    check_derived_size(source, &parts, primary, items.primary, geometry.coded)?;

    let mut fields = exif::Fields::default();
    optional(source, |source| {
        if let Some(item) = exif_item(source, &parts, primary, &items.exif)? {
            let data = item_data(source, &parts, item, EXIF_OFFSET_LEN + MAX_EXIF_LEN)?;
            fields = exif::read(tiff_block(data)?);
        }
        Ok(())
    })?;
    Ok(ImageMetadata {
        format,
        dimensions: geometry.coded,
        presentation: geometry.shown,
        // The decoder applies the file's own turns, which take its place.
        orientation: Orientation::Normal,
        exif_capture_date: fields.capture_date,
        camera: fields.camera,
    })
}

/// Finds `meta`, and goes over every other box at the top of the file, since a
/// decoder may take a second `meta` instead of the first, and takes a `mini`,
/// the compact form of it, before any: `parts` is then left empty, as when the
/// only one cannot be read.
fn scan<R: Read + Seek>(
    source: &mut Source<R>,
    file: &BoxHeader,
    parts: &mut Option<Parts>,
) -> Result<(), ReadError> {
    while source.position() < file.end {
        let header = BoxHeader::read(source, file)?;
        if &header.kind == b"meta" {
            if parts.take().is_some() {
                return Err(ReadError::Malformed("a second meta box"));
            }
            *parts = Some(Parts::read(source, &header)?);
        }
        if &header.kind == b"mini" {
            *parts = None;
            return Err(ReadError::Malformed("a compact mini box"));
        }
        skip_rest(source, &header)?;
    }
    Ok(())
}

/// A box inside `meta` to come back to: where its payload starts and its header.
#[derive(Clone, Copy)]
struct Part {
    start: u64,
    header: BoxHeader,
}

impl Part {
    fn payload<R: Read + Seek>(self, source: &mut Source<R>) -> Result<Vec<u8>, ReadError> {
        source.seek(self.start)?;
        payload(source, &self.header)
    }
}

/// The boxes of `meta` that are read, which may come in any order.
#[derive(Default)]
struct Parts {
    pitm: Option<Part>,
    iinf: Option<Part>,
    iprp: Option<Part>,
    iloc: Option<Part>,
    iref: Option<Part>,
    idat: Option<Part>,
}

impl Parts {
    fn read<R: Read + Seek>(source: &mut Source<R>, meta: &BoxHeader) -> Result<Self, ReadError> {
        let mut parts = Self::default();
        let mut seen = Seen::default();
        full_box(source, meta)?;
        children(source, meta, |source, header| {
            let part = match &header.kind {
                b"pitm" => &mut parts.pitm,
                b"iinf" => &mut parts.iinf,
                b"iprp" => &mut parts.iprp,
                b"iloc" => &mut parts.iloc,
                b"iref" => &mut parts.iref,
                b"idat" => &mut parts.idat,
                _ => return Ok(()),
            };
            seen.first(header)?;
            *part = Some(Part {
                start: source.position(),
                header: *header,
            });
            Ok(())
        })?;
        Ok(parts)
    }
}

/// Reads the version of a box that starts with one, and its flags.
fn full_box<R: Read + Seek>(
    source: &mut Source<R>,
    header: &BoxHeader,
) -> Result<(u8, u32), ReadError> {
    if header.end.saturating_sub(source.position()) < 4 {
        return Err(ReadError::Malformed("truncated box"));
    }
    let [version, a, b, c] = source.read_array()?;
    Ok((version, u32::from_be_bytes([0, a, b, c])))
}

/// `pitm`: the primary item's id.
fn primary_id<R: Read + Seek>(
    source: &mut Source<R>,
    pitm: Option<Part>,
) -> Result<u32, ReadError> {
    let pitm = pitm
        .ok_or(ReadError::Malformed("no primary image"))?
        .payload(source)?;
    let mut fields = Fields(&pitm);
    let id_len = match fields.version()? {
        0 => 2,
        _ => 4,
    };
    fields.u32(id_len)
}

struct ItemTypes {
    primary: [u8; 4],
    /// The ids of the Exif items.
    exif: Vec<u32>,
}

/// `iinf`: the type of the primary item, and which ones are Exif.
fn item_types<R: Read + Seek>(
    source: &mut Source<R>,
    iinf: Option<Part>,
    primary: u32,
) -> Result<ItemTypes, ReadError> {
    let iinf = iinf.ok_or(ReadError::Malformed("no item types"))?;
    source.seek(iinf.start)?;
    let (version, _) = full_box(source, &iinf.header)?;
    // How many items there are, which their boxes tell too.
    let count_len = if version == 0 { 2 } else { 4 };
    if iinf.header.end.saturating_sub(source.position()) < count_len {
        return Err(ReadError::Malformed("truncated box"));
    }
    source.skip(count_len)?;
    let mut primary_type = None;
    let mut exif = Vec::new();
    children(source, &iinf.header, |source, header| {
        if &header.kind != b"infe" {
            return Ok(());
        }
        let infe = payload(source, header)?;
        let mut fields = Fields(&infe);
        let id_len = match fields.version()? {
            2 => 2,
            3 => 4,
            // Older versions name no type.
            _ => return Ok(()),
        };
        let id = fields.u32(id_len)?;
        fields.bytes(2)?; // Which protection it has.
        let kind = fields.bytes(4)?;
        if id == primary {
            let kind = kind.try_into().expect("four bytes were taken");
            if primary_type.replace(kind).is_some() {
                return Err(ReadError::Malformed("a primary image of two types"));
            }
        } else if kind == b"Exif" {
            exif.push(id);
        }
        Ok(())
    })?;
    Ok(ItemTypes {
        primary: primary_type.ok_or(ReadError::Malformed("a primary image without a type"))?,
        exif,
    })
}

struct Geometry {
    /// What the decoder decodes: the primary item's `ispe`.
    coded: Dimensions,
    /// After its crops and turns.
    shown: Dimensions,
}

/// `iprp`: `ipco` lists the properties, and `ipma` says which ones each item
/// has, by their 1-based index, in the order they apply.
fn geometry<R: Read + Seek>(
    source: &mut Source<R>,
    iprp: Option<Part>,
    primary: u32,
) -> Result<Geometry, ReadError> {
    let iprp = iprp.ok_or(ReadError::Malformed("no image properties"))?;
    source.seek(iprp.start)?;
    let mut properties = Vec::new();
    let mut associated: Option<Vec<usize>> = None;
    let mut seen = Seen::default();
    children(source, &iprp.header, |source, header| {
        match &header.kind {
            b"ipco" => {
                seen.first(header)?;
                children(source, header, |source, header| {
                    properties.push(Property::read(source, header)?);
                    Ok(())
                })?;
            }
            // There may be several, for different items.
            b"ipma" => {
                let ipma = payload(source, header)?;
                associations(&ipma, primary, &mut associated)?;
            }
            _ => {}
        }
        Ok(())
    })?;

    let associated: Vec<Property> = associated
        .unwrap_or_default()
        .into_iter()
        // 0 stands for no property.
        .filter_map(|index| index.checked_sub(1))
        .map(|index| {
            properties
                .get(index)
                .copied()
                .ok_or(ReadError::Malformed("a property that is not there"))
        })
        .collect::<Result<_, _>>()?;
    let mut sizes = associated.iter().filter_map(|property| match property {
        Property::Size(size) => Some(*size),
        _ => None,
    });
    let coded = sizes
        .next()
        .flatten()
        .ok_or(ReadError::Malformed("no image dimensions"))?;
    if sizes.next().is_some() {
        return Err(ReadError::Malformed("an image of two sizes"));
    }
    let shown = associated
        .into_iter()
        .try_fold(coded, |size, property| property.applied_to(size))
        .ok_or(ReadError::Malformed("an unreadable crop, turn or mirror"))?;
    Ok(Geometry { coded, shown })
}

/// The properties `ipma` gives the primary item, which appears only once.
fn associations(
    ipma: &[u8],
    primary: u32,
    associated: &mut Option<Vec<usize>>,
) -> Result<(), ReadError> {
    let mut fields = Fields(ipma);
    let id_len = if fields.version()? == 0 { 2 } else { 4 };
    let has_long_indexes = ipma[3] & 1 != 0;
    for _ in 0..fields.u32(4)? {
        let id = fields.u32(id_len)?;
        let count = usize::from(fields.bytes(1)?[0]);
        // The first bit of each says whether it is essential.
        let indexes: Vec<usize> = if has_long_indexes {
            let (indexes, _) = fields.bytes(2 * count)?.as_chunks::<2>();
            let index = |&bytes| usize::from(u16::from_be_bytes(bytes) & 0x7FFF);
            indexes.iter().map(index).collect()
        } else {
            let index = |&byte| usize::from(byte & 0x7F);
            fields.bytes(count)?.iter().map(index).collect()
        };
        if id == primary && associated.replace(indexes).is_some() {
            return Err(ReadError::Malformed("properties given twice"));
        }
    }
    Ok(())
}

/// A property that changes the size an image is shown at. What is inside is
/// `None` when it cannot be read, which only matters to the items that have it.
#[derive(Clone, Copy)]
enum Property {
    Size(Option<Dimensions>),
    Crop(Option<Crop>),
    /// Quarter turns.
    Turn(Option<u8>),
    Mirror(Option<()>),
    Other,
}

impl Property {
    fn read<R: Read + Seek>(source: &mut Source<R>, header: &BoxHeader) -> Result<Self, ReadError> {
        if !matches!(&header.kind, b"ispe" | b"clap" | b"irot" | b"imir") {
            return Ok(Self::Other);
        }
        let property = payload(source, header)?;
        let first = property.first().copied();
        Ok(match &header.kind {
            b"ispe" => Self::Size(size_at(&property, 4, 4)),
            b"clap" => Self::Crop(Crop::read(&property)),
            b"irot" => Self::Turn(first.map(|turns| turns & 3)),
            // Its axis changes no size.
            _ => Self::Mirror(first.map(|_| ())),
        })
    }

    /// The size an image has after it, or `None` when it cannot be applied.
    fn applied_to(self, size: Dimensions) -> Option<Dimensions> {
        match self {
            Self::Crop(crop) => crop?.applied_to(size),
            Self::Turn(turns) if turns? % 2 == 1 => Some(size.transposed()),
            Self::Mirror(readable) => readable.map(|()| size),
            Self::Size(_) | Self::Turn(_) | Self::Other => Some(size),
        }
    }
}

/// `clap`: the size of what is kept and how far its center is from the
/// image's, across and down, each as a fraction.
#[derive(Clone, Copy)]
struct Crop {
    width: (u32, u32),
    height: (u32, u32),
    across: (i32, u32),
    down: (i32, u32),
}

impl Crop {
    fn read(clap: &[u8]) -> Option<Self> {
        let size = |at| Some((be_u32(clap, at)?, be_u32(clap, at + 4)?));
        let offset = |at| size(at).map(|(part, whole)| (part.cast_signed(), whole));
        Some(Self {
            width: size(0)?,
            height: size(8)?,
            across: offset(16)?,
            down: offset(24)?,
        })
    }

    fn applied_to(self, size: Dimensions) -> Option<Dimensions> {
        let width = kept(size.width, self.width, self.across)?;
        let height = kept(size.height, self.height, self.down)?;
        Dimensions::new(width, height).ok()
    }
}

/// How many of the `whole` pixels of a side a crop keeps, rounded as libheif
/// does; `None` when it is not a crop inside of them.
fn kept(whole: u32, (part, over): (u32, u32), (offset, offset_over): (i32, u32)) -> Option<u32> {
    if over == 0 || offset_over == 0 {
        return None;
    }
    let [whole, part, over] = [whole, part, over].map(i128::from);
    let (offset, offset_over) = (i128::from(offset), i128::from(offset_over));
    let kept = (part + over / 2) / over;
    // Its first pixel: offset + (whole - 1) / 2 - (part / over - 1) / 2, rounded
    // toward zero.
    let first = (2 * offset * over + whole * over * offset_over - part * offset_over)
        / (2 * over * offset_over);
    (first >= 0 && first + kept <= whole)
        .then(|| u32::try_from(kept).ok())
        .flatten()
}

/// A width and a height of `len` bytes each, at `at`.
fn size_at(bytes: &[u8], at: usize, len: usize) -> Option<Dimensions> {
    let value = |at| match len {
        2 => be_u16(bytes, at).map(u32::from),
        _ => be_u32(bytes, at),
    };
    Dimensions::new(value(at)?, value(at + len)?).ok()
}

/// Refuses an image made of others whose data gives another size than its
/// `ispe`: the decoder makes the one in the data, so it would escape the pixel
/// cap.
fn check_derived_size<R: Read + Seek>(
    source: &mut Source<R>,
    parts: &Parts,
    primary: u32,
    kind: [u8; 4],
    declared: Dimensions,
) -> Result<(), ReadError> {
    // After the version and flags: a grid's rows and columns, or an overlay's
    // background color.
    let size_offset = match &kind {
        b"grid" => 4,
        b"iovl" => 10,
        _ => return Ok(()),
    };
    let data = item_data(source, parts, primary, MAX_DERIVED_LEN)?;
    let has_long_sizes = data.get(1).is_some_and(|flags| flags & 1 != 0);
    let size = size_at(&data, size_offset, if has_long_sizes { 4 } else { 2 });
    if size == Some(declared) {
        Ok(())
    } else {
        Err(ReadError::Malformed("an image of two sizes"))
    }
}

/// `iref`: which of the Exif items describes the primary one, the first if
/// several do.
fn exif_item<R: Read + Seek>(
    source: &mut Source<R>,
    parts: &Parts,
    primary: u32,
    exif: &[u32],
) -> Result<Option<u32>, ReadError> {
    let (Some(iref), false) = (parts.iref, exif.is_empty()) else {
        return Ok(None);
    };
    source.seek(iref.start)?;
    let (version, _) = full_box(source, &iref.header)?;
    let id_len = if version == 0 { 2 } else { 4 };
    let mut found = None;
    children(source, &iref.header, |source, header| {
        if &header.kind != b"cdsc" || found.is_some() {
            return Ok(());
        }
        let reference = payload(source, header)?;
        let mut fields = Fields(&reference);
        let from = fields.u32(id_len)?;
        if exif.contains(&from) {
            for _ in 0..fields.u32(2)? {
                if fields.u32(id_len)? == primary {
                    found = Some(from);
                }
            }
        }
        Ok(())
    })?;
    Ok(found)
}

/// The TIFF block of an Exif item, after what says where it starts.
fn tiff_block(mut data: Vec<u8>) -> Result<Vec<u8>, ReadError> {
    let start = be_u32(&data, 0)
        .and_then(|offset| usize::try_from(offset).ok())
        .and_then(|offset| offset.checked_add(EXIF_OFFSET_LEN))
        .filter(|&start| start <= data.len())
        .ok_or(ReadError::Malformed("an Exif block past its item"))?;
    Ok(data.split_off(start))
}

/// The data of an item, from the pieces `iloc` says it is in.
fn item_data<R: Read + Seek>(
    source: &mut Source<R>,
    parts: &Parts,
    item: u32,
    cap: usize,
) -> Result<Vec<u8>, ReadError> {
    let iloc = parts
        .iloc
        .ok_or(ReadError::Malformed("no item locations"))?
        .payload(source)?;
    let location = Location::find(source, &iloc, item)?;
    // Where the offsets start from, and what they cannot go past.
    let (start, end) = match location.method {
        0 => (0, source.len()),
        1 => {
            let idat = parts.idat.ok_or(ReadError::Malformed("no idat box"))?;
            (idat.start, idat.header.end)
        }
        // Inside of another item.
        _ => return Err(ReadError::Malformed("an item kept in an unknown way")),
    };
    let mut data = Vec::new();
    for (offset, len) in location.extents {
        let from = start
            .checked_add(offset)
            .filter(|from| from.checked_add(len).is_some_and(|to| to <= end))
            .ok_or(ReadError::Malformed("an item past its box"))?;
        source.seek(from)?;
        data.extend(source.read_vec(len, cap - data.len())?);
    }
    Ok(data)
}

/// Where the data of an item is.
struct Location {
    /// 0: in the file; 1: in `idat`; 2: in another item.
    method: u64,
    /// Offset and length of each piece, in order.
    extents: Vec<(u64, u64)>,
}

impl Location {
    /// Looks for an item in `iloc`. Its pieces count toward the file's element
    /// cap.
    fn find<R: Read + Seek>(
        source: &mut Source<R>,
        iloc: &[u8],
        item: u32,
    ) -> Result<Self, ReadError> {
        let mut fields = Fields(iloc);
        let version = fields.version()?;
        let sizes = fields.bytes(2)?;
        let [offset_len, length_len, base_len, index_len] =
            [sizes[0] >> 4, sizes[0] & 15, sizes[1] >> 4, sizes[1] & 15].map(usize::from);
        let id_len = if version < 2 { 2 } else { 4 };
        // Only the later versions have a method and indexes.
        let (method_len, index_len) = if version == 0 { (0, 0) } else { (2, index_len) };
        let mut found = None;
        for _ in 0..fields.u32(id_len)? {
            let id = fields.u32(id_len)?;
            let method = fields.uint(method_len)? & 15;
            let in_another_file = fields.uint(2)? != 0;
            let base = fields.uint(base_len)?;
            let count = fields.u32(2)?;
            if id != item {
                let extent_len = index_len + offset_len + length_len;
                let count = usize::try_from(count).expect("two bytes fit in usize");
                fields.bytes(count * extent_len)?;
                continue;
            }
            if in_another_file {
                return Err(ReadError::Malformed("an item in another file"));
            }
            let mut extents = Vec::new();
            for _ in 0..count {
                source.count_element()?;
                fields.uint(index_len)?;
                let offset = base
                    .checked_add(fields.uint(offset_len)?)
                    .ok_or(ReadError::Malformed("an item past the file"))?;
                extents.push((offset, fields.uint(length_len)?));
            }
            if found.replace(Self { method, extents }).is_some() {
                return Err(ReadError::Malformed("an item in two places"));
            }
        }
        found.ok_or(ReadError::Malformed("an item without a location"))
    }
}

/// The fields of a payload, taken from its start.
struct Fields<'payload>(&'payload [u8]);

impl<'payload> Fields<'payload> {
    fn bytes(&mut self, len: usize) -> Result<&'payload [u8], ReadError> {
        let (bytes, rest) = self
            .0
            .split_at_checked(len)
            .ok_or(ReadError::Malformed("truncated box"))?;
        self.0 = rest;
        Ok(bytes)
    }

    /// An unsigned integer of `len` bytes, 0 when it has none.
    fn uint(&mut self, len: usize) -> Result<u64, ReadError> {
        if len > 8 {
            return Err(ReadError::Malformed("an integer over 8 bytes"));
        }
        let bytes = self.bytes(len)?;
        Ok(bytes
            .iter()
            .fold(0, |value, &byte| value << 8 | u64::from(byte)))
    }

    /// An unsigned integer of at most 4 bytes.
    fn u32(&mut self, len: usize) -> Result<u32, ReadError> {
        u32::try_from(self.uint(len)?).map_err(|_| ReadError::Malformed("an integer over 4 bytes"))
    }

    /// The version, past the flags that follow it.
    fn version(&mut self) -> Result<u8, ReadError> {
        self.bytes(4).map(|bytes| bytes[0])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_crop_keeps_what_is_inside_the_image() {
        for (case, whole, part, offset, expected) in [
            ("all of it", 64, (64, 1), (0, 1), Some(64)),
            // A 64-pixel block that holds 48 rows, as x265 pads them.
            ("the top", 64, (48, 1), (-16, 2), Some(48)),
            ("the bottom", 64, (48, 1), (16, 2), Some(48)),
            ("past the top", 64, (48, 1), (-18, 2), None),
            ("past the bottom", 64, (48, 1), (18, 2), None),
            ("half a pixel past the top", 64, (64, 1), (-1, 2), Some(64)),
            ("larger", 64, (65, 1), (0, 1), None),
            ("an odd one, half a pixel up", 64, (47, 1), (0, 1), Some(47)),
            ("a fraction rounded down", 64, (189, 4), (0, 1), Some(47)),
            ("a fraction rounded up", 64, (95, 2), (0, 1), Some(48)),
            ("nothing", 64, (0, 1), (0, 1), Some(0)),
            ("over zero", 64, (48, 0), (0, 1), None),
            ("an offset over zero", 64, (48, 1), (0, 0), None),
            (
                "the largest values",
                u32::MAX,
                (u32::MAX, 1),
                (0, u32::MAX),
                Some(u32::MAX),
            ),
            (
                "the furthest offset",
                u32::MAX,
                (u32::MAX, u32::MAX),
                (i32::MIN, u32::MAX),
                Some(1),
            ),
        ] {
            assert_eq!(kept(whole, part, offset), expected, "{case}");
        }
        let nothing = Crop {
            width: (0, 1),
            height: (48, 1),
            across: (0, 1),
            down: (0, 1),
        };
        let size = Dimensions::new(64, 64).expect("a size");
        assert_eq!(nothing.applied_to(size), None, "no pixel left");
    }
}
