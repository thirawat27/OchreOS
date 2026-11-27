//! Unit Converter: length, mass, temperature, volume, area, speed, data and
//! time. Type a value, pick the units; the result updates as you type.
//! From a terminal: `units VALUE FROM TO` (e.g. `units 10 km mi`).
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use abi::{Event, Rect, ev, key};
use ui::{ListEvent, ListItem, ListView, NavList, Style, TextBox, Window, tr};

rt::entry!(main);

/// A unit: symbol, English name, and how to reach the base unit of its kind:
/// base = value * factor + offset.
struct Unit {
    sym: &'static str,
    name: &'static str,
    factor: f64,
    offset: f64,
}

const fn u(sym: &'static str, name: &'static str, factor: f64) -> Unit {
    Unit { sym, name, factor, offset: 0.0 }
}

struct Kind {
    name: &'static str,
    units: &'static [Unit],
}

// Exact definitions (SI, NIST Handbook 44 appendix C) where there is one.
const KINDS: [Kind; 8] = [
    Kind {
        name: "Length",
        units: &[
            u("mm", "millimetre", 0.001),
            u("cm", "centimetre", 0.01),
            u("m", "metre", 1.0),
            u("km", "kilometre", 1000.0),
            u("in", "inch", 0.0254),
            u("ft", "foot", 0.3048),
            u("yd", "yard", 0.9144),
            u("mi", "mile", 1609.344),
            u("nmi", "nautical mile", 1852.0),
            u("wa", "wa (Thai, 2 m)", 2.0),
        ],
    },
    Kind {
        name: "Mass",
        units: &[
            u("mg", "milligram", 1e-6),
            u("g", "gram", 0.001),
            u("kg", "kilogram", 1.0),
            u("t", "tonne", 1000.0),
            u("oz", "ounce", 0.028349523125),
            u("lb", "pound", 0.45359237),
            u("st", "stone", 6.35029318),
            u("baht", "baht (gold, 15.244 g)", 0.015244),
        ],
    },
    Kind {
        name: "Temperature",
        units: &[
            Unit { sym: "C", name: "degree Celsius", factor: 1.0, offset: 273.15 },
            Unit { sym: "F", name: "degree Fahrenheit", factor: 5.0 / 9.0, offset: 273.15 - 32.0 * 5.0 / 9.0 },
            u("K", "kelvin", 1.0),
        ],
    },
    Kind {
        name: "Volume",
        units: &[
            u("ml", "millilitre", 1e-6),
            u("l", "litre", 0.001),
            u("m3", "cubic metre", 1.0),
            u("tsp", "teaspoon (US)", 4.92892159375e-6),
            u("tbsp", "tablespoon (US)", 1.478676478125e-5),
            u("cup", "cup (US)", 2.365882365e-4),
            u("gal", "gallon (US)", 3.785411784e-3),
            u("galuk", "gallon (UK)", 4.54609e-3),
        ],
    },
    Kind {
        name: "Area",
        units: &[
            u("cm2", "square centimetre", 1e-4),
            u("m2", "square metre", 1.0),
            u("km2", "square kilometre", 1e6),
            u("ha", "hectare", 1e4),
            u("ac", "acre", 4046.8564224),
            u("ft2", "square foot", 0.09290304),
            u("rai", "rai (Thai, 1600 m²)", 1600.0),
            u("ngan", "ngan (Thai, 400 m²)", 400.0),
            u("tw", "square wa (Thai, 4 m²)", 4.0),
        ],
    },
    Kind {
        name: "Speed",
        units: &[
            u("m/s", "metre per second", 1.0),
            u("km/h", "kilometre per hour", 1.0 / 3.6),
            u("mph", "mile per hour", 0.44704),
            u("kn", "knot", 1852.0 / 3600.0),
        ],
    },
    Kind {
        name: "Data",
        units: &[
            u("B", "byte", 1.0),
            u("kB", "kilobyte (1000 B)", 1e3),
            u("MB", "megabyte", 1e6),
            u("GB", "gigabyte", 1e9),
            u("KiB", "kibibyte (1024 B)", 1024.0),
            u("MiB", "mebibyte", 1048576.0),
            u("GiB", "gibibyte", 1073741824.0),
            u("bit", "bit", 0.125),
        ],
    },
    Kind {
        name: "Time",
        units: &[
            u("s", "second", 1.0),
            u("min", "minute", 60.0),
            u("h", "hour", 3600.0),
            u("d", "day", 86400.0),
            u("wk", "week", 604800.0),
            u("yr", "year (365.25 d)", 31557600.0),
        ],
    },
];

