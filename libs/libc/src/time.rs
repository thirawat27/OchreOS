//! `time.h`, `sys/time.h` (C11 7.27, POSIX): calendar time in the proleptic
//! Gregorian calendar. Local time is UTC plus the offset set in Settings
//! (no daylight saving time rules).

use core::ffi::{c_char, c_int, c_long};
use core::ptr::null_mut;

use crate::unistd::timespec;
use crate::{EINVAL, Global, cstr, set_errno};

const EOVERFLOW: c_int = 75;

pub type time_t = i64;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct tm {
    pub tm_sec: c_int,
    pub tm_min: c_int,
    pub tm_hour: c_int,
    pub tm_mday: c_int,
    pub tm_mon: c_int,
    pub tm_year: c_int,
    pub tm_wday: c_int,
    pub tm_yday: c_int,
    pub tm_isdst: c_int,
    pub tm_gmtoff: c_long,
    pub tm_zone: *const c_char,
}

const EMPTY_TM: tm =
    tm { tm_sec: 0, tm_min: 0, tm_hour: 0, tm_mday: 0, tm_mon: 0, tm_year: 0, tm_wday: 0, tm_yday: 0, tm_isdst: 0, tm_gmtoff: 0, tm_zone: core::ptr::null() };

// ---- calendar arithmetic ---------------------------------------------------------------
//
// Days are counted from 1970-01-01. A 400-year Gregorian cycle has 146097
// days; years are taken to start in March so that the leap day comes last.

pub(crate) fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

pub(crate) fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { yoe + era * 400 + 1 } else { yoe + era * 400 }, m, d)
}

/// Broken-down time of `t` seconds (already shifted to the wanted zone).
fn breakdown(t: i64, out: &mut tm, offset: i64, zone: *const c_char) -> bool {
    let days = t.div_euclid(86400);
    let secs = t.rem_euclid(86400);
    let (y, m, d) = civil_from_days(days);
    let Ok(year) = c_int::try_from(y - 1900) else { return false };
    *out = tm {
        tm_sec: (secs % 60) as c_int,
        tm_min: (secs / 60 % 60) as c_int,
        tm_hour: (secs / 3600) as c_int,
        tm_mday: d as c_int,
        tm_mon: (m - 1) as c_int,
        tm_year: year,
        tm_wday: (days + 4).rem_euclid(7) as c_int,
        tm_yday: (days - days_from_civil(y, 1, 1)) as c_int,
        tm_isdst: 0,
        tm_gmtoff: offset as c_long,
        tm_zone: zone,
    };
    true
}

/// The local offset from UTC in seconds.
fn offset() -> i64 {
    rt::config_get(abi::config::TZ_OFFSET) * 60
}

static ZONE: Global<[u8; 8]> = Global::new([0; 8]);
static UTC: &[u8] = b"UTC\0";

/// "UTC" or "+0700".
fn zone_name(off: i64) -> *const c_char {
    if off == 0 {
        return UTC.as_ptr() as *const c_char;
    }
    let z = ZONE.get();
    let a = off.unsigned_abs() / 60;
    let s = alloc::format!("{}{:02}{:02}\0", if off < 0 { '-' } else { '+' }, a / 60, a % 60);
    z[..s.len()].copy_from_slice(s.as_bytes());
    z.as_ptr() as *const c_char
}

// ---- C functions ----------------------------------------------------------------------------

#[unsafe(no_mangle)]
pub unsafe extern "C" fn time(t: *mut time_t) -> time_t {
    let now = (rt::time::now_ms() / 1000) as time_t;
    if !t.is_null() {
        unsafe { *t = now };
    }
    now
}

/// Processor time used, in microseconds (`CLOCKS_PER_SEC` is 1000000).
#[unsafe(no_mangle)]
pub extern "C" fn clock() -> c_long {
    let me = rt::proc::getpid();
    rt::proc::ps().into_iter().find(|p| p.pid == me).map_or(-1, |p| (p.cpu_ms * 1000) as c_long)
}

