//! Procedural icons in the Ochre style: a soft gradient "squircle" tile with
//! a white glyph. Drawn at any size, so they stay sharp at every scale.

use crate::color::{self, alpha, hex};
use crate::{Canvas, Px, Rect};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Logo,
    Files,
    Folder,
    Document,
    Terminal,
    Notepad,
    Calculator,
    Mines,
    Snake,
    Settings,
    Paint,
    TaskManager,
    Browser,
    Music,
    Image,
    Doom,
    Power,
    Restart,
    Search,
    App,
    Network,
    Volume,
    Info,
    Error,
    Warning,
    Usb,
    Disk,
    Camera,
    Back,
    Forward,
    Up,
    Refresh,
    Plus,
    Close,
    Play,
    Pause,
    Stop,
    Cube,
}

/// Icon for an application name (the ELF file name).
pub fn for_app(name: &str) -> Icon {
    match name {
        "files" => Icon::Files,
        "terminal" => Icon::Terminal,
        "notepad" => Icon::Notepad,
        "calc" => Icon::Calculator,
        "mines" => Icon::Mines,
        "snake" => Icon::Snake,
        "settings" => Icon::Settings,
        "paint" => Icon::Paint,
        "taskmgr" => Icon::TaskManager,
        "browser" => Icon::Browser,
        "wavplay" => Icon::Music,
        "imageview" => Icon::Image,
        "doom" => Icon::Doom,
        "shot" => Icon::Camera,
        "studio3d" => Icon::Cube,
        "desktop" => Icon::Logo,
        _ => Icon::App,
    }
}

/// Tile colours (top, bottom) for an icon.
fn tile(icon: Icon) -> (u32, u32) {
    match icon {
        Icon::Logo => (0xf0a548, 0xb8601a),
        Icon::Files | Icon::Folder => (0xffc85a, 0xf29a1f),
        Icon::Document | Icon::Notepad => (0x5aa9ff, 0x2f6fe0),
        Icon::Terminal => (0x3d4452, 0x1b1f27),
        Icon::Calculator => (0x7a7f8a, 0x4a4f5a),
        Icon::Mines => (0x8fd16a, 0x3f9a3a),
        Icon::Snake => (0x3fd49a, 0x0f8f6a),
        Icon::Settings => (0x9aa3b2, 0x5d6676),
        Icon::Paint => (0xff8aa8, 0xd6457a),
        Icon::TaskManager => (0x4cc1e8, 0x1f7fb8),
        Icon::Browser => (0x52b6ff, 0x3a5ce0),
        Icon::Music => (0xff7a59, 0xd13a5c),
        Icon::Image | Icon::Camera => (0x8b7bff, 0x5340d6),
        Icon::Doom => (0xe0522d, 0x7a1a0e),
        Icon::Power | Icon::Restart => (0xf06a6a, 0xc0392b),
        Icon::Usb | Icon::Disk => (0xa0a8b8, 0x667085),
        Icon::Error => (0xf06a6a, 0xc0392b),
        Icon::Warning => (0xffcf4a, 0xe39a12),
        Icon::Info => (0x5aa9ff, 0x2f6fe0),
        Icon::Cube => (0x6ee7f9, 0x6d4bd6),
        _ => (0xb08cff, 0x6d4bd6),
    }
}

/// Draw `icon` in a `size` x `size` box at (x, y).
pub fn draw(c: &mut Canvas, icon: Icon, x: i32, y: i32, size: i32) {
    draw_impl(c, icon, x, y, size, None)
}

/// Monochrome glyphs (toolbar arrows, media controls, ...) that are drawn
/// without a tile.
pub fn is_glyph(icon: Icon) -> bool {
    matches!(
        icon,
        Icon::Search | Icon::Network | Icon::Volume | Icon::Power | Icon::Restart | Icon::Back | Icon::Forward | Icon::Up | Icon::Refresh | Icon::Plus | Icon::Close | Icon::Play | Icon::Pause | Icon::Stop
    )
}

/// Draw an icon as a single-colour glyph (no tile), e.g. for toolbars.
pub fn draw_tinted(c: &mut Canvas, icon: Icon, x: i32, y: i32, size: i32, col: crate::Px) {
    draw_impl(c, icon, x, y, size, Some(col))
}

