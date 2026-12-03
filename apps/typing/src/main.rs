//! Typing Practice: type the line shown; each character turns green when
//! right and red when wrong (Backspace takes it back). Speed is counted the
//! usual way, five characters to a word, from the first key to the last;
//! accuracy is the share of keys that were right the first time. Lessons in
//! English and in Thai (switch the keyboard with ~ for Thai).
//!
//! From a terminal: `typing --score TARGET TYPED SECONDS` prints the speed
//! and accuracy that typing TYPED for TARGET in that time gives.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use abi::{Rect, ev, key};
use ui::{Button, Segmented, Style, Window, color, tr};

rt::entry!(main);

const EN: [&str; 8] = [
    "the quick brown fox jumps over the lazy dog",
    "a journey of a thousand miles begins with one step",
    "practice makes progress, not perfection",
    "pack my box with five dozen liquor jugs",
    "every keyboard has home keys under your fingers",
    "small steps every day add up to big changes",
    "type slowly and accurately before you type fast",
    "how vexingly quick daft zebras jump",
];
const TH: [&str; 6] = ["ฟหกด่าสว ฟหกด่าสว", "สวัสดีครับ ยินดีต้อนรับ", "ฝึกพิมพ์ทุกวันจะเร็วขึ้น", "ภาษาไทยเป็นภาษาที่สวยงาม", "ค่อย ๆ พิมพ์ให้ถูกก่อนแล้วค่อยเร็ว", "แป้นเหย้าอยู่ใต้นิ้วมือเสมอ"];

/// (words per minute, accuracy in percent) for `typed` against `target` in `ms`.
fn score(target: &[char], typed: &[char], errors: usize, ms: u64) -> (u32, u32) {
    let right = typed.iter().zip(target).filter(|(a, b)| a == b).count();
    let wpm = (right as u64 * 60_000 / 5).checked_div(ms).unwrap_or(0) as u32;
    let keys = typed.len() + errors;
    let acc = ((keys - errors.min(keys)) * 100).checked_div(keys).unwrap_or(100) as u32;
    (wpm, acc)
}

fn log(s: &str) {
    rt::log(&format!("typing: {s}"));
}

/// Thai vowel and tone marks that sit above or below the letter before them.
fn is_mark(c: char) -> bool {
    matches!(c, '\u{0E31}' | '\u{0E34}'..='\u{0E3A}' | '\u{0E47}'..='\u{0E4E}')
}

fn cli(args: &[String]) -> i32 {
    let (Some("--score"), Some(target), Some(typed), Some(secs)) =
        (args.first().map(|s| s.as_str()), args.get(1), args.get(2), args.get(3).and_then(|s| s.parse::<u64>().ok()))
    else {
        rt::println!("usage: typing --score TARGET TYPED SECONDS");
        return 2;
    };
    let t: Vec<char> = target.chars().collect();
    let y: Vec<char> = typed.chars().collect();
    let errors = y.iter().zip(&t).filter(|(a, b)| a != b).count();
    let (wpm, acc) = score(&t, &y, errors, secs * 1000);
    log(&format!("{wpm} words per minute, {acc}% accurate"));
    0
}

const WIN_W: i32 = 760;
const WIN_H: i32 = 380;

struct Lesson {
    target: Vec<char>,
    typed: Vec<char>,
    errors: usize,
    first_ms: Option<u64>,
    done_ms: Option<u64>,
    index: usize,
}

impl Lesson {
    fn new(lines: &[&str], index: usize) -> Lesson {
        Lesson { target: lines[index % lines.len()].chars().collect(), typed: Vec::new(), errors: 0, first_ms: None, done_ms: None, index }
    }
    fn elapsed(&self) -> u64 {
        match self.first_ms {
            Some(t0) => self.done_ms.unwrap_or_else(rt::time::uptime_ms) - t0,
            None => 0,
        }
    }
}

