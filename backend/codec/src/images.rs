//! The image step (design/derived-images.md): one original in, its preview,
//! thumbnail, ThumbHash and camera name out, from a single decode.

use std::{fs::File, io, path::Path};

use common::{
    bench::{Bench, Stage},
    metadata::{Dimensions, Format, Orientation, ReadError, read_image},
    worker::{CodecResult, DerivedFormat},
};

use crate::vips::{self, Image, Profile};

/// Long side of a preview, in pixels.
const PREVIEW_LONG_SIDE: u32 = 2048;
/// Short side of a thumbnail, in pixels.
const THUMB_SHORT_SIDE: u32 = 400;
/// Longest a thumbnail's long side gets, so it is never larger than its preview.
const THUMB_LONG_SIDE: u32 = 1920;
/// Long side of the pixels a ThumbHash is computed from, the most it takes.
const THUMBHASH_LONG_SIDE: u32 = 100;

const PREVIEW_ENCODER: Encoder = Encoder::Avif { quality: 65 };
const THUMB_ENCODER: Encoder = Encoder::Webp { quality: 80 };

/// How a derived image is encoded: fixed by the release for each kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Encoder {
    /// With smart chroma subsampling.
    Webp { quality: u8 },
    /// With the fastest preset.
    Avif { quality: u8 },
}

impl Encoder {
    const fn format(self) -> DerivedFormat {
        match self {
            Self::Webp { .. } => DerivedFormat::Webp,
            Self::Avif { .. } => DerivedFormat::Avif,
        }
    }

    fn encode(self, image: &Image) -> Result<Vec<u8>, vips::Error> {
        match self {
            Self::Webp { quality } => image.webp(quality),
            Self::Avif { quality } => image.avif(quality),
        }
    }
}

/// What one original gives: a result to deliver, with its files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Derived {
    pub result: CodecResult,
    pub thumb: Vec<u8>,
    pub preview: Vec<u8>,
}

