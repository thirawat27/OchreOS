//! Widgets in the Ochre style: rounded, flat, with hover / pressed / focus
//! states and an accent colour.
//!
//! Every widget has a `rect`, an `event(&Event) -> bool` method that returns
//! true when the widget was activated or changed, and a `draw` method.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::{Canvas, Event, Icon, Px, Rect, Style, Theme, color, ev, fonts, key, line_height, measure, mods, text};

pub fn hovered(r: Rect, e: &Event, cur: bool) -> bool {
    match e.kind {
        ev::MOUSE_MOVE => r.contains(e.x, e.y),
        ev::MOUSE_LEAVE => false,
        _ => cur,
    }
}

// ---- button ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ButtonKind {
    /// Accent-filled call to action.
    Primary,
    /// Neutral surface with a border.
    Secondary,
    /// No background until hovered (toolbars).
    Subtle,
}

pub struct Button {
    pub rect: Rect,
    pub label: String,
    pub kind: ButtonKind,
    pub icon: Option<Icon>,
    pub enabled: bool,
    pub hover: bool,
    pub pressed: bool,
    pub toggled: bool,
    /// Shown after the pointer rests on the button (icon-only buttons),
    /// also while it is disabled.
    pub tooltip: Option<String>,
    tip_hover: bool,
}

impl Button {
    pub fn new(x: i32, y: i32, w: i32, h: i32, label: &str) -> Button {
        Button {
            rect: Rect::new(x, y, w, h),
            label: label.to_string(),
            kind: ButtonKind::Secondary,
            icon: None,
            enabled: true,
            hover: false,
            pressed: false,
            toggled: false,
            tooltip: None,
            tip_hover: false,
        }
    }
    pub fn with_tooltip(mut self, text: &str) -> Button {
        self.tooltip = Some(text.to_string());
        self
    }
    pub fn primary(mut self) -> Button {
        self.kind = ButtonKind::Primary;
        self
    }
    pub fn subtle(mut self) -> Button {
        self.kind = ButtonKind::Subtle;
        self
    }
    pub fn with_icon(mut self, i: Icon) -> Button {
        self.icon = Some(i);
        self
    }

    /// Returns true when clicked.
    pub fn event(&mut self, e: &Event) -> bool {
        if let Some(tip) = &self.tooltip {
            let was = self.tip_hover;
            self.tip_hover = hovered(self.rect, e, was);
            match (was, self.tip_hover) {
                (false, true) => crate::tooltip::hover(tip),
                (true, false) => crate::tooltip::leave(tip),
                _ => {}
            }
        }
        if !self.enabled {
            return false;
        }
        self.hover = hovered(self.rect, e, self.hover);
        match e.kind {
            ev::MOUSE_DOWN if e.code == abi::button::LEFT && self.rect.contains(e.x, e.y) => {
                self.pressed = true;
                false
            }
            ev::MOUSE_UP => {
                let was = self.pressed;
                self.pressed = false;
                was && self.rect.contains(e.x, e.y)
            }
            _ => false,
        }
    }

    pub fn draw(&self, c: &mut Canvas, t: &Theme) {
        let r = self.rect;
        let (bg, fg, border) = match self.kind {
            ButtonKind::Primary => {
                let bg = if !self.enabled {
                    color::alpha(t.accent, 100)
                } else if self.pressed {
                    t.accent_pressed
                } else if self.hover {
                    t.accent_hover
                } else {
                    t.accent
                };
                (bg, t.on_accent, color::alpha(color::WHITE, 40))
            }
            ButtonKind::Secondary => {
                let bg = if self.pressed {
                    t.surface_pressed
                } else if self.hover || self.toggled {
                    t.surface_hover
                } else {
                    t.surface
                };
                (bg, if self.enabled { t.text } else { t.text_disabled }, t.border)
            }
            ButtonKind::Subtle => {
                let bg = if self.pressed {
                    t.surface_pressed
                } else if self.hover || self.toggled {
                    t.surface_hover
                } else {
                    color::TRANSPARENT
                };
                (bg, if self.enabled { t.text } else { t.text_disabled }, color::TRANSPARENT)
            }
        };
        c.round_rect(r, 6, bg);
        if border != 0 {
            c.round_rect_outline(r, 6, border);
        }
        let lh = line_height();
        let off = self.pressed as i32;
        let style = if self.kind == ButtonKind::Primary { Style::Bold } else { Style::Regular };
        let tw = fonts().measure(&self.label, crate::FONT_SIZE, style);
        match self.icon {
            Some(icon) if self.label.is_empty() => {
                let s = (r.h - 12).min(20);
                if crate::icons::is_glyph(icon) {
                    crate::icons::draw_tinted(c, icon, r.x + (r.w - s) / 2, r.y + (r.h - s) / 2 + off, s, fg);
                } else {
                    crate::icons::draw(c, icon, r.x + (r.w - s) / 2, r.y + (r.h - s) / 2 + off, s);
                }
            }
            Some(icon) => {
                let s = (r.h - 14).min(18);
                let total = s + 8 + tw;
                let x0 = r.x + (r.w - total) / 2;
                if crate::icons::is_glyph(icon) {
                    crate::icons::draw_tinted(c, icon, x0, r.y + (r.h - s) / 2 + off, s, fg);
                } else {
                    crate::icons::draw(c, icon, x0, r.y + (r.h - s) / 2 + off, s);
                }
                fonts().draw(c, x0 + s + 8, r.y + (r.h - lh) / 2 + off, &self.label, crate::FONT_SIZE, style, fg);
            }
            None => {
                fonts().draw(c, r.x + (r.w - tw) / 2, r.y + (r.h - lh) / 2 + off, &self.label, crate::FONT_SIZE, style, fg);
            }
        }
    }
}

// ---- label -----------------------------------------------------------------------------

pub struct Label {
    pub rect: Rect,
    pub text: String,
    pub size: f32,
    pub style: Style,
    pub color: Option<Px>,
    pub center: bool,
}

impl Label {
    pub fn new(x: i32, y: i32, s: &str) -> Label {
        Label { rect: Rect::new(x, y, 0, 0), text: s.to_string(), size: crate::FONT_SIZE, style: Style::Regular, color: None, center: false }
    }
    pub fn heading(x: i32, y: i32, s: &str) -> Label {
        Label { rect: Rect::new(x, y, 0, 0), text: s.to_string(), size: 20.0, style: Style::Bold, color: None, center: false }
    }
    pub fn set_text(&mut self, s: &str) {
        self.text = s.to_string();
    }
    pub fn draw(&self, c: &mut Canvas, t: &Theme) {
        let col = self.color.unwrap_or(t.text);
        let lh = fonts().line_height(self.size);
        for (i, line) in self.text.lines().enumerate() {
            let x = if self.center { self.rect.x + (self.rect.w - fonts().measure(line, self.size, self.style)) / 2 } else { self.rect.x };
            fonts().draw(c, x, self.rect.y + i as i32 * lh, line, self.size, self.style, col);
        }
    }
}

// ---- text editing core -------------------------------------------------------------------

