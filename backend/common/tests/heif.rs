//! The metadata reader on HEIC and AVIF photos: the corpus files (coded by
//! libheif) and hand-built boxes that break each rule.

use std::io::Cursor;

use common::metadata::{
    CaptureDate, Dimensions, Format, ImageMetadata, Orientation, ReadError, read_image,
};
use jiff::{civil::date, tz::Offset};

fn read(bytes: &[u8]) -> Result<ImageMetadata, ReadError> {
    read_image(Cursor::new(bytes))
}

fn size(width: u32, height: u32) -> Dimensions {
    Dimensions { width, height }
}

fn corpus(name: &str) -> Vec<u8> {
    let path = format!("{}/tests/corpus/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read(path).expect("read the corpus file")
}

fn assert_refused(case: &str, bytes: &[u8]) {
    let result = read(bytes);
    assert!(
        matches!(result, Err(ReadError::Malformed(_))),
        "{case}: {result:?}"
    );
}

// Corpus files

#[test]
fn corpus_photos_give_their_format_and_both_sizes() {
    // The display sizes are the ones libheif decodes them to.
    for (name, format, decoded, display) in [
        (
            "apple-iphone-15-pro.heic",
            Format::Heic,
            size(4032, 3024),
            size(3024, 4032),
        ),
        ("plain.heic", Format::Heic, size(64, 64), size(64, 48)),
        ("plain.avif", Format::Avif, size(64, 48), size(64, 48)),
        ("full-exif.avif", Format::Avif, size(64, 48), size(64, 48)),
        ("rotated-1.heic", Format::Heic, size(128, 64), size(64, 128)),
        ("rotated-2.heic", Format::Heic, size(128, 64), size(128, 64)),
        ("rotated-3.heic", Format::Heic, size(128, 64), size(64, 128)),
        (
            "mirrored-0.heic",
            Format::Heic,
            size(128, 64),
            size(128, 64),
        ),
        (
            "mirrored-1.heic",
            Format::Heic,
            size(128, 64),
            size(128, 64),
        ),
        (
            "rotated-mirrored.heic",
            Format::Heic,
            size(128, 64),
            size(64, 128),
        ),
        (
            "cropped-rotated.heic",
            Format::Heic,
            size(128, 64),
            size(40, 100),
        ),
        (
            "rotated-cropped.heic",
            Format::Heic,
            size(128, 64),
            size(60, 40),
        ),
        ("cut-exif.heic", Format::Heic, size(128, 64), size(128, 64)),
        ("sequence.avif", Format::Avif, size(64, 48), size(64, 48)),
    ] {
        let photo = read(&corpus(&format!("heif/{name}"))).expect(name);
        assert_eq!(photo.format, format, "{name}");
        assert_eq!(photo.dimensions, decoded, "{name}");
        assert_eq!(photo.display_dimensions(), display, "{name}");
        // Nothing is left to turn after the decoder.
        assert_eq!(photo.orientation, Orientation::Normal, "{name}");
    }
}

#[test]
fn corpus_photos_give_their_date_and_camera() {
    let phone = read(&corpus("heif/apple-iphone-15-pro.heic")).expect("read");
    assert_eq!(
        phone.exif_capture_date,
        Some(CaptureDate {
            local: date(2024, 6, 15).at(14, 30, 5, 123_000_000),
            offset: Some(Offset::constant(-4)),
        })
    );
    assert_eq!(phone.camera.as_deref(), Some("Apple iPhone 15 Pro"));

    let avif = read(&corpus("heif/full-exif.avif")).expect("read");
    assert_eq!(
        avif.exif_capture_date,
        Some(CaptureDate {
            local: date(2024, 6, 15).at(14, 30, 5, 0),
            offset: Some(Offset::constant(9)),
        })
    );
    assert_eq!(avif.camera.as_deref(), Some("SONY ILCE-7M4"));

    for name in ["cut-exif.heic", "sequence.avif", "rotated-1.heic"] {
        let photo = read(&corpus(&format!("heif/{name}"))).expect(name);
        assert_eq!(photo.exif_capture_date, None, "{name}");
        assert_eq!(photo.camera, None, "{name}");
    }
}

#[test]
fn the_pixel_cap_gets_the_size_before_any_crop() {
    for name in ["grid-over-the-pixel-cap", "crop-over-the-pixel-cap"] {
        let bytes = corpus(&format!("refused/{name}.heic"));
        assert!(bytes.len() < 8 * 1024, "{name}: {} bytes", bytes.len());
        let photo = read(&bytes).expect(name);
        assert_eq!(photo.dimensions, size(20_480, 12_288), "{name}");
    }
}

#[test]
fn corpus_files_without_one_size_are_refused() {
    for name in ["grid-of-two-sizes.heic", "sequence-without-primary.avif"] {
        assert_refused(name, &corpus(&format!("refused/{name}")));
    }
}

#[test]
fn a_photo_cut_in_its_image_data_keeps_its_size() {
    let bytes = corpus("heif/full-exif.avif");
    // Its Exif item is the last thing in it.
    let photo = read(&bytes[..bytes.len() - 1]).expect("read");
    assert_eq!(photo.display_dimensions(), size(64, 48));
    assert_eq!(photo.camera, None);
}

// Hand-built files

fn atom(kind: [u8; 4], payload: &[u8]) -> Vec<u8> {
    let size = u32::try_from(8 + payload.len()).expect("small");
    [&size.to_be_bytes()[..], &kind, payload].concat()
}

/// A box that starts with a version and flags.
fn full(kind: [u8; 4], version: u8, payload: &[u8]) -> Vec<u8> {
    atom(kind, &[&[version, 0, 0, 0], payload].concat())
}

fn words(values: &[u32]) -> Vec<u8> {
    values
        .iter()
        .flat_map(|value| value.to_be_bytes())
        .collect()
}

fn ispe(width: u32, height: u32) -> Vec<u8> {
    full(*b"ispe", 0, &words(&[width, height]))
}

fn pitm() -> Vec<u8> {
    full(*b"pitm", 0, &[0, 1])
}

/// `iinf` with an item for each type, numbered from 1.
fn iinf(kinds: &[&[u8; 4]]) -> Vec<u8> {
    let items = (1..)
        .zip(kinds)
        .flat_map(|(id, kind)| full(*b"infe", 2, &[&[0, id, 0, 0], &kind[..], &[0]].concat()));
    let count = u8::try_from(kinds.len()).expect("few");
    full(
        *b"iinf",
        0,
        &[0, count].into_iter().chain(items).collect::<Vec<_>>(),
    )
}

/// `ipma` giving item 1 the properties at these 1-based indexes.
fn ipma(indexes: &[u8]) -> Vec<u8> {
    let count = u8::try_from(indexes.len()).expect("few");
    full(*b"ipma", 0, &[&[0, 0, 0, 1, 0, 1, count], indexes].concat())
}

/// `iprp` with these properties, all of them of item 1, in order.
fn iprp(properties: &[Vec<u8>]) -> Vec<u8> {
    let indexes: Vec<u8> = (1..).take(properties.len()).collect();
    let ipco = atom(*b"ipco", &properties.concat());
    atom(*b"iprp", &[ipco, ipma(&indexes)].concat())
}

/// `iloc` with one piece per item, numbered from 1: how it is kept, its offset
/// and its length.
fn iloc(items: &[(u8, u32, u32)]) -> Vec<u8> {
    let mut payload = vec![0x44, 0, 0, u8::try_from(items.len()).expect("few")];
    for (id, &(method, offset, length)) in (1..).zip(items) {
        payload.extend([0, id, 0, method, 0, 0, 0, 1]);
        payload.extend(words(&[offset, length]));
    }
    full(*b"iloc", 1, &payload)
}

fn meta(parts: &[Vec<u8>]) -> Vec<u8> {
    full(*b"meta", 0, &parts.concat())
}

fn heic(boxes: &[Vec<u8>]) -> Vec<u8> {
    [atom(*b"ftyp", b"heic\0\0\0\0mif1heic"), boxes.concat()].concat()
}

/// A photo whose only item has these properties.
fn photo(properties: &[Vec<u8>]) -> Vec<u8> {
    heic(&[meta(&[pitm(), iinf(&[b"hvc1"]), iprp(properties)])])
}

/// A photo made of others, of 100 × 50 by its `ispe`, with this data.
fn derived(kind: [u8; 4], data: &[u8]) -> Vec<u8> {
    let length = u32::try_from(data.len()).expect("small");
    heic(&[meta(&[
        pitm(),
        iinf(&[&kind]),
        iprp(&[ispe(100, 50)]),
        iloc(&[(1, 0, length)]),
        atom(*b"idat", data),
    ])])
}

/// A photo of 4 × 3 whose Exif item, of this data, is in `idat`.
fn with_exif(iref: &[u8], data: &[u8]) -> Vec<u8> {
    let length = u32::try_from(data.len()).expect("small");
    heic(&[meta(&[
        pitm(),
        iinf(&[b"hvc1", b"Exif"]),
        iprp(&[ispe(4, 3)]),
        iloc(&[(0, 0, 0), (1, 0, length)]),
        iref.to_vec(),
        atom(*b"idat", data),
    ])])
}

/// An `iref` where item 2 describes `item`.
fn describes(item: u8) -> Vec<u8> {
    full(*b"iref", 0, &atom(*b"cdsc", &[0, 2, 0, 1, 0, item]))
}

/// The TIFF block of a camera named `X1`.
const CAMERA: &[u8] = b"II*\0\x08\0\0\0\x01\0\x10\x01\x02\0\x03\0\0\0X1\0\0\0\0\0\0";

#[test]
fn crops_turns_and_mirrors_apply_in_the_files_order() {
    let clap = |width, height| atom(*b"clap", &words(&[width, 1, height, 1, 0, 1, 0, 1]));
    let irot = |turns| atom(*b"irot", &[turns]);
    let imir = || atom(*b"imir", &[0]);
    let square = size(20, 20);
    for (case, properties, shown) in [
        ("nothing", vec![], size(100, 50)),
        ("no turn", vec![irot(0)], size(100, 50)),
        ("a quarter", vec![irot(1)], size(50, 100)),
        ("only its last two bits", vec![irot(0xFD)], size(50, 100)),
        ("two quarters", vec![irot(1), irot(1)], size(100, 50)),
        ("a mirror", vec![imir(), irot(3)], size(50, 100)),
        (
            "a crop, then a turn",
            vec![clap(80, 20), irot(1)],
            size(20, 80),
        ),
        (
            "a turn, then a crop",
            vec![irot(1), clap(20, 80)],
            size(20, 80),
        ),
        ("two crops", vec![clap(80, 40), clap(20, 20)], square),
        (
            "an unknown property",
            vec![atom(*b"pasp", &[]), clap(20, 20)],
            square,
        ),
    ] {
        let read = read(&photo(&[vec![ispe(100, 50)], properties].concat())).expect(case);
        assert_eq!(read.dimensions, size(100, 50), "{case}");
        assert_eq!(read.display_dimensions(), shown, "{case}");
    }
    for (case, property) in [
        ("an empty turn", atom(*b"irot", &[])),
        ("an empty mirror", atom(*b"imir", &[])),
        (
            "a cut crop",
            atom(*b"clap", &words(&[20, 1, 20, 1, 0, 1, 0])),
        ),
        (
            "a crop over zero",
            atom(*b"clap", &words(&[20, 0, 20, 1, 0, 1, 0, 1])),
        ),
        ("a crop past the image", clap(20, 51)),
    ] {
        assert_refused(case, &photo(&[ispe(100, 50), property]));
    }
    // There was room for it before the turn, not after.
    let turned = [ispe(100, 50), irot(1), clap(80, 20)];
    assert_refused("a crop past the turned image", &photo(&turned));
}

#[test]
fn a_photo_needs_one_primary_image_with_one_size() {
    let types = || iinf(&[b"hvc1"]);
    let sized = || iprp(&[ispe(4, 3)]);
    assert!(read(&heic(&[meta(&[pitm(), types(), sized()])])).is_ok());
    // The boxes of `meta` come in any order.
    assert!(read(&heic(&[meta(&[sized(), types(), pitm()])])).is_ok());
    let twice = |part: Vec<u8>| heic(&[meta(&[pitm(), types(), sized(), part])]);
    let with_iprp = |iprp: Vec<u8>| heic(&[meta(&[pitm(), types(), iprp])]);
    let whole = || meta(&[pitm(), types(), sized()]);
    let small_then_large = |ipma: Vec<u8>| {
        with_iprp(atom(
            *b"iprp",
            &[
                atom(*b"ipco", &[ispe(4, 3), ispe(40_000, 30_000)].concat()),
                ipma,
            ]
            .concat(),
        ))
    };
    for (case, bytes) in [
        ("no meta", heic(&[])),
        ("an empty meta", heic(&[atom(*b"meta", &[])])),
        ("no primary", heic(&[meta(&[types(), sized()])])),
        ("no types", heic(&[meta(&[pitm(), sized()])])),
        (
            "no type for it",
            heic(&[meta(&[pitm(), iinf(&[]), sized()])]),
        ),
        ("no properties", heic(&[meta(&[pitm(), types()])])),
        ("no size", photo(&[atom(*b"irot", &[1])])),
        ("a zero size", photo(&[ispe(0, 3)])),
        ("a cut size", photo(&[full(*b"ispe", 0, &words(&[4]))])),
        ("two sizes", photo(&[ispe(4, 3), ispe(40_000, 30_000)])),
        ("two pitm", twice(pitm())),
        ("two iinf", twice(types())),
        ("two iprp", twice(sized())),
        ("two meta", heic(&[whole(), whole()])),
        (
            "a second meta that cannot be read",
            heic(&[whole(), atom(*b"meta", &[])]),
        ),
        // libheif decodes what `mini` describes, whatever `meta` says.
        (
            "a mini box after meta",
            heic(&[whole(), atom(*b"mini", &[0; 4])]),
        ),
        (
            "a mini box before meta",
            heic(&[atom(*b"mini", &[0; 4]), whole()]),
        ),
        (
            "two sets of properties",
            small_then_large([ipma(&[1]), ipma(&[2])].concat()),
        ),
        (
            "a property past the last one",
            small_then_large(ipma(&[1, 3])),
        ),
        (
            "a cut ipma",
            small_then_large(full(*b"ipma", 0, &[0, 0, 0, 2, 0, 1, 1, 1])),
        ),
    ] {
        assert_refused(case, &bytes);
    }
}

#[test]
fn long_ids_and_indexes_are_read() {
    let id = 0x0001_0002_u32;
    let infe = full(*b"infe", 3, &[&words(&[id])[..], b"\0\0hvc1\0"].concat());
    let mut ipma = full(
        *b"ipma",
        1,
        // One item with two properties, the second essential.
        &[&words(&[1, id])[..], &[2, 0, 1, 0x80, 2]].concat(),
    );
    ipma[11] = 1; // The flag of the two-byte indexes.
    let properties = [ispe(4, 3), atom(*b"irot", &[1])].concat();
    let bytes = heic(&[meta(&[
        full(*b"pitm", 1, &words(&[id])),
        full(*b"iinf", 1, &[words(&[1]), infe].concat()),
        atom(*b"iprp", &[atom(*b"ipco", &properties), ipma].concat()),
    ])]);
    assert_eq!(read(&bytes).expect("read").display_dimensions(), size(3, 4));
}

#[test]
fn an_image_made_of_others_has_the_size_of_its_data() {
    let grid = |flags, size: &[u8]| [&[0, flags, 0, 1], size].concat();
    let overlay = |flags, size: &[u8]| [&[0, flags, 0, 0, 0, 0, 0, 0, 0, 0], size].concat();
    let long = words(&[100, 50]);
    for (case, kind, data) in [
        ("a grid", b"grid", grid(0, &[0, 100, 0, 50])),
        ("a grid with long sizes", b"grid", grid(1, &long)),
        ("an overlay", b"iovl", overlay(0, &[0, 100, 0, 50])),
        ("an overlay with long sizes", b"iovl", overlay(1, &long)),
    ] {
        let photo = read(&derived(*kind, &data)).expect(case);
        assert_eq!(photo.dimensions, size(100, 50), "{case}");
    }
    for (case, kind, data) in [
        ("a larger grid", b"grid", grid(1, &words(&[40_000, 30_000]))),
        ("a smaller grid", b"grid", grid(0, &[0, 100, 0, 49])),
        ("a cut grid", b"grid", grid(1, &[0, 100, 0, 50])),
        ("an empty grid", b"grid", vec![]),
        (
            "a larger overlay",
            b"iovl",
            overlay(1, &words(&[40_000, 30_000])),
        ),
    ] {
        assert_refused(case, &derived(*kind, &data));
    }

    let data = grid(0, &[0, 100, 0, 50]);
    let located = |iloc: Vec<u8>| {
        heic(&[meta(&[
            pitm(),
            iinf(&[b"grid"]),
            iprp(&[ispe(100, 50)]),
            iloc,
            atom(*b"idat", &data),
        ])])
    };
    assert!(read(&located(iloc(&[(1, 0, 8)]))).is_ok());
    let twice = [
        &[0x44, 0, 0, 2][..],
        &[[0, 1, 0, 1, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 8]; 2].concat(),
    ]
    .concat();
    for (case, iloc) in [
        ("nowhere", vec![]),
        ("in no item", iloc(&[])),
        ("past idat", iloc(&[(1, 1, 8)])),
        ("past any file", iloc(&[(0, u32::MAX, u32::MAX)])),
        ("in another item", iloc(&[(2, 0, 8)])),
        ("in two places", full(*b"iloc", 1, &twice)),
        (
            "integers of 15 bytes",
            full(*b"iloc", 1, &[0xFF, 0xFF, 0, 1]),
        ),
        ("cut", full(*b"iloc", 1, &[0x44, 0, 0, 1, 0, 1])),
    ] {
        assert_refused(case, &located(iloc));
    }
}

#[test]
fn an_items_pieces_are_joined_from_their_base() {
    // Version 0 with a base offset of 4 bytes, two pieces of 4 at 0 and 6.
    let grid = [&[9, 9, 0, 0, 0, 1][..], &[7, 7], &[0, 100, 0, 50]].concat();
    let file = |base: u32| {
        let iloc = [
            &[0x44, 0x40, 0, 1, 0, 1, 0, 0][..],
            &words(&[base]),
            &[0, 2],
            &words(&[0, 4, 6, 4]),
        ]
        .concat();
        heic(&[
            atom(*b"mdat", &grid),
            meta(&[
                pitm(),
                iinf(&[b"grid"]),
                iprp(&[ispe(100, 50)]),
                full(*b"iloc", 0, &iloc),
            ]),
        ])
    };
    // After `ftyp` (24), the header of `mdat` (8) and the two bytes of filler.
    assert!(read(&file(24 + 8 + 2)).is_ok());
    assert_refused("another base", &file(24 + 8));
}

#[test]
fn only_the_exif_that_describes_the_primary_image_is_read() {
    let at_the_start = [&[0; 4], CAMERA].concat();
    let after_a_header = [&[0, 0, 0, 6][..], b"Exif\0\0", CAMERA].concat();
    for data in [&at_the_start, &after_a_header] {
        let photo = read(&with_exif(&describes(1), data)).expect("read");
        assert_eq!(photo.camera.as_deref(), Some("X1"));
    }
    for (case, iref, data) in [
        ("of another item", describes(3), &at_the_start[..]),
        ("of nothing", vec![], &at_the_start),
        (
            "a cut reference",
            full(*b"iref", 0, &atom(*b"cdsc", &[0, 2, 0, 1])),
            &at_the_start,
        ),
        ("no data", describes(1), &[]),
        ("past its item", describes(1), &[0xFF; 8]),
        ("not TIFF", describes(1), &[0; 40]),
        // Read, it is over the cap of EXIF blocks.
        (
            "too large",
            describes(1),
            &[at_the_start.clone(), vec![0; 300 * 1024]].concat(),
        ),
    ] {
        let photo = read(&with_exif(&iref, data)).expect(case);
        assert_eq!(photo.dimensions, size(4, 3), "{case}");
        assert_eq!(photo.camera, None, "{case}");
    }
}

#[test]
fn a_file_of_too_many_boxes_is_refused() {
    let whole = meta(&[pitm(), iinf(&[b"hvc1"]), iprp(&[ispe(4, 3)])]);
    let padded = |count| heic(&[whole.clone(), atom(*b"free", &[]).repeat(count)]);
    assert!(read(&padded(9_900)).is_ok());
    // A second `meta` could come after them.
    assert_refused("10,000 boxes", &padded(10_000));

    // An Exif item in more pieces than the cap.
    let mut pieces = vec![0x44, 0, 0, 1, 0, 2, 0, 1, 0, 0, 0xFF, 0xFF];
    pieces.resize(pieces.len() + 8 * 0xFFFF, 0);
    let bytes = heic(&[meta(&[
        pitm(),
        iinf(&[b"hvc1", b"Exif"]),
        iprp(&[ispe(4, 3)]),
        full(*b"iloc", 1, &pieces),
        describes(1),
        atom(*b"idat", &[0; 4]),
    ])]);
    assert_refused("65,535 pieces", &bytes);
}

#[test]
fn hostile_files_never_panic() {
    // Every cut and every byte changed, of a small photo with each kind of box.
    let bytes = corpus("heif/full-exif.avif");
    for at in 0..bytes.len() {
        let _ = read(&bytes[..at]);
        for value in [0, 1, 0x7F, 0xFF] {
            let mut changed = bytes.clone();
            changed[at] = value;
            let _ = read(&changed);
        }
    }
}
