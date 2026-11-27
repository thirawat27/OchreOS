//! Software 3D: vector/matrix math, a perspective-correct textured quad
//! (used by the compositor for 3D window transitions and the window
//! switcher) and a z-buffered triangle rasterizer with per-pixel
//! Blinn-Phong lighting (used by 3D applications).
//!
//! Everything is `no_std` and uses only `core` float arithmetic (the kernel
//! builds with soft-float; the inner loop of the textured quad is integer).

use alloc::vec;
use alloc::vec::Vec;

use crate::{Canvas, Px, Rect, color};

// ---- scalar math (no libm) -----------------------------------------------------------

pub const PI: f32 = core::f32::consts::PI;

#[inline]
pub fn abs(x: f32) -> f32 {
    if x < 0.0 { -x } else { x }
}

#[inline]
pub fn floor(x: f32) -> f32 {
    let i = x as i64 as f32;
    if i > x { i - 1.0 } else { i }
}

pub fn sqrt(x: f32) -> f32 {
    if x <= 0.0 {
        return 0.0;
    }
    // Initial guess from the exponent bits, then Newton iterations.
    let mut y = f32::from_bits((x.to_bits() >> 1) + 0x1fbd_1df5);
    for _ in 0..3 {
        y = 0.5 * (y + x / y);
    }
    y
}

/// sin and cos together (range reduction + Taylor polynomials).
pub fn sincos(a: f32) -> (f32, f32) {
    let tau = 2.0 * PI;
    let mut x = a - floor(a / tau) * tau; // 0..2π
    if x > PI {
        x -= tau; // -π..π
    }
    // Reduce to -π/2..π/2 for accuracy.
    let (mut x2, flip) = if x > PI / 2.0 {
        (PI - x, true)
    } else if x < -PI / 2.0 {
        (-PI - x, true)
    } else {
        (x, false)
    };
    let xx = x2 * x2;
    let s = x2 * (1.0 - xx / 6.0 * (1.0 - xx / 20.0 * (1.0 - xx / 42.0 * (1.0 - xx / 72.0))));
    let mut c = 1.0 - xx / 2.0 * (1.0 - xx / 12.0 * (1.0 - xx / 30.0 * (1.0 - xx / 56.0)));
    if flip {
        c = -c;
    }
    x2 = s;
    (x2, c)
}

pub fn sin(a: f32) -> f32 {
    sincos(a).0
}
pub fn cos(a: f32) -> f32 {
    sincos(a).1
}
pub fn tan(a: f32) -> f32 {
    let (s, c) = sincos(a);
    s / c
}

pub fn clamp01(x: f32) -> f32 {
    x.clamp(0.0, 1.0)
}

pub fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// pow for small integer-ish exponents used by specular highlights.
pub fn powf_pos(base: f32, exp: f32) -> f32 {
    let mut r = 1.0;
    let mut b = base;
    let mut e = exp as u32;
    while e > 0 {
        if e & 1 != 0 {
            r *= b;
        }
        b *= b;
        e >>= 1;
    }
    r
}

// ---- easing --------------------------------------------------------------------------

pub mod ease {
    pub fn out_cubic(t: f32) -> f32 {
        let u = 1.0 - t;
        1.0 - u * u * u
    }
    pub fn in_cubic(t: f32) -> f32 {
        t * t * t
    }
    pub fn in_out_cubic(t: f32) -> f32 {
        if t < 0.5 {
            4.0 * t * t * t
        } else {
            1.0 - {
                let u = -2.0 * t + 2.0;
                u * u * u
            } / 2.0
        }
    }
    /// Overshoots a little before settling (springy).
    pub fn out_back(t: f32) -> f32 {
        let c1 = 1.70158;
        let c3 = c1 + 1.0;
        let u = t - 1.0;
        1.0 + c3 * u * u * u + c1 * u * u
    }
    /// A damped spring settling at 1.
    pub fn spring(t: f32) -> f32 {
        let (s, c) = super::sincos(t * 9.0);
        let _ = s;
        1.0 - super::powf_pos(1.0 - t, 3.0) * c
    }
}

// ---- vectors and matrices ----------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Vec3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

pub const fn v3(x: f32, y: f32, z: f32) -> Vec3 {
    Vec3 { x, y, z }
}

impl Vec3 {
    pub fn dot(self, o: Vec3) -> f32 {
        self.x * o.x + self.y * o.y + self.z * o.z
    }
    pub fn cross(self, o: Vec3) -> Vec3 {
        v3(self.y * o.z - self.z * o.y, self.z * o.x - self.x * o.z, self.x * o.y - self.y * o.x)
    }
    pub fn len(self) -> f32 {
        sqrt(self.dot(self))
    }
    pub fn norm(self) -> Vec3 {
        let l = self.len();
        if l > 0.0 { self * (1.0 / l) } else { self }
    }
}

impl core::ops::Add for Vec3 {
    type Output = Vec3;
    fn add(self, o: Vec3) -> Vec3 {
        v3(self.x + o.x, self.y + o.y, self.z + o.z)
    }
}
impl core::ops::Sub for Vec3 {
    type Output = Vec3;
    fn sub(self, o: Vec3) -> Vec3 {
        v3(self.x - o.x, self.y - o.y, self.z - o.z)
    }
}
impl core::ops::Mul<f32> for Vec3 {
    type Output = Vec3;
    fn mul(self, s: f32) -> Vec3 {
        v3(self.x * s, self.y * s, self.z * s)
    }
}
impl core::ops::Neg for Vec3 {
    type Output = Vec3;
    fn neg(self) -> Vec3 {
        v3(-self.x, -self.y, -self.z)
    }
}

/// Row-major 4x4 matrix; points are column vectors (`p' = M * p`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mat4(pub [[f32; 4]; 4]);

impl Mat4 {
    pub const IDENTITY: Mat4 = Mat4([[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]]);

