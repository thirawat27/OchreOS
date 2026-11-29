//! Files: browse folders, open files with the right app, copy / cut / paste,
//! rename, delete, new folder, and removable drives under /usb.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use abi::{Event, Rect, ev, key, mods};
use ui::{Button, Icon, ListEvent, ListItem, ListView, Menu, NavList, Style, TextBox, Window, color, dialog, tr};

rt::entry!(main);

const SIDEBAR_W: i32 = 200;
const TOOLBAR_H: i32 = 52;
const STATUS_H: i32 = 30;

#[derive(Clone)]
struct Entry {
    name: String,
    is_dir: bool,
    size: u64,
    mtime: u64,
}

#[derive(Clone, Copy, PartialEq)]
enum ClipMode {
    Copy,
    Cut,
}

struct Places {
    items: Vec<(Icon, String, String)>, // icon, label, path
}

impl Places {
    fn scan() -> Places {
        let mut items = alloc::vec![
            (Icon::Folder, tr("Home"), "/home".to_string()),
            (Icon::Document, tr("Documents"), "/home/Documents".to_string()),
            (Icon::Image, tr("Pictures"), "/home/Pictures".to_string()),
            (Icon::Music, tr("Music"), "/home/Music".to_string()),
            (Icon::App, tr("Apps"), "/home/apps".to_string()),
        ];
        let m = rt::fs::mounts();
        if m.lines().any(|l| l.split_whitespace().next() == Some("/usb")) {
            items.push((Icon::Usb, tr("USB drive"), "/usb".to_string()));
        }
        items.push((Icon::Disk, tr("System"), "/sys".to_string()));
        items.push((Icon::Disk, tr("Temporary"), "/tmp".to_string()));
        Places { items }
    }
    fn nav(&self, h: i32) -> NavList {
        NavList::new(Rect::new(8, TOOLBAR_H + 4, SIDEBAR_W - 16, h), self.items.iter().map(|(i, l, _)| (*i, l.clone())).collect())
    }
}

struct Browser {
    dir: String,
    entries: Vec<Entry>,
    back: Vec<String>,
    forward: Vec<String>,
    list: ListView,
    clip: Option<(ClipMode, Vec<String>)>,
    filter: String,
}

fn parent(p: &str) -> String {
    match p.rfind('/') {
        Some(0) | None => "/".to_string(),
        Some(i) => p[..i].to_string(),
    }
}

fn fmt_time(t: u64) -> String {
    if t == 0 {
        return String::new();
    }
    let off = rt::config_get(abi::config::TZ_OFFSET);
    let (y, mo, d, h, mi, _) = rt::time::civil((t as i64 + off * 60) as u64);
    let y = ui::year(y);
    format!("{}/{:02}/{:02} {:02}:{:02}", y, mo, d, h, mi)
}

fn kind_of(e: &Entry) -> String {
    if e.is_dir {
        return tr("Folder");
    }
    match e.name.rsplit_once('.').map(|(_, x)| x.to_ascii_lowercase()) {
        Some(x) if x == "png" || x == "bmp" => tr("Image"),
        Some(x) if x == "wav" => tr("Audio"),
        Some(x) if x == "txt" || x == "md" => tr("Text document"),
        Some(x) if x == "html" || x == "htm" => tr("Web page"),
        Some(x) => format!("{} {}", x.to_ascii_uppercase(), tr("file")),
        None => tr("Application"),
    }
}

impl Browser {
    fn load(&mut self) {
        let mut v: Vec<Entry> = match rt::fs::read_dir(&self.dir) {
            Ok(list) => list.iter().map(|d| Entry { name: d.name().to_string(), is_dir: d.is_dir != 0, size: d.size, mtime: d.mtime }).collect(),
            Err(_) => Vec::new(),
        };
        v.retain(|e| !e.name.starts_with('.'));
        if !self.filter.is_empty() {
            let f = self.filter.to_lowercase();
            v.retain(|e| e.name.to_lowercase().contains(&f));
        }
        v.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
        let cut: Vec<String> = match &self.clip {
            Some((ClipMode::Cut, p)) => p.clone(),
            _ => Vec::new(),
        };
        self.list.items = v
            .iter()
            .map(|e| {
                let full = rt::fs::join(&self.dir, &e.name);
                let name = if cut.contains(&full) { format!("{}  ✂", e.name) } else { e.name.clone() };
                ListItem {
                    icon: Some(if e.is_dir { Icon::Folder } else { dialog::file_icon(&e.name) }),
                    text: name,
                    detail: fmt_time(e.mtime).to_string(),
                    extra: if e.is_dir { kind_of(e) } else { format!("{}   ·   {}", dialog::human_size(e.size), kind_of(e)) },
                }
            })
            .collect();
        self.entries = v;
        if self.list.selected.map(|s| s >= self.entries.len()).unwrap_or(false) {
            self.list.selected = None;
        }
        self.list.scroll = self.list.scroll.min((self.entries.len() as i32 * self.list.row_h - self.list.rect.h).max(0));
    }

