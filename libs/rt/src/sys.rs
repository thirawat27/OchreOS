//! Raw system calls.

pub use abi::sys::*;

#[cfg(target_arch = "x86_64")]
/// Raw system call.
///
/// # Safety
/// The arguments must be valid for call `n`: pointers the kernel reads or
/// writes must refer to memory the caller owns for that purpose.
#[inline(always)]
pub unsafe fn syscall6(n: usize, a0: usize, a1: usize, a2: usize, a3: usize, a4: usize, a5: usize) -> isize {
    let ret: isize;
    unsafe {
        core::arch::asm!(
            "syscall",
            inlateout("rax") n as isize => ret,
            in("rdi") a0, in("rsi") a1, in("rdx") a2, in("r10") a3, in("r8") a4, in("r9") a5,
            out("rcx") _, out("r11") _,
            options(nostack)
        );
    }
    ret
}

#[cfg(target_arch = "aarch64")]
/// Raw system call.
///
/// # Safety
/// The arguments must be valid for call `n`: pointers the kernel reads or
/// writes must refer to memory the caller owns for that purpose.
#[inline(always)]
pub unsafe fn syscall6(n: usize, a0: usize, a1: usize, a2: usize, a3: usize, a4: usize, a5: usize) -> isize {
    let ret: isize;
    unsafe {
        core::arch::asm!(
            "svc #0",
            in("x8") n,
            inlateout("x0") a0 as isize => ret,
            in("x1") a1, in("x2") a2, in("x3") a3, in("x4") a4, in("x5") a5,
            options(nostack)
        );
    }
    ret
}

#[inline(always)]
pub fn call0(n: usize) -> isize {
    unsafe { syscall6(n, 0, 0, 0, 0, 0, 0) }
}
#[inline(always)]
pub fn call1(n: usize, a: usize) -> isize {
    unsafe { syscall6(n, a, 0, 0, 0, 0, 0) }
}
#[inline(always)]
pub fn call2(n: usize, a: usize, b: usize) -> isize {
    unsafe { syscall6(n, a, b, 0, 0, 0, 0) }
}
#[inline(always)]
pub fn call3(n: usize, a: usize, b: usize, c: usize) -> isize {
    unsafe { syscall6(n, a, b, c, 0, 0, 0) }
}
#[inline(always)]
pub fn call4(n: usize, a: usize, b: usize, c: usize, d: usize) -> isize {
    unsafe { syscall6(n, a, b, c, d, 0, 0) }
}
#[inline(always)]
pub fn call5(n: usize, a: usize, b: usize, c: usize, d: usize, e: usize) -> isize {
    unsafe { syscall6(n, a, b, c, d, e, 0) }
}

/// Convert a raw syscall return into a Result.
#[inline]
pub fn check(r: isize) -> Result<usize, isize> {
    if r < 0 { Err(r) } else { Ok(r as usize) }
}
