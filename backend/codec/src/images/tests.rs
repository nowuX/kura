use std::{env, fs, path::PathBuf};

use common::{config::UploadLimits, id::Id, metadata::Orientation};

use super::*;

/// [`super::process`] with the default `max_image_pixels`.
fn process(path: &Path, format: Format) -> Result<Derived, ImageError> {
    super::process(path, format, UploadLimits::default().max_image_pixels)
}

const RED: [u8; 3] = [200, 30, 30];
const BLUE: [u8; 3] = [30, 30, 200];
const ORANGE: [u8; 3] = [200, 100, 50];

/// A file deleted at the end of its test.
struct Original(PathBuf);

impl Original {
    fn new() -> Self {
        Self(env::temp_dir().join(format!("kura-codec-{}", Id::generate())))
    }

    fn jpeg(image: &Image) -> Self {
        let original = Self::new();
        image.save_jpeg(&original.0);
        original
    }

    fn png(image: &Image) -> Self {
        let original = Self::new();
        image.save_png(&original.0);
        original
    }

    fn webp(image: &Image) -> Self {
        let original = Self::new();
        image.save_webp(&original.0);
        original
    }

    fn process(&self, format: Format) -> Processed {
        Processed::of(process(&self.0, format).expect("processed"))
    }
}

impl Drop for Original {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// A result with its images decoded.
struct Processed {
    derived: Derived,
    preview: Image,
    thumb: Image,
}

impl Processed {
    fn of(derived: Derived) -> Self {
        assert_eq!(derived.result.preview, DerivedFormat::Avif, "preview");
        assert_eq!(derived.result.thumb, DerivedFormat::Webp, "thumb");
        assert!(
            (5..=32).contains(&derived.result.thumbhash.len()),
            "ThumbHash of {} bytes",
            derived.result.thumbhash.len()
        );
        Self {
            preview: Image::from_avif(&derived.preview),
            thumb: Image::from_webp(&derived.thumb),
            derived,
        }
    }

    fn sizes(&self) -> [(u32, u32); 2] {
        [&self.preview, &self.thumb].map(|image| (image.width(), image.height()))
    }

