//! Clock: the time (analogue and digital) with the date, world clocks,
//! an alarm, a stopwatch with laps and a countdown timer. An alarm or a
//! timer that ends plays a chime and shows a banner until dismissed.
//!
//! Alarms and timers run while the app is open (minimised is fine).
//! World clocks use each city's standard time (no daylight saving rules).
//!
//! From a terminal: `clock --check HH:MM` says whether a time is valid;
//! `clock --timer SECONDS` opens the app with that timer running.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use abi::{Event, Rect, ev, key};
use ui::{Button, Segmented, Style, TextBox, Window, color, tr};

rt::entry!(main);

fn log(s: &str) {
    rt::log(&format!("clock: {s}"));
}

/// "HH:MM" (also "H:MM") to minutes after midnight.
fn parse_hm(s: &str) -> Option<u32> {
    let (h, m) = s.trim().split_once(':')?;
    if h.is_empty() || h.len() > 2 || m.len() != 2 || !h.bytes().chain(m.bytes()).all(|b| b.is_ascii_digit()) {
        return None;
    }
    let (h, m): (u32, u32) = (h.parse().ok()?, m.parse().ok()?);
    (h < 24 && m < 60).then_some(h * 60 + m)
}

/// "SS", "MM:SS" or "HH:MM:SS" to seconds (at most 99 hours).
fn parse_duration(s: &str) -> Option<u64> {
    let parts: Vec<&str> = s.trim().split(':').collect();
    if parts.is_empty() || parts.len() > 3 || parts.iter().any(|p| p.is_empty() || p.len() > 2 || !p.bytes().all(|b| b.is_ascii_digit())) {
        return None;
    }
    let v: Vec<u64> = parts.iter().map(|p| p.parse().unwrap_or(0)).collect();
    if v.len() > 1 && v[v.len() - 1] >= 60 || v.len() > 2 && v[1] >= 60 {
        return None;
    }
    let secs = v.iter().fold(0u64, |a, &x| a * 60 + x);
    (secs > 0).then_some(secs)
}

fn hms(ms: u64, tenths: bool) -> String {
    let s = ms / 1000;
    let base = if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{:02}:{:02}", s / 60, s % 60) };
    if tenths { format!("{base}.{}", ms / 100 % 10) } else { base }
}

const CITIES: [(&str, &str, i32); 14] = [
    ("Bangkok", "กรุงเทพฯ", 7 * 60),
    ("Tokyo", "โตเกียว", 9 * 60),
    ("Seoul", "โซล", 9 * 60),
    ("Beijing", "ปักกิ่ง", 8 * 60),
    ("Singapore", "สิงคโปร์", 8 * 60),
    ("New Delhi", "นิวเดลี", 5 * 60 + 30),
    ("Dubai", "ดูไบ", 4 * 60),
    ("Moscow", "มอสโก", 3 * 60),
    ("Paris", "ปารีส", 60),
    ("London", "ลอนดอน", 0),
    ("New York", "นิวยอร์ก", -5 * 60),
    ("Los Angeles", "ลอสแอนเจลิส", -8 * 60),
    ("Sydney", "ซิดนีย์", 10 * 60),
    ("Auckland", "โอ๊คแลนด์", 12 * 60),
];

const DAYS_EN: [&str; 7] = ["Thursday", "Friday", "Saturday", "Sunday", "Monday", "Tuesday", "Wednesday"];
const DAYS_TH: [&str; 7] = ["วันพฤหัสบดี", "วันศุกร์", "วันเสาร์", "วันอาทิตย์", "วันจันทร์", "วันอังคาร", "วันพุธ"];
const MONTHS_EN: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
const MONTHS_TH: [&str; 12] = ["มกราคม", "กุมภาพันธ์", "มีนาคม", "เมษายน", "พฤษภาคม", "มิถุนายน", "กรกฎาคม", "สิงหาคม", "กันยายน", "ตุลาคม", "พฤศจิกายน", "ธันวาคม"];

