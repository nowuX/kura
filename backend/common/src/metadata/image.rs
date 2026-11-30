use std::io::{self, Read, Seek};

use super::{CaptureDate, Format, exif, jpeg, png, source::Source, webp};

/// Width and height in pixels, both at least 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Dimensions {
    pub width: u32,
    pub height: u32,
}

impl Dimensions {
    pub(super) fn new(width: u32, height: u32) -> Result<Self, ReadError> {
        if width == 0 || height == 0 {
            Err(ReadError::Malformed("zero width or height"))
        } else {
            Ok(Self { width, height })
        }
    }

    /// Pixel count, what the pixel cap compares.
    #[must_use]
    pub fn pixels(self) -> u64 {
        u64::from(self.width) * u64::from(self.height)
    }

    fn transposed(self) -> Self {
        Self {
            width: self.height,
            height: self.width,
        }
    }
}

/// The EXIF orientation: how the stored pixels must be turned to display them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Orientation {
    #[default]
    Normal,
    MirrorHorizontal,
    Rotate180,
    MirrorVertical,
    /// Mirrored along the top-left to bottom-right diagonal.
    Transpose,
    /// Turned 90° clockwise to display.
    Rotate90,
    /// Mirrored along the top-right to bottom-left diagonal.
    Transverse,
    /// Turned 270° clockwise to display.
    Rotate270,
}

impl Orientation {
    /// The orientation for an EXIF value; anything but 1 to 8 is absent.
    #[must_use]
    pub fn from_exif(value: u32) -> Option<Self> {
        match value {
            1 => Some(Self::Normal),
            2 => Some(Self::MirrorHorizontal),
            3 => Some(Self::Rotate180),
            4 => Some(Self::MirrorVertical),
            5 => Some(Self::Transpose),
            6 => Some(Self::Rotate90),
            7 => Some(Self::Transverse),
            8 => Some(Self::Rotate270),
            _ => None,
        }
    }

    /// The EXIF value, the inverse of [`Orientation::from_exif`].
    #[must_use]
    pub fn to_exif(self) -> u8 {
        match self {
            Self::Normal => 1,
            Self::MirrorHorizontal => 2,
            Self::Rotate180 => 3,
            Self::MirrorVertical => 4,
            Self::Transpose => 5,
            Self::Rotate90 => 6,
            Self::Transverse => 7,
            Self::Rotate270 => 8,
        }
    }

    /// Whether displaying swaps width and height.
    #[must_use]
    pub fn swaps_dimensions(self) -> bool {
        matches!(
            self,
            Self::Transpose | Self::Rotate90 | Self::Transverse | Self::Rotate270
        )
    }
}

/// What ingest reads from an image's headers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageMetadata {
    pub format: Format,
    /// The size the decoder decodes, which the pixel cap uses: never an EXIF
    /// dimension tag, which the file's author can set freely.
    pub dimensions: Dimensions,
    /// From EXIF; [`Orientation::Normal`] when it is missing or unreadable.
    pub orientation: Orientation,
    /// EXIF `DateTimeOriginal`, with its sub-seconds and offset; the first
    /// source of [`resolve_capture_date`](super::resolve_capture_date).
    pub exif_capture_date: Option<CaptureDate>,
    /// The camera name from EXIF `Make` and `Model`, as written in the file.
    pub camera: Option<String>,
}

impl ImageMetadata {
    /// The size it is shown at: the decoder dimensions turned by the orientation.
    #[must_use]
    pub fn display_dimensions(&self) -> Dimensions {
        if self.orientation.swaps_dimensions() {
            self.dimensions.transposed()
        } else {
            self.dimensions
        }
    }
}

/// Why an image could not be read.
#[derive(Debug, thiserror::Error)]
pub enum ReadError {
    /// Not JPEG, PNG or WebP.
    #[error("unsupported format")]
    Unsupported,
    /// The decoder dimensions could not be read, so the file cannot be accepted.
    #[error("unreadable image: {0}")]
    Malformed(&'static str),
    /// Reading the file itself failed; not the file's fault.
    #[error("cannot read the file: {0}")]
    Io(#[from] io::Error),
}

/// What a container parser found: the decoder dimensions, and the raw EXIF
/// block when there is one and it could be read.
pub(super) struct Found {
    pub(super) dimensions: Dimensions,
    pub(super) exif: Option<Vec<u8>>,
}

/// Reads the format, decoder dimensions and EXIF fields of an image from its
/// headers, seeking past everything else. Blocking: call it off the async
/// workers. Anomalies in the metadata never fail the read; only missing
/// dimensions or an unsupported format do.
///
/// # Errors
///
/// [`ReadError::Unsupported`] for any other format, [`ReadError::Malformed`]
/// when the decoder dimensions cannot be read, [`ReadError::Io`] when reading
/// the file fails.
pub fn read_image<R: Read + Seek>(file: R) -> Result<ImageMetadata, ReadError> {
    let mut source = Source::new(file)?;
    // A file shorter than any signature is no supported format.
    let head: [u8; Format::SIGNATURE_LEN] = match source.read_array() {
        Ok(head) => head,
        Err(ReadError::Malformed(_)) => return Err(ReadError::Unsupported),
        Err(error) => return Err(error),
    };
    let format = Format::detect(&head).ok_or(ReadError::Unsupported)?;
    source.rewind()?;

    let found = match format {
        Format::Jpeg => jpeg::read(&mut source)?,
        Format::Png => png::read(&mut source)?,
        Format::Webp => webp::read(&mut source)?,
    };
    let fields = found.exif.map_or_default(exif::read);
    Ok(ImageMetadata {
        format,
        dimensions: found.dimensions,
        orientation: fields.orientation.unwrap_or_default(),
        exif_capture_date: fields.capture_date,
        camera: fields.camera,
    })
}

/// Turns a parser result into [`Found`] once the dimensions are known: an
/// anomaly after them only makes the metadata unreadable, but an I/O failure
/// still fails the read.
pub(super) fn finish(
    dimensions: Option<Dimensions>,
    exif: Option<Vec<u8>>,
    scan: Result<(), ReadError>,
) -> Result<Found, ReadError> {
    match (dimensions, scan) {
        (_, Err(ReadError::Io(error))) => Err(ReadError::Io(error)),
        (Some(dimensions), Ok(())) => Ok(Found { dimensions, exif }),
        (Some(dimensions), Err(_)) => Ok(Found {
            dimensions,
            exif: None,
        }),
        (None, Err(error)) => Err(error),
        (None, Ok(())) => Err(ReadError::Malformed("no image dimensions")),
    }
}
