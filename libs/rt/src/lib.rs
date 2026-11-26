//! Ochre userspace runtime: program entry, heap, syscall wrappers.
//!
//! ```ignore
//! #![no_std]
//! #![no_main]
//! rt::entry!(main);
//! fn main() -> i32 { rt::println!("hello"); 0 }
//! ```
#![no_std]

extern crate alloc;

pub mod audio;
pub mod fs;
pub mod heap;
pub mod http;
pub mod local;
#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
mod mem;
pub mod net;
pub mod proc;
pub mod pty;
pub mod settings;
pub mod shm;
pub mod signal;
pub mod sync;
pub mod sys;
pub mod thread;
pub mod time;
pub mod user;
pub mod win;

pub use abi;

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::{self, Write};
use core::sync::atomic::{AtomicBool, Ordering};

/// Define the program entry point. `main` must be `fn() -> i32`.
#[macro_export]
macro_rules! entry {
    ($main:path) => {
        #[unsafe(no_mangle)]
        #[unsafe(link_section = ".text._start")]
        pub extern "C" fn _start() -> ! {
            $crate::init();
            let f: fn() -> i32 = $main;
            let code = f();
            $crate::proc::exit(code)
        }
    };
}

/// The program was started with a standard output (descriptor 1, e.g. a
/// pipe to the Terminal): `print!` writes there instead of the kernel log.
static STDOUT: AtomicBool = AtomicBool::new(false);

#[doc(hidden)]
pub fn init() {
    heap::init();
    // Nothing has been opened yet, so descriptor 1 exists only if the parent
    // passed one; an empty write checks that it is writable.
    STDOUT.store(fs::write_fd(1, &[]).is_ok(), Ordering::Relaxed);
}

/// Writer that sends text to the kernel log (visible in `dmesg` and on the serial port).
pub struct LogWriter {
    buf: String,
}

impl Write for LogWriter {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.buf.push_str(s);
        Ok(())
    }
}

impl Drop for LogWriter {
    fn drop(&mut self) {
        if !self.buf.is_empty() {
            log(&self.buf);
        }
    }
}

pub fn log(s: &str) {
    sys::call2(sys::LOG, s.as_ptr() as usize, s.len());
}

#[doc(hidden)]
pub fn _print(args: fmt::Arguments) {
    if STDOUT.load(Ordering::Relaxed) {
        let mut s = String::new();
        let _ = s.write_fmt(args);
        if write_stdout(s.as_bytes()) {
            return;
        }
        // The reader went away: use the kernel log from now on.
        STDOUT.store(false, Ordering::Relaxed);
        log(&s);
        return;
    }
    let mut w = LogWriter { buf: String::new() };
    let _ = w.write_fmt(args);
}

fn write_stdout(mut b: &[u8]) -> bool {
    while !b.is_empty() {
        match fs::write_fd(1, b) {
            Ok(n) if n > 0 => b = &b[n..],
            _ => return false,
        }
    }
    true
}

#[macro_export]
macro_rules! println {
    () => { $crate::_print(format_args!("\n")) };
    ($($arg:tt)*) => { $crate::_print(format_args!("{}\n", format_args!($($arg)*))) };
}

#[macro_export]
macro_rules! print {
    ($($arg:tt)*) => { $crate::_print(format_args!($($arg)*)) };
}

/// Command line arguments (excluding the program name).
pub fn args() -> Vec<String> {
    let mut buf = alloc::vec![0u8; 4096];
    let n = sys::call2(sys::GETARGS, buf.as_mut_ptr() as usize, buf.len());
    if n <= 0 {
        return Vec::new();
    }
    buf.truncate((n as usize).min(4096));
    buf.split(|&b| b == 0).filter(|s| !s.is_empty()).map(|s| String::from_utf8_lossy(s).into_owned()).collect()
}

/// Read a kernel configuration value (see `abi::config`).
pub fn config_get(key: usize) -> i64 {
    sys::call1(sys::CONFIG_GET, key) as i64
}

pub fn config_set(key: usize, value: i64) -> Result<(), isize> {
    sys::check(sys::call2(sys::CONFIG_SET, key, value as usize)).map(|_| ())
}

pub fn sysinfo() -> abi::SysInfo {
    let mut i = abi::SysInfo::default();
    sys::call1(sys::SYSINFO, &mut i as *mut _ as usize);
    i
}

/// Power button, batteries, AC adapter and lid, as ACPI reports them.
pub fn power_info() -> abi::PowerInfo {
    let mut p = abi::PowerInfo::default();
    sys::call1(sys::POWER_INFO, &mut p as *mut _ as usize);
    p
}

pub fn cpu_stats() -> Vec<abi::CpuStat> {
    let mut v = alloc::vec![abi::CpuStat::default(); 64];
    let n = sys::call2(sys::CPU_STATS, v.as_mut_ptr() as usize, v.len());
    v.truncate((n.max(0) as usize).min(64));
    v
}

