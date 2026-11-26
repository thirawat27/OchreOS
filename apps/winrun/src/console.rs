//! The console window: a scrolling monospace text view of the program's
//! output with an inline input line, plus message boxes requested by the
//! program. Runs on winrun's main (UI) thread.

use alloc::string::String;
use alloc::vec::Vec;

use abi::{Event, Rect, ev, key, mods};
use ui::{Icon, Style, Window, color, fonts, tr};

use crate::host::{self, CONSOLE, Cell, HOST, MsgBox};

const SIZE: f32 = 14.0;
const PAD: i32 = 8;
const TIMER: u32 = 1;

/// The Windows console palette (attribute colour indices 0..15).
const PALETTE: [u32; 16] = [
    0x0c0c0c, 0x0037da, 0x13a10e, 0x3a96dd, 0xc50f1f, 0x881798, 0xc19c00, 0xcccccc, 0x767676, 0x3b78ff, 0x16c60c, 0x61d6d6, 0xe74856, 0xb4009e, 0xf9f1a5, 0xf2f2f2,
];

fn pal(i: u8) -> ui::Px {
    color::hex(PALETTE[(i & 15) as usize])
}

/// Show a program's message box as an Ochre dialog; returns the Win32 button ID.
pub fn show_message_box(m: &MsgBox) -> u32 {
    let (labels, ids): (&[&str], &[u32]) = match m.style & 0xf {
        1 => (&["OK", "Cancel"], &[1, 2]),
        2 => (&["Abort", "Retry", "Ignore"], &[3, 4, 5]),
        3 => (&["Yes", "No", "Cancel"], &[6, 7, 2]),
        4 => (&["Yes", "No"], &[6, 7]),
        5 => (&["Retry", "Cancel"], &[4, 2]),
        6 => (&["Cancel", "Try Again", "Continue"], &[2, 10, 11]),
        _ => (&["OK"], &[1]),
    };
    let icon = match m.style & 0xf0 {
        0x10 => Icon::Error,
        0x30 => Icon::Warning,
        _ => Icon::Info,
    };
    let names: Vec<String> = labels.iter().map(|l| tr(l)).collect();
    let refs: Vec<&str> = names.iter().map(|s| s.as_str()).collect();
    let i = ui::dialog::message(&m.title, &m.text, icon, &refs);
    ids.get(i).copied().unwrap_or(ids[ids.len() - 1])
}

/// Answer a pending message box, if any. Returns true if one was shown.
pub fn poll_message_box() -> bool {
    let m = HOST.lock().msgbox.take();
    match m {
        Some(m) => {
            let id = show_message_box(&m);
            host::answer_message_box(id);
            true
        }
        None => false,
    }
}

struct View {
    title: String,
    /// The line being typed (cooked input mode).
    pending: String,
    /// Rows scrolled up from the bottom (0 follows the output).
    scroll: usize,
    /// Cell width (fractional: glyph advances are not whole pixels).
    cw: f32,
    lh: i32,
    exit_shown: bool,
    caret_on: bool,
    blink: u32,
}

impl View {
    fn cols(&self, win: &Window) -> usize {
        (((win.width - 2 * PAD) as f32 / self.cw) as usize).max(10)
    }
    /// Left edge of column `col`.
    fn x(&self, col: usize) -> i32 {
        PAD + (col as f32 * self.cw + 0.5) as i32
    }
    fn rows(&self, win: &Window) -> usize {
        (((win.height - 2 * PAD) / self.lh.max(1)).max(1)) as usize
    }
}

