//! Sleeping and yielding (threads come later).

use crate::sys::pal::{abi, call};
use crate::time::Duration;

pub fn sleep(dur: Duration) {
    // The kernel sleeps in milliseconds; round up so a sleep is never short.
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
