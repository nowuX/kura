//! ISO BMFF, the box format of MP4, MOV, HEIF and AVIF: the format its `ftyp`
//! brands decide, then for a video, from `moov`, the display geometry, the coded size, the
//! duration, the creation dates and the camera (design/ingest.md,
//! design/data-model.md).
//!
//! A box is a 32-bit size (1: a 64-bit size follows the type; 0: up to the end
//! of its parent), a 4-byte type and its payload. Boxes are walked by their
//! headers and skipped by seeking, `mdat` included, so a `moov` at the end of a
//! large file is still found; only the few small boxes needed are read, each
//! under a fixed cap.

mod heif;

use std::io::{Read, Seek};

use jiff::Timestamp;

use super::{
    CaptureDate, Dimensions, FileDates, Format, Metadata, Orientation, ReadError, capture, exif,
    source::Source,
};

/// Largest box read whole; a bigger one makes the file unreadable.
const MAX_BOX_LEN: usize = 1024 * 1024;
/// Deepest box walked; real files use fewer than ten levels.
const MAX_DEPTH: u32 = 16;

/// The photos' brands, checked before the others so a photo is never taken for
/// a video by a compatible brand.
const AVIF_BRANDS: [&[u8; 4]; 2] = [b"avif", b"avis"];
const HEIC_BRANDS: [&[u8; 4]; 4] = [b"heic", b"heix", b"heim", b"heis"];
const MOV_BRAND: &[u8; 4] = b"qt  ";
const MP4_BRANDS: [&[u8; 4]; 10] = [
    b"isom", b"iso2", b"iso3", b"iso4", b"iso5", b"iso6", b"mp41", b"mp42", b"avc1", b"M4V ",
];
/// The handler type of a video track.
const VIDEO_HANDLER: &[u8; 4] = b"vide";
/// Seconds from 1904-01-01, the epoch of `mvhd`'s times, to 1970-01-01.
const SECONDS_FROM_1904_TO_1970: i64 = 2_082_844_800;
/// The type of a UTF-8 value in a metadata `data` box.
const UTF8_VALUE: u32 = 1;

/// What ingest reads from a video's headers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoMetadata {
    pub format: Format,
    /// The largest coded size in the sample entries of every video track,
    /// which the pixel cap uses: never `tkhd`'s size, which the file's author
    /// can set freely.
    pub dimensions: Dimensions,
    /// The size of the track shown, before its rotation: from its `tkhd`, or
    /// its coded size when `tkhd` cannot be read.
    pub presentation: Dimensions,
    /// From that `tkhd`'s matrix; [`Orientation::Normal`] when it cannot be
    /// read or is not a quarter turn or a mirror.
    pub orientation: Orientation,
    /// That track's ID, from its `tkhd`, which picks it for the frame `codec`
    /// extracts; `None` when that `tkhd` cannot be read or names track 0.
    pub shown_track_id: Option<u32>,
    /// From `mvhd`, in whole milliseconds, from 1 to `i64::MAX`; `None` when
    /// unknown or out of that range.
    pub duration_ms: Option<u64>,
    /// `com.apple.quicktime.creationdate`: the local date-time with
    /// its offset.
    pub creation_date: Option<CaptureDate>,
    /// `mvhd`'s creation time, a UTC instant; `None` when it is 0 (unset).
    pub creation_time: Option<Timestamp>,
    /// The camera name from the `com.apple.quicktime.make` and
    /// `com.apple.quicktime.model` tags, as written in the file.
    pub camera: Option<String>,
}

impl VideoMetadata {
    /// The size it is shown at: the presentation size turned by the orientation.
    #[must_use]
    pub fn display_dimensions(&self) -> Dimensions {
        if self.orientation.swaps_dimensions() {
            self.presentation.transposed()
        } else {
            self.presentation
        }
    }

    /// The dates [`resolve_capture_date`](super::resolve_capture_date) starts from.
    #[must_use]
    pub fn file_dates(&self) -> FileDates {
        FileDates {
            local: self.creation_date,
            utc: self.creation_time,
        }
    }
}

