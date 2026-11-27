//! Calendar: a month at a time (weeks from Sunday; Buddhist-era years in
//! Thai), today marked, and events for each day saved in /home/.calendar
//! (one per line: date, time or nothing, text).
//!
//! From a terminal: `calendar --add YYYY-MM-DD [HH:MM] TEXT`,
//! `calendar --list YYYY-MM-DD`, `calendar --remove YYYY-MM-DD N`.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use abi::{Event, Rect, ev, key};
use ui::{Button, Icon, Style, TextBox, Window, color, tr};

rt::entry!(main);

const FILE: &str = "/home/.calendar";
const MAX_TEXT: usize = 200;
const MAX_EVENTS: usize = 5000;

fn log(s: &str) {
    rt::log(&format!("calendar: {s}"));
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
struct Date {
    y: i32,
    m: u32,
    d: u32,
}

fn leap(y: i32) -> bool {
    y % 4 == 0 && (y % 100 != 0 || y % 400 == 0)
}

fn days_in(y: i32, m: u32) -> u32 {
    match m {
        2 if leap(y) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Day of the week, 0 = Sunday (Zeller's congruence, Gregorian).
fn weekday(y: i32, m: u32, d: u32) -> u32 {
    let (yy, mm) = if m < 3 { (y - 1, m + 12) } else { (y, m) };
    let k = yy.rem_euclid(100);
    let j = yy.div_euclid(100);
    let h = (d as i32 + 13 * (mm as i32 + 1) / 5 + k + k / 4 + j / 4 + 5 * j).rem_euclid(7);
    ((h + 6) % 7) as u32
}

/// "YYYY-MM-DD", a real date between 1900 and 2200.
fn parse_date(s: &str) -> Option<Date> {
    let mut it = s.trim().split('-');
    let (y, m, d) = (it.next()?, it.next()?, it.next()?);
    if it.next().is_some() || y.len() != 4 || m.len() != 2 || d.len() != 2 {
        return None;
    }
    let (y, m, d): (i32, u32, u32) = (y.parse().ok()?, m.parse().ok()?, d.parse().ok()?);
    ((1900..=2200).contains(&y) && (1..=12).contains(&m) && d >= 1 && d <= days_in(y, m)).then_some(Date { y, m, d })
}

fn parse_time(s: &str) -> Option<String> {
    let (h, m) = s.split_once(':')?;
    let ok = h.len() == 2 && m.len() == 2 && h.bytes().chain(m.bytes()).all(|b| b.is_ascii_digit());
    (ok && h.parse::<u32>().ok()? < 24 && m.parse::<u32>().ok()? < 60).then(|| s.to_string())
}

#[derive(Clone)]
struct Item {
    date: Date,
    time: String,
    text: String,
}

fn load() -> Vec<Item> {
    let text = rt::fs::read_to_string(FILE).unwrap_or_default();
    let mut v: Vec<Item> = text
        .lines()
        .filter_map(|l| {
            let mut f = l.splitn(3, '\t');
            let date = parse_date(f.next()?)?;
            let time = f.next()?.to_string();
            let text = f.next()?.to_string();
            (time.is_empty() || parse_time(&time).is_some()).then_some(Item { date, time, text })
        })
        .take(MAX_EVENTS)
        .collect();
    v.sort_by(|a, b| (a.date, &a.time).cmp(&(b.date, &b.time)));
    v
}

fn save(items: &[Item]) -> Result<(), String> {
    let mut s = String::new();
    for i in items {
        s.push_str(&format!("{:04}-{:02}-{:02}\t{}\t{}\n", i.date.y, i.date.m, i.date.d, i.time, i.text));
    }
    rt::fs::write(FILE, s.as_bytes()).map_err(|e| abi::err::name(e).to_string())
}

/// A new event, checked: `Err` with the reason it is refused.
fn make(date: Date, time: &str, text: &str, have: usize) -> Result<Item, String> {
    let text: String = text.chars().filter(|c| !c.is_control()).collect::<String>().trim().to_string();
    if text.is_empty() {
        return Err(tr("The event needs a description."));
    }
    if text.chars().count() > MAX_TEXT {
        return Err(format!("{} {MAX_TEXT} {}", tr("At most"), tr("characters.")));
    }
    let time = time.trim();
    if !time.is_empty() && parse_time(time).is_none() {
        return Err(tr("The time must be HH:MM (00:00 to 23:59) or empty."));
    }
    if have >= MAX_EVENTS {
        return Err(tr("Too many events."));
    }
    Ok(Item { date, time: time.to_string(), text })
}

fn today() -> Date {
    let (y, m, d, ..) = rt::time::civil(rt::time::local_secs());
    Date { y, m, d }
}

const MONTHS_EN: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
const MONTHS_TH: [&str; 12] = ["มกราคม", "กุมภาพันธ์", "มีนาคม", "เมษายน", "พฤษภาคม", "มิถุนายน", "กรกฎาคม", "สิงหาคม", "กันยายน", "ตุลาคม", "พฤศจิกายน", "ธันวาคม"];
const DAYS_EN: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const DAYS_TH: [&str; 7] = ["อา.", "จ.", "อ.", "พ.", "พฤ.", "ศ.", "ส."];

struct App {
    month: (i32, u32),
    sel: Date,
    items: Vec<Item>,
    prev: Button,
    next: Button,
    today_btn: Button,
    time_box: TextBox,
    text_box: TextBox,
    add: Button,
    remove: Button,
    picked: Option<usize>,
    msg: String,
}

const GRID: Rect = Rect::new(16, 64, 448, 360);

impl App {
    fn new() -> App {
        let t = today();
        App {
            month: (t.y, t.m),
            sel: t,
            items: load(),
            prev: Button::new(16, 14, 40, 36, "").with_icon(Icon::Back),
            next: Button::new(62, 14, 40, 36, "").with_icon(Icon::Forward),
            today_btn: Button::new(110, 14, 90, 36, &tr("Today")),
            time_box: TextBox::new(484, 330, 80, 36),
            text_box: TextBox::new(572, 330, 260, 36),
            add: Button::new(484, 374, 110, 36, &tr("Add")).primary().with_icon(Icon::Plus),
            remove: Button::new(602, 374, 110, 36, &tr("Remove")),
            picked: None,
            msg: String::new(),
        }
    }

    fn cell(&self, i: u32) -> Rect {
        let (cw, ch) = (GRID.w / 7, (GRID.h - 30) / 6);
        Rect::new(GRID.x + (i % 7) as i32 * cw, GRID.y + 30 + (i / 7) as i32 * ch, cw, ch)
    }

    fn first(&self) -> u32 {
        weekday(self.month.0, self.month.1, 1)
    }

    fn day_items(&self) -> Vec<usize> {
        (0..self.items.len()).filter(|&i| self.items[i].date == self.sel).collect()
    }

    fn shift(&mut self, by: i32) {
        let m = self.month.0 * 12 + self.month.1 as i32 - 1 + by;
        self.month = (m.div_euclid(12).clamp(1900, 2200), m.rem_euclid(12) as u32 + 1);
        self.sel = Date { y: self.month.0, m: self.month.1, d: self.sel.d.min(days_in(self.month.0, self.month.1)) };
        self.picked = None;
    }

    fn event(&mut self, e: &Event) {
        if self.prev.event(e) || (e.kind == ev::KEY_DOWN && e.code == key::PAGEUP) {
            self.shift(-1);
        }
        if self.next.event(e) || (e.kind == ev::KEY_DOWN && e.code == key::PAGEDOWN) {
            self.shift(1);
        }
        if self.today_btn.event(e) {
            let t = today();
            self.month = (t.y, t.m);
            self.sel = t;
        }
        if e.kind == ev::MOUSE_DOWN {
            let n = days_in(self.month.0, self.month.1);
            for d in 1..=n {
                if self.cell(self.first() + d - 1).contains(e.x, e.y) {
                    self.sel = Date { y: self.month.0, m: self.month.1, d };
                    self.picked = None;
                }
            }
            for (k, _) in self.day_items().iter().enumerate() {
                if Rect::new(484, 96 + k as i32 * 30, 350, 28).contains(e.x, e.y) {
                    self.picked = Some(k);
                }
            }
        }
        self.time_box.event(e);
        self.text_box.event(e);
        if self.add.event(e) || self.text_box.submitted(e) {
            match make(self.sel, self.time_box.text(), self.text_box.text(), self.items.len()) {
                Ok(it) => {
                    self.items.push(it);
                    self.items.sort_by(|a, b| (a.date, &a.time).cmp(&(b.date, &b.time)));
                    self.msg = match save(&self.items) {
                        Ok(()) => tr("Saved."),
                        Err(x) => format!("{}: {x}", tr("Cannot save")),
                    };
                    self.text_box.buf.set("");
                    self.time_box.buf.set("");
                    log("event added");
                }
                Err(x) => {
                    log(&format!("refused: {x}"));
                    self.msg = x;
                }
            }
        }
        if self.remove.event(e)
            && let Some(k) = self.picked
            && let Some(&i) = self.day_items().get(k)
        {
            self.items.remove(i);
            self.picked = None;
            self.msg = match save(&self.items) {
                Ok(()) => tr("Removed."),
                Err(x) => format!("{}: {x}", tr("Cannot save")),
            };
        }
    }

    fn draw(&mut self, win: &mut Window) {
        let t = win.theme;
        let th = ui::lang() == 1;
        let mut c = win.canvas();
        c.clear(t.bg);
        self.prev.draw(&mut c, &t);
        self.next.draw(&mut c, &t);
        self.today_btn.draw(&mut c, &t);
        let (y, m) = self.month;
        let title = if th { format!("{} {}", MONTHS_TH[m as usize - 1], ui::year(y)) } else { format!("{} {}", MONTHS_EN[m as usize - 1], y) };
        ui::text_styled(&mut c, 216, 18, &title, 20.0, Style::Bold, t.text);
        for i in 0..7 {
            let r = self.cell(i);
            ui::text_center(
                &mut c,
                Rect::new(r.x, GRID.y, r.w, 26),
                if th { DAYS_TH[i as usize] } else { DAYS_EN[i as usize] },
                if i == 0 { t.danger } else { t.text2 },
            );
        }
        let now = today();
        for d in 1..=days_in(y, m) {
            let r = self.cell(self.first() + d - 1);
            let date = Date { y, m, d };
            let inner = Rect::new(r.x + 3, r.y + 3, r.w - 6, r.h - 6);
            if date == self.sel {
                c.round_rect(inner, 8, color::alpha(t.accent, 60));
            }
            if date == now {
                c.round_rect_outline(inner, 8, t.accent);
            }
            ui::text(&mut c, r.x + 10, r.y + 8, &format!("{d}"), if date == now { t.accent } else { t.text });
            if self.items.iter().any(|i| i.date == date) {
                c.circle(r.x + r.w / 2, r.bottom() - 12, 3, t.accent);
            }
        }
        // The selected day's events.
        let head = if th {
            format!("{} {} {}", self.sel.d, MONTHS_TH[self.sel.m as usize - 1], ui::year(self.sel.y))
        } else {
            format!("{} {} {}", self.sel.d, MONTHS_EN[self.sel.m as usize - 1], self.sel.y)
        };
        ui::text_styled(&mut c, 484, 64, &head, 16.0, Style::Bold, t.text);
        let list = self.day_items();
        if list.is_empty() {
            ui::text(&mut c, 484, 100, &tr("No events."), t.text2);
        }
        for (k, &i) in list.iter().enumerate().take(7) {
            let r = Rect::new(484, 96 + k as i32 * 30, 350, 28);
            if self.picked == Some(k) {
                c.round_rect(r, 6, color::alpha(t.accent, 50));
            }
            let it = &self.items[i];
            let line = if it.time.is_empty() { it.text.clone() } else { format!("{}  {}", it.time, it.text) };
            ui::text(&mut c, r.x + 8, r.y + 5, &line, t.text);
        }
        ui::text(&mut c, 484, 306, &tr("Time (optional) and description:"), t.text2);
        self.time_box.draw(&mut c, &t);
        self.text_box.draw(&mut c, &t);
        self.add.draw(&mut c, &t);
        self.remove.enabled = self.picked.is_some();
        self.remove.draw(&mut c, &t);
        ui::text(&mut c, 484, 420, &self.msg, t.text2);
    }
}

fn cli(args: &[String]) -> i32 {
    let a = |i: usize| args.get(i).map(|s| s.as_str()).unwrap_or("");
    let Some(date) = parse_date(a(1)) else {
        rt::println!("calendar: {:?} is not a date (YYYY-MM-DD)", a(1));
        log(&format!("refused date {:?}", a(1)));
        return 1;
    };
    let mut items = load();
    match a(0) {
        "--add" => {
            let (time, text) = if parse_time(a(2)).is_some() { (a(2), args[3.min(args.len())..].join(" ")) } else { ("", args[2.min(args.len())..].join(" ")) };
            match make(date, time, &text, items.len()) {
                Ok(it) => {
                    items.push(it);
                    if let Err(e) = save(&items) {
                        rt::println!("calendar: cannot save: {e}");
                        return 1;
                    }
                    log(&format!("added an event on {}", a(1)));
                    0
                }
                Err(e) => {
                    rt::println!("calendar: {e}");
                    log(&format!("refused: {e}"));
                    1
                }
            }
        }
        "--list" => {
            let day: Vec<&Item> = items.iter().filter(|i| i.date == date).collect();
            for i in &day {
                rt::println!("{}\t{}", i.time, i.text);
            }
            log(&format!("{} events on {}", day.len(), a(1)));
            0
        }
        "--remove" => {
            let idx: Vec<usize> = (0..items.len()).filter(|&i| items[i].date == date).collect();
            match a(2).parse::<usize>().ok().and_then(|n| n.checked_sub(1)).and_then(|n| idx.get(n)) {
                Some(&i) => {
                    items.remove(i);
                    let _ = save(&items);
                    log("removed an event");
                    0
                }
                None => {
                    rt::println!("calendar: no event {:?} on {}", a(2), a(1));
                    log("refused to remove a missing event");
                    1
                }
            }
        }
        _ => {
            rt::println!("usage: calendar [--add YYYY-MM-DD [HH:MM] TEXT | --list YYYY-MM-DD | --remove YYYY-MM-DD N]");
            2
        }
    }
}

fn main() -> i32 {
    let args = rt::args();
    if args.first().is_some_and(|a| a.starts_with("--")) {
        return cli(&args);
    }
    let mut win = Window::new(&tr("Calendar"), 850, 460);
    let mut app = App::new();
    log("ready");
    ui::App::run(&mut win, |win, e| {
        app.event(e);
        app.draw(win);
        win.invalidate_all();
        true
    })
}
