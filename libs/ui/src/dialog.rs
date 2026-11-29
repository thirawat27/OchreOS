//! Modal dialogs: message box, text input and a file picker. Each opens its
//! own window and runs a nested event loop; events for other windows of the
//! application are ignored until the dialog closes.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::widgets::*;
use crate::{App, Icon, Rect, Style, Window, ev, key, measure, tr};

/// Show a message; returns the index of the button pressed (or the last on close).
pub fn message(title: &str, text: &str, icon: Icon, buttons: &[&str]) -> usize {
    let lines: Vec<&str> = text.lines().collect();
    let lh = crate::line_height();
    let tw = lines.iter().map(|l| measure(l)).max().unwrap_or(100);
    let w = (tw + 120).clamp(320, 640);
    let h = lines.len() as i32 * lh + 120;
    let mut win = Window::with_flags(title, -1, -1, w, h, abi::win::CENTER | abi::win::DIALOG | abi::win::TOPMOST);
    let bw = 96;
    let mut btns: Vec<Button> = buttons
        .iter()
        .enumerate()
        .map(|(i, b)| {
            let x = w - 16 - (buttons.len() - i) as i32 * (bw + 8) + 8;
            let mut btn = Button::new(x, h - 50, bw, 34, b);
            if i == 0 {
                btn = btn.primary();
            }
            btn
        })
        .collect();
    let mut result = buttons.len().saturating_sub(1);
    App::run_modal(&mut win, |win, e| {
        for (i, b) in btns.iter_mut().enumerate() {
            if b.event(e) {
                result = i;
                return false;
            }
        }
        if e.kind == ev::KEY_DOWN && (e.code == key::ENTER || e.code == key::ESCAPE) {
            result = if e.code == key::ENTER { 0 } else { buttons.len().saturating_sub(1) };
            return false;
        }
        let t = win.theme;
        win.clear();
        let mut c = win.canvas();
        c.set_rect(Rect::new(0, h - 66, w, 66), t.surface_hover);
        c.hline(0, h - 66, w, t.border);
        crate::icons::draw(&mut c, icon, 22, 20, 40);
        for (i, l) in lines.iter().enumerate() {
            crate::text(&mut c, 80, 22 + i as i32 * lh, l, t.text);
        }
        for b in &btns {
            b.draw(&mut c, &t);
        }
        true
    });
    result
}

pub fn info(title: &str, text: &str) {
    message(title, text, Icon::Info, &[&tr("OK")]);
}

pub fn error(title: &str, text: &str) {
    message(title, text, Icon::Error, &[&tr("OK")]);
}

/// Ask Yes/No; returns true for yes.
pub fn confirm(title: &str, text: &str) -> bool {
    message(title, text, Icon::Warning, &[&tr("Yes"), &tr("No")]) == 0
}

/// Ask for a line of text.
pub fn input(title: &str, prompt: &str, default: &str) -> Option<String> {
    let w = 420;
    let h = 170;
    let mut win = Window::with_flags(title, -1, -1, w, h, abi::win::CENTER | abi::win::DIALOG | abi::win::TOPMOST);
    let mut tb = TextBox::new(20, 52, w - 40, 34);
    tb.set_text(default);
    tb.buf.select_all();
    tb.focused = true;
    let mut ok = Button::new(w - 220, h - 50, 96, 34, &tr("OK")).primary();
    let mut cancel = Button::new(w - 116, h - 50, 96, 34, &tr("Cancel"));
    let mut result = None;
    App::run_modal(&mut win, |win, e| {
        tb.event(e);
        if ok.event(e) || tb.submitted(e) {
            result = Some(tb.text().to_string());
            return false;
        }
        if cancel.event(e) || (e.kind == ev::KEY_DOWN && e.code == key::ESCAPE) {
            return false;
        }
        let t = win.theme;
        win.clear();
        let mut c = win.canvas();
        crate::text(&mut c, 20, 20, prompt, t.text);
        tb.draw(&mut c, &t);
        ok.draw(&mut c, &t);
        cancel.draw(&mut c, &t);
        true
    });
    result
}

fn list_dir(dir: &str, exts: &[&str]) -> Vec<(String, bool, u64)> {
    let mut v: Vec<(String, bool, u64)> = rt::fs::read_dir(dir)
        .unwrap_or_default()
        .iter()
        .filter(|d| {
            d.is_dir != 0 || exts.is_empty() || {
                let n = d.name().to_ascii_lowercase();
                exts.iter().any(|e| n.ends_with(e))
            }
        })
        .map(|d| (d.name().to_string(), d.is_dir != 0, d.size))
        .collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.to_lowercase().cmp(&b.0.to_lowercase())));
    v
}

