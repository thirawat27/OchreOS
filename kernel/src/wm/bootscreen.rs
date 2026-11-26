//! The boot / power screen drawn by the window server: the splash image
//! (decoded once by `crate::splash`), a spinner, and a status line. It fades
//! out into the desktop when the desktop has drawn its first frame, and
//! fades in again for "Shutting down" / "Restarting".

use alloc::string::String;
use alloc::vec::Vec;

use abi::Rect;
use gfx::g3d;
use gfx::{Canvas, Px, color};
use text::{FontSet, Style};

/// Fade durations.
pub const FADE_OUT_NS: u64 = 650_000_000;
pub const FADE_IN_NS: u64 = 350_000_000;
/// Shortest time the boot splash stays fully visible.
pub const MIN_SHOW_NS: u64 = 1_200_000_000;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Show,
    FadeOut(u64),
    FadeIn(u64),
}

pub struct BootScreen {
    /// The splash scaled to the screen.
    pub img: Vec<Px>,
    pub w: i32,
    pub h: i32,
    pub start: u64,
    pub phase: Phase,
    pub status: String,
}

impl BootScreen {
    pub fn new(img: Vec<Px>, w: i32, h: i32, now: u64, status: &str, fade_in: bool) -> BootScreen {
        BootScreen { img, w, h, start: now, phase: if fade_in { Phase::FadeIn(now) } else { Phase::Show }, status: String::from(status) }
    }

    /// Opacity of the boot screen over the desktop (1 = fully covering).
    pub fn alpha(&self, now: u64) -> f32 {
        match self.phase {
            Phase::Show => 1.0,
            Phase::FadeOut(t0) => {
                let t = g3d::clamp01(now.saturating_sub(t0) as f32 / FADE_OUT_NS as f32);
                1.0 - g3d::ease::in_out_cubic(t)
            }
            Phase::FadeIn(t0) => g3d::ease::out_cubic(g3d::clamp01(now.saturating_sub(t0) as f32 / FADE_IN_NS as f32)),
        }
    }

    /// The area the spinner and status line occupy (repainted every frame).
    pub fn activity_rect(&self) -> Rect {
        let cy = self.h * 70 / 100;
        Rect::new(self.w / 2 - 200, cy - 24, 400, 84)
    }

    /// Draw the boot screen over what is already in `c` (inside its clip).
    pub fn draw(&self, c: &mut Canvas, fonts: &mut FontSet, now: u64) {
        let a = self.alpha(now);
        if a <= 0.0 {
            return;
        }
        let a16 = (a * 65535.0) as u32;
        let r = c.clip().intersect(&Rect::new(0, 0, self.w, self.h));
        for y in r.y..r.bottom() {
            let row = (y * c.stride) as usize;
            let src = (y * self.w) as usize;
            for x in r.x..r.right() {
                let s = self.img[src + x as usize];
                let d = &mut c.buf[row + x as usize];
                *d = if a16 >= 65535 { s } else { color::mix(*d, s, a16) };
            }
        }
        // Spinner: 12 dots on a circle, the head bright and the tail fading.
        let cx = self.w / 2;
        let cy = self.h * 70 / 100;
        let rad = 15.0f32;
        let turn = (now.saturating_sub(self.start) % 1_000_000_000) as f32 / 1e9;
        for i in 0..12 {
            let k = i as f32 / 12.0;
            let ang = (turn - k) * 2.0 * g3d::PI;
            let (s, co) = g3d::sincos(ang);
            let px = cx + (rad * s) as i32;
            let py = cy - (rad * co) as i32;
            let fade = 1.0 - k * 0.85;
            let alpha = (fade * a * 255.0) as u8;
            c.circle(px, py, 3, color::alpha(color::hex(0xf4efe8), alpha));
        }
        // Status line
        if !self.status.is_empty() {
            let tw = fonts.measure(&self.status, 13.0, Style::Regular);
            fonts.draw(c, cx - tw / 2, cy + 34, &self.status, 13.0, Style::Regular, color::alpha(color::hex(0xc9c3ba), (a * 220.0) as u8));
        }
    }
}
