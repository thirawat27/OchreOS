//! printf and scanf engines for the C runtime shims.
//!
//! Arguments are read from a Windows x64 `va_list`, which is simply a pointer
//! to consecutive 8-byte stack slots (floating point values are passed as
//! their bit patterns in integer slots, larger structs by reference). The
//! variadic entry points in `asm.rs` spill the register arguments so the
//! whole argument list looks like that.

use alloc::string::String;
use alloc::vec::Vec;

/// A Windows x64 `va_list`.
#[derive(Clone, Copy)]
pub struct Va(pub *const u64);

impl Va {
    /// The next 8-byte slot.
    ///
    /// # Safety
    /// The caller must have passed at least as many arguments as are read.
    pub unsafe fn u64(&mut self) -> u64 {
        let v = unsafe { core::ptr::read_unaligned(self.0) };
        self.0 = unsafe { self.0.add(1) };
        v
    }
    /// # Safety
    /// See [`Va::u64`].
    pub unsafe fn f64(&mut self) -> f64 {
        f64::from_bits(unsafe { self.u64() })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Len {
    None,
    Hh,
    H,
    L,
    Ll,
    BigL,
    Z,
    W,
}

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

fn pad(out: &mut Vec<u8>, n: usize, c: u8) {
    out.extend(core::iter::repeat_n(c, n));
}

/// Emit `body` (with an optional sign/prefix) padded to the field width.
fn emit(out: &mut Vec<u8>, s: &Spec, prefix: &[u8], body: &[u8], numeric: bool) {
    let len = prefix.len() + body.len();
    let fill = s.width.saturating_sub(len);
    if s.left {
        out.extend_from_slice(prefix);
        out.extend_from_slice(body);
        pad(out, fill, b' ');
    } else if s.zero && numeric {
        out.extend_from_slice(prefix);
        pad(out, fill, b'0');
        out.extend_from_slice(body);
    } else {
        pad(out, fill, b' ');
        out.extend_from_slice(prefix);
        out.extend_from_slice(body);
    }
}

fn utoa(mut v: u64, base: u64, upper: bool) -> Vec<u8> {
    let digits = if upper { b"0123456789ABCDEF" } else { b"0123456789abcdef" };
    let mut b = Vec::new();
    if v == 0 {
        b.push(b'0');
    }
    while v > 0 {
        b.push(digits[(v % base) as usize]);
        v /= base;
    }
    b.reverse();
    b
}

fn int_conv(out: &mut Vec<u8>, s: &Spec, neg: bool, mag: u64, base: u64, upper: bool, conv: u8) {
    let mut digits = utoa(mag, base, upper);
    if let Some(p) = s.prec {
        if p == 0 && mag == 0 {
            digits.clear();
        }
        while digits.len() < p {
            digits.insert(0, b'0');
        }
    }
    let mut prefix: Vec<u8> = Vec::new();
    if neg {
        prefix.push(b'-');
    } else if matches!(conv, b'd' | b'i') {
        if s.plus {
            prefix.push(b'+');
        } else if s.space {
            prefix.push(b' ');
        }
    }
    if s.alt && mag != 0 {
        match conv {
            b'x' => prefix.extend_from_slice(b"0x"),
            b'X' => prefix.extend_from_slice(b"0X"),
            b'o' if digits.first() != Some(&b'0') => digits.insert(0, b'0'),
            _ => {}
        }
    }
    let mut sp = *s;
    if s.prec.is_some() {
        sp.zero = false;
    }
    emit(out, &sp, &prefix, &digits, true);
}

/// Format `v` like C's %e with `prec` digits: returns (mantissa digits with point, exponent).
fn exp_parts(v: f64, prec: usize) -> (String, i32) {
    let s = alloc::format!("{:.*e}", prec, v);
    match s.split_once('e') {
        Some((m, e)) => (String::from(m), e.parse().unwrap_or(0)),
        None => (s, 0),
    }
}

fn push_exp(b: &mut Vec<u8>, e: i32, upper: bool) {
    b.push(if upper { b'E' } else { b'e' });
    b.push(if e < 0 { b'-' } else { b'+' });
    let a = e.unsigned_abs();
    if a < 10 {
        b.push(b'0');
    }
    b.extend_from_slice(alloc::format!("{}", a).as_bytes());
}

fn strip_zeros(b: &mut Vec<u8>) {
    if b.contains(&b'.') {
        while b.last() == Some(&b'0') {
            b.pop();
        }
        if b.last() == Some(&b'.') {
            b.pop();
        }
    }
}

/// Format a double for %f %e %g %a (and upper-case forms).
fn float_conv(out: &mut Vec<u8>, s: &Spec, v: f64, conv: u8) {
    let upper = conv.is_ascii_uppercase();
    let neg = v.is_sign_negative();
    let a = v.abs();
    let mut prefix: Vec<u8> = Vec::new();
    if neg {
        prefix.push(b'-');
    } else if s.plus {
        prefix.push(b'+');
    } else if s.space {
        prefix.push(b' ');
    }
    if !a.is_finite() {
        let t: &[u8] = match (a.is_nan(), upper) {
            (true, false) => b"nan",
            (true, true) => b"NAN",
            (false, false) => b"inf",
            (false, true) => b"INF",
        };
        let mut sp = *s;
        sp.zero = false;
        emit(out, &sp, &prefix, t, false);
        return;
    }
    let prec = s.prec.unwrap_or(6);
    let mut body: Vec<u8> = Vec::new();
    match conv.to_ascii_lowercase() {
        b'f' => {
            body.extend_from_slice(alloc::format!("{:.*}", prec, a).as_bytes());
            if s.alt && prec == 0 {
                body.push(b'.');
            }
        }
        b'e' => {
            let (m, e) = exp_parts(a, prec);
            body.extend_from_slice(m.as_bytes());
            if s.alt && prec == 0 {
                body.push(b'.');
            }
            push_exp(&mut body, e, upper);
        }
        b'g' => {
            let p = if prec == 0 { 1 } else { prec };
            let (_, x) = exp_parts(a, p - 1);
            if x < -4 || x >= p as i32 {
                let (m, e) = exp_parts(a, p - 1);
                body.extend_from_slice(m.as_bytes());
                if !s.alt {
                    strip_zeros(&mut body);
                }
                push_exp(&mut body, e, upper);
            } else {
                let fp = (p as i32 - 1 - x).max(0) as usize;
                body.extend_from_slice(alloc::format!("{:.*}", fp, a).as_bytes());
                if !s.alt {
                    strip_zeros(&mut body);
                }
            }
        }
        _ => {
            // %a: hexadecimal floating point.
            prefix.extend_from_slice(if upper { b"0X" } else { b"0x" });
            let bits = a.to_bits();
            let mut exp = ((bits >> 52) & 0x7ff) as i32;
            let mut mant = bits & ((1u64 << 52) - 1);
            let lead = if exp == 0 {
                if mant == 0 {
                    exp = 1023; // print 0x0p+0
                    0
                } else {
                    exp = -1022 + 1023;
                    0
                }
            } else {
                1
            };
            let e = exp - 1023;
            let digits = s.prec.unwrap_or(13).min(13);
            if digits < 13 {
                let shift = (13 - digits) * 4;
                let round = (mant >> (shift - 1)) & 1;
                mant >>= shift;
                mant += round;
            }
            body.push(b'0' + lead as u8 + if digits < 13 && mant >> (digits * 4) != 0 { 1 } else { 0 });
            if digits < 13 {
                mant &= (1u64 << (digits * 4)) - 1;
            }
            let mut hex = utoa(mant, 16, upper);
            while hex.len() < digits {
                hex.insert(0, b'0');
            }
            if s.prec.is_none() {
                while hex.last() == Some(&b'0') {
                    hex.pop();
                }
            }
            if !hex.is_empty() || s.alt {
                body.push(b'.');
                body.extend_from_slice(&hex);
            }
            body.push(if upper { b'P' } else { b'p' });
            body.push(if e < 0 { b'-' } else { b'+' });
            body.extend_from_slice(alloc::format!("{}", e.unsigned_abs()).as_bytes());
        }
    }
    emit(out, s, &prefix, &body, true);
}

/// Read a NUL-terminated UTF-16 string as UTF-8, at most `max` units.
unsafe fn wide_arg(p: *const u16, max: Option<usize>) -> Vec<u8> {
    let mut units = Vec::new();
    if p.is_null() {
        return Vec::from(&b"(null)"[..]);
    }
    let mut i = 0;
    while max.is_none_or(|m| i < m) {
        let u = unsafe { *p.add(i) };
        if u == 0 {
            break;
        }
        units.push(u);
        i += 1;
    }
    String::from_utf16_lossy(&units).into_bytes()
}

unsafe fn narrow_arg(p: *const u8, max: Option<usize>) -> Vec<u8> {
    if p.is_null() {
        return Vec::from(&b"(null)"[..]);
    }
    let mut v = Vec::new();
    let mut i = 0;
    while max.is_none_or(|m| i < m) {
        let b = unsafe { *p.add(i) };
        if b == 0 {
            break;
        }
        v.push(b);
        i += 1;
    }
    v
}

fn char_bytes(c: u32) -> Vec<u8> {
    let ch = char::from_u32(c).unwrap_or('\u{fffd}');
    let mut b = [0u8; 4];
    Vec::from(ch.encode_utf8(&mut b).as_bytes())
}

/// Format like printf. `wide` selects the wprintf meaning of %s / %c (wide by
/// default, %hs narrow); otherwise %s is narrow and %ls / %S wide. Output is UTF-8.
///
/// # Safety
/// `va` must hold the arguments the format string describes.
pub unsafe fn format(fmt: &[u8], va: &mut Va, wide: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(fmt.len() + 16);
    let mut i = 0;
    while i < fmt.len() {
        let c = fmt[i];
        i += 1;
        if c != b'%' {
            out.push(c);
            continue;
        }
        let mut s = Spec::default();
        while i < fmt.len() {
            match fmt[i] {
                b'-' => s.left = true,
                b'+' => s.plus = true,
                b' ' => s.space = true,
                b'#' => s.alt = true,
                b'0' => s.zero = true,
                _ => break,
            }
            i += 1;
        }
        if fmt.get(i) == Some(&b'*') {
            i += 1;
            let w = unsafe { va.u64() } as i32;
            if w < 0 {
                s.left = true;
            }
            s.width = w.unsigned_abs() as usize;
        } else {
            while let Some(d @ b'0'..=b'9') = fmt.get(i) {
                s.width = s.width.saturating_mul(10).saturating_add((d - b'0') as usize).min(1 << 20);
                i += 1;
            }
        }
        if fmt.get(i) == Some(&b'.') {
            i += 1;
            if fmt.get(i) == Some(&b'*') {
                i += 1;
                let p = unsafe { va.u64() } as i32;
                s.prec = if p < 0 { None } else { Some(p as usize) };
            } else {
                let mut p = 0usize;
                while let Some(d @ b'0'..=b'9') = fmt.get(i) {
                    p = p.saturating_mul(10).saturating_add((d - b'0') as usize).min(1 << 20);
                    i += 1;
                }
                s.prec = Some(p);
            }
        }
        let mut len = Len::None;
        loop {
            match fmt.get(i) {
                Some(b'h') => {
                    len = if len == Len::H { Len::Hh } else { Len::H };
                }
                Some(b'l') => {
                    len = if len == Len::L { Len::Ll } else { Len::L };
                }
                Some(b'L') => len = Len::BigL,
                Some(b'q') | Some(b'j') => len = Len::Ll,
                Some(b'z') | Some(b't') => len = Len::Z,
                Some(b'w') => len = Len::W,
                Some(b'I') => {
                    if fmt.get(i + 1..i + 3) == Some(b"64") {
                        len = Len::Ll;
                        i += 2;
                    } else if fmt.get(i + 1..i + 3) == Some(b"32") {
                        len = Len::None;
                        i += 2;
                    } else {
                        len = Len::Z;
                    }
                }
                _ => break,
            }
            i += 1;
        }
        let Some(&conv) = fmt.get(i) else { break };
        i += 1;
        match conv {
            b'd' | b'i' => {
                let raw = unsafe { va.u64() };
                let v: i64 = match len {
                    Len::Hh => raw as i8 as i64,
                    Len::H => raw as i16 as i64,
                    Len::Ll | Len::Z => raw as i64,
                    _ => raw as i32 as i64, // long is 32-bit on Windows
                };
                int_conv(&mut out, &s, v < 0, v.unsigned_abs(), 10, false, conv);
            }
            b'u' | b'x' | b'X' | b'o' => {
                let raw = unsafe { va.u64() };
                let v: u64 = match len {
                    Len::Hh => raw as u8 as u64,
                    Len::H => raw as u16 as u64,
                    Len::Ll | Len::Z => raw,
                    _ => raw as u32 as u64,
                };
                let base = match conv {
                    b'o' => 8,
                    b'u' => 10,
                    _ => 16,
                };
                int_conv(&mut out, &s, false, v, base, conv == b'X', conv);
            }
            b'p' => {
                let v = unsafe { va.u64() };
                // msvcrt prints pointers as 16 upper-case hex digits.
                let mut d = utoa(v, 16, true);
                while d.len() < 16 {
                    d.insert(0, b'0');
                }
                emit(&mut out, &s, b"", &d, false);
            }
            b'f' | b'F' | b'e' | b'E' | b'g' | b'G' | b'a' | b'A' => {
                let v = unsafe { va.f64() };
                float_conv(&mut out, &s, v, conv);
            }
            b'c' | b'C' => {
                let raw = unsafe { va.u64() } as u32;
                let is_wide = match conv {
                    b'C' => !wide || len != Len::H,
                    _ => (wide && len != Len::H) || len == Len::L || len == Len::W,
                };
                let b = if is_wide { char_bytes(raw & 0xffff) } else { Vec::from(&[raw as u8][..]) };
                emit(&mut out, &s, b"", &b, false);
            }
            b's' | b'S' => {
                let p = unsafe { va.u64() } as usize;
                let is_wide = match conv {
                    b'S' => !wide || len == Len::L,
                    _ => (wide && len != Len::H) || len == Len::L || len == Len::W,
                };
                let b = if is_wide && !(conv == b'S' && wide && len == Len::H) {
                    unsafe { wide_arg(p as *const u16, s.prec) }
                } else {
                    unsafe { narrow_arg(p as *const u8, s.prec) }
                };
                let mut b = b;
                if let Some(pr) = s.prec {
                    if is_wide && b.len() > pr {
                        // precision counts characters for wide strings converted to UTF-8
                        let st = String::from_utf8_lossy(&b).chars().take(pr).collect::<String>();
                        b = st.into_bytes();
                    }
                }
                let mut sp = s;
                sp.zero = false;
                emit(&mut out, &sp, b"", &b, false);
            }
            b'n' => {
                let p = unsafe { va.u64() } as usize;
                if p != 0 {
                    let n = out.len();
                    unsafe {
                        match len {
                            Len::Hh => *(p as *mut u8) = n as u8,
                            Len::H => *(p as *mut u16) = n as u16,
                            Len::Ll | Len::Z => *(p as *mut u64) = n as u64,
                            _ => *(p as *mut u32) = n as u32,
                        }
                    }
                }
            }
            b'%' => out.push(b'%'),
            other => {
                // Unknown conversion: print it literally.
                out.push(b'%');
                out.push(other);
            }
        }
    }
    out
}

// ---- scanf ------------------------------------------------------------------------------

/// A character source for scanf.
pub trait Input {
    fn get(&mut self) -> Option<u8>;
    fn unget(&mut self, b: u8);
}

/// Input from a byte slice (sscanf).
pub struct SliceInput<'a> {
    pub s: &'a [u8],
    pub pos: usize,
}

impl Input for SliceInput<'_> {
    fn get(&mut self) -> Option<u8> {
        let b = *self.s.get(self.pos)?;
        if b == 0 {
            return None;
        }
        self.pos += 1;
        Some(b)
    }
    fn unget(&mut self, _b: u8) {
        self.pos = self.pos.saturating_sub(1);
    }
}

