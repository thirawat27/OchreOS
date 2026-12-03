//! Memory: cards lie face down in a grid; turn two over, and if they match
//! they stay up. Three sizes (4×3, 4×4, 6×4). Cards flip with a short
//! animation; a pair that does not match turns back after a moment.
//!
//! From a terminal: `memory --deal SIZE SEED` prints the layout (to check
//! that every symbol is there exactly twice).
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use abi::{Rect, ev, key};
use ui::{Button, Segmented, Style, Window, color, tr};

rt::entry!(main);

/// Faces: six shapes in two colours each, drawn (no font has them all).
const SHAPE_NAMES: [&str; 6] = ["circle", "square", "ring", "plus", "triangle", "diamond"];
const FACE_COLORS: [u32; 2] = [0xd7263d, 0x1f5fe0];

fn face_name(k: usize) -> String {
    format!("{}-{}", ["red", "blue"][k / 6], SHAPE_NAMES[k % 6])
}

/// Draw face `k` centred at (cx, cy) with half-size `s`.
fn draw_face(c: &mut ui::Canvas, k: usize, cx: i32, cy: i32, s: i32, bg: ui::Px) {
    let col = color::hex(FACE_COLORS[k / 6]);
    match k % 6 {
        0 => c.circle(cx, cy, s, col),
        1 => c.round_rect(Rect::new(cx - s, cy - s, 2 * s, 2 * s), 6, col),
        2 => {
            c.circle(cx, cy, s, col);
            c.circle(cx, cy, s * 11 / 20, bg);
        }
        3 => {
            c.round_rect(Rect::new(cx - s, cy - s / 3, 2 * s, 2 * s / 3), 4, col);
            c.round_rect(Rect::new(cx - s / 3, cy - s, 2 * s / 3, 2 * s), 4, col);
        }
        4 => {
            for i in 0..2 * s {
                let half = i / 2;
                c.hline(cx - half, cy - s + i, 2 * half + 1, col);
            }
        }
        _ => {
            for i in -s..=s {
                let half = s - i.abs();
                c.hline(cx - half, cy + i, 2 * half + 1, col);
            }
        }
    }
}
const SIZES: [(usize, usize); 3] = [(4, 3), (4, 4), (6, 4)];

fn deal(cols: usize, rows: usize, mut seed: u64) -> Vec<usize> {
    let pairs = cols * rows / 2;
    let mut v: Vec<usize> = (0..pairs).flat_map(|i| [i, i]).collect();
    for i in (1..v.len()).rev() {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        v.swap(i, (seed % (i as u64 + 1)) as usize);
    }
    v
}

fn log(s: &str) {
    rt::log(&format!("memory: {s}"));
}

fn cli(args: &[String]) -> i32 {
    if args.first().map(|s| s.as_str()) != Some("--deal") || args.len() != 3 {
        rt::println!("usage: memory --deal 0|1|2 SEED");
        return 2;
    }
    let (Some(size), Some(seed)) = (args[1].parse::<usize>().ok().filter(|&s| s < 3), args[2].parse::<u64>().ok()) else {
        log("refused: the size is 0, 1 or 2 and the seed a number");
        return 1;
    };
    let (c, r) = SIZES[size];
    let d = deal(c, r, seed | 1);
    for row in d.chunks(c) {
        let s: Vec<String> = row.iter().map(|&i| face_name(i)).collect();
        rt::println!("{}", s.join(" "));
    }
    let ok = (0..c * r / 2).all(|i| d.iter().filter(|&&x| x == i).count() == 2);
    log(&format!("dealt {}x{}: every symbol twice: {ok}", c, r));
    0
}

const CARD_W: i32 = 92;
const CARD_H: i32 = 112;
const GAP: i32 = 14;
const GX: i32 = 24;
const GY: i32 = 76;
const FLIP: u32 = 1;
const HIDE: u32 = 2;
/// Frames of a flip (16 ms each).
const FLIP_STEPS: i32 = 8;

struct Game {
    size: Segmented,
    new: Button,
    cols: usize,
    rows: usize,
    cards: Vec<usize>,
    up: Vec<bool>,
    found: Vec<bool>,
    picked: Vec<usize>,
    turns: u32,
    /// Card being flipped and how far (0..FLIP_STEPS), turning up or down.
    flipping: Vec<(usize, i32, bool)>,
    rng: u64,
}

impl Game {
    fn start(&mut self) {
        (self.cols, self.rows) = SIZES[self.size.selected.min(2)];
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        self.cards = deal(self.cols, self.rows, self.rng | 1);
        let n = self.cards.len();
        self.up = alloc::vec![false; n];
        self.found = alloc::vec![false; n];
        self.picked.clear();
        self.flipping.clear();
        self.turns = 0;
        log(&format!("new {}x{} game", self.cols, self.rows));
    }

    fn rect(&self, i: usize) -> Rect {
        Rect::new(GX + (i % self.cols) as i32 * (CARD_W + GAP), GY + (i / self.cols) as i32 * (CARD_H + GAP), CARD_W, CARD_H)
    }

    fn flip(&mut self, i: usize, up: bool) {
        self.flipping.retain(|f| f.0 != i);
        self.flipping.push((i, 0, up));
        rt::win::timer_set(FLIP, 16);
    }

