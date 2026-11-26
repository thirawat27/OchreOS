//! Linux file system and descriptor calls, served by the Ochre VFS, pipes
//! and character devices.
//!
//! Paths are Ochre paths (`/home`, `/sys`, `/tmp`, `/usb`); a few Linux
//! names are recognised on top: `/dev/null`, `/dev/zero`, `/dev/random`,
//! `/dev/urandom`, `/dev/tty`, `/proc/self/exe` (for `readlink`) and a few
//! generated `/proc` files (meminfo, mounts, cpuinfo, uptime, loadavg,
//! version, self/cmdline) that tools like `free` and `df` read.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::Ordering;

use super::nr::Sys;
use super::{lerr, read_cstr};
use crate::fs::{self, OpenFile};
use crate::mm::user;
use crate::pipe;
use crate::proc::{self, Dev, FdObj, Process};
use abi::err;

type R = Result<isize, isize>;

const AT_FDCWD: i32 = -100;
const AT_SYMLINK_NOFOLLOW: usize = 0x100;
const AT_REMOVEDIR: usize = 0x200;
const AT_EMPTY_PATH: usize = 0x1000;

// open(2) flags.
const O_ACCMODE: usize = 3;
const O_WRONLY: usize = 1;
const O_RDWR: usize = 2;
const O_CREAT: usize = 0o100;
const O_EXCL: usize = 0o200;
const O_TRUNC: usize = 0o1000;
const O_APPEND: usize = 0o2000;
const O_NONBLOCK: usize = 0o4000;
#[cfg(target_arch = "x86_64")]
const O_DIRECTORY: usize = 0o200000;
#[cfg(target_arch = "aarch64")]
const O_DIRECTORY: usize = 0o40000;

// File types for st_mode.
const S_IFIFO: u32 = 0o010000;
const S_IFCHR: u32 = 0o020000;
const S_IFDIR: u32 = 0o040000;
const S_IFREG: u32 = 0o100000;

/// Biggest single transfer done in one go (larger requests return short).
const CHUNK: usize = 64 * 1024;

pub fn dispatch(p: &Arc<Process>, s: Sys, a: [usize; 6]) -> R {
    let fd = a[0];
    match s {
        Sys::read => read(p, fd, a[1], a[2]),
        Sys::write => write(p, fd, a[1], a[2]),
        Sys::readv => readv(p, fd, a[1], a[2]),
        Sys::writev => writev(p, fd, a[1], a[2]),
        Sys::pread64 => pread(p, fd, a[1], a[2], a[3] as i64),
        Sys::pwrite64 => pwrite(p, fd, a[1], a[2], a[3] as i64),
        Sys::open => open(p, AT_FDCWD as usize, a[0], a[1]),
        Sys::creat => open(p, AT_FDCWD as usize, a[0], O_CREAT | O_WRONLY | O_TRUNC),
        Sys::openat => open(p, a[0], a[1], a[2]),
        Sys::close => close(p, fd),
        Sys::close_range => close_range(p, a[0] as u32, a[1] as u32),
        Sys::lseek => lseek(p, fd, a[1] as i64, a[2]),
        Sys::dup => p.get_fd(fd).and_then(|o| p.alloc_fd(o)).map(|n| n as isize),
        Sys::dup2 => dup2(p, a[0], a[1], true),
        Sys::dup3 => dup2(p, a[0], a[1], false),
        Sys::fcntl => fcntl(p, fd, a[1], a[2]),
        Sys::ioctl => ioctl(p, fd, a[1], a[2]),
        Sys::pipe => pipe2(p, a[0], 0),
        Sys::pipe2 => pipe2(p, a[0], a[1]),
        Sys::fstat => fstat(p, fd, a[1]),
        Sys::stat | Sys::lstat => path_at(p, AT_FDCWD as usize, a[0]).and_then(|path| stat_path(&path, a[1])),
        Sys::newfstatat => fstatat(p, a[0], a[1], a[2], a[3]),
        Sys::statx => statx(p, a[0], a[1], a[2], a[4]),
        Sys::statfs => path_at(p, AT_FDCWD as usize, a[0]).and_then(|path| statfs(&path, a[1])),
        Sys::fstatfs => fd_path(p, fd).and_then(|path| statfs(&path, a[1])),
        Sys::getdents64 => getdents64(p, fd, a[1], a[2]),
        Sys::getcwd => getcwd(p, a[0], a[1]),
        Sys::chdir => path_at(p, AT_FDCWD as usize, a[0]).and_then(|path| chdir(p, path)),
        Sys::fchdir => fd_path(p, fd).and_then(|path| chdir(p, path)),
        Sys::mkdir => path_at(p, AT_FDCWD as usize, a[0]).and_then(|path| mkdir(&path)),
        Sys::mkdirat => path_at(p, a[0], a[1]).and_then(|path| mkdir(&path)),
        Sys::rmdir => path_at(p, AT_FDCWD as usize, a[0]).and_then(|path| remove(&path, true)),
        Sys::unlink => path_at(p, AT_FDCWD as usize, a[0]).and_then(|path| remove(&path, false)),
        Sys::unlinkat => path_at(p, a[0], a[1]).and_then(|path| remove(&path, a[2] & AT_REMOVEDIR != 0)),
        Sys::rename => rename(p, AT_FDCWD as usize, a[0], AT_FDCWD as usize, a[1], 0),
        Sys::renameat => rename(p, a[0], a[1], a[2], a[3], 0),
        Sys::renameat2 => rename(p, a[0], a[1], a[2], a[3], a[4]),
        Sys::access => access(p, AT_FDCWD as usize, a[0], a[1]),
        Sys::faccessat | Sys::faccessat2 => access(p, a[0], a[1], a[2]),
        Sys::readlink => readlink(p, AT_FDCWD as usize, a[0], a[1], a[2]),
        Sys::readlinkat => readlink(p, a[0], a[1], a[2], a[3]),
        Sys::truncate => path_at(p, AT_FDCWD as usize, a[0]).and_then(|path| truncate_path(&path, a[1] as i64)),
        Sys::ftruncate => ftruncate(p, fd, a[1] as i64),
        Sys::fsync | Sys::fdatasync => match p.get_fd(fd)? {
            FdObj::File(f) => f.inode.sync().map(|_| 0),
            _ => Ok(0),
        },
        Sys::sync => {
            let _ = fs::sync_all_quiet();
            Ok(0)
        }
        Sys::sendfile => sendfile(p, a[0], a[1], a[2], a[3]),
        Sys::poll => {
            let t = a[2] as i32;
            let deadline = if t < 0 { None } else { Some(crate::hal::now_ns() + t as u64 * 1_000_000) };
            poll(p, a[0], a[1], deadline)
        }
        Sys::ppoll => timeout_ts(a[2]).and_then(|d| poll(p, a[0], a[1], d)),
        Sys::select => timeout_tv(a[4]).and_then(|d| select(p, a[0], a[1], a[2], a[3], d)),
        Sys::pselect6 => timeout_ts(a[4]).and_then(|d| select(p, a[0], a[1], a[2], a[3], d)),
        Sys::umask => Ok(p.linux.as_ref().map(|l| l.umask.swap(a[0] as u32 & 0o777, Ordering::Relaxed)).unwrap_or(0) as isize),
        // Ownership, permissions and times are not stored: accept them.
        Sys::chmod | Sys::chown | Sys::lchown => path_at(p, AT_FDCWD as usize, a[0]).and_then(|path| fs::stat(&path).map(|_| 0)),
        Sys::fchmodat | Sys::fchownat => path_at(p, a[0], a[1]).and_then(|path| fs::stat(&path).map(|_| 0)),
        Sys::fchmod | Sys::fchown | Sys::flock | Sys::fadvise64 => p.get_fd(fd).map(|_| 0),
        Sys::utimensat | Sys::utimes => Ok(0),
        _ => Err(super::UNHANDLED),
    }
}

