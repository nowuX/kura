//! The metadata reader on real files (made by libvips and exiftool) and on
//! hand-built ones that break each rule.

use std::io::{self, Cursor, Read, Seek, SeekFrom};

use common::metadata::{Dimensions, Format, ImageMetadata, Orientation, ReadError, read_image};

fn read(bytes: &[u8]) -> Result<ImageMetadata, ReadError> {
    read_image(Cursor::new(bytes))
}

fn read_ok(bytes: &[u8]) -> ImageMetadata {
    read(bytes).expect("the image must be readable")
}

const SEVEN_BY_FIVE: Dimensions = Dimensions {
    width: 7,
    height: 5,
};

// Real files

#[test]
fn real_files_give_format_dimensions_and_orientation() {
    let cases: [(&[u8], Format, Orientation); 9] = [
        (
            include_bytes!("fixtures/plain.jpg"),
            Format::Jpeg,
            Orientation::Normal,
        ),
        (
            include_bytes!("fixtures/progressive.jpg"),
            Format::Jpeg,
            Orientation::Normal,
        ),
        (
            include_bytes!("fixtures/rotated-plain.jpg"),
            Format::Jpeg,
            Orientation::Rotate90,
        ),
        (
            include_bytes!("fixtures/plain.png"),
            Format::Png,
            Orientation::Normal,
        ),
        (
            include_bytes!("fixtures/rotated-plain.png"),
            Format::Png,
            Orientation::Rotate90,
        ),
        (
            include_bytes!("fixtures/lossy.webp"),
            Format::Webp,
            Orientation::Normal,
        ),
        (
            include_bytes!("fixtures/lossless.webp"),
            Format::Webp,
            Orientation::Normal,
        ),
        (
            include_bytes!("fixtures/rotated-lossy.webp"),
            Format::Webp,
            Orientation::Rotate90,
        ),
        (
            include_bytes!("fixtures/rotated-lossless.webp"),
            Format::Webp,
            Orientation::Rotate90,
        ),
    ];
    for (index, (bytes, format, orientation)) in cases.into_iter().enumerate() {
        let metadata = read_ok(bytes);
        assert_eq!(metadata.format, format, "case {index}");
        assert_eq!(metadata.dimensions, SEVEN_BY_FIVE, "case {index}");
        assert_eq!(metadata.orientation, orientation, "case {index}");
    }
}

#[test]
fn every_exif_orientation_is_read() {
    let cases: [(&[u8], Orientation); 8] = [
        (
            include_bytes!("fixtures/orientation-1.jpg"),
            Orientation::Normal,
        ),
        (
            include_bytes!("fixtures/orientation-2.jpg"),
            Orientation::MirrorHorizontal,
        ),
        (
            include_bytes!("fixtures/orientation-3.jpg"),
            Orientation::Rotate180,
        ),
        (
            include_bytes!("fixtures/orientation-4.jpg"),
            Orientation::MirrorVertical,
        ),
        (
            include_bytes!("fixtures/orientation-5.jpg"),
            Orientation::Transpose,
        ),
        (
            include_bytes!("fixtures/orientation-6.jpg"),
            Orientation::Rotate90,
        ),
        (
            include_bytes!("fixtures/orientation-7.jpg"),
            Orientation::Transverse,
        ),
        (
            include_bytes!("fixtures/orientation-8.jpg"),
            Orientation::Rotate270,
        ),
    ];
    for (bytes, orientation) in cases {
        let metadata = read_ok(bytes);
        assert_eq!(metadata.dimensions, SEVEN_BY_FIVE, "{orientation:?}");
        assert_eq!(metadata.orientation, orientation);
    }
}

#[test]
fn odd_exif_never_hides_the_dimensions() {
    let cases: [(&str, &[u8], Orientation); 4] = [
        (
            "bad offsets",
            include_bytes!("fixtures/bad-offsets.jpg"),
            Orientation::Normal,
        ),
        (
            "0/0 GPS",
            include_bytes!("fixtures/gps-zero-denominator.jpg"),
            Orientation::Normal,
        ),
        // Over the entry cap: no field is read.
        (
            "huge IFD",
            include_bytes!("fixtures/huge-ifd.jpg"),
            Orientation::Normal,
        ),
        (
            "looping IFD",
            include_bytes!("fixtures/looping-ifd.jpg"),
            Orientation::Rotate90,
        ),
    ];
    for (case, bytes, orientation) in cases {
        let metadata = read_ok(bytes);
        assert_eq!(metadata.format, Format::Jpeg, "{case}");
        assert_eq!(metadata.dimensions, SEVEN_BY_FIVE, "{case}");
        assert_eq!(metadata.orientation, orientation, "{case}");
    }
}

