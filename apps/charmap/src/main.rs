//! Characters: every character of a Unicode block in a grid, shown with
//! the system fonts; click one to see it large with its code point, and
//! copy it to the clipboard. Go to any code point with "U+XXXX".
//!
//! From a terminal: `charmap --info U+0E01` prints the character and
//! whether a system font has it.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::{String, ToString};

use abi::{Event, Rect, ev};
use ui::{Button, NavList, Style, TextBox, Window, color, tr};

rt::entry!(main);

const BLOCKS: [(&str, u32, u32); 18] = [
    ("Basic Latin", 0x20, 0x7f),
    ("Latin-1", 0xa0, 0xff),
    ("Latin Extended-A", 0x100, 0x17f),
    ("Greek", 0x370, 0x3ff),
    ("Cyrillic", 0x400, 0x4ff),
    ("Thai", 0xe00, 0xe7f),
    ("Vietnamese", 0x1ea0, 0x1eff),
    ("Punctuation", 0x2000, 0x206f),
    ("Currency", 0x20a0, 0x20cf),
    ("Arrows", 0x2190, 0x21ff),
    ("Math", 0x2200, 0x22ff),
    ("Box drawing", 0x2500, 0x257f),
    ("Shapes", 0x25a0, 0x25ff),
    ("CJK symbols", 0x3000, 0x303f),
    ("Hiragana", 0x3040, 0x309f),
    ("Katakana", 0x30a0, 0x30ff),
    ("Hangul", 0xac00, 0xac00 + 255),
    ("CJK ideographs", 0x4e00, 0x4e00 + 255),
];

/// "U+0E01", "0x0e01" or "e01" to a character (not a surrogate, at most U+10FFFF).
fn parse_cp(s: &str) -> Option<char> {
    let t = s.trim();
    let hex = t.strip_prefix("U+").or_else(|| t.strip_prefix("u+")).or_else(|| t.strip_prefix("0x")).unwrap_or(t);
    if hex.is_empty() || hex.len() > 6 {
        return None;
    }
    char::from_u32(u32::from_str_radix(hex, 16).ok()?)
}

const COLS: u32 = 16;
const CELL: i32 = 40;

struct App {
    nav: NavList,
    block: usize,
    start: u32,
    sel: Option<char>,
    goto: TextBox,
    go: Button,
    copy: Button,
    msg: String,
}

impl App {
    fn grid_rect(&self) -> Rect {
        Rect::new(200, 60, COLS as i32 * CELL, 8 * CELL)
    }

    fn event(&mut self, e: &Event) {
        if self.nav.event(e) {
            self.block = self.nav.selected;
            self.start = BLOCKS[self.block].1;
            self.sel = None;
        }
        let g = self.grid_rect();
        if e.kind == ev::MOUSE_DOWN && g.contains(e.x, e.y) {
            let i = ((e.y - g.y) / CELL) as u32 * COLS + ((e.x - g.x) / CELL) as u32;
            self.sel = char::from_u32(self.start + i).filter(|_| self.start + i <= BLOCKS[self.block].2.max(self.start + 127));
        }
        if e.kind == ev::WHEEL {
            let end = BLOCKS[self.block].2;
            let next = self.start as i64 + e.code as i32 as i64 * COLS as i64;
            self.start = next.clamp(BLOCKS[self.block].1 as i64, end.saturating_sub(COLS * 8 - 1).max(BLOCKS[self.block].1) as i64) as u32;
        }
        self.goto.event(e);
        if self.go.event(e) || self.goto.submitted(e) {
            let text = self.goto.text().to_string();
            match parse_cp(&text) {
                Some(c) => {
                    self.sel = Some(c);
                    self.start = (c as u32) & !(COLS - 1);
                    self.msg.clear();
                }
                None => {
                    self.msg = format!("{}: \"{}\"", tr("Not a character code (U+0000 to U+10FFFF, no surrogates)"), text);
                    rt::log(&format!("charmap: refused {text:?}"));
                }
            }
        }
        if self.copy.event(e)
            && let Some(c) = self.sel
        {
            let mut b = [0u8; 4];
            rt::win::clip_set(c.encode_utf8(&mut b));
            self.msg = format!("{} U+{:04X}", tr("Copied"), c as u32);
        }
    }

