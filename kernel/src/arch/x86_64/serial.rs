//! 16550 UART on COM1.
use super::port::{inb, outb};
use core::sync::atomic::{AtomicBool, Ordering};

const COM1: u16 = 0x3f8;
static READY: AtomicBool = AtomicBool::new(false);

pub fn init() {
    unsafe {
        outb(COM1 + 1, 0x00); // disable interrupts
        outb(COM1 + 3, 0x80); // DLAB
        outb(COM1, 0x01); // 115200 baud
        outb(COM1 + 1, 0x00);
        outb(COM1 + 3, 0x03); // 8N1
        outb(COM1 + 2, 0xc7); // FIFO
        outb(COM1 + 4, 0x0b);
        outb(COM1 + 1, 0x01); // RX interrupt
    }
    READY.store(true, Ordering::Relaxed);
}

pub fn write(bytes: &[u8]) {
    if !READY.load(Ordering::Relaxed) {
        return;
    }
    for &b in bytes {
        unsafe {
            let mut n = 0;
            while inb(COM1 + 5) & 0x20 == 0 && n < 100000 {
                n += 1;
                core::hint::spin_loop();
            }
            outb(COM1, b);
        }
    }
}

pub fn read() -> Option<u8> {
    unsafe { if inb(COM1 + 5) & 1 != 0 { Some(inb(COM1)) } else { None } }
}