// ---- paths -----------------------------------------------------------------------

/// Path of an open descriptor (files and directories only).
fn fd_path(p: &Process, fd: usize) -> Result<String, isize> {
    match p.get_fd(fd)? {
        FdObj::File(f) => Ok(f.path.clone()),
        _ => Err(-err::ENOTDIR),
    }
}

/// Resolve a path argument relative to `dirfd` (or the working directory).
fn path_at(p: &Process, dirfd: usize, ptr: usize) -> Result<String, isize> {
    let path = read_cstr(ptr)?;
    resolve(p, dirfd, &path)
}

fn resolve(p: &Process, dirfd: usize, path: &str) -> Result<String, isize> {
    if path.is_empty() {
        return Err(-err::ENOENT);
    }
    if path.starts_with('/') {
        return Ok(fs::normalize("/", path));
    }
    let base = if dirfd as i32 == AT_FDCWD { p.cwd.lock().clone() } else { fd_path(p, dirfd)? };
    Ok(fs::normalize(&base, path))
}

/// Character devices reachable by path.
fn dev_by_path(path: &str) -> Option<Dev> {
    match path {
        "/dev/null" => Some(Dev::Null),
        "/dev/zero" => Some(Dev::Zero),
        "/dev/random" | "/dev/urandom" => Some(Dev::Random),
        "/dev/tty" | "/dev/console" => Some(Dev::Console),
        _ => None,
    }
}

// ---- reading and writing ---------------------------------------------------------

/// Read up to `max` bytes from a descriptor object.
fn read_obj(o: &FdObj, max: usize) -> Result<Vec<u8>, isize> {
    let max = max.min(CHUNK);
    match o {
        FdObj::File(f) => {
            let mut v = alloc::vec![0u8; max];
            let n = f.read(&mut v)?;
            v.truncate(n);
            Ok(v)
        }
        FdObj::Pipe(e) => e.read(max),
        FdObj::Dev(d) => Ok(d.read(max)),
        _ => Err(-err::EINVAL),
    }
}

/// Write `data` to a descriptor object; returns the bytes written.
fn write_obj(p: &Process, o: &FdObj, data: &[u8]) -> Result<usize, isize> {
    match o {
        FdObj::File(f) => {
            let mut done = 0;
            while done < data.len() {
                let n = f.write(&data[done..])?;
                if n == 0 {
                    break;
                }
                done += n;
            }
            Ok(done)
        }
        FdObj::Pipe(e) => {
            let r = e.write(data);
            if r == Err(-err::EPIPE) {
                super::task::broken_pipe(p);
            }
            r
        }
        FdObj::Dev(d) => Ok(d.write(data)),
        _ => Err(-err::EINVAL),
    }
}

fn read(p: &Process, fd: usize, buf: usize, len: usize) -> R {
    let o = p.get_fd(fd)?;
    let d = read_obj(&o, len)?;
    user::copy_to_user(buf, &d)?;
    Ok(d.len() as isize)
}

fn write(p: &Process, fd: usize, buf: usize, len: usize) -> R {
    let o = p.get_fd(fd)?;
    let mut done = 0;
    while done < len {
        let n = (len - done).min(CHUNK);
        let data = user::read_bytes(buf + done, n)?;
        let w = match write_obj(p, &o, &data) {
            Ok(w) => w,
            Err(e) if done == 0 => return Err(e),
            Err(_) => break,
        };
        done += w;
        if w < n {
            break;
        }
    }
    Ok(done as isize)
}

/// Read an iovec array: (base, len) pairs.
fn iovecs(iov: usize, cnt: usize) -> Result<Vec<(usize, usize)>, isize> {
    if cnt > 1024 {
        return Err(-err::EINVAL);
    }
    let raw: Vec<u8> = user::read_bytes(iov, cnt * 16)?;
    Ok(raw.chunks(16).map(|c| (u64::from_le_bytes(c[0..8].try_into().unwrap()) as usize, u64::from_le_bytes(c[8..16].try_into().unwrap()) as usize)).collect())
}

