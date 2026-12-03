//! Password Maker: random passwords from the kernel's random source
//! (`GETRANDOM`), drawn without bias (rejection sampling, never `% n` on a
//! raw byte), so every character of the chosen sets is equally likely. The
//! strength shown is the entropy, `length × log2(set size)` bits. Copy puts
//! the password on the clipboard.
//!
//! From a terminal: `passgen --make LENGTH [SETS]` (SETS: any of `a A 1 #`)
//! prints one password and its strength.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use abi::{Rect, ev, key};
use ui::{Button, Checkbox, Slider, Style, Window, color, tr};

rt::entry!(main);

const LOWER: &str = "abcdefghijklmnopqrstuvwxyz";
const UPPER: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZ";
const DIGITS: &str = "0123456789";
const SYMBOLS: &str = "!#$%&*+-=?@^_~";
/// Letters and digits that are easy to mix up (0 O o, 1 l I).
const LOOKALIKE: &str = "0Oo1lI";

/// A random index below `n` with no bias.
fn below(n: usize) -> usize {
    debug_assert!(n > 0 && n <= 256);
    let limit = 256 - 256 % n;
    loop {
        let mut b = [0u8; 1];
        rt::random_fill(&mut b);
        if (b[0] as usize) < limit {
            return b[0] as usize % n;
        }
    }
}

fn alphabet(lower: bool, upper: bool, digits: bool, symbols: bool, no_lookalike: bool) -> Vec<char> {
    let mut v: Vec<char> = Vec::new();
    for (on, set) in [(lower, LOWER), (upper, UPPER), (digits, DIGITS), (symbols, SYMBOLS)] {
        if on {
            v.extend(set.chars().filter(|c| !no_lookalike || !LOOKALIKE.contains(*c)));
        }
    }
    v
}

fn make(len: usize, set: &[char]) -> String {
    (0..len).map(|_| set[below(set.len())]).collect()
}

fn bits(len: usize, set: usize) -> f32 {
    if set < 2 {
        return 0.0;
    }
    // log2 by repeated halving (no libm): exact enough for a strength bar.
    let mut x = set as f32;
    let mut l = 0.0;
    while x >= 2.0 {
        x /= 2.0;
        l += 1.0;
    }
    // x in [1, 2): log2(x) ≈ f (log2 e - (log2 e - 1) f) with f = x - 1 (error < 0.01)
    let f = x - 1.0;
    let e = core::f32::consts::LOG2_E;
    len as f32 * (l + f * (e - (e - 1.0) * f))
}

fn verdict(b: f32) -> (String, u32) {
    if b < 40.0 {
        (tr("Weak"), 0xd7263d)
    } else if b < 60.0 {
        (tr("Fair"), 0xe0a000)
    } else if b < 80.0 {
        (tr("Strong"), 0x23944a)
    } else {
        (tr("Very strong"), 0x14806a)
    }
}

fn log(s: &str) {
    rt::log(&format!("passgen: {s}"));
}

fn cli(args: &[String]) -> i32 {
    if args.first().map(|s| s.as_str()) != Some("--make") {
        rt::println!("usage: passgen --make LENGTH [a A 1 #]");
        return 2;
    }
    let Some(len) = args.get(1).and_then(|s| s.parse::<usize>().ok()).filter(|n| (4..=128).contains(n)) else {
        log("refused: the length must be 4 to 128");
        return 1;
    };
    let sets = args.get(2).map(|s| s.as_str()).unwrap_or("aA1");
    let set = alphabet(sets.contains('a'), sets.contains('A'), sets.contains('1'), sets.contains('#'), false);
    if set.is_empty() {
        log("refused: no characters chosen");
        return 1;
    }
    let p = make(len, &set);
    rt::println!("{p}");
    let ok = p.chars().count() == len && p.chars().all(|c| set.contains(&c));
    log(&format!("made {} characters from {} ({:.0} bits), all from the set: {ok}", len, set.len(), bits(len, set.len())));
    0
}

const WIN_W: i32 = 560;
const WIN_H: i32 = 430;

