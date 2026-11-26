//! Vector shapes rendered from signed distance fields: every edge is
//! analytically anti-aliased, shapes can be combined (union, subtraction,
//! intersection) and filled with solid colours or linear / radial
//! gradients. Used for the icon set and other crisp UI artwork.
//!
//! Coordinates are `f32` pixels in canvas space. A `Shape` is evaluated per
//! pixel centre inside its bounding box: coverage = clamp(0.5 - distance).

use crate::g3d::sqrt;
use crate::{Canvas, Px, Rect, blend_px, color};

#[derive(Clone, Copy, Debug)]
pub struct P {
    pub x: f32,
    pub y: f32,
}

pub const fn p(x: f32, y: f32) -> P {
    P { x, y }
}

#[inline]
fn len(x: f32, y: f32) -> f32 {
    sqrt(x * x + y * y)
}
#[inline]
fn fmax(a: f32, b: f32) -> f32 {
    if a > b { a } else { b }
}
#[inline]
fn fmin(a: f32, b: f32) -> f32 {
    if a < b { a } else { b }
}
#[inline]
fn fabs(a: f32) -> f32 {
    if a < 0.0 { -a } else { a }
}
#[inline]
fn clamp(v: f32, lo: f32, hi: f32) -> f32 {
    fmax(lo, fmin(hi, v))
}

/// A 2D shape described by its signed distance (negative inside).
#[derive(Clone)]
pub enum Shape {
    Circle(P, f32),
    /// Rounded rectangle: x, y, w, h, corner radius.
    RRect(f32, f32, f32, f32, f32),
    /// Superellipse ("squircle") filling the square/rect x, y, w, h.
    Squircle(f32, f32, f32, f32),
    /// Line segment with round caps of the given width.
    Segment(P, P, f32),
    /// Ring: centre, radius, stroke width.
    Ring(P, f32, f32),
    /// Convex or concave polygon (even-odd), up to 12 points.
    Poly([P; 12], usize),
    /// Ellipse: centre, radii (approximate distance).
    Ellipse(P, f32, f32),
    Union(alloc::boxed::Box<Shape>, alloc::boxed::Box<Shape>),
    Sub(alloc::boxed::Box<Shape>, alloc::boxed::Box<Shape>),
    Inter(alloc::boxed::Box<Shape>, alloc::boxed::Box<Shape>),
    /// Grow (positive) or shrink the shape by `d` pixels.
    Offset(alloc::boxed::Box<Shape>, f32),
}

impl Shape {
    pub fn circle(cx: f32, cy: f32, r: f32) -> Shape {
        Shape::Circle(p(cx, cy), r)
    }
    pub fn rrect(x: f32, y: f32, w: f32, h: f32, r: f32) -> Shape {
        Shape::RRect(x, y, w, h, r)
    }
    pub fn seg(x0: f32, y0: f32, x1: f32, y1: f32, w: f32) -> Shape {
        Shape::Segment(p(x0, y0), p(x1, y1), w)
    }
    pub fn ring(cx: f32, cy: f32, r: f32, w: f32) -> Shape {
        Shape::Ring(p(cx, cy), r, w)
    }
    pub fn poly(pts: &[P]) -> Shape {
        let mut a = [p(0.0, 0.0); 12];
        let n = pts.len().min(12);
        a[..n].copy_from_slice(&pts[..n]);
        Shape::Poly(a, n)
    }
    pub fn union(self, o: Shape) -> Shape {
        Shape::Union(alloc::boxed::Box::new(self), alloc::boxed::Box::new(o))
    }
    pub fn minus(self, o: Shape) -> Shape {
        Shape::Sub(alloc::boxed::Box::new(self), alloc::boxed::Box::new(o))
    }
    pub fn inter(self, o: Shape) -> Shape {
        Shape::Inter(alloc::boxed::Box::new(self), alloc::boxed::Box::new(o))
    }
    pub fn offset(self, d: f32) -> Shape {
        Shape::Offset(alloc::boxed::Box::new(self), d)
    }