#[unsafe(no_mangle)]
pub extern "C" fn difftime(a: time_t, b: time_t) -> f64 {
    a as f64 - b as f64
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gmtime_r(t: *const time_t, out: *mut tm) -> *mut tm {
    if t.is_null() || out.is_null() || !breakdown(unsafe { *t }, unsafe { &mut *out }, 0, UTC.as_ptr() as *const c_char) {
        set_errno(EOVERFLOW);
        return null_mut();
    }
    out
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn localtime_r(t: *const time_t, out: *mut tm) -> *mut tm {
    let off = offset();
    if t.is_null() || out.is_null() {
        set_errno(EINVAL);
        return null_mut();
    }
    let Some(local) = unsafe { *t }.checked_add(off) else {
        set_errno(EOVERFLOW);
        return null_mut();
    };
    if !breakdown(local, unsafe { &mut *out }, off, zone_name(off)) {
        set_errno(EOVERFLOW);
        return null_mut();
    }
    out
}

static TM: Global<tm> = Global::new(EMPTY_TM);

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gmtime(t: *const time_t) -> *mut tm {
    unsafe { gmtime_r(t, TM.get()) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn localtime(t: *const time_t) -> *mut tm {
    unsafe { localtime_r(t, TM.get()) }
}

/// Seconds since 1970 of broken-down time `m` (fields may be out of range).
fn seconds_of(m: &tm) -> i64 {
    let mon = m.tm_mon as i64;
    let y = m.tm_year as i64 + 1900 + mon.div_euclid(12);
    let days = days_from_civil(y, mon.rem_euclid(12) + 1, 1) + m.tm_mday as i64 - 1;
    days * 86400 + m.tm_hour as i64 * 3600 + m.tm_min as i64 * 60 + m.tm_sec as i64
}

/// Local broken-down time to seconds; normalizes `*m`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mktime(m: *mut tm) -> time_t {
    if m.is_null() {
        set_errno(EINVAL);
        return -1;
    }
    let t = seconds_of(unsafe { &*m }) - offset();
    if unsafe { localtime_r(&t, m) }.is_null() {
        return -1;
    }
    t
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timegm(m: *mut tm) -> time_t {
    if m.is_null() {
        set_errno(EINVAL);
        return -1;
    }
    let t = seconds_of(unsafe { &*m });
    if unsafe { gmtime_r(&t, m) }.is_null() {
        return -1;
    }
    t
}

const DAYS: [&[u8]; 7] = [b"Sunday", b"Monday", b"Tuesday", b"Wednesday", b"Thursday", b"Friday", b"Saturday"];
const MONTHS: [&[u8]; 12] =
    [b"January", b"February", b"March", b"April", b"May", b"June", b"July", b"August", b"September", b"October", b"November", b"December"];

fn name<'a>(list: &[&'a [u8]], i: c_int) -> &'a [u8] {
    usize::try_from(i).ok().and_then(|i| list.get(i)).copied().unwrap_or(b"?")
}

static ASCTIME: Global<[u8; 64]> = Global::new([0; 64]);

#[unsafe(no_mangle)]
pub unsafe extern "C" fn asctime_r(m: *const tm, buf: *mut c_char) -> *mut c_char {
    if m.is_null() || buf.is_null() {
        set_errno(EINVAL);
        return null_mut();
    }
    let m = unsafe { &*m };
    let d = name(&DAYS, m.tm_wday);
    let mo = name(&MONTHS, m.tm_mon);
    let s = alloc::format!(
        "{} {}{:3} {:02}:{:02}:{:02} {}\n\0",
        core::str::from_utf8(&d[..3.min(d.len())]).unwrap_or("?"),
        core::str::from_utf8(&mo[..3.min(mo.len())]).unwrap_or("?"),
        m.tm_mday,
        m.tm_hour,
        m.tm_min,
        m.tm_sec,
        m.tm_year as i64 + 1900
    );
    // The standard's buffer is 26 bytes; years past 9999 need more.
    let n = s.len().min(64);
    unsafe { core::ptr::copy_nonoverlapping(s.as_ptr(), buf as *mut u8, n) };
    buf
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn asctime(m: *const tm) -> *mut c_char {
    unsafe { asctime_r(m, ASCTIME.get().as_mut_ptr() as *mut c_char) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ctime(t: *const time_t) -> *mut c_char {
    let m = unsafe { localtime(t) };
    if m.is_null() { null_mut() } else { unsafe { asctime(m) } }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ctime_r(t: *const time_t, buf: *mut c_char) -> *mut c_char {
    let mut m = EMPTY_TM;
    if unsafe { localtime_r(t, &mut m) }.is_null() { null_mut() } else { unsafe { asctime_r(&m, buf) } }
}

/// ISO 8601 week-based year and week of `m`.
fn iso_week(m: &tm) -> (i64, i64) {
    let y = m.tm_year as i64 + 1900;
    let wd = (m.tm_wday as i64 + 6) % 7 + 1; // Monday = 1
    let week = (m.tm_yday as i64 - wd + 10) / 7;
    let weeks = |y: i64| {
        let p = |y: i64| (y + y.div_euclid(4) - y.div_euclid(100) + y.div_euclid(400)).rem_euclid(7);
        if p(y) == 4 || p(y - 1) == 3 { 53 } else { 52 }
    };
    if week < 1 {
        (y - 1, weeks(y - 1))
    } else if week > weeks(y) {
        (y + 1, 1)
    } else {
        (y, week)
    }
}

fn strftime_into(out: &mut alloc::vec::Vec<u8>, f: &[u8], m: &tm) {
    use core::fmt::Write;
    let mut s = alloc::string::String::new();
    let mut i = 0;
    let year = m.tm_year as i64 + 1900;
    while i < f.len() {
        if f[i] != b'%' || i + 1 >= f.len() {
            out.push(f[i]);
            i += 1;
            continue;
        }
        i += 1;
        // E and O modifiers change nothing in the "C" locale.
        if matches!(f[i], b'E' | b'O') && i + 1 < f.len() {
            i += 1;
        }
        s.clear();
        let h12 = if m.tm_hour % 12 == 0 { 12 } else { m.tm_hour % 12 };
        let _ = match f[i] {
            b'a' => write!(s, "{}", core::str::from_utf8(&name(&DAYS, m.tm_wday)[..3]).unwrap_or("?")),
            b'A' => write!(s, "{}", core::str::from_utf8(name(&DAYS, m.tm_wday)).unwrap_or("?")),
            b'b' | b'h' => write!(s, "{}", core::str::from_utf8(&name(&MONTHS, m.tm_mon)[..3]).unwrap_or("?")),
            b'B' => write!(s, "{}", core::str::from_utf8(name(&MONTHS, m.tm_mon)).unwrap_or("?")),
            b'c' => {
                strftime_into(out, b"%a %b %e %H:%M:%S %Y", m);
                Ok(())
            }
            b'C' => write!(s, "{:02}", year.div_euclid(100)),
            b'd' => write!(s, "{:02}", m.tm_mday),
            b'D' | b'x' => {
                strftime_into(out, b"%m/%d/%y", m);
                Ok(())
            }
            b'e' => write!(s, "{:2}", m.tm_mday),
            b'F' => write!(s, "{}-{:02}-{:02}", year, m.tm_mon + 1, m.tm_mday),
            b'g' => write!(s, "{:02}", iso_week(m).0.rem_euclid(100)),
            b'G' => write!(s, "{}", iso_week(m).0),
            b'H' => write!(s, "{:02}", m.tm_hour),
            b'I' => write!(s, "{:02}", h12),
            b'j' => write!(s, "{:03}", m.tm_yday + 1),
            b'm' => write!(s, "{:02}", m.tm_mon + 1),
            b'M' => write!(s, "{:02}", m.tm_min),
            b'n' => writeln!(s),
            b'p' => write!(s, "{}", if m.tm_hour < 12 { "AM" } else { "PM" }),
            b'r' => write!(s, "{:02}:{:02}:{:02} {}", h12, m.tm_min, m.tm_sec, if m.tm_hour < 12 { "AM" } else { "PM" }),
            b'R' => write!(s, "{:02}:{:02}", m.tm_hour, m.tm_min),
            b's' => write!(s, "{}", seconds_of(m) - m.tm_gmtoff),
            b'S' => write!(s, "{:02}", m.tm_sec),
            b't' => write!(s, "\t"),
            b'T' | b'X' => write!(s, "{:02}:{:02}:{:02}", m.tm_hour, m.tm_min, m.tm_sec),
            b'u' => write!(s, "{}", (m.tm_wday + 6) % 7 + 1),
            b'U' => write!(s, "{:02}", (m.tm_yday + 7 - m.tm_wday) / 7),
            b'V' => write!(s, "{:02}", iso_week(m).1),
            b'w' => write!(s, "{}", m.tm_wday),
            b'W' => write!(s, "{:02}", (m.tm_yday + 7 - (m.tm_wday + 6) % 7) / 7),
            b'y' => write!(s, "{:02}", year.rem_euclid(100)),
            b'Y' => write!(s, "{}", year),
            b'z' => {
                let o = m.tm_gmtoff;
                let a = o.unsigned_abs() / 60;
                write!(s, "{}{:02}{:02}", if o < 0 { '-' } else { '+' }, a / 60, a % 60)
            }
            b'Z' => write!(
                s,
                "{}",
                core::str::from_utf8(unsafe { cstr(if m.tm_zone.is_null() { UTC.as_ptr() as *const c_char } else { m.tm_zone }) }).unwrap_or("")
            ),
            b'%' => write!(s, "%"),
            other => {
                // Unknown: keep it as it is.
                out.push(b'%');
                out.push(other);
                Ok(())
            }
        };
        out.extend_from_slice(s.as_bytes());
        i += 1;
    }
}

/// The formatted time; 0 (and the buffer contents undefined) if it does
/// not fit in `max` bytes with its NUL.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn strftime(buf: *mut c_char, max: usize, fmt: *const c_char, m: *const tm) -> usize {
    if fmt.is_null() || m.is_null() {
        return 0;
    }
    let mut out = alloc::vec::Vec::new();
    strftime_into(&mut out, unsafe { cstr(fmt) }, unsafe { &*m });
    if out.len() + 1 > max || buf.is_null() {
        return 0;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(out.as_ptr(), buf as *mut u8, out.len());
        *buf.add(out.len()) = 0;
    }
    out.len()
}

#[unsafe(no_mangle)]
pub extern "C" fn tzset() {}

#[unsafe(no_mangle)]
pub static mut daylight: c_int = 0;
#[unsafe(no_mangle)]
pub static mut timezone: c_long = 0;

// ---- clocks ------------------------------------------------------------------------------------

const CLOCK_REALTIME: c_int = 0;
const CLOCK_MONOTONIC: c_int = 1;
const CLOCK_PROCESS_CPUTIME_ID: c_int = 2;
const CLOCK_THREAD_CPUTIME_ID: c_int = 3;
const CLOCK_MONOTONIC_RAW: c_int = 4;
const CLOCK_BOOTTIME: c_int = 7;

#[unsafe(no_mangle)]
pub unsafe extern "C" fn clock_gettime(id: c_int, ts: *mut timespec) -> c_int {
    let ns: i128 = match id {
        CLOCK_REALTIME => rt::time::now_ms() as i128 * 1_000_000,
        CLOCK_MONOTONIC | CLOCK_MONOTONIC_RAW | CLOCK_BOOTTIME => rt::time::uptime_ns() as i128,
        CLOCK_PROCESS_CPUTIME_ID | CLOCK_THREAD_CPUTIME_ID => clock() as i128 * 1000,
        _ => {
            set_errno(EINVAL);
            return -1;
        }
    };
    if ts.is_null() {
        set_errno(crate::EFAULT);
        return -1;
    }
    unsafe { *ts = timespec { tv_sec: (ns / 1_000_000_000) as i64, tv_nsec: (ns % 1_000_000_000) as c_long } };
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn clock_getres(id: c_int, ts: *mut timespec) -> c_int {
    let ns = match id {
        CLOCK_REALTIME | CLOCK_PROCESS_CPUTIME_ID | CLOCK_THREAD_CPUTIME_ID => 1_000_000,
        CLOCK_MONOTONIC | CLOCK_MONOTONIC_RAW | CLOCK_BOOTTIME => 1,
        _ => {
            set_errno(EINVAL);
            return -1;
        }
    };
    if !ts.is_null() {
        unsafe { *ts = timespec { tv_sec: 0, tv_nsec: ns } };
    }
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nanosleep(req: *const timespec, rem: *mut timespec) -> c_int {
    if req.is_null() {
        set_errno(crate::EFAULT);
        return -1;
    }
    let r = unsafe { *req };
    if r.tv_sec < 0 || !(0..1_000_000_000).contains(&r.tv_nsec) {
        set_errno(EINVAL);
        return -1;
    }
    let ms = (r.tv_sec as u64).saturating_mul(1000).saturating_add((r.tv_nsec as u64).div_ceil(1_000_000));
    let start = rt::time::uptime_ns();
    if crate::unistd::sleep_ms(ms) {
        return 0;
    }
    if !rem.is_null() {
        let left = (ms as u128 * 1_000_000).saturating_sub((rt::time::uptime_ns() - start) as u128);
        unsafe { *rem = timespec { tv_sec: (left / 1_000_000_000) as i64, tv_nsec: (left % 1_000_000_000) as c_long } };
    }
    set_errno(abi::err::EINTR as c_int);
    -1
}

#[repr(C)]
pub struct timeval {
    tv_sec: i64,
    tv_usec: c_long,
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gettimeofday(tv: *mut timeval, _tz: *mut core::ffi::c_void) -> c_int {
    if !tv.is_null() {
        let ms = rt::time::now_ms() as i64;
        unsafe { *tv = timeval { tv_sec: ms / 1000, tv_usec: (ms % 1000 * 1000) as c_long } };
    }
    0
}