/// Reads an ISO BMFF file, whose first box is `ftyp`, from its start.
pub(super) fn read<R: Read + Seek>(source: &mut Source<R>) -> Result<Metadata, ReadError> {
    let file = BoxHeader::root(source.len());
    let ftyp = BoxHeader::read(source, &file)?;
    let format = format(&payload(source, &ftyp)?).ok_or(ReadError::Unsupported)?;
    if !format.is_video() {
        return heif::read(source, &file, format).map(Metadata::Image);
    }
    while source.position() < file.end {
        let header = BoxHeader::read(source, &file)?;
        if &header.kind == b"moov" {
            return moov(source, &header)?.metadata(format).map(Metadata::Video);
        }
        skip_rest(source, &header)?;
    }
    Err(ReadError::Malformed("no moov box"))
}

/// The format the brands decide: AVIF, then HEIF, whichever brand says so, then
/// the first video one, from the major brand to the compatible ones.
fn format(ftyp: &[u8]) -> Option<Format> {
    // The major brand, a minor version, then the compatible brands.
    let major: &[u8; 4] = ftyp.get(..4)?.try_into().ok()?;
    let (compatible, _) = ftyp.get(8..)?.as_chunks::<4>();
    let brands = || std::iter::once(major).chain(compatible);
    if brands().any(|brand| AVIF_BRANDS.contains(&brand)) {
        return Some(Format::Avif);
    }
    if brands().any(|brand| HEIC_BRANDS.contains(&brand)) {
        return Some(Format::Heic);
    }
    brands().find_map(|brand| {
        if brand == MOV_BRAND {
            Some(Format::Mov)
        } else if MP4_BRANDS.contains(&brand) {
            Some(Format::Mp4)
        } else {
            None
        }
    })
}

/// A box's type and where it ends.
#[derive(Clone, Copy)]
struct BoxHeader {
    kind: [u8; 4],
    /// Where its payload ends, from the start of the file.
    end: u64,
    /// 1 for a box at the top of the file.
    depth: u32,
}

impl BoxHeader {
    /// The whole file, as the parent of the boxes at its top.
    fn root(len: u64) -> Self {
        Self {
            kind: *b"file",
            end: len,
            depth: 0,
        }
    }

    /// Reads the header of the next box inside `parent`, which it must fit in.
    fn read<R: Read + Seek>(source: &mut Source<R>, parent: &Self) -> Result<Self, ReadError> {
        let depth = parent.depth + 1;
        if depth > MAX_DEPTH {
            return Err(ReadError::Malformed("boxes nested too deep"));
        }
        source.count_element()?;
        let start = source.position();
        if parent.end.saturating_sub(start) < 8 {
            return Err(ReadError::Malformed("truncated box"));
        }
        let size = u32::from_be_bytes(source.read_array()?);
        let kind = source.read_array()?;
        let size = match size {
            0 => parent.end - start,
            1 => {
                if parent.end - start < 16 {
                    return Err(ReadError::Malformed("truncated box"));
                }
                u64::from_be_bytes(source.read_array()?)
            }
            size => u64::from(size),
        };
        let end = start
            .checked_add(size)
            .filter(|&end| end <= parent.end)
            .ok_or(ReadError::Malformed("box larger than its parent"))?;
        if end < source.position() {
            return Err(ReadError::Malformed("box smaller than its header"));
        }
        Ok(Self { kind, end, depth })
    }
}

/// Reads the rest of a box's payload, under the cap.
fn payload<R: Read + Seek>(
    source: &mut Source<R>,
    header: &BoxHeader,
) -> Result<Vec<u8>, ReadError> {
    let len = header.end.saturating_sub(source.position());
    source.read_vec(len, MAX_BOX_LEN)
}

/// Skips what is left of a box's payload without reading it.
fn skip_rest<R: Read + Seek>(source: &mut Source<R>, header: &BoxHeader) -> Result<(), ReadError> {
    source.skip(header.end.saturating_sub(source.position()))
}

/// Visits each box inside `parent`, skipping whatever the visitor leaves unread.
fn children<R: Read + Seek>(
    source: &mut Source<R>,
    parent: &BoxHeader,
    mut visit: impl FnMut(&mut Source<R>, &BoxHeader) -> Result<(), ReadError>,
) -> Result<(), ReadError> {
    while source.position() < parent.end {
        let header = BoxHeader::read(source, parent)?;
        visit(source, &header)?;
        skip_rest(source, &header)?;
    }
    Ok(())
}

