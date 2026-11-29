//! 2D drawing with 64-bit colour (16 bits per channel, RGBA), shared by the
//! kernel compositor and applications.
//!
//! Pixel layout (`Px = u64`): `0xAAAA_RRRR_GGGG_BBBB`, straight (not
//! premultiplied) alpha. Output to 8-bit displays goes through ordered
//! dithering ([`dither`]). Alpha blending uses SSE2 on x86_64 and NEON on
//! AArch64 when available (applications); the kernel uses the scalar path.
#![no_std]

extern crate alloc;

pub mod g3d;
pub mod icons;
pub mod layout;
pub mod pointer;
pub mod wallpaper;

pub use abi::Rect;

/// A 64-bit pixel: 16-bit alpha, red, green, blue.
pub type Px = u64;

pub mod color {
    use super::Px;

    pub const OPAQUE: u64 = 0xffff << 48;

    /// From 8-bit RGB (alpha opaque).
    pub const fn rgb(r: u8, g: u8, b: u8) -> Px {
        OPAQUE | (r as u64 * 257) << 32 | (g as u64 * 257) << 16 | (b as u64 * 257)
    }
    /// From 0xRRGGBB (alpha opaque).
    pub const fn hex(c: u32) -> Px {
        rgb((c >> 16) as u8, (c >> 8) as u8, c as u8)
    }
    /// From 0xAARRGGBB (8-bit alpha).
    pub const fn argb8(c: u32) -> Px {
        ((c >> 24) as u64 * 257) << 48 | (((c >> 16) & 0xff) as u64 * 257) << 32 | (((c >> 8) & 0xff) as u64 * 257) << 16 | ((c & 0xff) as u64 * 257)
    }
    pub const fn rgba16(r: u16, g: u16, b: u16, a: u16) -> Px {
        (a as u64) << 48 | (r as u64) << 32 | (g as u64) << 16 | b as u64
    }
    #[inline]
    pub const fn a(p: Px) -> u32 {
        (p >> 48) as u32
    }
    #[inline]
    pub const fn r(p: Px) -> u32 {
        ((p >> 32) & 0xffff) as u32
    }
    #[inline]
    pub const fn g(p: Px) -> u32 {
        ((p >> 16) & 0xffff) as u32
    }
    #[inline]
    pub const fn b(p: Px) -> u32 {
        (p & 0xffff) as u32
    }
    /// Replace alpha (0..=255 scale).
    pub const fn alpha(p: Px, a8: u8) -> Px {
        (p & 0x0000_ffff_ffff_ffff) | ((a8 as u64 * 257) << 48)
    }
    /// Replace alpha (16-bit).
    pub const fn alpha16(p: Px, a: u16) -> Px {
        (p & 0x0000_ffff_ffff_ffff) | ((a as u64) << 48)
    }
    /// Linear mix: t = 0 -> a, t = 65535 -> b (alpha mixed too).
    pub fn mix(a: Px, b: Px, t: u32) -> Px {
        let it = 65535 - t;
        let f = |sh: u32| {
            let x = (a >> sh) & 0xffff;
            let y = (b >> sh) & 0xffff;
            ((x * it as u64 + y * t as u64) / 65535) << sh
        };
        f(48) | f(32) | f(16) | f(0)
    }
    /// 8-bit 0xRRGGBB approximation (no dithering).
    pub const fn to_rgb8(p: Px) -> u32 {
        ((r(p) >> 8) << 16) | ((g(p) >> 8) << 8) | (b(p) >> 8)
    }
    /// 0xAARRGGBB approximation.
    pub const fn to_argb8(p: Px) -> u32 {
        ((a(p) >> 8) << 24) | to_rgb8(p)
    }
    pub fn lighten(p: Px, amount: u32) -> Px {
        mix(p, (p & (0xffff << 48)) | 0xffff_ffff_ffff, amount)
    }
    pub fn darken(p: Px, amount: u32) -> Px {
        mix(p, p & (0xffff << 48), amount)
    }
    /// Relative luminance 0..65535.
    pub fn luma(p: Px) -> u32 {
        (r(p) * 2126 + g(p) * 7152 + b(p) * 722) / 10000
    }

    pub const BLACK: Px = hex(0x000000);
    pub const WHITE: Px = hex(0xffffff);
    pub const TRANSPARENT: Px = 0;
    pub const RED: Px = hex(0xe5484d);
    pub const GREEN: Px = hex(0x30a46c);
    pub const BLUE: Px = hex(0x3e63dd);
    pub const YELLOW: Px = hex(0xf5d90a);
    pub const OCHRE: Px = hex(0xd9822b);

    /// Paint palette (16 colours).
    pub const PALETTE16: [Px; 16] = [
        hex(0x000000),
        hex(0x7f7f7f),
        hex(0x880015),
        hex(0xed1c24),
        hex(0xff7f27),
        hex(0xfff200),
        hex(0x22b14c),
        hex(0x00a2e8),
        hex(0xffffff),
        hex(0xc3c3c3),
        hex(0xb97a57),
        hex(0xffaec9),
        hex(0xffc90e),
        hex(0xefe4b0),
        hex(0xb5e61d),
        hex(0x3f48cc),
    ];
}

use color::{OPAQUE, a as ca};

// ---- theme ----------------------------------------------------------------------

/// Accent colours offered in Settings.
pub const ACCENTS: [(&str, u32); 6] =
    [("Ochre", 0xd9822b), ("Lagoon", 0x0f9d9a), ("Indigo", 0x5b5bd6), ("Rose", 0xd6457a), ("Moss", 0x5b9a3c), ("Graphite", 0x6b7280)];

/// Design tokens of the Ochre UI ("glass" style).
#[derive(Clone, Copy, Debug)]
pub struct Theme {
    pub dark: bool,
    pub accent: Px,
    pub accent_hover: Px,
    pub accent_pressed: Px,
    pub on_accent: Px,
    /// Window background (solid).
    pub bg: Px,
    /// Cards / controls on top of bg.
    pub surface: Px,
    pub surface_hover: Px,
    pub surface_pressed: Px,
    pub border: Px,
    pub border_strong: Px,
    pub text: Px,
    pub text2: Px,
    pub text_disabled: Px,
    pub selection: Px,
    /// Tint of glass panels (alpha = opacity over the blurred backdrop).
    pub glass: Px,
    /// Highlight line on glass edges.
    pub glass_edge: Px,
    pub shadow: Px,
    pub danger: Px,
    pub radius: i32,
}