/// "Friday 27 November 2026" (Buddhist era in Thai).
fn date_text(secs: u64) -> String {
    let (y, m, d, ..) = rt::time::civil(secs);
    let wd = ((secs / 86400) % 7) as usize;
    if ui::lang() == 1 {
        format!("{} ที่ {} {} {} {}", DAYS_TH[wd], d, MONTHS_TH[(m - 1) as usize], if ui::buddhist_era() { "พ.ศ." } else { "ค.ศ." }, ui::year(y))
    } else {
        format!("{} {} {} {}", DAYS_EN[wd], d, MONTHS_EN[(m - 1) as usize], y)
    }
}

/// A short chime (two sine tones), if there is a sound card.
fn chime() {
    let Ok(s) = rt::audio::Stream::open(48000, 1) else { return };
    let mut buf = Vec::with_capacity(48000);
    for (f, n) in [(880.0f32, 9600usize), (660.0, 14400)] {
        for i in 0..n {
            let t = i as f32 / 48000.0;
            let env = 1.0 - i as f32 / n as f32;
            // A triangle wave: soft enough for a chime.
            let ph = t * f;
            let x = (ph - (ph as i64) as f32) * 2.0 - 1.0;
            let tri = 1.0 - 2.0 * if x < 0.0 { -x } else { x };
            buf.push((tri * env * 9000.0) as i16);
        }
    }
    let _ = s.write_all(&buf);
}

#[derive(PartialEq)]
enum Ring {
    None,
    Alarm(String),
    Timer,
}

struct App {
    tabs: Segmented,
    // alarm
    alarm_box: TextBox,
    alarm_set: Button,
    alarm: Option<u32>,
    alarm_msg: String,
    last_minute: u64,
    // stopwatch
    sw_start: Option<u64>,
    sw_acc: u64,
    laps: Vec<u64>,
    sw_go: Button,
    sw_lap: Button,
    sw_reset: Button,
    // timer
    tm_box: TextBox,
    tm_go: Button,
    tm_reset: Button,
    tm_total: u64,
    tm_left: u64,
    tm_end: Option<u64>,
    tm_msg: String,
    ring: Ring,
    dismiss: Button,
}

impl App {
    fn new() -> App {
        let mut alarm_box = TextBox::new(40, 150, 140, 40);
        alarm_box.buf.set("07:00");
        let mut tm_box = TextBox::new(40, 150, 140, 40);
        tm_box.buf.set("05:00");
        App {
            tabs: Segmented::new(Rect::new(20, 14, 520, 36), &[&tr("Clock"), &tr("World"), &tr("Alarm"), &tr("Stopwatch"), &tr("Timer")], 0),
            alarm_box,
            alarm_set: Button::new(196, 150, 140, 40, &tr("Set alarm")).primary(),
            alarm: None,
            alarm_msg: String::new(),
            last_minute: 0,
            sw_start: None,
            sw_acc: 0,
            laps: Vec::new(),
            sw_go: Button::new(40, 230, 120, 40, &tr("Start")).primary(),
            sw_lap: Button::new(170, 230, 120, 40, &tr("Lap")),
            sw_reset: Button::new(300, 230, 120, 40, &tr("Reset")),
            tm_box,
            tm_go: Button::new(196, 150, 120, 40, &tr("Start")).primary(),
            tm_reset: Button::new(326, 150, 120, 40, &tr("Reset")),
            tm_total: 0,
            tm_left: 0,
            tm_end: None,
            tm_msg: String::new(),
            ring: Ring::None,
            dismiss: Button::new(0, 0, 140, 38, &tr("Dismiss")).primary(),
        }
    }

    fn sw_now(&self) -> u64 {
        self.sw_acc + self.sw_start.map_or(0, |s| rt::time::uptime_ms() - s)
    }

    fn start_timer(&mut self, secs: u64) {
        self.tm_total = secs * 1000;
        self.tm_left = self.tm_total;
        self.tm_end = Some(rt::time::uptime_ms() + self.tm_total);
        self.tm_msg.clear();
        log(&format!("timer started for {secs} s"));
    }

