//! `signal.h` (C11 7.14, POSIX): handlers, blocking, sending. Signal
//! numbers are Ochre's, which are the usual ones (SIGINT 2, SIGTERM 15, ...).
//! A `sigset_t` is a 64-bit mask with bit `n` for signal `n`.
//!
//! `sigaction` honours `sa_handler` and `sa_mask` is ignored (the kernel
//! blocks only the signal being handled while its handler runs); the
//! `SA_*` flags are accepted and have no effect. Stopping signals and
//! `SIGKILL` cannot be caught, as everywhere.

use core::ffi::c_int;

use crate::{EINVAL, set_errno, sysret};
use rt::sys::{self, call2, call3};

pub type sigset_t = u64;
type Handler = usize;

const SIG_ERR: Handler = usize::MAX;
const MAX: c_int = abi::sig::MAX as c_int;

fn valid(s: c_int) -> bool {
    (1..=MAX).contains(&s)
}

fn set_handler(s: c_int, h: Handler) -> Result<Handler, ()> {
    if !valid(s) {
        set_errno(EINVAL);
        return Err(());
    }
    let r = sysret(call3(sys::SIG_ACTION, s as usize, h, rt::signal::restorer()));
    if r < 0 { Err(()) } else { Ok(r as Handler) }
}

#[unsafe(no_mangle)]
pub extern "C" fn signal(s: c_int, h: Handler) -> Handler {
    set_handler(s, h).unwrap_or(SIG_ERR)
}

#[repr(C)]
pub struct sigaction {
    sa_handler: Handler,
    sa_mask: sigset_t,
    sa_flags: c_int,
    sa_restorer: usize,
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn sigaction(s: c_int, act: *const sigaction, old: *mut sigaction) -> c_int {
    if !valid(s) {
        set_errno(EINVAL);
        return -1;
    }
    let prev = if act.is_null() {
        // Read the handler by setting it back to what it was.
        let Ok(p) = set_handler(s, abi::sig::DFL) else { return -1 };
        if set_handler(s, p).is_err() {
            return -1;
        }
        p
    } else {
        match set_handler(s, unsafe { (*act).sa_handler }) {
            Ok(p) => p,
            Err(()) => return -1,
        }
    };
    if !old.is_null() {
        unsafe { *old = sigaction { sa_handler: prev, sa_mask: 0, sa_flags: 0, sa_restorer: 0 } };
    }
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn sigprocmask(how: c_int, set: *const sigset_t, old: *mut sigset_t) -> c_int {
    let (how, mask) = if set.is_null() {
        (abi::sig::BLOCK, 0)
    } else {
        let h = match how {
            0 => abi::sig::BLOCK,
            1 => abi::sig::UNBLOCK,
            2 => abi::sig::SETMASK,
            _ => {
                set_errno(EINVAL);
                return -1;
            }
        };
        (h, unsafe { *set })
    };
    let r = sysret(call2(sys::SIG_MASK, how, mask as usize));
    if r < 0 {
        return -1;
    }
    if !old.is_null() {
        unsafe { *old = r as u64 };
    }
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_sigmask(how: c_int, set: *const sigset_t, old: *mut sigset_t) -> c_int {
    if unsafe { sigprocmask(how, set, old) } < 0 { crate::errno() } else { 0 }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn sigemptyset(s: *mut sigset_t) -> c_int {
    unsafe { *s = 0 };
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn sigfillset(s: *mut sigset_t) -> c_int {
    unsafe { *s = !1 };
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn sigaddset(s: *mut sigset_t, n: c_int) -> c_int {
    if !valid(n) {
        set_errno(EINVAL);
        return -1;
    }
    unsafe { *s |= 1 << n };
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn sigdelset(s: *mut sigset_t, n: c_int) -> c_int {
    if !valid(n) {
        set_errno(EINVAL);
        return -1;
    }
    unsafe { *s &= !(1 << n) };
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn sigismember(s: *const sigset_t, n: c_int) -> c_int {
    if !valid(n) {
        set_errno(EINVAL);
        return -1;
    }
    (unsafe { *s } >> n & 1) as c_int
}

#[unsafe(no_mangle)]
pub extern "C" fn kill(pid: c_int, s: c_int) -> c_int {
    // Process groups (pid 0 or below) do not exist.
    if pid <= 0 {
        set_errno(abi::err::ESRCH as c_int);
        return -1;
    }
    if s != 0 && !valid(s) {
        set_errno(EINVAL);
        return -1;
    }
    sysret(call2(sys::SIG_SEND, pid as usize, s as usize)) as c_int
}

#[unsafe(no_mangle)]
pub extern "C" fn raise(s: c_int) -> c_int {
    kill(rt::proc::getpid() as c_int, s)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn psignal(s: c_int, msg: *const core::ffi::c_char) {
    let m = unsafe { crate::cstr(crate::string::strsignal(s)) };
    let pre = unsafe { crate::cstr(msg) };
    if pre.is_empty() {
        crate::stdio::err_line(&[m]);
    } else {
        crate::stdio::err_line(&[pre, b": ", m]);
    }
}

/// There is no alarm timer: `alarm` cannot fail, so it does nothing and
/// reports no earlier alarm.
#[unsafe(no_mangle)]
pub extern "C" fn alarm(_secs: core::ffi::c_uint) -> core::ffi::c_uint {
    0
}
