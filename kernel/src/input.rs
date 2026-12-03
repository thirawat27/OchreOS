//! Input subsystem: keyboard modifier state, keymaps (US + Thai Kedmanee),
//! and a queue of raw input events consumed by the window server.
//!
//! Drivers (PS/2, virtio-input, USB HID) report keys as USB HID usage codes.

use alloc::collections::VecDeque;
use core::sync::atomic::{AtomicBool, AtomicU16, AtomicU32, Ordering};

use crate::sync::SpinLock;
use abi::{key, mods};

#[derive(Clone, Copy, Debug)]
pub enum InputEvent {
    Key {
        code: u32,
        pressed: bool,
        mods: u16,
        ch: u32,
    },
    /// Relative motion (mouse).
    MouseRel {
        dx: i32,
        dy: i32,
        wheel: i32,
    },
    /// Absolute position in 0..=32767 (tablet).
    MouseAbs {
        x: u32,
        y: u32,
        wheel: i32,
    },
    Buttons {
        buttons: u32,
    },
    /// Horizontal wheel steps, positive to the right.
    HWheel {
        d: i32,
    },
}

static QUEUE: SpinLock<VecDeque<InputEvent>> = SpinLock::named("input", VecDeque::new());
static MODS: AtomicU16 = AtomicU16::new(0);
/// 0 = US, 1 = Thai Kedmanee.
pub static LAYOUT: AtomicU32 = AtomicU32::new(0);
static BUTTONS: AtomicU32 = AtomicU32::new(0);
pub static HAVE_INPUT: AtomicBool = AtomicBool::new(false);

fn push(e: InputEvent) {
    {
        let mut q = QUEUE.lock();
        if q.len() > 1024 {
            q.pop_front();
        }
        q.push_back(e);
    }
    crate::wm::input_ready();
}

pub fn pop() -> Option<InputEvent> {
    QUEUE.lock().pop_front()
}

pub fn modifiers() -> u16 {
    MODS.load(Ordering::Relaxed)
}

pub fn set_layout(l: u32) {
    LAYOUT.store(l, Ordering::Relaxed);
    crate::wm::layout_changed();
}

/// Report a key press/release (HID usage code).
pub fn key_event(code: u32, pressed: bool) {
    HAVE_INPUT.store(true, Ordering::Relaxed);
    let bit = match code {
        key::LSHIFT | key::RSHIFT => mods::SHIFT,
        key::LCTRL | key::RCTRL => mods::CTRL,
        key::LALT | key::RALT => mods::ALT,
        key::LGUI | key::RGUI => mods::GUI,
        _ => 0,
    };
    // Left and right modifier keys share a bit; track them separately.
    static HELD: SpinLock<[bool; 256]> = SpinLock::named("held", [false; 256]);
    if bit != 0 {
        let mut h = HELD.lock();
        h[(code & 0xff) as usize] = pressed;
        let any = match bit {
            mods::SHIFT => h[key::LSHIFT as usize] || h[key::RSHIFT as usize],
            mods::CTRL => h[key::LCTRL as usize] || h[key::RCTRL as usize],
            mods::ALT => h[key::LALT as usize] || h[key::RALT as usize],
            _ => h[key::LGUI as usize] || h[key::RGUI as usize],
        };
        if any {
            MODS.fetch_or(bit, Ordering::Relaxed);
        } else {
            MODS.fetch_and(!bit, Ordering::Relaxed);
        }
    }
    if code == key::CAPSLOCK && pressed {
        MODS.fetch_xor(mods::CAPS, Ordering::Relaxed);
    }
    let m = MODS.load(Ordering::Relaxed);
    // Grave (`) without shift toggles the Thai/English layout.
    if code == key::GRAVE && m & (mods::SHIFT | mods::CTRL | mods::ALT) == 0 {
        if pressed {
            set_layout(LAYOUT.load(Ordering::Relaxed) ^ 1);
        }
        return;
    }
    let thai = LAYOUT.load(Ordering::Relaxed) == 1;
    let ch = if m & (mods::CTRL | mods::ALT) != 0 { 0 } else { translate(code, m, thai) };
    let m2 = m | if thai { mods::THAI } else { 0 };
    push(InputEvent::Key { code, pressed, mods: m2, ch });
}

/// `wheel`: steps, positive towards the user (scroll down), as `ev::WHEEL`
/// reports them. Drivers convert: HID and Linux input events count the other way.
pub fn mouse_rel(dx: i32, dy: i32, wheel: i32) {
    HAVE_INPUT.store(true, Ordering::Relaxed);
    push(InputEvent::MouseRel { dx, dy, wheel });
}

