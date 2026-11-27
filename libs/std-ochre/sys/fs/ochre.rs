//! Files and directories on Ochre's file systems (ext4, FAT, /tmp, /sys).
//! Paths are UTF-8; relative ones are resolved by the kernel against the
//! working directory.

use crate::ffi::OsString;
use crate::fmt;
use crate::fs::TryLockError;
use crate::hash::{Hash, Hasher};
use crate::io::{self, BorrowedCursor, IoSlice, IoSliceMut, SeekFrom};
use crate::path::{Path, PathBuf};
pub use crate::sys::fs::common::Dir;
use crate::sys::pal::abi::{self, sys};
use crate::sys::pal::{call, cvt, syscall};
use crate::sys::time::SystemTime;
use crate::sys::{AsInner, FromInner, unsupported};
use crate::time::Duration;

fn path_str(p: &Path) -> io::Result<&str> {
    p.to_str().ok_or(io::const_error!(io::ErrorKind::InvalidFilename, "path is not valid UTF-8"))
}

fn call_path(n: usize, p: &Path, extra: usize) -> io::Result<usize> {
    let s = path_str(p)?;
    cvt(call(n, s.as_ptr() as usize, s.len(), extra))
}

fn call_two_paths(n: usize, a: &Path, b: &Path) -> io::Result<usize> {
    let (a, b) = (path_str(a)?, path_str(b)?);
    cvt(unsafe { syscall(n, a.as_ptr() as usize, a.len(), b.as_ptr() as usize, b.len(), 0) })
}

pub struct File {
    fd: usize,
}

#[derive(Clone)]
pub struct FileAttr(abi::Stat);

pub struct ReadDir {
    dir: PathBuf,
    entries: crate::vec::IntoIter<abi::DirEntry>,
}

pub struct DirEntry {
    dir: PathBuf,
    entry: abi::DirEntry,
}

#[derive(Clone, Debug)]
pub struct OpenOptions {
    read: bool,
    write: bool,
    append: bool,
    truncate: bool,
    create: bool,
    create_new: bool,
}

#[derive(Copy, Clone, Debug, Default)]
pub struct FileTimes {}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct FilePermissions {
    mode: u16,
}

#[derive(Copy, Clone, PartialEq, Eq, Hash, Debug)]
pub struct FileType {
    dir: bool,
    link: bool,
}

#[derive(Debug)]
pub struct DirBuilder {}

impl FileAttr {
    pub fn size(&self) -> u64 {
        self.0.size
    }
    pub fn perm(&self) -> FilePermissions {
        let mode = if self.0.read_only != 0 { self.0.mode & !0o222 } else { self.0.mode };
        FilePermissions { mode }
    }
    pub fn file_type(&self) -> FileType {
        FileType { dir: self.0.is_dir != 0, link: self.0.is_link != 0 }
    }
    pub fn modified(&self) -> io::Result<SystemTime> {
        Ok(SystemTime::from_unix(Duration::from_secs(self.0.mtime)))
    }
    pub fn accessed(&self) -> io::Result<SystemTime> {
        self.modified()
    }
    pub fn created(&self) -> io::Result<SystemTime> {
        unsupported()
    }
    /// Permission bits, owner and group (see `std::os::ochre`).
    pub fn mode(&self) -> u16 {
        self.0.mode
    }
}

impl FilePermissions {
    pub fn readonly(&self) -> bool {
        self.mode & 0o222 == 0
    }
    pub fn set_readonly(&mut self, readonly: bool) {
        if readonly {
            self.mode &= !0o222;
        } else {
            self.mode |= 0o200;
        }
    }
}

impl FileTimes {
    pub fn set_accessed(&mut self, _t: SystemTime) {}
    pub fn set_modified(&mut self, _t: SystemTime) {}
}

impl FileType {
    pub fn is_dir(&self) -> bool {
        self.dir && !self.link
    }
    pub fn is_file(&self) -> bool {
        !self.dir && !self.link
    }
    pub fn is_symlink(&self) -> bool {
        self.link
    }
}

impl fmt::Debug for ReadDir {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReadDir").field("dir", &self.dir).finish()
    }
}

