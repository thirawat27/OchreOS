//! The `printf` family (C11 7.21.6.1, with the POSIX `%n$`-free subset):
//! flags `-+ #0'`, width and precision (also `*`), lengths `hh h l ll j z t
//! L q`, conversions `d i u o x X c s p n f F e E g G a A %`.
//!
//! Output is formatted into memory first and then handed to the stream,
//! buffer or descriptor in one piece. Floating-point conversions are exact
//! (Rust's formatter prints the exact decimal value, rounded to nearest-even
//! at the requested precision). An unknown conversion is printed as it is.

use alloc::vec::Vec;
use core::ffi::{VaList, c_char, c_int, c_long, c_longlong, c_uint, c_ulong, c_ulonglong, c_void};
use core::fmt::Write;

use crate::stdio::{FILE, put_stream, stdout};
use crate::{EINVAL, cstr, set_errno};

const EOVERFLOW: c_int = 75;

#[derive(Default, Clone, Copy)]
struct Spec {
    left: bool,
    plus: bool,
    space: bool,
    alt: bool,
    zero: bool,
    width: usize,
    prec: Option<usize>,
}

#[derive(Clone, Copy, PartialEq)]
enum Len {
    None,
    Hh,
    H,
    L,
    Ll,
    J,
    Z,
    T,
    BigL,
}

/// Room for the largest width or precision taken seriously (larger ones
/// are an error rather than a request for gigabytes).
const MAX_FIELD: usize = 1 << 20;

fn pad(out: &mut Vec<u8>, c: u8, n: usize) {
    out.resize(out.len() + n, c);
}

/// Emit `prefix` + `body` in a field: right-aligned with spaces, left-aligned,
/// or with zeros between prefix and body.
fn field(out: &mut Vec<u8>, s: &Spec, prefix: &[u8], body: &[u8], zero_ok: bool) {
    let len = prefix.len() + body.len();
    let fill = s.width.saturating_sub(len);
    if s.left {
        out.extend_from_slice(prefix);
        out.extend_from_slice(body);
        pad(out, b' ', fill);
    } else if s.zero && zero_ok {
        out.extend_from_slice(prefix);
        pad(out, b'0', fill);
        out.extend_from_slice(body);
    } else {
        pad(out, b' ', fill);
        out.extend_from_slice(prefix);
        out.extend_from_slice(body);
    }
}

fn digits(mut v: u64, base: u64, upper: bool) -> Vec<u8> {
    let set: &[u8] = if upper { b"0123456789ABCDEF" } else { b"0123456789abcdef" };
    let mut d = Vec::new();
    while v > 0 {
        d.push(set[(v % base) as usize]);
        v /= base;
    }
    d.reverse();
    d
}

fn integer(out: &mut Vec<u8>, s: &Spec, neg: bool, mag: u64, conv: u8) {
    let base = match conv {
        b'o' => 8,
        b'x' | b'X' | b'p' => 16,
        _ => 10,
    };
    let mut body = digits(mag, base, conv == b'X');
    let prec = s.prec.unwrap_or(1);
    if body.len() < prec {
        let mut z = alloc::vec![b'0'; prec - body.len()];
        z.extend_from_slice(&body);
        body = z;
    }
    if conv == b'o' && s.alt && body.first() != Some(&b'0') {
        body.insert(0, b'0');
    }
    let prefix: &[u8] = match conv {
        b'd' | b'i' if neg => b"-",
        b'd' | b'i' if s.plus => b"+",
        b'd' | b'i' if s.space => b" ",
        b'x' if s.alt && mag != 0 => b"0x",
        b'X' if s.alt && mag != 0 => b"0X",
        b'p' => b"0x",
        _ => b"",
    };
    field(out, s, prefix, &body, s.prec.is_none());
}

// ---- floating point --------------------------------------------------------------------

/// Exponent of `{:e}` output ("1.5e-7" -> -7) and the mantissa text.
fn split_exp(t: &str) -> (&str, i32) {
    match t.split_once('e') {
        Some((m, e)) => (m, e.parse().unwrap_or(0)),
        None => (t, 0),
    }
}