fn skip_ws(inp: &mut dyn Input, count: &mut usize) {
    while let Some(b) = inp.get() {
        if !b.is_ascii_whitespace() {
            inp.unget(b);
            return;
        }
        *count += 1;
    }
}

/// Collect a token of characters accepted by `ok`, at most `max`.
fn token(inp: &mut dyn Input, max: usize, count: &mut usize, mut ok: impl FnMut(&[u8], u8) -> bool) -> Vec<u8> {
    let mut t = Vec::new();
    while t.len() < max {
        let Some(b) = inp.get() else { break };
        if !ok(&t, b) {
            inp.unget(b);
            break;
        }
        t.push(b);
        *count += 1;
    }
    t
}

fn parse_int(t: &[u8], base: u32) -> Option<(bool, u64)> {
    let mut s = t;
    let mut neg = false;
    if let Some(&c) = s.first() {
        if c == b'-' || c == b'+' {
            neg = c == b'-';
            s = &s[1..];
        }
    }
    let mut base = base;
    if (base == 16 || base == 0) && s.len() >= 2 && s[0] == b'0' && (s[1] | 0x20) == b'x' {
        s = &s[2..];
        base = 16;
    } else if base == 0 && s.len() > 1 && s[0] == b'0' {
        base = 8;
    } else if base == 0 {
        base = 10;
    }
    if s.is_empty() {
        return None;
    }
    let mut v: u64 = 0;
    for &c in s {
        let d = (c as char).to_digit(base)?;
        v = v.wrapping_mul(base as u64).wrapping_add(d as u64);
    }
    Some((neg, v))
}