fn readv(p: &Process, fd: usize, iov: usize, cnt: usize) -> R {
    let v = iovecs(iov, cnt)?;
    let total: usize = v.iter().map(|x| x.1).fold(0usize, |a, b| a.saturating_add(b));
    let o = p.get_fd(fd)?;
    let d = read_obj(&o, total)?;
    let mut off = 0;
    for (base, len) in v {
        if off >= d.len() {
            break;
        }
        let n = len.min(d.len() - off);
        user::copy_to_user(base, &d[off..off + n])?;
        off += n;
    }
    Ok(d.len() as isize)
}

fn writev(p: &Process, fd: usize, iov: usize, cnt: usize) -> R {
    let v = iovecs(iov, cnt)?;
    let o = p.get_fd(fd)?;
    // Gather into one buffer so that a line written in pieces stays together.
    let mut buf: Vec<u8> = Vec::new();
    let mut done = 0usize;
    for (base, len) in v {
        let mut off = 0;
        while off < len {
            let n = (len - off).min(CHUNK);
            buf.extend_from_slice(&user::read_bytes(base + off, n)?);
            off += n;
            if buf.len() >= CHUNK {
                let w = write_obj(p, &o, &buf)?;
                done += w;
                if w < buf.len() {
                    return Ok(done as isize);
                }
                buf.clear();
            }
        }
    }
    if !buf.is_empty() {
        match write_obj(p, &o, &buf) {
            Ok(w) => done += w,
            Err(e) if done == 0 => return Err(e),
            Err(_) => {}
        }
    }
    Ok(done as isize)
}

fn pread(p: &Process, fd: usize, buf: usize, len: usize, off: i64) -> R {
    if off < 0 {
        return Err(-err::EINVAL);
    }
    match p.get_fd(fd)? {
        FdObj::File(f) => {
            if f.flags & abi::open::READ == 0 {
                return Err(-err::EBADF);
            }
            let mut v = alloc::vec![0u8; len.min(CHUNK)];
            let n = f.inode.read_at(off as u64, &mut v)?;
            user::copy_to_user(buf, &v[..n])?;
            Ok(n as isize)
        }
        _ => Err(-err::ESPIPE),
    }
}

fn pwrite(p: &Process, fd: usize, buf: usize, len: usize, off: i64) -> R {
    if off < 0 {
        return Err(-err::EINVAL);
    }
    match p.get_fd(fd)? {
        FdObj::File(f) => {
            if f.flags & abi::open::WRITE == 0 {
                return Err(-err::EBADF);
            }
            let data = user::read_bytes(buf, len.min(CHUNK))?;
            let n = f.inode.write_at(off as u64, &data)?;
            Ok(n as isize)
        }
        _ => Err(-err::ESPIPE),
    }
}

fn sendfile(p: &Process, out_fd: usize, in_fd: usize, offp: usize, count: usize) -> R {
    let out = p.get_fd(out_fd)?;
    let inp = p.get_fd(in_fd)?;
    let count = count.min(16 * CHUNK);
    let mut done = 0;
    let mut off: Option<u64> = if offp != 0 { Some(user::read_val::<u64>(offp)?) } else { None };
    while done < count {
        let n = (count - done).min(CHUNK);
        let data = match (&inp, off) {
            (FdObj::File(f), Some(o)) => {
                let mut v = alloc::vec![0u8; n];
                let k = f.inode.read_at(o, &mut v)?;
                v.truncate(k);
                v
            }
            (_, Some(_)) => return Err(-err::ESPIPE),
            (o, None) => read_obj(o, n)?,
        };
        if data.is_empty() {
            break;
        }
        let w = write_obj(p, &out, &data)?;
        done += w;
        if let Some(o) = off.as_mut() {
            *o += w as u64;
        }
        if w < data.len() || data.len() < n {
            break;
        }
    }
    if let Some(o) = off {
        user::write_val(offp, &o)?;
    }
    Ok(done as isize)
}

// ---- descriptors -----------------------------------------------------------------

fn open(p: &Process, dirfd: usize, ptr: usize, flags: usize) -> R {
    let path = path_at(p, dirfd, ptr)?;
    if let Some(d) = dev_by_path(&path) {
        return p.alloc_fd(FdObj::Dev(d)).map(|n| n as isize);
    }
    if let Some(data) = proc_file(p, &path) {
        if flags & O_ACCMODE != 0 {
            return Err(-lerr::EACCES);
        }
        let f = OpenFile {
            inode: Arc::new(ProcFile(data)),
            path,
            flags: abi::open::READ,
            offset: crate::sync::SpinLock::new(0),
            dir: crate::sync::SpinLock::new(None),
        };
        return p.alloc_fd(FdObj::File(Arc::new(f))).map(|n| n as isize);
    }
    let mut fl = match flags & O_ACCMODE {
        O_WRONLY => abi::open::WRITE,
        O_RDWR => abi::open::READ | abi::open::WRITE,
        _ => abi::open::READ,
    };
    if flags & O_CREAT != 0 {
        if flags & O_EXCL != 0 && fs::stat(&path).is_ok() {
            return Err(-err::EEXIST);
        }
        fl |= abi::open::CREATE;
    }
    if flags & O_TRUNC != 0 {
        fl |= abi::open::TRUNCATE;
    }
    if flags & O_APPEND != 0 {
        fl |= abi::open::APPEND;
    }
    if flags & O_DIRECTORY != 0 {
        fl |= abi::open::DIRECTORY;
    }
    if flags & O_CREAT != 0 && fl & abi::open::WRITE == 0 {
        // O_CREAT|O_RDONLY: create the file but open it read-only.
        if fs::stat(&path).is_err() {
            drop(fs::open(&path, abi::open::WRITE | abi::open::CREATE)?);
        }
        fl &= !abi::open::CREATE;
    }
    let f = fs::open(&path, fl)?;
    p.alloc_fd(FdObj::File(f)).map(|n| n as isize)
}

