//! App Store: browse the packages the sources offer, install, update,
//! open and remove them. Every index must carry a signature from a key in
//! /sys/pkg/keys and every package must match the SHA-256 its index gives
//! (see ops.rs and libs/pkg). `store NAME` opens with NAME selected.
#![no_std]
#![no_main]

extern crate alloc;

#[allow(dead_code)] // shared with `pkg`, which uses all of it
mod ops;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use abi::{Event, Rect, ev, key};
use ui::{Button, Icon, ListEvent, ListItem, ListView, Segmented, Style, TextBox, Window, tr};

rt::entry!(main);

const LIST_W: i32 = 380;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Discover,
    Installed,
    Updates,
}

/// One row: what the sources offer and/or what is installed.
struct Row {
    name: String,
    available: Option<ops::Available>,
    installed: Option<pkg::Version>,
    /// For installed packages no source offers any more.
    manifest: pkg::Manifest,
}

struct App {
    cat: ops::Catalog,
    inst: Vec<ops::Installed>,
    rows: Vec<Row>,
    tab: Segmented,
    search: TextBox,
    list: ListView,
    refresh: Button,
    action: Button,
    remove: Button,
    open: Button,
    status: String,
    error: bool,
}

fn lang() -> &'static str {
    if ui::lang() == 1 { "th" } else { "en" }
}

fn category_name(c: &str) -> String {
    tr(match c {
        "games" => "Games",
        "utilities" => "Utilities",
        "education" => "Education",
        "graphics" => "Graphics",
        "office" => "Office",
        "development" => "Development",
        _ => "Other",
    })
}

impl App {
    fn new(w: i32, h: i32) -> App {
        let tabs = [tr("Discover"), tr("Installed"), tr("Updates")];
        let refs: Vec<&str> = tabs.iter().map(|s| s.as_str()).collect();
        App {
            cat: ops::Catalog { items: Vec::new(), errors: Vec::new() },
            inst: Vec::new(),
            rows: Vec::new(),
            tab: Segmented::new(Rect::new(16, 64, LIST_W - 16, 34), &refs, 0),
            search: TextBox::new(w - 16 - 260 - 130, 14, 260, 34).with_placeholder(&tr("Search apps")),
            list: ListView::new(Rect::new(16, 110, LIST_W - 16, h - 110 - 44)),
            refresh: Button::new(w - 16 - 120, 14, 120, 34, &tr("Refresh")).with_icon(Icon::Refresh),
            action: Button::new(0, 0, 150, 38, &tr("Install")).primary(),
            remove: Button::new(0, 0, 120, 38, &tr("Remove")),
            open: Button::new(0, 0, 120, 38, &tr("Open")),
            status: String::new(),
            error: false,
        }
    }

    fn tab(&self) -> Tab {
        match self.tab.selected {
            1 => Tab::Installed,
            2 => Tab::Updates,
            _ => Tab::Discover,
        }
    }

    fn reload(&mut self, win: &mut Window) {
        self.status = tr("Reading the sources…");
        self.error = false;
        self.draw(win);
        win.present();
        self.cat = ops::catalog();
        self.inst = ops::installed();
        if let Some((s, e)) = self.cat.errors.first() {
            self.set_status(format!("{} {s}: {e}", tr("A source was not used:")), true);
        } else {
            self.set_status(format!("{} {}", self.cat.items.len(), tr("apps available")), false);
        }
        self.rebuild();
    }

    fn set_status(&mut self, s: String, error: bool) {
        ops::log(&format!("store: {s}"));
        self.status = s;
        self.error = error;
    }