pub fn theme(dark: bool, accent_idx: usize) -> Theme {
    let acc = color::hex(ACCENTS.get(accent_idx).map(|a| a.1).unwrap_or(ACCENTS[0].1));
    if dark {
        Theme {
            dark,
            accent: color::lighten(acc, 6000),
            accent_hover: color::lighten(acc, 14000),
            accent_pressed: color::darken(acc, 6000),
            on_accent: color::hex(0x141210),
            bg: color::hex(0x1e1d1c),
            surface: color::hex(0x2a2826),
            surface_hover: color::hex(0x34322f),
            surface_pressed: color::hex(0x23211f),
            border: color::alpha(color::hex(0xffffff), 22),
            border_strong: color::alpha(color::hex(0xffffff), 48),
            text: color::hex(0xf3f1ee),
            text2: color::hex(0xb3aea7),
            text_disabled: color::hex(0x6d6862),
            selection: color::alpha(acc, 110),
            glass: color::alpha(color::hex(0x1c1b1a), 168),
            glass_edge: color::alpha(color::hex(0xffffff), 40),
            shadow: color::alpha(color::hex(0x000000), 150),
            danger: color::hex(0xe5484d),
            radius: 8,
        }
    } else {
        Theme {
            dark,
            accent: acc,
            accent_hover: color::lighten(acc, 7000),
            accent_pressed: color::darken(acc, 7000),
            on_accent: color::hex(0xffffff),
            bg: color::hex(0xf6f4f1),
            surface: color::hex(0xffffff),
            surface_hover: color::hex(0xf0ede9),
            surface_pressed: color::hex(0xe7e3de),
            border: color::alpha(color::hex(0x000000), 24),
            border_strong: color::alpha(color::hex(0x000000), 54),
            text: color::hex(0x1b1a19),
            text2: color::hex(0x5f5a54),
            text_disabled: color::hex(0xa39e97),
            selection: color::alpha(acc, 90),
            glass: color::alpha(color::hex(0xfbfaf8), 150),
            glass_edge: color::alpha(color::hex(0xffffff), 150),
            shadow: color::alpha(color::hex(0x000000), 90),
            danger: color::hex(0xd13438),
            radius: 8,
        }
    }
}

/// Decode the `config::THEME` value: bit 0 = dark, bits 4..8 = accent.
pub fn theme_from_config(v: i64) -> Theme {
    theme(v & 1 != 0, ((v >> 4) & 0xf) as usize)
}

// ---- blending ---------------------------------------------------------------------

/// Blend straight-alpha `s` over opaque-ish `d`.
#[inline]
pub fn blend_px(d: Px, s: Px) -> Px {
    let a = ca(s) as u64;
    if a == 0xffff {
        return s;
    }
    if a == 0 {
        return d;
    }
    let ia = 0xffff - a;
    let ch = |sh: u32| ((((s >> sh) & 0xffff) * a + ((d >> sh) & 0xffff) * ia) / 0xffff) << sh;
    // result alpha: a + da*(1-a)
    let da = d >> 48;
    let ra = a + da * ia / 0xffff;
    (ra << 48) | ch(32) | ch(16) | ch(0)
}

/// Blend a colour with an extra coverage (0..=65535).
#[inline]
pub fn blend_cov(d: Px, s: Px, cov: u32) -> Px {
    if cov == 0 {
        return d;
    }
    let a = (ca(s) as u64 * cov as u64 / 0xffff) as u16;
    blend_px(d, color::alpha16(s, a))
}

/// Blend a row of straight-alpha pixels.
#[inline]
pub fn blend_row(dst: &mut [Px], src: &[Px]) {
    #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
    {
        simd_x86::blend_row(dst, src);
        return;
    }
    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    {
        simd_neon::blend_row(dst, src);
        return;
    }
    #[allow(unreachable_code)]
    blend_row_scalar(dst, src)
}

pub fn blend_row_scalar(dst: &mut [Px], src: &[Px]) {
    for (d, &s) in dst.iter_mut().zip(src) {
        *d = blend_px(*d, s);
    }
}

/// Fill a row with a translucent colour.
pub fn blend_fill(dst: &mut [Px], s: Px) {
    let a = ca(s);
    if a == 0xffff {
        dst.fill(s);
        return;
    }
    if a == 0 {
        return;
    }
    // Precompute s*a once.
    let a64 = a as u64;
    let ia = 0xffff - a64;
    let sr = ((s >> 32) & 0xffff) * a64;
    let sg = ((s >> 16) & 0xffff) * a64;
    let sb = (s & 0xffff) * a64;
    for d in dst.iter_mut() {
        let p = *d;
        let r = (sr + ((p >> 32) & 0xffff) * ia) / 0xffff;
        let g = (sg + ((p >> 16) & 0xffff) * ia) / 0xffff;
        let b = (sb + (p & 0xffff) * ia) / 0xffff;
        let da = p >> 48;
        let ra = a64 + da * ia / 0xffff;
        *d = ra << 48 | r << 32 | g << 16 | b;
    }
}

#[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
mod simd_x86 {
    use core::arch::x86_64::*;

    /// Two 64-bit pixels per SSE register (eight 16-bit lanes B G R A B G R A).
    pub fn blend_row(dst: &mut [u64], src: &[u64]) {
        let n = dst.len().min(src.len());
        let mut i = 0;
        unsafe {
            let ones = _mm_set1_epi16(-1);
            while i + 2 <= n {
                let s = _mm_loadu_si128(src.as_ptr().add(i) as *const __m128i);
                let d = _mm_loadu_si128(dst.as_ptr().add(i) as *const __m128i);
                let a = _mm_shufflehi_epi16(_mm_shufflelo_epi16(s, 0xff), 0xff);
                let ia = _mm_xor_si128(a, ones);
                // (s*a + d*(1-a)) / 65536, then fix alpha lane
                let r = _mm_add_epi16(_mm_mulhi_epu16(s, a), _mm_mulhi_epu16(d, ia));
                // where a == 0xffff take s exactly; where a == 0 take d
                let full = _mm_cmpeq_epi16(a, ones);
                let zero = _mm_cmpeq_epi16(a, _mm_setzero_si128());
                let r = _mm_or_si128(_mm_and_si128(full, s), _mm_andnot_si128(full, r));
                let r = _mm_or_si128(_mm_and_si128(zero, d), _mm_andnot_si128(zero, r));
                // result alpha = a + da*(1-a): computed lane-wise above as
                // a*a + da*(1-a) which is close; set it explicitly instead.
                let da = _mm_shufflehi_epi16(_mm_shufflelo_epi16(d, 0xff), 0xff);
                let ra = _mm_adds_epu16(a, _mm_mulhi_epu16(da, ia));
                let amask = _mm_set_epi16(-1, 0, 0, 0, -1, 0, 0, 0);
                let r = _mm_or_si128(_mm_andnot_si128(amask, r), _mm_and_si128(amask, ra));
                _mm_storeu_si128(dst.as_mut_ptr().add(i) as *mut __m128i, r);
                i += 2;
            }
        }
        super::blend_row_scalar(&mut dst[i..n], &src[i..n]);
    }
}

#[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
mod simd_neon {
    use core::arch::aarch64::*;

