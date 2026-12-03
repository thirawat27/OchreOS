//! Tray flyouts: Quick Settings (appearance toggles, keyboard, network, Do
//! Not Disturb, lock, volume, notifications, power) and a calendar. Both are glass pop-up windows anchored
//! above the tray island.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use abi::{Event, Rect, config, ev, key, win};
use ui::{Icon, Slider, Style, Window, color, tr};

pub enum Panel {
    Quick(Quick),
    Calendar(Calendar),
}

impl Panel {
    pub fn window_id(&self) -> u32 {
        match self {
            Panel::Quick(q) => q.win.id(),
            Panel::Calendar(c) => c.win.id(),
        }
    }
    /// Handle an event for the panel window; false = close it.
    pub fn event(&mut self, e: &Event) -> bool {
        match self {
            Panel::Quick(q) => q.event(e),
            Panel::Calendar(c) => c.event(e),
        }
    }
    pub fn refresh(&mut self) {
        match self {
            Panel::Quick(q) => {
                q.win.theme = ui::theme();
                q.draw()
            }
            Panel::Calendar(c) => {
                c.win.theme = ui::theme();
                c.draw()
            }
        }
    }
}

fn popup(title: &str, anchor: (i32, i32), w: i32, h: i32) -> Window {
    let x = (anchor.0 - w).max(8);
    let y = (anchor.1 - h).max(8);
    Window::with_flags(title, x, y, w, h, win::BORDERLESS | win::POPUP | win::TOPMOST | win::NO_TASKBAR | win::GLASS)
}

fn panel_bg(c: &mut gfx::Canvas, t: &gfx::Theme, w: i32, h: i32) {
    let r = Rect::new(0, 0, w, h);
    c.clear(color::TRANSPARENT);
    c.round_rect(r, 20, color::alpha(t.bg, if t.dark { 196 } else { 212 }));
    c.round_rect_outline(r, 20, t.glass_edge);
}

// ---- Quick Settings ----------------------------------------------------------------------

const QW: i32 = 360;
const QH: i32 = 600;
/// Top of the volume row (below three rows of tiles).
const VOL_Y: i32 = 254;
/// Top of the notifications section.
const NOTES_Y: i32 = 330;
/// Notifications listed (the newest).
const NOTES_SHOWN: usize = 3;

#[derive(Clone, Copy, PartialEq)]
enum Tile {
    Dark,
    Effects,
    Thai,
    Network,
    Quiet,
    Lock,
}

const TILES: [Tile; 6] = [Tile::Dark, Tile::Effects, Tile::Thai, Tile::Network, Tile::Quiet, Tile::Lock];

pub struct Quick {
    win: Window,
    volume: Slider,
    hover: Option<usize>,
    hover_btn: Option<usize>,
    notes: Vec<rt::win::Notification>,
    hover_note: Option<usize>,
}

fn note_rect(i: usize) -> Rect {
    Rect::new(16, NOTES_Y + 32 + i as i32 * 58, QW - 32, 52)
}

fn clear_rect() -> Rect {
    Rect::new(QW - 16 - 90, NOTES_Y - 4, 90, 26)
}

fn tile_rect(i: usize) -> Rect {
    let w = (QW - 16 * 2 - 12) / 2;
    Rect::new(16 + (i as i32 % 2) * (w + 12), 16 + (i as i32 / 2) * 76, w, 64)
}

fn footer_btn(i: usize) -> Rect {
    Rect::new(QW - 16 - 40 - i as i32 * 46, QH - 54, 40, 40)
}

impl Quick {
    pub fn open(anchor: (i32, i32)) -> Quick {
        let win = popup(&tr("Quick settings"), anchor, QW, QH);
        let volume = Slider::new(Rect::new(56, VOL_Y, QW - 56 - 64, 28), 0, 100, rt::config_get(config::VOLUME) as i32);
        let mut q = Quick { win, volume, hover: None, hover_btn: None, notes: rt::win::notifications(), hover_note: None };
        q.draw();
        q
    }

