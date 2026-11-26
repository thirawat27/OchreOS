//! Calculator: mouse or keyboard, memory, Ctrl+C / Ctrl+V.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use abi::{Event, Rect, ev, key, mods};
use ui::{Button, Style, Window, color, fonts, tr};

rt::entry!(main);

#[derive(Clone, Copy, PartialEq, Debug)]
enum Op {
    Add,
    Sub,
    Mul,
    Div,
}

struct Calc {
    display: String,
    acc: Option<f64>,
    op: Option<Op>,
    fresh: bool,
    expr: String,
    memory: f64,
    error: bool,
    last: Option<(Op, f64)>,
}

const W: i32 = 340;
const H: i32 = 520;

const KEYS: [&str; 24] = ["%", "CE", "C", "⌫", "1/x", "x²", "√", "÷", "7", "8", "9", "×", "4", "5", "6", "−", "1", "2", "3", "+", "±", "0", ".", "="];

fn fmt(v: f64) -> String {
    if v.is_nan() || v.is_infinite() {
        return String::from("Error");
    }
    if v == 0.0 {
        return String::from("0");
    }
    let a = if v < 0.0 { -v } else { v };
    if !(1e-9..1e15).contains(&a) {
        // scientific
        let mut e = 0i32;
        let mut m = a;
        while m >= 10.0 {
            m /= 10.0;
            e += 1;
        }
        while m < 1.0 {
            m *= 10.0;
            e -= 1;
        }
        let s = trim(alloc::format!("{:.10}", m));
        return alloc::format!("{}{}e{}", if v < 0.0 { "-" } else { "" }, s, e);
    }
    let s = trim(alloc::format!("{:.12}", v));
    // limit total significant digits to 15
    if s.len() > 17 { trim(alloc::format!("{:.6}", v)) } else { s }
}

fn trim(mut s: String) -> String {
    if s.contains('.') {
        while s.ends_with('0') {
            s.pop();
        }
        if s.ends_with('.') {
            s.pop();
        }
    }
    s
}

fn sym(o: Op) -> &'static str {
    match o {
        Op::Add => "+",
        Op::Sub => "−",
        Op::Mul => "×",
        Op::Div => "÷",
    }
}

fn apply(a: f64, op: Op, b: f64) -> f64 {
    match op {
        Op::Add => a + b,
        Op::Sub => a - b,
        Op::Mul => a * b,
        Op::Div => {
            if b == 0.0 {
                f64::NAN
            } else {
                a / b
            }
        }
    }
}

fn sqrt(x: f64) -> f64 {
    if x < 0.0 {
        return f64::NAN;
    }
    if x == 0.0 {
        return 0.0;
    }
    let mut g = if x > 1.0 { x / 2.0 } else { 1.0 };
    for _ in 0..60 {
        g = 0.5 * (g + x / g);
    }
    g
}

impl Calc {
    fn value(&self) -> f64 {
        self.display.parse().unwrap_or(0.0)
    }
    fn set(&mut self, v: f64) {
        self.display = fmt(v);
        self.error = v.is_nan() || v.is_infinite();
    }
    fn digit(&mut self, d: &str) {
        if self.error {
            self.clear();
        }
        if self.fresh {
            self.display = String::from("0");
            self.fresh = false;
        }
        if d == "." {
            if !self.display.contains('.') {
                self.display.push('.');
            }
            return;
        }
        if self.display.len() >= 16 {
            return;
        }
        if self.display == "0" {
            self.display = d.to_string();
        } else if self.display == "-0" {
            self.display = alloc::format!("-{}", d);
        } else {
            self.display.push_str(d);
        }
    }
    fn operator(&mut self, op: Op) {
        if self.error {
            return;
        }
        let v = self.value();
        match (self.acc, self.op, self.fresh) {
            (Some(a), Some(o), false) => {
                let r = apply(a, o, v);
                self.set(r);
                self.acc = Some(r);
            }
            (Some(_), Some(_), true) => {}
            _ => self.acc = Some(v),
        }
        self.op = Some(op);
        self.fresh = true;
        self.expr = alloc::format!("{} {}", fmt(self.acc.unwrap_or(v)), sym(op));
    }
    fn equals(&mut self) {
        if self.error {
            return;
        }
        let v = self.value();
        match (self.acc, self.op) {
            (Some(a), Some(o)) => {
                let r = apply(a, o, v);
                self.expr = alloc::format!("{} {} {} =", fmt(a), sym(o), fmt(v));
                self.last = Some((o, v));
                self.set(r);
            }
            _ => {
                if let Some((o, b)) = self.last {
                    let r = apply(v, o, b);
                    self.expr = alloc::format!("{} {} {} =", fmt(v), sym(o), fmt(b));
                    self.set(r);
                } else {
                    self.expr = alloc::format!("{} =", fmt(v));
                }
            }
        }
        self.acc = None;
        self.op = None;
        self.fresh = true;
    }
    fn clear(&mut self) {
        self.display = String::from("0");
        self.acc = None;
        self.op = None;
        self.fresh = false;
        self.expr.clear();
        self.error = false;
        self.last = None;
    }
    fn press(&mut self, k: &str) {
        match k {
            "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "." => self.digit(k),
            "+" => self.operator(Op::Add),
            "−" => self.operator(Op::Sub),
            "×" => self.operator(Op::Mul),
            "÷" => self.operator(Op::Div),
            "=" => self.equals(),
            "C" => self.clear(),
            "CE" => {
                self.display = String::from("0");
                self.error = false;
            }
            "⌫" => {
                if !self.fresh && !self.error {
                    self.display.pop();
                    if self.display.is_empty() || self.display == "-" {
                        self.display = String::from("0");
                    }
                }
            }
            "±" => {
                if self.display.starts_with('-') {
                    self.display.remove(0);
                } else if self.display != "0" {
                    self.display.insert(0, '-');
                }
            }
            "%" => {
                let v = self.value();
                let r = match (self.acc, self.op) {
                    (Some(a), Some(Op::Add | Op::Sub)) => a * v / 100.0,
                    _ => v / 100.0,
                };
                self.set(r);
                self.fresh = true;
            }
            "1/x" => {
                let v = self.value();
                self.expr = alloc::format!("1/({})", fmt(v));
                self.set(if v == 0.0 { f64::NAN } else { 1.0 / v });
                self.fresh = true;
            }
            "x²" => {
                let v = self.value();
                self.expr = alloc::format!("sqr({})", fmt(v));
                self.set(v * v);
                self.fresh = true;
            }
            "√" => {
                let v = self.value();
                self.expr = alloc::format!("√({})", fmt(v));
                self.set(sqrt(v));
                self.fresh = true;
            }
            "MC" => self.memory = 0.0,
            "MR" => {
                self.set(self.memory);
                self.fresh = true;
            }
            "M+" => self.memory += self.value(),
            "M−" => self.memory -= self.value(),
            "MS" => self.memory = self.value(),
            _ => {}
        }
    }
}