fn draw_impl(c: &mut Canvas, icon: Icon, x: i32, y: i32, size: i32, tint: Option<crate::Px>) {
    let s = size;
    let (top, bot) = tile(icon);
    let bare = tint.is_some() || is_glyph(icon);
    let w = if tint.is_some() && !is_glyph(icon) { tint.unwrap() } else { hex(0xffffff) };
    if icon == Icon::Logo {
        logo(c, x, y, s);
        return;
    }
    if !bare {
        let r = Rect::new(x, y, s, s);
        let rad = (s / 4).max(2);
        // soft shadow + gradient tile + top gloss
        c.round_rect(r.offset(0, (s / 24).max(1)), rad, alpha(hex(0x000000), 50));
        let old = c.clip();
        c.set_clip(r.intersect(&old));
        for i in 0..s {
            let t = (i as u32) * 65535 / s.max(1) as u32;
            let col = color::mix(hex(top), hex(bot), t);
            let row = Rect::new(x, y + i, s, 1);
            c.set_clip(row.intersect(&old));
            c.round_rect(r, rad, col);
        }
        c.set_clip(Rect::new(x, y, s, s / 2).intersect(&old));
        c.round_rect(r, rad, alpha(w, 34));
        c.set_clip(old);
        c.round_rect_outline(r, rad, alpha(w, 60));
    }
    let u = |v: i32| v * s / 48; // design grid 48x48
    let gx = |v: i32| x + u(v);
    let gy = |v: i32| y + u(v);
    let glyph = if bare { tint.unwrap_or(hex(0x3a3a3a)) } else { w };
    match icon {
        Icon::Files | Icon::Folder => {
            c.round_rect(Rect::new(gx(9), gy(14), u(14), u(8)), u(2), alpha(w, 230));
            c.round_rect(Rect::new(gx(9), gy(18), u(30), u(18)), u(3), w);
            c.round_rect(Rect::new(gx(9), gy(22), u(30), u(14)), u(3), hex(0xffe7b0));
        }
        Icon::Document | Icon::Notepad => {
            c.round_rect(Rect::new(gx(13), gy(9), u(22), u(30)), u(3), w);
            for i in 0..4 {
                c.round_rect(Rect::new(gx(17), gy(16 + i * 5), u(if i == 3 { 9 } else { 14 }), u(2).max(1)), 1, hex(0x7aa7e8));
            }
            if icon == Icon::Notepad {
                c.line(gx(31), gy(34), gx(39), gy(22), hex(0xffd166), u(3).max(2));
            }
        }
        Icon::Terminal => {
            c.line(gx(13), gy(17), gx(21), gy(24), w, u(3).max(2));
            c.line(gx(21), gy(24), gx(13), gy(31), w, u(3).max(2));
            c.round_rect(Rect::new(gx(24), gy(30), u(12), u(3).max(2)), 1, hex(0x7ee8a5));
        }
        Icon::Calculator => {
            c.round_rect(Rect::new(gx(12), gy(9), u(24), u(8)), u(2), hex(0xd8f3dc));
            for row in 0..3 {
                for col in 0..3 {
                    let k = if col == 2 && row == 2 { hex(0xff9f43) } else { w };
                    c.round_rect(Rect::new(gx(12 + col * 9), gy(20 + row * 7), u(6), u(5)), u(1), k);
                }
            }
        }
        Icon::Mines => {
            c.circle(gx(24), gy(25), u(9), hex(0x1d1d1d));
            for (dx, dy) in [(0, -13), (0, 13), (-13, 0), (13, 0), (-9, -9), (9, 9), (-9, 9), (9, -9)] {
                c.line(gx(24), gy(25), gx(24 + dx), gy(25 + dy), hex(0x1d1d1d), u(2).max(1));
            }
            c.circle(gx(21), gy(22), u(2).max(1), w);
        }
        Icon::Snake => {
            let pts = [(12, 32), (20, 32), (20, 24), (30, 24), (30, 16), (36, 16)];
            for p in pts.windows(2) {
                c.line(gx(p[0].0), gy(p[0].1), gx(p[1].0), gy(p[1].1), w, u(5).max(2));
            }
            c.circle(gx(36), gy(16), u(4), w);
            c.circle(gx(37), gy(15), u(1).max(1), hex(0x0f8f6a));
            c.circle(gx(14), gy(14), u(3), hex(0xff6b6b));
        }
        Icon::Settings => {
            for k in 0..8 {
                let (dx, dy) = [(0, -11), (8, -8), (11, 0), (8, 8), (0, 11), (-8, 8), (-11, 0), (-8, -8)][k];
                c.circle(gx(24 + dx), gy(24 + dy), u(4), w);
            }
            c.circle(gx(24), gy(24), u(10), w);
            c.circle(gx(24), gy(24), u(4), hex(0x7a8292));
        }
        Icon::Paint => {
            c.circle(gx(24), gy(25), u(14), w);
            for (dx, dy, col) in [(-7, -5, 0xff5c5c), (0, -9, 0xffd23f), (7, -5, 0x3ecf8e), (7, 4, 0x4c8dff)] {
                c.circle(gx(24 + dx), gy(25 + dy), u(3), hex(col));
            }
            c.circle(gx(18), gy(31), u(4), hex(0xd6457a));
        }
        Icon::TaskManager => {
            let bars = [10, 18, 14, 24];
            for (i, h) in bars.iter().enumerate() {
                c.round_rect(Rect::new(gx(11 + i as i32 * 7), gy(36 - h), u(5), u(*h)), u(1), w);
            }
            c.line(gx(10), gy(18), gx(38), gy(12), hex(0xb9f3ff), u(2).max(1));
        }
        Icon::Browser => {
            c.ring(gx(24), gy(24), u(13), u(3).max(1), w);
            c.vline(gx(24), gy(11), u(26), w);
            c.hline(gx(11), gy(24), u(26), w);
            c.ellipse(Rect::new(gx(18), gy(11), u(12), u(26)), w, false);
        }
        Icon::Music => {
            c.round_rect(Rect::new(gx(27), gy(11), u(3), u(22)), 1, w);
            c.round_rect(Rect::new(gx(27), gy(11), u(10), u(5)), u(2), w);
            c.circle(gx(23), gy(33), u(5), w);
        }
        Icon::Image | Icon::Camera => {
            if icon == Icon::Camera {
                c.round_rect(Rect::new(gx(10), gy(15), u(28), u(20)), u(4), w);
                c.round_rect(Rect::new(gx(18), gy(11), u(12), u(6)), u(2), w);
                c.circle(gx(24), gy(25), u(7), hex(0x5340d6));
                c.circle(gx(24), gy(25), u(4), hex(0xb7adff));
            } else {
                c.round_rect(Rect::new(gx(10), gy(12), u(28), u(24)), u(3), w);
                c.circle(gx(30), gy(19), u(3), hex(0xffd166));
                c.line(gx(13), gy(32), gx(21), gy(22), hex(0x5340d6), u(3).max(2));
                c.line(gx(21), gy(22), gx(27), gy(29), hex(0x5340d6), u(3).max(2));
                c.line(gx(26), gy(28), gx(30), gy(24), hex(0x5340d6), u(3).max(2));
                c.line(gx(30), gy(24), gx(35), gy(32), hex(0x5340d6), u(3).max(2));
            }
        }
        Icon::Doom => {
            c.circle(gx(24), gy(22), u(12), w);
            c.round_rect(Rect::new(gx(17), gy(28), u(14), u(9)), u(2), w);
            c.circle(gx(19), gy(22), u(4), hex(0x7a1a0e));
            c.circle(gx(29), gy(22), u(4), hex(0x7a1a0e));
        }
        Icon::Power | Icon::Restart => {
            let col = if bare { hex(0xe5484d) } else { w };
            c.ring(gx(24), gy(25), u(13), u(3).max(2), col);
            c.round_rect(Rect::new(gx(22), gy(7), u(4), u(16)), u(2), if bare { hex(0xffffff) } else { hex(0xc0392b) });
            c.round_rect(Rect::new(gx(22) + u(1) / 2, gy(9), u(3).max(2), u(14)), u(1), col);
        }
        Icon::Back | Icon::Forward => {
            let d = if icon == Icon::Back { -1 } else { 1 };
            let cx = gx(24);
            let t = u(4).max(2);
            // shaft, then the arrow head at the tip (left for Back)
            let tip = cx + d * u(11);
            c.line(cx - d * u(11), gy(24), tip, gy(24), glyph, t);
            c.line(tip, gy(24), cx + d * u(1), gy(15), glyph, t);
            c.line(tip, gy(24), cx + d * u(1), gy(33), glyph, t);
        }
        Icon::Up => {
            let t = u(4).max(2);
            c.line(gx(24), gy(14), gx(24), gy(35), glyph, t);
            c.line(gx(24), gy(14), gx(15), gy(23), glyph, t);
            c.line(gx(24), gy(14), gx(33), gy(23), glyph, t);
        }
        Icon::Refresh => {
            // circular arrow: a 300° arc plus a head at its end
            let t = u(3).max(2);
            let (cx, cy, rr) = (gx(24) as f32, gy(24) as f32, u(12) as f32);
            let steps = 20;
            let a0 = 0.35f32;
            let a1 = 2.0 * crate::g3d::PI - 0.35;
            let pt = |a: f32| {
                let (s, co) = crate::g3d::sincos(a);
                ((cx + rr * co) as i32, (cy - rr * s) as i32)
            };
            for i in 0..steps {
                let p0 = pt(a0 + (a1 - a0) * i as f32 / steps as f32);
                let p1 = pt(a0 + (a1 - a0) * (i + 1) as f32 / steps as f32);
                c.line(p0.0, p0.1, p1.0, p1.1, glyph, t);
            }
            let (ex, ey) = pt(a0);
            c.line(ex, ey, ex - u(7), ey - u(2), glyph, t);
            c.line(ex, ey, ex + u(1), ey - u(8), glyph, t);
        }
        Icon::Plus => {
            let t = u(4).max(2);
            c.line(gx(24), gy(12), gx(24), gy(36), glyph, t);
            c.line(gx(12), gy(24), gx(36), gy(24), glyph, t);
        }
        Icon::Close => {
            let t = u(4).max(2);
            c.line(gx(14), gy(14), gx(34), gy(34), glyph, t);
            c.line(gx(34), gy(14), gx(14), gy(34), glyph, t);
        }
        Icon::Play => {
            for i in 0..u(22) {
                let hh = u(24) - i * u(24) / u(22).max(1);
                c.vline(gx(16) + i, gy(24) - hh / 2, hh, glyph);
            }
        }
        Icon::Pause => {
            c.round_rect(Rect::new(gx(14), gy(12), u(7), u(24)), u(2), glyph);
            c.round_rect(Rect::new(gx(27), gy(12), u(7), u(24)), u(2), glyph);
        }
        Icon::Stop => {
            c.round_rect(Rect::new(gx(13), gy(13), u(22), u(22)), u(3), glyph);
        }
        Icon::Cube => {
            let t = u(3).max(2);
            let p = [(24, 9), (38, 16), (38, 32), (24, 39), (10, 32), (10, 16)];
            for i in 0..6 {
                let (a, b) = (p[i], p[(i + 1) % 6]);
                c.line(gx(a.0), gy(a.1), gx(b.0), gy(b.1), w, t);
            }
            c.line(gx(10), gy(16), gx(24), gy(23), w, t);
            c.line(gx(38), gy(16), gx(24), gy(23), w, t);
            c.line(gx(24), gy(23), gx(24), gy(39), w, t);
        }
        Icon::Search => {
            c.ring(gx(21), gy(21), u(11), u(3).max(2), glyph);
            c.line(gx(29), gy(29), gx(38), gy(38), glyph, u(4).max(2));
        }
        Icon::Network => {
            for (i, h) in [8, 14, 20, 26].iter().enumerate() {
                c.round_rect(Rect::new(gx(10 + i as i32 * 8), gy(38 - h), u(5), u(*h)), u(1), glyph);
            }
        }
        Icon::Volume => {
            c.round_rect(Rect::new(gx(9), gy(19), u(8), u(11)), u(1), glyph);
            for i in 0..10 {
                c.vline(gx(17 + i), gy(19 - i), u(11) + 2 * u(i), glyph);
            }
            c.ring(gx(28), gy(24), u(8), u(2).max(1), glyph);
            c.ring(gx(28), gy(24), u(14), u(2).max(1), glyph);
            c.set_clip(c.clip());
        }
        Icon::Info | Icon::Error | Icon::Warning => {
            if icon == Icon::Error {
                c.line(gx(16), gy(16), gx(32), gy(32), w, u(4).max(2));
                c.line(gx(32), gy(16), gx(16), gy(32), w, u(4).max(2));
            } else {
                let (a, b) = if icon == Icon::Info { (20, 11) } else { (11, 31) };
                c.round_rect(Rect::new(gx(22), gy(a), u(4), u(14)), u(2), w);
                c.circle(gx(24), gy(if icon == Icon::Info { 14 } else { 36 }), u(3), w);
                let _ = b;
            }
        }
        Icon::Usb | Icon::Disk => {
            c.round_rect(Rect::new(gx(11), gy(14), u(26), u(20)), u(3), w);
            c.circle(gx(32), gy(29), u(2).max(1), hex(0x3ecf8e));
        }
        _ => {
            // generic app: 2x2 rounded squares
            for (dx, dy) in [(12, 12), (26, 12), (12, 26), (26, 26)] {
                c.round_rect(Rect::new(gx(dx), gy(dy), u(10), u(10)), u(3), w);
            }
        }
    }
}

