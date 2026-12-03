//! Falling Blocks: pieces of four squares fall into a 10×20 well. Left and
//! right move a piece, Up turns it, Down drops it faster, Space drops it at
//! once and C keeps it for later (hold). Full rows vanish; every ten rows the
//! pieces fall faster. A ghost shows where the piece will land. P pauses.
//! Pieces come from a shuffled bag of all seven, so none is missing for long.
//!
//! From a terminal: `blocks --play MOVES [SEED]` plays `MOVES` (l r turn=t
//! drop=d hold=h) and prints the well, the rows cleared and the score.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use abi::{Rect, ev, key};
use ui::{Style, Window, color, tr};

rt::entry!(main);

const W: usize = 10;
const H: usize = 20;

/// The seven pieces as four cells each in a 4×4 box (rotation 0).
const SHAPES: [[(i32, i32); 4]; 7] = [
    [(0, 1), (1, 1), (2, 1), (3, 1)], // I
    [(1, 0), (2, 0), (1, 1), (2, 1)], // O
    [(1, 0), (0, 1), (1, 1), (2, 1)], // T
    [(1, 0), (2, 0), (0, 1), (1, 1)], // S
    [(0, 0), (1, 0), (1, 1), (2, 1)], // Z
    [(0, 0), (0, 1), (1, 1), (2, 1)], // J
    [(2, 0), (0, 1), (1, 1), (2, 1)], // L
];
const COLORS: [u32; 7] = [0x38c6ff, 0xffd35c, 0xb18cff, 0x5ee0a8, 0xff6b6b, 0x5a8bff, 0xffa24a];

#[derive(Clone, Copy)]
struct Piece {
    kind: usize,
    rot: u8,
    x: i32,
    y: i32,
}

impl Piece {
    fn new(kind: usize) -> Piece {
        Piece { kind, rot: 0, x: 3, y: -1 }
    }
    /// Cells in the well (row may be negative above the top).
    fn cells(&self) -> [(i32, i32); 4] {
        // The I turns in a 4×4 box, the others in 3×3; the O does not turn.
        let size = if self.kind == 0 { 4 } else { 3 };
        let turns = if self.kind == 1 { 0 } else { self.rot };
        SHAPES[self.kind].map(|(mut cx, mut cy)| {
            for _ in 0..turns {
                (cx, cy) = (size - 1 - cy, cx);
            }
            (self.x + cx, self.y + cy)
        })
    }
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }
}

struct Game {
    well: [[u8; W]; H],
    cur: Piece,
    next: Vec<usize>,
    hold: Option<usize>,
    held_this_turn: bool,
    rng: Rng,
    lines: u32,
    score: u32,
    over: bool,
}

impl Game {
    fn new(seed: u64) -> Game {
        let mut g = Game {
            well: [[0; W]; H],
            cur: Piece::new(0),
            next: Vec::new(),
            hold: None,
            held_this_turn: false,
            rng: Rng(seed | 1),
            lines: 0,
            score: 0,
            over: false,
        };
        let k = g.take();
        g.cur = Piece::new(k);
        g
    }

    fn level(&self) -> u32 {
        self.lines / 10 + 1
    }

    /// Milliseconds between steps down at this level.
    fn interval(&self) -> u64 {
        (800u64 * 4 / (3 + self.level() as u64)).max(80)
    }

    /// Next piece from the bag (refilled with all seven, shuffled).
    fn take(&mut self) -> usize {
        if self.next.len() < 7 {
            let mut bag = [0usize, 1, 2, 3, 4, 5, 6];
            for i in (1..7).rev() {
                let j = (self.rng.next() % (i as u64 + 1)) as usize;
                bag.swap(i, j);
            }
            self.next.extend_from_slice(&bag);
        }
        self.next.remove(0)
    }

    fn fits(&self, p: &Piece) -> bool {
        p.cells().iter().all(|&(x, y)| (0..W as i32).contains(&x) && y < H as i32 && (y < 0 || self.well[y as usize][x as usize] == 0))
    }

    fn shift(&mut self, dx: i32) -> bool {
        let mut p = self.cur;
        p.x += dx;
        if self.fits(&p) {
            self.cur = p;
            return true;
        }
        false
    }

    /// Turn clockwise, nudging sideways (or up) when the wall is in the way.
    fn turn(&mut self) {
        let mut p = self.cur;
        p.rot = (p.rot + 1) % 4;
        for (dx, dy) in [(0, 0), (-1, 0), (1, 0), (-2, 0), (2, 0), (0, -1)] {
            let q = Piece { x: p.x + dx, y: p.y + dy, ..p };
            if self.fits(&q) {
                self.cur = q;
                return;
            }
        }
    }