impl Iterator for ReadDir {
    type Item = io::Result<DirEntry>;
    fn next(&mut self) -> Option<io::Result<DirEntry>> {
        self.entries.next().map(|entry| Ok(DirEntry { dir: self.dir.clone(), entry }))
    }
}

impl DirEntry {
    fn name_bytes(&self) -> &[u8] {
        &self.entry.name[..(self.entry.name_len as usize).min(self.entry.name.len())]
    }
    pub fn path(&self) -> PathBuf {
        self.dir.join(self.file_name())
    }
    pub fn file_name(&self) -> OsString {
        OsString::from_inner(crate::sys::os_str::Buf { inner: self.name_bytes().to_vec() })
    }
    pub fn metadata(&self) -> io::Result<FileAttr> {
        lstat(&self.path())
    }
    pub fn file_type(&self) -> io::Result<FileType> {
        Ok(self.metadata()?.file_type())
    }
}

impl OpenOptions {
    pub fn new() -> OpenOptions {
        OpenOptions { read: false, write: false, append: false, truncate: false, create: false, create_new: false }
    }
    pub fn read(&mut self, read: bool) {
        self.read = read;
    }
    pub fn write(&mut self, write: bool) {
        self.write = write;
    }
    pub fn append(&mut self, append: bool) {
        self.append = append;
    }
    pub fn truncate(&mut self, truncate: bool) {
        self.truncate = truncate;
    }
    pub fn create(&mut self, create: bool) {
        self.create = create;
    }
    pub fn create_new(&mut self, create_new: bool) {
        self.create_new = create_new;
    }
}

impl File {
    pub fn open(path: &Path, o: &OpenOptions) -> io::Result<File> {
        let writing = o.write || o.append;
        if !o.read && !writing {
            return Err(io::const_error!(io::ErrorKind::InvalidInput, "open: neither read nor write"));
        }
        if (o.truncate || o.create || o.create_new) && !writing {
            return Err(io::const_error!(io::ErrorKind::InvalidInput, "open: creating or truncating needs write"));
        }
        if o.create_new && stat(path).is_ok() {
            // The kernel has no exclusive create: checked here first.
            return Err(io::const_error!(io::ErrorKind::AlreadyExists, "file exists"));
        }
        let mut flags = 0;
        if o.read {
            flags |= abi::open::READ;
        }
        if writing {
            flags |= abi::open::WRITE;
        }
        if o.append {
            flags |= abi::open::APPEND;
        }
        if o.truncate && !o.append {
            flags |= abi::open::TRUNCATE;
        }
        if o.create || o.create_new {
            flags |= abi::open::CREATE;
        }
        call_path(sys::OPEN, path, flags).map(|fd| File { fd })
    }