/// Visual rows (wrapped at `cols`) of the console, with the pending input
/// appended at the cursor. Returns (rows, caret position in the rows).
fn layout(pending: &str, cols: usize, show_input: bool) -> (Vec<Vec<Cell>>, Option<(usize, usize)>) {
    let c = CONSOLE.lock();
    let mut rows = Vec::new();
    let mut caret = None;
    let n = c.lines.len();
    for (li, line) in c.lines.iter().enumerate() {
        let mut cells: Vec<Cell> = line.clone();
        let mut cur = None;
        if li + 1 == n {
            let mut col = c.col;
            if show_input {
                for ch in pending.chars() {
                    let cell = Cell { ch, attr: 0x0f };
                    if col < cells.len() {
                        cells[col] = cell;
                    } else {
                        while cells.len() < col {
                            cells.push(Cell { ch: ' ', attr: c.attr });
                        }
                        cells.push(cell);
                    }
                    col += 1;
                }
            }
            cur = Some(col);
        }
        let first = rows.len();
        if cells.is_empty() {
            rows.push(Vec::new());
        }
        for chunk in cells.chunks(cols) {
            rows.push(chunk.to_vec());
        }
        if let Some(col) = cur {
            let r = first + col / cols;
            while rows.len() <= r {
                rows.push(Vec::new());
            }
            caret = Some((r, col % cols));
        }
    }
    (rows, caret)
}

fn draw(win: &mut Window, v: &View) {
    let cols = v.cols(win);
    let nrows = v.rows(win);
    let (exited, raw) = (HOST.lock().exited.is_some(), CONSOLE.lock().raw_mode);
    let (rows, caret) = layout(&v.pending, cols, !raw && !exited);
    let total = rows.len();
    let scroll = v.scroll.min(total.saturating_sub(nrows));
    let top = total.saturating_sub(nrows + scroll);
    let (w, h) = (win.width, win.height);
    let mut c = win.canvas();
    c.set_rect(Rect::new(0, 0, w, h), pal(0));
    let f = fonts();
    for (i, row) in rows.iter().enumerate().skip(top).take(nrows) {
        let y = PAD + (i - top) as i32 * v.lh;
        let mut col = 0;
        while col < row.len() {
            let attr = row[col].attr;
            let start = col;
            let mut s = String::new();
            while col < row.len() && row[col].attr == attr {
                s.push(row[col].ch);
                col += 1;
            }
            let x = v.x(start);
            if attr >> 4 != 0 {
                c.set_rect(Rect::new(x, y, v.x(col) - x, v.lh), pal(attr >> 4));
            }
            f.draw(&mut c, x, y, &s, SIZE, Style::Mono, pal(attr & 15));
        }
    }
    if let Some((r, col)) = caret {
        if !exited && v.caret_on && r >= top && r < top + nrows {
            let y = PAD + (r - top) as i32 * v.lh;
            c.set_rect(Rect::new(v.x(col), y + v.lh - 3, v.x(col + 1) - v.x(col), 2), pal(7));
        }
    }
    win.invalidate_all();
}

