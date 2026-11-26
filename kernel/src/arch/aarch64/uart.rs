//! PL011 UART.
use core::sync::atomic::{AtomicUsize, Ordering};

static BASE: AtomicUsize = AtomicUsize::new(0);

pub fn init(virt: usize) {
    BASE.store(virt, Ordering::Release);
}

pub fn write(bytes: &[u8]) {
    let b = BASE.load(Ordering::Acquire);
    if b == 0 {
        return;
    }
    for &c in bytes {
        unsafe {
            let mut n = 0;
            while ((b + 0x18) as *const u32).read_volatile() & (1 << 5) != 0 && n < 100000 {
                n += 1;
                core::hint::spin_loop();
            }
            (b as *mut u32).write_volatile(c as u32);
        }
    }
}

pub fn read() -> Option<u8> {
    let b = BASE.load(Ordering::Acquire);
    if b == 0 {
        return None;
    }
    unsafe {
        if ((b + 0x18) as *const u32).read_volatile() & (1 << 4) != 0 {
            None
        } else {
            Some((b as *const u32).read_volatile() as u8)
        }
    }
}