#[test]
fn a_phone_layout_is_read_past_its_vendor_segments() {
    let seed = read_ok(include_bytes!("fixtures/xiaomi-poco-x8-pro.jpg"));
    assert_eq!(
        (seed.format, seed.dimensions, seed.orientation),
        (
            Format::Jpeg,
            Dimensions {
                width: 64,
                height: 48
            },
            Orientation::Normal
        )
    );
    // About 2.3 MB of APP2 segments come before the SOF.
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/corpus/large/xiaomi-poco-x8-pro.jpg"
    );
    let full = read_ok(&std::fs::read(path).expect("read the large file"));
    assert_eq!(
        full.dimensions,
        Dimensions {
            width: 4096,
            height: 3072
        }
    );
    assert_eq!(full.camera.as_deref(), Some("Xiaomi POCO X8 Pro"));
}

#[test]
fn rotated_images_display_with_width_and_height_swapped() {
    let metadata = read_ok(include_bytes!("fixtures/rotated-plain.jpg"));
    assert_eq!(metadata.dimensions, SEVEN_BY_FIVE, "decoder size unchanged");
    assert_eq!(
        metadata.display_dimensions(),
        Dimensions {
            width: 5,
            height: 7
        }
    );
    assert_eq!(
        read_ok(include_bytes!("fixtures/plain.jpg")).display_dimensions(),
        SEVEN_BY_FIVE
    );
}

// Hand-built files

#[derive(Clone, Copy)]
enum ByteOrder {
    Little,
    Big,
}

/// A TIFF block holding only `Orientation` in IFD 0.
fn tiff_orientation(value: u16, order: ByteOrder) -> Vec<u8> {
    let u16b = |v: u16| match order {
        ByteOrder::Little => v.to_le_bytes(),
        ByteOrder::Big => v.to_be_bytes(),
    };
    let u32b = |v: u32| match order {
        ByteOrder::Little => v.to_le_bytes(),
        ByteOrder::Big => v.to_be_bytes(),
    };
    let mut tiff = match order {
        ByteOrder::Little => b"II".to_vec(),
        ByteOrder::Big => b"MM".to_vec(),
    };
    tiff.extend(u16b(42));
    tiff.extend(u32b(8)); // IFD 0 offset
    tiff.extend(u16b(1)); // one entry
    tiff.extend(u16b(0x0112)); // Orientation
    tiff.extend(u16b(3)); // SHORT
    tiff.extend(u32b(1)); // count
    tiff.extend(u16b(value));
    tiff.extend([0, 0]);
    tiff.extend(u32b(0)); // no next IFD
    tiff
}

/// A little-endian TIFF block whose IFD 0 holds `entries` (tag, type, count,
/// inline value), followed by `next` as the next-IFD offset and then `tail`.
fn tiff(entries: &[(u16, u16, u32, u32)], next: u32, tail: &[u8]) -> Vec<u8> {
    let mut tiff = b"II".to_vec();
    tiff.extend(42_u16.to_le_bytes());
    tiff.extend(8_u32.to_le_bytes());
    tiff.extend(u16::try_from(entries.len()).expect("fits").to_le_bytes());
    for &(tag, kind, count, value) in entries {
        tiff.extend(tag.to_le_bytes());
        tiff.extend(kind.to_le_bytes());
        tiff.extend(count.to_le_bytes());
        tiff.extend(value.to_le_bytes());
    }
    tiff.extend(next.to_le_bytes());
    tiff.extend(tail);
    tiff
}

const ORIENTATION_6: (u16, u16, u32, u32) = (0x0112, 3, 1, 6);

fn segment(marker: u8, body: &[u8]) -> Vec<u8> {
    let length = u16::try_from(body.len() + 2).expect("segment fits");
    let mut bytes = vec![0xFF, marker];
    bytes.extend(length.to_be_bytes());
    bytes.extend(body);
    bytes
}

