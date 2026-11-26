//! Console UART: ARM PL011 (QEMU virt, Raspberry Pi 4 UART0) or the BCM2835
//! auxiliary mini UART (Raspberry Pi 4 UART1). Both are left configured by the
//! firmware; we only poll the FIFO status bits.
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

static BASE: AtomicUsize = AtomicUsize::new(0);
static MINI: AtomicBool = AtomicBool::new(false);

// PL011
const PL011_DR: usize = 0x00;
const PL011_FR: usize = 0x18;
const FR_RXFE: u32 = 1 << 4;
const FR_TXFF: u32 = 1 << 5;
// mini UART (offsets from AUX_MU_IO)
const MU_IO: usize = 0x00;
const MU_LSR: usize = 0x14;
const LSR_DATA_READY: u32 = 1 << 0;
const LSR_TX_EMPTY: u32 = 1 << 5;

/// Use a PL011 at virtual address `virt`.
pub fn init(virt: usize) {
    MINI.store(false, Ordering::Relaxed);
    BASE.store(virt, Ordering::Release);
}

/// Use a BCM2835 mini UART whose AUX_MU_IO register is at `virt`.
pub fn init_mini(virt: usize) {
    MINI.store(true, Ordering::Relaxed);
    BASE.store(virt, Ordering::Release);
}

#[inline]
fn reg(b: usize, off: usize) -> *mut u32 {
    (b + off) as *mut u32
}

pub fn write(bytes: &[u8]) {
    let b = BASE.load(Ordering::Acquire);
    if b == 0 {
        return;
    }
    let mini = MINI.load(Ordering::Relaxed);
    for &c in bytes {
        unsafe {
            let mut n = 0;
            let busy = || if mini { reg(b, MU_LSR).read_volatile() & LSR_TX_EMPTY == 0 } else { reg(b, PL011_FR).read_volatile() & FR_TXFF != 0 };
            while busy() && n < 100000 {
                n += 1;
                core::hint::spin_loop();
            }
            reg(b, if mini { MU_IO } else { PL011_DR }).write_volatile(c as u32);
        }
    }
}

pub fn read() -> Option<u8> {
    let b = BASE.load(Ordering::Acquire);
    if b == 0 {
        return None;
    }
    unsafe {
        if MINI.load(Ordering::Relaxed) {
            if reg(b, MU_LSR).read_volatile() & LSR_DATA_READY != 0 { Some(reg(b, MU_IO).read_volatile() as u8) } else { None }
        } else if reg(b, PL011_FR).read_volatile() & FR_RXFE != 0 {
            None
        } else {
            Some(reg(b, PL011_DR).read_volatile() as u8)
        }
    }
}