    fn tile_state(&self, t: Tile) -> (bool, String, String, Icon) {
        match t {
            Tile::Dark => {
                let on = rt::config_get(config::THEME) & 1 != 0;
                (on, tr("Dark mode"), if on { tr("On") } else { tr("Off") }, Icon::Settings)
            }
            Tile::Effects => {
                let on = rt::config_get(config::EFFECTS) != 0;
                (on, tr("Effects"), if on { tr("On") } else { tr("Off") }, Icon::Cube)
            }
            Tile::Thai => {
                let on = rt::config_get(config::KBD_LAYOUT) == 1;
                (on, tr("Keyboard"), String::from(if on { "ไทย" } else { "English" }), Icon::Document)
            }
            Tile::Network => {
                let n = rt::net::info();
                let on = n.up != 0 && n.has_ip != 0;
                let sub = if on {
                    rt::net::fmt_ip(n.ip)
                } else if n.up != 0 {
                    tr("Connecting…")
                } else {
                    tr("Not connected")
                };
                (on, tr("Ethernet"), sub, Icon::Network)
            }
            Tile::Quiet => {
                let on = rt::config_get(config::DND) == 1;
                (on, tr("Do not disturb"), if on { tr("On") } else { tr("Off") }, Icon::Info)
            }
            Tile::Lock => (false, tr("Lock"), String::from("Win+L"), Icon::Power),
        }
    }

    /// Read the notification list again (it changed).
    pub fn reload_notes(&mut self) {
        self.notes = rt::win::notifications();
        self.hover_note = None;
        self.draw();
    }