fn close(p: &Process, fd: usize) -> R {
    let o = p.take_fd(fd)?;
    close_one(p, o);
    Ok(0)
}

fn close_one(p: &Process, o: FdObj) {
    if let FdObj::File(f) = &o {
        if f.flags & abi::open::WRITE != 0 {
            let _ = f.inode.sync();
        }
    }
    proc::close_obj(p.pid, o);
}

fn close_range(p: &Process, first: u32, last: u32) -> R {
    let last = (last as usize).min(proc::MAX_FDS - 1);
    for fd in first as usize..=last {
        if let Ok(o) = p.take_fd(fd) {
            close_one(p, o);
        }
    }
    Ok(0)
}

fn dup2(p: &Process, old: usize, new: usize, same_ok: bool) -> R {
    let o = p.get_fd(old)?;
    if old == new {
        return if same_ok { Ok(new as isize) } else { Err(-err::EINVAL) };
    }
    p.set_fd(new, o)?;
    Ok(new as isize)
}

fn fcntl(p: &Process, fd: usize, cmd: usize, arg: usize) -> R {
    const F_DUPFD: usize = 0;
    const F_GETFD: usize = 1;
    const F_SETFD: usize = 2;
    const F_GETFL: usize = 3;
    const F_SETFL: usize = 4;
    const F_GETLK: usize = 5;
    const F_SETLK: usize = 6;
    const F_SETLKW: usize = 7;
    const F_DUPFD_CLOEXEC: usize = 1030;
    let o = p.get_fd(fd)?;
    match cmd {
        F_DUPFD | F_DUPFD_CLOEXEC => p.alloc_fd_from(arg, o).map(|n| n as isize),
        // There is no exec, so close-on-exec has no effect.
        F_GETFD | F_SETFD => Ok(0),
        F_GETFL => Ok(match &o {
            FdObj::File(f) => {
                let rw = f.flags & (abi::open::READ | abi::open::WRITE);
                let mut v = if rw == abi::open::WRITE {
                    O_WRONLY
                } else if rw == abi::open::READ | abi::open::WRITE {
                    O_RDWR
                } else {
                    0
                };
                if f.flags & abi::open::APPEND != 0 {
                    v |= O_APPEND;
                }
                v
            }
            FdObj::Pipe(e) => (if e.write { O_WRONLY } else { 0 }) | if e.nonblock.load(Ordering::Relaxed) { O_NONBLOCK } else { 0 },
            _ => O_RDWR,
        } as isize),
        F_SETFL => {
            if let FdObj::Pipe(e) = &o {
                e.nonblock.store(arg & O_NONBLOCK != 0, Ordering::Relaxed);
            }
            Ok(0)
        }
        // Advisory locks always succeed (one user, no other writers to wait for).
        F_GETLK | F_SETLK | F_SETLKW => Ok(0),
        _ => Err(-err::EINVAL),
    }
}

/// Whether a descriptor object should look like a terminal.
fn is_tty(o: &FdObj) -> bool {
    match o {
        FdObj::Dev(Dev::Console) => true,
        FdObj::Pipe(e) => e.tty,
        _ => false,
    }
}

fn ioctl(p: &Process, fd: usize, req: usize, arg: usize) -> R {
    const TCGETS: usize = 0x5401;
    const TCSETS: usize = 0x5402;
    const TCSETSW: usize = 0x5403;
    const TCSETSF: usize = 0x5404;
    const TIOCGPGRP: usize = 0x540f;
    const TIOCSPGRP: usize = 0x5410;
    const TIOCGWINSZ: usize = 0x5413;
    const TIOCSWINSZ: usize = 0x5414;
    const FIONREAD: usize = 0x541b;
    const FIONBIO: usize = 0x5421;
    let o = p.get_fd(fd)?;
    let req = req & 0xffff_ffff;
    match req {
        FIONREAD => {
            let n: i32 = match &o {
                FdObj::Pipe(e) => e.available() as i32,
                FdObj::File(f) => (f.inode.stat().size.saturating_sub(*f.offset.lock())).min(i32::MAX as u64) as i32,
                _ => 0,
            };
            user::write_val(arg, &n)?;
            Ok(0)
        }
        FIONBIO => {
            if let FdObj::Pipe(e) = &o {
                e.nonblock.store(user::read_val::<i32>(arg)? != 0, Ordering::Relaxed);
            }
            Ok(0)
        }
        _ if !is_tty(&o) => Err(-lerr::ENOTTY),
        TCGETS => {
            // struct termios: iflag, oflag, cflag, lflag, line, cc[19].
            let mut t = [0u8; 36];
            t[0..4].copy_from_slice(&0o2400u32.to_le_bytes()); // ICRNL | IXON
            t[4..8].copy_from_slice(&0o5u32.to_le_bytes()); // OPOST | ONLCR
            t[8..12].copy_from_slice(&0o277u32.to_le_bytes()); // B38400 | CS8 | CREAD
            t[12..16].copy_from_slice(&0o105073u32.to_le_bytes()); // ISIG ICANON ECHO ECHOE ECHOK ECHOCTL ECHOKE IEXTEN
            let cc = [3u8, 28, 127, 21, 4, 0, 1, 0, 17, 19, 26, 0, 18, 15, 23, 22];
            t[17..17 + cc.len()].copy_from_slice(&cc);
            user::copy_to_user(arg, &t)?;
            Ok(0)
        }
        TCSETS | TCSETSW | TCSETSF | TIOCSPGRP | TIOCSWINSZ => Ok(0),
        TIOCGPGRP => {
            user::write_val(arg, &(p.pid as i32))?;
            Ok(0)
        }
        TIOCGWINSZ => {
            // rows, cols, xpixel, ypixel
            let ws: [u16; 4] = [24, 80, 0, 0];
            user::write_val(arg, &ws)?;
            Ok(0)
        }
        _ => Err(-lerr::ENOTTY),
    }
}