fn sof(width: u16, height: u16) -> Vec<u8> {
    let mut body = vec![8];
    body.extend(height.to_be_bytes());
    body.extend(width.to_be_bytes());
    body.extend([1, 1, 0x11, 0]); // one component
    segment(0xC0, &body)
}

fn app1_exif(tiff: &[u8]) -> Vec<u8> {
    let mut body = b"Exif\0\0".to_vec();
    body.extend(tiff);
    segment(0xE1, &body)
}

/// SOI, the given segments, then a scan and EOI.
fn jpeg(segments: &[Vec<u8>]) -> Vec<u8> {
    let mut bytes = vec![0xFF, 0xD8];
    for s in segments {
        bytes.extend(s);
    }
    bytes.extend(segment(0xDA, &[1, 1, 0, 0, 63, 0]));
    bytes.extend([0x12, 0x34, 0xFF, 0xD9]);
    bytes
}

fn png_chunk(kind: [u8; 4], data: &[u8]) -> Vec<u8> {
    let mut bytes = u32::try_from(data.len())
        .expect("chunk fits")
        .to_be_bytes()
        .to_vec();
    bytes.extend(kind);
    bytes.extend(data);
    bytes.extend([0; 4]); // CRC, not checked by the reader
    bytes
}

fn png(width: u32, height: u32, chunks: &[Vec<u8>]) -> Vec<u8> {
    let mut ihdr = width.to_be_bytes().to_vec();
    ihdr.extend(height.to_be_bytes());
    ihdr.extend([8, 2, 0, 0, 0]);
    let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
    bytes.extend(png_chunk(*b"IHDR", &ihdr));
    for c in chunks {
        bytes.extend(c);
    }
    bytes.extend(png_chunk(*b"IDAT", &[1, 2, 3]));
    bytes.extend(png_chunk(*b"IEND", &[]));
    bytes
}

fn riff_chunk(kind: [u8; 4], data: &[u8]) -> Vec<u8> {
    let mut bytes = kind.to_vec();
    bytes.extend(u32::try_from(data.len()).expect("chunk fits").to_le_bytes());
    bytes.extend(data);
    if data.len() % 2 == 1 {
        bytes.push(0);
    }
    bytes
}

fn webp(chunks: &[Vec<u8>]) -> Vec<u8> {
    let payload: Vec<u8> = chunks.concat();
    let mut bytes = b"RIFF".to_vec();
    bytes.extend(
        u32::try_from(payload.len() + 4)
            .expect("fits")
            .to_le_bytes(),
    );
    bytes.extend(b"WEBP");
    bytes.extend(payload);
    bytes
}

fn vp8x(width: u32, height: u32) -> Vec<u8> {
    let mut data = vec![0x08, 0, 0, 0];
    data.extend(&(width - 1).to_le_bytes()[..3]);
    data.extend(&(height - 1).to_le_bytes()[..3]);
    riff_chunk(*b"VP8X", &data)
}

fn vp8(width: u16, height: u16) -> Vec<u8> {
    let mut data = vec![0x10, 0x02, 0x00, 0x9D, 0x01, 0x2A];
    data.extend(width.to_le_bytes());
    data.extend(height.to_le_bytes());
    data.push(0xAA); // an odd size, so the chunk is padded
    riff_chunk(*b"VP8 ", &data)
}

#[test]
fn hand_built_files_of_each_format() {
    let exif = tiff_orientation(8, ByteOrder::Little);
    let jpeg = jpeg(&[app1_exif(&exif), sof(640, 480)]);
    let png = png(640, 480, &[png_chunk(*b"eXIf", &exif)]);
    let webp = webp(&[vp8x(640, 480), vp8(640, 480), riff_chunk(*b"EXIF", &exif)]);
    for bytes in [jpeg, png, webp] {
        let metadata = read_ok(&bytes);
        assert_eq!(
            metadata.dimensions,
            Dimensions {
                width: 640,
                height: 480
            }
        );
        assert_eq!(metadata.orientation, Orientation::Rotate270);
    }
}

#[test]
fn big_endian_exif_is_read() {
    let bytes = jpeg(&[app1_exif(&tiff_orientation(3, ByteOrder::Big)), sof(10, 20)]);
    assert_eq!(read_ok(&bytes).orientation, Orientation::Rotate180);
}