fn main() -> i32 {
    let args = rt::args();
    if !args.is_empty() {
        return cli(&args);
    }
    let langs = ["English", "ไทย"];
    let mut lang = Segmented::new(Rect::new(24, 18, 220, 36), &langs, if ui::lang() == 1 { 1 } else { 0 });
    let mut next = Button::new(WIN_W - 184, 18, 160, 36, &tr("Next line")).primary();
    let lines = |l: usize| -> &'static [&'static str] { if l == 1 { &TH } else { &EN } };
    let mut lesson = Lesson::new(lines(lang.selected), 0);
    let mut best = 0u32;
    let mut win = Window::new(&tr("Typing Practice"), WIN_W, WIN_H);
    rt::win::timer_set(1, 500);
    log("ready");
    ui::App::run(&mut win, |win, e| {
        if e.kind == ev::KEY_DOWN && e.code == key::ESCAPE {
            return false;
        }
        if lang.event(e) {
            lesson = Lesson::new(lines(lang.selected), 0);
        }
        if next.event(e) || (lesson.done_ms.is_some() && e.kind == ev::KEY_DOWN && e.code == key::ENTER) {
            let i = lesson.index + 1;
            lesson = Lesson::new(lines(lang.selected), i);
        } else if e.kind == ev::KEY_DOWN && lesson.done_ms.is_none() {
            if e.code == key::BACKSPACE {
                lesson.typed.pop();
            } else if let Some(ch) = char::from_u32(e.ch).filter(|c| !c.is_control()) {
                let now = rt::time::uptime_ms();
                lesson.first_ms.get_or_insert(now);
                if lesson.target.get(lesson.typed.len()) != Some(&ch) {
                    lesson.errors += 1;
                }
                lesson.typed.push(ch);
                if lesson.typed.len() >= lesson.target.len() {
                    lesson.done_ms = Some(now);
                    let (wpm, acc) = score(&lesson.target, &lesson.typed, lesson.errors, lesson.elapsed());
                    best = best.max(wpm);
                    log(&format!("line done: {wpm} words per minute, {acc}% accurate"));
                }
            }
        }
        let t = win.theme;
        let mut c = win.canvas();
        c.clear(t.bg);
        lang.draw(&mut c, &t);
        next.draw(&mut c, &t);
        let card = Rect::new(24, 80, WIN_W - 48, 150);
        c.round_rect(card, 14, t.surface);
        // The line, character by character: typed ones coloured, the next underlined.
        let px = 26.0;
        let mut x = card.x + 24;
        let y = card.y + 56;
        let s: String = lesson.target.iter().collect();
        let total_w = ui::fonts().measure(&s, px, Style::Regular);
        if total_w < card.w - 48 {
            x = card.x + (card.w - total_w) / 2;
        }
        // Drawn a cluster at a time (a base letter with its Thai marks), so
        // marks stay on their letter; a cluster is red if any part is wrong.
        let target = &lesson.target;
        let mut i = 0;
        while i < target.len() {
            let mut end = i + 1;
            while end < target.len() && is_mark(target[end]) {
                end += 1;
            }
            let cs: String = target[i..end].iter().collect();
            let w = ui::fonts().measure(&cs, px, Style::Regular);
            let typed = &lesson.typed;
            let col = if (i..end).any(|k| typed.get(k).is_some_and(|g| *g != target[k])) {
                t.danger
            } else if typed.len() >= end {
                color::hex(0x23944a)
            } else {
                t.text2
            };
            if target[i] == ' ' && typed.get(i).is_some_and(|g| *g != ' ') {
                c.round_rect(Rect::new(x, y + 4, w.max(8), 28), 4, color::alpha(t.danger, 80));
            }
            ui::text_styled(&mut c, x, y, &cs, px, Style::Regular, col);
            if (i..end).contains(&typed.len()) && lesson.done_ms.is_none() {
                c.fill_rect(Rect::new(x, y + 36, w.max(10), 3), t.accent);
            }
            x += w;
            i = end;
        }
        let (wpm, acc) = score(&lesson.target, &lesson.typed, lesson.errors, lesson.elapsed());
        for (k, (label, v)) in
            [(tr("Words per minute"), format!("{wpm}")), (tr("Accuracy"), format!("{acc}%")), (tr("Best"), format!("{best}"))].iter().enumerate()
        {
            let bx = 24 + k as i32 * 240;
            ui::text(&mut c, bx, 254, label, t.text2);
            ui::text_styled(&mut c, bx, 276, v, 30.0, Style::Bold, t.text);
        }
        let hint = if lesson.done_ms.is_some() { tr("Well done! Press Enter for the next line.") } else { tr("Type the line above. Backspace corrects.") };
        ui::text(&mut c, 24, WIN_H - 34, &hint, t.text2);
        true
    })
}
