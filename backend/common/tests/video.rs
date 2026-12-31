//! The metadata reader on videos: the corpus files (made by ffmpeg) and
//! hand-built MP4 boxes that break each rule.

use std::{
    cell::Cell,
    io::{self, Cursor, Read, Seek, SeekFrom},
    rc::Rc,
};

use common::metadata::{
    CaptureDate, Dimensions, Format, Metadata, Orientation, ReadError, VideoMetadata, read,
    read_image, resolve_capture_date,
};
use jiff::{Timestamp, civil::date, tz::Offset};

fn read_video(bytes: &[u8]) -> Result<VideoMetadata, ReadError> {
    match read(Cursor::new(bytes))? {
        Metadata::Video(video) => Ok(video),
        Metadata::Image(_) => Err(ReadError::Malformed("an image, not a video")),
    }
}

fn size(width: u32, height: u32) -> Dimensions {
    Dimensions { width, height }
}

// Corpus files

#[test]
fn corpus_videos_give_their_format_geometry_and_duration() {
    type Case = (
        &'static str,
        &'static [u8],
        Format,
        Dimensions,
        Orientation,
        Dimensions,
    );
    let cases: [Case; 7] = [
        (
            "H.264 with a UTC date",
            include_bytes!("corpus/videos/h264-utc-date.mp4"),
            Format::Mp4,
            size(64, 48),
            Orientation::Normal,
            size(64, 48),
        ),
        (
            "HEVC from a phone",
            include_bytes!("corpus/videos/hevc-quicktime.mov"),
            Format::Mov,
            size(64, 48),
            Orientation::Normal,
            size(64, 48),
        ),
        (
            "VP9",
            include_bytes!("corpus/videos/vp9.mp4"),
            Format::Mp4,
            size(64, 48),
            Orientation::Normal,
            size(64, 48),
        ),
        (
            "turned by its matrix",
            include_bytes!("corpus/videos/rotated.mp4"),
            Format::Mp4,
            size(48, 64),
            Orientation::Rotate90,
            size(64, 48),
        ),
        (
            "no date",
            include_bytes!("corpus/videos/no-date.mov"),
            Format::Mov,
            size(64, 48),
            Orientation::Normal,
            size(64, 48),
        ),
        (
            "moov after mdat",
            include_bytes!("corpus/videos/moov-at-end.mp4"),
            Format::Mp4,
            size(64, 48),
            Orientation::Normal,
            size(64, 48),
        ),
        (
            "a second, larger and disabled video track",
            include_bytes!("corpus/videos/two-video-tracks.mp4"),
            Format::Mp4,
            size(64, 48),
            Orientation::Normal,
            size(128, 96),
        ),
    ];
    for (case, bytes, format, display, orientation, coded) in cases {
        let video = read_video(bytes).expect(case);
        assert_eq!(video.format, format, "{case}");
        assert_eq!(video.display_dimensions(), display, "{case}");
        assert_eq!(video.orientation, orientation, "{case}");
        assert_eq!(video.dimensions, coded, "{case}");
        assert_eq!(video.duration_ms, Some(2000), "{case}");
        assert_eq!(video.shown_track_id, Some(1), "{case}");
    }
}

#[test]
fn corpus_videos_give_their_dates_and_camera() {
    let phone = read_video(include_bytes!("corpus/videos/hevc-quicktime.mov")).expect("read");
    assert_eq!(
        phone.creation_date,
        Some(CaptureDate {
            local: date(2024, 6, 15).at(14, 30, 5, 0),
            offset: Some(Offset::constant(2)),
        })
    );
    assert_eq!(phone.creation_time, None, "mvhd's time is 0");
    assert_eq!(phone.camera.as_deref(), Some("Apple iPhone 15 Pro"));

    let utc = read_video(include_bytes!("corpus/videos/h264-utc-date.mp4")).expect("read");
    assert_eq!(utc.creation_date, None);
    assert_eq!(
        utc.creation_time,
        Some("2024-06-15T12:30:05Z".parse().expect("valid"))
    );
    assert_eq!(utc.camera, None);

    let undated = read_video(include_bytes!("corpus/videos/no-date.mov")).expect("read");
    assert_eq!(
        (undated.creation_date, undated.creation_time, undated.camera),
        (None, None, None)
    );
}

#[test]
fn a_video_is_not_an_image() {
    let bytes = include_bytes!("corpus/videos/h264-utc-date.mp4");
    assert!(matches!(
        read_image(Cursor::new(bytes)),
        Err(ReadError::Unsupported)
    ));
}

// Hand-built files

fn atom(kind: [u8; 4], payload: &[u8]) -> Vec<u8> {
    let size = u32::try_from(8 + payload.len()).expect("small");
    [&size.to_be_bytes()[..], &kind, payload].concat()
}

fn ftyp(major: [u8; 4], compatible: &[u8]) -> Vec<u8> {
    atom(*b"ftyp", &[&major[..], &[0; 4], compatible].concat())
}

