//! Processes.

use alloc::string::String;
use alloc::vec::Vec;

use crate::sys::{self, call1, call2, call4, check};

pub fn exit(code: i32) -> ! {
    call1(sys::EXIT, code as usize);
    loop {
        core::hint::spin_loop();
    }
}

pub fn getpid() -> u32 {
    call1(sys::GETPID, 0) as u32
}

/// Start a program. `path` may be absolute or a bare app name (searched in
/// /sys/apps and /home/apps).
pub fn spawn(path: &str, args: &[&str]) -> Result<u32, isize> {
    let mut a = String::new();
    for x in args {
        a.push_str(x);
        a.push('\0');
    }
    check(call4(sys::SPAWN, path.as_ptr() as usize, path.len(), a.as_ptr() as usize, a.len())).map(|p| p as u32)
}

pub fn kill(pid: u32) -> Result<(), isize> {
    check(call1(sys::KILL, pid as usize)).map(|_| ())
}

/// Wait for a process to exit and return its exit code.
pub fn wait(pid: u32) -> Result<i32, isize> {
    let mut code: i32 = 0;
    check(sys::call3(sys::WAIT, pid as usize, usize::MAX, &mut code as *mut i32 as usize)).map(|_| code)
}

/// Like [`wait`] with a timeout in milliseconds.
pub fn wait_timeout(pid: u32, ms: u64) -> Result<i32, isize> {
    let mut code: i32 = 0;
    check(sys::call3(sys::WAIT, pid as usize, ms as usize, &mut code as *mut i32 as usize)).map(|_| code)
}

pub fn ps() -> Vec<abi::ProcInfo> {
    let mut v = alloc::vec![abi::ProcInfo::default(); 256];
    let n = call2(sys::PS, v.as_mut_ptr() as usize, v.len());
    v.truncate((n.max(0) as usize).min(256));
    v
}

pub fn yield_now() {
    call1(sys::YIELD, 0);
}
