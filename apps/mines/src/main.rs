//! Mines: 9x9 field, 10 mines. Left click reveals, right click flags,
//! clicking a revealed number with enough flags reveals its neighbours.
#![no_std]
#![no_main]

extern crate alloc;

use abi::{Rect, ev, key};
use ui::{Button, Icon, Style, Window, color, fonts, tr};

rt::entry!(main);

const N: i32 = 9;
const MINES: usize = 10;
const CELL: i32 = 36;
const TOP: i32 = 64;
const PAD: i32 = 14;

#[derive(Clone, Copy, PartialEq)]
enum State {
    Ready,
    Playing,
    Won,
    Lost,
}

struct Game {
    mine: [[bool; 9]; 9],
    open: [[bool; 9]; 9],
    flag: [[bool; 9]; 9],
    state: State,
    start_ms: u64,
    end_ms: u64,
    seed: u64,
    hover: Option<(i32, i32)>,
    boom: Option<(i32, i32)>,
    pressed: bool,
}

impl Game {
    fn new(seed: u64) -> Game {
        Game { mine: [[false; 9]; 9], open: [[false; 9]; 9], flag: [[false; 9]; 9], state: State::Ready, start_ms: 0, end_ms: 0, seed, hover: None, boom: None, pressed: false }
    }
    fn rand(&mut self) -> u64 {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 7;
        self.seed ^= self.seed << 17;
        self.seed
    }
    /// Place mines avoiding (sx, sy) and its neighbours (first click is always safe).
    fn place(&mut self, sx: i32, sy: i32) {
        let mut placed = 0;
        while placed < MINES {
            let x = (self.rand() % N as u64) as i32;
            let y = (self.rand() % N as u64) as i32;
            if (x - sx).abs() <= 1 && (y - sy).abs() <= 1 || self.mine[y as usize][x as usize] {
                continue;
            }
            self.mine[y as usize][x as usize] = true;
            placed += 1;
        }
    }
    fn count(&self, x: i32, y: i32) -> usize {
        let mut n = 0;
        for dy in -1..=1 {
            for dx in -1..=1 {
                let (nx, ny) = (x + dx, y + dy);
                if (0..N).contains(&nx) && (0..N).contains(&ny) && self.mine[ny as usize][nx as usize] {
                    n += 1;
                }
            }
        }
        n
    }
    fn flags_around(&self, x: i32, y: i32) -> usize {
        let mut n = 0;
        for dy in -1..=1 {
            for dx in -1..=1 {
                let (nx, ny) = (x + dx, y + dy);
                if (0..N).contains(&nx) && (0..N).contains(&ny) && self.flag[ny as usize][nx as usize] {
                    n += 1;
                }
            }
        }
        n
    }
    fn reveal(&mut self, x: i32, y: i32) {
        if !(0..N).contains(&x) || !(0..N).contains(&y) {
            return;
        }
        let (ux, uy) = (x as usize, y as usize);
        if self.open[uy][ux] || self.flag[uy][ux] {
            return;
        }
        self.open[uy][ux] = true;
        if self.mine[uy][ux] {
            self.state = State::Lost;
            self.boom = Some((x, y));
            self.end_ms = rt::time::uptime_ms();
            return;
        }
        if self.count(x, y) == 0 {
            for dy in -1..=1 {
                for dx in -1..=1 {
                    if dx != 0 || dy != 0 {
                        self.reveal(x + dx, y + dy);
                    }
                }
            }
        }
    }
    fn click(&mut self, x: i32, y: i32) {
        if self.state == State::Won || self.state == State::Lost {
            return;
        }
        if self.state == State::Ready {
            self.place(x, y);
            self.state = State::Playing;
            self.start_ms = rt::time::uptime_ms();
        }
        let (ux, uy) = (x as usize, y as usize);
        if self.open[uy][ux] {
            // chord
            if self.count(x, y) == self.flags_around(x, y) {
                for dy in -1..=1 {
                    for dx in -1..=1 {
                        self.reveal(x + dx, y + dy);
                    }
                }
            }
        } else {
            self.reveal(x, y);
        }
        self.check_win();
    }
    fn check_win(&mut self) {
        if self.state != State::Playing {
            return;
        }
        let mut closed = 0;
        for y in 0..9 {
            for x in 0..9 {
                if !self.open[y][x] {
                    closed += 1;
                }
            }
        }
        if closed == MINES {
            self.state = State::Won;
            self.end_ms = rt::time::uptime_ms();
            for y in 0..9 {
                for x in 0..9 {
                    if self.mine[y][x] {
                        self.flag[y][x] = true;
                    }
                }
            }
        }
    }
    fn flags(&self) -> usize {
        self.flag.iter().flatten().filter(|&&f| f).count()
    }
}

const NUM_COLORS: [u32; 9] = [0, 0x2f6fe0, 0x2a9d5c, 0xe5484d, 0x5340d6, 0xb45c2a, 0x0f9d9a, 0x333333, 0x777777];