const IDENTITY: [i32; 4] = [0x1_0000, 0, 0, 0x1_0000];

/// The enabled flag of a track.
#[derive(Clone, Copy)]
enum Flag {
    Enabled,
    Disabled,
}

use Flag::{Disabled, Enabled};

/// A version 0 `mvhd`.
fn mvhd(timescale: u32, duration: u32) -> Vec<u8> {
    let payload = [
        &[0; 12][..],
        &timescale.to_be_bytes(),
        &duration.to_be_bytes(),
        &[0; 80],
    ]
    .concat();
    atom(*b"mvhd", &payload)
}

/// A version 0 `tkhd` with its `[a b; c d]` matrix and 16.16 size.
fn tkhd(flag: Flag, matrix: [i32; 4], width: u32, height: u32) -> Vec<u8> {
    tkhd_fixed(0, flag, matrix, width << 16, height << 16)
}

/// A `tkhd` of a version, with its size in 16.16 fixed point.
fn tkhd_fixed(version: u8, flag: Flag, matrix: [i32; 4], width: u32, height: u32) -> Vec<u8> {
    let [a, b, c, d] = matrix.map(i32::to_be_bytes);
    let times = if version == 0 { 20 } else { 32 };
    let payload = [
        &[version, 0, 0, u8::from(matches!(flag, Enabled))][..],
        &vec![0; times + 16],
        &a,
        &b,
        &[0; 4],
        &c,
        &d,
        &[0; 12],
        &0x4000_0000_i32.to_be_bytes(),
        &width.to_be_bytes(),
        &height.to_be_bytes(),
    ]
    .concat();
    atom(*b"tkhd", &payload)
}

/// A `tkhd` from [`tkhd_fixed`] given a track ID.
fn numbered(mut tkhd: Vec<u8>, track_id: u32) -> Vec<u8> {
    // Past the box header, version and flags, and both times.
    let at = if tkhd[8] == 0 { 20 } else { 28 };
    tkhd[at..at + 4].copy_from_slice(&track_id.to_be_bytes());
    tkhd
}

fn hdlr(handler: [u8; 4]) -> Vec<u8> {
    atom(*b"hdlr", &[&[0; 8][..], &handler, &[0; 13]].concat())
}

/// An `stsd` with one visual sample entry per coded size.
fn stsd(sizes: &[(u16, u16)]) -> Vec<u8> {
    let count = u32::try_from(sizes.len()).expect("few");
    let entries: Vec<u8> = sizes
        .iter()
        .flat_map(|&(width, height)| {
            let entry = [
                &[0; 24][..],
                &width.to_be_bytes(),
                &height.to_be_bytes(),
                &[0; 50],
            ]
            .concat();
            atom(*b"avc1", &entry)
        })
        .collect();
    atom(
        *b"stsd",
        &[&[0; 4][..], &count.to_be_bytes(), &entries].concat(),
    )
}

fn trak(tkhd: &[u8], handler: [u8; 4], stsd: &[u8]) -> Vec<u8> {
    let stbl = atom(*b"stbl", stsd);
    let minf = atom(*b"minf", &stbl);
    let mdia = atom(*b"mdia", &[hdlr(handler), minf].concat());
    atom(*b"trak", &[tkhd, &mdia].concat())
}

fn video_trak(flag: Flag, display: (u32, u32), coded: (u16, u16)) -> Vec<u8> {
    trak(
        &tkhd(flag, IDENTITY, display.0, display.1),
        *b"vide",
        &stsd(&[coded]),
    )
}

/// A `moov` with an `mvhd` of 1.5 s and the tracks.
fn moov(traks: &[Vec<u8>]) -> Vec<u8> {
    atom(*b"moov", &[mvhd(1000, 1500), traks.concat()].concat())
}

/// An MP4: `ftyp`, then `moov`.
fn mp4(traks: &[Vec<u8>]) -> Vec<u8> {
    [ftyp(*b"isom", b"isomiso2"), moov(traks)].concat()
}

fn malformed(bytes: &[u8]) -> &'static str {
    match read_video(bytes) {
        Err(ReadError::Malformed(reason)) => reason,
        other => panic!("not malformed: {other:?}"),
    }
}

#[test]
fn a_minimal_mp4_is_read() {
    let video = read_video(&mp4(&[video_trak(Enabled, (1920, 1080), (1920, 1088))])).expect("read");
    assert_eq!(
        video,
        VideoMetadata {
            format: Format::Mp4,
            dimensions: size(1920, 1088),
            presentation: size(1920, 1080),
            orientation: Orientation::Normal,
            shown_track_id: None,
            duration_ms: Some(1500),
            creation_date: None,
            creation_time: None,
            camera: None,
        }
    );
}

