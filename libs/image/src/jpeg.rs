//! JPEG decoding (ITU-T T.81 / JFIF): baseline and extended sequential
//! Huffman (8-bit), progressive Huffman, any sampling factors that divide the
//! largest one, restart intervals, greyscale, YCbCr, RGB, CMYK and YCCK
//! (Adobe), and the EXIF orientation tag.
//!
//! Not supported (reported as [`Error::Unsupported`]): arithmetic coding,
//! lossless and hierarchical modes, 12-bit samples, a height given only by a
//! DNL marker.
//!
//! Damaged entropy-coded data does not fail the decode: what was decoded so
//! far is kept and the rest of the image stays grey, as browsers show it.
//! The work is bounded by the image size: scans beyond [`MAX_SCAN_WORK`]
//! whole-image passes are ignored.

use alloc::vec;
use alloc::vec::Vec;

use crate::{Error, Image, argb, check_dimensions};

/// Most passes over the image's blocks that all scans together may make
/// (a progressive file has about ten; a hostile one could have thousands).
pub const MAX_SCAN_WORK: usize = 64;

/// Zigzag order: the natural (row-major) index of the k-th coefficient.
const ZIGZAG: [usize; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20, 13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29,
    22, 15, 23, 30, 37, 44, 51, 58, 59, 52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

/// Image size from a JPEG header, without decoding (None if not a JPEG or no
/// frame header is found). EXIF rotation is not applied.
pub(crate) fn jpeg_size(data: &[u8]) -> Option<(u32, u32)> {
    if !data.starts_with(&[0xFF, 0xD8]) {
        return None;
    }
    let mut pos = 2;
    while let Some((m, seg, next)) = next_segment(data, pos) {
        if is_sof(m) {
            if seg.len() < 6 {
                return None;
            }
            return Some((u32::from(be16(seg, 3)), u32::from(be16(seg, 1))));
        }
        if m == 0xDA || m == 0xD9 {
            return None;
        }
        pos = next;
    }
    None
}

fn be16(d: &[u8], i: usize) -> u16 {
    u16::from(d[i]) << 8 | u16::from(d[i + 1])
}

fn is_sof(m: u8) -> bool {
    matches!(m, 0xC0..=0xCF) && !matches!(m, 0xC4 | 0xC8 | 0xCC)
}

/// The marker at or after `pos` (skipping fill bytes) and its segment
/// (without the length field), and where the next one starts. Markers
/// without a segment (SOI, EOI, RSTn, TEM) get an empty one.
fn next_segment(d: &[u8], mut pos: usize) -> Option<(u8, &[u8], usize)> {
    // Tolerate garbage before a marker (some encoders leave a few bytes).
    while pos < d.len() && d[pos] != 0xFF {
        pos += 1;
    }
    while pos < d.len() && d[pos] == 0xFF {
        pos += 1;
    }
    let m = *d.get(pos)?;
    pos += 1;
    if m == 0xD8 || m == 0xD9 || m == 0x01 || (0xD0..=0xD7).contains(&m) {
        return Some((m, &[], pos));
    }
    if pos + 2 > d.len() {
        return None;
    }
    let len = usize::from(be16(d, pos));
    if len < 2 || pos + len > d.len() {
        return None;
    }
    Some((m, &d[pos + 2..pos + len], pos + len))
}

// ---- Huffman tables -------------------------------------------------------------------

const FAST_BITS: u32 = 9;

#[derive(Clone)]
struct Huff {
    /// For every 9-bit prefix: code length << 8 | symbol, or 0 if longer.
    fast: Vec<u16>,
    /// Largest code of each length (-1 if none), 1-based by length.
    maxcode: [i32; 18],
    /// Index into `values` of the first code of each length, minus that code.
    delta: [i32; 17],
    values: Vec<u8>,
}

impl Huff {
    fn new(counts: &[u8; 16], values: &[u8]) -> Result<Huff, Error> {
        let total: usize = counts.iter().map(|&c| usize::from(c)).sum();
        if total > 256 || total != values.len() {
            return Err(Error::Corrupt);
        }
        let mut h = Huff { fast: vec![0; 1 << FAST_BITS], maxcode: [-1; 18], delta: [0; 17], values: values.to_vec() };
        let mut code: u32 = 0;
        let mut k = 0usize;
        for len in 1..=16u32 {
            let n = u32::from(counts[len as usize - 1]);
            h.delta[len as usize] = k as i32 - code as i32;
            if n > 0 {
                // Codes of this length must fit in `len` bits.
                if code + n > 1 << len {
                    return Err(Error::Corrupt);
                }
                for _ in 0..n {
                    if len <= FAST_BITS {
                        let shift = FAST_BITS - len;
                        for fill in 0..(1u32 << shift) {
                            h.fast[((code << shift) | fill) as usize] = (len as u16) << 8 | u16::from(values[k]);
                        }
                    }
                    code += 1;
                    k += 1;
                }
                h.maxcode[len as usize] = code as i32 - 1;
            }
            code <<= 1;
        }
        h.maxcode[17] = i32::MAX;
        Ok(h)
    }
}

// ---- entropy-coded data ---------------------------------------------------------------

struct Bits<'a> {
    d: &'a [u8],
    pos: usize,
    acc: u64,
    n: u32,
    /// A marker was reached (the reader stops there and feeds zeros).
    marker: Option<u8>,
}