    fn go(&mut self, dir: &str) {
        if rt::fs::stat(dir).map(|s| s.is_dir == 0).unwrap_or(true) {
            dialog::error(&tr("Files"), &format!("{}\n{}", dir, tr("Folder not found")));
            return;
        }
        if dir != self.dir {
            let old = core::mem::replace(&mut self.dir, dir.to_string());
            self.back.push(old);
            self.forward.clear();
        }
        self.list.selected = None;
        self.list.scroll = 0;
        self.filter.clear();
        self.load();
    }

    fn selected_path(&self) -> Option<String> {
        self.list.selected.and_then(|i| self.entries.get(i)).map(|e| rt::fs::join(&self.dir, &e.name))
    }

    fn open(&mut self, i: usize) {
        let Some(e) = self.entries.get(i).cloned() else { return };
        let p = rt::fs::join(&self.dir, &e.name);
        if e.is_dir {
            self.go(&p);
        } else if !dialog::open_path(&p) {
            dialog::error(&tr("Files"), &format!("{}\n{}", tr("Cannot open"), p));
        }
    }

    fn unique(&self, base: &str, ext: &str) -> String {
        let mut n = 1;
        loop {
            let name = if n == 1 { format!("{}{}", base, ext) } else { format!("{} ({}){}", base, n, ext) };
            if !rt::fs::exists(&rt::fs::join(&self.dir, &name)) {
                return name;
            }
            n += 1;
        }
    }

    fn select_name(&mut self, name: &str) {
        if let Some(i) = self.entries.iter().position(|e| e.name == name) {
            self.list.selected = Some(i);
            self.list.ensure_visible(i);
        }
    }

    fn new_folder(&mut self) {
        let def = self.unique(&tr("New folder"), "");
        if let Some(n) = dialog::input(&tr("New folder"), &tr("Folder name:"), &def) {
            if let Err(e) = rt::fs::mkdir(&rt::fs::join(&self.dir, &n)) {
                dialog::error(&tr("Files"), &format!("{}\n{}", tr("Cannot create folder"), abi::err::name(e)));
            }
            self.load();
            self.select_name(&n);
        }
    }

    fn new_file(&mut self) {
        let def = self.unique(&tr("New text document"), ".txt");
        if let Some(n) = dialog::input(&tr("New text document"), &tr("File name:"), &def) {
            if let Err(e) = rt::fs::write(&rt::fs::join(&self.dir, &n), b"") {
                dialog::error(&tr("Files"), &format!("{}\n{}", tr("Cannot create file"), abi::err::name(e)));
            }
            self.load();
            self.select_name(&n);
        }
    }

    fn rename(&mut self) {
        let Some(i) = self.list.selected else { return };
        let old = self.entries[i].name.clone();
        if let Some(n) = dialog::input(&tr("Rename"), &tr("New name:"), &old)
            && n != old
            && !n.is_empty()
        {
            if let Err(e) = rt::fs::rename(&rt::fs::join(&self.dir, &old), &rt::fs::join(&self.dir, &n)) {
                dialog::error(&tr("Files"), &format!("{}\n{}", tr("Cannot rename"), abi::err::name(e)));
            }
            self.load();
            self.select_name(&n);
        }
    }

    fn delete(&mut self) {
        let Some(p) = self.selected_path() else { return };
        let name = p.rsplit('/').next().unwrap_or("").to_string();
        if dialog::confirm(&tr("Delete"), &format!("{} \"{}\"?\n{}", tr("Permanently delete"), name, tr("This cannot be undone."))) {
            if let Err(e) = rt::fs::remove_all(&p) {
                dialog::error(&tr("Files"), &format!("{}\n{}", tr("Cannot delete"), abi::err::name(e)));
            }
            self.load();
        }
    }

    fn set_clip(&mut self, mode: ClipMode) {
        if let Some(p) = self.selected_path() {
            rt::win::clip_set(&p);
            self.clip = Some((mode, alloc::vec![p]));
            self.load();
        }
    }

