//! Threads: THREAD_CREATE with a stack mapped here. A thread ends by
//! setting the `done` word at the bottom of its stack mapping, waking
//! joiners and calling THREAD_EXIT, all in a few instructions that do not
//! touch the stack, so the joiner may unmap the stack as soon as it sees
//! `done`.

use crate::io;
use crate::num::NonZeroUsize;
use crate::sync::atomic::{AtomicU32, Ordering};
use crate::sys::pal::{abi, call, cvt};
use crate::thread::ThreadInit;
use crate::time::Duration;

pub const DEFAULT_MIN_STACK_SIZE: usize = 256 * 1024;
const PAGE: usize = 4096;

pub struct Thread {
    base: usize,
    len: usize,
}

unsafe impl Send for Thread {}
unsafe impl Sync for Thread {}

struct Start {
    init: crate::boxed::Box<ThreadInit>,
    done: usize,
}

extern "C" fn thread_start(arg: usize) -> ! {
    let done = unsafe {
        let start = crate::boxed::Box::from_raw(arg as *mut Start);
        let done = start.done;
        let rust_start = start.init.init();
        rust_start();
        crate::sys::pal::tls::destroy_tls();
        done
    };
    unsafe { finish(done) }
}

/// Set `*done = 1`, wake joiners, end the thread: registers only.
unsafe fn finish(done: usize) -> ! {
    #[cfg(target_arch = "x86_64")]
    unsafe {
        core::arch::asm!(
            "mov dword ptr [rdi], 1",
            "mov rax, {wake}",
            "mov rsi, 1",
            "syscall",
            "mov rax, {exit}",
            "syscall",
            "ud2",
            wake = const abi::sys::FUTEX_WAKE,
            exit = const abi::sys::THREAD_EXIT,
            in("rdi") done,
            options(noreturn)
        );
    }
    #[cfg(target_arch = "aarch64")]
    unsafe {
        core::arch::asm!(
            "mov w9, #1",
            "stlr w9, [x0]",
            "mov x8, #{wake}",
            "mov x1, #1",
            "svc #0",
            "mov x8, #{exit}",
            "svc #0",
            "brk #0",
            wake = const abi::sys::FUTEX_WAKE,
            exit = const abi::sys::THREAD_EXIT,
            in("x0") done,
            options(noreturn)
        );
    }
}

impl Thread {
    pub unsafe fn new(stack: usize, init: crate::boxed::Box<ThreadInit>) -> io::Result<Thread> {
        let len = (stack.max(DEFAULT_MIN_STACK_SIZE) + PAGE - 1) / PAGE * PAGE + PAGE;
        let base = cvt(call(abi::sys::MMAP, len, abi::mmap::READ | abi::mmap::WRITE, 0))?;
        // The lowest word of the mapping is `done` (fresh mappings are zero).
        let arg = crate::boxed::Box::into_raw(crate::boxed::Box::new(Start { init, done: base })) as usize;
        let r = call(abi::sys::THREAD_CREATE, thread_start as usize, base + len, arg);
        if r < 0 {
            drop(unsafe { crate::boxed::Box::from_raw(arg as *mut Start) });
            call(abi::sys::MUNMAP, base, len, 0);
            return Err(io::Error::from_raw_os_error((-r) as i32));
        }
        Ok(Thread { base, len })
    }

    pub fn join(self) {
        let done = unsafe { &*(self.base as *const AtomicU32) };
        while done.load(Ordering::Acquire) == 0 {
            call(abi::sys::FUTEX_WAIT, self.base, 0, usize::MAX);
        }
        call(abi::sys::MUNMAP, self.base, self.len, 0);
    }
}

pub fn available_parallelism() -> io::Result<NonZeroUsize> {
    let mut i: abi::SysInfo = unsafe { core::mem::zeroed() };
    cvt(call(abi::sys::SYSINFO, &mut i as *mut abi::SysInfo as usize, 0, 0))?;
    NonZeroUsize::new(i.ncpu as usize).ok_or(io::Error::UNSUPPORTED_PLATFORM)
}

pub fn sleep(dur: Duration) {
    let mut ms = dur.as_millis();
    if dur.subsec_nanos() % 1_000_000 != 0 {
        ms += 1;
    }
    while ms > 0 {
        let step = ms.min(u32::MAX as u128) as usize;
        call(abi::sys::SLEEP, step, 0, 0);
        ms -= step as u128;
    }
}

pub fn yield_now() {
    call(abi::sys::YIELD, 0, 0, 0);
}
