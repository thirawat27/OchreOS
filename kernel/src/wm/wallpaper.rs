//! Procedural wallpapers rendered at 16 bits per channel, and the blurred
//! "glass" backdrop derived from them.

use alloc::vec;
use alloc::vec::Vec;

use gfx::{Px, color};

/// sin(i * 2π / 1024) * 32767
fn sin_t(i: i64) -> i64 {
    // Bhaskara-style approximation on the first half wave (integer only).
    let i = i.rem_euclid(1024);
    let (x, sign) = if i < 512 { (i, 1) } else { (i - 512, -1) };
    // x in 0..512 represents 0..π: 4x(π−x) / (5π² − 4x(π−x)) * 16/... use 16x(512−x)/(5*512²−4x(512−x))
    let p = x * (512 - x);
    let v = 16 * p * 32767 / (5 * 512 * 512 - 4 * p);
    sign * v
}

/// sin with 1/16-step resolution (linear interpolation between table steps).
fn interp_sin(i16: i64) -> i64 {
    let i = i16.div_euclid(16);
    let f = i16.rem_euclid(16);
    let a = sin_t(i);
    let b = sin_t(i + 1);
    a + (b - a) * f / 16
}

fn lerp_px(a: u32, b: u32, t: u32) -> Px {
    color::mix(color::hex(a), color::hex(b), t)
}

/// 4-stop vertical gradient.
fn sky(y: i32, h: i32, stops: &[u32; 4]) -> Px {
    let t = (y.max(0) as u64 * 3 * 65535 / h.max(1) as u64) as u32;
    let seg = (t / 65535).min(2) as usize;
    let f = t - seg as u32 * 65535;
    lerp_px(stops[seg], stops[seg + 1], f.min(65535))
}

/// Render wallpaper `kind` into a w*h buffer.
pub fn render(kind: i64, w: i32, h: i32) -> Vec<Px> {
    let mut buf = vec![0u64; (w * h) as usize];
    let (stops, dunes, sun): ([u32; 4], [u32; 4], u32) = match kind {
        1 => ([0x0b1026, 0x1c1d4a, 0x4b2a5e, 0x9a4d4f], [0x5a2d4f, 0x3d2145, 0x26173a, 0x150f26], 0xffd9a0),
        2 => ([0x061a1f, 0x0d3b45, 0x1f7a73, 0x7fd1a8], [0x184c52, 0x0f343d, 0x0a242c, 0x06161c], 0xd8fff0),
        3 => ([0xe9e4dc, 0xe4ded5, 0xdcd5cb, 0xd2cabf], [0xcfc6ba, 0xc5bbae, 0xbab0a2, 0xafa496], 0xffffff),
        _ => ([0xfbefd9, 0xf7d2a6, 0xeea56a, 0xd9822b], [0xd27a35, 0xb45c2a, 0x8f4426, 0x5c2a23], 0xfff6e0),
    };
    let sun_x = w * 7 / 10;
    let sun_y = h * 3 / 10;
    let sun_r = h / 9;
    for y in 0..h {
        let base = sky(y, h, &stops);
        for x in 0..w {
            buf[(y * w + x) as usize] = base;
        }
    }
    // Sun / moon glow
    if kind != 3 {
        for y in (sun_y - sun_r * 4).max(0)..(sun_y + sun_r * 4).min(h) {
            for x in (sun_x - sun_r * 4).max(0)..(sun_x + sun_r * 4).min(w) {
                let dx = (x - sun_x) as i64;
                let dy = (y - sun_y) as i64;
                let d = gfx::isqrt((dx * dx + dy * dy) as u64) as i64;
                let r = sun_r as i64;
                let a = if d <= r { 60000 } else if d < r * 4 { (60000 * (r * 4 - d) / (r * 3)) * (r * 4 - d) / (r * 3) / 3 } else { 0 };
                if a > 0 {
                    let p = &mut buf[(y * w + x) as usize];
                    let edge = if d <= r && d > r - 2 { 65535 - ((d - (r - 2)) as u32 * 20000) } else { 65535 };
                    *p = gfx::blend_px(*p, color::alpha16(color::hex(sun), (a as u32 * edge / 65535) as u16));
                }
            }
        }
    }
    // Layered dunes (back to front)
    for (layer, &col) in dunes.iter().enumerate() {
        let l = layer as i64;
        let base_y = h as i64 * (52 + l * 11) / 100;
        let amp1 = h as i64 * (6 - l) / 100;
        let amp2 = h as i64 * 3 / 100;
        let f1 = 2 + l;
        let f2 = 5 + 2 * l;
        let ph = l * 173;
        let top = color::hex(col);
        let bottom = color::darken(top, 9000);
        for x in 0..w {
            let xi = x as i64 * 1024 / w as i64;
            // crest height in 1/256 pixel (sub-pixel x for smoothness)
            let xs = (x as i64 * 1024 * 16 / w as i64) as i64; // 1/16 of a table step
            let s1 = interp_sin(xs * f1 / 2 + ph * 16);
            let s2 = interp_sin(xs * f2 / 2 + ph * 3 * 16);
            let yf = (base_y * 256) + amp1 * 256 * s1 / 32767 + amp2 * 256 * s2 / 32767;
            let yf = yf.max(0);
            let y0 = (yf >> 8) as i32;
            let _ = xi;
            for y in y0..h {
                let t = ((y - y0) as u32 * 65535 / (h - y0).max(1) as u32).min(65535);
                let mut c = color::mix(top, bottom, t);
                if y == y0 {
                    let frac = (255 - (yf & 0xff)) as u32;
                    c = color::alpha16(c, (frac * 255) as u16);
                }
                let p = &mut buf[(y * w + x) as usize];
                *p = gfx::blend_px(*p, c);
            }
        }
    }
    // Opaque everything.
    for p in buf.iter_mut() {
        *p |= color::OPAQUE;
    }
    buf
}

/// Downsample 4x, blur, and upsample: a cheap large-radius blur.
pub fn blurred(src: &[Px], w: i32, h: i32) -> Vec<Px> {
    let (sw, sh) = ((w / 4).max(1) as usize, (h / 4).max(1) as usize);
    let mut small = vec![0u64; sw * sh];
    for y in 0..sh {
        for x in 0..sw {
            let mut acc = [0u64; 4];
            for dy in 0..4 {
                for dx in 0..4 {
                    let p = src[(y * 4 + dy) * w as usize + x * 4 + dx];
                    for (k, a) in acc.iter_mut().enumerate() {
                        *a += (p >> (k * 16)) & 0xffff;
                    }
                }
            }
            small[y * sw + x] = acc.iter().enumerate().fold(0u64, |v, (k, a)| v | ((a / 16) << (k * 16)));
        }
    }
    let mut tmp = vec![0u64; sw * sh];
    gfx::blur(&mut small, &mut tmp, sw, sh, 5);
    let mut out = vec![0u64; (w * h) as usize];
    let mut c = gfx::Canvas::new(&mut out, w, h, w);
    c.blit_scaled(&small, sw as i32, sh as i32, gfx::Rect::new(0, 0, w, h), false);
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
