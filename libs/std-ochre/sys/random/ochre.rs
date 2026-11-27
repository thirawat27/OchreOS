//! Random bytes from the kernel's generator.

use crate::sys::pal::{abi, call};

pub fn fill_bytes(bytes: &mut [u8]) {
    call(abi::sys::GETRANDOM, bytes.as_mut_ptr() as usize, bytes.len(), 0);
}
