//! 2048: slide every tile left, right, up or down with the arrow keys (or
//! W A S D); two equal tiles that meet merge into their sum. A new 2 (or
//! sometimes 4) appears after every move that changed the board. Tiles glide
//! to their places and new ones grow in. Undo takes back one move; the best
//! score is kept in `/home/.merge`.
//!
//! From a terminal: `merge --play MOVES [SEED]` plays `MOVES` (letters
//! L R U D) from a seeded start and prints the board and the score.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use abi::{Event, Rect, ev, key};
use ui::{Button, Style, Window, color, tr};

rt::entry!(main);

const N: usize = 4;
type Board = [[u32; N]; N];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Dir {
    Left,
    Right,
    Up,
    Down,
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

/// Where each tile of a move came from, for the glide animation:
/// (from row, from col, to row, to col, value before the move).
type Moves = Vec<(usize, usize, usize, usize, u32)>;

/// Slide one line towards index 0. Returns the new line, the points won,
/// and for each source index where it went.
fn slide_line(line: [u32; N]) -> ([u32; N], u32, [Option<usize>; N]) {
    let mut out = [0u32; N];
    let mut dest = [None; N];
    let mut points = 0;
    let mut k = 0;
    let mut last_merged = false;
    for (i, &v) in line.iter().enumerate() {
        if v == 0 {
            continue;
        }
        if k > 0 && out[k - 1] == v && !last_merged {
            out[k - 1] = v * 2;
            points += v * 2;
            dest[i] = Some(k - 1);
            last_merged = true;
        } else {
            out[k] = v;
            dest[i] = Some(k);
            k += 1;
            last_merged = false;
        }
    }
    (out, points, dest)
}

/// The board after a move in `d`, the points, and the tile moves.
fn slide(b: &Board, d: Dir) -> (Board, u32, Moves) {
    let mut nb = [[0u32; N]; N];
    let mut points = 0;
    let mut moves = Vec::new();
    for lane in 0..N {
        // Cells of this lane, in the order they slide (index 0 is the wall).
        let cells: [(usize, usize); N] = core::array::from_fn(|i| match d {
            Dir::Left => (lane, i),
            Dir::Right => (lane, N - 1 - i),
            Dir::Up => (i, lane),
            Dir::Down => (N - 1 - i, lane),
        });
        let line: [u32; N] = core::array::from_fn(|i| b[cells[i].0][cells[i].1]);
        let (out, p, dest) = slide_line(line);
        points += p;
        for i in 0..N {
            nb[cells[i].0][cells[i].1] = out[i];
            if let Some(t) = dest[i] {
                moves.push((cells[i].0, cells[i].1, cells[t].0, cells[t].1, line[i]));
            }
        }
    }
    (nb, points, moves)
}

fn add_tile(b: &mut Board, rng: &mut Rng) -> Option<(usize, usize)> {
    let free: Vec<(usize, usize)> = (0..N * N).map(|i| (i / N, i % N)).filter(|&(r, c)| b[r][c] == 0).collect();
    if free.is_empty() {
        return None;
    }
    let (r, c) = free[rng.below(free.len())];
    b[r][c] = if rng.below(10) == 0 { 4 } else { 2 };
    Some((r, c))
}

fn can_move(b: &Board) -> bool {
    [Dir::Left, Dir::Right, Dir::Up, Dir::Down].iter().any(|&d| slide(b, d).0 != *b)
}

fn log(s: &str) {
    rt::log(&format!("merge: {s}"));
}

const BEST: &str = "/home/.merge";

fn load_best() -> u32 {
    rt::fs::read_to_string(BEST).ok().and_then(|s| s.trim().parse().ok()).unwrap_or(0)
}

// ---- game state -----------------------------------------------------------------------------

struct Game {
    board: Board,
    score: u32,
    best: u32,
    undo: Option<(Board, u32)>,
    rng: Rng,
    won_shown: bool,
    /// Animation: the move being shown, the tile that appeared, and the
    /// step (0 to STEPS).
    moves: Moves,
    born: Option<(usize, usize)>,
    step: u32,
}

impl Game {
    fn new(seed: u64) -> Game {
        let mut g = Game {
            board: [[0; N]; N],
            score: 0,
            best: load_best(),
            undo: None,
            rng: Rng(seed | 1),
            won_shown: false,
            moves: Vec::new(),
            born: None,
            step: STEPS,
        };
        add_tile(&mut g.board, &mut g.rng);
        add_tile(&mut g.board, &mut g.rng);
        g
    }

    fn restart(&mut self) {
        let seed = self.rng.next();
        let best = self.best;
        *self = Game::new(seed);
        self.best = best;
        log("new game");
    }

    /// Play one move; false if nothing moved.
    fn play(&mut self, d: Dir) -> bool {
        let (nb, p, moves) = slide(&self.board, d);
        if nb == self.board {
            return false;
        }
        self.undo = Some((self.board, self.score));
        self.board = nb;
        self.score += p;
        self.born = add_tile(&mut self.board, &mut self.rng);
        self.moves = moves;
        self.step = 0;
        if self.score > self.best {
            self.best = self.score;
            let _ = rt::fs::write(BEST, format!("{}\n", self.best).as_bytes());
        }
        if !self.won_shown && self.board.iter().flatten().any(|&v| v >= 2048) {
            self.won_shown = true;
            log(&format!("reached 2048 with score {}", self.score));
        }
        if !can_move(&self.board) {
            log(&format!("game over, score {}", self.score));
        }
        true
    }
}

fn cli(args: &[String]) -> i32 {
    if args.first().map(|s| s.as_str()) != Some("--play") || args.len() < 2 {
        rt::println!("usage: merge --play MOVES(L R U D) [SEED]");
        return 2;
    }
    let seed = match args.get(2).map(|s| s.parse::<u64>()) {
        None => 1,
        Some(Ok(v)) => v,
        Some(Err(_)) => {
            log("refused: the seed is not a number");
            return 1;
        }
    };
    let mut g = Game::new(seed);
    g.best = 0;
    let mut moved = 0;
    for ch in args[1].chars() {
        let d = match ch.to_ascii_uppercase() {
            'L' => Dir::Left,
            'R' => Dir::Right,
            'U' => Dir::Up,
            'D' => Dir::Down,
            other => {
                log(&format!("refused move \"{other}\""));
                return 1;
            }
        };
        // Keep the board of a test independent of the saved best score.
        let (nb, p, _) = slide(&g.board, d);
        if nb != g.board {
            g.board = nb;
            g.score += p;
            add_tile(&mut g.board, &mut g.rng);
            moved += 1;
        }
    }
    for row in &g.board {
        let cells: Vec<String> = row.iter().map(|v| format!("{v:>5}")).collect();
        rt::println!("{}", cells.join(""));
    }
    log(&format!("{} of {} moves changed the board, score {}", moved, args[1].len(), g.score));
    0
}

// ---- window ---------------------------------------------------------------------------------

const CELL: i32 = 104;
const GAP: i32 = 12;
const BX: i32 = 24;
const BY: i32 = 96;
const SIDE: i32 = N as i32 * CELL + (N as i32 + 1) * GAP;
/// Frames of a move's animation (16 ms each).
const STEPS: u32 = 7;
const TIMER: u32 = 1;

fn tile_color(v: u32, t: &ui::Theme) -> (ui::Px, ui::Px) {
    let (bg, dark_text) = match v {
        2 => (0xeee4da, true),
        4 => (0xede0c8, true),
        8 => (0xf2b179, false),
        16 => (0xf59563, false),
        32 => (0xf67c5f, false),
        64 => (0xf65e3b, false),
        128 => (0xedcf72, false),
        256 => (0xedcc61, false),
        512 => (0xedc850, false),
        1024 => (0xedc53f, false),
        2048 => (0xedc22e, false),
        _ => (0x3c3a32, false),
    };
    let fg = if dark_text { color::hex(0x776e65) } else { color::WHITE };
    let _ = t;
    (color::hex(bg), fg)
}

fn cell_rect(r: f32, c: f32) -> (i32, i32) {
    (BX + GAP + (c * (CELL + GAP) as f32) as i32, BY + GAP + (r * (CELL + GAP) as f32) as i32)
}

fn draw_tile(c: &mut ui::Canvas, t: &ui::Theme, x: i32, y: i32, size: i32, v: u32) {
    let (bg, fg) = tile_color(v, t);
    let off = (CELL - size) / 2;
    c.round_rect(Rect::new(x + off, y + off, size, size), 10, bg);
    let s = format!("{v}");
    let px = if v < 100 {
        44.0
    } else if v < 1000 {
        36.0
    } else {
        28.0
    } * size as f32
        / CELL as f32;
    let w = ui::fonts().measure(&s, px, Style::Bold);
    let h = ui::fonts().line_height(px);
    ui::text_styled(c, x + (CELL - w) / 2, y + (CELL - h) / 2, &s, px, Style::Bold, fg);
}

struct View {
    game: Game,
    new: Button,
    undo: Button,
}

impl View {
    fn draw(&self, win: &mut Window) {
        let t = win.theme;
        let mut c = win.canvas();
        c.clear(t.bg);
        ui::text_styled(&mut c, BX, 22, "2048", 40.0, Style::Bold, t.text);
        for (i, (label, v)) in [(tr("Score"), self.game.score), (tr("Best"), self.game.best)].iter().enumerate() {
            let r = Rect::new(BX + 120 + i as i32 * 115, 20, 105, 56);
            c.round_rect(r, 10, t.surface);
            ui::text_center(&mut c, Rect::new(r.x, r.y + 4, r.w, 20), label, t.text2);
            let s = format!("{v}");
            let w = ui::fonts().measure(&s, 22.0, Style::Bold);
            ui::text_styled(&mut c, r.x + (r.w - w) / 2, r.y + 24, &s, 22.0, Style::Bold, t.text);
        }
        self.new.draw(&mut c, &t);
        self.undo.draw(&mut c, &t);
        c.round_rect(Rect::new(BX, BY, SIDE, SIDE), 14, if t.dark { color::hex(0x3a3833) } else { color::hex(0xbbada0) });
        let empty = if t.dark { color::hex(0x4a4741) } else { color::hex(0xcdc1b4) };
        for r in 0..N {
            for col in 0..N {
                let (x, y) = cell_rect(r as f32, col as f32);
                c.round_rect(Rect::new(x, y, CELL, CELL), 10, empty);
            }
        }
        let g = &self.game;
        if g.step < STEPS {
            // Tiles glide from where they were (ease-out), the new one waits.
            let p = g.step as f32 / STEPS as f32;
            let e = 1.0 - (1.0 - p) * (1.0 - p);
            for &(fr, fc, tr_, tc, v) in &g.moves {
                let (x, y) = cell_rect(fr as f32 + (tr_ as f32 - fr as f32) * e, fc as f32 + (tc as f32 - fc as f32) * e);
                draw_tile(&mut c, &t, x, y, CELL, v);
            }
        } else {
            for (r, row) in g.board.iter().enumerate() {
                for (col, &v) in row.iter().enumerate() {
                    if v != 0 {
                        let (x, y) = cell_rect(r as f32, col as f32);
                        draw_tile(&mut c, &t, x, y, CELL, v);
                    }
                }
            }
        }
        let over = !can_move(&g.board);
        let y = BY + SIDE + 14;
        let msg = if over {
            tr("No moves left. Press New game.")
        } else if g.won_shown {
            tr("You made 2048! Keep going for a higher score.")
        } else {
            tr("Use the arrow keys to slide the tiles.")
        };
        ui::text(&mut c, BX, y, &msg, if over { t.danger } else { t.text2 });
    }

    fn event(&mut self, e: &Event) -> bool {
        if self.new.event(e) {
            self.game.restart();
            return true;
        }
        if self.undo.event(e) || ui::is_ctrl(e, b'z') {
            if let Some((b, s)) = self.game.undo.take() {
                self.game.board = b;
                self.game.score = s;
                self.game.step = STEPS;
            }
            return true;
        }
        if e.kind == ev::TIMER && e.code == TIMER {
            self.game.step += 1;
            if self.game.step >= STEPS {
                self.game.step = STEPS;
                rt::win::timer_set(TIMER, 0);
            }
            return true;
        }
        if e.kind != ev::KEY_DOWN {
            return true;
        }
        let d = match (e.code, char::from_u32(e.ch).map(|c| c.to_ascii_lowercase())) {
            (key::LEFT, _) | (_, Some('a')) => Dir::Left,
            (key::RIGHT, _) | (_, Some('d')) => Dir::Right,
            (key::UP, _) | (_, Some('w')) => Dir::Up,
            (key::DOWN, _) | (_, Some('s')) => Dir::Down,
            (key::ESCAPE, _) => return false,
            _ => return true,
        };
        // A key pressed during an animation finishes it first.
        if self.game.play(d) {
            rt::win::timer_set(TIMER, 16);
        }
        true
    }
}

fn main() -> i32 {
    let args = rt::args();
    if !args.is_empty() {
        return cli(&args);
    }
    let mut seed = [0u8; 8];
    rt::random_fill(&mut seed);
    let w = BX * 2 + SIDE;
    let mut win = Window::new(&tr("2048"), w, BY + SIDE + 48);
    let mut v = View {
        game: Game::new(u64::from_le_bytes(seed)),
        new: Button::new(w - BX - 120, 20, 120, 26, &tr("New game")).primary(),
        undo: Button::new(w - BX - 120, 50, 120, 26, &tr("Undo")),
    };
    log("ready");
    ui::App::run(&mut win, |win, e| {
        if !v.event(e) {
            return false;
        }
        v.draw(win);
        true
    })
}