fn exp_form(v: f64, prec: usize, alt: bool, upper: bool) -> Vec<u8> {
    let mut t = alloc::string::String::new();
    let _ = write!(t, "{:.*e}", prec, v);
    let (m, e) = split_exp(&t);
    let mut o: Vec<u8> = m.as_bytes().to_vec();
    if alt && prec == 0 {
        o.push(b'.');
    }
    o.push(if upper { b'E' } else { b'e' });
    o.push(if e < 0 { b'-' } else { b'+' });
    // At least two exponent digits.
    let ed = digits(e.unsigned_abs() as u64, 10, false);
    pad(&mut o, b'0', 2usize.saturating_sub(ed.len()));
    o.extend_from_slice(&ed);
    o
}

fn fixed_form(v: f64, prec: usize, alt: bool) -> Vec<u8> {
    let mut t = alloc::string::String::new();
    let _ = write!(t, "{:.*}", prec, v);
    let mut o = t.into_bytes();
    if alt && prec == 0 {
        o.push(b'.');
    }
    o
}

/// Remove trailing zeros of the fraction (and a bare '.') for `%g`.
fn strip_zeros(o: &mut Vec<u8>) {
    let end = o.iter().position(|&b| b == b'e' || b == b'E').unwrap_or(o.len());
    if !o[..end].contains(&b'.') {
        return;
    }
    let mut cut = end;
    while cut > 0 && o[cut - 1] == b'0' {
        cut -= 1;
    }
    if cut > 0 && o[cut - 1] == b'.' {
        cut -= 1;
    }
    o.drain(cut..end);
}

fn hex_form(v: f64, prec: Option<usize>, upper: bool) -> Vec<u8> {
    let bits = v.to_bits();
    let (mut e, mut m) = (((bits >> 52) & 0x7ff) as i32, bits & ((1 << 52) - 1));
    let mut lead = 1u64;
    if e == 0 {
        if m == 0 {
            lead = 0;
            e = 0;
        } else {
            // Subnormal: printed as 0x0.xxxp-1022.
            lead = 0;
            e = -1022;
        }
    } else {
        e -= 1023;
    }
    // 13 hex digits of fraction; round to `prec` digits (to nearest, ties to even).
    let mut frac_digits = 13usize;
    if let Some(p) = prec.filter(|&p| p < 13) {
        let drop = (13 - p) * 4;
        let full = (lead << 52) | m;
        let half = 1u64 << (drop - 1);
        let rem = full & ((1u64 << drop) - 1);
        let mut kept = full >> drop;
        if rem > half || (rem == half && kept & 1 == 1) {
            kept += 1;
        }
        lead = kept >> (p * 4);
        m = kept & ((1u64 << (p * 4)) - 1);
        if p == 0 {
            m = 0;
        }
        frac_digits = p;
        if lead >= 2 {
            lead = 1;
            e += 1;
            m >>= 1;
        }
    }
    let set: &[u8] = if upper { b"0123456789ABCDEF" } else { b"0123456789abcdef" };
    let mut o = Vec::new();
    o.extend_from_slice(if upper { b"0X" } else { b"0x" });
    o.push(set[lead as usize]);
    let mut fr: Vec<u8> = (0..frac_digits).rev().map(|i| set[((m >> (i * 4)) & 0xf) as usize]).collect();
    if prec.is_none() {
        while fr.last() == Some(&b'0') {
            fr.pop();
        }
    } else if let Some(p) = prec {
        fr.resize(p, b'0');
    }
    if !fr.is_empty() {
        o.push(b'.');
        o.extend_from_slice(&fr);
    }
    o.push(if upper { b'P' } else { b'p' });
    o.push(if e < 0 { b'-' } else { b'+' });
    o.extend_from_slice(&if e == 0 { alloc::vec![b'0'] } else { digits(e.unsigned_abs() as u64, 10, false) });
    o
}

