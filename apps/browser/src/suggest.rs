//! Suggestions under the address bar while an address is typed: pages from
//! the bookmarks and the history (`browserdata::suggest`). Up / Down choose,
//! Enter or a click opens, Escape hides them.

use alloc::string::String;
use alloc::vec::Vec;

use abi::{Event, Rect, ev, key};
use browserdata::Suggestion;
use gfx::{Canvas, Theme, color};
use ui::{Style, fonts};

use crate::store::Store;

/// Rows shown at most, and the height of one.
const MAX: usize = 6;
const ROW: i32 = 44;

#[derive(Default)]
pub struct Suggest {
    items: Vec<Suggestion>,
    sel: Option<usize>,
    hover: Option<usize>,
    query: String,
}

impl Suggest {
    pub fn new() -> Suggest {
        Suggest::default()
    }

    pub fn is_open(&self) -> bool {
        !self.items.is_empty()
    }

    pub fn clear(&mut self) {
        self.items.clear();
        self.sel = None;
        self.hover = None;
        self.query.clear();
    }

    /// The address field's text changed to `query`.
    pub fn update(&mut self, query: &str, store: &Store) {
        if query == self.query {
            return;
        }
        self.query = String::from(query);
        self.items = browserdata::suggest(query, &store.history, &store.bookmarks, MAX);
        self.sel = None;
        self.hover = None;
    }

    fn rect(field: Rect, n: usize) -> Rect {
        Rect::new(field.x, field.bottom() + 4, field.w, n as i32 * ROW + 8)
    }

    fn row(field: Rect, i: usize) -> Rect {
        let r = Self::rect(field, i + 1);
        Rect::new(r.x + 4, r.y + 4 + i as i32 * ROW, r.w - 8, ROW)
    }

    /// Keys and pointer while open. Returns `(consumed, url to open)`.
    pub fn event(&mut self, e: &Event, field: Rect) -> (bool, Option<String>) {
        if !self.is_open() {
            return (false, None);
        }
        let n = self.items.len();
        let at = |x: i32, y: i32| (0..n).find(|&i| Self::row(field, i).contains(x, y));
        match e.kind {
            ev::KEY_DOWN => match e.code {
                key::DOWN => {
                    self.sel = Some(self.sel.map_or(0, |s| (s + 1) % n));
                    (true, None)
                }
                key::UP => {
                    self.sel = Some(self.sel.map_or(n - 1, |s| (s + n - 1) % n));
                    (true, None)
                }
                key::ENTER | key::KP_ENTER => match self.sel {
                    Some(i) => {
                        let u = self.items[i].url.clone();
                        self.clear();
                        (true, Some(u))
                    }
                    None => (false, None),
                },
                key::ESCAPE => {
                    self.clear();
                    (true, None)
                }
                _ => (false, None),
            },
            ev::MOUSE_MOVE => {
                self.hover = at(e.x, e.y);
                if self.hover.is_some() {
                    ui::want_cursor(abi::cursor::HAND);
                }
                (self.hover.is_some(), None)
            }
            ev::MOUSE_DOWN => match at(e.x, e.y) {
                Some(i) => {
                    let u = self.items[i].url.clone();
                    self.clear();
                    (true, Some(u))
                }
                None => (false, None),
            },
            _ => (false, None),
        }
    }

    pub fn draw(&self, c: &mut Canvas, t: &Theme, field: Rect) {
        if !self.is_open() {
            return;
        }
        let r = Self::rect(field, self.items.len());
        c.shadow(r, 10, 14, 4, color::alpha(color::BLACK, if t.dark { 140 } else { 55 }));
        c.round_rect(r, 10, t.surface);
        c.round_rect_outline(r, 10, t.border);
        for (i, s) in self.items.iter().enumerate() {
            let row = Self::row(field, i);
            if self.sel == Some(i) || self.hover == Some(i) {
                c.round_rect(row, 6, t.surface_hover);
            }
            let title = if s.title.trim().is_empty() { s.url.as_str() } else { s.title.as_str() };
            let mark = if s.bookmarked { "★ " } else { "" };
            let mut line = alloc::format!("{mark}{title}");
            while fonts().measure(&line, ui::FONT_SIZE, Style::Regular) > row.w - 24 && line.pop().is_some() {}
            let mut url = s.url.clone();
            while fonts().measure(&url, 11.0, Style::Regular) > row.w - 24 && url.pop().is_some() {}
            ui::text(c, row.x + 12, row.y + 4, &line, t.text);
            fonts().draw(c, row.x + 12, row.y + 24, &url, 11.0, Style::Regular, t.text2);
        }
    }
}
