//! Sudoku: fill the grid so every row, column and 3×3 box holds 1-9 once.
//! Puzzles are generated here, each with exactly one solution (checked by
//! the solver while cells are removed). Click a cell and type a digit;
//! Backspace clears it. Hint fills one cell; Check marks mistakes.
//!
//! From a terminal: `sudoku --solve GRID` (81 characters, digits and `.` or
//! `0` for blanks) prints the solution or says why there is none;
//! `sudoku --new easy|medium|hard [SEED]` prints a new puzzle.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use abi::{Event, Rect, ev, key};
use ui::{Button, Segmented, Style, Window, tr};

rt::entry!(main);

type Grid = [u8; 81];

// ---- solver -------------------------------------------------------------------------------------

fn box_of(i: usize) -> usize {
    (i / 27) * 3 + (i % 9) / 3
}

/// Candidate masks (bit d for digit d) per row, column and box; None if
/// the givens already break a rule.
fn masks(g: &Grid) -> Option<([u16; 9], [u16; 9], [u16; 9])> {
    let (mut r, mut c, mut b) = ([0u16; 9], [0u16; 9], [0u16; 9]);
    for (i, &d) in g.iter().enumerate() {
        if d == 0 {
            continue;
        }
        let bit = 1 << d;
        if r[i / 9] & bit != 0 || c[i % 9] & bit != 0 || b[box_of(i)] & bit != 0 {
            return None;
        }
        r[i / 9] |= bit;
        c[i % 9] |= bit;
        b[box_of(i)] |= bit;
    }
    Some((r, c, b))
}

/// Count solutions up to `limit`, keeping the first in `out`. Depth-first,
/// always on the empty cell with the fewest candidates; `budget` bounds the
/// work so a pathological grid cannot hang the program.
fn count(g: &mut Grid, rows: &mut [u16; 9], cols: &mut [u16; 9], boxes: &mut [u16; 9], limit: u32, out: &mut Option<Grid>, budget: &mut u32) -> u32 {
    if *budget == 0 {
        return limit; // treat as "too many to tell"
    }
    *budget -= 1;
    let mut best = None;
    let mut best_n = 10;
    for i in 0..81 {
        if g[i] == 0 {
            let free = !(rows[i / 9] | cols[i % 9] | boxes[box_of(i)]) & 0x3fe;
            let n = free.count_ones();
            if n < best_n {
                best_n = n;
                best = Some((i, free));
                if n <= 1 {
                    break;
                }
            }
        }
    }
    let Some((i, free)) = best else {
        if out.is_none() {
            *out = Some(*g);
        }
        return 1;
    };
    let mut found = 0;
    for d in 1..=9u8 {
        let bit = 1u16 << d;
        if free & bit == 0 {
            continue;
        }
        g[i] = d;
        rows[i / 9] |= bit;
        cols[i % 9] |= bit;
        boxes[box_of(i)] |= bit;
        found += count(g, rows, cols, boxes, limit - found, out, budget);
        rows[i / 9] &= !bit;
        cols[i % 9] &= !bit;
        boxes[box_of(i)] &= !bit;
        g[i] = 0;
        if found >= limit {
            break;
        }
    }
    found
}

#[derive(Debug, PartialEq, Eq)]
enum Solved {
    One(Grid),
    Many(Grid),
    None,
    /// The givens break a rule.
    Contradiction,
}

fn solve(g: &Grid) -> Solved {
    let Some((mut r, mut c, mut b)) = masks(g) else { return Solved::Contradiction };
    let mut g2 = *g;
    let mut out = None;
    let mut budget = 2_000_000;
    match count(&mut g2, &mut r, &mut c, &mut b, 2, &mut out, &mut budget) {
        0 => Solved::None,
        1 => Solved::One(out.unwrap_or(*g)),
        _ => Solved::Many(out.unwrap_or(*g)),
    }
}