    /// Two 64-bit pixels per NEON register.
    pub fn blend_row(dst: &mut [u64], src: &[u64]) {
        let n = dst.len().min(src.len());
        let mut i = 0;
        unsafe {
            while i + 2 <= n {
                let s = vld1q_u16(src.as_ptr().add(i) as *const u16);
                let d = vld1q_u16(dst.as_ptr().add(i) as *const u16);
                let a = vcombine_u16(vdup_laneq_u16::<3>(s), vdup_laneq_u16::<7>(s));
                let ia = vmvnq_u16(a);
                let lo = vaddq_u32(vmull_u16(vget_low_u16(s), vget_low_u16(a)), vmull_u16(vget_low_u16(d), vget_low_u16(ia)));
                let hi = vaddq_u32(vmull_high_u16(s, a), vmull_high_u16(d, ia));
                let r = vcombine_u16(vshrn_n_u32::<16>(lo), vshrn_n_u32::<16>(hi));
                let full = vceqq_u16(a, vdupq_n_u16(0xffff));
                let r = vbslq_u16(full, s, r);
                let zero = vceqq_u16(a, vdupq_n_u16(0));
                let r = vbslq_u16(zero, d, r);
                let da = vcombine_u16(vdup_laneq_u16::<3>(d), vdup_laneq_u16::<7>(d));
                let dah = vcombine_u16(vshrn_n_u32::<16>(vmull_u16(vget_low_u16(da), vget_low_u16(ia))), vshrn_n_u32::<16>(vmull_high_u16(da, ia)));
                let ra = vqaddq_u16(a, dah);
                let amask: uint16x8_t = vreinterpretq_u16_u64(vdupq_n_u64(0xffff_0000_0000_0000));
                let r = vbslq_u16(amask, ra, r);
                vst1q_u16(dst.as_mut_ptr().add(i) as *mut u16, r);
                i += 2;
            }
        }
        super::blend_row_scalar(&mut dst[i..n], &src[i..n]);
    }
}

// ---- output -----------------------------------------------------------------------

/// `a + (b - a) * t / 256` for each 16-bit channel, `t` in 0..=255. The
/// channels are taken two at a time, 32 bits apart, so the products (at
/// most 24 bits) never reach the next channel.
#[inline]
pub(crate) fn lerp8(a: Px, b: Px, t: u64) -> Px {
    const M: u64 = 0x0000_ffff_0000_ffff;
    let it = 256 - t;
    let lo = (((a & M) * it + (b & M) * t) >> 8) & M;
    let hi = ((((a >> 16) & M) * it + ((b >> 16) & M) * t) >> 8) & M;
    lo | (hi << 16)
}

/// 4x4 Bayer matrix scaled to 0..256 (8-bit LSB space).
const BAYER: [[u32; 4]; 4] = [[0, 128, 32, 160], [192, 64, 224, 96], [48, 176, 16, 144], [240, 112, 208, 80]];

/// Convert a 64-bit pixel to 8-bit 0x00RRGGBB with ordered dithering at (x, y).
///
/// A 16-bit channel `v` is `v / 257` in 8 bits, with the remainder as a
/// fraction of 256: `v * 256 / 257`, computed as `v * 65281 >> 16`
/// (65281 / 65536 is 256 / 257 to within 1/16 777 216, and exact for every
/// 8-bit value scaled by 257). Rounding up when the fraction is above the
/// Bayer threshold `t` is adding `255 - t` and dropping 8 bits; three
/// multiplications and no division per pixel.
#[inline]
pub fn dither(p: Px, x: usize, y: usize) -> u32 {
    let up = 255 - BAYER[y & 3][x & 3];
    let q = |v: u32| -> u32 { (((v * 65281) >> 16) + up).min(65535) >> 8 };
    (q(color::r(p)) << 16) | (q(color::g(p)) << 8) | q(color::b(p))
}

/// Convert a row with dithering (`x0`, `y`: the row's position on screen,
/// for the dither pattern).
pub fn dither_row(src: &[Px], dst: &mut [u32], x0: usize, y: usize) {
    let n = src.len().min(dst.len());
    // One pixel by itself if the row starts at an odd x, so pairs start at
    // even positions (the vector code takes two pixels at a time).
    let mut i = 0;
    if x0 & 1 == 1 && n > 0 {
        dst[0] = dither(src[0], x0, y);
        i = 1;
    }
    i += simd_dither::row(&src[i..n], &mut dst[i..n], x0 + i, y);
    for k in i..n {
        dst[k] = dither(src[k], x0 + k, y);
    }
}

/// The Bayer offsets (`255 - threshold`) of the pixel pair starting at even
/// `x` of row `y`, as eight 16-bit lanes (B G R A for each pixel; 0 for A).
#[allow(dead_code)]
fn pair_offsets(x: usize, y: usize) -> [u16; 8] {
    let a = (255 - BAYER[y & 3][x & 3]) as u16;
    let b = (255 - BAYER[y & 3][(x + 1) & 3]) as u16;
    [a, a, a, 0, b, b, b, 0]
}

#[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
mod simd_dither {
    use super::Px;
    use core::arch::x86_64::*;

    /// Pixels done (an even number); `x0` is even.
    pub fn row(src: &[Px], dst: &mut [u32], x0: usize, y: usize) -> usize {
        let n = src.len() & !1;
        let offs = [super::pair_offsets(x0, y), super::pair_offsets(x0 + 2, y)];
        unsafe {
            let off = [_mm_loadu_si128(offs[0].as_ptr() as *const __m128i), _mm_loadu_si128(offs[1].as_ptr() as *const __m128i)];
            let k = _mm_set1_epi16(65281u16 as i16);
            let rgb = _mm_set1_epi32(0x00ff_ffff);
            let mut i = 0;
            while i < n {
                let p = _mm_loadu_si128(src.as_ptr().add(i) as *const __m128i);
                // (v * 65281) >> 16, plus the offset (saturating), >> 8.
                let v = _mm_srli_epi16(_mm_adds_epu16(_mm_mulhi_epu16(p, k), off[(i >> 1) & 1]), 8);
                let bytes = _mm_and_si128(_mm_packus_epi16(v, v), rgb);
                _mm_storel_epi64(dst.as_mut_ptr().add(i) as *mut __m128i, bytes);
                i += 2;
            }
        }
        n
    }
}

#[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
mod simd_dither {
    use super::Px;
    use core::arch::aarch64::*;

    /// Pixels done (an even number); `x0` is even.
    pub fn row(src: &[Px], dst: &mut [u32], x0: usize, y: usize) -> usize {
        let n = src.len() & !1;
        let offs = [super::pair_offsets(x0, y), super::pair_offsets(x0 + 2, y)];
        unsafe {
            let off = [vld1q_u16(offs[0].as_ptr()), vld1q_u16(offs[1].as_ptr())];
            let k = vdup_n_u16(65281);
            let mut i = 0;
            while i < n {
                let p = vld1q_u16(src.as_ptr().add(i) as *const u16);
                let lo = vshrn_n_u32::<16>(vmull_u16(vget_low_u16(p), k));
                let hi = vshrn_n_u32::<16>(vmull_u16(vget_high_u16(p), k));
                let v = vshrq_n_u16::<8>(vqaddq_u16(vcombine_u16(lo, hi), off[(i >> 1) & 1]));
                let bytes = vreinterpret_u32_u8(vmovn_u16(v));
                let rgb = vand_u32(bytes, vdup_n_u32(0x00ff_ffff));
                vst1_u32(dst.as_mut_ptr().add(i), rgb);
                i += 2;
            }
        }
        n
    }
}

