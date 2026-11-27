//! Text rendering: TrueType and OpenType (CFF) fonts drawn by our own
//! rasterizer (`raster`), a glyph cache, Thai
//! shaping and line wrapping with Thai word breaking.
#![no_std]

extern crate alloc;

pub mod raster;
pub mod thai;
pub mod wordbreak;

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

use gfx::Canvas;
pub use thai::Variant;
pub use wordbreak::Dict;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Style {
    Regular,
    Bold,
    Mono,
}

/// Raw font files.
pub struct FontData<'a> {
    pub regular: &'a [u8],
    pub bold: &'a [u8],
    pub mono: &'a [u8],
    pub thai: &'a [u8],
    pub thai_bold: &'a [u8],
    /// Chinese, Japanese and Korean: large, so fetched only when a CJK
    /// character is first drawn (empty if there is none).
    pub cjk: Option<fn() -> &'static [u8]>,
}

/// Index of the CJK face.
const CJK: usize = 5;

/// Characters drawn from the CJK font: Hangul Jamo, CJK radicals and
/// punctuation, kana, Bopomofo, Hangul compatibility Jamo, CJK ideographs
/// (with extensions and compatibility forms), Hangul syllables, CJK
/// compatibility forms, full- and half-width forms.
pub fn is_cjk(c: char) -> bool {
    matches!(c as u32,
        0x1100..=0x11FF | 0x2E80..=0x2FDF | 0x2FF0..=0x30FF | 0x3100..=0x31FF | 0x3200..=0x4DBF
        | 0x4E00..=0x9FFF | 0xA960..=0xA97F | 0xAC00..=0xD7FF | 0xF900..=0xFAFF | 0xFE30..=0xFE4F
        | 0xFF00..=0xFFEF | 0x20000..=0x3134F)
}

struct Face {
    face: ttf_parser::Face<'static>,
    upem: f32,
    /// char -> glyph ids of variants (narrow, small, less)
    variants: BTreeMap<char, [u16; 3]>,
    /// For narrow variants: x shift in font units relative to the normal glyph.
    narrow_dx: BTreeMap<char, f32>,
}

impl Face {
    fn index(&self, c: char) -> u16 {
        self.face.glyph_index(c).map_or(0, |g| g.0)
    }

    fn load(data: &'static [u8], with_variants: bool) -> Option<Face> {
        let face = ttf_parser::Face::parse(data, 0).ok()?;
        let mut variants = BTreeMap::new();
        let mut narrow_dx = BTreeMap::new();
        let upem = face.units_per_em() as f32;
        if with_variants {
            let mut by_name: BTreeMap<String, u16> = BTreeMap::new();
            for g in 0..face.number_of_glyphs() {
                if let Some(n) = face.glyph_name(ttf_parser::GlyphId(g))
                    && n.contains('.')
                {
                    by_name.insert(String::from(n), g);
                }
            }
            for cp in 0x0E00u32..0x0E80 {
                let Some(c) = char::from_u32(cp) else { continue };
                let base = alloc::format!("uni{:04X}", cp);
                let get = |suffix: &str| by_name.get(&alloc::format!("{}.{}", base, suffix)).copied().unwrap_or(0);
                let narrow = get("narrow");
                let small = get("small");
                let less = {
                    let l = get("less");
                    if l != 0 { l } else { get("short") }
                };
                if narrow | small | less != 0 {
                    variants.insert(c, [narrow, small, less]);
                }
                if narrow != 0
                    && let (Some(n), Some(b)) = (face.glyph_index(c), Some(ttf_parser::GlyphId(narrow)))
                    && let (Some(bn), Some(bb)) = (face.glyph_bounding_box(n), face.glyph_bounding_box(b))
                {
                    narrow_dx.insert(c, (bb.x_min - bn.x_min) as f32);
                }
            }
        }
        Some(Face { face, upem, variants, narrow_dx })
    }
}

#[derive(Clone)]
struct Glyph {
    w: i32,
    h: i32,
    xmin: i32,
    ymin: i32,
    advance: f32,
    bitmap: Vec<u8>,
}

/// A positioned glyph produced by layout.
#[derive(Clone, Copy, Debug)]
pub struct Placed {
    pub face: u8,
    pub glyph: u16,
    /// Pen position in 1/64 pixel.
    pub x: i32,
    pub dy: i32,
    /// Byte offset in the source string.
    pub byte: usize,
}