#[test]
fn the_brands_decide_the_format() {
    let moov = moov(&[video_trak(Enabled, (64, 48), (64, 48))]);
    let with = |ftyp: Vec<u8>| [ftyp, moov.clone()].concat();
    assert_eq!(
        read_video(&with(ftyp(*b"qt  ", b"qt  ")))
            .expect("MOV")
            .format,
        Format::Mov
    );
    assert!(matches!(
        read(Cursor::new(with(ftyp(*b"M4A ", b"")))),
        Err(ReadError::Unsupported)
    ));
    // A photo by any of its brands, so one without its primary image.
    for photo in [ftyp(*b"isom", b"avif"), ftyp(*b"heic", b"mif1")] {
        assert!(matches!(
            read(Cursor::new(with(photo))),
            Err(ReadError::Malformed(_))
        ));
    }
}

#[test]
fn the_first_enabled_video_track_is_shown_and_the_largest_is_capped() {
    let audio = trak(
        &tkhd(Enabled, IDENTITY, 0, 0),
        *b"soun",
        &atom(*b"stsd", &[0; 8]),
    );
    let video = read_video(&mp4(&[
        audio,
        video_trak(Disabled, (640, 480), (640, 480)),
        video_trak(Enabled, (320, 240), (320, 240)),
        video_trak(Enabled, (1280, 720), (3840, 2160)),
    ]))
    .expect("read");
    assert_eq!(video.presentation, size(320, 240), "the first enabled one");
    assert_eq!(video.dimensions, size(3840, 2160), "the largest coded size");

    let none_enabled = read_video(&mp4(&[
        video_trak(Disabled, (640, 480), (640, 480)),
        video_trak(Disabled, (320, 240), (320, 240)),
    ]))
    .expect("read");
    assert_eq!(none_enabled.presentation, size(640, 480), "the first one");
}

#[test]
fn the_shown_track_is_named_by_its_id() {
    let numbered_trak = |flag, track_id, version| {
        let tkhd = tkhd_fixed(version, flag, IDENTITY, 64 << 16, 48 << 16);
        trak(&numbered(tkhd, track_id), *b"vide", &stsd(&[(64, 48)]))
    };
    let video = read_video(&mp4(&[
        numbered_trak(Disabled, 7, 0),
        numbered_trak(Enabled, 9, 0),
        numbered_trak(Enabled, 3, 0),
    ]))
    .expect("read");
    assert_eq!(video.shown_track_id, Some(9), "the first enabled one");
    let version_1 = read_video(&mp4(&[numbered_trak(Enabled, 0x0102_0304, 1)])).expect("read");
    assert_eq!(version_1.shown_track_id, Some(0x0102_0304));
    let zero = read_video(&mp4(&[numbered_trak(Enabled, 0, 0)])).expect("read");
    assert_eq!(zero.shown_track_id, None, "no track may be 0");
    let without_tkhd = trak(&[], *b"vide", &stsd(&[(640, 360)]));
    let unreadable = read_video(&mp4(&[without_tkhd])).expect("read");
    assert_eq!(unreadable.shown_track_id, None);
}

#[test]
fn the_largest_sample_entry_counts() {
    let track = trak(
        &tkhd(Enabled, IDENTITY, 64, 48),
        *b"vide",
        &stsd(&[(64, 48), (4000, 3000), (128, 96)]),
    );
    assert_eq!(
        read_video(&mp4(&[track])).expect("read").dimensions,
        size(4000, 3000)
    );
}

#[test]
fn the_coded_size_is_shown_when_tkhd_cannot_be_read() {
    let without_tkhd = trak(&[], *b"vide", &stsd(&[(640, 360)]));
    let zero_size = trak(
        &tkhd(Enabled, IDENTITY, 0, 0),
        *b"vide",
        &stsd(&[(640, 360)]),
    );
    let short_tkhd = trak(&atom(*b"tkhd", &[0; 40]), *b"vide", &stsd(&[(640, 360)]));
    for track in [without_tkhd, zero_size, short_tkhd] {
        let video = read_video(&mp4(&[track])).expect("read");
        assert_eq!(video.display_dimensions(), size(640, 360));
        assert_eq!(video.orientation, Orientation::Normal);
    }
}

#[test]
fn a_quarter_turn_swaps_the_display_size() {
    let turned = trak(
        &tkhd(Enabled, [0, 0x1_0000, -0x1_0000, 0], 1920, 1080),
        *b"vide",
        &stsd(&[(1920, 1080)]),
    );
    let video = read_video(&mp4(&[turned])).expect("read");
    assert_eq!(video.orientation, Orientation::Rotate90);
    assert_eq!(video.display_dimensions(), size(1080, 1920));
    assert_eq!(video.dimensions, size(1920, 1080), "the coded size stays");
}

#[test]
fn an_unknown_duration_is_absent() {
    let moov = atom(
        *b"moov",
        &[mvhd(0, 1500), video_trak(Enabled, (64, 48), (64, 48))].concat(),
    );
    let video = read_video(&[ftyp(*b"mp42", b""), moov].concat()).expect("read");
    assert_eq!(video.duration_ms, None);
}