fn parse(s: &str) -> Result<Grid, String> {
    let cells: Vec<char> = s.chars().filter(|c| !c.is_whitespace() && *c != '|' && *c != '-' && *c != '+').collect();
    if cells.len() != 81 {
        return Err(format!("a grid has 81 cells, not {}", cells.len()));
    }
    let mut g = [0u8; 81];
    for (i, ch) in cells.iter().enumerate() {
        g[i] = match ch {
            '.' | '0' => 0,
            '1'..='9' => *ch as u8 - b'0',
            _ => return Err(format!("\"{ch}\" is not a digit")),
        };
    }
    Ok(g)
}

fn text(g: &Grid) -> String {
    g.iter().map(|&d| if d == 0 { '.' } else { (b'0' + d) as char }).collect()
}

// ---- generator ----------------------------------------------------------------------------------

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        // xorshift64*
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    fn shuffle<T>(&mut self, v: &mut [T]) {
        for i in (1..v.len()).rev() {
            let j = self.below(i + 1);
            v.swap(i, j);
        }
    }
}

/// Cells left given for each level.
const LEVELS: [(&str, usize); 3] = [("easy", 40), ("medium", 32), ("hard", 26)];

/// A puzzle with one solution and about `givens` cells filled.
fn generate(seed: u64, givens: usize) -> (Grid, Grid) {
    let mut rng = Rng(seed | 1);
    // A full grid: a known pattern, then rows within bands, bands, columns
    // within stacks, stacks and digits shuffled (all keep it valid).
    let mut digits = [1u8, 2, 3, 4, 5, 6, 7, 8, 9];
    rng.shuffle(&mut digits);
    let order = |rng: &mut Rng| {
        let mut bands = [0usize, 1, 2];
        rng.shuffle(&mut bands);
        let mut v = Vec::new();
        for b in bands {
            let mut inner = [0usize, 1, 2];
            rng.shuffle(&mut inner);
            v.extend(inner.iter().map(|i| b * 3 + i));
        }
        v
    };
    let rows = order(&mut rng);
    let cols = order(&mut rng);
    let mut full = [0u8; 81];
    for (r, &rr) in rows.iter().enumerate() {
        for (c, &cc) in cols.iter().enumerate() {
            full[r * 9 + c] = digits[(rr * 3 + rr / 3 + cc) % 9];
        }
    }
    // Remove cells in random order while the solution stays unique.
    let mut puzzle = full;
    let mut cells: Vec<usize> = (0..81).collect();
    rng.shuffle(&mut cells);
    let mut filled = 81;
    for i in cells {
        if filled <= givens {
            break;
        }
        let keep = puzzle[i];
        puzzle[i] = 0;
        if matches!(solve(&puzzle), Solved::One(_)) {
            filled -= 1;
        } else {
            puzzle[i] = keep;
        }
    }
    (puzzle, full)
}

fn log(s: &str) {
    rt::log(&format!("sudoku: {s}"));
}