impl<'a> Bits<'a> {
    fn new(d: &'a [u8], pos: usize) -> Bits<'a> {
        Bits { d, pos, acc: 0, n: 0, marker: None }
    }

    fn fill(&mut self) {
        while self.n <= 56 {
            let mut b = 0u8;
            if self.marker.is_none() && self.pos < self.d.len() {
                b = self.d[self.pos];
                if b == 0xFF {
                    // FF 00 is a data byte; FF FF.. is fill before a marker.
                    let mut q = self.pos + 1;
                    while q < self.d.len() && self.d[q] == 0xFF {
                        q += 1;
                    }
                    match self.d.get(q) {
                        Some(0) => self.pos = q + 1,
                        Some(&m) => {
                            self.marker = Some(m);
                            self.pos = q - 1;
                            b = 0;
                        }
                        None => {
                            self.pos = self.d.len();
                            b = 0;
                        }
                    }
                } else {
                    self.pos += 1;
                }
            }
            self.acc |= u64::from(b) << (56 - self.n);
            self.n += 8;
        }
    }

    fn peek(&mut self, k: u32) -> u32 {
        if self.n < k {
            self.fill();
        }
        (self.acc >> (64 - k)) as u32
    }

    fn skip(&mut self, k: u32) {
        self.acc <<= k;
        self.n -= k;
    }

    fn get(&mut self, k: u32) -> u32 {
        if k == 0 {
            return 0;
        }
        let v = self.peek(k);
        self.skip(k);
        v
    }

    fn bit(&mut self) -> bool {
        self.get(1) != 0
    }

    /// Next Huffman symbol, or None for a code no table has (damaged data).
    fn decode(&mut self, h: &Huff) -> Option<u8> {
        let p = self.peek(16);
        let f = h.fast[(p >> (16 - FAST_BITS)) as usize];
        if f != 0 {
            self.skip(u32::from(f >> 8));
            return Some(f as u8);
        }
        for len in FAST_BITS + 1..=16 {
            let code = (p >> (16 - len)) as i32;
            if code <= h.maxcode[len as usize] {
                self.skip(len);
                return h.values.get((code + h.delta[len as usize]) as usize).copied();
            }
        }
        None
    }

    /// `s` bits as a signed value (T.81 F.2.2.1 EXTEND).
    fn extend(&mut self, s: u32) -> i32 {
        if s == 0 {
            return 0;
        }
        if s > 16 {
            return 0;
        }
        let v = self.get(s) as i32;
        if v < 1 << (s - 1) { v - (1 << s) + 1 } else { v }
    }

    /// At a restart: drop the partial byte and step over the RSTn marker
    /// (or resynchronize at the next marker of any kind).
    fn restart(&mut self) {
        self.acc = 0;
        self.n = 0;
        match self.marker {
            Some(m) if (0xD0..=0xD7).contains(&m) => {
                self.pos += 2;
                self.marker = None;
            }
            Some(_) => {}
            None => {
                // Find the marker (skipping any data the decoder did not use).
                while self.pos + 1 < self.d.len() && !(self.d[self.pos] == 0xFF && self.d[self.pos + 1] != 0 && self.d[self.pos + 1] != 0xFF) {
                    self.pos += 1;
                }
                if self.pos + 1 < self.d.len() && (0xD0..=0xD7).contains(&self.d[self.pos + 1]) {
                    self.pos += 2;
                }
            }
        }
    }

    /// Where the next marker segment starts after this scan.
    fn end(&self) -> usize {
        let mut p = self.pos.min(self.d.len());
        while p + 1 < self.d.len() && !(self.d[p] == 0xFF && self.d[p + 1] != 0 && !(0xD0..=0xD7).contains(&self.d[p + 1]) && self.d[p + 1] != 0xFF) {
            p += 1;
        }
        p
    }
}

// ---- inverse DCT ----------------------------------------------------------------------

/// cos(k·π/16) for k = 0..8.
const COS16: [f64; 9] = [
    1.0,
    0.980_785_280_403_230_4,
    0.923_879_532_511_286_7,
    0.831_469_612_302_545_2,
    core::f64::consts::FRAC_1_SQRT_2,
    0.555_570_233_019_602_2,
    0.382_683_432_365_089_8,
    0.195_090_322_016_128_3,
    0.0,
];

/// IDCT basis in 1/4096: B[x][u] = C(u)/2 · cos((2x+1)uπ/16).
fn idct_basis() -> [[i32; 8]; 8] {
    let mut b = [[0i32; 8]; 8];
    for (x, row) in b.iter_mut().enumerate() {
        for (u, out) in row.iter_mut().enumerate() {
            let mut m = ((2 * x + 1) * u) % 32;
            let mut sign = 1.0;
            if m > 16 {
                m = 32 - m;
            }
            if m > 8 {
                m = 16 - m;
                sign = -1.0;
            }
            let c = if u == 0 { core::f64::consts::FRAC_1_SQRT_2 } else { 1.0 };
            let v = sign * c / 2.0 * COS16[m] * 4096.0;
            *out = if v >= 0.0 { (v + 0.5) as i32 } else { -((-v + 0.5) as i32) };
        }
    }
    b
}

/// One 8-point inverse DCT (sums in units of the basis, 1/4096). The basis
/// is symmetric, B[7-n][u] = (-1)^u B[n][u]: outputs n and 7-n share the
/// even and odd partial sums, which halves the products (same result).
#[inline]
fn idct8(b: &[[i32; 8]; 8], x: [i64; 8]) -> [i64; 8] {
    let mut out = [0i64; 8];
    for n in 0..4 {
        let r = &b[n];
        let e = i64::from(r[0]) * x[0] + i64::from(r[2]) * x[2] + i64::from(r[4]) * x[4] + i64::from(r[6]) * x[6];
        let o = i64::from(r[1]) * x[1] + i64::from(r[3]) * x[3] + i64::from(r[5]) * x[5] + i64::from(r[7]) * x[7];
        out[n] = e + o;
        out[7 - n] = e - o;
    }
    out
}

/// Dequantized coefficients (natural order) to 8x8 samples.
fn idct(basis: &[[i32; 8]; 8], c: &[i32; 64], out: &mut [u8], stride: usize) {
    // Columns first (over v), keeping 4 extra bits; then rows.
    // 64-bit intermediates: even hostile coefficients cannot overflow them.
    let mut tmp = [0i64; 64];
    for u in 0..8 {
        if c[8 + u] | c[16 + u] | c[24 + u] | c[32 + u] | c[40 + u] | c[48 + u] | c[56 + u] == 0 {
            // Only the DC term in this column: a constant.
            let dc = (i64::from(c[u]) * i64::from(basis[0][0]) + 128) >> 8;
            for y in 0..8 {
                tmp[y * 8 + u] = dc;
            }
            continue;
        }
        let col = idct8(basis, core::array::from_fn(|v| i64::from(c[v * 8 + u])));
        for (y, s) in col.iter().enumerate() {
            tmp[y * 8 + u] = (s + 128) >> 8;
        }
    }
    for y in 0..8 {
        let row = &tmp[y * 8..y * 8 + 8];
        let o = &mut out[y * stride..y * stride + 8];
        if row[1] | row[2] | row[3] | row[4] | row[5] | row[6] | row[7] == 0 {
            let v = ((row[0] * i64::from(basis[0][0]) + (1 << 15)) >> 16) + 128;
            o.fill(v.clamp(0, 255) as u8);
            continue;
        }
        let r = idct8(basis, core::array::from_fn(|u| row[u]));
        for (px, s) in o.iter_mut().zip(r) {
            *px = (((s + (1 << 15)) >> 16) + 128).clamp(0, 255) as u8;
        }
    }
}

// ---- frame and scans ------------------------------------------------------------------

struct Comp {
    id: u8,
    h: usize,
    v: usize,
    tq: usize,
    /// Blocks per line and per column (padded to whole MCUs).
    bw: usize,
    bh: usize,
    /// Blocks per line and column that hold the image (non-interleaved scans).
    real_bw: usize,
    real_bh: usize,
    /// Samples (bw*8 x bh*8).
    plane: Vec<u8>,
    /// Progressive: quantized coefficients, 64 per block in natural order.
    coefs: Vec<i16>,
    /// Progressive: the quantization table in use when the component was first scanned.
    q: Option<[u16; 64]>,
    dc_tbl: usize,
    ac_tbl: usize,
    pred: i32,
}

struct Frame {
    w: usize,
    h: usize,
    progressive: bool,
    comps: Vec<Comp>,
    hmax: usize,
    vmax: usize,
    mcux: usize,
    mcuy: usize,
}

struct Scan {
    /// Indices into `Frame::comps`.
    comps: Vec<usize>,
    ss: usize,
    se: usize,
    ah: u32,
    al: u32,
}

/// Decodes a JPEG image. EXIF orientation is applied (the result is the image
/// as it should be shown).
///
/// # Errors
///
/// [`Error::Format`] without the JPEG start marker, [`Error::Unsupported`]
/// for the modes listed in the module documentation, [`Error::Corrupt`] for
/// broken headers or a missing scan, [`Error::TooLarge`] past the size limits.
pub fn decode_jpeg(data: &[u8]) -> Result<Image, Error> {
    if !data.starts_with(&[0xFF, 0xD8]) {
        return Err(Error::Format);
    }
    let basis = idct_basis();
    let mut qt: [Option<[u16; 64]>; 4] = [None; 4];
    let mut dc: [Option<Huff>; 4] = [None, None, None, None];
    let mut ac: [Option<Huff>; 4] = [None, None, None, None];
    let mut frame: Option<Frame> = None;
    let mut restart = 0usize;
    let mut adobe: Option<u8> = None;
    let mut jfif = false;
    let mut orientation = 1u16;
    let mut work = 0usize;
    let mut scans = 0usize;
    let mut pos = 2;
    while let Some((m, seg, next)) = next_segment(data, pos) {
        pos = next;
        match m {
            0xD9 => break,
            0xDB => parse_dqt(seg, &mut qt)?,
            0xC4 => parse_dht(seg, &mut dc, &mut ac)?,
            0xDD => {
                if seg.len() < 2 {
                    return Err(Error::Corrupt);
                }
                restart = usize::from(be16(seg, 0));
            }
            0xE0 if seg.starts_with(b"JFIF\0") => jfif = true,
            0xE1 if seg.starts_with(b"Exif\0\0") => orientation = exif_orientation(&seg[6..]).unwrap_or(1),
            0xEE if seg.starts_with(b"Adobe") && seg.len() >= 12 => adobe = Some(seg[11]),
            0xC0..=0xC2 => {
                if frame.is_some() {
                    return Err(Error::Corrupt);
                }
                frame = Some(parse_sof(seg, m == 0xC2)?);
            }
            m if is_sof(m) => return Err(Error::Unsupported),
            0xDA => {
                let f = frame.as_mut().ok_or(Error::Corrupt)?;
                let scan = parse_sos(seg, f)?;
                scans += 1;
                // Each scan passes over its components' blocks once.
                let blocks: usize = scan.comps.iter().map(|&i| f.comps[i].bw * f.comps[i].bh).sum();
                let total: usize = f.comps.iter().map(|c| c.bw * c.bh).sum();
                work += blocks;
                if work > total.saturating_mul(MAX_SCAN_WORK) {
                    break;
                }
                ensure_buffers(f);
                let end = decode_scan(data, pos, f, &scan, &qt, &dc, &ac, restart, &basis);
                pos = end;
            }
            _ => {}
        }
    }
    let f = frame.ok_or(Error::Corrupt)?;
    if scans == 0 {
        return Err(Error::Corrupt);
    }
    let mut f = f;
    if f.progressive {
        finish_progressive(&mut f, &basis);
    }
    let img = to_rgb(&f, adobe, jfif);
    Ok(orient(img, orientation))
}

fn parse_dqt(mut seg: &[u8], qt: &mut [Option<[u16; 64]>; 4]) -> Result<(), Error> {
    while !seg.is_empty() {
        let (p, t) = (seg[0] >> 4, usize::from(seg[0] & 15));
        if t > 3 || p > 1 {
            return Err(Error::Corrupt);
        }
        let n = if p == 0 { 64 } else { 128 };
        if seg.len() < 1 + n {
            return Err(Error::Corrupt);
        }
        let mut q = [0u16; 64];
        for k in 0..64 {
            let v = if p == 0 { u16::from(seg[1 + k]) } else { be16(seg, 1 + 2 * k) };
            q[ZIGZAG[k]] = v.max(1);
        }
        qt[t] = Some(q);
        seg = &seg[1 + n..];
    }
    Ok(())
}

fn parse_dht(mut seg: &[u8], dc: &mut [Option<Huff>; 4], ac: &mut [Option<Huff>; 4]) -> Result<(), Error> {
    while !seg.is_empty() {
        if seg.len() < 17 {
            return Err(Error::Corrupt);
        }
        let (class, id) = (seg[0] >> 4, usize::from(seg[0] & 15));
        if class > 1 || id > 3 {
            return Err(Error::Corrupt);
        }
        let mut counts = [0u8; 16];
        counts.copy_from_slice(&seg[1..17]);
        let n: usize = counts.iter().map(|&c| usize::from(c)).sum();
        if seg.len() < 17 + n {
            return Err(Error::Corrupt);
        }
        let h = Huff::new(&counts, &seg[17..17 + n])?;
        if class == 0 {
            dc[id] = Some(h);
        } else {
            ac[id] = Some(h);
        }
        seg = &seg[17 + n..];
    }
    Ok(())
}

fn parse_sof(seg: &[u8], progressive: bool) -> Result<Frame, Error> {
    if seg.len() < 6 {
        return Err(Error::Corrupt);
    }
    if seg[0] != 8 {
        return Err(Error::Unsupported);
    }
    let (h, w) = (usize::from(be16(seg, 1)), usize::from(be16(seg, 3)));
    if h == 0 {
        // Height in a DNL marker after the first scan.
        return Err(Error::Unsupported);
    }
    check_dimensions(w as u32, h as u32)?;
    let n = usize::from(seg[5]);
    if !(n == 1 || n == 3 || n == 4) || seg.len() < 6 + 3 * n {
        return Err(Error::Corrupt);
    }
    let mut comps = Vec::new();
    for i in 0..n {
        let c = &seg[6 + 3 * i..9 + 3 * i];
        let (hs, vs, tq) = (usize::from(c[1] >> 4), usize::from(c[1] & 15), usize::from(c[2]));
        if !(1..=4).contains(&hs) || !(1..=4).contains(&vs) || tq > 3 {
            return Err(Error::Corrupt);
        }
        if comps.iter().any(|x: &Comp| x.id == c[0]) {
            return Err(Error::Corrupt);
        }
        comps.push(Comp {
            id: c[0],
            h: hs,
            v: vs,
            tq,
            bw: 0,
            bh: 0,
            real_bw: 0,
            real_bh: 0,
            plane: Vec::new(),
            coefs: Vec::new(),
            q: None,
            dc_tbl: 0,
            ac_tbl: 0,
            pred: 0,
        });
    }
    let hmax = comps.iter().map(|c| c.h).max().unwrap_or(1);
    let vmax = comps.iter().map(|c| c.v).max().unwrap_or(1);
    // Up-sampling needs whole factors.
    if comps.iter().any(|c| hmax % c.h != 0 || vmax % c.v != 0) {
        return Err(Error::Unsupported);
    }
    let (mcux, mcuy) = (w.div_ceil(8 * hmax), h.div_ceil(8 * vmax));
    for c in comps.iter_mut() {
        c.bw = mcux * c.h;
        c.bh = mcuy * c.v;
        c.real_bw = (w * c.h).div_ceil(hmax).div_ceil(8);
        c.real_bh = (h * c.v).div_ceil(vmax).div_ceil(8);
    }
    Ok(Frame { w, h, progressive, comps, hmax, vmax, mcux, mcuy })
}

fn parse_sos(seg: &[u8], f: &mut Frame) -> Result<Scan, Error> {
    let n = usize::from(*seg.first().ok_or(Error::Corrupt)?);
    if !(1..=4).contains(&n) || seg.len() < 1 + 2 * n + 3 {
        return Err(Error::Corrupt);
    }
    let mut comps = Vec::new();
    for i in 0..n {
        let (id, t) = (seg[1 + 2 * i], seg[2 + 2 * i]);
        let ci = f.comps.iter().position(|c| c.id == id).ok_or(Error::Corrupt)?;
        if comps.contains(&ci) {
            return Err(Error::Corrupt);
        }
        let (td, ta) = (usize::from(t >> 4), usize::from(t & 15));
        if td > 3 || ta > 3 {
            return Err(Error::Corrupt);
        }
        f.comps[ci].dc_tbl = td;
        f.comps[ci].ac_tbl = ta;
        comps.push(ci);
    }
    let p = 1 + 2 * n;
    let (ss, se, ah, al) = (usize::from(seg[p]), usize::from(seg[p + 1]), u32::from(seg[p + 2] >> 4), u32::from(seg[p + 2] & 15));
    if f.progressive {
        // DC scans cover only the DC term; AC scans one component.
        if ss > se || se > 63 || (ss == 0 && se != 0) || (ss > 0 && n != 1) || ah > 13 || al > 13 {
            return Err(Error::Corrupt);
        }
    }
    // An interleaved MCU holds at most 10 blocks (T.81 B.2.3).
    if n > 1 && comps.iter().map(|&i| f.comps[i].h * f.comps[i].v).sum::<usize>() > 10 {
        return Err(Error::Corrupt);
    }
    // Sequential scans always cover whole blocks (some encoders write odd values here).
    let (ss, se) = if f.progressive { (ss, se) } else { (0, 63) };
    Ok(Scan { comps, ss, se, ah, al })
}

fn ensure_buffers(f: &mut Frame) {
    for c in f.comps.iter_mut() {
        if f.progressive {
            if c.coefs.is_empty() {
                c.coefs = vec![0; c.bw * c.bh * 64];
            }
        } else if c.plane.is_empty() {
            // Grey until decoded.
            c.plane = vec![128; c.bw * 8 * c.bh * 8];
        }
    }
}

/// Decodes one scan starting at `pos`; returns where the next segment starts.
#[allow(clippy::too_many_arguments)]
fn decode_scan(
    data: &[u8],
    pos: usize,
    f: &mut Frame,
    scan: &Scan,
    qt: &[Option<[u16; 64]>; 4],
    dc: &[Option<Huff>; 4],
    ac: &[Option<Huff>; 4],
    restart: usize,
    basis: &[[i32; 8]; 8],
) -> usize {
    let mut bits = Bits::new(data, pos);
    for &ci in &scan.comps {
        f.comps[ci].pred = 0;
        if f.progressive && f.comps[ci].q.is_none() {
            f.comps[ci].q = qt[f.comps[ci].tq];
        }
    }
    let single = scan.comps.len() == 1;
    let (units_x, units_y) = if single {
        let c = &f.comps[scan.comps[0]];
        (c.real_bw, c.real_bh)
    } else {
        (f.mcux, f.mcuy)
    };
    let mut eobrun = 0u32;
    let mut coef = [0i32; 64];
    let mut done = 0usize;
    'units: for uy in 0..units_y {
        for ux in 0..units_x {
            if restart > 0 && done > 0 && done.is_multiple_of(restart) {
                bits.restart();
                eobrun = 0;
                for &ci in &scan.comps {
                    f.comps[ci].pred = 0;
                }
            }
            done += 1;
            for &ci in &scan.comps {
                let (bh, bv) = if single { (1, 1) } else { (f.comps[ci].h, f.comps[ci].v) };
                for by in 0..bv {
                    for bx in 0..bh {
                        let (x, y) = if single { (ux, uy) } else { (ux * f.comps[ci].h + bx, uy * f.comps[ci].v + by) };
                        let ok = if f.progressive {
                            progressive_block(&mut bits, f, ci, x, y, scan, dc, ac, &mut eobrun)
                        } else {
                            sequential_block(&mut bits, f, ci, x, y, qt, dc, ac, &mut coef, basis)
                        };
                        if !ok {
                            // Damaged data: keep what was decoded.
                            break 'units;
                        }
                    }
                }
            }
        }
    }
    bits.end()
}

