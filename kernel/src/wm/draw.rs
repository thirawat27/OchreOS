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
pub fn frame(
    c: &mut Canvas,
    fonts: &mut FontSet,
    r: Rect,
    rad: i32,
    title: &str,
    app: &str,
    flags: u32,
    focused: bool,
    hover: Option<u8>,
    pressed: Option<u8>,
    t: &Theme,
) {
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
    let bg = if pressed {
        t.accent_pressed
    } else if hover {
        t.accent_hover
    } else {
        t.accent
    };
    c.round_rect(r, 6, bg);
    c.round_rect_outline(r, 6, color::alpha(color::WHITE, 40));
    let tw = fonts.measure(label, 13.0, Style::Bold);
    let lh = fonts.line_height(13.0);
    fonts.draw(c, r.x + (r.w - tw) / 2, r.y + (r.h - lh) / 2, label, 13.0, Style::Bold, t.on_accent);
}

// ---- dock -------------------------------------------------------------------------------
//
// A floating "island" of frosted glass: no gloss bands or bevels, a hairline
// edge, a large soft shadow, full-colour image icons that magnify under the
// pointer, dot indicators for running apps and dark pill tooltips.

pub const DOCK_H: i32 = 68;
/// Distance from the dock to the bottom of the screen.
pub const DOCK_MARGIN: i32 = 8;
const CELL: i32 = 56;
const GAP: i32 = 2;
const DOCK_RADIUS: i32 = 24;

pub struct DockLayout {
    pub bar: Rect,
    pub launcher: Rect,
    pub items: Vec<Rect>,
}

pub fn dock_layout(w: i32, h: i32, n: usize) -> DockLayout {
    let n = n as i32;
    let pad = (DOCK_H - CELL) / 2;
    let width = pad + CELL + 17 + n * CELL + (n - 1).max(0) * GAP + pad;
    let mut x = (w - width) / 2;
    // Keep clear of the tray island on narrow screens.
    let tray_x = tray_bar(w, h).x;
    if x + width > tray_x - 10 {
        x = (tray_x - 10 - width).max(8);
    }
    let y = h - DOCK_H - DOCK_MARGIN;
    let launcher = Rect::new(x + pad, y + pad, CELL, CELL);
    let mut items = Vec::new();
    let mut ix = launcher.right() + 17;
    for _ in 0..n {
        items.push(Rect::new(ix, y + pad, CELL, CELL));
        ix += CELL + GAP;
    }
    DockLayout { bar: Rect::new(x, y, width, DOCK_H), launcher, items }
}

/// Frosted glass island used by the dock and the tray.
pub fn island(c: &mut Canvas, r: Rect, rad: i32, backdrop: &[Px], w: i32, t: &Theme) {
    c.shadow(r, rad, 30, 12, color::alpha(color::BLACK, if t.dark { 120 } else { 46 }));
    let tint = if t.dark { color::alpha(color::hex(0x1b1c21), 196) } else { color::alpha(color::hex(0xf7f5f2), 206) };
    c.glass(r, rad, backdrop, w, tint);
    c.round_rect_outline(r, rad, if t.dark { color::alpha(color::WHITE, 30) } else { color::alpha(color::WHITE, 175) });
}

/// Dark pill tooltip centred above `anchor_x` with its bottom at `bottom`.
pub fn tooltip(c: &mut Canvas, fonts: &mut FontSet, anchor_x: i32, bottom: i32, text: &str) {
    let tw = fonts.measure(text, 12.0, Style::Regular) + 22;
    let r = Rect::new(anchor_x - tw / 2, bottom - 28, tw, 28);
    c.shadow(r, 8, 10, 3, color::alpha(color::BLACK, 70));
    c.round_rect(r, 8, color::alpha(color::hex(0x1e1f24), 235));
    c.round_rect_outline(r, 8, color::alpha(color::WHITE, 26));
    let lh = fonts.line_height(12.0);
    fonts.draw(c, r.x + 11, r.y + (r.h - lh) / 2, text, 12.0, Style::Regular, color::hex(0xf4f4f6));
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
    let total: i32 = sizes.iter().sum::<i32>() + 17 + (n as i32 - 1).max(0) * GAP;
    let centre = base.bar.x + base.bar.w / 2;
    let mut x = centre - total / 2;
    let bottom = base.launcher.bottom();
    let mut rects = Vec::new();
    for (i, sz) in sizes.iter().enumerate() {
        rects.push(Rect::new(x, bottom - sz, *sz, *sz));
        x += sz + if i == 0 { 17 } else { GAP };
    }
    let width = total + (DOCK_H - CELL);
    let bar = Rect::new(centre - width / 2, base.bar.y, width, base.bar.h);
    let launcher = rects.remove(0);
    DockLayout { bar, launcher, items: rects }
}

