//! PS/2 keyboard and mouse through the i8042 controller (x86 only).

use core::sync::atomic::{AtomicU8, AtomicUsize, Ordering};

use crate::arch::port::{inb, outb};
use crate::sync::SpinLock;

const DATA: u16 = 0x60;
const STATUS: u16 = 0x64;
const CMD: u16 = 0x64;

const KBD_VECTOR: u8 = 0x21;
const MOUSE_VECTOR: u8 = 0x2c;

static MOUSE_BYTES: AtomicU8 = AtomicU8::new(3);
static PACKET: SpinLock<([u8; 4], usize)> = SpinLock::named("ps2mouse", ([0; 4], 0));
static E0: AtomicUsize = AtomicUsize::new(0);

fn wait_write() {
    for _ in 0..100_000 {
        if unsafe { inb(STATUS) } & 2 == 0 {
            return;
        }
    }
}
fn wait_read() -> bool {
    for _ in 0..100_000 {
        if unsafe { inb(STATUS) } & 1 != 0 {
            return true;
        }
    }
    false
}
fn cmd(c: u8) {
    wait_write();
    unsafe { outb(CMD, c) };
}
fn write(d: u8) {
    wait_write();
    unsafe { outb(DATA, d) };
}
fn read() -> Option<u8> {
    if wait_read() { Some(unsafe { inb(DATA) }) } else { None }
}
fn mouse_write(d: u8) -> Option<u8> {
    cmd(0xd4);
    write(d);
    read() // ACK
}

pub fn init() {
    // Disable both ports, flush.
    cmd(0xad);
    cmd(0xa7);
    for _ in 0..16 {
        if unsafe { inb(STATUS) } & 1 == 0 {
            break;
        }
        unsafe { inb(DATA) };
    }
    // Configuration: enable IRQ1 + IRQ12, keep translation (scancode set 1).
    cmd(0x20);
    let mut conf = read().unwrap_or(0);
    conf |= 0b0100_0011;
    conf &= !0b0011_0000;
    cmd(0x60);
    write(conf);
    cmd(0xae); // enable keyboard
    cmd(0xa8); // enable mouse
    // Mouse: defaults, try IntelliMouse (wheel), enable streaming.
    mouse_write(0xf6);
    for rate in [200u8, 100, 80] {
        mouse_write(0xf3);
        mouse_write(rate);
    }
    mouse_write(0xf2);
    let id = read().unwrap_or(0);
    if id == 3 || id == 4 {
        MOUSE_BYTES.store(4, Ordering::Relaxed);
    }
    mouse_write(0xf4);
    // flush
    while unsafe { inb(STATUS) } & 1 != 0 {
        unsafe { inb(DATA) };
    }
    crate::irq::register(KBD_VECTOR as u32, kbd_irq, 0);
    crate::irq::register(MOUSE_VECTOR as u32, mouse_irq, 0);
    crate::arch::route_isa_irq(1, KBD_VECTOR);
    crate::arch::route_isa_irq(12, MOUSE_VECTOR);
    klog!("ps2: keyboard + mouse ({} byte packets)", MOUSE_BYTES.load(Ordering::Relaxed));
}

fn kbd_irq(_: usize) {
    while unsafe { inb(STATUS) } & 1 != 0 {
        let st = unsafe { inb(STATUS) };
        let b = unsafe { inb(DATA) };
        if st & 0x20 != 0 {
            mouse_byte(b);
            continue;
        }
        if b == 0xe0 {
            E0.store(1, Ordering::Relaxed);
            continue;
        }
        let ext = E0.swap(0, Ordering::Relaxed) == 1;
        let pressed = b & 0x80 == 0;
        let sc = b & 0x7f;
        if ext && (sc == 0x2a || sc == 0x36) {
            continue; // fake shifts around PrintScreen
        }
        let code = if ext { EXT.iter().find(|e| e.0 == sc).map(|e| e.1).unwrap_or(0) } else { SET1.get(sc as usize).copied().unwrap_or(0) };
        if code != 0 {
            crate::input::key_event(code as u32, pressed);
        }
    }
}

fn mouse_irq(_: usize) {
    while unsafe { inb(STATUS) } & 0x21 == 0x21 {
        let b = unsafe { inb(DATA) };
        mouse_byte(b);
    }
}

fn mouse_byte(b: u8) {
    let n = MOUSE_BYTES.load(Ordering::Relaxed) as usize;
    let mut p = PACKET.lock();
    let i = p.1;
    if i == 0 && b & 0x08 == 0 {
        return; // resync
    }
    p.0[i] = b;
    p.1 += 1;
    if p.1 < n {
        return;
    }
    p.1 = 0;
    let b0 = p.0[0];
    if b0 & 0xc0 != 0 {
        return; // overflow
    }
    let dx = p.0[1] as i32 - (((b0 as i32) << 4) & 0x100);
    let dy = p.0[2] as i32 - (((b0 as i32) << 3) & 0x100);
    let wheel = if n == 4 { (p.0[3] & 0x0f) as i8 as i32 - if p.0[3] & 0x08 != 0 { 16 } else { 0 } } else { 0 };
    drop(p);
    let buttons = (b0 & 1) as u32 | (((b0 >> 1) & 1) as u32) << 1 | (((b0 >> 2) & 1) as u32) << 2;
    crate::input::buttons(buttons);
    if dx != 0 || dy != 0 || wheel != 0 {
        crate::input::mouse_rel(dx, -dy, wheel);
    }
}

/// Scancode set 1 -> HID usage.
static SET1: [u8; 0x59] = [
    0, 0x29, 0x1e, 0x1f, 0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x2d, 0x2e, 0x2a, 0x2b, // 0x00
    0x14, 0x1a, 0x08, 0x15, 0x17, 0x1c, 0x18, 0x0c, 0x12, 0x13, 0x2f, 0x30, 0x28, 0xe0, 0x04, 0x16, // 0x10
    0x07, 0x09, 0x0a, 0x0b, 0x0d, 0x0e, 0x0f, 0x33, 0x34, 0x35, 0xe1, 0x31, 0x1d, 0x1b, 0x06, 0x19, // 0x20
    0x05, 0x11, 0x10, 0x36, 0x37, 0x38, 0xe5, 0x55, 0xe2, 0x2c, 0x39, 0x3a, 0x3b, 0x3c, 0x3d, 0x3e, // 0x30
    0x3f, 0x40, 0x41, 0x42, 0x43, 0x53, 0x47, 0x5f, 0x60, 0x61, 0x56, 0x5c, 0x5d, 0x5e, 0x57, 0x59, // 0x40
    0x5a, 0x5b, 0x62, 0x63, 0, 0, 0x64, 0x44, 0x45, // 0x50
];

static EXT: [(u8, u8); 18] = [
    (0x1c, 0x58), (0x1d, 0xe4), (0x35, 0x54), (0x37, 0x46), (0x38, 0xe6), (0x47, 0x4a), (0x48, 0x52), (0x49, 0x4b),
    (0x4b, 0x50), (0x4d, 0x4f), (0x4f, 0x4d), (0x50, 0x51), (0x51, 0x4e), (0x52, 0x49), (0x53, 0x4c), (0x5b, 0xe3),
    (0x5c, 0xe7), (0x5d, 0x65),
];