    pub fn mul(&self, o: &Mat4) -> Mat4 {
        let mut r = [[0.0f32; 4]; 4];
        for (i, row) in r.iter_mut().enumerate() {
            for (j, v) in row.iter_mut().enumerate() {
                *v = (0..4).map(|k| self.0[i][k] * o.0[k][j]).sum();
            }
        }
        Mat4(r)
    }
    pub fn translate(x: f32, y: f32, z: f32) -> Mat4 {
        let mut m = Mat4::IDENTITY;
        m.0[0][3] = x;
        m.0[1][3] = y;
        m.0[2][3] = z;
        m
    }
    pub fn scale(x: f32, y: f32, z: f32) -> Mat4 {
        let mut m = Mat4::IDENTITY;
        m.0[0][0] = x;
        m.0[1][1] = y;
        m.0[2][2] = z;
        m
    }
    pub fn rotate_x(a: f32) -> Mat4 {
        let (s, c) = sincos(a);
        Mat4([[1.0, 0.0, 0.0, 0.0], [0.0, c, -s, 0.0], [0.0, s, c, 0.0], [0.0, 0.0, 0.0, 1.0]])
    }
    pub fn rotate_y(a: f32) -> Mat4 {
        let (s, c) = sincos(a);
        Mat4([[c, 0.0, s, 0.0], [0.0, 1.0, 0.0, 0.0], [-s, 0.0, c, 0.0], [0.0, 0.0, 0.0, 1.0]])
    }
    pub fn rotate_z(a: f32) -> Mat4 {
        let (s, c) = sincos(a);
        Mat4([[c, -s, 0.0, 0.0], [s, c, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]])
    }
    /// OpenGL-style perspective (right-handed, camera looks down -Z).
    pub fn perspective(fovy: f32, aspect: f32, near: f32, far: f32) -> Mat4 {
        let f = 1.0 / tan(fovy / 2.0);
        Mat4([[f / aspect, 0.0, 0.0, 0.0], [0.0, f, 0.0, 0.0], [0.0, 0.0, (far + near) / (near - far), 2.0 * far * near / (near - far)], [0.0, 0.0, -1.0, 0.0]])
    }
    pub fn look_at(eye: Vec3, target: Vec3, up: Vec3) -> Mat4 {
        let f = (target - eye).norm();
        let s = f.cross(up).norm();
        let u = s.cross(f);
        Mat4([[s.x, s.y, s.z, -s.dot(eye)], [u.x, u.y, u.z, -u.dot(eye)], [-f.x, -f.y, -f.z, f.dot(eye)], [0.0, 0.0, 0.0, 1.0]])
    }
    /// Transform a point; returns (x, y, z, w) before the perspective divide.
    pub fn apply4(&self, p: Vec3) -> [f32; 4] {
        let m = &self.0;
        [
            m[0][0] * p.x + m[0][1] * p.y + m[0][2] * p.z + m[0][3],
            m[1][0] * p.x + m[1][1] * p.y + m[1][2] * p.z + m[1][3],
            m[2][0] * p.x + m[2][1] * p.y + m[2][2] * p.z + m[2][3],
            m[3][0] * p.x + m[3][1] * p.y + m[3][2] * p.z + m[3][3],
        ]
    }
    pub fn apply(&self, p: Vec3) -> Vec3 {
        let r = self.apply4(p);
        v3(r[0], r[1], r[2])
    }
    /// Transform a direction (no translation).
    pub fn apply_dir(&self, d: Vec3) -> Vec3 {
        let m = &self.0;
        v3(m[0][0] * d.x + m[0][1] * d.y + m[0][2] * d.z, m[1][0] * d.x + m[1][1] * d.y + m[1][2] * d.z, m[2][0] * d.x + m[2][1] * d.y + m[2][2] * d.z)
    }
}

// ---- 3D cards (compositor) -------------------------------------------------------------

/// Project a flat card (a window) of size `w`x`h` placed with its centre at
/// screen point (`cx`, `cy`), rotated by `rx`/`ry` (radians) around its
/// centre, scaled by `scale`, viewed from a camera `dist` pixels in front of
/// the screen. Returns the 4 screen corners (TL, TR, BR, BL).
#[allow(clippy::too_many_arguments)]
pub fn card_corners(w: f32, h: f32, cx: f32, cy: f32, rx: f32, ry: f32, scale: f32, dist: f32) -> [(f32, f32); 4] {
    let m = Mat4::rotate_x(rx).mul(&Mat4::rotate_y(ry));
    let hw = w * scale / 2.0;
    let hh = h * scale / 2.0;
    let pts = [v3(-hw, -hh, 0.0), v3(hw, -hh, 0.0), v3(hw, hh, 0.0), v3(-hw, hh, 0.0)];
    let mut out = [(0.0, 0.0); 4];
    for (i, p) in pts.iter().enumerate() {
        let q = m.apply(*p);
        // Screen y grows downwards; z towards the viewer is positive.
        let k = dist / (dist - q.z).max(1.0);
        out[i] = (cx + q.x * k, cy + q.y * k);
    }
    out
}

/// Homography mapping the unit square to the quad `q` (TL, TR, BR, BL).
fn square_to_quad(q: &[(f32, f32); 4]) -> [f32; 9] {
    let (x0, y0) = q[0];
    let (x1, y1) = q[1];
    let (x2, y2) = q[2];
    let (x3, y3) = q[3];
    let dx1 = x1 - x2;
    let dx2 = x3 - x2;
    let dy1 = y1 - y2;
    let dy2 = y3 - y2;
    let sx = x0 - x1 + x2 - x3;
    let sy = y0 - y1 + y2 - y3;
    let (g, h) = if abs(sx) < 1e-6 && abs(sy) < 1e-6 {
        (0.0, 0.0)
    } else {
        let den = dx1 * dy2 - dx2 * dy1;
        if abs(den) < 1e-9 { (0.0, 0.0) } else { ((sx * dy2 - dx2 * sy) / den, (dx1 * sy - sx * dy1) / den) }
    };
    // maps (u, v) -> (x, y): x = (a u + b v + c) / (g u + h v + 1)
    let a = x1 - x0 + g * x1;
    let b = x3 - x0 + h * x3;
    let c = x0;
    let d = y1 - y0 + g * y1;
    let e = y3 - y0 + h * y3;
    let f = y0;
    [a, b, c, d, e, f, g, h, 1.0]
}

fn invert3(m: &[f32; 9]) -> Option<[f32; 9]> {
    let [a, b, c, d, e, f, g, h, i] = *m;
    let co = [e * i - f * h, -(d * i - f * g), d * h - e * g];
    let det = a * co[0] + b * co[1] + c * co[2];
    if abs(det) < 1e-12 {
        return None;
    }
    let inv = 1.0 / det;
    Some([
        co[0] * inv,
        -(b * i - c * h) * inv,
        (b * f - c * e) * inv,
        co[1] * inv,
        (a * i - c * g) * inv,
        -(a * f - c * d) * inv,
        co[2] * inv,
        -(a * h - b * g) * inv,
        (a * e - b * d) * inv,
    ])
}

/// Draw `src` (sw x sh, row stride `sstride`) mapped onto the screen quad
/// `q` (TL, TR, BR, BL) with perspective-correct bilinear sampling,
/// anti-aliased edges and global `opacity` (0..65535).
pub fn textured_quad(c: &mut Canvas, src: &[Px], sw: i32, sh: i32, sstride: i32, q: &[(f32, f32); 4], opacity: u32) {
    textured_quad_ex(c, src, sw, sh, sstride, q, opacity, true);
}

/// Pixels between exact perspective divisions; texture coordinates are
/// interpolated linearly in between (the error is far below a texel for the
/// angles the compositor uses).
const SPAN: i32 = 16;

/// [`textured_quad`] with a choice of sampling: `bilinear` false takes the
/// nearest texel (for faint things such as reflections). The perspective
/// division is done in floating point once per [`SPAN`] pixels.
#[allow(clippy::too_many_arguments)]
pub fn textured_quad_ex(c: &mut Canvas, src: &[Px], sw: i32, sh: i32, sstride: i32, q: &[(f32, f32); 4], opacity: u32, bilinear: bool) {
    quad(c, src, sw, sh, sstride, q, opacity, bilinear, None);
}