#[allow(clippy::too_many_arguments)]
fn sequential_block(
    bits: &mut Bits,
    f: &mut Frame,
    ci: usize,
    x: usize,
    y: usize,
    qt: &[Option<[u16; 64]>; 4],
    dc: &[Option<Huff>; 4],
    ac: &[Option<Huff>; 4],
    coef: &mut [i32; 64],
    basis: &[[i32; 8]; 8],
) -> bool {
    let c = &mut f.comps[ci];
    let (Some(dct), Some(act), Some(q)) = (dc[c.dc_tbl].as_ref(), ac[c.ac_tbl].as_ref(), qt[c.tq].as_ref()) else {
        return false;
    };
    coef.fill(0);
    let Some(t) = bits.decode(dct) else { return false };
    c.pred = c.pred.wrapping_add(bits.extend(u32::from(t)));
    coef[0] = c.pred.clamp(-(1 << 15), 1 << 15) * i32::from(q[0]);
    let mut k = 1;
    while k < 64 {
        let Some(rs) = bits.decode(act) else { return false };
        let (r, s) = (usize::from(rs >> 4), u32::from(rs & 15));
        if s == 0 {
            if r == 15 {
                k += 16;
                continue;
            }
            break;
        }
        k += r;
        if k > 63 {
            return false;
        }
        let z = ZIGZAG[k];
        coef[z] = bits.extend(s) * i32::from(q[z]);
        k += 1;
    }
    if x < c.bw && y < c.bh {
        let stride = c.bw * 8;
        let at = y * 8 * stride + x * 8;
        idct(basis, coef, &mut c.plane[at..], stride);
    }
    true
}

