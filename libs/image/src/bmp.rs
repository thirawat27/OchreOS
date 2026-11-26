//! Windows BMP decoder and 24-bit encoder.
//!
//! Supported on decode:
//!
//! * headers: `BITMAPCOREHEADER` (12 bytes), `BITMAPINFOHEADER` (40),
//!   `BITMAPV2INFOHEADER` (52), `BITMAPV3INFOHEADER` (56), OS/2 2.x (64,
//!   uncompressed and RLE only), `BITMAPV4HEADER` (108), `BITMAPV5HEADER` (124);
//! * pixel formats: 1/2/4/8-bit palettized, 16-bit (5-5-5 by default or
//!   arbitrary `BI_BITFIELDS` masks such as 5-6-5), 24-bit BGR and 32-bit
//!   (BGRX by default, or `BI_BITFIELDS` / `BI_ALPHABITFIELDS` masks
//!   including an alpha channel);
//! * compression: `BI_RGB`, `BI_RLE8`, `BI_RLE4`, `BI_BITFIELDS`,
//!   `BI_ALPHABITFIELDS`;
//! * both bottom-up (positive height) and top-down (negative height) layouts.
//!
//! As the format specifies, the fourth byte of 32-bit `BI_RGB` pixels is
//! reserved and ignored, so such images decode fully opaque; alpha is only
//! honoured when an explicit alpha mask is given.

use alloc::vec;
use alloc::vec::Vec;

use crate::{Error, Image, argb, check_dimensions};

const BI_RGB: u32 = 0;
const BI_RLE8: u32 = 1;
const BI_RLE4: u32 = 2;
const BI_BITFIELDS: u32 = 3;
const BI_ALPHABITFIELDS: u32 = 6;

/// Size of the `BITMAPFILEHEADER`.
const FILE_HEADER: usize = 14;
/// Size of the `BITMAPINFOHEADER` written by [`encode_bmp`].
const INFO_HEADER: usize = 40;

#[inline]
fn le16(d: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([d[at], d[at + 1]])
}

#[inline]
fn le32(d: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([d[at], d[at + 1], d[at + 2], d[at + 3]])
}

/// One colour channel described by a bit mask.
#[derive(Clone, Copy)]
struct Channel {
    shift: u32,
    bits: u32,
    /// The mask shifted down to bit 0 (`2^bits - 1`).
    max: u32,
}

impl Channel {
    fn from_mask(mask: u32) -> Self {
        if mask == 0 {
            return Channel {
                shift: 0,
                bits: 0,
                max: 0,
            };
        }
        let shift = mask.trailing_zeros();
        let bits = (mask >> shift).trailing_ones();
        let max = if bits == 32 {
            u32::MAX
        } else {
            (1 << bits) - 1
        };
        Channel { shift, bits, max }
    }

    /// Extracts this channel from `px` and scales it to 8 bits, or returns
    /// `default` if the mask is empty.
    #[inline]
    fn get(self, px: u32, default: u8) -> u8 {
        let v = (px >> self.shift) & self.max;
        match self.bits {
            0 => default,
            bits @ 8.. => (v >> (bits - 8)) as u8,
            // Same rounding as Windows/Pillow: truncating division.
            _ => (v * 255 / self.max) as u8,
        }
    }
}

/// Red, green, blue and alpha channel masks.
#[derive(Clone, Copy)]
struct Masks {
    r: Channel,
    g: Channel,
    b: Channel,
    a: Channel,
}

impl Masks {
    fn new(r: u32, g: u32, b: u32, a: u32) -> Self {
        Masks {
            r: Channel::from_mask(r),
            g: Channel::from_mask(g),
            b: Channel::from_mask(b),
            a: Channel::from_mask(a),
        }
    }

    #[inline]
    fn pixel(&self, px: u32) -> u32 {
        argb(
            self.a.get(px, 0xFF),
            self.r.get(px, 0),
            self.g.get(px, 0),
            self.b.get(px, 0),
        )
    }
}