    fn draw(&mut self, win: &mut Window) {
        let t = win.theme;
        let mut c = win.canvas();
        c.clear(t.bg);
        self.nav.draw(&mut c, &t);
        let g = self.grid_rect();
        let f = ui::fonts();
        for i in 0..COLS * 8 {
            let cp = self.start + i;
            let Some(ch) = char::from_u32(cp) else { continue };
            let r = Rect::new(g.x + (i % COLS) as i32 * CELL, g.y + (i / COLS) as i32 * CELL, CELL - 2, CELL - 2);
            c.round_rect(r, 6, if self.sel == Some(ch) { color::alpha(t.accent, 90) } else { t.surface });
            if ch.is_control() || !f.covers(ch) {
                continue;
            }
            let mut b = [0u8; 4];
            let s = ch.encode_utf8(&mut b);
            let w = f.measure(s, 20.0, Style::Regular);
            f.draw(&mut c, r.x + (r.w - w) / 2, r.y + 6, s, 20.0, Style::Regular, t.text);
        }
        let px = g.bottom() + 16;
        ui::text(&mut c, g.x, px, &tr("Go to (U+XXXX):"), t.text2);
        self.goto.draw(&mut c, &t);
        self.go.draw(&mut c, &t);
        if let Some(ch) = self.sel {
            let mut b = [0u8; 4];
            let s = ch.encode_utf8(&mut b);
            let have = f.covers(ch);
            f.draw(&mut c, g.right() + 30, 60, if have { s } else { "?" }, 72.0, Style::Regular, t.text);
            ui::text_styled(&mut c, g.right() + 30, 170, &format!("U+{:04X}", ch as u32), 16.0, Style::Bold, t.text);
            ui::text(
                &mut c,
                g.right() + 30,
                196,
                &format!("UTF-8: {}", s.bytes().map(|b| format!("{b:02X}")).collect::<alloc::vec::Vec<_>>().join(" ")),
                t.text2,
            );
            ui::text(&mut c, g.right() + 30, 220, &if have { tr("In the system fonts") } else { tr("No system font has it") }, t.text2);
            self.copy.enabled = true;
        } else {
            self.copy.enabled = false;
        }
        self.copy.draw(&mut c, &t);
        ui::text(&mut c, 200, win_h(g), &self.msg, t.text2);
    }
}

fn win_h(g: Rect) -> i32 {
    g.bottom() + 64
}

fn main() -> i32 {
    let args = rt::args();
    if args.first().map(|s| s.as_str()) == Some("--info") {
        let q = args.get(1).cloned().unwrap_or_default();
        return match parse_cp(&q) {
            Some(c) => {
                let have = ui::fonts().covers(c);
                rt::println!("U+{:04X} {} {}", c as u32, c, if have { "in the system fonts" } else { "no system font has it" });
                rt::log(&format!("charmap: U+{:04X} {}", c as u32, if have { "covered" } else { "not covered" }));
                0
            }
            None => {
                rt::println!("charmap: {q:?} is not a character code");
                rt::log(&format!("charmap: refused {q:?}"));
                1
            }
        };
    }
    let mut win = Window::new(&tr("Characters"), 1060, 480);
    let items = BLOCKS.iter().map(|b| (ui::Icon::Document, tr(b.0))).collect();
    let grid_end = 200 + COLS as i32 * CELL;
    let mut app = App {
        nav: NavList::new(Rect::new(12, 12, 176, 456), items),
        block: 0,
        start: BLOCKS[0].1,
        sel: None,
        goto: TextBox::new(320, 60 + 8 * CELL + 10, 120, 34),
        go: Button::new(448, 60 + 8 * CELL + 10, 80, 34, &tr("Go")),
        copy: Button::new(grid_end + 30, 250, 140, 36, &tr("Copy")).primary(),
        msg: String::new(),
    };
    ui::App::run(&mut win, |win, e| {
        app.event(e);
        app.draw(win);
        win.invalidate_all();
        true
    })
}
