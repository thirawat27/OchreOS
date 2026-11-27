//! Glyph rasterizer: a glyph's outline (read on demand with `ttf-parser`,
//! TrueType quadratic or CFF cubic curves) is flattened into line segments
//! and filled with the non-zero winding rule. Each pixel row is sampled on
//! several sub-scanlines; along a sub-scanline the covered length of every
//! pixel is exact, so edges get smooth anti-aliasing in both directions.
//!
//! Nothing is prepared ahead: opening a font costs nothing and only the
//! glyphs actually drawn are ever decoded (a CJK font has 65 535).

use alloc::vec;
use alloc::vec::Vec;

/// Sub-scanlines per pixel row.
const SUB: usize = 5;

/// A rasterized glyph: `width` x `height` coverage bytes (top row first);
/// `xmin`/`ymin` place the bitmap's bottom-left corner relative to the pen
/// on the baseline (y up); `advance` is in pixels.
pub struct Bitmap {
    pub width: usize,
    pub height: usize,
    pub xmin: i32,
    pub ymin: i32,
    pub advance: f32,
    pub coverage: Vec<u8>,
}

/// An edge in bitmap pixels (y down), with its winding direction.
#[derive(Clone, Copy)]
struct Edge {
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    dir: f32,
}

/// Collects the outline as line segments in bitmap pixels.
struct Flatten {
    scale: f32,
    /// Font units to bitmap: x - ox, oy - y.
    ox: f32,
    oy: f32,
    start: (f32, f32),
    pen: (f32, f32),
    edges: Vec<Edge>,
}

impl Flatten {
    fn map(&self, x: f32, y: f32) -> (f32, f32) {
        (x * self.scale - self.ox, self.oy - y * self.scale)
    }
    fn line(&mut self, p: (f32, f32)) {
        let (a, b) = (self.pen, p);
        if a.1 != b.1 {
            let (top, bot, dir) = if a.1 < b.1 { (a, b, 1.0) } else { (b, a, -1.0) };
            self.edges.push(Edge { x0: top.0, y0: top.1, x1: bot.0, y1: bot.1, dir });
        }
        self.pen = p;
    }
    /// Number of segments for a curve spanning `len` pixels.
    fn steps(len: f32) -> usize {
        ((len / 2.0) as usize).clamp(2, 24)
    }
}

impl ttf_parser::OutlineBuilder for Flatten {
    fn move_to(&mut self, x: f32, y: f32) {
        let p = self.map(x, y);
        self.start = p;
        self.pen = p;
    }
    fn line_to(&mut self, x: f32, y: f32) {
        let p = self.map(x, y);
        self.line(p);
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        let (p0, c, p1) = (self.pen, self.map(x1, y1), self.map(x, y));
        let n = Self::steps(dist(p0, c) + dist(c, p1));
        for i in 1..=n {
            let t = i as f32 / n as f32;
            let u = 1.0 - t;
            self.line((u * u * p0.0 + 2.0 * u * t * c.0 + t * t * p1.0, u * u * p0.1 + 2.0 * u * t * c.1 + t * t * p1.1));
        }
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        let (p0, c1, c2, p1) = (self.pen, self.map(x1, y1), self.map(x2, y2), self.map(x, y));
        let n = Self::steps(dist(p0, c1) + dist(c1, c2) + dist(c2, p1));
        for i in 1..=n {
            let t = i as f32 / n as f32;
            let u = 1.0 - t;
            let (a, b, c, d) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
            self.line((a * p0.0 + b * c1.0 + c * c2.0 + d * p1.0, a * p0.1 + b * c1.1 + c * c2.1 + d * p1.1));
        }
    }
    fn close(&mut self) {
        let s = self.start;
        self.line(s);
    }
}

fn dist(a: (f32, f32), b: (f32, f32)) -> f32 {
    let (dx, dy) = (a.0 - b.0, a.1 - b.1);
    // An overestimate is fine: it only chooses the number of segments.
    abs(dx) + abs(dy)
}

fn abs(v: f32) -> f32 {
    if v < 0.0 { -v } else { v }
}

fn floor(v: f32) -> f32 {
    let t = v as i64 as f32;
    if t > v { t - 1.0 } else { t }
}

fn ceil(v: f32) -> f32 {
    let t = v as i64 as f32;
    if t < v { t + 1.0 } else { t }
}

/// Add `weight` times the covered length of [xa, xb) to each pixel of `row`.
fn span(row: &mut [f32], xa: f32, xb: f32, weight: f32) {
    let w = row.len() as f32;
    let (xa, xb) = (xa.max(0.0), xb.min(w));
    if xb <= xa {
        return;
    }
    let (ia, ib) = (xa as usize, xb as usize);
    if ia == ib {
        row[ia] += (xb - xa) * weight;
        return;
    }
    row[ia] += (ia as f32 + 1.0 - xa) * weight;
    let end = ib.min(row.len());
    for c in &mut row[ia + 1..end] {
        *c += weight;
    }
    if ib < row.len() {
        row[ib] += (xb - ib as f32) * weight;
    }
}