/// Editing state shared by TextBox and TextArea.
#[derive(Default, Clone)]
pub struct EditBuf {
    pub text: String,
    pub cursor: usize,
    pub anchor: Option<usize>,
}

impl EditBuf {
    pub fn selection(&self) -> Option<(usize, usize)> {
        let a = self.anchor?;
        if a == self.cursor {
            return None;
        }
        Some((a.min(self.cursor), a.max(self.cursor)))
    }
    pub fn selected_text(&self) -> String {
        self.selection().map(|(a, b)| self.text[a..b].to_string()).unwrap_or_default()
    }
    pub fn delete_selection(&mut self) -> bool {
        if let Some((a, b)) = self.selection() {
            self.text.replace_range(a..b, "");
            self.cursor = a;
            self.anchor = None;
            true
        } else {
            self.anchor = None;
            false
        }
    }
    pub fn insert(&mut self, s: &str) {
        self.delete_selection();
        self.text.insert_str(self.cursor, s);
        self.cursor += s.len();
    }
    pub fn backspace(&mut self) {
        if self.delete_selection() || self.cursor == 0 {
            return;
        }
        // Delete one code point (Thai marks are removed one at a time).
        let p = text::floor_char(&self.text, self.cursor - 1);
        self.text.replace_range(p..self.cursor, "");
        self.cursor = p;
    }
    pub fn delete(&mut self) {
        if self.delete_selection() || self.cursor >= self.text.len() {
            return;
        }
        let n = text::next_boundary(&self.text, self.cursor);
        self.text.replace_range(self.cursor..n, "");
    }
    fn select_move(&mut self, shift: bool, to: usize) {
        if shift {
            if self.anchor.is_none() {
                self.anchor = Some(self.cursor);
            }
        } else {
            self.anchor = None;
        }
        self.cursor = to.min(self.text.len());
    }
    pub fn left(&mut self, shift: bool) {
        let to = if !shift && self.selection().is_some() { self.selection().unwrap().0 } else { text::prev_boundary(&self.text, self.cursor) };
        self.select_move(shift, to);
    }
    pub fn right(&mut self, shift: bool) {
        let to = if !shift && self.selection().is_some() { self.selection().unwrap().1 } else { text::next_boundary(&self.text, self.cursor) };
        self.select_move(shift, to);
    }
    /// Start of the word before the cursor (spaces skipped; Thai words by
    /// the dictionary).
    pub fn word_left(&mut self, shift: bool) {
        let before = self.text[..self.cursor].trim_end();
        let b = if before.is_empty() { 0 } else { text::wordbreak::word_bounds(&self.text, before.len() - 1, crate::dict()).0 };
        self.select_move(shift, b);
    }
    /// End of the word after the cursor (spaces skipped).
    pub fn word_right(&mut self, shift: bool) {
        let rest = &self.text[self.cursor..];
        let at = self.cursor + (rest.len() - rest.trim_start().len());
        let b = if at >= self.text.len() { self.text.len() } else { text::wordbreak::word_bounds(&self.text, at, crate::dict()).1 };
        self.select_move(shift, b);
    }
    /// Select the word at byte offset `i` (a double click).
    pub fn select_word_at(&mut self, i: usize) {
        let (a, b) = text::wordbreak::word_at_caret(&self.text, i, crate::dict());
        self.anchor = Some(a);
        self.cursor = b;
    }
    /// Select the line holding byte offset `i` (a triple click).
    pub fn select_line_at(&mut self, i: usize) {
        let i = text::floor_char(&self.text, i.min(self.text.len()));
        self.anchor = Some(self.line_start(i));
        self.cursor = self.line_end(i);
    }
    pub fn line_start(&self, i: usize) -> usize {
        self.text[..i].rfind('\n').map(|p| p + 1).unwrap_or(0)
    }
    pub fn line_end(&self, i: usize) -> usize {
        self.text[i..].find('\n').map(|p| i + p).unwrap_or(self.text.len())
    }
    pub fn home(&mut self, shift: bool) {
        let to = self.line_start(self.cursor);
        self.select_move(shift, to);
    }
    pub fn end(&mut self, shift: bool) {
        let to = self.line_end(self.cursor);
        self.select_move(shift, to);
    }
    pub fn select_all(&mut self) {
        self.anchor = Some(0);
        self.cursor = self.text.len();
    }
    pub fn set(&mut self, s: &str) {
        self.text = s.to_string();
        self.cursor = self.text.len();
        self.anchor = None;
    }
    /// Copy the selection to the clipboard (nothing selected: nothing happens).
    pub fn copy(&self) {
        let s = self.selected_text();
        if !s.is_empty() {
            rt::win::clip_set(&s);
        }
    }
    /// Copy the selection and delete it; returns whether the text changed.
    pub fn cut(&mut self) -> bool {
        if self.selection().is_none() {
            return false;
        }
        self.copy();
        self.delete_selection()
    }
    /// Insert the clipboard (line breaks become spaces unless `multiline`).
    pub fn paste(&mut self, multiline: bool) {
        let mut s = rt::win::clip_get();
        if !multiline {
            s = s.replace(['\r', '\n'], " ");
        }
        self.insert(&s.replace('\r', ""));
    }

    /// The right-click menu of a text field: Cut, Copy, Paste, Select all
    /// (only Copy and Select all when `read_only`; only Paste and Select all
    /// for a password). Returns whether the text changed.
    pub fn context_menu(&mut self, e: &Event, multiline: bool, read_only: bool, password: bool) -> bool {
        #[derive(Clone, Copy)]
        enum A {
            Cut,
            Copy,
            Paste,
            All,
        }
        let mut acts: Vec<Option<A>> = Vec::new();
        let mut labels: Vec<String> = Vec::new();
        let mut add = |a: Option<A>, s: String| {
            acts.push(a);
            labels.push(s);
        };
        if !read_only && !password {
            add(Some(A::Cut), alloc::format!("{}\tCtrl+X", crate::tr("Cut")));
        }
        if !password {
            add(Some(A::Copy), alloc::format!("{}\tCtrl+C", crate::tr("Copy")));
        }
        if !read_only {
            add(Some(A::Paste), alloc::format!("{}\tCtrl+V", crate::tr("Paste")));
        }
        add(None, String::from("-"));
        add(Some(A::All), alloc::format!("{}\tCtrl+A", crate::tr("Select all")));
        let refs: Vec<&str> = labels.iter().map(|s| s.as_str()).collect();
        match crate::popup_menu(e, &refs).and_then(|i| acts[i]) {
            Some(A::Cut) => self.cut(),
            Some(A::Copy) => {
                self.copy();
                false
            }
            Some(A::Paste) => {
                self.paste(multiline);
                true
            }
            Some(A::All) => {
                self.select_all();
                false
            }
            None => false,
        }
    }

