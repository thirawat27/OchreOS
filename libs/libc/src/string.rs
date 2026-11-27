//! `string.h` and `strings.h` (C11 7.24, POSIX). `memcpy`, `memmove`,
//! `memset` and `memcmp` come from the runtime underneath (`rt` on x86_64,
//! the compiler's builtins on AArch64).

use core::ffi::{c_char, c_int, c_void};
use core::ptr::null_mut;

use crate::stdlib::malloc;

unsafe extern "C" {
    fn memcpy(d: *mut c_void, s: *const c_void, n: usize) -> *mut c_void;
    fn memset(d: *mut c_void, c: c_int, n: usize) -> *mut c_void;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn strlen(s: *const c_char) -> usize {
    let mut n = 0;
    unsafe {
        while *s.add(n) != 0 {
            n += 1;
        }
    }
    n
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn strnlen(s: *const c_char, max: usize) -> usize {
    let mut n = 0;
    unsafe {
        while n < max && *s.add(n) != 0 {
            n += 1;
        }
    }
    n
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memchr(s: *const c_void, c: c_int, n: usize) -> *mut c_void {
    let p = s as *const u8;
    for i in 0..n {
        if unsafe { *p.add(i) } == c as u8 {
            return unsafe { p.add(i) } as *mut c_void;
        }
    }
    null_mut()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memrchr(s: *const c_void, c: c_int, n: usize) -> *mut c_void {
    let p = s as *const u8;
    for i in (0..n).rev() {
        if unsafe { *p.add(i) } == c as u8 {
            return unsafe { p.add(i) } as *mut c_void;
        }
    }
    null_mut()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memccpy(d: *mut c_void, s: *const c_void, c: c_int, n: usize) -> *mut c_void {
    let (d, s) = (d as *mut u8, s as *const u8);
    for i in 0..n {
        unsafe {
            let b = *s.add(i);
            *d.add(i) = b;
            if b == c as u8 {
                return d.add(i + 1) as *mut c_void;
            }
        }
    }
    null_mut()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn strcpy(d: *mut c_char, s: *const c_char) -> *mut c_char {
    unsafe { memcpy(d as *mut c_void, s as *const c_void, strlen(s) + 1) };
    d
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn stpcpy(d: *mut c_char, s: *const c_char) -> *mut c_char {
    let n = unsafe { strlen(s) };
    unsafe {
        memcpy(d as *mut c_void, s as *const c_void, n + 1);
        d.add(n)
    }
}

/// Copies at most `n` bytes and pads with NULs up to `n` (the result is not
/// terminated when `s` is `n` bytes or longer), as the standard says.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn strncpy(d: *mut c_char, s: *const c_char, n: usize) -> *mut c_char {
    let k = unsafe { strnlen(s, n) };
    unsafe {
        memcpy(d as *mut c_void, s as *const c_void, k);
        memset(d.add(k) as *mut c_void, 0, n - k);
    }
    d
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn strcat(d: *mut c_char, s: *const c_char) -> *mut c_char {
    unsafe { strcpy(d.add(strlen(d)), s) };
    d
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn strncat(d: *mut c_char, s: *const c_char, n: usize) -> *mut c_char {
    unsafe {
        let end = d.add(strlen(d));
        let k = strnlen(s, n);
        memcpy(end as *mut c_void, s as *const c_void, k);
        *end.add(k) = 0;
    }
    d
}

/// BSD `strlcpy`: copies what fits, always terminates (if `n` > 0), returns
/// the length of `s`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn strlcpy(d: *mut c_char, s: *const c_char, n: usize) -> usize {
    let len = unsafe { strlen(s) };
    if n > 0 {
        let k = len.min(n - 1);
        unsafe {
            memcpy(d as *mut c_void, s as *const c_void, k);
            *d.add(k) = 0;
        }
    }
    len
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn strlcat(d: *mut c_char, s: *const c_char, n: usize) -> usize {
    let dl = unsafe { strnlen(d, n) };
    if dl == n {
        return n + unsafe { strlen(s) };
    }
    dl + unsafe { strlcpy(d.add(dl), s, n - dl) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn strcmp(a: *const c_char, b: *const c_char) -> c_int {
    unsafe { strncmp(a, b, usize::MAX) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn strncmp(a: *const c_char, b: *const c_char, n: usize) -> c_int {
    let (a, b) = (a as *const u8, b as *const u8);
    for i in 0..n {
        let (x, y) = unsafe { (*a.add(i), *b.add(i)) };
        if x != y || x == 0 {
            return x as c_int - y as c_int;
        }
    }
    0
}

/// Only the "C" locale exists, so collation is byte order.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn strcoll(a: *const c_char, b: *const c_char) -> c_int {
    unsafe { strcmp(a, b) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn strxfrm(d: *mut c_char, s: *const c_char, n: usize) -> usize {
    let len = unsafe { strlen(s) };
    if len < n {
        unsafe { memcpy(d as *mut c_void, s as *const c_void, len + 1) };
    }
    len
}

fn lower(c: u8) -> u8 {
    c.to_ascii_lowercase()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn strcasecmp(a: *const c_char, b: *const c_char) -> c_int {
    unsafe { strncasecmp(a, b, usize::MAX) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn strncasecmp(a: *const c_char, b: *const c_char, n: usize) -> c_int {
    let (a, b) = (a as *const u8, b as *const u8);
    for i in 0..n {
        let (x, y) = unsafe { (lower(*a.add(i)), lower(*b.add(i))) };
        if x != y || x == 0 {
            return x as c_int - y as c_int;
        }
    }
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn strchr(s: *const c_char, c: c_int) -> *mut c_char {
    let mut p = s;
    loop {
        let b = unsafe { *p } as u8;
        if b == c as u8 {
            return p as *mut c_char;
        }
        if b == 0 {
            return null_mut();
        }
        p = unsafe { p.add(1) };
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn strchrnul(s: *const c_char, c: c_int) -> *mut c_char {
    let p = unsafe { strchr(s, c) };
    if p.is_null() { unsafe { s.add(strlen(s)) as *mut c_char } } else { p }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn strrchr(s: *const c_char, c: c_int) -> *mut c_char {
    let n = unsafe { strlen(s) };
    // The terminating NUL is part of the string.
    for i in (0..=n).rev() {
        if unsafe { *s.add(i) } as u8 == c as u8 {
            return unsafe { s.add(i) } as *mut c_char;
        }
    }
    null_mut()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn strstr(h: *const c_char, n: *const c_char) -> *mut c_char {
    let (hs, ns) = unsafe { (crate::cstr(h), crate::cstr(n)) };
    if ns.is_empty() {
        return h as *mut c_char;
    }
    match hs.windows(ns.len()).position(|w| w == ns) {
        Some(i) => unsafe { h.add(i) as *mut c_char },
        None => null_mut(),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn strcasestr(h: *const c_char, n: *const c_char) -> *mut c_char {
    let (hs, ns) = unsafe { (crate::cstr(h), crate::cstr(n)) };
    match hs.windows(ns.len().max(1)).position(|w| ns.is_empty() || w.eq_ignore_ascii_case(ns)) {
        Some(i) => unsafe { h.add(i) as *mut c_char },
        None if ns.is_empty() => h as *mut c_char,
        None => null_mut(),
    }
}

/// Whether byte `c` is in the NUL-terminated set `set`.
unsafe fn in_set(set: *const c_char, c: u8) -> bool {
    unsafe { crate::cstr(set) }.contains(&c)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn strspn(s: *const c_char, set: *const c_char) -> usize {
    unsafe { crate::cstr(s) }.iter().take_while(|&&c| unsafe { in_set(set, c) }).count()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn strcspn(s: *const c_char, set: *const c_char) -> usize {
    unsafe { crate::cstr(s) }.iter().take_while(|&&c| !unsafe { in_set(set, c) }).count()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn strpbrk(s: *const c_char, set: *const c_char) -> *mut c_char {
    let i = unsafe { strcspn(s, set) };
    if unsafe { *s.add(i) } == 0 { null_mut() } else { unsafe { s.add(i) as *mut c_char } }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn strtok_r(s: *mut c_char, delim: *const c_char, save: *mut *mut c_char) -> *mut c_char {
    unsafe {
        let mut p = if s.is_null() { *save } else { s };
        if p.is_null() {
            return null_mut();
        }
        p = p.add(strspn(p, delim));
        if *p == 0 {
            *save = null_mut();
            return null_mut();
        }
        let end = p.add(strcspn(p, delim));
        if *end == 0 {
            *save = null_mut();
        } else {
            *end = 0;
            *save = end.add(1);
        }
        p
    }
}

static STRTOK: crate::Global<*mut c_char> = crate::Global::new(null_mut());

#[unsafe(no_mangle)]
pub unsafe extern "C" fn strtok(s: *mut c_char, delim: *const c_char) -> *mut c_char {
    unsafe { strtok_r(s, delim, STRTOK.get()) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn strsep(sp: *mut *mut c_char, delim: *const c_char) -> *mut c_char {
    unsafe {
        let s = *sp;
        if s.is_null() {
            return null_mut();
        }
        let end = s.add(strcspn(s, delim));
        if *end == 0 {
            *sp = null_mut();
        } else {
            *end = 0;
            *sp = end.add(1);
        }
        s
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn strdup(s: *const c_char) -> *mut c_char {
    unsafe { strndup(s, usize::MAX) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn strndup(s: *const c_char, n: usize) -> *mut c_char {
    let k = unsafe { strnlen(s, n) };
    let d = unsafe { malloc(k + 1) } as *mut c_char;
    if !d.is_null() {
        unsafe {
            memcpy(d as *mut c_void, s as *const c_void, k);
            *d.add(k) = 0;
        }
    }
    d
}

/// Messages for `strerror` (POSIX names the conditions, the wording is ours).
fn message(e: c_int) -> &'static [u8] {
    match e {
        0 => b"Success\0",
        1 => b"Operation not permitted\0",
        2 => b"No such file or directory\0",
        3 => b"No such process\0",
        4 => b"Interrupted system call\0",
        5 => b"Input/output error\0",
        6 => b"No such device or address\0",
        7 => b"Argument list too long\0",
        8 => b"Exec format error\0",
        9 => b"Bad file descriptor\0",
        10 => b"No child processes\0",
        11 => b"Resource temporarily unavailable\0",
        12 => b"Cannot allocate memory\0",
        13 => b"Permission denied\0",
        14 => b"Bad address\0",
        16 => b"Device or resource busy\0",
        17 => b"File exists\0",
        18 => b"Invalid cross-device link\0",
        19 => b"No such device\0",
        20 => b"Not a directory\0",
        21 => b"Is a directory\0",
        22 => b"Invalid argument\0",
        23 => b"Too many open files in system\0",
        24 => b"Too many open files\0",
        25 => b"Not a terminal\0",
        27 => b"File too large\0",
        28 => b"No space left on device\0",
        29 => b"Illegal seek\0",
        30 => b"Read-only file system\0",
        31 => b"Too many links\0",
        32 => b"Broken pipe\0",
        33 => b"Numerical argument out of domain\0",
        34 => b"Numerical result out of range\0",
        35 => b"Resource deadlock avoided\0",
        36 => b"File name too long\0",
        38 => b"Function not implemented\0",
        39 => b"Directory not empty\0",
        40 => b"Too many levels of symbolic links\0",
        75 => b"Value too large for defined data type\0",
        84 => b"Invalid or incomplete multibyte character\0",
        88 => b"Not a socket\0",
        95 => b"Operation not supported\0",
        98 => b"Address already in use\0",
        100 => b"Network is down\0",
        107 => b"Not connected\0",
        110 => b"Connection timed out\0",
        111 => b"Connection refused\0",
        113 => b"No route to host\0",
        _ => b"\0",
    }
}

static UNKNOWN: crate::Global<[u8; 32]> = crate::Global::new([0; 32]);

#[unsafe(no_mangle)]
pub extern "C" fn strerror(e: c_int) -> *mut c_char {
    let m = message(e);
    if m.len() > 1 {
        return m.as_ptr() as *mut c_char;
    }
    let buf = UNKNOWN.get();
    let s = alloc::format!("Unknown error {}\0", e);
    let n = s.len().min(buf.len());
    buf[..n].copy_from_slice(&s.as_bytes()[..n]);
    buf[buf.len() - 1] = 0;
    buf.as_mut_ptr() as *mut c_char
}

/// POSIX `strerror_r`: 0, or `ERANGE` if the message does not fit.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn strerror_r(e: c_int, buf: *mut c_char, n: usize) -> c_int {
    let m = unsafe { crate::cstr(strerror(e)) };
    if n == 0 {
        return crate::ERANGE;
    }
    let k = m.len().min(n - 1);
    unsafe {
        memcpy(buf as *mut c_void, m.as_ptr() as *const c_void, k);
        *buf.add(k) = 0;
    }
    if k < m.len() { crate::ERANGE } else { 0 }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn strsignal(sig: c_int) -> *mut c_char {
    let m: &'static [u8] = match sig {
        1 => b"Hangup\0",
        2 => b"Interrupt\0",
        3 => b"Quit\0",
        4 => b"Illegal instruction\0",
        5 => b"Trace/breakpoint trap\0",
        6 => b"Aborted\0",
        7 => b"Bus error\0",
        8 => b"Floating point exception\0",
        9 => b"Killed\0",
        10 => b"User defined signal 1\0",
        11 => b"Segmentation fault\0",
        12 => b"User defined signal 2\0",
        13 => b"Broken pipe\0",
        14 => b"Alarm clock\0",
        15 => b"Terminated\0",
        17 => b"Child exited\0",
        _ => b"Unknown signal\0",
    };
    m.as_ptr() as *mut c_char
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bzero(d: *mut c_void, n: usize) {
    unsafe { memset(d, 0, n) };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn explicit_bzero(d: *mut c_void, n: usize) {
    let p = d as *mut u8;
    for i in 0..n {
        unsafe { core::ptr::write_volatile(p.add(i), 0) };
    }
}
