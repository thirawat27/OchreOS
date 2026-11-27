//! `setjmp.h` (C11 7.13, POSIX `sigsetjmp`). `jmp_buf` holds the
//! registers the calling convention says a function must preserve, the
//! stack pointer and the return address; `sigjmp_buf` adds the blocked
//! signals. Layout (64-bit words): x86-64 rbx, rbp, r12-r15, rsp, return
//! address; AArch64 x19-x28, x29, x30, sp, d8-d15. Word 22 says whether a
//! signal mask was saved, word 23 holds it.

use core::ffi::c_int;

#[cfg(target_arch = "x86_64")]
core::arch::global_asm!(
    ".global setjmp",
    ".global _setjmp",
    "setjmp:",
    "_setjmp:",
    "    mov [rdi], rbx",
    "    mov [rdi + 8], rbp",
    "    mov [rdi + 16], r12",
    "    mov [rdi + 24], r13",
    "    mov [rdi + 32], r14",
    "    mov [rdi + 40], r15",
    "    lea rdx, [rsp + 8]",
    "    mov [rdi + 48], rdx",
    "    mov rdx, [rsp]",
    "    mov [rdi + 56], rdx",
    "    xor eax, eax",
    "    ret",
    ".global longjmp",
    ".global _longjmp",
    "longjmp:",
    "_longjmp:",
    "    mov eax, esi",
    "    test eax, eax",
    "    jnz 1f",
    "    inc eax",
    "1:",
    "    mov rbx, [rdi]",
    "    mov rbp, [rdi + 8]",
    "    mov r12, [rdi + 16]",
    "    mov r13, [rdi + 24]",
    "    mov r14, [rdi + 32]",
    "    mov r15, [rdi + 40]",
    "    mov rsp, [rdi + 48]",
    "    jmp qword ptr [rdi + 56]",
);

#[cfg(target_arch = "aarch64")]
core::arch::global_asm!(
    ".global setjmp",
    ".global _setjmp",
    "setjmp:",
    "_setjmp:",
    "    stp x19, x20, [x0, #0]",
    "    stp x21, x22, [x0, #16]",
    "    stp x23, x24, [x0, #32]",
    "    stp x25, x26, [x0, #48]",
    "    stp x27, x28, [x0, #64]",
    "    stp x29, x30, [x0, #80]",
    "    mov x2, sp",
    "    str x2, [x0, #96]",
    "    stp d8, d9, [x0, #104]",
    "    stp d10, d11, [x0, #120]",
    "    stp d12, d13, [x0, #136]",
    "    stp d14, d15, [x0, #152]",
    "    mov w0, #0",
    "    ret",
    ".global longjmp",
    ".global _longjmp",
    "longjmp:",
    "_longjmp:",
    "    ldp x19, x20, [x0, #0]",
    "    ldp x21, x22, [x0, #16]",
    "    ldp x23, x24, [x0, #32]",
    "    ldp x25, x26, [x0, #48]",
    "    ldp x27, x28, [x0, #64]",
    "    ldp x29, x30, [x0, #80]",
    "    ldr x2, [x0, #96]",
    "    mov sp, x2",
    "    ldp d8, d9, [x0, #104]",
    "    ldp d10, d11, [x0, #120]",
    "    ldp d12, d13, [x0, #136]",
    "    ldp d14, d15, [x0, #152]",
    "    cmp w1, #0",
    "    csinc w0, w1, wzr, ne",
    "    br x30",
);

unsafe extern "C" {
    fn setjmp(env: *mut u64) -> c_int;
    fn longjmp(env: *mut u64, v: c_int) -> !;
}

/// `sigsetjmp` must return twice, so it is the assembly `setjmp` reached
/// through a header macro that first saves the mask: `sigsetjmp(env, save)`
/// is `(__ochre_sigsave(env, save), setjmp(env))`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __ochre_sigsave(env: *mut u64, save: c_int) -> c_int {
    unsafe {
        *env.add(22) = (save != 0) as u64;
        if save != 0 {
            *env.add(23) = rt::signal::block(0).unwrap_or(0);
        }
    }
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn siglongjmp(env: *mut u64, v: c_int) -> ! {
    unsafe {
        if *env.add(22) != 0 {
            let _ = rt::signal::set_mask(*env.add(23));
        }
        longjmp(env, v)
    }
}

// Referenced so the symbols stay in the archive's index for C programs.
#[used]
static KEEP: [unsafe extern "C" fn(*mut u64) -> c_int; 1] = [setjmp];