    /// The rows of the current tab and search.
    fn rebuild(&mut self) {
        let keep = self.selected().map(|r| r.name.clone());
        let words: Vec<String> = self.search.text().split_whitespace().map(|w| w.to_lowercase()).collect();
        let mut rows: Vec<Row> = Vec::new();
        for a in &self.cat.items {
            let m = &a.entry.manifest;
            rows.push(Row { name: m.name.clone(), available: Some(a.clone()), installed: None, manifest: m.clone() });
        }
        for i in &self.inst {
            match rows.iter_mut().find(|r| r.name == i.manifest.name) {
                Some(r) => r.installed = Some(i.manifest.version.clone()),
                None => {
                    rows.push(Row { name: i.manifest.name.clone(), available: None, installed: Some(i.manifest.version.clone()), manifest: i.manifest.clone() })
                }
            }
        }
        let tab = self.tab();
        rows.retain(|r| match tab {
            Tab::Discover => true,
            Tab::Installed => r.installed.is_some(),
            Tab::Updates => r.installed.as_ref().is_some_and(|v| r.available.as_ref().is_some_and(|a| a.entry.manifest.version > *v)),
        });
        rows.retain(|r| {
            let m = &r.manifest;
            let hay = format!("{} {} {} {}", m.name, m.title, m.summary, m.title_th.as_deref().unwrap_or("")).to_lowercase();
            words.iter().all(|w| hay.contains(w.as_str()))
        });
        self.list.items = rows
            .iter()
            .map(|r| {
                let mut it = ListItem::new(r.manifest.title_in(lang()));
                it.icon = Some(ui::icons::for_app(&r.name));
                it.detail = match (&r.installed, &r.available) {
                    (Some(v), Some(a)) if a.entry.manifest.version > *v => tr("Update"),
                    (Some(_), _) => tr("Installed"),
                    _ => category_name(&r.manifest.category),
                };
                it
            })
            .collect();
        self.list.cols = (LIST_W - 130, 0);
        self.rows = rows;
        self.list.selected = keep.and_then(|k| self.rows.iter().position(|r| r.name == k)).or(if self.rows.is_empty() { None } else { Some(0) });
    }

    fn selected(&self) -> Option<&Row> {
        self.list.selected.and_then(|i| self.rows.get(i))
    }

    fn select(&mut self, name: &str) {
        if let Some(i) = self.rows.iter().position(|r| r.name == name) {
            self.list.selected = Some(i);
            self.list.ensure_visible(i);
        }
    }

    fn do_action(&mut self, win: &mut Window) {
        let Some(r) = self.selected() else { return };
        let Some(a) = r.available.clone() else { return };
        let name = r.manifest.title_in(lang()).to_string();
        self.status = format!("{} {}…", tr("Installing"), name);
        self.draw(win);
        win.present();
        match ops::install(&a, false) {
            Ok(_) => {
                let _ = rt::win::notify(&tr("App installed"), &format!("{} {}", name, tr("is ready in Start.")), &a.entry.manifest.name);
                self.set_status(format!("{} {} {}", name, a.entry.manifest.version, tr("is installed.")), false)
            }
            Err(e) => self.set_status(format!("{}: {e}", tr("Cannot install")), true),
        }
        self.inst = ops::installed();
        self.rebuild();
    }

    fn do_remove(&mut self) {
        let Some(r) = self.selected() else { return };
        let (name, title) = (r.name.clone(), r.manifest.title_in(lang()).to_string());
        if !ui::dialog::confirm(&tr("Remove app"), &format!("{} {}?", tr("Remove"), title)) {
            return;
        }
        match ops::remove(&name) {
            Ok(_) => self.set_status(format!("{} {}", title, tr("was removed.")), false),
            Err(e) => self.set_status(format!("{}: {e}", tr("Cannot remove")), true),
        }
        self.inst = ops::installed();
        self.rebuild();
    }

    fn event(&mut self, win: &mut Window, e: &Event) -> bool {
        let dbl = win.is_double_click(e);
        if self.tab.event(e) {
            self.rebuild();
        }
        if self.search.event(e) {
            self.rebuild();
        }
        if let ListEvent::Activated(_) = self.list.event(e, dbl)
            && self.selected().is_some_and(|r| r.installed.is_none())
        {
            self.do_action(win);
        }
        if self.refresh.event(e) || (e.kind == ev::KEY_DOWN && e.code == key::F1 + 4) {
            self.reload(win);
        }
        if self.action.event(e) && self.action.enabled {
            self.do_action(win);
        }
        if self.remove.event(e) && self.remove.enabled {
            self.do_remove();
        }
        if self.open.event(e)
            && self.open.enabled
            && let Some(r) = self.selected()
        {
            let name = r.name.clone();
            if let Err(x) = rt::proc::spawn(&name, &[]) {
                self.set_status(format!("{} {name}: {}", tr("Cannot start"), abi::err::name(x)), true);
            }
        }
        !(e.kind == ev::KEY_DOWN && e.code == key::ESCAPE && !self.search.focused)
    }

