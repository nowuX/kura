//! The few libvips operations `codec` uses, behind a safe type.
//!
//! Every operation is called with options that exist since libvips 8.15, so
//! the same build runs against whatever version the system has.

#[cfg(test)]
pub(crate) mod testing;

use std::{
    ffi::{CStr, CString, c_char, c_int, c_void},
    fmt,
    os::unix::ffi::OsStrExt,
    path::Path,
    ptr::{self, NonNull},
    sync::{Mutex, MutexGuard, OnceLock, PoisonError},
};

use common::metadata::Orientation;

/// libvips' own declarations. Options are passed as name and value pairs that
/// end with a null pointer.
mod ffi {
    use std::ffi::{c_char, c_int, c_void};

    /// Opaque: only ever used behind a pointer.
    #[repr(C)]
    pub(super) struct VipsImage {
        _opaque: [u8; 0],
    }

    pub(super) const ACCESS_SEQUENTIAL: c_int = 1;
    pub(super) const SIZE_DOWN: c_int = 2;
    pub(super) const INTERPRETATION_SRGB: c_int = 22;
    pub(super) const HEIF_COMPRESSION_AV1: c_int = 4;
    pub(super) const HEIF_ENCODER_AOM: c_int = 1;
    /// The lowest effort, which picks the encoder's fastest preset.
    pub(super) const HEIF_FASTEST: c_int = 0;
    pub(super) const KEEP_NONE: c_int = 0;

    #[link(name = "vips")]
    unsafe extern "C" {
        pub(super) fn vips_init(argv0: *const c_char) -> c_int;
        pub(super) fn vips_concurrency_set(concurrency: c_int);
        pub(super) fn vips_cache_set_max(max: c_int);
        pub(super) fn vips_block_untrusted_set(state: c_int);
        pub(super) fn vips_icc_present() -> c_int;
        pub(super) fn vips_error_buffer_copy() -> *mut c_char;
        pub(super) fn vips_error_clear();

        pub(super) fn vips_image_get_width(image: *const VipsImage) -> c_int;
        pub(super) fn vips_image_get_height(image: *const VipsImage) -> c_int;
        pub(super) fn vips_image_hasalpha(image: *mut VipsImage) -> c_int;
        pub(super) fn vips_image_set_int(image: *mut VipsImage, name: *const c_char, value: c_int);
        pub(super) fn vips_image_remove(image: *mut VipsImage, name: *const c_char) -> c_int;
        pub(super) fn vips_image_get_typeof(image: *const VipsImage, name: *const c_char) -> usize;
        pub(super) fn vips_image_copy_memory(image: *mut VipsImage) -> *mut VipsImage;
        pub(super) fn vips_image_write_to_memory(
            image: *mut VipsImage,
            size: *mut usize,
        ) -> *mut c_void;

        pub(super) fn vips_jpegload(
            filename: *const c_char,
            out: *mut *mut VipsImage,
            ...
        ) -> c_int;
        pub(super) fn vips_pngload(filename: *const c_char, out: *mut *mut VipsImage, ...)
        -> c_int;
        pub(super) fn vips_webpload(
            filename: *const c_char,
            out: *mut *mut VipsImage,
            ...
        ) -> c_int;
        pub(super) fn vips_heifload(
            filename: *const c_char,
            out: *mut *mut VipsImage,
            ...
        ) -> c_int;
        pub(super) fn vips_copy(image: *mut VipsImage, out: *mut *mut VipsImage, ...) -> c_int;
        pub(super) fn vips_thumbnail_image(
            image: *mut VipsImage,
            out: *mut *mut VipsImage,
            width: c_int,
            ...
        ) -> c_int;
        pub(super) fn vips_colourspace(
            image: *mut VipsImage,
            out: *mut *mut VipsImage,
            space: c_int,
            ...
        ) -> c_int;
        pub(super) fn vips_addalpha(image: *mut VipsImage, out: *mut *mut VipsImage, ...) -> c_int;
        pub(super) fn vips_webpsave_buffer(
            image: *mut VipsImage,
            buffer: *mut *mut c_void,
            length: *mut usize,
            ...
        ) -> c_int;
        pub(super) fn vips_heifsave_buffer(
            image: *mut VipsImage,
            buffer: *mut *mut c_void,
            length: *mut usize,
            ...
        ) -> c_int;
    }

