//! Pipes (PIPE) for child processes' standard streams.

use crate::fmt;
use crate::io::{self, BorrowedCursor, IoSlice, IoSliceMut};
use crate::sys::pal::{abi, call, cvt};

pub struct Pipe(pub(crate) usize);

pub fn pipe() -> io::Result<(Pipe, Pipe)> {
    let mut fds = [0u32; 2];
    cvt(call(abi::sys::PIPE, fds.as_mut_ptr() as usize, 0, 0))?;
    Ok((Pipe(fds[0] as usize), Pipe(fds[1] as usize)))
}

impl Pipe {
    pub fn fd(&self) -> usize {
        self.0
    }
    pub fn try_clone(&self) -> io::Result<Self> {
        cvt(call(abi::sys::DUP, self.0, 0, 0)).map(Pipe)
    }
    pub fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        cvt(call(abi::sys::READ, self.0, buf.as_mut_ptr() as usize, buf.len()))
    }
    pub fn read_buf(&self, cursor: BorrowedCursor<'_, u8>) -> io::Result<()> {
        crate::io::default_read_buf(|b| self.read(b), cursor)
    }
    pub fn read_vectored(&self, bufs: &mut [IoSliceMut<'_>]) -> io::Result<usize> {
        crate::io::default_read_vectored(|b| self.read(b), bufs)
    }
    pub fn is_read_vectored(&self) -> bool {
        false
    }
    pub fn read_to_end(&self, buf: &mut Vec<u8>) -> io::Result<usize> {
        let start = buf.len();
        let mut chunk = [0u8; 4096];
        loop {
            match self.read(&mut chunk) {
                Ok(0) => return Ok(buf.len() - start),
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
    }
    pub fn write(&self, buf: &[u8]) -> io::Result<usize> {
        cvt(call(abi::sys::WRITE, self.0, buf.as_ptr() as usize, buf.len()))
    }
    pub fn write_vectored(&self, bufs: &[IoSlice<'_>]) -> io::Result<usize> {
        crate::io::default_write_vectored(|b| self.write(b), bufs)
    }
    pub fn is_write_vectored(&self) -> bool {
        false
    }
    pub fn diverge(&self) -> ! {
        panic!("a pipe cannot be turned into a standard stream on Ochre")
    }
}

impl Drop for Pipe {
    fn drop(&mut self) {
        call(abi::sys::CLOSE, self.0, 0, 0);
    }
}

impl fmt::Debug for Pipe {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Pipe").field(&self.0).finish()
    }
}