pub fn mouse_abs(x: u32, y: u32, wheel: i32) {
    HAVE_INPUT.store(true, Ordering::Relaxed);
    push(InputEvent::MouseAbs { x, y, wheel });
}

pub fn hwheel(d: i32) {
    if d != 0 {
        HAVE_INPUT.store(true, Ordering::Relaxed);
        push(InputEvent::HWheel { d });
    }
}

pub fn buttons(b: u32) {
    if BUTTONS.swap(b, Ordering::Relaxed) != b {
        push(InputEvent::Buttons { buttons: b });
    }
}

pub fn button(bit: u32, pressed: bool) {
    let cur = BUTTONS.load(Ordering::Relaxed);
    let new = if pressed { cur | bit } else { cur & !bit };
    buttons(new);
}

// ---- keymaps ---------------------------------------------------------------

/// US layout for HID codes 0x04..=0x38: (normal, shifted).
const US: [(u8, u8); 53] = [
    (b'a', b'A'),
    (b'b', b'B'),
    (b'c', b'C'),
    (b'd', b'D'),
    (b'e', b'E'),
    (b'f', b'F'),
    (b'g', b'G'),
    (b'h', b'H'),
    (b'i', b'I'),
    (b'j', b'J'),
    (b'k', b'K'),
    (b'l', b'L'),
    (b'm', b'M'),
    (b'n', b'N'),
    (b'o', b'O'),
    (b'p', b'P'),
    (b'q', b'Q'),
    (b'r', b'R'),
    (b's', b'S'),
    (b't', b'T'),
    (b'u', b'U'),
    (b'v', b'V'),
    (b'w', b'W'),
    (b'x', b'X'),
    (b'y', b'Y'),
    (b'z', b'Z'),
    (b'1', b'!'),
    (b'2', b'@'),
    (b'3', b'#'),
    (b'4', b'$'),
    (b'5', b'%'),
    (b'6', b'^'),
    (b'7', b'&'),
    (b'8', b'*'),
    (b'9', b'('),
    (b'0', b')'),
    (b'\n', b'\n'),
    (0x1b, 0x1b),
    (8, 8),
    (b'\t', b'\t'),
    (b' ', b' '),
    (b'-', b'_'),
    (b'=', b'+'),
    (b'[', b'{'),
    (b']', b'}'),
    (b'\\', b'|'),
    (b'#', b'~'),
    (b';', b':'),
    (b'\'', b'"'),
    (b'`', b'~'),
    (b',', b'<'),
    (b'.', b'>'),
    (b'/', b'?'),
];

/// Thai Kedmanee for the same codes: (normal, shifted). 0 = same as US.
const TH: [(u32, u32); 53] = [
    (0x0e1f, 0x0e24),     // a ฟ ฤ
    (0x0e34, 0x0e3a),     // b ิ ฺ
    (0x0e41, 0x0e09),     // c แ ฉ
    (0x0e01, 0x0e0f),     // d ก ฏ
    (0x0e33, 0x0e0e),     // e ำ ฎ
    (0x0e14, 0x0e42),     // f ด โ
    (0x0e40, 0x0e0c),     // g เ ฌ
    (0x0e49, 0x0e47),     // h ้ ็
    (0x0e23, 0x0e13),     // i ร ณ
    (0x0e48, 0x0e4b),     // j ่ ๋
    (0x0e32, 0x0e29),     // k า ษ
    (0x0e2a, 0x0e28),     // l ส ศ
    (0x0e17, '?' as u32), // m ท ?
    (0x0e37, 0x0e4c),     // n ื ์
    (0x0e19, 0x0e2f),     // o น ฯ
    (0x0e22, 0x0e0d),     // p ย ญ
    (0x0e46, 0x0e50),     // q ๆ ๐
    (0x0e1e, 0x0e11),     // r พ ฑ
    (0x0e2b, 0x0e06),     // s ห ฆ
    (0x0e30, 0x0e18),     // t ะ ธ
    (0x0e35, 0x0e4a),     // u ี ๊
    (0x0e2d, 0x0e2e),     // v อ ฮ
    (0x0e44, '"' as u32), // w ไ "
    (0x0e1b, ')' as u32), // x ป )
    (0x0e31, 0x0e4d),     // y ั ํ
    (0x0e1c, '(' as u32), // z ผ (
    (0x0e45, '+' as u32), // 1 ๅ +
    ('/' as u32, 0x0e51), // 2 / ๑
    ('-' as u32, 0x0e52), // 3 - ๒
    (0x0e20, 0x0e53),     // 4 ภ ๓
    (0x0e16, 0x0e54),     // 5 ถ ๔
    (0x0e38, 0x0e39),     // 6 ุ ู
    (0x0e36, 0x0e3f),     // 7 ึ ฿
    (0x0e04, 0x0e55),     // 8 ค ๕
    (0x0e15, 0x0e56),     // 9 ต ๖
    (0x0e08, 0x0e57),     // 0 จ ๗
    (0, 0),
    (0, 0),
    (0, 0),
    (0, 0),
    (0, 0),                   // enter esc bksp tab space
    (0x0e02, 0x0e58),         // - ข ๘
    (0x0e0a, 0x0e59),         // = ช ๙
    (0x0e1a, 0x0e10),         // [ บ ฐ
    (0x0e25, ',' as u32),     // ] ล ,
    (0x0e03, 0x0e05),         // \ ฃ ฅ
    (0, 0),                   // non-US #
    (0x0e27, 0x0e0b),         // ; ว ซ
    (0x0e07, '.' as u32),     // ' ง .
    ('_' as u32, '%' as u32), // ` _ %
    (0x0e21, 0x0e12),         // , ม ฒ
    (0x0e43, 0x0e2c),         // . ใ ฬ
    (0x0e1d, 0x0e26),         // / ฝ ฦ
];

