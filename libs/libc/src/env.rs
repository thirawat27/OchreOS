//! The environment (`getenv`, `setenv`, `unsetenv`, `putenv`, `environ`).
//!
//! Ochre passes no environment from one program to the next, so every
//! program starts with the same few variables: `HOME`, `PATH`, `TMPDIR`,
//! `USER` and `LOGNAME`. Changes stay in the program.

use alloc::vec::Vec;
use core::ffi::{c_char, c_int};
use core::ptr::null_mut;

use crate::{EINVAL, Global, cstr, set_errno, with_nul};

/// The strings (`NAME=value` and a NUL), and the pointer array C sees.
struct Env {
    vars: Vec<Vec<u8>>,
    ptrs: Vec<*mut c_char>,
}

static ENV: Global<Env> = Global::new(Env { vars: Vec::new(), ptrs: Vec::new() });

static mut EMPTY: [*mut c_char; 1] = [null_mut()];

#[unsafe(no_mangle)]
pub static mut environ: *mut *mut c_char = (&raw mut EMPTY) as *mut *mut c_char;

fn publish() {
    let e = ENV.get();
    e.ptrs.clear();
    e.ptrs.extend(e.vars.iter_mut().map(|v| v.as_mut_ptr() as *mut c_char));
    e.ptrs.push(null_mut());
    unsafe { environ = e.ptrs.as_mut_ptr() };
}

pub(crate) fn init() {
    let user = rt::user::name_of(rt::user::uid()).unwrap_or_default();
    let e = ENV.get();
    for (k, v) in [("HOME", "/home"), ("PATH", "/sys/apps:/home/apps"), ("TMPDIR", "/tmp"), ("USER", user.as_str()), ("LOGNAME", user.as_str())] {
        e.vars.push(with_nul(alloc::format!("{k}={v}").as_bytes()));
    }
    publish();
}

fn position(name: &[u8]) -> Option<usize> {
    ENV.get().vars.iter().position(|v| v.len() > name.len() && v.starts_with(name) && v[name.len()] == b'=')
}

fn valid_name(name: &[u8]) -> bool {
    !name.is_empty() && !name.contains(&b'=')
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn getenv(name: *const c_char) -> *mut c_char {
    let name = unsafe { cstr(name) };
    if !valid_name(name) {
        return null_mut();
    }
    match position(name) {
        Some(i) => unsafe { (ENV.get().vars[i].as_mut_ptr() as *mut c_char).add(name.len() + 1) },
        None => null_mut(),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn setenv(name: *const c_char, value: *const c_char, overwrite: c_int) -> c_int {
    let (n, v) = unsafe { (cstr(name), cstr(value)) };
    if name.is_null() || !valid_name(n) {
        set_errno(EINVAL);
        return -1;
    }
    let mut s = Vec::with_capacity(n.len() + v.len() + 2);
    s.extend_from_slice(n);
    s.push(b'=');
    s.extend_from_slice(v);
    s.push(0);
    match position(n) {
        Some(_) if overwrite == 0 => return 0,
        Some(i) => ENV.get().vars[i] = s,
        None => ENV.get().vars.push(s),
    }
    publish();
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn unsetenv(name: *const c_char) -> c_int {
    let n = unsafe { cstr(name) };
    if name.is_null() || !valid_name(n) {
        set_errno(EINVAL);
        return -1;
    }
    if let Some(i) = position(n) {
        ENV.get().vars.remove(i);
        publish();
    }
    0
}

/// `putenv("NAME=value")`. The string is copied (POSIX says it becomes part
/// of the environment; changing it afterwards has no effect here).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn putenv(s: *mut c_char) -> c_int {
    let b = unsafe { cstr(s) };
    let Some(eq) = b.iter().position(|&c| c == b'=').filter(|&i| i > 0) else {
        set_errno(EINVAL);
        return -1;
    };
    let name = &b[..eq];
    match position(name) {
        Some(i) => ENV.get().vars[i] = with_nul(b),
        None => ENV.get().vars.push(with_nul(b)),
    }
    publish();
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn clearenv() -> c_int {
    ENV.get().vars.clear();
    publish();
    0
}