#[test]
fn unreadable_dimensions_are_an_error() {
    let audio_only = trak(&tkhd(Enabled, IDENTITY, 0, 0), *b"soun", &stsd(&[(0, 0)]));
    assert_eq!(malformed(&mp4(&[audio_only])), "no video track");
    let no_stsd = trak(&tkhd(Enabled, IDENTITY, 64, 48), *b"vide", &[]);
    let zero_coded = trak(
        &tkhd(Enabled, IDENTITY, 64, 48),
        *b"vide",
        &stsd(&[(0, 48)]),
    );
    let short_entry = trak(
        &tkhd(Enabled, IDENTITY, 64, 48),
        *b"vide",
        &atom(
            *b"stsd",
            &[&[0; 4][..], &1u32.to_be_bytes(), &atom(*b"avc1", &[0; 20])].concat(),
        ),
    );
    let missing_entry = trak(
        &tkhd(Enabled, IDENTITY, 64, 48),
        *b"vide",
        &atom(
            *b"stsd",
            &[&[0; 4][..], &2u32.to_be_bytes(), &stsd(&[(64, 48)])[16..]].concat(),
        ),
    );
    for track in [no_stsd, zero_coded, short_entry, missing_entry] {
        // Even next to a readable video track: the pixel cap needs them all.
        let file = mp4(&[video_trak(Enabled, (64, 48), (64, 48)), track]);
        assert_eq!(malformed(&file), "a video track without a coded size");
    }
    assert_eq!(malformed(&[ftyp(*b"isom", b"")].concat()), "no moov box");
}

#[test]
fn broken_boxes_are_an_error() {
    let file = mp4(&[video_trak(Enabled, (64, 48), (64, 48))]);
    for cut in [file.len() - 1, 40, 30] {
        assert!(
            matches!(read_video(&file[..cut]), Err(ReadError::Malformed(_))),
            "cut at {cut}"
        );
    }
    // A track that claims more than its moov holds.
    let mut longer = file;
    let trak = longer
        .windows(4)
        .position(|window| window == b"trak")
        .expect("a trak");
    longer[trak - 1] += 8;
    assert_eq!(malformed(&longer), "box larger than its parent");
}

#[test]
fn a_box_read_whole_has_a_cap() {
    let huge = atom(*b"tkhd", &vec![0; 1024 * 1024 + 1]);
    let file = mp4(&[trak(&huge, *b"vide", &stsd(&[(64, 48)]))]);
    assert_eq!(malformed(&file), "metadata block over its size cap");
}

#[test]
fn the_boxes_read_have_a_cap() {
    let padding: Vec<u8> = (0..10_000).flat_map(|_| atom(*b"free", &[])).collect();
    let file = [
        ftyp(*b"isom", b""),
        padding,
        moov(&[video_trak(Enabled, (64, 48), (64, 48))]),
    ]
    .concat();
    assert_eq!(malformed(&file), "too many elements");
}

#[test]
fn a_box_that_appears_once_cannot_repeat() {
    let tkhd = tkhd(Enabled, IDENTITY, 64, 48);
    let hdlr = hdlr(*b"vide");
    let small = stsd(&[(64, 48)]);
    let huge = stsd(&[(16_000, 16_000)]);
    let stbl = |stsds: &[&[u8]]| atom(*b"stbl", &stsds.concat());
    let minf = |stbls: &[&[u8]]| atom(*b"minf", &stbls.concat());
    let mdia = |children: &[&[u8]]| atom(*b"mdia", &children.concat());
    let one = |children: &[&[u8]]| atom(*b"trak", &children.concat());
    let cases = [
        one(&[&tkhd, &mdia(&[&hdlr, &minf(&[&stbl(&[&huge, &small])])])]),
        one(&[
            &tkhd,
            &mdia(&[&hdlr, &minf(&[&stbl(&[&huge]), &stbl(&[&small])])]),
        ]),
        one(&[
            &tkhd,
            &mdia(&[&hdlr, &minf(&[&stbl(&[&huge])]), &minf(&[&stbl(&[&small])])]),
        ]),
        one(&[
            &tkhd,
            &mdia(&[&hdlr, &minf(&[&stbl(&[&huge])])]),
            &mdia(&[&hdlr, &minf(&[&stbl(&[&small])])]),
        ]),
        // A second handler would turn the track into something else.
        one(&[
            &tkhd,
            &mdia(&[&hdlr, &minf(&[&stbl(&[&huge])]), &self::hdlr(*b"soun")]),
        ]),
        one(&[&tkhd, &tkhd, &mdia(&[&hdlr, &minf(&[&stbl(&[&small])])])]),
    ];
    for (index, track) in cases.into_iter().enumerate() {
        assert_eq!(
            malformed(&mp4(&[track])),
            "a box repeated where it appears once",
            "case {index}"
        );
    }
    let two_mvhd = atom(
        *b"moov",
        &[
            mvhd(1000, 1),
            mvhd(1000, 2),
            video_trak(Enabled, (64, 48), (64, 48)),
        ]
        .concat(),
    );
    assert_eq!(
        malformed(&[ftyp(*b"isom", b""), two_mvhd].concat()),
        "a box repeated where it appears once"
    );
}