fn translate(code: u32, m: u16, thai: bool) -> u32 {
    let shift = m & mods::SHIFT != 0;
    if (0x04..=0x38).contains(&code) {
        let i = (code - 0x04) as usize;
        if thai {
            let (n, s) = TH[i];
            let v = if shift { s } else { n };
            if v != 0 {
                return v;
            }
        }
        let (n, s) = US[i];
        let mut c = if shift { s } else { n };
        if m & mods::CAPS != 0 && c.is_ascii_alphabetic() {
            c = if shift { c.to_ascii_lowercase() } else { c.to_ascii_uppercase() };
        }
        return c as u32;
    }
    match code {
        key::KP_SLASH => '/' as u32,
        key::KP_STAR => '*' as u32,
        key::KP_MINUS => '-' as u32,
        key::KP_PLUS => '+' as u32,
        key::KP_ENTER => '\n' as u32,
        key::KP_DOT => '.' as u32,
        0x59..=0x61 => ('1' as u32) + (code - 0x59),
        key::KP_0 => '0' as u32,
        key::DELETE => 0x7f,
        _ => 0,
    }
}

/// Scancode set 1 -> HID usage.
pub static SET1: [u8; 0x59] = [
    0, 0x29, 0x1e, 0x1f, 0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x2d, 0x2e, 0x2a, 0x2b, // 0x00
    0x14, 0x1a, 0x08, 0x15, 0x17, 0x1c, 0x18, 0x0c, 0x12, 0x13, 0x2f, 0x30, 0x28, 0xe0, 0x04, 0x16, // 0x10
    0x07, 0x09, 0x0a, 0x0b, 0x0d, 0x0e, 0x0f, 0x33, 0x34, 0x35, 0xe1, 0x31, 0x1d, 0x1b, 0x06, 0x19, // 0x20
    0x05, 0x11, 0x10, 0x36, 0x37, 0x38, 0xe5, 0x55, 0xe2, 0x2c, 0x39, 0x3a, 0x3b, 0x3c, 0x3d, 0x3e, // 0x30
    0x3f, 0x40, 0x41, 0x42, 0x43, 0x53, 0x47, 0x5f, 0x60, 0x61, 0x56, 0x5c, 0x5d, 0x5e, 0x57, 0x59, // 0x40
    0x5a, 0x5b, 0x62, 0x63, 0, 0, 0x64, 0x44, 0x45, // 0x50
];

/// Linux input event key code -> HID usage (virtio-input).
pub fn linux_key_to_hid(code: u16) -> u32 {
    if (code as usize) < SET1.len() {
        return SET1[code as usize] as u32;
    }
    (match code {
        87 => 0x44,  // F11
        88 => 0x45,  // F12
        96 => 0x58,  // KP enter
        97 => 0xe4,  // right ctrl
        98 => 0x54,  // KP /
        99 => 0x46,  // SysRq / PrintScreen
        100 => 0xe6, // right alt
        102 => 0x4a, // home
        103 => 0x52, // up
        104 => 0x4b, // page up
        105 => 0x50, // left
        106 => 0x4f, // right
        107 => 0x4d, // end
        108 => 0x51, // down
        109 => 0x4e, // page down
        110 => 0x49, // insert
        111 => 0x4c, // delete
        119 => 0x48, // pause
        125 => 0xe3, // left meta
        126 => 0xe7, // right meta
        127 => 0x65, // compose / menu
        _ => 0,
    }) as u32
}