pub struct FontSet {
    faces: Vec<Option<Face>>, // 0 regular, 1 bold, 2 mono, 3 thai, 4 thai bold, 5 CJK
    data: [&'static [u8]; 6],
    tried: [bool; 6],
    cjk: Option<fn() -> &'static [u8]>,
    cache: BTreeMap<(u8, u16, u16), Glyph>,
    cache_bytes: usize,
    shaped: Vec<thai::Shaped>,
}

pub const MAX_CACHE: usize = 4 << 20;

impl FontSet {
    /// Fonts are parsed lazily on first use.
    pub fn new(d: &FontData<'static>) -> FontSet {
        FontSet {
            faces: alloc::vec![None, None, None, None, None, None],
            data: [d.regular, d.bold, d.mono, d.thai, d.thai_bold, &[]],
            tried: [false; 6],
            cjk: d.cjk,
            cache: BTreeMap::new(),
            cache_bytes: 0,
            shaped: Vec::new(),
        }
    }

    fn ensure(&mut self, i: usize) {
        if !self.tried[i] {
            self.tried[i] = true;
            if i == CJK
                && let Some(load) = self.cjk
            {
                self.data[i] = load();
            }
            if !self.data[i].is_empty() {
                // Only the Thai faces have glyph variants to look up.
                self.faces[i] = Face::load(self.data[i], i == 3 || i == 4);
            }
        }
    }

    fn face_for(&mut self, c: char, style: Style) -> u8 {
        let thai = thai::is_thai(c);
        let primary = match (style, thai) {
            (Style::Regular, false) => 0,
            (Style::Bold, false) => 1,
            (Style::Mono, false) => 2,
            (Style::Bold, true) => 4,
            (_, true) => 3,
        };
        let has = |s: &Self, i: u8| s.faces[i as usize].as_ref().is_some_and(|f| f.index(c) != 0);
        if is_cjk(c) {
            self.ensure(CJK);
            if has(self, CJK as u8) {
                return CJK as u8;
            }
        }
        self.ensure(primary as usize);
        if has(self, primary) {
            return primary;
        }
        for i in [0u8, 3, 1, 2, 4] {
            self.ensure(i as usize);
            if has(self, i) {
                return i;
            }
        }
        primary
    }

    /// Whether some font has a glyph for `c` (otherwise it is drawn as the
    /// "missing" box).
    pub fn covers(&mut self, c: char) -> bool {
        let f = self.face_for(c, Style::Regular);
        self.faces[f as usize].as_ref().is_some_and(|face| face.index(c) != 0)
    }

    fn glyph(&mut self, face: u8, gid: u16, px: f32) -> Option<&Glyph> {
        let key = (face, gid, (px * 4.0) as u16);
        if !self.cache.contains_key(&key) {
            let f = self.faces[face as usize].as_ref()?;
            let b = raster::glyph(&f.face, gid, px)?;
            let g = Glyph { w: b.width as i32, h: b.height as i32, xmin: b.xmin, ymin: b.ymin, advance: b.advance, bitmap: b.coverage };
            self.cache_bytes += g.bitmap.len() + 64;
            if self.cache_bytes > MAX_CACHE {
                self.cache.clear();
                self.cache_bytes = 0;
            }
            self.cache.insert(key, g);
        }
        self.cache.get(&key)
    }

    /// Lay out a single line. Returns placed glyphs and the total advance in pixels.
    pub fn layout(&mut self, text: &str, px: f32, style: Style) -> (Vec<Placed>, i32) {
        let mut shaped = core::mem::take(&mut self.shaped);
        shaped.clear();
        let mut out = Vec::with_capacity(text.len());
        let mut pen: f32 = 0.0;
        thai::shape(text, &mut shaped);
        for s in &shaped {
            let cur_byte = s.byte;
            let ch = if s.ch == '\t' { ' ' } else { s.ch };
            let fi = self.face_for(ch, style);
            let Some(face) = self.faces[fi as usize].as_ref() else { continue };
            let mut gid = face.index(ch);
            let mut dx = 0.0f32;
            let mut dy = 0.0f32;
            let scale = px / face.upem;
            if let Some(v) = face.variants.get(&ch) {
                match s.variant {
                    Variant::Narrow if v[0] != 0 => gid = v[0],
                    Variant::Small if v[1] != 0 => gid = v[1],
                    Variant::SmallNarrow => {
                        if v[1] != 0 {
                            gid = v[1];
                        }
                        dx = face.narrow_dx.get(&ch).copied().unwrap_or(-160.0) * scale;
                    }
                    Variant::Less if v[2] != 0 => gid = v[2],
                    _ => {}
                }
            } else if s.variant == Variant::Small && thai::is_tone(ch) {
                dy = -0.2 * px; // fallback: raise
            }
            let x = pen + dx;
            out.push(Placed { face: fi, glyph: gid, x: (x * 64.0) as i32, dy: dy as i32, byte: cur_byte });
            if !s.mark {
                let adv = match self.glyph(fi, gid, px) {
                    Some(g) => g.advance,
                    None => px * 0.5,
                };
                let adv = if ch == '\t' || s.ch == '\t' { adv * 4.0 } else { adv };
                pen += adv;
            }
        }
        self.shaped = shaped;
        (out, ceil(pen))
    }