/// Runs a read of optional metadata, where an anomaly only hides what it was
/// reading. An I/O failure still fails the read, and so does the file's
/// element cap, wherever the box sits. Boxes never go past their parent, so
/// the walk goes on after the box being read.
fn optional<R: Read + Seek>(
    source: &mut Source<R>,
    read: impl FnOnce(&mut Source<R>) -> Result<(), ReadError>,
) -> Result<(), ReadError> {
    match read(source) {
        Err(ReadError::Io(error)) => Err(ReadError::Io(error)),
        Err(error) if source.over_element_cap() => Err(error),
        Ok(()) | Err(_) => Ok(()),
    }
}

/// What `moov` holds that ingest needs.
#[derive(Default)]
struct Movie {
    duration_ms: Option<u64>,
    creation_time: Option<Timestamp>,
    tracks: Vec<Track>,
    tags: Tags,
}

/// The metadata keys read, of the `mdta` namespace.
#[derive(Clone, Copy)]
enum Key {
    CreationDate,
    Make,
    Model,
}

impl Key {
    fn from_name(name: &[u8]) -> Option<Self> {
        match name {
            b"com.apple.quicktime.creationdate" => Some(Self::CreationDate),
            b"com.apple.quicktime.make" => Some(Self::Make),
            b"com.apple.quicktime.model" => Some(Self::Model),
            _ => None,
        }
    }
}

/// The UTF-8 values of the keys read, as written; the first one of
/// each key wins.
#[derive(Default)]
struct Tags {
    creation_date: Option<Vec<u8>>,
    make: Option<Vec<u8>>,
    model: Option<Vec<u8>>,
}

impl Tags {
    fn value(&mut self, key: Key) -> &mut Option<Vec<u8>> {
        match key {
            Key::CreationDate => &mut self.creation_date,
            Key::Make => &mut self.make,
            Key::Model => &mut self.model,
        }
    }

    /// Adds the values of a later `meta`, keeping those already found.
    fn merge(&mut self, later: Self) {
        self.creation_date = self.creation_date.take().or(later.creation_date);
        self.make = self.make.take().or(later.make);
        self.model = self.model.take().or(later.model);
    }
}

#[derive(Default)]
struct Track {
    header: Option<TrackHeader>,
    handler: Option<[u8; 4]>,
    /// The largest coded size of its sample entries, read as visual ones;
    /// `None` when `stsd` is missing or cannot be read so.
    coded: Option<Dimensions>,
}

#[derive(Clone, Copy)]
struct TrackHeader {
    enabled: bool,
    /// `None` when zero, which no track may use.
    track_id: Option<u32>,
    /// `None` when zero.
    size: Option<Dimensions>,
    orientation: Orientation,
}

/// The boxes a parent holds at most once that were already read, so a second
/// one, which a reader could take instead of the first, makes the file
/// unreadable: a track could otherwise hide its coded size from the pixel cap.
#[derive(Default)]
struct Seen(Vec<[u8; 4]>);

impl Seen {
    fn first(&mut self, header: &BoxHeader) -> Result<(), ReadError> {
        if self.0.contains(&header.kind) {
            return Err(ReadError::Malformed("a box repeated where it appears once"));
        }
        self.0.push(header.kind);
        Ok(())
    }
}

fn moov<R: Read + Seek>(source: &mut Source<R>, moov: &BoxHeader) -> Result<Movie, ReadError> {
    let mut movie = Movie::default();
    let mut seen = Seen::default();
    children(source, moov, |source, header| {
        match &header.kind {
            b"mvhd" => {
                seen.first(header)?;
                let mvhd = payload(source, header)?;
                movie.duration_ms = duration_ms(&mvhd);
                movie.creation_time = creation_time(&mvhd);
            }
            b"trak" => movie.tracks.push(trak(source, header)?),
            // QuickTime keeps its metadata in `moov/meta`; ffmpeg writes it in
            // `moov/udta/meta`.
            b"meta" => meta(source, header, &mut movie.tags)?,
            b"udta" => optional(source, |source| {
                children(source, header, |source, header| {
                    if &header.kind == b"meta" {
                        meta(source, header, &mut movie.tags)?;
                    }
                    Ok(())
                })
            })?,
            _ => {}
        }
        Ok(())
    })?;
    Ok(movie)
}

