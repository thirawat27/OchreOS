//! Drawing of window frames, the floating dock, the tray and the cursor in
//! the Ochre glass style.

use alloc::vec::Vec;

use super::{DockItem, Hover};
use abi::win::{BORDER, TITLE_H};
use abi::{Rect, win};
use gfx::icons::{self, Icon};
use gfx::{Canvas, Px, Theme, color};
use text::{FontSet, Style};

const CAP_W: i32 = 46;

/// Caption buttons: [close, maximize, minimize] (None when not shown).
pub fn caption_buttons(r: Rect, flags: u32) -> [Option<Rect>; 3] {
    let close = Rect::new(r.right() - CAP_W - BORDER, r.y + BORDER, CAP_W, TITLE_H - BORDER);
    let max = if flags & win::RESIZABLE != 0 { Some(close.offset(-CAP_W, 0)) } else { None };
    let min_x = if max.is_some() { close.x - 2 * CAP_W } else { close.x - CAP_W };
    let min = if flags & win::DIALOG == 0 { Some(Rect::new(min_x, close.y, CAP_W, close.h)) } else { None };
    [Some(close), max, min]
}

/// Window frame: title text, app icon, caption buttons, outline.
#[allow(clippy::too_many_arguments)]
pub fn frame(c: &mut Canvas, fonts: &mut FontSet, r: Rect, rad: i32, title: &str, app: &str, flags: u32, focused: bool, hover: Option<u8>, pressed: Option<u8>, t: &Theme) {
    let fg = if focused { t.text } else { t.text2 };
    icons::draw(c, icons::for_app(app), r.x + 12, r.y + 8, 16);
    let btns = caption_buttons(r, flags);
    let right = btns.iter().flatten().map(|b| b.x).min().unwrap_or(r.right());
    let old = c.clip();
    c.set_clip(Rect::new(r.x + 36, r.y, right - r.x - 44, TITLE_H).intersect(&old));
    let lh = fonts.line_height(12.0);
    fonts.draw(c, r.x + 38, r.y + (TITLE_H - lh) / 2, title, 12.0, Style::Regular, fg);
    c.set_clip(old);
    for (k, b) in btns.iter().enumerate() {
        let Some(b) = b else { continue };
        let is_hover = hover == Some(k as u8);
        let is_pressed = pressed == Some(k as u8);
        let mut glyph = fg;
        if is_hover || is_pressed {
            let bg = if k == 0 {
                glyph = color::WHITE;
                if is_pressed { color::darken(t.danger, 8000) } else { t.danger }
            } else if is_pressed {
                t.surface_pressed
            } else {
                t.surface_hover
            };
            // Close button follows the window's top-right corner radius.
            if k == 0 {
                let old = c.clip();
                c.set_clip(b.intersect(&old));
                c.round_rect(Rect::new(b.x - 20, b.y, b.w + 20, b.h + 20), rad.max(1) - 1, bg);
                c.set_clip(old);
            } else {
                c.fill_rect(*b, bg);
            }
        }
        let kind = match k {
            0 => 0,
            1 => 2,
            _ => 1,
        };
        icons::caption(c, kind, b.x + b.w / 2, b.y + b.h / 2, glyph);
    }
    // outline + inner top highlight
    c.round_rect_outline(r, rad, if t.dark { color::alpha(color::WHITE, 30) } else { color::alpha(color::BLACK, 40) });
    if rad > 0 && focused {
        c.hline(r.x + rad, r.y + 1, r.w - 2 * rad, t.glass_edge);
    }
}

pub fn accent_button(c: &mut Canvas, fonts: &mut FontSet, r: Rect, label: &str, hover: bool, pressed: bool, t: &Theme) {
    let bg = if pressed { t.accent_pressed } else if hover { t.accent_hover } else { t.accent };
    c.round_rect(r, 6, bg);
    c.round_rect_outline(r, 6, color::alpha(color::WHITE, 40));
    let tw = fonts.measure(label, 13.0, Style::Bold);
    let lh = fonts.line_height(13.0);
    fonts.draw(c, r.x + (r.w - tw) / 2, r.y + (r.h - lh) / 2, label, 13.0, Style::Bold, t.on_accent);
}