/// The Ochre logo: an amber ring ("O") with a small sun orbiting it.
pub fn logo(c: &mut Canvas, x: i32, y: i32, s: i32) {
    let cx = x + s / 2;
    let cy = y + s / 2;
    let r = s * 19 / 48;
    let t = (s / 6).max(2);
    // gradient ring: draw rings from dark to light with decreasing radius
    let steps = t.max(1);
    for i in 0..steps {
        let k = (i as u32) * 65535 / steps as u32;
        let col = color::mix(hex(0xb8601a), hex(0xf6b24d), k);
        c.ring(cx, cy, r - i, 2, col);
    }
    c.circle(cx + r * 5 / 7, cy - r * 5 / 7, (s / 9).max(2), hex(0xffd27a));
    c.circle(cx + r * 5 / 7, cy - r * 5 / 7, (s / 18).max(1), hex(0xfff3d6));
}

/// Caption glyphs used in title bars.
pub fn caption(c: &mut Canvas, kind: u8, cx: i32, cy: i32, col: Px) {
    match kind {
        0 => {
            c.line(cx - 5, cy - 5, cx + 5, cy + 5, col, 1);
            c.line(cx + 5, cy - 5, cx - 5, cy + 5, col, 1);
        }
        1 => c.hline(cx - 5, cy, 11, col),
        2 => c.round_rect_outline(Rect::new(cx - 5, cy - 5, 11, 11), 2, col),
        3 => {
            c.round_rect_outline(Rect::new(cx - 5, cy - 3, 9, 9), 2, col);
            c.hline(cx - 2, cy - 5, 8, col);
            c.vline(cx + 5, cy - 5, 8, col);
        }
        _ => {}
    }
}