/// Find a unit by symbol (exact, then case-insensitive): (kind, unit).
fn find(sym: &str) -> Option<(usize, usize)> {
    let exact = KINDS.iter().enumerate().find_map(|(k, kind)| kind.units.iter().position(|u| u.sym == sym).map(|i| (k, i)));
    exact.or_else(|| KINDS.iter().enumerate().find_map(|(k, kind)| kind.units.iter().position(|u| u.sym.eq_ignore_ascii_case(sym)).map(|i| (k, i))))
}

/// Parse a value typed by a person: digits, one `.` or `,` as the decimal
/// mark, an optional sign and exponent; spaces and `_` between digit groups.
fn parse_value(s: &str) -> Result<f64, String> {
    let t: String = s.trim().chars().filter(|c| *c != ' ' && *c != '_').map(|c| if c == ',' { '.' } else { c }).collect();
    if t.is_empty() || t.len() > 40 {
        return Err(String::from("not a number"));
    }
    if !t.chars().all(|c| c.is_ascii_digit() || matches!(c, '.' | '-' | '+' | 'e' | 'E')) {
        return Err(String::from("not a number"));
    }
    let v: f64 = t.parse().map_err(|_| String::from("not a number"))?;
    if !v.is_finite() {
        return Err(String::from("too large"));
    }
    Ok(v)
}

/// Convert, refusing different kinds and results that are not finite or
/// below absolute zero.
fn convert(v: f64, kind: usize, from: usize, to: usize) -> Result<f64, String> {
    let (a, b) = (&KINDS[kind].units[from], &KINDS[kind].units[to]);
    let base = v * a.factor + a.offset;
    if KINDS[kind].name == "Temperature" && base < -1e-9 {
        return Err(String::from("below absolute zero"));
    }
    let r = (base - b.offset) / b.factor;
    if !r.is_finite() {
        return Err(String::from("too large"));
    }
    Ok(r)
}

/// Up to 10 significant digits without trailing zeros.
fn show(v: f64) -> String {
    let a = if v < 0.0 { -v } else { v };
    if a != 0.0 && !(1e-6..1e15).contains(&a) {
        return format!("{v:.6e}");
    }
    let mut digits = 10i32;
    let mut m = a;
    while m >= 10.0 && digits > 0 {
        m /= 10.0;
        digits -= 1;
    }
    let mut s = format!("{:.*}", digits.max(0) as usize, v);
    if s.contains('.') {
        while s.ends_with('0') {
            s.pop();
        }
        if s.ends_with('.') {
            s.pop();
        }
    }
    if s == "-0" { String::from("0") } else { s }
}

fn log(s: &str) {
    rt::log(&format!("units: {s}"));
}

fn cli(args: &[String]) -> i32 {
    if args.len() != 3 {
        rt::println!("usage: units VALUE FROM TO   (e.g. units 10 km mi)");
        return 2;
    }
    let r = parse_value(&args[0]).and_then(|v| {
        let (k1, f) = find(&args[1]).ok_or_else(|| format!("unknown unit \"{}\"", args[1]))?;
        let (k2, t) = find(&args[2]).ok_or_else(|| format!("unknown unit \"{}\"", args[2]))?;
        if k1 != k2 {
            return Err(format!("cannot convert {} to {}", KINDS[k1].name.to_lowercase(), KINDS[k2].name.to_lowercase()));
        }
        convert(v, k1, f, t).map(|r| (r, KINDS[k1].units[f].sym, KINDS[k1].units[t].sym))
    });
    match r {
        Ok((v, a, b)) => {
            let line = format!("{} {a} = {} {b}", show(parse_value(&args[0]).unwrap_or(0.0)), show(v));
            rt::println!("{line}");
            log(&line);
            0
        }
        Err(e) => {
            rt::println!("units: {e}");
            log(&format!("refused \"{} {} {}\": {e}", args[0], args[1], args[2]));
            1
        }
    }
}

