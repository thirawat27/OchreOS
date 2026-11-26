//! Entry points for C variadic functions (printf, scanf, ...).
//!
//! Stable Rust cannot define C-variadic functions, but the Windows x64
//! convention makes them easy to receive by hand: the caller always reserves
//! 32 bytes of "home" space above the return address for the four register
//! arguments, and passes floating point varargs in the integer registers as
//! well. A trampoline therefore stores RCX, RDX, R8 and R9 into the home
//! space, after which all arguments sit in consecutive 8-byte slots starting
//! at `[rsp + 8]`. It then calls the Rust implementation with a pointer to
//! the first slot (a [`super::fmt::Va`]) in its own new frame, so the
//! implementation's home space does not overwrite the spilled arguments.

/// Define `pub unsafe extern "win64" fn $name()` that forwards its whole
/// argument list to `$imp(args: *const u64) -> u64` (the integer return value
/// passes through RAX unchanged).
macro_rules! variadic {
    ($($name:ident => $imp:path;)*) => {
        $(
            #[unsafe(naked)]
            pub unsafe extern "win64" fn $name() {
                core::arch::naked_asm!(
                    "mov [rsp + 8], rcx",
                    "mov [rsp + 16], rdx",
                    "mov [rsp + 24], r8",
                    "mov [rsp + 32], r9",
                    "sub rsp, 40",
                    "lea rcx, [rsp + 48]",
                    "call {imp}",
                    "add rsp, 40",
                    "ret",
                    imp = sym $imp,
                );
            }
        )*
    };
}

pub(crate) use variadic;

/// Call a program function pointer that takes no arguments and returns an int.
///
/// # Safety
/// `f` must be a valid Windows x64 function.
pub unsafe fn call0(f: usize) -> u64 {
    let f: extern "win64" fn() -> u64 = unsafe { core::mem::transmute(f) };
    f()
}

/// # Safety
/// `f` must be a valid Windows x64 function taking one argument.
pub unsafe fn call1(f: usize, a: u64) -> u64 {
    let f: extern "win64" fn(u64) -> u64 = unsafe { core::mem::transmute(f) };
    f(a)
}

/// # Safety
/// `f` must be a valid Windows x64 function taking two arguments.
pub unsafe fn call2(f: usize, a: u64, b: u64) -> u64 {
    let f: extern "win64" fn(u64, u64) -> u64 = unsafe { core::mem::transmute(f) };
    f(a, b)
}

/// # Safety
/// `f` must be a valid Windows x64 function taking three arguments.
pub unsafe fn call3(f: usize, a: u64, b: u64, c: u64) -> u64 {
    let f: extern "win64" fn(u64, u64, u64) -> u64 = unsafe { core::mem::transmute(f) };
    f(a, b, c)
}
