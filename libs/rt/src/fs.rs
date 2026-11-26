//! Files and directories.

use alloc::string::String;
use alloc::vec::Vec;

use crate::sys::{self, call1, call2, call3, call4, check};
use abi::{DirEntry, Stat, open};

pub type Result<T> = core::result::Result<T, isize>;

pub struct File {
    fd: usize,
}

impl File {
    pub fn open(path: &str, flags: usize) -> Result<File> {
        check(call3(sys::OPEN, path.as_ptr() as usize, path.len(), flags)).map(|fd| File { fd })
    }
    pub fn open_read(path: &str) -> Result<File> {
        File::open(path, open::READ)
    }
    pub fn create(path: &str) -> Result<File> {
        File::open(path, open::WRITE | open::CREATE | open::TRUNCATE)
    }
    /// Take ownership of an open descriptor (closed when dropped).
    pub fn from_fd(fd: usize) -> File {
        File { fd }
    }
    pub fn fd(&self) -> usize {
        self.fd
    }
    pub fn read(&self, buf: &mut [u8]) -> Result<usize> {
        check(call3(sys::READ, self.fd, buf.as_mut_ptr() as usize, buf.len()))
    }
    pub fn write(&self, buf: &[u8]) -> Result<usize> {
        check(call3(sys::WRITE, self.fd, buf.as_ptr() as usize, buf.len()))
    }
    pub fn write_all(&self, mut buf: &[u8]) -> Result<()> {
        while !buf.is_empty() {
            let n = self.write(buf)?;
            if n == 0 {
                return Err(-abi::err::EIO);
            }
            buf = &buf[n..];
        }
        Ok(())
    }
    /// Set the file's size (growing fills with zeros).
    pub fn set_len(&self, size: u64) -> Result<()> {
        check(call2(sys::FTRUNCATE, self.fd, size as usize)).map(|_| ())
    }
    /// Size and times of the open file.
    pub fn stat(&self) -> Result<abi::Stat> {
        let mut st = abi::Stat::default();
        check(call2(sys::FSTAT, self.fd, &mut st as *mut abi::Stat as usize)).map(|_| st)
    }
    pub fn seek(&self, off: i64, whence: usize) -> Result<u64> {
        check(call3(sys::SEEK, self.fd, off as usize, whence)).map(|v| v as u64)
    }
    pub fn read_to_end(&self) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        let mut buf = alloc::vec![0u8; 64 * 1024];
        loop {
            let n = self.read(&mut buf)?;
            if n == 0 {
                break;
            }
            out.extend_from_slice(&buf[..n]);
        }
        Ok(out)
    }
    pub fn sync(&self) -> Result<()> {
        check(call1(sys::FSYNC, self.fd)).map(|_| ())
    }
}

impl Drop for File {
    fn drop(&mut self) {
        call1(sys::CLOSE, self.fd);
    }
}

/// Read from a raw descriptor (a pipe end, say). 0 means end of file.
pub fn read_fd(fd: usize, buf: &mut [u8]) -> Result<usize> {
    check(call3(sys::READ, fd, buf.as_mut_ptr() as usize, buf.len()))
}

/// Write to a raw descriptor; returns the bytes written.
pub fn write_fd(fd: usize, buf: &[u8]) -> Result<usize> {
    check(call3(sys::WRITE, fd, buf.as_ptr() as usize, buf.len()))
}

/// Duplicate `fd` onto the lowest free descriptor.
pub fn dup(fd: usize) -> Result<usize> {
    check(call1(sys::DUP, fd))
}

/// Create symbolic link `link` pointing at `target` (stored as given).
pub fn symlink(target: &str, link: &str) -> Result<()> {
    check(call4(sys::SYMLINK, target.as_ptr() as usize, target.len(), link.as_ptr() as usize, link.len())).map(|_| ())
}

/// The target of the symbolic link at `path`.
pub fn read_link(path: &str) -> Result<String> {
    let mut buf = alloc::vec![0u8; 4096];
    let n = check(call4(sys::READLINK, path.as_ptr() as usize, path.len(), buf.as_mut_ptr() as usize, buf.len()))?;
    Ok(String::from_utf8_lossy(&buf[..n]).into_owned())
}

/// Change the working directory (relative paths are resolved against it).
pub fn chdir(path: &str) -> Result<()> {
    check(call2(sys::CHDIR, path.as_ptr() as usize, path.len())).map(|_| ())
}

