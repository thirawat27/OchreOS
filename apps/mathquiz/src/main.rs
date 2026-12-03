//! Maths Practice: rounds of ten questions (addition, subtraction, times
//! tables, division with whole answers, or a mix) at three levels. Type the
//! answer and press Enter; a wrong answer shows the right one. The round
//! ends with the score and the time taken.
//!
//! From a terminal: `mathquiz --round KIND LEVEL SEED` prints the ten
//! questions with their answers (every answer is checked to be a whole
//! number and, for subtraction, not negative).
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use abi::{Rect, ev, key};
use ui::{Button, Segmented, Style, TextBox, Window, color, tr};

rt::entry!(main);

#[derive(Clone, Copy)]
struct Question {
    a: i64,
    b: i64,
    op: char,
}

impl Question {
    fn answer(&self) -> i64 {
        match self.op {
            '+' => self.a + self.b,
            '−' => self.a - self.b,
            '×' => self.a * self.b,
            _ => self.a / self.b,
        }
    }
    fn text(&self) -> String {
        format!("{} {} {} =", self.a, self.op, self.b)
    }
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn range(&mut self, lo: i64, hi: i64) -> i64 {
        lo + (self.next() % (hi - lo + 1) as u64) as i64
    }
}

/// A question of `kind` (0 add, 1 subtract, 2 multiply, 3 divide, 4 mix) at
/// `level` (0..2). Subtraction never goes below zero; division is exact.
fn question(kind: usize, level: usize, rng: &mut Rng) -> Question {
    let kind = if kind == 4 { (rng.next() % 4) as usize } else { kind };
    let max = [10, 50, 500][level.min(2)];
    let table = [5, 10, 12][level.min(2)];
    match kind {
        0 => Question { a: rng.range(0, max), b: rng.range(0, max), op: '+' },
        1 => {
            let a = rng.range(0, max);
            Question { a, b: rng.range(0, a), op: '−' }
        }
        2 => Question { a: rng.range(1, table), b: rng.range(1, table), op: '×' },
        _ => {
            let b = rng.range(1, table);
            Question { a: b * rng.range(0, table), b, op: '÷' }
        }
    }
}

fn log(s: &str) {
    rt::log(&format!("mathquiz: {s}"));
}

fn cli(args: &[String]) -> i32 {
    let nums: Vec<Option<u64>> = args.iter().skip(1).map(|s| s.parse().ok()).collect();
    let (Some("--round"), [Some(kind), Some(level), Some(seed)]) = (args.first().map(|s| s.as_str()), nums.as_slice()) else {
        rt::println!("usage: mathquiz --round KIND(0-4) LEVEL(0-2) SEED");
        return 2;
    };
    if *kind > 4 || *level > 2 {
        log("refused: the kind is 0-4 and the level 0-2");
        return 1;
    }
    let mut rng = Rng(seed | 1);
    let mut ok = true;
    for _ in 0..10 {
        let q = question(*kind as usize, *level as usize, &mut rng);
        let a = q.answer();
        ok &= a >= 0 && (q.op != '÷' || a * q.b == q.a);
        rt::println!("{} {}", q.text(), a);
    }
    log(&format!("round of 10, answers whole and not negative: {ok}"));
    0
}

const WIN_W: i32 = 560;
const WIN_H: i32 = 440;
const ROUND: usize = 10;

struct Quiz {
    kind: Segmented,
    level: Segmented,
    start: Button,
    input: TextBox,
    rng: Rng,
    q: Option<Question>,
    asked: usize,
    right: usize,
    started_ms: u64,
    feedback: Option<(bool, String)>,
    result: Option<(usize, u64)>,
}

impl Quiz {
    fn begin(&mut self) {
        self.asked = 0;
        self.right = 0;
        self.result = None;
        self.feedback = None;
        self.started_ms = rt::time::uptime_ms();
        self.ask();
        log("round started");
    }
    fn ask(&mut self) {
        self.q = Some(question(self.kind.selected, self.level.selected, &mut self.rng));
        self.input.set_text("");
        self.input.focused = true;
    }
    fn submit(&mut self) {
        let Some(q) = self.q else { return };
        let Ok(given) = self.input.text().trim().parse::<i64>() else { return };
        let ok = given == q.answer();
        self.asked += 1;
        if ok {
            self.right += 1;
            self.feedback = Some((true, tr("Right!")));
        } else {
            self.feedback = Some((false, format!("{} {}", q.text(), q.answer())));
        }
        if self.asked >= ROUND {
            let ms = rt::time::uptime_ms() - self.started_ms;
            self.result = Some((self.right, ms));
            self.q = None;
            log(&format!("round over: {} of {} right in {} s", self.right, ROUND, ms / 1000));
        } else {
            self.ask();
        }
    }
}

