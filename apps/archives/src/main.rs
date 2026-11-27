//! Archives: open zip, tar, tar.gz and gz files, see what is inside,
//! extract everything or one file into a new folder (nothing existing is
//! ever overwritten), and pack a folder into a .zip or .tar.gz.
//!
//! From a terminal: `archives --list FILE`, `archives --extract FILE [DIR]`,
//! `archives --create OUT.zip|OUT.tar|OUT.tar.gz FOLDER`.
#![no_std]
#![no_main]

extern crate alloc;

mod ops;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use abi::{Event, Rect, ev, key};
use ui::{Button, Icon, ListEvent, ListItem, ListView, Style, Window, dialog, tr};

rt::entry!(main);

fn log(s: &str) {
    rt::log(&format!("archives: {s}"));
}

struct App {
    path: Option<String>,
    entries: Vec<archive::Entry>,
    kind: &'static str,
    list: ListView,
    open: Button,
    extract_all: Button,
    extract_one: Button,
    create: Button,
    status: String,
    error: bool,
}

fn kind_name(k: archive::Kind) -> &'static str {
    match k {
        archive::Kind::Zip => "ZIP",
        archive::Kind::Tar => "TAR",
        archive::Kind::TarGz => "TAR.GZ",
        archive::Kind::Gz => "GZIP",
    }
}

impl App {
    fn new(w: i32, h: i32) -> App {
        let by = 16;
        App {
            path: None,
            entries: Vec::new(),
            kind: "",
            list: ListView::new(Rect::new(16, 110, w - 32, h - 110 - 48)),
            open: Button::new(16, by, 120, 34, &tr("Open…")).with_icon(Icon::Folder),
            extract_all: Button::new(144, by, 150, 34, &tr("Extract all")).primary(),
            extract_one: Button::new(302, by, 170, 34, &tr("Extract selected")),
            create: Button::new(w - 16 - 190, by, 190, 34, &tr("New archive…")).with_icon(Icon::Plus),
            status: tr("Open an archive (zip, tar, tar.gz) or make one from a folder."),
            error: false,
        }
    }

    fn set_status(&mut self, s: String, error: bool) {
        log(&s);
        self.status = s;
        self.error = error;
    }

    fn load(&mut self, path: &str) {
        self.entries.clear();
        self.list.items.clear();
        self.list.selected = None;
        let opened = ops::read(path)
            .and_then(|data| archive::open(&data, path, ops::limits()).map(|o| (kind_name(o.kind()), o.entries().to_vec())).map_err(|e| e.to_string()));
        match opened {
            Ok((kind, entries)) => {
                self.kind = kind;
                self.path = Some(path.to_string());
                for e in &entries {
                    let mut it = ListItem::new(&e.name);
                    it.icon = Some(if e.is_dir { Icon::Folder } else { dialog::file_icon(&e.name) });
                    it.detail = if e.is_dir {
                        tr("Folder")
                    } else if e.special {
                        tr("Link (not extracted)")
                    } else {
                        dialog::human_size(e.size)
                    };
                    self.list.items.push(it);
                }
                let files = entries.iter().filter(|e| !e.is_dir).count();
                let total: u64 = entries.iter().map(|e| e.size).sum();
                self.entries = entries;
                self.set_status(format!("{} {} · {} {} · {}", kind, tr("archive"), files, tr("files"), dialog::human_size(total)), false);
            }
            Err(e) => {
                self.path = None;
                self.set_status(format!("{}: {e}", tr("Cannot open")), true);
            }
        }
    }

    fn extract(&mut self, win: &mut Window, only: Option<usize>) {
        let Some(path) = self.path.clone() else { return };
        let mut progress = |i: usize, n: usize| {
            if i % 50 == 0 {
                self.status = format!("{} {}/{}", tr("Extracting"), i, n);
                self.draw(win);
                win.present();
            }
        };
        match ops::extract(&path, None, only, &mut progress) {
            Ok(x) => {
                let mut s = format!("{} {} {} {}", tr("Extracted"), x.files, tr("files to"), x.dir);
                if x.skipped > 0 {
                    s.push_str(&format!(" ({} {})", x.skipped, tr("links skipped")));
                }
                self.set_status(s, false);
            }
            Err(e) => self.set_status(format!("{}: {e}", tr("Extraction failed")), true),
        }
    }

    fn create(&mut self) {
        let Some(dir) = dialog::input(&tr("New archive"), &tr("Folder to pack:"), "/home/Documents") else { return };
        let dir = dir.trim_end_matches('/').to_string();
        let name = dir.rsplit('/').next().unwrap_or("archive").to_string();
        let parent = match dir.rfind('/') {
            Some(0) | None => "/home".to_string(),
            Some(i) => dir[..i].to_string(),
        };
        let out = ops::fresh(&parent, &format!("{name}.zip"));
        match ops::create(&dir, &out) {
            Ok(n) => {
                self.set_status(format!("{} {} ({} {})", tr("Created"), out, n, tr("files")), false);
                self.load(&out);
            }
            Err(e) => self.set_status(format!("{}: {e}", tr("Cannot create the archive")), true),
        }
    }