#[allow(clippy::too_many_arguments)]
fn progressive_block(
    bits: &mut Bits,
    f: &mut Frame,
    ci: usize,
    x: usize,
    y: usize,
    scan: &Scan,
    dc: &[Option<Huff>; 4],
    ac: &[Option<Huff>; 4],
    eobrun: &mut u32,
) -> bool {
    let c = &mut f.comps[ci];
    if x >= c.bw || y >= c.bh {
        return true;
    }
    let at = (y * c.bw + x) * 64;
    let blk = &mut c.coefs[at..at + 64];
    let (al, ah) = (scan.al, scan.ah);
    if scan.ss == 0 {
        if ah == 0 {
            let Some(t) = dc[c.dc_tbl].as_ref().and_then(|h| bits.decode(h)) else { return false };
            c.pred = c.pred.wrapping_add(bits.extend(u32::from(t)));
            blk[0] = (c.pred.clamp(-(1 << 15), 1 << 15) << al) as i16;
        } else if bits.bit() {
            blk[0] |= (1 << al) as i16;
        }
        return true;
    }
    let Some(h) = ac[c.ac_tbl].as_ref() else { return false };
    if ah == 0 {
        // First pass over a band.
        if *eobrun > 0 {
            *eobrun -= 1;
            return true;
        }
        let mut k = scan.ss;
        while k <= scan.se {
            let Some(rs) = bits.decode(h) else { return false };
            let (r, s) = (u32::from(rs >> 4), u32::from(rs & 15));
            if s == 0 {
                if r < 15 {
                    *eobrun = (1 << r) - 1 + bits.get(r);
                    break;
                }
                k += 16;
                continue;
            }
            k += r as usize;
            if k > 63 {
                return false;
            }
            blk[ZIGZAG[k]] = (bits.extend(s) << al) as i16;
            k += 1;
        }
        return true;
    }
    // Refinement: one more bit for coefficients already non-zero, and new
    // coefficients of magnitude 1 << al.
    let p1 = (1i32 << al) as i16;
    let m1 = (-1i32 << al) as i16;
    let mut k = scan.ss;
    let refine = |bits: &mut Bits, v: &mut i16| {
        if bits.bit() && (*v & p1) == 0 {
            *v = if *v >= 0 { v.wrapping_add(p1) } else { v.wrapping_add(m1) };
        }
    };
    if *eobrun == 0 {
        while k <= scan.se {
            let Some(rs) = bits.decode(h) else { return false };
            let (mut r, s) = (i32::from(rs >> 4), u32::from(rs & 15));
            let mut val = 0i16;
            if s == 0 {
                if r < 15 {
                    *eobrun = (1 << r) + bits.get(r as u32);
                    break;
                }
                // r == 15: sixteen zero coefficients (refining those passed).
            } else {
                val = if bits.bit() { p1 } else { m1 };
            }
            while k <= scan.se {
                let z = ZIGZAG[k];
                if blk[z] != 0 {
                    refine(bits, &mut blk[z]);
                } else {
                    if r == 0 {
                        if val != 0 {
                            blk[z] = val;
                        }
                        k += 1;
                        break;
                    }
                    r -= 1;
                }
                k += 1;
            }
        }
    }
    if *eobrun > 0 {
        while k <= scan.se {
            let z = ZIGZAG[k];
            if blk[z] != 0 {
                refine(bits, &mut blk[z]);
            }
            k += 1;
        }
        *eobrun -= 1;
    }
    true
}