fn cli(args: &[String]) -> i32 {
    match args.first().map(|s| s.as_str()) {
        Some("--solve") => {
            let Some(s) = args.get(1) else { return usage() };
            match parse(s).map(|g| solve(&g)) {
                Ok(Solved::One(g)) => {
                    rt::println!("{}", text(&g));
                    log("solved: one solution");
                    0
                }
                Ok(Solved::Many(g)) => {
                    rt::println!("{}", text(&g));
                    log("refused: more than one solution (one of them printed)");
                    1
                }
                Ok(Solved::None) => {
                    log("refused: no solution");
                    rt::println!("sudoku: no solution");
                    1
                }
                Ok(Solved::Contradiction) => {
                    log("refused: the givens break a rule");
                    rt::println!("sudoku: a digit appears twice in a row, column or box");
                    1
                }
                Err(e) => {
                    log(&format!("refused: {e}"));
                    rt::println!("sudoku: {e}");
                    1
                }
            }
        }
        Some("--new") => {
            let level = args.get(1).map(|s| s.as_str()).unwrap_or("medium");
            let Some(&(_, givens)) = LEVELS.iter().find(|(n, _)| *n == level) else {
                log(&format!("refused level \"{level}\""));
                rt::println!("sudoku: the levels are easy, medium and hard");
                return 1;
            };
            let seed = match args.get(2) {
                Some(s) => match s.parse::<u64>() {
                    Ok(v) => v,
                    Err(_) => {
                        log("refused: the seed is not a number");
                        rt::println!("sudoku: the seed must be a number");
                        return 1;
                    }
                },
                None => rt::time::uptime_ns(),
            };
            let (p, _) = generate(seed, givens);
            let n = p.iter().filter(|&&d| d != 0).count();
            let unique = matches!(solve(&p), Solved::One(_));
            rt::println!("{}", text(&p));
            log(&format!("new {level} puzzle: {n} givens, unique solution: {unique}"));
            0
        }
        _ => usage(),
    }
}

fn usage() -> i32 {
    rt::println!("usage: sudoku [--solve GRID81 | --new easy|medium|hard [SEED]]");
    2
}

// ---- window -------------------------------------------------------------------------------------

const CELL: i32 = 52;
const GX: i32 = 24;
const GY: i32 = 76;

struct Game {
    givens: Grid,
    grid: Grid,
    solution: Grid,
    cursor: usize,
    checked: bool,
    level: Segmented,
    new: Button,
    hint: Button,
    check: Button,
    won: bool,
}

impl Game {
    fn new() -> Game {
        let levels = [tr("Easy"), tr("Medium"), tr("Hard")];
        let refs: Vec<&str> = levels.iter().map(|s| s.as_str()).collect();
        let mut g = Game {
            givens: [0; 81],
            grid: [0; 81],
            solution: [0; 81],
            cursor: 40,
            checked: false,
            level: Segmented::new(Rect::new(GX, 18, 280, 36), &refs, 0),
            new: Button::new(GX + 9 * CELL + 24, GY, 150, 38, &tr("New game")).primary(),
            hint: Button::new(GX + 9 * CELL + 24, GY + 50, 150, 38, &tr("Hint")),
            check: Button::new(GX + 9 * CELL + 24, GY + 100, 150, 38, &tr("Check")),
            won: false,
        };
        g.start();
        g
    }

    fn start(&mut self) {
        let mut seed = [0u8; 8];
        rt::random_fill(&mut seed);
        let (p, s) = generate(u64::from_le_bytes(seed), LEVELS[self.level.selected.min(2)].1);
        self.givens = p;
        self.grid = p;
        self.solution = s;
        self.checked = false;
        self.won = false;
        log(&format!("new {} game", LEVELS[self.level.selected.min(2)].0));
    }

    fn set(&mut self, d: u8) {
        if self.givens[self.cursor] == 0 && !self.won {
            self.grid[self.cursor] = d;
            self.checked = false;
            if self.grid == self.solution {
                self.won = true;
                log("solved");
            }
        }
    }

    fn event(&mut self, e: &Event) -> bool {
        if self.level.event(e) || self.new.event(e) {
            self.start();
        }
        if self.hint.event(e)
            && let Some(i) = (0..81).map(|k| (self.cursor + k) % 81).find(|&i| self.grid[i] != self.solution[i])
        {
            self.cursor = i;
            self.grid[i] = self.solution[i];
            if self.grid == self.solution {
                self.won = true;
            }
        }
        if self.check.event(e) {
            self.checked = true;
        }
        match e.kind {
            ev::MOUSE_DOWN => {
                let (cx, cy) = ((e.x - GX).div_euclid(CELL), (e.y - GY).div_euclid(CELL));
                if (0..9).contains(&cx) && (0..9).contains(&cy) {
                    self.cursor = (cy * 9 + cx) as usize;
                }
            }
            ev::KEY_DOWN => match e.code {
                key::ESCAPE => return false,
                key::LEFT => self.cursor = self.cursor / 9 * 9 + (self.cursor % 9 + 8) % 9,
                key::RIGHT => self.cursor = self.cursor / 9 * 9 + (self.cursor % 9 + 1) % 9,
                key::UP => self.cursor = (self.cursor + 72) % 81,
                key::DOWN => self.cursor = (self.cursor + 9) % 81,
                key::BACKSPACE | key::DELETE => self.set(0),
                _ => {
                    if let Some(ch) = char::from_u32(e.ch).filter(|c| ('1'..='9').contains(c)) {
                        self.set(ch as u8 - b'0');
                    }
                }
            },
            _ => {}
        }
        true
    }

