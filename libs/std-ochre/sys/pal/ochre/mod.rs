//! Ochre: the platform layer of the standard library (system calls,
//! program entry, process exit). `abi.rs` is a copy of libs/abi made by the
//! build (`cargo gom std`), so the numbers always match the kernel's.
#![forbid(unsafe_op_in_unsafe_fn)]

#[allow(dead_code, unused_imports, unsafe_op_in_unsafe_fn)]
pub mod abi;
pub mod tls;

use crate::io as std_io;

/// Raw system call; negative results are `-errno`.
#[inline(always)]
pub unsafe fn syscall(n: usize, a0: usize, a1: usize, a2: usize, a3: usize, a4: usize) -> isize {
    let ret: isize;
    #[cfg(target_arch = "x86_64")]
    unsafe {
        core::arch::asm!(
            "syscall",
            inlateout("rax") n as isize => ret,
            in("rdi") a0, in("rsi") a1, in("rdx") a2, in("r10") a3, in("r8") a4,
            out("rcx") _, out("r11") _,
            options(nostack)
        );
    }
    #[cfg(target_arch = "aarch64")]
    unsafe {
        core::arch::asm!(
            "svc #0",
            in("x8") n,
            inlateout("x0") a0 as isize => ret,
            in("x1") a1, in("x2") a2, in("x3") a3, in("x4") a4,
            options(nostack)
        );
    }
    ret
}

/// A system call without pointers to memory the caller does not own.
pub fn call(n: usize, a0: usize, a1: usize, a2: usize) -> isize {
    unsafe { syscall(n, a0, a1, a2, 0, 0) }
}

/// A raw result as an `io::Result`.
pub fn cvt(r: isize) -> std_io::Result<usize> {
    if r < 0 { Err(std_io::Error::from_raw_os_error((-r) as i32)) } else { Ok(r as usize) }
}

// SAFETY: must be called only once during runtime initialization.
pub unsafe fn init(_argc: isize, _argv: *const *const u8, _sigpipe: u8) {}

// SAFETY: must be called only once during runtime cleanup.
pub unsafe fn cleanup() {}

pub fn unsupported<T>() -> std_io::Result<T> {
    Err(unsupported_err())
}

pub fn unsupported_err() -> std_io::Error {
    std_io::Error::UNSUPPORTED_PLATFORM
}

pub fn abort_internal() -> ! {
    // As if killed: the kernel reports the process as ended abnormally.
    exit(134)
}

pub fn exit(code: i32) -> ! {
    call(abi::sys::EXIT, code as usize, 0, 0);
    loop {
        core::hint::spin_loop();
    }
}

/// Program entry: the kernel starts here with a stack and nothing else.
/// Arguments come from a system call (see `args`), so `main` gets none.
#[unsafe(no_mangle)]
#[unsafe(link_section = ".text._start")]
pub unsafe extern "C" fn _start() -> ! {
    unsafe extern "C" {
        fn main(argc: isize, argv: *const *const u8) -> i32;
    }
    let code = unsafe { main(0, crate::ptr::null()) };
    exit(code)
}