/// Display name of an application (`lang` 1 = Thai).
pub fn app_name(app: &str, lang: u32) -> &str {
    let th = lang == 1;
    match app {
        "files" => if th { "ไฟล์" } else { "Files" },
        "terminal" => if th { "เทอร์มินัล" } else { "Terminal" },
        "notepad" => if th { "โน้ต" } else { "Notepad" },
        "browser" => if th { "เบราว์เซอร์" } else { "Browser" },
        "calc" => if th { "เครื่องคิดเลข" } else { "Calculator" },
        "settings" => if th { "การตั้งค่า" } else { "Settings" },
        "mines" => if th { "กู้ระเบิด" } else { "Mines" },
        "snake" => if th { "งู" } else { "Snake" },
        "paint" => if th { "วาดภาพ" } else { "Paint" },
        "taskmgr" => if th { "ตัวจัดการงาน" } else { "Task Manager" },
        "imageview" => if th { "รูปภาพ" } else { "Photos" },
        "wavplay" => if th { "เพลง" } else { "Music" },
        "doom" => "DOOM",
        "shot" => if th { "จับภาพหน้าจอ" } else { "Screenshot" },
        "studio3d" => if th { "สตูดิโอ 3 มิติ" } else { "3D Studio" },
        "launcher" => if th { "เริ่ม" } else { "Start" },
        other => other,
    }
}
