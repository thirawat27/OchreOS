//! A small, dependency-light image codec library for `no_std` environments.
//!
//! Supported formats:
//!
//! * **PNG** decoding of every standard colour type and bit depth (including
//!   palettes with transparency, 16-bit samples and Adam7 interlacing) and
//!   encoding of 8-bit RGB images.
//! * **BMP** decoding of the common Windows bitmap variants (1/4/8-bit
//!   palettized, 16/24/32-bit direct colour, bit-field masks, RLE4/RLE8,
//!   top-down and bottom-up) and encoding of 24-bit bottom-up bitmaps.
//! * **JPEG** decoding: baseline and progressive Huffman, any sampling
//!   factors, restart intervals, greyscale, YCbCr, RGB, CMYK and YCCK, and the
//!   EXIF orientation (applied).
//! * **GIF** decoding of the first frame (transparency, interlacing).
//!
//! Decoded images are always returned as 32-bit `0xAARRGGBB` pixels, which is
//! the native layout of most linear framebuffers. The library never casts
//! byte buffers to wider integer types, so it is safe on targets that require
//! strict alignment.
//!
//! ```
//! let png = image::encode_png(2, 1, &[0xFF_0000, 0x00_FF00]);
//! let img = image::decode(&png).unwrap();
//! assert_eq!(img.pixels, [0xFFFF_0000, 0xFF00_FF00]);
//! let thumb = img.scaled(1, 1);
//! assert_eq!(thumb.pixels, [0xFF80_8000]);
//! ```

#![no_std]
#![warn(missing_docs)]

extern crate alloc;

#[cfg(test)]
extern crate std;

mod bmp;
mod crc;
mod gif;
mod jpeg;
mod png;
mod scale;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_jpeg;

use alloc::vec::Vec;

pub use bmp::{decode_bmp, encode_bmp};
pub use gif::decode_gif;
pub use jpeg::{MAX_SCAN_WORK, decode_jpeg};
pub use png::{decode_png, decode_png64, encode_png, encode_png16};

/// Largest accepted width or height of a decoded image, in pixels.
pub const MAX_DIMENSION: u32 = 16384;

/// Largest accepted total pixel count (`width * height`) of a decoded image.
pub const MAX_PIXELS: u64 = 64 * 1024 * 1024;

/// A decoded 32-bit image.
///
/// Pixels are stored row-major without padding, one `u32` per pixel in
/// `0xAARRGGBB` order (alpha in the most significant byte). Colour values are
/// *not* premultiplied by alpha. `pixels.len()` is always
/// `width as usize * height as usize` for images produced by this crate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Row-major `0xAARRGGBB` pixels.
    pub pixels: Vec<u32>,
}

/// Errors returned by the decoders.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// The data is not in a recognised format (bad signature or header).
    Format,
    /// The format is recognised but uses a feature this library does not
    /// implement (e.g. JPEG-compressed BMP, unknown critical PNG chunk).
    Unsupported,
    /// The data is malformed or truncated.
    Corrupt,
    /// The image dimensions exceed [`MAX_DIMENSION`] or [`MAX_PIXELS`].
    TooLarge,
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Error::Format => "unrecognised image format",
            Error::Unsupported => "unsupported image feature",
            Error::Corrupt => "corrupt image data",
            Error::TooLarge => "image too large",
        })
    }
}

impl core::error::Error for Error {}

/// Decodes a PNG, JPEG, GIF or BMP image, detecting the format from its
/// signature.
///
/// Returns [`Error::Format`] if the data starts with none of their signatures.
pub fn decode(data: &[u8]) -> Result<Image, Error> {
    if data.starts_with(&png::SIGNATURE) {
        decode_png(data)
    } else if data.starts_with(&[0xFF, 0xD8, 0xFF]) {
        decode_jpeg(data)
    } else if data.starts_with(b"GIF8") {
        decode_gif(data)
    } else if data.starts_with(b"BM") {
        decode_bmp(data)
    } else {
        Err(Error::Format)
    }
}

/// Width and height from the header alone (no decoding), for deciding whether
/// to decode at all. None if the format is not recognised or the header is
/// cut short. For JPEG this is the size as stored (before EXIF rotation).
pub fn dimensions(data: &[u8]) -> Option<(u32, u32)> {
    if data.starts_with(&png::SIGNATURE) {
        let ihdr = data.get(16..24)?;
        Some((u32::from_be_bytes([ihdr[0], ihdr[1], ihdr[2], ihdr[3]]), u32::from_be_bytes([ihdr[4], ihdr[5], ihdr[6], ihdr[7]])))
    } else if data.starts_with(&[0xFF, 0xD8, 0xFF]) {
        jpeg::jpeg_size(data)
    } else if data.starts_with(b"GIF8") {
        gif::gif_size(data)
    } else if data.starts_with(b"BM") {
        let h = data.get(18..26)?;
        let w = i32::from_le_bytes([h[0], h[1], h[2], h[3]]);
        let hh = i32::from_le_bytes([h[4], h[5], h[6], h[7]]);
        Some((w.unsigned_abs(), hh.unsigned_abs()))
    } else {
        None
    }
}

impl Image {
    /// Returns a copy of the image resampled to `w` x `h` pixels.
    ///
    /// Each axis is filtered independently: shrinking uses an exact
    /// area-averaging box filter (good for thumbnails), enlarging uses
    /// bilinear interpolation. Filtering is done on premultiplied alpha so
    /// fully transparent pixels do not bleed their colour into neighbours.
    ///
    /// If `w` or `h` is zero the result is an empty image. If the source image
    /// is empty the result is fully transparent.
    pub fn scaled(&self, w: u32, h: u32) -> Image {
        scale::scale(self, w, h)
    }
}

/// Checks decoded dimensions against [`MAX_DIMENSION`] and [`MAX_PIXELS`].
///
/// Zero-sized images are reported as [`Error::Corrupt`].
pub(crate) fn check_dimensions(width: u32, height: u32) -> Result<(), Error> {
    if width == 0 || height == 0 {
        return Err(Error::Corrupt);
    }
    if width > MAX_DIMENSION || height > MAX_DIMENSION || u64::from(width) * u64::from(height) > MAX_PIXELS {
        return Err(Error::TooLarge);
    }
    Ok(())
}

/// Packs 8-bit channels into a `0xAARRGGBB` pixel.
#[inline]
pub(crate) const fn argb(a: u8, r: u8, g: u8, b: u8) -> u32 {
    (a as u32) << 24 | (r as u32) << 16 | (g as u32) << 8 | b as u32
}
