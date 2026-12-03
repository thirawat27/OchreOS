//! POSIX calls: `unistd.h`, `fcntl.h`, `sys/stat.h`, `sys/wait.h`,
//! `spawn.h`, `poll.h`, `sys/uio.h`.
//!
//! Ochre starts programs with `SPAWN` rather than `fork` and `exec`, so
//! `posix_spawn` is the way to run another program; `fork` and the `exec`
//! family fail with `ENOSYS`.

use alloc::vec::Vec;
use core::ffi::{c_char, c_int, c_long, c_uint, c_void};
use core::ptr::null_mut;

use crate::{EBADF, EINVAL, ENOSYS, ERANGE, Global, cstr, errno, path, set_errno, sysret};
use rt::sys::{self, call1, call2, call3, call4, call5};

pub const PATH_MAX: usize = abi::MAX_PATH;

// fcntl.h
pub const O_RDONLY: c_int = 0;
pub const O_WRONLY: c_int = 1;
pub const O_RDWR: c_int = 2;
pub const O_ACCMODE: c_int = 3;
pub const O_CREAT: c_int = 0o100;
pub const O_EXCL: c_int = 0o200;
pub const O_NOCTTY: c_int = 0o400;
pub const O_TRUNC: c_int = 0o1000;
pub const O_APPEND: c_int = 0o2000;
pub const O_NONBLOCK: c_int = 0o4000;
pub const O_DIRECTORY: c_int = 0o200000;
pub const O_NOFOLLOW: c_int = 0o400000;
pub const O_CLOEXEC: c_int = 0o2000000;
const KNOWN_FLAGS: c_int = O_ACCMODE | O_CREAT | O_EXCL | O_NOCTTY | O_TRUNC | O_APPEND | O_NONBLOCK | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC;

const F_DUPFD: c_int = 0;
const F_GETFD: c_int = 1;
const F_SETFD: c_int = 2;
const F_GETFL: c_int = 3;
const F_SETFL: c_int = 4;
const F_DUPFD_CLOEXEC: c_int = 1030;

// sys/stat.h
pub const S_IFMT: u32 = 0o170000;
pub const S_IFDIR: u32 = 0o040000;
pub const S_IFCHR: u32 = 0o020000;
pub const S_IFREG: u32 = 0o100000;
pub const S_IFIFO: u32 = 0o010000;
pub const S_IFLNK: u32 = 0o120000;

static UMASK: Global<u32> = Global::new(0o022);

// ---- opening files ---------------------------------------------------------------

/// Ochre's `OPEN` flags for C flags, or `EINVAL`.
fn open_flags(flags: c_int) -> Result<usize, c_int> {
    use abi::open::*;
    if flags & !KNOWN_FLAGS != 0 {
        return Err(EINVAL);
    }
    let mut f = match flags & O_ACCMODE {
        O_RDONLY => READ,
        O_WRONLY => WRITE,
        O_RDWR => READ | WRITE,
        _ => return Err(EINVAL),
    };
    if flags & O_CREAT != 0 {
        f |= CREATE;
    }
    if flags & O_TRUNC != 0 && f & WRITE != 0 {
        f |= TRUNCATE;
    }
    if flags & O_APPEND != 0 {
        f |= APPEND;
    }
    if flags & O_DIRECTORY != 0 {
        f |= DIRECTORY;
    }
    Ok(f)
}

fn exists(p: &[u8]) -> bool {
    let mut st = abi::Stat::default();
    call3(sys::LSTAT, p.as_ptr() as usize, p.len(), &mut st as *mut _ as usize) >= 0
}

