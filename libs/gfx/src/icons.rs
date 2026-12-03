//! The Ochre icon set. Icons are pre-rendered images (designed as SVG in
//! art/icons, rendered by tools/icons/gen.py into /sys/icons/<name>-<size>.png).
//! This module maps icons to files and blits them; the environment (kernel
//! window server or the ui crate) installs a loader that reads and caches
//! the PNGs. Glyph icons ("g-*") are white masks tinted at draw time.

use alloc::vec::Vec;
use core::sync::atomic::{AtomicUsize, Ordering};

use crate::color::{self, alpha, hex};
use crate::{Canvas, Px, Rect, blend_px};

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
    Launcher,
    Grid,
    Recovery,
    Clock,
    Calendar,
    Archive,
    Drives,
    Logs,
    Characters,
    Manual,
    Store,
    Units,
    Sudoku,
    Chess,
    Merge,
    Blocks,
    Reversi,
    Memory,
    Todo,
    Focus,
    Passgen,
    Colors,
    HexView,
    MdView,
    MathQuiz,
    Typing,
}

/// Icon for an application name (the ELF file name).
pub fn for_app(name: &str) -> Icon {
    match name {
        "files" => Icon::Files,
        "clock" => Icon::Clock,
        "calendar" => Icon::Calendar,
        "archives" => Icon::Archive,
        "disks" => Icon::Drives,
        "logs" => Icon::Logs,
        "charmap" => Icon::Characters,
        "manual" => Icon::Manual,
        "store" => Icon::Store,
        "units" => Icon::Units,
        "sudoku" => Icon::Sudoku,
        "chess" => Icon::Chess,
        "merge" => Icon::Merge,
        "blocks" => Icon::Blocks,
        "reversi" => Icon::Reversi,
        "memory" => Icon::Memory,
        "todo" => Icon::Todo,
        "focus" => Icon::Focus,
        "passgen" => Icon::Passgen,
        "colors" => Icon::Colors,
        "hexview" => Icon::HexView,
        "mdview" => Icon::MdView,
        "mathquiz" => Icon::MathQuiz,
        "typing" => Icon::Typing,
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
        "shot" => Icon::Camera,
        "studio3d" => Icon::Cube,
        "desktop" => Icon::Logo,
        "recovery" => Icon::Recovery,
        _ => Icon::App,
    }
}

/// File name (without size and extension) of an icon in /sys/icons.
pub fn file_name(icon: Icon) -> &'static str {
    match icon {
        Icon::Logo => "logo",
        Icon::Launcher => "launcher",
        Icon::Files => "files",
        Icon::Folder => "folder",
        Icon::Document => "document",
        Icon::Terminal => "terminal",
        Icon::Notepad => "notepad",
        Icon::Calculator => "calc",
        Icon::Mines => "mines",
        Icon::Snake => "snake",
        Icon::Settings => "settings",
        Icon::Paint => "paint",
        Icon::TaskManager => "taskmgr",
        Icon::Browser => "browser",
        Icon::Music => "wavplay",
        Icon::Image => "imageview",
        Icon::Camera => "shot",
        Icon::Cube => "studio3d",
        Icon::App => "app",
        Icon::Info => "info",
        Icon::Error => "error",
        Icon::Warning => "warning",
        Icon::Usb => "usb",
        Icon::Disk => "disk",
        Icon::Power => "g-power",
        Icon::Restart => "g-restart",
        Icon::Search => "g-search",
        Icon::Network => "g-network",
        Icon::Volume => "g-volume",
        Icon::Back => "g-back",
        Icon::Forward => "g-forward",
        Icon::Up => "g-up",
        Icon::Refresh => "g-refresh",
        Icon::Plus => "g-plus",
        Icon::Close => "g-close",
        Icon::Play => "g-play",
        Icon::Pause => "g-pause",
        Icon::Stop => "g-stop",
        Icon::Grid => "g-grid",
        Icon::Recovery => "recovery",
        Icon::Clock => "clock",
        Icon::Calendar => "calendar",
        Icon::Archive => "archives",
        Icon::Drives => "disks",
        Icon::Logs => "logs",
        Icon::Characters => "charmap",
        Icon::Manual => "manual",
        Icon::Store => "store",
        Icon::Units => "units",
        Icon::Sudoku => "sudoku",
        Icon::Chess => "chess",
        Icon::Merge => "merge",
        Icon::Blocks => "blocks",
        Icon::Reversi => "reversi",
        Icon::Memory => "memory",
        Icon::Todo => "todo",
        Icon::Focus => "focus",
        Icon::Passgen => "passgen",
        Icon::Colors => "colors",
        Icon::HexView => "hexview",
        Icon::MdView => "mdview",
        Icon::MathQuiz => "mathquiz",
        Icon::Typing => "typing",
    }
}

