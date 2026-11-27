//! Chess: Thai chess (makruk) and international chess. Play against the
//! computer (three levels), with a friend at the same screen, or watch the
//! computer play itself. Rules and engine: libs/chess-rules.
//!
//! From a terminal (used by the tests):
//! - `chess --play makruk|chess MOVE...` plays moves from the start and
//!   prints the position (an illegal move is refused);
//! - `chess --fen makruk|chess FEN` checks a position;
//! - `chess --best makruk|chess LEVEL FEN` prints the engine's move;
//! - `chess --aivsai makruk|chess LEVEL MAXPLIES SEED` plays a game
//!   engine against engine and prints how it ended;
//! - `chess --perft makruk|chess DEPTH` counts positions.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use abi::{Event, Rect, ev, key};
use chess_rules::search::{self, Level};
use chess_rules::{Game, Move, Position, Variant, is_black, kind};
use ui::icons::Bitmap;
use ui::{Button, Segmented, Style, Window, color, tr};

rt::entry!(main);

fn log(s: &str) {
    rt::log(&format!("chess: {s}"));
}

fn variant_of(s: &str) -> Option<Variant> {
    match s {
        "makruk" | "thai" => Some(Variant::Makruk),
        "chess" | "international" => Some(Variant::Chess),
        _ => None,
    }
}

fn vname(v: Variant) -> &'static str {
    if v == Variant::Makruk { "makruk" } else { "chess" }
}

fn now() -> u64 {
    rt::time::uptime_ms()
}

// ---- command line -------------------------------------------------------------------------------

fn refuse(msg: &str) -> i32 {
    rt::println!("chess: {msg}");
    log(&format!("refused: {msg}"));
    1
}

fn cli(args: &[String]) -> i32 {
    let arg = |i: usize| args.get(i).map(|s| s.as_str());
    let Some(v) = arg(1).and_then(variant_of) else {
        if arg(1).is_some() {
            return refuse(&format!("unknown game \"{}\" (makruk or chess)", arg(1).unwrap_or("")));
        }
        return usage();
    };
    match arg(0) {
        Some("--play") => {
            let mut g = Game::new(v);
            for (i, m) in args[2..].iter().enumerate() {
                let Some(mv) = g.pos.parse_move(m) else {
                    return refuse(&format!("move {} \"{m}\" is not legal in {}", i + 1, g.pos.fen()));
                };
                g.play(mv);
            }
            let end = g.outcome().map(|o| o.text()).unwrap_or("game goes on");
            rt::println!("{}\n{}", g.pos.fen(), end);
            log(&format!("{} after {}: {} ({})", vname(v), g.notation.join(" "), g.pos.fen(), end));
            0
        }
        Some("--fen") => {
            let fen = args[2..].join(" ");
            match Position::from_fen(&fen, v) {
                Ok(p) => {
                    log(&format!("{} position ok, {} legal moves", vname(v), p.legal_moves().len()));
                    0
                }
                Err(e) => refuse(&format!("position \"{fen}\": {e}")),
            }
        }
        Some("--best") => {
            let Some(lv) = arg(2).and_then(search::level) else { return refuse("the levels are easy, medium and hard") };
            let fen = args[3..].join(" ");
            let p = match Position::from_fen(&fen, v) {
                Ok(p) => p,
                Err(e) => return refuse(&format!("position \"{fen}\": {e}")),
            };
            let g = Game::from_position(p);
            match search::best_move(&g, lv, Some(&now), now()) {
                Some(f) => {
                    let san = g.pos.san(f.mv);
                    rt::println!("{san}");
                    log(&format!("best move {san} (score {}, depth {}, {} nodes)", f.score, f.depth, f.nodes));
                    0
                }
                None => refuse("the game is over: no move"),
            }
        }
        Some("--aivsai") => {
            let Some(lv) = arg(2).and_then(search::level) else { return refuse("the levels are easy, medium and hard") };
            let max: usize = match arg(3).map(|s| s.parse()) {
                Some(Ok(n)) if (1..=1000).contains(&n) => n,
                _ => return refuse("the move limit must be 1 to 1000"),
            };
            let seed: u64 = arg(4).and_then(|s| s.parse().ok()).unwrap_or(1);
            let mut g = Game::new(v);
            let t0 = now();
            while g.outcome().is_none() && g.moves.len() < max {
                let Some(f) = search::best_move(&g, lv, Some(&now), seed.wrapping_add(g.moves.len() as u64)) else { break };
                if !g.play(f.mv) {
                    return refuse(&format!("the engine chose an illegal move {}", f.mv.uci()));
                }
            }
            let end = g.outcome().map(|o| o.text()).unwrap_or("stopped at the move limit");
            rt::println!("{end}");
            log(&format!("ai-vs-ai {}: {} plies in {} ms, {end}", vname(v), g.moves.len(), now() - t0));
            0
        }
        Some("--perft") => {
            let d: u32 = match arg(2).map(|s| s.parse()) {
                Some(Ok(d)) if (1..=4).contains(&d) => d,
                _ => return refuse("perft depth must be 1 to 4"),
            };
            let n = chess_rules::perft(&Position::start(v), d);
            rt::println!("{n}");
            log(&format!("perft {} {d} = {n}", vname(v)));
            0
        }
        _ => usage(),
    }
}