fn main() -> i32 {
    let w = PAD * 2 + N * CELL;
    let h = TOP + N * CELL + PAD;
    let mut win = Window::new(&ui::icons::app_name("mines", ui::lang()), w, h);
    let mut game = Game::new(rt::time::now_ms() | 1);
    let mut reset = Button::new(w / 2 - 50, 14, 100, 36, &tr("New game")).primary();
    rt::win::timer_set(1, 1000);
    ui::App::run(&mut win, |win, e| {
        if reset.event(e) || (e.kind == ev::KEY_DOWN && (e.code == key::f(2) || e.code == key::letter(b'n'))) {
            game = Game::new(rt::time::now_ms() | 1);
        }
        let cell_at = |x: i32, y: i32| -> Option<(i32, i32)> {
            let cx = (x - PAD).div_euclid(CELL);
            let cy = (y - TOP).div_euclid(CELL);
            if x >= PAD && y >= TOP && cx < N && cy < N { Some((cx, cy)) } else { None }
        };
        match e.kind {
            ev::MOUSE_MOVE => game.hover = cell_at(e.x, e.y),
            ev::MOUSE_DOWN => {
                game.pressed = true;
                if let Some((x, y)) = cell_at(e.x, e.y) {
                    if e.code == abi::button::RIGHT {
                        if game.state == State::Playing && !game.open[y as usize][x as usize] {
                            let f = &mut game.flag[y as usize][x as usize];
                            *f = !*f;
                        }
                    } else if e.code == abi::button::MIDDLE {
                        if game.open[y as usize][x as usize] {
                            game.click(x, y);
                        }
                    }
                }
            }
            ev::MOUSE_UP => {
                game.pressed = false;
                if e.code == abi::button::LEFT {
                    if let Some((x, y)) = cell_at(e.x, e.y) {
                        game.click(x, y);
                    }
                }
            }
            _ => {}
        }
        draw(win, &game, &reset);
        true
    })
}

fn draw(win: &mut Window, g: &Game, reset: &Button) {
    let t = win.theme;
    win.clear();
    let mut c = win.canvas();
    // counters
    let left = MINES as i32 - g.flags() as i32;
    let secs = match g.state {
        State::Ready => 0,
        State::Playing => (rt::time::uptime_ms() - g.start_ms) / 1000,
        _ => (g.end_ms - g.start_ms) / 1000,
    };
    let pill = |c: &mut ui::Canvas, x: i32, s: &str, icon: Icon| {
        let r = Rect::new(x, 18, 76, 30);
        c.round_rect(r, 15, t.surface);
        c.round_rect_outline(r, 15, t.border);
        ui::icons::draw(c, icon, r.x + 6, r.y + 5, 20);
        fonts().draw(c, r.x + 32, r.y + 5, s, 14.0, Style::Bold, t.text);
    };
    pill(&mut c, PAD, &alloc::format!("{}", left), Icon::Mines);
    pill(&mut c, PAD + N * CELL - 76, &alloc::format!("{}", secs.min(999)), Icon::TaskManager);
    reset.draw(&mut c, &t);
    for y in 0..N {
        for x in 0..N {
            let r = Rect::new(PAD + x * CELL + 2, TOP + y * CELL + 2, CELL - 4, CELL - 4);
            let (ux, uy) = (x as usize, y as usize);
            let open = g.open[uy][ux] || (g.state == State::Lost && g.mine[uy][ux]);
            if open {
                let bg = if g.boom == Some((x, y)) { t.danger } else { t.surface_hover };
                c.round_rect(r, 6, bg);
                if g.mine[uy][ux] {
                    c.circle(r.x + r.w / 2, r.y + r.h / 2, 8, color::hex(0x1d1d1d));
                    c.circle(r.x + r.w / 2 - 3, r.y + r.h / 2 - 3, 2, color::WHITE);
                } else {
                    let n = g.count(x, y);
                    if n > 0 {
                        let s = alloc::format!("{}", n);
                        let w = fonts().measure(&s, 16.0, Style::Bold);
                        let col = if t.dark { color::lighten(color::hex(NUM_COLORS[n]), 20000) } else { color::hex(NUM_COLORS[n]) };
                        fonts().draw(&mut c, r.x + (r.w - w) / 2, r.y + 6, &s, 16.0, Style::Bold, col);
                    }
                }
            } else {
                let hover = g.hover == Some((x, y)) && matches!(g.state, State::Ready | State::Playing);
                let bg = if hover { color::lighten(t.accent, 12000) } else { t.accent };
                c.round_rect(r, 6, bg);
                c.round_rect(Rect::new(r.x, r.y, r.w, r.h / 2), 6, color::alpha(color::WHITE, 40));
                if g.flag[uy][ux] {
                    let fx = r.x + r.w / 2 - 2;
                    c.fill_rect(Rect::new(fx, r.y + 8, 2, 18), color::WHITE);
                    for i in 0..8 {
                        c.hline(fx + 2, r.y + 8 + i / 2, 10 - i, color::hex(0xe5484d));
                        c.hline(fx + 2, r.y + 15 - i / 2, 10 - i, color::hex(0xe5484d));
                    }
                }
            }
        }
    }
    let msg = match g.state {
        State::Won => Some(tr("You win!")),
        State::Lost => Some(tr("Game over")),
        _ => None,
    };
    if let Some(m) = msg {
        let bw = fonts().measure(&m, 20.0, Style::Bold) + 40;
        let r = Rect::new((win_w() - bw) / 2, TOP + N * CELL / 2 - 26, bw, 52);
        c.shadow(r, 12, 14, 4, color::alpha(color::BLACK, 90));
        c.round_rect(r, 12, color::alpha(t.bg, 235));
        c.round_rect_outline(r, 12, t.border);
        fonts().draw(&mut c, r.x + 20, r.y + 12, &m, 20.0, Style::Bold, if g.state == State::Won { t.accent } else { t.danger });
    }
}

fn win_w() -> i32 {
    PAD * 2 + N * CELL
}
