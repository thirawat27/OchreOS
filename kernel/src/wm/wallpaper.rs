//! Wallpapers: procedural ones come from `gfx::wallpaper`; pictures are
//! scaled here.

use alloc::vec;
use alloc::vec::Vec;

use gfx::{Px, color};

pub use gfx::wallpaper::{blurred, render};

/// File name of a built-in wallpaper in /sys/wallpapers (None for custom).
pub fn file_for(kind: i64) -> Option<alloc::string::String> {
    gfx::wallpaper::NAMES.get(kind as usize).map(|n| alloc::format!("/sys/wallpapers/{}.png", n.to_ascii_lowercase()))
}

/// Scale 64-bit pixels to cover a w*h screen (centre crop, bilinear).
pub fn cover64(src: &[Px], sw: i32, sh: i32, w: i32, h: i32) -> Vec<Px> {
    let mut out = vec![0u64; (w * h) as usize];
    if sw <= 0 || sh <= 0 {
        return out;
    }
    // scale = max(w/sw, h/sh); visible source window (cx, cy, cw, ch) in 1/256 px
    let (cw, ch) = if (w as i64) * (sh as i64) > (h as i64) * (sw as i64) {
        (sw as i64 * 256, sw as i64 * 256 * h as i64 / w as i64)
    } else {
        (sh as i64 * 256 * w as i64 / h as i64, sh as i64 * 256)
    };
    let cx = (sw as i64 * 256 - cw) / 2;
    let cy = (sh as i64 * 256 - ch) / 2;
    for y in 0..h {
        let fy = (cy + (y as i64 * 2 + 1) * ch / (2 * h as i64) - 128).clamp(0, (sh as i64 - 1) * 256);
        let y0 = (fy >> 8) as i32;
        let y1 = (y0 + 1).min(sh - 1);
        let ty = (fy & 0xff) as u32 * 257;
        for x in 0..w {
            let fx = (cx + (x as i64 * 2 + 1) * cw / (2 * w as i64) - 128).clamp(0, (sw as i64 - 1) * 256);
            let x0 = (fx >> 8) as i32;
            let x1 = (x0 + 1).min(sw - 1);
            let tx = (fx & 0xff) as u32 * 257;
            let top = color::mix(src[(y0 * sw + x0) as usize], src[(y0 * sw + x1) as usize], tx);
            let bot = color::mix(src[(y1 * sw + x0) as usize], src[(y1 * sw + x1) as usize], tx);
            out[(y * w + x) as usize] = color::mix(top, bot, ty) | color::OPAQUE;
        }
    }
    out
}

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
