//! `stdlib.h` (C11 7.22 and POSIX): memory, number conversions, sorting,
//! random numbers, program end.

use alloc::alloc::{Layout, alloc, alloc_zeroed, dealloc};
use alloc::vec::Vec;
use core::ffi::{c_char, c_double, c_float, c_int, c_long, c_longlong, c_uint, c_ulong, c_ulonglong, c_void};
use core::ptr::null_mut;

use crate::ctype::space;
use crate::{EINVAL, ENOMEM, ERANGE, Global, cstr, set_errno};

unsafe extern "C" {
    fn memcpy(d: *mut c_void, s: *const c_void, n: usize) -> *mut c_void;
}

// ---- memory -----------------------------------------------------------------------
//
// Every block has 16 bytes in front of it: where the underlying allocation
// starts and how long it is, so `free` and `realloc` need nothing else.

const HDR: usize = 16;

unsafe fn allocate(size: usize, align: usize, zero: bool) -> *mut c_void {
    if !align.is_power_of_two() {
        set_errno(EINVAL);
        return null_mut();
    }
    let extra = if align <= HDR { 0 } else { align };
    let Some(total) = size.checked_add(HDR + extra).filter(|&t| t <= isize::MAX as usize / 2) else {
        set_errno(ENOMEM);
        return null_mut();
    };
    let Ok(l) = Layout::from_size_align(total, HDR) else {
        set_errno(ENOMEM);
        return null_mut();
    };
    let base = unsafe { if zero { alloc_zeroed(l) } else { alloc(l) } };
    if base.is_null() {
        set_errno(ENOMEM);
        return null_mut();
    }
    let p = (base as usize + HDR).next_multiple_of(align.max(HDR));
    unsafe {
        *((p - 16) as *mut usize) = base as usize;
        *((p - 8) as *mut usize) = total;
    }
    p as *mut c_void
}