/// Fill `buf` with cryptographically secure random bytes from the kernel.
pub fn random_fill(buf: &mut [u8]) {
    sys::call2(sys::GETRANDOM, buf.as_mut_ptr() as usize, buf.len());
}

/// Change the permissions of memory obtained from `heap::mmap` (`abi::mmap` flags; W^X is enforced).
pub fn mprotect(addr: usize, len: usize, prot: usize) -> Result<(), isize> {
    sys::check(sys::call3(sys::MPROTECT, addr, len, prot)).map(|_| ())
}

/// Check (`abi::disk_check` flags; `REPAIR` to also repair) the FAT or ext4 volume
/// mounted at `path`. Returns the report text (format: see `abi::disk_check`).
pub fn disk_check(path: &str, flags: usize) -> Result<String, isize> {
    let mut cap = if flags & abi::disk_check::REPAIR != 0 { 1 << 20 } else { 64 * 1024 };
    loop {
        let mut buf = alloc::vec![0u8; cap];
        let n = sys::check(sys::call5(sys::DISK_CHECK, path.as_ptr() as usize, path.len(), flags, buf.as_mut_ptr() as usize, buf.len()))?;
        // A repair must not run twice just to fetch a long report: keep what fits.
        if n <= cap || flags & abi::disk_check::REPAIR != 0 || cap >= 4 << 20 {
            buf.truncate(n.min(cap));
            return Ok(String::from_utf8_lossy(&buf).into_owned());
        }
        cap = n.next_power_of_two();
    }
}

/// Whether the system was started in recovery mode (boot menu entry
/// "Ochre (recovery)").
pub fn recovery_mode() -> bool {
    sys::call0(sys::BOOT_MODE) == abi::boot_mode::RECOVERY
}

/// Whether the system was started to install itself (boot menu entry
/// "Install Ochre OS").
pub fn install_mode() -> bool {
    sys::call0(sys::BOOT_MODE) == abi::boot_mode::INSTALL
}

/// A whole disk as [`sys::DISK_LIST`] describes it.
#[derive(Clone, Debug)]
pub struct Disk {
    pub name: String,
    pub sectors: u64,
    pub flags: String,
    pub model: String,
}

impl Disk {
    pub fn bytes(&self) -> u64 {
        self.sectors.saturating_mul(512)
    }
    pub fn has(&self, flag: char) -> bool {
        self.flags.contains(flag)
    }
}

/// The disks the kernel knows.
pub fn disks() -> Vec<Disk> {
    let mut buf = alloc::vec![0u8; 8192];
    let n = sys::call2(sys::DISK_LIST, buf.as_mut_ptr() as usize, buf.len());
    buf.truncate(n.clamp(0, 8192) as usize);
    String::from_utf8_lossy(&buf)
        .lines()
        .filter_map(|l| {
            let mut f = l.split('\t');
            Some(Disk { name: f.next()?.into(), sectors: f.next()?.parse().ok()?, flags: f.next()?.into(), model: f.next().unwrap_or("").into() })
        })
        .collect()
}

/// Open a whole disk for raw access (see [`sys::DISK_OPEN`]).
pub fn disk_open(name: &str, flags: usize) -> Result<fs::File, isize> {
    sys::check(sys::call3(sys::DISK_OPEN, name.as_ptr() as usize, name.len(), flags)).map(fs::File::from_fd)
}

/// Size of a boot file (`abi::boot_file`).
pub fn boot_file_size(which: usize) -> Result<usize, isize> {
    sys::check(sys::call4(sys::BOOT_FILE, which, 0, 0, 0))
}

/// Read part of a boot file; returns the bytes copied (0 at the end).
pub fn boot_file_read(which: usize, offset: usize, buf: &mut [u8]) -> Result<usize, isize> {
    sys::check(sys::call4(sys::BOOT_FILE, which, offset, buf.as_mut_ptr() as usize, buf.len()))
}

pub fn dmesg() -> String {
    let mut buf = alloc::vec![0u8; 128 * 1024];
    let n = sys::call2(sys::DMESG, buf.as_mut_ptr() as usize, buf.len());
    buf.truncate(n.max(0) as usize);
    String::from_utf8_lossy(&buf).into_owned()
}

pub fn shutdown() -> ! {
    sys::call0(sys::SHUTDOWN);
    loop {
        core::hint::spin_loop();
    }
}

pub fn reboot() -> ! {
    sys::call0(sys::REBOOT);
    loop {
        core::hint::spin_loop();
    }
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    let mut w = LogWriter { buf: String::new() };
    let _ = write!(w, "panic: {}", info.message());
    if let Some(l) = info.location() {
        let _ = write!(w, " at {}:{}", l.file(), l.line());
    }
    drop(w);
    proc::exit(-(100 + abi::fault::PANIC))
}