fn float(out: &mut Vec<u8>, s: &Spec, v: f64, conv: u8) {
    let upper = conv.is_ascii_uppercase();
    let neg = v.is_sign_negative();
    let a = v.abs();
    let prefix: &[u8] = if neg {
        b"-"
    } else if s.plus {
        b"+"
    } else if s.space {
        b" "
    } else {
        b""
    };
    if !a.is_finite() {
        let body: &[u8] = match (a.is_nan(), upper) {
            (true, false) => b"nan",
            (true, true) => b"NAN",
            (false, false) => b"inf",
            (false, true) => b"INF",
        };
        field(out, s, prefix, body, false);
        return;
    }
    let body = match conv.to_ascii_lowercase() {
        b'f' => fixed_form(a, s.prec.unwrap_or(6), s.alt),
        b'e' => exp_form(a, s.prec.unwrap_or(6), s.alt, upper),
        b'a' => hex_form(a, s.prec, upper),
        _ => {
            let p = match s.prec.unwrap_or(6) {
                0 => 1,
                p => p,
            };
            let probe = exp_form(a, p - 1, false, false);
            let x = split_exp(core::str::from_utf8(&probe).unwrap_or("0e0")).1;
            let mut o =
                if (x as i64) < p as i64 && x >= -4 { fixed_form(a, (p as i64 - 1 - x as i64) as usize, s.alt) } else { exp_form(a, p - 1, s.alt, upper) };
            if !s.alt {
                strip_zeros(&mut o);
            }
            o
        }
    };
    field(out, s, prefix, &body, true);
}

// ---- long double ----------------------------------------------------------------------------
//
// `va_arg` of `long double` is done by hand from the ABI's rules: x86-64
// passes the 80-bit value in memory, AArch64 a 128-bit value in a vector
// register (or on the stack).

#[cfg(target_arch = "x86_64")]
unsafe fn long_double(ap: &mut VaList) -> f64 {
    #[repr(C)]
    struct Raw {
        gp_offset: u32,
        fp_offset: u32,
        overflow: usize,
        save: usize,
    }
    let r = unsafe { &mut *(ap as *mut VaList as *mut Raw) };
    let at = (r.overflow + 15) & !15;
    r.overflow = at + 16;
    let b = unsafe { core::ptr::read_unaligned(at as *const [u8; 16]) };
    crate::math::x87_to_f64(u64::from_le_bytes(b[..8].try_into().unwrap()), u16::from_le_bytes([b[8], b[9]]))
}

#[cfg(target_arch = "aarch64")]
unsafe fn long_double(ap: &mut VaList) -> f64 {
    #[repr(C)]
    struct Raw {
        stack: usize,
        gr_top: usize,
        vr_top: usize,
        gr_offs: i32,
        vr_offs: i32,
    }
    let r = unsafe { &mut *(ap as *mut VaList as *mut Raw) };
    let at = if r.vr_offs <= -16 {
        let a = (r.vr_top as isize + r.vr_offs as isize) as usize;
        r.vr_offs += 16;
        a
    } else {
        r.vr_offs = 0.max(r.vr_offs);
        let a = (r.stack + 15) & !15;
        r.stack = a + 16;
        a
    };
    crate::math::f128_to_f64(unsafe { core::ptr::read_unaligned(at as *const u128) })
}

// ---- the engine -------------------------------------------------------------------------------