    /// The middle pixel of both images is about `expected`.
    fn assert_color(&self, expected: &[u8], case: &str) {
        for image in [&self.preview, &self.thumb] {
            let pixel = image.pixel(image.width() / 2, image.height() / 2);
            assert_near(&pixel, expected, case);
        }
    }
}

fn assert_near(pixel: &[u8], expected: &[u8], case: &str) {
    let near = pixel.len() == expected.len()
        && pixel
            .iter()
            .zip(expected)
            .all(|(a, b)| a.abs_diff(*b) <= 12);
    assert!(near, "{case}: {pixel:?} is not about {expected:?}");
}

fn fixture(name: &str) -> PathBuf {
    corpus("../fixtures").join(name)
}

/// A file of the test corpus, outside the fuzz seeds.
fn corpus(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../common/tests/corpus")
        .join(name)
}

fn plain(width: u32, height: u32) -> Image {
    Image::new(width, height, |_, _| ORANGE)
}

#[test]
fn sizes_fit_their_boxes_and_never_grow() {
    for ((width, height), expected) in [
        ((4032, 3024), [(2048, 1536), (533, 400)]),
        ((3024, 4032), [(1536, 2048), (400, 533)]),
        // The thumbnail's long side is capped before its short side gets to 400.
        ((8000, 1000), [(2048, 256), (1920, 240)]),
        ((1000, 8000), [(256, 2048), (240, 1920)]),
        ((2500, 2500), [(2048, 2048), (400, 400)]),
        ((1000, 500), [(1000, 500), (800, 400)]),
        ((300, 200), [(300, 200), (300, 200)]),
        ((1, 1), [(1, 1), (1, 1)]),
    ] {
        let processed = Original::png(&plain(width, height)).process(Format::Png);
        assert_eq!(processed.sizes(), expected, "{width}x{height}");
    }
}

#[test]
fn every_format_fits_the_same_boxes() {
    for (width, height) in [(3001, 2000), (2000, 3001), (640, 480)] {
        let image = plain(width, height);
        let png = Original::png(&image).process(Format::Png);
        for (format, original) in [
            (Format::Jpeg, Original::jpeg(&image)),
            (Format::Webp, Original::webp(&image)),
        ] {
            let case = format!("{format:?} of {width}x{height}");
            let processed = original.process(format);
            assert_eq!(processed.sizes(), png.sizes(), "{case}");
            processed.assert_color(&ORANGE, &case);
        }
    }
}

#[test]
fn a_file_cut_short_shows_what_can_be_decoded() {
    let image = Image::new(1200, 800, |x, y| [x, y, x ^ y].map(|v| v.to_le_bytes()[0]));
    for (format, original) in [
        (Format::Jpeg, Original::jpeg(&image)),
        (Format::Png, Original::png(&image)),
    ] {
        let bytes = fs::read(&original.0).expect("read");
        fs::write(&original.0, &bytes[..bytes.len() / 2]).expect("cut");
        let sizes = original.process(format).sizes();
        assert_eq!(sizes, [(1200, 800), (600, 400)], "{format:?}");
    }
}

#[test]
fn very_long_images_keep_at_least_a_pixel() {
    let cases = [
        (9000, 1),
        (1, 9000),
        (9000, 2),
        (4096, 1),
        (16_383, 3),
        (17_000, 3),
        (33_000, 1),
        (33_000, 7),
    ];
    for (width, height) in cases {
        let image = plain(width, height);
        let mut originals = vec![
            (Format::Jpeg, Original::jpeg(&image)),
            (Format::Png, Original::png(&image)),
        ];
        // The largest side a WebP can have.
        if width <= 16_383 {
            originals.push((Format::Webp, Original::webp(&image)));
        }
        for (format, original) in originals {
            let sizes = original.process(format).sizes();
            assert_eq!(
                sizes.map(|(w, h)| (w.max(h), w.min(h))),
                [(2048, 1), (1920, 1)],
                "{format:?} of {width}x{height}"
            );
        }
    }
}

#[test]
fn shrink_on_load_leaves_enough_pixels() {
    for (width, height, shrink) in [
        (100, 100, 1),
        (8191, 6000, 1),
        (8192, 6000, 2),
        (6000, 8192, 2),
        (16_384, 8000, 4),
        (32_768, 8000, 8),
        (65_535, 8000, 8),
        (65_535, 5, 4),
        (65_535, 1, 1),
    ] {
        assert_eq!(
            jpeg_shrink(Dimensions { width, height }),
            shrink,
            "{width}x{height}"
        );
    }
    for (width, height, expected) in [
        (4096, 3000, 0.5),
        (3000, 4096, 0.5),
        (100, 50, 1.0),
        (16_000, 2, 0.5),
    ] {
        let scale = webp_scale(Dimensions { width, height });
        assert!(
            (scale - expected).abs() < f64::EPSILON,
            "{width}x{height}: {scale}"
        );
    }
}

#[test]
fn a_big_jpeg_is_shrunk_to_the_same_size() {
    let processed = Original::jpeg(&plain(9000, 6000)).process(Format::Jpeg);
    assert_eq!(processed.sizes(), [(2048, 1365), (600, 400)]);
    processed.assert_color(&ORANGE, "shrunk");
}

/// EXIF with only an orientation.
fn exif(orientation: Orientation) -> Vec<u8> {
    let mut exif = b"Exif\0\0II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0".to_vec();
    exif.extend_from_slice(&[orientation.to_exif(), 0, 0, 0, 0, 0, 0, 0]);
    exif
}

#[test]
fn images_are_turned_by_their_exif_orientation() {
    // A red corner at the top left of the stored pixels.
    let image = Image::new(900, 600, |x, y| if x < 300 && y < 200 { RED } else { BLUE });
    for (orientation, (right, bottom)) in [
        (Orientation::Normal, (false, false)),
        (Orientation::MirrorHorizontal, (true, false)),
        (Orientation::Rotate180, (true, true)),
        (Orientation::MirrorVertical, (false, true)),
        (Orientation::Transpose, (false, false)),
        (Orientation::Rotate90, (true, false)),
        (Orientation::Transverse, (true, true)),
        (Orientation::Rotate270, (false, true)),
    ] {
        let turned = image.with_blob(c"exif-data", &exif(orientation));
        for (format, original) in [
            (Format::Jpeg, Original::jpeg(&turned)),
            (Format::Png, Original::png(&turned)),
            (Format::Webp, Original::webp(&turned)),
        ] {
            let case = format!("{format:?} {orientation:?}");
            let processed = original.process(format);
            let expected = if orientation.swaps_dimensions() {
                [(600, 900), (400, 600)]
            } else {
                [(900, 600), (600, 400)]
            };
            assert_eq!(processed.sizes(), expected, "{case}");
            for image in [&processed.preview, &processed.thumb] {
                let (width, height) = (image.width(), image.height());
                let x = if right {
                    width - 1 - width / 10
                } else {
                    width / 10
                };
                let y = if bottom {
                    height - 1 - height / 10
                } else {
                    height / 10
                };
                assert_near(&image.pixel(x, y), &RED, &case);
                assert_near(&image.pixel(width - 1 - x, height - 1 - y), &BLUE, &case);
            }
        }
    }
}

#[test]
fn the_size_is_the_one_stored_at_ingest() {
    let photos = fs::read_dir(fixture("")).expect("the fixtures");
    for path in photos.map(|entry| entry.expect("an entry").path()) {
        let name = path.display();
        let metadata = read_image(&mut File::open(&path).expect("open")).expect("read");
        let display = metadata.display_dimensions();
        let processed = Processed::of(process(&path, metadata.format).expect("processed"));
        assert_eq!(
            processed.sizes(),
            [(display.width, display.height); 2],
            "{name}"
        );
        assert_eq!(processed.derived.result.camera, metadata.camera, "{name}");
    }
}

#[test]
fn a_phone_layout_is_processed_past_its_vendor_segments() {
    let path = corpus("large/xiaomi-poco-x8-pro.jpg");
    let processed = Processed::of(process(&path, Format::Jpeg).expect("processed"));
    let [(width, height), _] = processed.sizes();
    assert_eq!(width * 3, height * 4, "4:3 like the original");
    assert_eq!(
        processed.derived.result.camera.as_deref(),
        Some("Xiaomi POCO X8 Pro")
    );
}

#[test]
fn too_many_pixels_are_refused_before_decoding() {
    let mut png = fs::read(fixture("plain.png")).expect("read");
    // IHDR's width and height, past the signature and the chunk's header: the
    // data that follows is far too short for them, which only a decode finds.
    png[16..24].copy_from_slice(&[0, 0, 0x75, 0x30, 0, 0, 0x75, 0x30]);
    let original = Original::new();
    fs::write(&original.0, &png).expect("write");
    match super::process(&original.0, Format::Png, 200_000_000) {
        Err(ImageError::TooManyPixels { pixels, max }) => {
            assert_eq!((pixels, max), (900_000_000, 200_000_000));
        }
        other => panic!("not refused for its pixels: {other:?}"),
    }
    let dimensions = read_image(&mut File::open(fixture("plain.png")).expect("open"))
        .expect("read")
        .dimensions;
    let exactly = super::process(&fixture("plain.png"), Format::Png, dimensions.pixels());
    assert!(exactly.is_ok(), "exactly at the cap: {exactly:?}");
    let over = super::process(&fixture("plain.png"), Format::Png, dimensions.pixels() - 1);
    assert!(
        matches!(over, Err(ImageError::TooManyPixels { .. })),
        "one pixel over: {over:?}"
    );
}

#[test]
fn the_camera_comes_from_the_file() {
    let derived = process(&fixture("full-exif.jpg"), Format::Jpeg).expect("processed");
    assert!(derived.result.camera.is_some(), "a camera");
    let derived = process(&fixture("plain.jpg"), Format::Jpeg).expect("processed");
    assert_eq!(derived.result.camera, None);
}

#[test]
fn colors_are_converted_to_srgb() {
    let image = plain(600, 400);
    let wide = image.converted(c"p3");
    assert_ne!(wide.pixel(0, 0), ORANGE, "other numbers for the same color");
    let cmyk = image.converted(c"cmyk");
    assert_eq!(cmyk.bands(), 4, "CMYK");
    for (case, original, format) in [
        ("P3 JPEG", Original::jpeg(&wide), Format::Jpeg),
        ("P3 PNG", Original::png(&wide), Format::Png),
        ("P3 WebP", Original::webp(&wide), Format::Webp),
        ("CMYK JPEG", Original::jpeg(&cmyk), Format::Jpeg),
    ] {
        original.process(format).assert_color(&ORANGE, case);
    }
}

#[test]
fn untagged_cmyk_becomes_8_bit_rgb() {
    let cmyk = plain(600, 400).converted(c"cmyk");
    assert!(
        cmyk.has(c"icc-profile-data"),
        "CMYK converted image starts with an ICC profile"
    );
    let untagged = cmyk
        .prepared(Orientation::Normal, Profile::Ignored)
        .expect("strip ICC profile");
    assert!(
        !untagged.has(c"icc-profile-data"),
        "untagged CMYK has no ICC profile"
    );
    let processed = Original::jpeg(&untagged).process(Format::Jpeg);
    assert_eq!(
        processed.preview.bands(),
        3,
        "preview converted from CMYK to RGB"
    );
    assert_eq!(
        processed.thumb.bands(),
        3,
        "thumb converted from CMYK to RGB"
    );
}

#[test]
fn a_missing_or_unusable_profile_is_srgb() {
    let image = plain(600, 400);
    let cmyk = image.converted(c"cmyk");
    let wide = image.converted(c"p3");
    let cmyk_profile = profile_of(&cmyk);
    let mut cut = profile_of(&wide);
    cut.truncate(200);
    for (case, profile) in [
        ("garbage", &b"not a profile"[..]),
        ("empty", b""),
        ("cut short", &cut),
        ("for other channels", &cmyk_profile),
    ] {
        let image = image.with_blob(c"icc-profile-data", profile);
        for (format, original) in [
            (Format::Jpeg, Original::jpeg(&image)),
            (Format::Png, Original::png(&image)),
            (Format::Webp, Original::webp(&image)),
        ] {
            original
                .process(format)
                .assert_color(&ORANGE, &format!("{case}, {format:?}"));
        }
    }
    Original::jpeg(&image)
        .process(Format::Jpeg)
        .assert_color(&ORANGE, "none");
}

/// The profile an image carries.
fn profile_of(image: &Image) -> Vec<u8> {
    image.blob(c"icc-profile-data")
}

/// A PNG that keeps its 16 bits per channel.
fn deep(image: &Image) -> Original {
    let original = Original::png(image);
    let png = fs::read(&original.0).expect("read");
    assert_eq!(png[24], 16, "the bit depth in IHDR");
    original
}

#[test]
fn every_depth_and_channel_count_becomes_8_bit_rgb() {
    for (case, original, format, expected) in [
        (
            "grey PNG",
            Original::png(&Image::new(600, 400, |_, _| [128])),
            Format::Png,
            &[128, 128, 128][..],
        ),
        (
            "grey JPEG",
            Original::jpeg(&Image::new(600, 400, |_, _| [128])),
            Format::Jpeg,
            &[128, 128, 128],
        ),
        (
            "16-bit grey PNG",
            deep(&Image::deep(600, 400, [0x8080])),
            Format::Png,
            &[128, 128, 128],
        ),
        (
            "16-bit RGB PNG",
            deep(&Image::deep(600, 400, [0xC8C8, 0x6464, 0x3232])),
            Format::Png,
            &[200, 100, 50],
        ),
        (
            "grey PNG with alpha",
            Original::png(&Image::new(600, 400, |_, _| [128, 100])),
            Format::Png,
            &[128, 128, 128, 100],
        ),
        (
            "PNG with alpha",
            Original::png(&Image::new(600, 400, |_, _| [200, 100, 50, 100])),
            Format::Png,
            &[200, 100, 50, 100],
        ),
        (
            "WebP with alpha",
            Original::webp(&Image::new(600, 400, |_, _| [200, 100, 50, 100])),
            Format::Webp,
            &[200, 100, 50, 100],
        ),
    ] {
        original.process(format).assert_color(expected, case);
    }
}

#[test]
fn derived_images_carry_no_metadata() {
    let path = fixture("full-exif.jpg");
    let image = Image::load_jpeg(&path, 1).expect("load");
    assert!(image.has(c"exif-data"), "the original has EXIF");
    let wide = Original::jpeg(&plain(600, 400).converted(c"p3"));
    let derived = [
        process(&path, Format::Jpeg).expect("processed"),
        process(&wide.0, Format::Jpeg).expect("processed"),
    ];
    for derived in derived {
        let processed = Processed::of(derived);
        for image in [&processed.preview, &processed.thumb] {
            for field in [c"exif-data", c"xmp-data", c"iptc-data", c"icc-profile-data"] {
                assert!(!image.has(field), "{field:?}");
            }
        }
    }
}

/// A video goes through the image step only as its frame, a PNG.
#[test]
fn a_video_itself_is_refused() {
    for path in [corpus("videos/h264-utc-date.mp4"), fixture("plain.jpg")] {
        for format in [Format::Mp4, Format::Mov] {
            let error = process(&path, format).expect_err("refused");
            assert!(matches!(error, ImageError::Video), "{format:?}: {error}");
        }
    }
}

#[test]
fn heic_and_avif_have_no_loader_yet() {
    for (name, format) in [
        ("apple-iphone-15-pro.heic", Format::Heic),
        ("plain.avif", Format::Avif),
    ] {
        let error = process(&corpus(&format!("heif/{name}")), format).expect_err("refused");
        let expected = format!("{} photos cannot be processed yet", format.as_str());
        assert_eq!(error.to_string(), expected);
    }
}

#[test]
fn a_file_is_only_decoded_as_its_detected_format() {
    let jpeg = fixture("plain.jpg");
    for format in [Format::Png, Format::Webp] {
        let error = process(&jpeg, format).expect_err("not that format");
        assert!(matches!(error, ImageError::Vips(_)), "{format:?}: {error}");
    }
}

#[test]
fn operations_untrusted_by_libvips_are_blocked() {
    let svg = Original::new();
    fs::write(
        &svg.0,
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"8\" height=\"8\"/>",
    )
    .expect("write");
    let error = Image::load_svg(&svg.0).expect_err("blocked");
    assert!(error.to_string().contains("blocked"), "{error}");
}

#[test]
fn files_that_cannot_be_decoded_are_errors() {
    let missing = Original::new();
    assert!(matches!(
        process(&missing.0, Format::Jpeg),
        Err(ImageError::Open(_))
    ));
    let text = Original::new();
    fs::write(&text.0, "not an image").expect("write");
    assert!(matches!(
        process(&text.0, Format::Jpeg),
        Err(ImageError::Metadata(_))
    ));
    // A valid header with nothing to decode after it.
    let webp = fs::read(fixture("lossy.webp")).expect("read");
    let cut = Original::new();
    fs::write(&cut.0, &webp[..40]).expect("write");
    assert!(process(&cut.0, Format::Webp).is_err(), "cut WebP");
}

#[test]
fn the_thumbhash_is_the_images() {
    let red = Original::png(&Image::new(600, 400, |_, _| RED));
    let blue = Original::png(&Image::new(600, 400, |_, _| BLUE));
    let hash = |original: &Original| original.process(Format::Png).derived.result.thumbhash;
    let average = |hash: &[u8]| thumbhash::thumb_hash_to_average_rgba(hash).expect("a hash");
    let (red, _, blue_in_red, alpha) = average(&hash(&red));
    assert!(red > 0.7 && blue_in_red < 0.2 && alpha > 0.99, "red");
    let (red_in_blue, _, blue, _) = average(&hash(&blue));
    assert!(blue > 0.7 && red_in_blue < 0.2, "blue");
}

#[cfg(feature = "bench-timing")]
#[test]
fn process_with_bench_matches_process_output_and_records_timings() {
    use common::bench::Stage as _;

    let jpeg = Original::jpeg(&Image::new(64, 48, |_, _| RED));
    let plain = process(&jpeg.0, Format::Jpeg).expect("plain process");
    let mut bench = super::DecodeBench::start();
    let timed = super::process_with_bench(
        &jpeg.0,
        Format::Jpeg,
        UploadLimits::default().max_image_pixels,
        &mut bench,
    )
    .expect("timed process");
    assert_eq!(
        timed, plain,
        "process_with_bench must produce the exact same Derived output as process"
    );
    let mut recorded = None;
    bench.with_slots(|slots| recorded = Some(*slots));
    let slots = recorded.expect("with_slots must run when bench-timing is enabled");
    let total = slots.iter().copied().fold(0_u64, u64::saturating_add);
    assert!(
        total > 0
            && slots[super::DecodeStage::PreviewEncode.index()] > 0
            && slots[super::DecodeStage::ThumbEncode.index()] > 0,
        "process_with_bench should record positive encode and total timings: {slots:?}"
    );
}