#[allow(clippy::too_many_arguments)]
pub fn dock(
    c: &mut Canvas,
    fonts: &mut FontSet,
    t: &Theme,
    w: i32,
    h: i32,
    backdrop: &[Px],
    items: &[DockItem],
    hover: Hover,
    pressed: Hover,
    lang: u32,
    fx: &DockFx,
) {
    let l = dock_layout_fx(w, h, items.len(), fx.mag, fx.cursor_x);
    island(c, l.bar, DOCK_RADIUS, backdrop, w, t);
    let lift = |idx: usize| fx.bounce.iter().find(|b| b.0 == idx).map(|b| b.1 as i32).unwrap_or(0);
    // Pressed icons shrink slightly, like a physical button.
    let icon_box = |r: Rect, idx: usize| {
        let s = if pressed == Hover::Dock(idx) { r.w * 88 / 100 } else { r.w };
        Rect::new(r.x + (r.w - s) / 2, r.bottom() - s - (r.w - s) / 2 - lift(idx), s, s)
    };
    let lr = icon_box(l.launcher, 0);
    icons::draw(c, Icon::Launcher, lr.x, lr.y, lr.w);
    // separator between the launcher and the apps
    let sx = l.launcher.right() + 8;
    c.vline(sx, l.bar.y + 18, DOCK_H - 36, if t.dark { color::alpha(color::WHITE, 40) } else { color::alpha(color::BLACK, 30) });
    let dot = if t.dark { color::alpha(color::WHITE, 210) } else { color::alpha(color::hex(0x23262d), 190) };
    for (i, it) in items.iter().enumerate() {
        let Some(&r) = l.items.get(i) else { break };
        let ir = icon_box(r, i + 1);
        icons::draw(c, icons::for_app(&it.app), ir.x, ir.y, ir.w);
        if it.running || fx.bounce.iter().any(|b| b.0 == i + 1) {
            let cx = r.x + r.w / 2;
            if it.focused {
                c.round_rect(Rect::new(cx - 6, l.bar.bottom() - 6, 12, 3), 1, t.accent);
            } else {
                c.circle(cx, l.bar.bottom() - 5, 2, dot);
            }
        }
    }
    if let Hover::Dock(i) = hover {
        let (r, name) = if i == 0 {
            (l.launcher, icons::app_name("launcher", lang))
        } else if let (Some(it), Some(r)) = (items.get(i - 1), l.items.get(i - 1)) {
            (*r, icons::app_name(&it.app, lang))
        } else {
            return;
        };
        tooltip(c, fonts, r.x + r.w / 2, r.y.min(l.bar.y) - 8, name);
    }
}

// ---- tray --------------------------------------------------------------------------------

// Layout of the status island: [language badge] [network+volume capsule] [clock].
const TRAY_W: i32 = 236;

pub fn tray_layout(w: i32, h: i32) -> [Rect; 4] {
    let bar = tray_bar(w, h);
    let ch = 44;
    let y = bar.y + (bar.h - ch) / 2;
    let lang = Rect::new(bar.x + 12, y, 44, ch);
    // network and volume share one capsule (one hover / one click target pair)
    let net = Rect::new(lang.right() + 4, y, 36, ch);
    let vol = Rect::new(net.right(), y, 36, ch);
    let clock = Rect::new(vol.right() + 6, y, bar.right() - vol.right() - 18, ch);
    [lang, net, vol, clock]
}

fn tray_bar(w: i32, h: i32) -> Rect {
    Rect::new(w - TRAY_W - 10, h - DOCK_H - DOCK_MARGIN, TRAY_W, DOCK_H)
}

#[allow(clippy::too_many_arguments)]
pub fn tray(c: &mut Canvas, fonts: &mut FontSet, t: &Theme, w: i32, h: i32, backdrop: &[Px], clock: &str, layout: u32, hover: Hover) {
    let bar = tray_bar(w, h);
    island(c, bar, DOCK_RADIUS, backdrop, w, t);
    let items = tray_layout(w, h);
    let hov = if t.dark { color::alpha(color::WHITE, 24) } else { color::alpha(color::BLACK, 18) };
    let status = Rect::new(items[1].x, items[1].y, items[2].right() - items[1].x, items[1].h);
    match hover {
        Hover::Tray(0) => c.round_rect(items[0], 12, hov),
        Hover::Tray(1) | Hover::Tray(2) => c.round_rect(status, 12, hov),
        Hover::Tray(3) => c.round_rect(items[3], 12, hov),
        _ => {}
    }
    // Language badge: outlined for English, accent-filled for Thai.
    let thai = layout == 1;
    let lr = items[0];
    let badge = Rect::new(lr.x + (lr.w - 32) / 2, lr.y + (lr.h - 22) / 2, 32, 22);
    if thai {
        c.round_rect(badge, 7, t.accent);
    } else {
        c.round_rect_outline(badge, 7, color::alpha(t.text, 120));
    }
    let ls = if thai { "TH" } else { "EN" };
    let lw = fonts.measure(ls, 11.0, Style::Bold);
    let llh = fonts.line_height(11.0);
    fonts.draw(c, badge.x + (badge.w - lw) / 2, badge.y + (badge.h - llh) / 2, ls, 11.0, Style::Bold, if thai { t.on_accent } else { t.text });
    // Status capsule: network + volume glyphs (image assets, tinted).
    for (k, icon) in [(1usize, Icon::Network), (2, Icon::Volume)] {
        let r = items[k];
        icons::draw_tinted(c, icon, r.x + (r.w - 18) / 2, r.y + (r.h - 18) / 2, 18, t.text);
    }
    // Clock: time over a short date, right aligned.
    let (time, date) = clock.split_once('|').unwrap_or((clock, ""));
    let cr = items[3];
    let tw = fonts.measure(time, 14.0, Style::Bold);
    let dw = fonts.measure(date, 11.0, Style::Regular);
    let tlh = fonts.line_height(14.0);
    let dlh = fonts.line_height(11.0);
    let top = cr.y + (cr.h - tlh - dlh + 2) / 2;
    fonts.draw(c, cr.right() - tw - 8, top, time, 14.0, Style::Bold, t.text);
    fonts.draw(c, cr.right() - dw - 8, top + tlh - 2, date, 11.0, Style::Regular, t.text2);
}

