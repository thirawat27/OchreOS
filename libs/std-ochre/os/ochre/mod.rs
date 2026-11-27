//! Ochre-specific additions to the standard library.
#![stable(feature = "rust1", since = "1.0.0")]

use crate::sys::pal::{abi, call};

/// Write a line to the system log (what System Log and the serial console show).
#[stable(feature = "rust1", since = "1.0.0")]
pub fn log(msg: &str) {
    call(abi::sys::LOG, msg.as_ptr() as usize, msg.len(), 0);
}