/// [`textured_quad_ex`] whose opacity also falls linearly from full at
/// screen row `fade.0` to nothing at row `fade.1` (reflections fading into
/// a floor).
#[allow(clippy::too_many_arguments)]
pub fn textured_quad_faded(c: &mut Canvas, src: &[Px], sw: i32, sh: i32, sstride: i32, q: &[(f32, f32); 4], opacity: u32, bilinear: bool, fade: (i32, i32)) {
    quad(c, src, sw, sh, sstride, q, opacity, bilinear, Some(fade));
}

#[allow(clippy::too_many_arguments)]
fn quad(c: &mut Canvas, src: &[Px], sw: i32, sh: i32, sstride: i32, q: &[(f32, f32); 4], opacity: u32, bilinear: bool, fade: Option<(i32, i32)>) {
    quad_impl(c, src, sw, sh, sstride, q, opacity, bilinear, fade, true, (1, 1));
}

/// [`textured_quad_ex`] / [`textured_quad_faded`] at a lower resolution: one
/// sample per `block` (columns, rows) of 1 or 2 pixels, copied into the block.
/// For pictures seen for a single frame (a moving carousel) or faint ones
/// (reflections), where half or a quarter of the work is not noticed.
#[allow(clippy::too_many_arguments)]
pub fn textured_quad_blocks(
    c: &mut Canvas,
    src: &[Px],
    sw: i32,
    sh: i32,
    sstride: i32,
    q: &[(f32, f32); 4],
    opacity: u32,
    bilinear: bool,
    fade: Option<(i32, i32)>,
    block: (i32, i32),
) {
    quad_impl(c, src, sw, sh, sstride, q, opacity, bilinear, fade, true, (block.0.clamp(1, 2), block.1.clamp(1, 2)));
}

#[allow(clippy::too_many_arguments)]
fn quad_impl(
    c: &mut Canvas,
    src: &[Px],
    sw: i32,
    sh: i32,
    sstride: i32,
    q: &[(f32, f32); 4],
    opacity: u32,
    bilinear: bool,
    fade: Option<(i32, i32)>,
    runs: bool,
    block: (i32, i32),
) {
    if sw <= 1 || sh <= 1 || opacity == 0 || src.len() < ((sh - 1) * sstride + sw) as usize {
        return;
    }
    let (bx, by) = block;
    // Pictures drawn in blocks are seen for a frame: longer spans halve the
    // perspective divisions.
    let span = if bx > 1 || by > 1 { 2 * SPAN } else { SPAN };
    let Some(inv) = invert3(&square_to_quad(q)) else { return };
    let minx = q.iter().map(|p| p.0).fold(f32::MAX, |a, b| if b < a { b } else { a });
    let maxx = q.iter().map(|p| p.0).fold(f32::MIN, |a, b| if b > a { b } else { a });
    let miny = q.iter().map(|p| p.1).fold(f32::MAX, |a, b| if b < a { b } else { a });
    let maxy = q.iter().map(|p| p.1).fold(f32::MIN, |a, b| if b > a { b } else { a });
    if !(minx.is_finite() && maxx.is_finite() && miny.is_finite() && maxy.is_finite()) {
        return;
    }
    // Far-off corners (a quad seen almost edge-on) are clamped well outside
    // any canvas, so the box's integer arithmetic cannot overflow.
    let lim = |v: f32| v.clamp(-1.0e7, 1.0e7);
    let (minx, maxx, miny, maxy) = (lim(minx), lim(maxx), lim(miny), lim(maxy));
    let bb = Rect::new(floor(minx) as i32, floor(miny) as i32, (maxx - floor(minx)) as i32 + 2, (maxy - floor(miny)) as i32 + 2).intersect(&c.clip());
    if bb.is_empty() {
        return;
    }
    let tw = (sw - 1) as i64 * 256;
    let th = (sh - 1) as i64 * 256;
    let (fw, fh) = ((tw + 256) as f32, (th + 256) as f32);
    // Texel coordinates (1/256 texel) at a pixel centre; None behind the eye.
    let uv = |x: f32, y: f32| -> Option<(i64, i64)> {
        let d = inv[6] * x + inv[7] * y + inv[8];
        if d <= 0.0 && !(d < 0.0 && inv[8] < 0.0) {
            return None;
        }
        // One division (slow where floating point is emulated), two products.
        let r = 1.0 / d;
        let u = (inv[0] * x + inv[1] * y + inv[2]) * r;
        let v = (inv[3] * x + inv[4] * y + inv[5]) * r;
        if !(u.is_finite() && v.is_finite()) {
            return None;
        }
        Some(((u * fw) as i64 - 128, (v * fh) as i64 - 128))
    };
    // Edge softness: anti-alias over about one screen pixel.
    let scale_x = {
        let p0 = (q[0].0 - q[1].0, q[0].1 - q[1].1);
        sqrt(p0.0 * p0.0 + p0.1 * p0.1) / sw as f32
    };
    let aa = ((256.0 / scale_x.max(0.05)) as i64).clamp(64, 256 * 16);
    let stride = c.stride;
    let op_full = opacity.min(65535) as u64;
    // A convex quad (any card in front of the eye) covers one run per row:
    // walk only that run (plus an anti-aliasing margin), not the whole box.
    let convex = runs && is_convex(q);
    // The soft edge is `aa` texel units wide: in screen pixels at most that
    // many texels at the largest on-screen texel size.
    let texel_px = {
        let len = |a: (f32, f32), b: (f32, f32)| sqrt((a.0 - b.0) * (a.0 - b.0) + (a.1 - b.1) * (a.1 - b.1));
        let ux = len(q[0], q[1]).max(len(q[3], q[2])) / sw as f32;
        let vy = len(q[0], q[3]).max(len(q[1], q[2])) / sh as f32;
        ux.max(vy)
    };
    let margin = (aa as f32 / 256.0 * texel_px).min(1.0e6) + 2.0;
    for y in (bb.y..bb.bottom()).step_by(by as usize) {
        let rows = by.min(bb.bottom() - y);
        let op1 = match fade {
            Some((top, bottom)) if bottom > top => {
                let f = ((bottom - y).clamp(0, bottom - top) as u64 * 65536) / (bottom - top) as u64;
                (op_full * f) >> 16
            }
            _ => op_full,
        } + 1;
        if op1 <= 1 {
            continue;
        }
        let yc = y as f32 + 0.5;
        let row = (y * stride) as usize;
        let (run_l, run_r) = if convex {
            match row_run(q, yc, margin) {
                // Spans stay on the box's grid of SPAN pixels, so the
                // perspective divisions fall where they would without runs.
                Some((l, r)) => {
                    let l = (floor(l) as i32).clamp(bb.x, bb.right());
                    (bb.x + (l - bb.x) / span * span, (floor(r) as i32).saturating_add(1).clamp(bb.x, bb.right()))
                }
                None => continue,
            }
        } else {
            (bb.x, bb.right())
        };
        let mut x0 = run_l;
        // The texel at a span's end is the next span's start: divide once.
        let mut start = uv(x0 as f32 + 0.5, yc);
        while x0 < run_r {
            // The span keeps its full length for interpolation; drawing stops
            // at the run's end.
            let x1 = (x0 + span).min(bb.right());
            let n = (x1 - x0) as i64;
            let end = uv(x1 as f32 + 0.5, yc);
            let (Some((u0, v0)), Some((u1, v1))) = (start, end) else {
                start = end;
                x0 = x1;
                continue;
            };
            start = end;
            // 16 extra fraction bits for the steps.
            let (mut u, mut v) = (u0 << 16, v0 << 16);
            let (du, dv) = (((u1 - u0) << 16) / n, ((v1 - v0) << 16) / n);
            let xe = x1.min(run_r);
            // u and v are linear along a span: when both ends are a full soft
            // edge inside the texture, every pixel between is too.
            let deep = |u: i64, v: i64| u >= aa / 2 && v >= aa / 2 && u <= tw - aa / 2 && v <= th - aa / 2;
            let last = ((xe - 1 - x0) / bx * bx) as i64;
            let inside = deep(u0, v0) && deep(u0 + ((((u1 - u0) << 16) / n * last) >> 16), v0 + ((((v1 - v0) << 16) / n * last) >> 16));
            let (su, sv) = (du * bx as i64, dv * bx as i64);
            let mut x = x0 - bx;
            loop {
                x += bx;
                if x >= xe {
                    break;
                }
                let (uu, vv) = (u >> 16, v >> 16);
                u += su;
                v += sv;
                let cov = if inside {
                    65535
                } else {
                    if uu <= -aa || vv <= -aa || uu >= tw + aa || vv >= th + aa {
                        continue;
                    }
                    let edge = (uu + aa / 2).min(tw + aa / 2 - uu).min(vv + aa / 2).min(th + aa / 2 - vv);
                    if edge >= aa { 65535 } else { (edge.max(0) * 65535 / aa) as u32 }
                };
                let uc = uu.clamp(0, tw);
                let vc = vv.clamp(0, th);
                let tx0 = (uc >> 8) as i32;
                let ty0 = (vc >> 8) as i32;
                let p = if bilinear {
                    let tx1 = (tx0 + 1).min(sw - 1);
                    let ty1 = (ty0 + 1).min(sh - 1);
                    // Weights in 1/256 with the two-lane integer blend.
                    let fx = (uc & 0xff) as u64;
                    let fy = (vc & 0xff) as u64;
                    let p00 = src[(ty0 * sstride + tx0) as usize];
                    let p01 = src[(ty0 * sstride + tx1) as usize];
                    let p10 = src[(ty1 * sstride + tx0) as usize];
                    let p11 = src[(ty1 * sstride + tx1) as usize];
                    crate::lerp8(crate::lerp8(p00, p01, fx), crate::lerp8(p10, p11, fx), fy)
                } else {
                    // Nearest texel (rounded).
                    let nx = (((uc + 128) >> 8) as i32).min(sw - 1);
                    let ny = (((vc + 128) >> 8) as i32).min(sh - 1);
                    src[(ny * sstride + nx) as usize]
                };
                // Alpha x opacity x coverage with shifts (exact at full opacity and coverage).
                let a16 = ((((color::a(p) as u64 * op1) >> 16) * (cov as u64 + 1)) >> 16) as u16;
                if a16 < 0x100 {
                    continue;
                }
                let cols = bx.min(xe - x) as usize;
                for dy in 0..rows {
                    let at = row + (dy * stride) as usize + x as usize;
                    for dst in &mut c.buf[at..at + cols] {
                        if a16 == 0xffff {
                            *dst = p;
                        } else {
                            // 8-bit weights with the two-lane integer blend.
                            *dst = crate::lerp8(*dst, p | color::OPAQUE, (a16 >> 8) as u64);
                        }
                    }
                }
            }
            x0 = x1;
        }
    }
}