// ---- cursor ------------------------------------------------------------------------------

/// Hot spot of the arrow image `/sys/icons/cursor-32.png` (its tip).
pub const CURSOR_HOT: (i32, i32) = (5, 3);

fn cursor_bitmap() -> Option<&'static icons::Bitmap> {
    // Stored as an icon asset: /sys/icons/cursor-32.png
    static CACHE: crate::sync::SpinLock<Option<usize>> = crate::sync::SpinLock::new(None);
    let mut g = CACHE.lock();
    if let Some(p) = *g {
        return if p == 0 { None } else { Some(unsafe { &*(p as *const icons::Bitmap) }) };
    }
    let b = crate::fs::read_file("/sys/icons/cursor-32.png")
        .ok()
        .and_then(|d| image::decode(&d).ok())
        .map(|im| &*alloc::boxed::Box::leak(alloc::boxed::Box::new(icons::bitmap_from_argb8(im.width, im.height, &im.pixels))));
    *g = Some(b.map(|b| b as *const _ as usize).unwrap_or(0));
    b
}

/// Hot spot of a pointer shape as drawn by [`cursor`].
pub fn cursor_hot(shape: u32) -> (i32, i32) {
    if shape == abi::cursor::ARROW && cursor_bitmap().is_some() { CURSOR_HOT } else { gfx::pointer::shape_art(shape).1 }
}

/// Draw the pointer `shape` with its hot spot at (x, y).
pub fn cursor(c: &mut Canvas, x: i32, y: i32, shape: u32) {
    if shape == abi::cursor::ARROW
        && let Some(b) = cursor_bitmap()
    {
        icons::blit(c, b, x - CURSOR_HOT.0, y - CURSOR_HOT.1, b.w, None);
        return;
    }
    let (art, hot) = gfx::pointer::shape_art(shape);
    for (dy, row) in art.iter().enumerate() {
        for (dx, ch) in row.bytes().enumerate() {
            let (px, py) = (x - hot.0 + dx as i32, y - hot.1 + dy as i32);
            match ch {
                b'1' => c.set(px, py, color::hex(0x1a1a1a)),
                b'2' => c.set(px, py, color::WHITE),
                _ => {}
            }
        }
    }
}

/// 32x32 ARGB8 image of the pointer `shape` for hardware cursors, hot spot
/// at [`cursor_hot`].
pub fn cursor_image(shape: u32) -> Vec<u32> {
    if shape == abi::cursor::ARROW
        && let Some(b) = cursor_bitmap()
    {
        return b.px.iter().map(|&p| color::to_argb8(p)).collect();
    }
    let (art, _) = gfx::pointer::shape_art(shape);
    let mut v = alloc::vec![0u32; 32 * 32];
    let at = |dx: usize, dy: usize| (dx < 32 && dy < 32).then_some(dy * 32 + dx);
    // A soft shadow one pixel right and two down, under the shape.
    for (dy, row) in art.iter().enumerate() {
        for (dx, ch) in row.bytes().enumerate() {
            if ch != b' '
                && let Some(i) = at(dx + 1, dy + 2)
                && v[i] == 0
            {
                v[i] = 0x3c000000;
            }
        }
    }
    for (dy, row) in art.iter().enumerate() {
        for (dx, ch) in row.bytes().enumerate() {
            if let Some(i) = at(dx, dy) {
                match ch {
                    b'1' => v[i] = 0xff1a1a1a,
                    b'2' => v[i] = 0xffffffff,
                    _ => {}
                }
            }
        }
    }
    v
}