/// A track: `tkhd`, `mdia/hdlr` and `mdia/minf/stbl/stsd`, each at most once.
fn trak<R: Read + Seek>(source: &mut Source<R>, parent: &BoxHeader) -> Result<Track, ReadError> {
    let mut track = Track::default();
    let mut seen = Seen::default();
    children(source, parent, |source, header| match &header.kind {
        b"tkhd" => {
            seen.first(header)?;
            track.header = track_header(&payload(source, header)?);
            Ok(())
        }
        b"mdia" => {
            seen.first(header)?;
            children(source, header, |source, header| match &header.kind {
                b"hdlr" => {
                    seen.first(header)?;
                    track.handler = handler(&payload(source, header)?);
                    Ok(())
                }
                b"minf" => {
                    seen.first(header)?;
                    children(source, header, |source, header| match &header.kind {
                        b"stbl" => {
                            seen.first(header)?;
                            children(source, header, |source, header| {
                                if &header.kind == b"stsd" {
                                    seen.first(header)?;
                                    let stsd = payload(source, header)?;
                                    track.coded = coded_size(source, &stsd)?;
                                }
                                Ok(())
                            })
                        }
                        _ => Ok(()),
                    })
                }
                _ => Ok(()),
            })
        }
        _ => Ok(()),
    })?;
    // Without its handler a track's kind is unknown, and a video track would
    // escape the pixel cap.
    if track.handler.is_none() {
        return Err(ReadError::Malformed("a track without a handler"));
    }
    Ok(track)
}

/// The metadata in a `meta` box: `keys` names the items of `ilst` by
/// their 1-based index. An anomaly inside hides all of its values.
fn meta<R: Read + Seek>(
    source: &mut Source<R>,
    meta: &BoxHeader,
    tags: &mut Tags,
) -> Result<(), ReadError> {
    optional(source, |source| {
        // ISO's `meta` starts with a version and flags, QuickTime's with its
        // first box, whose size is never 0 there.
        if meta.end.saturating_sub(source.position()) >= 4 && source.peek_array()? == [0; 4] {
            source.skip(4)?;
        }
        let mut keys: Option<Vec<Option<Key>>> = None;
        let mut seen = Seen::default();
        let mut found = Tags::default();
        children(source, meta, |source, header| {
            match &header.kind {
                b"keys" => {
                    seen.first(header)?;
                    let payload = payload(source, header)?;
                    keys = Some(read_keys(source, &payload)?);
                }
                // An `ilst` before its `keys` cannot be named.
                b"ilst" => {
                    seen.first(header)?;
                    if let Some(keys) = &keys {
                        items(source, header, keys, &mut found)?;
                    }
                }
                _ => {}
            }
            Ok(())
        })?;
        tags.merge(found);
        Ok(())
    })
}

/// `keys`: version and flags, the entry count, then each key: its size (these
/// 8 bytes included), its namespace and its name. Each counts toward the
/// file's element cap.
fn read_keys<R: Read + Seek>(
    source: &mut Source<R>,
    keys: &[u8],
) -> Result<Vec<Option<Key>>, ReadError> {
    let count = be_u32(keys, 4).ok_or(ReadError::Malformed("truncated keys"))?;
    let mut entries = &keys[8..];
    let mut found = Vec::new();
    for _ in 0..count {
        source.count_element()?;
        let (entry, rest) = be_u32(entries, 0)
            .and_then(|size| usize::try_from(size).ok())
            .filter(|&size| size >= 8)
            .and_then(|size| entries.split_at_checked(size))
            .ok_or(ReadError::Malformed("a key past its box"))?;
        let key = if &entry[4..8] == b"mdta" {
            Key::from_name(&entry[8..])
        } else {
            None
        };
        found.push(key);
        entries = rest;
    }
    Ok(found)
}

/// `ilst`: one box per item, whose type is its key's 1-based index, holding
/// `data` boxes: the value's type, a locale, then the value. Only the first
/// `data` of an item counts, and only a UTF-8 one.
fn items<R: Read + Seek>(
    source: &mut Source<R>,
    ilst: &BoxHeader,
    keys: &[Option<Key>],
    tags: &mut Tags,
) -> Result<(), ReadError> {
    children(source, ilst, |source, item| {
        let key = u32::from_be_bytes(item.kind)
            .checked_sub(1)
            .and_then(|index| usize::try_from(index).ok())
            .and_then(|index| keys.get(index).copied().flatten());
        let Some(key) = key.filter(|&key| tags.value(key).is_none()) else {
            return Ok(());
        };
        let mut first = true;
        children(source, item, |source, data| {
            if &data.kind == b"data" && first {
                first = false;
                let data = payload(source, data)?;
                if be_u32(&data, 0) == Some(UTF8_VALUE) {
                    *tags.value(key) = data.get(8..).map(<[u8]>::to_vec);
                }
            }
            Ok(())
        })
    })
}

