//! Notepad: a plain-text editor with word wrap, undo/redo, find, zoom and a
//! status bar. Thai text is wrapped at word boundaries using the dictionary.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use abi::{Rect, ev, key, mods};
use ui::{Icon, MENUBAR_H, MenuBar, TextArea, Window, color, dialog, tr};

rt::entry!(main);

const STATUS_H: i32 = 28;

#[derive(Clone)]
struct Snapshot {
    text: String,
    cursor: usize,
}

struct Editor {
    area: TextArea,
    path: Option<String>,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    last_edit: u64,
    status: bool,
    find: String,
}

impl Editor {
    fn snapshot(&self) -> Snapshot {
        Snapshot { text: self.area.buf.text.clone(), cursor: self.area.buf.cursor }
    }

    /// Record the state before an edit. Consecutive typing within a second
    /// is grouped into one undo step.
    fn before_edit(&mut self, group: bool) {
        let now = rt::time::uptime_ms();
        if !group || now - self.last_edit > 1000 || self.undo.is_empty() {
            let s = self.snapshot();
            self.undo.push(s);
            if self.undo.len() > 200 {
                self.undo.remove(0);
            }
        }
        self.last_edit = now;
        self.redo.clear();
    }

    fn restore(&mut self, s: Snapshot) {
        self.area.buf.text = s.text;
        self.area.buf.cursor = s.cursor.min(self.area.buf.text.len());
        self.area.buf.anchor = None;
        self.area.modified = true;
        self.last_edit = 0;
    }

    fn undo(&mut self) {
        if let Some(s) = self.undo.pop() {
            let cur = self.snapshot();
            self.redo.push(cur);
            self.restore(s);
        }
    }

    fn redo(&mut self) {
        if let Some(s) = self.redo.pop() {
            let cur = self.snapshot();
            self.undo.push(cur);
            self.restore(s);
        }
    }

    fn name(&self) -> String {
        match &self.path {
            Some(p) => p.rsplit('/').next().unwrap_or(p).to_string(),
            None => tr("Untitled"),
        }
    }

    fn title(&self) -> String {
        let dot = if self.area.modified { "• " } else { "" };
        format!("{}{} — {}", dot, self.name(), tr("Notepad"))
    }

    fn load(&mut self, path: &str) -> bool {
        match rt::fs::read(path) {
            Ok(bytes) => {
                let s = String::from_utf8_lossy(&bytes).replace("\r\n", "\n");
                self.area.buf.set(&s);
                self.area.buf.cursor = 0;
                self.area.buf.anchor = None;
                self.area.scroll = 0;
                self.area.modified = false;
                self.path = Some(path.to_string());
                self.undo.clear();
                self.redo.clear();
                true
            }
            Err(e) => {
                dialog::error(&tr("Notepad"), &format!("{}\n{}", path, abi::err::name(e)));
                false
            }
        }
    }

    fn save_to(&mut self, path: &str) -> bool {
        match rt::fs::write(path, self.area.buf.text.as_bytes()) {
            Ok(()) => {
                self.path = Some(path.to_string());
                self.area.modified = false;
                true
            }
            Err(e) => {
                dialog::error(&tr("Notepad"), &format!("{}\n{}", tr("Cannot save file"), abi::err::name(e)));
                false
            }
        }
    }

    fn save(&mut self, force_dialog: bool) -> bool {
        match self.path.clone() {
            Some(p) if !force_dialog => self.save_to(&p),
            _ => {
                let name = if self.path.is_some() { self.name() } else { "Untitled.txt".to_string() };
                match dialog::save_file(&tr("Save as…"), "/home/Documents", &name) {
                    Some(p) => self.save_to(&p),
                    None => false,
                }
            }
        }
    }

    /// Ask to save unsaved changes. Returns false if the user cancelled.
    fn confirm_discard(&mut self) -> bool {
        if !self.area.modified {
            return true;
        }
        let msg = format!("{} {}?", tr("Do you want to save changes to"), self.name());
        match dialog::message(&tr("Notepad"), &msg, Icon::Warning, &[&tr("Save"), &tr("Don't save"), &tr("Cancel")]) {
            0 => self.save(false),
            1 => true,
            _ => false,
        }
    }