    /// Signed distance at (x, y).
    pub fn dist(&self, x: f32, y: f32) -> f32 {
        match self {
            Shape::Circle(c, r) => len(x - c.x, y - c.y) - r,
            Shape::Ellipse(c, rx, ry) => {
                // scaled-circle approximation, good for moderate aspect ratios
                let k = len((x - c.x) / rx, (y - c.y) / ry);
                (k - 1.0) * fmin(*rx, *ry)
            }
            Shape::RRect(rx, ry, w, h, r) => {
                let r = fmin(*r, fmin(*w, *h) / 2.0);
                let cx = rx + w / 2.0;
                let cy = ry + h / 2.0;
                let qx = fabs(x - cx) - (w / 2.0 - r);
                let qy = fabs(y - cy) - (h / 2.0 - r);
                len(fmax(qx, 0.0), fmax(qy, 0.0)) + fmin(fmax(qx, qy), 0.0) - r
            }
            Shape::Squircle(sx, sy, w, h) => {
                // |u|^5 + |v|^5 = 1, distance ≈ (f - 1) / |∇f| (scaled to pixels)
                let a = w / 2.0;
                let b = h / 2.0;
                let u = fabs(x - (sx + a)) / a;
                let v = fabs(y - (sy + b)) / b;
                let u4 = u * u * u * u;
                let v4 = v * v * v * v;
                let f = u4 * u + v4 * v - 1.0;
                let gx = 5.0 * u4 / a;
                let gy = 5.0 * v4 / b;
                let g = len(gx, gy);
                if g < 1e-6 { -fmin(a, b) } else { clamp(f / g, -fmin(a, b), 1e6) }
            }
            Shape::Segment(a, b, w) => {
                let (pax, pay) = (x - a.x, y - a.y);
                let (bax, bay) = (b.x - a.x, b.y - a.y);
                let dd = bax * bax + bay * bay;
                let h = if dd > 0.0 { clamp((pax * bax + pay * bay) / dd, 0.0, 1.0) } else { 0.0 };
                len(pax - bax * h, pay - bay * h) - w / 2.0
            }
            Shape::Ring(c, r, w) => fabs(len(x - c.x, y - c.y) - r) - w / 2.0,
            Shape::Poly(pts, n) => {
                let n = *n;
                let mut d = f32::MAX;
                let mut inside = false;
                let mut j = n - 1;
                for i in 0..n {
                    let (a, b) = (pts[j], pts[i]);
                    let (ex, ey) = (b.x - a.x, b.y - a.y);
                    let (wx, wy) = (x - a.x, y - a.y);
                    let ee = ex * ex + ey * ey;
                    let h = if ee > 0.0 { clamp((wx * ex + wy * ey) / ee, 0.0, 1.0) } else { 0.0 };
                    d = fmin(d, len(wx - ex * h, wy - ey * h));
                    if (a.y > y) != (b.y > y) && x < (b.x - a.x) * (y - a.y) / (b.y - a.y) + a.x {
                        inside = !inside;
                    }
                    j = i;
                }
                if inside { -d } else { d }
            }
            Shape::Union(a, b) => fmin(a.dist(x, y), b.dist(x, y)),
            Shape::Sub(a, b) => fmax(a.dist(x, y), -b.dist(x, y)),
            Shape::Inter(a, b) => fmax(a.dist(x, y), b.dist(x, y)),
            Shape::Offset(a, d) => a.dist(x, y) - d,
        }
    }

