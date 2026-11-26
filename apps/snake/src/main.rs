//! Snake: arrow keys / WASD, P or Space to pause, N for a new game.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::collections::VecDeque;

use abi::{Rect, ev, key};
use ui::{Style, Window, color, fonts, tr};

rt::entry!(main);

const GW: i32 = 24;
const GH: i32 = 18;
const CELL: i32 = 24;
const TOP: i32 = 48;

#[derive(Clone, Copy, PartialEq)]
enum Dir {
    Up,
    Down,
    Left,
    Right,
}

struct Game {
    body: VecDeque<(i32, i32)>,
    dir: Dir,
    next: VecDeque<Dir>,
    food: (i32, i32),
    score: u32,
    best: u32,
    over: bool,
    paused: bool,
    seed: u64,
    speed_ms: u64,
}

impl Game {
    fn new(best: u32, seed: u64) -> Game {
        let mut body = VecDeque::new();
        for i in 0..4 {
            body.push_back((8 - i, GH / 2));
        }
        let mut g = Game { body, dir: Dir::Right, next: VecDeque::new(), food: (0, 0), score: 0, best, over: false, paused: false, seed, speed_ms: 120 };
        g.place_food();
        g
    }
    fn rand(&mut self) -> u64 {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 7;
        self.seed ^= self.seed << 17;
        self.seed
    }
    fn place_food(&mut self) {
        loop {
            let f = ((self.rand() % GW as u64) as i32, (self.rand() % GH as u64) as i32);
            if !self.body.contains(&f) {
                self.food = f;
                return;
            }
        }
    }
    fn turn(&mut self, d: Dir) {
        let last = *self.next.back().unwrap_or(&self.dir);
        let opposite = matches!((last, d), (Dir::Up, Dir::Down) | (Dir::Down, Dir::Up) | (Dir::Left, Dir::Right) | (Dir::Right, Dir::Left));
        if !opposite && last != d && self.next.len() < 3 {
            self.next.push_back(d);
        }
    }
    /// Advance one step. Returns 1 when food was eaten, 2 on death.
    fn step(&mut self) -> u8 {
        if self.over || self.paused {
            return 0;
        }
        if let Some(d) = self.next.pop_front() {
            self.dir = d;
        }
        let (hx, hy) = self.body[0];
        let (nx, ny) = match self.dir {
            Dir::Up => (hx, hy - 1),
            Dir::Down => (hx, hy + 1),
            Dir::Left => (hx - 1, hy),
            Dir::Right => (hx + 1, hy),
        };
        let tail = *self.body.back().unwrap();
        if !(0..GW).contains(&nx) || !(0..GH).contains(&ny) || (self.body.contains(&(nx, ny)) && (nx, ny) != tail) {
            self.over = true;
            if self.score > self.best {
                self.best = self.score;
                let _ = rt::fs::write("/home/.snake_best", alloc::format!("{}", self.best).as_bytes());
            }
            return 2;
        }
        self.body.push_front((nx, ny));
        if (nx, ny) == self.food {
            self.score += 10;
            self.speed_ms = (self.speed_ms - 3).max(60);
            self.place_food();
            1
        } else {
            self.body.pop_back();
            0
        }
    }
}

fn beep(freq: u32, ms: u32) {
    // Short square-wave blip through the mixer (ignored if no sound card).
    let Ok(s) = rt::audio::Stream::open(22050, 1) else { return };
    let n = (22050 * ms / 1000) as usize;
    let period = (22050 / freq.max(1)) as usize;
    let mut buf = alloc::vec![0i16; n];
    for (i, v) in buf.iter_mut().enumerate() {
        let env = ((n - i) * 6000 / n) as i16;
        *v = if (i / (period / 2).max(1)).is_multiple_of(2) { env } else { -env };
    }
    let _ = s.write_all(&buf);
}