/// Pick a file. `save` shows a name box and allows new names.
pub fn file_dialog(title: &str, start: &str, exts: &[&str], save: bool, default_name: &str) -> Option<String> {
    let w = 620;
    let h = 460;
    let mut win = Window::with_flags(title, -1, -1, w, h, abi::win::CENTER | abi::win::DIALOG | abi::win::TOPMOST);
    let mut dir = if rt::fs::stat(start).map(|s| s.is_dir != 0).unwrap_or(false) { start.to_string() } else { "/home".to_string() };
    let places: Vec<(Icon, String)> = alloc::vec![
        (Icon::Folder, "Home".to_string()),
        (Icon::Document, "Documents".to_string()),
        (Icon::Image, "Pictures".to_string()),
        (Icon::Music, "Music".to_string()),
        (Icon::Usb, "USB".to_string()),
        (Icon::Disk, "System".to_string()),
    ];
    let place_paths = ["/home", "/home/Documents", "/home/Pictures", "/home/Music", "/usb", "/sys"];
    let mut nav = NavList::new(Rect::new(8, 48, 150, h - 110), places);
    nav.selected = place_paths.iter().position(|p| *p == dir).unwrap_or(0);
    let mut list = ListView::new(Rect::new(166, 48, w - 174, h - 116));
    list.cols = (w - 174 - 90, 0);
    let mut name = TextBox::new(166, h - 54, w - 400, 34).with_placeholder(&tr("File name"));
    name.set_text(default_name);
    if save {
        name.focused = true;
    }
    let mut up = Button::new(8, 8, 32, 32, "").subtle().with_icon(Icon::Folder);
    let mut ok = Button::new(w - 220, h - 54, 96, 34, &if save { tr("Save") } else { tr("Open") }).primary();
    let mut cancel = Button::new(w - 116, h - 54, 96, 34, &tr("Cancel"));
    let mut entries = list_dir(&dir, exts);
    let fill = |list: &mut ListView, entries: &[(String, bool, u64)]| {
        list.items = entries
            .iter()
            .map(|(n, d, s)| ListItem {
                icon: Some(if *d { Icon::Folder } else { file_icon(n) }),
                text: n.clone(),
                detail: if *d { String::new() } else { human_size(*s) },
                extra: String::new(),
            })
            .collect();
        list.selected = None;
        list.scroll = 0;
    };
    fill(&mut list, &entries);
    let mut result = None;
    App::run_modal(&mut win, |win, e| {
        let mut go: Option<String> = None;
        let mut accept: Option<String> = None;
        if nav.event(e) {
            go = Some(place_paths[nav.selected].to_string());
        }
        if up.event(e) {
            let p = dir.rfind('/').map(|i| if i == 0 { "/".to_string() } else { dir[..i].to_string() }).unwrap_or("/".to_string());
            go = Some(p);
        }
        let dbl = win.is_double_click(e);
        match list.event(e, dbl) {
            ListEvent::Selected(i) => {
                if !entries[i].1 {
                    name.set_text(&entries[i].0);
                }
            }
            ListEvent::Activated(i) => {
                let p = rt::fs::join(&dir, &entries[i].0);
                if entries[i].1 { go = Some(p) } else { accept = Some(p) }
            }
            _ => {}
        }
        name.event(e);
        if (ok.event(e) || name.submitted(e)) && !name.text().is_empty() {
            let n = name.text();
            let p = if n.starts_with('/') { n.to_string() } else { rt::fs::join(&dir, n) };
            if rt::fs::stat(&p).map(|s| s.is_dir != 0).unwrap_or(false) {
                go = Some(p);
            } else if save || rt::fs::exists(&p) {
                accept = Some(p);
            }
        }
        if cancel.event(e) || (e.kind == ev::KEY_DOWN && e.code == key::ESCAPE) {
            return false;
        }
        if let Some(p) = accept {
            if save && rt::fs::exists(&p) && !crate::dialog::confirm(&tr("Replace file?"), &alloc::format!("{}\n{}", p, tr("already exists. Replace it?"))) {
                // keep dialog open
            } else {
                result = Some(p);
                return false;
            }
        }
        if let Some(d) = go {
            dir = d;
            entries = list_dir(&dir, exts);
            fill(&mut list, &entries);
        }
        let t = win.theme;
        win.clear();
        let mut c = win.canvas();
        c.fill_rect(Rect::new(0, 0, 160, h), crate::color::alpha(t.surface_hover, 160));
        up.draw(&mut c, &t);
        crate::text_styled(&mut c, 50, 14, &dir, 13.0, Style::Bold, t.text);
        nav.draw(&mut c, &t);
        c.round_rect(list.rect, 6, t.surface);
        list.draw(&mut c, &t);
        if save {
            name.draw(&mut c, &t);
        }
        ok.draw(&mut c, &t);
        cancel.draw(&mut c, &t);
        true
    });
    result
}