#[test]
fn a_track_without_its_handler_is_an_error() {
    let huge = stsd(&[(16_000, 16_000)]);
    let tkhd = tkhd(Enabled, IDENTITY, 64, 48);
    let minf = atom(*b"minf", &atom(*b"stbl", &huge));
    let cases = [
        atom(*b"trak", &[tkhd.clone(), atom(*b"mdia", &minf)].concat()),
        // Too short to hold the handler type.
        atom(
            *b"trak",
            &[
                tkhd.clone(),
                atom(*b"mdia", &[atom(*b"hdlr", &[0; 8]), minf.clone()].concat()),
            ]
            .concat(),
        ),
        // `stsd` where it does not belong, and no `mdia`.
        atom(*b"trak", &[tkhd, huge].concat()),
    ];
    for track in cases {
        let file = mp4(&[video_trak(Enabled, (64, 48), (64, 48)), track]);
        assert_eq!(malformed(&file), "a track without a handler");
    }
}

#[test]
fn a_jpeg_whose_bytes_spell_ftyp_is_a_jpeg() {
    // A comment segment of 0x6674 bytes: "ft", then "yp" in its payload.
    let jpeg = include_bytes!("fixtures/plain.jpg");
    let comment = [&[0xFF, 0xFE, 0x66, 0x74][..], b"yp", &vec![0; 0x6674 - 4]].concat();
    let file = [&jpeg[..2], &comment, &jpeg[2..]].concat();
    assert_eq!(&file[4..8], b"ftyp");
    let image = read_image(Cursor::new(file)).expect("a JPEG");
    assert_eq!((image.format, image.dimensions), (Format::Jpeg, size(7, 5)));
}

#[test]
fn a_version_1_tkhd_and_fractional_sizes_are_read() {
    let half = 0x8000;
    let track = trak(
        &tkhd_fixed(
            1,
            Enabled,
            IDENTITY,
            (1919 << 16) + half,
            (1080 << 16) + half - 1,
        ),
        *b"vide",
        &stsd(&[(1920, 1080)]),
    );
    let video = read_video(&mp4(&[track])).expect("read");
    assert_eq!(video.presentation, size(1920, 1080), "to the nearest pixel");
    // Under half a pixel is no size: the coded one is shown.
    let tiny = trak(
        &tkhd_fixed(1, Enabled, IDENTITY, half - 1, 48 << 16),
        *b"vide",
        &stsd(&[(640, 360)]),
    );
    assert_eq!(
        read_video(&mp4(&[tiny])).expect("read").presentation,
        size(640, 360)
    );
}

#[test]
fn sample_entries_have_caps() {
    let lying_count = trak(
        &tkhd(Enabled, IDENTITY, 64, 48),
        *b"vide",
        &atom(
            *b"stsd",
            &[
                &[0; 4][..],
                &u32::MAX.to_be_bytes(),
                &stsd(&[(64, 48)])[16..],
            ]
            .concat(),
        ),
    );
    assert_eq!(
        malformed(&mp4(&[lying_count])),
        "a video track without a coded size"
    );
    let many = trak(
        &tkhd(Enabled, IDENTITY, 64, 48),
        *b"vide",
        &stsd(&vec![(64, 48); 10_000]),
    );
    assert_eq!(malformed(&mp4(&[many])), "too many elements");
}

/// A file of `len` bytes, zero but for `head` at its start and `tail` at its
/// end, that counts the bytes read from it.
struct Sparse {
    head: Vec<u8>,
    tail: Vec<u8>,
    len: u64,
    position: u64,
    read: Rc<Cell<u64>>,
}

impl Read for Sparse {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let byte = |at: u64| {
            let tail_start = self.len - u64::try_from(self.tail.len()).expect("small");
            if let Some(&byte) = usize::try_from(at).ok().and_then(|at| self.head.get(at)) {
                byte
            } else if at >= tail_start {
                self.tail[usize::try_from(at - tail_start).expect("small")]
            } else {
                0
            }
        };
        let left = usize::try_from(self.len - self.position).unwrap_or(usize::MAX);
        let count = buffer.len().min(left);
        for (offset, slot) in (0..).zip(&mut buffer[..count]) {
            *slot = byte(self.position + offset);
        }
        let count_u64 = u64::try_from(count).expect("small");
        self.position += count_u64;
        self.read.set(self.read.get() + count_u64);
        Ok(count)
    }
}

impl Seek for Sparse {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let position = match to {
            SeekFrom::Start(offset) => Some(offset),
            SeekFrom::End(offset) => self.len.checked_add_signed(offset),
            SeekFrom::Current(offset) => self.position.checked_add_signed(offset),
        };
        self.position = position.ok_or_else(|| io::Error::other("before the start"))?;
        Ok(self.position)
    }
}

