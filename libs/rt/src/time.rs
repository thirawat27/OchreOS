//! Time.

use crate::sys::{self, call0, call1};

/// Milliseconds since the Unix epoch (UTC).
pub fn now_ms() -> u64 {
    call0(sys::TIME) as u64
}

/// Nanoseconds since boot.
pub fn uptime_ns() -> u64 {
    call0(sys::UPTIME) as u64
}

pub fn uptime_ms() -> u64 {
    uptime_ns() / 1_000_000
}

pub fn sleep_ms(ms: u64) {
    call1(sys::SLEEP, ms as usize);
}

/// Local time in seconds (UTC + configured timezone offset).
pub fn local_secs() -> u64 {
    let tz = crate::config_get(abi::config::TZ_OFFSET);
    ((now_ms() / 1000) as i64 + tz * 60).max(0) as u64
}

/// (year, month, day, hour, minute, second) of a Unix timestamp.
pub fn civil(t: u64) -> (i32, u32, u32, u32, u32, u32) {
    let z = (t / 86400) as i64 + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let s = t % 86400;
    ((y + (m <= 2) as i64) as i32, m, d, (s / 3600) as u32, ((s / 60) % 60) as u32, (s % 60) as u32)
}
