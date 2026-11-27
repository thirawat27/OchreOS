//! Command-line arguments: the kernel hands them over NUL-separated through
//! `GETARGS`. As on other systems the first is the program's name.

use crate::ffi::OsString;
use crate::sys::pal::{abi, call};
use crate::sys::os_str::Buf;
use crate::sys::FromInner;
use crate::{fmt, vec};

pub struct Args {
    iter: vec::IntoIter<OsString>,
}

pub fn args() -> Args {
    let mut buf = vec![0u8; 16 * 1024];
    let n = call(abi::sys::GETARGS, buf.as_mut_ptr() as usize, buf.len(), 0);
    let mut v: Vec<OsString> = vec![OsString::from_inner(Buf { inner: b"program".to_vec() })];
    if n > 0 {
        buf.truncate((n as usize).min(buf.len()));
        for a in buf.split(|&b| b == 0).filter(|s| !s.is_empty()) {
            v.push(OsString::from_inner(Buf { inner: a.to_vec() }));
        }
    }
    Args { iter: v.into_iter() }
}

impl fmt::Debug for Args {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.iter.as_slice()).finish()
    }
}

impl Iterator for Args {
    type Item = OsString;
    fn next(&mut self) -> Option<OsString> {
        self.iter.next()
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        self.iter.size_hint()
    }
}

impl DoubleEndedIterator for Args {
    fn next_back(&mut self) -> Option<OsString> {
        self.iter.next_back()
    }
}

impl ExactSizeIterator for Args {
    fn len(&self) -> usize {
        self.iter.len()
    }
}
