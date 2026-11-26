//! PNG decoder (all standard formats) and 8-bit RGB encoder.
//!
//! The decoder follows the PNG specification (ISO/IEC 15948) closely but is
//! lenient where real-world files commonly deviate: chunk CRCs are not
//! verified, a missing `IEND` is tolerated and trailing data after the zlib
//! stream is ignored. Structural problems (truncated chunks, missing `IHDR`,
//! `IDAT` or `PLTE`, invalid header fields, bad filter types, short image
//! data) are rejected.

use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;

use miniz_oxide::inflate::TINFLStatus;
use miniz_oxide::inflate::core::{DecompressorOxide, decompress, inflate_flags};

use crate::crc::Crc32;
use crate::{Error, Image, argb, check_dimensions};

/// The eight-byte PNG file signature.
pub(crate) const SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

/// Adam7 passes as `(x0, y0, dx, dy)`.
const ADAM7: [(u32, u32, u32, u32); 7] = [
    (0, 0, 8, 8),
    (4, 0, 8, 8),
    (0, 4, 4, 8),
    (2, 0, 4, 4),
    (0, 2, 2, 4),
    (1, 0, 2, 2),
    (0, 1, 1, 2),
];

/// zlib compression level used by [`encode_png`].
const COMPRESSION_LEVEL: u8 = 6;

/// PNG colour types.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ColorType {
    Gray,
    Rgb,
    Palette,
    GrayAlpha,
    Rgba,
}

impl ColorType {
    fn from_byte(b: u8) -> Option<Self> {
        Some(match b {
            0 => ColorType::Gray,
            2 => ColorType::Rgb,
            3 => ColorType::Palette,
            4 => ColorType::GrayAlpha,
            6 => ColorType::Rgba,
            _ => return None,
        })
    }

    /// Number of samples per pixel.
    fn channels(self) -> usize {
        match self {
            ColorType::Gray | ColorType::Palette => 1,
            ColorType::GrayAlpha => 2,
            ColorType::Rgb => 3,
            ColorType::Rgba => 4,
        }
    }

    /// Whether `depth` is a legal bit depth for this colour type.
    fn allows_depth(self, depth: u8) -> bool {
        match self {
            ColorType::Gray => matches!(depth, 1 | 2 | 4 | 8 | 16),
            ColorType::Palette => matches!(depth, 1 | 2 | 4 | 8),
            ColorType::Rgb | ColorType::GrayAlpha | ColorType::Rgba => matches!(depth, 8 | 16),
        }
    }
}

/// Parsed `IHDR` contents.
#[derive(Clone, Copy)]
struct Header {
    width: u32,
    height: u32,
    depth: u8,
    color: ColorType,
    interlaced: bool,
}

impl Header {
    fn parse(body: &[u8]) -> Result<Self, Error> {
        if body.len() != 13 {
            return Err(Error::Corrupt);
        }
        let width = be32(body, 0);
        let height = be32(body, 4);
        let depth = body[8];
        let color = ColorType::from_byte(body[9]).ok_or(Error::Corrupt)?;
        if !color.allows_depth(depth) {
            return Err(Error::Corrupt);
        }
        // Compression and filter method 0 are the only ones ever defined.
        if body[10] != 0 || body[11] != 0 {
            return Err(Error::Unsupported);
        }
        let interlaced = match body[12] {
            0 => false,
            1 => true,
            _ => return Err(Error::Unsupported),
        };
        if width > 0x7FFF_FFFF || height > 0x7FFF_FFFF {
            return Err(Error::Corrupt);
        }
        check_dimensions(width, height)?;
        Ok(Header {
            width,
            height,
            depth,
            color,
            interlaced,
        })
    }

    /// Bits per pixel.
    fn bits_per_pixel(&self) -> usize {
        self.color.channels() * usize::from(self.depth)
    }

    /// Bytes in one unfiltered scanline of `width` pixels.
    fn row_bytes(&self, width: u32) -> usize {
        (width as usize * self.bits_per_pixel()).div_ceil(8)
    }

    /// Byte distance to the "previous pixel" used by the filters.
    fn filter_stride(&self) -> usize {
        (self.bits_per_pixel() / 8).max(1)
    }

