//! System Log: the kernel log (what `dmesg` shows) and the crash reports in
//! /home/logs, with a filter, automatic refresh and saving to a file.
//!
//! From a terminal: `logs --grep TEXT` prints the kernel log lines that
//! contain TEXT and how many there were.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use abi::{Event, Rect, ev, key};
use ui::{Button, Icon, Segmented, Style, TextBox, Toggle, Window, color, tr};

rt::entry!(main);

const MAX_FILTER: usize = 100;

fn crash_reports() -> Vec<(String, String)> {
    let mut list: Vec<String> = rt::fs::read_dir("/home/logs").unwrap_or_default().iter().filter(|e| e.is_dir == 0).map(|e| e.name().to_string()).collect();
    list.sort();
    list.reverse();
    list.into_iter().take(50).map(|n| (n.clone(), rt::fs::read_to_string(&rt::fs::join("/home/logs", &n)).unwrap_or_default())).collect()
}

struct App {
    tabs: Segmented,
    filter: TextBox,
    refresh: Button,
    save: Button,
    auto: Toggle,
    lines: Vec<String>,
    scroll: i32,
    msg: String,
    pick: usize,
}

impl App {
    fn new() -> App {
        App {
            tabs: Segmented::new(Rect::new(16, 14, 300, 34), &[&tr("Kernel log"), &tr("Crash reports")], 0),
            filter: TextBox::new(330, 14, 240, 34),
            refresh: Button::new(580, 14, 110, 34, &tr("Refresh")).with_icon(Icon::Refresh),
            save: Button::new(698, 14, 110, 34, &tr("Save…")),
            auto: Toggle::new(16, 56, &tr("Refresh automatically"), true),
            lines: Vec::new(),
            scroll: 0,
            msg: String::new(),
            pick: 0,
        }
    }

    fn source(&self) -> String {
        if self.tabs.selected == 0 {
            rt::dmesg()
        } else {
            let reports = crash_reports();
            if reports.is_empty() {
                return tr("No crash reports. Programs that stop working leave one here.");
            }
            let (name, body) = &reports[self.pick.min(reports.len() - 1)];
            let mut s = format!("{} ({} {} {})\n\n", name, reports.len(), tr("reports;"), tr("Up/Down picks"));
            s.push_str(body);
            s
        }
    }

    fn reload(&mut self) {
        let needle = self.filter.text().to_lowercase();
        let at_end = self.scroll >= self.max_scroll() - 1;
        self.lines = self.source().lines().filter(|l| needle.is_empty() || l.to_lowercase().contains(&needle)).map(|l| l.to_string()).collect();
        if at_end {
            self.scroll = self.max_scroll();
        }
        self.scroll = self.scroll.clamp(0, self.max_scroll());
    }

    fn rows(&self) -> i32 {
        26
    }

    fn max_scroll(&self) -> i32 {
        (self.lines.len() as i32 - self.rows()).max(0)
    }

    fn event(&mut self, e: &Event) {
        if self.tabs.event(e) {
            self.scroll = i32::MAX;
            self.reload();
        }
        if self.filter.event(e) {
            if self.filter.text().chars().count() > MAX_FILTER {
                let t: String = self.filter.text().chars().take(MAX_FILTER).collect();
                self.filter.buf.set(&t);
            }
            self.reload();
        }
        self.auto.event(e);
        if self.refresh.event(e) {
            self.reload();
        }
        if self.save.event(e) {
            let (y, mo, d, h, mi, s) = rt::time::civil(rt::time::local_secs());
            let _ = rt::fs::mkdir("/home/Documents");
            let path = format!("/home/Documents/System log {y}-{mo:02}-{d:02} {h:02}{mi:02}{s:02}.txt");
            let body = self.lines.join("\n");
            self.msg = match rt::fs::write(&path, body.as_bytes()) {
                Ok(()) => format!("{} {path}", tr("Saved to")),
                Err(x) => format!("{}: {}", tr("Cannot save"), abi::err::name(x)),
            };
            rt::log(&format!("logs: {}", self.msg));
        }
        match e.kind {
            ev::WHEEL => self.scroll = (self.scroll + e.code as i32 * 3).clamp(0, self.max_scroll()),
            ev::KEY_DOWN if self.tabs.selected == 1 && (e.code == key::UP || e.code == key::DOWN) => {
                self.pick = if e.code == key::UP { self.pick.saturating_sub(1) } else { self.pick + 1 };
                self.reload();
            }
            ev::KEY_DOWN if e.code == key::PAGEUP => self.scroll = (self.scroll - self.rows()).max(0),
            ev::KEY_DOWN if e.code == key::PAGEDOWN => self.scroll = (self.scroll + self.rows()).min(self.max_scroll()),
            ev::KEY_DOWN if e.code == key::HOME => self.scroll = 0,
            ev::KEY_DOWN if e.code == key::END => self.scroll = self.max_scroll(),
            ev::TIMER if self.auto.on && self.tabs.selected == 0 => self.reload(),
            _ => {}
        }
    }

    fn draw(&mut self, win: &mut Window) {
        let t = win.theme;
        let (w, h) = (win.width, win.height);
        let mut c = win.canvas();
        c.clear(t.bg);
        self.tabs.draw(&mut c, &t);
        if self.filter.text().is_empty() {
            ui::text(&mut c, 340, 22, &tr("Filter"), t.text2);
        }
        self.filter.draw(&mut c, &t);
        self.refresh.draw(&mut c, &t);
        self.save.draw(&mut c, &t);
        self.auto.draw(&mut c, &t);
        ui::text(&mut c, 280, 60, &format!("{} {}", self.lines.len(), tr("lines")), t.text2);
        let area = Rect::new(16, 92, w - 32, h - 92 - 36);
        c.round_rect(area, 8, t.surface);
        let lh = 19;
        let rows = (area.h - 12) / lh;
        for (i, l) in self.lines.iter().skip(self.scroll.max(0) as usize).take(rows as usize).enumerate() {
            let col = if l.contains("panic") || l.contains("FAIL") || l.contains("killed") || l.contains("error") { t.danger } else { t.text };
            ui::fonts().draw(&mut c, area.x + 10, area.y + 6 + i as i32 * lh, l, 12.5, Style::Mono, col);
        }
        ui::text(&mut c, 16, h - 28, &self.msg, t.text2);
        let _ = color::BLACK;
    }
}

fn main() -> i32 {
    let args = rt::args();
    if args.first().map(|s| s.as_str()) == Some("--grep") {
        let needle = args.get(1).cloned().unwrap_or_default();
        if needle.is_empty() || needle.chars().count() > MAX_FILTER {
            rt::println!("logs: give a text of 1 to {MAX_FILTER} characters");
            rt::log("logs: refused an empty or over-long filter");
            return 2;
        }
        let log = rt::dmesg();
        let found: Vec<&str> = log.lines().filter(|l| l.contains(needle.as_str()) && !l.contains("logs: ")).collect();
        for l in &found {
            rt::println!("{l}");
        }
        rt::log(&format!("logs: {} lines contain {:?}", found.len(), needle));
        return 0;
    }
    let mut win = Window::resizable(&tr("System Log"), 900, 620);
    let mut app = App::new();
    app.scroll = i32::MAX;
    app.reload();
    rt::win::timer_set(1, 2000);
    ui::App::run(&mut win, |win, e| {
        app.event(e);
        app.draw(win);
        win.invalidate_all();
        true
    })
}