// ---- dock -------------------------------------------------------------------------------

pub const DOCK_H: i32 = 54;
const CELL: i32 = 46;
const GAP: i32 = 4;

pub struct DockLayout {
    pub bar: Rect,
    pub launcher: Rect,
    pub items: Vec<Rect>,
}

pub fn dock_layout(w: i32, h: i32, n: usize) -> DockLayout {
    let n = n as i32;
    let width = 8 + CELL + 14 + n * CELL + (n - 1).max(0) * GAP + 8;
    let mut x = (w - width) / 2;
    // Keep clear of the tray island on narrow screens.
    let tray_x = tray_bar(w, h).x;
    if x + width > tray_x - 8 {
        x = (tray_x - 8 - width).max(8);
    }
    let y = h - DOCK_H - 7;
    let launcher = Rect::new(x + 8, y + 4, CELL, CELL);
    let mut items = Vec::new();
    let mut ix = launcher.right() + 14;
    for _ in 0..n {
        items.push(Rect::new(ix, y + 4, CELL, CELL));
        ix += CELL + GAP;
    }
    DockLayout { bar: Rect::new(x, y, width, DOCK_H), launcher, items }
}

/// Per-frame dock effects (magnification under the pointer, launch bounce).
pub struct DockFx {
    pub mag: f32,
    pub cursor_x: i32,
    /// (item index, 0 = launcher, bounce height in pixels)
    pub bounce: Vec<(usize, f32)>,
}

/// Dock layout with icons magnified around `cursor_x` by `mag` (0..1).
/// Scales are computed from the resting positions, then icons are laid out
/// again from the centre so the dock grows symmetrically, like a lens.
pub fn dock_layout_fx(w: i32, h: i32, n: usize, mag: f32, cursor_x: i32) -> DockLayout {
    let base = dock_layout(w, h, n);
    if mag <= 0.001 {
        return base;
    }
    let mut all = alloc::vec![base.launcher];
    all.extend(base.items.iter().copied());
    let scales: Vec<f32> = all.iter().map(|r| super::anim::magnify((r.x + r.w / 2 - cursor_x) as f32, CELL as f32, mag)).collect();
    let sizes: Vec<i32> = scales.iter().map(|s| (CELL as f32 * s) as i32).collect();
    let total: i32 = sizes.iter().sum::<i32>() + 14 + (n as i32 - 1).max(0) * GAP;
    let centre = base.bar.x + base.bar.w / 2;
    let mut x = centre - total / 2;
    let bottom = base.launcher.bottom();
    let mut rects = Vec::new();
    for (i, sz) in sizes.iter().enumerate() {
        rects.push(Rect::new(x, bottom - sz, *sz, *sz));
        x += sz + if i == 0 { 14 } else { GAP };
    }
    let width = total + 16;
    let bar = Rect::new(centre - width / 2, base.bar.y, width, base.bar.h);
    let launcher = rects.remove(0);
    DockLayout { bar, launcher, items: rects }
}