impl Movie {
    /// The geometry of the video tracks: the largest coded size of all of
    /// them, and the presentation of the first enabled one (the first one when
    /// none is enabled).
    fn metadata(self, format: Format) -> Result<VideoMetadata, ReadError> {
        let videos: Vec<&Track> = self
            .tracks
            .iter()
            .filter(|track| track.handler.as_ref() == Some(VIDEO_HANDLER))
            .collect();
        let mut dimensions: Option<Dimensions> = None;
        for track in &videos {
            // The pixel cap needs every video track's coded size.
            let coded = track
                .coded
                .ok_or(ReadError::Malformed("a video track without a coded size"))?;
            if dimensions.is_none_or(|largest| coded.pixels() > largest.pixels()) {
                dimensions = Some(coded);
            }
        }
        let dimensions = dimensions.ok_or(ReadError::Malformed("no video track"))?;
        let shown = videos
            .iter()
            .find(|track| track.header.is_some_and(|header| header.enabled))
            .or(videos.first())
            .ok_or(ReadError::Malformed("no video track"))?;
        Ok(VideoMetadata {
            format,
            dimensions,
            presentation: shown
                .header
                .and_then(|header| header.size)
                .or(shown.coded)
                .unwrap_or(dimensions),
            orientation: shown
                .header
                .map_or(Orientation::Normal, |header| header.orientation),
            shown_track_id: shown.header.and_then(|header| header.track_id),
            duration_ms: self.duration_ms,
            creation_date: self
                .tags
                .creation_date
                .as_deref()
                .and_then(capture::quicktime_date),
            creation_time: self.creation_time,
            camera: exif::camera(self.tags.make.as_deref(), self.tags.model.as_deref()),
        })
    }
}

/// `tkhd`: version and flags, times, track id and duration, then the matrix
/// and the presentation width and height in 16.16 fixed point.
fn track_header(tkhd: &[u8]) -> Option<TrackHeader> {
    // The creation and modification times come before the track id.
    let (times, track_id_at) = match tkhd.first()? {
        0 => (20, 12),
        1 => (32, 20),
        _ => return None,
    };
    let enabled = tkhd.get(3)? & 1 != 0;
    let track_id = be_u32(tkhd, track_id_at)?;
    // After the times: reserved, layer, alternate group, volume and reserved.
    let matrix = 4 + times + 16;
    let [a, b, c, d] = [0, 4, 12, 16].map(|at| be_u32(tkhd, matrix + at));
    let width = be_u32(tkhd, matrix + 36)?;
    let height = be_u32(tkhd, matrix + 40)?;
    let fixed = |value: u32| value.saturating_add(0x8000) >> 16;
    Some(TrackHeader {
        enabled,
        track_id: (track_id != 0).then_some(track_id),
        size: Dimensions::new(fixed(width), fixed(height)).ok(),
        orientation: orientation(a?, b?, c?, d?),
    })
}

/// The orientation a `tkhd` matrix `[a b; c d]` (16.16 fixed point, maps
/// `(x, y)` to `(a x + c y, b x + d y)`) turns the track by; only its signs
/// count, so a scaled matrix turns the same way.
fn orientation(a: u32, b: u32, c: u32, d: u32) -> Orientation {
    let sign = |value: u32| value.cast_signed().signum();
    match [a, b, c, d].map(sign) {
        [1, 0, 0, 1] => Orientation::Normal,
        [-1, 0, 0, 1] => Orientation::MirrorHorizontal,
        [-1, 0, 0, -1] => Orientation::Rotate180,
        [1, 0, 0, -1] => Orientation::MirrorVertical,
        [0, 1, 1, 0] => Orientation::Transpose,
        [0, 1, -1, 0] => Orientation::Rotate90,
        [0, -1, -1, 0] => Orientation::Transverse,
        [0, -1, 1, 0] => Orientation::Rotate270,
        // Any other angle, or a matrix that loses a dimension.
        _ => Orientation::Normal,
    }
}

