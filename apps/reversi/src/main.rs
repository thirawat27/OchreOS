//! Reversi: place a disc so that it closes a straight line of the other
//! colour between it and one of yours; those discs flip. A player who cannot
//! move passes; the game ends when neither can, and the one with more discs
//! wins. Black (you) moves first against the computer (three levels:
//! alpha-beta search with corners and mobility in the evaluation) or a
//! second player. Legal moves are marked; the last move is outlined.
//!
//! From a terminal: `reversi --play MOVES` plays moves such as `d3c5f6` and
//! prints the board and the disc counts; `reversi --duel LEVEL` lets the
//! computer play itself and prints the result.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use abi::{Event, Rect, ev, key};
use ui::{Button, Segmented, Style, Window, color, tr};

rt::entry!(main);

const EMPTY: u8 = 0;
const BLACK: u8 = 1;
const WHITE: u8 = 2;

fn other(p: u8) -> u8 {
    3 - p
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Board([u8; 64]);

const DIRS: [(i32, i32); 8] = [(-1, -1), (-1, 0), (-1, 1), (0, -1), (0, 1), (1, -1), (1, 0), (1, 1)];

impl Board {
    fn start() -> Board {
        let mut b = [EMPTY; 64];
        b[27] = WHITE;
        b[36] = WHITE;
        b[28] = BLACK;
        b[35] = BLACK;
        Board(b)
    }

    /// Discs `p` would flip by playing at `i` (empty if the move is illegal).
    fn flips(&self, i: usize, p: u8) -> Vec<usize> {
        let mut out = Vec::new();
        if self.0[i] != EMPTY {
            return out;
        }
        let (r0, c0) = ((i / 8) as i32, (i % 8) as i32);
        for (dr, dc) in DIRS {
            let mut line = Vec::new();
            let (mut r, mut c) = (r0 + dr, c0 + dc);
            while (0..8).contains(&r) && (0..8).contains(&c) && self.0[(r * 8 + c) as usize] == other(p) {
                line.push((r * 8 + c) as usize);
                r += dr;
                c += dc;
            }
            if !line.is_empty() && (0..8).contains(&r) && (0..8).contains(&c) && self.0[(r * 8 + c) as usize] == p {
                out.extend(line);
            }
        }
        out
    }

    fn moves(&self, p: u8) -> Vec<usize> {
        (0..64).filter(|&i| !self.flips(i, p).is_empty()).collect()
    }

    fn play(&mut self, i: usize, p: u8) -> bool {
        let f = self.flips(i, p);
        if f.is_empty() {
            return false;
        }
        self.0[i] = p;
        for j in f {
            self.0[j] = p;
        }
        true
    }

    fn count(&self, p: u8) -> i32 {
        self.0.iter().filter(|&&c| c == p).count() as i32
    }
}

/// Square weights: corners are worth most, the squares next to them hurt.
const WEIGHTS: [i32; 64] = [
    100, -20, 10, 5, 5, 10, -20, 100, //
    -20, -50, -2, -2, -2, -2, -50, -20, //
    10, -2, 1, 1, 1, 1, -2, 10, //
    5, -2, 1, 0, 0, 1, -2, 5, //
    5, -2, 1, 0, 0, 1, -2, 5, //
    10, -2, 1, 1, 1, 1, -2, 10, //
    -20, -50, -2, -2, -2, -2, -50, -20, //
    100, -20, 10, 5, 5, 10, -20, 100,
];

fn evaluate(b: &Board, p: u8) -> i32 {
    let empty = b.count(EMPTY);
    if empty == 0 {
        return (b.count(p) - b.count(other(p))) * 1000;
    }
    let pos: i32 = (0..64)
        .map(|i| {
            if b.0[i] == p {
                WEIGHTS[i]
            } else if b.0[i] == other(p) {
                -WEIGHTS[i]
            } else {
                0
            }
        })
        .sum();
    let mobility = b.moves(p).len() as i32 - b.moves(other(p)).len() as i32;
    pos + mobility * 8
}

fn search(b: &Board, p: u8, depth: u32, mut alpha: i32, beta: i32, nodes: &mut u32) -> i32 {
    *nodes += 1;
    let moves = b.moves(p);
    if depth == 0 || *nodes > 200_000 {
        return evaluate(b, p);
    }
    if moves.is_empty() {
        if b.moves(other(p)).is_empty() {
            return (b.count(p) - b.count(other(p))) * 1000;
        }
        return -search(b, other(p), depth - 1, -beta, -alpha, nodes);
    }
    for m in moves {
        let mut nb = *b;
        nb.play(m, p);
        let v = -search(&nb, other(p), depth - 1, -beta, -alpha, nodes);
        if v > alpha {
            alpha = v;
            if alpha >= beta {
                break;
            }
        }
    }
    alpha
}

/// The computer's move for `p` at `level` (0 easy .. 2 hard).
fn best_move(b: &Board, p: u8, level: usize, rng: &mut u64) -> Option<usize> {
    let moves = b.moves(p);
    if moves.is_empty() {
        return None;
    }
    let depth = [1, 3, 5][level.min(2)];
    let mut nodes = 0;
    let mut scored: Vec<(i32, usize)> = moves
        .iter()
        .map(|&m| {
            let mut nb = *b;
            nb.play(m, p);
            (-search(&nb, other(p), depth - 1, -1_000_000, 1_000_000, &mut nodes), m)
        })
        .collect();
    scored.sort_by_key(|s| -s.0);
    // Easy picks among the better half at random.
    let pick = if level == 0 {
        *rng ^= *rng << 13;
        *rng ^= *rng >> 7;
        *rng ^= *rng << 17;
        (*rng as usize) % scored.len().div_ceil(2)
    } else {
        0
    };
    Some(scored[pick].1)
}

fn name(i: usize) -> String {
    format!("{}{}", (b'a' + (i % 8) as u8) as char, i / 8 + 1)
}

fn parse_square(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    if b.len() != 2 || !(b'a'..=b'h').contains(&b[0]) || !(b'1'..=b'8').contains(&b[1]) {
        return None;
    }
    Some((b[1] - b'1') as usize * 8 + (b[0] - b'a') as usize)
}

fn log(s: &str) {
    rt::log(&format!("reversi: {s}"));
}

fn print_board(b: &Board) {
    for r in 0..8 {
        let s: String = (0..8).map(|c| ['.', 'x', 'o'][b.0[r * 8 + c] as usize]).collect();
        rt::println!("{s}");
    }
}

fn cli(args: &[String]) -> i32 {
    match args.first().map(|s| s.as_str()) {
        Some("--play") if args.len() == 2 => {
            let mut b = Board::start();
            let mut p = BLACK;
            let s = &args[1];
            for k in (0..s.len()).step_by(2) {
                let Some(i) = s.get(k..k + 2).and_then(parse_square) else {
                    log(&format!("refused: \"{}\" is not a square", s.get(k..).unwrap_or("")));
                    return 1;
                };
                if b.moves(p).is_empty() {
                    p = other(p);
                }
                if !b.play(i, p) {
                    log(&format!("refused: {} is not a legal move", name(i)));
                    return 1;
                }
                p = other(p);
            }
            print_board(&b);
            log(&format!("black {} white {}", b.count(BLACK), b.count(WHITE)));
            0
        }
        Some("--duel") => {
            let level = args.get(1).and_then(|s| s.parse::<usize>().ok()).unwrap_or(1).min(2);
            let mut b = Board::start();
            let mut p = BLACK;
            let mut rng = 0x9e37_79b9_7f4a_7c15u64;
            let mut turns = 0;
            loop {
                match best_move(&b, p, level, &mut rng) {
                    Some(m) => {
                        b.play(m, p);
                        turns += 1;
                    }
                    None if b.moves(other(p)).is_empty() => break,
                    None => {}
                }
                p = other(p);
            }
            print_board(&b);
            log(&format!("duel at level {level}: {turns} moves, black {} white {}", b.count(BLACK), b.count(WHITE)));
            0
        }
        _ => {
            rt::println!("usage: reversi --play MOVES | --duel LEVEL(0-2)");
            2
        }
    }
}

// ---- window ---------------------------------------------------------------------------------

const SQ: i32 = 60;
const BX: i32 = 24;
const BY: i32 = 72;
const AI_TIMER: u32 = 1;

struct Game {
    board: Board,
    turn: u8,
    last: Option<usize>,
    hover: Option<usize>,
    mode: Segmented,
    new: Button,
    rng: u64,
    history: Vec<(Board, u8, Option<usize>)>,
    undo: Button,
}

impl Game {
    fn vs_ai(&self) -> bool {
        self.mode.selected < 3
    }

    fn over(&self) -> bool {
        self.board.moves(BLACK).is_empty() && self.board.moves(WHITE).is_empty()
    }

    fn after_move(&mut self) {
        self.turn = other(self.turn);
        if self.board.moves(self.turn).is_empty() && !self.over() {
            log(&format!("{} passes", if self.turn == BLACK { "black" } else { "white" }));
            self.turn = other(self.turn);
        }
        if self.over() {
            log(&format!("game over: black {} white {}", self.board.count(BLACK), self.board.count(WHITE)));
        } else if self.vs_ai() && self.turn == WHITE {
            // Let the move show before the computer answers.
            rt::win::timer_set(AI_TIMER, 350);
        }
    }

    fn play(&mut self, i: usize) {
        let before = (self.board, self.turn, self.last);
        if self.board.play(i, self.turn) {
            self.history.push(before);
            self.last = Some(i);
            self.after_move();
        }
    }

    fn event(&mut self, e: &Event) -> bool {
        if self.mode.event(e) || self.new.event(e) {
            self.board = Board::start();
            self.turn = BLACK;
            self.last = None;
            self.history.clear();
            log("new game");
            return true;
        }
        if self.undo.event(e) || ui::is_ctrl(e, b'z') {
            // Against the computer, go back to the last position where it
            // was your turn (taking back its answer too).
            rt::win::timer_set(AI_TIMER, 0);
            while let Some((b, t, l)) = self.history.pop() {
                (self.board, self.turn, self.last) = (b, t, l);
                if !self.vs_ai() || self.turn == BLACK {
                    break;
                }
            }
            return true;
        }
        let at = |x: i32, y: i32| {
            let (c, r) = ((x - BX).div_euclid(SQ), (y - BY).div_euclid(SQ));
            ((0..8).contains(&c) && (0..8).contains(&r)).then_some((r * 8 + c) as usize)
        };
        match e.kind {
            ev::TIMER if e.code == AI_TIMER => {
                rt::win::timer_set(AI_TIMER, 0);
                if self.vs_ai() && self.turn == WHITE && !self.over() {
                    let level = self.mode.selected;
                    if let Some(m) = best_move(&self.board, WHITE, level, &mut self.rng) {
                        self.play(m);
                    }
                }
            }
            ev::MOUSE_MOVE => self.hover = at(e.x, e.y),
            ev::MOUSE_DOWN => {
                if let Some(i) = at(e.x, e.y)
                    && !(self.vs_ai() && self.turn == WHITE)
                {
                    self.play(i);
                }
            }
            ev::KEY_DOWN if e.code == key::ESCAPE => return false,
            _ => {}
        }
        true
    }

    fn draw(&self, win: &mut Window) {
        let t = win.theme;
        let mut c = win.canvas();
        c.clear(t.bg);
        self.mode.draw(&mut c, &t);
        let board = Rect::new(BX, BY, SQ * 8, SQ * 8);
        c.round_rect(board.inset(-6), 10, color::hex(0x1f5f3a));
        let legal = if self.vs_ai() && self.turn == WHITE { Vec::new() } else { self.board.moves(self.turn) };
        for i in 0..64 {
            let r = Rect::new(BX + (i % 8) as i32 * SQ, BY + (i / 8) as i32 * SQ, SQ, SQ);
            c.fill_rect(r.inset(1), color::hex(if (i / 8 + i % 8) % 2 == 0 { 0x2e8b57 } else { 0x2a7f50 }));
            let (cx, cy) = (r.x + SQ / 2, r.y + SQ / 2);
            match self.board.0[i] {
                BLACK => {
                    c.circle(cx + 1, cy + 2, SQ / 2 - 6, color::alpha(color::BLACK, 90));
                    c.circle(cx, cy, SQ / 2 - 6, color::hex(0x1b1c21));
                }
                WHITE => {
                    c.circle(cx + 1, cy + 2, SQ / 2 - 6, color::alpha(color::BLACK, 90));
                    c.circle(cx, cy, SQ / 2 - 6, color::hex(0xf4f4f0));
                }
                _ if legal.contains(&i) => {
                    let a = if self.hover == Some(i) { 160 } else { 70 };
                    c.circle(
                        cx,
                        cy,
                        if self.hover == Some(i) { SQ / 2 - 8 } else { 6 },
                        color::alpha(if self.turn == BLACK { color::BLACK } else { color::WHITE }, a),
                    );
                }
                _ => {}
            }
            if self.last == Some(i) {
                c.round_rect_outline(r.inset(3), 6, color::hex(0xffd35c));
            }
        }
        for k in 0..8 {
            let s = format!("{}", (b'a' + k as u8) as char);
            ui::text_styled(&mut c, BX + k * SQ + SQ / 2 - 4, BY + 8 * SQ + 8, &s, 12.0, Style::Regular, t.text2);
        }
        let sx = BX + 8 * SQ + 30;
        for (k, (label, p)) in [(tr("Black"), BLACK), (tr("White"), WHITE)].iter().enumerate() {
            let y = BY + k as i32 * 70;
            let r = Rect::new(sx, y, 170, 58);
            c.round_rect(r, 10, if self.turn == *p && !self.over() { color::mix(t.surface, t.accent, 14000) } else { t.surface });
            c.circle(sx + 26, y + 29, 16, color::hex(if *p == BLACK { 0x1b1c21 } else { 0xf4f4f0 }));
            ui::text(&mut c, sx + 52, y + 8, label, t.text2);
            ui::text_styled(&mut c, sx + 52, y + 26, &format!("{}", self.board.count(*p)), 22.0, Style::Bold, t.text);
        }
        self.new.draw(&mut c, &t);
        self.undo.draw(&mut c, &t);
        let msg = if self.over() {
            let (b, w) = (self.board.count(BLACK), self.board.count(WHITE));
            if b > w {
                tr("Black wins!")
            } else if w > b {
                tr("White wins!")
            } else {
                tr("A draw")
            }
        } else if self.vs_ai() && self.turn == WHITE {
            tr("The computer is thinking…")
        } else {
            tr("Click a marked square")
        };
        ui::text_styled(&mut c, sx, BY + 250, &msg, 15.0, Style::Bold, t.text);
    }
}

fn main() -> i32 {
    let args = rt::args();
    if !args.is_empty() {
        return cli(&args);
    }
    let modes = [tr("Easy"), tr("Medium"), tr("Hard"), tr("2 players")];
    let refs: Vec<&str> = modes.iter().map(|s| s.as_str()).collect();
    let sx = BX + 8 * SQ + 30;
    let mut seed = [0u8; 8];
    rt::random_fill(&mut seed);
    let mut g = Game {
        board: Board::start(),
        turn: BLACK,
        last: None,
        hover: None,
        mode: Segmented::new(Rect::new(BX, 18, 420, 36), &refs, 1),
        new: Button::new(sx, BY + 160, 170, 36, &tr("New game")).primary(),
        undo: Button::new(sx, BY + 204, 170, 36, &tr("Undo")),
        rng: u64::from_le_bytes(seed) | 1,
        history: Vec::new(),
    };
    let mut win = Window::new(&tr("Reversi"), sx + 200, BY + 8 * SQ + 36);
    log("ready");
    ui::App::run(&mut win, |win, e| {
        if !g.event(e) {
            return false;
        }
        g.draw(win);
        true
    })
}