pub(crate) unsafe fn open_mode(p: *const c_char, flags: c_int, mode: c_uint) -> c_int {
    let p = match unsafe { path(p) } {
        Ok(p) => p,
        Err(e) => {
            set_errno(e);
            return -1;
        }
    };
    let f = match open_flags(flags) {
        Ok(f) => f,
        Err(e) => {
            set_errno(e);
            return -1;
        }
    };
    let creating = flags & O_CREAT != 0 && !exists(p);
    if flags & O_CREAT != 0 && flags & O_EXCL != 0 && !creating {
        set_errno(abi::err::EEXIST as c_int);
        return -1;
    }
    if flags & O_NOFOLLOW != 0 {
        let mut st = abi::Stat::default();
        if call3(sys::LSTAT, p.as_ptr() as usize, p.len(), &mut st as *mut _ as usize) >= 0 && st.is_link != 0 {
            set_errno(abi::err::ELOOP as c_int);
            return -1;
        }
    }
    let fd = sysret(call3(sys::OPEN, p.as_ptr() as usize, p.len(), f));
    if fd >= 0 && creating {
        // File systems without permissions (FAT) refuse; the file is there all the same.
        let m = (mode & 0o7777) & !*UMASK.get();
        call3(sys::CHMOD, p.as_ptr() as usize, p.len(), m as usize);
    }
    fd as c_int
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn open(p: *const c_char, flags: c_int, mut args: ...) -> c_int {
    let mode = if flags & O_CREAT != 0 { unsafe { args.next_arg::<c_uint>() } } else { 0 };
    unsafe { open_mode(p, flags, mode) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn creat(p: *const c_char, mode: c_uint) -> c_int {
    unsafe { open_mode(p, O_WRONLY | O_CREAT | O_TRUNC, mode) }
}

#[unsafe(no_mangle)]
pub extern "C" fn close(fd: c_int) -> c_int {
    if fd < 0 {
        set_errno(EBADF);
        return -1;
    }
    sysret(call1(sys::CLOSE, fd as usize)) as c_int
}

fn fd_ok(fd: c_int) -> bool {
    if fd < 0 {
        set_errno(EBADF);
    }
    fd >= 0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn read(fd: c_int, buf: *mut c_void, n: usize) -> isize {
    if !fd_ok(fd) {
        return -1;
    }
    sysret(call3(sys::READ, fd as usize, buf as usize, n))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn write(fd: c_int, buf: *const c_void, n: usize) -> isize {
    if !fd_ok(fd) {
        return -1;
    }
    sysret(call3(sys::WRITE, fd as usize, buf as usize, n))
}

#[unsafe(no_mangle)]
pub extern "C" fn lseek(fd: c_int, off: i64, whence: c_int) -> i64 {
    if !fd_ok(fd) {
        return -1;
    }
    if !(0..=2).contains(&whence) {
        set_errno(EINVAL);
        return -1;
    }
    sysret(call3(sys::SEEK, fd as usize, off as usize, whence as usize)) as i64
}

/// `pread`/`pwrite`: at an offset, leaving the file position as it was.
unsafe fn at_offset(fd: c_int, off: i64, f: &mut dyn FnMut() -> isize) -> isize {
    if off < 0 {
        set_errno(EINVAL);
        return -1;
    }
    let was = lseek(fd, 0, 1);
    if was < 0 || lseek(fd, off, 0) < 0 {
        return -1;
    }
    let r = f();
    let e = errno();
    lseek(fd, was, 0);
    set_errno(e);
    r
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pread(fd: c_int, buf: *mut c_void, n: usize, off: i64) -> isize {
    unsafe { at_offset(fd, off, &mut || read(fd, buf, n)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pwrite(fd: c_int, buf: *const c_void, n: usize, off: i64) -> isize {
    unsafe { at_offset(fd, off, &mut || write(fd, buf, n)) }
}

#[repr(C)]
pub struct iovec {
    base: *mut c_void,
    len: usize,
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn readv(fd: c_int, iov: *const iovec, n: c_int) -> isize {
    if !(0..=1024).contains(&n) {
        set_errno(EINVAL);
        return -1;
    }
    let mut total = 0;
    for i in 0..n as usize {
        let v = unsafe { &*iov.add(i) };
        let r = unsafe { read(fd, v.base, v.len) };
        if r < 0 {
            return if total > 0 { total } else { -1 };
        }
        total += r;
        if (r as usize) < v.len {
            break;
        }
    }
    total
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn writev(fd: c_int, iov: *const iovec, n: c_int) -> isize {
    if !(0..=1024).contains(&n) {
        set_errno(EINVAL);
        return -1;
    }
    let mut total = 0;
    for i in 0..n as usize {
        let v = unsafe { &*iov.add(i) };
        let r = unsafe { write(fd, v.base, v.len) };
        if r < 0 {
            return if total > 0 { total } else { -1 };
        }
        total += r;
        if (r as usize) < v.len {
            break;
        }
    }
    total
}

#[unsafe(no_mangle)]
pub extern "C" fn dup(fd: c_int) -> c_int {
    if !fd_ok(fd) {
        return -1;
    }
    sysret(call1(sys::DUP, fd as usize)) as c_int
}

#[unsafe(no_mangle)]
pub extern "C" fn dup2(old: c_int, new: c_int) -> c_int {
    if !fd_ok(old) || !fd_ok(new) {
        return -1;
    }
    if old == new {
        // Valid only if `old` is open.
        return if fcntl_getfl(old) < 0 { -1 } else { new };
    }
    sysret(call2(sys::DUP2, old as usize, new as usize)) as c_int
}

#[unsafe(no_mangle)]
pub extern "C" fn dup3(old: c_int, new: c_int, flags: c_int) -> c_int {
    if old == new || flags & !O_CLOEXEC != 0 {
        set_errno(EINVAL);
        return -1;
    }
    dup2(old, new)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pipe2(fds: *mut c_int, flags: c_int) -> c_int {
    if flags & !(O_NONBLOCK | O_CLOEXEC) != 0 {
        set_errno(EINVAL);
        return -1;
    }
    let kf = if flags & O_NONBLOCK != 0 { abi::pipe::NONBLOCK_READ | abi::pipe::NONBLOCK_WRITE } else { 0 };
    match rt::proc::pipe(kf) {
        Ok((r, w)) => {
            unsafe {
                *fds = r as c_int;
                *fds.add(1) = w as c_int;
            }
            0
        }
        Err(e) => sysret(e) as c_int,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pipe(fds: *mut c_int) -> c_int {
    unsafe { pipe2(fds, 0) }
}

fn fcntl_getfl(fd: c_int) -> c_int {
    let r = sysret(call3(sys::FCNTL, fd as usize, abi::fcntl::GETFL, 0));
    if r < 0 {
        return -1;
    }
    let r = r as usize;
    let mut f = match (r & abi::open::READ != 0, r & abi::open::WRITE != 0) {
        (true, true) => O_RDWR,
        (false, true) => O_WRONLY,
        _ => O_RDONLY,
    };
    if r & abi::open::APPEND != 0 {
        f |= O_APPEND;
    }
    f
}

/// `F_DUPFD`, `F_GETFL`, and `F_GETFD`/`F_SETFD` (there is no `exec`, so
/// close-on-exec has no effect). `F_SETFL` can only keep the flags as they are.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fcntl(fd: c_int, cmd: c_int, mut args: ...) -> c_int {
    if !fd_ok(fd) {
        return -1;
    }
    match cmd {
        F_DUPFD | F_DUPFD_CLOEXEC => {
            let from = unsafe { args.next_arg::<c_int>() };
            if from < 0 {
                set_errno(EINVAL);
                return -1;
            }
            sysret(call3(sys::FCNTL, fd as usize, abi::fcntl::DUPFD, from as usize)) as c_int
        }
        F_GETFL => fcntl_getfl(fd),
        F_GETFD => {
            if fcntl_getfl(fd) < 0 {
                return -1;
            }
            0
        }
        F_SETFD => {
            let _ = unsafe { args.next_arg::<c_int>() };
            if fcntl_getfl(fd) < 0 { -1 } else { 0 }
        }
        F_SETFL => {
            let want = unsafe { args.next_arg::<c_int>() };
            let have = fcntl_getfl(fd);
            if have < 0 {
                return -1;
            }
            if (want & (O_APPEND | O_NONBLOCK)) == (have & (O_APPEND | O_NONBLOCK)) {
                return 0;
            }
            set_errno(EINVAL);
            -1
        }
        _ => {
            set_errno(EINVAL);
            -1
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn ftruncate(fd: c_int, len: i64) -> c_int {
    if !fd_ok(fd) {
        return -1;
    }
    if len < 0 {
        set_errno(EINVAL);
        return -1;
    }
    sysret(call2(sys::FTRUNCATE, fd as usize, len as usize)) as c_int
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn truncate(p: *const c_char, len: i64) -> c_int {
    let fd = unsafe { open_mode(p, O_WRONLY, 0) };
    if fd < 0 {
        return -1;
    }
    let r = ftruncate(fd, len);
    let e = errno();
    close(fd);
    set_errno(e);
    r
}

#[unsafe(no_mangle)]
pub extern "C" fn fsync(fd: c_int) -> c_int {
    if !fd_ok(fd) {
        return -1;
    }
    sysret(call1(sys::FSYNC, fd as usize)) as c_int
}

#[unsafe(no_mangle)]
pub extern "C" fn fdatasync(fd: c_int) -> c_int {
    fsync(fd)
}

#[unsafe(no_mangle)]
pub extern "C" fn sync() {}

// ---- names ---------------------------------------------------------------------------

macro_rules! with_path {
    ($p:expr, |$b:ident| $body:expr) => {
        match unsafe { path($p) } {
            Ok($b) => $body,
            Err(e) => {
                set_errno(e);
                -1
            }
        }
    };
}

fn stat_raw(n: usize, p: &[u8]) -> Result<abi::Stat, c_int> {
    let mut st = abi::Stat::default();
    let r = call3(n, p.as_ptr() as usize, p.len(), &mut st as *mut _ as usize);
    if r < 0 { Err((-r) as c_int) } else { Ok(st) }
}

/// `unlink` removes files and links, not directories (`rmdir` does).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn unlink(p: *const c_char) -> c_int {
    with_path!(p, |b| match stat_raw(sys::LSTAT, b) {
        Ok(st) if st.is_dir != 0 && st.is_link == 0 => {
            set_errno(abi::err::EISDIR as c_int);
            -1
        }
        _ => sysret(call2(sys::UNLINK, b.as_ptr() as usize, b.len())) as c_int,
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rmdir(p: *const c_char) -> c_int {
    with_path!(p, |b| match stat_raw(sys::LSTAT, b) {
        Ok(st) if st.is_dir == 0 || st.is_link != 0 => {
            set_errno(abi::err::ENOTDIR as c_int);
            -1
        }
        Err(e) => {
            set_errno(e);
            -1
        }
        Ok(_) => sysret(call2(sys::UNLINK, b.as_ptr() as usize, b.len())) as c_int,
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn remove(p: *const c_char) -> c_int {
    with_path!(p, |b| sysret(call2(sys::UNLINK, b.as_ptr() as usize, b.len())) as c_int)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rename(from: *const c_char, to: *const c_char) -> c_int {
    let (a, b) = match unsafe { (path(from), path(to)) } {
        (Ok(a), Ok(b)) => (a, b),
        (Err(e), _) | (_, Err(e)) => {
            set_errno(e);
            return -1;
        }
    };
    sysret(call4(sys::RENAME, a.as_ptr() as usize, a.len(), b.as_ptr() as usize, b.len())) as c_int
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn mkdir(p: *const c_char, mode: c_uint) -> c_int {
    with_path!(p, |b| {
        let r = sysret(call2(sys::MKDIR, b.as_ptr() as usize, b.len())) as c_int;
        if r == 0 {
            call3(sys::CHMOD, b.as_ptr() as usize, b.len(), ((mode & 0o7777) & !*UMASK.get()) as usize);
        }
        r
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn chdir(p: *const c_char) -> c_int {
    with_path!(p, |b| sysret(call2(sys::CHDIR, b.as_ptr() as usize, b.len())) as c_int)
}

#[unsafe(no_mangle)]
pub extern "C" fn fchdir(_fd: c_int) -> c_int {
    set_errno(ENOSYS);
    -1
}

pub(crate) fn cwd() -> Result<Vec<u8>, c_int> {
    rt::fs::getcwd().map(|s| s.into_bytes()).map_err(|e| (-e) as c_int)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn getcwd(buf: *mut c_char, size: usize) -> *mut c_char {
    if !buf.is_null() && size == 0 {
        set_errno(EINVAL);
        return null_mut();
    }
    let c = match cwd() {
        Ok(c) => c,
        Err(e) => {
            set_errno(e);
            return null_mut();
        }
    };
    let dst = if buf.is_null() {
        let n = if size == 0 { c.len() + 1 } else { size };
        let d = unsafe { crate::stdlib::malloc(n) } as *mut c_char;
        if d.is_null() {
            return null_mut();
        }
        if c.len() + 1 > n {
            unsafe { crate::stdlib::free(d as *mut c_void) };
            set_errno(ERANGE);
            return null_mut();
        }
        d
    } else {
        if c.len() + 1 > size {
            set_errno(ERANGE);
            return null_mut();
        }
        buf
    };
    unsafe {
        core::ptr::copy_nonoverlapping(c.as_ptr(), dst as *mut u8, c.len());
        *dst.add(c.len()) = 0;
    }
    dst
}

const R_OK: c_int = 4;
const W_OK: c_int = 2;
const X_OK: c_int = 1;

/// Checks the permission bits against the caller's user (root may do
/// anything but run a file nobody may run).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn access(p: *const c_char, mode: c_int) -> c_int {
    if mode & !(R_OK | W_OK | X_OK) != 0 {
        set_errno(EINVAL);
        return -1;
    }
    with_path!(p, |b| match stat_raw(sys::STAT, b) {
        Err(e) => {
            set_errno(e);
            -1
        }
        Ok(st) => {
            let uid = rt::user::uid();
            let bits = (st.mode as c_int) & 0o777;
            let have = if uid == 0 {
                R_OK | W_OK | if bits & 0o111 != 0 || st.is_dir != 0 { X_OK } else { 0 }
            } else if uid == st.uid {
                bits >> 6
            } else if rt::user::gid() == st.gid {
                (bits >> 3) & 7
            } else {
                bits & 7
            };
            let have = if st.read_only != 0 { have & !W_OK } else { have };
            if mode & !have != 0 {
                set_errno(abi::err::EACCES as c_int);
                -1
            } else {
                0
            }
        }
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn chmod(p: *const c_char, mode: c_uint) -> c_int {
    with_path!(p, |b| sysret(call3(sys::CHMOD, b.as_ptr() as usize, b.len(), (mode & 0o7777) as usize)) as c_int)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn chown(p: *const c_char, uid: c_uint, gid: c_uint) -> c_int {
    with_path!(p, |b| sysret(call4(sys::CHOWN, b.as_ptr() as usize, b.len(), uid as usize, gid as usize)) as c_int)
}

#[unsafe(no_mangle)]
pub extern "C" fn fchmod(_fd: c_int, _mode: c_uint) -> c_int {
    set_errno(ENOSYS);
    -1
}

/// There are no hard links.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn link(_a: *const c_char, _b: *const c_char) -> c_int {
    set_errno(abi::err::EPERM as c_int);
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn symlink(target: *const c_char, l: *const c_char) -> c_int {
    let (t, l) = match unsafe { (path(target), path(l)) } {
        (Ok(a), Ok(b)) => (a, b),
        (Err(e), _) | (_, Err(e)) => {
            set_errno(e);
            return -1;
        }
    };
    sysret(call4(sys::SYMLINK, t.as_ptr() as usize, t.len(), l.as_ptr() as usize, l.len())) as c_int
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn readlink(p: *const c_char, buf: *mut c_char, n: usize) -> isize {
    let b = match unsafe { path(p) } {
        Ok(b) => b,
        Err(e) => {
            set_errno(e);
            return -1;
        }
    };
    let mut tmp = alloc::vec![0u8; PATH_MAX];
    let r = sysret(call4(sys::READLINK, b.as_ptr() as usize, b.len(), tmp.as_mut_ptr() as usize, tmp.len()));
    if r < 0 {
        return -1;
    }
    let k = (r as usize).min(n);
    unsafe { core::ptr::copy_nonoverlapping(tmp.as_ptr(), buf as *mut u8, k) };
    k as isize
}

#[unsafe(no_mangle)]
pub extern "C" fn umask(m: c_uint) -> c_uint {
    core::mem::replace(UMASK.get(), m & 0o777)
}

/// The absolute form of `p` with `.`, `..` and links resolved (for `realpath`).
pub(crate) fn resolve(p: &[u8]) -> Result<Vec<u8>, c_int> {
    let mut todo: Vec<u8> = if p.starts_with(b"/") { p.to_vec() } else { [cwd()?, b"/".to_vec(), p.to_vec()].concat() };
    let mut out: Vec<u8> = Vec::new();
    let mut hops = 0;
    loop {
        let comps: Vec<Vec<u8>> = todo.split(|&b| b == b'/').filter(|c| !c.is_empty()).map(|c| c.to_vec()).collect();
        let mut restart = None;
        for (i, c) in comps.iter().enumerate() {
            match c.as_slice() {
                b"." => continue,
                b".." => {
                    let cut = out.iter().rposition(|&b| b == b'/').unwrap_or(0);
                    out.truncate(cut);
                    continue;
                }
                _ => {}
            }
            let mut next = out.clone();
            next.push(b'/');
            next.extend_from_slice(c);
            let st = stat_raw(sys::LSTAT, &next)?;
            if st.is_link != 0 {
                hops += 1;
                if hops > 40 {
                    return Err(abi::err::ELOOP as c_int);
                }
                let t = rt::fs::read_link(core::str::from_utf8(&next).map_err(|_| EINVAL)?).map_err(|e| (-e) as c_int)?.into_bytes();
                let rest = comps[i + 1..].join(&b'/');
                let base = if t.starts_with(b"/") { Vec::new() } else { out.clone() };
                restart = Some([base, b"/".to_vec(), t, b"/".to_vec(), rest].concat());
                break;
            }
            if st.is_dir == 0 && i + 1 < comps.len() {
                return Err(abi::err::ENOTDIR as c_int);
            }
            out = next;
        }
        match restart {
            Some(r) => {
                todo = r;
                out.clear();
            }
            None => break,
        }
    }
    if out.is_empty() {
        out.push(b'/');
    }
    Ok(out)
}

// ---- status ----------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct timespec {
    pub tv_sec: i64,
    pub tv_nsec: c_long,
}

#[repr(C)]
#[derive(Default)]
pub struct stat {
    st_dev: u64,
    st_ino: u64,
    st_mode: u32,
    st_nlink: u64,
    st_uid: u32,
    st_gid: u32,
    st_rdev: u64,
    st_size: i64,
    st_blksize: i64,
    st_blocks: i64,
    st_atim: timespec,
    st_mtim: timespec,
    st_ctim: timespec,
}

/// A number standing for the file (Ochre has no inode numbers to give out):
/// a hash of its absolute path, so two names of one file compare equal
/// after links are resolved.
fn ino_of(p: &[u8], follow: bool) -> u64 {
    let full = if follow { resolve(p).unwrap_or_else(|_| p.to_vec()) } else { p.to_vec() };
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in &full {
        h = (h ^ b as u64).wrapping_mul(0x100_0000_01b3);
    }
    h | 1
}

fn fill(out: &mut stat, st: &abi::Stat, kind: u32) {
    *out = stat {
        st_dev: 1,
        st_mode: kind | (st.mode as u32 & 0o7777),
        st_nlink: 1,
        st_uid: st.uid,
        st_gid: st.gid,
        st_size: st.size as i64,
        st_blksize: 4096,
        st_blocks: st.size.div_ceil(512) as i64,
        st_atim: timespec { tv_sec: st.mtime as i64, tv_nsec: 0 },
        st_mtim: timespec { tv_sec: st.mtime as i64, tv_nsec: 0 },
        st_ctim: timespec { tv_sec: st.mtime as i64, tv_nsec: 0 },
        ..Default::default()
    };
}

fn kind(st: &abi::Stat) -> u32 {
    if st.is_link != 0 {
        S_IFLNK
    } else if st.is_dir != 0 {
        S_IFDIR
    } else {
        S_IFREG
    }
}

unsafe fn stat_common(n: usize, p: *const c_char, out: *mut stat) -> c_int {
    with_path!(p, |b| match stat_raw(n, b) {
        Ok(st) => {
            let o = unsafe { &mut *out };
            fill(o, &st, kind(&st));
            o.st_ino = ino_of(b, n == sys::STAT);
            0
        }
        Err(e) => {
            set_errno(e);
            -1
        }
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn stat(p: *const c_char, out: *mut stat) -> c_int {
    unsafe { stat_common(sys::STAT, p, out) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lstat(p: *const c_char, out: *mut stat) -> c_int {
    unsafe { stat_common(sys::LSTAT, p, out) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fstat(fd: c_int, out: *mut stat) -> c_int {
    if !fd_ok(fd) {
        return -1;
    }
    let mut st = abi::Stat::default();
    if sysret(call2(sys::FSTAT, fd as usize, &mut st as *mut _ as usize)) < 0 {
        return -1;
    }
    // Pipes, terminals and sockets have no status of their own.
    let k = if rt::pty::is_terminal(fd as usize) {
        st.mode = 0o620;
        S_IFCHR
    } else if st.mode == 0 && st.mtime == 0 && st.size == 0 && st.uid == 0 {
        st.mode = 0o600;
        S_IFIFO
    } else {
        kind(&st)
    };
    fill(unsafe { &mut *out }, &st, k);
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn isatty(fd: c_int) -> c_int {
    if fd >= 0 && rt::pty::is_terminal(fd as usize) {
        return 1;
    }
    set_errno(if fd >= 0 && fcntl_getfl(fd) >= 0 { abi::err::ENOTTY as c_int } else { EBADF });
    0
}

// ---- users -------------------------------------------------------------------------------

#[unsafe(no_mangle)]
pub extern "C" fn getuid() -> c_uint {
    rt::user::uid()
}
#[unsafe(no_mangle)]
pub extern "C" fn geteuid() -> c_uint {
    rt::user::uid()
}
#[unsafe(no_mangle)]
pub extern "C" fn getgid() -> c_uint {
    rt::user::gid()
}
#[unsafe(no_mangle)]
pub extern "C" fn getegid() -> c_uint {
    rt::user::gid()
}
#[unsafe(no_mangle)]
pub extern "C" fn setuid(u: c_uint) -> c_int {
    sysret(rt::user::set_uid(u).map_or_else(|e| e, |_| 0)) as c_int
}
#[unsafe(no_mangle)]
pub extern "C" fn setgid(g: c_uint) -> c_int {
    sysret(rt::user::set_gid(g).map_or_else(|e| e, |_| 0)) as c_int
}

static LOGIN: Global<[u8; 66]> = Global::new([0; 66]);

#[unsafe(no_mangle)]
pub extern "C" fn getlogin() -> *mut c_char {
    let Ok(n) = rt::user::name_of(rt::user::uid()) else { return null_mut() };
    let buf = LOGIN.get();
    let k = n.len().min(64);
    buf[..k].copy_from_slice(&n.as_bytes()[..k]);
    buf[k] = 0;
    buf.as_mut_ptr() as *mut c_char
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gethostname(buf: *mut c_char, n: usize) -> c_int {
    let name = b"ochre\0";
    if n < name.len() {
        set_errno(abi::err::ENAMETOOLONG as c_int);
        return -1;
    }
    unsafe { core::ptr::copy_nonoverlapping(name.as_ptr(), buf as *mut u8, name.len()) };
    0
}

// ---- processes -------------------------------------------------------------------------------

#[unsafe(no_mangle)]
pub extern "C" fn getpid() -> c_int {
    rt::proc::getpid() as c_int
}

#[unsafe(no_mangle)]
pub extern "C" fn getppid() -> c_int {
    let me = rt::proc::getpid();
    rt::proc::ps().into_iter().find(|p| p.pid == me).map_or(0, |p| p.ppid as c_int)
}

#[unsafe(no_mangle)]
pub extern "C" fn fork() -> c_int {
    set_errno(ENOSYS);
    -1
}

#[unsafe(no_mangle)]
pub extern "C" fn vfork() -> c_int {
    fork()
}

macro_rules! no_exec {
    ($($name:ident($($a:ident: $t:ty),*)),*) => {
        $(
            #[unsafe(no_mangle)]
            pub unsafe extern "C" fn $name($(_: $t),*) -> c_int {
                set_errno(ENOSYS);
                -1
            }
        )*
    };
}

no_exec!(
    execv(p: *const c_char, a: *const *const c_char),
    execvp(p: *const c_char, a: *const *const c_char),
    execve(p: *const c_char, a: *const *const c_char, e: *const *const c_char)
);

#[unsafe(no_mangle)]
pub unsafe extern "C" fn execl(_p: *const c_char, _a: *const c_char, _: ...) -> c_int {
    set_errno(ENOSYS);
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn execlp(_p: *const c_char, _a: *const c_char, _: ...) -> c_int {
    set_errno(ENOSYS);
    -1
}

/// What a spawned child's descriptors 0..=2 become: the parent's
/// descriptor, or -1 for none.
#[repr(C)]
pub struct posix_spawn_file_actions_t {
    used: c_int,
    /// (kind, fd, new fd); kind 1 = dup2, 2 = close, 3 = open.
    act: [[c_int; 3]; 8],
    /// Paths and flags of `open` actions (allocated).
    paths: [*mut c_char; 8],
    flags: [c_int; 8],
    modes: [c_uint; 8],
}

#[repr(C)]
pub struct posix_spawnattr_t {
    flags: c_int,
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn posix_spawn_file_actions_init(a: *mut posix_spawn_file_actions_t) -> c_int {
    unsafe { core::ptr::write_bytes(a, 0, 1) };
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn posix_spawn_file_actions_destroy(a: *mut posix_spawn_file_actions_t) -> c_int {
    let a = unsafe { &mut *a };
    for p in a.paths.iter_mut() {
        unsafe { crate::stdlib::free(*p as *mut c_void) };
        *p = null_mut();
    }
    a.used = 0;
    0
}

unsafe fn add_action(a: *mut posix_spawn_file_actions_t, kind: c_int, fd: c_int, new: c_int) -> Result<usize, c_int> {
    let a = unsafe { &mut *a };
    if fd < 0 || new < 0 {
        return Err(EBADF);
    }
    // Only the standard descriptors reach the child.
    if new > 2 {
        return Err(EINVAL);
    }
    let i = a.used as usize;
    if i >= a.act.len() {
        return Err(crate::ENOMEM);
    }
    a.act[i] = [kind, fd, new];
    a.used += 1;
    Ok(i)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn posix_spawn_file_actions_adddup2(a: *mut posix_spawn_file_actions_t, fd: c_int, new: c_int) -> c_int {
    unsafe { add_action(a, 1, fd, new) }.err().unwrap_or(0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn posix_spawn_file_actions_addclose(a: *mut posix_spawn_file_actions_t, fd: c_int) -> c_int {
    unsafe { add_action(a, 2, fd, fd) }.err().unwrap_or(0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn posix_spawn_file_actions_addopen(
    a: *mut posix_spawn_file_actions_t,
    fd: c_int,
    p: *const c_char,
    flags: c_int,
    mode: c_uint,
) -> c_int {
    match unsafe { add_action(a, 3, fd, fd) } {
        Ok(i) => {
            let a = unsafe { &mut *a };
            a.paths[i] = unsafe { crate::string::strdup(p) };
            a.flags[i] = flags;
            a.modes[i] = mode;
            0
        }
        Err(e) => e,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn posix_spawnattr_init(a: *mut posix_spawnattr_t) -> c_int {
    unsafe { (*a).flags = 0 };
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn posix_spawnattr_destroy(_a: *mut posix_spawnattr_t) -> c_int {
    0
}

/// Children started by this program, for `waitpid(-1, ...)`.
static CHILDREN: Global<Vec<u32>> = Global::new(Vec::new());

/// `posix_spawn`: the child gets this program's descriptors 0..=2 (after the
/// file actions) and working directory. `envp` is not passed on: Ochre has
/// no environment between programs.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn posix_spawn(
    pid: *mut c_int,
    p: *const c_char,
    fa: *const posix_spawn_file_actions_t,
    attr: *const posix_spawnattr_t,
    argv: *const *const c_char,
    _envp: *const *const c_char,
) -> c_int {
    let Ok(prog) = (unsafe { path(p) }) else { return abi::err::ENOENT as c_int };
    if !attr.is_null() && unsafe { (*attr).flags } != 0 {
        return EINVAL;
    }
    let mut stdio = [0, 1, 2].map(|fd| if fcntl_getfl(fd) >= 0 { fd } else { -1 });
    let mut opened = Vec::new();
    if !fa.is_null() {
        let fa = unsafe { &*fa };
        for i in 0..fa.used.clamp(0, 8) as usize {
            let [kind, fd, new] = fa.act[i];
            match kind {
                1 => {
                    if fcntl_getfl(fd) < 0 {
                        return EBADF;
                    }
                    stdio[new as usize] = fd;
                }
                2 => stdio[new as usize] = -1,
                _ => {
                    let f = unsafe { open_mode(fa.paths[i], fa.flags[i], fa.modes[i]) };
                    if f < 0 {
                        let e = errno();
                        opened.iter().for_each(|&f| {
                            close(f);
                        });
                        return e;
                    }
                    opened.push(f);
                    stdio[new as usize] = f;
                }
            }
        }
    }
    // Arguments after argv[0], each followed by a NUL.
    let mut args = Vec::new();
    if !argv.is_null() {
        let mut i = 1;
        loop {
            let a = unsafe { *argv.add(i) };
            if a.is_null() {
                break;
            }
            args.extend_from_slice(unsafe { cstr(a) });
            args.push(0);
            i += 1;
        }
    }
    let dir = cwd().unwrap_or_default();
    let ex = abi::SpawnEx { stdio, cwd_ptr: dir.as_ptr() as u64, cwd_len: dir.len() as u64, ..Default::default() };
    let r = call5(sys::SPAWN_EX, prog.as_ptr() as usize, prog.len(), args.as_ptr() as usize, args.len(), &ex as *const _ as usize);
    for f in opened {
        close(f);
    }
    if r < 0 {
        return (-r) as c_int;
    }
    CHILDREN.get().push(r as u32);
    if !pid.is_null() {
        unsafe { *pid = r as c_int };
    }
    0
}

/// Bare names are looked up in /sys/apps and /home/apps by the kernel.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn posix_spawnp(
    pid: *mut c_int,
    p: *const c_char,
    fa: *const posix_spawn_file_actions_t,
    attr: *const posix_spawnattr_t,
    argv: *const *const c_char,
    envp: *const *const c_char,
) -> c_int {
    unsafe { posix_spawn(pid, p, fa, attr, argv, envp) }
}

const WNOHANG: c_int = 1;

/// The `wait` status for an Ochre exit code: exit codes 0..=255, a signal
/// number for `-signal`, and faults as the signal POSIX names for them.
fn status_of(code: i32) -> c_int {
    use abi::{fault, sig};
    match code {
        0..=255 => code << 8,
        -64..=-1 => -code,
        _ => {
            (match -code - 100 {
                fault::ILLEGAL_INSTRUCTION => sig::ILL,
                fault::DIVIDE => sig::FPE,
                fault::PANIC => sig::ABRT,
                _ => sig::SEGV,
            }) as c_int
        }
    }
}

/// A child's code if it has ended (`Ok(None)`: still running).
fn reap(pid: u32, ms: usize) -> Result<Option<i32>, c_int> {
    let mut code = 0i32;
    let r = call3(sys::WAIT, pid as usize, ms, &mut code as *mut i32 as usize);
    match r {
        r if r >= 0 => {
            CHILDREN.get().retain(|&c| c != pid);
            Ok(Some(code))
        }
        r if r == -abi::err::ETIMEDOUT => Ok(None),
        r => {
            if r == -abi::err::ECHILD {
                CHILDREN.get().retain(|&c| c != pid);
            }
            Err((-r) as c_int)
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn waitpid(pid: c_int, status: *mut c_int, options: c_int) -> c_int {
    if options & !WNOHANG != 0 {
        set_errno(EINVAL);
        return -1;
    }
    let hang = options & WNOHANG == 0;
    let put = |code: i32| {
        if !status.is_null() {
            unsafe { *status = status_of(code) };
        }
    };
    if pid > 0 {
        return match reap(pid as u32, if hang { usize::MAX } else { 0 }) {
            Ok(Some(c)) => {
                put(c);
                pid
            }
            Ok(None) => 0,
            Err(e) => {
                set_errno(e);
                -1
            }
        };
    }
    if pid < -1 {
        // Process groups do not exist.
        set_errno(abi::err::ECHILD as c_int);
        return -1;
    }
    // Any child: look at each in turn.
    loop {
        let kids = CHILDREN.get().clone();
        if kids.is_empty() {
            set_errno(abi::err::ECHILD as c_int);
            return -1;
        }
        for k in kids {
            if let Ok(Some(c)) = reap(k, 0) {
                put(c);
                return k as c_int;
            }
        }
        if !hang {
            return 0;
        }
        if call1(sys::SLEEP, 10) == -abi::err::EINTR {
            set_errno(abi::err::EINTR as c_int);
            return -1;
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn wait(status: *mut c_int) -> c_int {
    unsafe { waitpid(-1, status, 0) }
}

// ---- time and the system -----------------------------------------------------------------

/// Sleep `ms`; false if a signal ended it.
pub(crate) fn sleep_ms(ms: u64) -> bool {
    call1(sys::SLEEP, ms.min(usize::MAX as u64 / 2) as usize) != -abi::err::EINTR
}

#[unsafe(no_mangle)]
pub extern "C" fn sleep(s: c_uint) -> c_uint {
    let start = rt::time::uptime_ms();
    if sleep_ms(s as u64 * 1000) {
        return 0;
    }
    let done = (rt::time::uptime_ms() - start) / 1000;
    (s as u64).saturating_sub(done) as c_uint
}

#[unsafe(no_mangle)]
pub extern "C" fn usleep(us: c_uint) -> c_int {
    if sleep_ms((us as u64).div_ceil(1000)) {
        0
    } else {
        set_errno(abi::err::EINTR as c_int);
        -1
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn pause() -> c_int {
    while sleep_ms(1 << 30) {}
    set_errno(abi::err::EINTR as c_int);
    -1
}

#[unsafe(no_mangle)]
pub extern "C" fn sched_yield() -> c_int {
    rt::proc::yield_now();
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn getpagesize() -> c_int {
    4096
}

#[unsafe(no_mangle)]
pub extern "C" fn sysconf(name: c_int) -> c_long {
    let info = rt::sysinfo();
    match name {
        0 => 4096,                               // _SC_ARG_MAX
        1 => 256,                                // _SC_CHILD_MAX
        2 => 100,                                // _SC_CLK_TCK
        3 => 1,                                  // _SC_NGROUPS_MAX
        4 => 256,                                // _SC_OPEN_MAX
        30 => 4096,                              // _SC_PAGESIZE
        43 => 4096,                              // _SC_LINE_MAX
        83 | 84 => info.ncpu.max(1) as c_long,   // _SC_NPROCESSORS_CONF / _ONLN
        85 => (info.total_mem / 4096) as c_long, // _SC_PHYS_PAGES
        86 => (info.free_mem / 4096) as c_long,  // _SC_AVPHYS_PAGES
        180 => 64,                               // _SC_HOST_NAME_MAX
        _ => {
            set_errno(EINVAL);
            -1
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn getentropy(buf: *mut c_void, n: usize) -> c_int {
    if n > 256 {
        set_errno(abi::err::EIO as c_int);
        return -1;
    }
    rt::random_fill(unsafe { core::slice::from_raw_parts_mut(buf as *mut u8, n) });
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn getrandom(buf: *mut c_void, n: usize, _flags: c_uint) -> isize {
    rt::random_fill(unsafe { core::slice::from_raw_parts_mut(buf as *mut u8, n) });
    n as isize
}

#[repr(C)]
pub struct pollfd {
    fd: c_int,
    events: i16,
    revents: i16,
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn poll(fds: *mut pollfd, n: u64, timeout: c_int) -> c_int {
    if n > 1024 {
        set_errno(EINVAL);
        return -1;
    }
    let t = if timeout < 0 { usize::MAX } else { timeout as usize };
    // `struct pollfd` has the kernel's layout.
    sysret(call3(sys::POLL, fds as usize, n as usize, t)) as c_int
}

// ---- getopt ---------------------------------------------------------------------------------

#[unsafe(no_mangle)]
pub static mut optarg: *mut c_char = null_mut();
#[unsafe(no_mangle)]
pub static mut optind: c_int = 1;
#[unsafe(no_mangle)]
pub static mut opterr: c_int = 1;
#[unsafe(no_mangle)]
pub static mut optopt: c_int = 0;
/// Position inside a group of options (`-abc`).
static NEXTCHAR: Global<usize> = Global::new(0);

/// POSIX `getopt`. A leading ':' in `opts` returns ':' for a missing
/// argument and keeps quiet; otherwise problems are reported on stderr.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn getopt(argc: c_int, argv: *const *mut c_char, opts: *const c_char) -> c_int {
    unsafe {
        optarg = null_mut();
        if optind <= 0 {
            optind = 1;
            *NEXTCHAR.get() = 0;
        }
        if optind >= argc {
            return -1;
        }
        let arg = *argv.add(optind as usize);
        if arg.is_null() {
            return -1;
        }
        let a = cstr(arg);
        let pos = NEXTCHAR.get();
        if *pos == 0 {
            if a.len() < 2 || a[0] != b'-' {
                return -1;
            }
            if a == b"--" {
                optind += 1;
                return -1;
            }
            *pos = 1;
        }
        let c = a[*pos];
        *pos += 1;
        let spec = cstr(opts);
        let quiet = spec.first() == Some(&b':');
        let finish_arg = |pos: &mut usize| {
            if *pos >= a.len() {
                *pos = 0;
                optind += 1;
            }
        };
        let found = spec.iter().position(|&s| s == c).filter(|_| c != b':');
        let Some(i) = found else {
            optopt = c as c_int;
            finish_arg(pos);
            if opterr != 0 && !quiet {
                crate::stdio::err_line(&[cstr(*argv), b": illegal option -- ", &[c]]);
            }
            return b'?' as c_int;
        };
        if spec.get(i + 1) != Some(&b':') {
            finish_arg(pos);
            return c as c_int;
        }
        if *pos < a.len() {
            optarg = arg.add(*pos);
            *pos = 0;
            optind += 1;
            return c as c_int;
        }
        *pos = 0;
        optind += 1;
        if optind >= argc {
            optopt = c as c_int;
            if quiet {
                return b':' as c_int;
            }
            if opterr != 0 {
                crate::stdio::err_line(&[cstr(*argv), b": option requires an argument -- ", &[c]]);
            }
            return b'?' as c_int;
        }
        optarg = *argv.add(optind as usize);
        optind += 1;
        c as c_int
    }
}

// ---- libgen.h, sys/utsname.h ----------------------------------------------------------------

static DOT: &[u8] = b".\0";
static SLASH: &[u8] = b"/\0";

/// POSIX `basename`: may change `p` (trailing slashes are cut).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn basename(p: *mut c_char) -> *mut c_char {
    if p.is_null() || unsafe { *p } == 0 {
        return DOT.as_ptr() as *mut c_char;
    }
    let mut n = unsafe { crate::string::strlen(p) };
    while n > 1 && unsafe { *p.add(n - 1) } == b'/' as c_char {
        n -= 1;
        unsafe { *p.add(n) = 0 };
    }
    if n == 1 && unsafe { *p } == b'/' as c_char {
        return SLASH.as_ptr() as *mut c_char;
    }
    let mut i = n;
    while i > 0 && unsafe { *p.add(i - 1) } != b'/' as c_char {
        i -= 1;
    }
    unsafe { p.add(i) }
}

/// POSIX `dirname`: may change `p`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dirname(p: *mut c_char) -> *mut c_char {
    if p.is_null() || unsafe { *p } == 0 {
        return DOT.as_ptr() as *mut c_char;
    }
    let b = |i: usize| unsafe { *p.add(i) } as u8;
    let mut n = unsafe { crate::string::strlen(p) };
    while n > 1 && b(n - 1) == b'/' {
        n -= 1;
    }
    while n > 0 && b(n - 1) != b'/' {
        n -= 1;
    }
    if n == 0 {
        return DOT.as_ptr() as *mut c_char;
    }
    while n > 1 && b(n - 1) == b'/' {
        n -= 1;
    }
    unsafe { *p.add(n) = 0 };
    p
}

#[repr(C)]
pub struct utsname {
    sysname: [c_char; 65],
    nodename: [c_char; 65],
    release: [c_char; 65],
    version: [c_char; 65],
    machine: [c_char; 65],
}

fn fill_field(dst: &mut [c_char; 65], s: &[u8]) {
    let n = s.len().min(64);
    for (d, &c) in dst.iter_mut().zip(&s[..n]) {
        *d = c as c_char;
    }
    dst[n] = 0;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn uname(u: *mut utsname) -> c_int {
    if u.is_null() {
        set_errno(crate::EFAULT);
        return -1;
    }
    let info = rt::sysinfo();
    let ver = info.version.iter().position(|&b| b == 0).map_or(&info.version[..], |n| &info.version[..n]);
    let u = unsafe { &mut *u };
    fill_field(&mut u.sysname, b"Ochre");
    fill_field(&mut u.nodename, b"ochre");
    fill_field(&mut u.release, ver);
    fill_field(&mut u.version, ver);
    fill_field(&mut u.machine, if cfg!(target_arch = "x86_64") { b"x86_64" } else { b"aarch64" });
    0
}
