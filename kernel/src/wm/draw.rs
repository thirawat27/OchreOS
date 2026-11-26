//! Drawing of window frames, the taskbar and the mouse cursor (Win95 style).

use alloc::string::String;
use alloc::vec::Vec;

use super::Window;
use abi::win::{BORDER, TASKBAR_H, TITLE_H};
use abi::{Rect, win};
use gfx::{Canvas, Theme};
use text::{FontSet, Style};

const BTN_W: i32 = 16;
const BTN_H: i32 = 14;

pub fn close_button(r: Rect) -> Rect {
    Rect::new(r.right() - BORDER - BTN_W - 2, r.y + BORDER + 2, BTN_W, BTN_H)
}

pub fn max_button(r: Rect) -> Rect {
    Rect::new(r.right() - BORDER - 2 * BTN_W - 4, r.y + BORDER + 2, BTN_W, BTN_H)
}

pub fn min_button(r: Rect, flags: u32) -> Rect {
    let n = if flags & win::RESIZABLE != 0 { 3 } else { 2 };
    Rect::new(r.right() - BORDER - n * BTN_W - 4, r.y + BORDER + 2, BTN_W, BTN_H)
}

fn caption_glyph(c: &mut Canvas, b: Rect, kind: u8, color: u32) {
    let cx = b.x + 4;
    let cy = b.y + 3;
    match kind {
        0 => {
            // close: X
            for i in 0..7 {
                c.hline(cx + i, cy + i, 2, color);
                c.hline(cx + 6 - i, cy + i, 2, color);
            }
        }
        1 => {
            // minimize: underscore
            c.fill_rect(Rect::new(cx, cy + 6, 6, 2), color);
        }
        2 => {
            // maximize: box
            c.rect(Rect::new(cx - 1, cy - 1, 9, 8), color);
            c.hline(cx - 1, cy, 9, color);
        }
        _ => {}
    }
}

fn small_button(c: &mut Canvas, b: Rect, t: &Theme, kind: u8) {
    c.fill_rect(b, t.face);
    c.bevel_raised(b, t);
    caption_glyph(c, b, kind, t.text);
}

/// Draw the frame (border + title bar) of a window.
pub fn frame(c: &mut Canvas, fonts: &mut FontSet, w: &Window, focused: bool, t: &Theme) {
    let r = w.rect;
    c.fill_rect(Rect::new(r.x, r.y, r.w, BORDER + TITLE_H), t.face);
    c.fill_rect(Rect::new(r.x, r.y, BORDER, r.h), t.face);
    c.fill_rect(Rect::new(r.right() - BORDER, r.y, BORDER, r.h), t.face);
    c.fill_rect(Rect::new(r.x, r.bottom() - BORDER, r.w, BORDER), t.face);
    c.bevel_raised(r, t);
    let tb = Rect::new(r.x + BORDER - 1, r.y + BORDER - 1, r.w - 2 * BORDER + 2, TITLE_H - 1);
    let (a, b) = if focused { t.active_title } else { t.inactive_title };
    c.gradient_h(tb, a, b);
    // App icon: a small window glyph
    let ix = tb.x + 3;
    let iy = tb.y + 2;
    c.fill_rect(Rect::new(ix, iy, 14, 12), 0xffffff);
    c.rect(Rect::new(ix, iy, 14, 12), 0x000000);
    c.fill_rect(Rect::new(ix + 1, iy + 1, 12, 3), t.active_title.0);
    // Title text (clipped before the buttons)
    let old = c.clip();
    let text_clip = Rect::new(tb.x + 20, tb.y, min_button(r, w.flags).x - tb.x - 24, tb.h).intersect(&old);
    c.set_clip(text_clip);
    let fg = if focused { t.title_text } else { gfx::color::mix(t.title_text, b, 80) };
    fonts.draw(c, tb.x + 21, tb.y - 1, &w.title, 12.0, Style::Bold, fg);
    c.set_clip(old);
    small_button(c, close_button(r), t, 0);
    if w.flags & win::RESIZABLE != 0 {
        small_button(c, max_button(r), t, 2);
    }
    if w.flags & win::DIALOG == 0 {
        small_button(c, min_button(r, w.flags), t, 1);
    }
    // Resize grip
    if w.flags & win::RESIZABLE != 0 {
        let gx = r.right() - BORDER - 1;
        let gy = r.bottom() - BORDER - 1;
        for i in 0..3 {
            let o = 3 + i * 4;
            c.line(gx - o, gy, gx, gy - o, t.highlight, 1);
            c.line(gx - o + 1, gy, gx, gy - o + 1, t.shadow, 1);
        }
    }
}

pub fn button(c: &mut Canvas, fonts: &mut FontSet, r: Rect, label: &str, pressed: bool, default: bool, t: &Theme) {
    c.fill_rect(r, t.face);
    let inner = if default {
        c.rect(r, t.dark);
        Rect::new(r.x + 1, r.y + 1, r.w - 2, r.h - 2)
    } else {
        r
    };
    if pressed { c.bevel_sunken(inner, t) } else { c.bevel_raised(inner, t) }
    let tw = fonts.measure(label, 12.0, Style::Regular);
    let lh = fonts.line_height(12.0);
    let off = pressed as i32;
    fonts.draw(c, r.x + (r.w - tw) / 2 + off, r.y + (r.h - lh) / 2 + off, label, 12.0, Style::Regular, t.text);
}

pub fn error_icon(c: &mut Canvas, x: i32, y: i32) {
    c.ellipse(Rect::new(x, y, 32, 32), 0xff0000, true);
    c.ellipse(Rect::new(x, y, 32, 32), 0x800000, false);
    for i in 0..14 {
        c.fill_rect(Rect::new(x + 9 + i, y + 8 + i, 3, 2), 0xffffff);
        c.fill_rect(Rect::new(x + 20 - i, y + 8 + i, 3, 2), 0xffffff);
    }
}