    /// Clipboard + common editing keys. Returns Some(changed) if handled.
    pub fn common_key(&mut self, e: &Event, multiline: bool) -> Option<bool> {
        if e.kind != ev::KEY_DOWN {
            return None;
        }
        let shift = e.mods & mods::SHIFT != 0;
        let ctrl = e.mods & mods::CTRL != 0;
        if ctrl {
            match e.code {
                c if c == key::letter(b'a') => {
                    self.select_all();
                    return Some(false);
                }
                c if c == key::letter(b'c') => {
                    self.copy();
                    return Some(false);
                }
                c if c == key::letter(b'x') => return Some(self.cut()),
                c if c == key::letter(b'v') => {
                    self.paste(multiline);
                    return Some(true);
                }
                key::LEFT => {
                    self.word_left(shift);
                    return Some(false);
                }
                key::RIGHT => {
                    self.word_right(shift);
                    return Some(false);
                }
                key::HOME => {
                    self.select_move(shift, 0);
                    return Some(false);
                }
                key::END => {
                    let l = self.text.len();
                    self.select_move(shift, l);
                    return Some(false);
                }
                _ => return None,
            }
        }
        match e.code {
            key::LEFT => self.left(shift),
            key::RIGHT => self.right(shift),
            key::HOME => self.home(shift),
            key::END => self.end(shift),
            key::BACKSPACE => {
                self.backspace();
                return Some(true);
            }
            key::DELETE => {
                self.delete();
                return Some(true);
            }
            _ => {
                let ch = e.ch;
                if ch >= 0x20
                    && ch != 0x7f
                    && let Some(c) = char::from_u32(ch)
                {
                    let mut b = [0u8; 4];
                    self.insert(c.encode_utf8(&mut b));
                    return Some(true);
                }
                return None;
            }
        }
        Some(false)
    }
}

// ---- single-line text box --------------------------------------------------------------

pub struct TextBox {
    pub rect: Rect,
    pub buf: EditBuf,
    pub focused: bool,
    pub placeholder: String,
    pub scroll: i32,
    pub hover: bool,
    pub password: bool,
    /// Draw only the text (the caller draws the field, e.g. a search pill);
    /// the placeholder stays visible while the empty field is focused.
    pub flat: bool,
    dragging: bool,
}

impl TextBox {
    pub fn new(x: i32, y: i32, w: i32, h: i32) -> TextBox {
        TextBox {
            rect: Rect::new(x, y, w, h),
            buf: EditBuf::default(),
            focused: false,
            placeholder: String::new(),
            scroll: 0,
            hover: false,
            password: false,
            flat: false,
            dragging: false,
        }
    }
    pub fn with_placeholder(mut self, p: &str) -> TextBox {
        self.placeholder = p.to_string();
        self
    }
    pub fn text(&self) -> &str {
        &self.buf.text
    }
    pub fn set_text(&mut self, s: &str) {
        self.buf.set(s);
    }

    fn shown(&self) -> String {
        if self.password { "•".repeat(self.buf.text.chars().count()) } else { self.buf.text.clone() }
    }

    fn pos_at(&self, x: i32) -> usize {
        let s = self.shown();
        let b = fonts().hit_test(&s, crate::FONT_SIZE, Style::Regular, x - self.rect.x - 10 + self.scroll);
        if self.password { self.buf.text.char_indices().nth(s[..b].chars().count()).map(|p| p.0).unwrap_or(self.buf.text.len()) } else { b }
    }

    /// Returns true when the text changed. Enter is reported via `submitted`.
    pub fn event(&mut self, e: &Event) -> bool {
        self.hover = hovered(self.rect, e, self.hover);
        if e.kind == ev::MOUSE_MOVE && (self.hover || self.dragging) {
            crate::want_cursor(abi::cursor::TEXT);
        }
        match e.kind {
            ev::MOUSE_DOWN if e.code == abi::button::RIGHT && self.rect.contains(e.x, e.y) => {
                self.focused = true;
                let p = self.pos_at(e.x);
                if !self.buf.selection().is_some_and(|(a, b)| (a..b).contains(&p)) {
                    self.buf.cursor = p;
                    self.buf.anchor = None;
                }
                self.buf.context_menu(e, false, false, self.password)
            }
            ev::MOUSE_DOWN => {
                let inside = self.rect.contains(e.x, e.y);
                self.focused = inside;
                if inside {
                    let p = self.pos_at(e.x);
                    match crate::click_count(e) {
                        2 if !self.password => self.buf.select_word_at(p),
                        2 | 3 => self.buf.select_all(),
                        _ => {
                            self.buf.cursor = p;
                            self.buf.anchor = Some(p);
                            self.dragging = true;
                        }
                    }
                }
                false
            }
            ev::MOUSE_MOVE if self.dragging => {
                self.buf.cursor = self.pos_at(e.x);
                false
            }
            ev::MOUSE_UP => {
                self.dragging = false;
                false
            }
            ev::KEY_DOWN if self.focused => {
                if e.code == key::ENTER || e.code == key::KP_ENTER || e.code == key::TAB || e.code == key::ESCAPE {
                    return false;
                }
                self.buf.common_key(e, false).unwrap_or(false)
            }
            _ => false,
        }
    }

    pub fn submitted(&self, e: &Event) -> bool {
        self.focused && e.kind == ev::KEY_DOWN && (e.code == key::ENTER || e.code == key::KP_ENTER)
    }

    pub fn draw(&mut self, c: &mut Canvas, t: &Theme) {
        let r = self.rect;
        if !self.flat {
            c.round_rect(r, 6, if self.hover && !self.focused { t.surface_hover } else { t.surface });
            c.round_rect_outline(r, 6, t.border_strong);
        }
        if self.focused && !self.flat {
            let old = c.clip();
            c.set_clip(Rect::new(r.x, r.bottom() - 2, r.w, 2).intersect(&old));
            c.round_rect(r, 6, t.accent);
            c.set_clip(old);
        }
        let lh = line_height();
        let ty = r.y + (r.h - lh) / 2;
        let inner = Rect::new(r.x + 8, r.y + 2, r.w - 16, r.h - 4);
        let old = c.clip();
        c.set_clip(inner.intersect(&old));
        let s = self.shown();
        let cursor_disp = if self.password {
            s.char_indices().nth(self.buf.text[..self.buf.cursor].chars().count()).map(|p| p.0).unwrap_or(s.len())
        } else {
            self.buf.cursor
        };
        let cx = fonts().x_of(&s, crate::FONT_SIZE, Style::Regular, cursor_disp);
        if cx - self.scroll > inner.w - 4 {
            self.scroll = cx - inner.w + 4;
        }
        if cx - self.scroll < 0 {
            self.scroll = cx;
        }
        let x0 = r.x + 10 - self.scroll;
        if s.is_empty() && (!self.focused || self.flat) {
            text(c, r.x + 10, ty, &self.placeholder, t.text2);
        }
        if let Some((a, b)) = self.buf.selection()
            && !self.password
        {
            let xa = fonts().x_of(&s, crate::FONT_SIZE, Style::Regular, a);
            let xb = fonts().x_of(&s, crate::FONT_SIZE, Style::Regular, b);
            c.fill_rect(Rect::new(x0 + xa, ty, xb - xa, lh), t.selection);
        }
        text(c, x0, ty, &s, t.text);
        if self.focused {
            c.fill_rect(Rect::new(x0 + cx, ty + 1, 1, lh - 2), t.text);
        }
        c.set_clip(old);
    }
}