    pub fn file_attr(&self) -> io::Result<FileAttr> {
        let mut st = abi::Stat::default();
        cvt(call(sys::FSTAT, self.fd, &mut st as *mut abi::Stat as usize, 0)).map(|_| FileAttr(st))
    }
    pub fn fsync(&self) -> io::Result<()> {
        cvt(call(sys::FSYNC, self.fd, 0, 0)).map(|_| ())
    }
    pub fn datasync(&self) -> io::Result<()> {
        self.fsync()
    }
    pub fn lock(&self) -> io::Result<()> {
        unsupported()
    }
    pub fn lock_shared(&self) -> io::Result<()> {
        unsupported()
    }
    pub fn try_lock(&self) -> Result<(), TryLockError> {
        Err(TryLockError::Error(io::Error::UNSUPPORTED_PLATFORM))
    }
    pub fn try_lock_shared(&self) -> Result<(), TryLockError> {
        Err(TryLockError::Error(io::Error::UNSUPPORTED_PLATFORM))
    }
    pub fn unlock(&self) -> io::Result<()> {
        unsupported()
    }
    pub fn truncate(&self, size: u64) -> io::Result<()> {
        cvt(call(sys::FTRUNCATE, self.fd, size as usize, 0)).map(|_| ())
    }
    pub fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        cvt(call(sys::READ, self.fd, buf.as_mut_ptr() as usize, buf.len()))
    }
    pub fn read_vectored(&self, bufs: &mut [IoSliceMut<'_>]) -> io::Result<usize> {
        crate::io::default_read_vectored(|buf| self.read(buf), bufs)
    }
    pub fn is_read_vectored(&self) -> bool {
        false
    }
    pub fn read_buf(&self, cursor: BorrowedCursor<'_, u8>) -> io::Result<()> {
        crate::io::default_read_buf(|buf| self.read(buf), cursor)
    }
    pub fn write(&self, buf: &[u8]) -> io::Result<usize> {
        cvt(call(sys::WRITE, self.fd, buf.as_ptr() as usize, buf.len()))
    }
    pub fn write_vectored(&self, bufs: &[IoSlice<'_>]) -> io::Result<usize> {
        crate::io::default_write_vectored(|buf| self.write(buf), bufs)
    }
    pub fn is_write_vectored(&self) -> bool {
        false
    }
    pub fn flush(&self) -> io::Result<()> {
        Ok(())
    }
    pub fn seek(&self, pos: SeekFrom) -> io::Result<u64> {
        let (off, whence) = match pos {
            SeekFrom::Start(o) => (o as i64, 0),
            SeekFrom::Current(o) => (o, 1),
            SeekFrom::End(o) => (o, 2),
        };
        cvt(call(sys::SEEK, self.fd, off as usize, whence)).map(|v| v as u64)
    }
    pub fn size(&self) -> Option<io::Result<u64>> {
        Some(self.file_attr().map(|a| a.size()))
    }
    pub fn tell(&self) -> io::Result<u64> {
        self.seek(SeekFrom::Current(0))
    }
    pub fn duplicate(&self) -> io::Result<File> {
        cvt(call(sys::DUP, self.fd, 0, 0)).map(|fd| File { fd })
    }
    pub fn set_permissions(&self, _perm: FilePermissions) -> io::Result<()> {
        unsupported()
    }
    pub fn set_times(&self, _times: FileTimes) -> io::Result<()> {
        unsupported()
    }
    pub fn fd(&self) -> usize {
        self.fd
    }
}

impl Drop for File {
    fn drop(&mut self) {
        call(sys::CLOSE, self.fd, 0, 0);
    }
}

impl AsInner<usize> for File {
    fn as_inner(&self) -> &usize {
        &self.fd
    }
}

impl DirBuilder {
    pub fn new() -> DirBuilder {
        DirBuilder {}
    }
    pub fn mkdir(&self, p: &Path) -> io::Result<()> {
        call_path(sys::MKDIR, p, 0).map(|_| ())
    }
}

impl fmt::Debug for File {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("File").field("fd", &self.fd).finish()
    }
}

impl Hash for FileTimes {
    fn hash<H: Hasher>(&self, _h: &mut H) {}
}

pub fn readdir(p: &Path) -> io::Result<ReadDir> {
    let f = File::open(p, &{
        let mut o = OpenOptions::new();
        o.read(true);
        o
    })
    .and_then(|f| {
        // Only directories can be listed.
        if f.file_attr()?.0.is_dir == 0 { Err(io::const_error!(io::ErrorKind::NotADirectory, "not a directory")) } else { Ok(f) }
    })?;
    let mut out = Vec::new();
    let mut buf = vec![abi::DirEntry::default(); 32];
    loop {
        let n = cvt(call(sys::READDIR, f.fd, buf.as_mut_ptr() as usize, buf.len()))?;
        if n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n.min(buf.len())]);
    }
    Ok(ReadDir { dir: p.to_path_buf(), entries: out.into_iter() })
}

pub fn unlink(p: &Path) -> io::Result<()> {
    if lstat(p)?.0.is_dir != 0 && lstat(p)?.0.is_link == 0 {
        return Err(io::const_error!(io::ErrorKind::IsADirectory, "is a directory"));
    }
    call_path(sys::UNLINK, p, 0).map(|_| ())
}

pub fn rename(old: &Path, new: &Path) -> io::Result<()> {
    call_two_paths(sys::RENAME, old, new).map(|_| ())
}

