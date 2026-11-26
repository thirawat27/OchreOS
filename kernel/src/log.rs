//! Kernel log: serial port + ring buffer (read by `dmesg`) + early screen console.

use core::fmt::{self, Write};
use core::sync::atomic::{AtomicBool, Ordering};

use crate::sync::SpinLock;

const RING_SIZE: usize = 128 * 1024;

struct Ring {
    buf: [u8; RING_SIZE],
    /// Total bytes ever written (write position = head % RING_SIZE).
    head: usize,
}

static RING: SpinLock<Ring> = SpinLock::named("log", Ring { buf: [0; RING_SIZE], head: 0 });

/// When true, log output is also drawn on the framebuffer console.
pub static CONSOLE_ECHO: AtomicBool = AtomicBool::new(true);

struct Writer<'a> {
    ring: &'a mut Ring,
}

impl Write for Writer<'_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let bytes = s.as_bytes();
        // Serial needs CRLF.
        let mut start = 0;
        for (i, &b) in bytes.iter().enumerate() {
            if b == b'\n' {
                crate::hal::serial_write(&bytes[start..i]);
                crate::hal::serial_write(b"\r\n");
                start = i + 1;
            }
        }
        crate::hal::serial_write(&bytes[start..]);
        for &b in bytes {
            let h = self.ring.head % RING_SIZE;
            self.ring.buf[h] = b;
            self.ring.head += 1;
        }
        if CONSOLE_ECHO.load(Ordering::Relaxed) {
            crate::console::write_str(s);
        }
        Ok(())
    }
}

pub fn write_fmt(args: fmt::Arguments) {
    let mut ring = RING.lock();
    let mut w = Writer { ring: &mut ring };
    let _ = w.write_fmt(args);
}

/// Prefix with uptime like Linux `[    1.234567]`.
pub fn log_fmt(args: fmt::Arguments) {
    let ns = if crate::time::ready() { crate::hal::now_ns() } else { 0 };
    let mut ring = RING.lock();
    let mut w = Writer { ring: &mut ring };
    let _ = write!(w, "[{:5}.{:06}] ", ns / 1_000_000_000, (ns / 1000) % 1_000_000);
    let _ = w.write_fmt(args);
    let _ = w.write_str("\n");
}

/// Copy the log into `out`, returning number of bytes. Oldest data first.
pub fn read(out: &mut [u8]) -> usize {
    let ring = RING.lock();
    let total = ring.head.min(RING_SIZE);
    let n = total.min(out.len());
    // Take the newest `n` bytes.
    let start = ring.head - n;
    for i in 0..n {
        out[i] = ring.buf[(start + i) % RING_SIZE];
    }
    n
}

pub unsafe fn force_unlock() {
    unsafe { RING.force_unlock() };
}

#[macro_export]
macro_rules! kprint {
    ($($arg:tt)*) => { $crate::log::write_fmt(format_args!($($arg)*)) };
}

#[macro_export]
macro_rules! kprintln {
    () => { $crate::log::write_fmt(format_args!("\n")) };
    ($($arg:tt)*) => { $crate::log::write_fmt(format_args!("{}\n", format_args!($($arg)*))) };
}

/// Log with a timestamp prefix.
#[macro_export]
macro_rules! klog {
    ($($arg:tt)*) => { $crate::log::log_fmt(format_args!($($arg)*)) };
}