/// Rasterize glyph `gid` of `face` at `px` pixels per em (`None` if the
/// glyph does not exist).
pub fn glyph(face: &ttf_parser::Face, gid: u16, px: f32) -> Option<Bitmap> {
    let g = ttf_parser::GlyphId(gid);
    if gid >= face.number_of_glyphs() || !(px > 0.0 && px < 4096.0) {
        return None;
    }
    let scale = px / face.units_per_em() as f32;
    let advance = face.glyph_hor_advance(g).unwrap_or(0) as f32 * scale;
    let empty = Bitmap { width: 0, height: 0, xmin: 0, ymin: 0, advance, coverage: Vec::new() };
    let Some(bb) = face.glyph_bounding_box(g) else { return Some(empty) };
    let x0 = floor(bb.x_min as f32 * scale);
    let y0 = floor(bb.y_min as f32 * scale);
    let x1 = ceil(bb.x_max as f32 * scale);
    let y1 = ceil(bb.y_max as f32 * scale);
    let (w, h) = ((x1 - x0) as usize, (y1 - y0) as usize);
    if w == 0 || h == 0 || w > 4096 || h > 4096 {
        return Some(empty);
    }
    let mut f = Flatten { scale, ox: x0, oy: y1, start: (0.0, 0.0), pen: (0.0, 0.0), edges: Vec::new() };
    face.outline_glyph(g, &mut f);
    let mut cov = vec![0f32; w * h];
    let mut cross: Vec<(f32, f32)> = Vec::new();
    let weight = 1.0 / SUB as f32;
    for y in 0..h {
        let row = &mut cov[y * w..(y + 1) * w];
        for s in 0..SUB {
            let sy = y as f32 + (s as f32 + 0.5) * weight;
            cross.clear();
            for e in &f.edges {
                if e.y0 <= sy && sy < e.y1 {
                    let x = e.x0 + (sy - e.y0) * (e.x1 - e.x0) / (e.y1 - e.y0);
                    cross.push((x, e.dir));
                }
            }
            cross.sort_unstable_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(core::cmp::Ordering::Equal));
            let mut wind = 0.0;
            let mut from = 0.0;
            for &(x, d) in &cross {
                let was = wind != 0.0;
                wind += d;
                if !was && wind != 0.0 {
                    from = x;
                } else if was && wind == 0.0 {
                    span(row, from, x, weight);
                }
            }
        }
    }
    let coverage = cov.iter().map(|&c| (c.clamp(0.0, 1.0) * 255.0 + 0.5) as u8).collect();
    Some(Bitmap { width: w, height: h, xmin: x0 as i32, ymin: y0 as i32, advance, coverage })
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;

    fn face() -> ttf_parser::Face<'static> {
        let p = std::format!("{}/../../assets/fonts/NotoSans-Regular.ttf", env!("CARGO_MANIFEST_DIR"));
        let d: &'static [u8] = std::boxed::Box::leak(std::fs::read(p).unwrap().into_boxed_slice());
        ttf_parser::Face::parse(d, 0).unwrap()
    }

    #[test]
    fn letters_have_ink_where_expected() {
        let f = face();
        let l = f.glyph_index('l').unwrap().0;
        let b = glyph(&f, l, 40.0).unwrap();
        // 'l' is a vertical bar: a full-coverage column in the middle row.
        let mid = &b.coverage[b.height / 2 * b.width..][..b.width];
        assert!(mid.iter().any(|&c| c == 255), "{mid:?}");
        assert!(b.advance > 5.0 && b.ymin == 0 && b.height >= 28);
        // 'o' has a hole: the centre is empty, the ring is inked.
        let o = glyph(&f, f.glyph_index('o').unwrap().0, 40.0).unwrap();
        assert_eq!(o.coverage[o.height / 2 * o.width + o.width / 2], 0);
        assert!(o.coverage.iter().filter(|&&c| c > 128).count() > 50);
        // Space: an advance and no bitmap.
        let sp = glyph(&f, f.glyph_index(' ').unwrap().0, 40.0).unwrap();
        assert!(sp.coverage.is_empty() && sp.advance > 5.0);
    }

    #[test]
    fn refusals() {
        let f = face();
        assert!(glyph(&f, u16::MAX, 20.0).is_none());
        let a = f.glyph_index('a').unwrap().0;
        for px in [0.0, -3.0, f32::NAN, f32::INFINITY, 1e9] {
            assert!(glyph(&f, a, px).is_none(), "{px}");
        }
        assert!(glyph(&f, a, 0.5).is_some());
    }
}