fn pipe2(p: &Process, out: usize, flags: usize) -> R {
    let nb = flags & O_NONBLOCK != 0;
    let (r, w) = pipe::new(nb, nb, false);
    let rfd = p.alloc_fd(FdObj::Pipe(r))?;
    let wfd = match p.alloc_fd(FdObj::Pipe(w)) {
        Ok(f) => f,
        Err(e) => {
            let _ = p.take_fd(rfd);
            return Err(e);
        }
    };
    if let Err(e) = user::write_val(out, &[rfd as i32, wfd as i32]) {
        let _ = p.take_fd(rfd);
        let _ = p.take_fd(wfd);
        return Err(e.into());
    }
    Ok(0)
}

fn lseek(p: &Process, fd: usize, off: i64, whence: usize) -> R {
    match p.get_fd(fd)? {
        FdObj::File(f) => {
            if f.inode.stat().is_dir != 0 {
                // Only rewinding a directory is supported.
                if off == 0 && whence == 0 {
                    *f.dir.lock() = None;
                    *f.offset.lock() = 0;
                    return Ok(0);
                }
                return Err(-err::EINVAL);
            }
            if whence > 2 {
                return Err(-err::EINVAL);
            }
            f.seek(off, whence).map(|o| o as isize)
        }
        FdObj::Dev(_) => Ok(0),
        _ => Err(-err::ESPIPE),
    }
}

fn ftruncate(p: &Process, fd: usize, len: i64) -> R {
    if len < 0 {
        return Err(-err::EINVAL);
    }
    match p.get_fd(fd)? {
        FdObj::File(f) if f.flags & abi::open::WRITE != 0 => f.inode.truncate(len as u64).map(|_| 0),
        FdObj::File(_) => Err(-err::EBADF),
        _ => Err(-err::EINVAL),
    }
}

fn truncate_path(path: &str, len: i64) -> R {
    if len < 0 {
        return Err(-err::EINVAL);
    }
    let ino = fs::lookup(path)?;
    if ino.stat().is_dir != 0 {
        return Err(-err::EISDIR);
    }
    ino.truncate(len as u64)?;
    ino.sync().map(|_| 0)
}

// ---- metadata --------------------------------------------------------------------

/// What `stat` reports, before encoding for the architecture.
struct Meta {
    mode: u32,
    size: u64,
    mtime: u64,
    ino: u64,
    rdev: u64,
    nlink: u32,
}

/// Stable fake inode number for a path.
fn ino_of(path: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in path.bytes() {
        h = (h ^ b as u64).wrapping_mul(0x100_0000_01b3);
    }
    h | 1
}

fn meta_of_stat(path: &str, st: &abi::Stat) -> Meta {
    // FAT has no permission bits: everything is executable, read-only
    // volumes are not writable.
    let perm = if st.read_only != 0 { 0o555 } else { 0o755 };
    let (mode, nlink) = if st.is_dir != 0 { (S_IFDIR | perm, 2) } else { (S_IFREG | perm, 1) };
    Meta { mode, size: st.size, mtime: st.mtime, ino: ino_of(path), rdev: 0, nlink }
}

fn meta_of_dev(d: Dev) -> Meta {
    let (major, minor) = match d {
        Dev::Null => (1, 3),
        Dev::Zero => (1, 5),
        Dev::Random => (1, 9),
        Dev::Console => (136, 0),
    };
    Meta { mode: S_IFCHR | 0o666, size: 0, mtime: 0, ino: 0x1000 + minor, rdev: (major << 8) | minor, nlink: 1 }
}

fn meta_of_obj(o: &FdObj) -> Result<Meta, isize> {
    Ok(match o {
        FdObj::File(f) => meta_of_stat(&f.path, &f.inode.stat()),
        FdObj::Pipe(e) if e.tty => meta_of_dev(Dev::Console),
        FdObj::Pipe(e) => Meta { mode: S_IFIFO | 0o600, size: 0, mtime: 0, ino: Arc::as_ptr(e) as u64, rdev: 0, nlink: 1 },
        FdObj::Dev(d) => meta_of_dev(*d),
        _ => Meta { mode: S_IFCHR | 0o600, size: 0, mtime: 0, ino: 1, rdev: 0, nlink: 1 },
    })
}

fn meta_of_path(path: &str) -> Result<Meta, isize> {
    if let Some(d) = dev_by_path(path) {
        return Ok(meta_of_dev(d));
    }
    if PROC_FILES.contains(&path) {
        return Ok(Meta { mode: S_IFREG | 0o444, size: 0, mtime: 0, ino: ino_of(path), rdev: 0, nlink: 1 });
    }
    if path == "/dev" || path == "/proc" || path == "/proc/self" {
        return Ok(Meta { mode: S_IFDIR | 0o755, size: 0, mtime: 0, ino: ino_of(path), rdev: 0, nlink: 2 });
    }
    Ok(meta_of_stat(path, &fs::stat(path)?))
}

fn put(b: &mut [u8], off: usize, v: &[u8]) {
    b[off..off + v.len()].copy_from_slice(v);
}

/// Encode `struct stat` for this architecture.
fn encode_stat(m: &Meta) -> Vec<u8> {
    let mut b;
    #[cfg(target_arch = "x86_64")]
    {
        b = alloc::vec![0u8; 144];
        put(&mut b, 0, &1u64.to_le_bytes()); // st_dev
        put(&mut b, 8, &m.ino.to_le_bytes());
        put(&mut b, 16, &(m.nlink as u64).to_le_bytes());
        put(&mut b, 24, &m.mode.to_le_bytes());
        put(&mut b, 40, &m.rdev.to_le_bytes());
        put(&mut b, 48, &m.size.to_le_bytes());
        put(&mut b, 56, &4096u64.to_le_bytes());
        put(&mut b, 64, &m.size.div_ceil(512).to_le_bytes());
    }
    #[cfg(target_arch = "aarch64")]
    {
        b = alloc::vec![0u8; 128];
        put(&mut b, 0, &1u64.to_le_bytes()); // st_dev
        put(&mut b, 8, &m.ino.to_le_bytes());
        put(&mut b, 16, &m.mode.to_le_bytes());
        put(&mut b, 20, &m.nlink.to_le_bytes());
        put(&mut b, 32, &m.rdev.to_le_bytes());
        put(&mut b, 48, &m.size.to_le_bytes());
        put(&mut b, 56, &4096u32.to_le_bytes());
        put(&mut b, 64, &m.size.div_ceil(512).to_le_bytes());
    }
    // atime, mtime, ctime (seconds; nanoseconds stay 0)
    for off in [72, 88, 104] {
        put(&mut b, off, &m.mtime.to_le_bytes());
    }
    b
}