struct App {
    nav: NavList,
    value: TextBox,
    from: ListView,
    to: ListView,
}

impl App {
    fn new() -> App {
        let items = KINDS.iter().map(|k| (ui::Icon::Grid, tr(k.name))).collect();
        let mut app = App {
            nav: NavList::new(Rect::new(12, 16, 176, 8 * 38), items),
            value: TextBox::new(212, 56, 300, 38),
            from: ListView::new(Rect::new(212, 150, 260, 300)),
            to: ListView::new(Rect::new(492, 150, 260, 300)),
        };
        app.value.set_text("1");
        app.value.focused = true;
        app.fill();
        app
    }

    fn kind(&self) -> usize {
        self.nav.selected.min(KINDS.len() - 1)
    }

    fn fill(&mut self) {
        let k = &KINDS[self.kind()];
        let items: Vec<ListItem> = k
            .units
            .iter()
            .map(|u| {
                let mut it = ListItem::new(u.sym);
                it.detail = tr(u.name);
                it
            })
            .collect();
        self.from.items = items;
        self.to.items = k
            .units
            .iter()
            .map(|u| {
                let mut it = ListItem::new(u.sym);
                it.detail = tr(u.name);
                it
            })
            .collect();
        for l in [&mut self.from, &mut self.to] {
            l.cols = (70, 0);
            l.scroll = 0;
        }
        self.from.selected = Some(0);
        self.to.selected = Some(1.min(k.units.len() - 1));
    }

    fn result(&self) -> Result<String, String> {
        let v = parse_value(self.value.text())?;
        let (f, t) = (self.from.selected.unwrap_or(0), self.to.selected.unwrap_or(0));
        let r = convert(v, self.kind(), f, t)?;
        let units = KINDS[self.kind()].units;
        Ok(format!("{} {} = {} {}", show(v), units[f].sym, show(r), units[t].sym))
    }

    fn event(&mut self, win: &Window, e: &Event) -> bool {
        let dbl = win.is_double_click(e);
        if self.nav.event(e) {
            self.fill();
        }
        self.value.event(e);
        if let ListEvent::Selected(_) | ListEvent::Activated(_) = self.from.event(e, dbl) {}
        if let ListEvent::Selected(_) | ListEvent::Activated(_) = self.to.event(e, dbl) {}
        !(e.kind == ev::KEY_DOWN && e.code == key::ESCAPE)
    }

    fn draw(&mut self, win: &mut Window) {
        let t = win.theme;
        let h = win.height;
        let mut c = win.canvas();
        c.clear(t.bg);
        c.fill_rect(Rect::new(0, 0, 200, h), t.surface);
        self.nav.draw(&mut c, &t);
        ui::text(&mut c, 212, 28, &tr("Value"), t.text2);
        self.value.draw(&mut c, &t);
        ui::text(&mut c, 212, 122, &tr("From"), t.text2);
        ui::text(&mut c, 492, 122, &tr("To"), t.text2);
        self.from.draw(&mut c, &t);
        self.to.draw(&mut c, &t);
        let r = Rect::new(212, 470, 540, 64);
        ui::card(&mut c, &t, r, None);
        match self.result() {
            Ok(s) => {
                ui::text_styled(&mut c, r.x + 16, r.y + 20, &s, 20.0, Style::Bold, t.text);
            }
            Err(e) => {
                ui::text(&mut c, r.x + 16, r.y + 22, &tr(&e), t.danger);
            }
        }
    }
}

fn main() -> i32 {
    let args = rt::args();
    if !args.is_empty() {
        return cli(&args);
    }
    let mut win = Window::new(&tr("Unit Converter"), 770, 560);
    let mut app = App::new();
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
