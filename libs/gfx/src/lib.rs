//! 2D drawing on 32-bit XRGB buffers, shared by the kernel compositor and
//! applications. Alpha blending uses SSE2 on x86_64 and NEON on AArch64 when
//! the target enables them (applications); the kernel uses the scalar path.
#![no_std]

pub use abi::Rect;

pub mod color {
    pub const BLACK: u32 = 0x000000;
    pub const WHITE: u32 = 0xffffff;
    pub const SILVER: u32 = 0xc0c0c0; // Win95 face
    pub const GRAY: u32 = 0x808080; // shadow
    pub const DARK: u32 = 0x404040;
    pub const LIGHT: u32 = 0xdfdfdf;
    pub const NAVY: u32 = 0x000080;
    pub const BLUE: u32 = 0x1084d0;
    pub const TEAL: u32 = 0x008080;
    pub const RED: u32 = 0xff0000;
    pub const GREEN: u32 = 0x008000;
    pub const YELLOW: u32 = 0xffff00;
    pub const MAROON: u32 = 0x800000;
    pub const OLIVE: u32 = 0x808000;
    pub const PURPLE: u32 = 0x800080;
    pub const LIME: u32 = 0x00ff00;
    pub const AQUA: u32 = 0x00ffff;
    pub const FUCHSIA: u32 = 0xff00ff;
    /// Classic 16-colour palette (Paint).
    pub const PALETTE16: [u32; 16] = [
        BLACK, GRAY, MAROON, OLIVE, GREEN, TEAL, NAVY, PURPLE, WHITE, SILVER, RED, YELLOW, LIME, AQUA, 0x0000ff, FUCHSIA,
    ];

    pub const fn rgb(r: u8, g: u8, b: u8) -> u32 {
        (r as u32) << 16 | (g as u32) << 8 | b as u32
    }
    pub fn mix(a: u32, b: u32, t: u32) -> u32 {
        // t in 0..=255, 0 = a, 255 = b
        let f = |sh: u32| {
            let x = (a >> sh) & 0xff;
            let y = (b >> sh) & 0xff;
            ((x * (255 - t) + y * t) / 255) << sh
        };
        f(16) | f(8) | f(0)
    }
}

/// UI colour scheme (shared by the window server and the `ui` toolkit).
#[derive(Clone, Copy, Debug)]
pub struct Theme {
    pub face: u32,
    pub light: u32,
    pub highlight: u32,
    pub shadow: u32,
    pub dark: u32,
    pub text: u32,
    pub window: u32,
    pub active_title: (u32, u32),
    pub inactive_title: (u32, u32),
    pub title_text: u32,
    pub selection: u32,
    pub selection_text: u32,
    pub desktop: u32,
}

pub const THEMES: [(&str, Theme); 5] = [
    ("Classic", Theme {
        face: 0xc0c0c0, light: 0xdfdfdf, highlight: 0xffffff, shadow: 0x808080, dark: 0x000000, text: 0x000000,
        window: 0xffffff, active_title: (0x000080, 0x1084d0), inactive_title: (0x808080, 0xb5b5b5),
        title_text: 0xffffff, selection: 0x000080, selection_text: 0xffffff, desktop: 0x008080,
    }),
    ("Ochre", Theme {
        face: 0xd4c8b0, light: 0xe8dfcc, highlight: 0xfffaf0, shadow: 0x8a7a5c, dark: 0x2a2010, text: 0x1a1408,
        window: 0xfffdf8, active_title: (0x8c4a12, 0xcc7722), inactive_title: (0x9a8c76, 0xbfb29c),
        title_text: 0xffffff, selection: 0xcc7722, selection_text: 0xffffff, desktop: 0x5e6b4a,
    }),
    ("Lilac", Theme {
        face: 0xc8c0d8, light: 0xdcd6e8, highlight: 0xffffff, shadow: 0x7c7090, dark: 0x101018, text: 0x000000,
        window: 0xffffff, active_title: (0x503080, 0x9070c0), inactive_title: (0x8a8496, 0xb6b0c2),
        title_text: 0xffffff, selection: 0x6040a0, selection_text: 0xffffff, desktop: 0x404070,
    }),
    ("Slate", Theme {
        face: 0xb4bcc4, light: 0xd0d6dc, highlight: 0xffffff, shadow: 0x6a7480, dark: 0x101418, text: 0x000000,
        window: 0xffffff, active_title: (0x2a4a68, 0x5a88b0), inactive_title: (0x7c848c, 0xa8b0b8),
        title_text: 0xffffff, selection: 0x2a5a88, selection_text: 0xffffff, desktop: 0x3a4a5a,
    }),
    ("High contrast", Theme {
        face: 0x000000, light: 0x808080, highlight: 0xffffff, shadow: 0x808080, dark: 0xffffff, text: 0xffffff,
        window: 0x000000, active_title: (0x800080, 0x800080), inactive_title: (0x008000, 0x008000),
        title_text: 0xffffff, selection: 0x800080, selection_text: 0xffffff, desktop: 0x000000,
    }),
];