    fn landing(&self) -> Piece {
        let mut p = self.cur;
        loop {
            let q = Piece { y: p.y + 1, ..p };
            if !self.fits(&q) {
                return p;
            }
            p = q;
        }
    }

    /// One step down; locks the piece when it cannot go further.
    fn fall(&mut self) {
        let q = Piece { y: self.cur.y + 1, ..self.cur };
        if self.fits(&q) {
            self.cur = q;
        } else {
            self.lock();
        }
    }

    fn drop_now(&mut self) {
        let l = self.landing();
        self.score += (l.y - self.cur.y).max(0) as u32 * 2;
        self.cur = l;
        self.lock();
    }

    fn hold(&mut self) {
        if self.held_this_turn {
            return;
        }
        let k = self.cur.kind;
        let next = match self.hold.replace(k) {
            Some(h) => h,
            None => self.take(),
        };
        self.cur = Piece::new(next);
        self.held_this_turn = true;
    }

    fn lock(&mut self) {
        for (x, y) in self.cur.cells() {
            if y < 0 {
                self.over = true;
                continue;
            }
            self.well[y as usize][x as usize] = self.cur.kind as u8 + 1;
        }
        let full: Vec<usize> = (0..H).filter(|&r| self.well[r].iter().all(|&c| c != 0)).collect();
        if !full.is_empty() {
            let mut rows: Vec<[u8; W]> = (0..H).filter(|r| !full.contains(r)).map(|r| self.well[r]).collect();
            while rows.len() < H {
                rows.insert(0, [0; W]);
            }
            for (r, row) in rows.into_iter().enumerate() {
                self.well[r] = row;
            }
            let n = full.len() as u32;
            self.score += [0, 100, 300, 500, 800][n as usize] * self.level();
            self.lines += n;
            log(&format!("{} rows, {} in all, level {}", n, self.lines, self.level()));
        }
        let k = self.take();
        self.cur = Piece::new(k);
        self.held_this_turn = false;
        if !self.fits(&self.cur) {
            self.over = true;
        }
        if self.over {
            log(&format!("game over: {} rows, score {}", self.lines, self.score));
        }
    }
}

fn log(s: &str) {
    rt::log(&format!("blocks: {s}"));
}

fn cli(args: &[String]) -> i32 {
    if args.first().map(|s| s.as_str()) != Some("--play") || args.len() < 2 {
        rt::println!("usage: blocks --play MOVES(l r t d h) [SEED]");
        return 2;
    }
    let seed = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(7);
    let mut g = Game::new(seed);
    for ch in args[1].chars() {
        if g.over {
            break;
        }
        match ch {
            'l' => {
                g.shift(-1);
            }
            'r' => {
                g.shift(1);
            }
            't' => g.turn(),
            'd' => g.drop_now(),
            'h' => g.hold(),
            other => {
                log(&format!("refused move \"{other}\""));
                return 1;
            }
        }
    }
    for row in &g.well {
        let s: String = row.iter().map(|&c| if c == 0 { '.' } else { '#' }).collect();
        rt::println!("{s}");
    }
    log(&format!("played: {} rows, score {}, over {}", g.lines, g.score, g.over));
    0
}

// ---- window ---------------------------------------------------------------------------------

const CELL: i32 = 30;
const WX: i32 = 24;
const WY: i32 = 24;
const SIDE_X: i32 = WX + W as i32 * CELL + 28;
const FALL: u32 = 1;

fn block(c: &mut ui::Canvas, x: i32, y: i32, size: i32, col: ui::Px) {
    let r = Rect::new(x + 1, y + 1, size - 2, size - 2);
    c.round_rect(r, 5, col);
    c.round_rect_outline(r, 5, color::alpha(color::WHITE, 90));
}

fn preview(c: &mut ui::Canvas, t: &ui::Theme, x: i32, y: i32, kind: Option<usize>, label: &str) {
    ui::text_styled(c, x, y, label, 13.0, Style::Bold, t.text2);
    c.round_rect(Rect::new(x, y + 22, 120, 76), 10, t.surface);
    if let Some(k) = kind {
        for (cx, cy) in SHAPES[k] {
            block(c, x + 14 + cx * 22, y + 36 + cy * 22, 22, color::hex(COLORS[k]));
        }
    }
}