/// `hdlr`: version and flags, a predefined field, then the handler type.
fn handler(hdlr: &[u8]) -> Option<[u8; 4]> {
    hdlr.get(8..12)?.try_into().ok()
}

/// The largest coded size among the sample entries of an `stsd` payload read
/// as visual ones, or `None` when one cannot be. Each entry counts toward the
/// file's element cap.
fn coded_size<R: Read + Seek>(
    source: &mut Source<R>,
    stsd: &[u8],
) -> Result<Option<Dimensions>, ReadError> {
    // Version and flags, then the entry count.
    let Some(count) = be_u32(stsd, 4) else {
        return Ok(None);
    };
    let mut entries = &stsd[8..];
    let mut largest: Option<Dimensions> = None;
    for _ in 0..count {
        source.count_element()?;
        let Some(size) = be_u32(entries, 0).and_then(|size| usize::try_from(size).ok()) else {
            return Ok(None);
        };
        let Some((entry, rest)) = entries.split_at_checked(size).filter(|_| size >= 8) else {
            return Ok(None);
        };
        // After the entry's header: reserved, data reference index, then
        // 16 bytes of fields before the width and height.
        let (Some(width), Some(height)) = (be_u16(entry, 32), be_u16(entry, 34)) else {
            return Ok(None);
        };
        let Ok(coded) = Dimensions::new(width.into(), height.into()) else {
            return Ok(None);
        };
        if largest.is_none_or(|largest| coded.pixels() > largest.pixels()) {
            largest = Some(coded);
        }
        entries = rest;
    }
    Ok(largest)
}

fn be_u16(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(
        bytes.get(at..at.checked_add(2)?)?.try_into().ok()?,
    ))
}

fn be_u32(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(
        bytes.get(at..at.checked_add(4)?)?.try_into().ok()?,
    ))
}

fn be_u64(bytes: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_be_bytes(
        bytes.get(at..at.checked_add(8)?)?.try_into().ok()?,
    ))
}

/// `mvhd`'s duration in whole milliseconds: version and flags, creation and
/// modification times, the time scale, then the duration, all ones when
/// unknown. Under 1 ms or past what a database integer holds, it counts as
/// unknown.
fn duration_ms(mvhd: &[u8]) -> Option<u64> {
    let (timescale, duration) = match mvhd.first()? {
        0 => (
            be_u32(mvhd, 12)?,
            be_u32(mvhd, 16)
                .filter(|&duration| duration != u32::MAX)?
                .into(),
        ),
        1 => (
            be_u32(mvhd, 20)?,
            be_u64(mvhd, 24).filter(|&duration| duration != u64::MAX)?,
        ),
        _ => return None,
    };
    if timescale == 0 || duration == 0 {
        return None;
    }
    u64::try_from(u128::from(duration) * 1000 / u128::from(timescale))
        .ok()
        .filter(|&ms| ms > 0 && ms <= i64::MAX.cast_unsigned())
}