#[allow(clippy::too_many_arguments)]
pub fn dock(c: &mut Canvas, fonts: &mut FontSet, t: &Theme, w: i32, h: i32, backdrop: &[Px], items: &[DockItem], hover: Hover, pressed: Hover, lang: u32, fx: &DockFx) {
    let l = dock_layout_fx(w, h, items.len(), fx.mag, fx.cursor_x);
    c.shadow(l.bar, 18, 22, 8, color::alpha(color::BLACK, if t.dark { 160 } else { 70 }));
    c.glass_panel(l.bar, 18, backdrop, w, t);
    let lift = |idx: usize| fx.bounce.iter().find(|b| b.0 == idx).map(|b| b.1 as i32).unwrap_or(0);
    let cell = |c: &mut Canvas, r: Rect, idx: usize| {
        if hover == Hover::Dock(idx) || pressed == Hover::Dock(idx) {
            let a = if pressed == Hover::Dock(idx) { 60 } else { 40 };
            let r = r.offset(0, -lift(idx));
            c.round_rect(r, r.w * 10 / 46, if t.dark { color::alpha(color::WHITE, a / 2) } else { color::alpha(color::WHITE, a * 3) });
            c.round_rect_outline(r, r.w * 10 / 46, t.glass_edge);
        }
    };
    let press_off = |idx| if pressed == Hover::Dock(idx) { 1 } else { 0 };
    // Icons are drawn at 34/46 of their cell, centred.
    let icon_rect = |r: Rect| {
        let s = r.w * 34 / 46;
        Rect::new(r.x + (r.w - s) / 2, r.y + (r.h - s) / 2, s, s)
    };
    cell(c, l.launcher, 0);
    let lr = icon_rect(l.launcher);
    icons::logo(c, lr.x, lr.y + press_off(0) - lift(0), lr.w);
    // separator
    let sx = l.launcher.right() + 7;
    c.vline(sx, l.bar.y + 14, DOCK_H - 28, t.border_strong);
    for (i, it) in items.iter().enumerate() {
        let Some(&r) = l.items.get(i) else { break };
        cell(c, r, i + 1);
        let ir = icon_rect(r);
        icons::draw(c, icons::for_app(&it.app), ir.x, ir.y + press_off(i + 1) - lift(i + 1), ir.w);
        if it.running || fx.bounce.iter().any(|b| b.0 == i + 1) {
            let (pw, col) = if it.focused { (16, t.accent) } else { (6, t.text2) };
            c.round_rect(Rect::new(r.x + (r.w - pw) / 2, l.bar.bottom() - 6, pw, 3), 1, col);
        }
    }
    // tooltip
    if let Hover::Dock(i) = hover {
        let (r, name) = if i == 0 { (l.launcher, icons::app_name("launcher", lang)) } else if let (Some(it), Some(r)) = (items.get(i - 1), l.items.get(i - 1)) { (*r, icons::app_name(&it.app, lang)) } else { return };
        let tw = fonts.measure(name, 12.0, Style::Regular) + 20;
        let tr = Rect::new(r.x + r.w / 2 - tw / 2, r.y.min(l.bar.y) - 36, tw, 28);
        c.shadow(tr, 8, 10, 3, color::alpha(color::BLACK, 60));
        c.glass_panel(tr, 8, backdrop, w, t);
        let lh = fonts.line_height(12.0);
        fonts.draw(c, tr.x + 10, tr.y + (tr.h - lh) / 2, name, 12.0, Style::Regular, t.text);
    }
}

// ---- tray --------------------------------------------------------------------------------

pub fn tray_layout(w: i32, h: i32) -> [Rect; 4] {
    let bar = tray_bar(w, h);
    let y = bar.y + 7;
    let lang = Rect::new(bar.x + 8, y, 40, 40);
    let net = Rect::new(lang.right() + 2, y, 36, 40);
    let vol = Rect::new(net.right() + 2, y, 36, 40);
    let clock = Rect::new(vol.right() + 4, y, bar.right() - vol.right() - 12, 40);
    [lang, net, vol, clock]
}

fn tray_bar(w: i32, h: i32) -> Rect {
    let width = 230;
    Rect::new(w - width - 10, h - DOCK_H - 7, width, DOCK_H)
}