    fn draw(&mut self) {
        let t = self.win.theme;
        let tiles: Vec<(bool, String, String, Icon)> = TILES.iter().map(|x| self.tile_state(*x)).collect();
        let mut c = self.win.canvas();
        panel_bg(&mut c, &t, QW, QH);
        for (i, (on, title, sub, icon)) in tiles.iter().enumerate() {
            let r = tile_rect(i);
            let bg = if *on {
                t.accent
            } else if self.hover == Some(i) {
                t.surface_hover
            } else {
                color::alpha(t.surface, if t.dark { 120 } else { 200 })
            };
            c.round_rect(r, 12, bg);
            if !*on {
                c.round_rect_outline(r, 12, t.border);
            }
            let fg = if *on { t.on_accent } else { t.text };
            let fg2 = if *on { color::alpha(t.on_accent, 200) } else { t.text2 };
            // icon in a small circle
            c.circle(r.x + 26, r.y + r.h / 2, 16, color::alpha(if *on { color::WHITE } else { t.text }, if *on { 50 } else { 18 }));
            if ui::icons::is_glyph(*icon) {
                ui::icons::draw_tinted(&mut c, *icon, r.x + 16, r.y + r.h / 2 - 10, 20, fg);
            } else {
                ui::icons::draw(&mut c, *icon, r.x + 16, r.y + r.h / 2 - 10, 20);
            }
            let old = c.clip();
            c.set_clip(Rect::new(r.x + 48, r.y, r.w - 52, r.h).intersect(&old));
            ui::text_styled(&mut c, r.x + 50, r.y + 13, title, 13.0, Style::Bold, fg);
            ui::text(&mut c, r.x + 50, r.y + 34, sub, fg2);
            c.set_clip(old);
        }
        // volume
        ui::icons::draw_tinted(&mut c, Icon::Volume, 18, VOL_Y + 2, 24, t.text);
        self.volume.draw(&mut c, &t);
        let vs = format!("{}", self.volume.value);
        ui::text_styled(&mut c, QW - 16 - ui::measure(&vs), VOL_Y + 6, &vs, 13.0, Style::Bold, t.text);
        let info = rt::audio::info();
        let dev = if info.present != 0 {
            let n = info.driver.iter().position(|&b| b == 0).unwrap_or(info.driver.len());
            String::from_utf8_lossy(&info.driver[..n]).into_owned()
        } else {
            tr("No audio device found")
        };
        ui::text(&mut c, 56, VOL_Y + 36, &dev, t.text2);
        // notifications
        c.hline(16, NOTES_Y - 14, QW - 32, t.border);
        ui::text_styled(&mut c, 18, NOTES_Y, &tr("Notifications"), 13.0, Style::Bold, t.text);
        if self.notes.is_empty() {
            ui::text(&mut c, 18, NOTES_Y + 40, &tr("No notifications"), t.text2);
        } else {
            let cr = clear_rect();
            if self.hover_btn == Some(9) {
                c.round_rect(cr, 8, t.surface_hover);
            }
            ui::text_center(&mut c, cr, &tr("Clear all"), t.accent);
        }
        for (i, n) in self.notes.iter().take(NOTES_SHOWN).enumerate() {
            let r = note_rect(i);
            c.round_rect(r, 12, if self.hover_note == Some(i) { t.surface_hover } else { color::alpha(t.surface, if t.dark { 120 } else { 200 }) });
            ui::icons::draw(&mut c, ui::icons::for_app(&n.app), r.x + 10, r.y + 12, 28);
            let w = r.w - 60;
            ui::text_styled(&mut c, r.x + 48, r.y + 7, &ui::elide(&n.title, w), 13.0, Style::Bold, t.text);
            ui::text(&mut c, r.x + 48, r.y + 27, &ui::elide(n.body.lines().next().unwrap_or(""), w), t.text2);
        }
        if self.notes.len() > NOTES_SHOWN {
            let more = format!("+{} {}", self.notes.len() - NOTES_SHOWN, tr("more"));
            ui::text(&mut c, 18, note_rect(NOTES_SHOWN).y, &more, t.text2);
        }
        // footer
        c.hline(16, QH - 66, QW - 32, t.border);
        let si = rt::sysinfo();
        let up = si.uptime_ms / 1000;
        ui::icons::draw(&mut c, Icon::Logo, 16, QH - 50, 30);
        ui::text_styled(&mut c, 56, QH - 52, "Ochre", 13.0, Style::Bold, t.text);
        ui::text(&mut c, 56, QH - 32, &format!("{} {}:{:02}", tr("Up"), up / 3600, up / 60 % 60), t.text2);
        for (i, icon) in [Icon::Power, Icon::Settings].iter().enumerate() {
            let r = footer_btn(i);
            if self.hover_btn == Some(i) {
                c.round_rect(r, 10, t.surface_hover);
            }
            if ui::icons::is_glyph(*icon) {
                ui::icons::draw_tinted(&mut c, *icon, r.x + 10, r.y + 10, 20, if i == 0 { color::hex(0xd13a3a) } else { t.text });
            } else {
                ui::icons::draw(&mut c, *icon, r.x + 10, r.y + 10, 20);
            }
        }
        self.win.present_all();
    }