/// Format `fmt` with the arguments in `ap`; `Err(errno)` on a bad format.
pub(crate) unsafe fn render(fmt: *const c_char, ap: &mut VaList) -> Result<Vec<u8>, c_int> {
    if fmt.is_null() {
        return Err(EINVAL);
    }
    let f = unsafe { cstr(fmt) };
    let mut out = Vec::new();
    let mut i = 0;
    while i < f.len() {
        let c = f[i];
        if c != b'%' {
            let next = f[i..].iter().position(|&b| b == b'%').map_or(f.len(), |k| i + k);
            out.extend_from_slice(&f[i..next]);
            i = next;
            continue;
        }
        let start = i;
        i += 1;
        let mut s = Spec::default();
        while i < f.len() {
            match f[i] {
                b'-' => s.left = true,
                b'+' => s.plus = true,
                b' ' => s.space = true,
                b'#' => s.alt = true,
                b'0' => s.zero = true,
                b'\'' => {}
                _ => break,
            }
            i += 1;
        }
        if f.get(i) == Some(&b'*') {
            let w = unsafe { ap.next_arg::<c_int>() };
            if w < 0 {
                s.left = true;
            }
            s.width = w.unsigned_abs() as usize;
            i += 1;
        } else {
            while i < f.len() && f[i].is_ascii_digit() {
                s.width = s.width.saturating_mul(10).saturating_add((f[i] - b'0') as usize);
                i += 1;
            }
        }
        if f.get(i) == Some(&b'.') {
            i += 1;
            if f.get(i) == Some(&b'*') {
                let p = unsafe { ap.next_arg::<c_int>() };
                s.prec = if p < 0 { None } else { Some(p as usize) };
                i += 1;
            } else {
                let mut p = 0usize;
                while i < f.len() && f[i].is_ascii_digit() {
                    p = p.saturating_mul(10).saturating_add((f[i] - b'0') as usize);
                    i += 1;
                }
                s.prec = Some(p);
            }
        }
        if s.width > MAX_FIELD || s.prec.is_some_and(|p| p > MAX_FIELD) {
            return Err(EOVERFLOW);
        }
        let len = match (f.get(i), f.get(i + 1)) {
            (Some(b'h'), Some(b'h')) => {
                i += 2;
                Len::Hh
            }
            (Some(b'l'), Some(b'l')) => {
                i += 2;
                Len::Ll
            }
            (Some(b'h'), _) => {
                i += 1;
                Len::H
            }
            (Some(b'l'), _) => {
                i += 1;
                Len::L
            }
            (Some(b'q'), _) => {
                i += 1;
                Len::Ll
            }
            (Some(b'j'), _) => {
                i += 1;
                Len::J
            }
            (Some(b'z'), _) => {
                i += 1;
                Len::Z
            }
            (Some(b't'), _) => {
                i += 1;
                Len::T
            }
            (Some(b'L'), _) => {
                i += 1;
                Len::BigL
            }
            _ => Len::None,
        };
        let Some(&conv) = f.get(i) else {
            // A lone '%' at the end.
            out.extend_from_slice(&f[start..]);
            break;
        };
        i += 1;
        match conv {
            b'%' => out.push(b'%'),
            b'd' | b'i' => {
                let v: i64 = unsafe {
                    match len {
                        Len::Hh => ap.next_arg::<c_int>() as i8 as i64,
                        Len::H => ap.next_arg::<c_int>() as i16 as i64,
                        Len::L => ap.next_arg::<c_long>(),
                        Len::Ll | Len::J => ap.next_arg::<c_longlong>(),
                        Len::Z | Len::T => ap.next_arg::<isize>() as i64,
                        _ => ap.next_arg::<c_int>() as i64,
                    }
                };
                integer(&mut out, &s, v < 0, v.unsigned_abs(), conv);
            }
            b'u' | b'o' | b'x' | b'X' => {
                let v: u64 = unsafe {
                    match len {
                        Len::Hh => ap.next_arg::<c_uint>() as u8 as u64,
                        Len::H => ap.next_arg::<c_uint>() as u16 as u64,
                        Len::L => ap.next_arg::<c_ulong>(),
                        Len::Ll | Len::J => ap.next_arg::<c_ulonglong>(),
                        Len::Z | Len::T => ap.next_arg::<usize>() as u64,
                        _ => ap.next_arg::<c_uint>() as u64,
                    }
                };
                integer(&mut out, &s, false, v, conv);
            }
            b'p' => {
                let v = unsafe { ap.next_arg::<*const c_void>() } as u64;
                let s2 = Spec { alt: false, prec: s.prec, ..s };
                integer(&mut out, &s2, false, v, b'p');
            }
            b'c' => {
                let mut b = [0u8; 4];
                let body: &[u8] = if len == Len::L {
                    let w = unsafe { ap.next_arg::<c_uint>() };
                    char::from_u32(w).unwrap_or('\u{fffd}').encode_utf8(&mut b).as_bytes()
                } else {
                    b[0] = unsafe { ap.next_arg::<c_int>() } as u8;
                    &b[..1]
                };
                field(&mut out, &s, b"", body, false);
            }
            b's' => {
                let p = unsafe { ap.next_arg::<*const c_char>() };
                if len == Len::L {
                    // wchar_t strings: UTF-32 code points, printed as UTF-8.
                    let mut v = Vec::new();
                    if !p.is_null() {
                        let w = p as *const u32;
                        let mut k = 0;
                        loop {
                            let c = unsafe { *w.add(k) };
                            if c == 0 {
                                break;
                            }
                            let mut b = [0u8; 4];
                            let e = char::from_u32(c).unwrap_or('\u{fffd}').encode_utf8(&mut b);
                            if s.prec.is_some_and(|pr| v.len() + e.len() > pr) {
                                break;
                            }
                            v.extend_from_slice(e.as_bytes());
                            k += 1;
                        }
                    }
                    field(&mut out, &s, b"", &v, false);
                } else {
                    let body: &[u8] = if p.is_null() {
                        b"(null)"
                    } else {
                        let n = unsafe { crate::string::strnlen(p, s.prec.unwrap_or(usize::MAX)) };
                        unsafe { core::slice::from_raw_parts(p as *const u8, n) }
                    };
                    let body = match s.prec {
                        Some(pr) if p.is_null() => &body[..pr.min(body.len())],
                        _ => body,
                    };
                    field(&mut out, &s, b"", body, false);
                }
            }
            b'n' => {
                let n = out.len();
                unsafe {
                    let p = ap.next_arg::<*mut c_void>();
                    if !p.is_null() {
                        match len {
                            Len::Hh => *(p as *mut i8) = n as i8,
                            Len::H => *(p as *mut i16) = n as i16,
                            Len::L | Len::Ll | Len::J | Len::Z | Len::T => *(p as *mut i64) = n as i64,
                            _ => *(p as *mut c_int) = n as c_int,
                        }
                    }
                }
            }
            b'f' | b'F' | b'e' | b'E' | b'g' | b'G' | b'a' | b'A' => {
                let v = if len == Len::BigL { unsafe { long_double(ap) } } else { unsafe { ap.next_arg::<f64>() } };
                float(&mut out, &s, v, conv);
            }
            _ => out.extend_from_slice(&f[start..i]),
        }
        if out.len() > c_int::MAX as usize {
            return Err(EOVERFLOW);
        }
    }
    Ok(out)
}

