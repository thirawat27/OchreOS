//! Text selection, copy and find over a laid-out page's display list.
//!
//! Positions point into [`DisplayItem::Text`] runs, which the display list
//! holds in reading order, so ordering positions orders them on the page.

use alloc::string::String;
use alloc::vec::Vec;

use crate::TextMeasure;
use crate::paint::{DisplayItem, Rect};

/// A caret position: byte `byte` of the text run at index `item` of the
/// display list.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct TextPos {
    pub item: usize,
    pub byte: usize,
}

/// A text run of the display list, borrowed.
struct Run<'a> {
    item: usize,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    text: &'a str,
    px: f32,
    bold: bool,
    italic: bool,
    mono: bool,
}

impl Run<'_> {
    /// Width of the first `b` bytes.
    fn width_to(&self, b: usize, m: &mut dyn TextMeasure) -> i32 {
        let b = floor_char(self.text, b);
        m.width(&self.text[..b], self.px, self.bold, self.italic, self.mono)
    }
    /// The caret nearest to x (page coordinates).
    fn caret_at(&self, x: i32, m: &mut dyn TextMeasure) -> usize {
        let dx = x - self.x;
        let mut best = (0usize, i32::MAX);
        for b in self.text.char_indices().map(|(i, _)| i).chain(core::iter::once(self.text.len())) {
            let d = (self.width_to(b, m) - dx).abs();
            if d < best.1 {
                best = (b, d);
            }
        }
        best.0
    }
}

fn runs(items: &[DisplayItem]) -> Vec<Run<'_>> {
    items
        .iter()
        .enumerate()
        .filter_map(|(item, it)| match it {
            DisplayItem::Text { x, y, w, h, text, px, bold, italic, mono, .. } => {
                Some(Run { item, x: *x, y: *y, w: *w, h: *h, text: text.as_str(), px: *px, bold: *bold, italic: *italic, mono: *mono })
            }
            _ => None,
        })
        .collect()
}

fn floor_char(s: &str, mut i: usize) -> usize {
    i = i.min(s.len());
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// The caret position for a point of the page: in the run under it; else
/// the nearest run on that line (its start or end); else the end of the
/// last run above, or the start of the first run when nothing is above.
/// `None` when the page has no text.
pub fn text_at(items: &[DisplayItem], x: i32, y: i32, m: &mut dyn TextMeasure) -> Option<TextPos> {
    let rs = runs(items);
    let on_line: Vec<&Run> = rs.iter().filter(|r| y >= r.y && y < r.y + r.h).collect();
    if !on_line.is_empty() {
        if let Some(r) = on_line.iter().find(|r| x >= r.x && x < r.x + r.w) {
            return Some(TextPos { item: r.item, byte: r.caret_at(x, m) });
        }
        // Beside the runs of this line: the closest one's nearer end.
        let r = on_line.iter().min_by_key(|r| if x < r.x { r.x - x } else { x - (r.x + r.w) })?;
        let byte = if x < r.x { 0 } else { r.text.len() };
        return Some(TextPos { item: r.item, byte });
    }
    match rs.iter().filter(|r| r.y + r.h <= y).max_by_key(|r| (r.y, r.x, r.item)) {
        Some(r) => Some(TextPos { item: r.item, byte: r.text.len() }),
        None => rs.first().map(|r| TextPos { item: r.item, byte: 0 }),
    }
}

/// For each run between `a` and `b` (either order): the run and the byte
/// range of it that is selected.
fn covered<'a>(rs: &'a [Run<'a>], a: TextPos, b: TextPos) -> impl Iterator<Item = (&'a Run<'a>, usize, usize)> {
    let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
    rs.iter().filter(move |r| r.item >= lo.item && r.item <= hi.item).map(move |r| {
        let from = if r.item == lo.item { floor_char(r.text, lo.byte) } else { 0 };
        let to = if r.item == hi.item { floor_char(r.text, hi.byte) } else { r.text.len() };
        (r, from, to.max(from))
    })
}

/// The text between two positions (either order), in reading order: runs on
/// one line are joined as they are, a run on a lower line starts a new line.
pub fn selected_text(items: &[DisplayItem], a: TextPos, b: TextPos) -> String {
    let rs = runs(items);
    let mut out = String::new();
    let mut prev_bottom: Option<i32> = None;
    for (r, from, to) in covered(&rs, a, b) {
        if prev_bottom.is_some_and(|pb| r.y >= pb) {
            out.push('\n');
        }
        out.push_str(&r.text[from..to]);
        prev_bottom = Some(r.y + r.h);
    }
    out
}

/// Rectangles (page coordinates) covering the selected part of each run.
pub fn selection_rects(items: &[DisplayItem], a: TextPos, b: TextPos, m: &mut dyn TextMeasure) -> Vec<Rect> {
    let rs = runs(items);
    let mut out = Vec::new();
    for (r, from, to) in covered(&rs, a, b) {
        let (x0, x1) = (r.x + r.width_to(from, m), r.x + r.width_to(to, m));
        if x1 > x0 {
            out.push(Rect { x: x0, y: r.y, w: x1 - x0, h: r.h });
        }
    }
    out
}

/// If `needle` matches `text` at byte `at` ignoring case, the end of the match.
fn match_at(text: &str, at: usize, needle: &str) -> Option<usize> {
    let mut t = text[at..].char_indices();
    let mut end = at;
    for nc in needle.chars() {
        let (i, tc) = t.next()?;
        if !tc.to_lowercase().eq(nc.to_lowercase()) {
            return None;
        }
        end = at + i + tc.len_utf8();
    }
    Some(end)
}

/// Every place `needle` appears (ignoring case), within single runs, in
/// reading order; nothing for an empty needle.
pub fn find_all(items: &[DisplayItem], needle: &str) -> Vec<(TextPos, TextPos)> {
    let mut out = Vec::new();
    if needle.is_empty() {
        return out;
    }
    for r in runs(items) {
        let mut at = 0;
        while at < r.text.len() {
            match match_at(r.text, at, needle) {
                Some(end) => {
                    out.push((TextPos { item: r.item, byte: at }, TextPos { item: r.item, byte: end }));
                    at = end;
                }
                None => at += r.text[at..].chars().next().map_or(1, char::len_utf8),
            }
        }
    }
    out
}

/// The word around `p`, as found by `bounds(run text, byte)` (the renderer
/// knows its scripts' word breaks, e.g. Thai by dictionary).
pub fn word_at(items: &[DisplayItem], p: TextPos, bounds: &mut dyn FnMut(&str, usize) -> (usize, usize)) -> (TextPos, TextPos) {
    match items.get(p.item) {
        Some(DisplayItem::Text { text, .. }) => {
            let (a, b) = bounds(text, p.byte.min(text.len()));
            (TextPos { item: p.item, byte: floor_char(text, a) }, TextPos { item: p.item, byte: floor_char(text, b) })
        }
        _ => (p, p),
    }
}