    /// Once per tick: alarms and timers.
    fn tick(&mut self) {
        let now = rt::time::local_secs();
        let minute = now / 60;
        if let Some(a) = self.alarm
            && minute != self.last_minute
            && (now % 86400 / 60) as u32 == a
        {
            let t = format!("{:02}:{:02}", a / 60, a % 60);
            log(&format!("alarm {t} rang"));
            let _ = rt::win::notify(&tr("Alarm"), &t, "clock");
            self.ring = Ring::Alarm(t);
            chime();
        }
        self.last_minute = minute;
        if let Some(end) = self.tm_end {
            let up = rt::time::uptime_ms();
            if up >= end {
                self.tm_end = None;
                self.tm_left = 0;
                self.ring = Ring::Timer;
                log("timer finished");
                let _ = rt::win::notify(&tr("Timer finished"), &tr("Time is up."), "clock");
                chime();
            } else {
                self.tm_left = end - up;
            }
        }
    }

    fn event(&mut self, e: &Event) {
        if self.ring != Ring::None {
            if self.dismiss.event(e) || (e.kind == ev::KEY_DOWN && (e.code == key::ENTER || e.code == key::ESCAPE)) {
                self.ring = Ring::None;
            }
            return;
        }
        self.tabs.event(e);
        match self.tabs.selected {
            2 => {
                self.alarm_box.event(e);
                if self.alarm_set.event(e) || self.alarm_box.submitted(e) {
                    let text = self.alarm_box.text().to_string();
                    match parse_hm(&text) {
                        Some(m) if self.alarm == Some(m) => {
                            self.alarm = None;
                            self.alarm_msg = tr("Alarm turned off.");
                        }
                        Some(m) => {
                            self.alarm = Some(m);
                            self.alarm_msg = format!("{} {:02}:{:02}", tr("Alarm set for"), m / 60, m % 60);
                            log(&format!("alarm set for {:02}:{:02}", m / 60, m % 60));
                        }
                        None => {
                            self.alarm_msg = format!("{}: \"{}\"", tr("Not a time (use HH:MM, 00:00 to 23:59)"), text);
                            log(&format!("refused alarm time {text:?}"));
                        }
                    }
                }
            }
            3 => {
                if self.sw_go.event(e) {
                    match self.sw_start.take() {
                        Some(s) => self.sw_acc += rt::time::uptime_ms() - s,
                        None => self.sw_start = Some(rt::time::uptime_ms()),
                    }
                }
                if self.sw_lap.event(e) && self.sw_start.is_some() {
                    self.laps.insert(0, self.sw_now());
                    self.laps.truncate(50);
                }
                if self.sw_reset.event(e) {
                    self.sw_start = None;
                    self.sw_acc = 0;
                    self.laps.clear();
                }
            }
            4 => {
                self.tm_box.event(e);
                if self.tm_go.event(e) || self.tm_box.submitted(e) {
                    if let Some(end) = self.tm_end.take() {
                        // Pause.
                        self.tm_left = end.saturating_sub(rt::time::uptime_ms());
                    } else if self.tm_left > 0 && self.tm_left < self.tm_total {
                        self.tm_end = Some(rt::time::uptime_ms() + self.tm_left);
                    } else {
                        let text = self.tm_box.text().to_string();
                        match parse_duration(&text) {
                            Some(s) if s <= 99 * 3600 => self.start_timer(s),
                            _ => {
                                self.tm_msg = format!("{}: \"{}\"", tr("Not a duration (use MM:SS or HH:MM:SS)"), text);
                                log(&format!("refused timer {text:?}"));
                            }
                        }
                    }
                }
                if self.tm_reset.event(e) {
                    self.tm_end = None;
                    self.tm_left = 0;
                    self.tm_total = 0;
                }
            }
            _ => {}
        }
    }