/// Decodes a Windows BMP image.
///
/// Supports 12/40/52/56/64/108/124-byte info headers; 1/2/4/8-bit
/// palettized, 16-bit (5-5-5 or bit-field masks such as 5-6-5), 24-bit and
/// 32-bit pixels (with `BI_BITFIELDS`/`BI_ALPHABITFIELDS` masks including
/// alpha); `BI_RLE8`/`BI_RLE4`; top-down and bottom-up layouts. The reserved
/// fourth byte of 32-bit `BI_RGB` pixels is ignored (decodes opaque). Pixels
/// referencing a palette entry that does not exist decode as opaque black;
/// pixels skipped by RLE escape codes take palette entry 0.
///
/// # Errors
///
/// * [`Error::Format`] if the `BM` magic is missing.
/// * [`Error::Unsupported`] for unknown header sizes, bit depths or
///   compression types (including embedded JPEG/PNG).
/// * [`Error::TooLarge`] if the image exceeds [`crate::MAX_DIMENSION`] or
///   [`crate::MAX_PIXELS`].
/// * [`Error::Corrupt`] for truncated or inconsistent data.
pub fn decode_bmp(data: &[u8]) -> Result<Image, Error> {
    if data.len() < FILE_HEADER + 4 || !data.starts_with(b"BM") {
        return Err(Error::Format);
    }
    let pixel_offset = le32(data, 10) as usize;
    let header_size = le32(data, FILE_HEADER) as usize;
    let info = data
        .get(FILE_HEADER..FILE_HEADER.saturating_add(header_size))
        .ok_or(Error::Corrupt)?;

    let width: i64;
    let height: i64;
    let bpp: u16;
    let compression: u32;
    let mut colors_used = 0usize;
    let palette_entry: usize;
    let mut masks_at = None;

    match header_size {
        12 => {
            width = i64::from(le16(info, 4));
            height = i64::from(le16(info, 6));
            bpp = le16(info, 10);
            compression = BI_RGB;
            palette_entry = 3;
        }
        40 | 52 | 56 | 64 | 108 | 124 => {
            width = i64::from(le32(info, 4) as i32);
            height = i64::from(le32(info, 8) as i32);
            bpp = le16(info, 14);
            compression = le32(info, 16);
            colors_used = le32(info, 32) as usize;
            palette_entry = 4;
            if header_size == 64 && compression > BI_RLE4 {
                // OS/2 reuses these codes for Huffman 1D and RLE24.
                return Err(Error::Unsupported);
            }
            if matches!(compression, BI_BITFIELDS | BI_ALPHABITFIELDS) {
                // V2+ headers embed the masks; a plain info header is
                // followed by them.
                masks_at = Some(FILE_HEADER + 40);
            }
        }
        _ => return Err(Error::Unsupported),
    }

    if width <= 0 || height == 0 {
        return Err(Error::Corrupt);
    }
    let top_down = height < 0;
    let (width, height) = (width as u64, height.unsigned_abs());
    if width > u64::from(u32::MAX) || height > u64::from(u32::MAX) {
        return Err(Error::TooLarge);
    }
    let (width, height) = (width as u32, height as u32);
    check_dimensions(width, height)?;

    // Bytes between the info header and the palette taken up by masks.
    let mut mask_bytes = 0;
    let masks = match (masks_at, bpp) {
        (Some(at), 16 | 32) => {
            let count = if compression == BI_ALPHABITFIELDS || header_size >= 56 {
                4
            } else {
                3
            };
            if header_size == 40 {
                mask_bytes = count * 4;
            }
            let m = data.get(at..at + count * 4).ok_or(Error::Corrupt)?;
            let a = if count == 4 { le32(m, 12) } else { 0 };
            let (r, g, b) = (le32(m, 0), le32(m, 4), le32(m, 8));
            if r | g | b == 0 {
                default_masks(bpp)
            } else {
                Masks::new(r, g, b, a)
            }
        }
        _ => default_masks(bpp),
    };

    match (compression, bpp) {
        (BI_RGB, 1 | 2 | 4 | 8 | 16 | 24 | 32) => {}
        (BI_RLE8, 8) | (BI_RLE4, 4) => {}
        (BI_BITFIELDS | BI_ALPHABITFIELDS, 16 | 24 | 32) => {}
        (BI_RGB | BI_BITFIELDS | BI_ALPHABITFIELDS, _) => return Err(Error::Unsupported),
        (BI_RLE8 | BI_RLE4, _) => return Err(Error::Corrupt),
        _ => return Err(Error::Unsupported),
    }

    // Palette for indexed images.
    let mut lut = Vec::new();
    let mut palette_count = 0;
    if bpp <= 8 {
        let max = 1usize << bpp;
        let count = if colors_used == 0 || colors_used > max {
            max
        } else {
            colors_used
        };
        palette_count = count;
        let start = FILE_HEADER + header_size + mask_bytes;
        // Some writers place the pixels right after a short palette; never
        // read palette entries out of the pixel data or past the file.
        let end = if pixel_offset > start {
            pixel_offset.min(data.len())
        } else {
            data.len()
        };
        let available = end.saturating_sub(start) / palette_entry;
        let table = data.get(start..).unwrap_or(&[]);
        lut.extend(
            table
                .chunks_exact(palette_entry)
                .take(count.min(available))
                .map(|e| argb(0xFF, e[2], e[1], e[0])),
        );
        lut.resize(max, argb(0xFF, 0, 0, 0));
    }

    // A pixel offset pointing at (or before) the palette is a common writer
    // bug; the pixels then follow the palette directly.
    let mut pixel_offset = pixel_offset;
    let palette_start = FILE_HEADER + header_size + mask_bytes;
    if bpp <= 8 && pixel_offset <= palette_start {
        pixel_offset = palette_start + palette_count * palette_entry;
    }
    let pixel_data = data.get(pixel_offset..).ok_or(Error::Corrupt)?;
    let (w, h) = (width as usize, height as usize);
    let mut pixels = vec![0u32; w * h];
    // File row `r` lands in image row `dest_row(r)`.
    let dest_row = |r: usize| if top_down { r } else { h - 1 - r };

    if matches!(compression, BI_RLE8 | BI_RLE4) {
        let indices = decode_rle(pixel_data, w, h, compression == BI_RLE4)?;
        for (r, src) in indices.chunks_exact(w).enumerate() {
            let y = dest_row(r);
            for (dst, &i) in pixels[y * w..(y + 1) * w].iter_mut().zip(src) {
                *dst = lut[usize::from(i)];
            }
        }
        return Ok(Image {
            width,
            height,
            pixels,
        });
    }

    let row_bytes = (w * usize::from(bpp)).div_ceil(8);
    let stride = row_bytes.next_multiple_of(4);
    // The final row's padding is often omitted by sloppy writers.
    if (h - 1) * stride + row_bytes > pixel_data.len() {
        return Err(Error::Corrupt);
    }

    for r in 0..h {
        let src = &pixel_data[r * stride..r * stride + row_bytes];
        let y = dest_row(r);
        let dst = &mut pixels[y * w..(y + 1) * w];
        match bpp {
            8 => {
                for (d, &i) in dst.iter_mut().zip(src) {
                    *d = lut[usize::from(i)];
                }
            }
            1 | 2 | 4 => {
                let depth = usize::from(bpp);
                let mask = (1u8 << depth) - 1;
                for (x, d) in dst.iter_mut().enumerate() {
                    let bit = x * depth;
                    let i = (src[bit / 8] >> (8 - depth - bit % 8)) & mask;
                    *d = lut[usize::from(i)];
                }
            }
            16 => {
                for (d, s) in dst.iter_mut().zip(src.as_chunks::<2>().0) {
                    *d = masks.pixel(u32::from(le16(s, 0)));
                }
            }
            24 => {
                for (d, s) in dst.iter_mut().zip(src.as_chunks::<3>().0) {
                    *d = argb(0xFF, s[2], s[1], s[0]);
                }
            }
            _ => {
                for (d, s) in dst.iter_mut().zip(src.as_chunks::<4>().0) {
                    *d = masks.pixel(le32(s, 0));
                }
            }
        }
    }

    Ok(Image {
        width,
        height,
        pixels,
    })
}

