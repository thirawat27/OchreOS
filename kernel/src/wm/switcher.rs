//! The 3D window switcher (Alt+Tab): windows are shown as cards on a
//! cover-flow carousel. The selected card faces the viewer, the others turn
//! away in perspective and recede, each with a reflection on a glossy floor.
//! Selection changes glide with an eased animation.

use alloc::string::String;
use alloc::vec::Vec;

use abi::Rect;
use gfx::g3d::{self, ease};
use gfx::{Canvas, Px, color};

pub struct Snap {
    pub id: u32,
    pub px: Vec<Px>,
    pub w: i32,
    pub h: i32,
    pub title: String,
    pub app: String,
}

pub struct Switcher {
    pub snaps: Vec<Snap>,
    pub sel: usize,
    /// Animated carousel position (follows `sel`).
    pub pos: f32,
    pub opened: u64,
    /// Card slots laid out last frame (index, screen bbox) for clicks.
    pub hit: Vec<(usize, Rect)>,
}

const OPEN_NS: u64 = 220_000_000;

impl Switcher {
    pub fn new(snaps: Vec<Snap>, sel: usize, now: u64) -> Switcher {
        Switcher { pos: sel as f32, snaps, sel, opened: now, hit: Vec::new() }
    }

    pub fn step(&mut self, d: i32) {
        let n = self.snaps.len() as i32;
        if n == 0 {
            return;
        }
        self.sel = ((self.sel as i32 + d).rem_euclid(n)) as usize;
    }

    /// Advance the carousel; returns true while still moving.
    pub fn tick(&mut self, now: u64) -> bool {
        let d = self.sel as f32 - self.pos;
        let moving = g3d::abs(d) > 0.002;
        if moving {
            self.pos += d * 0.28;
            if g3d::abs(self.sel as f32 - self.pos) < 0.002 {
                self.pos = self.sel as f32;
            }
        }
        moving || now < self.opened + OPEN_NS
    }

    pub fn selected_id(&self) -> Option<u32> {
        self.snaps.get(self.sel).map(|s| s.id)
    }