pub fn set_perm(p: &Path, perm: FilePermissions) -> io::Result<()> {
    call_path(sys::CHMOD, p, perm.mode as usize).map(|_| ())
}

pub fn set_perm_nofollow(p: &Path, perm: FilePermissions) -> io::Result<()> {
    set_perm(p, perm)
}

pub fn set_times(_p: &Path, _times: FileTimes) -> io::Result<()> {
    unsupported()
}

pub fn set_times_nofollow(_p: &Path, _times: FileTimes) -> io::Result<()> {
    unsupported()
}

pub fn rmdir(p: &Path) -> io::Result<()> {
    if lstat(p)?.0.is_dir == 0 {
        return Err(io::const_error!(io::ErrorKind::NotADirectory, "not a directory"));
    }
    call_path(sys::UNLINK, p, 0).map(|_| ())
}

pub fn remove_dir_all(path: &Path) -> io::Result<()> {
    // Links are removed, never followed.
    let st = lstat(path)?;
    if st.0.is_dir != 0 && st.0.is_link == 0 {
        for e in readdir(path)? {
            remove_dir_all(&e?.path())?;
        }
    }
    call_path(sys::UNLINK, path, 0).map(|_| ())
}

pub fn exists(path: &Path) -> io::Result<bool> {
    match stat(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

pub fn readlink(p: &Path) -> io::Result<PathBuf> {
    let s = path_str(p)?;
    let mut buf = vec![0u8; 4096];
    let n = cvt(unsafe { syscall(sys::READLINK, s.as_ptr() as usize, s.len(), buf.as_mut_ptr() as usize, buf.len(), 0) })?;
    buf.truncate(n.min(4096));
    Ok(PathBuf::from(OsString::from_inner(crate::sys::os_str::Buf { inner: buf })))
}

pub fn symlink(original: &Path, link: &Path) -> io::Result<()> {
    call_two_paths(sys::SYMLINK, original, link).map(|_| ())
}

pub fn link(_src: &Path, _dst: &Path) -> io::Result<()> {
    unsupported()
}

pub fn stat(p: &Path) -> io::Result<FileAttr> {
    let mut st = abi::Stat::default();
    call_path(sys::STAT, p, &mut st as *mut abi::Stat as usize).map(|_| FileAttr(st))
}

pub fn lstat(p: &Path) -> io::Result<FileAttr> {
    let mut st = abi::Stat::default();
    call_path(sys::LSTAT, p, &mut st as *mut abi::Stat as usize).map(|_| FileAttr(st))
}

pub fn canonicalize(p: &Path) -> io::Result<PathBuf> {
    // Absolute, without `.` and `..`; links are not resolved.
    stat(p)?;
    let base = if p.is_absolute() { PathBuf::from("/") } else { crate::env::current_dir()? };
    let mut out = base;
    for c in p.components() {
        match c {
            crate::path::Component::RootDir => out = PathBuf::from("/"),
            crate::path::Component::CurDir | crate::path::Component::Prefix(_) => {}
            crate::path::Component::ParentDir => {
                out.pop();
            }
            crate::path::Component::Normal(n) => out.push(n),
        }
    }
    Ok(out)
}

pub fn copy(from: &Path, to: &Path) -> io::Result<u64> {
    let mut r = OpenOptions::new();
    r.read(true);
    let src = File::open(from, &r)?;
    if src.file_attr()?.0.is_dir != 0 {
        return Err(io::const_error!(io::ErrorKind::InvalidInput, "the source is a directory"));
    }
    let mut w = OpenOptions::new();
    w.write(true);
    w.create(true);
    w.truncate(true);
    let dst = File::open(to, &w)?;
    let mut buf = vec![0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let n = src.read(&mut buf)?;
        if n == 0 {
            break;
        }
        let mut done = 0;
        while done < n {
            let k = dst.write(&buf[done..n])?;
            if k == 0 {
                return Err(io::Error::WRITE_ALL_EOF);
            }
            done += k;
        }
        total += n as u64;
    }
    Ok(total)
}