fn key_event(e: &Event, v: &mut View, win: &Window) {
    let (exited, raw) = (HOST.lock().exited.is_some(), CONSOLE.lock().raw_mode);
    let page = v.rows(win).saturating_sub(1).max(1);
    if e.code == key::PAGEUP && e.mods & mods::SHIFT != 0 || (e.code == key::PAGEUP && !raw) {
        v.scroll += page;
        return;
    }
    if e.code == key::PAGEDOWN && e.mods & mods::SHIFT != 0 || (e.code == key::PAGEDOWN && !raw) {
        v.scroll = v.scroll.saturating_sub(page);
        return;
    }
    if e.mods & mods::CTRL != 0 && e.mods & mods::SHIFT != 0 && e.code == key::letter(b'c') {
        rt::win::clip_set(&CONSOLE.lock().text());
        return;
    }
    if exited {
        return;
    }
    v.scroll = 0;
    if e.mods & mods::CTRL != 0 && e.code == key::letter(b'c') {
        // Ctrl+C ends the program (and closes its console), like on Windows.
        crate::win::crt::flush_all();
        rt::proc::exit(0xC000_013Au32 as i32);
    }
    if e.mods & mods::CTRL != 0 && e.mods & mods::SHIFT == 0 && e.code == key::letter(b'v') && !raw {
        let clip = rt::win::clip_get();
        for (i, part) in clip.split('\n').enumerate() {
            if i > 0 {
                let line = core::mem::take(&mut v.pending);
                host::submit_line(&line, false);
            }
            v.pending.push_str(part.trim_end_matches('\r'));
        }
        return;
    }
    if raw {
        let k = match e.code {
            key::ENTER | key::KP_ENTER => 0x0d,
            key::BACKSPACE => 0x08,
            key::ESCAPE => 0x1b,
            key::TAB => 0x09,
            _ if e.ch != 0 => e.ch,
            c if (key::F1..=key::F12).contains(&c) || (key::INSERT..=key::UP).contains(&c) => 0x1_0000 + c,
            _ => return,
        };
        host::submit_key(k);
        return;
    }
    match e.code {
        key::ENTER | key::KP_ENTER => {
            let line = core::mem::take(&mut v.pending);
            host::submit_line(&line, false);
        }
        key::BACKSPACE => {
            v.pending.pop();
        }
        key::ESCAPE => v.pending.clear(),
        c if e.mods & mods::CTRL != 0 && c == key::letter(b'z') => {
            let line = core::mem::take(&mut v.pending);
            host::submit_line(&line, true);
        }
        _ => {
            if let Some(ch) = char::from_u32(e.ch).filter(|c| !c.is_control()) {
                if e.mods & mods::CTRL == 0 {
                    v.pending.push(ch);
                }
            }
        }
    }
}

/// Run the console window until the user closes it. Returns the program's exit code.
pub fn run(title: &str) -> i32 {
    let f = fonts();
    let cw = (f.measure(&"M".repeat(100), SIZE, Style::Mono) as f32 / 100.0).max(1.0);
    let lh = f.line_height(SIZE).max(1);
    let mut win = Window::resizable(title, (80.0 * cw) as i32 + 2 * PAD, 25 * lh + 2 * PAD);
    let mut v = View { title: String::from(title), pending: String::new(), scroll: 0, cw, lh, exit_shown: false, caret_on: true, blink: 0 };
    rt::win::timer_set(TIMER, 30);
    let mut code = 0;
    ui::App::run(&mut win, |win, e| {
        let mut redraw = e.kind == ev::NONE || e.kind == ev::RESIZE || e.kind == ev::SETTINGS_CHANGED;
        match e.kind {
            ev::TIMER => {
                v.blink += 1;
                if v.blink % 16 == 0 {
                    v.caret_on = !v.caret_on;
                    redraw = true;
                }
            }
            ev::KEY_DOWN => {
                key_event(e, &mut v, win);
                v.caret_on = true;
                redraw = true;
            }
            ev::WHEEL => {
                let d = e.code as i32;
                v.scroll = if d > 0 { v.scroll + 3 * d as usize } else { v.scroll.saturating_sub(3 * d.unsigned_abs() as usize) };
                redraw = true;
            }
            ev::CLOSE => {
                HOST.lock().closing = true;
                return false;
            }
            _ => {}
        }
        if poll_message_box() {
            redraw = true;
        }
        {
            let mut h = HOST.lock();
            if h.title_changed {
                h.title_changed = false;
                v.title = h.title.clone();
                win.set_title(&v.title);
            }
            if let (Some(c), false) = (h.exited, v.exit_shown) {
                v.exit_shown = true;
                code = c as i32;
                drop(h);
                let msg = alloc::format!("{} {} ({:#x})", tr("Process exited with code"), c as i32, c);
                let mut con = CONSOLE.lock();
                if con.col != 0 {
                    con.write_str("\n");
                }
                let a = con.attr;
                con.attr = 0x08;
                con.write_str(&msg);
                con.attr = a;
                drop(con);
                win.set_title(&alloc::format!("{} - {}", v.title, tr("finished")));
                redraw = true;
            }
        }
        {
            let mut c = CONSOLE.lock();
            if c.dirty {
                c.dirty = false;
                redraw = true;
            }
        }
        if redraw {
            draw(win, &v);
        }
        true
    });
    code
}