    #[link(name = "gobject-2.0")]
    unsafe extern "C" {
        pub(super) fn g_object_unref(object: *mut c_void);
    }

    #[link(name = "glib-2.0")]
    unsafe extern "C" {
        pub(super) fn g_free(memory: *mut c_void);
    }
}

/// Ends the options of a libvips operation.
const END: *const c_char = ptr::null();
const TRUE: c_int = 1;
/// The field with the embedded ICC profile.
const ICC_PROFILE: &CStr = c"icc-profile-data";

/// A libvips failure, with its own message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(String);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

/// libvips keeps one error buffer for the whole process: every failing call
/// appends to it, and reading it empties it. Each call that can fail holds this
/// lock while it clears the buffer, runs and reads its message, so a call on
/// another thread cannot wipe that message or add its own in between. `codec`
/// decodes one image per process, so only the tests, which run in parallel
/// threads, ever wait on it.
static ERROR_BUFFER: Mutex<()> = Mutex::new(());

/// The error buffer, to the caller alone until the guard drops.
fn error_buffer() -> MutexGuard<'static, ()> {
    // The lock guards no data, only the order of calls: a panic while holding
    // it leaves nothing to repair, and the next holder clears the buffer.
    ERROR_BUFFER.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Error {
    /// Runs one libvips call with the error buffer to itself and empty. The call
    /// answers `None` when it failed, and the message is then its own.
    fn checked<T>(call: impl FnOnce() -> Option<T>) -> Result<T, Self> {
        let _buffer = error_buffer();
        // SAFETY: libvips is started, and only resets its own buffer.
        unsafe { ffi::vips_error_clear() };
        call().ok_or_else(Self::last)
    }

    /// Runs one libvips call that answers 0 on success, as [`Error::checked`].
    #[cfg(test)]
    fn status(call: impl FnOnce() -> c_int) -> Result<(), Self> {
        Self::checked(|| (call() == 0).then_some(()))
    }

    /// The messages of the call that just failed, read while holding
    /// [`error_buffer`]: only [`Error::checked`] and [`start`] call it.
    fn last() -> Self {
        // SAFETY: libvips answers with a new string, or null.
        let message = unsafe { ffi::vips_error_buffer_copy() };
        if message.is_null() {
            return Self::unexplained();
        }
        // SAFETY: not null, and libvips ends its strings with a nul byte.
        let text = unsafe { CStr::from_ptr(message) };
        let text = text.to_string_lossy().trim().replace('\n', "; ");
        // SAFETY: the string was allocated for this call and is not used again.
        unsafe { ffi::g_free(message.cast()) };
        if text.is_empty() {
            return Self::unexplained();
        }
        Self(text)
    }

    fn unexplained() -> Self {
        Self("libvips failed without a message".to_owned())
    }
}

/// What to do with an original's embedded ICC profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Profile {
    /// Convert from it to sRGB.
    Embedded,
    /// Treat the pixels as sRGB.
    Ignored,
}

/// Initializes `libvips` ahead of timing image decode work when `bench-timing`
/// is enabled (no-op otherwise).
#[expect(
    clippy::inline_always,
    reason = "zero-cost no-op when bench-timing is disabled"
)]
#[inline(always)]
pub(crate) fn ensure_started() -> Result<(), Error> {
    if common::bench::ENABLED {
        start()
    } else {
        Ok(())
    }
}