/// (start of the underlying allocation, its length) of a block.
unsafe fn header(p: *mut c_void) -> (usize, usize) {
    let p = p as usize;
    unsafe { (*((p - 16) as *const usize), *((p - 8) as *const usize)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn malloc(size: usize) -> *mut c_void {
    unsafe { allocate(size, HDR, false) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn calloc(n: usize, size: usize) -> *mut c_void {
    match n.checked_mul(size) {
        Some(t) => unsafe { allocate(t, HDR, true) },
        None => {
            set_errno(ENOMEM);
            null_mut()
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn free(p: *mut c_void) {
    if p.is_null() {
        return;
    }
    let (base, total) = unsafe { header(p) };
    unsafe { dealloc(base as *mut u8, Layout::from_size_align_unchecked(total, HDR)) };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn malloc_usable_size(p: *mut c_void) -> usize {
    if p.is_null() {
        return 0;
    }
    let (base, total) = unsafe { header(p) };
    base + total - p as usize
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn realloc(p: *mut c_void, size: usize) -> *mut c_void {
    if p.is_null() {
        return unsafe { malloc(size) };
    }
    let have = unsafe { malloc_usable_size(p) };
    if size <= have && size >= have / 2 {
        return p;
    }
    let n = unsafe { malloc(size) };
    if n.is_null() {
        // The old block stays valid.
        return null_mut();
    }
    unsafe {
        memcpy(n, p, have.min(size));
        free(p);
    }
    n
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn reallocarray(p: *mut c_void, n: usize, size: usize) -> *mut c_void {
    match n.checked_mul(size) {
        Some(t) => unsafe { realloc(p, t) },
        None => {
            set_errno(ENOMEM);
            null_mut()
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn aligned_alloc(align: usize, size: usize) -> *mut c_void {
    unsafe { allocate(size, align, false) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memalign(align: usize, size: usize) -> *mut c_void {
    unsafe { allocate(size, align, false) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn posix_memalign(out: *mut *mut c_void, align: usize, size: usize) -> c_int {
    if !align.is_power_of_two() || !align.is_multiple_of(size_of::<usize>()) {
        return EINVAL;
    }
    let p = unsafe { allocate(size, align, false) };
    if p.is_null() {
        return ENOMEM;
    }
    unsafe { *out = p };
    0
}

// ---- integers from text -------------------------------------------------------------

/// What [`parse_int`] found.
pub(crate) struct Int {
    /// Bytes used (0: no number; the caller points `endptr` at the start).
    pub len: usize,
    pub neg: bool,
    pub mag: u64,
    pub overflow: bool,
}

fn digit(b: u8) -> u32 {
    match b {
        b'0'..=b'9' => (b - b'0') as u32,
        b'a'..=b'z' => (b - b'a') as u32 + 10,
        b'A'..=b'Z' => (b - b'A') as u32 + 10,
        _ => 99,
    }
}

/// The integer at the start of `s` as `strtol` reads it: white space, a
/// sign, a `0x` prefix (base 16 or 0), digits. `base` must be 0 or 2..=36.
pub(crate) fn parse_int(s: &[u8], base: u32) -> Int {
    let mut i = 0;
    while i < s.len() && space(s[i]) {
        i += 1;
    }
    let mut neg = false;
    if i < s.len() && (s[i] == b'+' || s[i] == b'-') {
        neg = s[i] == b'-';
        i += 1;
    }
    let mut base = base;
    let hex_prefix = s.get(i) == Some(&b'0') && matches!(s.get(i + 1), Some(b'x' | b'X')) && s.get(i + 2).is_some_and(|&b| digit(b) < 16);
    if (base == 0 || base == 16) && hex_prefix {
        i += 2;
        base = 16;
    } else if base == 0 {
        base = if s.get(i) == Some(&b'0') { 8 } else { 10 };
    }
    let start = i;
    let (mut mag, mut overflow) = (0u64, false);
    while i < s.len() && digit(s[i]) < base {
        match mag.checked_mul(base as u64).and_then(|m| m.checked_add(digit(s[i]) as u64)) {
            Some(m) => mag = m,
            None => overflow = true,
        }
        i += 1;
    }
    Int { len: if i == start { 0 } else { i }, neg, mag, overflow }
}

unsafe fn int_common(s: *const c_char, end: *mut *mut c_char, base: c_int) -> Option<Int> {
    if base != 0 && !(2..=36).contains(&base) {
        set_errno(EINVAL);
        if !end.is_null() {
            unsafe { *end = s as *mut c_char };
        }
        return None;
    }
    let r = parse_int(unsafe { cstr(s) }, base as u32);
    if !end.is_null() {
        unsafe { *end = s.add(r.len) as *mut c_char };
    }
    Some(r)
}

/// Signed result in [min, max], with `ERANGE` when clamped.
fn signed(r: Int, min: i64, max: i64) -> i64 {
    let v = if r.neg { -(r.mag as i128) } else { r.mag as i128 };
    if r.overflow || v > max as i128 || v < min as i128 {
        set_errno(ERANGE);
        return if r.neg { min } else { max };
    }
    v as i64
}

/// Unsigned result: a minus sign negates (modulo 2^bits), as the standard says.
fn unsigned(r: Int, max: u64) -> u64 {
    if r.overflow || r.mag > max {
        set_errno(ERANGE);
        return max;
    }
    if r.neg { r.mag.wrapping_neg() & max } else { r.mag }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn strtol(s: *const c_char, end: *mut *mut c_char, base: c_int) -> c_long {
    unsafe { int_common(s, end, base) }.map_or(0, |r| signed(r, c_long::MIN, c_long::MAX) as c_long)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn strtoll(s: *const c_char, end: *mut *mut c_char, base: c_int) -> c_longlong {
    unsafe { int_common(s, end, base) }.map_or(0, |r| signed(r, i64::MIN, i64::MAX))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn strtoimax(s: *const c_char, end: *mut *mut c_char, base: c_int) -> i64 {
    unsafe { strtoll(s, end, base) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn strtoul(s: *const c_char, end: *mut *mut c_char, base: c_int) -> c_ulong {
    unsafe { int_common(s, end, base) }.map_or(0, |r| unsigned(r, c_ulong::MAX) as c_ulong)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn strtoull(s: *const c_char, end: *mut *mut c_char, base: c_int) -> c_ulonglong {
    unsafe { int_common(s, end, base) }.map_or(0, |r| unsigned(r, u64::MAX))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn strtoumax(s: *const c_char, end: *mut *mut c_char, base: c_int) -> u64 {
    unsafe { strtoull(s, end, base) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn atoi(s: *const c_char) -> c_int {
    let r = parse_int(unsafe { cstr(s) }, 10);
    let v = if r.neg { (r.mag as i64).wrapping_neg() } else { r.mag as i64 };
    v as c_int
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn atol(s: *const c_char) -> c_long {
    let r = parse_int(unsafe { cstr(s) }, 10);
    if r.neg { (r.mag as i64).wrapping_neg() } else { r.mag as i64 }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn atoll(s: *const c_char) -> c_longlong {
    unsafe { atol(s) }
}

// ---- floating point from text ---------------------------------------------------------

/// The longest prefix of `s` (after white space) that is a floating-point
/// number as `strtod` reads it: (bytes used, value); 0 bytes if none.
pub(crate) fn parse_float(s: &[u8]) -> (usize, f64) {
    let mut i = 0;
    while i < s.len() && space(s[i]) {
        i += 1;
    }
    let start = i;
    let mut neg = false;
    if i < s.len() && (s[i] == b'+' || s[i] == b'-') {
        neg = s[i] == b'-';
        i += 1;
    }
    let rest = &s[i..];
    let starts = |w: &[u8]| rest.len() >= w.len() && rest[..w.len()].eq_ignore_ascii_case(w);
    let sign = |v: f64| if neg { -v } else { v };
    if starts(b"infinity") {
        return (i + 8, sign(f64::INFINITY));
    }
    if starts(b"inf") {
        return (i + 3, sign(f64::INFINITY));
    }
    if starts(b"nan") {
        let mut j = i + 3;
        // nan(n-char-sequence)
        if s.get(j) == Some(&b'(') {
            let mut k = j + 1;
            while k < s.len() && (s[k].is_ascii_alphanumeric() || s[k] == b'_') {
                k += 1;
            }
            if s.get(k) == Some(&b')') {
                j = k + 1;
            }
        }
        return (j, sign(f64::NAN));
    }
    if (starts(b"0x")) && rest.get(2).is_some_and(|&b| b.is_ascii_hexdigit() || (b == b'.' && rest.get(3).is_some_and(|c| c.is_ascii_hexdigit()))) {
        let (n, v) = parse_hex_float(&rest[2..]);
        return (i + 2 + n, sign(v));
    }
    // Decimal: digits [. digits] [e [sign] digits], with at least one digit.
    let mut j = i;
    let mut digits = 0;
    while j < s.len() && s[j].is_ascii_digit() {
        j += 1;
        digits += 1;
    }
    if j < s.len() && s[j] == b'.' {
        j += 1;
        while j < s.len() && s[j].is_ascii_digit() {
            j += 1;
            digits += 1;
        }
    }
    if digits == 0 {
        return (0, 0.0);
    }
    if j < s.len() && (s[j] == b'e' || s[j] == b'E') {
        let mut k = j + 1;
        if k < s.len() && (s[k] == b'+' || s[k] == b'-') {
            k += 1;
        }
        if k < s.len() && s[k].is_ascii_digit() {
            while k < s.len() && s[k].is_ascii_digit() {
                k += 1;
            }
            j = k;
        }
    }
    let text = core::str::from_utf8(&s[start..j]).unwrap_or("0");
    // Rust's parser rounds correctly but refuses a leading '+'.
    let v: f64 = text.strip_prefix('+').unwrap_or(text).parse().unwrap_or(0.0);
    (j, v)
}

/// Hexadecimal digits after `0x`: `h[.h][p[sign]d]`.
fn parse_hex_float(s: &[u8]) -> (usize, f64) {
    let (mut mant, mut exp, mut i, mut sticky, mut seen_point) = (0u64, 0i64, 0usize, false, false);
    while i < s.len() {
        let b = s[i];
        if b == b'.' && !seen_point {
            seen_point = true;
        } else if b.is_ascii_hexdigit() {
            let d = digit(b) as u64;
            if mant >> 60 == 0 {
                mant = mant << 4 | d;
                if seen_point {
                    exp -= 4;
                }
            } else {
                sticky |= d != 0;
                if !seen_point {
                    exp += 4;
                }
            }
        } else {
            break;
        }
        i += 1;
    }
    if i < s.len() && (s[i] == b'p' || s[i] == b'P') {
        let r = parse_int(&s[i + 1..], 10);
        if r.len > 0 && !s.get(i + 1).is_some_and(|&b| space(b)) {
            let e = if r.overflow || r.mag > 100_000 { 100_000 } else { r.mag as i64 };
            exp += if r.neg { -e } else { e };
            i += 1 + r.len;
        }
    }
    if sticky {
        mant |= 1;
    }
    (i, crate::math::ldexp(mant as f64, exp.clamp(-100_000, 100_000) as c_int))
}

unsafe fn float_common(s: *const c_char, end: *mut *mut c_char) -> f64 {
    let (n, v) = parse_float(unsafe { cstr(s) });
    if !end.is_null() {
        unsafe { *end = s.add(n) as *mut c_char };
    }
    if n > 0 && (v.is_infinite() && !is_inf_text(unsafe { cstr(s) }) || (v == 0.0 && has_nonzero_digit(unsafe { &cstr(s)[..n] }))) {
        set_errno(ERANGE);
    }
    v
}

fn is_inf_text(s: &[u8]) -> bool {
    s.iter().find(|&&b| !space(b) && b != b'+' && b != b'-').is_some_and(|&b| b == b'i' || b == b'I')
}

/// Whether the mantissa of a number has a non-zero digit (so a zero result
/// is an underflow).
fn has_nonzero_digit(s: &[u8]) -> bool {
    let s = s.iter().position(|&b| b.is_ascii_digit() || b == b'.').map_or(&[][..], |i| &s[i..]);
    let hex = s.len() > 1 && (s[1] == b'x' || s[1] == b'X');
    let body = if hex { &s[2..] } else { s };
    let stop = if hex { *b"pP" } else { *b"eE" };
    body.iter().take_while(|b| !stop.contains(b)).any(|&b| b.is_ascii_alphanumeric() && b != b'0')
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn strtod(s: *const c_char, end: *mut *mut c_char) -> c_double {
    unsafe { float_common(s, end) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn strtof(s: *const c_char, end: *mut *mut c_char) -> c_float {
    let v = unsafe { float_common(s, end) };
    let f = v as f32;
    if f.is_infinite() && v.is_finite() || (f == 0.0 && v != 0.0) {
        set_errno(ERANGE);
    }
    f
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn atof(s: *const c_char) -> c_double {
    parse_float(unsafe { cstr(s) }).1
}

// ---- sorting and searching ----------------------------------------------------------------

type Cmp = unsafe extern "C" fn(*const c_void, *const c_void) -> c_int;

unsafe fn swap(a: *mut u8, b: *mut u8, n: usize) {
    for i in 0..n {
        unsafe { core::ptr::swap(a.add(i), b.add(i)) };
    }
}

/// Heap sort: O(n log n) at worst, no extra memory, not stable (the
/// standard does not ask for stability).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn qsort(base: *mut c_void, n: usize, size: usize, cmp: Cmp) {
    if n < 2 || size == 0 {
        return;
    }
    let b = base as *mut u8;
    let at = |i: usize| unsafe { b.add(i * size) };
    let cv = |p: *mut u8| p as *const c_void;
    let sift = |mut root: usize, end: usize| loop {
        let mut child = 2 * root + 1;
        if child >= end {
            break;
        }
        if child + 1 < end && unsafe { cmp(cv(at(child)), cv(at(child + 1))) } < 0 {
            child += 1;
        }
        if unsafe { cmp(cv(at(root)), cv(at(child))) } >= 0 {
            break;
        }
        unsafe { swap(at(root), at(child), size) };
        root = child;
    };
    for i in (0..n / 2).rev() {
        sift(i, n);
    }
    for end in (1..n).rev() {
        unsafe { swap(at(0), at(end), size) };
        sift(0, end);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bsearch(key: *const c_void, base: *const c_void, n: usize, size: usize, cmp: Cmp) -> *mut c_void {
    let (mut lo, mut hi) = (0usize, n);
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let p = unsafe { (base as *const u8).add(mid * size) };
        match unsafe { cmp(key, p as *const c_void) } {
            0 => return p as *mut c_void,
            c if c < 0 => hi = mid,
            _ => lo = mid + 1,
        }
    }
    null_mut()
}

// ---- small arithmetic ------------------------------------------------------------------------

#[unsafe(no_mangle)]
pub extern "C" fn abs(x: c_int) -> c_int {
    x.wrapping_abs()
}
#[unsafe(no_mangle)]
pub extern "C" fn labs(x: c_long) -> c_long {
    x.wrapping_abs()
}
#[unsafe(no_mangle)]
pub extern "C" fn llabs(x: c_longlong) -> c_longlong {
    x.wrapping_abs()
}
#[unsafe(no_mangle)]
pub extern "C" fn imaxabs(x: i64) -> i64 {
    x.wrapping_abs()
}

#[repr(C)]
pub struct div_t {
    quot: c_int,
    rem: c_int,
}
#[repr(C)]
pub struct ldiv_t {
    quot: c_long,
    rem: c_long,
}

#[unsafe(no_mangle)]
pub extern "C" fn div(a: c_int, b: c_int) -> div_t {
    div_t { quot: a.wrapping_div(b), rem: a.wrapping_rem(b) }
}
#[unsafe(no_mangle)]
pub extern "C" fn ldiv(a: c_long, b: c_long) -> ldiv_t {
    ldiv_t { quot: a.wrapping_div(b), rem: a.wrapping_rem(b) }
}
#[unsafe(no_mangle)]
pub extern "C" fn lldiv(a: c_longlong, b: c_longlong) -> ldiv_t {
    ldiv(a, b)
}
#[unsafe(no_mangle)]
pub extern "C" fn imaxdiv(a: i64, b: i64) -> ldiv_t {
    ldiv(a, b)
}

// ---- random numbers -----------------------------------------------------------------------------
//
// The generator of the C standard's example (7.22.2.2), so a program that
// seeds it gets the same sequence everywhere that uses that example.

static SEED: Global<u64> = Global::new(1);

fn next(seed: &mut u64) -> c_int {
    *seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
    ((*seed / 65536) % 32768) as c_int
}

#[unsafe(no_mangle)]
pub extern "C" fn rand() -> c_int {
    next(SEED.get())
}

#[unsafe(no_mangle)]
pub extern "C" fn srand(seed: c_uint) {
    *SEED.get() = seed as u64;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rand_r(seed: *mut c_uint) -> c_int {
    let mut s = unsafe { *seed } as u64;
    let r = next(&mut s);
    unsafe { *seed = s as c_uint };
    r
}

/// 31 random bits from the kernel's generator (not reproducible).
#[unsafe(no_mangle)]
pub extern "C" fn random() -> c_long {
    let mut b = [0u8; 4];
    rt::random_fill(&mut b);
    (u32::from_le_bytes(b) >> 1) as c_long
}

#[unsafe(no_mangle)]
pub extern "C" fn srandom(_seed: c_uint) {}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc4random_buf(buf: *mut c_void, n: usize) {
    rt::random_fill(unsafe { core::slice::from_raw_parts_mut(buf as *mut u8, n) });
}

#[unsafe(no_mangle)]
pub extern "C" fn arc4random() -> u32 {
    let mut b = [0u8; 4];
    rt::random_fill(&mut b);
    u32::from_le_bytes(b)
}

// ---- program end ----------------------------------------------------------------------------------

static AT_EXIT: Global<Vec<extern "C" fn()>> = Global::new(Vec::new());
static EXITING: Global<bool> = Global::new(false);

#[unsafe(no_mangle)]
pub extern "C" fn atexit(f: extern "C" fn()) -> c_int {
    AT_EXIT.get().push(f);
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn exit(status: c_int) -> ! {
    if !core::mem::replace(EXITING.get(), true) {
        while let Some(f) = AT_EXIT.get().pop() {
            f();
        }
        crate::stdio::finish();
    }
    crate::exit_now(status)
}

#[unsafe(no_mangle)]
pub extern "C" fn _Exit(status: c_int) -> ! {
    crate::exit_now(status)
}

#[unsafe(no_mangle)]
pub extern "C" fn _exit(status: c_int) -> ! {
    crate::exit_now(status)
}

#[unsafe(no_mangle)]
pub extern "C" fn quick_exit(status: c_int) -> ! {
    crate::exit_now(status)
}

/// Raises `SIGABRT`; if a handler returns, the default action ends the program.
#[unsafe(no_mangle)]
pub extern "C" fn abort() -> ! {
    let abrt = abi::sig::ABRT;
    let _ = rt::signal::unblock(1 << abrt);
    let _ = rt::signal::raise(abrt);
    let _ = rt::signal::default(abrt);
    let _ = rt::signal::raise(abrt);
    rt::proc::exit(-(abrt as i32))
}

/// There is no command interpreter program: `system(NULL)` says so and any
/// command fails with `ENOSYS`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn system(cmd: *const c_char) -> c_int {
    if cmd.is_null() {
        return 0;
    }
    set_errno(crate::ENOSYS);
    -1
}

// ---- files -------------------------------------------------------------------------------------------

fn fill_random(t: &mut [u8]) {
    const CH: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    let mut r = [0u8; 6];
    rt::random_fill(&mut r);
    for (c, x) in t.iter_mut().zip(r) {
        *c = CH[x as usize % CH.len()];
    }
}

/// Replace the trailing `XXXXXX` of `t` and call `make` until it succeeds
/// with something other than `EEXIST`.
unsafe fn unique(t: *mut c_char, suffix: usize, make: &mut dyn FnMut(*const c_char) -> c_int) -> c_int {
    let len = unsafe { crate::string::strlen(t) };
    if len < 6 + suffix {
        set_errno(EINVAL);
        return -1;
    }
    let x = unsafe { core::slice::from_raw_parts_mut((t as *mut u8).add(len - 6 - suffix), 6) };
    if x != b"XXXXXX" {
        set_errno(EINVAL);
        return -1;
    }
    for _ in 0..100 {
        fill_random(x);
        let r = make(t);
        if r >= 0 || crate::errno() != abi::err::EEXIST as c_int {
            return r;
        }
    }
    set_errno(abi::err::EEXIST as c_int);
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn mkstemp(t: *mut c_char) -> c_int {
    unsafe { mkstemps(t, 0) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn mkstemps(t: *mut c_char, suffix: c_int) -> c_int {
    use crate::unistd::{O_CREAT, O_EXCL, O_RDWR};
    if suffix < 0 {
        set_errno(EINVAL);
        return -1;
    }
    unsafe { unique(t, suffix as usize, &mut |p| crate::unistd::open_mode(p, O_RDWR | O_CREAT | O_EXCL, 0o600)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn mkdtemp(t: *mut c_char) -> *mut c_char {
    let r = unsafe { unique(t, 0, &mut |p| crate::unistd::mkdir(p, 0o700)) };
    if r < 0 { null_mut() } else { t }
}

/// The absolute path of `p` with `.`, `..` and symbolic links resolved; the
/// file must exist.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn realpath(p: *const c_char, out: *mut c_char) -> *mut c_char {
    let src = match unsafe { crate::path(p) } {
        Ok(s) => s,
        Err(e) => {
            set_errno(e);
            return null_mut();
        }
    };
    let r = match crate::unistd::resolve(src) {
        Ok(v) => v,
        Err(e) => {
            set_errno(e);
            return null_mut();
        }
    };
    if r.len() >= crate::unistd::PATH_MAX {
        set_errno(abi::err::ENAMETOOLONG as c_int);
        return null_mut();
    }
    let dst = if out.is_null() { unsafe { malloc(r.len() + 1) as *mut c_char } } else { out };
    if dst.is_null() {
        return null_mut();
    }
    unsafe {
        memcpy(dst as *mut c_void, r.as_ptr() as *const c_void, r.len());
        *dst.add(r.len()) = 0;
    }
    dst
}
