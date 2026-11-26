//! Image resampling for [`Image::scaled`](crate::Image::scaled).
//!
//! The filter is separable. Along an axis that shrinks, every output pixel
//! is the exact area-weighted average of the source pixels it covers (a box
//! filter); along an axis that grows, it is a linear interpolation between
//! the two nearest source pixel centres. All arithmetic is integer-only so
//! the code behaves identically with and without an FPU.

use alloc::vec;
use alloc::vec::Vec;

use crate::Image;

/// Filter taps for one output coordinate: source indices `start..start+len`
/// weighted by `weights[offset..offset+len]`, which sum to `total`.
struct Tap {
    start: usize,
    offset: usize,
    len: usize,
}

/// Precomputed taps for resampling `src` samples to `dst` samples.
struct Kernel {
    taps: Vec<Tap>,
    weights: Vec<u64>,
    total: u64,
}

impl Kernel {
    fn new(src: usize, dst: usize) -> Self {
        let mut taps = Vec::with_capacity(dst);
        let mut weights = Vec::new();
        let (s, d) = (src as u64, dst as u64);
        let total;
        if src > dst {
            // Box filter. In units of 1/dst source pixels, output `i` covers
            // [i*src, (i+1)*src) and source pixel `j` covers [j*dst, (j+1)*dst).
            total = s;
            for i in 0..d {
                let (lo, hi) = (i * s, (i + 1) * s);
                let first = lo / d;
                let last = (hi - 1) / d;
                let offset = weights.len();
                for j in first..=last {
                    let overlap = hi.min((j + 1) * d) - lo.max(j * d);
                    weights.push(overlap);
                }
                taps.push(Tap {
                    start: first as usize,
                    offset,
                    len: (last - first + 1) as usize,
                });
            }
        } else {
            // Bilinear. The centre of output `i` maps to source coordinate
            // ((2i+1)*src - dst) / (2*dst), measured from pixel centres.
            total = 2 * d;
            for i in 0..d {
                let pos = ((2 * i + 1) * s).saturating_sub(d);
                let j = (pos / total).min(s - 1);
                let frac = if j == s - 1 { 0 } else { pos % total };
                let offset = weights.len();
                weights.push(total - frac);
                let len = if frac > 0 {
                    weights.push(frac);
                    2
                } else {
                    1
                };
                taps.push(Tap {
                    start: j as usize,
                    offset,
                    len,
                });
            }
        }
        Kernel {
            taps,
            weights,
            total,
        }
    }

    /// Resamples `count` interleaved 4-channel samples spaced `step` apart in
    /// `src` into `dst` (spaced `dst_step` apart).
    #[inline]
    fn apply(&self, src: &[[u16; 4]], step: usize, dst: &mut [[u16; 4]], dst_step: usize) {
        let half = self.total / 2;
        for (i, tap) in self.taps.iter().enumerate() {
            let mut acc = [0u64; 4];
            let weights = &self.weights[tap.offset..tap.offset + tap.len];
            for (k, &wt) in weights.iter().enumerate() {
                let px = src[(tap.start + k) * step];
                for c in 0..4 {
                    acc[c] += u64::from(px[c]) * wt;
                }
            }
            dst[i * dst_step] = acc.map(|v| ((v + half) / self.total) as u16);
        }
    }
}

/// Converts a pixel to premultiplied channels scaled to 0..=65025:
/// `[a*255, r*a, g*a, b*a]`.
#[inline]
fn premultiply(px: u32) -> [u16; 4] {
    let a = (px >> 24) as u16;
    let ch = |shift: u32| ((px >> shift) & 0xFF) as u16 * a;
    [a * 255, ch(16), ch(8), ch(0)]
}

/// Inverse of [`premultiply`], with rounding.
#[inline]
fn unpremultiply(p: [u16; 4]) -> u32 {
    let pa = u32::from(p[0]);
    if pa == 0 {
        return 0;
    }
    let a = (pa + 127) / 255;
    let ch = |v: u16| ((u32::from(v) * 255 + pa / 2) / pa).min(255);
    a << 24 | ch(p[1]) << 16 | ch(p[2]) << 8 | ch(p[3])
}

/// Implementation of [`Image::scaled`].
pub(crate) fn scale(img: &Image, w: u32, h: u32) -> Image {
    let (dw, dh) = (w as usize, h as usize);
    let (sw, sh) = (img.width as usize, img.height as usize);
    if dw == 0 || dh == 0 {
        return Image {
            width: w,
            height: h,
            pixels: Vec::new(),
        };
    }
    if sw == 0 || sh == 0 || img.pixels.len() < sw * sh {
        return Image {
            width: w,
            height: h,
            pixels: vec![0; dw * dh],
        };
    }
    if (sw, sh) == (dw, dh) {
        return img.clone();
    }

    let src: Vec<[u16; 4]> = img.pixels[..sw * sh]
        .iter()
        .map(|&p| premultiply(p))
        .collect();

    // Horizontal pass: sh rows of dw samples.
    let horiz = Kernel::new(sw, dw);
    let mut mid = vec![[0u16; 4]; dw * sh];
    for y in 0..sh {
        horiz.apply(
            &src[y * sw..(y + 1) * sw],
            1,
            &mut mid[y * dw..(y + 1) * dw],
            1,
        );
    }
    drop(src);

    // Vertical pass: dw columns of dh samples.
    let vert = Kernel::new(sh, dh);
    let mut out = vec![[0u16; 4]; dw * dh];
    for x in 0..dw {
        vert.apply(&mid[x..], dw, &mut out[x..], dw);
    }

    Image {
        width: w,
        height: h,
        pixels: out.into_iter().map(unpremultiply).collect(),
    }
}