/// Starts libvips once: one thread per operation, no cache between images, and
/// none of the operations libvips considers unsafe on untrusted files.
fn start() -> Result<(), Error> {
    static STARTED: OnceLock<Result<(), Error>> = OnceLock::new();
    STARTED
        .get_or_init(|| {
            // Nothing is in the buffer before libvips starts, so it is not cleared.
            let buffer = error_buffer();
            // SAFETY: a nul-terminated name; called once, before anything else.
            if unsafe { ffi::vips_init(c"codec".as_ptr()) } != 0 {
                return Err(Error::last());
            }
            drop(buffer);
            // SAFETY: libvips is started.
            unsafe { ffi::vips_concurrency_set(1) };
            // SAFETY: as above.
            unsafe { ffi::vips_cache_set_max(0) };
            // SAFETY: as above.
            unsafe { ffi::vips_block_untrusted_set(TRUE) };
            // SAFETY: as above.
            if unsafe { ffi::vips_icc_present() } == 0 {
                return Err(Error("libvips was built without lcms2".to_owned()));
            }
            Ok(())
        })
        .clone()
}

/// An image, which libvips computes as it is read.
#[derive(Debug)]
pub(crate) struct Image(NonNull<ffi::VipsImage>);

impl Image {
    /// A JPEG, `shrink` (1, 2, 4 or 8) times smaller.
    pub(crate) fn load_jpeg(path: &Path, shrink: u8) -> Result<Self, Error> {
        start()?;
        let path = c_path(path)?;
        // SAFETY: a nul-terminated path, and options of the types libvips declares.
        Self::from(|out| unsafe {
            ffi::vips_jpegload(
                path.as_ptr(),
                out,
                c"access".as_ptr(),
                ffi::ACCESS_SEQUENTIAL,
                c"shrink".as_ptr(),
                c_int::from(shrink),
                END,
            )
        })
    }

    /// A PNG.
    pub(crate) fn load_png(path: &Path) -> Result<Self, Error> {
        start()?;
        let path = c_path(path)?;
        // SAFETY: a nul-terminated path, and options of the types libvips declares.
        Self::from(|out| unsafe {
            ffi::vips_pngload(
                path.as_ptr(),
                out,
                c"access".as_ptr(),
                ffi::ACCESS_SEQUENTIAL,
                END,
            )
        })
    }

    /// A WebP (the first frame of an animated one), decoded at `scale`.
    pub(crate) fn load_webp(path: &Path, scale: f64) -> Result<Self, Error> {
        start()?;
        let path = c_path(path)?;
        // SAFETY: a nul-terminated path, and options of the types libvips declares.
        Self::from(|out| unsafe {
            ffi::vips_webpload(
                path.as_ptr(),
                out,
                c"access".as_ptr(),
                ffi::ACCESS_SEQUENTIAL,
                c"scale".as_ptr(),
                scale,
                END,
            )
        })
    }

    /// The primary image of a HEIC or an AVIF, already cropped and turned by the
    /// file's own properties.
    pub(crate) fn load_heif(path: &Path) -> Result<Self, Error> {
        start()?;
        let path = c_path(path)?;
        // SAFETY: a nul-terminated path, and options of the types libvips declares.
        Self::from(|out| unsafe {
            ffi::vips_heifload(
                path.as_ptr(),
                out,
                c"access".as_ptr(),
                ffi::ACCESS_SEQUENTIAL,
                END,
            )
        })
    }

    /// Whether the image has an embedded ICC profile.
    pub(crate) fn has_profile(&self) -> bool {
        // SAFETY: a live image and a nul-terminated name.
        unsafe { ffi::vips_image_get_typeof(self.ptr(), ICC_PROFILE.as_ptr()) != 0 }
    }