#[test]
fn a_moov_after_5_gib_of_mdat_is_found_reading_a_few_kib() {
    const MDAT: u64 = 5 << 30;
    let moov = moov(&[video_trak(Enabled, (64, 48), (64, 48))]);
    let head = [
        ftyp(*b"isom", b""),
        [&[0, 0, 0, 1][..], b"mdat", &(16 + MDAT).to_be_bytes()].concat(),
    ]
    .concat();
    let read = Rc::new(Cell::new(0));
    let len = u64::try_from(head.len() + moov.len()).expect("small") + MDAT;
    let file = Sparse {
        head,
        tail: moov,
        len,
        position: 0,
        read: Rc::clone(&read),
    };
    let video = match common::metadata::read(file).expect("read") {
        Metadata::Video(video) => video,
        Metadata::Image(image) => panic!("an image: {image:?}"),
    };
    assert_eq!(video.presentation, size(64, 48));
    assert!(read.get() < 64 * 1024, "{} bytes read", read.get());
}

// Dates and camera

/// A `moov` with the `mvhd`, the other boxes, then one 64 × 48 video track,
/// which a broken box before it must not hide.
fn movie(mvhd: Vec<u8>, boxes: &[Vec<u8>]) -> Vec<u8> {
    let track = video_trak(Enabled, (64, 48), (64, 48));
    let moov = atom(*b"moov", &[mvhd, boxes.concat(), track].concat());
    [ftyp(*b"qt  ", b"qt  "), moov].concat()
}

/// An `mvhd` of a version, created at a number of seconds since 1904.
fn mvhd_created(version: u8, seconds: u64) -> Vec<u8> {
    let payload = if version == 0 {
        let seconds = u32::try_from(seconds).expect("a version 0 time");
        [
            &[0; 4][..],
            &seconds.to_be_bytes(),
            &[0; 4],
            &[0, 0, 3, 232],
            &[0; 84],
        ]
        .concat()
    } else {
        [
            &[1, 0, 0, 0][..],
            &seconds.to_be_bytes(),
            &[0; 8],
            &[0, 0, 3, 232],
            &[0; 92],
        ]
        .concat()
    };
    atom(*b"mvhd", &payload)
}

/// A `keys` box naming each item, in the `mdta` namespace unless given.
fn keys(names: &[(&[u8; 4], &str)]) -> Vec<u8> {
    let count = u32::try_from(names.len()).expect("few");
    let entries: Vec<u8> = names
        .iter()
        .flat_map(|(namespace, name)| {
            let size = u32::try_from(8 + name.len()).expect("short");
            [&size.to_be_bytes()[..], &namespace[..], name.as_bytes()].concat()
        })
        .collect();
    atom(
        *b"keys",
        &[&[0; 4][..], &count.to_be_bytes(), &entries].concat(),
    )
}

/// A `data` box: the value's type (1 for UTF-8), a locale, then the value.
fn data(kind: u32, value: &[u8]) -> Vec<u8> {
    atom(
        *b"data",
        &[&kind.to_be_bytes()[..], &[0; 4], value].concat(),
    )
}

/// An `ilst` item for a key's 1-based index, holding its boxes.
fn item(index: u32, boxes: &[Vec<u8>]) -> Vec<u8> {
    atom(index.to_be_bytes(), &boxes.concat())
}

/// A `meta` as Apple writes it, without a version and flags, holding its boxes.
fn meta(boxes: &[Vec<u8>]) -> Vec<u8> {
    atom(*b"meta", &[hdlr(*b"mdta"), boxes.concat()].concat())
}

/// An ISO `meta`, a full box, inside `udta`, as ffmpeg writes it.
fn udta_meta(boxes: &[Vec<u8>]) -> Vec<u8> {
    let meta = atom(
        *b"meta",
        &[&[0; 4][..], &hdlr(*b"mdta"), &boxes.concat()].concat(),
    );
    atom(*b"udta", &meta)
}

const CREATION_DATE: &str = "com.apple.quicktime.creationdate";
const MAKE: &str = "com.apple.quicktime.make";
const MODEL: &str = "com.apple.quicktime.model";

fn tagged(meta: Vec<u8>) -> VideoMetadata {
    read_video(&movie(mvhd(1000, 1500), &[meta])).expect("read")
}

#[test]
fn quicktime_tags_are_read_from_either_meta() {
    let names = keys(&[(b"mdta", CREATION_DATE), (b"mdta", MAKE), (b"mdta", MODEL)]);
    let list = atom(
        *b"ilst",
        &[
            item(3, &[data(1, b"Apple iPhone 15")]),
            item(1, &[data(1, b"2024-06-15T14:30:05-0500")]),
            item(2, &[data(1, b"Apple")]),
        ]
        .concat(),
    );
    let expected_date = Some(CaptureDate {
        local: date(2024, 6, 15).at(14, 30, 5, 0),
        offset: Some(Offset::constant(-5)),
    });
    for video in [
        tagged(meta(&[names.clone(), list.clone()])),
        tagged(udta_meta(&[names, list])),
    ] {
        assert_eq!(video.creation_date, expected_date);
        assert_eq!(
            video.camera.as_deref(),
            Some("Apple iPhone 15"),
            "no repeated make"
        );
        assert_eq!(video.dimensions, size(64, 48));
    }
}

