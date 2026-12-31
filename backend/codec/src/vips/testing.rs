//! What only the tests do with libvips: make originals, read results.

use std::{
    ffi::{CStr, c_char, c_int, c_void},
    path::Path,
    ptr::NonNull,
};

use super::{END, Error, Image, c_path, c_size, ffi::VipsImage, start};

const FORMAT_UCHAR: c_int = 0;
const FORMAT_USHORT: c_int = 2;
const JPEG_QUALITY: c_int = 95;
const PNG_COMPRESSION: c_int = 0;
const WEBP_EFFORT: c_int = 0;
const AVIF_QUALITY: c_int = 90;
const INTERPRETATION_RGB16: c_int = 25;
const INTERPRETATION_GREY16: c_int = 26;

#[link(name = "vips")]
unsafe extern "C" {
    fn vips_image_new_from_memory_copy(
        data: *const c_void,
        size: usize,
        width: c_int,
        height: c_int,
        bands: c_int,
        format: c_int,
    ) -> *mut VipsImage;
    fn vips_image_set_blob_copy(
        image: *mut VipsImage,
        name: *const c_char,
        data: *const c_void,
        length: usize,
    );
    fn vips_image_get_blob(
        image: *const VipsImage,
        name: *const c_char,
        data: *mut *const c_void,
        length: *mut usize,
    ) -> c_int;
    fn vips_image_get_bands(image: *const VipsImage) -> c_int;
    fn vips_icc_transform(
        image: *mut VipsImage,
        out: *mut *mut VipsImage,
        profile: *const c_char,
        ...
    ) -> c_int;
    fn vips_jpegsave(image: *mut VipsImage, filename: *const c_char, ...) -> c_int;
    fn vips_pngsave(image: *mut VipsImage, filename: *const c_char, ...) -> c_int;
    fn vips_webpsave(image: *mut VipsImage, filename: *const c_char, ...) -> c_int;
    fn vips_heifsave(image: *mut VipsImage, filename: *const c_char, ...) -> c_int;
    fn vips_heifload_buffer(
        buffer: *const c_void,
        length: usize,
        out: *mut *mut VipsImage,
        ...
    ) -> c_int;
    fn vips_webpload_buffer(
        buffer: *const c_void,
        length: usize,
        out: *mut *mut VipsImage,
        ...
    ) -> c_int;
    fn vips_svgload(filename: *const c_char, out: *mut *mut VipsImage, ...) -> c_int;
}

impl Image {
    /// An 8-bit image of `bands` channels from a function of x and y.
    pub(crate) fn new<const BANDS: usize>(
        width: u32,
        height: u32,
        pixel: impl Fn(u32, u32) -> [u8; BANDS],
    ) -> Self {
        start().expect("libvips");
        let count = usize::try_from(width)
            .expect("width")
            .checked_mul(usize::try_from(height).expect("height"))
            .expect("pixels");
        let mut pixels = Vec::with_capacity(count.checked_mul(BANDS).expect("bytes"));
        for y in 0..height {
            for x in 0..width {
                pixels.extend_from_slice(&pixel(x, y));
            }
        }
        // SAFETY: the buffer holds the size given, and is copied.
        Self::created(|| unsafe {
            vips_image_new_from_memory_copy(
                pixels.as_ptr().cast(),
                pixels.len(),
                c_size(width),
                c_size(height),
                c_int::try_from(BANDS).expect("a few"),
                FORMAT_UCHAR,
            )
        })
    }

