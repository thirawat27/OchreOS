//! The `scanf` family (C11 7.21.6.2): white space, literal characters and
//! the conversions `d i u o x X p f F e E g G a A s c [ n %`, with `*`,
//! widths and the length modifiers `hh h l ll j z t L q`.
//!
//! Like every `scanf`, a stream can give back only one character that did
//! not fit, so a failed match may have used up input before it.

use alloc::vec::Vec;
use core::ffi::{VaList, c_char, c_int, c_void};

use crate::ctype::space;
use crate::stdio::{EOF, FILE, stdin, stream_mut};
use crate::stdlib::{parse_float, parse_int};
use crate::{EINVAL, cstr, set_errno};

trait Input {
    fn peek(&mut self) -> Option<u8>;
    fn bump(&mut self);
    fn used(&self) -> usize;
}

struct Str<'a> {
    s: &'a [u8],
    i: usize,
}

impl Input for Str<'_> {
    fn peek(&mut self) -> Option<u8> {
        self.s.get(self.i).copied()
    }
    fn bump(&mut self) {
        self.i += 1;
    }
    fn used(&self) -> usize {
        self.i
    }
}

struct Stream<'a> {
    f: &'a mut FILE,
    n: usize,
}

impl Input for Stream<'_> {
    fn peek(&mut self) -> Option<u8> {
        let c = self.f.getc();
        if c == EOF {
            return None;
        }
        self.f.ungetc(c);
        Some(c as u8)
    }
    fn bump(&mut self) {
        self.f.getc();
        self.n += 1;
    }
    fn used(&self) -> usize {
        self.n
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Len {
    None,
    Hh,
    H,
    L,
    Ll,
    Z,
    BigL,
}

fn skip_space(inp: &mut dyn Input) {
    while inp.peek().is_some_and(space) {
        inp.bump();
    }
}

/// Take the next byte if `ok` accepts it and the width allows.
fn take(inp: &mut dyn Input, tok: &mut Vec<u8>, width: usize, ok: impl Fn(u8) -> bool) -> bool {
    if tok.len() >= width {
        return false;
    }
    match inp.peek() {
        Some(b) if ok(b) => {
            tok.push(b);
            inp.bump();
            true
        }
        _ => false,
    }
}

fn digit_of(b: u8, base: u32) -> bool {
    (b as char).is_digit(base)
}

fn int_token(inp: &mut dyn Input, width: usize, base: u32) -> Vec<u8> {
    let mut t = Vec::new();
    take(inp, &mut t, width, |b| b == b'+' || b == b'-');
    let mut base = base;
    if (base == 0 || base == 16) && take(inp, &mut t, width, |b| b == b'0') {
        if take(inp, &mut t, width, |b| b == b'x' || b == b'X') {
            base = 16;
        } else if base == 0 {
            base = 8;
        }
    } else if base == 0 {
        base = 10;
    }
    while take(inp, &mut t, width, |b| digit_of(b, base)) {}
    t
}

fn float_token(inp: &mut dyn Input, width: usize) -> Vec<u8> {
    let mut t = Vec::new();
    take(inp, &mut t, width, |b| b == b'+' || b == b'-');
    if matches!(inp.peek(), Some(b'i' | b'I' | b'n' | b'N')) {
        let word: &[u8] = if matches!(inp.peek(), Some(b'i' | b'I')) { b"infinity" } else { b"nan" };
        for (k, &w) in word.iter().enumerate() {
            if !take(inp, &mut t, width, |b| b.eq_ignore_ascii_case(&w)) {
                // "inf" is complete on its own.
                if k == 3 && word.len() == 8 {
                    break;
                }
                break;
            }
        }
        return t;
    }
    let mut hex = false;
    if take(inp, &mut t, width, |b| b == b'0') && take(inp, &mut t, width, |b| b == b'x' || b == b'X') {
        hex = true;
    }
    let base = if hex { 16 } else { 10 };
    while take(inp, &mut t, width, |b| digit_of(b, base)) {}
    if take(inp, &mut t, width, |b| b == b'.') {
        while take(inp, &mut t, width, |b| digit_of(b, base)) {}
    }
    let e = if hex { *b"pP" } else { *b"eE" };
    if take(inp, &mut t, width, |b| e.contains(&b)) {
        take(inp, &mut t, width, |b| b == b'+' || b == b'-');
        while take(inp, &mut t, width, |b| b.is_ascii_digit()) {}
    }
    t
}

/// The set of a `%[...]` conversion; returns (set, index after `]`).
fn scanset(f: &[u8], mut i: usize) -> Option<([bool; 256], usize)> {
    let mut set = [false; 256];
    let neg = f.get(i) == Some(&b'^');
    if neg {
        i += 1;
    }
    let mut first = true;
    loop {
        let c = *f.get(i)?;
        if c == b']' && !first {
            i += 1;
            break;
        }
        first = false;
        if f.get(i + 1) == Some(&b'-') && f.get(i + 2).is_some_and(|&e| e != b']') {
            let e = f[i + 2];
            for x in c.min(e)..=c.max(e) {
                set[x as usize] = true;
            }
            i += 3;
        } else {
            set[c as usize] = true;
            i += 1;
        }
    }
    if neg {
        for x in set.iter_mut() {
            *x = !*x;
        }
    }
    Some((set, i))
}

unsafe fn store_int(p: *mut c_void, len: Len, v: i64) {
    unsafe {
        match len {
            Len::Hh => *(p as *mut i8) = v as i8,
            Len::H => *(p as *mut i16) = v as i16,
            Len::L | Len::Ll | Len::Z => *(p as *mut i64) = v,
            _ => *(p as *mut c_int) = v as c_int,
        }
    }
}

unsafe fn store_float(p: *mut c_void, len: Len, v: f64) {
    unsafe {
        match len {
            Len::L => *(p as *mut f64) = v,
            Len::BigL => crate::math::store_long_double(p, v),
            _ => *(p as *mut f32) = v as f32,
        }
    }
}

/// Returns the number of assignments, or EOF if the input ended before the
/// first conversion.
unsafe fn scan(inp: &mut dyn Input, fmt: *const c_char, ap: &mut VaList) -> c_int {
    if fmt.is_null() {
        set_errno(EINVAL);
        return EOF;
    }
    let f = unsafe { cstr(fmt) };
    let mut assigned = 0;
    let mut converted = false;
    let mut i = 0;
    // EOF if input runs out before anything was converted.
    let input_end = |converted: bool, assigned: c_int| if converted { assigned } else { EOF };
    while i < f.len() {
        let c = f[i];
        if space(c) {
            skip_space(inp);
            i += 1;
            continue;
        }
        if c != b'%' {
            match inp.peek() {
                Some(b) if b == c => {
                    inp.bump();
                    i += 1;
                    continue;
                }
                Some(_) => return assigned,
                None => return input_end(converted, assigned),
            }
        }
        i += 1;
        let suppress = f.get(i) == Some(&b'*');
        if suppress {
            i += 1;
        }
        let mut width = 0usize;
        while i < f.len() && f[i].is_ascii_digit() {
            width = width.saturating_mul(10).saturating_add((f[i] - b'0') as usize);
            i += 1;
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
            (Some(b'q' | b'j'), _) => {
                i += 1;
                Len::Ll
            }
            (Some(b'z' | b't'), _) => {
                i += 1;
                Len::Z
            }
            (Some(b'L'), _) => {
                i += 1;
                Len::BigL
            }
            _ => Len::None,
        };
        let Some(&conv) = f.get(i) else {
            set_errno(EINVAL);
            return if converted { assigned } else { EOF };
        };
        i += 1;
        let w = if width == 0 { usize::MAX } else { width };
        if !matches!(conv, b'[' | b'c' | b'n') {
            skip_space(inp);
        }
        match conv {
            b'%' => match inp.peek() {
                Some(b'%') => inp.bump(),
                Some(_) => return assigned,
                None => return input_end(converted, assigned),
            },
            b'n' => {
                if !suppress {
                    unsafe { store_int(ap.next_arg::<*mut c_void>(), len, inp.used() as i64) };
                }
            }
            b'd' | b'i' | b'u' | b'o' | b'x' | b'X' | b'p' => {
                if inp.peek().is_none() {
                    return input_end(converted, assigned);
                }
                let base = match conv {
                    b'd' | b'u' => 10,
                    b'i' => 0,
                    b'o' => 8,
                    _ => 16,
                };
                let tok = int_token(inp, w, base);
                let r = parse_int(&tok, base);
                if r.len == 0 {
                    return assigned;
                }
                converted = true;
                if !suppress {
                    let v = if r.neg { (r.mag as i64).wrapping_neg() } else { r.mag as i64 };
                    let p = unsafe { ap.next_arg::<*mut c_void>() };
                    if conv == b'p' {
                        unsafe { *(p as *mut usize) = v as usize };
                    } else {
                        unsafe { store_int(p, len, v) };
                    }
                    assigned += 1;
                }
            }
            b'f' | b'F' | b'e' | b'E' | b'g' | b'G' | b'a' | b'A' => {
                if inp.peek().is_none() {
                    return input_end(converted, assigned);
                }
                let tok = float_token(inp, w);
                let (n, v) = parse_float(&tok);
                if n == 0 {
                    return assigned;
                }
                converted = true;
                if !suppress {
                    unsafe { store_float(ap.next_arg::<*mut c_void>(), len, v) };
                    assigned += 1;
                }
            }
            b's' | b'c' | b'[' => {
                let set = if conv == b'[' {
                    match scanset(f, i) {
                        Some((s, next)) => {
                            i = next;
                            Some(s)
                        }
                        None => {
                            set_errno(EINVAL);
                            return assigned;
                        }
                    }
                } else {
                    None
                };
                let w = if conv == b'c' && width == 0 { 1 } else { w };
                if inp.peek().is_none() {
                    return input_end(converted, assigned);
                }
                let dst = if suppress { core::ptr::null_mut() } else { unsafe { ap.next_arg::<*mut u8>() } };
                let mut n = 0;
                while n < w {
                    let Some(b) = inp.peek() else { break };
                    let ok = match conv {
                        b's' => !space(b),
                        b'c' => true,
                        _ => set.is_some_and(|s| s[b as usize]),
                    };
                    if !ok {
                        break;
                    }
                    if !dst.is_null() {
                        unsafe { *dst.add(n) = b };
                    }
                    inp.bump();
                    n += 1;
                }
                if n == 0 || (conv == b'c' && n < w) {
                    return if n == 0 && inp.peek().is_none() { input_end(converted, assigned) } else { assigned };
                }
                converted = true;
                if !dst.is_null() {
                    if conv != b'c' {
                        unsafe { *dst.add(n) = 0 };
                    }
                    assigned += 1;
                }
            }
            _ => {
                set_errno(EINVAL);
                return assigned;
            }
        }
    }
    assigned
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vsscanf(s: *const c_char, fmt: *const c_char, mut ap: VaList) -> c_int {
    if s.is_null() {
        set_errno(EINVAL);
        return EOF;
    }
    let mut inp = Str { s: unsafe { cstr(s) }, i: 0 };
    unsafe { scan(&mut inp, fmt, &mut ap) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn sscanf(s: *const c_char, fmt: *const c_char, args: ...) -> c_int {
    unsafe { vsscanf(s, fmt, args) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vfscanf(f: *mut FILE, fmt: *const c_char, mut ap: VaList) -> c_int {
    let Some(st) = stream_mut(f) else { return EOF };
    let mut inp = Stream { f: st, n: 0 };
    unsafe { scan(&mut inp, fmt, &mut ap) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fscanf(f: *mut FILE, fmt: *const c_char, args: ...) -> c_int {
    unsafe { vfscanf(f, fmt, args) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vscanf(fmt: *const c_char, ap: VaList) -> c_int {
    unsafe { vfscanf(stdin, fmt, ap) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn scanf(fmt: *const c_char, args: ...) -> c_int {
    unsafe { vfscanf(stdin, fmt, args) }
}
