//! GIF decoding (GIF87a / GIF89a): the first frame, placed on the logical
//! screen, with its transparent colour, local or global palette and
//! interlacing. Later frames of an animation are ignored.
//!
//! Damaged LZW data keeps what was decoded; the rest of the frame stays
//! transparent.

use alloc::vec;
use alloc::vec::Vec;

use crate::{Error, Image, argb, check_dimensions};

const MAX_CODES: usize = 4096;

/// Logical screen size from a GIF header (None if not a GIF).
pub(crate) fn gif_size(d: &[u8]) -> Option<(u32, u32)> {
    if d.len() < 10 || !(d.starts_with(b"GIF87a") || d.starts_with(b"GIF89a")) {
        return None;
    }
    Some((u32::from(u16::from_le_bytes([d[6], d[7]])), u32::from(u16::from_le_bytes([d[8], d[9]]))))
}

/// Decodes the first frame of a GIF.
///
/// # Errors
///
/// [`Error::Format`] without a GIF signature, [`Error::Corrupt`] for a
/// truncated header or no image, [`Error::TooLarge`] past the size limits.
pub fn decode_gif(d: &[u8]) -> Result<Image, Error> {
    let (sw, sh) = gif_size(d).ok_or(Error::Format)?;
    if d.len() < 13 {
        return Err(Error::Corrupt);
    }
    let flags = d[10];
    let mut pos = 13;
    let mut global: &[u8] = &[];
    if flags & 0x80 != 0 {
        let n = 3 << ((flags & 7) + 1);
        global = d.get(pos..pos + n).ok_or(Error::Corrupt)?;
        pos += n;
    }
    let mut transparent: Option<u8> = None;
    loop {
        match *d.get(pos).ok_or(Error::Corrupt)? {
            0x21 => {
                // Extension: label, then sub-blocks.
                let label = *d.get(pos + 1).ok_or(Error::Corrupt)?;
                pos += 2;
                if label == 0xF9 && d.get(pos) == Some(&4) && pos + 5 <= d.len() {
                    // Graphic control: packed flags, delay, transparent index.
                    if d[pos + 1] & 1 != 0 {
                        transparent = Some(d[pos + 4]);
                    }
                }
                pos = skip_blocks(d, pos).ok_or(Error::Corrupt)?;
            }
            0x2C => return frame(d, pos, sw, sh, global, transparent),
            _ => return Err(Error::Corrupt),
        }
    }
}

/// Position after a run of sub-blocks (ended by a zero-length block).
fn skip_blocks(d: &[u8], mut pos: usize) -> Option<usize> {
    loop {
        let n = usize::from(*d.get(pos)?);
        pos += 1 + n;
        if n == 0 {
            return Some(pos);
        }
        if pos > d.len() {
            return None;
        }
    }
}