    /// Conservative bounding box.
    pub fn bounds(&self) -> (f32, f32, f32, f32) {
        match self {
            Shape::Circle(c, r) => (c.x - r, c.y - r, c.x + r, c.y + r),
            Shape::Ellipse(c, rx, ry) => (c.x - rx, c.y - ry, c.x + rx, c.y + ry),
            Shape::RRect(x, y, w, h, _) | Shape::Squircle(x, y, w, h) => (*x, *y, x + w, y + h),
            Shape::Segment(a, b, w) => (fmin(a.x, b.x) - w, fmin(a.y, b.y) - w, fmax(a.x, b.x) + w, fmax(a.y, b.y) + w),
            Shape::Ring(c, r, w) => (c.x - r - w, c.y - r - w, c.x + r + w, c.y + r + w),
            Shape::Poly(pts, n) => {
                let mut b = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
                for q in &pts[..*n] {
                    b = (fmin(b.0, q.x), fmin(b.1, q.y), fmax(b.2, q.x), fmax(b.3, q.y));
                }
                b
            }
            Shape::Union(a, b) => {
                let (p, q) = (a.bounds(), b.bounds());
                (fmin(p.0, q.0), fmin(p.1, q.1), fmax(p.2, q.2), fmax(p.3, q.3))
            }
            Shape::Sub(a, _) => a.bounds(),
            Shape::Inter(a, b) => {
                let (p, q) = (a.bounds(), b.bounds());
                (fmax(p.0, q.0), fmax(p.1, q.1), fmin(p.2, q.2), fmin(p.3, q.3))
            }
            Shape::Offset(a, d) => {
                let b = a.bounds();
                (b.0 - d, b.1 - d, b.2 + d, b.3 + d)
            }
        }
    }
}

/// How to colour a shape.
#[derive(Clone, Copy)]
pub enum Fill {
    Solid(Px),
    /// From (x0, y0) colour a to (x1, y1) colour b.
    Linear(f32, f32, Px, f32, f32, Px),
    /// Centre, radius, inner colour, outer colour.
    Radial(f32, f32, f32, Px, Px),
}

impl Fill {
    #[inline]
    pub fn at(&self, x: f32, y: f32) -> Px {
        match *self {
            Fill::Solid(c) => c,
            Fill::Linear(x0, y0, a, x1, y1, b) => {
                let (dx, dy) = (x1 - x0, y1 - y0);
                let dd = dx * dx + dy * dy;
                let t = if dd > 0.0 { clamp(((x - x0) * dx + (y - y0) * dy) / dd, 0.0, 1.0) } else { 0.0 };
                color::mix(a, b, (t * 65535.0) as u32)
            }
            Fill::Radial(cx, cy, r, a, b) => {
                let t = clamp(len(x - cx, y - cy) / r, 0.0, 1.0);
                color::mix(a, b, (t * 65535.0) as u32)
            }
        }
    }
}

/// Vertical gradient from `a` (top) to `b` (bottom) over y0..y1.
pub fn vgrad(y0: f32, y1: f32, a: Px, b: Px) -> Fill {
    Fill::Linear(0.0, y0, a, 0.0, y1, b)
}

/// Draw `shape` filled with `fill`, multiplied by `opacity` (0..1).
pub fn draw(c: &mut Canvas, shape: &Shape, fill: Fill, opacity: f32) {
    let (x0, y0, x1, y1) = shape.bounds();
    let bb = Rect::new(x0 as i32 - 1, y0 as i32 - 1, (x1 - x0) as i32 + 3, (y1 - y0) as i32 + 3).intersect(&c.clip());
    if bb.is_empty() || opacity <= 0.0 {
        return;
    }
    let stride = c.stride;
    for y in bb.y..bb.bottom() {
        let fy = y as f32 + 0.5;
        let row = (y * stride) as usize;
        for x in bb.x..bb.right() {
            let fx = x as f32 + 0.5;
            let d = shape.dist(fx, fy);
            if d >= 0.5 {
                continue;
            }
            let cov = clamp(0.5 - d, 0.0, 1.0) * opacity;
            let col = fill.at(fx, fy);
            let a = (color::a(col) as f32 * cov) as u16;
            if a == 0 {
                continue;
            }
            let dst = &mut c.buf[row + x as usize];
            *dst = blend_px(*dst, color::alpha16(col, a));
        }
    }
}

