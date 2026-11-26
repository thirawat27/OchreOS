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

/// Start a thread running `f`. Returns its thread id.
pub fn spawn(f: impl FnOnce() + Send + 'static) -> Result<u32, isize> {
    let stack = crate::heap::mmap(STACK, abi::mmap::READ | abi::mmap::WRITE).ok_or(-abi::err::ENOMEM)?;
    let b: Box<Box<dyn FnOnce() + Send>> = Box::new(Box::new(f));
    let arg = Box::into_raw(b) as usize;
    let r = sys::call3(sys::THREAD_CREATE, trampoline as *const () as usize, stack + STACK, arg);
    sys::check(r).map(|t| t as u32)
}