#[cfg(not(any(all(target_arch = "x86_64", target_feature = "sse2"), all(target_arch = "aarch64", target_feature = "neon"))))]
mod simd_dither {
    pub fn row(_src: &[super::Px], _dst: &mut [u32], _x0: usize, _y: usize) -> usize {
        0
    }
}

// ---- canvas -----------------------------------------------------------------------

/// A drawing target.
pub struct Canvas<'a> {
    pub buf: &'a mut [Px],
    pub width: i32,
    pub height: i32,
    pub stride: i32,
    clip: Rect,
}

impl<'a> Canvas<'a> {
    pub fn new(buf: &'a mut [Px], width: i32, height: i32, stride: i32) -> Canvas<'a> {
        Canvas { buf, width, height, stride, clip: Rect::new(0, 0, width, height) }
    }

    /// # Safety
    /// `ptr` must point to `stride * height` valid pixels.
    pub unsafe fn from_raw(ptr: *mut Px, width: i32, height: i32, stride: i32) -> Canvas<'a> {
        let buf = unsafe { core::slice::from_raw_parts_mut(ptr, (stride * height) as usize) };
        Canvas::new(buf, width, height, stride)
    }

    pub fn bounds(&self) -> Rect {
        Rect::new(0, 0, self.width, self.height)
    }
    pub fn clip(&self) -> Rect {
        self.clip
    }
    pub fn set_clip(&mut self, r: Rect) {
        self.clip = r.intersect(&self.bounds());
    }
    pub fn reset_clip(&mut self) {
        self.clip = self.bounds();
    }

    #[inline]
    pub fn get(&self, x: i32, y: i32) -> Px {
        if x < 0 || y < 0 || x >= self.width || y >= self.height {
            return 0;
        }
        self.buf[(y * self.stride + x) as usize]
    }

    #[inline]
    pub fn put(&mut self, x: i32, y: i32, c: Px) {
        if self.clip.contains(x, y) {
            let p = &mut self.buf[(y * self.stride + x) as usize];
            *p = blend_px(*p, c);
        }
    }

    /// Overwrite (no blending).
    #[inline]
    pub fn set(&mut self, x: i32, y: i32, c: Px) {
        if self.clip.contains(x, y) {
            self.buf[(y * self.stride + x) as usize] = c;
        }
    }

    #[inline]
    pub fn put_cov(&mut self, x: i32, y: i32, c: Px, cov: u32) {
        if self.clip.contains(x, y) {
            let p = &mut self.buf[(y * self.stride + x) as usize];
            *p = blend_cov(*p, c, cov);
        }
    }

    /// Fill (blends when `c` is translucent).
    pub fn fill_rect(&mut self, r: Rect, c: Px) {
        let r = r.intersect(&self.clip);
        if r.is_empty() {
            return;
        }
        for y in r.y..r.bottom() {
            let o = (y * self.stride + r.x) as usize;
            blend_fill(&mut self.buf[o..o + r.w as usize], c);
        }
    }

    /// Overwrite a rectangle (alpha included).
    pub fn set_rect(&mut self, r: Rect, c: Px) {
        let r = r.intersect(&self.clip);
        if r.is_empty() {
            return;
        }
        for y in r.y..r.bottom() {
            let o = (y * self.stride + r.x) as usize;
            self.buf[o..o + r.w as usize].fill(c);
        }
    }

    pub fn clear(&mut self, c: Px) {
        let b = self.bounds();
        self.set_rect(b, c);
    }

    pub fn hline(&mut self, x: i32, y: i32, w: i32, c: Px) {
        self.fill_rect(Rect::new(x, y, w, 1), c);
    }
    pub fn vline(&mut self, x: i32, y: i32, h: i32, c: Px) {
        self.fill_rect(Rect::new(x, y, 1, h), c);
    }
    pub fn rect(&mut self, r: Rect, c: Px) {
        self.hline(r.x, r.y, r.w, c);
        self.hline(r.x, r.bottom() - 1, r.w, c);
        self.vline(r.x, r.y + 1, r.h - 2, c);
        self.vline(r.right() - 1, r.y + 1, r.h - 2, c);
    }

    /// Coverage (0..65535) of pixel (px, py) for a rounded rect corner test.
    #[inline]
    pub fn corner_cov(dx: i32, dy: i32, rad: i32) -> u32 {
        // dx, dy: distance (in px, pixel centre) from the corner circle centre,
        // both >= 0 inside the corner square. 4x4 supersampling.
        let r2 = (rad * 8) * (rad * 8);
        let mut n = 0u32;
        for sy in 0..4 {
            for sx in 0..4 {
                let x = dx * 8 + sx * 2 + 1;
                let y = dy * 8 + sy * 2 + 1;
                if x * x + y * y <= r2 {
                    n += 1;
                }
            }
        }
        n * 65535 / 16
    }

    /// Anti-aliased filled rounded rectangle.
    pub fn round_rect(&mut self, r: Rect, rad: i32, c: Px) {
        let rad = rad.min(r.w / 2).min(r.h / 2).max(0);
        if rad == 0 {
            self.fill_rect(r, c);
            return;
        }
        let vis = r.intersect(&self.clip);
        if vis.is_empty() {
            return;
        }
        for y in vis.y..vis.bottom() {
            let ty = y - r.y;
            let by = r.bottom() - 1 - y;
            let cy = if ty < rad {
                Some(rad - ty - 1)
            } else if by < rad {
                Some(rad - by - 1)
            } else {
                None
            };
            match cy {
                None => {
                    let o = (y * self.stride + vis.x) as usize;
                    blend_fill(&mut self.buf[o..o + vis.w as usize], c);
                }
                Some(dy) => {
                    // inner solid span
                    let x0 = (r.x + rad).max(vis.x);
                    let x1 = (r.right() - rad).min(vis.right());
                    if x1 > x0 {
                        let o = (y * self.stride + x0) as usize;
                        blend_fill(&mut self.buf[o..o + (x1 - x0) as usize], c);
                    }
                    for i in 0..rad {
                        let dx = rad - i - 1;
                        let cov = Self::corner_cov(dx, dy, rad);
                        self.put_cov(r.x + i, y, c, cov);
                        self.put_cov(r.right() - 1 - i, y, c, cov);
                    }
                }
            }
        }
    }

