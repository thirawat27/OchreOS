//! Help: short pages about using Ochre (from /sys/help/en.txt or th.txt,
//! one `# Title` per page), with a search across all pages.
//!
//! From a terminal: `manual --search WORD` prints the titles of the pages
//! that contain WORD.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use abi::{Event, Rect, ev};
use ui::{Icon, NavList, Style, TextBox, Window, tr};

rt::entry!(main);

struct Page {
    title: String,
    body: String,
}

fn pages() -> Vec<Page> {
    let file = if ui::lang() == 1 { "/sys/help/th.txt" } else { "/sys/help/en.txt" };
    let text = rt::fs::read_to_string(file).unwrap_or_default();
    let mut v: Vec<Page> = Vec::new();
    for line in text.lines() {
        if let Some(t) = line.strip_prefix("# ") {
            v.push(Page { title: t.trim().to_string(), body: String::new() });
        } else if let Some(p) = v.last_mut() {
            p.body.push_str(line);
            p.body.push('\n');
        }
    }
    v
}

fn matches(p: &Page, q: &str) -> bool {
    let q = q.to_lowercase();
    q.is_empty() || p.title.to_lowercase().contains(&q) || p.body.to_lowercase().contains(&q)
}

struct App {
    pages: Vec<Page>,
    shown: Vec<usize>,
    nav: NavList,
    search: TextBox,
    scroll: i32,
}

impl App {
    fn refilter(&mut self) {
        let q = self.search.text().trim().to_string();
        self.shown = (0..self.pages.len()).filter(|&i| matches(&self.pages[i], &q)).collect();
        self.nav.items = self.shown.iter().map(|&i| (Icon::Document, self.pages[i].title.clone())).collect();
        self.nav.selected = 0;
        self.scroll = 0;
    }

    fn event(&mut self, e: &Event) {
        if self.search.event(e) {
            self.refilter();
        }
        if self.nav.event(e) {
            self.scroll = 0;
        }
        if e.kind == ev::WHEEL {
            self.scroll = (self.scroll + e.code as i32 * 40).max(0);
        }
    }

    fn draw(&mut self, win: &mut Window) {
        let t = win.theme;
        let (w, h) = (win.width, win.height);
        let mut c = win.canvas();
        c.clear(t.bg);
        if self.search.text().is_empty() {
            ui::text(&mut c, 24, 22, &tr("Search help"), t.text2);
        }
        self.search.draw(&mut c, &t);
        self.nav.rect.h = h - 70;
        self.nav.draw(&mut c, &t);
        let x = 260;
        let Some(&i) = self.shown.get(self.nav.selected) else {
            ui::text(&mut c, x, 30, &tr("No page matches the search."), t.text2);
            return;
        };
        let p = &self.pages[i];
        let mut y = 24 - self.scroll;
        ui::text_styled(&mut c, x, y, &p.title, 22.0, Style::Bold, t.text);
        y += 44;
        let f = ui::fonts();
        let lh = f.line_height(15.0) + 2;
        let width = w - x - 24;
        for para in p.body.split('\n').filter(|l| !l.trim().is_empty()) {
            for (a, b) in f.wrap(para, 15.0, Style::Regular, width, ui::dict()) {
                if y > -lh && y < h {
                    f.draw(&mut c, x, y, &para[a..b], 15.0, Style::Regular, t.text);
                }
                y += lh;
            }
            y += 10;
        }
    }
}

fn main() -> i32 {
    let args = rt::args();
    if args.first().map(|s| s.as_str()) == Some("--search") {
        let q = args.get(1).cloned().unwrap_or_default();
        if q.trim().is_empty() || q.chars().count() > 100 {
            rt::println!("manual: give a word to search for");
            rt::log("manual: refused an empty search");
            return 2;
        }
        let ps = pages();
        let found: Vec<&str> = ps.iter().filter(|p| matches(p, &q)).map(|p| p.title.as_str()).collect();
        for t in &found {
            rt::println!("{t}");
        }
        rt::log(&format!("manual: {} of {} pages match {:?}", found.len(), ps.len(), q));
        return 0;
    }
    let mut win = Window::resizable(&tr("Help"), 900, 600);
    let mut app =
        App { pages: pages(), shown: Vec::new(), nav: NavList::new(Rect::new(12, 64, 232, 520), Vec::new()), search: TextBox::new(12, 14, 232, 36), scroll: 0 };
    app.refilter();
    if app.pages.is_empty() {
        rt::log("manual: no help pages found");
    }
    ui::App::run(&mut win, |win, e| {
        app.event(e);
        app.draw(win);
        win.invalidate_all();
        true
    })
}
