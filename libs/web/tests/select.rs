//! Selection, copy and find over the display list.

mod common;

use common::Fake;
use web::select::{TextPos, find_all, selected_text, selection_rects, text_at, word_at};
use web::{Color, DisplayItem};

/// A text run at (x, y), 8 px per character, 20 px line (as `Fake` measures).
fn t(x: i32, y: i32, text: &str) -> DisplayItem {
    DisplayItem::Text {
        x,
        y,
        w: text.chars().count() as i32 * 8,
        h: 20,
        text: text.into(),
        px: 16.0,
        bold: false,
        italic: false,
        mono: false,
        color: Color::BLACK,
        underline: false,
        strike: false,
    }
}

fn pos(item: usize, byte: usize) -> TextPos {
    TextPos { item, byte }
}

#[test]
fn hit_inside_and_beside_runs() {
    // A non-text item first: positions index the whole list.
    let items = [DisplayItem::Rect { x: 0, y: 0, w: 500, h: 500, color: Color::WHITE }, t(10, 10, "hello"), t(60, 10, " world"), t(10, 30, "next")];
    // Inside "hello", nearest caret to x = 10 + 2 * 8 + 3.
    assert_eq!(text_at(&items, 29, 15, &mut Fake), Some(pos(1, 2)));
    // Right of the last run on the line: its end.
    assert_eq!(text_at(&items, 400, 15, &mut Fake), Some(pos(2, 6)));
    // Left of the first run on the second line: its start.
    assert_eq!(text_at(&items, 0, 35, &mut Fake), Some(pos(3, 0)));
    // Below everything: the end of the last run.
    assert_eq!(text_at(&items, 20, 400, &mut Fake), Some(pos(3, 4)));
    // No text at all.
    assert_eq!(text_at(&items[..1], 20, 20, &mut Fake), None);
}

#[test]
fn selection_forward_and_backward_same_line() {
    let items = [t(0, 0, "hello world")];
    assert_eq!(selected_text(&items, pos(0, 0), pos(0, 5)), "hello");
    assert_eq!(selected_text(&items, pos(0, 5), pos(0, 0)), "hello");
    assert_eq!(selected_text(&items, pos(0, 3), pos(0, 3)), "");
}

#[test]
fn selection_backwards_across_runs() {
    let items = [t(0, 0, "one two"), t(0, 20, "three")];
    assert_eq!(selected_text(&items, pos(1, 3), pos(0, 4)), "two\nthr");
}

#[test]
fn runs_on_one_line_join_without_a_break() {
    let items = [t(0, 0, "bold"), t(32, 0, " and plain")];
    assert_eq!(selected_text(&items, pos(0, 0), pos(1, 10)), "bold and plain");
}

#[test]
fn selection_rects_cover_each_run() {
    let items = [t(0, 0, "one two"), t(10, 20, "three")];
    let r = selection_rects(&items, pos(0, 4), pos(1, 2), &mut Fake);
    assert_eq!(r.len(), 2);
    assert_eq!((r[0].x, r[0].y, r[0].w, r[0].h), (32, 0, 24, 20));
    assert_eq!((r[1].x, r[1].y, r[1].w, r[1].h), (10, 20, 16, 20));
}

#[test]
fn find_is_case_insensitive() {
    let items = [t(0, 0, "say hello HELLO")];
    assert_eq!(find_all(&items, "Hello"), vec![(pos(0, 4), pos(0, 9)), (pos(0, 10), pos(0, 15))]);
}

#[test]
fn find_thai() {
    let s = "สวัสดีครับ";
    let at = s.find("ครับ").unwrap();
    let items = [t(0, 0, s)];
    assert_eq!(find_all(&items, "ครับ"), vec![(pos(0, at), pos(0, s.len()))]);
}

#[test]
fn find_empty() {
    let items = [t(0, 0, "anything")];
    assert!(find_all(&items, "").is_empty());
}

#[test]
fn word_at_uses_callback() {
    let items = [t(0, 0, "one two three")];
    let bounds = |s: &str| {
        assert_eq!(s, "one two three");
        (4, 7)
    };
    assert_eq!(word_at(&items, pos(0, 5), &mut |s, _| bounds(s)), (pos(0, 4), pos(0, 7)));
}