#[test]
fn the_first_value_of_each_tag_wins() {
    let first = meta(&[
        keys(&[(b"mdta", MAKE)]),
        atom(
            *b"ilst",
            &[item(1, &[data(1, b"Sony")]), item(1, &[data(1, b"Nikon")])].concat(),
        ),
    ]);
    let second = udta_meta(&[
        keys(&[(b"mdta", MAKE), (b"mdta", MODEL)]),
        atom(
            *b"ilst",
            &[
                item(1, &[data(1, b"Canon")]),
                item(2, &[data(1, b"ILCE-7M4")]),
            ]
            .concat(),
        ),
    ]);
    let video = read_video(&movie(mvhd(1000, 1500), &[first, second])).expect("read");
    assert_eq!(video.camera.as_deref(), Some("Sony ILCE-7M4"));
}

#[test]
fn malformed_tags_are_absent_and_the_video_is_read() {
    let names = || keys(&[(b"mdta", MAKE)]);
    let make = |boxes: &[Vec<u8>]| atom(*b"ilst", &item(1, boxes));
    let mut past_its_box = keys(&[(b"mdta", MAKE)]);
    // The key claims more bytes than `keys` holds.
    past_its_box[19] += 1;
    let mut box_past_its_parent = make(&[data(1, b"Sony")]);
    box_past_its_parent[11] += 64;
    let cases: [(&str, Vec<u8>); 10] = [
        (
            "a key past its box",
            meta(&[past_its_box, make(&[data(1, b"Sony")])]),
        ),
        (
            "a box past its parent",
            meta(&[names(), box_past_its_parent]),
        ),
        (
            "ilst before keys",
            meta(&[make(&[data(1, b"Sony")]), names()]),
        ),
        ("not UTF-8", meta(&[names(), make(&[data(2, b"\0S\0o")])])),
        (
            "only the first data counts",
            meta(&[names(), make(&[data(2, b"x"), data(1, b"Sony")])]),
        ),
        (
            "index 0",
            meta(&[names(), atom(*b"ilst", &item(0, &[data(1, b"Sony")]))]),
        ),
        (
            "index past the keys",
            meta(&[names(), atom(*b"ilst", &item(2, &[data(1, b"Sony")]))]),
        ),
        (
            "another namespace",
            meta(&[keys(&[(b"udta", MAKE)]), make(&[data(1, b"Sony")])]),
        ),
        (
            "two keys",
            meta(&[names(), names(), make(&[data(1, b"Sony")])]),
        ),
        (
            "a value over the box cap",
            meta(&[names(), make(&[data(1, &vec![b'a'; 1024 * 1024])])]),
        ),
    ];
    for (case, meta) in cases {
        let video = tagged(meta);
        assert_eq!(video.camera, None, "{case}");
        assert_eq!(video.dimensions, size(64, 48), "{case}");
    }
    let bad_date = meta(&[
        keys(&[(b"mdta", CREATION_DATE)]),
        make(&[data(1, b"yesterday")]),
    ]);
    assert_eq!(tagged(bad_date).creation_date, None);
}

#[test]
fn the_mvhd_creation_time_is_utc_since_1904() {
    let at = |version, seconds| {
        read_video(&movie(mvhd_created(version, seconds), &[]))
            .expect("read")
            .creation_time
    };
    let june_2024 = Some("2024-06-15T12:30:05Z".parse::<Timestamp>().expect("valid"));
    assert_eq!(at(0, 3_801_299_405), june_2024);
    assert_eq!(at(1, 3_801_299_405), june_2024);
    assert_eq!(at(0, 0), None, "unset");
    assert_eq!(at(1, 0), None, "unset");
    assert_eq!(at(1, u64::MAX), None, "past any date");
    assert_eq!(
        at(0, 1),
        Some("1904-01-01T00:00:01Z".parse().expect("valid")),
        "only 0 is unset"
    );
    assert_eq!(
        at(0, u32::MAX.into()),
        Some("2040-02-06T06:28:15Z".parse().expect("valid")),
        "the resolution, not the reader, drops dates past now"
    );
    for (case, payload) in [
        ("truncated version 0", vec![0, 0, 0, 0, 0xE2, 0x93]),
        (
            "truncated version 1",
            vec![1, 0, 0, 0, 0, 0, 0, 0, 0xE2, 0x93],
        ),
        (
            "unknown version",
            [&[2, 0, 0, 0][..], &[0xE2; 104]].concat(),
        ),
    ] {
        let video = read_video(&movie(atom(*b"mvhd", &payload), &[])).expect(case);
        assert_eq!(video.creation_time, None, "{case}");
    }
}

