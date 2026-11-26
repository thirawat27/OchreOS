//! DOOM for Ochre: doomgeneric (GPL-2.0, third_party/doomgeneric) on top of a
//! small C library (libc/) and the Ochre window system.
//!
//! The game looks for an IWAD (doom1.wad, freedoom1.wad, ...) in /home/Games,
//! /home, /usb and /sys/games, or takes the path of a WAD as its first
//! argument (Files: "open with doom"). Config and savegames go to /home/.doom.
#![no_std]
#![no_main]

extern crate alloc;

mod libc;
mod sound;

use alloc::collections::VecDeque;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::ffi::{c_char, c_int};

use abi::{Event, Rect, ev, key};

rt::entry!(main);

/// DOOM's internal resolution (build.rs sets DOOMGENERIC_RESX/RESY to match).
const SRC_W: usize = 320;
const SRC_H: usize = 200;
const WIN_W: u32 = 640;
const WIN_H: u32 = 400;

unsafe extern "C" {
    static mut DG_ScreenBuffer: *mut u32;
    fn doomgeneric_Create(argc: c_int, argv: *mut *mut c_char);
    fn doomgeneric_Tick();
    fn I_Quit() -> !;
}

// ---- doom keys (doomkeys.h) ------------------------------------------------------------

mod dk {
    pub const RIGHTARROW: u8 = 0xae;
    pub const LEFTARROW: u8 = 0xac;
    pub const UPARROW: u8 = 0xad;
    pub const DOWNARROW: u8 = 0xaf;
    pub const USE: u8 = 0xa2;
    pub const FIRE: u8 = 0xa3;
    pub const ESCAPE: u8 = 27;
    pub const ENTER: u8 = 13;
    pub const TAB: u8 = 9;
    pub const F1: u8 = 0x80 + 0x3b;
    pub const F11: u8 = 0x80 + 0x57;
    pub const F12: u8 = 0x80 + 0x58;
    pub const BACKSPACE: u8 = 0x7f;
    pub const PAUSE: u8 = 0xff;
    pub const RSHIFT: u8 = 0x80 + 0x36;
    pub const RALT: u8 = 0x80 + 0x38;
    pub const CAPSLOCK: u8 = 0x80 + 0x3a;
    pub const HOME: u8 = 0x80 + 0x47;
    pub const END: u8 = 0x80 + 0x4f;
    pub const PGUP: u8 = 0x80 + 0x49;
    pub const PGDN: u8 = 0x80 + 0x51;
    pub const INS: u8 = 0x80 + 0x52;
    pub const DEL: u8 = 0x80 + 0x53;
}

/// Map an Ochre key code (USB HID usage) to a DOOM key.
fn doom_key(code: u32) -> Option<u8> {
    Some(match code {
        key::RIGHT => dk::RIGHTARROW,
        key::LEFT => dk::LEFTARROW,
        key::UP => dk::UPARROW,
        key::DOWN => dk::DOWNARROW,
        key::LCTRL | key::RCTRL => dk::FIRE,
        key::SPACE => dk::USE,
        key::ENTER | key::KP_ENTER => dk::ENTER,
        key::ESCAPE => dk::ESCAPE,
        key::TAB => dk::TAB,
        key::BACKSPACE => dk::BACKSPACE,
        key::LSHIFT | key::RSHIFT => dk::RSHIFT,
        key::LALT | key::RALT => dk::RALT,
        key::CAPSLOCK => dk::CAPSLOCK,
        key::PAUSE => dk::PAUSE,
        key::HOME => dk::HOME,
        key::END => dk::END,
        key::PAGEUP => dk::PGUP,
        key::PAGEDOWN => dk::PGDN,
        key::INSERT => dk::INS,
        key::DELETE => dk::DEL,
        key::MINUS | key::KP_MINUS => b'-',
        key::EQUAL | key::KP_PLUS => b'=',
        key::LBRACKET => b'[',
        key::RBRACKET => b']',
        key::BACKSLASH => b'\\',
        key::SEMICOLON => b';',
        key::APOSTROPHE => b'\'',
        key::GRAVE => b'`',
        key::COMMA => b',',
        key::DOT => b'.',
        key::SLASH => b'/',
        c if (key::A..=key::Z).contains(&c) => b'a' + (c - key::A) as u8,
        c if (key::N1..key::N0).contains(&c) => b'1' + (c - key::N1) as u8,
        key::N0 => b'0',
        c if (key::F1..key::F1 + 10).contains(&c) => dk::F1 + (c - key::F1) as u8,
        c if c == key::F1 + 10 => dk::F11,
        key::F12 => dk::F12,
        _ => return None,
    })
}