#[test]
fn webp_exif_with_a_jpeg_header_is_read() {
    let mut block = b"Exif\0\0".to_vec();
    block.extend(tiff_orientation(6, ByteOrder::Little));
    let bytes = webp(&[vp8x(3, 2), vp8(3, 2), riff_chunk(*b"EXIF", &block)]);
    assert_eq!(read_ok(&bytes).orientation, Orientation::Rotate90);
}

#[test]
fn simple_webp_has_its_frame_size() {
    let bytes = webp(&[vp8(300, 200)]);
    let metadata = read_ok(&bytes);
    assert_eq!(
        metadata.dimensions,
        Dimensions {
            width: 300,
            height: 200
        }
    );
    assert_eq!(metadata.orientation, Orientation::Normal);
}

#[test]
fn the_decoder_size_ignores_exif_dimension_tags() {
    // The pixel cap uses what the decoder decodes: VP8X's canvas here, not
    // the frame inside it nor any tag.
    let bytes = webp(&[vp8x(5000, 4000), vp8(50, 40)]);
    assert_eq!(read_ok(&bytes).dimensions.pixels(), 20_000_000);
}

#[test]
fn invalid_orientations_count_as_normal() {
    for value in [0, 9, 0xFFFF] {
        let bytes = jpeg(&[
            app1_exif(&tiff_orientation(value, ByteOrder::Little)),
            sof(4, 3),
        ]);
        assert_eq!(
            read_ok(&bytes).orientation,
            Orientation::Normal,
            "value {value}"
        );
    }
}

#[test]
fn garbage_exif_only_makes_the_metadata_unreadable() {
    let bytes = jpeg(&[app1_exif(b"not a tiff block at all"), sof(4, 3)]);
    let metadata = read_ok(&bytes);
    assert_eq!(
        metadata.dimensions,
        Dimensions {
            width: 4,
            height: 3
        }
    );
    assert_eq!(metadata.orientation, Orientation::Normal);
}

#[test]
fn other_formats_are_unsupported() {
    for bytes in [
        &b""[..],
        b"\xFF\xD8\xFF",
        b"GIF89a\x07\x00\x05\x00\x00\x00\x00",
        b"RIFF\x24\0\0\0WAVEfmt \x10\0\0\0",
        b"\0\0\0\x18ftypheic\0\0\0\0mif1heic",
        b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>",
    ] {
        assert!(
            matches!(read(bytes), Err(ReadError::Unsupported)),
            "input {bytes:?}"
        );
    }
}

#[test]
fn files_cut_before_their_dimensions_are_malformed() {
    let full_jpeg = jpeg(&[
        segment(0xE0, b"JFIF\0\x01\x02\0\0\x01\0\x01\0\0"),
        sof(4, 3),
    ]);
    let full_png = png(4, 3, &[]);
    let full_webp = webp(&[vp8x(4, 3)]);
    for (name, bytes, cut) in [
        ("jpeg", &full_jpeg, 2 + 18 + 6),
        ("png", &full_png, 8 + 8 + 6),
        ("webp", &full_webp, 12 + 8 + 6),
    ] {
        let result = read(&bytes[..cut]);
        assert!(
            matches!(result, Err(ReadError::Malformed(_))),
            "{name}: {result:?}"
        );
    }
}

#[test]
fn files_cut_after_their_dimensions_keep_them() {
    let exif = tiff_orientation(6, ByteOrder::Little);
    // JPEG with the EXIF block after the frame header, cut inside it.
    let jpeg = jpeg(&[sof(4, 3), app1_exif(&exif)]);
    let png = png(4, 3, &[png_chunk(*b"eXIf", &exif)]);
    let webp = webp(&[vp8x(4, 3), vp8(4, 3), riff_chunk(*b"EXIF", &exif)]);
    for (name, bytes) in [("jpeg", jpeg), ("png", png), ("webp", webp)] {
        // Cut ten bytes into the TIFF block.
        let tiff_start = bytes
            .windows(4)
            .position(|w| w == b"II*\0")
            .expect("the TIFF block is in the file");
        let cut = &bytes[..tiff_start + 10];
        let metadata = read(cut).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(
            metadata.dimensions,
            Dimensions {
                width: 4,
                height: 3
            },
            "{name}"
        );
        assert_eq!(metadata.orientation, Orientation::Normal, "{name}");
    }
}