/// Sizes rendered for full-colour icons and for glyphs.
pub const APP_SIZES: [i32; 9] = [16, 20, 24, 32, 40, 48, 64, 96, 128];
pub const GLYPH_SIZES: [i32; 6] = [16, 18, 20, 24, 32, 48];

/// Monochrome glyphs (toolbar arrows, media controls, ...) tinted at draw time.
pub fn is_glyph(icon: Icon) -> bool {
    file_name(icon).starts_with("g-")
}

/// The stored size used to draw at `want` pixels: the smallest that is at
/// least as large (downscaling looks better than upscaling).
pub fn stored_size(glyph: bool, want: i32) -> i32 {
    let list: &[i32] = if glyph { &GLYPH_SIZES } else { &APP_SIZES };
    list.iter().copied().find(|&s| s >= want).unwrap_or(*list.last().unwrap())
}

/// A decoded icon image (straight alpha).
pub struct Bitmap {
    pub w: i32,
    pub h: i32,
    pub px: Vec<Px>,
}

/// Returns the cached bitmap `name` at stored size `size` (see `stored_size`).
pub type Loader = fn(&str, i32) -> Option<&'static Bitmap>;

static LOADER: AtomicUsize = AtomicUsize::new(0);

/// Install the function that loads icon images (once per environment).
pub fn set_loader(f: Loader) {
    LOADER.store(f as usize, Ordering::Release);
}

fn load(icon: Icon, size: i32) -> Option<&'static Bitmap> {
    let f = LOADER.load(Ordering::Acquire);
    if f == 0 {
        return None;
    }
    let f: Loader = unsafe { core::mem::transmute::<usize, Loader>(f) };
    f(file_name(icon), stored_size(is_glyph(icon), size))
}

/// Path of an icon file at a stored size.
pub fn path(name: &str, size: i32) -> alloc::string::String {
    alloc::format!("/sys/icons/{}-{}.png", name, size)
}

/// Draw `icon` in a `size` x `size` box at (x, y).
pub fn draw(c: &mut Canvas, icon: Icon, x: i32, y: i32, size: i32) {
    let tint = if is_glyph(icon) { Some(if icon == Icon::Power { hex(0xe5484d) } else { hex(0x3a3f48) }) } else { None };
    draw_impl(c, icon, x, y, size, tint);
}

/// Draw an icon as a single-colour glyph (glyph icons only; others are drawn normally).
pub fn draw_tinted(c: &mut Canvas, icon: Icon, x: i32, y: i32, size: i32, col: Px) {
    draw_impl(c, icon, x, y, size, if is_glyph(icon) { Some(col) } else { None });
}

/// The Ochre brand mark.
pub fn logo(c: &mut Canvas, x: i32, y: i32, s: i32) {
    draw(c, Icon::Logo, x, y, s);
}

fn draw_impl(c: &mut Canvas, icon: Icon, x: i32, y: i32, size: i32, tint: Option<Px>) {
    if size <= 0 {
        return;
    }
    match load(icon, size) {
        Some(b) => blit(c, b, x, y, size, tint),
        None => {
            // Placeholder while assets are unavailable.
            let r = Rect::new(x + size / 10, y + size / 10, size * 8 / 10, size * 8 / 10);
            c.round_rect(r, size / 5, tint.unwrap_or(alpha(hex(0x8a93a3), 160)));
        }
    }
}