    pub fn measure(&mut self, text: &str, px: f32, style: Style) -> i32 {
        self.layout(text, px, style).1
    }

    /// (ascent, descent, line height) in pixels for a size.
    pub fn line_metrics(&mut self, px: f32) -> (i32, i32, i32) {
        self.ensure(0);
        let mut asc = px * 0.95;
        let mut desc = px * 0.3;
        for f in self.faces.iter().take(1).flatten() {
            let scale = px / f.upem;
            asc = asc.max(f.face.ascender() as f32 * scale);
            desc = desc.max(-(f.face.descender() as f32) * scale);
        }
        // Leave room for stacked Thai marks.
        let asc = asc.max(px * 1.05);
        (ceil(asc), ceil(desc), ceil(asc + desc) + 1)
    }

    pub fn line_height(&mut self, px: f32) -> i32 {
        self.line_metrics(px).2
    }

    /// Draw `text` with its top-left at (x, y). Returns the advance.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(&mut self, c: &mut Canvas, x: i32, y: i32, text: &str, px: f32, style: Style, color: gfx::Px) -> i32 {
        let (asc, _, _) = self.line_metrics(px);
        self.draw_baseline(c, x, y + asc, text, px, style, color)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_baseline(&mut self, c: &mut Canvas, x: i32, baseline: i32, text: &str, px: f32, style: Style, color: gfx::Px) -> i32 {
        let (placed, w) = self.layout(text, px, style);
        for p in &placed {
            let gx = x + (p.x >> 6);
            if gx > c.clip().right() + 64 {
                break;
            }
            if let Some(g) = self.glyph(p.face, p.glyph, px) {
                if g.w == 0 {
                    continue;
                }
                let top = baseline - g.h - g.ymin + p.dy;
                let bm = g.bitmap.clone();
                let (gw, gh, xmin) = (g.w, g.h, g.xmin);
                c.draw_mask(&bm, gw, gh, gx + xmin, top, color);
            }
        }
        w
    }

    /// Byte offset of the character boundary closest to pixel `px_x` in a line.
    pub fn hit_test(&mut self, text: &str, px: f32, style: Style, px_x: i32) -> usize {
        let (placed, w) = self.layout(text, px, style);
        if px_x >= w {
            return text.len();
        }
        let mut best = 0;
        let mut prev_x = 0;
        let mut prev_b = 0;
        for p in &placed {
            let gx = p.x >> 6;
            if gx > px_x {
                // choose nearer of prev and this
                best = if px_x - prev_x < gx - px_x { prev_b } else { p.byte };
                return best;
            }
            prev_x = gx;
            prev_b = p.byte;
            best = p.byte;
        }
        let _ = best;
        if px_x - prev_x < w - px_x { prev_b } else { text.len() }
    }

    /// X position (pixels) of byte offset `byte` in a line.
    pub fn x_of(&mut self, text: &str, px: f32, style: Style, byte: usize) -> i32 {
        if byte >= text.len() {
            return self.measure(text, px, style);
        }
        self.measure(&text[..floor_char(text, byte)], px, style)
    }