pub fn theme(i: usize) -> Theme {
    THEMES.get(i).map(|t| t.1).unwrap_or(THEMES[0].1)
}

/// A drawing target.
pub struct Canvas<'a> {
    pub buf: &'a mut [u32],
    pub width: i32,
    pub height: i32,
    pub stride: i32,
    clip: Rect,
}

impl<'a> Canvas<'a> {
    pub fn new(buf: &'a mut [u32], width: i32, height: i32, stride: i32) -> Canvas<'a> {
        Canvas { buf, width, height, stride, clip: Rect::new(0, 0, width, height) }
    }

    /// Build a canvas from a raw pointer (shared window buffers).
    ///
    /// # Safety
    /// `ptr` must point to `stride * height` valid pixels.
    pub unsafe fn from_raw(ptr: *mut u32, width: i32, height: i32, stride: i32) -> Canvas<'a> {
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
    pub fn get(&self, x: i32, y: i32) -> u32 {
        if x < 0 || y < 0 || x >= self.width || y >= self.height {
            return 0;
        }
        self.buf[(y * self.stride + x) as usize]
    }

    #[inline]
    pub fn put(&mut self, x: i32, y: i32, c: u32) {
        if self.clip.contains(x, y) {
            self.buf[(y * self.stride + x) as usize] = c;
        }
    }

    pub fn fill_rect(&mut self, r: Rect, c: u32) {
        let r = r.intersect(&self.clip);
        if r.is_empty() {
            return;
        }
        for y in r.y..r.bottom() {
            let o = (y * self.stride + r.x) as usize;
            self.buf[o..o + r.w as usize].fill(c);
        }
    }

    pub fn clear(&mut self, c: u32) {
        let b = self.bounds();
        self.fill_rect(b, c);
    }

    pub fn hline(&mut self, x: i32, y: i32, w: i32, c: u32) {
        self.fill_rect(Rect::new(x, y, w, 1), c);
    }

    pub fn vline(&mut self, x: i32, y: i32, h: i32, c: u32) {
        self.fill_rect(Rect::new(x, y, 1, h), c);
    }

    pub fn rect(&mut self, r: Rect, c: u32) {
        self.hline(r.x, r.y, r.w, c);
        self.hline(r.x, r.bottom() - 1, r.w, c);
        self.vline(r.x, r.y, r.h, c);
        self.vline(r.right() - 1, r.y, r.h, c);
    }

    /// Bresenham line with integer thickness.
    pub fn line(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, c: u32, thick: i32) {
        let (mut x, mut y) = (x0, y0);
        let dx = (x1 - x0).abs();
        let dy = -(y1 - y0).abs();
        let sx = if x0 < x1 { 1 } else { -1 };
        let sy = if y0 < y1 { 1 } else { -1 };
        let mut err = dx + dy;
        let t = thick.max(1);
        loop {
            if t == 1 {
                self.put(x, y, c);
            } else {
                self.fill_rect(Rect::new(x - t / 2, y - t / 2, t, t), c);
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

    pub fn ellipse(&mut self, r: Rect, c: u32, filled: bool) {
        if r.w <= 0 || r.h <= 0 {
            return;
        }
        let a = r.w as i64;
        let b = r.h as i64;
        for yy in 0..r.h {
            // solve x for row yy (centre-based, scaled by 2 to stay integral)
            let py = 2 * yy as i64 + 1 - b;
            let v = b * b - py * py;
            if v < 0 {
                continue;
            }
            let half = (a * isqrt((v) as u64) as i64) / (2 * b);
            let cx = r.x as i64 + a / 2;
            let x0 = (cx - half) as i32;
            let x1 = (cx + half) as i32;
            if filled {
                self.hline(x0, r.y + yy, x1 - x0 + 1, c);
            } else {
                self.put(x0, r.y + yy, c);
                self.put(x1, r.y + yy, c);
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
                self.put(r.x + xx, (cy - half) as i32, c);
                self.put(r.x + xx, (cy + half) as i32, c);
            }
        }
    }

    /// Flood fill (4-connected), used by Paint.
    pub fn flood_fill(&mut self, x: i32, y: i32, c: u32, stack: &mut alloc_free::Stack) {
        let target = self.get(x, y);
        if target == c || !self.clip.contains(x, y) {
            return;
        }
        stack.clear();
        stack.push((x, y));
        while let Some((x, y)) = stack.pop() {
            if !self.clip.contains(x, y) || self.get(x, y) != target {
                continue;
            }
            // scan left/right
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
                    stack.push((xx, y - 1));
                }
                if y + 1 < self.clip.bottom() && self.get(xx, y + 1) == target {
                    stack.push((xx, y + 1));
                }
            }
        }
    }

    /// Horizontal gradient.
    pub fn gradient_h(&mut self, r: Rect, a: u32, b: u32) {
        let w = r.w.max(1);
        for i in 0..r.w {
            let t = (i * 255 / w) as u32;
            self.vline(r.x + i, r.y, r.h, color::mix(a, b, t));
        }
    }

    /// Win95 raised 3D border (buttons, windows).
    pub fn bevel_raised(&mut self, r: Rect, t: &Theme) {
        self.hline(r.x, r.y, r.w - 1, t.highlight);
        self.vline(r.x, r.y, r.h - 1, t.highlight);
        self.hline(r.x + 1, r.y + 1, r.w - 3, t.light);
        self.vline(r.x + 1, r.y + 1, r.h - 3, t.light);
        self.hline(r.x, r.bottom() - 1, r.w, t.dark);
        self.vline(r.right() - 1, r.y, r.h, t.dark);
        self.hline(r.x + 1, r.bottom() - 2, r.w - 2, t.shadow);
        self.vline(r.right() - 2, r.y + 1, r.h - 2, t.shadow);
    }

    /// Win95 sunken 3D border (text boxes, pressed buttons).
    pub fn bevel_sunken(&mut self, r: Rect, t: &Theme) {
        self.hline(r.x, r.y, r.w - 1, t.shadow);
        self.vline(r.x, r.y, r.h - 1, t.shadow);
        self.hline(r.x + 1, r.y + 1, r.w - 3, t.dark);
        self.vline(r.x + 1, r.y + 1, r.h - 3, t.dark);
        self.hline(r.x, r.bottom() - 1, r.w, t.highlight);
        self.vline(r.right() - 1, r.y, r.h, t.highlight);
        self.hline(r.x + 1, r.bottom() - 2, r.w - 2, t.light);
        self.vline(r.right() - 2, r.y + 1, r.h - 2, t.light);
    }

    /// Thin 1px sunken edge (status bars).
    pub fn bevel_thin(&mut self, r: Rect, t: &Theme, sunken: bool) {
        let (tl, br) = if sunken { (t.shadow, t.highlight) } else { (t.highlight, t.shadow) };
        self.hline(r.x, r.y, r.w, tl);
        self.vline(r.x, r.y, r.h, tl);
        self.hline(r.x, r.bottom() - 1, r.w, br);
        self.vline(r.right() - 1, r.y, r.h, br);
    }

    /// Dotted focus rectangle.
    pub fn focus_rect(&mut self, r: Rect, c: u32) {
        for x in (r.x..r.right()).step_by(2) {
            self.put(x, r.y, c);
            self.put(x, r.bottom() - 1, c);
        }
        for y in (r.y..r.bottom()).step_by(2) {
            self.put(r.x, y, c);
            self.put(r.right() - 1, y, c);
        }
    }

    /// Copy opaque pixels from `src` (stride `sstride`) to (dx, dy).
    pub fn blit(&mut self, src: &[u32], sw: i32, sh: i32, sstride: i32, dx: i32, dy: i32) {
        let dst = Rect::new(dx, dy, sw, sh).intersect(&self.clip);
        if dst.is_empty() {
            return;
        }
        for y in dst.y..dst.bottom() {
            let sy = y - dy;
            let so = (sy * sstride + (dst.x - dx)) as usize;
            let d = (y * self.stride + dst.x) as usize;
            self.buf[d..d + dst.w as usize].copy_from_slice(&src[so..so + dst.w as usize]);
        }
    }

    /// Blit 0xAARRGGBB pixels with alpha blending.
    pub fn blit_alpha(&mut self, src: &[u32], sw: i32, sh: i32, sstride: i32, dx: i32, dy: i32) {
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

    /// Draw an 8-bit coverage mask (font glyphs) in colour `c`.
    pub fn draw_mask(&mut self, mask: &[u8], mw: i32, mh: i32, dx: i32, dy: i32, c: u32) {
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
                *p = if a >= 250 { c } else { color::mix(*p, c, a) };
            }
        }
    }

    /// Scaled blit (nearest neighbour), used for thumbnails / zoom.
    pub fn blit_scaled(&mut self, src: &[u32], sw: i32, sh: i32, dst: Rect, alpha: bool) {
        if sw <= 0 || sh <= 0 || dst.is_empty() {
            return;
        }
        let r = dst.intersect(&self.clip);
        for y in r.y..r.bottom() {
            let sy = ((y - dst.y) as i64 * sh as i64 / dst.h as i64) as i32;
            for x in r.x..r.right() {
                let sx = ((x - dst.x) as i64 * sw as i64 / dst.w as i64) as i32;
                let p = src[(sy * sw + sx) as usize];
                let d = &mut self.buf[(y * self.stride + x) as usize];
                *d = if alpha { blend_px(*d, p) } else { p & 0xffffff };
            }
        }
    }

    /// Fill with a checkerboard dither (used for disabled / drag outlines).
    pub fn dither(&mut self, r: Rect, c: u32) {
        let r = r.intersect(&self.clip);
        for y in r.y..r.bottom() {
            let mut x = r.x + ((y + r.x) & 1);
            while x < r.right() {
                self.buf[(y * self.stride + x) as usize] = c;
                x += 2;
            }
        }
    }

    /// XOR-invert a rectangle outline (rubber band).
    pub fn invert_outline(&mut self, r: Rect, thick: i32) {
        for t in 0..thick {
            let rr = Rect::new(r.x + t, r.y + t, r.w - 2 * t, r.h - 2 * t);
            for x in rr.x..rr.right() {
                self.inv(x, rr.y);
                self.inv(x, rr.bottom() - 1);
            }
            for y in rr.y + 1..rr.bottom() - 1 {
                self.inv(rr.x, y);
                self.inv(rr.right() - 1, y);
            }
        }
    }

    fn inv(&mut self, x: i32, y: i32) {
        if self.clip.contains(x, y) {
            let p = &mut self.buf[(y * self.stride + x) as usize];
            *p ^= 0xffffff;
        }
    }
}

fn isqrt(v: u64) -> u64 {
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

/// Blend a row of ARGB source pixels over XRGB destination pixels.
#[inline]
pub fn blend_row(dst: &mut [u32], src: &[u32]) {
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

#[inline]
pub fn blend_px(d: u32, s: u32) -> u32 {
    let a = s >> 24;
    if a == 255 {
        return s & 0xffffff;
    }
    if a == 0 {
        return d;
    }
    let ia = 255 - a;
    let rb = ((s & 0xff00ff) * a + (d & 0xff00ff) * ia + 0x800080) >> 8 & 0xff00ff;
    let g = ((s & 0x00ff00) * a + (d & 0x00ff00) * ia + 0x008000) >> 8 & 0x00ff00;
    rb | g
}

pub fn blend_row_scalar(dst: &mut [u32], src: &[u32]) {
    for (d, &s) in dst.iter_mut().zip(src) {
        *d = blend_px(*d, s);
    }
}

#[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
mod simd_x86 {
    use core::arch::x86_64::*;

    /// 4 pixels at a time with SSE2: unpack to 16-bit lanes, multiply, pack.
    pub fn blend_row(dst: &mut [u32], src: &[u32]) {
        let n = dst.len().min(src.len());
        let mut i = 0;
        unsafe {
            let zero = _mm_setzero_si128();
            let c255 = _mm_set1_epi16(255);
            let round = _mm_set1_epi16(128);
            while i + 4 <= n {
                let s = _mm_loadu_si128(src.as_ptr().add(i) as *const __m128i);
                let d = _mm_loadu_si128(dst.as_ptr().add(i) as *const __m128i);
                let slo = _mm_unpacklo_epi8(s, zero);
                let shi = _mm_unpackhi_epi8(s, zero);
                let dlo = _mm_unpacklo_epi8(d, zero);
                let dhi = _mm_unpackhi_epi8(d, zero);
                // lanes are B G R A B G R A: broadcast lane 3 / 7 (alpha)
                let alo = _mm_shufflehi_epi16(_mm_shufflelo_epi16(slo, 0xff), 0xff);
                let ahi = _mm_shufflehi_epi16(_mm_shufflelo_epi16(shi, 0xff), 0xff);
                let rlo = _mm_add_epi16(_mm_add_epi16(_mm_mullo_epi16(slo, alo), _mm_mullo_epi16(dlo, _mm_sub_epi16(c255, alo))), round);
                let rhi = _mm_add_epi16(_mm_add_epi16(_mm_mullo_epi16(shi, ahi), _mm_mullo_epi16(dhi, _mm_sub_epi16(c255, ahi))), round);
                // divide by 256 (close to /255 with the rounding term)
                let rlo = _mm_srli_epi16(rlo, 8);
                let rhi = _mm_srli_epi16(rhi, 8);
                let r = _mm_packus_epi16(rlo, rhi);
                let r = _mm_and_si128(r, _mm_set1_epi32(0x00ff_ffff));
                _mm_storeu_si128(dst.as_mut_ptr().add(i) as *mut __m128i, r);
                i += 4;
            }
        }
        super::blend_row_scalar(&mut dst[i..n], &src[i..n]);
    }
}

#[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
mod simd_neon {
    use core::arch::aarch64::*;

    /// 4 pixels at a time with NEON (de-interleaved byte lanes).
    pub fn blend_row(dst: &mut [u32], src: &[u32]) {
        let n = dst.len().min(src.len());
        let mut i = 0;
        unsafe {
            while i + 8 <= n {
                // vld4 splits B,G,R,A byte planes for 8 pixels.
                let s = vld4_u8(src.as_ptr().add(i) as *const u8);
                let d = vld4_u8(dst.as_ptr().add(i) as *const u8);
                let a = s.3;
                let ia = vmvn_u8(a);
                let mixc = |sc: uint8x8_t, dc: uint8x8_t| -> uint8x8_t {
                    let t = vmlal_u8(vmull_u8(sc, a), dc, ia);
                    vrshrn_n_u16(vsraq_n_u16(t, t, 8), 8)
                };
                let out = uint8x8x4_t(mixc(s.0, d.0), mixc(s.1, d.1), mixc(s.2, d.2), vdup_n_u8(0));
                vst4_u8(dst.as_mut_ptr().add(i) as *mut u8, out);
                i += 8;
            }
        }
        super::blend_row_scalar(&mut dst[i..n], &src[i..n]);
    }
}

/// Fixed-capacity stack for flood fill without depending on `alloc` here.
pub mod alloc_free {
    pub struct Stack {
        data: &'static mut [(i32, i32)],
        len: usize,
    }
    impl Stack {
        pub fn new(storage: &'static mut [(i32, i32)]) -> Stack {
            Stack { data: storage, len: 0 }
        }
        pub fn clear(&mut self) {
            self.len = 0;
        }
        pub fn push(&mut self, v: (i32, i32)) {
            if self.len < self.data.len() {
                self.data[self.len] = v;
                self.len += 1;
            }
        }
        pub fn pop(&mut self) -> Option<(i32, i32)> {
            if self.len == 0 {
                None
            } else {
                self.len -= 1;
                Some(self.data[self.len])
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn blend_matches_scalar() {
        let src: [u32; 9] = [0x80ff0000, 0xff00ff00, 0x000000ff, 0x40123456, 0xc0abcdef, 0x01ffffff, 0xfe000000, 0x7f7f7f7f, 0x80808080];
        let mut a = [0x00336699u32; 9];
        let mut b = a;
        blend_row(&mut a, &src);
        blend_row_scalar(&mut b, &src);
        for i in 0..9 {
            for sh in [0, 8, 16] {
                let x = ((a[i] >> sh) & 0xff) as i32;
                let y = ((b[i] >> sh) & 0xff) as i32;
                assert!((x - y).abs() <= 2, "px {} {:x} {:x}", i, a[i], b[i]);
            }
        }
    }
    #[test]
    fn fill_and_clip() {
        let mut buf = [0u32; 100];
        let mut c = Canvas::new(&mut buf, 10, 10, 10);
        c.set_clip(Rect::new(2, 2, 3, 3));
        c.fill_rect(Rect::new(0, 0, 10, 10), 1);
        assert_eq!(buf.iter().filter(|&&p| p == 1).count(), 9);
    }
}