fn count(n: usize) -> c_int {
    if n > c_int::MAX as usize {
        set_errno(EOVERFLOW);
        return -1;
    }
    n as c_int
}

macro_rules! try_render {
    ($fmt:expr, $ap:expr) => {
        match unsafe { render($fmt, $ap) } {
            Ok(v) => v,
            Err(e) => {
                set_errno(e);
                return -1;
            }
        }
    };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vfprintf(f: *mut FILE, fmt: *const c_char, mut ap: VaList) -> c_int {
    let v = try_render!(fmt, &mut ap);
    if put_stream(f, &v) { count(v.len()) } else { -1 }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fprintf(f: *mut FILE, fmt: *const c_char, args: ...) -> c_int {
    unsafe { vfprintf(f, fmt, args) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vprintf(fmt: *const c_char, ap: VaList) -> c_int {
    unsafe { vfprintf(stdout, fmt, ap) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn printf(fmt: *const c_char, args: ...) -> c_int {
    unsafe { vfprintf(stdout, fmt, args) }
}

/// `n` = 0 writes nothing (`buf` may be NULL); the result is the length the
/// whole output would have.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vsnprintf(buf: *mut c_char, n: usize, fmt: *const c_char, mut ap: VaList) -> c_int {
    let v = try_render!(fmt, &mut ap);
    if n > 0 && !buf.is_null() {
        let k = v.len().min(n - 1);
        unsafe {
            core::ptr::copy_nonoverlapping(v.as_ptr(), buf as *mut u8, k);
            *buf.add(k) = 0;
        }
    }
    count(v.len())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn snprintf(buf: *mut c_char, n: usize, fmt: *const c_char, args: ...) -> c_int {
    unsafe { vsnprintf(buf, n, fmt, args) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vsprintf(buf: *mut c_char, fmt: *const c_char, ap: VaList) -> c_int {
    unsafe { vsnprintf(buf, usize::MAX, fmt, ap) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn sprintf(buf: *mut c_char, fmt: *const c_char, args: ...) -> c_int {
    unsafe { vsnprintf(buf, usize::MAX, fmt, args) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vasprintf(out: *mut *mut c_char, fmt: *const c_char, mut ap: VaList) -> c_int {
    let v = try_render!(fmt, &mut ap);
    let p = unsafe { crate::stdlib::malloc(v.len() + 1) } as *mut c_char;
    if p.is_null() {
        return -1;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(v.as_ptr(), p as *mut u8, v.len());
        *p.add(v.len()) = 0;
        *out = p;
    }
    count(v.len())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn asprintf(out: *mut *mut c_char, fmt: *const c_char, args: ...) -> c_int {
    unsafe { vasprintf(out, fmt, args) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vdprintf(fd: c_int, fmt: *const c_char, mut ap: VaList) -> c_int {
    let v = try_render!(fmt, &mut ap);
    let mut done = 0;
    while done < v.len() {
        let r = unsafe { crate::unistd::write(fd, v[done..].as_ptr() as *const c_void, v.len() - done) };
        if r <= 0 {
            return -1;
        }
        done += r as usize;
    }
    count(v.len())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dprintf(fd: c_int, fmt: *const c_char, args: ...) -> c_int {
    unsafe { vdprintf(fd, fmt, args) }
}

// ---- syslog.h ------------------------------------------------------------------------------
//
// Messages go to the kernel log (`dmesg`, the serial port) as
// "ident: message"; the priority only filters through `setlogmask`.

static IDENT: crate::Global<Vec<u8>> = crate::Global::new(Vec::new());
static LOG_MASK: crate::Global<c_int> = crate::Global::new(0xff);

#[unsafe(no_mangle)]
pub unsafe extern "C" fn openlog(ident: *const c_char, _option: c_int, _facility: c_int) {
    *IDENT.get() = unsafe { cstr(ident) }.to_vec();
}

#[unsafe(no_mangle)]
pub extern "C" fn closelog() {
    IDENT.get().clear();
}

#[unsafe(no_mangle)]
pub extern "C" fn setlogmask(mask: c_int) -> c_int {
    let old = *LOG_MASK.get();
    if mask != 0 {
        *LOG_MASK.get() = mask;
    }
    old
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vsyslog(pri: c_int, fmt: *const c_char, mut ap: VaList) {
    if *LOG_MASK.get() & (1 << (pri & 7)) == 0 || fmt.is_null() {
        return;
    }
    // "%m" is the message for errno.
    let err = unsafe { cstr(crate::string::strerror(crate::errno())) };
    let mut f = Vec::new();
    let src = unsafe { cstr(fmt) };
    let mut i = 0;
    while i < src.len() {
        if src[i] == b'%' && src.get(i + 1) == Some(&b'm') {
            f.extend(err.iter().flat_map(|&b| if b == b'%' { alloc::vec![b'%', b'%'] } else { alloc::vec![b] }));
            i += 2;
        } else if src[i] == b'%' && src.get(i + 1) == Some(&b'%') {
            f.extend_from_slice(b"%%");
            i += 2;
        } else {
            f.push(src[i]);
            i += 1;
        }
    }
    f.push(0);
    let Ok(msg) = (unsafe { render(f.as_ptr() as *const c_char, &mut ap) }) else { return };
    let ident = IDENT.get();
    let mut line = if ident.is_empty() { crate::program_name_bytes() } else { ident.clone() };
    line.extend_from_slice(b": ");
    line.extend_from_slice(msg.strip_suffix(b"\n").unwrap_or(&msg));
    rt::log(&alloc::string::String::from_utf8_lossy(&line));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn syslog(pri: c_int, fmt: *const c_char, args: ...) {
    unsafe { vsyslog(pri, fmt, args) }
}