    /// Draw the overlay over the whole screen.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(&mut self, c: &mut Canvas, w: i32, h: i32, backdrop: &[Px], fonts: &mut text::FontSet, dark: bool, accent: Px, now: u64) {
        let t_open = ease::out_cubic(g3d::clamp01(now.saturating_sub(self.opened) as f32 / OPEN_NS as f32));
        // Dimmed, blurred backdrop.
        let full = Rect::new(0, 0, w, h);
        c.glass(full, 0, backdrop, w, color::alpha(color::hex(if dark { 0x0b0d12 } else { 0x1a1d24 }), (150.0 * t_open) as u8));
        let floor_y = h as f32 * 0.62;
        let card_w = w as f32 * 0.36;
        let spacing = card_w * 0.42;
        // Draw from the farthest to the nearest so the centre card is on top.
        let mut order: Vec<usize> = (0..self.snaps.len()).collect();
        order.sort_by(|&a, &b| {
            let da = g3d::abs(a as f32 - self.pos);
            let db = g3d::abs(b as f32 - self.pos);
            db.partial_cmp(&da).unwrap_or(core::cmp::Ordering::Equal)
        });
        self.hit.clear();
        for i in order {
            let s = &self.snaps[i];
            let off = i as f32 - self.pos; // negative = left of centre
            let side = if off < 0.0 { -1.0 } else { 1.0 };
            let a = g3d::abs(off).min(3.5);
            // Centre card faces the viewer; the others turn by up to ~60°.
            let turn = if a < 1.0 { a } else { 1.0 };
            let ry = -side * 1.05 * turn;
            let x = w as f32 / 2.0 + side * (if a < 1.0 { a * card_w * 0.62 } else { card_w * 0.62 + (a - 1.0) * spacing });
            // Fit inside a card box of 36 % x 44 % of the screen.
            let fit = (card_w / s.w as f32).min(h as f32 * 0.44 / s.h as f32);
            let scale = fit * (1.0 - 0.12 * turn) * (0.82 + 0.18 * t_open);
            let ch = s.h as f32 * scale;
            let cy = floor_y - ch / 2.0 - 6.0;
            let z_fade = (1.0 - 0.18 * (a - 1.0).max(0.0)).max(0.25);
            let opacity = ((z_fade * t_open) * 65535.0) as u32;
            let q = g3d::card_corners(s.w as f32, s.h as f32, x, cy, 0.0, ry, scale, 1400.0);
            // Reflection: the card mirrored about the floor line. Texture row 0
            // (the window's top) lands farthest below the floor.
            let refl_quad = [
                (q[0].0, 2.0 * floor_y - q[0].1), // texture top-left -> far bottom
                (q[1].0, 2.0 * floor_y - q[1].1),
                (q[2].0, 2.0 * floor_y - q[2].1), // texture bottom -> touches the floor
                (q[3].0, 2.0 * floor_y - q[3].1),
            ];
            g3d::textured_quad(c, &s.px, s.w, s.h, s.w, &refl_quad, opacity / 5);
            // shadow + card
            let bb = super::anim::bbox(&q, 0);
            c.shadow(bb, 12, 26, 10, color::alpha(color::BLACK, (120.0 * z_fade * t_open) as u8));
            g3d::textured_quad(c, &s.px, s.w, s.h, s.w, &q, opacity);
            if i == self.sel {
                // accent ring around the selected card
                let r = bb;
                c.round_rect_outline(Rect::new(r.x - 3, r.y - 3, r.w + 6, r.h + 6), 14, color::alpha(accent, (230.0 * t_open) as u8));
                c.round_rect_outline(Rect::new(r.x - 2, r.y - 2, r.w + 4, r.h + 4), 13, color::alpha(accent, (230.0 * t_open) as u8));
            }
            self.hit.push((i, bb));
        }
        // Fade the reflections into the background.
        let fade_h = (h as f32 - floor_y) as i32;
        for y in 0..fade_h {
            let a = 255 - (255 * (fade_h - y) / fade_h.max(1)).min(255) as u32;
            let a = ((a as f32 * 0.85 + 40.0).min(255.0) * t_open) as u8;
            c.fill_rect(Rect::new(0, floor_y as i32 + y, w, 1), color::alpha(color::hex(if dark { 0x0b0d12 } else { 0x1a1d24 }), a / 2));
        }
        // Title of the selected window.
        if let Some(s) = self.snaps.get(self.sel) {
            let title = if s.title.is_empty() { &s.app } else { &s.title };
            let tw = fonts.measure(title, 18.0, text::Style::Bold);
            let ty = (floor_y as i32) + 40;
            let pill = Rect::new(w / 2 - tw / 2 - 22, ty - 10, tw + 44, 44);
            c.round_rect(pill, 22, color::alpha(color::WHITE, (34.0 * t_open) as u8));
            fonts.draw(c, w / 2 - tw / 2, ty, title, 18.0, text::Style::Bold, color::alpha(color::WHITE, (255.0 * t_open) as u8));
            let hint = "Tab / Shift+Tab   ·   Enter   ·   Esc";
            let hw = fonts.measure(hint, 12.0, text::Style::Regular);
            fonts.draw(c, w / 2 - hw / 2, ty + 52, hint, 12.0, text::Style::Regular, color::alpha(color::WHITE, (150.0 * t_open) as u8));
        }
        if self.snaps.is_empty() {
            let msg = "No open windows";
            let tw = fonts.measure(msg, 18.0, text::Style::Bold);
            fonts.draw(c, w / 2 - tw / 2, h / 2 - 12, msg, 18.0, text::Style::Bold, color::alpha(color::WHITE, 220));
        }
    }

    /// Card under the pointer (topmost first: the last drawn is the nearest).
    pub fn card_at(&self, x: i32, y: i32) -> Option<usize> {
        self.hit.iter().rev().find(|(_, r)| r.contains(x, y)).map(|(i, _)| *i)
    }
}
