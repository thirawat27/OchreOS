//! Wall clock and uptime.

use core::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};

static READY: AtomicBool = AtomicBool::new(false);
/// Unix time (seconds) at uptime 0, possibly adjusted by NTP.
static BOOT_UNIX: AtomicI64 = AtomicI64::new(0);
static TICKS: AtomicU64 = AtomicU64::new(0);
/// Timezone offset in minutes east of UTC (default Asia/Bangkok, UTC+7).
pub static TZ_OFFSET_MIN: AtomicI64 = AtomicI64::new(7 * 60);

pub fn set_ready() {
    READY.store(true, Ordering::Release);
}

pub fn ready() -> bool {
    READY.load(Ordering::Acquire)
}

pub fn init(boot_unix: i64) {
    BOOT_UNIX.store(boot_unix, Ordering::Relaxed);
}

pub fn tick() {
    TICKS.fetch_add(1, Ordering::Relaxed);
}

pub fn uptime_ms() -> u64 {
    crate::hal::now_ms()
}

/// Current Unix time in seconds (UTC).
pub fn unix_time() -> u64 {
    (BOOT_UNIX.load(Ordering::Relaxed) + (crate::hal::now_ns() / 1_000_000_000) as i64).max(0) as u64
}

/// Current Unix time in milliseconds (UTC).
pub fn unix_ms() -> u64 {
    (BOOT_UNIX.load(Ordering::Relaxed) * 1000 + (crate::hal::now_ns() / 1_000_000) as i64).max(0) as u64
}

/// Set the wall clock (e.g. from NTP).
pub fn set_unix(secs: i64) {
    let up = (crate::hal::now_ns() / 1_000_000_000) as i64;
    BOOT_UNIX.store(secs - up, Ordering::Relaxed);
}

pub fn local_time() -> u64 {
    (unix_time() as i64 + TZ_OFFSET_MIN.load(Ordering::Relaxed) * 60).max(0) as u64
}

/// (hour, minute, second) of a Unix timestamp.
pub fn hms(t: u64) -> (u32, u32, u32) {
    let s = t % 86400;
    ((s / 3600) as u32, ((s / 60) % 60) as u32, (s % 60) as u32)
}

/// (year, month 1-12, day 1-31) of a Unix timestamp.
pub fn ymd(t: u64) -> (i32, u32, u32) {
    // Howard Hinnant's days_from_civil inverse
    let z = (t / 86400) as i64 + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    ((y + (m <= 2) as i64) as i32, m, d)
}