/// True for a strictly convex quad (corners in order, either winding).
fn is_convex(q: &[(f32, f32); 4]) -> bool {
    let mut sign = 0.0f32;
    for i in 0..4 {
        let (a, b, c) = (q[i], q[(i + 1) % 4], q[(i + 2) % 4]);
        let cr = (b.0 - a.0) * (c.1 - b.1) - (b.1 - a.1) * (c.0 - b.0);
        if !cr.is_finite() || cr == 0.0 || (sign != 0.0 && (cr > 0.0) != (sign > 0.0)) {
            return false;
        }
        sign = cr;
    }
    true
}

/// The x range a convex quad covers on row `y`, widened by `m` pixels on each
/// side; rows within `m` above or below the quad get the range of its nearest
/// row. None when the row is farther away than that.
fn row_run(q: &[(f32, f32); 4], y: f32, m: f32) -> Option<(f32, f32)> {
    let miny = q.iter().map(|p| p.1).fold(f32::MAX, |a, b| if b < a { b } else { a });
    let maxy = q.iter().map(|p| p.1).fold(f32::MIN, |a, b| if b > a { b } else { a });
    if y < miny - m || y > maxy + m {
        return None;
    }
    let mut lo = f32::MAX;
    let mut hi = f32::MIN;
    // Sample the row itself and the rows m above and below (an edge's slope can
    // move the covered run by up to its run within that height).
    for yy in [y - m, y, y + m] {
        let yy = yy.clamp(miny, maxy);
        for i in 0..4 {
            let (a, b) = (q[i], q[(i + 1) % 4]);
            let (y0, y1) = if a.1 <= b.1 { (a.1, b.1) } else { (b.1, a.1) };
            if yy < y0 || yy > y1 {
                continue;
            }
            let x = if b.1 == a.1 { a.0 } else { a.0 + (b.0 - a.0) * (yy - a.1) / (b.1 - a.1) };
            let (l, r) = if b.1 == a.1 { (a.0.min(b.0), a.0.max(b.0)) } else { (x, x) };
            lo = lo.min(l);
            hi = hi.max(r);
        }
    }
    (lo <= hi).then_some((lo - m, hi + m))
}

// ---- meshes ---------------------------------------------------------------------------

#[derive(Clone, Default)]
pub struct Mesh {
    pub pos: Vec<Vec3>,
    pub normal: Vec<Vec3>,
    pub tris: Vec<[u32; 3]>,
}

impl Mesh {
    /// Parametric surface: `f(u, v)` for u, v in 0..1 over a grid.
    pub fn parametric(nu: u32, nv: u32, wrap_u: bool, wrap_v: bool, f: impl Fn(f32, f32) -> Vec3) -> Mesh {
        let mut m = Mesh::default();
        let cols = nu + 1;
        for j in 0..=nv {
            for i in 0..=nu {
                m.pos.push(f(i as f32 / nu as f32, j as f32 / nv as f32));
            }
        }
        for j in 0..nv {
            for i in 0..nu {
                let a = j * cols + i;
                let b = a + 1;
                let c = a + cols;
                let d = c + 1;
                m.tris.push([a, c, b]);
                m.tris.push([b, c, d]);
            }
        }
        m.compute_normals();
        // Average normals across the seams so wrapped surfaces look smooth.
        if wrap_u {
            for j in 0..=nv {
                let a = (j * cols) as usize;
                let b = (j * cols + nu) as usize;
                let n = (m.normal[a] + m.normal[b]).norm();
                m.normal[a] = n;
                m.normal[b] = n;
            }
        }
        if wrap_v {
            for i in 0..=nu {
                let a = i as usize;
                let b = (nv * cols + i) as usize;
                let n = (m.normal[a] + m.normal[b]).norm();
                m.normal[a] = n;
                m.normal[b] = n;
            }
        }
        m
    }

