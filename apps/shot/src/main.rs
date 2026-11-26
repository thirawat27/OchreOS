//! Screenshot: captures the screen in full 64-bit colour, saves a 16-bit PNG to
//! /home/Pictures and shows a floating toast with a thumbnail. Clicking the
//! toast opens the picture. Started by the window server on PrintScreen, or
//! from the terminal (`shot [--delay seconds]`).
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use abi::{Rect, ev, win};
use ui::{Icon, Style, Window, color, tr};

rt::entry!(main);

/// Box-filter downscale of 64-bit pixels (good quality for large factors).
fn thumbnail(src: &[u64], sw: usize, sh: usize, tw: usize, th: usize) -> Vec<u64> {
    let mut out = alloc::vec![0u64; tw * th];
    for ty in 0..th {
        let y0 = ty * sh / th;
        let y1 = ((ty + 1) * sh / th).max(y0 + 1);
        for tx in 0..tw {
            let x0 = tx * sw / tw;
            let x1 = ((tx + 1) * sw / tw).max(x0 + 1);
            let (mut r, mut g, mut b, mut n) = (0u64, 0u64, 0u64, 0u64);
            // Sample at most 4x4 points per output pixel to stay fast.
            let sy = ((y1 - y0) / 4).max(1);
            let sx = ((x1 - x0) / 4).max(1);
            let mut y = y0;
            while y < y1 {
                let mut x = x0;
                while x < x1 {
                    let p = src[y * sw + x];
                    r += (p >> 32) & 0xffff;
                    g += (p >> 16) & 0xffff;
                    b += p & 0xffff;
                    n += 1;
                    x += sx;
                }
                y += sy;
            }
            out[ty * tw + tx] = 0xffff_0000_0000_0000 | (r / n) << 32 | (g / n) << 16 | (b / n);
        }
    }
    out
}

fn file_name() -> String {
    let (y, mo, d, h, mi, s) = rt::time::civil(rt::time::local_secs());
    format!("Screenshot {}-{:02}-{:02} {:02}{:02}{:02}.png", y, mo, d, h, mi, s)
}

fn main() -> i32 {
    let args = rt::args();
    if let Some(i) = args.iter().position(|a| a == "--delay") {
        let secs: u64 = args.get(i + 1).and_then(|s| s.parse().ok()).unwrap_or(3);
        rt::time::sleep_ms(secs * 1000);
    }
    let si = rt::win::screen_info();
    let (w, h) = (si.width as usize, si.height as usize);
    let mut px = alloc::vec![0u64; w * h];
    if let Err(e) = rt::win::screen_capture(&mut px) {
        rt::println!("shot: capture failed: {}", abi::err::name(e));
        return 1;
    }
    let png = image::encode_png16(w as u32, h as u32, &px);
    let _ = rt::fs::mkdir("/home/Pictures");
    let path = rt::fs::join("/home/Pictures", &file_name());
    let saved = rt::fs::write(&path, &png);
    match &saved {
        Ok(()) => rt::println!("shot: saved {} ({} KB)", path, png.len() / 1024),
        Err(e) => rt::println!("shot: cannot save {}: {}", path, abi::err::name(*e)),
    }

    // ---- floating toast ----
    const TW: i32 = 340;
    const TH: i32 = 112;
    let thumb_w = 132usize;
    let thumb_h = (thumb_w * h / w).max(1);
    let thumb = thumbnail(&px, w, h, thumb_w, thumb_h);
    drop(px);
    let x = si.width as i32 - TW - 16;
    let y = si.height as i32 - abi::win::TASKBAR_H - TH - 12;
    let flags = win::BORDERLESS | win::TOPMOST | win::NO_TASKBAR | win::NO_FOCUS | win::GLASS | win::POPUP;
    let mut toast = Window::with_flags(&tr("Screenshot"), x, y, TW, TH, flags);
    rt::win::timer_set(toast.id(), 4500);
    let ok = saved.is_ok();
    let name: String = path.rsplit('/').next().unwrap_or("").into();
    let mut hover = false;
    ui::App::run(&mut toast, |win, e| {
        match e.kind {
            ev::TIMER => {
                if !hover {
                    return false;
                }
                // Keep the toast while the pointer is over it.
                rt::win::timer_set(win.id(), 1500);
            }
            ev::MOUSE_MOVE => hover = true,
            ev::MOUSE_LEAVE => hover = false,
            ev::MOUSE_DOWN => {
                if ok {
                    let _ = rt::proc::spawn("imageview", &[&path]);
                }
                return false;
            }
            ev::CLOSE => return false,
            _ => {}
        }
        let t = win.theme;
        let mut c = win.canvas();
        let r = Rect::new(0, 0, TW, TH);
        c.clear(color::TRANSPARENT);
        c.round_rect(r, 14, color::alpha(t.surface, if t.dark { 200 } else { 215 }));
        c.round_rect_outline(r, 14, color::alpha(color::WHITE, if t.dark { 40 } else { 140 }));
        let tr_ = Rect::new(12, (TH - thumb_h as i32) / 2, thumb_w as i32, thumb_h as i32);
        c.shadow(tr_, 6, 6, 2, color::alpha(color::BLACK, 70));
        c.blit(&thumb, thumb_w as i32, thumb_h as i32, thumb_w as i32, tr_.x, tr_.y);
        c.round_rect_outline(tr_, 2, color::alpha(color::WHITE, 90));
        let tx = tr_.right() + 14;
        ui::icons::draw(&mut c, Icon::Camera, tx, 18, 20);
        let title = if ok { tr("Screenshot saved") } else { tr("Screenshot failed") };
        ui::text_styled(&mut c, tx + 28, 19, &title, 13.0, Style::Bold, t.text);
        let detail: &str = if ok { &name } else { "/home/Pictures" };
        let old = c.clip();
        c.set_clip(Rect::new(tx, 0, TW - tx - 10, TH));
        ui::text(&mut c, tx, 48, detail, t.text2);
        if ok {
            ui::text(&mut c, tx, 70, &tr("Click to open"), if hover { t.accent } else { t.text2 });
        }
        c.set_clip(old);
        win.invalidate_all();
        true
    })
}
