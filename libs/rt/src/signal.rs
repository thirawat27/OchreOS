//! POSIX signals: handlers, blocking, sending.
//!
//! ```ignore
//! extern "C" fn on_term(sig: u32) { /* ... */ }
//! rt::signal::handle(abi::sig::TERM, on_term)?;
//! rt::signal::send(pid, abi::sig::TERM)?;
//! ```
//!
//! A handler runs on the interrupted thread's stack with its own signal
//! blocked; when it returns, the [`restorer`] stub asks the kernel to resume
//! the interrupted code exactly where it was (registers and FPU state
//! included). Handlers should do little: set an atomic flag, write to a pipe.

use crate::sys::{call0, call2, call3, check};
use abi::{sig, sys};

pub type Handler = extern "C" fn(u32);

// The restorer is entered by the handler's return with the stack pointer at
// the kernel's signal frame; it must not touch the stack before SIG_RETURN.
#[cfg(target_arch = "x86_64")]
core::arch::global_asm!(
    ".global ochre_sig_restorer",
    "ochre_sig_restorer:",
    "    mov eax, {n}",
    "    syscall",
    "    ud2",
    n = const sys::SIG_RETURN,
);

#[cfg(target_arch = "aarch64")]
core::arch::global_asm!(
    ".global ochre_sig_restorer",
    "ochre_sig_restorer:",
    "    mov x8, #{n}",
    "    svc #0",
    "    brk #0",
    n = const sys::SIG_RETURN,
);

unsafe extern "C" {
    fn ochre_sig_restorer();
}

/// Address of the stub that returns from a handler.
pub fn restorer() -> usize {
    ochre_sig_restorer as *const () as usize
}

fn set(s: u32, h: usize) -> Result<usize, isize> {
    check(call3(sys::SIG_ACTION, s as usize, h, restorer()))
}

/// Run `h` when signal `s` arrives. Returns the previous handler value.
pub fn handle(s: u32, h: Handler) -> Result<usize, isize> {
    set(s, h as usize)
}

/// Ignore signal `s`.
pub fn ignore(s: u32) -> Result<usize, isize> {
    set(s, sig::IGN)
}

/// Restore the default action for `s`.
pub fn default(s: u32) -> Result<usize, isize> {
    set(s, sig::DFL)
}

/// Block the signals in `set` for this thread; returns the previous blocked set.
pub fn block(set: u64) -> Result<u64, isize> {
    check(call2(sys::SIG_MASK, sig::BLOCK, set as usize)).map(|m| m as u64)
}

/// Unblock the signals in `set`; pending ones are delivered right away.
pub fn unblock(set: u64) -> Result<u64, isize> {
    check(call2(sys::SIG_MASK, sig::UNBLOCK, set as usize)).map(|m| m as u64)
}

/// Replace this thread's blocked set.
pub fn set_mask(set: u64) -> Result<u64, isize> {
    check(call2(sys::SIG_MASK, sig::SETMASK, set as usize)).map(|m| m as u64)
}

/// Send signal `s` to process `pid` (0 only checks that `pid` exists).
pub fn send(pid: u32, s: u32) -> Result<(), isize> {
    check(call2(sys::SIG_SEND, pid as usize, s as usize)).map(|_| ())
}

/// Send signal `s` to the calling process.
pub fn raise(s: u32) -> Result<(), isize> {
    send(crate::proc::getpid(), s)
}

/// Issue `SIG_RETURN` outside a handler (for tests: the kernel must end the
/// process, because there is no signal frame).
pub fn bogus_return() -> isize {
    call0(sys::SIG_RETURN)
}