    fn draw(&mut self, win: &mut Window) {
        let t = win.theme;
        let (w, h) = (win.width, win.height);
        let mut c = win.canvas();
        c.clear(t.bg);
        self.tabs.draw(&mut c, &t);
        let now = rt::time::local_secs();
        match self.tabs.selected {
            0 => {
                // Analogue face.
                let (cx, cy, r) = (150, 210, 110);
                c.circle(cx, cy, r, t.surface);
                c.ring(cx, cy, r, 3, t.border);
                for i in 0..12 {
                    let a = i as f32 * core::f32::consts::PI / 6.0;
                    let (s, co) = (sin(a), cos(a));
                    let (x0, y0) = (cx + (s * (r - 14) as f32) as i32, cy - (co * (r - 14) as f32) as i32);
                    let (x1, y1) = (cx + (s * (r - 4) as f32) as i32, cy - (co * (r - 4) as f32) as i32);
                    c.line(x0, y0, x1, y1, t.text2, 3);
                }
                let secs = now % 43200;
                let hand = |c: &mut ui::Canvas, frac: f32, len: i32, col, th| {
                    let a = frac * 2.0 * core::f32::consts::PI;
                    c.line(cx, cy, cx + (sin(a) * len as f32) as i32, cy - (cos(a) * len as f32) as i32, col, th);
                };
                hand(&mut c, secs as f32 / 43200.0, 60, t.text, 6);
                hand(&mut c, (secs % 3600) as f32 / 3600.0, 88, t.text, 4);
                hand(&mut c, (secs % 60) as f32 / 60.0, 96, t.accent, 2);
                c.circle(cx, cy, 6, t.accent);
                let (_, _, _, hh, mm, ss) = rt::time::civil(now);
                ui::text_styled(&mut c, 300, 150, &format!("{hh:02}:{mm:02}:{ss:02}"), 54.0, Style::Bold, t.text);
                ui::text_styled(&mut c, 304, 230, &date_text(now), 17.0, Style::Regular, t.text2);
            }
            1 => {
                let utc = rt::time::now_ms() / 1000;
                let th = ui::lang() == 1;
                for (i, (en, thn, off)) in CITIES.iter().enumerate() {
                    let (col, row) = (i as i32 % 2, i as i32 / 2);
                    let x = 24 + col * ((w - 48) / 2);
                    let y = 70 + row * 46;
                    let local = (utc as i64 + *off as i64 * 60).max(0) as u64;
                    let (_, _, _, hh, mm, _) = rt::time::civil(local);
                    let diff = *off - rt::config_get(abi::config::TZ_OFFSET) as i32;
                    let rel =
                        if diff == 0 { tr("same time") } else { format!("{}{}:{:02}", if diff > 0 { "+" } else { "−" }, diff.abs() / 60, diff.abs() % 60) };
                    ui::text_styled(&mut c, x, y, &format!("{hh:02}:{mm:02}"), 22.0, Style::Bold, t.text);
                    ui::text(&mut c, x + 90, y + 2, if th { thn } else { en }, t.text);
                    ui::text(&mut c, x + 90, y + 22, &rel, t.text2);
                }
            }
            2 => {
                ui::text(&mut c, 40, 80, &tr("Alarm time (24-hour, HH:MM):"), t.text);
                self.alarm_box.draw(&mut c, &t);
                self.alarm_set.label = if self.alarm.is_some() && parse_hm(self.alarm_box.text()) == self.alarm { tr("Turn off") } else { tr("Set alarm") };
                self.alarm_set.draw(&mut c, &t);
                let state = match self.alarm {
                    Some(m) => format!("{} {:02}:{:02}", tr("Next alarm:"), m / 60, m % 60),
                    None => tr("No alarm set."),
                };
                ui::text_styled(&mut c, 40, 220, &state, 18.0, Style::Bold, t.text);
                ui::text(&mut c, 40, 256, &self.alarm_msg, if self.alarm_msg.contains('"') { t.danger } else { t.text2 });
                ui::text(&mut c, 40, h - 40, &tr("The alarm rings while Clock is open (it may be minimised)."), t.text2);
            }
            3 => {
                ui::text_styled(&mut c, 40, 90, &hms(self.sw_now(), true), 54.0, Style::Bold, t.text);
                self.sw_go.label = if self.sw_start.is_some() { tr("Stop") } else { tr("Start") };
                self.sw_go.draw(&mut c, &t);
                self.sw_lap.enabled = self.sw_start.is_some();
                self.sw_lap.draw(&mut c, &t);
                self.sw_reset.draw(&mut c, &t);
                for (i, l) in self.laps.iter().take(((h - 300) / 24).max(0) as usize).enumerate() {
                    ui::text(&mut c, 40, 290 + i as i32 * 24, &format!("{} {}   {}", tr("Lap"), self.laps.len() - i, hms(*l, true)), t.text2);
                }
            }
            _ => {
                ui::text(&mut c, 40, 80, &tr("Duration (MM:SS or HH:MM:SS):"), t.text);
                self.tm_box.draw(&mut c, &t);
                self.tm_go.label = if self.tm_end.is_some() {
                    tr("Pause")
                } else if self.tm_left > 0 && self.tm_left < self.tm_total {
                    tr("Resume")
                } else {
                    tr("Start")
                };
                self.tm_go.draw(&mut c, &t);
                self.tm_reset.draw(&mut c, &t);
                ui::text_styled(&mut c, 40, 220, &hms(self.tm_left, false), 54.0, Style::Bold, t.text);
                if self.tm_total > 0 {
                    let bar = Rect::new(40, 300, w - 80, 10);
                    c.round_rect(bar, 5, t.border);
                    let done = ((bar.w as u64) * (self.tm_total - self.tm_left) / self.tm_total.max(1)) as i32;
                    c.round_rect(Rect::new(bar.x, bar.y, done.max(10), bar.h), 5, t.accent);
                }
                ui::text(&mut c, 40, 330, &self.tm_msg, t.danger);
            }
        }
        if self.ring != Ring::None {
            let r = Rect::new(w / 2 - 200, h / 2 - 80, 400, 160);
            c.shadow(r, 16, 16, 6, color::alpha(color::BLACK, 70));
            c.round_rect(r, 16, t.surface | color::OPAQUE);
            let msg = match &self.ring {
                Ring::Alarm(tm) => format!("{} {tm}", tr("Alarm")),
                _ => tr("Time is up"),
            };
            ui::text_styled(&mut c, r.x + 24, r.y + 24, &msg, 24.0, Style::Bold, t.text);
            self.dismiss.rect = Rect::new(r.right() - 164, r.bottom() - 58, 140, 38);
            self.dismiss.draw(&mut c, &t);
        }
    }
}