pub fn open_file(title: &str, start: &str, exts: &[&str]) -> Option<String> {
    file_dialog(title, start, exts, false, "")
}

pub fn save_file(title: &str, start: &str, default_name: &str) -> Option<String> {
    file_dialog(title, start, &[], true, default_name)
}

pub fn file_icon(name: &str) -> Icon {
    let n = name.to_ascii_lowercase();
    if n.ends_with(".png") || n.ends_with(".bmp") {
        Icon::Image
    } else if n.ends_with(".wav") {
        Icon::Music
    } else if n.ends_with(".txt") || n.ends_with(".md") || n.ends_with(".ini") || n.ends_with(".conf") || n.ends_with(".log") {
        Icon::Document
    } else if !n.contains('.') {
        Icon::App
    } else {
        Icon::Document
    }
}

pub fn human_size(s: u64) -> String {
    if s < 1024 {
        alloc::format!("{} B", s)
    } else if s < 1024 * 1024 {
        alloc::format!("{:.1} KB", s as f64 / 1024.0)
    } else if s < 1 << 30 {
        alloc::format!("{:.1} MB", s as f64 / 1048576.0)
    } else {
        alloc::format!("{:.2} GB", s as f64 / 1073741824.0)
    }
}

/// Kinds of files that have a default app, the apps that can open each
/// (the first is the default) and the settings.ini name (`default.<kind>`).
pub const FILE_KINDS: [(&str, &[&str]); 5] = [
    ("text", &["notepad", "browser"]),
    ("web", &["browser", "notepad"]),
    ("image", &["imageview", "paint", "browser"]),
    ("audio", &["wavplay"]),
    ("archive", &["archives"]),
];

/// The kind of a file, by extension.
pub fn file_kind(path: &str) -> Option<&'static str> {
    let n = path.to_ascii_lowercase();
    let ext = n.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
    Some(match ext {
        "png" | "bmp" => "image",
        "wav" => "audio",
        "htm" | "html" => "web",
        "zip" | "tar" | "gz" | "tgz" => "archive",
        "txt" | "md" | "ini" | "conf" | "cfg" | "log" | "csv" | "json" | "rs" | "c" | "h" | "toml" | "sh" | "xml" => "text",
        _ => return None,
    })
}

/// The app for a kind: `chosen` (from Settings) if it is one of the apps
/// that can open that kind, the default otherwise (so a bad or edited
/// settings.ini can never run something else).
pub fn app_choice(kind: &str, chosen: Option<&str>) -> Option<&'static str> {
    let (_, apps) = FILE_KINDS.iter().find(|k| k.0 == kind)?;
    Some(chosen.and_then(|c| apps.iter().copied().find(|a| *a == c)).unwrap_or(apps[0]))
}

/// The application that opens a file: by kind, as chosen in Settings.
pub fn app_for(path: &str) -> Option<&'static str> {
    let kind = file_kind(path)?;
    let chosen = rt::settings::get_str(&alloc::format!("default.{kind}"));
    app_choice(kind, chosen.as_deref())
}

/// Open a file with the right application (or run it when it is a program).
/// Returns false if nothing could open it.
pub fn open_path(path: &str) -> bool {
    if let Some(app) = app_for(path) {
        return rt::proc::spawn(app, &[path]).is_ok();
    }
    let mut magic = [0u8; 4];
    let is_program = rt::fs::File::open_read(path).and_then(|f| f.read(&mut magic)).map(|n| n == 4 && &magic == b"\x7fELF").unwrap_or(false);
    if is_program {
        return rt::proc::spawn(path, &[]).is_ok();
    }
    rt::proc::spawn("notepad", &[path]).is_ok()
}