    fn event(&mut self, win: &mut Window, e: &Event) -> bool {
        let dbl = win.is_double_click(e);
        let have = self.path.is_some();
        self.extract_all.enabled = have;
        self.extract_one.enabled = have && self.list.selected.is_some_and(|i| self.entries.get(i).is_some_and(|x| !x.is_dir));
        if let ListEvent::Activated(i) = self.list.event(e, dbl)
            && self.entries.get(i).is_some_and(|x| !x.is_dir)
        {
            self.extract(win, Some(i));
        }
        if self.open.event(e) || ui::is_ctrl(e, b'o') {
            if let Some(p) = dialog::open_file(&tr("Open archive"), "/home", &["zip", "tar", "gz", "tgz"]) {
                self.load(&p);
            }
        }
        if self.extract_all.event(e) && self.extract_all.enabled {
            self.extract(win, None);
        }
        if self.extract_one.event(e) && self.extract_one.enabled {
            let sel = self.list.selected;
            self.extract(win, sel);
        }
        if self.create.event(e) {
            self.create();
        }
        !(e.kind == ev::KEY_DOWN && e.code == key::ESCAPE)
    }

    fn draw(&mut self, win: &mut Window) {
        let t = win.theme;
        let (w, h) = (win.width, win.height);
        self.create.rect.x = w - 16 - self.create.rect.w;
        let mut c = win.canvas();
        c.clear(t.bg);
        self.open.draw(&mut c, &t);
        self.extract_all.draw(&mut c, &t);
        self.extract_one.draw(&mut c, &t);
        self.create.draw(&mut c, &t);
        let title = match &self.path {
            Some(p) => p.rsplit('/').next().unwrap_or(p).to_string(),
            None => tr("No archive open"),
        };
        ui::text_styled(&mut c, 16, 64, &title, 17.0, Style::Bold, t.text);
        ui::text(&mut c, 16, 88, self.path.as_deref().unwrap_or(""), t.text2);
        self.list.rect = Rect::new(16, 110, w - 32, h - 110 - 44);
        self.list.draw(&mut c, &t);
        if self.entries.is_empty() && self.path.is_some() {
            ui::text(&mut c, 32, 130, &tr("The archive is empty."), t.text2);
        }
        ui::text(&mut c, 16, h - 32, &self.status, if self.error { t.danger } else { t.text2 });
    }
}

/// Command-line use; returns the exit code.
fn cli(args: &[String]) -> i32 {
    let arg = |i: usize| args.get(i).map(|s| s.as_str());
    match arg(0) {
        Some("--list") => {
            let Some(f) = arg(1) else { return usage() };
            match ops::read(f).and_then(|d| archive::open(&d, f, ops::limits()).map(|o| o.entries().to_vec()).map_err(|e| e.to_string())) {
                Ok(list) => {
                    for e in &list {
                        rt::println!("{}\t{}{}", e.size, e.name, if e.is_dir { "/" } else { "" });
                    }
                    log(&format!("listed {} entries of {f}", list.len()));
                    0
                }
                Err(e) => {
                    rt::println!("archives: {e}");
                    log(&format!("refused {f}: {e}"));
                    1
                }
            }
        }
        Some("--extract") => {
            let Some(f) = arg(1) else { return usage() };
            match ops::extract(f, arg(2), None, &mut |_, _| {}) {
                Ok(x) => {
                    rt::println!("archives: {} files to {}", x.files, x.dir);
                    log(&format!("extracted {} files to {} ({} skipped)", x.files, x.dir, x.skipped));
                    0
                }
                Err(e) => {
                    rt::println!("archives: {e}");
                    log(&format!("refused {f}: {e}"));
                    1
                }
            }
        }
        Some("--create") => {
            let (Some(out), Some(dir)) = (arg(1), arg(2)) else { return usage() };
            match ops::create(dir, out) {
                Ok(n) => {
                    rt::println!("archives: {n} files in {out}");
                    log(&format!("created {out} with {n} files"));
                    0
                }
                Err(e) => {
                    rt::println!("archives: {e}");
                    log(&format!("refused to create {out}: {e}"));
                    1
                }
            }
        }
        _ => usage(),
    }
}

fn usage() -> i32 {
    rt::println!("usage: archives [FILE] | --list FILE | --extract FILE [DIR] | --create OUT.zip|.tar|.tar.gz FOLDER");
    2
}

fn main() -> i32 {
    let args = rt::args();
    if args.first().is_some_and(|a| a.starts_with("--")) {
        return cli(&args);
    }
    let mut win = Window::resizable(&tr("Archives"), 760, 520);
    let mut app = App::new(win.width, win.height);
    if let Some(p) = args.first() {
        app.load(p);
    }
    ui::App::run(&mut win, |win, e| {
        if !app.event(win, e) {
            return false;
        }
        app.draw(win);
        true
    })
}