fn finish_progressive(f: &mut Frame, basis: &[[i32; 8]; 8]) {
    let mut coef = [0i32; 64];
    for c in f.comps.iter_mut() {
        let stride = c.bw * 8;
        c.plane = vec![128; stride * c.bh * 8];
        let Some(q) = c.q else { continue };
        if c.coefs.is_empty() {
            continue;
        }
        for by in 0..c.bh {
            for bx in 0..c.bw {
                let at = (by * c.bw + bx) * 64;
                for (k, v) in coef.iter_mut().enumerate() {
                    *v = i32::from(c.coefs[at + k]) * i32::from(q[k]);
                }
                idct(basis, &coef, &mut c.plane[by * 8 * stride + bx * 8..], stride);
            }
        }
        c.coefs = Vec::new();
    }
}

// ---- up-sampling and colour -----------------------------------------------------------

/// One output row of a component at full resolution. Factors of two use the
/// triangle filter (each output sample weighs its nearest input 3:1 against
/// the next), others repeat samples.
fn component_row(f: &Frame, c: &Comp, y: usize, out: &mut [u8], colsum: &mut [u16]) {
    let (fx, fy) = (f.hmax / c.h, f.vmax / c.v);
    let stride = c.bw * 8;
    let cw = (f.w * c.h).div_ceil(f.hmax);
    let chh = (f.h * c.v).div_ceil(f.vmax);
    let row = |r: usize| &c.plane[r * stride..r * stride + cw];
    let w = f.w;
    if fy == 2 {
        let near = (y / 2).min(chh - 1);
        let far = if y.is_multiple_of(2) { near.saturating_sub(1) } else { (near + 1).min(chh - 1) };
        let (a, b) = (row(near), row(far));
        for i in 0..cw {
            colsum[i] = 3 * u16::from(a[i]) + u16::from(b[i]);
        }
        if fx == 2 {
            for i in 0..cw {
                let l = colsum[i.saturating_sub(1)];
                let r = colsum[(i + 1).min(cw - 1)];
                let m = 3 * u32::from(colsum[i]);
                if 2 * i < w {
                    out[2 * i] = ((m + u32::from(l) + 8) >> 4) as u8;
                }
                if 2 * i + 1 < w {
                    out[2 * i + 1] = ((m + u32::from(r) + 7) >> 4) as u8;
                }
            }
        } else {
            for (x, o) in out.iter_mut().enumerate().take(w) {
                *o = ((colsum[(x / fx).min(cw - 1)] + 2) >> 2) as u8;
            }
        }
        return;
    }
    let src = row((y / fy).min(chh - 1));
    if fx == 2 {
        for i in 0..cw {
            let l = u16::from(src[i.saturating_sub(1)]);
            let r = u16::from(src[(i + 1).min(cw - 1)]);
            let m = 3 * u16::from(src[i]);
            if 2 * i < w {
                out[2 * i] = ((m + l + 1) >> 2) as u8;
            }
            if 2 * i + 1 < w {
                out[2 * i + 1] = ((m + r + 2) >> 2) as u8;
            }
        }
    } else if fx == 1 {
        out[..w].copy_from_slice(&src[..w]);
    } else {
        for (x, o) in out.iter_mut().enumerate().take(w) {
            *o = src[(x / fx).min(cw - 1)];
        }
    }
}