fn frame(d: &[u8], pos: usize, sw: u32, sh: u32, global: &[u8], transparent: Option<u8>) -> Result<Image, Error> {
    let h = d.get(pos..pos + 10).ok_or(Error::Corrupt)?;
    let le = |i: usize| usize::from(u16::from_le_bytes([h[i], h[i + 1]]));
    let (fx, fy, fw, fh) = (le(1), le(3), le(5), le(7));
    let flags = h[9];
    let mut pos = pos + 10;
    let mut palette = global;
    if flags & 0x80 != 0 {
        let n = 3 << ((flags & 7) + 1);
        palette = d.get(pos..pos + n).ok_or(Error::Corrupt)?;
        pos += n;
    }
    let interlaced = flags & 0x40 != 0;
    // A zero screen size (seen in the wild) means the frame's own.
    let (w, hh) = if sw == 0 || sh == 0 { (fw as u32, fh as u32) } else { (sw, sh) };
    check_dimensions(w, hh)?;
    check_dimensions(fw.max(1) as u32, fh.max(1) as u32)?;
    let min = *d.get(pos).ok_or(Error::Corrupt)?;
    pos += 1;
    if !(1..=11).contains(&min) {
        return Err(Error::Corrupt);
    }
    // The LZW data: concatenated sub-blocks.
    let mut data = Vec::new();
    while let Some(&n) = d.get(pos) {
        let n = usize::from(n);
        if n == 0 {
            break;
        }
        let end = (pos + 1 + n).min(d.len());
        data.extend_from_slice(&d[pos + 1..end]);
        pos = end;
    }
    let indices = lzw(&data, min, fw * fh);
    let mut px = vec![0u32; w as usize * hh as usize];
    // Row order of an interlaced frame: every 8th from 0, every 8th from 4,
    // every 4th from 2, every 2nd from 1.
    let rows: Vec<usize> =
        if interlaced { (0..fh).step_by(8).chain((4..fh).step_by(8)).chain((2..fh).step_by(4)).chain((1..fh).step_by(2)).collect() } else { (0..fh).collect() };
    for (i, &idx) in indices.iter().enumerate() {
        let (rx, ri) = (i % fw.max(1), i / fw.max(1));
        let Some(&ry) = rows.get(ri) else { break };
        let (x, y) = (fx + rx, fy + ry);
        if x >= w as usize || y >= hh as usize || Some(idx) == transparent {
            continue;
        }
        let p = usize::from(idx) * 3;
        if let Some(c) = palette.get(p..p + 3) {
            px[y * w as usize + x] = argb(255, c[0], c[1], c[2]);
        }
    }
    Ok(Image { width: w, height: hh, pixels: px })
}

/// LZW-decodes at most `limit` colour indices (fewer if the data ends or is damaged).
fn lzw(data: &[u8], min: u8, limit: usize) -> Vec<u8> {
    let clear = 1usize << min;
    let eoi = clear + 1;
    let mut prefix = [0u16; MAX_CODES];
    let mut suffix = [0u8; MAX_CODES];
    // First byte of each code's string.
    let mut first = [0u8; MAX_CODES];
    for i in 0..clear {
        suffix[i] = i as u8;
        first[i] = i as u8;
    }
    let mut out = Vec::with_capacity(limit.min(1 << 24));
    let mut stack = Vec::with_capacity(MAX_CODES);
    let (mut size, mut next) = (u32::from(min) + 1, eoi + 1);
    let mut prev: Option<usize> = None;
    let (mut acc, mut n, mut i) = (0u32, 0u32, 0usize);
    while out.len() < limit {
        while n < size {
            let Some(&b) = data.get(i) else { return out };
            acc |= u32::from(b) << n;
            n += 8;
            i += 1;
        }
        let code = (acc & ((1 << size) - 1)) as usize;
        acc >>= size;
        n -= size;
        if code == clear {
            size = u32::from(min) + 1;
            next = eoi + 1;
            prev = None;
            continue;
        }
        if code == eoi {
            break;
        }
        let Some(p) = prev else {
            if code >= clear {
                // The first code after a clear must be a single colour.
                break;
            }
            out.push(code as u8);
            prev = Some(code);
            continue;
        };
        // A code not yet in the table is only valid as the next one (KwKwK).
        let (cur, extra) = if code < next {
            (code, None)
        } else if code == next && next < MAX_CODES {
            (p, Some(first[p]))
        } else {
            break;
        };
        stack.clear();
        if let Some(e) = extra {
            stack.push(e);
        }
        let mut c = cur;
        while c >= clear {
            stack.push(suffix[c]);
            c = usize::from(prefix[c]);
        }
        stack.push(c as u8);
        let f = c as u8;
        for &b in stack.iter().rev() {
            if out.len() >= limit {
                break;
            }
            out.push(b);
        }
        if next < MAX_CODES {
            prefix[next] = p as u16;
            suffix[next] = f;
            first[next] = first[p];
            next += 1;
            // Wider codes once the table needs them (12 bits at most).
            if next == 1 << size && size < 12 {
                size += 1;
            }
        }
        prev = Some(code);
    }
    out
}
