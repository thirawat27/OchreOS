//! The C library of Ochre: what C programs link with (`libc.a`, headers in
//! `include/`). Written from the C standard (C11/C17) and POSIX.1-2017 on top
//! of [`rt`]; the system calls underneath are Ochre's own (see `abi`).
//!
//! What is there: `stdio.h` (buffered streams, the `printf` and `scanf`
//! families), `stdlib.h`, `string.h`, `ctype.h`, `math.h`, `time.h`,
//! `setjmp.h`, `signal.h`, `locale.h` (the "C" locale), `unistd.h`,
//! `fcntl.h`, `sys/stat.h`, `dirent.h`, `sys/wait.h`, `spawn.h` and more; see
//! docs/C.md for the full list and for what is missing (threads, sockets,
//! `fork`/`exec`, wide characters, `long double` formatting).
//!
//! The library is meant for single-threaded programs: `errno`, the streams
//! and the other library state are not guarded against threads.
#![no_std]
#![allow(clippy::missing_safety_doc, non_camel_case_types, non_upper_case_globals, static_mut_refs)]
// `c_char` is `i8` on x86_64 and `u8` on AArch64: casts needed on one are no-ops on the other.
#![allow(clippy::unnecessary_cast)]
// These are the C library's functions on purpose.
#![allow(suspicious_runtime_symbol_definitions)]

extern crate alloc;

pub mod ctype;
pub mod dirent;
pub mod env;
pub mod locale;
pub mod math;
pub mod printf;
pub mod scanf;
pub mod setjmp;
pub mod signal;
pub mod stdio;
pub mod stdlib;
pub mod string;
pub mod time;
pub mod unistd;

use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::ffi::{c_char, c_int};

/// Library state for a single-threaded program.
pub(crate) struct Global<T>(UnsafeCell<T>);

unsafe impl<T> Sync for Global<T> {}

impl<T> Global<T> {
    pub(crate) const fn new(v: T) -> Global<T> {
        Global(UnsafeCell::new(v))
    }
    #[allow(clippy::mut_from_ref)]
    pub(crate) fn get(&self) -> &mut T {
        unsafe { &mut *self.0.get() }
    }
}

// ---- errno -------------------------------------------------------------------

static ERRNO: Global<c_int> = Global::new(0);

#[unsafe(no_mangle)]
pub extern "C" fn __errno_location() -> *mut c_int {
    ERRNO.get()
}

pub(crate) fn set_errno(e: c_int) {
    *ERRNO.get() = e;
}

pub(crate) fn errno() -> c_int {
    *ERRNO.get()
}

/// A system call's return value as C sees it: -1 with `errno` set on error.
pub(crate) fn sysret(r: isize) -> isize {
    if r < 0 {
        set_errno((-r) as c_int);
        -1
    } else {
        r
    }
}

pub(crate) const EINVAL: c_int = abi::err::EINVAL as c_int;
pub(crate) const ENOMEM: c_int = abi::err::ENOMEM as c_int;
pub(crate) const EFAULT: c_int = abi::err::EFAULT as c_int;
pub(crate) const ENOSYS: c_int = abi::err::ENOSYS as c_int;
pub(crate) const ERANGE: c_int = abi::err::ERANGE as c_int;
pub(crate) const EDOM: c_int = 33;
pub(crate) const EBADF: c_int = abi::err::EBADF as c_int;

// ---- C strings ------------------------------------------------------------------

/// The bytes of a NUL-terminated string (without the NUL).
pub(crate) unsafe fn cstr<'a>(p: *const c_char) -> &'a [u8] {
    if p.is_null() {
        return &[];
    }
    unsafe { core::slice::from_raw_parts(p as *const u8, string::strlen(p)) }
}

/// A path argument, or the `errno` value for a missing one.
pub(crate) unsafe fn path<'a>(p: *const c_char) -> Result<&'a [u8], c_int> {
    if p.is_null() {
        return Err(EFAULT);
    }
    let b = unsafe { cstr(p) };
    if b.is_empty() {
        return Err(abi::err::ENOENT as c_int);
    }
    Ok(b)
}

/// `s` with a NUL at the end, for handing out as a C string.
pub(crate) fn with_nul(s: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(s.len() + 1);
    v.extend_from_slice(s);
    v.push(0);
    v
}

// ---- program start and end --------------------------------------------------------

unsafe extern "C" {
    fn main(argc: c_int, argv: *mut *mut c_char, envp: *mut *mut c_char) -> c_int;
}

/// The program's name and arguments, kept for the life of the program.
static ARGS: Global<Vec<Vec<u8>>> = Global::new(Vec::new());
static ARGV: Global<Vec<*mut c_char>> = Global::new(Vec::new());

/// The arguments as the kernel holds them: each one ends with a NUL.
fn raw_args() -> Vec<Vec<u8>> {
    let mut buf = alloc::vec![0u8; 4096];
    loop {
        let n = rt::sys::call2(rt::sys::GETARGS, buf.as_mut_ptr() as usize, buf.len());
        if n <= 0 {
            return Vec::new();
        }
        let n = n as usize;
        if n > buf.len() {
            buf.resize(n, 0);
            continue;
        }
        buf.truncate(n);
        let body = buf.strip_suffix(&[0]).unwrap_or(&buf);
        return body.split(|&b| b == 0).map(with_nul).collect();
    }
}

/// The program's own name (`argv[0]`), from the process list.
fn program_name() -> Vec<u8> {
    let me = rt::proc::getpid();
    let name = rt::proc::ps().into_iter().find(|p| p.pid == me).map(|p| {
        let n = p.name.iter().position(|&b| b == 0).unwrap_or(p.name.len());
        p.name[..n].to_vec()
    });
    with_nul(&name.filter(|n| !n.is_empty()).unwrap_or_else(|| b"a.out".to_vec()))
}

#[unsafe(no_mangle)]
#[unsafe(link_section = ".text._start")]
pub extern "C" fn _start() -> ! {
    rt::init();
    let args = ARGS.get();
    args.push(program_name());
    args.extend(raw_args());
    let argv = ARGV.get();
    argv.extend(args.iter_mut().map(|a| a.as_mut_ptr() as *mut c_char));
    argv.push(core::ptr::null_mut());
    env::init();
    stdio::init();
    let argc = (argv.len() - 1) as c_int;
    let r = unsafe { main(argc, argv.as_mut_ptr(), env::environ) };
    stdlib::exit(r)
}

/// `argv[0]` without its NUL.
pub(crate) fn program_name_bytes() -> Vec<u8> {
    ARGS.get().first().map(|a| a[..a.len().saturating_sub(1)].to_vec()).unwrap_or_default()
}

/// End the program without running `atexit` handlers or flushing streams.
pub(crate) fn exit_now(status: c_int) -> ! {
    // The status a parent sees is its low 8 bits (negative exit codes are
    // the kernel's for signals and faults).
    rt::proc::exit(status & 0xff)
}

// ---- ochre.h: Ochre's own calls ------------------------------------------------------------

/// This program may crash on purpose (a test): no crash dialog when it does.
#[unsafe(no_mangle)]
pub extern "C" fn ochre_expect_crash() -> c_int {
    sysret(rt::sys::call1(rt::sys::PROC_FLAGS, 1)) as c_int
}