    /// The image with the orientation and the profile to process it with.
    pub(crate) fn prepared(
        &self,
        orientation: Orientation,
        profile: Profile,
    ) -> Result<Self, Error> {
        // SAFETY: a live image and no options.
        let copy = Self::from(|out| unsafe { ffi::vips_copy(self.ptr(), out, END) })?;
        // SAFETY: the copy is not shared yet, so its fields can be changed.
        unsafe {
            ffi::vips_image_set_int(
                copy.ptr(),
                c"orientation".as_ptr(),
                c_int::from(orientation.to_exif()),
            );
        }
        if profile == Profile::Ignored {
            // SAFETY: as above; removing a field that is not there does nothing.
            unsafe { ffi::vips_image_remove(copy.ptr(), ICC_PROFILE.as_ptr()) };
        }
        Ok(copy)
    }

    /// The image turned upright, in 8-bit sRGB and made to fit in `width` by
    /// `height`; never enlarged.
    pub(crate) fn upright_srgb(&self, width: u32, height: u32) -> Result<Self, Error> {
        let fitted = if self.has_profile() {
            // SAFETY: a live image, and options of the types libvips declares.
            Self::from(|out| unsafe {
                ffi::vips_thumbnail_image(
                    self.ptr(),
                    out,
                    c_size(width),
                    c"height".as_ptr(),
                    c_size(height),
                    c"size".as_ptr(),
                    ffi::SIZE_DOWN,
                    c"export-profile".as_ptr(),
                    c"srgb".as_ptr(),
                    END,
                )
            })?
        } else {
            // Skipping `export-profile` without an embedded ICC profile avoids
            // a redundant `sRGB -> XYZ -> Lab -> sRGB` round-trip in `lcms2`.
            // SAFETY: a live image, and options of the types libvips declares.
            Self::from(|out| unsafe {
                ffi::vips_thumbnail_image(
                    self.ptr(),
                    out,
                    c_size(width),
                    c"height".as_ptr(),
                    c_size(height),
                    c"size".as_ptr(),
                    ffi::SIZE_DOWN,
                    END,
                )
            })?
        };
        // Without a profile to convert from, 16-bit, grey and untagged CMYK
        // images are still converted to 8-bit sRGB here.
        // SAFETY: a live image and no options.
        Self::from(|out| unsafe {
            ffi::vips_colourspace(fitted.ptr(), out, ffi::INTERPRETATION_SRGB, END)
        })
    }

    /// The image, already upright and in sRGB, made to fit in `width` by
    /// `height`; never enlarged.
    pub(crate) fn fitted(&self, width: u32, height: u32) -> Result<Self, Error> {
        // SAFETY: a live image, and options of the types libvips declares.
        Self::from(|out| unsafe {
            ffi::vips_thumbnail_image(
                self.ptr(),
                out,
                c_size(width),
                c"height".as_ptr(),
                c_size(height),
                c"size".as_ptr(),
                ffi::SIZE_DOWN,
                c"no-rotate".as_ptr(),
                TRUE,
                END,
            )
        })
    }

    /// The image with its pixels computed, so it can be read more than once.
    pub(crate) fn in_memory(&self) -> Result<Self, Error> {
        Error::checked(|| {
            // SAFETY: a live image.
            let copy = unsafe { ffi::vips_image_copy_memory(self.ptr()) };
            NonNull::new(copy).map(Self)
        })
    }

    /// The image with an alpha channel, opaque if it had none.
    pub(crate) fn with_alpha(self) -> Result<Self, Error> {
        // SAFETY: a live image.
        if unsafe { ffi::vips_image_hasalpha(self.ptr()) } != 0 {
            return Ok(self);
        }
        // SAFETY: a live image and no options.
        Self::from(|out| unsafe { ffi::vips_addalpha(self.ptr(), out, END) })
    }

    /// Width in pixels.
    pub(crate) fn width(&self) -> u32 {
        // SAFETY: a live image.
        let width = unsafe { ffi::vips_image_get_width(self.ptr()) };
        u32::try_from(width).unwrap_or(0)
    }

    /// Height in pixels.
    pub(crate) fn height(&self) -> u32 {
        // SAFETY: a live image.
        let height = unsafe { ffi::vips_image_get_height(self.ptr()) };
        u32::try_from(height).unwrap_or(0)
    }