#[test]
fn the_file_dates_feed_the_capture_date() {
    let uploaded_at: Timestamp = "2026-11-28T12:00:00Z".parse().expect("valid");
    let resolve = |bytes: &[u8]| {
        let video = read_video(bytes).expect("read");
        resolve_capture_date(video.file_dates(), 0, Some("Europe/Madrid"), uploaded_at)
    };
    let phone = resolve(include_bytes!("corpus/videos/hevc-quicktime.mov"));
    assert_eq!(phone.local, date(2024, 6, 15).at(14, 30, 5, 0));
    assert_eq!(phone.offset, Some(Offset::constant(2)), "its own offset");
    let utc = resolve(include_bytes!("corpus/videos/h264-utc-date.mp4"));
    assert_eq!(utc.local, date(2024, 6, 15).at(14, 30, 5, 0));
    assert_eq!(
        utc.offset,
        Some(Offset::constant(2)),
        "through the client zone"
    );
    let undated = resolve(include_bytes!("corpus/videos/no-date.mov"));
    assert_eq!(undated.local, date(1970, 1, 1).at(1, 0, 0, 0), "the mtime");
}

#[test]
fn an_anomaly_anywhere_in_a_meta_hides_all_of_its_values() {
    let names = || keys(&[(b"mdta", MAKE), (b"mdta", MODEL)]);
    let sony = || item(1, &[data(1, b"Sony")]);
    let cases: [(&str, Vec<u8>); 4] = [
        (
            "keys repeated after ilst",
            meta(&[names(), atom(*b"ilst", &sony()), names()]),
        ),
        (
            "ilst repeated",
            meta(&[names(), atom(*b"ilst", &sony()), atom(*b"ilst", &sony())]),
        ),
        (
            "a second item over the box cap",
            meta(&[
                names(),
                atom(
                    *b"ilst",
                    &[sony(), item(2, &[data(1, &vec![b'a'; 1024 * 1024])])].concat(),
                ),
            ]),
        ),
        (
            "a lying key count",
            meta(&[
                atom(
                    *b"keys",
                    &[&[0; 4][..], &u32::MAX.to_be_bytes(), &names()[16..]].concat(),
                ),
                atom(*b"ilst", &sony()),
            ]),
        ),
    ];
    for (case, meta) in cases {
        let video = tagged(meta);
        assert_eq!(video.camera, None, "{case}");
        assert_eq!(video.dimensions, size(64, 48), "{case}");
    }
}

#[test]
fn a_broken_udta_hides_only_what_follows_a_whole_meta() {
    let sony = meta(&[
        keys(&[(b"mdta", MAKE)]),
        atom(*b"ilst", &item(1, &[data(1, b"Sony")])),
    ]);
    let mut past_its_parent = atom(*b"free", &[0; 8]);
    past_its_parent[3] += 64;
    let broken = atom(*b"udta", &past_its_parent);
    assert_eq!(tagged(broken).dimensions, size(64, 48), "a broken udta");
    // QuickTime may end `udta` with 4 zero bytes, too short for a box.
    let terminated = atom(*b"udta", &[sony, vec![0; 4]].concat());
    assert_eq!(tagged(terminated).camera.as_deref(), Some("Sony"));
}

#[test]
fn metadata_counts_toward_the_element_cap_wherever_it_sits() {
    let many = || {
        let names = vec![(b"mdta", "x"); 10_000];
        meta(&[keys(&names)])
    };
    assert_eq!(
        malformed(&movie(mvhd(1000, 1500), &[many()])),
        "too many elements"
    );
    let track = video_trak(Enabled, (64, 48), (64, 48));
    let after = atom(*b"moov", &[mvhd(1000, 1500), track, many()].concat());
    assert_eq!(
        malformed(&[ftyp(*b"qt  ", b"qt  "), after].concat()),
        "too many elements"
    );
}

/// Fails every read after `limit` bytes with a real I/O error.
struct FailingReader {
    inner: Cursor<Vec<u8>>,
    limit: u64,
}

impl Read for FailingReader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.inner.position() >= self.limit {
            return Err(io::Error::other("disk on fire"));
        }
        self.inner.read(buffer)
    }
}

impl Seek for FailingReader {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        self.inner.seek(position)
    }
}

#[test]
fn io_errors_inside_metadata_still_fail_the_read() {
    // The first buffered read ends inside the `free` box; the next read, of
    // `keys` past it, fails.
    let meta = meta(&[atom(*b"free", &vec![0; 20_000]), keys(&[(b"mdta", MAKE)])]);
    let reader = FailingReader {
        inner: Cursor::new(movie(mvhd(1000, 1500), &[meta])),
        limit: 100,
    };
    assert!(matches!(read(reader), Err(ReadError::Io(_))));
}