/// A soft shadow of `shape`: the shape blurred by `blur` pixels (distance
/// falloff), offset by (dx, dy).
pub fn shadow(c: &mut Canvas, shape: &Shape, dx: f32, dy: f32, blur: f32, col: Px) {
    let (x0, y0, x1, y1) = shape.bounds();
    let bb = Rect::new((x0 + dx - blur) as i32 - 1, (y0 + dy - blur) as i32 - 1, (x1 - x0 + 2.0 * blur) as i32 + 3, (y1 - y0 + 2.0 * blur) as i32 + 3).intersect(&c.clip());
    if bb.is_empty() {
        return;
    }
    let base = color::a(col) as f32;
    let stride = c.stride;
    for y in bb.y..bb.bottom() {
        let fy = y as f32 + 0.5 - dy;
        let row = (y * stride) as usize;
        for x in bb.x..bb.right() {
            let d = shape.dist(x as f32 + 0.5 - dx, fy);
            if d >= blur {
                continue;
            }
            // smoothstep falloff from the edge (and fully inside)
            let t = clamp((d + blur * 0.5) / (blur * 1.5), 0.0, 1.0);
            let k = 1.0 - t * t * (3.0 - 2.0 * t);
            let a = (base * k) as u16;
            if a == 0 {
                continue;
            }
            let dst = &mut c.buf[row + x as usize];
            *dst = blend_px(*dst, color::alpha16(col, a));
        }
    }
}

/// A thin highlight just inside the top edge of a shape (light from above)
/// and a soft darkening along the bottom edge: gives artwork physical depth
/// without the glossy look of older UI styles.
pub fn bevel(c: &mut Canvas, shape: &Shape, strength: f32) {
    let (x0, y0, x1, y1) = shape.bounds();
    let bb = Rect::new(x0 as i32, y0 as i32, (x1 - x0) as i32 + 1, (y1 - y0) as i32 + 1).intersect(&c.clip());
    let h = (y1 - y0).max(1.0);
    let stride = c.stride;
    for y in bb.y..bb.bottom() {
        let fy = y as f32 + 0.5;
        let vt = (fy - y0) / h; // 0 top .. 1 bottom
        let row = (y * stride) as usize;
        for x in bb.x..bb.right() {
            let d = shape.dist(x as f32 + 0.5, fy);
            if d > 0.0 || d < -1.6 {
                continue;
            }
            let edge = clamp(1.0 + d / 1.6, 0.0, 1.0); // 1 at the edge
            let (col, a) = if vt < 0.5 { (color::WHITE, edge * (0.5 - vt) * 2.0 * 0.55 * strength) } else { (color::BLACK, edge * (vt - 0.5) * 2.0 * 0.22 * strength) };
            let a16 = (a * 65535.0) as u16;
            if a16 == 0 {
                continue;
            }
            let dst = &mut c.buf[row + x as usize];
            *dst = blend_px(*dst, color::alpha16(col, a16));
        }
    }
}

/// Inner shadow: darkens the inside of `shape` near its top edge.
pub fn inner_shadow(c: &mut Canvas, shape: &Shape, depth: f32, col: Px) {
    let (x0, y0, x1, y1) = shape.bounds();
    let bb = Rect::new(x0 as i32, y0 as i32, (x1 - x0) as i32 + 1, (y1 - y0) as i32 + 1).intersect(&c.clip());
    let base = color::a(col) as f32;
    let stride = c.stride;
    for y in bb.y..bb.bottom() {
        let fy = y as f32 + 0.5;
        let row = (y * stride) as usize;
        for x in bb.x..bb.right() {
            let fx = x as f32 + 0.5;
            let d = shape.dist(fx, fy);
            if d > 0.0 {
                continue;
            }
            // distance to the edge measured upwards (light comes from above)
            let du = shape.dist(fx, fy - depth);
            if du < 0.0 {
                continue;
            }
            let k = clamp(du / depth, 0.0, 1.0) * clamp(-d * 2.0, 0.0, 1.0);
            let a = (base * k * 0.8) as u16;
            if a == 0 {
                continue;
            }
            let dst = &mut c.buf[row + x as usize];
            *dst = blend_px(*dst, color::alpha16(col, a));
        }
    }
}