    /// The pixels, row by row, one byte per channel in an 8-bit image.
    pub(crate) fn pixels(&self) -> Result<Vec<u8>, Error> {
        Error::checked(|| {
            let mut length = 0;
            // SAFETY: a live image.
            let pixels = unsafe { ffi::vips_image_write_to_memory(self.ptr(), &raw mut length) };
            Self::take(pixels, length)
        })
    }

    /// The image as WebP, without any metadata.
    pub(crate) fn webp(&self, quality: u8) -> Result<Vec<u8>, Error> {
        // SAFETY: a live image, and options of the types libvips declares.
        Self::saved(|buffer, length| unsafe {
            ffi::vips_webpsave_buffer(
                self.ptr(),
                buffer,
                length,
                c"Q".as_ptr(),
                c_int::from(quality),
                c"smart-subsample".as_ptr(),
                TRUE,
                c"keep".as_ptr(),
                ffi::KEEP_NONE,
                END,
            )
        })
    }

    /// The image as AVIF with the fastest preset, without any metadata.
    pub(crate) fn avif(&self, quality: u8) -> Result<Vec<u8>, Error> {
        // SAFETY: a live image, and options of the types libvips declares.
        Self::saved(|buffer, length| unsafe {
            ffi::vips_heifsave_buffer(
                self.ptr(),
                buffer,
                length,
                c"compression".as_ptr(),
                ffi::HEIF_COMPRESSION_AV1,
                c"encoder".as_ptr(),
                ffi::HEIF_ENCODER_AOM,
                c"Q".as_ptr(),
                c_int::from(quality),
                c"effort".as_ptr(),
                ffi::HEIF_FASTEST,
                c"keep".as_ptr(),
                ffi::KEEP_NONE,
                END,
            )
        })
    }

    const fn ptr(&self) -> *mut ffi::VipsImage {
        self.0.as_ptr()
    }

    /// Takes the image an operation writes to its argument.
    fn from(operation: impl FnOnce(*mut *mut ffi::VipsImage) -> c_int) -> Result<Self, Error> {
        Error::checked(|| {
            let mut out = ptr::null_mut();
            let status = operation(&raw mut out);
            NonNull::new(out).map(Self).filter(|_| status == 0)
        })
    }

    /// Takes the buffer a save operation writes to its arguments.
    fn saved(
        operation: impl FnOnce(*mut *mut c_void, *mut usize) -> c_int,
    ) -> Result<Vec<u8>, Error> {
        Error::checked(|| {
            let mut buffer = ptr::null_mut();
            let mut length = 0;
            if operation(&raw mut buffer, &raw mut length) != 0 {
                // SAFETY: null, or a buffer that is the caller's.
                unsafe { ffi::g_free(buffer) };
                return None;
            }
            Self::take(buffer, length)
        })
    }

    /// Copies a buffer libvips allocated for the caller, and frees it; `None`
    /// when libvips allocated none.
    fn take(buffer: *mut c_void, length: usize) -> Option<Vec<u8>> {
        if buffer.is_null() {
            return None;
        }
        // SAFETY: libvips allocated `length` bytes there.
        let bytes = unsafe { std::slice::from_raw_parts(buffer.cast::<u8>(), length) }.to_vec();
        // SAFETY: the buffer is the caller's, and not used again.
        unsafe { ffi::g_free(buffer) };
        Some(bytes)
    }
}

impl Drop for Image {
    fn drop(&mut self) {
        // SAFETY: this holds one reference, which nothing uses after it.
        unsafe { ffi::g_object_unref(self.ptr().cast()) };
    }
}

fn c_path(path: &Path) -> Result<CString, Error> {
    CString::new(path.as_os_str().as_bytes())
        .map_err(|_| Error("the path has a nul byte".to_owned()))
}

fn c_size(size: u32) -> c_int {
    c_int::try_from(size).unwrap_or(c_int::MAX)
}