    /// The sub-images making up the encoded data as `(x0, y0, dx, dy, w, h)`.
    /// Empty Adam7 passes are omitted.
    fn passes(&self) -> impl Iterator<Item = (u32, u32, u32, u32, u32, u32)> + '_ {
        let list: &[(u32, u32, u32, u32)] = if self.interlaced {
            &ADAM7
        } else {
            &[(0, 0, 1, 1)]
        };
        list.iter().filter_map(move |&(x0, y0, dx, dy)| {
            let w = self.width.saturating_sub(x0).div_ceil(dx);
            let h = self.height.saturating_sub(y0).div_ceil(dy);
            (w > 0 && h > 0).then_some((x0, y0, dx, dy, w, h))
        })
    }

    /// Total size of the decompressed (still filtered) image data.
    fn data_size(&self) -> usize {
        self.passes()
            .map(|(_, _, _, _, w, h)| (1 + self.row_bytes(w)) * h as usize)
            .sum()
    }
}

/// Single-colour transparency from a `tRNS` chunk for non-palette images,
/// expressed in raw sample values.
#[derive(Clone, Copy)]
enum ColorKey {
    None,
    Gray(u16),
    Rgb(u16, u16, u16),
}

/// Reads a big-endian `u32` at `at`.
#[inline]
fn be32(d: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([d[at], d[at + 1], d[at + 2], d[at + 3]])
}

/// Reads a big-endian `u16` at `at`.
#[inline]
fn be16(d: &[u8], at: usize) -> u16 {
    u16::from_be_bytes([d[at], d[at + 1]])
}

/// Decodes a PNG image.
///
/// Supports bit depths 1, 2, 4, 8 and 16; colour types greyscale, RGB,
/// palette (with `tRNS` alpha), greyscale+alpha and RGBA; all five filter
/// types; Adam7 interlacing; and image data split across any number of
/// `IDAT` chunks. Ancillary chunks are ignored, except `tRNS`. 16-bit samples
/// are reduced to 8 bits by keeping the high byte.
///
/// # Errors
///
/// * [`Error::Format`] if the signature or the leading `IHDR` chunk is missing.
/// * [`Error::Unsupported`] for unknown critical chunks or non-standard
///   compression/filter/interlace methods.
/// * [`Error::TooLarge`] if the image exceeds [`crate::MAX_DIMENSION`] or
///   [`crate::MAX_PIXELS`].
/// * [`Error::Corrupt`] for any other structural problem.
pub fn decode_png(data: &[u8]) -> Result<Image, Error> {
    let (width, height, pixels, _) = decode_inner(data, false)?;
    Ok(Image { width, height, pixels })
}

/// Decodes a PNG into 64-bit pixels `0xAAAA_RRRR_GGGG_BBBB`, keeping all 16
/// bits of 16-bit images (8-bit images are expanded). Returns (w, h, pixels).
///
/// # Errors
///
/// As [`decode_png`].
pub fn decode_png64(data: &[u8]) -> Result<(u32, u32, Vec<u64>), Error> {
    let (w, h, _, px) = decode_inner(data, true)?;
    Ok((w, h, px))
}