#[allow(clippy::too_many_arguments)]
pub fn tray(c: &mut Canvas, fonts: &mut FontSet, t: &Theme, w: i32, h: i32, backdrop: &[Px], clock: &str, layout: u32, hover: Hover) {
    let bar = tray_bar(w, h);
    c.shadow(bar, 16, 18, 6, color::alpha(color::BLACK, if t.dark { 150 } else { 60 }));
    c.glass_panel(bar, 16, backdrop, w, t);
    let items = tray_layout(w, h);
    for (i, r) in items.iter().enumerate() {
        if hover == Hover::Tray(i as u8) {
            c.round_rect(*r, 8, if t.dark { color::alpha(color::WHITE, 20) } else { color::alpha(color::WHITE, 120) });
        }
    }
    // language pill
    let pill = Rect::new(items[0].x + 4, items[0].y + 10, 32, 20);
    let thai = layout == 1;
    c.round_rect(pill, 10, if thai { t.accent } else { color::alpha(t.text, 40) });
    let ls = if thai { "TH" } else { "EN" };
    let lw = fonts.measure(ls, 11.0, Style::Bold);
    fonts.draw(c, pill.x + (pill.w - lw) / 2, pill.y + 1, ls, 11.0, Style::Bold, if thai { t.on_accent } else { t.text });
    // network + volume glyphs (simple line icons tinted with the text colour)
    let g = t.text;
    let n = items[1];
    for (k, hh) in [5, 9, 13, 17].iter().enumerate() {
        c.round_rect(Rect::new(n.x + 8 + k as i32 * 5, n.y + 29 - hh, 3, *hh), 1, g);
    }
    let v = items[2];
    c.round_rect(Rect::new(v.x + 8, v.y + 16, 5, 8), 1, g);
    c.line(v.x + 13, v.y + 16, v.x + 18, v.y + 11, g, 1);
    c.line(v.x + 13, v.y + 24, v.x + 18, v.y + 29, g, 1);
    c.vline(v.x + 18, v.y + 11, 19, g);
    c.line(v.x + 22, v.y + 15, v.x + 24, v.y + 20, g, 1);
    c.line(v.x + 24, v.y + 20, v.x + 22, v.y + 25, g, 1);
    // clock: time over date
    let (time, date) = clock.split_once('|').unwrap_or((clock, ""));
    let cr = items[3];
    let tw = fonts.measure(time, 13.0, Style::Bold);
    let dw = fonts.measure(date, 10.5, Style::Regular);
    fonts.draw(c, cr.right() - tw - 6, cr.y - 1, time, 13.0, Style::Bold, t.text);
    fonts.draw(c, cr.right() - dw - 6, cr.y + 19, date, 10.5, Style::Regular, t.text2);
}

// ---- cursor ------------------------------------------------------------------------------

/// Arrow cursor, 13x20: 1 = outline, 2 = fill.
const ARROW: [&str; 20] = [
    "1            ",
    "11           ",
    "121          ",
    "1221         ",
    "12221        ",
    "122221       ",
    "1222221      ",
    "12222221     ",
    "122222221    ",
    "1222222221   ",
    "12222222221  ",
    "122222222221 ",
    "1222222111111",
    "1222122221   ",
    "122112221    ",
    "1211 12221   ",
    "11   12221   ",
    "1     12221  ",
    "       1221  ",
    "        11   ",
];

pub fn cursor(c: &mut Canvas, x: i32, y: i32) {
    // soft shadow
    for (dy, row) in ARROW.iter().enumerate() {
        for (dx, ch) in row.bytes().enumerate() {
            if ch != b' ' {
                c.put(x + dx as i32 + 1, y + dy as i32 + 2, color::alpha(color::BLACK, 60));
            }
        }
    }
    for (dy, row) in ARROW.iter().enumerate() {
        for (dx, ch) in row.bytes().enumerate() {
            match ch {
                b'1' => c.set(x + dx as i32, y + dy as i32, color::hex(0x1a1a1a)),
                b'2' => c.set(x + dx as i32, y + dy as i32, color::WHITE),
                _ => {}
            }
        }
    }
}

/// 32x32 ARGB8 cursor for hardware cursors.
pub fn cursor_image() -> Vec<u32> {
    let mut v = alloc::vec![0u32; 32 * 32];
    for (dy, row) in ARROW.iter().enumerate() {
        for (dx, ch) in row.bytes().enumerate() {
            if ch != b' ' {
                let i = (dy + 2) * 32 + dx + 1;
                if v[i] == 0 {
                    v[i] = 0x3c000000;
                }
            }
        }
    }
    for (dy, row) in ARROW.iter().enumerate() {
        for (dx, ch) in row.bytes().enumerate() {
            let i = dy * 32 + dx;
            match ch {
                b'1' => v[i] = 0xff1a1a1a,
                b'2' => v[i] = 0xffffffff,
                _ => {}
            }
        }
    }
    v
}

#[allow(dead_code)]
pub fn icon_for(app: &str) -> Icon {
    icons::for_app(app)
}
