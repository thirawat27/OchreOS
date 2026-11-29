//! Threads.

use alloc::boxed::Box;

use crate::sys;

const STACK: usize = 256 * 1024;

extern "C" fn trampoline(arg: usize) -> ! {
    let f: Box<Box<dyn FnOnce() + Send>> = unsafe { Box::from_raw(arg as *mut Box<dyn FnOnce() + Send>) };
    f();
    sys::call0(sys::THREAD_EXIT);
    loop {
        core::hint::spin_loop();
    }
}

/// Smallest stack [`spawn_with_stack`] gives.
const MIN_STACK: usize = 64 * 1024;

/// Start a thread running `f` on a 256 KiB stack. Returns its thread id.
pub fn spawn(f: impl FnOnce() + Send + 'static) -> Result<u32, isize> {
    spawn_with_stack(STACK, f)
}

/// Start a thread running `f` on a stack of `stack` bytes (rounded up to
/// whole pages, at least 64 KiB): for work that recurses deeply or keeps
/// large buffers on the stack (TLS handshakes, image decoding).
pub fn spawn_with_stack(stack: usize, f: impl FnOnce() + Send + 'static) -> Result<u32, isize> {
    let size = stack.max(MIN_STACK).checked_next_multiple_of(4096).ok_or(-abi::err::EINVAL)?;
    let stack = crate::heap::mmap(size, abi::mmap::READ | abi::mmap::WRITE).ok_or(-abi::err::ENOMEM)?;
    let b: Box<Box<dyn FnOnce() + Send>> = Box::new(Box::new(f));
    let arg = Box::into_raw(b) as usize;
    let r = sys::call3(sys::THREAD_CREATE, trampoline as *const () as usize, stack + size, arg);
    sys::check(r).map(|t| t as u32)
}