/// Masks implied by `BI_RGB` for direct-colour depths.
fn default_masks(bpp: u16) -> Masks {
    if bpp == 16 {
        Masks::new(0x7C00, 0x03E0, 0x001F, 0)
    } else {
        Masks::new(0x00FF_0000, 0x0000_FF00, 0x0000_00FF, 0)
    }
}

/// Expands RLE8 (`nibbles == false`) or RLE4 data into a `w * h` buffer of
/// palette indices in file row order.
///
/// Runs that overflow a row are clipped; a missing end-of-bitmap marker or
/// truncated data simply leaves the remaining pixels at index 0.
fn decode_rle(src: &[u8], w: usize, h: usize, nibbles: bool) -> Result<Vec<u8>, Error> {
    let mut out = vec![0u8; w * h];
    let (mut x, mut y) = (0usize, 0usize);
    let mut pos = 0;
    let mut put = |x: &mut usize, y: usize, v: u8| {
        if *x < w && y < h {
            out[y * w + *x] = v;
        }
        *x += 1;
    };

    while pos + 1 < src.len() && y < h {
        let (n, v) = (usize::from(src[pos]), src[pos + 1]);
        pos += 2;
        if n > 0 {
            // Encoded run.
            for k in 0..n {
                let value = if !nibbles {
                    v
                } else if k % 2 == 0 {
                    v >> 4
                } else {
                    v & 0x0F
                };
                put(&mut x, y, value);
            }
            continue;
        }
        match v {
            0 => {
                x = 0;
                y += 1;
            }
            1 => break,
            2 => {
                let d = src.get(pos..pos + 2).ok_or(Error::Corrupt)?;
                x += usize::from(d[0]);
                y += usize::from(d[1]);
                pos += 2;
            }
            count => {
                // Absolute run of `count` pixels, padded to a 16-bit boundary.
                let count = usize::from(count);
                let len = if nibbles { count.div_ceil(2) } else { count };
                let run = src.get(pos..pos + len).ok_or(Error::Corrupt)?;
                for k in 0..count {
                    let value = if !nibbles {
                        run[k]
                    } else if k % 2 == 0 {
                        run[k / 2] >> 4
                    } else {
                        run[k / 2] & 0x0F
                    };
                    put(&mut x, y, value);
                }
                pos += len.next_multiple_of(2);
            }
        }
    }
    Ok(out)
}