    /// Wrap text to `width`, honouring explicit newlines. Returns byte ranges.
    pub fn wrap(&mut self, text: &str, px: f32, style: Style, width: i32, dict: Option<&Dict>) -> Vec<(usize, usize)> {
        let mut lines = Vec::new();
        let mut start = 0;
        for para in text.split('\n') {
            let pstart = start;
            let pend = pstart + para.len();
            if para.is_empty() || self.measure(para, px, style) <= width {
                lines.push((pstart, pend));
            } else {
                let brks = wordbreak::breaks(para, dict);
                let mut ls = 0usize;
                let mut last_ok = 0usize;
                let mut k = 0;
                while ls < para.len() {
                    // find furthest break point that fits
                    let mut fit = None;
                    while k < brks.len() {
                        let b = brks[k];
                        if b <= ls {
                            k += 1;
                            continue;
                        }
                        if self.measure(para[ls..b].trim_end(), px, style) <= width {
                            fit = Some(b);
                            k += 1;
                        } else {
                            break;
                        }
                    }
                    let rest_fits = self.measure(&para[ls..], px, style) <= width;
                    if rest_fits {
                        lines.push((pstart + ls, pend));
                        break;
                    }
                    let end = match fit {
                        Some(b) => b,
                        None => {
                            // hard break by characters
                            let mut e = ls;
                            for (i, ch) in para[ls..].char_indices() {
                                let cand = ls + i + ch.len_utf8();
                                if self.measure(&para[ls..cand], px, style) > width && e > ls {
                                    break;
                                }
                                e = cand;
                            }
                            // do not end on a split cluster
                            while e < para.len() && para[e..].chars().next().is_some_and(thai::is_mark) {
                                e += para[e..].chars().next().unwrap().len_utf8();
                            }
                            e.max(ls + 1).min(para.len())
                        }
                    };
                    let _ = last_ok;
                    lines.push((pstart + ls, pstart + end));
                    last_ok = end;
                    ls = end;
                    while ls < para.len() && para.as_bytes()[ls] == b' ' {
                        ls += 1;
                    }
                }
            }
            start = pend + 1;
        }
        lines
    }
}

fn ceil(v: f32) -> i32 {
    let t = v as i32;
    if (t as f32) < v { t + 1 } else { t }
}

pub fn floor_char(s: &str, mut i: usize) -> usize {
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// Step to the next grapheme-ish boundary (skips Thai marks).
pub fn next_boundary(s: &str, i: usize) -> usize {
    let mut it = s[i..].char_indices();
    let Some((_, c)) = it.next() else { return s.len() };
    let mut j = i + c.len_utf8();
    while j < s.len() {
        let c = s[j..].chars().next().unwrap();
        if thai::is_mark(c) {
            j += c.len_utf8();
        } else {
            break;
        }
    }
    j
}

pub fn prev_boundary(s: &str, i: usize) -> usize {
    let mut j = floor_char(s, i);
    loop {
        if j == 0 {
            return 0;
        }
        j = floor_char(s, j - 1);
        let c = s[j..].chars().next().unwrap();
        if !thai::is_mark(c) {
            return j;
        }
    }
}

#[cfg(test)]
extern crate std;

#[cfg(test)]
mod scripts {
    use super::*;

    fn read(name: &str) -> &'static [u8] {
        let p = std::format!("{}/../../assets/fonts/{}", env!("CARGO_MANIFEST_DIR"), name);
        std::boxed::Box::leak(std::fs::read(p).unwrap().into_boxed_slice())
    }

    fn cjk() -> &'static [u8] {
        read("NotoSansCJK-Regular.otf")
    }

    fn set(with_cjk: bool) -> FontSet {
        FontSet::new(&FontData {
            regular: read("NotoSans-Regular.ttf"),
            bold: read("NotoSans-Bold.ttf"),
            mono: read("NotoSansMono-Regular.ttf"),
            thai: read("NotoSansThai-Regular.ttf"),
            thai_bold: read("NotoSansThai-Bold.ttf"),
            cjk: if with_cjk { Some(cjk) } else { None },
        })
    }

    const SAMPLES: [&str; 9] = ["Hello", "Привет, мир", "Ελληνικά", "Tiếng Việt", "ภาษาไทย", "中文字体", "ひらがなカタカナ", "한국어", "（全角）"];

    #[test]
    fn every_script_has_glyphs() {
        let mut f = set(true);
        for s in SAMPLES {
            for c in s.chars().filter(|c| !c.is_whitespace()) {
                assert!(f.covers(c), "{c:?} in {s:?} has no glyph");
            }
            for style in [Style::Regular, Style::Bold, Style::Mono] {
                assert!(f.measure(s, 16.0, style) > 0, "{s:?}");
            }
        }
    }

    #[test]
    fn cjk_only_when_needed_and_missing_is_harmless() {
        // Without CJK text the CJK font is never fetched.
        let mut f = set(true);
        f.measure("Привет ภาษาไทย", 16.0, Style::Regular);
        assert!(!f.tried[CJK]);
        // No CJK font at all: no glyph, but layout still works.
        let mut none = set(false);
        assert!(!none.covers('中'));
        assert!(none.measure("中文", 16.0, Style::Regular) > 0);
        // Unassigned or private code points: drawn as boxes, no panic.
        for c in ['\u{0378}', '\u{10FFFF}', '\u{E000}', '\u{FFFF}'] {
            assert!(!f.covers(c), "{c:?}");
            let s = std::format!("a{c}b");
            assert!(f.measure(&s, 16.0, Style::Regular) > 0);
        }
        assert_eq!(f.measure("", 16.0, Style::Regular), 0);
    }
}