pub fn start_button(h: i32) -> Rect {
    Rect::new(2, h - TASKBAR_H + 4, 74, TASKBAR_H - 7)
}

fn tray_rect(w: i32, h: i32) -> Rect {
    Rect::new(w - 104, h - TASKBAR_H + 4, 102, TASKBAR_H - 7)
}

pub fn lang_rect(w: i32, h: i32) -> Rect {
    let t = tray_rect(w, h);
    Rect::new(t.x + 4, t.y + 3, 26, t.h - 6)
}

pub fn taskbar_layout(w: i32, h: i32, n: usize) -> Vec<Rect> {
    let x0 = 82;
    let avail = w - x0 - 110;
    if n == 0 {
        return Vec::new();
    }
    let bw = (avail / n as i32).min(160).max(40);
    (0..n as i32).map(|i| Rect::new(x0 + i * (bw + 3), h - TASKBAR_H + 4, bw, TASKBAR_H - 7)).collect()
}

fn logo(c: &mut Canvas, x: i32, y: i32) {
    // Four-colour "Ochre" flag
    let cols = [0xcc7722, 0x2a8a3a, 0x2050c0, 0xe0b020];
    for (i, col) in cols.iter().enumerate() {
        let dx = (i as i32 % 2) * 8;
        let dy = (i as i32 / 2) * 7;
        c.fill_rect(Rect::new(x + dx, y + dy, 7, 6), *col);
    }
}

#[allow(clippy::too_many_arguments)]
pub fn taskbar(c: &mut Canvas, fonts: &mut FontSet, t: &Theme, w: i32, h: i32, start_pressed: bool, buttons: &[(Rect, String, bool)], clock: &str, layout: u32, ui_lang: u32) {
    let bar = Rect::new(0, h - TASKBAR_H, w, TASKBAR_H);
    c.fill_rect(bar, t.face);
    c.hline(0, bar.y, w, t.light);
    c.hline(0, bar.y + 1, w, t.highlight);
    // Start button
    let sb = start_button(h);
    if start_pressed { c.bevel_sunken(sb, t) } else { c.bevel_raised(sb, t) }
    let off = start_pressed as i32;
    logo(c, sb.x + 6 + off, sb.y + 5 + off);
    let label = if ui_lang == 1 { "เริ่ม" } else { "Start" };
    fonts.draw(c, sb.x + 26 + off, sb.y + 2 + off, label, 12.0, Style::Bold, t.text);
    // Window buttons
    for (r, title, active) in buttons {
        if *active {
            c.fill_rect(*r, t.light);
            c.dither(*r, t.highlight);
            c.bevel_sunken(*r, t);
        } else {
            c.fill_rect(*r, t.face);
            c.bevel_raised(*r, t);
        }
        let old = c.clip();
        c.set_clip(Rect::new(r.x + 4, r.y, r.w - 8, r.h).intersect(&old));
        let mut ic = Rect::new(r.x + 5, r.y + 6, 12, 10);
        if *active {
            ic = ic.offset(1, 1);
        }
        c.fill_rect(ic, 0xffffff);
        c.rect(ic, 0x000000);
        c.fill_rect(Rect::new(ic.x + 1, ic.y + 1, 10, 2), t.active_title.0);
        let style = if *active { Style::Bold } else { Style::Regular };
        fonts.draw(c, r.x + 21 + *active as i32, r.y + 2 + *active as i32, title, 12.0, style, t.text);
        c.set_clip(old);
    }
    // Tray: language indicator + clock
    let tr = tray_rect(w, h);
    c.bevel_thin(tr, t, true);
    let lr = lang_rect(w, h);
    c.fill_rect(lr, if layout == 1 { 0x1f4e9a } else { 0x404040 });
    let ls = if layout == 1 { "TH" } else { "EN" };
    let lw = fonts.measure(ls, 11.0, Style::Bold);
    fonts.draw(c, lr.x + (lr.w - lw) / 2, lr.y, ls, 11.0, Style::Bold, 0xffffff);
    let cw = fonts.measure(clock, 12.0, Style::Regular);
    fonts.draw(c, tr.right() - cw - 10, tr.y + 2, clock, 12.0, Style::Regular, t.text);
}

/// Classic arrow cursor, 12x19 (1 = black, 2 = white).
const ARROW: [&str; 19] = [
    "1           ",
    "11          ",
    "121         ",
    "1221        ",
    "12221       ",
    "122221      ",
    "1222221     ",
    "12222221    ",
    "122222221   ",
    "1222222221  ",
    "12222222221 ",
    "122222211111",
    "12212221    ",
    "121 12221   ",
    "11  12221   ",
    "1    12221  ",
    "     12221  ",
    "      1221  ",
    "       11   ",
];

pub fn cursor(c: &mut Canvas, x: i32, y: i32) {
    for (dy, row) in ARROW.iter().enumerate() {
        for (dx, ch) in row.bytes().enumerate() {
            match ch {
                b'1' => c.put(x + dx as i32, y + dy as i32, 0x000000),
                b'2' => c.put(x + dx as i32, y + dy as i32, 0xffffff),
                _ => {}
            }
        }
    }
}

/// 32x32 ARGB cursor image for hardware cursors.
pub fn cursor_image() -> Vec<u32> {
    let mut v = alloc::vec![0u32; 32 * 32];
    for (dy, row) in ARROW.iter().enumerate() {
        for (dx, ch) in row.bytes().enumerate() {
            v[dy * 32 + dx] = match ch {
                b'1' => 0xff000000,
                b'2' => 0xffffffff,
                _ => 0,
            };
        }
    }
    v
}