// ---- multi-line editor --------------------------------------------------------------------

/// Multi-line text editor with optional word wrap (Notepad).
pub struct TextArea {
    pub rect: Rect,
    pub buf: EditBuf,
    pub focused: bool,
    pub wrap: bool,
    pub mono: bool,
    pub read_only: bool,
    pub scroll: i32,
    pub size: f32,
    lines: Vec<(usize, usize)>,
    layout_w: i32,
    layout_len: usize,
    layout_hash: u64,
    dragging: bool,
    pub modified: bool,
    goal_x: Option<i32>,
}

impl TextArea {
    pub fn new(r: Rect) -> TextArea {
        TextArea {
            rect: r,
            buf: EditBuf::default(),
            focused: true,
            wrap: true,
            mono: false,
            read_only: false,
            scroll: 0,
            size: 14.0,
            lines: Vec::new(),
            layout_w: -1,
            layout_len: usize::MAX,
            layout_hash: 0,
            dragging: false,
            modified: false,
            goal_x: None,
        }
    }

    fn style(&self) -> Style {
        if self.mono { Style::Mono } else { Style::Regular }
    }

    fn text_rect(&self) -> Rect {
        Rect::new(self.rect.x + 12, self.rect.y + 8, self.rect.w - 24 - 8, self.rect.h - 16)
    }

    fn hash(s: &str) -> u64 {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for b in s.bytes() {
            h ^= b as u64;
            h = h.wrapping_mul(0x100_0000_01b3);
        }
        h
    }

    /// Force a new layout (after changing font size or wrap mode).
    pub fn relayout_force(&mut self) {
        self.layout_w = -1;
        self.relayout();
    }

    pub fn relayout(&mut self) {
        let w = self.text_rect().w;
        let hsh = Self::hash(&self.buf.text);
        if w == self.layout_w && self.layout_len == self.buf.text.len() && hsh == self.layout_hash {
            return;
        }
        self.layout_w = w;
        self.layout_len = self.buf.text.len();
        self.layout_hash = hsh;
        let style = self.style();
        if self.wrap {
            let dict = if self.buf.text.chars().any(text::thai::is_thai) { crate::dict() } else { None };
            self.lines = fonts().wrap(&self.buf.text, self.size, style, w, dict);
        } else {
            let mut v = Vec::new();
            let mut s = 0;
            for l in self.buf.text.split('\n') {
                v.push((s, s + l.len()));
                s += l.len() + 1;
            }
            self.lines = v;
        }
        if self.lines.is_empty() {
            self.lines.push((0, 0));
        }
    }

    fn line_of(&self, pos: usize) -> usize {
        for (i, &(s, e)) in self.lines.iter().enumerate() {
            let next_start = self.lines.get(i + 1).map(|l| l.0).unwrap_or(usize::MAX);
            if pos >= s && (pos <= e && pos < next_start || pos == e && next_start > e) {
                return i;
            }
        }
        self.lines.len() - 1
    }

    fn lh(&self) -> i32 {
        fonts().line_height(self.size)
    }

    fn pos_at(&mut self, x: i32, y: i32) -> usize {
        self.relayout();
        let tr = self.text_rect();
        let li = (((y - tr.y + self.scroll) / self.lh()).max(0) as usize).min(self.lines.len() - 1);
        let (s, e) = self.lines[li];
        s + fonts().hit_test(&self.buf.text[s..e], self.size, self.style(), x - tr.x)
    }

    fn ensure_visible(&mut self) {
        self.relayout();
        let li = self.line_of(self.buf.cursor) as i32;
        let lh = self.lh();
        let h = self.text_rect().h;
        if li * lh < self.scroll {
            self.scroll = li * lh;
        }
        if (li + 1) * lh > self.scroll + h {
            self.scroll = (li + 1) * lh - h;
        }
    }

    /// Before a right-click menu at (x, y): focus, and move the caret there
    /// unless the click is inside the selection (which the menu acts on).
    pub fn caret_for_menu(&mut self, x: i32, y: i32) {
        self.focused = true;
        let p = self.pos_at(x, y);
        if !self.buf.selection().is_some_and(|(a, b)| (a..b).contains(&p)) {
            self.buf.cursor = p;
            self.buf.anchor = None;
        }
        self.goal_x = None;
    }
    pub fn content_height(&mut self) -> i32 {
        self.relayout();
        self.lines.len() as i32 * self.lh()
    }

    fn move_vert(&mut self, d: i32, shift: bool) {
        self.relayout();
        let li = self.line_of(self.buf.cursor) as i32;
        let (s, _) = self.lines[li as usize];
        let x = self.goal_x.unwrap_or_else(|| fonts().x_of(&self.buf.text[s..], self.size, self.style(), self.buf.cursor - s));
        self.goal_x = Some(x);
        let nl = (li + d).clamp(0, self.lines.len() as i32 - 1) as usize;
        let (ns, ne) = self.lines[nl];
        let p = ns + fonts().hit_test(&self.buf.text[ns..ne], self.size, self.style(), x);
        if shift {
            if self.buf.anchor.is_none() {
                self.buf.anchor = Some(self.buf.cursor);
            }
        } else {
            self.buf.anchor = None;
        }
        self.buf.cursor = p;
    }

    /// Returns true when the text changed.
    pub fn event(&mut self, e: &Event) -> bool {
        if e.kind == ev::MOUSE_MOVE && (self.dragging || self.text_rect().contains(e.x, e.y)) {
            crate::want_cursor(abi::cursor::TEXT);
        }
        match e.kind {
            ev::MOUSE_DOWN if e.code == abi::button::RIGHT && self.rect.contains(e.x, e.y) => {
                self.caret_for_menu(e.x, e.y);
                let changed = self.buf.context_menu(e, true, self.read_only, false);
                if changed {
                    self.modified = true;
                    self.relayout();
                }
                self.ensure_visible();
                changed
            }
            ev::MOUSE_DOWN if self.rect.contains(e.x, e.y) => {
                self.focused = true;
                let p = self.pos_at(e.x, e.y);
                self.goal_x = None;
                match crate::click_count(e) {
                    2 => self.buf.select_word_at(p),
                    3 => self.buf.select_line_at(p),
                    _ => {
                        if e.mods & mods::SHIFT != 0 {
                            if self.buf.anchor.is_none() {
                                self.buf.anchor = Some(self.buf.cursor);
                            }
                        } else {
                            self.buf.anchor = Some(p);
                        }
                        self.buf.cursor = p;
                        self.dragging = true;
                    }
                }
                false
            }
            ev::MOUSE_MOVE if self.dragging => {
                self.buf.cursor = self.pos_at(e.x, e.y);
                self.ensure_visible();
                false
            }
            ev::MOUSE_UP => {
                self.dragging = false;
                false
            }
            ev::WHEEL if self.rect.contains(e.x, e.y) => {
                let d = e.code as i32;
                self.scroll = (self.scroll + d * self.lh() * 3).clamp(0, (self.content_height() - self.text_rect().h).max(0));
                false
            }
            ev::KEY_DOWN if self.focused => {
                let shift = e.mods & mods::SHIFT != 0;
                let mut changed = false;
                match e.code {
                    key::UP => self.move_vert(-1, shift),
                    key::DOWN => self.move_vert(1, shift),
                    key::PAGEUP => {
                        let n = self.text_rect().h / self.lh();
                        self.move_vert(-n, shift)
                    }
                    key::PAGEDOWN => {
                        let n = self.text_rect().h / self.lh();
                        self.move_vert(n, shift)
                    }
                    key::ENTER | key::KP_ENTER if !self.read_only => {
                        self.buf.insert("\n");
                        changed = true;
                    }
                    key::TAB if !self.read_only => {
                        self.buf.insert("    ");
                        changed = true;
                    }
                    _ => {
                        self.goal_x = None;
                        if self.read_only {
                            let ctrl = e.mods & mods::CTRL != 0;
                            let is_copy = ctrl && (e.code == key::letter(b'c') || e.code == key::letter(b'a'));
                            let is_nav = matches!(e.code, key::LEFT | key::RIGHT | key::HOME | key::END);
                            if is_copy || is_nav {
                                self.buf.common_key(e, true);
                            }
                        } else {
                            changed = self.buf.common_key(e, true).unwrap_or(false);
                        }
                    }
                }
                if !matches!(e.code, key::UP | key::DOWN | key::PAGEUP | key::PAGEDOWN) {
                    self.goal_x = None;
                }
                if changed {
                    self.modified = true;
                }
                self.ensure_visible();
                changed
            }
            _ => false,
        }
    }