    fn find_next(&mut self) {
        if self.find.is_empty() {
            return;
        }
        let text = &self.area.buf.text;
        let start = self.area.buf.cursor.min(text.len());
        let hay = text.to_lowercase();
        let needle = self.find.to_lowercase();
        // `to_lowercase` keeps byte offsets for ASCII and Thai (no case), which is all we need.
        let found = if hay.len() == text.len() {
            hay[start..].find(&needle).map(|i| i + start).or_else(|| hay.find(&needle))
        } else {
            text[start..].find(&self.find).map(|i| i + start).or_else(|| text.find(&self.find))
        };
        match found {
            Some(i) => {
                self.area.buf.anchor = Some(i);
                self.area.buf.cursor = i + self.find.len();
            }
            None => dialog::info(&tr("Notepad"), &format!("{} \"{}\"", tr("Cannot find"), self.find)),
        }
    }

    fn line_col(&self) -> (usize, usize) {
        let t = &self.area.buf.text[..self.area.buf.cursor.min(self.area.buf.text.len())];
        let line = t.matches('\n').count() + 1;
        let col = t.rsplit('\n').next().map(|l| l.chars().count()).unwrap_or(0) + 1;
        (line, col)
    }
}

fn layout(win: &Window, ed: &mut Editor) {
    let sh = if ed.status { STATUS_H } else { 0 };
    ed.area.rect = Rect::new(0, MENUBAR_H, win.width, win.height - MENUBAR_H - sh);
}

fn build_menu(wrap: bool, status: bool) -> MenuBar {
    let check = |on: bool, s: &str| if on { format!("✓  {}", tr(s)) } else { format!("    {}", tr(s)) };
    let file = [tr("New"), tr("Open…"), tr("Save"), tr("Save as…"), "-".to_string(), tr("Exit")];
    let edit = [
        tr("Undo"),
        tr("Redo"),
        "-".to_string(),
        tr("Cut"),
        tr("Copy"),
        tr("Paste"),
        tr("Delete"),
        "-".to_string(),
        tr("Find…"),
        tr("Find next"),
        "-".to_string(),
        tr("Select all"),
        tr("Time/Date"),
    ];
    let view = [check(wrap, "Word wrap"), check(status, "Status bar"), "-".to_string(), tr("Zoom in"), tr("Zoom out"), tr("Reset zoom")];
    let f: Vec<&str> = file.iter().map(|s| s.as_str()).collect();
    let e: Vec<&str> = edit.iter().map(|s| s.as_str()).collect();
    let v: Vec<&str> = view.iter().map(|s| s.as_str()).collect();
    let (tf, te, tv) = (tr("File"), tr("Edit"), tr("View"));
    MenuBar::new(&[(tf.as_str(), &f), (te.as_str(), &e), (tv.as_str(), &v)])
}

/// Right click on the text: Undo, Redo, Cut, Copy, Paste, Delete, Select
/// all, as (menu, item) of the Edit menu.
fn text_menu(e: &abi::Event) -> Option<(usize, usize)> {
    let items = [
        format!("{}\tCtrl+Z", tr("Undo")),
        format!("{}\tCtrl+Y", tr("Redo")),
        "-".to_string(),
        format!("{}\tCtrl+X", tr("Cut")),
        format!("{}\tCtrl+C", tr("Copy")),
        format!("{}\tCtrl+V", tr("Paste")),
        format!("{}\tDel", tr("Delete")),
        "-".to_string(),
        format!("{}\tCtrl+A", tr("Select all")),
    ];
    let refs: Vec<&str> = items.iter().map(|s| s.as_str()).collect();
    // Edit menu indices: Undo 0, Redo 1, Cut 3, Copy 4, Paste 5, Delete 6, Select all 11.
    const EDIT: [usize; 9] = [0, 1, 2, 3, 4, 5, 6, 7, 11];
    ui::popup_menu(e, &refs).map(|i| (1, EDIT[i]))
}

