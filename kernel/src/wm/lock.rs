//! The lock screen, drawn by the window server over the running session.
//!
//! While locked no window gets input and no window content is drawn: the
//! screen shows the wallpaper darkened, the time, the account and a
//! password field. The password is checked on a kernel thread (the check
//! takes PBKDF2 time and waits a second after a wrong password, which the
//! window server must not spend). An account without a password unlocks
//! with Enter.

use alloc::string::String;
use core::sync::atomic::{AtomicU8, Ordering};

use gfx::{Canvas, Rect, Theme, color};
use text::{FontSet, Style};

/// Result of the last check: 0 none pending, 1 checking, 2 right, 3 wrong.
static RESULT: AtomicU8 = AtomicU8::new(0);
/// The account's name and whether it has a password, looked up on a kernel
/// thread (reading the account file sleeps; the window server holds a spin lock).
static INFO: crate::sync::SpinLock<Option<(String, bool)>> = crate::sync::SpinLock::named("lockinfo", None);

pub struct Lock {
    uid: u32,
    name: String,
    has_password: bool,
    pub input: String,
    message: Option<&'static str>,
    tries: u32,
}

/// Longest password typed (the kernel refuses longer ones anyway).
const MAX_INPUT: usize = abi::user::MAX_PASSWORD;

impl Lock {
    pub fn new(uid: u32) -> Lock {
        RESULT.store(0, Ordering::Release);
        *INFO.lock() = None;
        crate::sched::spawn_kernel("lockinfo", move || {
            let name = crate::users::account_name(uid).unwrap_or_else(|| String::from("user"));
            let has = crate::users::has_password(uid);
            *INFO.lock() = Some((name, has));
            super::wake();
        });
        Lock { uid, has_password: true, name: String::from("user"), input: String::new(), message: None, tries: 0 }
    }

    pub fn checking(&self) -> bool {
        RESULT.load(Ordering::Acquire) == 1
    }

    /// A key while locked. Returns true when the screen should be redrawn.
    pub fn key(&mut self, code: u32, ch: u32) -> bool {
        if self.checking() {
            return false;
        }
        match code {
            abi::key::ENTER | abi::key::KP_ENTER => {
                self.submit();
                true
            }
            abi::key::BACKSPACE => self.input.pop().is_some(),
            abi::key::ESCAPE => {
                self.input.clear();
                true
            }
            _ => match char::from_u32(ch).filter(|c| !c.is_control()) {
                Some(c) if self.input.len() + c.len_utf8() <= MAX_INPUT => {
                    self.input.push(c);
                    self.message = None;
                    true
                }
                _ => false,
            },
        }
    }

    fn submit(&mut self) {
        let pw = core::mem::take(&mut self.input);
        let uid = self.uid;
        RESULT.store(1, Ordering::Release);
        crate::sched::spawn_kernel("unlock", move || {
            let ok = crate::users::check_password(uid, pw.as_bytes());
            RESULT.store(if ok { 2 } else { 3 }, Ordering::Release);
            super::wake();
        });
    }

    /// (whether the screen must be redrawn, the result of a finished check:
    /// Some(true) unlocks, Some(false) was refused).
    pub fn poll(&mut self) -> (bool, Option<bool>) {
        let mut redraw = false;
        if let Some((name, has)) = INFO.lock().take() {
            self.name = name;
            self.has_password = has;
            redraw = true;
        }
        match RESULT.load(Ordering::Acquire) {
            2 => {
                RESULT.store(0, Ordering::Release);
                (true, Some(true))
            }
            3 => {
                RESULT.store(0, Ordering::Release);
                self.tries += 1;
                self.message = Some("wrong");
                (true, Some(false))
            }
            _ => (redraw, None),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw(&self, c: &mut Canvas, fonts: &mut FontSet, t: &Theme, wallpaper: &[gfx::Px], w: i32, h: i32, th: bool) {
        c.blit(wallpaper, w, h, w, 0, 0);
        c.fill_rect(Rect::new(0, 0, w, h), color::alpha(color::BLACK, 130));
        let now = crate::time::local_time();
        let (hh, mm, _) = crate::time::hms(now);
        let time = alloc::format!("{hh:02}:{mm:02}");
        let tw = fonts.measure(&time, 96.0, Style::Bold);
        fonts.draw(c, (w - tw) / 2, h / 2 - 230, &time, 96.0, Style::Bold, color::WHITE);
        let (y, mo, d) = crate::time::ymd(now);
        let date = if th { alloc::format!("{} / {} / {}", d, mo, y + 543) } else { alloc::format!("{y}-{mo:02}-{d:02}") };
        let dw = fonts.measure(&date, 18.0, Style::Regular);
        fonts.draw(c, (w - dw) / 2, h / 2 - 100, &date, 18.0, Style::Regular, color::alpha(color::WHITE, 220));
        // The account: a round badge with the first letter, and the name.
        let (cx, cy) = (w / 2, h / 2 + 10);
        c.circle(cx, cy, 44, color::alpha(t.accent, 230));
        let initial: String = self.name.chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_default();
        let iw = fonts.measure(&initial, 40.0, Style::Bold);
        fonts.draw(c, cx - iw / 2, cy - 28, &initial, 40.0, Style::Bold, color::WHITE);
        let nw = fonts.measure(&self.name, 20.0, Style::Bold);
        fonts.draw(c, cx - nw / 2, cy + 56, &self.name, 20.0, Style::Bold, color::WHITE);
        let field = Rect::new(cx - 160, cy + 100, 320, 44);
        c.round_rect(field, 22, color::alpha(color::WHITE, 40));
        c.round_rect_outline(field, 22, color::alpha(color::WHITE, 110));
        let hint = if self.checking() {
            if th { "กำลังตรวจสอบ…" } else { "Checking…" }
        } else if !self.has_password {
            if th { "กด Enter เพื่อปลดล็อก" } else { "Press Enter to unlock" }
        } else if self.input.is_empty() {
            if th { "รหัสผ่าน" } else { "Password" }
        } else {
            ""
        };
        if hint.is_empty() {
            // One dot per character typed (never the characters).
            let n = self.input.chars().count().min(24) as i32;
            let x0 = cx - n * 9;
            for i in 0..n {
                c.circle(x0 + 9 + i * 18, field.y + field.h / 2, 5, color::WHITE);
            }
        } else {
            let hw = fonts.measure(hint, 15.0, Style::Regular);
            fonts.draw(c, cx - hw / 2, field.y + 12, hint, 15.0, Style::Regular, color::alpha(color::WHITE, 180));
        }
        if self.message.is_some() {
            let m = if th { "รหัสผ่านไม่ถูกต้อง ลองอีกครั้ง" } else { "Wrong password. Try again." };
            let mw = fonts.measure(m, 14.0, Style::Bold);
            fonts.draw(c, cx - mw / 2, field.bottom() + 16, m, 14.0, Style::Bold, color::hex(0xffb4b4));
        }
        let foot = if th {
            "ล็อกอยู่ · พิมพ์รหัสผ่านแล้วกด Enter"
        } else {
            "Locked · type your password and press Enter"
        };
        let fw = fonts.measure(foot, 12.0, Style::Regular);
        fonts.draw(c, (w - fw) / 2, h - 48, foot, 12.0, Style::Regular, color::alpha(color::WHITE, 150));
    }

    pub fn tries(&self) -> u32 {
        self.tries
    }
}