/// YCbCr to RGB (ITU-R BT.601 as JFIF uses it, in 1/65536) through tables:
/// no products and no comparisons per pixel.
struct Ycc {
    cr_r: [i32; 256],
    cb_b: [i32; 256],
    cb_g: [i32; 256],
    cr_g: [i32; 256],
    /// 0..=255 saturation of v + SAT_OFF.
    sat: [u8; 1024],
}

const SAT_OFF: i32 = 384;

impl Ycc {
    fn new() -> Ycc {
        let mut t = Ycc { cr_r: [0; 256], cb_b: [0; 256], cb_g: [0; 256], cr_g: [0; 256], sat: [0; 1024] };
        for i in 0..256 {
            let c = i as i32 - 128;
            t.cr_r[i] = (91_881 * c + 32_768) >> 16;
            t.cb_b[i] = (116_130 * c + 32_768) >> 16;
            t.cb_g[i] = 22_554 * c;
            t.cr_g[i] = 46_802 * c - 32_768;
        }
        for (i, v) in t.sat.iter_mut().enumerate() {
            *v = (i as i32 - SAT_OFF).clamp(0, 255) as u8;
        }
        t
    }

    #[inline]
    fn rgb(&self, y: u8, cb: u8, cr: u8) -> (u8, u8, u8) {
        let (y, cb, cr) = (i32::from(y) + SAT_OFF, usize::from(cb), usize::from(cr));
        let r = self.sat[(y + self.cr_r[cr]) as usize];
        let g = self.sat[(y - ((self.cb_g[cb] + self.cr_g[cr]) >> 16)) as usize];
        let b = self.sat[(y + self.cb_b[cb]) as usize];
        (r, g, b)
    }
}