    fn paste(&mut self) {
        let Some((mode, paths)) = self.clip.clone() else { return };
        for src in &paths {
            let name = src.rsplit('/').next().unwrap_or("file").to_string();
            let mut dst = rt::fs::join(&self.dir, &name);
            if dst == *src && mode == ClipMode::Cut {
                continue;
            }
            if rt::fs::exists(&dst) {
                let (base, ext) = match name.rfind('.') {
                    Some(i) if i > 0 => (name[..i].to_string(), name[i..].to_string()),
                    _ => (name.clone(), String::new()),
                };
                dst = rt::fs::join(&self.dir, &self.unique(&format!("{} - {}", base, tr("Copy")), &ext));
            }
            if dst.starts_with(&format!("{}/", src)) {
                dialog::error(&tr("Files"), &tr("Cannot copy a folder into itself"));
                continue;
            }
            let res = match mode {
                ClipMode::Cut => rt::fs::rename(src, &dst).or_else(|_| rt::fs::copy(src, &dst).and_then(|_| rt::fs::remove_all(src))),
                ClipMode::Copy => rt::fs::copy(src, &dst),
            };
            if let Err(e) = res {
                dialog::error(&tr("Files"), &format!("{} {}\n{}", tr("Cannot paste"), name, abi::err::name(e)));
            }
        }
        if mode == ClipMode::Cut {
            self.clip = None;
        }
        self.load();
    }

    fn properties(&self) {
        let Some(p) = self.selected_path() else { return };
        let Ok(st) = rt::fs::stat(&p) else { return };
        let mut size = st.size;
        let mut count = 0;
        if st.is_dir != 0 {
            fn walk(p: &str, size: &mut u64, count: &mut u32) {
                if let Ok(es) = rt::fs::read_dir(p) {
                    for e in es {
                        *count += 1;
                        if e.is_dir != 0 {
                            walk(&rt::fs::join(p, e.name()), size, count);
                        } else {
                            *size += e.size;
                        }
                    }
                }
            }
            walk(&p, &mut size, &mut count);
        }
        let mut s =
            format!("{}: {}\n{}: {} ({} bytes)\n{}: {}", tr("Location"), p, tr("Size"), dialog::human_size(size), size, tr("Modified"), fmt_time(st.mtime));
        if st.is_dir != 0 {
            s.push_str(&format!("\n{}: {}", tr("Contains"), count));
        }
        dialog::message(&tr("Properties"), &s, Icon::Info, &[&tr("OK")]);
    }
}

/// Path "breadcrumbs" as clickable segments: (label, path, rect).
fn crumbs(dir: &str, x0: i32, y: i32) -> Vec<(String, String, Rect)> {
    let mut out = Vec::new();
    let mut x = x0;
    let mut path = String::new();
    let parts: Vec<&str> = dir.split('/').filter(|s| !s.is_empty()).collect();
    let mut add = |label: String, p: String, x: &mut i32| {
        let w = ui::measure(&label) + 16;
        out.push((label, p, Rect::new(*x, y, w, 30)));
        *x += w + 14;
    };
    add("/".to_string(), "/".to_string(), &mut x);
    for p in parts {
        path.push('/');
        path.push_str(p);
        add(p.to_string(), path.clone(), &mut x);
    }
    out
}

