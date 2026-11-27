//! Futexes: the kernel's FUTEX_WAIT (sleep while the word holds a value)
//! and FUTEX_WAKE (returns how many waiters it woke).

use crate::sync::atomic::Atomic;
use crate::sys::pal::{abi, call};
use crate::time::Duration;

pub type Futex = Atomic<Primitive>;
pub type Primitive = u32;
pub type SmallFutex = Atomic<SmallPrimitive>;
pub type SmallPrimitive = u32;

/// Wait while `*futex == expected`; false if the time ran out.
pub fn futex_wait(futex: &Atomic<u32>, expected: u32, timeout: Option<Duration>) -> bool {
    let ms = match timeout {
        // Round up so a wait is never shorter than asked.
        Some(d) => (d.as_millis() + (d.subsec_nanos() % 1_000_000 != 0) as u128).min(usize::MAX as u128 - 1) as usize,
        None => usize::MAX,
    };
    let r = call(abi::sys::FUTEX_WAIT, futex.as_ptr() as usize, expected as usize, ms);
    r != -abi::err::ETIMEDOUT
}

/// Wake a waiter; true if one was waiting.
pub fn futex_wake(futex: &Atomic<u32>) -> bool {
    call(abi::sys::FUTEX_WAKE, futex.as_ptr() as usize, 1, 0) > 0
}

pub fn futex_wake_all(futex: &Atomic<u32>) {
    call(abi::sys::FUTEX_WAKE, futex.as_ptr() as usize, usize::MAX, 0);
}