    /// Copy an opaque image with anti-aliased rounded corners (thumbnails,
    /// album art, photos in cards).
    pub fn blit_rounded(&mut self, src: &[Px], sw: i32, sh: i32, dx: i32, dy: i32, rad: i32) {
        let r = Rect::new(dx, dy, sw, sh);
        let rad = rad.min(sw / 2).min(sh / 2).max(0);
        let vis = r.intersect(&self.clip);
        for y in vis.y..vis.bottom() {
            let ty = y - r.y;
            let by = r.bottom() - 1 - y;
            let cy = if ty < rad {
                Some(rad - ty - 1)
            } else if by < rad {
                Some(rad - by - 1)
            } else {
                None
            };
            for x in vis.x..vis.right() {
                let p = src[(ty * sw + (x - r.x)) as usize];
                let tx = x - r.x;
                let bx = r.right() - 1 - x;
                let cx = if tx < rad {
                    Some(rad - tx - 1)
                } else if bx < rad {
                    Some(rad - bx - 1)
                } else {
                    None
                };
                match (cx, cy) {
                    (Some(cx), Some(cy)) => {
                        let cov = Self::corner_cov(cx, cy, rad);
                        self.put_cov(x, y, p | OPAQUE, cov);
                    }
                    _ => self.buf[(y * self.stride + x) as usize] = p | OPAQUE,
                }
            }
        }
    }

    /// Anti-aliased rounded rectangle outline (1px).
    pub fn round_rect_outline(&mut self, r: Rect, rad: i32, c: Px) {
        let rad = rad.min(r.w / 2).min(r.h / 2).max(0);
        self.hline(r.x + rad, r.y, r.w - 2 * rad, c);
        self.hline(r.x + rad, r.bottom() - 1, r.w - 2 * rad, c);
        self.vline(r.x, r.y + rad, r.h - 2 * rad, c);
        self.vline(r.right() - 1, r.y + rad, r.h - 2 * rad, c);
        if rad == 0 {
            return;
        }
        for dy in 0..rad {
            for dx in 0..rad {
                let outer = Self::corner_cov(rad - dx - 1, rad - dy - 1, rad);
                let inner = if rad > 1 { Self::corner_cov(rad - dx - 1, rad - dy - 1, rad - 1) } else { 0 };
                let cov = outer.saturating_sub(inner);
                if cov == 0 {
                    continue;
                }
                self.put_cov(r.x + dx, r.y + dy, c, cov);
                self.put_cov(r.right() - 1 - dx, r.y + dy, c, cov);
                self.put_cov(r.x + dx, r.bottom() - 1 - dy, c, cov);
                self.put_cov(r.right() - 1 - dx, r.bottom() - 1 - dy, c, cov);
            }
        }
    }

    /// Anti-aliased filled circle.
    pub fn circle(&mut self, cx: i32, cy: i32, rad: i32, c: Px) {
        self.round_rect(Rect::new(cx - rad, cy - rad, rad * 2, rad * 2), rad, c);
    }

    /// Ring (circle outline with thickness).
    pub fn ring(&mut self, cx: i32, cy: i32, rad: i32, thick: i32, c: Px) {
        let r_out = rad * 4;
        let r_in = (rad - thick) * 4;
        for y in cy - rad - 1..=cy + rad + 1 {
            for x in cx - rad - 1..=cx + rad + 1 {
                let mut n = 0;
                for sy in 0..4 {
                    for sx in 0..4 {
                        let px = (x - cx) * 4 + sx - 2;
                        let py = (y - cy) * 4 + sy - 2;
                        let d2 = px * px + py * py;
                        if d2 <= r_out * r_out && d2 >= r_in * r_in {
                            n += 1;
                        }
                    }
                }
                if n > 0 {
                    self.put_cov(x, y, c, n * 65535 / 16);
                }
            }
        }
    }

    /// Anti-aliased line (Xiaolin Wu) with integer thickness.
    pub fn line(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, c: Px, thick: i32) {
        if thick > 1 {
            let (dx, dy) = (x1 - x0, y1 - y0);
            let len = isqrt((dx * dx + dy * dy) as u64).max(1) as i32;
            let steps = len.max(1);
            for i in 0..=steps {
                let x = x0 + dx * i / steps;
                let y = y0 + dy * i / steps;
                self.circle(x, y, (thick / 2).max(1), c);
            }
            return;
        }
        let steep = (y1 - y0).abs() > (x1 - x0).abs();
        let (mut x0, mut y0, mut x1, mut y1) = if steep { (y0, x0, y1, x1) } else { (x0, y0, x1, y1) };
        if x0 > x1 {
            core::mem::swap(&mut x0, &mut x1);
            core::mem::swap(&mut y0, &mut y1);
        }
        let dx = x1 - x0;
        let dy = y1 - y0;
        let grad = if dx == 0 { 65536 } else { dy * 65536 / dx };
        let mut y = y0 * 65536 + 32768;
        for x in x0..=x1 {
            let iy = y >> 16;
            let f = (y & 0xffff) as u32;
            let (c1, c2) = (65535 - f, f);
            if steep {
                self.put_cov(iy, x, c, c1);
                self.put_cov(iy + 1, x, c, c2);
            } else {
                self.put_cov(x, iy, c, c1);
                self.put_cov(x, iy + 1, c, c2);
            }
            y += grad;
        }
    }

    /// Aliased line (pixel exact, used by Paint).
    pub fn line_hard(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, c: Px, thick: i32) {
        let (mut x, mut y) = (x0, y0);
        let dx = (x1 - x0).abs();
        let dy = -(y1 - y0).abs();
        let sx = if x0 < x1 { 1 } else { -1 };
        let sy = if y0 < y1 { 1 } else { -1 };
        let mut err = dx + dy;
        let t = thick.max(1);
        loop {
            if t == 1 {
                self.set(x, y, c);
            } else {
                self.set_rect(Rect::new(x - t / 2, y - t / 2, t, t), c);
            }
            if x == x1 && y == y1 {
                break;
            }
            let e2 = 2 * err;
            if e2 >= dy {
                err += dy;
                x += sx;
            }
            if e2 <= dx {
                err += dx;
                y += sy;
            }
        }
    }

    pub fn ellipse(&mut self, r: Rect, c: Px, filled: bool) {
        if r.w <= 0 || r.h <= 0 {
            return;
        }
        let a = r.w as i64;
        let b = r.h as i64;
        for yy in 0..r.h {
            let py = 2 * yy as i64 + 1 - b;
            let v = b * b - py * py;
            if v < 0 {
                continue;
            }
            let half = (a * isqrt(v as u64) as i64) / (2 * b);
            let cx = r.x as i64 + a / 2;
            let x0 = (cx - half) as i32;
            let x1 = (cx + half) as i32;
            if filled {
                self.hline(x0, r.y + yy, x1 - x0 + 1, c);
            } else {
                self.set(x0, r.y + yy, c);
                self.set(x1, r.y + yy, c);
            }
        }
        if !filled {
            for xx in 0..r.w {
                let px = 2 * xx as i64 + 1 - a;
                let v = a * a - px * px;
                if v < 0 {
                    continue;
                }
                let half = (b * isqrt(v as u64) as i64) / (2 * a);
                let cy = r.y as i64 + b / 2;
                self.set(r.x + xx, (cy - half) as i32, c);
                self.set(r.x + xx, (cy + half) as i32, c);
            }
        }
    }

