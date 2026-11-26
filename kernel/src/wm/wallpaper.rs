//! Wallpapers: procedural ones come from `gfx::wallpaper`; pictures are
//! scaled here.

use alloc::vec;
use alloc::vec::Vec;

use gfx::{Px, color};

pub use gfx::wallpaper::{blurred, render};

/// Scale an 8-bit ARGB image to cover the screen (centre crop).
pub fn from_image(img: &image::Image, w: i32, h: i32) -> Vec<Px> {
    let iw = img.width as i64;
    let ih = img.height as i64;
    let mut out = vec![0u64; (w * h) as usize];
    // cover: scale = max(w/iw, h/ih)
    let (sw, sh) = if (w as i64) * ih > (h as i64) * iw { (w as i64, ih * w as i64 / iw) } else { (iw * h as i64 / ih, h as i64) };
    let ox = (sw - w as i64) / 2;
    let oy = (sh - h as i64) / 2;
    for y in 0..h {
        let sy = ((y as i64 + oy) * ih / sh).clamp(0, ih - 1);
        for x in 0..w {
            let sx = ((x as i64 + ox) * iw / sw).clamp(0, iw - 1);
            out[(y * w + x) as usize] = color::argb8(img.pixels[(sy * iw + sx) as usize]) | color::OPAQUE;
        }
    }
    out
}