#[allow(clippy::type_complexity)]
fn decode_inner(data: &[u8], want64: bool) -> Result<(u32, u32, Vec<u32>, Vec<u64>), Error> {
    if !data.starts_with(&SIGNATURE) {
        return Err(Error::Format);
    }

    let mut header: Option<Header> = None;
    let mut palette: Option<&[u8]> = None;
    let mut trns: Option<&[u8]> = None;
    let mut idat: Vec<&[u8]> = Vec::new();
    let mut pos = SIGNATURE.len();

    loop {
        let rest = data.len() - pos;
        if rest == 0 {
            // Missing IEND: tolerated once the essential chunks were seen.
            break;
        }
        if rest < 12 {
            return Err(Error::Corrupt);
        }
        let len = be32(data, pos);
        if len > 0x7FFF_FFFF {
            return Err(Error::Corrupt);
        }
        let ty: [u8; 4] = [data[pos + 4], data[pos + 5], data[pos + 6], data[pos + 7]];
        if !ty.iter().all(u8::is_ascii_alphabetic) {
            return Err(Error::Corrupt);
        }
        let body_start = pos + 8;
        let body_end = body_start.checked_add(len as usize).ok_or(Error::Corrupt)?;
        if body_end.checked_add(4).is_none_or(|end| end > data.len()) {
            return Err(Error::Corrupt);
        }
        let body = &data[body_start..body_end];
        pos = body_end + 4;

        if header.is_none() {
            if &ty != b"IHDR" {
                return Err(Error::Format);
            }
            header = Some(Header::parse(body)?);
            continue;
        }

        match &ty {
            b"IHDR" => return Err(Error::Corrupt),
            b"PLTE" => {
                if body.is_empty() || !body.len().is_multiple_of(3) || body.len() > 256 * 3 {
                    return Err(Error::Corrupt);
                }
                palette = Some(body);
            }
            b"tRNS" => trns = Some(body),
            b"IDAT" => {
                if !body.is_empty() {
                    idat.push(body);
                }
            }
            b"IEND" => break,
            // Bit 5 of the first byte clear marks a critical chunk, which we
            // must not silently skip.
            _ if ty[0] & 0x20 == 0 => return Err(Error::Unsupported),
            _ => {}
        }
    }

    let header = header.ok_or(Error::Corrupt)?;
    if idat.is_empty() {
        return Err(Error::Corrupt);
    }

    // Build the palette (only meaningful for colour type 3).
    let mut lut = [argb(0xFF, 0, 0, 0); 256];
    if header.color == ColorType::Palette {
        let plte = palette.ok_or(Error::Corrupt)?;
        let alpha = trns.unwrap_or(&[]);
        for (i, rgb) in plte.as_chunks::<3>().0.iter().enumerate() {
            let a = alpha.get(i).copied().unwrap_or(0xFF);
            lut[i] = argb(a, rgb[0], rgb[1], rgb[2]);
        }
    }

    let key = match (header.color, trns) {
        (ColorType::Gray, Some(t)) if t.len() >= 2 => ColorKey::Gray(be16(t, 0)),
        (ColorType::Rgb, Some(t)) if t.len() >= 6 => {
            ColorKey::Rgb(be16(t, 0), be16(t, 2), be16(t, 4))
        }
        _ => ColorKey::None,
    };

    let raw = inflate(&idat, header.data_size())?;

    let (w, h) = (header.width as usize, header.height as usize);
    let mut pixels = if want64 { Vec::new() } else { vec![0u32; w * h] };
    let mut pixels64 = if want64 { vec![0u64; w * h] } else { Vec::new() };
    let mut line64 = Vec::new();
    let stride = header.filter_stride();
    let mut offset = 0;

    for (x0, y0, dx, dy, pw, ph) in header.passes() {
        let rb = header.row_bytes(pw);
        let mut prev = vec![0u8; rb];
        let mut cur = vec![0u8; rb];
        let mut line = vec![0u32; pw as usize];
        for row in 0..ph {
            let filter = raw[offset];
            cur.copy_from_slice(&raw[offset + 1..offset + 1 + rb]);
            offset += 1 + rb;
            unfilter(filter, &mut cur, &prev, stride)?;
            convert_row(&header, &cur, &lut, key, &mut line);
            let y = (y0 + row * dy) as usize;
            if want64 {
                line64.clear();
                let deep = header.depth == 16 && matches!(header.color, ColorType::Rgb | ColorType::Rgba);
                for (i, &p8) in line.iter().enumerate() {
                    let v = if deep {
                        let ch = if header.color == ColorType::Rgba { 8 } else { 6 };
                        let s = &cur[i * ch..i * ch + ch];
                        let a = if ch == 8 { be16(s, 6) as u64 } else { ((p8 >> 24) as u64) * 257 };
                        a << 48 | (be16(s, 0) as u64) << 32 | (be16(s, 2) as u64) << 16 | be16(s, 4) as u64
                    } else {
                        let e = |v: u32| (v & 0xff) as u64 * 257;
                        e(p8 >> 24) << 48 | e(p8 >> 16) << 32 | e(p8 >> 8) << 16 | e(p8)
                    };
                    line64.push(v);
                }
                let dst = &mut pixels64[y * w..(y + 1) * w];
                for (i, &px) in line64.iter().enumerate() {
                    dst[x0 as usize + i * dx as usize] = px;
                }
            } else {
                let dst = &mut pixels[y * w..(y + 1) * w];
                if dx == 1 {
                    dst.copy_from_slice(&line);
                } else {
                    for (i, &px) in line.iter().enumerate() {
                        dst[x0 as usize + i * dx as usize] = px;
                    }
                }
            }
            core::mem::swap(&mut prev, &mut cur);
        }
    }

    Ok((header.width, header.height, pixels, pixels64))
}