    /// Vertical gradient.
    pub fn gradient_v(&mut self, r: Rect, top: Px, bottom: Px) {
        let h = (r.h - 1).max(1);
        for i in 0..r.h {
            let t = (i as u32) * 65535 / h as u32;
            self.hline(r.x, r.y + i, r.w, color::mix(top, bottom, t));
        }
    }

    /// Horizontal gradient.
    pub fn gradient_h(&mut self, r: Rect, a: Px, b: Px) {
        let w = (r.w - 1).max(1);
        for i in 0..r.w {
            let t = (i as u32) * 65535 / w as u32;
            self.vline(r.x + i, r.y, r.h, color::mix(a, b, t));
        }
    }

    /// Soft drop shadow for a rounded rectangle `r` (shadow drawn outside and under it).
    pub fn shadow(&mut self, r: Rect, rad: i32, size: i32, offset_y: i32, c: Px) {
        let ext = Rect::new(r.x - size, r.y - size + offset_y, r.w + 2 * size, r.h + 2 * size);
        let vis = ext.intersect(&self.clip);
        if vis.is_empty() || size <= 0 {
            return;
        }
        let base_a = ca(c);
        let inner = Rect::new(r.x + rad, r.y + rad + offset_y, (r.w - 2 * rad).max(0), (r.h - 2 * rad).max(0));
        for y in vis.y..vis.bottom() {
            let dy = if y < inner.y {
                inner.y - y
            } else if y >= inner.bottom() {
                y - inner.bottom() + 1
            } else {
                0
            };
            let row = (y * self.stride) as usize;
            // The window covers its own middle: skip those columns.
            let (skip0, skip1) = if y >= r.y && y < r.bottom() { (r.x + rad, r.right() - rad) } else { (0, 0) };
            let cols = (vis.x..vis.right()).filter(|&x| x < skip0 || x >= skip1);
            for x in cols {
                let dx = if x < inner.x {
                    inner.x - x
                } else if x >= inner.right() {
                    x - inner.right() + 1
                } else {
                    0
                };
                let d = if dx == 0 {
                    dy
                } else if dy == 0 {
                    dx
                } else {
                    isqrt((dx * dx + dy * dy) as u64) as i32
                };
                let d = d - rad;
                if d >= size {
                    continue;
                }
                // smooth falloff: (1 - t)^2
                let t = if d <= 0 { 0 } else { (d as u32) * 65535 / size as u32 };
                let f = (65535 - t) as u64;
                let a = (base_a as u64 * f / 65535 * f / 65535) as u16;
                if a == 0 {
                    continue;
                }
                let p = &mut self.buf[row + x as usize];
                *p = blend_px(*p, color::alpha16(c, a));
            }
        }
    }

    /// Draw an 8-bit coverage mask (font glyph) in colour `c`.
    pub fn draw_mask(&mut self, mask: &[u8], mw: i32, mh: i32, dx: i32, dy: i32, c: Px) {
        let dst = Rect::new(dx, dy, mw, mh).intersect(&self.clip);
        if dst.is_empty() {
            return;
        }
        for y in dst.y..dst.bottom() {
            let mrow = ((y - dy) * mw) as usize;
            let drow = (y * self.stride) as usize;
            for x in dst.x..dst.right() {
                let a = mask[mrow + (x - dx) as usize] as u32;
                if a == 0 {
                    continue;
                }
                let p = &mut self.buf[drow + x as usize];
                *p = blend_cov(*p, c, a * 257);
            }
        }
    }

    /// Copy pixels (no blending).
    pub fn blit(&mut self, src: &[Px], sw: i32, sh: i32, sstride: i32, dx: i32, dy: i32) {
        let dst = Rect::new(dx, dy, sw, sh).intersect(&self.clip);
        if dst.is_empty() {
            return;
        }
        for y in dst.y..dst.bottom() {
            let so = ((y - dy) * sstride + (dst.x - dx)) as usize;
            let d = (y * self.stride + dst.x) as usize;
            self.buf[d..d + dst.w as usize].copy_from_slice(&src[so..so + dst.w as usize]);
        }
    }

    /// Alpha-blend pixels.
    pub fn blit_blend(&mut self, src: &[Px], sw: i32, sh: i32, sstride: i32, dx: i32, dy: i32) {
        let dst = Rect::new(dx, dy, sw, sh).intersect(&self.clip);
        if dst.is_empty() {
            return;
        }
        for y in dst.y..dst.bottom() {
            let so = ((y - dy) * sstride + (dst.x - dx)) as usize;
            let d = (y * self.stride + dst.x) as usize;
            blend_row(&mut self.buf[d..d + dst.w as usize], &src[so..so + dst.w as usize]);
        }
    }

    /// Blit 8-bit ARGB (decoded images) with blending.
    pub fn blit_argb8(&mut self, src: &[u32], sw: i32, sh: i32, dx: i32, dy: i32) {
        let dst = Rect::new(dx, dy, sw, sh).intersect(&self.clip);
        for y in dst.y..dst.bottom() {
            for x in dst.x..dst.right() {
                let s = color::argb8(src[((y - dy) * sw + (x - dx)) as usize]);
                let p = &mut self.buf[(y * self.stride + x) as usize];
                *p = blend_px(*p, s);
            }
        }
    }

    /// Scaled blit with bilinear filtering of 64-bit pixels. Source positions
    /// are worked out once per column and once per row; the filtering itself
    /// is two-lane integer arithmetic with 8-bit weights (no division).
    pub fn blit_scaled(&mut self, src: &[Px], sw: i32, sh: i32, dst: Rect, blend: bool) {
        if sw <= 0 || sh <= 0 || dst.is_empty() || src.len() < sw as usize * sh as usize {
            return;
        }
        let r = dst.intersect(&self.clip);
        if r.is_empty() {
            return;
        }
        // Source position of pixel centre i of n destination pixels, in 1/256 px.
        let pos = |i: i32, n: i32, s: i32| -> (usize, usize, u64) {
            let f = ((i as i64 * 2 + 1) * s as i64 * 128 / n as i64 - 128).clamp(0, (s as i64 - 1) * 256);
            let p0 = (f >> 8) as i32;
            (p0 as usize, (p0 + 1).min(s - 1) as usize, (f & 0xff) as u64)
        };
        let cols: alloc::vec::Vec<(usize, usize, u64)> = (r.x..r.right()).map(|x| pos(x - dst.x, dst.w, sw)).collect();
        for y in r.y..r.bottom() {
            let (y0, y1, ty) = pos(y - dst.y, dst.h, sh);
            let (row0, row1) = (&src[y0 * sw as usize..][..sw as usize], &src[y1 * sw as usize..][..sw as usize]);
            let d0 = (y * self.stride + r.x) as usize;
            for (d, &(x0, x1, tx)) in self.buf[d0..d0 + r.w as usize].iter_mut().zip(&cols) {
                let top = lerp8(row0[x0], row0[x1], tx);
                let bot = lerp8(row1[x0], row1[x1], tx);
                let p = lerp8(top, bot, ty);
                *d = if blend { blend_px(*d, p) } else { p | OPAQUE };
            }
        }
    }