fn stat_path(path: &str, out: usize) -> R {
    let m = meta_of_path(path)?;
    user::copy_to_user(out, &encode_stat(&m))?;
    Ok(0)
}

fn fstat(p: &Process, fd: usize, out: usize) -> R {
    let m = meta_of_obj(&p.get_fd(fd)?)?;
    user::copy_to_user(out, &encode_stat(&m))?;
    Ok(0)
}

/// Metadata for the `*at` calls: an empty path with `AT_EMPTY_PATH` means `dirfd` itself.
fn meta_at(p: &Process, dirfd: usize, ptr: usize, flags: usize) -> Result<Meta, isize> {
    let path = read_cstr(ptr)?;
    if path.is_empty() {
        if flags & AT_EMPTY_PATH == 0 {
            return Err(-err::ENOENT);
        }
        if dirfd as i32 == AT_FDCWD {
            let cwd = p.cwd.lock().clone();
            return meta_of_path(&cwd);
        }
        return meta_of_obj(&p.get_fd(dirfd)?);
    }
    let _ = flags & AT_SYMLINK_NOFOLLOW; // there are no symbolic links
    meta_of_path(&resolve(p, dirfd, &path)?)
}

fn fstatat(p: &Process, dirfd: usize, ptr: usize, out: usize, flags: usize) -> R {
    let m = meta_at(p, dirfd, ptr, flags)?;
    user::copy_to_user(out, &encode_stat(&m))?;
    Ok(0)
}

fn statx(p: &Process, dirfd: usize, ptr: usize, flags: usize, out: usize) -> R {
    let m = meta_at(p, dirfd, ptr, flags)?;
    let mut b = alloc::vec![0u8; 256];
    put(&mut b, 0, &0x7ffu32.to_le_bytes()); // STATX_BASIC_STATS
    put(&mut b, 4, &4096u32.to_le_bytes());
    put(&mut b, 16, &m.nlink.to_le_bytes());
    put(&mut b, 28, &(m.mode as u16).to_le_bytes());
    put(&mut b, 32, &m.ino.to_le_bytes());
    put(&mut b, 40, &m.size.to_le_bytes());
    put(&mut b, 48, &m.size.div_ceil(512).to_le_bytes());
    for off in [64, 80, 96, 112] {
        put(&mut b, off, &m.mtime.to_le_bytes());
    }
    put(&mut b, 128, &((m.rdev >> 8) as u32).to_le_bytes());
    put(&mut b, 132, &((m.rdev & 0xff) as u32).to_le_bytes());
    put(&mut b, 140, &1u32.to_le_bytes()); // dev minor
    user::copy_to_user(out, &b)?;
    Ok(0)
}

fn statfs(path: &str, out: usize) -> R {
    let st = fs::stat(path)?;
    let mut b = alloc::vec![0u8; 120];
    let fat = path.starts_with("/home") || path.starts_with("/usb");
    put(&mut b, 0, &(if fat { 0x4d44u64 } else { 0x0102_1994 }).to_le_bytes()); // MSDOS / TMPFS magic
    put(&mut b, 8, &4096u64.to_le_bytes());
    put(&mut b, 16, &(1u64 << 20).to_le_bytes()); // blocks (unknown: report 4 GiB)
    put(&mut b, 24, &(1u64 << 19).to_le_bytes());
    put(&mut b, 32, &(1u64 << 19).to_le_bytes());
    put(&mut b, 64, &255u64.to_le_bytes()); // f_namelen
    put(&mut b, 72, &4096u64.to_le_bytes()); // f_frsize
    put(&mut b, 80, &(if st.read_only != 0 { 1u64 } else { 0 }).to_le_bytes()); // ST_RDONLY
    user::copy_to_user(out, &b)?;
    Ok(0)
}

fn getdents64(p: &Process, fd: usize, buf: usize, len: usize) -> R {
    let f: Arc<OpenFile> = match p.get_fd(fd)? {
        FdObj::File(f) => f,
        _ => return Err(-err::ENOTDIR),
    };
    if f.inode.stat().is_dir == 0 {
        return Err(-err::ENOTDIR);
    }
    let mut d = f.dir.lock();
    if d.is_none() {
        let mut ents = alloc::vec![fs::dirent(".", 0, true, 0), fs::dirent("..", 0, true, 0)];
        ents.extend(f.inode.readdir()?);
        *d = Some((ents, 0));
    }
    let (ents, pos) = d.as_mut().unwrap();
    let mut out: Vec<u8> = Vec::new();
    while *pos < ents.len() {
        let e = &ents[*pos];
        let name = &e.name[..e.name_len as usize];
        let reclen = (19 + name.len() + 1).next_multiple_of(8);
        if out.len() + reclen > len.min(CHUNK) {
            break;
        }
        let start = out.len();
        out.resize(start + reclen, 0);
        let full = alloc::format!("{}/{}", f.path, String::from_utf8_lossy(name));
        put(&mut out, start, &ino_of(&full).to_le_bytes());
        put(&mut out, start + 8, &((*pos + 1) as u64).to_le_bytes()); // d_off
        put(&mut out, start + 16, &(reclen as u16).to_le_bytes());
        out[start + 18] = if e.is_dir != 0 { 4 } else { 8 }; // DT_DIR / DT_REG
        put(&mut out, start + 19, name);
        *pos += 1;
    }
    if out.is_empty() && *pos < ents.len() {
        return Err(-err::EINVAL); // buffer too small for one entry
    }
    drop(d);
    user::copy_to_user(buf, &out)?;
    Ok(out.len() as isize)
}

