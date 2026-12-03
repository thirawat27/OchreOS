//! Notifications: a list kept by the window server, shown as toasts in the
//! top-right corner and read back by the desktop for its panel.
//!
//! An app posts with `NOTIFY(title, body, action)`; the action is a program
//! and an argument (`imageview /home/Pictures/x.png`) started when the toast
//! is clicked, as the user who posted it. At most [`MAX_KEPT`] are kept, a
//! process may post [`RATE`] a minute (more are dropped and logged), and
//! with Do Not Disturb (`config::DND`) they are kept without a toast.

use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;

use gfx::{Canvas, Rect, Theme, color};
use text::{FontSet, Style};

pub const MAX_KEPT: usize = 50;
pub const MAX_TITLE: usize = 100;
pub const MAX_BODY: usize = 500;
pub const MAX_ACTION: usize = 256;
/// Posts a process may make in a minute.
pub const RATE: usize = 10;
/// How long a toast stays up.
const SHOW_NS: u64 = 5_000_000_000;
/// Toasts on screen at once (newest on top).
const STACK: usize = 3;
pub const TOAST_W: i32 = 360;
const TOAST_H: i32 = 84;
const MARGIN: i32 = 16;

pub struct Note {
    pub id: u32,
    pub cred: crate::users::Cred,
    pub app: String,
    pub title: String,
    pub body: String,
    pub action: String,
    pub time: u64,
    /// Until when its toast shows (0: no toast).
    pub until: u64,
}

#[derive(Default)]
pub struct Notes {
    list: VecDeque<Note>,
    next_id: u32,
    /// Recent post times per process, for the rate limit.
    recent: Vec<(u32, VecDeque<u64>)>,
}

/// Text from an app made safe to show: no control characters except line
/// breaks in the body, at most `max` characters.
fn clean(s: &str, max: usize, lines: bool) -> String {
    s.chars().filter(|&c| !c.is_control() || (lines && c == '\n')).take(max).collect::<String>().trim().into()
}

impl Notes {
    /// Add a notification; `Err` when the process posts too often.
    #[allow(clippy::too_many_arguments)]
    pub fn post(&mut self, pid: u32, cred: crate::users::Cred, app: &str, title: &str, body: &str, action: &str, now: u64, quiet: bool) -> Result<u32, ()> {
        let minute = 60_000_000_000;
        let slot = match self.recent.iter().position(|r| r.0 == pid) {
            Some(i) => i,
            None => {
                self.recent.push((pid, VecDeque::new()));
                self.recent.len() - 1
            }
        };
        let times = &mut self.recent[slot].1;
        while times.front().is_some_and(|&t| now.saturating_sub(t) > minute) {
            times.pop_front();
        }
        if times.len() >= RATE {
            return Err(());
        }
        times.push_back(now);
        self.next_id = self.next_id.wrapping_add(1).max(1);
        let n = Note {
            id: self.next_id,
            cred,
            app: clean(app, 32, false),
            title: clean(title, MAX_TITLE, false),
            body: clean(body, MAX_BODY, true),
            action: clean(action, MAX_ACTION, false),
            time: crate::time::unix_time(),
            until: if quiet { 0 } else { now + SHOW_NS },
        };
        let id = n.id;
        self.list.push_front(n);
        self.list.truncate(MAX_KEPT);
        Ok(id)
    }

    pub fn process_exited(&mut self, pid: u32) {
        self.recent.retain(|r| r.0 != pid);
    }

    /// Remove one (`id`) or all (0). Returns whether anything went.
    pub fn clear(&mut self, id: u32) -> bool {
        let n = self.list.len();
        if id == 0 {
            self.list.clear();
        } else {
            self.list.retain(|x| x.id != id);
        }
        self.list.len() != n
    }

    /// The list as text for `NOTIFY_LIST`: one line per notification,
    /// `id \t unix time \t app \t title \t body` (body line breaks as `\r`).
    pub fn text(&self) -> String {
        let mut s = String::new();
        for n in &self.list {
            s.push_str(&alloc::format!("{}\t{}\t{}\t{}\t{}\n", n.id, n.time, n.app, n.title, n.body.replace('\n', "\r")));
        }
        s
    }

    /// Toasts showing at `now`, newest first.
    fn showing(&self, now: u64) -> impl Iterator<Item = &Note> {
        self.list.iter().filter(move |n| n.until > now).take(STACK)
    }

    /// The earliest time a showing toast goes away (to redraw then).
    pub fn next_change(&self, now: u64) -> Option<u64> {
        self.showing(now).map(|n| n.until).min()
    }

    pub fn toast_rect(screen_w: i32, k: usize) -> Rect {
        Rect::new(screen_w - TOAST_W - MARGIN, MARGIN + k as i32 * (TOAST_H + 10), TOAST_W, TOAST_H)
    }

    /// The area all toasts can cover.
    pub fn area(screen_w: i32) -> Rect {
        let last = Self::toast_rect(screen_w, STACK - 1);
        Rect::new(last.x - 24, 0, TOAST_W + MARGIN + 24, last.bottom() + 24)
    }

    /// The toast at a point: (id, its action, who posted it).
    pub fn hit(&self, screen_w: i32, x: i32, y: i32, now: u64) -> Option<(u32, String, crate::users::Cred)> {
        self.showing(now).enumerate().find(|(k, _)| Self::toast_rect(screen_w, *k).contains(x, y)).map(|(_, n)| (n.id, n.action.clone(), n.cred))
    }

    /// Hide a toast (it stays in the list).
    pub fn dismiss(&mut self, id: u32) {
        if let Some(n) = self.list.iter_mut().find(|n| n.id == id) {
            n.until = 0;
        }
    }

    pub fn draw(&self, c: &mut Canvas, fonts: &mut FontSet, t: &Theme, backdrop: &[gfx::Px], screen_w: i32, now: u64) {
        for (k, n) in self.showing(now).enumerate() {
            let r = Self::toast_rect(screen_w, k);
            c.shadow(r, 16, 18, 6, color::alpha(color::BLACK, 60));
            c.glass(r, 16, backdrop, screen_w, if t.dark { color::alpha(color::hex(0x1b1c21), 215) } else { color::alpha(color::hex(0xf7f5f2), 225) });
            c.round_rect_outline(r, 16, if t.dark { color::alpha(color::WHITE, 40) } else { color::alpha(color::WHITE, 200) });
            gfx::icons::draw(c, gfx::icons::for_app(&n.app), r.x + 14, r.y + 16, 40);
            let tx = r.x + 66;
            let tw = r.w - 80;
            let title = fit(fonts, &n.title, 14.0, Style::Bold, tw);
            fonts.draw(c, tx, r.y + 14, &title, 14.0, Style::Bold, t.text);
            for (i, line) in fonts.wrap(n.body.lines().next().unwrap_or(""), 12.5, Style::Regular, tw, None).iter().take(2).enumerate() {
                let s = &n.body[line.0..line.1];
                fonts.draw(c, tx, r.y + 38 + i as i32 * 18, s.trim_end(), 12.5, Style::Regular, t.text2);
            }
        }
    }
}

/// `s` cut with "…" to fit `w` pixels.
fn fit(fonts: &mut FontSet, s: &str, px: f32, style: Style, w: i32) -> String {
    if fonts.measure(s, px, style) <= w {
        return s.into();
    }
    let mut out = String::new();
    for ch in s.chars() {
        out.push(ch);
        if fonts.measure(&out, px, style) > w - 14 {
            out.pop();
            break;
        }
    }
    out.push('…');
    out
}