fn draw(g: &Game, paused: bool, win: &mut Window) {
    let t = win.theme;
    let mut c = win.canvas();
    c.clear(t.bg);
    let well = Rect::new(WX, WY, W as i32 * CELL, H as i32 * CELL);
    c.round_rect(well.inset(-4), 8, if t.dark { color::hex(0x14161b) } else { color::hex(0x2b2f36) });
    for (r, row) in g.well.iter().enumerate() {
        for (x, &v) in row.iter().enumerate() {
            let (px, py) = (WX + x as i32 * CELL, WY + r as i32 * CELL);
            if v == 0 {
                c.fill_rect(Rect::new(px + CELL / 2, py + CELL / 2, 1, 1), color::alpha(color::WHITE, 40));
            } else {
                block(&mut c, px, py, CELL, color::hex(COLORS[v as usize - 1]));
            }
        }
    }
    if !g.over {
        let col = color::hex(COLORS[g.cur.kind]);
        for (x, y) in g.landing().cells() {
            if y >= 0 {
                c.round_rect_outline(Rect::new(WX + x * CELL + 2, WY + y * CELL + 2, CELL - 4, CELL - 4), 5, color::alpha(col, 150));
            }
        }
        for (x, y) in g.cur.cells() {
            if y >= 0 {
                block(&mut c, WX + x * CELL, WY + y * CELL, CELL, col);
            }
        }
    }
    preview(&mut c, &t, SIDE_X, WY, g.next.first().copied(), &tr("Next"));
    preview(&mut c, &t, SIDE_X, WY + 120, g.hold, &tr("Hold (C)"));
    let mut y = WY + 250;
    for (label, v) in [(tr("Score"), g.score), (tr("Rows"), g.lines), (tr("Level"), g.level())] {
        ui::text(&mut c, SIDE_X, y, &label, t.text2);
        ui::text_styled(&mut c, SIDE_X, y + 20, &format!("{v}"), 24.0, Style::Bold, t.text);
        y += 62;
    }
    let msg = if g.over {
        Some(tr("Game over — press Enter to play again"))
    } else if paused {
        Some(tr("Paused — press P to go on"))
    } else {
        None
    };
    if let Some(m) = msg {
        let r = Rect::new(WX + 10, WY + 250, W as i32 * CELL - 20, 80);
        c.round_rect(r, 12, color::alpha(t.surface, 235));
        ui::text_center(&mut c, r, &m, t.text);
    }
    let help = tr("Arrows move and turn · Space drops");
    let lines = ui::fonts().wrap(&help, 11.0, Style::Regular, 130, None);
    for (k, (a, b)) in lines.iter().enumerate() {
        ui::text_styled(&mut c, SIDE_X, WY + H as i32 * CELL - 44 + k as i32 * 16, help[*a..*b].trim(), 11.0, Style::Regular, t.text2);
    }
}

fn main() -> i32 {
    let args = rt::args();
    if !args.is_empty() {
        return cli(&args);
    }
    let mut seed = [0u8; 8];
    rt::random_fill(&mut seed);
    let mut g = Game::new(u64::from_le_bytes(seed));
    let mut paused = false;
    let mut win = Window::new(&tr("Falling Blocks"), SIDE_X + 150, WY * 2 + H as i32 * CELL);
    let mut interval = g.interval();
    rt::win::timer_set(FALL, interval);
    log("ready");
    ui::App::run(&mut win, |win, e| {
        match e.kind {
            ev::TIMER if e.code == FALL && !paused && !g.over => g.fall(),
            ev::BLUR if !g.over => paused = true,
            ev::KEY_DOWN => {
                let ch = char::from_u32(e.ch).map(|c| c.to_ascii_lowercase());
                match (e.code, ch) {
                    (key::ESCAPE, _) => return false,
                    (key::ENTER, _) if g.over => {
                        let s = g.rng.next();
                        g = Game::new(s);
                        log("new game");
                    }
                    (_, Some('p')) if !g.over => paused = !paused,
                    _ if paused || g.over => {}
                    (key::LEFT, _) => {
                        g.shift(-1);
                    }
                    (key::RIGHT, _) => {
                        g.shift(1);
                    }
                    (key::UP, _) | (_, Some('x')) => g.turn(),
                    (key::DOWN, _) => {
                        g.fall();
                        g.score += 1;
                    }
                    (_, Some(' ')) => g.drop_now(),
                    (_, Some('c')) => g.hold(),
                    _ => {}
                }
            }
            _ => {}
        }
        if g.interval() != interval {
            interval = g.interval();
            rt::win::timer_set(FALL, interval);
        }
        draw(&g, paused, win);
        true
    })
}
