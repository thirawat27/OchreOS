//! Colour Picker: a hue strip and a saturation/lightness square; the
//! colour is shown as hex, RGB and HSL (click one to copy it), with its
//! contrast ratio against black and white text (WCAG 2: 4.5 is enough for
//! body text). Recent colours are kept below.
//!
//! From a terminal: `colors --info #RRGGBB` prints the RGB, HSL and the
//! contrast ratios.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use abi::{Rect, ev, key};
use ui::{Style, TextBox, Window, color, tr};

rt::entry!(main);

/// HSL (h 0-360, s and l 0-1) to 8-bit RGB.
fn hsl_to_rgb(h: f32, s: f32, l: f32) -> (u8, u8, u8) {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let hp = (h % 360.0) / 60.0;
    let x = c * (1.0 - (hp % 2.0 - 1.0).abs());
    let (r, g, b) = match hp as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = l - c / 2.0;
    let to = |v: f32| ((v + m) * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
    (to(r), to(g), to(b))
}

fn rgb_to_hsl(r: u8, g: u8, b: u8) -> (f32, f32, f32) {
    let (r, g, b) = (r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) / 2.0;
    let d = max - min;
    if d < 1e-6 {
        return (0.0, 0.0, l);
    }
    let s = d / (1.0 - (2.0 * l - 1.0).abs());
    let h = if max == r {
        60.0 * (((g - b) / d) % 6.0)
    } else if max == g {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    ((h + 360.0) % 360.0, s, l)
}

/// sRGB channel to linear light (WCAG relative luminance).
fn linear(v: u8) -> f32 {
    let c = v as f32 / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        // ((c + 0.055) / 1.055)^2.4 without libm: x^2.4 = x^2 · x^0.4, x^0.4
        // from a few Newton steps of y^5 = x^2.
        let x = (c + 0.055) / 1.055;
        let x2 = x * x;
        let mut y = x;
        for _ in 0..8 {
            let y4 = y * y * y * y;
            y -= (y4 * y - x2) / (5.0 * y4);
        }
        x2 * y
    }
}

fn luminance(r: u8, g: u8, b: u8) -> f32 {
    0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
}

fn contrast(a: f32, b: f32) -> f32 {
    let (hi, lo) = if a > b { (a, b) } else { (b, a) };
    (hi + 0.05) / (lo + 0.05)
}

fn parse_hex(s: &str) -> Option<(u8, u8, u8)> {
    let s = s.trim().trim_start_matches('#');
    if s.len() != 6 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let v = u32::from_str_radix(s, 16).ok()?;
    Some(((v >> 16) as u8, (v >> 8) as u8, v as u8))
}

fn log(s: &str) {
    rt::log(&format!("colors: {s}"));
}

fn describe(r: u8, g: u8, b: u8) -> [String; 3] {
    let (h, s, l) = rgb_to_hsl(r, g, b);
    [format!("#{r:02X}{g:02X}{b:02X}"), format!("rgb({r}, {g}, {b})"), format!("hsl({:.0}, {:.0}%, {:.0}%)", h, s * 100.0, l * 100.0)]
}

fn cli(args: &[String]) -> i32 {
    let Some(("--info", v)) = args.first().map(|s| s.as_str()).zip(args.get(1)) else {
        rt::println!("usage: colors --info #RRGGBB");
        return 2;
    };
    let Some((r, g, b)) = parse_hex(v) else {
        log(&format!("refused \"{v}\": not #RRGGBB"));
        return 1;
    };
    let d = describe(r, g, b);
    let y = luminance(r, g, b);
    log(&format!("{} {} {} contrast with black {:.2}, with white {:.2}", d[0], d[1], d[2], contrast(y, 0.0), contrast(y, 1.0)));
    0
}

const WIN_W: i32 = 620;
const WIN_H: i32 = 470;
const SQ: Rect = Rect::new(24, 24, 300, 300);
const HUE: Rect = Rect::new(340, 24, 28, 300);

struct App {
    h: f32,
    s: f32,
    l: f32,
    drag: Option<bool>,
    hex: TextBox,
    recent: Vec<(u8, u8, u8)>,
    copied: Option<usize>,
}

impl App {
    fn rgb(&self) -> (u8, u8, u8) {
        hsl_to_rgb(self.h, self.s, self.l)
    }
    fn pick(&mut self, x: i32, y: i32, square: bool) {
        if square {
            self.s = ((x - SQ.x) as f32 / (SQ.w - 1) as f32).clamp(0.0, 1.0);
            self.l = 1.0 - ((y - SQ.y) as f32 / (SQ.h - 1) as f32).clamp(0.0, 1.0);
        } else {
            self.h = ((y - HUE.y) as f32 / HUE.h as f32 * 360.0).clamp(0.0, 359.9);
        }
        let (r, g, b) = self.rgb();
        self.hex.set_text(&describe(r, g, b)[0]);
        self.copied = None;
    }
    fn remember(&mut self) {
        let c = self.rgb();
        self.recent.retain(|&x| x != c);
        self.recent.insert(0, c);
        self.recent.truncate(10);
    }
}

fn main() -> i32 {
    let args = rt::args();
    if !args.is_empty() {
        return cli(&args);
    }
    let mut app = App { h: 210.0, s: 0.7, l: 0.5, drag: None, hex: TextBox::new(390, 24, 200, 36), recent: Vec::new(), copied: None };
    let (r, g, b) = app.rgb();
    app.hex.set_text(&describe(r, g, b)[0]);
    let mut win = Window::new(&tr("Colour Picker"), WIN_W, WIN_H);
    log("ready");
    ui::App::run(&mut win, |win, e| {
        if e.kind == ev::KEY_DOWN && e.code == key::ESCAPE {
            return false;
        }
        if app.hex.event(e)
            && let Some((r, g, b)) = parse_hex(app.hex.text())
        {
            (app.h, app.s, app.l) = rgb_to_hsl(r, g, b);
        }
        let rows: [Rect; 3] = core::array::from_fn(|i| Rect::new(390, 140 + i as i32 * 44, 206, 36));
        match e.kind {
            ev::MOUSE_DOWN if SQ.contains(e.x, e.y) || HUE.contains(e.x, e.y) => {
                let sq = SQ.contains(e.x, e.y);
                app.drag = Some(sq);
                app.pick(e.x, e.y, sq);
            }
            ev::MOUSE_DOWN => {
                if let Some(i) = rows.iter().position(|r| r.contains(e.x, e.y)) {
                    let (r, g, b) = app.rgb();
                    rt::win::clip_set(&describe(r, g, b)[i]);
                    app.copied = Some(i);
                    app.remember();
                    log(&format!("copied {}", describe(r, g, b)[i]));
                }
                for (k, &(r, g, b)) in app.recent.clone().iter().enumerate() {
                    if Rect::new(24 + k as i32 * 58, 392, 50, 50).contains(e.x, e.y) {
                        (app.h, app.s, app.l) = rgb_to_hsl(r, g, b);
                        app.hex.set_text(&describe(r, g, b)[0]);
                    }
                }
            }
            ev::MOUSE_MOVE => {
                if let Some(sq) = app.drag {
                    app.pick(e.x, e.y, sq);
                }
            }
            ev::MOUSE_UP if app.drag.take().is_some() => {
                app.remember();
            }
            _ => {}
        }
        let t = win.theme;
        let mut c = win.canvas();
        c.clear(t.bg);
        // Saturation (left to right) and lightness (top to bottom) at this hue,
        // in 4×4 blocks: smooth enough to see, quick to draw while dragging.
        for by in (0..SQ.h).step_by(4) {
            for bx in (0..SQ.w).step_by(4) {
                let (r, g, b) = hsl_to_rgb(app.h, bx as f32 / (SQ.w - 1) as f32, 1.0 - by as f32 / (SQ.h - 1) as f32);
                c.fill_rect(Rect::new(SQ.x + bx, SQ.y + by, 4, 4), color::rgb(r, g, b));
            }
        }
        for y in 0..HUE.h {
            let (r, g, b) = hsl_to_rgb(y as f32 / HUE.h as f32 * 360.0, 1.0, 0.5);
            c.hline(HUE.x, HUE.y + y, HUE.w, color::rgb(r, g, b));
        }
        let mx = SQ.x + (app.s * (SQ.w - 1) as f32) as i32;
        let my = SQ.y + ((1.0 - app.l) * (SQ.h - 1) as f32) as i32;
        c.circle(mx, my, 8, color::WHITE);
        c.circle(mx, my, 6, color::BLACK);
        let (r, g, b) = app.rgb();
        c.circle(mx, my, 5, color::rgb(r, g, b));
        let hy = HUE.y + (app.h / 360.0 * HUE.h as f32) as i32;
        c.round_rect(Rect::new(HUE.x - 3, hy - 3, HUE.w + 6, 6), 3, color::WHITE);
        app.hex.draw(&mut c, &t);
        c.round_rect(Rect::new(390, 70, 206, 60), 10, color::rgb(r, g, b));
        for (i, (row, text)) in rows.iter().zip(describe(r, g, b)).enumerate() {
            c.round_rect(*row, 8, t.surface);
            ui::text(&mut c, row.x + 10, row.y + 8, &text, t.text);
            if app.copied == Some(i) {
                ui::text_styled(&mut c, row.right() - 60, row.y + 10, &tr("copied"), 11.0, Style::Regular, t.accent);
            }
        }
        let y = luminance(r, g, b);
        for (k, (label, fg, other)) in [(tr("Black text"), color::BLACK, 0.0), (tr("White text"), color::WHITE, 1.0)].iter().enumerate() {
            let box_ = Rect::new(390 + k as i32 * 106, 278, 100, 46);
            c.round_rect(box_, 8, color::rgb(r, g, b));
            let ratio = contrast(y, *other);
            ui::text_styled(&mut c, box_.x + 8, box_.y + 4, label, 11.0, Style::Bold, *fg);
            ui::text_styled(&mut c, box_.x + 8, box_.y + 22, &format!("{ratio:.1} : 1"), 13.0, Style::Bold, *fg);
        }
        ui::text_styled(&mut c, 24, 364, &tr("Recent colours"), 12.0, Style::Bold, t.text2);
        for (k, &(r, g, b)) in app.recent.iter().enumerate() {
            c.round_rect(Rect::new(24 + k as i32 * 58, 392, 50, 50), 10, color::rgb(r, g, b));
        }
        true
    })
}