#[test]
fn zero_dimensions_are_malformed() {
    for bytes in [
        jpeg(&[sof(0, 3)]),
        jpeg(&[sof(4, 0)]),
        png(0, 3, &[]),
        webp(&[vp8(4, 0)]),
    ] {
        assert!(
            matches!(read(&bytes), Err(ReadError::Malformed(_))),
            "{bytes:?}"
        );
    }
}

#[test]
fn png_dimensions_over_the_format_limit_are_malformed() {
    let bytes = png(0x8000_0000, 1, &[]);
    assert!(matches!(read(&bytes), Err(ReadError::Malformed(_))));
}

#[test]
fn exif_over_its_cap_is_skipped_without_reading_it() {
    let mut big = tiff_orientation(6, ByteOrder::Little);
    big.resize(300 * 1024, 0);
    let png = png(4, 3, &[png_chunk(*b"eXIf", &big)]);
    let webp = webp(&[vp8x(4, 3), vp8(4, 3), riff_chunk(*b"EXIF", &big)]);
    for (name, bytes) in [("png", png), ("webp", webp)] {
        let metadata = read_ok(&bytes);
        assert_eq!(
            metadata.dimensions,
            Dimensions {
                width: 4,
                height: 3
            },
            "{name}"
        );
        assert_eq!(metadata.orientation, Orientation::Normal, "{name}");
    }
}

#[test]
fn declared_sizes_larger_than_the_file_are_not_trusted() {
    // A chunk claiming 2 GiB before the EXIF block: skipping it fails safely.
    let mut huge = b"tEXt".to_vec();
    huge.splice(0..0, 0x7FFF_FFF0_u32.to_be_bytes());
    let bytes = png(
        4,
        3,
        &[
            huge,
            png_chunk(*b"eXIf", &tiff_orientation(6, ByteOrder::Little)),
        ],
    );
    let metadata = read_ok(&bytes);
    assert_eq!(metadata.orientation, Orientation::Normal);

    let mut webp_bytes = webp(&[vp8x(4, 3)]);
    webp_bytes.extend(b"EXIF");
    webp_bytes.extend(0xFFFF_FFF0_u32.to_le_bytes());
    assert_eq!(read_ok(&webp_bytes).orientation, Orientation::Normal);
}

#[test]
fn too_many_segments_make_the_file_unreadable() {
    let comments: Vec<Vec<u8>> = (0..10_001).map(|_| segment(0xFE, b"x")).collect();
    let mut segments = comments;
    segments.push(sof(4, 3));
    assert!(matches!(
        read(&jpeg(&segments)),
        Err(ReadError::Malformed(_))
    ));

    let few: Vec<Vec<u8>> = (0..100)
        .map(|_| segment(0xFE, b"x"))
        .chain([sof(4, 3)])
        .collect();
    assert!(read(&jpeg(&few)).is_ok(), "a hundred segments are fine");
}