/// Inflates the zlib stream spread across `chunks` into exactly `expected`
/// bytes.
///
/// The Adler-32 trailer is checked by the decompressor, but a stream whose
/// image data is complete is accepted even if the trailer is wrong or missing
/// or extra data follows.
fn inflate(chunks: &[&[u8]], expected: usize) -> Result<Vec<u8>, Error> {
    let mut out = vec![0u8; expected];
    let mut state = Box::<DecompressorOxide>::default();
    let mut out_pos = 0;

    for (index, &chunk) in chunks.iter().enumerate() {
        let mut flags = inflate_flags::TINFL_FLAG_PARSE_ZLIB_HEADER
            | inflate_flags::TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF;
        if index + 1 < chunks.len() {
            flags |= inflate_flags::TINFL_FLAG_HAS_MORE_INPUT;
        }
        let mut input = chunk;
        loop {
            let (status, read, written) = decompress(&mut state, input, &mut out, out_pos, flags);
            input = &input[read..];
            out_pos += written;
            match status {
                TINFLStatus::Done => {
                    return if out_pos == expected {
                        Ok(out)
                    } else {
                        Err(Error::Corrupt)
                    };
                }
                // Output buffer full but the stream continues: ignore extra.
                TINFLStatus::HasMoreOutput if out_pos == expected => return Ok(out),
                TINFLStatus::NeedsMoreInput if input.is_empty() => break,
                TINFLStatus::NeedsMoreInput if read > 0 || written > 0 => continue,
                _ if out_pos == expected => return Ok(out),
                _ => return Err(Error::Corrupt),
            }
        }
    }

    // Ran out of input before the end of the stream.
    if out_pos == expected {
        Ok(out)
    } else {
        Err(Error::Corrupt)
    }
}

/// Reverses the PNG scanline filter `filter` on `cur` in place, given the
/// already-unfiltered previous scanline `prev` (all zeros for the first row).
fn unfilter(filter: u8, cur: &mut [u8], prev: &[u8], stride: usize) -> Result<(), Error> {
    let n = cur.len();
    match filter {
        0 => {}
        1 => {
            for i in stride..n {
                cur[i] = cur[i].wrapping_add(cur[i - stride]);
            }
        }
        2 => {
            for (c, &p) in cur.iter_mut().zip(prev) {
                *c = c.wrapping_add(p);
            }
        }
        3 => {
            for i in 0..n {
                let left = if i >= stride {
                    u16::from(cur[i - stride])
                } else {
                    0
                };
                let avg = ((left + u16::from(prev[i])) / 2) as u8;
                cur[i] = cur[i].wrapping_add(avg);
            }
        }
        4 => {
            for i in 0..n {
                let (a, c) = if i >= stride {
                    (cur[i - stride], prev[i - stride])
                } else {
                    (0, 0)
                };
                cur[i] = cur[i].wrapping_add(paeth(a, prev[i], c));
            }
        }
        _ => return Err(Error::Corrupt),
    }
    Ok(())
}

/// The Paeth predictor (left `a`, above `b`, upper-left `c`).
#[inline]
fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let p = i16::from(a) + i16::from(b) - i16::from(c);
    let pa = (p - i16::from(a)).abs();
    let pb = (p - i16::from(b)).abs();
    let pc = (p - i16::from(c)).abs();
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

/// Extracts the `i`-th packed sample of `depth` (< 8) bits from `row`.
#[inline]
fn packed_sample(row: &[u8], i: usize, depth: usize) -> u8 {
    let bit = i * depth;
    let shift = 8 - depth - bit % 8;
    (row[bit / 8] >> shift) & ((1u8 << depth) - 1)
}

