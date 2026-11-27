//! The working directory, home (/home) and temporary folder (/tmp).

use crate::ffi::OsString;
use crate::io;
use crate::path::{self, PathBuf};
use crate::sys::pal::abi::{err, sys};
use crate::sys::pal::{call, cvt};
use crate::sys::FromInner;

pub fn getcwd() -> io::Result<PathBuf> {
    let mut buf = vec![0u8; 512];
    loop {
        let r = call(sys::GETCWD, buf.as_mut_ptr() as usize, buf.len(), 0);
        if r == -err::ERANGE && buf.len() < 1 << 16 {
            buf.resize(buf.len() * 2, 0);
            continue;
        }
        let n = cvt(r)?;
        buf.truncate(n.min(buf.len()));
        return Ok(PathBuf::from(OsString::from_inner(crate::sys::os_str::Buf { inner: buf })));
    }
}

pub fn chdir(p: &path::Path) -> io::Result<()> {
    let s = p.to_str().ok_or(io::const_error!(io::ErrorKind::InvalidFilename, "path is not valid UTF-8"))?;
    cvt(call(sys::CHDIR, s.as_ptr() as usize, s.len(), 0)).map(|_| ())
}

pub fn temp_dir() -> PathBuf {
    PathBuf::from("/tmp")
}

pub fn home_dir() -> Option<PathBuf> {
    Some(PathBuf::from("/home"))
}
