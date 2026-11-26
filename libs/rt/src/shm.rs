//! Shared memory between processes, and mapping files.
//!
//! ```ignore
//! let fd = rt::shm::create(4096)?;           // zero-filled object
//! let p = rt::shm::map(fd, 4096, READ | WRITE, 0)? as *mut u8;
//! // pass `fd` to a child at spawn (e.g. as its stdin); it maps the same pages
//! ```

use crate::sys::{call1, call4, check};
use abi::sys;

/// A new shared memory object of `len` bytes; returns its descriptor.
pub fn create(len: usize) -> Result<usize, isize> {
    check(call1(sys::SHM_CREATE, len))
}

/// Map `len` bytes of descriptor `fd` from `offset` (page aligned) with `prot`
/// (`abi::mmap` bits). Shared memory is shared; a file is a private copy.
pub fn map(fd: usize, len: usize, prot: usize, offset: usize) -> Result<usize, isize> {
    check(call4(sys::MMAP_FD, fd, len, prot, offset))
}
