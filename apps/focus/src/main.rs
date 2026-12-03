//! Focus Timer: blocks of focused work (25 minutes by default) with a
//! short break (5) after each and a long one (15) after every fourth. The
//! ring empties smoothly as time passes; time is measured from the clock,
//! not by counting ticks, so a busy system never makes it run slow. Start,
//! pause, skip and reset; the lengths can be changed.
//!
//! From a terminal: `focus --plan BLOCKS` prints the order of phases with
//! their lengths; `focus --run SECONDS` counts down that many seconds and
//! says when it is done (for tests).
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use abi::{Rect, ev, key};
use ui::{Button, Slider, Style, Window, color, tr};

rt::entry!(main);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    Focus,
    Short,
    Long,
}

impl Phase {
    fn name(self) -> String {
        match self {
            Phase::Focus => tr("Focus"),
            Phase::Short => tr("Short break"),
            Phase::Long => tr("Long break"),
        }
    }
}

/// The phase after `p`, given how many focus blocks were finished.
fn next(p: Phase, finished: u32) -> Phase {
    match p {
        Phase::Focus if finished.is_multiple_of(4) => Phase::Long,
        Phase::Focus => Phase::Short,
        _ => Phase::Focus,
    }
}

fn log(s: &str) {
    rt::log(&format!("focus: {s}"));
}

fn mmss(ms: u64) -> String {
    let s = ms.div_ceil(1000);
    format!("{:02}:{:02}", s / 60, s % 60)
}

fn cli(args: &[String]) -> i32 {
    match (args.first().map(|s| s.as_str()), args.get(1).and_then(|s| s.parse::<u32>().ok())) {
        (Some("--plan"), Some(n)) if (1..=50).contains(&n) => {
            let (mut p, mut done) = (Phase::Focus, 0);
            let mut parts = Vec::new();
            while done < n {
                let mins = match p {
                    Phase::Focus => 25,
                    Phase::Short => 5,
                    Phase::Long => 15,
                };
                parts.push(format!("{mins}"));
                if p == Phase::Focus {
                    done += 1;
                }
                p = next(p, done);
            }
            log(&format!("plan for {n} blocks: {}", parts.join(" ")));
            0
        }
        (Some("--run"), Some(s)) if (1..=3600).contains(&s) => {
            let end = rt::time::uptime_ms() + s as u64 * 1000;
            log(&format!("counting down {s} s"));
            while rt::time::uptime_ms() < end {
                rt::time::sleep_ms((end - rt::time::uptime_ms()).min(200));
            }
            log("time is up");
            0
        }
        _ => {
            log("refused: use --plan 1-50 or --run 1-3600");
            rt::println!("usage: focus [--plan BLOCKS | --run SECONDS]");
            2
        }
    }
}

const WIN_W: i32 = 420;
const WIN_H: i32 = 560;
const TICK: u32 = 1;

struct App {
    phase: Phase,
    finished: u32,
    /// Length of the current phase and the time left when it was last paused.
    total_ms: u64,
    left_ms: u64,
    /// When the timer was started (uptime), while it runs.
    started: Option<u64>,
    start: Button,
    skip: Button,
    reset: Button,
    lengths: [Slider; 3],
}

impl App {
    fn len_ms(&self, p: Phase) -> u64 {
        let i = match p {
            Phase::Focus => 0,
            Phase::Short => 1,
            Phase::Long => 2,
        };
        self.lengths[i].value as u64 * 60_000
    }

    fn left(&self) -> u64 {
        match self.started {
            Some(t0) => self.left_ms.saturating_sub(rt::time::uptime_ms() - t0),
            None => self.left_ms,
        }
    }

    fn set_phase(&mut self, p: Phase) {
        self.phase = p;
        self.total_ms = self.len_ms(p);
        self.left_ms = self.total_ms;
        if self.started.is_some() {
            self.started = Some(rt::time::uptime_ms());
        }
        log(&format!("{} for {}", p.name(), mmss(self.total_ms)));
    }

    fn advance(&mut self) {
        if self.phase == Phase::Focus {
            self.finished += 1;
        }
        let p = next(self.phase, self.finished);
        self.set_phase(p);
    }

    fn toggle(&mut self) {
        match self.started.take() {
            Some(t0) => {
                self.left_ms = self.left_ms.saturating_sub(rt::time::uptime_ms() - t0);
                rt::win::timer_set(TICK, 0);
            }
            None => {
                self.started = Some(rt::time::uptime_ms());
                // Smooth enough for the ring, cheap enough to leave running.
                rt::win::timer_set(TICK, 100);
            }
        }
    }