    pub fn draw(&mut self, c: &mut Canvas, t: &Theme) {
        self.relayout();
        let r = self.rect;
        c.fill_rect(r, t.surface);
        let tr = self.text_rect();
        let lh = self.lh();
        let old = c.clip();
        c.set_clip(Rect::new(r.x, r.y + 2, r.w, r.h - 4).intersect(&old));
        let first = (self.scroll / lh).max(0) as usize;
        let last = ((self.scroll + tr.h) / lh + 1) as usize;
        let sel = self.buf.selection();
        let style = self.style();
        for li in first..last.min(self.lines.len()) {
            let (s, e) = self.lines[li];
            let y = tr.y + li as i32 * lh - self.scroll;
            let line = &self.buf.text[s..e];
            if let Some((a, b)) = sel {
                let la = a.clamp(s, e);
                let lb = b.clamp(s, e);
                if la < lb || (a <= s && b > e) {
                    let xa = fonts().x_of(line, self.size, style, la - s);
                    let xb = if b > e { fonts().measure(line, self.size, style) + 6 } else { fonts().x_of(line, self.size, style, lb - s) };
                    c.fill_rect(Rect::new(tr.x + xa, y, xb - xa, lh), t.selection);
                }
            }
            fonts().draw(c, tr.x, y, line, self.size, style, t.text);
            if self.focused && !self.read_only && self.line_of(self.buf.cursor) == li {
                let cx = fonts().x_of(line, self.size, style, self.buf.cursor.clamp(s, e) - s);
                c.fill_rect(Rect::new(tr.x + cx, y + 1, 2, lh - 2), t.accent);
            }
        }
        c.set_clip(old);
        // scrollbar
        let total = self.lines.len() as i32 * lh;
        if total > tr.h {
            let track = Rect::new(r.right() - 10, r.y + 4, 6, r.h - 8);
            let th = (track.h * tr.h / total).max(24);
            let ty = track.y + (track.h - th) * self.scroll / (total - tr.h).max(1);
            c.round_rect(Rect::new(track.x, ty, track.w, th), 3, color::alpha(t.text, 90));
        }
    }
}

// ---- scrollbar ---------------------------------------------------------------------------

pub struct ScrollBar {
    pub rect: Rect,
    pub pos: i32,
    pub total: i32,
    pub page: i32,
    drag: Option<(i32, i32)>,
    pub hover: bool,
}

impl ScrollBar {
    pub fn new(r: Rect) -> ScrollBar {
        ScrollBar { rect: r, pos: 0, total: 0, page: 0, drag: None, hover: false }
    }
    fn thumb(&self) -> Rect {
        let r = self.rect;
        if self.total <= self.page || self.total == 0 {
            return Rect::new(r.x, r.y, r.w, r.h);
        }
        let th = (r.h * self.page / self.total).max(28);
        let ty = r.y + (r.h - th) * self.pos / (self.total - self.page).max(1);
        Rect::new(r.x, ty, r.w, th)
    }
    pub fn max(&self) -> i32 {
        (self.total - self.page).max(0)
    }
    /// Returns true when the position changed.
    pub fn event(&mut self, e: &Event) -> bool {
        self.hover = hovered(self.rect, e, self.hover) || self.drag.is_some();
        let old = self.pos;
        match e.kind {
            ev::MOUSE_DOWN if self.rect.contains(e.x, e.y) => {
                let t = self.thumb();
                if t.contains(e.x, e.y) {
                    self.drag = Some((e.y, self.pos));
                } else if e.y < t.y {
                    self.pos -= self.page;
                } else {
                    self.pos += self.page;
                }
            }
            ev::MOUSE_MOVE => {
                if let Some((y0, p0)) = self.drag {
                    let r = self.rect;
                    let th = self.thumb().h;
                    let range = (r.h - th).max(1);
                    self.pos = p0 + (e.y - y0) * self.max() / range;
                }
            }
            ev::MOUSE_UP => self.drag = None,
            _ => {}
        }
        self.pos = self.pos.clamp(0, self.max());
        self.pos != old
    }
    pub fn draw(&self, c: &mut Canvas, t: &Theme) {
        if self.total <= self.page {
            return;
        }
        let th = self.thumb();
        let w = if self.hover { self.rect.w } else { self.rect.w / 2 };
        let x = self.rect.right() - w - 1;
        c.round_rect(Rect::new(x, th.y, w, th.h), w / 2, color::alpha(t.text, if self.hover { 140 } else { 90 }));
    }
}

// ---- list view -------------------------------------------------------------------------

#[derive(Clone)]
pub struct ListItem {
    pub icon: Option<Icon>,
    pub text: String,
    pub detail: String,
    pub extra: String,
}

impl ListItem {
    pub fn new(text: &str) -> ListItem {
        ListItem { icon: None, text: text.to_string(), detail: String::new(), extra: String::new() }
    }
}

pub struct ListView {
    pub rect: Rect,
    pub items: Vec<ListItem>,
    pub selected: Option<usize>,
    pub hover: Option<usize>,
    pub scroll: i32,
    pub row_h: i32,
    /// Column x offsets for detail / extra text (0 = hidden).
    pub cols: (i32, i32),
}

pub enum ListEvent {
    None,
    Selected(usize),
    Activated(usize),
    Context(usize, i32, i32),
}

