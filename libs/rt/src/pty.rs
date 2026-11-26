//! Pseudo-terminals: the Terminal app holds the master end, the programs it
//! runs get the slave end as standard I/O.
//!
//! ```ignore
//! if rt::pty::is_terminal(0) {
//!     let m = rt::pty::mode(0)?;
//!     rt::pty::set_mode(0, m & !(pty::ICANON | pty::ECHO))?; // raw keys
//! }
//! ```

use crate::sys::{call2, call3, check};
use abi::{pty, sys};

pub use abi::pty::{DEFAULT_MODE, ECHO, ICANON, ICRNL, ISIG, MASTER_NONBLOCK, MAX_LINE, ONLCR};

/// A new terminal: (master, slave).
pub fn open(flags: usize) -> Result<(usize, usize), isize> {
    let mut fds = [0u32; 2];
    check(call2(sys::PTY_OPEN, fds.as_mut_ptr() as usize, flags))?;
    Ok((fds[0] as usize, fds[1] as usize))
}

fn ctl(fd: usize, cmd: usize, arg: usize) -> Result<usize, isize> {
    check(call3(sys::PTY_CTL, fd, cmd, arg))
}

/// Whether descriptor `fd` is a terminal.
pub fn is_terminal(fd: usize) -> bool {
    mode(fd).is_ok()
}

/// Mode bits (`ECHO`, `ICANON`, ...).
pub fn mode(fd: usize) -> Result<usize, isize> {
    ctl(fd, pty::cmd::GET_MODE, 0)
}

pub fn set_mode(fd: usize, mode: usize) -> Result<(), isize> {
    ctl(fd, pty::cmd::SET_MODE, mode).map(|_| ())
}

/// (rows, columns).
pub fn size(fd: usize) -> Result<(u16, u16), isize> {
    ctl(fd, pty::cmd::GET_SIZE, 0).map(|v| ((v >> 16) as u16, v as u16))
}

/// Set the size; the foreground program gets `SIGWINCH` when it changes.
pub fn set_size(fd: usize, rows: u16, cols: u16) -> Result<(), isize> {
    ctl(fd, pty::cmd::SET_SIZE, ((rows as usize) << 16) | cols as usize).map(|_| ())
}

/// The process that gets the terminal's signals (Ctrl+C, resize, hang-up).
pub fn set_foreground(fd: usize, pid: u32) -> Result<(), isize> {
    ctl(fd, pty::cmd::SET_FG, pid as usize).map(|_| ())
}

pub fn foreground(fd: usize) -> Result<u32, isize> {
    ctl(fd, pty::cmd::GET_FG, 0).map(|p| p as u32)
}