fn time_date() -> String {
    let (y, mo, d, h, mi, _) = rt::time::civil(rt::time::local_secs());
    if ui::lang() == 1 { format!("{:02}:{:02} {}/{}/{}", h, mi, d, mo, ui::year(y)) } else { format!("{:02}:{:02} {}/{}/{}", h, mi, d, mo, y) }
}

fn main() -> i32 {
    let mut win = Window::resizable(&tr("Notepad"), 760, 540);
    let mut ed = Editor {
        area: TextArea::new(Rect::new(0, 0, 10, 10)),
        path: None,
        undo: Vec::new(),
        redo: Vec::new(),
        last_edit: 0,
        status: true,
        find: String::new(),
    };
    ed.area.size = 15.0;
    let args = rt::args();
    if let Some(p) = args.first() {
        ed.load(p);
    }
    let mut menu = build_menu(ed.area.wrap, ed.status);
    let mut last_title = String::new();

    ui::App::run(&mut win, |win, e| {
        layout(win, &mut ed);
        if e.kind == ev::CLOSE {
            if !ed.confirm_discard() {
                win.cancel_close = true;
            }
            return true;
        }
        if e.kind == ev::SETTINGS_CHANGED {
            menu = build_menu(ed.area.wrap, ed.status);
        }
        let (consumed, chosen) = menu.event(e, win.width, win.height);
        let mut action: Option<(usize, usize)> = chosen;
        if !consumed && e.kind == ev::MOUSE_DOWN && e.code == abi::button::RIGHT && ed.area.rect.contains(e.x, e.y) {
            // The text's own menu, through the Edit actions so undo keeps track.
            ed.area.caret_for_menu(e.x, e.y);
            action = text_menu(e);
            if action.is_none() {
                return true;
            }
        }
        if !consumed && action.is_none() {
            let ctrl = e.kind == ev::KEY_DOWN && e.mods & mods::CTRL != 0;
            let shift = e.mods & mods::SHIFT != 0;
            if ctrl {
                action = match e.code {
                    c if c == key::letter(b'n') => Some((0, 0)),
                    c if c == key::letter(b'o') => Some((0, 1)),
                    c if c == key::letter(b's') && shift => Some((0, 3)),
                    c if c == key::letter(b's') => Some((0, 2)),
                    c if c == key::letter(b'z') && shift => Some((1, 1)),
                    c if c == key::letter(b'z') => Some((1, 0)),
                    c if c == key::letter(b'y') => Some((1, 1)),
                    c if c == key::letter(b'f') => Some((1, 8)),
                    key::EQUAL | key::KP_PLUS => Some((2, 3)),
                    key::MINUS | key::KP_MINUS => Some((2, 4)),
                    key::N0 => Some((2, 5)),
                    _ => None,
                };
            } else if e.kind == ev::KEY_DOWN && e.code == key::f(3) {
                action = Some((1, 9));
            } else if e.kind == ev::KEY_DOWN && e.code == key::f(5) {
                action = Some((1, 12));
            }
            if action.is_none() {
                // Snapshot before anything that may modify the text.
                let edits = e.kind == ev::KEY_DOWN
                    && !ed.area.read_only
                    && (e.ch != 0
                        || matches!(e.code, key::BACKSPACE | key::DELETE | key::ENTER | key::KP_ENTER | key::TAB)
                        || (ctrl && (e.code == key::letter(b'x') || e.code == key::letter(b'v'))));
                if edits {
                    let group = e.ch != 0 && e.ch != ' ' as u32;
                    let before = ed.snapshot();
                    let undo_len = ed.undo.len();
                    ed.before_edit(group);
                    if !ed.area.event(e) {
                        // Nothing changed: drop the snapshot we just took.
                        if ed.undo.len() > undo_len && ed.undo.last().map(|s| s.text == before.text).unwrap_or(false) {
                            ed.undo.pop();
                        }
                    }
                } else {
                    ed.area.event(e);
                }
            }
        }
        if let Some((m, i)) = action {
            match (m, i) {
                (0, 0) => {
                    if ed.confirm_discard() {
                        ed.area.buf.set("");
                        ed.area.modified = false;
                        ed.path = None;
                        ed.undo.clear();
                        ed.redo.clear();
                    }
                }
                (0, 1) => {
                    if ed.confirm_discard()
                        && let Some(p) = dialog::open_file(&tr("Open"), "/home/Documents", &["txt", "md", "ini", "rs", "log", "csv", "conf", "cfg", "json"])
                    {
                        ed.load(&p);
                    }
                }
                (0, 2) => {
                    ed.save(false);
                }
                (0, 3) => {
                    ed.save(true);
                }
                (0, 5) => {
                    if ed.confirm_discard() {
                        return false;
                    }
                }
                (1, 0) => ed.undo(),
                (1, 1) => ed.redo(),
                (1, 3) | (1, 4) | (1, 6) => {
                    let sel = ed.area.buf.selected_text();
                    if !sel.is_empty() {
                        if i != 6 {
                            rt::win::clip_set(&sel);
                        }
                        if i != 4 {
                            ed.before_edit(false);
                            ed.area.buf.delete_selection();
                            ed.area.modified = true;
                        }
                    }
                }
                (1, 5) => {
                    let clip = rt::win::clip_get();
                    if !clip.is_empty() {
                        ed.before_edit(false);
                        ed.area.buf.insert(&clip.replace("\r\n", "\n"));
                        ed.area.modified = true;
                    }
                }
                (1, 8) => {
                    let def = {
                        let s = ed.area.buf.selected_text();
                        if s.is_empty() || s.contains('\n') { ed.find.clone() } else { s }
                    };
                    if let Some(s) = dialog::input(&tr("Find"), &tr("Find what:"), &def) {
                        ed.find = s;
                        ed.find_next();
                    }
                }
                (1, 9) => {
                    if ed.find.is_empty()
                        && let Some(s) = dialog::input(&tr("Find"), &tr("Find what:"), "")
                    {
                        ed.find = s;
                    }
                    ed.find_next();
                }
                (1, 11) => ed.area.buf.select_all(),
                (1, 12) => {
                    ed.before_edit(false);
                    ed.area.buf.insert(&time_date());
                    ed.area.modified = true;
                }
                (2, 0) => {
                    ed.area.wrap = !ed.area.wrap;
                    ed.area.relayout_force();
                    menu = build_menu(ed.area.wrap, ed.status);
                }
                (2, 1) => {
                    ed.status = !ed.status;
                    layout(win, &mut ed);
                    menu = build_menu(ed.area.wrap, ed.status);
                }
                (2, 3) => {
                    ed.area.size = (ed.area.size + 2.0).min(48.0);
                    ed.area.relayout_force();
                }
                (2, 4) => {
                    ed.area.size = (ed.area.size - 2.0).max(9.0);
                    ed.area.relayout_force();
                }
                (2, 5) => {
                    ed.area.size = 15.0;
                    ed.area.relayout_force();
                }
                _ => {}
            }
        }

        let title = ed.title();
        if title != last_title {
            win.set_title(&title);
            last_title = title;
        }

        // ---- paint ----
        let t = win.theme;
        let (w, h) = (win.width, win.height);
        let mut c = win.canvas();
        ed.area.draw(&mut c, &t);
        menu.draw(&mut c, &t, w);
        if ed.status {
            let r = Rect::new(0, h - STATUS_H, w, STATUS_H);
            c.fill_rect(r, t.bg);
            c.hline(0, r.y, w, t.border);
            let (l, col) = ed.line_col();
            let chars = ed.area.buf.text.chars().count();
            let zoom = (ed.area.size * 100.0 / 15.0 + 0.5) as i32;
            let left = format!("{} {}, {} {}   ·   {} {}", tr("Ln"), l, tr("Col"), col, chars, tr("characters"));
            ui::text(&mut c, 14, r.y + (STATUS_H - ui::line_height()) / 2, &left, t.text2);
            let right = format!("{}%    UTF-8    LF", zoom);
            let rw = ui::measure(&right);
            ui::text(&mut c, w - rw - 16, r.y + (STATUS_H - ui::line_height()) / 2, &right, t.text2);
        }
        menu.draw_popups(&mut c, &t);
        let _ = color::alpha;
        win.invalidate_all();
        true
    })
}