    fn draw(&mut self, win: &mut Window) {
        let t = win.theme;
        let (w, h) = (win.width, win.height);
        self.refresh.rect.x = w - 16 - self.refresh.rect.w;
        self.search.rect.x = self.refresh.rect.x - 12 - self.search.rect.w;
        self.list.rect = Rect::new(16, 110, LIST_W - 16, h - 110 - 44);
        let mut c = win.canvas();
        c.clear(t.bg);
        ui::icons::draw(&mut c, Icon::Store, 16, 12, 40);
        ui::text_styled(&mut c, 66, 20, &tr("App Store"), 20.0, Style::Bold, t.text);
        self.search.draw(&mut c, &t);
        self.refresh.draw(&mut c, &t);
        self.tab.draw(&mut c, &t);
        self.list.draw(&mut c, &t);
        if self.rows.is_empty() {
            let msg = match self.tab() {
                Tab::Updates => tr("Everything is up to date."),
                Tab::Installed => tr("No apps from the App Store are installed."),
                Tab::Discover => tr("No apps found."),
            };
            ui::text(&mut c, 32, 130, &msg, t.text2);
        }
        // Details of the selected app.
        let d = Rect::new(LIST_W + 16, 64, w - LIST_W - 32, h - 64 - 44);
        ui::card(&mut c, &t, d, None);
        let row = self.list.selected.and_then(|i| self.rows.get(i));
        self.action.enabled = false;
        self.remove.enabled = false;
        self.open.enabled = false;
        if let Some(r) = row {
            let m = &r.manifest;
            ui::icons::draw(&mut c, ui::icons::for_app(&r.name), d.x + 24, d.y + 24, 96);
            ui::text_styled(&mut c, d.x + 140, d.y + 34, m.title_in(lang()), 22.0, Style::Bold, t.text);
            ui::text(&mut c, d.x + 140, d.y + 68, &category_name(&m.category), t.text2);
            let version = match (&r.installed, &r.available) {
                (Some(v), Some(a)) if a.entry.manifest.version > *v => format!("{} {v} → {}", tr("Version"), a.entry.manifest.version),
                (Some(v), _) => format!("{} {v} · {}", tr("Version"), tr("Installed")),
                (None, Some(a)) => format!("{} {}", tr("Version"), a.entry.manifest.version),
                _ => String::new(),
            };
            ui::text(&mut c, d.x + 140, d.y + 92, &version, t.text2);
            // Buttons under the title.
            let by = d.y + 140;
            let mut bx = d.x + 24;
            let update = r.installed.as_ref().is_some_and(|v| r.available.as_ref().is_some_and(|a| a.entry.manifest.version > *v));
            if r.installed.is_none() || update {
                self.action.label = if update { tr("Update") } else { tr("Install") };
                self.action.enabled = r.available.is_some();
                self.action.rect.x = bx;
                self.action.rect.y = by;
                self.action.draw(&mut c, &t);
                bx += self.action.rect.w + 12;
            }
            if r.installed.is_some() {
                self.open.enabled = true;
                self.open.rect.x = bx;
                self.open.rect.y = by;
                self.open.draw(&mut c, &t);
                bx += self.open.rect.w + 12;
                self.remove.enabled = true;
                self.remove.rect.x = bx;
                self.remove.rect.y = by;
                self.remove.draw(&mut c, &t);
            }
            let mut y = by + 66;
            ui::text_styled(&mut c, d.x + 24, y, &tr("About this app"), 14.0, Style::Bold, t.text);
            y += 28;
            ui::text(&mut c, d.x + 24, y, m.summary_in(lang()), t.text);
            y += 40;
            if let Some(a) = &r.available {
                for (k, v) in [
                    (tr("Size"), ops::size_text(a.entry.size)),
                    (tr("Source"), if a.source == ops::BUILTIN { a.origin.clone() } else { format!("{} ({})", a.origin, a.source) }),
                    (tr("Checked"), tr("signed index, SHA-256 of the package")),
                ] {
                    ui::text(&mut c, d.x + 24, y, &k, t.text2);
                    ui::text(&mut c, d.x + 150, y, &v, t.text);
                    y += 26;
                }
            } else {
                ui::text(&mut c, d.x + 24, y, &tr("No source offers this app any more."), t.text2);
            }
        }
        ui::text(&mut c, 16, h - 32, &self.status, if self.error { t.danger } else { t.text2 });
    }
}

fn main() -> i32 {
    let args = rt::args();
    let mut win = Window::resizable(&tr("App Store"), 980, 620);
    let mut app = App::new(win.width, win.height);
    app.reload(&mut win);
    if let Some(n) = args.first() {
        app.select(n);
    }
    app.draw(&mut win);
    win.present();
    ui::App::run(&mut win, |win, e| {
        if !app.event(win, e) {
            return false;
        }
        app.draw(win);
        true
    })
}