    fn event(&mut self, e: &abi::Event) -> bool {
        if self.start.event(e) || (e.kind == ev::KEY_DOWN && char::from_u32(e.ch) == Some(' ')) {
            self.toggle();
        }
        if self.skip.event(e) {
            self.advance();
        }
        if self.reset.event(e) {
            self.started = None;
            rt::win::timer_set(TICK, 0);
            self.finished = 0;
            self.set_phase(Phase::Focus);
        }
        let mut changed = false;
        for s in self.lengths.iter_mut() {
            changed |= s.event(e);
        }
        if changed && self.started.is_none() && self.left_ms == self.total_ms {
            // Not started yet: the new length applies at once.
            let p = self.phase;
            self.set_phase(p);
        }
        if e.kind == ev::TIMER && e.code == TICK && self.started.is_some() && self.left() == 0 {
            log(&format!("{} finished", self.phase.name()));
            self.advance();
        }
        !(e.kind == ev::KEY_DOWN && e.code == key::ESCAPE)
    }

    fn draw(&mut self, win: &mut Window) {
        let t = win.theme;
        let mut c = win.canvas();
        c.clear(t.bg);
        let accent = match self.phase {
            Phase::Focus => color::hex(0xe0561f),
            Phase::Short => color::hex(0x23944a),
            Phase::Long => color::hex(0x1f5fe0),
        };
        ui::text_center(&mut c, Rect::new(0, 16, WIN_W, 30), &self.phase.name(), accent);
        // The ring: a full track and the part of the time still left.
        let (cx, cy, r) = (WIN_W / 2, 190, 130);
        let frac = if self.total_ms == 0 { 0.0 } else { self.left() as f32 / self.total_ms as f32 };
        let steps = 360;
        for k in 0..steps {
            let a = k as f32 / steps as f32;
            let ang = (a - 0.25) * core::f32::consts::TAU;
            let (s, co) = gfx::g3d::sincos(ang);
            let col = if a <= frac { accent } else { color::alpha(t.text, 30) };
            for w in 0..10 {
                let rr = (r - w) as f32;
                c.fill_rect(Rect::new(cx + (co * rr) as i32, cy + (s * rr) as i32, 2, 2), col);
            }
        }
        let time = mmss(self.left());
        let tw = ui::fonts().measure(&time, 56.0, Style::Bold);
        ui::text_styled(&mut c, cx - tw / 2, cy - 36, &time, 56.0, Style::Bold, t.text);
        let blocks = format!("{} {}", self.finished, tr("blocks done"));
        ui::text_center(&mut c, Rect::new(0, cy + 30, WIN_W, 24), &blocks, t.text2);
        self.start.label = if self.started.is_some() { tr("Pause") } else { tr("Start") };
        self.start.draw(&mut c, &t);
        self.skip.draw(&mut c, &t);
        self.reset.draw(&mut c, &t);
        for (i, (s, label)) in self.lengths.iter().zip([tr("Focus"), tr("Short break"), tr("Long break")]).enumerate() {
            let y = 410 + i as i32 * 44;
            ui::text(&mut c, 24, y + 6, &format!("{label}: {} min", s.value), t.text2);
            s.draw(&mut c, &t);
        }
    }
}

fn main() -> i32 {
    let args = rt::args();
    if !args.is_empty() {
        return cli(&args);
    }
    let bw = 110;
    let bx = (WIN_W - 3 * bw - 20) / 2;
    let mut app = App {
        phase: Phase::Focus,
        finished: 0,
        total_ms: 0,
        left_ms: 0,
        started: None,
        start: Button::new(bx, 346, bw, 38, &tr("Start")).primary(),
        skip: Button::new(bx + bw + 10, 346, bw, 38, &tr("Skip")),
        reset: Button::new(bx + 2 * (bw + 10), 346, bw, 38, &tr("Reset")),
        lengths: [
            Slider::new(Rect::new(200, 410, 190, 28), 5, 60, 25),
            Slider::new(Rect::new(200, 454, 190, 28), 1, 30, 5),
            Slider::new(Rect::new(200, 498, 190, 28), 5, 45, 15),
        ],
    };
    app.set_phase(Phase::Focus);
    let mut win = Window::new(&tr("Focus Timer"), WIN_W, WIN_H);
    ui::App::run(&mut win, |win, e| {
        if !app.event(e) {
            return false;
        }
        app.draw(win);
        true
    })
}