impl ListView {
    pub fn new(r: Rect) -> ListView {
        ListView { rect: r, items: Vec::new(), selected: None, hover: None, scroll: 0, row_h: 34, cols: (0, 0) }
    }
    fn index_at(&self, y: i32) -> Option<usize> {
        let i = ((y - self.rect.y + self.scroll) / self.row_h) as usize;
        if y >= self.rect.y && i < self.items.len() { Some(i) } else { None }
    }
    fn max_scroll(&self) -> i32 {
        (self.items.len() as i32 * self.row_h - self.rect.h + 4).max(0)
    }
    pub fn ensure_visible(&mut self, i: usize) {
        let y = i as i32 * self.row_h;
        if y < self.scroll {
            self.scroll = y;
        }
        if y + self.row_h > self.scroll + self.rect.h {
            self.scroll = y + self.row_h - self.rect.h;
        }
    }
    pub fn event(&mut self, e: &Event, double: bool) -> ListEvent {
        match e.kind {
            ev::MOUSE_MOVE => {
                self.hover = if self.rect.contains(e.x, e.y) { self.index_at(e.y) } else { None };
                ListEvent::None
            }
            ev::MOUSE_LEAVE => {
                self.hover = None;
                ListEvent::None
            }
            ev::MOUSE_DOWN if self.rect.contains(e.x, e.y) => {
                let i = self.index_at(e.y);
                self.selected = i;
                match (i, e.code) {
                    (Some(i), abi::button::RIGHT) => ListEvent::Context(i, e.x, e.y),
                    (Some(i), _) if double => ListEvent::Activated(i),
                    (Some(i), _) => ListEvent::Selected(i),
                    _ => ListEvent::None,
                }
            }
            ev::WHEEL if self.rect.contains(e.x, e.y) => {
                self.scroll = (self.scroll + e.code as i32 * self.row_h * 2).clamp(0, self.max_scroll());
                ListEvent::None
            }
            ev::KEY_DOWN => {
                let n = self.items.len();
                if n == 0 {
                    return ListEvent::None;
                }
                let cur = self.selected.unwrap_or(0);
                let new = match e.code {
                    key::UP => cur.saturating_sub(1),
                    key::DOWN => (cur + 1).min(n - 1),
                    key::HOME => 0,
                    key::END => n - 1,
                    key::PAGEUP => cur.saturating_sub((self.rect.h / self.row_h) as usize),
                    key::PAGEDOWN => (cur + (self.rect.h / self.row_h) as usize).min(n - 1),
                    key::ENTER | key::KP_ENTER => return ListEvent::Activated(cur),
                    _ => return ListEvent::None,
                };
                self.selected = Some(new);
                self.ensure_visible(new);
                ListEvent::Selected(new)
            }
            _ => ListEvent::None,
        }
    }
    pub fn draw(&self, c: &mut Canvas, t: &Theme) {
        let r = self.rect;
        let old = c.clip();
        c.set_clip(r.intersect(&old));
        let lh = line_height();
        let first = (self.scroll / self.row_h) as usize;
        for i in first..self.items.len() {
            let y = r.y + i as i32 * self.row_h - self.scroll;
            if y > r.bottom() {
                break;
            }
            let row = Rect::new(r.x + 4, y + 1, r.w - 8, self.row_h - 2);
            let it = &self.items[i];
            if self.selected == Some(i) {
                c.round_rect(row, 6, color::alpha(t.accent, if t.dark { 70 } else { 45 }));
                c.round_rect(Rect::new(row.x, row.y + row.h / 4, 3, row.h / 2), 1, t.accent);
            } else if self.hover == Some(i) {
                c.round_rect(row, 6, t.surface_hover);
            }
            let mut x = row.x + 12;
            if let Some(icon) = it.icon {
                let s = (self.row_h - 12).min(24);
                crate::icons::draw(c, icon, x, y + (self.row_h - s) / 2, s);
                x += s + 10;
            }
            let ty = y + (self.row_h - lh) / 2;
            let tclip = Rect::new(x, row.y, if self.cols.0 > 0 { r.x + self.cols.0 - x - 8 } else { row.right() - x }, row.h).intersect(&old).intersect(&r);
            c.set_clip(tclip);
            text(c, x, ty, &it.text, t.text);
            c.set_clip(r.intersect(&old));
            if self.cols.0 > 0 {
                text(c, r.x + self.cols.0, ty, &it.detail, t.text2);
            }
            if self.cols.1 > 0 {
                text(c, r.x + self.cols.1, ty, &it.extra, t.text2);
            }
        }
        c.set_clip(old);
        let total = self.items.len() as i32 * self.row_h;
        if total > r.h {
            let th = (r.h * r.h / total).max(24);
            let ty = r.y + (r.h - th) * self.scroll / self.max_scroll().max(1);
            c.round_rect(Rect::new(r.right() - 6, ty, 4, th), 2, color::alpha(t.text, 80));
        }
    }
}

// ---- toggle, checkbox, slider ---------------------------------------------------------

pub struct Toggle {
    pub rect: Rect,
    pub on: bool,
    pub label: String,
    pub hover: bool,
}

impl Toggle {
    pub fn new(x: i32, y: i32, label: &str, on: bool) -> Toggle {
        Toggle { rect: Rect::new(x, y, 44 + 12 + measure(label), 24), on, label: label.to_string(), hover: false }
    }
    pub fn event(&mut self, e: &Event) -> bool {
        self.hover = hovered(self.rect, e, self.hover);
        if e.kind == ev::MOUSE_DOWN && self.rect.contains(e.x, e.y) {
            self.on = !self.on;
            return true;
        }
        false
    }
    pub fn draw(&self, c: &mut Canvas, t: &Theme) {
        let tr = Rect::new(self.rect.x, self.rect.y + 2, 40, 20);
        if self.on {
            c.round_rect(tr, 10, if self.hover { t.accent_hover } else { t.accent });
            c.circle(tr.right() - 10, tr.y + 10, 6, t.on_accent);
        } else {
            c.round_rect(tr, 10, t.surface);
            c.round_rect_outline(tr, 10, t.text2);
            c.circle(tr.x + 10, tr.y + 10, 5, t.text2);
        }
        text(c, tr.right() + 12, self.rect.y + (self.rect.h - line_height()) / 2, &self.label, t.text);
    }
}

pub struct Slider {
    pub rect: Rect,
    pub value: i32,
    pub min: i32,
    pub max: i32,
    drag: bool,
    pub hover: bool,
}

impl Slider {
    pub fn new(r: Rect, min: i32, max: i32, value: i32) -> Slider {
        Slider { rect: r, value, min, max, drag: false, hover: false }
    }
    fn set_from(&mut self, x: i32) {
        let r = self.rect;
        let t = (x - r.x - 8).clamp(0, r.w - 16);
        self.value = self.min + t * (self.max - self.min) / (r.w - 16).max(1);
    }
    pub fn event(&mut self, e: &Event) -> bool {
        self.hover = hovered(self.rect, e, self.hover);
        let old = self.value;
        match e.kind {
            ev::MOUSE_DOWN if self.rect.contains(e.x, e.y) => {
                self.drag = true;
                self.set_from(e.x);
            }
            ev::MOUSE_MOVE if self.drag => self.set_from(e.x),
            ev::MOUSE_UP => self.drag = false,
            _ => {}
        }
        self.value != old
    }
    pub fn draw(&self, c: &mut Canvas, t: &Theme) {
        let r = self.rect;
        let cy = r.y + r.h / 2;
        let span = (r.w - 16).max(1);
        let px = r.x + 8 + (self.value - self.min) * span / (self.max - self.min).max(1);
        c.round_rect(Rect::new(r.x + 8, cy - 2, span, 4), 2, t.border_strong);
        c.round_rect(Rect::new(r.x + 8, cy - 2, px - r.x - 8, 4), 2, t.accent);
        c.circle(px, cy, 9, t.surface);
        c.ring(px, cy, 9, 1, t.border_strong);
        c.circle(px, cy, if self.hover || self.drag { 6 } else { 5 }, t.accent);
    }
}