/// Converts one unfiltered scanline to `0xAARRGGBB` pixels.
fn convert_row(h: &Header, row: &[u8], lut: &[u32; 256], key: ColorKey, out: &mut [u32]) {
    let depth = usize::from(h.depth);
    match (h.color, h.depth) {
        (ColorType::Palette, 8) => {
            for (o, &idx) in out.iter_mut().zip(row) {
                *o = lut[usize::from(idx)];
            }
        }
        (ColorType::Palette, _) => {
            for (i, o) in out.iter_mut().enumerate() {
                *o = lut[usize::from(packed_sample(row, i, depth))];
            }
        }
        (ColorType::Gray, 16) => {
            for (o, s) in out.iter_mut().zip(row.as_chunks::<2>().0) {
                let v = be16(s, 0);
                *o = gray(s[0], matches!(key, ColorKey::Gray(k) if k == v));
            }
        }
        (ColorType::Gray, 8) => {
            for (o, &v) in out.iter_mut().zip(row) {
                *o = gray(v, matches!(key, ColorKey::Gray(k) if k == u16::from(v)));
            }
        }
        (ColorType::Gray, _) => {
            let scale = 255 / ((1u8 << depth) - 1);
            for (i, o) in out.iter_mut().enumerate() {
                let v = packed_sample(row, i, depth);
                *o = gray(
                    v * scale,
                    matches!(key, ColorKey::Gray(k) if k == u16::from(v)),
                );
            }
        }
        (ColorType::GrayAlpha, 16) => {
            for (o, s) in out.iter_mut().zip(row.as_chunks::<4>().0) {
                *o = argb(s[2], s[0], s[0], s[0]);
            }
        }
        (ColorType::GrayAlpha, _) => {
            for (o, s) in out.iter_mut().zip(row.as_chunks::<2>().0) {
                *o = argb(s[1], s[0], s[0], s[0]);
            }
        }
        (ColorType::Rgb, 16) => {
            for (o, s) in out.iter_mut().zip(row.as_chunks::<6>().0) {
                let opaque = match key {
                    ColorKey::Rgb(r, g, b) => (be16(s, 0), be16(s, 2), be16(s, 4)) != (r, g, b),
                    _ => true,
                };
                *o = argb(if opaque { 0xFF } else { 0 }, s[0], s[2], s[4]);
            }
        }
        (ColorType::Rgb, _) => {
            for (o, s) in out.iter_mut().zip(row.as_chunks::<3>().0) {
                let opaque = match key {
                    ColorKey::Rgb(r, g, b) => {
                        (u16::from(s[0]), u16::from(s[1]), u16::from(s[2])) != (r, g, b)
                    }
                    _ => true,
                };
                *o = argb(if opaque { 0xFF } else { 0 }, s[0], s[1], s[2]);
            }
        }
        (ColorType::Rgba, 16) => {
            for (o, s) in out.iter_mut().zip(row.as_chunks::<8>().0) {
                *o = argb(s[6], s[0], s[2], s[4]);
            }
        }
        (ColorType::Rgba, _) => {
            for (o, s) in out.iter_mut().zip(row.as_chunks::<4>().0) {
                *o = argb(s[3], s[0], s[1], s[2]);
            }
        }
    }
}

/// A grey pixel, fully transparent if `keyed`.
#[inline]
fn gray(v: u8, keyed: bool) -> u32 {
    argb(if keyed { 0 } else { 0xFF }, v, v, v)
}

/// Encodes an image as an 8-bit RGB PNG.
///
/// `pixels_xrgb` holds `width * height` row-major pixels in `0x00RRGGBB`
/// form; the top byte is ignored. Missing trailing pixels (if the slice is
/// short) are encoded as black and extra pixels are ignored.
///
/// Each scanline is filtered with whichever of the five PNG filters gives
/// the smallest sum of absolute residuals, and the result is zlib-compressed
/// at level 6. The output has valid chunk CRCs and a valid Adler-32 trailer.
///
/// Returns an empty vector if `width` or `height` is zero or exceeds the PNG
/// limit of 2^31 - 1, since such images cannot be represented.
pub fn encode_png(width: u32, height: u32, pixels_xrgb: &[u32]) -> Vec<u8> {
    if width == 0 || height == 0 || width > 0x7FFF_FFFF || height > 0x7FFF_FFFF {
        return Vec::new();
    }
    let w = width as usize;
    let Some(row_bytes) = w.checked_mul(3) else {
        return Vec::new();
    };
    let Some(raw_len) = (row_bytes + 1).checked_mul(height as usize) else {
        return Vec::new();
    };

    let mut raw = Vec::with_capacity(raw_len);
    let mut prev = vec![0u8; row_bytes];
    let mut cur = vec![0u8; row_bytes];
    let mut trial = vec![0u8; row_bytes];
    let mut best = vec![0u8; row_bytes];

    for y in 0..height as usize {
        for (x, px) in cur.as_chunks_mut::<3>().0.iter_mut().enumerate() {
            let p = pixels_xrgb.get(y * w + x).copied().unwrap_or(0);
            px.copy_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, p as u8]);
        }

        let mut best_filter = 0;
        let mut best_cost = u64::MAX;
        for filter in 0..5u8 {
            apply_filter(filter, &cur, &prev, 3, &mut trial);
            // Treat residuals as signed: small magnitudes compress well.
            let cost: u64 = trial
                .iter()
                .map(|&b| u64::from((b as i8).unsigned_abs()))
                .sum();
            if cost < best_cost {
                best_cost = cost;
                best_filter = filter;
                core::mem::swap(&mut best, &mut trial);
            }
        }
        raw.push(best_filter);
        raw.extend_from_slice(&best);
        core::mem::swap(&mut prev, &mut cur);
    }

    let compressed = miniz_oxide::deflate::compress_to_vec_zlib(&raw, COMPRESSION_LEVEL);

    let mut out = Vec::with_capacity(compressed.len() + 64);
    out.extend_from_slice(&SIGNATURE);
    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = 8; // bit depth
    ihdr[9] = 2; // colour type: RGB
    // Compression, filter and interlace methods are all 0.
    write_chunk(&mut out, b"IHDR", &ihdr);
    // Keep IDAT chunks to a conventional size so streaming readers are happy.
    for part in compressed.chunks(1 << 20) {
        write_chunk(&mut out, b"IDAT", part);
    }
    write_chunk(&mut out, b"IEND", &[]);
    out
}