    /// Copy `src` (a backdrop, same coordinate space) into the rounded rect,
    /// then tint it: the frosted-glass effect.
    pub fn glass(&mut self, r: Rect, rad: i32, backdrop: &[Px], bstride: i32, tint: Px) {
        let vis = r.intersect(&self.clip);
        if vis.is_empty() {
            return;
        }
        let rad = rad.min(r.w / 2).min(r.h / 2);
        for y in vis.y..vis.bottom() {
            let ty = y - r.y;
            let by = r.bottom() - 1 - y;
            let corner_dy = if ty < rad {
                Some(rad - ty - 1)
            } else if by < rad {
                Some(rad - by - 1)
            } else {
                None
            };
            if corner_dy.is_none() {
                // Away from the corners: the backdrop row, then the tint
                // over it with the vector blend.
                let row = (y * self.stride) as usize;
                let b0 = (y * bstride + vis.x) as usize;
                let Some(bsrc) = backdrop.get(b0..b0 + vis.w as usize) else { continue };
                let dst = &mut self.buf[row + vis.x as usize..row + vis.right() as usize];
                for (d, &b) in dst.iter_mut().zip(bsrc) {
                    *d = b | OPAQUE;
                }
                let tints = [tint; 64];
                for chunk in dst.chunks_mut(64) {
                    blend_row(chunk, &tints[..chunk.len()]);
                }
                continue;
            }
            for x in vis.x..vis.right() {
                let mut cov = 65535;
                if let Some(dy) = corner_dy {
                    let lx = x - r.x;
                    let rx = r.right() - 1 - x;
                    if lx < rad {
                        cov = Self::corner_cov(rad - lx - 1, dy, rad);
                    } else if rx < rad {
                        cov = Self::corner_cov(rad - rx - 1, dy, rad);
                    }
                }
                if cov == 0 {
                    continue;
                }
                let b = backdrop.get((y * bstride + x) as usize).copied().unwrap_or(0) | OPAQUE;
                let g = blend_px(b, tint);
                let p = &mut self.buf[(y * self.stride + x) as usize];
                *p = if cov == 65535 { g } else { blend_cov(*p, g, cov) };
            }
        }
    }

    /// Frosted glass panel: backdrop + tint + 1px light edge + top highlight.
    pub fn glass_panel(&mut self, r: Rect, rad: i32, backdrop: &[Px], bstride: i32, t: &Theme) {
        // Frosted glass with a hairline edge (no gloss band).
        self.glass(r, rad, backdrop, bstride, t.glass);
        self.round_rect_outline(r, rad, t.glass_edge);
    }

    /// Fill with a checker pattern (transparency preview).
    pub fn checker(&mut self, r: Rect, size: i32) {
        let r2 = r.intersect(&self.clip);
        for y in r2.y..r2.bottom() {
            for x in r2.x..r2.right() {
                let on = ((x - r.x) / size + (y - r.y) / size) % 2 == 0;
                self.buf[(y * self.stride + x) as usize] = if on { color::hex(0xffffff) } else { color::hex(0xd8d8d8) };
            }
        }
    }

    /// 4-connected flood fill (Paint). `stack` is scratch space.
    pub fn flood_fill(&mut self, x: i32, y: i32, c: Px, stack: &mut [(i32, i32)]) {
        let target = self.get(x, y);
        if target == c || !self.clip.contains(x, y) {
            return;
        }
        let mut sp = 0usize;
        let push = |stack: &mut [(i32, i32)], sp: &mut usize, v: (i32, i32)| {
            if *sp < stack.len() {
                stack[*sp] = v;
                *sp += 1;
            }
        };
        push(stack, &mut sp, (x, y));
        while sp > 0 {
            sp -= 1;
            let (x, y) = stack[sp];
            if !self.clip.contains(x, y) || self.get(x, y) != target {
                continue;
            }
            let mut l = x;
            while l > self.clip.x && self.get(l - 1, y) == target {
                l -= 1;
            }
            let mut r = x;
            while r + 1 < self.clip.right() && self.get(r + 1, y) == target {
                r += 1;
            }
            for xx in l..=r {
                self.buf[(y * self.stride + xx) as usize] = c;
                if y > self.clip.y && self.get(xx, y - 1) == target {
                    push(stack, &mut sp, (xx, y - 1));
                }
                if y + 1 < self.clip.bottom() && self.get(xx, y + 1) == target {
                    push(stack, &mut sp, (xx, y + 1));
                }
            }
        }
    }

    /// Invert a rectangle outline (rubber band / text cursor).
    pub fn invert_outline(&mut self, r: Rect) {
        for x in r.x..r.right() {
            self.inv(x, r.y);
            self.inv(x, r.bottom() - 1);
        }
        for y in r.y + 1..r.bottom() - 1 {
            self.inv(r.x, y);
            self.inv(r.right() - 1, y);
        }
    }

    fn inv(&mut self, x: i32, y: i32) {
        if self.clip.contains(x, y) {
            let p = &mut self.buf[(y * self.stride + x) as usize];
            *p ^= 0x0000_ffff_ffff_ffff;
        }
    }
}

pub fn isqrt(v: u64) -> u64 {
    if v < 2 {
        return v;
    }
    let mut x = v;
    let mut y = x.div_ceil(2);
    while y < x {
        x = y;
        y = (x + v / x) / 2;
    }
    x
}

/// Separable box blur (3 passes approximate a Gaussian) on a 64-bit buffer.
/// `tmp` must be at least `w * h` long. Integer only (kernel-safe).
pub fn blur(buf: &mut [Px], tmp: &mut [Px], w: usize, h: usize, radius: usize) {
    for _ in 0..3 {
        box_pass(buf, tmp, w, h, radius, true);
        box_pass(tmp, buf, w, h, radius, false);
    }
}