fn to_rgb(f: &Frame, adobe: Option<u8>, jfif: bool) -> Image {
    let (w, h) = (f.w, f.h);
    let n = f.comps.len();
    let mut rows = vec![vec![0u8; w]; n];
    let maxcw = f.comps.iter().map(|c| c.bw * 8).max().unwrap_or(8);
    let mut colsum = vec![0u16; maxcw];
    let mut px = vec![0u32; w * h];
    let t = Ycc::new();
    // Three components are YCbCr unless an Adobe marker says RGB, or (with
    // neither JFIF nor Adobe markers) the components are named R, G, B.
    let rgb = n == 3 && (adobe == Some(0) || (adobe.is_none() && !jfif && f.comps.iter().map(|c| c.id).eq(*b"RGB")));
    for (y, out) in px.chunks_exact_mut(w.max(1)).enumerate().take(h) {
        for (c, r) in f.comps.iter().zip(rows.iter_mut()) {
            component_row(f, c, y, r, &mut colsum);
        }
        match n {
            1 => {
                for (o, &v) in out.iter_mut().zip(&rows[0]) {
                    *o = argb(255, v, v, v);
                }
            }
            3 => {
                let (r0, r1, r2) = (&rows[0], &rows[1], &rows[2]);
                for (((o, &a), &b), &c) in out.iter_mut().zip(r0).zip(r1).zip(r2) {
                    *o = if rgb {
                        argb(255, a, b, c)
                    } else {
                        let (r, g, b) = t.rgb(a, b, c);
                        argb(255, r, g, b)
                    };
                }
            }
            _ => {
                for (x, o) in out.iter_mut().enumerate() {
                    // CMYK, or YCCK (Adobe transform 2: YCC gives inverted CMY).
                    let (c0, m0, y0) = if adobe == Some(2) {
                        let (r, g, b) = t.rgb(rows[0][x], rows[1][x], rows[2][x]);
                        (255 - r, 255 - g, 255 - b)
                    } else {
                        (rows[0][x], rows[1][x], rows[2][x])
                    };
                    let k0 = rows[3][x];
                    // Adobe files store inks inverted (0 = full ink).
                    let (cc, mm, yy, kk) = if adobe.is_some() { (c0, m0, y0, k0) } else { (255 - c0, 255 - m0, 255 - y0, 255 - k0) };
                    let mul = |a: u8, b: u8| ((u32::from(a) * u32::from(b) + 127) / 255) as u8;
                    *o = argb(255, mul(cc, kk), mul(mm, kk), mul(yy, kk));
                }
            }
        }
    }
    Image { width: w as u32, height: h as u32, pixels: px }
}