/// The working directory.
pub fn getcwd() -> Result<String> {
    let mut buf = alloc::vec![0u8; 512];
    loop {
        match check(call2(sys::GETCWD, buf.as_mut_ptr() as usize, buf.len())) {
            Ok(n) => return Ok(String::from_utf8_lossy(&buf[..n]).into_owned()),
            Err(e) if e == -abi::err::ERANGE && buf.len() < 1 << 16 => buf.resize(buf.len() * 2, 0),
            Err(e) => return Err(e),
        }
    }
}

/// Wait until descriptors are ready (`None`: no time limit). Fills in each
/// entry's `revents` and returns how many have any.
pub fn poll(fds: &mut [abi::PollFd], timeout_ms: Option<u64>) -> Result<usize> {
    let t = timeout_ms.map(|ms| ms.min(usize::MAX as u64 - 1) as usize).unwrap_or(usize::MAX);
    check(call3(sys::POLL, fds.as_mut_ptr() as usize, fds.len(), t))
}

/// Close a raw descriptor.
pub fn close_fd(fd: usize) {
    call1(sys::CLOSE, fd);
}

pub fn read(path: &str) -> Result<Vec<u8>> {
    File::open_read(path)?.read_to_end()
}

pub fn read_to_string(path: &str) -> Result<String> {
    read(path).map(|v| String::from_utf8_lossy(&v).into_owned())
}

pub fn write(path: &str, data: &[u8]) -> Result<()> {
    let f = File::create(path)?;
    f.write_all(data)?;
    f.sync()
}

pub fn stat(path: &str) -> Result<Stat> {
    let mut s = Stat::default();
    check(call3(sys::STAT, path.as_ptr() as usize, path.len(), &mut s as *mut Stat as usize)).map(|_| s)
}

pub fn exists(path: &str) -> bool {
    stat(path).is_ok()
}

pub fn mkdir(path: &str) -> Result<()> {
    check(call2(sys::MKDIR, path.as_ptr() as usize, path.len())).map(|_| ())
}

pub fn remove(path: &str) -> Result<()> {
    check(call2(sys::UNLINK, path.as_ptr() as usize, path.len())).map(|_| ())
}

pub fn rename(from: &str, to: &str) -> Result<()> {
    check(call4(sys::RENAME, from.as_ptr() as usize, from.len(), to.as_ptr() as usize, to.len())).map(|_| ())
}

pub fn read_dir(path: &str) -> Result<Vec<DirEntry>> {
    let f = File::open(path, open::READ | open::DIRECTORY)?;
    let mut out = Vec::new();
    let mut buf = alloc::vec![DirEntry::default(); 32];
    loop {
        let n = check(call3(sys::READDIR, f.fd, buf.as_mut_ptr() as usize, buf.len()))?;
        if n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n]);
    }
    Ok(out)
}

/// Copy a file (or directory tree). Symbolic links are copied as links.
pub fn copy(from: &str, to: &str) -> Result<()> {
    let st = lstat(from)?;
    if st.is_link != 0 {
        return symlink(&read_link(from)?, to);
    }
    if st.is_dir != 0 {
        let _ = mkdir(to);
        for e in read_dir(from)? {
            copy(&join(from, e.name()), &join(to, e.name()))?;
        }
        return Ok(());
    }
    let src = File::open_read(from)?;
    let dst = File::create(to)?;
    let mut buf = alloc::vec![0u8; 64 * 1024];
    loop {
        let n = src.read(&mut buf)?;
        if n == 0 {
            break;
        }
        dst.write_all(&buf[..n])?;
    }
    dst.sync()
}

/// Status of `path` without following a symbolic link at its end.
pub fn lstat(path: &str) -> Result<Stat> {
    let mut st = Stat::default();
    check(call3(sys::LSTAT, path.as_ptr() as usize, path.len(), &mut st as *mut Stat as usize)).map(|_| st)
}

/// Remove a file or a directory tree. A symbolic link is removed itself,
/// never followed: deleting a folder must not empty the folders its links
/// point to.
pub fn remove_all(path: &str) -> Result<()> {
    let st = lstat(path)?;
    if st.is_dir != 0 && st.is_link == 0 {
        for e in read_dir(path)? {
            remove_all(&join(path, e.name()))?;
        }
    }
    remove(path)
}

pub fn join(dir: &str, name: &str) -> String {
    if dir.ends_with('/') { alloc::format!("{}{}", dir, name) } else { alloc::format!("{}/{}", dir, name) }
}

pub fn mounts() -> String {
    let mut buf = alloc::vec![0u8; 4096];
    let n = call2(sys::MOUNTS, buf.as_mut_ptr() as usize, buf.len());
    buf.truncate(n.max(0) as usize);
    String::from_utf8_lossy(&buf).into_owned()
}