/// Encodes 64-bit pixels (`0xAAAA_RRRR_GGGG_BBBB`, alpha ignored) as a
/// 16-bit-per-channel RGB PNG, preserving the full colour depth.
pub fn encode_png16(width: u32, height: u32, pixels: &[u64]) -> Vec<u8> {
    if width == 0 || height == 0 || width > 0x7FFF_FFFF || height > 0x7FFF_FFFF {
        return Vec::new();
    }
    let w = width as usize;
    let row_bytes = w * 6;
    let mut raw = Vec::with_capacity((row_bytes + 1) * height as usize);
    let mut prev = vec![0u8; row_bytes];
    let mut cur = vec![0u8; row_bytes];
    let mut trial = vec![0u8; row_bytes];
    let mut best = vec![0u8; row_bytes];
    for y in 0..height as usize {
        for x in 0..w {
            let p = pixels.get(y * w + x).copied().unwrap_or(0);
            let o = x * 6;
            cur[o..o + 2].copy_from_slice(&(((p >> 32) & 0xffff) as u16).to_be_bytes());
            cur[o + 2..o + 4].copy_from_slice(&(((p >> 16) & 0xffff) as u16).to_be_bytes());
            cur[o + 4..o + 6].copy_from_slice(&((p & 0xffff) as u16).to_be_bytes());
        }
        let mut best_filter = 0;
        let mut best_cost = u64::MAX;
        for filter in 0..5u8 {
            apply_filter(filter, &cur, &prev, 6, &mut trial);
            let cost: u64 = trial.iter().map(|&b| u64::from((b as i8).unsigned_abs())).sum();
            if cost < best_cost {
                best_cost = cost;
                best_filter = filter;
                core::mem::swap(&mut best, &mut trial);
            }
        }
        raw.push(best_filter);
        raw.extend_from_slice(&best);
        core::mem::swap(&mut prev, &mut cur);
    }
    let compressed = miniz_oxide::deflate::compress_to_vec_zlib(&raw, COMPRESSION_LEVEL);
    let mut out = Vec::with_capacity(compressed.len() + 64);
    out.extend_from_slice(&SIGNATURE);
    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = 16;
    ihdr[9] = 2;
    write_chunk(&mut out, b"IHDR", &ihdr);
    for part in compressed.chunks(1 << 20) {
        write_chunk(&mut out, b"IDAT", part);
    }
    write_chunk(&mut out, b"IEND", &[]);
    out
}

/// Applies PNG filter `filter` to `cur` (with previous row `prev`) into `out`.
fn apply_filter(filter: u8, cur: &[u8], prev: &[u8], stride: usize, out: &mut [u8]) {
    for i in 0..cur.len() {
        let a = if i >= stride { cur[i - stride] } else { 0 };
        let b = prev[i];
        let c = if i >= stride { prev[i - stride] } else { 0 };
        let pred = match filter {
            0 => 0,
            1 => a,
            2 => b,
            3 => ((u16::from(a) + u16::from(b)) / 2) as u8,
            _ => paeth(a, b, c),
        };
        out[i] = cur[i].wrapping_sub(pred);
    }
}

/// Appends a chunk with its length, type, data and CRC to `out`.
fn write_chunk(out: &mut Vec<u8>, ty: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(ty);
    out.extend_from_slice(data);
    let mut crc = Crc32::new();
    crc.update(ty);
    crc.update(data);
    out.extend_from_slice(&crc.finish().to_be_bytes());
}