#[test]
fn jpeg_fill_bytes_and_standalone_markers_are_skipped() {
    let mut bytes = vec![0xFF, 0xD8, 0xFF, 0xFF, 0xFF, 0x01];
    bytes.extend(sof(4, 3));
    assert_eq!(
        read_ok(&bytes).dimensions,
        Dimensions {
            width: 4,
            height: 3
        }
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
fn io_errors_are_not_blamed_on_the_file() {
    let bytes = jpeg(&[sof(4, 3)]);
    let reader = FailingReader {
        inner: Cursor::new(bytes),
        limit: 0,
    };
    assert!(matches!(read_image(reader), Err(ReadError::Io(_))));
}

#[test]
fn io_errors_after_the_dimensions_still_fail_the_read() {
    // The first buffered read covers the frame header; the next one, after a
    // long comment, fails.
    let bytes = jpeg(&[
        sof(4, 3),
        segment(0xFE, &[b'x'; 10_000]),
        app1_exif(&tiff(&[ORIENTATION_6], 0, &[])),
    ]);
    let reader = FailingReader {
        inner: Cursor::new(bytes),
        limit: 100,
    };
    assert!(matches!(read_image(reader), Err(ReadError::Io(_))));
}

#[test]
fn exif_dimension_tags_never_change_the_decoder_size() {
    let exif = tiff(
        &[
            (0x0100, 4, 1, 90_000), // ImageWidth
            (0x0101, 4, 1, 90_000), // ImageLength
            ORIENTATION_6,
        ],
        0,
        &[],
    );
    let metadata = read_ok(&jpeg(&[app1_exif(&exif), sof(4, 3)]));
    assert_eq!(
        metadata.dimensions,
        Dimensions {
            width: 4,
            height: 3
        }
    );
    assert_eq!(metadata.orientation, Orientation::Rotate90);
}

#[test]
fn a_looping_ifd_chain_keeps_the_orientation() {
    // IFD 0 names itself as the next IFD.
    let exif = tiff(&[ORIENTATION_6], 8, &[]);
    assert_eq!(
        read_ok(&jpeg(&[app1_exif(&exif), sof(4, 3)])).orientation,
        Orientation::Rotate90
    );
}

#[test]
fn a_malformed_entry_does_not_hide_the_orientation() {
    // A rational whose value offset points past the block.
    let exif = tiff(&[ORIENTATION_6, (0x011A, 5, 1, 0xFFFF)], 0, &[]);
    assert_eq!(
        read_ok(&jpeg(&[app1_exif(&exif), sof(4, 3)])).orientation,
        Orientation::Rotate90
    );
}

#[test]
fn too_many_exif_entries_make_the_metadata_unreadable() {
    let mut entries = vec![ORIENTATION_6];
    entries.extend((0..1_000).map(|i| (0x9000 + i, 1, 1, 0)));
    let metadata = read_ok(&jpeg(&[app1_exif(&tiff(&entries, 0, &[])), sof(4, 3)]));
    assert_eq!(
        metadata.dimensions,
        Dimensions {
            width: 4,
            height: 3
        }
    );
    assert_eq!(metadata.orientation, Orientation::Normal);
}

#[test]
fn overlapping_sub_ifds_cannot_multiply_the_entries() {
    // Twenty Exif IFD pointers to twenty overlapping offsets inside one run of
    // 100 small entries: each looks like its own IFD of up to 100 entries.
    let run_start = 8 + 2 + 21 * 12 + 4;
    let mut entries = vec![ORIENTATION_6];
    entries.extend((0..20).map(|i| {
        (
            0x8769,
            4,
            1,
            u32::try_from(run_start + i * 12).expect("fits"),
        )
    }));
    let mut run = Vec::new();
    for _ in 0..100 {
        run.extend(100_u16.to_le_bytes()); // also reads as a count of 100
        run.extend([1, 0, 1, 0, 0, 0, 0, 0, 0, 0]);
    }
    let exif = tiff(&entries, 0, &run);
    let metadata = read_ok(&jpeg(&[app1_exif(&exif), sof(4, 3)]));
    assert_eq!(metadata.orientation, Orientation::Normal);
}

#[test]
fn xmp_before_exif_in_jpeg_is_skipped() {
    let mut xmp = b"http://ns.adobe.com/xap/1.0/\0".to_vec();
    xmp.extend(b"<x:xmpmeta/>");
    let bytes = jpeg(&[
        segment(0xE1, &xmp),
        app1_exif(&tiff(&[ORIENTATION_6], 0, &[])),
        sof(4, 3),
    ]);
    assert_eq!(read_ok(&bytes).orientation, Orientation::Rotate90);
}

#[test]
fn png_exif_after_the_image_data_is_read() {
    let mut bytes = png(4, 3, &[]);
    let iend = bytes.len() - 12;
    bytes.splice(
        iend..iend,
        png_chunk(*b"eXIf", &tiff(&[ORIENTATION_6], 0, &[])),
    );
    assert_eq!(read_ok(&bytes).orientation, Orientation::Rotate90);
}

#[test]
fn byte_stuffing_among_jpeg_headers_is_malformed() {
    let mut bytes = vec![0xFF, 0xD8, 0xFF, 0x00, 0x00, 0x10];
    bytes.extend(sof(4, 3));
    assert!(matches!(read(&bytes), Err(ReadError::Malformed(_))));
}