// ---- video & input ---------------------------------------------------------------------

struct Video {
    win: rt::win::RawWindow,
    w: u32,
    h: u32,
    /// Window was resized: clear the letterbox bars on the next frame.
    clear: bool,
    keys: VecDeque<(bool, u8)>,
    held: [bool; 256],
    /// When each key's last press was handed to DOOM (ms since boot).
    down_at: [u64; 256],
    focused: bool,
}

/// Minimum time a key stays down as seen by DOOM (a bit over one 35 Hz tic).
const TAP_MS: u64 = 40;

static mut VIDEO: Option<Video> = None;

fn video() -> &'static mut Video {
    #[allow(static_mut_refs)]
    unsafe {
        VIDEO.as_mut().expect("DG_Init not called")
    }
}

fn handle(v: &mut Video, e: &Event) {
    if e.window != 0 && e.window != v.win.id {
        return;
    }
    match e.kind {
        ev::KEY_DOWN | ev::KEY_UP => {
            let down = e.kind == ev::KEY_DOWN;
            rt::println!("DBG key {} {:#x} -> {:?}", down, e.code, doom_key(e.code));
            if let Some(k) = doom_key(e.code) {
                if down || v.held[k as usize] {
                    v.held[k as usize] = down;
                    v.keys.push_back((down, k));
                }
            }
        }
        ev::BLUR => {
            // Release everything so no key sticks while another window has focus.
            v.focused = false;
            for k in 0..256 {
                if v.held[k] {
                    v.held[k] = false;
                    v.keys.push_back((false, k as u8));
                }
            }
        }
        ev::FOCUS => v.focused = true,
        ev::RESIZE => {
            let max_h = (v.win.cap / 8 / v.win.stride.max(1) as usize) as u32;
            v.w = (e.x.max(1) as u32).min(v.win.stride);
            v.h = (e.y.max(1) as u32).min(max_h);
            v.clear = true;
        }
        ev::CLOSE if e.window == v.win.id => unsafe { I_Quit() },
        _ => {}
    }
}