/// Blit a bitmap into a `size` square: a straight copy at its native size,
/// otherwise bilinear resampling. `tint` replaces the colour (glyph masks).
pub fn blit(c: &mut Canvas, b: &Bitmap, x: i32, y: i32, size: i32, tint: Option<Px>) {
    let dst = Rect::new(x, y, size, size);
    let vis = dst.intersect(&c.clip());
    if vis.is_empty() || b.w <= 0 || b.h <= 0 {
        return;
    }
    let stride = c.stride;
    if b.w == size && b.h == size {
        for yy in vis.y..vis.bottom() {
            let so = ((yy - y) * b.w) as usize;
            let row = (yy * stride) as usize;
            for xx in vis.x..vis.right() {
                let mut p = b.px[so + (xx - x) as usize];
                if color::a(p) == 0 {
                    continue;
                }
                if let Some(t) = tint {
                    p = color::alpha16(t, (color::a(p) as u64 * color::a(t) as u64 / 65535) as u16);
                }
                let d = &mut c.buf[row + xx as usize];
                *d = blend_px(*d, p);
            }
        }
        return;
    }
    // Bilinear sampling with premultiplied accumulation (no dark fringes).
    let (sw, sh) = (b.w, b.h);
    for yy in vis.y..vis.bottom() {
        let fy = (((yy - y) as i64 * 2 + 1) * sh as i64 * 128 / size as i64 - 128).clamp(0, (sh as i64 - 1) * 256);
        let y0 = (fy >> 8) as i32;
        let y1 = (y0 + 1).min(sh - 1);
        let ty = (fy & 0xff) as u64;
        let row = (yy * stride) as usize;
        for xx in vis.x..vis.right() {
            let fx = (((xx - x) as i64 * 2 + 1) * sw as i64 * 128 / size as i64 - 128).clamp(0, (sw as i64 - 1) * 256);
            let x0 = (fx >> 8) as i32;
            let x1 = (x0 + 1).min(sw - 1);
            let tx = (fx & 0xff) as u64;
            let taps = [
                (b.px[(y0 * sw + x0) as usize], (256 - tx) * (256 - ty)),
                (b.px[(y0 * sw + x1) as usize], tx * (256 - ty)),
                (b.px[(y1 * sw + x0) as usize], (256 - tx) * ty),
                (b.px[(y1 * sw + x1) as usize], tx * ty),
            ];
            let (mut a, mut r, mut g, mut bl) = (0u64, 0u64, 0u64, 0u64);
            for (p, wgt) in taps {
                let pa = color::a(p) as u64 * wgt;
                a += pa;
                r += (color::r(p) as u64 * pa) >> 16;
                g += (color::g(p) as u64 * pa) >> 16;
                bl += (color::b(p) as u64 * pa) >> 16;
            }
            if a == 0 {
                continue;
            }
            let a16 = (a >> 16) as u16;
            let mut p = if a16 == 0 {
                continue;
            } else {
                let k = |v: u64| ((v << 16) / a).min(65535);
                color::rgba16(k(r) as u16, k(g) as u16, k(bl) as u16, a16)
            };
            if let Some(t) = tint {
                p = color::alpha16(t, (a16 as u64 * color::a(t) as u64 / 65535) as u16);
            }
            let d = &mut c.buf[row + xx as usize];
            *d = blend_px(*d, p);
        }
    }
}

