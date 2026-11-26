//! Procedural wallpapers rendered at 16 bits per channel, and the blurred
//! "glass" backdrop derived from them. Shared by the window server and the
//! Settings app (for thumbnails).

use alloc::vec;
use alloc::vec::Vec;

use crate::{Px, color};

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

/// Names of the built-in wallpapers, by `config::WALLPAPER` value.
pub const NAMES: [&str; 6] = ["Dunes", "Night", "Aurora", "Plain", "Bloom", "Glow"];

/// Render wallpaper `kind` into a w*h buffer.
pub fn render(kind: i64, w: i32, h: i32) -> Vec<Px> {
    if kind == 4 || kind == 5 {
        return mesh(kind, w, h);
    }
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
                let d = crate::isqrt((dx * dx + dy * dy) as u64) as i64;
                let r = sun_r as i64;
                let a = if d <= r {
                    60000
                } else if d < r * 4 {
                    (60000 * (r * 4 - d) / (r * 3)) * (r * 4 - d) / (r * 3) / 3
                } else {
                    0
                };
                if a > 0 {
                    let p = &mut buf[(y * w + x) as usize];
                    let edge = if d <= r && d > r - 2 { 65535 - ((d - (r - 2)) as u32 * 20000) } else { 65535 };
                    *p = crate::blend_px(*p, color::alpha16(color::hex(sun), (a as u32 * edge / 65535) as u16));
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
            let xs = x as i64 * 1024 * 16 / w as i64; // 1/16 of a table step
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
                *p = crate::blend_px(*p, c);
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
    crate::blur(&mut small, &mut tmp, sw, sh, 5);
    let mut out = vec![0u64; (w * h) as usize];
    let mut c = crate::Canvas::new(&mut out, w, h, w);
    c.blit_scaled(&small, sw as i32, sh as i32, crate::Rect::new(0, 0, w, h), false);
    out
}

/// Abstract "mesh gradient" wallpapers: large soft colour fields blended
/// over a base, plus (for Bloom) translucent petal shapes with light edges.
fn mesh(kind: i64, w: i32, h: i32) -> Vec<Px> {
    let mut buf = vec![0u64; (w * h) as usize];
    // (x%, y%, radius% of diagonal, colour)
    let (base, blobs): (u32, &[(i32, i32, i32, u32)]) = if kind == 4 {
        (0x10142e, &[(18, 20, 55, 0x3b5bdb), (82, 18, 45, 0xd6457a), (65, 85, 60, 0x7048e8), (10, 90, 40, 0x0ca5b0), (50, 45, 30, 0xf08c4a)])
    } else {
        (0xf4efe9, &[(15, 15, 50, 0xffd8a8), (85, 25, 45, 0xa5d8ff), (70, 90, 55, 0xffc9de), (20, 85, 45, 0xd0bfff), (50, 50, 30, 0xfff3bf)])
    };
    let diag = crate::isqrt((w as u64 * w as u64) + (h as u64 * h as u64)) as i64;
    let basepx = color::hex(base);
    for p in buf.iter_mut() {
        *p = basepx;
    }
    // Each field contributes with a smooth falloff (1 - d²/r²)², evaluated on
    // a coarse grid and interpolated for speed.
    const STEP: i32 = 8;
    let gw = (w + STEP - 1) / STEP + 1;
    let gh = (h + STEP - 1) / STEP + 1;
    let mut grid = vec![[0u64; 3]; (gw * gh) as usize];
    for gy in 0..gh {
        for gx in 0..gw {
            let (x, y) = ((gx * STEP) as i64, (gy * STEP) as i64);
            let mut acc = [color::r(basepx) as u64 * 65535, color::g(basepx) as u64 * 65535, color::b(basepx) as u64 * 65535];
            let mut wsum: u64 = 65535;
            for &(bx, by, br, col) in blobs {
                let cx = w as i64 * bx as i64 / 100;
                let cy = h as i64 * by as i64 / 100;
                let r = diag * br as i64 / 100;
                let d2 = (x - cx) * (x - cx) + (y - cy) * (y - cy);
                if d2 >= r * r {
                    continue;
                }
                let f = 65535 - (d2 * 65535 / (r * r)) as u64; // 1 - d²/r²
                let wgt = f * f / 65535 * 3;
                let c = color::hex(col);
                acc[0] += color::r(c) as u64 * wgt;
                acc[1] += color::g(c) as u64 * wgt;
                acc[2] += color::b(c) as u64 * wgt;
                wsum += wgt;
            }
            grid[(gy * gw + gx) as usize] = [acc[0] / wsum, acc[1] / wsum, acc[2] / wsum];
        }
    }
    for y in 0..h {
        let gy = y / STEP;
        let fy = ((y % STEP) * 65536 / STEP) as u64;
        for x in 0..w {
            let gx = x / STEP;
            let fx = ((x % STEP) * 65536 / STEP) as u64;
            let g = |ix: i32, iy: i32| grid[(iy * gw + ix) as usize];
            let (a, b, c, d) = (g(gx, gy), g(gx + 1, gy), g(gx, gy + 1), g(gx + 1, gy + 1));
            let mut ch = [0u64; 3];
            for k in 0..3 {
                let top = a[k] * (65536 - fx) + b[k] * fx;
                let bot = c[k] * (65536 - fx) + d[k] * fx;
                ch[k] = ((top >> 16) * (65536 - fy) + (bot >> 16) * fy) >> 16;
            }
            buf[(y * w + x) as usize] = color::OPAQUE | ch[0].min(65535) << 32 | ch[1].min(65535) << 16 | ch[2].min(65535);
        }
    }
    if kind == 4 {
        // Petals: rotated translucent ellipses fanning out from a point.
        let mut c = crate::Canvas::new(&mut buf, w, h, w);
        let (ox, oy) = (w as f32 * 0.62, h as f32 * 1.05);
        let len = h as f32 * 0.95;
        for i in 0..9 {
            let ang = -2.45 + i as f32 * 0.2;
            let (s, co) = sincos(ang);
            let tint = [0x9775fa, 0x748ffc, 0xda77f2, 0x66d9e8, 0xf783ac, 0x9775fa, 0x4dabf7, 0xe599f7, 0x63e6be][i];
            petal(&mut c, ox, oy, co, s, len * (0.75 + 0.05 * (i % 3) as f32), len * 0.16, color::hex(tint));
        }
    }
    for p in buf.iter_mut() {
        *p |= color::OPAQUE;
    }
    buf
}

fn sincos(a: f32) -> (f32, f32) {
    // Taylor series around 0 after range reduction; adequate for drawing.
    let pi = core::f32::consts::PI;
    let mut x = a;
    while x > pi {
        x -= 2.0 * pi;
    }
    while x < -pi {
        x += 2.0 * pi;
    }
    let x2 = x * x;
    let s = x * (1.0 - x2 / 6.0 * (1.0 - x2 / 20.0 * (1.0 - x2 / 42.0 * (1.0 - x2 / 72.0))));
    let c = 1.0 - x2 / 2.0 * (1.0 - x2 / 12.0 * (1.0 - x2 / 30.0 * (1.0 - x2 / 56.0 * (1.0 - x2 / 90.0))));
    (s, c)
}

/// A soft petal: an ellipse along direction (dx, dy) from (ox, oy), filled
/// with a translucent gradient and a brighter rim.
#[allow(clippy::too_many_arguments)]
fn petal(c: &mut crate::Canvas, ox: f32, oy: f32, dx: f32, dy: f32, len: f32, half_w: f32, col: Px) {
    let (w, h) = (c.width, c.height);
    let cx = ox + dx * len * 0.5;
    let cy = oy + dy * len * 0.5;
    let a = len * 0.5;
    let b = half_w;
    let ext = a.max(b) as i32 + 2;
    let x0 = ((cx as i32) - ext).max(0);
    let x1 = ((cx as i32) + ext).min(w);
    let y0 = ((cy as i32) - ext).max(0);
    let y1 = ((cy as i32) + ext).min(h);
    for y in y0..y1 {
        for x in x0..x1 {
            let px = x as f32 + 0.5 - cx;
            let py = y as f32 + 0.5 - cy;
            let u = (px * dx + py * dy) / a; // along
            let v = (-px * dy + py * dx) / b; // across
            let d = u * u + v * v;
            if d >= 1.0 {
                continue;
            }
            // translucent body, brighter towards the tip and the rim
            let rim = if d > 0.86 { (1.0 - d) / 0.14 } else { 1.0 };
            let along = (u + 1.0) * 0.5;
            let alpha = (0.10 + 0.22 * along) * rim + if d > 0.86 { 0.25 * (1.0 - (d - 0.93).abs() / 0.07).max(0.0) } else { 0.0 };
            let a16 = (alpha.clamp(0.0, 1.0) * 65535.0) as u16;
            let p = c.get(x, y);
            let light = color::mix(col, color::hex(0xffffff), (along * 20000.0) as u32);
            c.set(x, y, crate::blend_px(p, color::alpha16(light, a16)));
        }
    }
}