    pub fn compute_normals(&mut self) {
        self.normal = vec![Vec3::default(); self.pos.len()];
        for t in &self.tris {
            let (a, b, c) = (self.pos[t[0] as usize], self.pos[t[1] as usize], self.pos[t[2] as usize]);
            let n = (b - a).cross(c - a);
            for &k in t {
                self.normal[k as usize] = self.normal[k as usize] + n;
            }
        }
        for n in self.normal.iter_mut() {
            *n = n.norm();
        }
    }

    pub fn sphere(r: f32, seg: u32) -> Mesh {
        Mesh::parametric(seg * 2, seg, true, false, |u, v| {
            let (st, ct) = sincos(v * PI);
            let (sp, cp) = sincos(u * 2.0 * PI);
            v3(r * st * cp, r * ct, r * st * sp)
        })
    }

    pub fn torus(r: f32, tube: f32, seg: u32) -> Mesh {
        Mesh::parametric(seg * 2, seg, true, true, |u, v| {
            let (su, cu) = sincos(u * 2.0 * PI);
            let (sv, cv) = sincos(v * 2.0 * PI);
            v3((r + tube * cv) * cu, tube * sv, (r + tube * cv) * su)
        })
    }

    /// A (p, q) torus knot swept with a circular tube.
    pub fn torus_knot(p: f32, q: f32, r: f32, tube: f32, seg_u: u32, seg_v: u32) -> Mesh {
        let curve = |t: f32| {
            let a = t * 2.0 * PI;
            let (sq, cq) = sincos(q * a);
            let (sp, cp) = sincos(p * a);
            let rr = r * (2.0 + cq) / 3.0;
            v3(rr * cp, r * sq / 3.0, rr * sp)
        };
        Mesh::parametric(seg_u, seg_v, true, true, |u, v| {
            let c0 = curve(u);
            let c1 = curve(u + 0.001);
            let tangent = (c1 - c0).norm();
            let mut nrm = tangent.cross(v3(0.0, 1.0, 0.0));
            if nrm.len() < 1e-4 {
                nrm = v3(1.0, 0.0, 0.0);
            }
            let nrm = nrm.norm();
            let bin = tangent.cross(nrm).norm();
            let (s, c) = sincos(v * 2.0 * PI);
            c0 + nrm * (tube * c) + bin * (tube * s)
        })
    }

    /// Axis-aligned cube with flat faces (24 vertices).
    pub fn cube(s: f32) -> Mesh {
        let mut m = Mesh::default();
        let h = s / 2.0;
        let faces = [
            (v3(1.0, 0.0, 0.0), v3(0.0, 1.0, 0.0), v3(0.0, 0.0, 1.0)),
            (v3(-1.0, 0.0, 0.0), v3(0.0, 1.0, 0.0), v3(0.0, 0.0, -1.0)),
            (v3(0.0, 1.0, 0.0), v3(0.0, 0.0, 1.0), v3(1.0, 0.0, 0.0)),
            (v3(0.0, -1.0, 0.0), v3(0.0, 0.0, -1.0), v3(1.0, 0.0, 0.0)),
            (v3(0.0, 0.0, 1.0), v3(1.0, 0.0, 0.0), v3(0.0, 1.0, 0.0)),
            (v3(0.0, 0.0, -1.0), v3(-1.0, 0.0, 0.0), v3(0.0, 1.0, 0.0)),
        ];
        for (n, a, b) in faces {
            let base = m.pos.len() as u32;
            let c = n * h;
            for (sa, sb) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
                m.pos.push(c + a * (h * sa) + b * (h * sb));
                m.normal.push(n);
            }
            // winding so that the face is front-facing from outside (CCW)
            let t0 = [base, base + 1, base + 2];
            let t1 = [base, base + 2, base + 3];
            let e = (m.pos[t0[1] as usize] - m.pos[t0[0] as usize]).cross(m.pos[t0[2] as usize] - m.pos[t0[0] as usize]);
            if e.dot(n) > 0.0 {
                m.tris.push(t0);
                m.tris.push(t1);
            } else {
                m.tris.push([t0[0], t0[2], t0[1]]);
                m.tris.push([t1[0], t1[2], t1[1]]);
            }
        }
        m
    }
}

// ---- rasterizer -----------------------------------------------------------------------

#[derive(Clone, Copy)]
pub struct Material {
    /// Base colour (8-bit RGB).
    pub color: (f32, f32, f32),
    pub ambient: f32,
    pub diffuse: f32,
    pub specular: f32,
    pub shininess: f32,
    /// Rim (fresnel-like) light strength, gives a glassy, modern look.
    pub rim: f32,
}

impl Material {
    pub fn new(rgb: u32) -> Material {
        Material {
            color: (((rgb >> 16) & 0xff) as f32 / 255.0, ((rgb >> 8) & 0xff) as f32 / 255.0, (rgb & 0xff) as f32 / 255.0),
            ambient: 0.18,
            diffuse: 0.85,
            specular: 0.6,
            shininess: 48.0,
            rim: 0.35,
        }
    }
}

pub struct Light {
    /// Direction towards the light (view space, normalised).
    pub dir: Vec3,
    pub color: (f32, f32, f32),
}

/// A depth buffer plus the camera; draws meshes into a Canvas of the same size.
pub struct Renderer {
    pub w: i32,
    pub h: i32,
    pub zbuf: Vec<f32>,
    pub view: Mat4,
    pub proj: Mat4,
    pub lights: Vec<Light>,
    /// Statistics of the last frame.
    pub triangles: u32,
}

struct Vtx {
    sx: f32,
    sy: f32,
    z: f32,     // NDC depth
    inv_w: f32, // 1/w for perspective-correct interpolation
    n: Vec3,    // view-space normal
    p: Vec3,    // view-space position
}

impl Renderer {
    pub fn new(w: i32, h: i32) -> Renderer {
        Renderer {
            w,
            h,
            zbuf: vec![f32::MAX; (w * h) as usize],
            view: Mat4::IDENTITY,
            proj: Mat4::perspective(PI / 4.0, w as f32 / h as f32, 0.1, 100.0),
            lights: alloc::vec![
                Light { dir: v3(-0.4, 0.7, 0.6).norm(), color: (1.0, 0.97, 0.92) },
                Light { dir: v3(0.6, -0.2, 0.4).norm(), color: (0.35, 0.45, 0.7) }
            ],
            triangles: 0,
        }
    }

    pub fn resize(&mut self, w: i32, h: i32) {
        self.w = w;
        self.h = h;
        self.zbuf = vec![f32::MAX; (w * h) as usize];
        self.proj = Mat4::perspective(PI / 4.0, w as f32 / h.max(1) as f32, 0.1, 100.0);
    }

    pub fn clear_depth(&mut self) {
        self.zbuf.fill(f32::MAX);
        self.triangles = 0;
    }