fn getcwd(p: &Process, buf: usize, size: usize) -> R {
    let mut cwd = p.cwd.lock().clone().into_bytes();
    cwd.push(0);
    if cwd.len() > size {
        return Err(-err::ERANGE);
    }
    user::copy_to_user(buf, &cwd)?;
    Ok(cwd.len() as isize)
}

fn chdir(p: &Process, path: String) -> R {
    if fs::stat(&path)?.is_dir == 0 {
        return Err(-err::ENOTDIR);
    }
    *p.cwd.lock() = path;
    Ok(0)
}

fn mkdir(path: &str) -> R {
    if meta_of_path(path).is_ok() {
        return Err(-err::EEXIST); // also for "/" and mount points
    }
    fs::mkdir(path).map(|_| 0)
}

fn remove(path: &str, dir: bool) -> R {
    let st = fs::stat(path)?;
    match (dir, st.is_dir != 0) {
        (true, false) => Err(-err::ENOTDIR),
        (false, true) => Err(-err::EISDIR),
        _ => fs::unlink(path).map(|_| 0),
    }
}

fn rename(p: &Process, od: usize, op: usize, nd: usize, np: usize, flags: usize) -> R {
    const RENAME_NOREPLACE: usize = 1;
    let old = path_at(p, od, op)?;
    let new = path_at(p, nd, np)?;
    if flags & !RENAME_NOREPLACE != 0 {
        return Err(-err::EINVAL);
    }
    let exists = fs::stat(&new);
    if flags & RENAME_NOREPLACE != 0 && exists.is_ok() {
        return Err(-err::EEXIST);
    }
    if old == new {
        return fs::stat(&old).map(|_| 0);
    }
    if let Ok(st) = exists {
        // POSIX rename replaces the target (an empty directory or a file).
        let src_dir = fs::stat(&old)?.is_dir != 0;
        if (st.is_dir != 0) != src_dir {
            return Err(if src_dir { -err::ENOTDIR } else { -err::EISDIR });
        }
        fs::unlink(&new)?;
    }
    fs::rename(&old, &new).map(|_| 0)
}

fn access(p: &Process, dirfd: usize, ptr: usize, mode: usize) -> R {
    const W_OK: usize = 2;
    let path = path_at(p, dirfd, ptr)?;
    let m = meta_of_path(&path)?;
    if mode & W_OK != 0 && m.mode & 0o200 == 0 {
        return Err(-lerr::EACCES);
    }
    Ok(0)
}

fn readlink(p: &Process, dirfd: usize, ptr: usize, buf: usize, size: usize) -> R {
    let path = path_at(p, dirfd, ptr)?;
    let target = if path == "/proc/self/exe" || path == alloc::format!("/proc/{}/exe", p.pid) {
        p.path.clone()
    } else {
        meta_of_path(&path)?;
        return Err(-err::EINVAL); // exists but is not a symbolic link
    };
    let b = target.as_bytes();
    let n = b.len().min(size);
    user::copy_to_user(buf, &b[..n])?;
    Ok(n as isize)
}

// ---- waiting for descriptors -----------------------------------------------------

const POLLIN: i16 = 0x1;
const POLLOUT: i16 = 0x4;
const POLLERR: i16 = 0x8;
const POLLHUP: i16 = 0x10;
const POLLNVAL: i16 = 0x20;

/// Current readiness of a descriptor as poll bits.
fn ready_bits(p: &Process, fd: i32) -> i16 {
    if fd < 0 {
        return 0;
    }
    match p.get_fd(fd as usize) {
        Err(_) => POLLNVAL,
        Ok(FdObj::Pipe(e)) => {
            let r = e.ready();
            let mut b = 0;
            if r.readable {
                b |= POLLIN;
            }
            if r.writable {
                b |= POLLOUT;
            }
            if r.hangup {
                b |= if e.write { POLLERR } else { POLLHUP };
            }
            b
        }
        // Files and devices never block.
        Ok(_) => POLLIN | POLLOUT,
    }
}

/// Deadline from a `struct timespec *` timeout (NULL = wait forever).
pub fn timeout_ts(ptr: usize) -> Result<Option<u64>, isize> {
    if ptr == 0 {
        return Ok(None);
    }
    let ts: [i64; 2] = user::read_val(ptr)?;
    if ts[0] < 0 || !(0..1_000_000_000).contains(&ts[1]) {
        return Err(-err::EINVAL);
    }
    Ok(Some(crate::hal::now_ns().saturating_add((ts[0] as u64).saturating_mul(1_000_000_000)).saturating_add(ts[1] as u64)))
}

/// Deadline from a `struct timeval *` timeout.
fn timeout_tv(ptr: usize) -> Result<Option<u64>, isize> {
    if ptr == 0 {
        return Ok(None);
    }
    let tv: [i64; 2] = user::read_val(ptr)?;
    if tv[0] < 0 || !(0..1_000_000).contains(&tv[1]) {
        return Err(-err::EINVAL);
    }
    Ok(Some(crate::hal::now_ns().saturating_add((tv[0] as u64).saturating_mul(1_000_000_000)).saturating_add(tv[1] as u64 * 1000)))
}

/// Wait until `check` reports something ready or the deadline passes.
fn wait_ready(deadline: Option<u64>, mut check: impl FnMut() -> bool) -> Result<(), isize> {
    if check() {
        return Ok(());
    }
    let ok = pipe::POLL_WQ.wait_until_timeout(deadline, &mut check);
    if !ok && proc::current_killed() {
        return Err(-err::EINTR);
    }
    Ok(())
}