/// `mvhd`'s creation time: after the version and flags, seconds since
/// 1904-01-01 UTC, 32-bit in version 0 and 64-bit in version 1; 0 is unset.
fn creation_time(mvhd: &[u8]) -> Option<Timestamp> {
    let seconds = match mvhd.first()? {
        0 => be_u32(mvhd, 4)?.into(),
        1 => be_u64(mvhd, 4)?,
        _ => return None,
    };
    if seconds == 0 {
        return None;
    }
    let unix = i64::try_from(seconds)
        .ok()?
        .checked_sub(SECONDS_FROM_1904_TO_1970)?;
    Timestamp::from_second(unix).ok()
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    fn boxed(kind: [u8; 4], payload: &[u8]) -> Vec<u8> {
        let size = u32::try_from(8 + payload.len()).expect("small");
        [&size.to_be_bytes()[..], &kind, payload].concat()
    }

    /// Visits every box of a file, however deep.
    fn walk(bytes: &[u8]) -> Result<u32, ReadError> {
        fn descend(
            source: &mut Source<Cursor<&[u8]>>,
            parent: &BoxHeader,
            boxes: &mut u32,
        ) -> Result<(), ReadError> {
            children(source, parent, |source, header| {
                *boxes += 1;
                descend(source, header, boxes)
            })
        }
        let mut source = Source::new(Cursor::new(bytes))?;
        let mut boxes = 0;
        let file = BoxHeader::root(source.len());
        descend(&mut source, &file, &mut boxes)?;
        Ok(boxes)
    }

    fn nested(levels: u32) -> Vec<u8> {
        (0..levels).fold(Vec::new(), |inner, _| boxed(*b"free", &inner))
    }

    #[test]
    fn nesting_is_capped() {
        assert_eq!(walk(&nested(16)).ok(), Some(16));
        assert!(matches!(
            walk(&nested(17)),
            Err(ReadError::Malformed("boxes nested too deep"))
        ));
    }

    #[test]
    fn a_box_never_goes_past_its_parent() {
        let mut parent = boxed(*b"free", &boxed(*b"free", &[0; 8]));
        // The inner box claims 4 more bytes than its parent holds.
        parent[11] += 4;
        assert!(matches!(
            walk(&parent),
            Err(ReadError::Malformed("box larger than its parent"))
        ));
        assert!(matches!(
            walk(&[0, 0, 0, 16, b'f', b'r', b'e', b'e']),
            Err(ReadError::Malformed("box larger than its parent"))
        ));
    }

    #[test]
    fn a_box_is_never_smaller_than_its_header() {
        for size in 2..8u32 {
            let file = [&size.to_be_bytes()[..], b"free", &[0; 8]].concat();
            assert!(
                matches!(
                    walk(&file),
                    Err(ReadError::Malformed("box smaller than its header"))
                ),
                "size {size}"
            );
        }
        let large = [&[0, 0, 0, 1][..], b"free", &15u64.to_be_bytes()].concat();
        assert!(matches!(
            walk(&large),
            Err(ReadError::Malformed("box smaller than its header"))
        ));
        // A 64-bit size that its parent has no room for, with more file after.
        let inner = [&[0, 0, 0, 1][..], b"free", &[0; 4]].concat();
        let file = [boxed(*b"free", &inner), vec![0; 16]].concat();
        assert!(matches!(
            walk(&file),
            Err(ReadError::Malformed("truncated box"))
        ));
    }

    #[test]
    fn sizes_of_0_and_1_are_read() {
        // 1: a 64-bit size after the type; 0: up to the end of the parent.
        let large = [&[0, 0, 0, 1][..], b"free", &16u64.to_be_bytes()].concat();
        let to_the_end = [&[0, 0, 0, 0][..], b"free"].concat();
        assert_eq!(
            walk(&[large.clone(), large, to_the_end].concat()).ok(),
            Some(3)
        );
        let too_large = [&[0, 0, 0, 1][..], b"free", &17u64.to_be_bytes()].concat();
        assert!(walk(&too_large).is_err());
    }

    #[test]
    fn brands_decide_in_order() {
        // The major brand, a minor version, then the compatible brands.
        let ftyp = |major: &[u8; 4], compatible: &[u8]| [&major[..], &[0; 4], compatible].concat();
        for (major, compatible, format) in [
            (b"qt  ", &b"qt  "[..], Some(Format::Mov)),
            (b"isom", b"isomiso2avc1mp41", Some(Format::Mp4)),
            (b"mp42", b"", Some(Format::Mp4)),
            (b"M4V ", b"", Some(Format::Mp4)),
            (b"iso6", b"", Some(Format::Mp4)),
            // The major brand first, then the compatible ones in order.
            (b"qt  ", b"isom", Some(Format::Mov)),
            (b"isom", b"qt  ", Some(Format::Mp4)),
            (b"3gp4", b"isomqt  ", Some(Format::Mp4)),
            (b"3gp4", b"qt  isom", Some(Format::Mov)),
            // AVIF, then HEIF, win over any other brand.
            (b"avif", b"", Some(Format::Avif)),
            (b"avis", b"", Some(Format::Avif)),
            (b"isom", b"avif", Some(Format::Avif)),
            (b"qt  ", b"isomavis", Some(Format::Avif)),
            (b"heic", b"mif1avif", Some(Format::Avif)),
            (b"heic", b"", Some(Format::Heic)),
            (b"heix", b"", Some(Format::Heic)),
            (b"heim", b"", Some(Format::Heic)),
            (b"heis", b"", Some(Format::Heic)),
            (b"mif1", b"heicmp41", Some(Format::Heic)),
            (b"mif1", b"heix", Some(Format::Heic)),
            (b"isom", b"heim", Some(Format::Heic)),
            (b"msf1", b"heis", Some(Format::Heic)),
            // HEIF of an unknown coding.
            (b"mif1", b"miaf", None),
            (b"iso3", b"iso4iso5", Some(Format::Mp4)),
            // Any other ISO BMFF file.
            (b"M4A ", b"M4A ", None),
            (b"crx ", b"", None),
        ] {
            assert_eq!(
                super::format(&ftyp(major, compatible)),
                format,
                "{major:?} {compatible:?}"
            );
        }
        assert_eq!(super::format(b"isom"), None, "no minor version");
    }

    #[test]
    fn a_rotation_is_read_from_the_matrix_signs() {
        const ONE: u32 = 0x0001_0000;
        const MINUS_ONE: u32 = 0xFFFF_0000;
        assert_eq!(orientation(ONE, 0, 0, ONE), Orientation::Normal);
        assert_eq!(orientation(0, ONE, MINUS_ONE, 0), Orientation::Rotate90);
        assert_eq!(
            orientation(MINUS_ONE, 0, 0, MINUS_ONE),
            Orientation::Rotate180
        );
        assert_eq!(orientation(0, MINUS_ONE, ONE, 0), Orientation::Rotate270);
        assert_eq!(
            orientation(MINUS_ONE, 0, 0, ONE),
            Orientation::MirrorHorizontal
        );
        assert_eq!(
            orientation(ONE, 0, 0, MINUS_ONE),
            Orientation::MirrorVertical
        );
        assert_eq!(orientation(0, ONE, ONE, 0), Orientation::Transpose);
        assert_eq!(
            orientation(0, MINUS_ONE, MINUS_ONE, 0),
            Orientation::Transverse
        );
        assert_eq!(
            orientation(2 * ONE, 0, 0, 2 * ONE),
            Orientation::Normal,
            "scaled"
        );
        assert_eq!(
            orientation(0, 2 * ONE, MINUS_ONE, 0),
            Orientation::Rotate90,
            "scaled"
        );
        // 45°: not a quarter turn.
        assert_eq!(
            orientation(46341, 46341, 0xFFFF_4AFB, 46341),
            Orientation::Normal
        );
        assert_eq!(orientation(0, 0, 0, 0), Orientation::Normal);
    }

    #[test]
    fn durations_are_whole_milliseconds() {
        let v0 = |timescale: u32, duration: u32| {
            [
                &[0; 12][..],
                &timescale.to_be_bytes(),
                &duration.to_be_bytes(),
            ]
            .concat()
        };
        assert_eq!(duration_ms(&v0(600, 1201)), Some(2001));
        assert_eq!(duration_ms(&v0(1000, 1)), Some(1));
        assert_eq!(duration_ms(&v0(90_000, 89)), None, "under 1 ms");
        assert_eq!(duration_ms(&v0(0, 1201)), None, "no time scale");
        assert_eq!(duration_ms(&v0(600, 0)), None);
        assert_eq!(duration_ms(&v0(600, u32::MAX)), None, "unknown");
        assert_eq!(duration_ms(&v0(600, 1201)[..19]), None, "truncated");
        let v1 = |timescale: u32, duration: u64| {
            [
                &[1][..],
                &[0; 19],
                &timescale.to_be_bytes(),
                &duration.to_be_bytes(),
            ]
            .concat()
        };
        assert_eq!(duration_ms(&v1(90_000, 90_000 * 3600)), Some(3_600_000));
        assert_eq!(duration_ms(&v1(90_000, u64::MAX)), None, "unknown");
        assert_eq!(
            duration_ms(&v1(90_000, u64::MAX - 1)),
            Some(204_963_823_041_217_240),
            "large"
        );
        assert_eq!(duration_ms(&v1(1, u64::MAX - 1)), None, "past u64");
        assert_eq!(
            duration_ms(&v1(1000, i64::MAX.cast_unsigned())),
            Some(i64::MAX.cast_unsigned())
        );
        assert_eq!(
            duration_ms(&v1(1000, i64::MAX.cast_unsigned() + 1)),
            None,
            "past i64"
        );
        assert_eq!(duration_ms(&[2; 32]), None, "unknown version");
    }
}