/// Handle pending events; waits up to `timeout_ms` for the first one.
fn pump(timeout_ms: u64) {
    let v = video();
    let mut t = timeout_ms;
    while let Some(e) = rt::win::event_wait(Some(t)) {
        handle(v, &e);
        t = 0;
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn DG_Init() {
    let flags = abi::win::CENTER | abi::win::RESIZABLE;
    let win = rt::win::create("DOOM", -1, -1, WIN_W, WIN_H, flags).unwrap_or_else(|e| {
        rt::println!("doom: cannot create window: {}", abi::err::name(e));
        rt::proc::exit(1)
    });
    unsafe {
        VIDEO = Some(Video { win, w: WIN_W, h: WIN_H, clear: true, keys: VecDeque::new(), held: [false; 256], down_at: [0; 256], focused: true });
    }
}

#[inline(always)]
fn px(c: u32) -> u64 {
    let r = ((c >> 16) & 0xff) as u64;
    let g = ((c >> 8) & 0xff) as u64;
    let b = (c & 0xff) as u64;
    0xffff_0000_0000_0000 | (r * 257) << 32 | (g * 257) << 16 | (b * 257)
}

#[unsafe(no_mangle)]
pub extern "C" fn DG_DrawFrame() {
    pump(0);
    let v = video();
    let (w, h) = (v.w as usize, v.h as usize);
    let stride = v.win.stride as usize;
    let buf = v.win.buf;
    // Keep DOOM's 16:10 picture, letterboxed in the window.
    let (mut dw, mut dh) = (w, w * SRC_H / SRC_W);
    if dh > h {
        dh = h;
        dw = h * SRC_W / SRC_H;
    }
    let (ox, oy) = ((w - dw) / 2, (h - dh) / 2);
    if v.clear {
        for y in 0..h {
            for x in 0..w {
                unsafe { *buf.add(y * stride + x) = 0xffff_0000_0000_0000 };
            }
        }
        v.clear = false;
    }
    let src = unsafe { DG_ScreenBuffer };
    if src.is_null() || dw == 0 || dh == 0 {
        return;
    }
    let mut line = [0u64; SRC_W];
    let mut last_sy = usize::MAX;
    for y in 0..dh {
        let sy = y * SRC_H / dh;
        let dst = unsafe { buf.add((oy + y) * stride + ox) };
        if sy == last_sy {
            // Same source row as the line above: copy it.
            unsafe { core::ptr::copy_nonoverlapping(dst.sub(stride), dst, dw) };
            continue;
        }
        last_sy = sy;
        let row = unsafe { core::slice::from_raw_parts(src.add(sy * SRC_W), SRC_W) };
        for (o, &c) in line.iter_mut().zip(row) {
            *o = px(c);
        }
        if dw == SRC_W * 2 {
            for (x, &p) in line.iter().enumerate() {
                unsafe {
                    *dst.add(2 * x) = p;
                    *dst.add(2 * x + 1) = p;
                }
            }
        } else {
            for x in 0..dw {
                unsafe { *dst.add(x) = line[x * SRC_W / dw] };
            }
        }
    }
    rt::win::present(v.win.id, Rect::new(0, 0, w as i32, h as i32));
    unsafe {
        static mut FR: (u64, u32) = (0, 0);
        FR.1 += 1;
        let now = rt::time::uptime_ms();
        if now - FR.0 > 3000 {
            rt::println!("DBG fps {}", FR.1 as u64 * 1000 / (now - FR.0));
            FR = (now, 0);
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn DG_SleepMs(ms: u32) {
    // Sleep by waiting for input, so key presses are picked up right away.
    let end = rt::time::uptime_ms() + ms as u64;
    loop {
        let now = rt::time::uptime_ms();
        if now >= end {
            break;
        }
        pump(end - now);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn DG_GetTicksMs() -> u32 {
    rt::time::uptime_ms() as u32
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn DG_GetKey(pressed: *mut c_int, k: *mut u8) -> c_int {
    let v = video();
    if v.keys.is_empty() {
        pump(0);
    }
    // A release that arrives right after its press (a quick tap, or input
    // delivered in a burst) would cancel the press within the same game tic
    // and DOOM would never see it: hold the release back for one tic.
    let now = rt::time::uptime_ms();
    if let Some(&(false, k)) = v.keys.front() {
        if now.saturating_sub(v.down_at[k as usize]) < TAP_MS {
            return 0;
        }
    }
    match v.keys.pop_front() {
        Some((down, code)) => {
            if down {
                v.down_at[code as usize] = now;
            }
            unsafe {
                *pressed = down as c_int;
                *k = code;
            }
            1
        }
        None => 0,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn DG_SetWindowTitle(title: *const c_char) {
    if title.is_null() {
        return;
    }
    let t = unsafe { core::ffi::CStr::from_ptr(title) }.to_string_lossy();
    if let Some(v) = unsafe { (*core::ptr::addr_of_mut!(VIDEO)).as_ref() } {
        rt::win::set_title(v.win.id, &t);
    }
}

// ---- exit ------------------------------------------------------------------------------

/// Called by the C library's exit(): show DOOM's error message (if any), then exit.
pub fn on_exit(code: i32) -> ! {
    sound::shutdown();
    if let Some(v) = unsafe { (*core::ptr::addr_of_mut!(VIDEO)).take() } {
        rt::win::destroy(v.win.id);
    }
    if code != 0 {
        let msg = unsafe { (*core::ptr::addr_of!(libc::STDERR_TAIL)).clone() };
        let msg = msg.trim();
        if !msg.is_empty() {
            let text: Vec<&str> = msg.lines().filter(|l| !l.trim().is_empty()).collect();
            let start = text.len().saturating_sub(8);
            ui::dialog::message("DOOM", &text[start..].join("\n"), ui::Icon::Error, &["OK"]);
        }
    }
    rt::proc::exit(code)
}

// ---- WAD lookup --------------------------------------------------------------------------

const IWAD_NAMES: [&str; 5] = ["doom1.wad", "freedoom1.wad", "freedoom2.wad", "doom.wad", "doom2.wad"];
const WAD_DIRS: [&str; 4] = ["/home/Games", "/home", "/usb", "/sys/games"];

/// "IWAD", "PWAD" or None from a file's header.
fn wad_kind(path: &str) -> Option<&'static str> {
    let f = rt::fs::File::open_read(path).ok()?;
    let mut magic = [0u8; 4];
    if f.read(&mut magic).ok()? != 4 {
        return None;
    }
    match &magic {
        b"IWAD" => Some("IWAD"),
        b"PWAD" => Some("PWAD"),
        _ => None,
    }
}

fn find_iwad() -> Option<String> {
    for dir in WAD_DIRS {
        let Ok(entries) = rt::fs::read_dir(dir) else { continue };
        let names: Vec<String> = entries.iter().filter(|e| e.is_dir == 0).map(|e| e.name().to_string()).collect();
        // The well-known names first, then any other IWAD in the directory.
        for want in IWAD_NAMES {
            if let Some(n) = names.iter().find(|n| n.eq_ignore_ascii_case(want)) {
                let p = rt::fs::join(dir, n);
                if wad_kind(&p) == Some("IWAD") {
                    return Some(p);
                }
            }
        }
        for n in &names {
            if n.to_ascii_lowercase().ends_with(".wad") {
                let p = rt::fs::join(dir, n);
                if wad_kind(&p) == Some("IWAD") {
                    return Some(p);
                }
            }
        }
    }
    None
}

fn no_wad() -> i32 {
    let text = "DOOM needs a game data file (a WAD) to play.\n\n\
        Copy doom1.wad (the shareware episode), freedoom1.wad,\n\
        freedoom2.wad, doom.wad or doom2.wad into one of:\n\n    \
        /home/Games\n    /home\n    a USB stick (/usb)\n\n\
        or open a .wad file from Files.\n\n\
        Freedoom is free: https://freedoom.github.io";
    ui::dialog::message("DOOM", text, ui::Icon::Doom, &["OK"]);
    1
}

fn main() -> i32 {
    let mut iwad = None;
    let mut pwads = Vec::new();
    let mut extra = Vec::new();
    for a in rt::args() {
        if a.to_ascii_lowercase().ends_with(".wad") {
            match wad_kind(&a) {
                Some("IWAD") => iwad = Some(a),
                Some(_) => pwads.push(a),
                None => {
                    ui::dialog::error("DOOM", &alloc::format!("{}\nis not a DOOM WAD file.", a));
                    return 1;
                }
            }
        } else {
            extra.push(a);
        }
    }
    let Some(iwad) = iwad.or_else(find_iwad) else { return no_wad() };
    rt::println!("doom: using {}", iwad);

    if rt::fs::stat("/home").is_ok() {
        let _ = rt::fs::mkdir("/home/.doom");
    } else {
        unsafe { libc::DATA_DIR = "/tmp" };
    }

    let mut args: Vec<String> = alloc::vec!["doom".into(), "-iwad".into(), iwad];
    args.extend(["-mb".to_string(), "16".to_string()]);
    if !pwads.is_empty() {
        args.push("-file".into());
        args.extend(pwads);
    }
    args.extend(extra);
    // C strings live for the whole program (DOOM keeps pointers into argv).
    let mut cstrs: Vec<Vec<u8>> = args
        .into_iter()
        .map(|s| {
            let mut b = s.into_bytes();
            b.push(0);
            b
        })
        .collect();
    let mut argv: Vec<*mut c_char> = cstrs.iter_mut().map(|s| s.as_mut_ptr() as *mut c_char).collect();
    let argc = argv.len() as c_int;
    argv.push(core::ptr::null_mut());
    core::mem::forget(cstrs);
    let argv = argv.leak();

    sound::init();
    unsafe {
        doomgeneric_Create(argc, argv.as_mut_ptr());
        loop {
            doomgeneric_Tick();
        }
    }
}
