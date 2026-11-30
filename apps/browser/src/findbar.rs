//! The find bar (Ctrl+F): a field over the top right of the page; matches
//! are highlighted as you type, Enter / Shift+Enter go to the next /
//! previous one, Escape closes it.

use alloc::string::{String, ToString};

use abi::{Event, Rect, ev, key, mods};
use gfx::{Canvas, Theme, color};
use ui::{Button, Icon, TextBox, tr};

use crate::tab::Tab;

const W: i32 = 400;
const H: i32 = 46;

pub struct FindBar {
    pub open: bool,
    field: TextBox,
    prev: Button,
    next: Button,
    close: Button,
    /// The text last searched for.
    last: String,
}

impl FindBar {
    pub fn new() -> FindBar {
        FindBar {
            open: false,
            field: TextBox::new(0, 0, 210, 32).with_placeholder(&tr("Find in page")),
            prev: Button::new(0, 0, 32, 32, "").subtle().with_icon(Icon::Back).with_tooltip(&tr("Previous")),
            next: Button::new(0, 0, 32, 32, "").subtle().with_icon(Icon::Forward).with_tooltip(&tr("Next")),
            close: Button::new(0, 0, 32, 32, "").subtle().with_icon(Icon::Close).with_tooltip(&tr("Close")),
            last: String::new(),
        }
    }

    fn rect(view: Rect) -> Rect {
        Rect::new(view.right() - W - 20, view.y + 8, W, H)
    }

    fn place(&mut self, view: Rect) {
        let r = Self::rect(view);
        self.field.rect = Rect::new(r.x + 8, r.y + 7, 210, 32);
        self.prev.rect = Rect::new(r.right() - 112, r.y + 7, 32, 32);
        self.next.rect = Rect::new(r.right() - 76, r.y + 7, 32, 32);
        self.close.rect = Rect::new(r.right() - 40, r.y + 7, 32, 32);
    }

    /// Open it (or select its text again) for the active tab.
    pub fn show(&mut self, tab: &mut Tab, view: Rect) {
        self.open = true;
        self.field.focused = true;
        self.field.buf.select_all();
        if !self.last.is_empty() {
            tab.find(&self.last.clone(), view);
        }
    }

    pub fn hide(&mut self, tab: &mut Tab) {
        self.open = false;
        self.field.focused = false;
        tab.clear_find();
    }

    /// Whether its field has the keyboard.
    pub fn typing(&self) -> bool {
        self.open && self.field.focused
    }

    /// Handle an event while open; returns whether it was the bar's.
    pub fn event(&mut self, e: &Event, view: Rect, tab: &mut Tab) -> bool {
        if !self.open {
            return false;
        }
        self.place(view);
        let on_bar = Self::rect(view).contains(e.x, e.y);
        if e.kind == ev::MOUSE_DOWN {
            self.field.focused = self.field.rect.contains(e.x, e.y);
        }
        if self.close.event(e) || (e.kind == ev::KEY_DOWN && e.code == key::ESCAPE && self.field.focused) {
            self.hide(tab);
            return true;
        }
        if self.prev.event(e) {
            tab.find_step(-1, view);
        }
        if self.next.event(e) {
            tab.find_step(1, view);
        }
        if self.field.focused && e.kind == ev::KEY_DOWN && (e.code == key::ENTER || e.code == key::KP_ENTER) {
            tab.find_step(if e.mods & mods::SHIFT != 0 { -1 } else { 1 }, view);
            return true;
        }
        let keys = self.field.focused && matches!(e.kind, ev::KEY_DOWN | ev::KEY_UP);
        self.field.event(e);
        if self.field.text() != self.last {
            self.last = self.field.text().to_string();
            tab.find(&self.last.clone(), view);
        }
        keys || (on_bar && matches!(e.kind, ev::MOUSE_DOWN | ev::MOUSE_UP | ev::MOUSE_MOVE))
    }

    pub fn draw(&mut self, c: &mut Canvas, t: &Theme, view: Rect, tab: &Tab) {
        if !self.open {
            return;
        }
        self.place(view);
        let r = Self::rect(view);
        c.shadow(r, 10, 14, 4, color::alpha(color::BLACK, if t.dark { 140 } else { 55 }));
        c.round_rect(r, 10, t.surface);
        c.round_rect_outline(r, 10, t.border);
        self.field.draw(c, t);
        if !self.last.is_empty() {
            ui::text(c, self.field.rect.right() + 8, r.y + (H - ui::line_height()) / 2, &tab.find_status(), t.text2);
        }
        for b in [&self.prev, &self.next, &self.close] {
            b.draw(c, t);
        }
    }
}
