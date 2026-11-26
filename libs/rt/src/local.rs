//! Local stream sockets: two-way byte streams between programs on this
//! machine, found by name.
//!
//! ```ignore
//! let l = rt::local::listen("clock", 8)?;     // server
//! let c = rt::local::accept(l, 0)?;
//! let s = rt::local::connect("clock", 0)?;    // client
//! rt::fs::write_fd(s, b"time?")?;
//! ```
//!
//! Connected sockets are read and written with `rt::fs::read_fd` /
//! `write_fd`, closed with `rt::fs::close_fd` and waited on with
//! `rt::fs::poll`, like pipes.

use crate::sys::{call1, call2, call3, check};
use abi::sys;

pub use abi::local::{MAX_BACKLOG, MAX_NAME, NONBLOCK};

/// Listen under `name` with room for `backlog` waiting connections.
pub fn listen(name: &str, backlog: usize) -> Result<usize, isize> {
    check(call3(sys::LOCAL_LISTEN, name.as_ptr() as usize, name.len(), backlog))
}

/// Connect to the program listening under `name`.
pub fn connect(name: &str, flags: usize) -> Result<usize, isize> {
    check(call3(sys::LOCAL_CONNECT, name.as_ptr() as usize, name.len(), flags))
}

/// The next connection of listener `fd` (waits unless `NONBLOCK`).
pub fn accept(fd: usize, flags: usize) -> Result<usize, isize> {
    check(call2(sys::LOCAL_ACCEPT, fd, flags))
}

/// Two sockets connected to each other.
pub fn pair(flags: usize) -> Result<(usize, usize), isize> {
    let mut fds = [0u32; 2];
    check(call2(sys::SOCKETPAIR, fds.as_mut_ptr() as usize, flags))?;
    Ok((fds[0] as usize, fds[1] as usize))
}

/// Process id of the program at the other end of connected socket `fd`.
pub fn peer(fd: usize) -> Result<u32, isize> {
    check(call1(sys::LOCAL_PEER, fd)).map(|p| p as u32)
}