fn main() -> i32 {
    let mut win = Window::with_flags(&tr("Calculator"), -1, -1, W, H, abi::win::CENTER | abi::win::GLASS);
    let mut calc = Calc { display: String::from("0"), acc: None, op: None, fresh: false, expr: String::new(), memory: 0.0, error: false, last: None };
    let top = 168;
    let bw = (W - 16 - 3 * 4) / 4;
    let bh = (H - top - 12 - 5 * 4) / 6;
    let mut buttons: Vec<Button> = KEYS
        .iter()
        .enumerate()
        .map(|(i, k)| {
            let col = (i % 4) as i32;
            let row = (i / 4) as i32;
            let mut b = Button::new(8 + col * (bw + 4), top + row * (bh + 4), bw, bh, k);
            if *k == "=" {
                b = b.primary();
            } else if !k.chars().next().unwrap().is_ascii_digit() && *k != "." && *k != "±" {
                b = b.subtle();
            }
            b
        })
        .collect();
    let mem_keys = ["MC", "MR", "M+", "M−", "MS"];
    let mw = (W - 16) / 5;
    let mut mem_buttons: Vec<Button> = mem_keys.iter().enumerate().map(|(i, k)| Button::new(8 + i as i32 * mw, top - 40, mw - 2, 32, k).subtle()).collect();
    ui::App::run(&mut win, |win, e| {
        for (i, b) in buttons.iter_mut().enumerate() {
            if b.event(e) {
                calc.press(KEYS[i]);
            }
        }
        for (i, b) in mem_buttons.iter_mut().enumerate() {
            if b.event(e) {
                calc.press(mem_keys[i]);
            }
        }
        keyboard(&mut calc, e);
        let t = win.theme;
        win.clear();
        let mut c = win.canvas();
        // display
        if !calc.expr.is_empty() {
            let w = ui::measure(&calc.expr);
            ui::text(&mut c, W - 20 - w, 22, &calc.expr, t.text2);
        }
        let mut size = 44.0;
        let mut dw = fonts().measure(&calc.display, size, Style::Bold);
        while dw > W - 40 && size > 18.0 {
            size -= 2.0;
            dw = fonts().measure(&calc.display, size, Style::Bold);
        }
        fonts().draw(&mut c, W - 20 - dw, 52 + (44 - size as i32) / 2, &calc.display, size, Style::Bold, t.text);
        if calc.memory != 0.0 {
            ui::text(&mut c, 16, 22, "M", t.accent);
        }
        for b in &mem_buttons {
            b.draw(&mut c, &t);
        }
        for b in buttons.iter_mut() {
            let k = b.label.as_str();
            let digit = k.chars().next().unwrap().is_ascii_digit() || k == "." || k == "±";
            if digit && b.kind != ui::ButtonKind::Primary {
                // digits on solid surface for contrast over glass
                b.kind = ui::ButtonKind::Secondary;
            }
            b.draw(&mut c, &t);
        }
        let _ = color::BLACK;
        true
    })
}

fn keyboard(calc: &mut Calc, e: &Event) {
    if e.kind != ev::KEY_DOWN {
        return;
    }
    if e.mods & mods::CTRL != 0 {
        if e.code == key::letter(b'c') {
            rt::win::clip_set(&calc.display);
        } else if e.code == key::letter(b'v') {
            let s = rt::win::clip_get();
            let s = s.trim().replace(',', "");
            if s.parse::<f64>().is_ok() {
                calc.display = s;
                calc.fresh = false;
            }
        }
        return;
    }
    let k: Option<&str> = match e.code {
        key::ENTER | key::KP_ENTER => Some("="),
        key::BACKSPACE => Some("⌫"),
        key::ESCAPE => Some("C"),
        key::DELETE => Some("CE"),
        _ => match char::from_u32(e.ch) {
            Some('+') => Some("+"),
            Some('-') => Some("−"),
            Some('*') | Some('x') => Some("×"),
            Some('/') => Some("÷"),
            Some('=') => Some("="),
            Some('%') => Some("%"),
            Some('.') | Some(',') => Some("."),
            Some(c) if c.is_ascii_digit() => Some(["0", "1", "2", "3", "4", "5", "6", "7", "8", "9"][(c as u8 - b'0') as usize]),
            _ => None,
        },
    };
    if let Some(k) = k {
        calc.press(k);
    }
}