struct App {
    password: String,
    length: Slider,
    sets: [Checkbox; 4],
    no_lookalike: Checkbox,
    again: Button,
    copy: Button,
    copied: bool,
}

impl App {
    fn set(&self) -> Vec<char> {
        alphabet(self.sets[0].checked, self.sets[1].checked, self.sets[2].checked, self.sets[3].checked, self.no_lookalike.checked)
    }
    fn regenerate(&mut self) {
        let set = self.set();
        self.password = if set.is_empty() { String::new() } else { make(self.length.value as usize, &set) };
        self.copied = false;
    }
}

fn main() -> i32 {
    let args = rt::args();
    if !args.is_empty() {
        return cli(&args);
    }
    let mut app = App {
        password: String::new(),
        length: Slider::new(Rect::new(140, 170, 300, 28), 8, 64, 20),
        sets: [
            Checkbox::new(24, 220, &tr("Lower case (a-z)"), true),
            Checkbox::new(290, 220, &tr("Upper case (A-Z)"), true),
            Checkbox::new(24, 256, &tr("Digits (0-9)"), true),
            Checkbox::new(290, 256, &tr("Symbols (!#$…)"), true),
        ],
        no_lookalike: Checkbox::new(24, 292, &tr("Leave out look-alikes (0 O 1 l I)"), false),
        again: Button::new(24, 350, 160, 40, &tr("New password")).primary(),
        copy: Button::new(196, 350, 120, 40, &tr("Copy")),
        copied: false,
    };
    app.regenerate();
    let mut win = Window::new(&tr("Password Maker"), WIN_W, WIN_H);
    log("ready");
    ui::App::run(&mut win, |win, e| {
        let mut changed = app.length.event(e) | app.no_lookalike.event(e);
        for s in app.sets.iter_mut() {
            changed |= s.event(e);
        }
        if changed || app.again.event(e) || (e.kind == ev::KEY_DOWN && e.code == key::ENTER) {
            app.regenerate();
        }
        if (app.copy.event(e) || ui::is_ctrl(e, b'c')) && !app.password.is_empty() {
            rt::win::clip_set(&app.password);
            app.copied = true;
            log("copied a password");
        }
        if e.kind == ev::KEY_DOWN && e.code == key::ESCAPE {
            return false;
        }
        let t = win.theme;
        let mut c = win.canvas();
        c.clear(t.bg);
        ui::text_styled(&mut c, 24, 18, &tr("Password Maker"), 22.0, Style::Bold, t.text);
        let pr = Rect::new(24, 60, WIN_W - 48, 56);
        c.round_rect(pr, 12, t.surface);
        c.round_rect_outline(pr, 12, t.border);
        let shown = if app.password.is_empty() { tr("Choose at least one kind of character") } else { app.password.clone() };
        let px = if app.password.len() > 40 { 15.0 } else { 20.0 };
        let mono = ui::elide(&shown, pr.w - 24);
        ui::text_styled(&mut c, pr.x + 14, pr.y + 16, &mono, px, Style::Bold, t.text);
        let b = bits(app.password.chars().count(), app.set().len());
        let (word, col) = verdict(b);
        let bar = Rect::new(24, 128, WIN_W - 48, 8);
        c.round_rect(bar, 4, color::alpha(t.text, 30));
        let fill = ((b / 128.0).min(1.0) * bar.w as f32) as i32;
        c.round_rect(Rect::new(bar.x, bar.y, fill.max(8), bar.h), 4, color::hex(col));
        ui::text(&mut c, 24, 142, &format!("{word} · {:.0} {}", b, tr("bits")), color::hex(col));
        ui::text(&mut c, 24, 176, &format!("{}: {}", tr("Length"), app.length.value), t.text2);
        app.length.draw(&mut c, &t);
        for s in &app.sets {
            s.draw(&mut c, &t);
        }
        app.no_lookalike.draw(&mut c, &t);
        app.again.draw(&mut c, &t);
        app.copy.draw(&mut c, &t);
        if app.copied {
            ui::text(&mut c, 330, 362, &tr("Copied to the clipboard"), t.text2);
        }
        true
    })
}