// ---- EXIF orientation -----------------------------------------------------------------

/// The orientation tag (1..=8) from an EXIF TIFF block.
fn exif_orientation(t: &[u8]) -> Option<u16> {
    if t.len() < 8 {
        return None;
    }
    let le = match &t[..4] {
        b"II*\0" => true,
        b"MM\0*" => false,
        _ => return None,
    };
    let r16 = |i: usize| -> Option<u16> {
        let b = t.get(i..i + 2)?;
        Some(if le { u16::from_le_bytes([b[0], b[1]]) } else { u16::from_be_bytes([b[0], b[1]]) })
    };
    let r32 = |i: usize| -> Option<u32> {
        let b = t.get(i..i + 4)?;
        Some(if le { u32::from_le_bytes([b[0], b[1], b[2], b[3]]) } else { u32::from_be_bytes([b[0], b[1], b[2], b[3]]) })
    };
    let ifd = r32(4)? as usize;
    let n = usize::from(r16(ifd)?);
    for i in 0..n.min(512) {
        let e = ifd + 2 + 12 * i;
        if r16(e)? == 0x0112 {
            let v = r16(e + 8)?;
            return (1..=8).contains(&v).then_some(v);
        }
    }
    None
}

/// Applies an EXIF orientation (1 = as stored).
fn orient(img: Image, o: u16) -> Image {
    if o <= 1 || o > 8 {
        return img;
    }
    let (w, h) = (img.width as usize, img.height as usize);
    let swap = o >= 5;
    let (ow, oh) = if swap { (h, w) } else { (w, h) };
    let mut px = Vec::with_capacity(w * h);
    for y in 0..oh {
        for x in 0..ow {
            let (sx, sy) = match o {
                2 => (w - 1 - x, y),
                3 => (w - 1 - x, h - 1 - y),
                4 => (x, h - 1 - y),
                5 => (y, x),
                6 => (y, h - 1 - x),
                7 => (w - 1 - y, h - 1 - x),
                _ => (w - 1 - y, x),
            };
            px.push(img.pixels[sy * w + sx]);
        }
    }
    Image { width: ow as u32, height: oh as u32, pixels: px }
}