fn usage() -> i32 {
    rt::println!("usage: chess [--play|--fen|--best|--aivsai|--perft] makruk|chess ...");
    2
}

// ---- pieces -------------------------------------------------------------------------------------

macro_rules! piece_png {
    ($($n:literal),*) => {
        [$(($n, include_bytes!(concat!("../pieces/", $n, ".png")) as &[u8])),*]
    };
}

const PNGS: [(&str, &[u8]); 20] =
    piece_png!("wp", "wn", "wb", "wr", "wq", "wk", "wc", "ws", "wm", "wt", "bp", "bn", "bb", "br", "bq", "bk", "bc", "bs", "bm", "bt");

struct Pieces(Vec<(&'static str, Bitmap)>);

impl Pieces {
    fn load() -> Pieces {
        Pieces(PNGS.iter().filter_map(|(n, d)| image::decode(d).ok().map(|im| (*n, ui::icons::bitmap_from_argb8(im.width, im.height, &im.pixels)))).collect())
    }

    fn get(&self, p: u8, v: Variant) -> Option<&Bitmap> {
        let side = if is_black(p) { 'b' } else { 'w' };
        let letter = match (kind(p), v) {
            (chess_rules::PAWN, Variant::Makruk) => 'c',
            (chess_rules::BISHOP, Variant::Makruk) => 's',
            (chess_rules::QUEEN, Variant::Makruk) => 'm',
            (chess_rules::KING, Variant::Makruk) => 't',
            (k, _) => b" pnbrqk"[k as usize] as char,
        };
        let mut name = [0u8; 2];
        name[0] = side as u8;
        name[1] = letter as u8;
        let name = core::str::from_utf8(&name).ok()?;
        self.0.iter().find(|(n, _)| *n == name).map(|(_, b)| b)
    }
}

// ---- window -------------------------------------------------------------------------------------

const SQ: i32 = 72;
const BX: i32 = 40;
const BY: i32 = 28;
const PX: i32 = BX + 8 * SQ + 32;
const W: i32 = PX + 330;
const H: i32 = BY + 8 * SQ + 56;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    HumanVsAi,
    TwoPlayers,
    AiVsAi,
}

struct App {
    game: Game,
    pieces: Pieces,
    variant: Segmented,
    mode: Segmented,
    level: Segmented,
    side: Segmented,
    new: Button,
    undo: Button,
    flip_btn: Button,
    pause: Button,
    flipped: bool,
    paused: bool,
    selected: Option<u8>,
    targets: Vec<Move>,
    thinking: bool,
    note: String,
    announced: bool,
}

impl App {
    fn new() -> App {
        let seg = |y: i32, items: &[String], sel: usize| {
            let refs: Vec<&str> = items.iter().map(|s| s.as_str()).collect();
            Segmented::new(Rect::new(PX, y, 300, 34), &refs, sel)
        };
        App {
            game: Game::new(Variant::Chess),
            pieces: Pieces::load(),
            variant: seg(BY + 22, &[tr("Thai chess"), tr("International")], 1),
            mode: seg(BY + 94, &[tr("You vs AI"), tr("2 players"), tr("AI vs AI")], 0),
            level: seg(BY + 166, &[tr("Easy"), tr("Medium"), tr("Hard")], 1),
            side: seg(BY + 238, &[tr("White"), tr("Black")], 0),
            new: Button::new(PX, BY + 290, 146, 36, &tr("New game")).primary(),
            undo: Button::new(PX + 154, BY + 290, 146, 36, &tr("Take back")),
            flip_btn: Button::new(PX, BY + 334, 146, 36, &tr("Flip board")),
            pause: Button::new(PX + 154, BY + 334, 146, 36, &tr("Pause")),
            flipped: false,
            paused: false,
            selected: None,
            targets: Vec::new(),
            thinking: false,
            note: String::new(),
            announced: false,
        }
    }

    fn v(&self) -> Variant {
        if self.variant.selected == 0 { Variant::Makruk } else { Variant::Chess }
    }

    fn mode(&self) -> Mode {
        match self.mode.selected {
            1 => Mode::TwoPlayers,
            2 => Mode::AiVsAi,
            _ => Mode::HumanVsAi,
        }
    }

    fn level(&self) -> Level {
        [search::EASY, search::MEDIUM, search::HARD][self.level.selected.min(2)]
    }

    fn new_game(&mut self) {
        self.game = Game::new(self.v());
        self.selected = None;
        self.targets.clear();
        self.paused = false;
        self.announced = false;
        self.note.clear();
        self.flipped = self.mode() == Mode::HumanVsAi && self.side.selected == 1;
        log(&format!("new {} game, {}", vname(self.v()), ["you vs ai", "2 players", "ai vs ai"][self.mode.selected.min(2)]));
    }

    /// Does the computer move for the side to move?
    fn ai_turn(&self) -> bool {
        match self.mode() {
            Mode::AiVsAi => !self.paused,
            Mode::TwoPlayers => false,
            Mode::HumanVsAi => self.game.pos.black != (self.side.selected == 1),
        }
    }

    fn square_at(&self, x: i32, y: i32) -> Option<u8> {
        let (f, r) = ((x - BX).div_euclid(SQ), (y - BY).div_euclid(SQ));
        if !(0..8).contains(&f) || !(0..8).contains(&r) {
            return None;
        }
        let (f, r) = if self.flipped { (7 - f, r) } else { (f, 7 - r) };
        Some((r * 8 + f) as u8)
    }

    fn square_rect(&self, sq: u8) -> Rect {
        let (f, r) = ((sq % 8) as i32, (sq / 8) as i32);
        let (cx, cy) = if self.flipped { (7 - f, r) } else { (f, 7 - r) };
        Rect::new(BX + cx * SQ, BY + cy * SQ, SQ, SQ)
    }

    fn play(&mut self, m: Move) {
        let san = self.game.pos.san(m);
        if self.game.play(m) {
            log(&format!("{} {}", if self.game.pos.black { "white" } else { "black" }, san));
        }
        self.selected = None;
        self.targets.clear();
    }

    fn click(&mut self, x: i32, y: i32) {
        let Some(sq) = self.square_at(x, y) else { return };
        if self.ai_turn() || self.game.outcome().is_some() {
            return;
        }
        if let Some(m) = self.targets.iter().filter(|m| m.to == sq).max_by_key(|m| m.promo).copied() {
            self.play(m);
            return;
        }
        let p = self.game.pos.board[sq as usize];
        if p != 0 && is_black(p) == self.game.pos.black {
            self.selected = Some(sq);
            self.targets = self.game.pos.legal_moves().into_iter().filter(|m| m.from == sq).collect();
        } else {
            self.selected = None;
            self.targets.clear();
        }
    }

    /// Let the computer move if it is its turn (called on timer ticks).
    fn tick(&mut self, win: &mut Window) {
        if !self.ai_turn() || self.game.outcome().is_some() {
            return;
        }
        self.thinking = true;
        self.draw(win);
        win.present();
        let seed = now();
        if let Some(f) = search::best_move(&self.game, self.level(), Some(&now), seed) {
            self.note = format!("{} {}, {} {}", tr("depth"), f.depth, f.nodes, tr("positions"));
            self.play(f.mv);
        }
        self.thinking = false;
    }

    fn event(&mut self, win: &mut Window, e: &Event) -> bool {
        if self.variant.event(e) || self.mode.event(e) || self.side.event(e) || self.new.event(e) {
            self.new_game();
        }
        self.level.event(e);
        if self.undo.event(e) {
            // Take back to the last position where a person is to move.
            self.game.undo();
            if self.mode() == Mode::HumanVsAi && self.ai_turn() {
                self.game.undo();
            }
            self.announced = false;
            self.selected = None;
            self.targets.clear();
        }
        if self.flip_btn.event(e) {
            self.flipped = !self.flipped;
        }
        if self.pause.event(e) && self.mode() == Mode::AiVsAi {
            self.paused = !self.paused;
        }
        match e.kind {
            ev::MOUSE_DOWN => self.click(e.x, e.y),
            ev::TIMER => self.tick(win),
            ev::KEY_DOWN if e.code == key::ESCAPE => {
                if self.selected.is_some() {
                    self.selected = None;
                    self.targets.clear();
                } else {
                    return false;
                }
            }
            _ => {}
        }
        if let Some(o) = self.game.outcome()
            && !self.announced
        {
            self.announced = true;
            log(&format!("game over after {} plies: {}", self.game.moves.len(), o.text()));
        }
        true
    }

    fn draw(&mut self, win: &mut Window) {
        let t = win.theme;
        let v = self.v();
        let mut c = win.canvas();
        c.clear(t.bg);
        // Board: classic two-tone for chess; one wood tone with lines for makruk.
        // Green and cream for chess; one wood tone with lines for makruk.
        let (light, dark) =
            if v == Variant::Chess { (color::rgb(238, 238, 210), color::rgb(118, 150, 86)) } else { (color::rgb(232, 196, 140), color::rgb(232, 196, 140)) };
        let last = self.game.moves.last().copied();
        let check_sq = if self.game.pos.in_check() { Some(self.game.pos.king(self.game.pos.black)) } else { None };
        for sq in 0..64u8 {
            let r = self.square_rect(sq);
            let dark_sq = (sq % 8 + sq / 8) % 2 == 0;
            let mut col = if dark_sq { dark } else { light };
            if last.is_some_and(|m| m.from == sq || m.to == sq) {
                col = if v == Variant::Chess { color::rgb(186, 202, 68) } else { color::mix(col, color::rgb(246, 226, 80), 30000) };
            }
            if Some(sq) == self.selected {
                col = color::mix(col, t.accent, 30000);
            }
            if Some(sq) == check_sq {
                col = color::mix(col, color::rgb(230, 60, 50), 36000);
            }
            c.fill_rect(r, col);
            if v == Variant::Makruk {
                c.rect(r, color::rgb(120, 80, 40));
            }
            let p = self.game.pos.board[sq as usize];
            if p != 0
                && let Some(b) = self.pieces.get(p, v)
            {
                ui::icons::blit(&mut c, b, r.x + 4, r.y + 4, 64, None);
            }
            // Coordinates in the corners of the edge squares, in the other square colour.
            let other = if v == Variant::Chess { if dark_sq { light } else { dark } } else { color::rgb(120, 80, 40) };
            let (vf, vr) = {
                let rr = self.square_rect(sq);
                ((rr.x - BX) / SQ, (rr.y - BY) / SQ)
            };
            if vf == 0 {
                let rank = [b'1' + sq / 8];
                ui::text_styled(&mut c, r.x + 4, r.y + 2, core::str::from_utf8(&rank).unwrap_or(""), 12.0, Style::Bold, other);
            }
            if vr == 7 {
                let file = [b'a' + sq % 8];
                ui::text_styled(&mut c, r.x + SQ - 11, r.y + SQ - 18, core::str::from_utf8(&file).unwrap_or(""), 12.0, Style::Bold, other);
            }
            if self.targets.iter().any(|m| m.to == sq) {
                let dot = if p != 0 { 30 } else { 16 };
                c.round_rect(Rect::new(r.x + (SQ - dot) / 2, r.y + (SQ - dot) / 2, dot, dot), dot / 2, color::alpha(t.accent, 150));
            }
        }
        // Panel.
        ui::text(&mut c, PX, BY, &tr("Game"), t.text2);
        self.variant.draw(&mut c, &t);
        ui::text(&mut c, PX, BY + 72, &tr("Players"), t.text2);
        self.mode.draw(&mut c, &t);
        ui::text(&mut c, PX, BY + 144, &tr("Computer level"), t.text2);
        self.level.draw(&mut c, &t);
        ui::text(&mut c, PX, BY + 216, &tr("You play"), t.text2);
        self.side.draw(&mut c, &t);
        self.new.draw(&mut c, &t);
        self.undo.draw(&mut c, &t);
        self.flip_btn.draw(&mut c, &t);
        self.pause.label = if self.paused { tr("Resume") } else { tr("Pause") };
        self.pause.enabled = self.mode() == Mode::AiVsAi;
        self.pause.draw(&mut c, &t);
        let status = match self.game.outcome() {
            Some(o) => tr(o.text()),
            None if self.thinking => tr("The computer is thinking…"),
            None => {
                let who = if self.game.pos.black { tr("Black to move") } else { tr("White to move") };
                if self.game.pos.in_check() { format!("{who} · {}", tr("check!")) } else { who }
            }
        };
        let sy = BY + 388;
        ui::text_styled(&mut c, PX, sy, &status, 16.0, Style::Bold, if self.game.outcome().is_some() { t.accent } else { t.text });
        ui::text(&mut c, PX, sy + 26, &self.note, t.text2);
        // The last moves, two per line.
        let lines: Vec<String> = self
            .game
            .notation
            .chunks(2)
            .enumerate()
            .map(|(i, pair)| format!("{}. {}  {}", i + 1, pair[0], pair.get(1).map(|s| s.as_str()).unwrap_or("")))
            .collect();
        let show = 7;
        for (i, l) in lines.iter().skip(lines.len().saturating_sub(show)).enumerate() {
            ui::text(&mut c, PX, sy + 56 + i as i32 * 22, l, t.text);
        }
    }
}

fn main() -> i32 {
    let args = rt::args();
    if !args.is_empty() {
        return cli(&args);
    }
    let mut win = Window::new(&tr("Chess"), W, H);
    let mut app = App::new();
    app.new_game();
    rt::win::timer_set(win.id(), 400);
    ui::App::run(&mut win, |win, e| {
        if !app.event(win, e) {
            return false;
        }
        app.draw(win);
        true
    })
}