fn sin(x: f32) -> f32 {
    // Reduce to [-pi, pi], then a Taylor series (fine for drawing).
    let pi = core::f32::consts::PI;
    let mut x = x % (2.0 * pi);
    if x > pi {
        x -= 2.0 * pi;
    }
    if x < -pi {
        x += 2.0 * pi;
    }
    let x2 = x * x;
    x * (1.0 - x2 / 6.0 * (1.0 - x2 / 20.0 * (1.0 - x2 / 42.0 * (1.0 - x2 / 72.0 * (1.0 - x2 / 110.0)))))
}

fn cos(x: f32) -> f32 {
    sin(x + core::f32::consts::FRAC_PI_2)
}

fn main() -> i32 {
    let args = rt::args();
    if args.first().map(|s| s.as_str()) == Some("--check") {
        let t = args.get(1).map(|s| s.as_str()).unwrap_or("");
        return match parse_hm(t) {
            Some(m) => {
                rt::println!("clock: {t} is {:02}:{:02}", m / 60, m % 60);
                log(&format!("valid time {t:?}"));
                0
            }
            None => {
                rt::println!("clock: {t:?} is not a time (HH:MM, 00:00 to 23:59)");
                log(&format!("refused time {t:?}"));
                1
            }
        };
    }
    let mut win = Window::resizable(&tr("Clock"), 640, 460);
    let mut app = App::new();
    if let Some(i) = args.iter().position(|a| a == "--timer") {
        match args.get(i + 1).and_then(|s| parse_duration(s)) {
            Some(s) if s <= 99 * 3600 => {
                app.tabs.selected = 4;
                app.start_timer(s);
            }
            _ => log("refused --timer"),
        }
    }
    rt::win::timer_set(1, 100);
    log("ready");
    ui::App::run(&mut win, |win, e| {
        if e.kind == ev::TIMER {
            app.tick();
        } else {
            app.event(e);
        }
        app.draw(win);
        win.invalidate_all();
        true
    })
}
