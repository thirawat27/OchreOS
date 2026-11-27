#![allow(dead_code)]

use web::{DisplayItem, Document, Layout, Limits, TextMeasure};

/// Every character is 8 px wide; a line is 1.25 × the font size (20 px at 16 px).
pub struct Fake;

impl TextMeasure for Fake {
    fn width(&mut self, text: &str, _px: f32, _b: bool, _i: bool, _m: bool) -> i32 {
        text.chars().count() as i32 * 8
    }
    fn line_height(&mut self, px: f32) -> i32 {
        (px * 1.25).round() as i32
    }
}

pub fn doc(html: &str) -> Document {
    web::parse_html(html, &Limits::default())
}

/// Markup of the body's children.
pub fn body(html: &str) -> String {
    let d = doc(html);
    let b = d.body().expect("body");
    d.serialize(b)
}

/// Parses and lays out `html` at `w` px, using its `<style>` elements.
pub fn page(html: &str, w: i32) -> (Document, Layout) {
    let d = doc(html);
    let sheets: Vec<_> = d.style_texts().iter().map(|s| web::parse_stylesheet(s)).collect();
    let l = web::layout(&d, &sheets, w, &mut Fake);
    (d, l)
}

pub fn items(html: &str, w: i32) -> Vec<DisplayItem> {
    let (_, l) = page(html, w);
    web::display_list(&l)
}

/// Text items as (x, y, text).
pub fn texts(items: &[DisplayItem]) -> Vec<(i32, i32, String)> {
    items
        .iter()
        .filter_map(|i| match i {
            DisplayItem::Text { x, y, text, .. } => Some((*x, *y, text.clone())),
            _ => None,
        })
        .collect()
}

/// The first text item equal to `s`, else the first containing it.
pub fn text<'a>(items: &'a [DisplayItem], s: &str) -> &'a DisplayItem {
    items
        .iter()
        .find(|i| matches!(i, DisplayItem::Text { text, .. } if text == s))
        .or_else(|| items.iter().find(|i| matches!(i, DisplayItem::Text { text, .. } if text.contains(s))))
        .unwrap_or_else(|| panic!("no text {s:?} in {items:#?}"))
}

pub fn pos(items: &[DisplayItem], s: &str) -> (i32, i32) {
    match text(items, s) {
        DisplayItem::Text { x, y, .. } => (*x, *y),
        _ => unreachable!(),
    }
}

/// Runs `f` on a thread with a small stack (like an Ochre app thread) and a time bound.
pub fn bounded<F: FnOnce() + Send + 'static>(secs: u64, f: F) {
    let t0 = std::time::Instant::now();
    let h = std::thread::Builder::new().stack_size(256 * 1024).spawn(f).expect("spawn");
    h.join().expect("no panic");
    let e = t0.elapsed();
    assert!(e.as_secs() < secs, "took {e:?}");
}