    fn event(&mut self, e: &Event) -> bool {
        self.win.track(e);
        match e.kind {
            ev::CLOSE => return false,
            ev::KEY_DOWN if e.code == key::ESCAPE => return false,
            ev::MOUSE_MOVE => {
                self.hover = (0..TILES.len()).find(|&i| tile_rect(i).contains(e.x, e.y));
                self.hover_btn = (0..2).find(|&i| footer_btn(i).contains(e.x, e.y)).or(clear_rect().contains(e.x, e.y).then_some(9));
                self.hover_note = (0..self.notes.len().min(NOTES_SHOWN)).find(|&i| note_rect(i).contains(e.x, e.y));
            }
            ev::MOUSE_LEAVE => {
                self.hover = None;
                self.hover_btn = None;
                self.hover_note = None;
            }
            ev::MOUSE_DOWN => {
                if let Some(i) = (0..TILES.len()).find(|&i| tile_rect(i).contains(e.x, e.y)) {
                    match TILES[i] {
                        Tile::Dark => {
                            let v = rt::config_get(config::THEME) ^ 1;
                            let _ = rt::settings::set("theme", v);
                        }
                        Tile::Effects => {
                            let v = (rt::config_get(config::EFFECTS) == 0) as i64;
                            let _ = rt::settings::set("effects", v);
                        }
                        Tile::Thai => {
                            let v = rt::config_get(config::KBD_LAYOUT) ^ 1;
                            let _ = rt::config_set(config::KBD_LAYOUT, v);
                        }
                        Tile::Network => {
                            let _ = rt::proc::spawn("settings", &["network"]);
                            return false;
                        }
                        Tile::Quiet => {
                            let v = (rt::config_get(config::DND) == 0) as i64;
                            let _ = rt::settings::set("dnd", v);
                        }
                        Tile::Lock => {
                            rt::win::lock_screen();
                            return false;
                        }
                    }
                }
                if !self.notes.is_empty() && clear_rect().contains(e.x, e.y) {
                    rt::win::clear_notifications(0);
                    self.notes.clear();
                }
                // A click on a notification removes it (it has been seen).
                if let Some(i) = (0..self.notes.len().min(NOTES_SHOWN)).find(|&i| note_rect(i).contains(e.x, e.y)) {
                    rt::win::clear_notifications(self.notes[i].id);
                    self.notes.remove(i);
                    self.hover_note = None;
                }
                if footer_btn(0).contains(e.x, e.y) {
                    match ui::dialog::message(&tr("Power"), &tr("What do you want to do?"), Icon::Power, &[&tr("Shut down"), &tr("Restart"), &tr("Cancel")]) {
                        0 => rt::shutdown(),
                        1 => rt::reboot(),
                        _ => {}
                    }
                    return false;
                }
                if footer_btn(1).contains(e.x, e.y) {
                    let _ = rt::proc::spawn("settings", &[]);
                    return false;
                }
            }
            _ => {}
        }
        if self.volume.event(e) {
            let _ = rt::config_set(config::VOLUME, self.volume.value as i64);
        }
        if e.kind == ev::MOUSE_UP && self.volume.rect.contains(e.x, e.y) {
            rt::settings::store("volume", self.volume.value as i64);
        }
        self.draw();
        true
    }
}

// ---- Calendar ----------------------------------------------------------------------------

const CW: i32 = 340;
const CH: i32 = 380;

pub struct Calendar {
    win: Window,
    year: i32,
    month: u32,
    hover: Option<u8>,
}

const MONTHS_EN: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
const MONTHS_TH: [&str; 12] = ["มกราคม", "กุมภาพันธ์", "มีนาคม", "เมษายน", "พฤษภาคม", "มิถุนายน", "กรกฎาคม", "สิงหาคม", "กันยายน", "ตุลาคม", "พฤศจิกายน", "ธันวาคม"];
const DAYS_EN: [&str; 7] = ["Mo", "Tu", "We", "Th", "Fr", "Sa", "Su"];
const DAYS_TH: [&str; 7] = ["จ", "อ", "พ", "พฤ", "ศ", "ส", "อา"];