fn box_pass(src: &[Px], dst: &mut [Px], w: usize, h: usize, r: usize, horizontal: bool) {
    let (outer, inner) = if horizontal { (h, w) } else { (w, h) };
    let idx = |o: usize, i: usize| if horizontal { o * w + i } else { i * w + o };
    let win = (2 * r + 1) as u64;
    for o in 0..outer {
        let mut acc = [0u64; 4];
        let add = |acc: &mut [u64; 4], p: Px, sign: bool| {
            for (k, a) in acc.iter_mut().enumerate() {
                let v = (p >> (k * 16)) & 0xffff;
                if sign { *a += v } else { *a -= v }
            }
        };
        for i in 0..=r {
            add(&mut acc, src[idx(o, i.min(inner - 1))], true);
        }
        for _ in 0..r {
            add(&mut acc, src[idx(o, 0)], true);
        }
        for i in 0..inner {
            let mut p = 0u64;
            for (k, a) in acc.iter().enumerate() {
                p |= ((a / win).min(0xffff)) << (k * 16);
            }
            dst[idx(o, i)] = p;
            let add_i = (i + r + 1).min(inner - 1);
            let rem_i = i.saturating_sub(r);
            add(&mut acc, src[idx(o, add_i)], true);
            add(&mut acc, src[idx(o, rem_i)], false);
        }
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;

    #[test]
    fn blend_simd_matches_scalar() {
        let src: [Px; 7] = [
            color::alpha(color::hex(0xff0000), 128),
            color::hex(0x00ff00),
            0,
            color::alpha(color::hex(0x123456), 64),
            color::alpha(color::hex(0xabcdef), 192),
            color::alpha(color::hex(0xffffff), 1),
            color::alpha(color::hex(0x808080), 255),
        ];
        let mut a = [color::hex(0x336699); 7];
        let mut b = a;
        blend_row(&mut a, &src);
        blend_row_scalar(&mut b, &src);
        for i in 0..7 {
            for sh in [0, 16, 32, 48] {
                let x = ((a[i] >> sh) & 0xffff) as i64;
                let y = ((b[i] >> sh) & 0xffff) as i64;
                assert!((x - y).abs() <= 3, "px {} {:x} {:x}", i, a[i], b[i]);
            }
        }
    }

    /// The division-based formula the fast one replaces.
    fn dither_reference(p: Px, x: usize, y: usize) -> u32 {
        let t = BAYER[y & 3][x & 3];
        let q = |v: u32| -> u32 {
            let scaled = v * 255;
            let base = scaled / 65535;
            let frac = (scaled % 65535) * 256 / 65535;
            if frac > t && base < 255 { base + 1 } else { base }
        };
        (q(color::r(p)) << 16) | (q(color::g(p)) << 8) | q(color::b(p))
    }

    #[test]
    fn fast_dither_matches_the_reference() {
        // Every 16-bit value at every threshold: the same 8-bit result, or
        // one step off where the fraction lands exactly on the threshold.
        let mut off = 0;
        for v in 0..=65535u64 {
            for (x, y) in [(0, 0), (1, 0), (2, 1), (3, 3), (1, 2), (0, 3)] {
                let p = (0xffff << 48) | (v << 32) | (v << 16) | v;
                let (a, b) = (dither(p, x, y) & 0xff, dither_reference(p, x, y) & 0xff);
                assert!(a.abs_diff(b) <= 1, "v {v} at {x},{y}: {a} vs {b}");
                off += (a != b) as u32;
            }
        }
        assert!(off < 2000, "{off} values differ");
        // 8-bit colours come back unchanged at every position.
        for c in 0..=255u32 {
            for x in 0..4 {
                for y in 0..4 {
                    assert_eq!(dither(color::hex(c << 16 | c << 8 | c), x, y), c << 16 | c << 8 | c);
                }
            }
        }
    }

    #[test]
    fn vector_dither_rows_match_pixel_by_pixel() {
        let mut seed = 0x1234_5678_9abc_def0u64;
        let src: std::vec::Vec<Px> = (0..203)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                seed
            })
            .collect();
        for x0 in [0, 1, 2, 3, 6, 7] {
            for y in 0..4 {
                for len in [0, 1, 2, 3, 64, 203] {
                    let mut out = std::vec![0u32; len];
                    dither_row(&src[..len], &mut out, x0, y);
                    for (i, &o) in out.iter().enumerate() {
                        assert_eq!(o, dither(src[i], x0 + i, y), "x0 {x0} y {y} i {i}");
                    }
                }
            }
        }
    }

    #[test]
    fn scaled_blit_filters_and_refuses_bad_sources() {
        let src: std::vec::Vec<Px> = [0x000000, 0xffffff, 0xffffff, 0x000000].iter().map(|&c| color::hex(c)).collect();
        let mut buf = std::vec![0u64; 16];
        let mut c = Canvas::new(&mut buf, 4, 4, 4);
        c.blit_scaled(&src, 2, 2, Rect::new(0, 0, 4, 4), false);
        // Corners keep their colour, the middle is grey.
        assert_eq!(color::to_rgb8(c.get(0, 0)), 0);
        assert!(color::r(c.get(3, 0)) > 0xf000);
        let mid = color::r(c.get(1, 1));
        assert!(mid > 0x2000 && mid < 0xe000, "{mid:x}");
        // Same size: an exact copy.
        let mut one = std::vec![0u64; 4];
        Canvas::new(&mut one, 2, 2, 2).blit_scaled(&src, 2, 2, Rect::new(0, 0, 2, 2), false);
        assert_eq!(one, src);
        // A source shorter than its size, or empty sizes: nothing drawn, no panic.
        let mut z = std::vec![7u64; 16];
        let mut c = Canvas::new(&mut z, 4, 4, 4);
        c.blit_scaled(&src[..3], 2, 2, Rect::new(0, 0, 4, 4), false);
        c.blit_scaled(&src, 0, 2, Rect::new(0, 0, 4, 4), false);
        c.blit_scaled(&src, 2, 2, Rect::new(0, 0, 0, 4), false);
        c.blit_scaled(&src, 2, 2, Rect::new(-100, -100, 50, 50), false);
        assert!(z.iter().all(|&p| p == 7));
    }

    #[test]
    fn dither_extremes() {
        assert_eq!(dither(color::hex(0xffffff), 3, 3), 0xffffff);
        assert_eq!(dither(color::hex(0x000000), 1, 2), 0);
        assert_eq!(dither(color::hex(0x808080), 0, 0), 0x808080);
    }

    #[test]
    fn round_rect_corners_are_soft() {
        let mut buf = std::vec![color::WHITE; 100];
        let mut c = Canvas::new(&mut buf, 10, 10, 10);
        c.round_rect(Rect::new(0, 0, 10, 10), 4, color::BLACK);
        assert_eq!(c.get(0, 0), color::WHITE);
        assert_eq!(c.get(5, 5), color::BLACK);
        let mid = c.get(1, 1);
        assert!(mid != color::WHITE && mid != color::BLACK);
    }

    #[test]
    fn blur_keeps_flat_colour() {
        let mut buf = std::vec![color::hex(0x406080); 64];
        let mut tmp = std::vec![0; 64];
        blur(&mut buf, &mut tmp, 8, 8, 2);
        assert!(buf.iter().all(|&p| (color::r(p) as i32 - 0x4040).abs() < 2));
    }
}