    /// An 8-bit image of one solid color.
    pub(crate) fn solid<const BANDS: usize>(width: u32, height: u32, color: [u8; BANDS]) -> Self {
        start().expect("libvips");
        let count = usize::try_from(width)
            .expect("width")
            .checked_mul(usize::try_from(height).expect("height"))
            .expect("pixels");
        let total = count.checked_mul(BANDS).expect("bytes");
        let mut pixels = vec![0_u8; total];
        if total > 0 {
            pixels[..BANDS].copy_from_slice(&color);
            let mut filled = BANDS;
            while filled < total {
                let copy = filled.min(total - filled);
                pixels.copy_within(..copy, filled);
                filled += copy;
            }
        }
        // SAFETY: the buffer holds the size given, and is copied.
        Self::created(|| unsafe {
            vips_image_new_from_memory_copy(
                pixels.as_ptr().cast(),
                pixels.len(),
                c_size(width),
                c_size(height),
                c_int::try_from(BANDS).expect("a few"),
                FORMAT_UCHAR,
            )
        })
    }

    /// A 16-bit image of one color, grey or RGB.
    pub(crate) fn deep<const BANDS: usize>(width: u32, height: u32, pixel: [u16; BANDS]) -> Self {
        start().expect("libvips");
        let count = usize::try_from(width)
            .expect("width")
            .checked_mul(usize::try_from(height).expect("height"))
            .expect("pixels");
        let stride = BANDS * 2;
        let total = count.checked_mul(stride).expect("bytes");
        let mut pixels = vec![0_u8; total];
        if total > 0 {
            for (index, channel) in pixel.into_iter().enumerate() {
                pixels[index * 2..index * 2 + 2].copy_from_slice(&channel.to_ne_bytes());
            }
            let mut filled = stride;
            while filled < total {
                let copy = filled.min(total - filled);
                pixels.copy_within(..copy, filled);
                filled += copy;
            }
        }
        // SAFETY: the buffer holds the size given, and is copied.
        let image = Self::created(|| unsafe {
            vips_image_new_from_memory_copy(
                pixels.as_ptr().cast(),
                pixels.len(),
                c_size(width),
                c_size(height),
                c_int::try_from(BANDS).expect("a few"),
                FORMAT_USHORT,
            )
        });
        let interpretation = if BANDS == 1 {
            INTERPRETATION_GREY16
        } else {
            INTERPRETATION_RGB16
        };
        // SAFETY: a live image, and options of the types libvips declares.
        Self::from(|out| unsafe {
            super::ffi::vips_copy(
                image.ptr(),
                out,
                c"interpretation".as_ptr(),
                interpretation,
                END,
            )
        })
        .expect("a copy")
    }

    /// The image a constructor makes, its failure read under the error buffer.
    fn created(make: impl FnOnce() -> *mut VipsImage) -> Self {
        Error::checked(|| NonNull::new(make()).map(Self)).expect("an image")
    }

    /// The image converted to one of libvips' built-in profiles, and carrying it.
    pub(crate) fn converted(&self, profile: &CStr) -> Self {
        // SAFETY: a live image, and options of the types libvips declares.
        Self::from(|out| unsafe {
            vips_icc_transform(
                self.ptr(),
                out,
                profile.as_ptr(),
                c"input-profile".as_ptr(),
                c"srgb".as_ptr(),
                END,
            )
        })
        .expect("converted")
    }

    /// The image with a field of raw bytes.
    pub(crate) fn with_blob(&self, name: &CStr, bytes: &[u8]) -> Self {
        // SAFETY: a live image and no options.
        let copy = Self::from(|out| unsafe { super::ffi::vips_copy(self.ptr(), out, END) })
            .expect("a copy");
        // SAFETY: the copy is not shared yet, and the bytes are copied.
        unsafe {
            vips_image_set_blob_copy(
                copy.ptr(),
                name.as_ptr(),
                bytes.as_ptr().cast(),
                bytes.len(),
            );
        }
        copy
    }

    pub(crate) fn save_jpeg(&self, path: &Path) {
        let path = c_path(path).expect("path");
        // SAFETY: a live image, a nul-terminated path, and libvips' option types.
        Error::status(|| unsafe {
            vips_jpegsave(self.ptr(), path.as_ptr(), c"Q".as_ptr(), JPEG_QUALITY, END)
        })
        .expect("saved as JPEG");
    }

