//! Recovery support: the recovery boot mode (kernel command line
//! `recovery`, Limine entry "Ochre (recovery)"), in which init starts the
//! Repair & Recovery app instead of the desktop, and crash reports written
//! to `/home/logs/crash-<time>.txt` whenever an app crashes.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use crate::fs;

static RECOVERY: AtomicBool = AtomicBool::new(false);
static INSTALL: AtomicBool = AtomicBool::new(false);

/// Folder of the crash reports.
pub const LOG_DIR: &str = "/home/logs";
/// Crash reports kept (the oldest are deleted).
const KEEP_REPORTS: usize = 20;
/// Kernel log lines included in a crash report.
const LOG_LINES: usize = 40;

/// Record the boot options (called once at boot).
pub fn configure(cmdline: &str) {
    RECOVERY.store(cmdline.split_whitespace().any(|w| w == "recovery"), Ordering::Relaxed);
    INSTALL.store(cmdline.split_whitespace().any(|w| w == "install"), Ordering::Relaxed);
}

/// Whether the system was started to install itself (boot menu entry
/// "Install Ochre OS").
pub fn install_mode() -> bool {
    INSTALL.load(Ordering::Relaxed)
}

/// Whether the system was started in recovery mode.
pub fn active() -> bool {
    RECOVERY.load(Ordering::Relaxed)
}

/// An app crashed: write a short report in the background (the caller may
/// hold locks or be the reaper, which must not wait for the disk).
pub fn crash_report(pid: u32, name: &str, kind: i32) {
    let name = String::from(name);
    let unix = crate::time::unix_time();
    let local = crate::time::local_time();
    let uptime = crate::time::uptime_ms();
    crate::sched::spawn_kernel("crashlog", move || {
        if let Err(e) = write_report(pid, &name, kind, unix, local, uptime) {
            klog!("recovery: cannot write the crash report for {}: {}", name, abi::err::name(e));
        }
    });
}

fn write_report(pid: u32, name: &str, kind: i32, unix: u64, local: u64, uptime: u64) -> fs::FsResult<()> {
    if fs::stat(LOG_DIR).is_err() {
        fs::mkdir(LOG_DIR)?;
    }
    let (y, mo, d) = crate::time::ymd(local);
    let (h, mi, s) = crate::time::hms(local);
    let stamp = format!("{:04}{:02}{:02}-{:02}{:02}{:02}", y, mo, d, h, mi, s);
    let mut path = format!("{}/crash-{}.txt", LOG_DIR, stamp);
    if fs::stat(&path).is_ok() {
        path = format!("{}/crash-{}-{}.txt", LOG_DIR, stamp, pid);
    }
    let mut log = alloc::vec![0u8; 16 * 1024];
    let n = crate::log::read(&mut log);
    let log = String::from_utf8_lossy(&log[..n]).into_owned();
    let lines: Vec<&str> = log.lines().collect();
    let tail = lines[lines.len().saturating_sub(LOG_LINES)..].join("\r\n");
    let off = crate::time::TZ_OFFSET_MIN.load(Ordering::Relaxed);
    let text = format!(
        "Ochre crash report\r\n\
         ==================\r\n\
         App:      {name} (pid {pid})\r\n\
         Reason:   {reason}\r\n\
         Time:     {y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02} (UTC{sign}{oh:02}:{om:02}), unix {unix}\r\n\
         Uptime:   {up_s}.{up_ms:03} s\r\n\
         System:   {ver} ({arch}){mode}\r\n\
         \r\n\
         The app was closed by the system; the rest of the system kept running.\r\n\
         \r\n\
         Recent kernel log\r\n\
         -----------------\r\n\
         {tail}\r\n",
        reason = abi::fault::name(kind),
        sign = if off < 0 { '-' } else { '+' },
        oh = off.abs() / 60,
        om = off.abs() % 60,
        up_s = uptime / 1000,
        up_ms = uptime % 1000,
        ver = abi::VERSION,
        arch = crate::arch::NAME,
        mode = if active() { ", recovery mode" } else { "" },
    );
    fs::write_file(&path, text.as_bytes())?;
    klog!("recovery: crash report {}", path);
    prune();
    Ok(())
}

/// Keep only the newest [`KEEP_REPORTS`] crash reports (their names sort
/// by time).
fn prune() {
    let Ok(dir) = fs::lookup(LOG_DIR) else { return };
    let Ok(ents) = dir.readdir() else { return };
    let mut names: Vec<String> =
        ents.iter().filter(|e| e.is_dir == 0).map(|e| String::from(e.name())).filter(|n| n.starts_with("crash-") && n.ends_with(".txt")).collect();
    names.sort();
    if names.len() > KEEP_REPORTS {
        for n in &names[..names.len() - KEEP_REPORTS] {
            let _ = fs::unlink(&format!("{}/{}", LOG_DIR, n));
        }
    }
}