fn poll(p: &Process, fds: usize, n: usize, deadline: Option<u64>) -> R {
    if n > proc::MAX_FDS * 4 {
        return Err(-err::EINVAL);
    }
    let raw = user::read_bytes(fds, n * 8)?;
    let mut ents: Vec<(i32, i16, i16)> =
        raw.chunks(8).map(|c| (i32::from_le_bytes(c[0..4].try_into().unwrap()), i16::from_le_bytes(c[4..6].try_into().unwrap()), 0)).collect();
    let mut count = 0;
    let mut scan = |ents: &mut Vec<(i32, i16, i16)>| -> bool {
        count = 0;
        for e in ents.iter_mut() {
            let b = ready_bits(p, e.0);
            e.2 = b & (e.1 | POLLERR | POLLHUP | POLLNVAL);
            if e.2 != 0 {
                count += 1;
            }
        }
        count > 0
    };
    wait_ready(deadline, || scan(&mut ents))?;
    let mut out = raw;
    for (i, e) in ents.iter().enumerate() {
        put(&mut out, i * 8 + 6, &e.2.to_le_bytes());
    }
    user::copy_to_user(fds, &out)?;
    Ok(count as isize)
}

fn select(p: &Process, nfds: usize, rd: usize, wr: usize, ex: usize, deadline: Option<u64>) -> R {
    let nfds = nfds.min(proc::MAX_FDS);
    let words = nfds.div_ceil(64).max(1);
    let load = |ptr: usize| -> Result<u64, isize> {
        if ptr == 0 {
            return Ok(0);
        }
        let v: u64 = user::read_val(ptr)?;
        Ok(if words * 64 > nfds && nfds < 64 { v & ((1u64 << nfds) - 1) } else { v })
    };
    let (want_r, want_w, _want_x) = (load(rd)?, load(wr)?, load(ex)?);
    for fd in 0..nfds {
        if (want_r | want_w) & (1 << fd) != 0 && p.get_fd(fd).is_err() {
            return Err(-err::EBADF);
        }
    }
    let (mut got_r, mut got_w) = (0u64, 0u64);
    wait_ready(deadline, || {
        got_r = 0;
        got_w = 0;
        for fd in 0..nfds {
            let bit = 1u64 << fd;
            if (want_r | want_w) & bit == 0 {
                continue;
            }
            let b = ready_bits(p, fd as i32);
            if want_r & bit != 0 && b & (POLLIN | POLLHUP | POLLERR) != 0 {
                got_r |= bit;
            }
            if want_w & bit != 0 && b & (POLLOUT | POLLERR) != 0 {
                got_w |= bit;
            }
        }
        got_r | got_w != 0
    })?;
    if rd != 0 {
        user::write_val(rd, &got_r)?;
    }
    if wr != 0 {
        user::write_val(wr, &got_w)?;
    }
    if ex != 0 {
        user::write_val(ex, &0u64)?;
    }
    Ok((got_r.count_ones() + got_w.count_ones()) as isize)
}

// ---- generated /proc files -------------------------------------------------------

/// A read-only file whose contents were generated when it was opened.
struct ProcFile(Vec<u8>);

impl fs::Inode for ProcFile {
    fn stat(&self) -> abi::Stat {
        abi::Stat { size: self.0.len() as u64, read_only: 1, ..Default::default() }
    }
    fn read_at(&self, off: u64, buf: &mut [u8]) -> fs::FsResult<usize> {
        let off = (off as usize).min(self.0.len());
        let n = buf.len().min(self.0.len() - off);
        buf[..n].copy_from_slice(&self.0[off..off + n]);
        Ok(n)
    }
    fn as_any(&self) -> &dyn core::any::Any {
        self
    }
}

/// The generated `/proc` files.
const PROC_FILES: [&str; 8] =
    ["/proc/meminfo", "/proc/mounts", "/proc/self/mounts", "/proc/cpuinfo", "/proc/uptime", "/proc/loadavg", "/proc/version", "/proc/self/cmdline"];

/// Contents of a supported `/proc` file (`p` is used for `/proc/self`).
fn proc_file(p: &Process, path: &str) -> Option<Vec<u8>> {
    use core::fmt::Write;
    let mut s = String::new();
    match path {
        "/proc/meminfo" => {
            let (total, free) = crate::mm::frame::stats();
            let _ = write!(
                s,
                "MemTotal: {:>12} kB\nMemFree: {:>13} kB\nMemAvailable: {:>8} kB\nBuffers: {:>13} kB\nCached: {:>14} kB\nSwapTotal: {:>11} kB\nSwapFree: {:>12} kB\n",
                total / 1024,
                free / 1024,
                free / 1024,
                0,
                0,
                0,
                0
            );
        }
        "/proc/mounts" | "/proc/self/mounts" => {
            for (mp, src, kind) in fs::mounts() {
                let kind = if kind == "fat32" || kind == "fat" { "vfat" } else { kind };
                let src = if src.is_empty() { kind.into() } else { src };
                let _ = writeln!(s, "{} {} {} rw 0 0", src.replace(' ', "_"), mp, kind);
            }
        }
        "/proc/cpuinfo" => {
            for i in 0..crate::percpu::online_count() {
                let _ = writeln!(s, "processor\t: {}\nmodel name\t: Ochre virtual CPU ({})\n", i, crate::arch::NAME);
            }
        }
        "/proc/uptime" => {
            let ms = crate::hal::now_ms();
            let _ = writeln!(s, "{}.{:02} 0.00", ms / 1000, (ms % 1000) / 10);
        }
        "/proc/loadavg" => {
            let n = proc::all().len();
            let _ = writeln!(s, "0.00 0.00 0.00 1/{} {}", n, p.pid);
        }
        "/proc/version" => {
            let _ = writeln!(s, "Ochre version 6.1.0-ochre ({}) {}", crate::arch::NAME, abi::VERSION);
        }
        "/proc/self/cmdline" => {
            s.push_str(&p.path);
            s.push('\0');
            for a in &p.args {
                s.push_str(a);
                s.push('\0');
            }
        }
        _ => return None,
    }
    Some(s.into_bytes())
}