pub struct Checkbox {
    pub rect: Rect,
    pub checked: bool,
    pub label: String,
}

impl Checkbox {
    pub fn new(x: i32, y: i32, label: &str, checked: bool) -> Checkbox {
        Checkbox { rect: Rect::new(x, y, 28 + measure(label), 22), checked, label: label.to_string() }
    }
    pub fn event(&mut self, e: &Event) -> bool {
        if e.kind == ev::MOUSE_DOWN && self.rect.contains(e.x, e.y) {
            self.checked = !self.checked;
            return true;
        }
        false
    }
    pub fn draw(&self, c: &mut Canvas, t: &Theme) {
        let b = Rect::new(self.rect.x, self.rect.y + 2, 18, 18);
        if self.checked {
            c.round_rect(b, 4, t.accent);
            c.line(b.x + 4, b.y + 9, b.x + 8, b.y + 13, t.on_accent, 2);
            c.line(b.x + 8, b.y + 13, b.x + 14, b.y + 5, t.on_accent, 2);
        } else {
            c.round_rect(b, 4, t.surface);
            c.round_rect_outline(b, 4, t.text2);
        }
        text(c, b.right() + 10, self.rect.y + (self.rect.h - line_height()) / 2, &self.label, t.text);
    }
}

// ---- segmented control / tabs -------------------------------------------------------------

pub struct Segmented {
    pub rect: Rect,
    pub items: Vec<String>,
    pub selected: usize,
    pub hover: Option<usize>,
}

impl Segmented {
    pub fn new(r: Rect, items: &[&str], selected: usize) -> Segmented {
        Segmented { rect: r, items: items.iter().map(|s| s.to_string()).collect(), selected, hover: None }
    }
    fn seg(&self, i: usize) -> Rect {
        let n = self.items.len().max(1) as i32;
        let w = (self.rect.w - 4) / n;
        Rect::new(self.rect.x + 2 + i as i32 * w, self.rect.y + 2, w, self.rect.h - 4)
    }
    pub fn event(&mut self, e: &Event) -> bool {
        match e.kind {
            ev::MOUSE_MOVE => self.hover = (0..self.items.len()).find(|&i| self.seg(i).contains(e.x, e.y)),
            ev::MOUSE_DOWN => {
                if let Some(i) = (0..self.items.len()).find(|&i| self.seg(i).contains(e.x, e.y)) {
                    let changed = i != self.selected;
                    self.selected = i;
                    return changed;
                }
            }
            _ => {}
        }
        false
    }
    pub fn draw(&self, c: &mut Canvas, t: &Theme) {
        c.round_rect(self.rect, 8, t.surface_hover);
        for (i, s) in self.items.iter().enumerate() {
            let r = self.seg(i);
            if i == self.selected {
                c.round_rect(r, 6, t.surface);
                c.round_rect_outline(r, 6, t.border);
            } else if self.hover == Some(i) {
                c.round_rect(r, 6, color::alpha(t.surface, 120));
            }
            crate::text_center(c, r, s, if i == self.selected { t.text } else { t.text2 });
        }
    }
}

// ---- navigation sidebar -------------------------------------------------------------------

pub struct NavList {
    pub rect: Rect,
    pub items: Vec<(Icon, String)>,
    pub selected: usize,
    pub hover: Option<usize>,
}

impl NavList {
    pub fn new(r: Rect, items: Vec<(Icon, String)>) -> NavList {
        NavList { rect: r, items, selected: 0, hover: None }
    }
    fn row(&self, i: usize) -> Rect {
        Rect::new(self.rect.x + 6, self.rect.y + 4 + i as i32 * 38, self.rect.w - 12, 34)
    }
    pub fn event(&mut self, e: &Event) -> bool {
        match e.kind {
            ev::MOUSE_MOVE => self.hover = (0..self.items.len()).find(|&i| self.row(i).contains(e.x, e.y)),
            ev::MOUSE_LEAVE => self.hover = None,
            ev::MOUSE_DOWN => {
                if let Some(i) = (0..self.items.len()).find(|&i| self.row(i).contains(e.x, e.y)) {
                    let ch = i != self.selected;
                    self.selected = i;
                    return ch;
                }
            }
            _ => {}
        }
        false
    }
    pub fn draw(&self, c: &mut Canvas, t: &Theme) {
        for (i, (icon, label)) in self.items.iter().enumerate() {
            let r = self.row(i);
            if i == self.selected {
                c.round_rect(r, 6, color::alpha(t.surface, if t.dark { 60 } else { 200 }));
                c.round_rect(Rect::new(r.x, r.y + 9, 3, r.h - 18), 1, t.accent);
            } else if self.hover == Some(i) {
                c.round_rect(r, 6, color::alpha(t.surface, if t.dark { 30 } else { 110 }));
            }
            crate::icons::draw(c, *icon, r.x + 12, r.y + 7, 20);
            text(c, r.x + 42, r.y + (r.h - line_height()) / 2, label, t.text);
        }
    }
}

// ---- context menu (drawn inside the window) -----------------------------------------------

pub struct Menu {
    pub items: Vec<String>,
    pub pos: (i32, i32),
    pub open: bool,
    pub hover: Option<usize>,
    pub width: i32,
}

pub const MENU_ROW: i32 = 32;