/// scanf over `inp`. Returns the number of assigned fields, or -1 (EOF) if
/// input ended before the first conversion.
///
/// # Safety
/// `va` must hold valid pointers for every assigning conversion.
pub unsafe fn scan(fmt: &[u8], inp: &mut dyn Input, va: &mut Va, wide: bool) -> i32 {
    let mut assigned = 0;
    let mut count = 0usize;
    let mut i = 0;
    let mut any_input = false;
    while i < fmt.len() {
        let c = fmt[i];
        i += 1;
        if c.is_ascii_whitespace() {
            skip_ws(inp, &mut count);
            continue;
        }
        if c != b'%' {
            match inp.get() {
                Some(b) if b == c => {
                    count += 1;
                    any_input = true;
                    continue;
                }
                Some(b) => {
                    inp.unget(b);
                    break;
                }
                None => {
                    return if any_input || assigned > 0 { assigned } else { -1 };
                }
            }
        }
        let mut suppress = false;
        if fmt.get(i) == Some(&b'*') {
            suppress = true;
            i += 1;
        }
        let mut width = 0usize;
        while let Some(d @ b'0'..=b'9') = fmt.get(i) {
            width = width.saturating_mul(10).saturating_add((d - b'0') as usize);
            i += 1;
        }
        let mut len = Len::None;
        loop {
            match fmt.get(i) {
                Some(b'h') => len = if len == Len::H { Len::Hh } else { Len::H },
                Some(b'l') => len = if len == Len::L { Len::Ll } else { Len::L },
                Some(b'L') | Some(b'q') | Some(b'j') => len = Len::Ll,
                Some(b'z') | Some(b't') => len = Len::Z,
                Some(b'w') => len = Len::W,
                Some(b'I') => {
                    if fmt.get(i + 1..i + 3) == Some(b"64") {
                        len = Len::Ll;
                        i += 2;
                    } else if fmt.get(i + 1..i + 3) == Some(b"32") {
                        i += 2;
                    } else {
                        len = Len::Z;
                    }
                }
                _ => break,
            }
            i += 1;
        }
        let Some(&conv) = fmt.get(i) else { break };
        i += 1;
        let max = if width == 0 { usize::MAX } else { width };
        match conv {
            b'%' => {
                skip_ws(inp, &mut count);
                match inp.get() {
                    Some(b'%') => count += 1,
                    Some(b) => {
                        inp.unget(b);
                        break;
                    }
                    None => break,
                }
            }
            b'd' | b'i' | b'u' | b'x' | b'X' | b'o' | b'p' => {
                skip_ws(inp, &mut count);
                let base = match conv {
                    b'd' | b'u' => 10,
                    b'i' => 0,
                    b'o' => 8,
                    _ => 16,
                };
                let t = token(inp, max, &mut count, |t, b| {
                    (t.is_empty() && (b == b'-' || b == b'+'))
                        || (b as char).is_digit(if base == 0 { 16 } else { base })
                        || ((b | 0x20) == b'x' && (base == 16 || base == 0) && t.last() == Some(&b'0'))
                });
                if t.is_empty() {
                    if assigned == 0 && !any_input {
                        if let Some(b) = inp.get() {
                            inp.unget(b);
                        } else {
                            return -1;
                        }
                    }
                    break;
                }
                any_input = true;
                let Some((neg, mag)) = parse_int(&t, base) else { break };
                let v = if neg { (mag as i64).wrapping_neg() as u64 } else { mag };
                if !suppress {
                    let p = unsafe { va.u64() } as usize;
                    if p != 0 {
                        unsafe {
                            match (len, conv) {
                                (_, b'p') | (Len::Ll, _) | (Len::Z, _) => *(p as *mut u64) = v,
                                (Len::Hh, _) => *(p as *mut u8) = v as u8,
                                (Len::H, _) => *(p as *mut u16) = v as u16,
                                _ => *(p as *mut u32) = v as u32,
                            }
                        }
                    }
                    assigned += 1;
                }
            }
            b'f' | b'e' | b'g' | b'E' | b'G' | b'a' | b'A' | b'F' => {
                skip_ws(inp, &mut count);
                let t = token(inp, max, &mut count, |t, b| {
                    b.is_ascii_digit()
                        || ((b == b'-' || b == b'+') && (t.is_empty() || matches!(t.last(), Some(b'e') | Some(b'E'))))
                        || (b == b'.' && !t.contains(&b'.'))
                        || ((b | 0x20) == b'e' && !t.iter().any(|&c| (c | 0x20) == b'e') && t.iter().any(|c| c.is_ascii_digit()))
                });
                if t.is_empty() {
                    if assigned == 0 && !any_input && inp.get().is_none() {
                        return -1;
                    }
                    break;
                }
                any_input = true;
                let v = super::crt::parse_double(&t).0;
                if !suppress {
                    let p = unsafe { va.u64() } as usize;
                    if p != 0 {
                        unsafe {
                            if len == Len::L || len == Len::Ll {
                                *(p as *mut f64) = v;
                            } else {
                                *(p as *mut f32) = v as f32;
                            }
                        }
                    }
                    assigned += 1;
                }
            }
            b's' | b'S' => {
                skip_ws(inp, &mut count);
                let t = token(inp, max, &mut count, |_, b| !b.is_ascii_whitespace());
                if t.is_empty() {
                    if assigned == 0 && !any_input {
                        return -1;
                    }
                    break;
                }
                any_input = true;
                if !suppress {
                    let p = unsafe { va.u64() } as usize;
                    let is_wide = conv == b'S' || len == Len::L || len == Len::W || (wide && len != Len::H);
                    unsafe { store_str(p, &t, is_wide) };
                    assigned += 1;
                }
            }
            b'c' | b'C' => {
                let n = if width == 0 { 1 } else { width };
                let t = token(inp, n, &mut count, |_, _| true);
                if t.is_empty() {
                    if assigned == 0 && !any_input {
                        return -1;
                    }
                    break;
                }
                any_input = true;
                if !suppress {
                    let p = unsafe { va.u64() } as usize;
                    let is_wide = conv == b'C' || len == Len::L || len == Len::W || (wide && len != Len::H);
                    if p != 0 {
                        for (k, &b) in t.iter().enumerate() {
                            unsafe {
                                if is_wide {
                                    *(p as *mut u16).add(k) = b as u16;
                                } else {
                                    *(p as *mut u8).add(k) = b;
                                }
                            }
                        }
                    }
                    assigned += 1;
                }
            }
            b'[' => {
                let mut negate = false;
                if fmt.get(i) == Some(&b'^') {
                    negate = true;
                    i += 1;
                }
                let mut set: Vec<u8> = Vec::new();
                if fmt.get(i) == Some(&b']') {
                    set.push(b']');
                    i += 1;
                }
                while let Some(&b) = fmt.get(i) {
                    i += 1;
                    if b == b']' {
                        break;
                    }
                    if b == b'-' && !set.is_empty() && fmt.get(i).is_some_and(|&n| n != b']') {
                        let lo = *set.last().unwrap_or(&0);
                        let hi = fmt[i];
                        i += 1;
                        for x in lo..=hi {
                            set.push(x);
                        }
                        continue;
                    }
                    set.push(b);
                }
                let t = token(inp, max, &mut count, |_, b| set.contains(&b) != negate);
                if t.is_empty() {
                    if assigned == 0 && !any_input && inp.get().is_none() {
                        return -1;
                    }
                    break;
                }
                any_input = true;
                if !suppress {
                    let p = unsafe { va.u64() } as usize;
                    unsafe { store_str(p, &t, len == Len::L || len == Len::W || (wide && len != Len::H)) };
                    assigned += 1;
                }
            }
            b'n' => {
                if !suppress {
                    let p = unsafe { va.u64() } as usize;
                    if p != 0 {
                        unsafe { *(p as *mut u32) = count as u32 };
                    }
                }
            }
            _ => break,
        }
    }
    assigned
}

unsafe fn store_str(p: usize, t: &[u8], wide: bool) {
    if p == 0 {
        return;
    }
    unsafe {
        if wide {
            let s = String::from_utf8_lossy(t);
            let mut k = 0;
            for u in s.encode_utf16() {
                *(p as *mut u16).add(k) = u;
                k += 1;
            }
            *(p as *mut u16).add(k) = 0;
        } else {
            core::ptr::copy_nonoverlapping(t.as_ptr(), p as *mut u8, t.len());
            *(p as *mut u8).add(t.len()) = 0;
        }
    }
}