    pub(crate) fn save_png(&self, path: &Path) {
        let path = c_path(path).expect("path");
        // SAFETY: a live image, a nul-terminated path, and libvips' option types.
        Error::status(|| unsafe {
            vips_pngsave(
                self.ptr(),
                path.as_ptr(),
                c"compression".as_ptr(),
                PNG_COMPRESSION,
                END,
            )
        })
        .expect("saved as PNG");
    }

    pub(crate) fn save_webp(&self, path: &Path) {
        let path = c_path(path).expect("path");
        // SAFETY: a live image, a nul-terminated path, and libvips' option types.
        Error::status(|| unsafe {
            vips_webpsave(
                self.ptr(),
                path.as_ptr(),
                c"effort".as_ptr(),
                WEBP_EFFORT,
                END,
            )
        })
        .expect("saved as WebP");
    }

    pub(crate) fn save_avif(&self, path: &Path) {
        let path = c_path(path).expect("path");
        // SAFETY: a live image, a nul-terminated path, and libvips' option types.
        Error::status(|| unsafe {
            vips_heifsave(
                self.ptr(),
                path.as_ptr(),
                c"compression".as_ptr(),
                super::ffi::HEIF_COMPRESSION_AV1,
                c"Q".as_ptr(),
                AVIF_QUALITY,
                c"effort".as_ptr(),
                super::ffi::HEIF_FASTEST,
                END,
            )
        })
        .expect("saved as AVIF");
    }

    pub(crate) fn from_avif(bytes: &[u8]) -> Self {
        start().expect("libvips");
        // SAFETY: the buffer outlives the image: its pixels are computed here.
        Self::from(|out| unsafe {
            vips_heifload_buffer(bytes.as_ptr().cast(), bytes.len(), out, END)
        })
        .and_then(|image| image.in_memory())
        .expect("decode the AVIF")
    }

    pub(crate) fn from_webp(bytes: &[u8]) -> Self {
        start().expect("libvips");
        // SAFETY: the buffer outlives the image: its pixels are computed here.
        Self::from(|out| unsafe {
            vips_webpload_buffer(bytes.as_ptr().cast(), bytes.len(), out, END)
        })
        .and_then(|image| image.in_memory())
        .expect("decode the WebP")
    }

    pub(crate) fn load_svg(path: &Path) -> Result<Self, Error> {
        start()?;
        let path = c_path(path)?;
        // SAFETY: a nul-terminated path and no options.
        Self::from(|out| unsafe { vips_svgload(path.as_ptr(), out, END) })
    }

    pub(crate) fn bands(&self) -> usize {
        // SAFETY: a live image.
        let bands = unsafe { vips_image_get_bands(self.ptr()) };
        usize::try_from(bands).expect("positive")
    }

    /// The channels of one pixel.
    pub(crate) fn pixel(&self, x: u32, y: u32) -> Vec<u8> {
        let pixels = self.pixels().expect("pixels");
        let index = usize::try_from(y * self.width() + x).expect("small") * self.bands();
        pixels[index..index + self.bands()].to_vec()
    }

    /// A field of raw bytes.
    pub(crate) fn blob(&self, name: &CStr) -> Vec<u8> {
        let mut data = std::ptr::null();
        let mut length = 0;
        // SAFETY: a live image and a nul-terminated name.
        Error::status(|| unsafe {
            vips_image_get_blob(self.ptr(), name.as_ptr(), &raw mut data, &raw mut length)
        })
        .expect("the field");
        // SAFETY: the field has `length` bytes and lives as long as the image.
        unsafe { std::slice::from_raw_parts(data.cast::<u8>(), length) }.to_vec()
    }

    /// Whether the image carries a field.
    pub(crate) fn has(&self, name: &CStr) -> bool {
        // SAFETY: a live image and a nul-terminated name.
        unsafe { super::ffi::vips_image_get_typeof(self.ptr(), name.as_ptr()) != 0 }
    }
}