fn main() -> i32 {
    let w = GW * CELL + 24;
    let h = TOP + GH * CELL + 12;
    let mut win = Window::new(ui::icons::app_name("snake", ui::lang()), w, h);
    let best = rt::fs::read_to_string("/home/.snake_best").ok().and_then(|s| s.trim().parse().ok()).unwrap_or(0);
    let mut g = Game::new(best, rt::time::now_ms() | 1);
    let mut interval = g.speed_ms;
    rt::win::timer_set(1, interval);
    ui::App::run(&mut win, |win, e| {
        match e.kind {
            ev::KEY_DOWN => match e.code {
                key::UP => g.turn(Dir::Up),
                key::DOWN => g.turn(Dir::Down),
                key::LEFT => g.turn(Dir::Left),
                key::RIGHT => g.turn(Dir::Right),
                c if c == key::letter(b'w') => g.turn(Dir::Up),
                c if c == key::letter(b's') => g.turn(Dir::Down),
                c if c == key::letter(b'a') => g.turn(Dir::Left),
                c if c == key::letter(b'd') => g.turn(Dir::Right),
                c if c == key::letter(b'p') || c == key::SPACE => {
                    if g.over {
                        g = Game::new(g.best, rt::time::now_ms() | 1);
                    } else {
                        g.paused = !g.paused;
                    }
                }
                c if c == key::letter(b'n') || c == key::ENTER => g = Game::new(g.best, rt::time::now_ms() | 1),
                _ => {}
            },
            ev::BLUR => g.paused = true,
            ev::TIMER => match g.step() {
                1 => beep(880, 40),
                2 => beep(110, 250),
                _ => {}
            },
            _ => {}
        }
        if g.speed_ms != interval {
            interval = g.speed_ms;
            rt::win::timer_set(1, interval);
        }
        draw(win, &g);
        true
    })
}

fn draw(win: &mut Window, g: &Game) {
    let t = win.theme;
    let (w, h) = (win.width, win.height);
    let mut c = win.canvas();
    c.clear(t.bg);
    fonts().draw(&mut c, 14, 12, &alloc::format!("{}  {}", tr("Score"), g.score), 15.0, Style::Bold, t.text);
    let best = alloc::format!("Best  {}", g.best);
    let bw = fonts().measure(&best, 13.0, Style::Regular);
    fonts().draw(&mut c, w - bw - 14, 14, &best, 13.0, Style::Regular, t.text2);
    let field = Rect::new(12, TOP, GW * CELL, GH * CELL);
    c.round_rect(field, 10, if t.dark { color::hex(0x14261c) } else { color::hex(0xe6f2e0) });
    // checker pattern
    for y in 0..GH {
        for x in 0..GW {
            if (x + y) % 2 == 0 {
                c.fill_rect(Rect::new(field.x + x * CELL, field.y + y * CELL, CELL, CELL), color::alpha(color::BLACK, if t.dark { 14 } else { 8 }));
            }
        }
    }
    // food
    let (fx, fy) = g.food;
    c.circle(field.x + fx * CELL + CELL / 2, field.y + fy * CELL + CELL / 2 + 1, CELL / 2 - 3, color::hex(0xe5484d));
    c.circle(field.x + fx * CELL + CELL / 2 - 3, field.y + fy * CELL + CELL / 2 - 2, 3, color::alpha(color::WHITE, 140));
    // snake, head brightest
    let n = g.body.len().max(1);
    for (i, &(x, y)) in g.body.iter().enumerate().rev() {
        let k = (i * 30000 / n) as u32;
        let col = color::mix(color::hex(0x3fd49a), color::hex(0x0f8f6a), k);
        let r = Rect::new(field.x + x * CELL + 2, field.y + y * CELL + 2, CELL - 4, CELL - 4);
        c.round_rect(r, 7, col);
        if i == 0 {
            c.circle(r.x + r.w / 2 - 4, r.y + r.h / 2 - 3, 3, color::WHITE);
            c.circle(r.x + r.w / 2 + 4, r.y + r.h / 2 - 3, 3, color::WHITE);
            c.circle(r.x + r.w / 2 - 4, r.y + r.h / 2 - 3, 1, color::BLACK);
            c.circle(r.x + r.w / 2 + 4, r.y + r.h / 2 - 3, 1, color::BLACK);
        }
    }
    let overlay = if g.over {
        Some((tr("Game over"), "Space / Enter: new game"))
    } else if g.paused {
        Some((tr("Paused"), "P: continue"))
    } else {
        None
    };
    if let Some((title, hint)) = overlay {
        let r = Rect::new(w / 2 - 140, h / 2 - 50, 280, 100);
        c.shadow(r, 14, 16, 5, color::alpha(color::BLACK, 110));
        c.round_rect(r, 14, color::alpha(t.bg, 240));
        c.round_rect_outline(r, 14, t.border);
        let tw = fonts().measure(&title, 22.0, Style::Bold);
        fonts().draw(&mut c, r.x + (r.w - tw) / 2, r.y + 16, &title, 22.0, Style::Bold, t.text);
        let hw = ui::measure(hint);
        ui::text(&mut c, r.x + (r.w - hw) / 2, r.y + 62, hint, t.text2);
    }
    win.invalidate_all();
}