    /// Draw `mesh` transformed by `model` with `mat`, into `c` (whose size
    /// must match the renderer) at offset (ox, oy).
    pub fn draw(&mut self, c: &mut Canvas, ox: i32, oy: i32, mesh: &Mesh, model: &Mat4, mat: &Material) {
        let mv = self.view.mul(model);
        let (w, h) = (self.w as f32, self.h as f32);
        let verts: Vec<Vtx> = mesh
            .pos
            .iter()
            .zip(mesh.normal.iter())
            .map(|(p, n)| {
                let vp = mv.apply(*p);
                let clip = self.proj.apply4(vp);
                let iw = if clip[3].abs_nonzero() { 1.0 / clip[3] } else { 0.0 };
                Vtx {
                    sx: (clip[0] * iw * 0.5 + 0.5) * w,
                    sy: (1.0 - (clip[1] * iw * 0.5 + 0.5)) * h,
                    z: clip[2] * iw,
                    inv_w: iw,
                    n: mv.apply_dir(*n).norm(),
                    p: vp,
                }
            })
            .collect();
        for t in &mesh.tris {
            let (a, b, cc) = (&verts[t[0] as usize], &verts[t[1] as usize], &verts[t[2] as usize]);
            if a.inv_w <= 0.0 || b.inv_w <= 0.0 || cc.inv_w <= 0.0 {
                continue; // behind the camera (no clipping; scenes keep objects in front)
            }
            // back-face culling (screen space, y down => CCW becomes CW)
            let area = (b.sx - a.sx) * (cc.sy - a.sy) - (b.sy - a.sy) * (cc.sx - a.sx);
            if area >= 0.0 {
                continue;
            }
            self.triangles += 1;
            self.raster(c, ox, oy, a, b, cc, area, mat);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn raster(&mut self, c: &mut Canvas, ox: i32, oy: i32, a: &Vtx, b: &Vtx, cc: &Vtx, area: f32, mat: &Material) {
        let minx = a.sx.min_f(b.sx).min_f(cc.sx).max(0.0) as i32;
        let maxx = (a.sx.max_f(b.sx).max_f(cc.sx) + 1.0).min(self.w as f32) as i32;
        let miny = a.sy.min_f(b.sy).min_f(cc.sy).max(0.0) as i32;
        let maxy = (a.sy.max_f(b.sy).max_f(cc.sy) + 1.0).min(self.h as f32) as i32;
        if minx >= maxx || miny >= maxy {
            return;
        }
        let inv_area = 1.0 / area;
        let clip = c.clip();
        for y in miny..maxy {
            let py = y as f32 + 0.5;
            if y + oy < clip.y || y + oy >= clip.bottom() {
                continue;
            }
            for x in minx..maxx {
                let px = x as f32 + 0.5;
                // barycentrics (signs follow the negative area)
                let w0 = ((b.sx - px) * (cc.sy - py) - (b.sy - py) * (cc.sx - px)) * inv_area;
                let w1 = ((cc.sx - px) * (a.sy - py) - (cc.sy - py) * (a.sx - px)) * inv_area;
                let w2 = 1.0 - w0 - w1;
                if w0 < 0.0 || w1 < 0.0 || w2 < 0.0 {
                    continue;
                }
                let z = w0 * a.z + w1 * b.z + w2 * cc.z;
                let zi = (y * self.w + x) as usize;
                if z >= self.zbuf[zi] {
                    continue;
                }
                if x + ox < clip.x || x + ox >= clip.right() {
                    continue;
                }
                self.zbuf[zi] = z;
                // perspective-correct attribute interpolation
                let q0 = w0 * a.inv_w;
                let q1 = w1 * b.inv_w;
                let q2 = w2 * cc.inv_w;
                let qs = 1.0 / (q0 + q1 + q2);
                let n = (a.n * q0 + b.n * q1 + cc.n * q2) * qs;
                let p = (a.p * q0 + b.p * q1 + cc.p * q2) * qs;
                let col = shade(mat, &self.lights, n.norm(), p);
                c.set(x + ox, y + oy, col);
            }
        }
    }
}

trait FMinMax {
    fn min_f(self, o: f32) -> f32;
    fn max_f(self, o: f32) -> f32;
    fn abs_nonzero(self) -> bool;
}
impl FMinMax for f32 {
    fn min_f(self, o: f32) -> f32 {
        if o < self { o } else { self }
    }
    fn max_f(self, o: f32) -> f32 {
        if o > self { o } else { self }
    }
    fn abs_nonzero(self) -> bool {
        abs(self) > 1e-9
    }
}

/// Blinn-Phong with two lights and a rim term; returns an opaque 64-bit pixel.
pub fn shade(mat: &Material, lights: &[Light], n: Vec3, p: Vec3) -> Px {
    let view = (-p).norm();
    let (mut r, mut g, mut b) = (mat.color.0 * mat.ambient, mat.color.1 * mat.ambient, mat.color.2 * mat.ambient);
    for l in lights {
        let ndl = n.dot(l.dir);
        if ndl > 0.0 {
            let d = ndl * mat.diffuse;
            r += mat.color.0 * l.color.0 * d;
            g += mat.color.1 * l.color.1 * d;
            b += mat.color.2 * l.color.2 * d;
            let hv = (l.dir + view).norm();
            let s = powf_pos(n.dot(hv).max(0.0), mat.shininess) * mat.specular;
            r += l.color.0 * s;
            g += l.color.1 * s;
            b += l.color.2 * s;
        }
    }
    let rim = powf_pos(1.0 - n.dot(view).max(0.0), 3.0) * mat.rim;
    r += rim;
    g += rim;
    b += rim;
    // filmic-ish tone curve
    let tone = |x: f32| {
        let x = x.max(0.0);
        let y = x / (1.0 + x * 0.35);
        (clamp01(y) * 65535.0) as u64
    };
    color::OPAQUE | tone(r) << 32 | tone(g) << 16 | tone(b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blend_px;

    #[test]
    fn trig_and_sqrt() {
        for i in -40..40 {
            let a = i as f32 * 0.37;
            let (s, c) = sincos(a);
            assert!(abs(s * s + c * c - 1.0) < 2e-3, "a={a} s={s} c={c}");
        }
        assert!(abs(sin(PI / 6.0) - 0.5) < 1e-3);
        assert!(abs(cos(PI / 3.0) - 0.5) < 1e-3);
        assert!(abs(sqrt(2.0) - core::f32::consts::SQRT_2) < 1e-5);
        assert!(abs(sqrt(1e6) - 1000.0) < 1e-2);
    }

    /// The previous per-pixel version, kept to check the span version against.\n    /// Draw `src` (sw x sh, row stride `sstride`) mapped onto the screen quad
    /// `q` (TL, TR, BR, BL) with perspective-correct bilinear sampling,
    /// anti-aliased edges and global `opacity` (0..65535). Integer inner loop.
    fn textured_quad_reference(c: &mut Canvas, src: &[Px], sw: i32, sh: i32, sstride: i32, q: &[(f32, f32); 4], opacity: u32) {
        if sw <= 1 || sh <= 1 || opacity == 0 {
            return;
        }
        let Some(inv) = invert3(&square_to_quad(q)) else { return };
        let minx = q.iter().map(|p| p.0).fold(f32::MAX, |a, b| if b < a { b } else { a });
        let maxx = q.iter().map(|p| p.0).fold(f32::MIN, |a, b| if b > a { b } else { a });
        let miny = q.iter().map(|p| p.1).fold(f32::MAX, |a, b| if b < a { b } else { a });
        let maxy = q.iter().map(|p| p.1).fold(f32::MIN, |a, b| if b > a { b } else { a });
        let bb = Rect::new(floor(minx) as i32, floor(miny) as i32, (maxx - floor(minx)) as i32 + 2, (maxy - floor(miny)) as i32 + 2).intersect(&c.clip());
        if bb.is_empty() {
            return;
        }
        // Fixed point: u = (A x + B y + C) / (G x + H y + I), sampled at pixel centres.
        // Normalise so that the denominator is ~1 near the quad.
        let cxp = (minx + maxx) / 2.0;
        let cyp = (miny + maxy) / 2.0;
        let dn = inv[6] * cxp + inv[7] * cyp + inv[8];
        if abs(dn) < 1e-9 {
            return;
        }
        let k = 1.0 / dn;
        const S: f32 = 16_777_216.0; // 2^24
        let fx = |v: f32| (v * k * S) as i64;
        let (a, b, cc) = (fx(inv[0]), fx(inv[1]), fx(inv[2]));
        let (d, e, f) = (fx(inv[3]), fx(inv[4]), fx(inv[5]));
        let (g, h, i) = (fx(inv[6]), fx(inv[7]), fx(inv[8]));
        let tw = (sw - 1) as i64 * 256;
        let th = (sh - 1) as i64 * 256;
        // Edge softness: one texel = 256 units; anti-alias over ~1 screen pixel,
        // approximated by the texel scale at the centre.
        let scale_x = {
            let p0 = (q[0].0 - q[1].0, q[0].1 - q[1].1);
            sqrt(p0.0 * p0.0 + p0.1 * p0.1) / sw as f32
        };
        let aa = ((256.0 / scale_x.max(0.05)) as i64).clamp(64, 256 * 16);
        let stride = c.stride;
        for y in bb.y..bb.bottom() {
            let yc = y as i64 * 2 + 1; // pixel centre in half-pixels
            let mut nu = (a * (bb.x as i64 * 2 + 1) + b * yc) / 2 + cc;
            let mut nv = (d * (bb.x as i64 * 2 + 1) + e * yc) / 2 + f;
            let mut dd = (g * (bb.x as i64 * 2 + 1) + h * yc) / 2 + i;
            let row = (y * stride) as usize;
            for x in bb.x..bb.right() {
                if dd > 0 {
                    // texel coordinates in 1/256
                    let u = ((nu as i128 * (tw + 256) as i128) / dd as i128) as i64 - 128;
                    let v = ((nv as i128 * (th + 256) as i128) / dd as i128) as i64 - 128;
                    if u > -aa && v > -aa && u < tw + aa && v < th + aa {
                        // coverage from the distance to the nearest edge
                        let edge = (u + aa / 2).min(tw + aa / 2 - u).min(v + aa / 2).min(th + aa / 2 - v);
                        let cov = if edge >= aa { 65535 } else { (edge.max(0) * 65535 / aa) as u32 };
                        let uc = u.clamp(0, tw);
                        let vc = v.clamp(0, th);
                        let x0 = (uc >> 8) as i32;
                        let y0 = (vc >> 8) as i32;
                        let x1 = (x0 + 1).min(sw - 1);
                        let y1 = (y0 + 1).min(sh - 1);
                        let tx = (uc & 0xff) as u32 * 257;
                        let ty = (vc & 0xff) as u32 * 257;
                        let p00 = src[(y0 * sstride + x0) as usize];
                        let p01 = src[(y0 * sstride + x1) as usize];
                        let p10 = src[(y1 * sstride + x0) as usize];
                        let p11 = src[(y1 * sstride + x1) as usize];
                        let p = color::mix(color::mix(p00, p01, tx), color::mix(p10, p11, tx), ty);
                        let a16 = (color::a(p) as u64 * opacity as u64 / 65535 * cov as u64 / 65535) as u16;
                        if a16 > 0 {
                            let dst = &mut c.buf[row + x as usize];
                            *dst = blend_px(*dst, color::alpha16(p, a16));
                        }
                    }
                }
                nu += a;
                nv += d;
                dd += g;
            }
        }
    }

    #[test]
    fn span_version_matches_the_exact_one() {
        // A window turned in perspective, as the switcher and animations draw it.
        // Smooth gradients: a colour difference measures the coordinate error
        // (about 1 level per texel horizontally, 1.3 vertically).
        let (sw, sh) = (320, 200);
        let src: Vec<Px> = (0..sw * sh).map(|i| color::rgb((i % sw * 255 / sw) as u8, (i / sw * 255 / sh) as u8, 128)).collect();
        let white = vec![color::WHITE; (sw * sh) as usize];
        for (ry, scale) in [(0.0f32, 1.0f32), (0.5, 0.9), (-0.9, 0.7), (1.05, 0.6)] {
            let q = card_corners(sw as f32, sh as f32, 400.0, 250.0, 0.0, ry, scale, 1400.0);
            let (w, h) = (800, 500);
            let draw = |tex: &[Px], exact: bool| {
                let mut buf = vec![color::OPAQUE; (w * h) as usize];
                let mut c = Canvas::new(&mut buf, w, h, w);
                if exact {
                    textured_quad_reference(&mut c, tex, sw, sh, sw, &q, 65535)
                } else {
                    textured_quad(&mut c, tex, sw, sh, sw, &q, 65535)
                }
                buf
            };
            let (a, b) = (draw(&src, false), draw(&src, true));
            let (ca, cb) = (draw(&white, false), draw(&white, true));
            let full = |p: Px| p & 0xffff == 0xffff;
            let chan = |x: Px, y: Px| [0, 16, 32].iter().map(|&s| (((x >> s) & 0xffff) as i64 - ((y >> s) & 0xffff) as i64).unsigned_abs()).max().unwrap();
            // Inside the card: the same texels (within a third of a texel step).
            let mut worst = 0;
            let mut inside = 0;
            for k in 0..a.len() {
                if full(ca[k]) && full(cb[k]) {
                    inside += 1;
                    worst = worst.max(chan(a[k], b[k]));
                }
            }
            assert!(inside > 10_000, "ry {ry}: card not drawn");
            assert!(worst <= 0x200, "ry {ry}: inside, worst channel difference {worst:#x}");
            // Coverage: the edge moves by less than a pixel.
            let covered = |v: &[Px]| v.iter().filter(|&&p| p & 0xffff > 0x8000).count() as i64;
            let (na, nb) = (covered(&ca), covered(&cb));
            assert!((na - nb).abs() * 100 <= nb, "ry {ry}: covered {na} vs {nb}");
        }
    }

    #[test]
    fn row_runs_change_no_pixels() {
        // A texture with transparent and opaque texels, drawn at many angles,
        // mirrored (reflections), faded and on odd shapes: walking only each
        // row's run must give exactly the picture of walking the whole box.
        let (sw, sh) = (61, 43);
        let src: Vec<Px> =
            (0..sw * sh).map(|i| color::argb8(0xff00_0000u32.wrapping_sub(((i % 7) as u32) << 28) | (i as u32).wrapping_mul(2654435761) >> 8)).collect();
        let (w, h) = (320, 240);
        let mut quads: Vec<[(f32, f32); 4]> = Vec::new();
        for k in 0..24 {
            let ry = -1.3 + k as f32 * 0.11;
            let q = card_corners(sw as f32, sh as f32, 160.0 + k as f32 * 1.7, 100.0, 0.0, ry, 2.4, 1400.0);
            quads.push(q);
            quads.push([(q[0].0, 380.0 - q[0].1), (q[1].0, 380.0 - q[1].1), (q[2].0, 380.0 - q[2].1), (q[3].0, 380.0 - q[3].1)]);
        }
        quads.push([(10.5, 10.25), (300.0, 30.0), (280.75, 200.5), (40.0, 220.0)]);
        quads.push([(-50.0, -40.0), (400.0, 10.0), (350.0, 300.0), (-20.0, 260.0)]); // larger than the canvas
        quads.push([(100.0, 100.0), (101.0, 100.0), (101.0, 101.0), (100.0, 101.0)]); // one pixel
        quads.push([(50.0, 50.0), (250.0, 50.0), (60.0, 180.0), (240.0, 180.0)]); // crossed (not convex)
        for (n, q) in quads.iter().enumerate() {
            for (bilinear, fade) in [(true, None), (false, None), (false, Some((120, 200)))] {
                let mut a = vec![color::hex(0x204060); (w * h) as usize];
                let mut b = a.clone();
                quad_impl(&mut Canvas::new(&mut a, w, h, w), &src, sw, sh, sw, q, 50000, bilinear, fade, true, (1, 1));
                quad_impl(&mut Canvas::new(&mut b, w, h, w), &src, sw, sh, sw, q, 50000, bilinear, fade, false, (1, 1));
                let diff = a.iter().zip(&b).filter(|(x, y)| x != y).count();
                assert_eq!(diff, 0, "quad {n} {q:?} bilinear {bilinear} fade {fade:?}: {diff} pixels differ");
            }
        }
    }

    #[test]
    fn blocks_copy_their_sample() {
        // One colour: a block-drawn card matches the full one inside, the
        // edges differ by at most a block, and hostile shapes are harmless.
        let (sw, sh) = (40, 30);
        let src = vec![color::hex(0xc06030); (sw * sh) as usize];
        let (w, h) = (300, 200);
        for k in 0..12 {
            let q = card_corners(sw as f32, sh as f32, 150.0, 100.0, 0.0, -1.1 + k as f32 * 0.2, 4.0, 1400.0);
            for block in [(2, 1), (2, 2)] {
                let mut full = vec![color::hex(0x101010); (w * h) as usize];
                let mut low = full.clone();
                textured_quad_blocks(&mut Canvas::new(&mut full, w, h, w), &src, sw, sh, sw, &q, 65535, false, None, (1, 1));
                textured_quad_blocks(&mut Canvas::new(&mut low, w, h, w), &src, sw, sh, sw, &q, 65535, false, None, block);
                let card = |b: &[Px]| b.iter().filter(|&&p| p == color::hex(0xc06030)).count();
                let (nf, nl) = (card(&full), card(&low));
                assert!(nf > 5000, "k {k}: card not drawn");
                assert!(nl.abs_diff(nf) * 100 <= nf * 4, "k {k} {block:?}: {nl} vs {nf} card pixels");
            }
        }
        let mut buf = vec![0 as Px; 64 * 64];
        let odd = [
            [(0.0, 0.0), (63.0, 0.0), (63.0, 63.0), (0.0, 63.0)],
            [(-1e30, 5.0), (1e30, 5.0), (3.0, 1e30), (3.0, -1e30)],
            [(f32::NAN, 0.0), (1.0, 1.0), (2.0, 2.0), (3.0, 3.0)],
        ];
        for q in &odd {
            for block in [(2, 2), (0, 9), (-3, 2)] {
                textured_quad_blocks(&mut Canvas::new(&mut buf, 63, 63, 64), &src, sw, sh, sw, q, 65535, true, Some((10, 60)), block);
            }
        }
    }

    #[test]
    fn hostile_quads_are_harmless() {
        let src = vec![color::WHITE; 64 * 64];
        let (w, h) = (100, 80);
        let mut buf = vec![0u64; (w * h) as usize];
        let mut c = Canvas::new(&mut buf, w, h, w);
        let bad = [
            [(f32::NAN, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0)],
            [(0.0, 0.0), (f32::INFINITY, 0.0), (10.0, 10.0), (0.0, 10.0)],
            [(0.0, 0.0), (0.0, 0.0), (0.0, 0.0), (0.0, 0.0)],
            [(-1e9, -1e9), (1e9, -1e9), (1e9, 1e9), (-1e9, 1e9)],
            [(50.0, 0.0), (0.0, 50.0), (50.0, 100.0), (100.0, 50.0)],
        ];
        for q in bad {
            textured_quad(&mut c, &src, 64, 64, 64, &q, 65535);
            textured_quad_ex(&mut c, &src, 64, 64, 64, &q, 65535, false);
        }
        // A source shorter than its size claims is refused.
        textured_quad(&mut c, &src[..100], 64, 64, 64, &[(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0)], 65535);
    }

    #[test]
    fn identity_quad_copies_pixels() {
        let (w, h) = (16, 12);
        let src: Vec<Px> = (0..w * h).map(|i| color::OPAQUE | (i as u64 * 257) << 16).collect();
        let mut dst = vec![0u64; (w * h) as usize];
        let mut c = Canvas::new(&mut dst, w, h, w);
        let q = [(0.0, 0.0), (w as f32, 0.0), (w as f32, h as f32), (0.0, h as f32)];
        textured_quad(&mut c, &src, w, h, w, &q, 65535);
        // interior pixels must match exactly
        for y in 1..h - 1 {
            for x in 1..w - 1 {
                let i = (y * w + x) as usize;
                assert_eq!(dst[i] & 0x0000_ffff_ffff_ffff, src[i] & 0x0000_ffff_ffff_ffff, "at {x},{y}");
            }
        }
    }

    #[test]
    fn cube_renders_something() {
        let (w, h) = (64, 48);
        let mut buf = vec![color::OPAQUE; (w * h) as usize];
        let mut c = Canvas::new(&mut buf, w, h, w);
        let mut r = Renderer::new(w, h);
        r.view = Mat4::look_at(v3(2.0, 1.5, 3.0), v3(0.0, 0.0, 0.0), v3(0.0, 1.0, 0.0));
        r.draw(&mut c, 0, 0, &Mesh::cube(1.5), &Mat4::IDENTITY, &Material::new(0xd9822b));
        let lit = buf.iter().filter(|&&p| p != color::OPAQUE).count();
        assert!(lit > 300, "only {lit} pixels drawn");
        assert!(r.triangles >= 4 && r.triangles <= 8);
    }
}