fn days_in(y: i32, m: u32) -> u32 {
    match m {
        2 if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Day of week, 0 = Monday (Sakamoto's method).
fn weekday(y: i32, m: u32, d: u32) -> u32 {
    let t = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    let y = if m < 3 { y - 1 } else { y };
    let w = (y + y / 4 - y / 100 + y / 400 + t[(m - 1) as usize] + d as i32) % 7; // 0 = Sunday
    ((w + 6) % 7) as u32
}

fn nav_rect(i: u8) -> Rect {
    Rect::new(CW - 16 - 36 - (1 - i as i32) * 40, 96, 36, 32)
}

impl Drop for Calendar {
    fn drop(&mut self) {
        rt::win::timer_set(self.win.id(), 0);
    }
}

impl Calendar {
    pub fn open(anchor: (i32, i32)) -> Calendar {
        let (y, m, _, _, _, _) = rt::time::civil(rt::time::local_secs());
        let win = popup(&tr("Calendar"), anchor, CW, CH);
        let mut c = Calendar { win, year: y, month: m, hover: None };
        rt::win::timer_set(c.win.id(), 1000);
        c.draw();
        c
    }

    fn draw(&mut self) {
        let t = self.win.theme;
        let th = ui::lang() == 1;
        let (ty, tm, td, hh, mi, ss) = rt::time::civil(rt::time::local_secs());
        let mut c = self.win.canvas();
        panel_bg(&mut c, &t, CW, CH);
        // big clock
        ui::text_styled(&mut c, 20, 14, &format!("{:02}:{:02}:{:02}", hh, mi, ss), 30.0, Style::Bold, t.text);
        let wd = weekday(ty, tm, td) as usize;
        let today = if th {
            format!("วัน{} {} {} {}", ["จันทร์", "อังคาร", "พุธ", "พฤหัสบดี", "ศุกร์", "เสาร์", "อาทิตย์"][wd], td, MONTHS_TH[tm as usize - 1], ui::year(ty))
        } else {
            format!("{}, {} {} {}", ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"][wd], td, MONTHS_EN[tm as usize - 1], ty)
        };
        ui::text(&mut c, 22, 60, &today, t.accent);
        c.hline(16, 88, CW - 32, t.border);
        // month header + navigation
        let title = if th {
            format!("{} {}", MONTHS_TH[self.month as usize - 1], ui::year(self.year))
        } else {
            format!("{} {}", MONTHS_EN[self.month as usize - 1], self.year)
        };
        ui::text_styled(&mut c, 20, 102, &title, 14.0, Style::Bold, t.text);
        for i in 0..2u8 {
            let r = nav_rect(i);
            if self.hover == Some(i) {
                c.round_rect(r, 8, t.surface_hover);
            }
            ui::icons::draw_tinted(&mut c, if i == 0 { Icon::Back } else { Icon::Forward }, r.x + 9, r.y + 7, 18, t.text);
        }
        // grid
        let gx = 16;
        let gy = 140;
        let cw = (CW - 32) / 7;
        let rh = 32;
        for (i, d) in (if th { DAYS_TH } else { DAYS_EN }).iter().enumerate() {
            let w = ui::measure(d);
            ui::text(&mut c, gx + i as i32 * cw + (cw - w) / 2, gy, d, t.text2);
        }
        let first = weekday(self.year, self.month, 1) as i32;
        let n = days_in(self.year, self.month) as i32;
        for d in 1..=n {
            let k = first + d - 1;
            let r = Rect::new(gx + (k % 7) * cw + (cw - 30) / 2, gy + 26 + (k / 7) * (rh + 2), 30, 30);
            let is_today = self.year == ty && self.month == tm && d as u32 == td;
            if is_today {
                c.circle(r.x + 15, r.y + 15, 15, t.accent);
            }
            let s = format!("{}", d);
            let w = ui::measure(&s);
            let col = if is_today {
                t.on_accent
            } else if k % 7 >= 5 {
                t.text2
            } else {
                t.text
            };
            ui::text(&mut c, r.x + (30 - w) / 2, r.y + (30 - ui::line_height()) / 2, &s, col);
        }
        self.win.present_all();
    }

    fn event(&mut self, e: &Event) -> bool {
        self.win.track(e);
        match e.kind {
            ev::CLOSE => return false,
            ev::KEY_DOWN if e.code == key::ESCAPE => return false,
            ev::TIMER => rt::win::timer_set(self.win.id(), 1000),
            ev::MOUSE_MOVE => self.hover = (0..2u8).find(|&i| nav_rect(i).contains(e.x, e.y)),
            ev::MOUSE_DOWN => {
                if nav_rect(0).contains(e.x, e.y) {
                    if self.month == 1 {
                        self.month = 12;
                        self.year -= 1;
                    } else {
                        self.month -= 1;
                    }
                } else if nav_rect(1).contains(e.x, e.y) {
                    if self.month == 12 {
                        self.month = 1;
                        self.year += 1;
                    } else {
                        self.month += 1;
                    }
                }
            }
            _ => {}
        }
        self.draw();
        true
    }
}