fn main() -> i32 {
    let mut win = Window::resizable(&tr("Files"), 960, 600);
    let start = rt::args().first().cloned().unwrap_or_else(|| "/home".to_string());
    let mut places = Places::scan();
    let mut nav = places.nav(400);
    let mut b = Browser {
        dir: start.clone(),
        entries: Vec::new(),
        back: Vec::new(),
        forward: Vec::new(),
        list: ListView::new(Rect::new(0, 0, 10, 10)),
        clip: None,
        filter: String::new(),
    };
    b.list.row_h = 36;
    b.load();
    let mut btn_back = Button::new(10, 10, 34, 32, "").subtle().with_icon(Icon::Back).with_tooltip(&tr("Back"));
    let mut btn_fwd = Button::new(48, 10, 34, 32, "").subtle().with_icon(Icon::Forward).with_tooltip(&tr("Forward"));
    let mut btn_up = Button::new(86, 10, 34, 32, "").subtle().with_icon(Icon::Up).with_tooltip(&tr("Up"));
    let mut btn_new = Button::new(0, 10, 120, 32, &tr("New folder")).with_icon(Icon::Folder);
    let mut search = TextBox::new(0, 10, 200, 32).with_placeholder(&tr("Search"));
    let mut ctx = Menu::new(&[]);
    let mut ctx_kind = 0; // 0 = item, 1 = background
    let mut hover_crumb: Option<usize> = None;

    ui::App::run(&mut win, |win, e: &Event| {
        let (w, h) = (win.width, win.height);
        // layout
        b.list.rect = Rect::new(SIDEBAR_W + 8, TOOLBAR_H + 34, w - SIDEBAR_W - 16, h - TOOLBAR_H - 34 - STATUS_H - 4);
        // Columns adapt to the window width (narrow / snapped windows drop the size column).
        let lw = b.list.rect.w;
        let c0 = if lw >= 700 { lw - 360 } else { (lw * 11 / 20).max(160) };
        let c1 = if lw >= 700 {
            lw - 200
        } else if lw >= 560 {
            c0 + 150
        } else {
            0
        };
        b.list.cols = (c0, c1);
        nav.rect.h = h - TOOLBAR_H - 8;
        search.rect.x = w - 216;
        btn_new.rect.x = w - 216 - 132;
        if e.kind == ev::APPS_CHANGED || e.kind == ev::SETTINGS_CHANGED {
            places = Places::scan();
            let sel = places.items.iter().position(|p| p.2 == b.dir);
            nav = places.nav(h - TOOLBAR_H - 8);
            nav.selected = sel.unwrap_or(usize::MAX);
            if !rt::fs::exists(&b.dir) {
                b.dir = "/home".to_string();
            }
            b.load();
        }
        if e.kind == ev::FOCUS {
            b.load();
        }

        // context menu has priority
        let (consumed, chosen) = ctx.event(e);
        if let Some(i) = chosen {
            if ctx_kind == 0 {
                match i {
                    0 => {
                        if let Some(s) = b.list.selected {
                            b.open(s)
                        }
                    }
                    1 => {
                        if let Some(p) = b.selected_path() {
                            let _ = rt::proc::spawn("notepad", &[&p]);
                        }
                    }
                    3 => b.set_clip(ClipMode::Cut),
                    4 => b.set_clip(ClipMode::Copy),
                    5 => b.paste(),
                    6 => b.rename(),
                    7 => b.delete(),
                    9 => b.properties(),
                    _ => {}
                }
            } else {
                match i {
                    0 => b.new_folder(),
                    1 => b.new_file(),
                    3 => b.paste(),
                    5 => b.load(),
                    6 => {
                        let _ = rt::proc::spawn("terminal", &[&b.dir]);
                    }
                    _ => {}
                }
            }
        }
        if !consumed {
            if nav.event(e)
                && let Some(p) = places.items.get(nav.selected)
            {
                let p = p.2.clone();
                b.go(&p);
            }
            if btn_back.event(e)
                && let Some(p) = b.back.pop()
            {
                let cur = core::mem::replace(&mut b.dir, p);
                b.forward.push(cur);
                b.load();
            }
            if btn_fwd.event(e)
                && let Some(p) = b.forward.pop()
            {
                let cur = core::mem::replace(&mut b.dir, p);
                b.back.push(cur);
                b.load();
            }
            if btn_up.event(e) {
                let p = parent(&b.dir);
                b.go(&p);
            }
            if btn_new.event(e) {
                b.new_folder();
            }
            let before = search.text().to_string();
            search.event(e);
            if search.text() != before {
                b.filter = search.text().to_string();
                b.load();
            }
            // breadcrumbs
            let cr = crumbs(&b.dir, SIDEBAR_W + 12, TOOLBAR_H);
            if e.kind == ev::MOUSE_MOVE {
                hover_crumb = cr.iter().position(|c| c.2.contains(e.x, e.y));
            }
            if e.kind == ev::MOUSE_DOWN
                && let Some(c) = cr.iter().find(|c| c.2.contains(e.x, e.y))
            {
                let p = c.1.clone();
                b.go(&p);
            }
            let dbl = win.is_double_click(e);
            match b.list.event(e, dbl) {
                ListEvent::Activated(i) => b.open(i),
                ListEvent::Context(_, x, y) => {
                    ctx = Menu::new(&[
                        &tr("Open"),
                        &tr("Open with Notepad"),
                        "-",
                        &tr("Cut"),
                        &tr("Copy"),
                        &tr("Paste"),
                        &tr("Rename"),
                        &tr("Delete"),
                        "-",
                        &tr("Properties"),
                    ]);
                    ctx_kind = 0;
                    ctx.open_at(x, y, w, h);
                }
                _ => {
                    if e.kind == ev::MOUSE_DOWN && e.code == abi::button::RIGHT && b.list.rect.contains(e.x, e.y) {
                        ctx = Menu::new(&[&tr("New folder"), &tr("New text document"), "-", &tr("Paste"), "-", &tr("Refresh"), &tr("Open in Terminal")]);
                        ctx_kind = 1;
                        ctx.open_at(e.x, e.y, w, h);
                    }
                }
            }
            if e.kind == ev::KEY_DOWN && !search.focused {
                let ctrl = e.mods & mods::CTRL != 0;
                match e.code {
                    key::DELETE => b.delete(),
                    c if c == key::f(2) => b.rename(),
                    c if c == key::f(5) => b.load(),
                    key::BACKSPACE => {
                        let p = parent(&b.dir);
                        b.go(&p);
                    }
                    c if ctrl && c == key::letter(b'c') => b.set_clip(ClipMode::Copy),
                    c if ctrl && c == key::letter(b'x') => b.set_clip(ClipMode::Cut),
                    c if ctrl && c == key::letter(b'v') => b.paste(),
                    c if ctrl && c == key::letter(b'n') && e.mods & mods::SHIFT != 0 => b.new_folder(),
                    c if ctrl && c == key::letter(b'f') => search.focused = true,
                    _ => {}
                }
            }
            if e.kind == ev::MOUSE_DOWN && !search.rect.contains(e.x, e.y) {
                search.focused = false;
            }
        }
        nav.selected = places.items.iter().position(|p| p.2 == b.dir).unwrap_or(usize::MAX);
        win.set_title(&format!("{} — {}", b.dir.rsplit('/').find(|s| !s.is_empty()).unwrap_or("/"), tr("Files")));

        // ---- paint ----
        let t = win.theme;
        let mut c = win.canvas();
        c.clear(t.bg);
        // sidebar: a slightly tinted pane
        c.fill_rect(Rect::new(0, 0, SIDEBAR_W, h), color::alpha(t.surface_hover, if t.dark { 120 } else { 200 }));
        c.vline(SIDEBAR_W, 0, h, t.border);
        // toolbar
        btn_back.enabled = !b.back.is_empty();
        btn_fwd.enabled = !b.forward.is_empty();
        btn_up.enabled = b.dir != "/";
        btn_back.draw(&mut c, &t);
        btn_fwd.draw(&mut c, &t);
        btn_up.draw(&mut c, &t);
        ui::text_styled(&mut c, 130, 17, &tr("Files"), 15.0, Style::Bold, t.text);
        btn_new.draw(&mut c, &t);
        search.draw(&mut c, &t);
        nav.draw(&mut c, &t);
        // breadcrumbs
        let cr = crumbs(&b.dir, SIDEBAR_W + 12, TOOLBAR_H);
        for (i, (label, _, r)) in cr.iter().enumerate() {
            if hover_crumb == Some(i) {
                c.round_rect(*r, 6, t.surface_hover);
            }
            let last = i + 1 == cr.len();
            ui::text_styled(
                &mut c,
                r.x + 8,
                r.y + (r.h - ui::line_height()) / 2,
                label,
                13.0,
                if last { Style::Bold } else { Style::Regular },
                if last { t.text } else { t.text2 },
            );
            if !last {
                ui::text(&mut c, r.right() + 2, r.y + (r.h - ui::line_height()) / 2, "›", t.text2);
            }
        }
        // column headers
        let lr = b.list.rect;
        c.round_rect(lr, 8, t.surface);
        if b.entries.is_empty() {
            let msg = if b.filter.is_empty() { tr("This folder is empty") } else { tr("No items match your search") };
            ui::text_center(&mut c, lr, &msg, t.text2);
        }
        b.list.draw(&mut c, &t);
        // status bar
        let sy = h - STATUS_H;
        let n = b.entries.len();
        let mut status = format!("{} {}", n, tr("items"));
        if let Some(i) = b.list.selected
            && let Some(en) = b.entries.get(i)
        {
            status.push_str(&format!("   ·   {}", en.name));
            if !en.is_dir {
                status.push_str(&format!("  ({})", dialog::human_size(en.size)));
            }
        }
        if let Some((m, p)) = &b.clip {
            status.push_str(&format!("   ·   {} {}", p.len(), if *m == ClipMode::Cut { tr("to move") } else { tr("on clipboard") }));
        }
        ui::text(&mut c, SIDEBAR_W + 16, sy + (STATUS_H - ui::line_height()) / 2, &status, t.text2);
        ctx.draw(&mut c, &t);
        win.invalidate_all();
        true
    })
}
