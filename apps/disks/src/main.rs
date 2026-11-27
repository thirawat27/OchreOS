//! Disks: every disk the system found (size, model, removable, the one the
//! system started from) and every mounted volume, with a read-only check
//! of a volume. Repairs are in Repair & Recovery.
//!
//! From a terminal: `disks --list`, `disks --check MOUNTPOINT`.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use abi::{Event, Rect};
use ui::{Button, Icon, ListEvent, ListItem, ListView, Style, Window, dialog, tr};

rt::entry!(main);

fn log(s: &str) {
    rt::log(&format!("disks: {s}"));
}

/// (mount point, source, file system) from the kernel's list.
fn mounts() -> Vec<(String, String, String)> {
    rt::fs::mounts()
        .lines()
        .filter_map(|l| {
            let mut f = l.split(' ');
            Some((f.next()?.to_string(), f.next()?.to_string(), f.next().unwrap_or("").to_string()))
        })
        .collect()
}

fn disk_line(d: &rt::Disk) -> (String, String) {
    let mut tags = Vec::new();
    if d.has(abi::disk::BOOT) {
        tags.push(tr("system disk"));
    }
    if d.has(abi::disk::REMOVABLE) {
        tags.push(tr("removable"));
    }
    if d.has(abi::disk::MOUNTED) {
        tags.push(tr("in use"));
    }
    let detail = if d.model.is_empty() { dialog::human_size(d.bytes()) } else { format!("{} · {}", dialog::human_size(d.bytes()), d.model) };
    (detail, tags.join(", "))
}

/// A read-only check: (ok, summary with the space used). The report's
/// `summary` line has `key=value` fields (see `abi::disk_check`).
fn check(path: &str) -> (bool, String) {
    match rt::disk_check(path, 0) {
        Ok(report) => {
            let field = |k: &str| -> Option<u64> {
                report.lines().find(|l| l.starts_with("summary"))?.split('\t').find_map(|f| f.strip_prefix(k)?.strip_prefix('=')?.parse().ok())
            };
            let problems = field("problems").unwrap_or(0);
            let space = match (field("clusters"), field("free"), field("cluster_size")) {
                (Some(c), Some(f), Some(sz)) => format!("{} {} {}", dialog::human_size(c.saturating_sub(f) * sz), tr("used of"), dialog::human_size(c * sz)),
                _ => String::new(),
            };
            if problems == 0 {
                (true, format!("{path}: {}; {space}", tr("no problems found")))
            } else {
                (false, format!("{path}: {problems} {}", tr("problems; repair them in Repair & Recovery")))
            }
        }
        Err(e) => (false, format!("{path}: {} ({})", tr("cannot be checked"), abi::err::name(e))),
    }
}

struct App {
    disks: ListView,
    vols: ListView,
    mounts: Vec<(String, String, String)>,
    check: Button,
    refresh: Button,
    recovery: Button,
    msg: String,
}

impl App {
    fn new() -> App {
        let mut a = App {
            disks: ListView::new(Rect::new(16, 50, 728, 170)),
            vols: ListView::new(Rect::new(16, 270, 728, 170)),
            mounts: Vec::new(),
            check: Button::new(16, 452, 160, 36, &tr("Check volume")).primary(),
            refresh: Button::new(184, 452, 120, 36, &tr("Refresh")).with_icon(Icon::Refresh),
            recovery: Button::new(560, 452, 184, 36, &tr("Repair & Recovery")),
            msg: String::new(),
        };
        a.disks.cols = (220, 220);
        a.vols.cols = (220, 220);
        a.reload();
        a
    }

    fn reload(&mut self) {
        self.disks.items = rt::disks()
            .iter()
            .map(|d| {
                let mut it = ListItem::new(&d.name);
                it.icon = Some(if d.has(abi::disk::REMOVABLE) { Icon::Usb } else { Icon::Disk });
                (it.detail, it.extra) = disk_line(d);
                it
            })
            .collect();
        self.mounts = mounts();
        self.vols.items = self
            .mounts
            .iter()
            .map(|(m, src, fs)| {
                let mut it = ListItem::new(m);
                it.icon = Some(Icon::Folder);
                it.detail = fs.clone();
                it.extra = src.clone();
                it
            })
            .collect();
        log(&format!("{} disks, {} volumes", self.disks.items.len(), self.mounts.len()));
    }

    fn event(&mut self, win: &mut Window, e: &Event) {
        let dbl = win.is_double_click(e);
        self.disks.event(e, dbl);
        let activated = matches!(self.vols.event(e, dbl), ListEvent::Activated(_));
        self.check.enabled = self.vols.selected.is_some();
        if (self.check.event(e) || activated) && self.check.enabled {
            let path = self.mounts[self.vols.selected.unwrap_or(0)].0.clone();
            self.msg = tr("Checking…");
            let (_, s) = check(&path);
            log(&s);
            self.msg = s;
        }
        if self.refresh.event(e) {
            self.reload();
        }
        if self.recovery.event(e) {
            let _ = rt::proc::spawn("recovery", &[]);
        }
    }

    fn draw(&mut self, win: &mut Window) {
        let t = win.theme;
        let h = win.height;
        let mut c = win.canvas();
        c.clear(t.bg);
        ui::text_styled(&mut c, 16, 20, &tr("Disks"), 17.0, Style::Bold, t.text);
        self.disks.draw(&mut c, &t);
        ui::text_styled(&mut c, 16, 240, &tr("Volumes"), 17.0, Style::Bold, t.text);
        self.vols.draw(&mut c, &t);
        self.check.draw(&mut c, &t);
        self.refresh.draw(&mut c, &t);
        self.recovery.draw(&mut c, &t);
        ui::text(&mut c, 16, h - 32, &self.msg, t.text2);
    }
}

fn main() -> i32 {
    let args = rt::args();
    match args.first().map(|s| s.as_str()) {
        Some("--list") => {
            for d in rt::disks() {
                let (detail, tags) = disk_line(&d);
                rt::println!("{}\t{}\t{}", d.name, detail, tags);
            }
            for (m, src, fs) in mounts() {
                rt::println!("{m}\t{fs}\t{src}");
            }
            log("listed");
            return 0;
        }
        Some("--check") => {
            let p = args.get(1).cloned().unwrap_or_default();
            if !mounts().iter().any(|m| m.0 == p) {
                rt::println!("disks: {p:?} is not a mounted volume");
                log(&format!("refused to check {p:?}: not a mounted volume"));
                return 1;
            }
            let (ok, s) = check(&p);
            rt::println!("{s}");
            log(&s);
            return if ok { 0 } else { 1 };
        }
        _ => {}
    }
    let mut win = Window::new(&tr("Disks"), 760, 530);
    let mut app = App::new();
    ui::App::run(&mut win, |win, e| {
        app.event(win, e);
        app.draw(win);
        win.invalidate_all();
        true
    })
}
