//! Standard input, output and error: descriptors 0, 1 and 2.

use crate::io;
use crate::sys::pal::{abi, call, cvt};

pub struct Stdin;
pub struct Stdout;
pub struct Stderr;

fn read(fd: usize, buf: &mut [u8]) -> io::Result<usize> {
    cvt(call(abi::sys::READ, fd, buf.as_mut_ptr() as usize, buf.len()))
}
fn write(fd: usize, buf: &[u8]) -> io::Result<usize> {
    cvt(call(abi::sys::WRITE, fd, buf.as_ptr() as usize, buf.len()))
}

impl Stdin {
    pub const fn new() -> Stdin {
        Stdin
    }
}
impl io::Read for Stdin {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        read(0, buf)
    }
}

impl Stdout {
    pub const fn new() -> Stdout {
        Stdout
    }
}
impl io::Write for Stdout {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        write(1, buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Stderr {
    pub const fn new() -> Stderr {
        Stderr
    }
}
impl io::Write for Stderr {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        write(2, buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub const STDIN_BUF_SIZE: usize = 4096;

pub fn is_ebadf(err: &io::Error) -> bool {
    err.raw_os_error() == Some(abi::err::EBADF as i32)
}

pub fn panic_output() -> Option<impl io::Write> {
    Some(Stderr::new())
}