/// Convert decoded 8-bit ARGB pixels into a Bitmap.
pub fn bitmap_from_argb8(w: u32, h: u32, argb: &[u32]) -> Bitmap {
    Bitmap { w: w as i32, h: h as i32, px: argb.iter().map(|&p| color::argb8(p)).collect() }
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
        "files" => {
            if th {
                "ไฟล์"
            } else {
                "Files"
            }
        }
        "terminal" => {
            if th {
                "เทอร์มินัล"
            } else {
                "Terminal"
            }
        }
        "notepad" => {
            if th {
                "โน้ต"
            } else {
                "Notepad"
            }
        }
        "browser" => {
            if th {
                "เบราว์เซอร์"
            } else {
                "Browser"
            }
        }
        "calc" => {
            if th {
                "เครื่องคิดเลข"
            } else {
                "Calculator"
            }
        }
        "settings" => {
            if th {
                "การตั้งค่า"
            } else {
                "Settings"
            }
        }
        "mines" => {
            if th {
                "กู้ระเบิด"
            } else {
                "Mines"
            }
        }
        "snake" => {
            if th {
                "งู"
            } else {
                "Snake"
            }
        }
        "paint" => {
            if th {
                "วาดภาพ"
            } else {
                "Paint"
            }
        }
        "taskmgr" => {
            if th {
                "ตัวจัดการงาน"
            } else {
                "Task Manager"
            }
        }
        "imageview" => {
            if th {
                "รูปภาพ"
            } else {
                "Photos"
            }
        }
        "wavplay" => {
            if th {
                "เพลง"
            } else {
                "Music"
            }
        }
        "shot" => {
            if th {
                "จับภาพหน้าจอ"
            } else {
                "Screenshot"
            }
        }
        "studio3d" => {
            if th {
                "สตูดิโอ 3 มิติ"
            } else {
                "3D Studio"
            }
        }
        "launcher" => {
            if th {
                "เริ่ม"
            } else {
                "Start"
            }
        }
        "recovery" => {
            if th {
                "ซ่อมแซมและกู้คืน"
            } else {
                "Repair & Recovery"
            }
        }
        "clock" => {
            if th {
                "นาฬิกา"
            } else {
                "Clock"
            }
        }
        "calendar" => {
            if th {
                "ปฏิทิน"
            } else {
                "Calendar"
            }
        }
        "archives" => {
            if th {
                "ไฟล์บีบอัด"
            } else {
                "Archives"
            }
        }
        "disks" => {
            if th {
                "ดิสก์"
            } else {
                "Disks"
            }
        }
        "logs" => {
            if th {
                "บันทึกระบบ"
            } else {
                "System Log"
            }
        }
        "charmap" => {
            if th {
                "ตัวอักษร"
            } else {
                "Characters"
            }
        }
        "manual" => {
            if th {
                "ช่วยเหลือ"
            } else {
                "Help"
            }
        }
        "store" => {
            if th {
                "แอปสโตร์"
            } else {
                "App Store"
            }
        }
        "units" => {
            if th {
                "แปลงหน่วย"
            } else {
                "Unit Converter"
            }
        }
        "sudoku" => {
            if th {
                "ซูโดกุ"
            } else {
                "Sudoku"
            }
        }
        "merge" => "2048",
        "blocks" => {
            if th {
                "บล็อกตก"
            } else {
                "Falling Blocks"
            }
        }
        "reversi" => {
            if th {
                "โอเทลโล"
            } else {
                "Reversi"
            }
        }
        "memory" => {
            if th {
                "จับคู่ภาพ"
            } else {
                "Memory"
            }
        }
        "todo" => {
            if th {
                "สิ่งที่ต้องทำ"
            } else {
                "To-do"
            }
        }
        "focus" => {
            if th {
                "จับเวลาโฟกัส"
            } else {
                "Focus Timer"
            }
        }
        "passgen" => {
            if th {
                "สร้างรหัสผ่าน"
            } else {
                "Password Maker"
            }
        }
        "colors" => {
            if th {
                "เลือกสี"
            } else {
                "Colour Picker"
            }
        }
        "hexview" => {
            if th {
                "ดูไฟล์ฐานสิบหก"
            } else {
                "Hex Viewer"
            }
        }
        "mdview" => {
            if th {
                "อ่านมาร์กดาวน์"
            } else {
                "Markdown Reader"
            }
        }
        "mathquiz" => {
            if th {
                "ฝึกคณิตคิดเร็ว"
            } else {
                "Maths Practice"
            }
        }
        "typing" => {
            if th {
                "ฝึกพิมพ์สัมผัส"
            } else {
                "Typing Practice"
            }
        }
        "chess" => {
            if th {
                "หมากรุก"
            } else {
                "Chess"
            }
        }
        other => other,
    }
}