/// Why an original could not be processed.
#[derive(Debug, thiserror::Error)]
pub enum ImageError {
    #[error("cannot open the original: {0}")]
    Open(#[source] io::Error),
    #[error(transparent)]
    Metadata(#[from] ReadError),
    /// A video goes through the image step as its frame, a PNG.
    #[error("a video is processed through its frame")]
    Video,
    /// Accepted at ingest, but `codec` has no loader for it yet.
    #[error("{} photos cannot be processed yet", .0.as_str())]
    NoLoader(Format),
    /// Its decoder dimensions hold more pixels than `max_image_pixels`.
    #[error("the image has {pixels} pixels, more than max_image_pixels ({max})")]
    TooManyPixels { pixels: u64, max: u64 },
    /// The message comes from libvips and can echo bytes from the file.
    #[error("{0}")]
    Vips(#[from] vips::Error),
}

/// Pipeline stages timed inside `codec decode` when `bench-timing` is enabled.
#[derive(Clone, Copy, Debug)]
pub(crate) enum DecodeStage {
    Metadata,
    PreviewDecode,
    PreviewEncode,
    ThumbEncode,
    Thumbhash,
}

impl Stage for DecodeStage {
    type Slots = [u64; 5];

    fn index(self) -> usize {
        match self {
            Self::Metadata => 0,
            Self::PreviewDecode => 1,
            Self::PreviewEncode => 2,
            Self::ThumbEncode => 3,
            Self::Thumbhash => 4,
        }
    }
}

pub(crate) type DecodeBench = Bench<DecodeStage>;

/// Processes the original at `path` with the decoder of `format`, the one
/// detected at ingest, once its decoder dimensions are checked again against
/// `max_image_pixels`. Blocking, on one thread.
///
/// # Errors
///
/// [`ImageError`] when the original has too many pixels or cannot be read,
/// decoded or encoded.
pub fn process(path: &Path, format: Format, max_image_pixels: u64) -> Result<Derived, ImageError> {
    process_with_bench(path, format, max_image_pixels, &mut DecodeBench::start())
}

/// [`process`] recording internal stage timings into `bench` when
/// `bench-timing` is enabled.
///
/// # Errors
///
/// Same as [`process`].
pub(crate) fn process_with_bench(
    path: &Path,
    format: Format,
    max_image_pixels: u64,
    bench: &mut DecodeBench,
) -> Result<Derived, ImageError> {
    let load = loader(format)?;
    let metadata = bench.measure(DecodeStage::Metadata, || -> Result<_, ImageError> {
        let mut file = File::open(path).map_err(ImageError::Open)?;
        Ok(read_image(&mut file)?)
    })?;
    // A second barrier after ingest's, before anything is decoded.
    let pixels = metadata.dimensions.pixels();
    if pixels > max_image_pixels {
        return Err(ImageError::TooManyPixels {
            pixels,
            max: max_image_pixels,
        });
    }

    vips::ensure_started()?;

    let preview = bench.measure(DecodeStage::PreviewDecode, || -> Result<_, ImageError> {
        let original = load(path, metadata.dimensions)?;
        let has_profile = original.has_profile();
        let preview = match preview(&original, metadata.orientation, Profile::Embedded) {
            // The profile may be what cannot be used.
            Err(_) if has_profile => preview(
                &load(path, metadata.dimensions)?,
                metadata.orientation,
                Profile::Ignored,
            ),
            preview => preview,
        }?;
        Ok(preview)
    })?;

    let thumb = bench.measure(DecodeStage::ThumbEncode, || thumb(&preview))?;
    let hash = bench.measure(DecodeStage::Thumbhash, || thumbhash(&thumb))?;
    let encoded_thumb = bench.measure(DecodeStage::ThumbEncode, || THUMB_ENCODER.encode(&thumb))?;
    let encoded_preview = bench.measure(DecodeStage::PreviewEncode, || {
        PREVIEW_ENCODER.encode(&preview)
    })?;

    Ok(Derived {
        result: CodecResult {
            thumbhash: hash,
            camera: metadata.camera,
            thumb: THUMB_ENCODER.format(),
            preview: PREVIEW_ENCODER.format(),
        },
        thumb: encoded_thumb,
        preview: encoded_preview,
    })
}

/// Decodes an original into its preview's pixels: turned upright, in sRGB and
/// in memory, since everything else is built from them. The orientation is the
/// one the display size was stored with at ingest, whatever libvips reads from
/// the same file.
fn preview(
    original: &Image,
    orientation: Orientation,
    profile: Profile,
) -> Result<Image, vips::Error> {
    original
        .prepared(orientation, profile)?
        .upright_srgb(PREVIEW_LONG_SIDE, PREVIEW_LONG_SIDE)?
        .in_memory()
}

/// Opens an original of the decoder dimensions given, shrinking it as it decodes
/// where the decoder can.
type Loader = fn(&Path, Dimensions) -> Result<Image, vips::Error>;

/// The loader of `format`.
fn loader(format: Format) -> Result<Loader, ImageError> {
    match format {
        Format::Jpeg => Ok(|path, dimensions| Image::load_jpeg(path, jpeg_shrink(dimensions))),
        Format::Png => Ok(|path, _| Image::load_png(path)),
        Format::Webp => Ok(|path, dimensions| Image::load_webp(path, webp_scale(dimensions))),
        Format::Heic | Format::Avif => Err(ImageError::NoLoader(format)),
        Format::Mp4 | Format::Mov => Err(ImageError::Video),
    }
}

/// How much to shrink a JPEG while it decodes: at least a factor of two is
/// left to the final resize, which is sharper, and at least a pixel.
fn jpeg_shrink(dimensions: Dimensions) -> u8 {
    let Dimensions { width, height } = dimensions;
    let room = width.max(height) / (2 * PREVIEW_LONG_SIDE);
    [8, 4, 2]
        .into_iter()
        .find(|&shrink| u32::from(shrink) <= room.min(width.min(height)))
        .unwrap_or(1)
}

/// The scale a WebP is decoded at, with at least a pixel left; its decoder's
/// own resize is good enough to reach the preview's size.
fn webp_scale(dimensions: Dimensions) -> f64 {
    let Dimensions { width, height } = dimensions;
    let to_preview = f64::from(PREVIEW_LONG_SIDE) / f64::from(width.max(height));
    let to_a_pixel = 1.0 / f64::from(width.min(height));
    to_preview.max(to_a_pixel).min(1.0)
}

fn thumb(preview: &Image) -> Result<Image, vips::Error> {
    let (width, height) = if preview.width() >= preview.height() {
        (THUMB_LONG_SIDE, THUMB_SHORT_SIDE)
    } else {
        (THUMB_SHORT_SIDE, THUMB_LONG_SIDE)
    };
    preview.fitted(width, height)?.in_memory()
}

fn thumbhash(thumb: &Image) -> Result<Vec<u8>, vips::Error> {
    let small = thumb
        .fitted(THUMBHASH_LONG_SIDE, THUMBHASH_LONG_SIDE)?
        .with_alpha()?;
    let pixels = small.pixels()?;
    Ok(thumbhash::rgba_to_thumb_hash(
        small.width().try_into().unwrap_or(usize::MAX),
        small.height().try_into().unwrap_or(usize::MAX),
        &pixels,
    ))
}

#[cfg(test)]
mod tests;