impl Menu {
    pub fn new(items: &[&str]) -> Menu {
        Menu { items: items.iter().map(|s| s.to_string()).collect(), pos: (0, 0), open: false, hover: None, width: 180 }
    }
    pub fn open_at(&mut self, x: i32, y: i32, win_w: i32, win_h: i32) {
        self.width = self.content_width();
        let h = self.height();
        self.pos = ((x).min(win_w - self.width - 4).max(2), (y).min(win_h - h - 4).max(2));
        self.open = true;
        self.hover = None;
    }
    /// Width that fits every item; an item "Label\tHint" shows the hint
    /// (a keyboard shortcut) right-aligned.
    fn content_width(&self) -> i32 {
        let w = |s: &str| match s.split_once('\t') {
            Some((l, h)) => measure(l) + 40 + measure(h),
            None => measure(s),
        };
        self.items.iter().map(|s| w(s)).max().unwrap_or(100) + 48
    }
    /// Open at (0, 0) of its own window (a popup) and return its size.
    pub fn open_alone(&mut self) -> (i32, i32) {
        self.width = self.content_width();
        self.pos = (0, 0);
        self.open = true;
        self.hover = None;
        (self.width, self.height())
    }
    fn height(&self) -> i32 {
        self.items.iter().map(|s| if s == "-" { 9 } else { MENU_ROW }).sum::<i32>() + 8
    }
    pub fn rect(&self) -> Rect {
        Rect::new(self.pos.0, self.pos.1, self.width, self.height())
    }
    fn item_at(&self, x: i32, y: i32) -> Option<usize> {
        if !self.rect().contains(x, y) {
            return None;
        }
        let mut yy = self.pos.1 + 4;
        for (i, s) in self.items.iter().enumerate() {
            let h = if s == "-" { 9 } else { MENU_ROW };
            if y >= yy && y < yy + h {
                return if s == "-" { None } else { Some(i) };
            }
            yy += h;
        }
        None
    }
    /// Returns Some(index) when an item is chosen. Consumes mouse/key events while open.
    pub fn event(&mut self, e: &Event) -> (bool, Option<usize>) {
        if !self.open {
            return (false, None);
        }
        match e.kind {
            ev::MOUSE_MOVE => {
                self.hover = self.item_at(e.x, e.y);
                (true, None)
            }
            ev::MOUSE_DOWN => {
                let r = self.item_at(e.x, e.y);
                self.open = false;
                (true, r)
            }
            ev::KEY_DOWN => {
                match e.code {
                    key::ESCAPE => self.open = false,
                    key::DOWN => {
                        let n = self.items.len();
                        let mut i = self.hover.map(|h| (h + 1) % n).unwrap_or(0);
                        if self.items[i] == "-" {
                            i = (i + 1) % n;
                        }
                        self.hover = Some(i);
                    }
                    key::UP => {
                        let n = self.items.len();
                        let mut i = self.hover.map(|h| (h + n - 1) % n).unwrap_or(n - 1);
                        if self.items[i] == "-" {
                            i = (i + n - 1) % n;
                        }
                        self.hover = Some(i);
                    }
                    key::ENTER => {
                        self.open = false;
                        return (true, self.hover);
                    }
                    _ => {}
                }
                (true, None)
            }
            ev::BLUR => {
                self.open = false;
                (true, None)
            }
            _ => (false, None),
        }
    }
    pub fn draw(&self, c: &mut Canvas, t: &Theme) {
        if !self.open {
            return;
        }
        let r = self.rect();
        c.shadow(r, 8, 12, 4, color::alpha(color::BLACK, if t.dark { 140 } else { 60 }));
        c.round_rect(r, 8, t.surface);
        c.round_rect_outline(r, 8, t.border);
        let mut y = r.y + 4;
        for (i, s) in self.items.iter().enumerate() {
            if s == "-" {
                c.hline(r.x + 8, y + 4, r.w - 16, t.border);
                y += 9;
                continue;
            }
            let row = Rect::new(r.x + 4, y, r.w - 8, MENU_ROW);
            if self.hover == Some(i) {
                c.round_rect(row, 5, t.surface_hover);
            }
            let ty = row.y + (MENU_ROW - line_height()) / 2;
            match s.split_once('\t') {
                Some((label, hint)) => {
                    text(c, row.x + 14, ty, label, t.text);
                    text(c, row.right() - 14 - measure(hint), ty, hint, t.text_disabled);
                }
                None => {
                    text(c, row.x + 14, ty, s, t.text);
                }
            }
            y += MENU_ROW;
        }
    }
}

/// A row of top-level menus ("File", "Edit", ...) with drop-downs.
pub struct MenuBar {
    pub titles: Vec<String>,
    pub menus: Vec<Menu>,
    pub active: Option<usize>,
    pub y: i32,
    pub hover: Option<usize>,
}

pub const MENUBAR_H: i32 = 32;

impl MenuBar {
    pub fn new(spec: &[(&str, &[&str])]) -> MenuBar {
        MenuBar {
            titles: spec.iter().map(|s| s.0.to_string()).collect(),
            menus: spec.iter().map(|s| Menu::new(s.1)).collect(),
            active: None,
            y: 0,
            hover: None,
        }
    }
    fn title_rect(&self, i: usize) -> Rect {
        let x = 6 + self.titles[..i].iter().map(|t| measure(t) + 24).sum::<i32>();
        Rect::new(x, self.y + 3, measure(&self.titles[i]) + 20, MENUBAR_H - 6)
    }
    /// Returns (consumed, Some((menu, item))) when an item was chosen.
    pub fn event(&mut self, e: &Event, win_w: i32, win_h: i32) -> (bool, Option<(usize, usize)>) {
        if let Some(a) = self.active {
            if (e.kind == ev::MOUSE_MOVE || e.kind == ev::MOUSE_DOWN)
                && let Some(i) = (0..self.titles.len()).find(|&i| self.title_rect(i).contains(e.x, e.y))
            {
                if e.kind == ev::MOUSE_DOWN && i == a {
                    self.menus[a].open = false;
                    self.active = None;
                    return (true, None);
                }
                if i != a {
                    self.menus[a].open = false;
                    self.open(i, win_w, win_h);
                    return (true, None);
                }
            }
            let (consumed, chosen) = self.menus[a].event(e);
            if !self.menus[a].open {
                self.active = None;
            }
            if let Some(item) = chosen {
                return (true, Some((a, item)));
            }
            return (consumed, None);
        }
        match e.kind {
            ev::MOUSE_MOVE => {
                self.hover = (0..self.titles.len()).find(|&i| self.title_rect(i).contains(e.x, e.y));
                (false, None)
            }
            ev::MOUSE_DOWN => {
                if let Some(i) = (0..self.titles.len()).find(|&i| self.title_rect(i).contains(e.x, e.y)) {
                    self.open(i, win_w, win_h);
                    return (true, None);
                }
                (false, None)
            }
            _ => (false, None),
        }
    }
    fn open(&mut self, i: usize, w: i32, h: i32) {
        let r = self.title_rect(i);
        self.menus[i].open_at(r.x, r.bottom() + 2, w, h);
        self.active = Some(i);
    }
    pub fn draw(&self, c: &mut Canvas, t: &Theme, w: i32) {
        c.fill_rect(Rect::new(0, self.y, w, MENUBAR_H), t.bg);
        for i in 0..self.titles.len() {
            let r = self.title_rect(i);
            if self.active == Some(i) || self.hover == Some(i) {
                c.round_rect(r, 5, t.surface_hover);
            }
            crate::text_center(c, r, &self.titles[i], t.text);
        }
        c.hline(0, self.y + MENUBAR_H - 1, w, t.border);
    }
    pub fn draw_popups(&self, c: &mut Canvas, t: &Theme) {
        if let Some(a) = self.active {
            self.menus[a].draw(c, t);
        }
    }
    pub fn is_open(&self) -> bool {
        self.active.is_some()
    }
}

/// Card: a rounded surface with an optional title.
pub fn card(c: &mut Canvas, t: &Theme, r: Rect, title: Option<&str>) {
    c.round_rect(r, 8, t.surface);
    c.round_rect_outline(r, 8, t.border);
    if let Some(s) = title {
        crate::text_styled(c, r.x + 16, r.y + 12, s, 13.0, Style::Bold, t.text);
    }
}