fn main() -> i32 {
    let args = rt::args();
    if !args.is_empty() {
        return cli(&args);
    }
    let kinds = [tr("Add"), tr("Subtract"), tr("Times"), tr("Divide"), tr("Mix")];
    let levels = [tr("Easy"), tr("Medium"), tr("Hard")];
    let kr: Vec<&str> = kinds.iter().map(|s| s.as_str()).collect();
    let lr: Vec<&str> = levels.iter().map(|s| s.as_str()).collect();
    let mut seed = [0u8; 8];
    rt::random_fill(&mut seed);
    let mut z = Quiz {
        kind: Segmented::new(Rect::new(24, 18, 512, 36), &kr, 4),
        level: Segmented::new(Rect::new(24, 62, 300, 36), &lr, 0),
        start: Button::new(340, 62, 196, 36, &tr("Start a round")).primary(),
        input: TextBox::new(180, 220, 200, 48),
        rng: Rng(u64::from_le_bytes(seed) | 1),
        q: None,
        asked: 0,
        right: 0,
        started_ms: 0,
        feedback: None,
        result: None,
    };
    let mut win = Window::new(&tr("Maths Practice"), WIN_W, WIN_H);
    log("ready");
    ui::App::run(&mut win, |win, e| {
        if e.kind == ev::KEY_DOWN && e.code == key::ESCAPE {
            return false;
        }
        if z.kind.event(e) | z.level.event(e) {
            z.q = None;
            z.result = None;
        }
        if z.start.event(e) {
            z.begin();
        }
        if e.kind == ev::KEY_DOWN && e.code == key::ENTER {
            if z.q.is_some() {
                z.submit();
            } else {
                z.begin();
            }
        } else if z.q.is_some() {
            // Only digits and a minus sign go into the answer.
            let digit = e.kind != ev::KEY_DOWN || e.ch == 0 || char::from_u32(e.ch).is_some_and(|c| c.is_ascii_digit() || c == '-');
            if digit {
                z.input.event(e);
            }
        }
        let t = win.theme;
        let mut c = win.canvas();
        c.clear(t.bg);
        z.kind.draw(&mut c, &t);
        z.level.draw(&mut c, &t);
        z.start.draw(&mut c, &t);
        if let Some(q) = z.q {
            let s = q.text();
            let w = ui::fonts().measure(&s, 40.0, Style::Bold);
            ui::text_styled(&mut c, (WIN_W - w) / 2, 140, &s, 40.0, Style::Bold, t.text);
            z.input.draw(&mut c, &t);
            let prog = format!("{} {} / {ROUND}", tr("Question"), z.asked + 1);
            ui::text_center(&mut c, Rect::new(0, 290, WIN_W, 24), &prog, t.text2);
            let bar = Rect::new(80, 320, WIN_W - 160, 8);
            c.round_rect(bar, 4, color::alpha(t.text, 30));
            c.round_rect(Rect::new(bar.x, bar.y, (bar.w * z.asked as i32 / ROUND as i32).max(8), 8), 4, t.accent);
        } else if let Some((right, ms)) = z.result {
            let s = format!("{right} / {ROUND}");
            let w = ui::fonts().measure(&s, 48.0, Style::Bold);
            ui::text_styled(&mut c, (WIN_W - w) / 2, 140, &s, 48.0, Style::Bold, t.accent);
            let sub = format!("{} {} s · {}", tr("Time:"), ms / 1000, tr("Press Enter for another round"));
            ui::text_center(&mut c, Rect::new(0, 210, WIN_W, 24), &sub, t.text2);
        } else {
            ui::text_center(&mut c, Rect::new(0, 160, WIN_W, 30), &tr("Choose the sums and press Start"), t.text2);
        }
        if let Some((ok, msg)) = &z.feedback
            && z.q.is_some()
        {
            let col = if *ok { color::hex(0x23944a) } else { t.danger };
            let m = if *ok { msg.clone() } else { format!("{} {}", tr("Not quite:"), msg) };
            ui::text_center(&mut c, Rect::new(0, 360, WIN_W, 30), &m, col);
        }
        true
    })
}