    fn click(&mut self, x: i32, y: i32) {
        if self.picked.len() == 2 {
            return; // a pair is showing; it turns back on its own
        }
        let Some(i) = (0..self.cards.len()).find(|&i| self.rect(i).contains(x, y)) else { return };
        if self.up[i] || self.found[i] {
            return;
        }
        self.up[i] = true;
        self.flip(i, true);
        self.picked.push(i);
        if self.picked.len() == 2 {
            self.turns += 1;
            let (a, b) = (self.picked[0], self.picked[1]);
            if self.cards[a] == self.cards[b] {
                self.found[a] = true;
                self.found[b] = true;
                self.picked.clear();
                if self.found.iter().all(|&f| f) {
                    log(&format!("all pairs found in {} turns", self.turns));
                }
            } else {
                rt::win::timer_set(HIDE, 900);
            }
        }
    }

    fn draw(&self, win: &mut Window) {
        let t = win.theme;
        let mut c = win.canvas();
        c.clear(t.bg);
        self.size.draw(&mut c, &t);
        self.new.draw(&mut c, &t);
        let pairs = self.found.iter().filter(|&&f| f).count() / 2;
        let info = format!("{} {} · {} {}/{}", tr("Turns"), self.turns, tr("Pairs"), pairs, self.cards.len() / 2);
        ui::text_styled(&mut c, GX + 430, 26, &info, 15.0, Style::Bold, t.text);
        for i in 0..self.cards.len() {
            let r = self.rect(i);
            // A flip narrows the card to nothing and widens it again with the other side.
            let (face_up, scale) = match self.flipping.iter().find(|f| f.0 == i) {
                Some(&(_, step, up)) => {
                    let half = FLIP_STEPS / 2;
                    if step < half { (!up, (half - step) as f32 / half as f32) } else { (up, (step - half) as f32 / half as f32) }
                }
                None => (self.up[i] || self.found[i], 1.0),
            };
            let w = ((CARD_W as f32 * scale) as i32).max(2);
            let cr = Rect::new(r.x + (CARD_W - w) / 2, r.y, w, CARD_H);
            c.round_rect(Rect::new(cr.x + 2, cr.y + 4, cr.w, cr.h), 12, color::alpha(color::BLACK, 50));
            if face_up {
                c.round_rect(cr, 12, if self.found[i] { color::mix(t.surface, t.accent, 9000) } else { t.surface });
                c.round_rect_outline(cr, 12, t.border);
                if scale > 0.6 {
                    let bg = if self.found[i] { color::mix(t.surface, t.accent, 9000) } else { t.surface };
                    draw_face(&mut c, self.cards[i], r.x + CARD_W / 2, r.y + CARD_H / 2, 26, bg);
                }
            } else {
                c.round_rect(cr, 12, t.accent);
                c.round_rect_outline(cr.inset(6), 8, color::alpha(color::WHITE, 120));
            }
        }
        if !self.found.is_empty() && self.found.iter().all(|&f| f) {
            let msg = format!("{} {} {}", tr("All pairs found in"), self.turns, tr("turns"));
            let y = GY + self.rows as i32 * (CARD_H + GAP) + 4;
            ui::text_styled(&mut c, GX, y, &msg, 16.0, Style::Bold, t.accent);
        }
    }
}

fn main() -> i32 {
    let args = rt::args();
    if !args.is_empty() {
        return cli(&args);
    }
    let sizes = [tr("Small"), tr("Medium"), tr("Large")];
    let refs: Vec<&str> = sizes.iter().map(|s| s.as_str()).collect();
    let mut seed = [0u8; 8];
    rt::random_fill(&mut seed);
    let mut g = Game {
        size: Segmented::new(Rect::new(GX, 18, 260, 36), &refs, 1),
        new: Button::new(GX + 280, 18, 130, 36, &tr("New game")).primary(),
        cols: 4,
        rows: 4,
        cards: Vec::new(),
        up: Vec::new(),
        found: Vec::new(),
        picked: Vec::new(),
        turns: 0,
        flipping: Vec::new(),
        rng: u64::from_le_bytes(seed) | 1,
    };
    g.start();
    let (mc, mr) = SIZES[2];
    let mut win = Window::new(&tr("Memory"), GX * 2 + mc as i32 * (CARD_W + GAP) - GAP + 40, GY + mr as i32 * (CARD_H + GAP) + 30);
    log("ready");
    ui::App::run(&mut win, |win, e| {
        if g.size.event(e) || g.new.event(e) {
            g.start();
        }
        match e.kind {
            ev::MOUSE_DOWN => g.click(e.x, e.y),
            ev::TIMER if e.code == FLIP => {
                for f in g.flipping.iter_mut() {
                    f.1 += 1;
                }
                g.flipping.retain(|f| f.1 < FLIP_STEPS);
                if g.flipping.is_empty() {
                    rt::win::timer_set(FLIP, 0);
                }
            }
            ev::TIMER if e.code == HIDE => {
                rt::win::timer_set(HIDE, 0);
                let picked = core::mem::take(&mut g.picked);
                for i in picked {
                    g.up[i] = false;
                    g.flip(i, false);
                }
            }
            ev::KEY_DOWN if e.code == key::ESCAPE => return false,
            _ => {}
        }
        g.draw(win);
        true
    })
}