    fn draw(&mut self, win: &mut Window) {
        let t = win.theme;
        let mut c = win.canvas();
        c.clear(t.bg);
        self.level.draw(&mut c, &t);
        let conflicts = |g: &Grid, i: usize| {
            let d = g[i];
            d != 0 && (0..81).any(|j| j != i && g[j] == d && (j / 9 == i / 9 || j % 9 == i % 9 || box_of(j) == box_of(i)))
        };
        let sel = self.cursor;
        for i in 0..81 {
            let r = Rect::new(GX + (i % 9) as i32 * CELL, GY + (i / 9) as i32 * CELL, CELL, CELL);
            let same_unit = i / 9 == sel / 9 || i % 9 == sel % 9 || box_of(i) == box_of(sel);
            let bg = if i == sel {
                ui::color::mix(t.surface, t.accent, 22000)
            } else if self.grid[sel] != 0 && self.grid[i] == self.grid[sel] {
                ui::color::mix(t.surface, t.accent, 13000)
            } else if same_unit {
                ui::color::mix(t.surface, t.accent, 5000)
            } else {
                t.surface
            };
            c.fill_rect(r, bg);
            c.rect(r, t.border);
            let d = self.grid[i];
            if d != 0 {
                let wrong = conflicts(&self.grid, i) || (self.checked && self.givens[i] == 0 && d != self.solution[i]);
                let col = if wrong {
                    t.danger
                } else if self.givens[i] != 0 {
                    t.text
                } else {
                    t.accent
                };
                let s = format!("{d}");
                let style = if self.givens[i] != 0 { Style::Bold } else { Style::Regular };
                let w = ui::fonts().measure(&s, 26.0, style);
                ui::text_styled(&mut c, r.x + (CELL - w) / 2, r.y + 12, &s, 26.0, style, col);
            }
        }
        // Thick lines between boxes.
        for k in 0..=3 {
            let p = k * 3 * CELL;
            c.fill_rect(Rect::new(GX + p - 1, GY - 1, 3, 9 * CELL + 2), t.text);
            c.fill_rect(Rect::new(GX - 1, GY + p - 1, 9 * CELL + 2, 3), t.text);
        }
        self.new.draw(&mut c, &t);
        self.hint.draw(&mut c, &t);
        self.check.draw(&mut c, &t);
        let left = self.grid.iter().filter(|&&d| d == 0).count();
        let (msg, col) = if self.won { (tr("Solved!"), t.accent) } else { (format!("{} {}", left, tr("cells to fill")), t.text2) };
        ui::text_styled(&mut c, GX + 9 * CELL + 24, GY + 170, &msg, 16.0, Style::Bold, col);
    }
}

fn main() -> i32 {
    let args = rt::args();
    if !args.is_empty() {
        return cli(&args);
    }
    let mut win = Window::new(&tr("Sudoku"), GX * 2 + 9 * CELL + 200, GY + 9 * CELL + 30);
    let mut game = Game::new();
    game.draw(&mut win);
    win.present();
    ui::App::run(&mut win, |win, e| {
        if !game.event(e) {
            return false;
        }
        game.draw(win);
        true
    })
}