/// Encodes an image as an uncompressed 24-bit bottom-up BMP with a
/// `BITMAPINFOHEADER`.
///
/// `pixels_xrgb` holds `width * height` row-major pixels in `0x00RRGGBB`
/// form; the top byte is ignored. Missing trailing pixels (if the slice is
/// short) are encoded as black and extra pixels are ignored.
///
/// Returns an empty vector if the dimensions cannot be represented
/// (width or height above `i32::MAX`, or a file larger than 4 GiB).
pub fn encode_bmp(width: u32, height: u32, pixels_xrgb: &[u32]) -> Vec<u8> {
    if width > i32::MAX as u32 || height > i32::MAX as u32 {
        return Vec::new();
    }
    let w = width as usize;
    let h = height as usize;
    let stride = (w * 3).next_multiple_of(4);
    let header = FILE_HEADER + INFO_HEADER;
    let Some(image_size) = stride
        .checked_mul(h)
        .filter(|&s| s <= u32::MAX as usize - header)
    else {
        return Vec::new();
    };
    let file_size = header + image_size;

    let mut out = Vec::with_capacity(file_size);
    // BITMAPFILEHEADER
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&(file_size as u32).to_le_bytes());
    out.extend_from_slice(&[0; 4]); // reserved
    out.extend_from_slice(&(header as u32).to_le_bytes());
    // BITMAPINFOHEADER
    out.extend_from_slice(&(INFO_HEADER as u32).to_le_bytes());
    out.extend_from_slice(&width.to_le_bytes());
    out.extend_from_slice(&height.to_le_bytes()); // positive: bottom-up
    out.extend_from_slice(&1u16.to_le_bytes()); // planes
    out.extend_from_slice(&24u16.to_le_bytes()); // bits per pixel
    out.extend_from_slice(&BI_RGB.to_le_bytes());
    out.extend_from_slice(&(image_size as u32).to_le_bytes());
    out.extend_from_slice(&2835u32.to_le_bytes()); // 72 DPI horizontally
    out.extend_from_slice(&2835u32.to_le_bytes()); // 72 DPI vertically
    out.extend_from_slice(&0u32.to_le_bytes()); // colours used
    out.extend_from_slice(&0u32.to_le_bytes()); // important colours

    let padding = stride - w * 3;
    for y in (0..h).rev() {
        for x in 0..w {
            let p = pixels_xrgb.get(y * w + x).copied().unwrap_or(0);
            out.extend_from_slice(&[p as u8, (p >> 8) as u8, (p >> 16) as u8]);
        }
        out.extend(core::iter::repeat_n(0u8, padding));
    }
    out
}
