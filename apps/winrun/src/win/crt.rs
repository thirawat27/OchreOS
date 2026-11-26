//! The C runtime: msvcrt.dll and the Universal CRT (ucrtbase.dll and its
//! api-ms-win-crt-*.dll forwarders) share this implementation.
//!
//! Streams: `FILE` objects have the msvcrt layout (48 bytes, followed by
//! room for the critical section MinGW's `_lock_file` puts after them); the
//! buffered state lives in a table on our side keyed by the `FILE` address.
//! The read/write buffer pointers in the `FILE` are kept empty so any
//! inlined `getc` / `putc` macro falls back to `_filbuf` / `_flsbuf`.
//!
//! Text mode drops the `\r` of `\r\n` on input; output is written as is
//! (Ochre text files use `\n`).

use alloc::string::String;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicI32, AtomicU32, AtomicUsize, Ordering};

use super::asm::variadic;
use super::fmt::{self, Input, SliceInput, Va};
use super::handles;
use super::kernel32::{self, handle_read, handle_seek, handle_write};
use super::{cstr, cstring, error, heap, wstr, wstring};
use crate::host;
use rt::sync::Mutex;

/// A static the program may write through a pointer (CRT data exports).
#[repr(C, align(16))]
pub struct Raw<T>(UnsafeCell<T>);
unsafe impl<T> Sync for Raw<T> {}
impl<T> Raw<T> {
    pub const fn new(v: T) -> Raw<T> {
        Raw(UnsafeCell::new(v))
    }
    pub fn ptr(&self) -> usize {
        self.0.get() as usize
    }
}

// ---- errno ----------------------------------------------------------------------------

pub const ENOENT: i32 = 2;
pub const EBADF: i32 = 9;
pub const ENOMEM: i32 = 12;
pub const EACCES: i32 = 13;
pub const EEXIST: i32 = 17;
pub const EINVAL: i32 = 22;
pub const EMFILE: i32 = 24;
pub const ENOSPC: i32 = 28;
pub const ERANGE: i32 = 34;

static ERRNO: AtomicI32 = AtomicI32::new(0);
static DOSERRNO: AtomicU32 = AtomicU32::new(0);

fn set_errno(e: i32) {
    ERRNO.store(e, Ordering::Relaxed);
}

/// Set errno from a Win32 error code.
fn errno_from_win(e: u32) {
    DOSERRNO.store(e, Ordering::Relaxed);
    set_errno(match e {
        error::FILE_NOT_FOUND | error::PATH_NOT_FOUND => ENOENT,
        error::ACCESS_DENIED | error::WRITE_PROTECT => EACCES,
        error::FILE_EXISTS | error::ALREADY_EXISTS => EEXIST,
        error::INVALID_HANDLE => EBADF,
        error::NOT_ENOUGH_MEMORY => ENOMEM,
        error::DISK_FULL => ENOSPC,
        error::TOO_MANY_OPEN_FILES => EMFILE,
        _ => EINVAL,
    });
}

unsafe extern "win64" fn _errno() -> usize {
    &ERRNO as *const AtomicI32 as usize
}

unsafe extern "win64" fn __doserrno() -> usize {
    &DOSERRNO as *const AtomicU32 as usize
}

unsafe extern "win64" fn _get_errno(out: *mut i32) -> i32 {
    if !out.is_null() {
        unsafe { *out = ERRNO.load(Ordering::Relaxed) };
    }
    0
}

unsafe extern "win64" fn _set_errno(e: i32) -> i32 {
    set_errno(e);
    0
}

fn errno_text(e: i32) -> &'static [u8] {
    match e {
        0 => b"No error\0",
        1 => b"Operation not permitted\0",
        2 => b"No such file or directory\0",
        3 => b"No such process\0",
        4 => b"Interrupted function call\0",
        5 => b"Input/output error\0",
        9 => b"Bad file descriptor\0",
        12 => b"Not enough space\0",
        13 => b"Permission denied\0",
        17 => b"File exists\0",
        20 => b"Not a directory\0",
        21 => b"Is a directory\0",
        22 => b"Invalid argument\0",
        24 => b"Too many open files\0",
        28 => b"No space left on device\0",
        33 => b"Domain error\0",
        34 => b"Result too large\0",
        41 => b"Directory not empty\0",
        _ => b"Unknown error\0",
    }
}

unsafe extern "win64" fn strerror(e: i32) -> usize {
    errno_text(e).as_ptr() as usize
}

unsafe extern "win64" fn strerror_s(buf: *mut u8, n: usize, e: i32) -> i32 {
    let t = errno_text(e);
    unsafe { super::put_cstr_trunc(buf, n, &t[..t.len() - 1]) };
    0
}

// ---- file descriptors -----------------------------------------------------------------

#[derive(Clone, Copy)]
struct Fd {
    handle: usize,
    text: bool,
}

static FDS: Mutex<Vec<Option<Fd>>> = Mutex::new(Vec::new());

fn fd_get(fd: i32) -> Option<Fd> {
    if fd < 0 {
        return None;
    }
    FDS.lock().get(fd as usize).copied().flatten()
}

fn fd_new(handle: usize, text: bool) -> i32 {
    let mut t = FDS.lock();
    let i = match t.iter().skip(3).position(|e| e.is_none()) {
        Some(i) => i + 3,
        None => {
            t.push(None);
            t.len() - 1
        }
    };
    t[i] = Some(Fd { handle, text });
    i as i32
}

fn fd_close(fd: i32) -> bool {
    let e = {
        let mut t = FDS.lock();
        match t.get_mut(fd.max(0) as usize) {
            Some(e) if fd >= 3 => e.take(),
            Some(Some(_)) => return true, // standard streams stay open
            _ => None,
        }
    };
    match e {
        Some(f) => {
            handles::close(f.handle);
            true
        }
        None => false,
    }
}

const O_WRONLY: i32 = 1;
const O_RDWR: i32 = 2;
const O_APPEND: i32 = 8;
const O_CREAT: i32 = 0x100;
const O_TRUNC: i32 = 0x200;
const O_EXCL: i32 = 0x400;
const O_TEXT: i32 = 0x4000;
const O_BINARY: i32 = 0x8000;

fn open_fd(path: &str, oflag: i32) -> i32 {
    let access = match oflag & 3 {
        O_WRONLY => kernel32::GENERIC_WRITE,
        O_RDWR => kernel32::GENERIC_READ | kernel32::GENERIC_WRITE,
        _ => kernel32::GENERIC_READ,
    };
    let disp = if oflag & O_CREAT != 0 {
        if oflag & O_EXCL != 0 {
            kernel32::CREATE_NEW
        } else if oflag & O_TRUNC != 0 {
            kernel32::CREATE_ALWAYS
        } else {
            kernel32::OPEN_ALWAYS
        }
    } else if oflag & O_TRUNC != 0 {
        kernel32::TRUNCATE_EXISTING
    } else {
        kernel32::OPEN_EXISTING
    };
    match kernel32::open_file(path, access, disp, 0, oflag & O_APPEND != 0) {
        Ok(h) => fd_new(h, oflag & O_BINARY == 0 && FMODE_TEXT.load(Ordering::Relaxed) != 0 || oflag & O_TEXT != 0),
        Err(e) => {
            errno_from_win(e);
            -1
        }
    }
}

/// `_fmode` (default text/binary mode for new files): 0 / _O_TEXT = text.
static FMODE: Raw<i32> = Raw::new(0);
static FMODE_TEXT: AtomicI32 = AtomicI32::new(1);
static COMMODE: Raw<i32> = Raw::new(0);

fn refresh_fmode() {
    let m = unsafe { *(FMODE.ptr() as *const i32) };
    FMODE_TEXT.store((m & O_BINARY == 0) as i32, Ordering::Relaxed);
}

unsafe extern "win64" fn _open(path: *const u8, oflag: i32, _pmode: i32) -> i32 {
    refresh_fmode();
    open_fd(&unsafe { cstring(path) }, oflag)
}

unsafe extern "win64" fn _wopen(path: *const u16, oflag: i32, _pmode: i32) -> i32 {
    refresh_fmode();
    open_fd(&unsafe { wstring(path) }, oflag)
}

unsafe extern "win64" fn _close(fd: i32) -> i32 {
    if fd_close(fd) {
        0
    } else {
        set_errno(EBADF);
        -1
    }
}

unsafe extern "win64" fn _read(fd: i32, buf: *mut u8, n: u32) -> i32 {
    let Some(f) = fd_get(fd) else {
        set_errno(EBADF);
        return -1;
    };
    if buf.is_null() {
        set_errno(EINVAL);
        return -1;
    }
    let b = unsafe { core::slice::from_raw_parts_mut(buf, n as usize) };
    match handle_read(f.handle, b) {
        Ok(k) => {
            if f.text {
                // drop the \r of \r\n pairs
                let mut w = 0;
                for r in 0..k {
                    if b[r] == b'\r' && r + 1 < k && b[r + 1] == b'\n' {
                        continue;
                    }
                    b[w] = b[r];
                    w += 1;
                }
                w as i32
            } else {
                k as i32
            }
        }
        Err(e) => {
            errno_from_win(e);
            -1
        }
    }
}

unsafe extern "win64" fn _write(fd: i32, buf: *const u8, n: u32) -> i32 {
    let Some(f) = fd_get(fd) else {
        set_errno(EBADF);
        return -1;
    };
    if buf.is_null() && n > 0 {
        set_errno(EINVAL);
        return -1;
    }
    match handle_write(f.handle, unsafe { core::slice::from_raw_parts(buf, n as usize) }) {
        Ok(k) => k as i32,
        Err(e) => {
            errno_from_win(e);
            -1
        }
    }
}

unsafe extern "win64" fn _lseeki64(fd: i32, off: i64, whence: i32) -> i64 {
    let Some(f) = fd_get(fd) else {
        set_errno(EBADF);
        return -1;
    };
    match handle_seek(f.handle, off, whence as usize) {
        Ok(p) => p as i64,
        Err(e) => {
            errno_from_win(e);
            -1
        }
    }
}

unsafe extern "win64" fn _lseek(fd: i32, off: i32, whence: i32) -> i32 {
    unsafe { _lseeki64(fd, off as i64, whence) as i32 }
}

unsafe extern "win64" fn _telli64(fd: i32) -> i64 {
    unsafe { _lseeki64(fd, 0, 1) }
}

unsafe extern "win64" fn _filelengthi64(fd: i32) -> i64 {
    match fd_get(fd).map(|f| kernel32::handle_size(f.handle)) {
        Some(Ok(s)) => s as i64,
        _ => {
            set_errno(EBADF);
            -1
        }
    }
}

unsafe extern "win64" fn _filelength(fd: i32) -> i32 {
    unsafe { _filelengthi64(fd) as i32 }
}

unsafe extern "win64" fn _isatty(fd: i32) -> i32 {
    match fd_get(fd).map(|f| handles::kind(f.handle)) {
        Some(Some(handles::Kind::Console(_))) => 0x40,
        _ => 0,
    }
}

unsafe extern "win64" fn _setmode(fd: i32, mode: i32) -> i32 {
    let mut t = FDS.lock();
    match t.get_mut(fd.max(0) as usize) {
        Some(Some(f)) => {
            let old = if f.text { O_TEXT } else { O_BINARY };
            f.text = mode & O_BINARY == 0;
            old
        }
        _ => {
            set_errno(EBADF);
            -1
        }
    }
}

unsafe extern "win64" fn _commit(fd: i32) -> i32 {
    if let Some(f) = fd_get(fd) {
        if let Some(handles::Kind::File { fd, .. }) = handles::kind(f.handle) {
            rt::sys::call1(rt::sys::FSYNC, fd);
        }
    }
    0
}

unsafe extern "win64" fn _get_osfhandle(fd: i32) -> usize {
    fd_get(fd).map(|f| f.handle).unwrap_or(handles::INVALID)
}

unsafe extern "win64" fn _open_osfhandle(h: usize, flags: i32) -> i32 {
    fd_new(h, flags & O_TEXT != 0)
}

unsafe extern "win64" fn _dup(fd: i32) -> i32 {
    // Handles are not duplicated: the new descriptor shares the handle.
    match fd_get(fd) {
        Some(f) if fd < 3 => fd_new(f.handle, f.text),
        _ => {
            set_errno(EBADF);
            -1
        }
    }
}

unsafe extern "win64" fn _eof(fd: i32) -> i32 {
    let Some(f) = fd_get(fd) else { return -1 };
    match (handle_seek(f.handle, 0, 1), kernel32::handle_size(f.handle)) {
        (Ok(p), Ok(s)) => (p >= s) as i32,
        _ => -1,
    }
}

// ---- streams --------------------------------------------------------------------------

const FILE_SIZE: usize = 48;
/// FILE plus the CRITICAL_SECTION MinGW's _lock_file uses for non-standard streams.
const FILEX_SIZE: usize = 128;
const IOB_ENTRIES: usize = 20;

/// The `_iob` array (stdin, stdout, stderr, then unused entries).
static IOB: Raw<[u8; FILE_SIZE * IOB_ENTRIES]> = Raw::new([0; FILE_SIZE * IOB_ENTRIES]);

pub fn iob(i: usize) -> usize {
    IOB.ptr() + i * FILE_SIZE
}

struct Stream {
    file: usize,
    fd: i32,
    read: bool,
    write: bool,
    eof: bool,
    err: bool,
    /// Bytes pushed back with ungetc (last pushed = last element).
    unget: Vec<u8>,
    rbuf: Vec<u8>,
    rpos: usize,
    wbuf: Vec<u8>,
    /// Allocated by fopen (freed by fclose), as opposed to _iob entries.
    owned: bool,
}

static STREAMS: Mutex<Vec<Stream>> = Mutex::new(Vec::new());

/// Set up the standard streams, descriptors and C runtime data.
pub fn init() {
    {
        let mut t = FDS.lock();
        t.clear();
        t.push(Some(Fd { handle: handles::STDIN, text: true }));
        t.push(Some(Fd { handle: handles::STDOUT, text: true }));
        t.push(Some(Fd { handle: handles::STDERR, text: true }));
    }
    let mut s = STREAMS.lock();
    s.clear();
    for i in 0..3 {
        let f = iob(i);
        unsafe {
            *((f + 24) as *mut i32) = if i == 0 { 1 } else { 2 }; // _IOREAD / _IOWRT
            *((f + 28) as *mut i32) = i as i32;
        }
        s.push(Stream { file: f, fd: i as i32, read: i == 0, write: i != 0, eof: false, err: false, unget: Vec::new(), rbuf: Vec::new(), rpos: 0, wbuf: Vec::new(), owned: false });
    }
    init_ctype();
    init_args();
}

fn with_stream<R>(f: usize, op: impl FnOnce(&mut Stream) -> R) -> Option<R> {
    let mut t = STREAMS.lock();
    t.iter_mut().find(|s| s.file == f).map(op)
}

fn flush_stream(s: &mut Stream) -> bool {
    if s.wbuf.is_empty() {
        return true;
    }
    let data = core::mem::take(&mut s.wbuf);
    match fd_get(s.fd).map(|f| handle_write(f.handle, &data)) {
        Some(Ok(_)) => true,
        _ => {
            s.err = true;
            false
        }
    }
}

/// Drop read-ahead data, moving the file position back to where the program is.
fn drop_readahead(s: &mut Stream) {
    let ahead = (s.rbuf.len() - s.rpos) + s.unget.len();
    if ahead > 0 {
        if let Some(f) = fd_get(s.fd) {
            if matches!(handles::kind(f.handle), Some(handles::Kind::File { .. })) {
                let _ = handle_seek(f.handle, -(ahead as i64), abi::seek::CUR);
            }
        }
    }
    s.rbuf.clear();
    s.rpos = 0;
    s.unget.clear();
}

/// Flush every stream (at exit and for fflush(NULL)).
pub fn flush_all() {
    let mut t = STREAMS.lock();
    for s in t.iter_mut() {
        flush_stream(s);
    }
}

fn is_console_fd(fd: i32) -> bool {
    matches!(fd_get(fd).map(|f| handles::kind(f.handle)), Some(Some(handles::Kind::Console(_))))
}

/// Write bytes to a stream. Console output is not buffered.
fn stream_write(f: usize, data: &[u8]) -> usize {
    let r = with_stream(f, |s| {
        if !s.write {
            s.err = true;
            return 0;
        }
        if !s.rbuf.is_empty() || !s.unget.is_empty() {
            drop_readahead(s);
        }
        if is_console_fd(s.fd) {
            if !flush_stream(s) {
                return 0;
            }
            match fd_get(s.fd).map(|x| handle_write(x.handle, data)) {
                Some(Ok(n)) => n,
                _ => {
                    s.err = true;
                    0
                }
            }
        } else {
            s.wbuf.extend_from_slice(data);
            if s.wbuf.len() >= 8192 && !flush_stream(s) {
                return 0;
            }
            data.len()
        }
    });
    match r {
        Some(n) => n,
        None => {
            set_errno(EBADF);
            0
        }
    }
}

/// Fill the read buffer: returns false at end of file or on error.
fn fill(f: usize) -> bool {
    let target = with_stream(f, |s| {
        flush_stream(s);
        if !s.read || s.eof {
            return None;
        }
        fd_get(s.fd).map(|x| x.handle)
    })
    .flatten();
    let Some(h) = target else { return false };
    // Read without holding the stream table (console reads block).
    let mut buf = alloc::vec![0u8; 4096];
    let r = handle_read(h, &mut buf);
    with_stream(f, |s| match r {
        Ok(0) => {
            s.eof = true;
            false
        }
        Ok(n) => {
            s.rbuf.drain(..s.rpos);
            s.rpos = 0;
            s.rbuf.extend_from_slice(&buf[..n]);
            true
        }
        Err(_) => {
            s.err = true;
            false
        }
    })
    .unwrap_or(false)
}

/// Next raw byte (no text-mode translation).
fn raw_getc(f: usize) -> Option<u8> {
    loop {
        let r = with_stream(f, |s| {
            if let Some(b) = s.unget.pop() {
                return Some(Some(b));
            }
            if s.rpos < s.rbuf.len() {
                let b = s.rbuf[s.rpos];
                s.rpos += 1;
                return Some(Some(b));
            }
            if s.eof {
                return Some(None);
            }
            None
        })?;
        if let Some(b) = r {
            return b;
        }
        if !fill(f) {
            return None;
        }
    }
}

fn stream_text(f: usize) -> bool {
    with_stream(f, |s| fd_get(s.fd).map(|x| x.text).unwrap_or(false)).unwrap_or(false)
}

/// Next character with text-mode `\r\n` -> `\n` translation.
fn stream_getc(f: usize) -> Option<u8> {
    let b = raw_getc(f)?;
    if b == b'\r' && stream_text(f) {
        match raw_getc(f) {
            Some(b'\n') => return Some(b'\n'),
            Some(o) => stream_ungetc(f, o),
            None => {}
        }
    }
    Some(b)
}

fn stream_ungetc(f: usize, b: u8) {
    with_stream(f, |s| {
        s.unget.push(b);
        s.eof = false;
    });
}

/// A stream as scanf input.
struct StreamInput(usize);

impl Input for StreamInput {
    fn get(&mut self) -> Option<u8> {
        stream_getc(self.0)
    }
    fn unget(&mut self, b: u8) {
        stream_ungetc(self.0, b)
    }
}

/// Parse an fopen mode: (oflag, read, write).
fn parse_mode(mode: &[u8]) -> Option<(i32, bool, bool)> {
    let (mut fl, mut r, mut w) = match mode.first()? {
        b'r' => (0, true, false),
        b'w' => (O_WRONLY | O_CREAT | O_TRUNC, false, true),
        b'a' => (O_WRONLY | O_CREAT | O_APPEND, false, true),
        _ => return None,
    };
    for &c in &mode[1..] {
        match c {
            b'+' => {
                fl = (fl & !3) | O_RDWR;
                r = true;
                w = true;
            }
            b'b' => fl |= O_BINARY,
            b't' => fl |= O_TEXT,
            b'x' => fl |= O_EXCL,
            b',' => break, // ccs=...
            _ => {}
        }
    }
    Some((fl, r, w))
}

fn new_stream(fd: i32, read: bool, write: bool) -> usize {
    let f = heap::alloc_block(FILEX_SIZE, true);
    if f == 0 {
        fd_close(fd);
        set_errno(ENOMEM);
        return 0;
    }
    unsafe {
        *((f + 24) as *mut i32) = if read && write { 0x80 } else if read { 1 } else { 2 };
        *((f + 28) as *mut i32) = fd;
    }
    STREAMS.lock().push(Stream { file: f, fd, read, write, eof: false, err: false, unget: Vec::new(), rbuf: Vec::new(), rpos: 0, wbuf: Vec::new(), owned: true });
    f
}

fn fopen_str(path: &str, mode: &[u8]) -> usize {
    let Some((fl, r, w)) = parse_mode(mode) else {
        set_errno(EINVAL);
        return 0;
    };
    refresh_fmode();
    let fd = open_fd(path, fl);
    if fd < 0 {
        return 0;
    }
    new_stream(fd, r, w)
}

unsafe extern "win64" fn fopen(path: *const u8, mode: *const u8) -> usize {
    if path.is_null() || mode.is_null() {
        set_errno(EINVAL);
        return 0;
    }
    unsafe { fopen_str(&cstring(path), cstr(mode)) }
}

unsafe extern "win64" fn _wfopen(path: *const u16, mode: *const u16) -> usize {
    if path.is_null() || mode.is_null() {
        set_errno(EINVAL);
        return 0;
    }
    unsafe { fopen_str(&wstring(path), wstring(mode).as_bytes()) }
}

unsafe extern "win64" fn fopen_s(out: *mut usize, path: *const u8, mode: *const u8) -> i32 {
    if out.is_null() {
        return EINVAL;
    }
    let f = unsafe { fopen(path, mode) };
    unsafe { *out = f };
    if f == 0 { ERRNO.load(Ordering::Relaxed) } else { 0 }
}

unsafe extern "win64" fn _wfopen_s(out: *mut usize, path: *const u16, mode: *const u16) -> i32 {
    if out.is_null() {
        return EINVAL;
    }
    let f = unsafe { _wfopen(path, mode) };
    unsafe { *out = f };
    if f == 0 { ERRNO.load(Ordering::Relaxed) } else { 0 }
}

unsafe extern "win64" fn _fdopen(fd: i32, mode: *const u8) -> usize {
    let (_, r, w) = parse_mode(unsafe { cstr(mode) }).unwrap_or((0, true, false));
    if fd_get(fd).is_none() {
        set_errno(EBADF);
        return 0;
    }
    new_stream(fd, r, w)
}

unsafe extern "win64" fn fclose(f: usize) -> i32 {
    let s = {
        let mut t = STREAMS.lock();
        match t.iter().position(|s| s.file == f) {
            Some(i) => {
                flush_stream(&mut t[i]);
                if t[i].owned { Some(t.remove(i)) } else { None }
            }
            None => {
                set_errno(EBADF);
                return -1;
            }
        }
    };
    if let Some(s) = s {
        fd_close(s.fd);
        heap::free_block(s.file);
    }
    0
}

unsafe extern "win64" fn _fcloseall() -> i32 {
    let files: Vec<usize> = STREAMS.lock().iter().filter(|s| s.owned).map(|s| s.file).collect();
    for f in &files {
        unsafe { fclose(*f) };
    }
    files.len() as i32
}

unsafe extern "win64" fn freopen(path: *const u8, mode: *const u8, f: usize) -> usize {
    let Some((fl, r, w)) = parse_mode(unsafe { cstr(mode) }) else { return 0 };
    if path.is_null() {
        return 0;
    }
    let fd = open_fd(&unsafe { cstring(path) }, fl);
    if fd < 0 {
        return 0;
    }
    let old = with_stream(f, |s| {
        flush_stream(s);
        let old = s.fd;
        *s = Stream { file: s.file, fd, read: r, write: w, eof: false, err: false, unget: Vec::new(), rbuf: Vec::new(), rpos: 0, wbuf: Vec::new(), owned: s.owned };
        old
    });
    match old {
        Some(o) => {
            if o >= 3 {
                fd_close(o);
            }
            unsafe { *((f + 28) as *mut i32) = fd };
            f
        }
        None => {
            fd_close(fd);
            0
        }
    }
}

unsafe extern "win64" fn fflush(f: usize) -> i32 {
    if f == 0 {
        flush_all();
        return 0;
    }
    match with_stream(f, flush_stream) {
        Some(true) => 0,
        _ => -1,
    }
}

unsafe extern "win64" fn fwrite(p: *const u8, size: usize, n: usize, f: usize) -> usize {
    let Some(total) = size.checked_mul(n) else { return 0 };
    if total == 0 || p.is_null() {
        return 0;
    }
    let k = stream_write(f, unsafe { core::slice::from_raw_parts(p, total) });
    k / size
}

unsafe extern "win64" fn fread(p: *mut u8, size: usize, n: usize, f: usize) -> usize {
    let Some(total) = size.checked_mul(n) else { return 0 };
    if total == 0 || p.is_null() {
        return 0;
    }
    let out = unsafe { core::slice::from_raw_parts_mut(p, total) };
    let text = stream_text(f);
    let mut got = 0;
    while got < total {
        if text {
            match stream_getc(f) {
                Some(b) => {
                    out[got] = b;
                    got += 1;
                }
                None => break,
            }
            continue;
        }
        // Binary: copy whole chunks of the buffer.
        let copied = with_stream(f, |s| {
            let mut k = 0;
            while got + k < total {
                if let Some(b) = s.unget.pop() {
                    out[got + k] = b;
                    k += 1;
                } else {
                    break;
                }
            }
            let avail = (s.rbuf.len() - s.rpos).min(total - got - k);
            out[got + k..got + k + avail].copy_from_slice(&s.rbuf[s.rpos..s.rpos + avail]);
            s.rpos += avail;
            k + avail
        })
        .unwrap_or(0);
        got += copied;
        if got < total && copied == 0 && !fill(f) {
            break;
        }
    }
    got / size
}

unsafe extern "win64" fn fputc(c: i32, f: usize) -> i32 {
    if stream_write(f, &[c as u8]) == 1 { c & 0xff } else { -1 }
}

unsafe extern "win64" fn _flsbuf(c: i32, f: usize) -> i32 {
    unsafe { fputc(c, f) }
}

unsafe extern "win64" fn fputs(s: *const u8, f: usize) -> i32 {
    let b = unsafe { cstr(s) };
    if stream_write(f, b) == b.len() { 0 } else { -1 }
}

unsafe extern "win64" fn puts(s: *const u8) -> i32 {
    let mut b = Vec::from(unsafe { cstr(s) });
    b.push(b'\n');
    if stream_write(iob(1), &b) == b.len() { 0 } else { -1 }
}

unsafe extern "win64" fn putchar(c: i32) -> i32 {
    unsafe { fputc(c, iob(1)) }
}

unsafe extern "win64" fn fgetc(f: usize) -> i32 {
    match stream_getc(f) {
        Some(b) => b as i32,
        None => -1,
    }
}

unsafe extern "win64" fn _filbuf(f: usize) -> i32 {
    unsafe { fgetc(f) }
}

unsafe extern "win64" fn getchar() -> i32 {
    unsafe { fgetc(iob(0)) }
}

unsafe extern "win64" fn ungetc(c: i32, f: usize) -> i32 {
    if c < 0 {
        return -1;
    }
    stream_ungetc(f, c as u8);
    c & 0xff
}

unsafe extern "win64" fn fgets(buf: *mut u8, n: i32, f: usize) -> usize {
    if buf.is_null() || n <= 0 {
        return 0;
    }
    let mut i = 0usize;
    while (i as i32) < n - 1 {
        match stream_getc(f) {
            Some(b) => {
                unsafe { *buf.add(i) = b };
                i += 1;
                if b == b'\n' {
                    break;
                }
            }
            None => break,
        }
    }
    if i == 0 {
        return 0;
    }
    unsafe { *buf.add(i) = 0 };
    buf as usize
}

/// gets() with a fixed upper bound (the caller's buffer size is unknown,
/// so lines are cut at 4095 characters).
unsafe extern "win64" fn gets(buf: *mut u8) -> usize {
    unsafe { fgets(buf, 4096, iob(0)) };
    if buf.is_null() {
        return 0;
    }
    let s = unsafe { cstr(buf) };
    if s.is_empty() && STREAMS.lock().first().is_some_and(|s| s.eof) {
        return 0;
    }
    if let Some(&b'\n') = s.last() {
        unsafe { *buf.add(s.len() - 1) = 0 };
    }
    buf as usize
}

unsafe extern "win64" fn feof(f: usize) -> i32 {
    with_stream(f, |s| s.eof && s.unget.is_empty() && s.rpos >= s.rbuf.len()).unwrap_or(false) as i32
}

unsafe extern "win64" fn ferror(f: usize) -> i32 {
    with_stream(f, |s| s.err).unwrap_or(false) as i32
}

unsafe extern "win64" fn clearerr(f: usize) {
    with_stream(f, |s| {
        s.err = false;
        s.eof = false;
    });
}

unsafe extern "win64" fn _fileno(f: usize) -> i32 {
    with_stream(f, |s| s.fd).unwrap_or(-1)
}

unsafe extern "win64" fn _fseeki64(f: usize, off: i64, whence: i32) -> i32 {
    let r = with_stream(f, |s| {
        flush_stream(s);
        // A relative seek must account for what was read ahead.
        let ahead = (s.rbuf.len() - s.rpos + s.unget.len()) as i64;
        s.rbuf.clear();
        s.rpos = 0;
        s.unget.clear();
        s.eof = false;
        let off = if whence == 1 { off - ahead } else { off };
        fd_get(s.fd).map(|x| handle_seek(x.handle, off, whence as usize))
    })
    .flatten();
    match r {
        Some(Ok(_)) => 0,
        _ => {
            set_errno(EINVAL);
            -1
        }
    }
}

unsafe extern "win64" fn fseek(f: usize, off: i32, whence: i32) -> i32 {
    unsafe { _fseeki64(f, off as i64, whence) }
}

unsafe extern "win64" fn _ftelli64(f: usize) -> i64 {
    let r = with_stream(f, |s| {
        let ahead = (s.rbuf.len() - s.rpos + s.unget.len()) as i64;
        let pending = s.wbuf.len() as i64;
        fd_get(s.fd).map(|x| handle_seek(x.handle, 0, 1).map(|p| p as i64 - ahead + pending))
    })
    .flatten();
    match r {
        Some(Ok(p)) => p,
        _ => {
            set_errno(EBADF);
            -1
        }
    }
}

unsafe extern "win64" fn ftell(f: usize) -> i32 {
    unsafe { _ftelli64(f) as i32 }
}

unsafe extern "win64" fn rewind(f: usize) {
    unsafe { _fseeki64(f, 0, 0) };
    with_stream(f, |s| s.err = false);
}

unsafe extern "win64" fn fgetpos(f: usize, pos: *mut i64) -> i32 {
    let p = unsafe { _ftelli64(f) };
    if p < 0 || pos.is_null() {
        return -1;
    }
    unsafe { *pos = p };
    0
}

unsafe extern "win64" fn fsetpos(f: usize, pos: *const i64) -> i32 {
    if pos.is_null() {
        return -1;
    }
    unsafe { _fseeki64(f, *pos, 0) }
}

unsafe extern "win64" fn setvbuf(_f: usize, _b: usize, _mode: i32, _size: usize) -> i32 {
    0
}

unsafe extern "win64" fn setbuf(_f: usize, _b: usize) {}

static TMP_COUNT: AtomicU32 = AtomicU32::new(0);

unsafe extern "win64" fn tmpfile() -> usize {
    let n = TMP_COUNT.fetch_add(1, Ordering::Relaxed);
    let name = alloc::format!("C:\\tmp\\winrun-{}-{}.tmp", rt::proc::getpid(), n);
    match kernel32::open_file(&name, kernel32::GENERIC_READ | kernel32::GENERIC_WRITE, kernel32::CREATE_ALWAYS, 0x0400_0000, false) {
        Ok(h) => new_stream(fd_new(h, false), true, true),
        Err(e) => {
            errno_from_win(e);
            0
        }
    }
}

unsafe extern "win64" fn __iob_func() -> usize {
    iob(0)
}

unsafe extern "win64" fn __acrt_iob_func(i: u32) -> usize {
    iob((i as usize).min(IOB_ENTRIES - 1))
}

// Wide character streams (UTF-16 in the program, UTF-8 on the stream).

unsafe extern "win64" fn fputwc(c: u16, f: usize) -> u16 {
    let s = String::from_utf16_lossy(&[c]);
    if stream_write(f, s.as_bytes()) == s.len() { c } else { 0xffff }
}

unsafe extern "win64" fn putwchar(c: u16) -> u16 {
    unsafe { fputwc(c, iob(1)) }
}

unsafe extern "win64" fn fputws(s: *const u16, f: usize) -> i32 {
    let t = unsafe { wstring(s) };
    if stream_write(f, t.as_bytes()) == t.len() { 0 } else { -1 }
}

unsafe extern "win64" fn _putws(s: *const u16) -> i32 {
    let mut t = unsafe { wstring(s) };
    t.push('\n');
    if stream_write(iob(1), t.as_bytes()) == t.len() { 0 } else { -1 }
}

/// Decode one UTF-8 character from a stream as a UTF-16 unit (BMP only).
fn stream_getwc(f: usize) -> Option<u16> {
    let b = stream_getc(f)?;
    let n = match b {
        0x00..=0x7f => return Some(b as u16),
        0xc0..=0xdf => 1,
        0xe0..=0xef => 2,
        0xf0..=0xf7 => 3,
        _ => return Some(0xfffd),
    };
    let mut v = (b as u32) & (0x3f >> n);
    for _ in 0..n {
        match stream_getc(f) {
            Some(c) if c & 0xc0 == 0x80 => v = (v << 6) | (c as u32 & 0x3f),
            Some(c) => {
                stream_ungetc(f, c);
                return Some(0xfffd);
            }
            None => return Some(0xfffd),
        }
    }
    Some(if v > 0xffff { 0xfffd } else { v as u16 })
}

unsafe extern "win64" fn fgetwc(f: usize) -> u16 {
    stream_getwc(f).unwrap_or(0xffff)
}

unsafe extern "win64" fn getwchar() -> u16 {
    stream_getwc(iob(0)).unwrap_or(0xffff)
}

unsafe extern "win64" fn fgetws(buf: *mut u16, n: i32, f: usize) -> usize {
    if buf.is_null() || n <= 0 {
        return 0;
    }
    let mut i = 0usize;
    while (i as i32) < n - 1 {
        match stream_getwc(f) {
            Some(c) => {
                unsafe { *buf.add(i) = c };
                i += 1;
                if c == b'\n' as u16 {
                    break;
                }
            }
            None => break,
        }
    }
    if i == 0 {
        return 0;
    }
    unsafe { *buf.add(i) = 0 };
    buf as usize
}

// ---- console I/O (conio.h) ------------------------------------------------------------

unsafe extern "win64" fn _getch() -> i32 {
    match host::read_key(true, true) {
        Some(k) if k < 0x1_0000 => {
            if k == 0x0a { 0x0d } else { (k & 0xff) as i32 }
        }
        Some(k) => {
            // Extended key: return 0xe0 now and the scan code next time.
            let code = match k - 0x1_0000 {
                0x52 => 0x48, // up
                0x51 => 0x50, // down
                0x50 => 0x4b, // left
                0x4f => 0x4d, // right
                0x4a => 0x47, // home
                0x4d => 0x4f, // end
                0x4b => 0x49, // page up
                0x4e => 0x51, // page down
                0x4c => 0x53, // delete
                0x49 => 0x52, // insert
                c @ 0x3a..=0x43 => c - 0x3a + 0x3b, // F1..F10
                _ => 0,
            };
            if code != 0 {
                let mut c = host::CONSOLE.lock();
                c.keys.push_front(code);
            }
            0xe0
        }
        None => -1,
    }
}

unsafe extern "win64" fn _getche() -> i32 {
    let c = unsafe { _getch() };
    if c > 0 && c != 0xe0 {
        host::write(&[c as u8]);
    }
    c
}

unsafe extern "win64" fn _kbhit() -> i32 {
    host::read_key(false, false).is_some() as i32
}

unsafe extern "win64" fn _ungetch(c: i32) -> i32 {
    host::CONSOLE.lock().keys.push_front(c as u32);
    c
}

unsafe extern "win64" fn _putch(c: i32) -> i32 {
    host::write(&[c as u8]);
    c
}

unsafe extern "win64" fn _cputs(s: *const u8) -> i32 {
    host::write(unsafe { cstr(s) });
    0
}

// ---- printf / scanf -------------------------------------------------------------------

unsafe fn va_at(a: *const u64, skip: usize) -> Va {
    Va(unsafe { a.add(skip) })
}

/// Store formatted output in `buf` (capacity `n`, bytes) with C99 snprintf
/// semantics: always NUL-terminated, returns the full length.
unsafe fn put_c99(buf: *mut u8, n: usize, out: &[u8]) -> i32 {
    if !buf.is_null() && n > 0 {
        let k = out.len().min(n - 1);
        unsafe {
            core::ptr::copy_nonoverlapping(out.as_ptr(), buf, k);
            *buf.add(k) = 0;
        }
    }
    out.len() as i32
}

/// Microsoft _snprintf semantics: -1 (and no NUL) when the output does not fit.
unsafe fn put_ms(buf: *mut u8, n: usize, out: &[u8]) -> i32 {
    if buf.is_null() {
        return out.len() as i32;
    }
    let k = out.len().min(n);
    unsafe { core::ptr::copy_nonoverlapping(out.as_ptr(), buf, k) };
    if out.len() < n {
        unsafe { *buf.add(out.len()) = 0 };
        out.len() as i32
    } else if out.len() == n {
        out.len() as i32
    } else {
        -1
    }
}

/// Wide output: UTF-8 -> UTF-16 into `buf` of `n` units. C99 or MS semantics.
unsafe fn put_wide(buf: *mut u16, n: usize, out: &[u8], c99: bool) -> i32 {
    let w: Vec<u16> = String::from_utf8_lossy(out).encode_utf16().collect();
    if buf.is_null() || n == 0 {
        return if c99 || buf.is_null() { w.len() as i32 } else { -1 };
    }
    let fits = w.len() < n;
    let k = if fits { w.len() } else if c99 { n - 1 } else { w.len().min(n) };
    unsafe {
        core::ptr::copy_nonoverlapping(w.as_ptr(), buf, k);
        if k < n {
            *buf.add(k) = 0;
        }
    }
    if fits || c99 { w.len() as i32 } else { -1 }
}

unsafe fn wfmt(p: *const u16) -> Vec<u8> {
    unsafe { wstring(p) }.into_bytes()
}

unsafe extern "win64" fn printf_impl(a: *const u64) -> u64 {
    unsafe {
        let out = fmt::format(cstr(*a as *const u8), &mut va_at(a, 1), false);
        stream_write(iob(1), &out) as i32 as u64
    }
}

unsafe extern "win64" fn fprintf_impl(a: *const u64) -> u64 {
    unsafe {
        let out = fmt::format(cstr(*a.add(1) as *const u8), &mut va_at(a, 2), false);
        stream_write(*a as usize, &out) as i32 as u64
    }
}

unsafe extern "win64" fn sprintf_impl(a: *const u64) -> u64 {
    unsafe {
        let out = fmt::format(cstr(*a.add(1) as *const u8), &mut va_at(a, 2), false);
        put_c99(*a as *mut u8, usize::MAX, &out) as u64
    }
}

unsafe extern "win64" fn snprintf_impl(a: *const u64) -> u64 {
    unsafe {
        let out = fmt::format(cstr(*a.add(2) as *const u8), &mut va_at(a, 3), false);
        put_c99(*a as *mut u8, *a.add(1) as usize, &out) as i32 as u64
    }
}

unsafe extern "win64" fn ms_snprintf_impl(a: *const u64) -> u64 {
    unsafe {
        let out = fmt::format(cstr(*a.add(2) as *const u8), &mut va_at(a, 3), false);
        put_ms(*a as *mut u8, *a.add(1) as usize, &out) as i32 as u64
    }
}

unsafe extern "win64" fn scprintf_impl(a: *const u64) -> u64 {
    unsafe { fmt::format(cstr(*a as *const u8), &mut va_at(a, 1), false).len() as u64 }
}

unsafe extern "win64" fn wprintf_impl(a: *const u64) -> u64 {
    unsafe {
        let out = fmt::format(&wfmt(*a as *const u16), &mut va_at(a, 1), true);
        stream_write(iob(1), &out);
        String::from_utf8_lossy(&out).encode_utf16().count() as u64
    }
}

unsafe extern "win64" fn fwprintf_impl(a: *const u64) -> u64 {
    unsafe {
        let out = fmt::format(&wfmt(*a.add(1) as *const u16), &mut va_at(a, 2), true);
        stream_write(*a as usize, &out);
        String::from_utf8_lossy(&out).encode_utf16().count() as u64
    }
}

/// msvcrt's legacy swprintf(buf, fmt, ...) without a count.
unsafe extern "win64" fn swprintf_impl(a: *const u64) -> u64 {
    unsafe {
        let out = fmt::format(&wfmt(*a.add(1) as *const u16), &mut va_at(a, 2), true);
        put_wide(*a as *mut u16, usize::MAX / 4, &out, true) as i32 as u64
    }
}

unsafe extern "win64" fn snwprintf_impl(a: *const u64) -> u64 {
    unsafe {
        let out = fmt::format(&wfmt(*a.add(2) as *const u16), &mut va_at(a, 3), true);
        put_wide(*a as *mut u16, *a.add(1) as usize, &out, false) as i32 as u64
    }
}

unsafe extern "win64" fn sscanf_impl(a: *const u64) -> u64 {
    unsafe {
        let src = cstr(*a as *const u8);
        let mut inp = SliceInput { s: src, pos: 0 };
        fmt::scan(cstr(*a.add(1) as *const u8), &mut inp, &mut va_at(a, 2), false) as i64 as u64
    }
}

unsafe extern "win64" fn swscanf_impl(a: *const u64) -> u64 {
    unsafe {
        let src = wstring(*a as *const u16);
        let mut inp = SliceInput { s: src.as_bytes(), pos: 0 };
        fmt::scan(&wfmt(*a.add(1) as *const u16), &mut inp, &mut va_at(a, 2), true) as i64 as u64
    }
}

unsafe extern "win64" fn scanf_impl(a: *const u64) -> u64 {
    unsafe { fmt::scan(cstr(*a as *const u8), &mut StreamInput(iob(0)), &mut va_at(a, 1), false) as i64 as u64 }
}

unsafe extern "win64" fn fscanf_impl(a: *const u64) -> u64 {
    unsafe { fmt::scan(cstr(*a.add(1) as *const u8), &mut StreamInput(*a as usize), &mut va_at(a, 2), false) as i64 as u64 }
}

variadic! {
    printf => printf_impl;
    fprintf => fprintf_impl;
    sprintf => sprintf_impl;
    snprintf => snprintf_impl;
    _snprintf => ms_snprintf_impl;
    _scprintf => scprintf_impl;
    wprintf => wprintf_impl;
    fwprintf => fwprintf_impl;
    swprintf => swprintf_impl;
    _snwprintf => snwprintf_impl;
    sscanf => sscanf_impl;
    swscanf => swscanf_impl;
    scanf => scanf_impl;
    fscanf => fscanf_impl;
}

unsafe extern "win64" fn vprintf(f: *const u8, va: *const u64) -> i32 {
    let out = unsafe { fmt::format(cstr(f), &mut Va(va), false) };
    stream_write(iob(1), &out) as i32
}

unsafe extern "win64" fn vfprintf(s: usize, f: *const u8, va: *const u64) -> i32 {
    let out = unsafe { fmt::format(cstr(f), &mut Va(va), false) };
    stream_write(s, &out) as i32
}

unsafe extern "win64" fn vsprintf(buf: *mut u8, f: *const u8, va: *const u64) -> i32 {
    unsafe { put_c99(buf, usize::MAX, &fmt::format(cstr(f), &mut Va(va), false)) }
}

unsafe extern "win64" fn vsnprintf(buf: *mut u8, n: usize, f: *const u8, va: *const u64) -> i32 {
    unsafe { put_c99(buf, n, &fmt::format(cstr(f), &mut Va(va), false)) }
}

unsafe extern "win64" fn _vsnprintf(buf: *mut u8, n: usize, f: *const u8, va: *const u64) -> i32 {
    unsafe { put_ms(buf, n, &fmt::format(cstr(f), &mut Va(va), false)) }
}

unsafe extern "win64" fn _vscprintf(f: *const u8, va: *const u64) -> i32 {
    unsafe { fmt::format(cstr(f), &mut Va(va), false).len() as i32 }
}

unsafe extern "win64" fn vwprintf(f: *const u16, va: *const u64) -> i32 {
    let out = unsafe { fmt::format(&wfmt(f), &mut Va(va), true) };
    stream_write(iob(1), &out);
    String::from_utf8_lossy(&out).encode_utf16().count() as i32
}

unsafe extern "win64" fn vfwprintf(s: usize, f: *const u16, va: *const u64) -> i32 {
    let out = unsafe { fmt::format(&wfmt(f), &mut Va(va), true) };
    stream_write(s, &out);
    String::from_utf8_lossy(&out).encode_utf16().count() as i32
}

unsafe extern "win64" fn _vsnwprintf(buf: *mut u16, n: usize, f: *const u16, va: *const u64) -> i32 {
    unsafe { put_wide(buf, n, &fmt::format(&wfmt(f), &mut Va(va), true), false) }
}

unsafe extern "win64" fn _vscwprintf(f: *const u16, va: *const u64) -> i32 {
    let out = unsafe { fmt::format(&wfmt(f), &mut Va(va), true) };
    String::from_utf8_lossy(&out).encode_utf16().count() as i32
}

// Universal CRT entry points: every printf/scanf variant funnels into these.

const UCRT_STANDARD_SNPRINTF: u64 = 2;

unsafe extern "win64" fn __stdio_common_vfprintf(_o: u64, s: usize, f: *const u8, _loc: usize, va: *const u64) -> i32 {
    unsafe { vfprintf(s, f, va) }
}

unsafe extern "win64" fn __stdio_common_vsprintf(o: u64, buf: *mut u8, n: usize, f: *const u8, _loc: usize, va: *const u64) -> i32 {
    let out = unsafe { fmt::format(cstr(f), &mut Va(va), false) };
    if buf.is_null() || n == 0 {
        return out.len() as i32;
    }
    let r = unsafe { put_c99(buf, n, &out) };
    if out.len() >= n && o & UCRT_STANDARD_SNPRINTF == 0 { -1 } else { r }
}

unsafe extern "win64" fn __stdio_common_vsprintf_s(_o: u64, buf: *mut u8, n: usize, f: *const u8, _loc: usize, va: *const u64) -> i32 {
    let out = unsafe { fmt::format(cstr(f), &mut Va(va), false) };
    if out.len() >= n {
        if !buf.is_null() && n > 0 {
            unsafe { *buf = 0 };
        }
        set_errno(ERANGE);
        return -1;
    }
    unsafe { put_c99(buf, n, &out) }
}

unsafe extern "win64" fn __stdio_common_vfwprintf(_o: u64, s: usize, f: *const u16, _loc: usize, va: *const u64) -> i32 {
    unsafe { vfwprintf(s, f, va) }
}

unsafe extern "win64" fn __stdio_common_vswprintf(o: u64, buf: *mut u16, n: usize, f: *const u16, _loc: usize, va: *const u64) -> i32 {
    let out = unsafe { fmt::format(&wfmt(f), &mut Va(va), true) };
    unsafe { put_wide(buf, n, &out, o & UCRT_STANDARD_SNPRINTF != 0) }
}

unsafe extern "win64" fn __stdio_common_vsscanf(_o: u64, buf: *const u8, n: usize, f: *const u8, _loc: usize, va: *const u64) -> i32 {
    let s = unsafe { cstr(buf) };
    let s = &s[..s.len().min(n)];
    let mut inp = SliceInput { s, pos: 0 };
    unsafe { fmt::scan(cstr(f), &mut inp, &mut Va(va), false) }
}

unsafe extern "win64" fn __stdio_common_vfscanf(_o: u64, s: usize, f: *const u8, _loc: usize, va: *const u64) -> i32 {
    unsafe { fmt::scan(cstr(f), &mut StreamInput(s), &mut Va(va), false) }
}

// ---- process start and exit -----------------------------------------------------------

static ATEXIT: Mutex<Vec<usize>> = Mutex::new(Vec::new());

/// Run atexit / _onexit handlers (last registered first), once.
fn run_atexit() {
    loop {
        let f = ATEXIT.lock().pop();
        match f {
            Some(f) => unsafe {
                super::asm::call0(f);
            },
            None => break,
        }
    }
}

unsafe extern "win64" fn atexit(f: usize) -> i32 {
    if f == 0 {
        return -1;
    }
    ATEXIT.lock().push(f);
    0
}

unsafe extern "win64" fn _onexit(f: usize) -> usize {
    if f == 0 {
        return 0;
    }
    ATEXIT.lock().push(f);
    f
}

unsafe extern "win64" fn __dllonexit(f: usize, _b: usize, _e: usize) -> usize {
    unsafe { _onexit(f) }
}

unsafe extern "win64" fn _register_onexit_function(_table: usize, f: usize) -> i32 {
    unsafe { atexit(f) }
}

unsafe extern "win64" fn _initialize_onexit_table(_t: usize) -> i32 {
    0
}

unsafe extern "win64" fn _execute_onexit_table(_t: usize) -> i32 {
    0
}

unsafe extern "win64" fn exit(code: i32) {
    run_atexit();
    kernel32::exit_process(code as u32)
}

unsafe extern "win64" fn _exit(code: i32) {
    kernel32::exit_process(code as u32)
}

unsafe extern "win64" fn _cexit() {
    run_atexit();
    flush_all();
}

unsafe extern "win64" fn _c_exit() {
    flush_all();
}

unsafe extern "win64" fn abort() {
    host::write(b"\r\nabnormal program termination\r\n");
    kernel32::exit_process(3)
}

unsafe extern "win64" fn _amsg_exit(n: i32) {
    let m = alloc::format!("\r\nruntime error R60{:02}\r\n", n);
    host::write(m.as_bytes());
    kernel32::exit_process(255)
}

unsafe extern "win64" fn _assert(msg: *const u8, file: *const u8, line: u32) {
    let m = unsafe { alloc::format!("Assertion failed: {}, file {}, line {}\r\n", cstring(msg), cstring(file), line) };
    host::write(m.as_bytes());
    unsafe { abort() }
}

unsafe extern "win64" fn _wassert(msg: *const u16, file: *const u16, line: u32) {
    let m = unsafe { alloc::format!("Assertion failed: {}, file {}, line {}\r\n", wstring(msg), wstring(file), line) };
    host::write(m.as_bytes());
    unsafe { abort() }
}

unsafe extern "win64" fn _initterm(begin: *const usize, end: *const usize) {
    let mut p = begin;
    while p < end {
        let f = unsafe { *p };
        if f != 0 {
            unsafe { super::asm::call0(f) };
        }
        p = unsafe { p.add(1) };
    }
}

unsafe extern "win64" fn _initterm_e(begin: *const usize, end: *const usize) -> i32 {
    let mut p = begin;
    while p < end {
        let f = unsafe { *p };
        if f != 0 {
            let r = unsafe { super::asm::call0(f) } as i32;
            if r != 0 {
                return r;
            }
        }
        p = unsafe { p.add(1) };
    }
    0
}

// Program arguments and environment (C runtime data).
static ARGC: Raw<i32> = Raw::new(0);
static ARGV: Raw<usize> = Raw::new(0);
static WARGV: Raw<usize> = Raw::new(0);
static ENVIRON: Raw<usize> = Raw::new(0);
static WENVIRON: Raw<usize> = Raw::new(0);
static ACMDLN: Raw<usize> = Raw::new(0);
static WCMDLN: Raw<usize> = Raw::new(0);
static MB_CUR_MAX: Raw<i32> = Raw::new(1);

fn init_args() {
    let (argc, argv, wargv, a, w) = super::with_process(|p| (p.argc, p.argv_a, p.argv_w, p.cmdline_a, p.cmdline_w)).unwrap_or_default();
    let env: Vec<String> = super::ENV.lock().iter().map(|(k, v)| alloc::format!("{}={}", k, v)).collect();
    let env_a: Vec<usize> = env.iter().map(|e| super::leak_cstr(e.as_bytes())).chain(core::iter::once(0)).collect();
    let env_w: Vec<usize> = env.iter().map(|e| super::leak_wstr(e)).chain(core::iter::once(0)).collect();
    unsafe {
        *(ARGC.ptr() as *mut i32) = argc;
        *(ARGV.ptr() as *mut usize) = argv;
        *(WARGV.ptr() as *mut usize) = wargv;
        *(ENVIRON.ptr() as *mut usize) = alloc::boxed::Box::leak(env_a.into_boxed_slice()).as_ptr() as usize;
        *(WENVIRON.ptr() as *mut usize) = alloc::boxed::Box::leak(env_w.into_boxed_slice()).as_ptr() as usize;
        *(ACMDLN.ptr() as *mut usize) = a;
        *(WCMDLN.ptr() as *mut usize) = w;
    }
}

unsafe fn rd(p: &Raw<usize>) -> usize {
    unsafe { *(p.ptr() as *const usize) }
}

unsafe extern "win64" fn __getmainargs(argc: *mut i32, argv: *mut usize, env: *mut usize, _wild: i32, _si: usize) -> i32 {
    unsafe {
        if !argc.is_null() {
            *argc = *(ARGC.ptr() as *const i32);
        }
        if !argv.is_null() {
            *argv = rd(&ARGV);
        }
        if !env.is_null() {
            *env = rd(&ENVIRON);
        }
    }
    0
}

unsafe extern "win64" fn __wgetmainargs(argc: *mut i32, argv: *mut usize, env: *mut usize, _wild: i32, _si: usize) -> i32 {
    unsafe {
        if !argc.is_null() {
            *argc = *(ARGC.ptr() as *const i32);
        }
        if !argv.is_null() {
            *argv = rd(&WARGV);
        }
        if !env.is_null() {
            *env = rd(&WENVIRON);
        }
    }
    0
}

unsafe extern "win64" fn __p___argc() -> usize {
    ARGC.ptr()
}
unsafe extern "win64" fn __p___argv() -> usize {
    ARGV.ptr()
}
unsafe extern "win64" fn __p___wargv() -> usize {
    WARGV.ptr()
}
unsafe extern "win64" fn __p__environ() -> usize {
    ENVIRON.ptr()
}
unsafe extern "win64" fn __p__wenviron() -> usize {
    WENVIRON.ptr()
}
unsafe extern "win64" fn __p__acmdln() -> usize {
    ACMDLN.ptr()
}
unsafe extern "win64" fn __p__wcmdln() -> usize {
    WCMDLN.ptr()
}
unsafe extern "win64" fn __p__commode() -> usize {
    COMMODE.ptr()
}
unsafe extern "win64" fn __p__fmode() -> usize {
    FMODE.ptr()
}
unsafe extern "win64" fn _get_initial_narrow_environment() -> usize {
    unsafe { rd(&ENVIRON) }
}
unsafe extern "win64" fn _get_initial_wide_environment() -> usize {
    unsafe { rd(&WENVIRON) }
}

unsafe extern "win64" fn _set_fmode(m: i32) -> i32 {
    unsafe { *(FMODE.ptr() as *mut i32) = m };
    0
}

unsafe extern "win64" fn _get_fmode(out: *mut i32) -> i32 {
    if !out.is_null() {
        unsafe { *out = *(FMODE.ptr() as *const i32) };
    }
    0
}

/// Accepted and ignored (returns 0 / success).
unsafe extern "win64" fn ret0() -> usize {
    0
}

unsafe extern "win64" fn _controlfp(_new: u32, _mask: u32) -> u32 {
    0x0009_001f // _PC_53 | _MCW_EM: all exceptions masked
}

unsafe extern "win64" fn _controlfp_s(cur: *mut u32, _new: u32, _mask: u32) -> i32 {
    if !cur.is_null() {
        unsafe { *cur = 0x0009_001f };
    }
    0
}

/// SEH handlers are never invoked (no exception dispatch): keep searching.
unsafe extern "win64" fn __C_specific_handler(_rec: usize, _frame: usize, _ctx: usize, _disp: usize) -> i32 {
    1 // ExceptionContinueSearch
}

static SIGNALS: Mutex<[usize; 32]> = Mutex::new([0; 32]);

unsafe extern "win64" fn signal(sig: i32, handler: usize) -> usize {
    if !(0..32).contains(&sig) {
        set_errno(EINVAL);
        return usize::MAX; // SIG_ERR
    }
    core::mem::replace(&mut SIGNALS.lock()[sig as usize], handler)
}

unsafe extern "win64" fn raise(sig: i32) -> i32 {
    if !(0..32).contains(&sig) {
        return -1;
    }
    let h = SIGNALS.lock()[sig as usize];
    match h {
        0 => {
            let m = alloc::format!("\r\nThe program raised signal {}.\r\n", sig);
            host::write(m.as_bytes());
            kernel32::exit_process(3)
        }
        1 => 0, // SIG_IGN
        f => {
            unsafe { super::asm::call1(f, sig as u64) };
            0
        }
    }
}

unsafe extern "win64" fn _beginthreadex(_sec: usize, stack: u32, start: usize, arg: usize, _fl: u32, tid: *mut u32) -> usize {
    match kernel32::spawn_thread(start, arg, if stack == 0 { 1 << 20 } else { stack as usize }) {
        Ok((t, w)) => {
            if !tid.is_null() {
                unsafe { *tid = t };
            }
            handles::insert(handles::Obj::Wait(w))
        }
        Err(e) => {
            errno_from_win(e);
            0
        }
    }
}

unsafe extern "win64" fn _beginthread(start: usize, stack: u32, arg: usize) -> usize {
    match kernel32::spawn_thread(start, arg, if stack == 0 { 1 << 20 } else { stack as usize }) {
        Ok((_, w)) => handles::insert(handles::Obj::Wait(w)),
        Err(e) => {
            errno_from_win(e);
            usize::MAX
        }
    }
}

unsafe extern "win64" fn _endthreadex(code: u32) {
    let f = super::kernel32::lookup("ExitThread").unwrap_or(0);
    unsafe { super::asm::call1(f, code as u64) };
}

unsafe extern "win64" fn _endthread() {
    unsafe { _endthreadex(0) }
}

unsafe extern "win64" fn system(cmd: *const u8) -> i32 {
    if cmd.is_null() {
        return 0; // no command interpreter
    }
    set_errno(ENOENT);
    -1
}

unsafe extern "win64" fn _getpid() -> i32 {
    rt::proc::getpid() as i32
}

unsafe extern "win64" fn _sleep(ms: u32) {
    rt::time::sleep_ms(ms as u64);
}

// ---- memory ---------------------------------------------------------------------------

unsafe extern "win64" fn malloc(n: usize) -> usize {
    let p = heap::alloc_block(n, false);
    if p == 0 {
        set_errno(ENOMEM);
    }
    p
}

unsafe extern "win64" fn calloc(n: usize, size: usize) -> usize {
    match n.checked_mul(size) {
        Some(t) => {
            let p = heap::alloc_block(t, true);
            if p == 0 {
                set_errno(ENOMEM);
            }
            p
        }
        None => {
            set_errno(ENOMEM);
            0
        }
    }
}

unsafe extern "win64" fn realloc(p: usize, n: usize) -> usize {
    heap::realloc_block(p, n, false)
}

unsafe extern "win64" fn free(p: usize) {
    heap::free_block(p);
}

unsafe extern "win64" fn _msize(p: usize) -> usize {
    heap::block_size(p).unwrap_or(usize::MAX)
}

unsafe extern "win64" fn _recalloc(p: usize, n: usize, size: usize) -> usize {
    let Some(t) = n.checked_mul(size) else { return 0 };
    let old = heap::block_size(p).unwrap_or(0);
    let q = heap::realloc_block(p, t, false);
    if q != 0 && t > old {
        unsafe { core::ptr::write_bytes((q + old) as *mut u8, 0, t - old) };
    }
    q
}

unsafe extern "win64" fn _aligned_malloc(n: usize, align: usize) -> usize {
    heap::alloc_aligned(n, align)
}

unsafe extern "win64" fn _aligned_free(p: usize) {
    heap::free_aligned(p)
}

unsafe extern "win64" fn memcpy(d: *mut u8, s: *const u8, n: usize) -> *mut u8 {
    unsafe { core::ptr::copy(s, d, n) };
    d
}

unsafe extern "win64" fn memset(d: *mut u8, c: i32, n: usize) -> *mut u8 {
    unsafe { core::ptr::write_bytes(d, c as u8, n) };
    d
}

unsafe extern "win64" fn memcmp(a: *const u8, b: *const u8, n: usize) -> i32 {
    for i in 0..n {
        let (x, y) = unsafe { (*a.add(i), *b.add(i)) };
        if x != y {
            return x as i32 - y as i32;
        }
    }
    0
}

unsafe extern "win64" fn memchr(p: *const u8, c: i32, n: usize) -> usize {
    for i in 0..n {
        if unsafe { *p.add(i) } == c as u8 {
            return p as usize + i;
        }
    }
    0
}

unsafe extern "win64" fn memcpy_s(d: *mut u8, cap: usize, s: *const u8, n: usize) -> i32 {
    if n > cap || (n > 0 && (d.is_null() || s.is_null())) {
        return ERANGE;
    }
    unsafe { core::ptr::copy(s, d, n) };
    0
}

// ---- strings --------------------------------------------------------------------------

unsafe extern "win64" fn strlen(s: *const u8) -> usize {
    unsafe { cstr(s) }.len()
}

unsafe extern "win64" fn strnlen(s: *const u8, max: usize) -> usize {
    let mut n = 0;
    while n < max && unsafe { *s.add(n) } != 0 {
        n += 1;
    }
    n
}

fn ord(a: u8, b: u8) -> i32 {
    a as i32 - b as i32
}

unsafe extern "win64" fn strcmp(a: *const u8, b: *const u8) -> i32 {
    let mut i = 0;
    loop {
        let (x, y) = unsafe { (*a.add(i), *b.add(i)) };
        if x != y || x == 0 {
            return ord(x, y);
        }
        i += 1;
    }
}

unsafe extern "win64" fn strncmp(a: *const u8, b: *const u8, n: usize) -> i32 {
    for i in 0..n {
        let (x, y) = unsafe { (*a.add(i), *b.add(i)) };
        if x != y || x == 0 {
            return ord(x, y);
        }
    }
    0
}

unsafe extern "win64" fn _stricmp(a: *const u8, b: *const u8) -> i32 {
    let mut i = 0;
    loop {
        let (x, y) = unsafe { ((*a.add(i)).to_ascii_lowercase(), (*b.add(i)).to_ascii_lowercase()) };
        if x != y || x == 0 {
            return ord(x, y);
        }
        i += 1;
    }
}

unsafe extern "win64" fn _strnicmp(a: *const u8, b: *const u8, n: usize) -> i32 {
    for i in 0..n {
        let (x, y) = unsafe { ((*a.add(i)).to_ascii_lowercase(), (*b.add(i)).to_ascii_lowercase()) };
        if x != y || x == 0 {
            return ord(x, y);
        }
    }
    0
}

unsafe extern "win64" fn strcpy(d: *mut u8, s: *const u8) -> *mut u8 {
    let n = unsafe { cstr(s) }.len();
    unsafe { core::ptr::copy(s, d, n + 1) };
    d
}

unsafe extern "win64" fn strncpy(d: *mut u8, s: *const u8, n: usize) -> *mut u8 {
    let len = unsafe { strnlen(s, n) };
    unsafe {
        core::ptr::copy(s, d, len);
        core::ptr::write_bytes(d.add(len), 0, n - len);
    }
    d
}

unsafe extern "win64" fn strcat(d: *mut u8, s: *const u8) -> *mut u8 {
    let n = unsafe { cstr(d) }.len();
    unsafe { strcpy(d.add(n), s) };
    d
}

unsafe extern "win64" fn strncat(d: *mut u8, s: *const u8, n: usize) -> *mut u8 {
    let dl = unsafe { cstr(d) }.len();
    let sl = unsafe { strnlen(s, n) };
    unsafe {
        core::ptr::copy(s, d.add(dl), sl);
        *d.add(dl + sl) = 0;
    }
    d
}

unsafe extern "win64" fn strcpy_s(d: *mut u8, cap: usize, s: *const u8) -> i32 {
    let n = unsafe { cstr(s) }.len();
    if d.is_null() || n >= cap {
        if !d.is_null() && cap > 0 {
            unsafe { *d = 0 };
        }
        return ERANGE;
    }
    unsafe { core::ptr::copy(s, d, n + 1) };
    0
}

unsafe extern "win64" fn strcat_s(d: *mut u8, cap: usize, s: *const u8) -> i32 {
    let dl = unsafe { strnlen(d, cap) };
    if dl >= cap {
        return EINVAL;
    }
    unsafe { strcpy_s(d.add(dl), cap - dl, s) }
}

unsafe extern "win64" fn strncpy_s(d: *mut u8, cap: usize, s: *const u8, n: usize) -> i32 {
    let len = unsafe { strnlen(s, n) };
    if d.is_null() || len >= cap {
        if !d.is_null() && cap > 0 {
            unsafe { *d = 0 };
        }
        return ERANGE;
    }
    unsafe {
        core::ptr::copy(s, d, len);
        *d.add(len) = 0;
    }
    0
}

unsafe extern "win64" fn strchr(s: *const u8, c: i32) -> usize {
    let mut i = 0;
    loop {
        let b = unsafe { *s.add(i) };
        if b == c as u8 {
            return s as usize + i;
        }
        if b == 0 {
            return 0;
        }
        i += 1;
    }
}

unsafe extern "win64" fn strrchr(s: *const u8, c: i32) -> usize {
    let t = unsafe { cstr(s) };
    if c as u8 == 0 {
        return s as usize + t.len();
    }
    t.iter().rposition(|&b| b == c as u8).map(|i| s as usize + i).unwrap_or(0)
}

unsafe extern "win64" fn strstr(h: *const u8, n: *const u8) -> usize {
    let (hs, ns) = unsafe { (cstr(h), cstr(n)) };
    if ns.is_empty() {
        return h as usize;
    }
    hs.windows(ns.len()).position(|w| w == ns).map(|i| h as usize + i).unwrap_or(0)
}

unsafe extern "win64" fn strspn(s: *const u8, set: *const u8) -> usize {
    let set = unsafe { cstr(set) };
    unsafe { cstr(s) }.iter().take_while(|b| set.contains(b)).count()
}

unsafe extern "win64" fn strcspn(s: *const u8, set: *const u8) -> usize {
    let set = unsafe { cstr(set) };
    unsafe { cstr(s) }.iter().take_while(|b| !set.contains(b)).count()
}

unsafe extern "win64" fn strpbrk(s: *const u8, set: *const u8) -> usize {
    let set = unsafe { cstr(set) };
    unsafe { cstr(s) }.iter().position(|b| set.contains(b)).map(|i| s as usize + i).unwrap_or(0)
}

static STRTOK: AtomicUsize = AtomicUsize::new(0);

unsafe fn strtok_r(s: *mut u8, delim: *const u8, save: &mut usize) -> usize {
    let d = unsafe { cstr(delim) };
    let mut p = if s.is_null() { *save as *mut u8 } else { s };
    if p.is_null() {
        return 0;
    }
    unsafe {
        while *p != 0 && d.contains(&*p) {
            p = p.add(1);
        }
        if *p == 0 {
            *save = 0;
            return 0;
        }
        let start = p;
        while *p != 0 && !d.contains(&*p) {
            p = p.add(1);
        }
        if *p != 0 {
            *p = 0;
            *save = p.add(1) as usize;
        } else {
            *save = 0;
        }
        start as usize
    }
}

unsafe extern "win64" fn strtok(s: *mut u8, delim: *const u8) -> usize {
    let mut save = STRTOK.load(Ordering::Relaxed);
    let r = unsafe { strtok_r(s, delim, &mut save) };
    STRTOK.store(save, Ordering::Relaxed);
    r
}

unsafe extern "win64" fn strtok_s(s: *mut u8, delim: *const u8, ctx: *mut usize) -> usize {
    if ctx.is_null() {
        return 0;
    }
    unsafe { strtok_r(s, delim, &mut *ctx) }
}

unsafe extern "win64" fn _strdup(s: *const u8) -> usize {
    if s.is_null() {
        return 0;
    }
    let b = unsafe { cstr(s) };
    let p = heap::alloc_block(b.len() + 1, false);
    if p != 0 {
        unsafe { super::put_cstr_trunc(p as *mut u8, b.len() + 1, b) };
    }
    p
}

unsafe extern "win64" fn _strlwr(s: *mut u8) -> *mut u8 {
    let n = unsafe { cstr(s) }.len();
    for i in 0..n {
        unsafe { *s.add(i) = (*s.add(i)).to_ascii_lowercase() };
    }
    s
}

unsafe extern "win64" fn _strupr(s: *mut u8) -> *mut u8 {
    let n = unsafe { cstr(s) }.len();
    for i in 0..n {
        unsafe { *s.add(i) = (*s.add(i)).to_ascii_uppercase() };
    }
    s
}

unsafe extern "win64" fn _strrev(s: *mut u8) -> *mut u8 {
    let n = unsafe { cstr(s) }.len();
    unsafe { core::slice::from_raw_parts_mut(s, n) }.reverse();
    s
}

// Wide strings.

unsafe extern "win64" fn wcslen(s: *const u16) -> usize {
    unsafe { wstr(s) }.len()
}

unsafe extern "win64" fn wcsnlen(s: *const u16, max: usize) -> usize {
    let mut n = 0;
    while n < max && unsafe { *s.add(n) } != 0 {
        n += 1;
    }
    n
}

unsafe extern "win64" fn wcscmp(a: *const u16, b: *const u16) -> i32 {
    let mut i = 0;
    loop {
        let (x, y) = unsafe { (*a.add(i), *b.add(i)) };
        if x != y || x == 0 {
            return x as i32 - y as i32;
        }
        i += 1;
    }
}

unsafe extern "win64" fn wcsncmp(a: *const u16, b: *const u16, n: usize) -> i32 {
    for i in 0..n {
        let (x, y) = unsafe { (*a.add(i), *b.add(i)) };
        if x != y || x == 0 {
            return x as i32 - y as i32;
        }
    }
    0
}

fn wl(c: u16) -> u16 {
    if (b'A' as u16..=b'Z' as u16).contains(&c) { c + 32 } else { c }
}

unsafe extern "win64" fn _wcsicmp(a: *const u16, b: *const u16) -> i32 {
    let mut i = 0;
    loop {
        let (x, y) = unsafe { (wl(*a.add(i)), wl(*b.add(i))) };
        if x != y || x == 0 {
            return x as i32 - y as i32;
        }
        i += 1;
    }
}

unsafe extern "win64" fn wcscpy(d: *mut u16, s: *const u16) -> *mut u16 {
    let n = unsafe { wstr(s) }.len();
    unsafe { core::ptr::copy(s, d, n + 1) };
    d
}

unsafe extern "win64" fn wcsncpy(d: *mut u16, s: *const u16, n: usize) -> *mut u16 {
    let len = unsafe { wcsnlen(s, n) };
    unsafe {
        core::ptr::copy(s, d, len);
        core::ptr::write_bytes(d.add(len), 0, n - len);
    }
    d
}

unsafe extern "win64" fn wcscat(d: *mut u16, s: *const u16) -> *mut u16 {
    let n = unsafe { wstr(d) }.len();
    unsafe { wcscpy(d.add(n), s) };
    d
}

unsafe extern "win64" fn wcschr(s: *const u16, c: u16) -> usize {
    let mut i = 0;
    loop {
        let b = unsafe { *s.add(i) };
        if b == c {
            return s as usize + i * 2;
        }
        if b == 0 {
            return 0;
        }
        i += 1;
    }
}

unsafe extern "win64" fn wcsrchr(s: *const u16, c: u16) -> usize {
    let t = unsafe { wstr(s) };
    if c == 0 {
        return s as usize + t.len() * 2;
    }
    t.iter().rposition(|&b| b == c).map(|i| s as usize + i * 2).unwrap_or(0)
}

unsafe extern "win64" fn wcsstr(h: *const u16, n: *const u16) -> usize {
    let (hs, ns) = unsafe { (wstr(h), wstr(n)) };
    if ns.is_empty() {
        return h as usize;
    }
    hs.windows(ns.len()).position(|w| w == ns).map(|i| h as usize + i * 2).unwrap_or(0)
}

unsafe extern "win64" fn _wcsdup(s: *const u16) -> usize {
    if s.is_null() {
        return 0;
    }
    let n = unsafe { wstr(s) }.len() + 1;
    let p = heap::alloc_block(n * 2, false);
    if p != 0 {
        unsafe { core::ptr::copy_nonoverlapping(s, p as *mut u16, n) };
    }
    p
}

unsafe extern "win64" fn wcstombs(d: *mut u8, s: *const u16, n: usize) -> usize {
    let t = unsafe { wstring(s) };
    if d.is_null() {
        return t.len();
    }
    let k = t.len().min(n);
    unsafe {
        core::ptr::copy_nonoverlapping(t.as_ptr(), d, k);
        if k < n {
            *d.add(k) = 0;
        }
    }
    k
}

unsafe extern "win64" fn mbstowcs(d: *mut u16, s: *const u8, n: usize) -> usize {
    let w: Vec<u16> = unsafe { cstring(s) }.encode_utf16().collect();
    if d.is_null() {
        return w.len();
    }
    let k = w.len().min(n);
    unsafe {
        core::ptr::copy_nonoverlapping(w.as_ptr(), d, k);
        if k < n {
            *d.add(k) = 0;
        }
    }
    k
}

unsafe extern "win64" fn mbtowc(d: *mut u16, s: *const u8, n: usize) -> i32 {
    if s.is_null() {
        return 0;
    }
    let b = unsafe { core::slice::from_raw_parts(s, n.min(4)) };
    if b.is_empty() {
        return -1;
    }
    if b[0] == 0 {
        if !d.is_null() {
            unsafe { *d = 0 };
        }
        return 0;
    }
    let len = match b[0] {
        0..=0x7f => 1,
        0xc0..=0xdf => 2,
        0xe0..=0xef => 3,
        _ => 4,
    };
    match b.get(..len).and_then(|x| core::str::from_utf8(x).ok()).and_then(|s| s.chars().next()) {
        Some(c) => {
            if !d.is_null() {
                unsafe { *d = if (c as u32) < 0x10000 { c as u16 } else { 0xfffd } };
            }
            len as i32
        }
        None => -1,
    }
}

unsafe extern "win64" fn wctomb(d: *mut u8, c: u16) -> i32 {
    if d.is_null() {
        return 0;
    }
    let s = String::from_utf16_lossy(&[c]);
    unsafe { core::ptr::copy_nonoverlapping(s.as_ptr(), d, s.len()) };
    s.len() as i32
}

unsafe extern "win64" fn mblen(s: *const u8, n: usize) -> i32 {
    unsafe { mbtowc(core::ptr::null_mut(), s, n) }
}

// ---- ctype ----------------------------------------------------------------------------

const C_UPPER: u16 = 1;
const C_LOWER: u16 = 2;
const C_DIGIT: u16 = 4;
const C_SPACE: u16 = 8;
const C_PUNCT: u16 = 0x10;
const C_CONTROL: u16 = 0x20;
const C_BLANK: u16 = 0x40;
const C_HEX: u16 = 0x80;
const C_ALPHA: u16 = 0x100;

/// Classification table: entry 0 is EOF (-1), entry c+1 is character c.
static CTYPE: Raw<[u16; 257]> = Raw::new([0; 257]);
static PCTYPE: Raw<usize> = Raw::new(0);

fn class_of(c: u8) -> u16 {
    let mut m = 0;
    if c.is_ascii_uppercase() {
        m |= C_UPPER | C_ALPHA;
    }
    if c.is_ascii_lowercase() {
        m |= C_LOWER | C_ALPHA;
    }
    if c.is_ascii_digit() {
        m |= C_DIGIT;
    }
    if matches!(c, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r') {
        m |= C_SPACE;
    }
    if c.is_ascii_punctuation() {
        m |= C_PUNCT;
    }
    if c < 0x20 || c == 0x7f {
        m |= C_CONTROL;
    }
    if c == b' ' {
        m |= C_BLANK;
    }
    if c.is_ascii_hexdigit() {
        m |= C_HEX;
    }
    m
}

fn init_ctype() {
    let t = CTYPE.ptr() as *mut u16;
    for c in 0..256 {
        unsafe { *t.add(c + 1) = class_of(c as u8) };
    }
    unsafe { *(PCTYPE.ptr() as *mut usize) = CTYPE.ptr() + 2 };
}

fn cls(c: i32) -> u16 {
    if (0..256).contains(&c) { class_of(c as u8) } else { 0 }
}

macro_rules! ctype_fn {
    ($($name:ident => $mask:expr;)*) => {
        $(unsafe extern "win64" fn $name(c: i32) -> i32 { (cls(c) & ($mask)) as i32 })*
    };
}

ctype_fn! {
    isalpha => C_ALPHA;
    isupper => C_UPPER;
    islower => C_LOWER;
    isdigit => C_DIGIT;
    isxdigit => C_HEX;
    isspace => C_SPACE;
    ispunct => C_PUNCT;
    isalnum => C_ALPHA | C_DIGIT;
    isprint => C_ALPHA | C_DIGIT | C_PUNCT | C_BLANK;
    isgraph => C_ALPHA | C_DIGIT | C_PUNCT;
    iscntrl => C_CONTROL;
}

unsafe extern "win64" fn isblank(c: i32) -> i32 {
    (c == b' ' as i32 || c == b'\t' as i32) as i32
}

unsafe extern "win64" fn _isctype(c: i32, mask: i32) -> i32 {
    (cls(c) & mask as u16) as i32
}

unsafe extern "win64" fn isascii(c: i32) -> i32 {
    (0..128).contains(&c) as i32
}

unsafe extern "win64" fn toupper(c: i32) -> i32 {
    if (b'a' as i32..=b'z' as i32).contains(&c) { c - 32 } else { c }
}

unsafe extern "win64" fn tolower(c: i32) -> i32 {
    if (b'A' as i32..=b'Z' as i32).contains(&c) { c + 32 } else { c }
}

fn wch(c: u32) -> Option<char> {
    char::from_u32(c & 0xffff)
}

unsafe extern "win64" fn iswalpha(c: u32) -> i32 {
    wch(c).is_some_and(|c| c.is_alphabetic()) as i32
}
unsafe extern "win64" fn iswdigit(c: u32) -> i32 {
    wch(c).is_some_and(|c| c.is_ascii_digit()) as i32
}
unsafe extern "win64" fn iswspace(c: u32) -> i32 {
    wch(c).is_some_and(|c| c.is_whitespace()) as i32
}
unsafe extern "win64" fn iswalnum(c: u32) -> i32 {
    wch(c).is_some_and(|c| c.is_alphanumeric()) as i32
}
unsafe extern "win64" fn iswupper(c: u32) -> i32 {
    wch(c).is_some_and(|c| c.is_uppercase()) as i32
}
unsafe extern "win64" fn iswlower(c: u32) -> i32 {
    wch(c).is_some_and(|c| c.is_lowercase()) as i32
}
unsafe extern "win64" fn iswprint(c: u32) -> i32 {
    wch(c).is_some_and(|c| !c.is_control()) as i32
}
unsafe extern "win64" fn iswpunct(c: u32) -> i32 {
    wch(c).is_some_and(|c| c.is_ascii_punctuation()) as i32
}
unsafe extern "win64" fn iswxdigit(c: u32) -> i32 {
    wch(c).is_some_and(|c| c.is_ascii_hexdigit()) as i32
}
unsafe extern "win64" fn towupper(c: u32) -> u32 {
    wch(c).and_then(|ch| ch.to_uppercase().next()).filter(|u| (*u as u32) < 0x10000).map(|u| u as u32).unwrap_or(c)
}
unsafe extern "win64" fn towlower(c: u32) -> u32 {
    wch(c).and_then(|ch| ch.to_lowercase().next()).filter(|u| (*u as u32) < 0x10000).map(|u| u as u32).unwrap_or(c)
}

unsafe extern "win64" fn __pctype_func() -> usize {
    unsafe { rd(&PCTYPE) }
}

unsafe extern "win64" fn ___mb_cur_max_func() -> i32 {
    1
}

unsafe extern "win64" fn ___lc_codepage_func() -> u32 {
    65001
}

// struct lconv: decimal_point ".", everything else empty.
static LCONV: Raw<[usize; 18]> = Raw::new([0; 18]);
static DOT: &[u8] = b".\0";
static EMPTY: &[u8] = b"\0";
static C_LOCALE: &[u8] = b"C\0";

unsafe extern "win64" fn localeconv() -> usize {
    let p = LCONV.ptr() as *mut usize;
    unsafe {
        *p = DOT.as_ptr() as usize;
        for i in 1..10 {
            *p.add(i) = EMPTY.as_ptr() as usize;
        }
        // the char fields (int_frac_digits ...) follow as bytes: CHAR_MAX
        core::ptr::write_bytes(p.add(10) as *mut u8, 127, 8);
    }
    p as usize
}

unsafe extern "win64" fn setlocale(_cat: i32, _loc: *const u8) -> usize {
    C_LOCALE.as_ptr() as usize
}

unsafe extern "win64" fn _wsetlocale(_cat: i32, _loc: *const u16) -> usize {
    static W: [u16; 2] = [b'C' as u16, 0];
    W.as_ptr() as usize
}

// ---- conversions ----------------------------------------------------------------------

/// Parse a decimal or hexadecimal floating point number at the start of `t`
/// (after optional white space). Returns the value and bytes consumed (0 if none).
pub fn parse_double(t: &[u8]) -> (f64, usize) {
    let mut i = 0;
    while i < t.len() && t[i].is_ascii_whitespace() {
        i += 1;
    }
    let mut neg = false;
    if i < t.len() && (t[i] == b'+' || t[i] == b'-') {
        neg = t[i] == b'-';
        i += 1;
    }
    let rest = &t[i..];
    let lower: Vec<u8> = rest.iter().take(8).map(|c| c.to_ascii_lowercase()).collect();
    let sign = if neg { -1.0 } else { 1.0 };
    if lower.starts_with(b"infinity") {
        return (sign * f64::INFINITY, i + 8);
    }
    if lower.starts_with(b"inf") {
        return (sign * f64::INFINITY, i + 3);
    }
    if lower.starts_with(b"nan") {
        return (f64::NAN, i + 3);
    }
    if lower.starts_with(b"0x") {
        let mut j = 2;
        let mut v = 0f64;
        let mut digits = 0;
        let mut scale = 0i32;
        let mut seen_dot = false;
        while j < rest.len() {
            let c = rest[j];
            if c == b'.' && !seen_dot {
                seen_dot = true;
            } else if let Some(d) = (c as char).to_digit(16) {
                v = v * 16.0 + d as f64;
                digits += 1;
                if seen_dot {
                    scale -= 4;
                }
            } else {
                break;
            }
            j += 1;
        }
        if digits == 0 {
            // "0x" without hex digits: only the "0" is a number.
            return (0.0, i + 1);
        }
        if j < rest.len() && (rest[j] | 0x20) == b'p' {
            let (e, n) = parse_exp(&rest[j + 1..]);
            if n > 0 {
                scale += e;
                j += 1 + n;
            }
        }
        return (sign * v * libm::pow(2.0, scale as f64), i + j);
    }
    let mut j = 0;
    let mut digits = 0;
    while j < rest.len() && rest[j].is_ascii_digit() {
        j += 1;
        digits += 1;
    }
    if j < rest.len() && rest[j] == b'.' {
        j += 1;
        while j < rest.len() && rest[j].is_ascii_digit() {
            j += 1;
            digits += 1;
        }
    }
    if digits == 0 {
        return (0.0, 0);
    }
    let mant_end = j;
    if j < rest.len() && (rest[j] | 0x20) == b'e' {
        let (_, n) = parse_exp(&rest[j + 1..]);
        if n > 0 {
            j += 1 + n;
        }
    }
    let s = core::str::from_utf8(&rest[..j]).unwrap_or("0");
    let v: f64 = s.parse().unwrap_or_else(|_| core::str::from_utf8(&rest[..mant_end]).ok().and_then(|m| m.parse().ok()).unwrap_or(0.0));
    (sign * v, i + j)
}

fn parse_exp(t: &[u8]) -> (i32, usize) {
    let mut i = 0;
    let mut neg = false;
    if i < t.len() && (t[i] == b'+' || t[i] == b'-') {
        neg = t[i] == b'-';
        i += 1;
    }
    let ds = i;
    let mut e: i32 = 0;
    while i < t.len() && t[i].is_ascii_digit() {
        e = e.saturating_mul(10).saturating_add((t[i] - b'0') as i32);
        i += 1;
    }
    if i == ds {
        return (0, 0);
    }
    (if neg { -e } else { e }, i)
}

/// strtol-style integer parse. Returns (negative, magnitude, overflowed, consumed).
fn parse_long(t: &[u8], base: i32) -> (bool, u64, bool, usize) {
    let mut i = 0;
    while i < t.len() && t[i].is_ascii_whitespace() {
        i += 1;
    }
    let mut neg = false;
    if i < t.len() && (t[i] == b'+' || t[i] == b'-') {
        neg = t[i] == b'-';
        i += 1;
    }
    let mut base = base as u32;
    if (base == 0 || base == 16) && i + 1 < t.len() && t[i] == b'0' && (t[i + 1] | 0x20) == b'x' && t.get(i + 2).is_some_and(|c| c.is_ascii_hexdigit()) {
        i += 2;
        base = 16;
    } else if base == 0 {
        base = if i < t.len() && t[i] == b'0' { 8 } else { 10 };
    }
    if !(2..=36).contains(&base) {
        return (false, 0, false, 0);
    }
    let ds = i;
    let mut v: u64 = 0;
    let mut over = false;
    while i < t.len() {
        let Some(d) = (t[i] as char).to_digit(base) else { break };
        match v.checked_mul(base as u64).and_then(|x| x.checked_add(d as u64)) {
            Some(n) => v = n,
            None => over = true,
        }
        i += 1;
    }
    if i == ds {
        return (false, 0, false, 0);
    }
    (neg, v, over, i)
}

unsafe fn set_end(end: *mut usize, s: *const u8, n: usize) {
    if !end.is_null() {
        unsafe { *end = s as usize + n };
    }
}

unsafe fn str_slice<'a>(s: *const u8) -> &'a [u8] {
    unsafe { cstr(s) }
}

/// Signed parse clamped to [min, max].
unsafe fn strto_signed(s: *const u8, end: *mut usize, base: i32, min: i64, max: i64) -> i64 {
    if s.is_null() {
        return 0;
    }
    let (neg, mag, over, n) = parse_long(unsafe { str_slice(s) }, base);
    unsafe { set_end(end, s, n) };
    let limit = if neg { min.unsigned_abs() } else { max as u64 };
    if over || mag > limit {
        set_errno(ERANGE);
        return if neg { min } else { max };
    }
    if neg { (mag as i64).wrapping_neg() } else { mag as i64 }
}

unsafe fn strto_unsigned(s: *const u8, end: *mut usize, base: i32, max: u64) -> u64 {
    if s.is_null() {
        return 0;
    }
    let (neg, mag, over, n) = parse_long(unsafe { str_slice(s) }, base);
    unsafe { set_end(end, s, n) };
    if over || mag > max {
        set_errno(ERANGE);
        return max;
    }
    if neg { mag.wrapping_neg() & max } else { mag }
}

unsafe extern "win64" fn strtol(s: *const u8, end: *mut usize, base: i32) -> i32 {
    unsafe { strto_signed(s, end, base, i32::MIN as i64, i32::MAX as i64) as i32 }
}

unsafe extern "win64" fn strtoul(s: *const u8, end: *mut usize, base: i32) -> u32 {
    unsafe { strto_unsigned(s, end, base, u32::MAX as u64) as u32 }
}

unsafe extern "win64" fn strtoll(s: *const u8, end: *mut usize, base: i32) -> i64 {
    unsafe { strto_signed(s, end, base, i64::MIN, i64::MAX) }
}

unsafe extern "win64" fn strtoull(s: *const u8, end: *mut usize, base: i32) -> u64 {
    unsafe { strto_unsigned(s, end, base, u64::MAX) }
}

unsafe extern "win64" fn atoi(s: *const u8) -> i32 {
    if s.is_null() {
        return 0;
    }
    let (neg, mag, _, _) = parse_long(unsafe { str_slice(s) }, 10);
    let v = mag as i64;
    (if neg { v.wrapping_neg() } else { v }) as i32
}

unsafe extern "win64" fn atoll(s: *const u8) -> i64 {
    if s.is_null() {
        return 0;
    }
    let (neg, mag, _, _) = parse_long(unsafe { str_slice(s) }, 10);
    if neg { (mag as i64).wrapping_neg() } else { mag as i64 }
}

unsafe extern "win64" fn strtod(s: *const u8, end: *mut usize) -> f64 {
    if s.is_null() {
        return 0.0;
    }
    let (v, n) = parse_double(unsafe { str_slice(s) });
    unsafe { set_end(end, s, n) };
    v
}

unsafe extern "win64" fn strtof(s: *const u8, end: *mut usize) -> f32 {
    unsafe { strtod(s, end) as f32 }
}

unsafe extern "win64" fn atof(s: *const u8) -> f64 {
    unsafe { strtod(s, core::ptr::null_mut()) }
}

unsafe fn wide_to_bytes(s: *const u16) -> Vec<u8> {
    // Only ASCII matters for numbers; other characters stop the parse.
    unsafe { wstr(s) }.iter().map(|&c| if c < 128 { c as u8 } else { 0xff }).chain(core::iter::once(0)).collect()
}

unsafe extern "win64" fn wcstol(s: *const u16, end: *mut usize, base: i32) -> i32 {
    if s.is_null() {
        return 0;
    }
    let b = unsafe { wide_to_bytes(s) };
    let mut e = 0usize;
    let v = unsafe { strto_signed(b.as_ptr(), &mut e, base, i32::MIN as i64, i32::MAX as i64) } as i32;
    if !end.is_null() {
        unsafe { *end = s as usize + (e - b.as_ptr() as usize) * 2 };
    }
    v
}

unsafe extern "win64" fn wcstoul(s: *const u16, end: *mut usize, base: i32) -> u32 {
    if s.is_null() {
        return 0;
    }
    let b = unsafe { wide_to_bytes(s) };
    let mut e = 0usize;
    let v = unsafe { strto_unsigned(b.as_ptr(), &mut e, base, u32::MAX as u64) } as u32;
    if !end.is_null() {
        unsafe { *end = s as usize + (e - b.as_ptr() as usize) * 2 };
    }
    v
}

unsafe extern "win64" fn wcstod(s: *const u16, end: *mut usize) -> f64 {
    if s.is_null() {
        return 0.0;
    }
    let b = unsafe { wide_to_bytes(s) };
    let (v, n) = parse_double(&b);
    if !end.is_null() {
        unsafe { *end = s as usize + n * 2 };
    }
    v
}

unsafe extern "win64" fn _wtoi(s: *const u16) -> i32 {
    unsafe { wcstol(s, core::ptr::null_mut(), 10) }
}

unsafe fn itoa_into(v: u64, neg: bool, buf: *mut u8, radix: i32) -> *mut u8 {
    if buf.is_null() || !(2..=36).contains(&radix) {
        return buf;
    }
    let digits = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut tmp = Vec::new();
    let mut x = v;
    loop {
        tmp.push(digits[(x % radix as u64) as usize]);
        x /= radix as u64;
        if x == 0 {
            break;
        }
    }
    if neg {
        tmp.push(b'-');
    }
    tmp.reverse();
    unsafe { super::put_cstr_trunc(buf, tmp.len() + 1, &tmp) };
    buf
}

unsafe extern "win64" fn _itoa(v: i32, buf: *mut u8, radix: i32) -> *mut u8 {
    let neg = radix == 10 && v < 0;
    let mag = if neg { v.unsigned_abs() as u64 } else { v as u32 as u64 };
    unsafe { itoa_into(mag, neg, buf, radix) }
}

unsafe extern "win64" fn _ultoa(v: u32, buf: *mut u8, radix: i32) -> *mut u8 {
    unsafe { itoa_into(v as u64, false, buf, radix) }
}

unsafe extern "win64" fn _i64toa(v: i64, buf: *mut u8, radix: i32) -> *mut u8 {
    let neg = radix == 10 && v < 0;
    let mag = if neg { v.unsigned_abs() } else { v as u64 };
    unsafe { itoa_into(mag, neg, buf, radix) }
}

unsafe extern "win64" fn _ui64toa(v: u64, buf: *mut u8, radix: i32) -> *mut u8 {
    unsafe { itoa_into(v, false, buf, radix) }
}

// ---- stdlib ---------------------------------------------------------------------------

unsafe extern "win64" fn abs(v: i32) -> i32 {
    v.wrapping_abs()
}

unsafe extern "win64" fn llabs(v: i64) -> i64 {
    v.wrapping_abs()
}

/// div_t / ldiv_t are 8 bytes and returned in RAX (quot low, rem high).
unsafe extern "win64" fn div(a: i32, b: i32) -> u64 {
    if b == 0 {
        return 0;
    }
    let q = a.wrapping_div(b);
    let r = a.wrapping_rem(b);
    (q as u32 as u64) | ((r as u32 as u64) << 32)
}

static RAND: AtomicU32 = AtomicU32::new(1);

unsafe extern "win64" fn srand(seed: u32) {
    RAND.store(seed, Ordering::Relaxed);
}

unsafe extern "win64" fn rand() -> i32 {
    let s = RAND.load(Ordering::Relaxed).wrapping_mul(214013).wrapping_add(2531011);
    RAND.store(s, Ordering::Relaxed);
    ((s >> 16) & 0x7fff) as i32
}

unsafe extern "win64" fn rand_s(out: *mut u32) -> i32 {
    if out.is_null() {
        return EINVAL;
    }
    let mut b = [0u8; 4];
    rt::random_fill(&mut b);
    unsafe { *out = u32::from_le_bytes(b) };
    0
}

unsafe fn swap_bytes(a: *mut u8, b: *mut u8, n: usize) {
    if a != b {
        unsafe { core::ptr::swap_nonoverlapping(a, b, n) };
    }
}

/// qsort as an in-place heap sort: never allocates, and an inconsistent
/// comparison function cannot make it fail.
unsafe extern "win64" fn qsort(base: *mut u8, n: usize, size: usize, cmp: usize) {
    if base.is_null() || n < 2 || size == 0 || cmp == 0 {
        return;
    }
    let el = |i: usize| unsafe { base.add(i * size) };
    let less = |i: usize, j: usize| unsafe { (super::asm::call2(cmp, el(i) as u64, el(j) as u64) as i32) < 0 };
    let sift = |mut root: usize, end: usize| {
        loop {
            let mut child = 2 * root + 1;
            if child >= end {
                break;
            }
            if child + 1 < end && less(child, child + 1) {
                child += 1;
            }
            if !less(root, child) {
                break;
            }
            unsafe { swap_bytes(el(root), el(child), size) };
            root = child;
        }
    };
    for start in (0..n / 2).rev() {
        sift(start, n);
    }
    for end in (1..n).rev() {
        unsafe { swap_bytes(el(0), el(end), size) };
        sift(0, end);
    }
}

unsafe extern "win64" fn bsearch(key: usize, base: usize, n: usize, size: usize, cmp: usize) -> usize {
    let (mut lo, mut hi) = (0usize, n);
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let p = base + mid * size;
        let c = unsafe { super::asm::call2(cmp, key as u64, p as u64) } as i32;
        if c == 0 {
            return p;
        }
        if c < 0 {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    0
}

/// getenv results are kept alive for the rest of the program.
static GETENV_CACHE: Mutex<Vec<(String, usize)>> = Mutex::new(Vec::new());

unsafe extern "win64" fn getenv(name: *const u8) -> usize {
    let n = unsafe { cstring(name) };
    let Some(v) = super::getenv(&n) else { return 0 };
    let mut c = GETENV_CACHE.lock();
    if let Some(e) = c.iter().find(|e| e.0 == alloc::format!("{}={}", n, v)) {
        return e.1;
    }
    let p = super::leak_cstr(v.as_bytes());
    c.push((alloc::format!("{}={}", n, v), p));
    p
}

unsafe extern "win64" fn _wgetenv(name: *const u16) -> usize {
    let n = unsafe { wstring(name) };
    match super::getenv(&n) {
        Some(v) => super::leak_wstr(&v),
        None => 0,
    }
}

unsafe extern "win64" fn _putenv(s: *const u8) -> i32 {
    let t = unsafe { cstring(s) };
    match t.split_once('=') {
        Some((k, v)) => {
            super::setenv(k, if v.is_empty() { None } else { Some(v) });
            0
        }
        None => -1,
    }
}

// ---- files and directories ------------------------------------------------------------

fn ochre(p: *const u8) -> String {
    super::to_ochre_path(&unsafe { cstring(p) })
}

fn ochre_w(p: *const u16) -> String {
    super::to_ochre_path(&unsafe { wstring(p) })
}

fn posix_result(r: rt::fs::Result<()>) -> i32 {
    match r {
        Ok(()) => 0,
        Err(e) => {
            errno_from_win(super::win_error(e));
            -1
        }
    }
}

unsafe extern "win64" fn remove(p: *const u8) -> i32 {
    posix_result(rt::fs::remove(&ochre(p)))
}

unsafe extern "win64" fn _wremove(p: *const u16) -> i32 {
    posix_result(rt::fs::remove(&ochre_w(p)))
}

unsafe extern "win64" fn rename(a: *const u8, b: *const u8) -> i32 {
    let to = ochre(b);
    if rt::fs::exists(&to) {
        set_errno(EEXIST);
        return -1;
    }
    posix_result(rt::fs::rename(&ochre(a), &to))
}

unsafe extern "win64" fn _wrename(a: *const u16, b: *const u16) -> i32 {
    posix_result(rt::fs::rename(&ochre_w(a), &ochre_w(b)))
}

unsafe extern "win64" fn _mkdir(p: *const u8) -> i32 {
    let path = ochre(p);
    if rt::fs::exists(&path) {
        set_errno(EEXIST);
        return -1;
    }
    posix_result(rt::fs::mkdir(&path))
}

unsafe extern "win64" fn _wmkdir(p: *const u16) -> i32 {
    posix_result(rt::fs::mkdir(&ochre_w(p)))
}

unsafe extern "win64" fn _rmdir(p: *const u8) -> i32 {
    posix_result(rt::fs::remove(&ochre(p)))
}

unsafe extern "win64" fn _chdir(p: *const u8) -> i32 {
    if kernel32::set_cwd(&unsafe { cstring(p) }) {
        0
    } else {
        set_errno(ENOENT);
        -1
    }
}

unsafe extern "win64" fn _wchdir(p: *const u16) -> i32 {
    if kernel32::set_cwd(&unsafe { wstring(p) }) {
        0
    } else {
        set_errno(ENOENT);
        -1
    }
}

unsafe extern "win64" fn _getcwd(buf: *mut u8, n: i32) -> usize {
    let cwd = super::to_windows_path(&super::CWD.lock());
    if buf.is_null() {
        let size = (n.max(0) as usize).max(cwd.len() + 1);
        let p = heap::alloc_block(size, false);
        if p != 0 {
            unsafe { super::put_cstr_trunc(p as *mut u8, size, cwd.as_bytes()) };
        }
        return p;
    }
    if (n as usize) <= cwd.len() {
        set_errno(ERANGE);
        return 0;
    }
    unsafe { super::put_cstr_trunc(buf, n as usize, cwd.as_bytes()) };
    buf as usize
}

unsafe extern "win64" fn _wgetcwd(buf: *mut u16, n: i32) -> usize {
    let cwd = super::to_windows_path(&super::CWD.lock());
    let len = cwd.encode_utf16().count();
    if buf.is_null() {
        let size = (n.max(0) as usize).max(len + 1);
        let p = heap::alloc_block(size * 2, false);
        if p != 0 {
            unsafe { super::put_wstr_trunc(p as *mut u16, size, &cwd) };
        }
        return p;
    }
    if (n as usize) <= len {
        set_errno(ERANGE);
        return 0;
    }
    unsafe { super::put_wstr_trunc(buf, n as usize, &cwd) };
    buf as usize
}

unsafe extern "win64" fn _access(p: *const u8, mode: i32) -> i32 {
    match rt::fs::stat(&ochre(p)) {
        Ok(st) if mode & 2 != 0 && st.read_only != 0 => {
            set_errno(EACCES);
            -1
        }
        Ok(_) => 0,
        Err(_) => {
            set_errno(ENOENT);
            -1
        }
    }
}

unsafe extern "win64" fn _waccess(p: *const u16, mode: i32) -> i32 {
    let s = unsafe { wstring(p) };
    let c = super::leak_cstr(s.as_bytes());
    unsafe { _access(c as *const u8, mode) }
}

/// Fill a `struct _stat64` (56 bytes) or `struct _stat64i32` / `_stat` (48 bytes).
unsafe fn fill_stat(out: *mut u8, st: &abi::Stat, big: bool) {
    let mut mode: u16 = if st.is_dir != 0 { 0x4000 | 0o111 } else { 0x8000 };
    mode |= 0o444;
    if st.read_only == 0 {
        mode |= 0o222;
    }
    unsafe {
        core::ptr::write_bytes(out, 0, if big { 56 } else { 48 });
        (out.add(4) as *mut u16).write_unaligned(0);
        (out.add(6) as *mut u16).write_unaligned(mode);
        (out.add(8) as *mut i16).write_unaligned(1);
        (out.add(16) as *mut u32).write_unaligned(2); // st_rdev (drive C:)
        if big {
            (out.add(24) as *mut i64).write_unaligned(st.size as i64);
            for k in 0..3 {
                (out.add(32 + 8 * k) as *mut i64).write_unaligned(st.mtime as i64);
            }
        } else {
            (out.add(20) as *mut i32).write_unaligned(st.size.min(i32::MAX as u64) as i32);
            for k in 0..3 {
                (out.add(24 + 8 * k) as *mut i64).write_unaligned(st.mtime as i64);
            }
        }
    }
}

unsafe fn stat_path(path: String, out: *mut u8, big: bool) -> i32 {
    if out.is_null() {
        set_errno(EINVAL);
        return -1;
    }
    match rt::fs::stat(&path) {
        Ok(st) => {
            unsafe { fill_stat(out, &st, big) };
            0
        }
        Err(_) => {
            set_errno(ENOENT);
            -1
        }
    }
}

unsafe extern "win64" fn _stat64(p: *const u8, out: *mut u8) -> i32 {
    unsafe { stat_path(ochre(p), out, true) }
}

unsafe extern "win64" fn _stat64i32(p: *const u8, out: *mut u8) -> i32 {
    unsafe { stat_path(ochre(p), out, false) }
}

unsafe extern "win64" fn _wstat64(p: *const u16, out: *mut u8) -> i32 {
    unsafe { stat_path(ochre_w(p), out, true) }
}

unsafe extern "win64" fn _wstat64i32(p: *const u16, out: *mut u8) -> i32 {
    unsafe { stat_path(ochre_w(p), out, false) }
}

unsafe fn fstat_fd(fd: i32, out: *mut u8, big: bool) -> i32 {
    let Some(f) = fd_get(fd) else {
        set_errno(EBADF);
        return -1;
    };
    if out.is_null() {
        return -1;
    }
    match handles::file_path(f.handle) {
        Some(p) => unsafe { stat_path(p, out, big) },
        None => {
            // console: a character device
            unsafe {
                core::ptr::write_bytes(out, 0, if big { 56 } else { 48 });
                (out.add(6) as *mut u16).write_unaligned(0x2000 | 0o666);
            }
            0
        }
    }
}

unsafe extern "win64" fn _fstat64(fd: i32, out: *mut u8) -> i32 {
    unsafe { fstat_fd(fd, out, true) }
}

unsafe extern "win64" fn _fstat64i32(fd: i32, out: *mut u8) -> i32 {
    unsafe { fstat_fd(fd, out, false) }
}

// ---- time -----------------------------------------------------------------------------

/// Days since 1970-01-01 of a civil date (month 1-12).
pub fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

static TM: Raw<[i32; 9]> = Raw::new([0; 9]);
static ASCTIME: Raw<[u8; 32]> = Raw::new([0; 32]);
static START_MS: AtomicU32 = AtomicU32::new(0);

/// Fill `struct tm` from seconds since the epoch.
fn tm_of(t: i64) -> [i32; 9] {
    let t = t.max(0) as u64;
    let (y, mo, d, h, mi, s) = rt::time::civil(t);
    let days = (t / 86400) as i64;
    let wday = ((days + 4) % 7) as i32;
    let yday = (days - days_from_civil(y as i64, 1, 1)) as i32;
    [s as i32, mi as i32, h as i32, d as i32, mo as i32 - 1, y - 1900, wday, yday, 0]
}

unsafe fn put_tm(v: [i32; 9]) -> usize {
    let p = TM.ptr() as *mut i32;
    unsafe { core::ptr::copy_nonoverlapping(v.as_ptr(), p, 9) };
    p as usize
}

unsafe extern "win64" fn time(out: *mut i64) -> i64 {
    let t = (rt::time::now_ms() / 1000) as i64;
    if !out.is_null() {
        unsafe { *out = t };
    }
    t
}

unsafe extern "win64" fn _time32(out: *mut i32) -> i32 {
    let t = (rt::time::now_ms() / 1000) as i32;
    if !out.is_null() {
        unsafe { *out = t };
    }
    t
}

unsafe extern "win64" fn gmtime(t: *const i64) -> usize {
    if t.is_null() {
        return 0;
    }
    unsafe { put_tm(tm_of(*t)) }
}

unsafe extern "win64" fn localtime(t: *const i64) -> usize {
    if t.is_null() {
        return 0;
    }
    unsafe { put_tm(tm_of(*t + kernel32::tz_offset_ms() / 1000)) }
}

unsafe extern "win64" fn localtime_s(out: *mut i32, t: *const i64) -> i32 {
    if out.is_null() || t.is_null() {
        return EINVAL;
    }
    let v = tm_of(unsafe { *t } + kernel32::tz_offset_ms() / 1000);
    unsafe { core::ptr::copy_nonoverlapping(v.as_ptr(), out, 9) };
    0
}

unsafe extern "win64" fn gmtime_s(out: *mut i32, t: *const i64) -> i32 {
    if out.is_null() || t.is_null() {
        return EINVAL;
    }
    let v = tm_of(unsafe { *t });
    unsafe { core::ptr::copy_nonoverlapping(v.as_ptr(), out, 9) };
    0
}

unsafe fn tm_to_secs(tm: *const i32) -> i64 {
    let v = unsafe { core::slice::from_raw_parts(tm, 6) };
    let (y, mo) = (v[5] as i64 + 1900 + (v[4] as i64).div_euclid(12), (v[4] as i64).rem_euclid(12) + 1);
    days_from_civil(y, mo, 1) * 86400 + (v[3] as i64 - 1) * 86400 + v[2] as i64 * 3600 + v[1] as i64 * 60 + v[0] as i64
}

unsafe extern "win64" fn mktime(tm: *mut i32) -> i64 {
    if tm.is_null() {
        return -1;
    }
    let local = unsafe { tm_to_secs(tm) };
    // normalise the fields like the C library does
    let v = tm_of(local);
    unsafe { core::ptr::copy_nonoverlapping(v.as_ptr(), tm, 9) };
    local - kernel32::tz_offset_ms() / 1000
}

unsafe extern "win64" fn _mkgmtime(tm: *mut i32) -> i64 {
    if tm.is_null() {
        return -1;
    }
    unsafe { tm_to_secs(tm) }
}

unsafe extern "win64" fn difftime(a: i64, b: i64) -> f64 {
    (a - b) as f64
}

unsafe extern "win64" fn clock() -> i32 {
    (rt::time::uptime_ms() as u32).wrapping_sub(START_MS.load(Ordering::Relaxed)) as i32
}

/// Remember the program start for clock().
pub fn start_clock() {
    START_MS.store(rt::time::uptime_ms() as u32, Ordering::Relaxed);
}

const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];

fn tm_field(v: &[i32], i: usize) -> i32 {
    v.get(i).copied().unwrap_or(0)
}

fn strftime_str(f: &[u8], v: &[i32]) -> String {
    use core::fmt::Write;
    let mut o = String::new();
    let day = DAYS[tm_field(v, 6).rem_euclid(7) as usize];
    let mon = MONTHS[tm_field(v, 4).rem_euclid(12) as usize];
    let (sec, min, hour, mday, year, yday) = (tm_field(v, 0), tm_field(v, 1), tm_field(v, 2), tm_field(v, 3), tm_field(v, 5) + 1900, tm_field(v, 7));
    let mut i = 0;
    while i < f.len() {
        if f[i] != b'%' || i + 1 >= f.len() {
            o.push(f[i] as char);
            i += 1;
            continue;
        }
        let mut c = f[i + 1];
        i += 2;
        if c == b'#' && i < f.len() {
            c = f[i];
            i += 1;
        }
        let _ = match c {
            b'a' => write!(o, "{}", &day[..3]),
            b'A' => write!(o, "{}", day),
            b'b' | b'h' => write!(o, "{}", &mon[..3]),
            b'B' => write!(o, "{}", mon),
            b'c' => write!(o, "{:02}/{:02}/{:02} {:02}:{:02}:{:02}", tm_field(v, 4) + 1, mday, year % 100, hour, min, sec),
            b'd' => write!(o, "{:02}", mday),
            b'e' => write!(o, "{:2}", mday),
            b'H' => write!(o, "{:02}", hour),
            b'I' => write!(o, "{:02}", if hour % 12 == 0 { 12 } else { hour % 12 }),
            b'j' => write!(o, "{:03}", yday + 1),
            b'm' => write!(o, "{:02}", tm_field(v, 4) + 1),
            b'M' => write!(o, "{:02}", min),
            b'p' => write!(o, "{}", if hour < 12 { "AM" } else { "PM" }),
            b'S' => write!(o, "{:02}", sec),
            b'w' => write!(o, "{}", tm_field(v, 6)),
            b'x' | b'D' => write!(o, "{:02}/{:02}/{:02}", tm_field(v, 4) + 1, mday, year % 100),
            b'X' | b'T' => write!(o, "{:02}:{:02}:{:02}", hour, min, sec),
            b'y' => write!(o, "{:02}", year % 100),
            b'Y' => write!(o, "{}", year),
            b'F' => write!(o, "{}-{:02}-{:02}", year, tm_field(v, 4) + 1, mday),
            b'R' => write!(o, "{:02}:{:02}", hour, min),
            b'z' => {
                let m = kernel32::tz_offset_ms() / 60_000;
                write!(o, "{}{:02}{:02}", if m < 0 { '-' } else { '+' }, m.abs() / 60, m.abs() % 60)
            }
            b'Z' => write!(o, "UTC"),
            b'n' => write!(o, "\n"),
            b't' => write!(o, "\t"),
            b'%' => write!(o, "%"),
            other => write!(o, "%{}", other as char),
        };
    }
    o
}

unsafe extern "win64" fn strftime(buf: *mut u8, max: usize, f: *const u8, tm: *const i32) -> usize {
    if buf.is_null() || tm.is_null() || max == 0 {
        return 0;
    }
    let v = unsafe { core::slice::from_raw_parts(tm, 9) };
    let s = strftime_str(unsafe { cstr(f) }, v);
    if s.len() >= max {
        return 0;
    }
    unsafe { super::put_cstr_trunc(buf, max, s.as_bytes()) };
    s.len()
}

unsafe extern "win64" fn wcsftime(buf: *mut u16, max: usize, f: *const u16, tm: *const i32) -> usize {
    if buf.is_null() || tm.is_null() || max == 0 {
        return 0;
    }
    let v = unsafe { core::slice::from_raw_parts(tm, 9) };
    let s = strftime_str(unsafe { wstring(f) }.as_bytes(), v);
    let n = s.encode_utf16().count();
    if n >= max {
        return 0;
    }
    unsafe { super::put_wstr_trunc(buf, max, &s) };
    n
}

unsafe extern "win64" fn asctime(tm: *const i32) -> usize {
    if tm.is_null() {
        return 0;
    }
    let v = unsafe { core::slice::from_raw_parts(tm, 9) };
    let s = strftime_str(b"%a %b %d %H:%M:%S %Y\n", v);
    unsafe { super::put_cstr_trunc(ASCTIME.ptr() as *mut u8, 32, s.as_bytes()) };
    ASCTIME.ptr()
}

unsafe extern "win64" fn ctime(t: *const i64) -> usize {
    let tm = unsafe { localtime(t) };
    if tm == 0 {
        return 0;
    }
    unsafe { asctime(tm as *const i32) }
}

/// struct __timeb64: time (8), millitm (2), timezone (2), dstflag (2).
unsafe extern "win64" fn _ftime64(out: *mut u8) {
    if out.is_null() {
        return;
    }
    let ms = rt::time::now_ms();
    unsafe {
        (out as *mut i64).write_unaligned((ms / 1000) as i64);
        (out.add(8) as *mut u16).write_unaligned((ms % 1000) as u16);
        (out.add(10) as *mut i16).write_unaligned(-(kernel32::tz_offset_ms() / 60_000) as i16);
        (out.add(12) as *mut i16).write_unaligned(0);
    }
}

// ---- math -----------------------------------------------------------------------------

macro_rules! math1 {
    ($($name:ident => $f:path;)*) => {
        $(unsafe extern "win64" fn $name(x: f64) -> f64 { $f(x) })*
    };
}

macro_rules! math1f {
    ($($name:ident => $f:path;)*) => {
        $(unsafe extern "win64" fn $name(x: f32) -> f32 { $f(x) })*
    };
}

macro_rules! math2 {
    ($($name:ident => $f:path;)*) => {
        $(unsafe extern "win64" fn $name(x: f64, y: f64) -> f64 { $f(x, y) })*
    };
}

math1! {
    m_sin => libm::sin; m_cos => libm::cos; m_tan => libm::tan;
    m_asin => libm::asin; m_acos => libm::acos; m_atan => libm::atan;
    m_sinh => libm::sinh; m_cosh => libm::cosh; m_tanh => libm::tanh;
    m_exp => libm::exp; m_log => libm::log; m_log10 => libm::log10; m_log2 => libm::log2;
    m_sqrt => libm::sqrt; m_floor => libm::floor; m_ceil => libm::ceil; m_fabs => libm::fabs;
    m_round => libm::round; m_trunc => libm::trunc; m_cbrt => libm::cbrt; m_exp2 => libm::exp2;
    m_log1p => libm::log1p; m_expm1 => libm::expm1;
}

math1f! {
    m_sinf => libm::sinf; m_cosf => libm::cosf; m_tanf => libm::tanf; m_sqrtf => libm::sqrtf;
    m_floorf => libm::floorf; m_ceilf => libm::ceilf; m_fabsf => libm::fabsf;
    m_expf => libm::expf; m_logf => libm::logf; m_atanf => libm::atanf;
}

math2! {
    m_pow => libm::pow; m_atan2 => libm::atan2; m_fmod => libm::fmod; m_hypot => libm::hypot;
    m_fmin => libm::fmin; m_fmax => libm::fmax;
}

unsafe extern "win64" fn m_powf(x: f32, y: f32) -> f32 {
    libm::powf(x, y)
}

unsafe extern "win64" fn m_atan2f(x: f32, y: f32) -> f32 {
    libm::atan2f(x, y)
}

unsafe extern "win64" fn m_fmodf(x: f32, y: f32) -> f32 {
    libm::fmodf(x, y)
}

unsafe extern "win64" fn m_modf(x: f64, ip: *mut f64) -> f64 {
    let (f, i) = libm::modf(x);
    if !ip.is_null() {
        unsafe { *ip = i };
    }
    f
}

unsafe extern "win64" fn m_frexp(x: f64, e: *mut i32) -> f64 {
    let (m, ex) = libm::frexp(x);
    if !e.is_null() {
        unsafe { *e = ex };
    }
    m
}

unsafe extern "win64" fn m_ldexp(x: f64, e: i32) -> f64 {
    libm::ldexp(x, e)
}

unsafe extern "win64" fn m_lround(x: f64) -> i32 {
    libm::round(x) as i32
}

unsafe extern "win64" fn m_llround(x: f64) -> i64 {
    libm::round(x) as i64
}

unsafe extern "win64" fn _isnan(x: f64) -> i32 {
    x.is_nan() as i32
}

unsafe extern "win64" fn _finite(x: f64) -> i32 {
    x.is_finite() as i32
}

static HUGE: Raw<f64> = Raw::new(f64::INFINITY);

// ---- locks used by MinGW's _lock_file -------------------------------------------------

/// msvcrt's internal locks (_lock / _unlock), as zeroed CRITICAL_SECTIONs.
static LOCKS: Raw<[[u64; 5]; 64]> = Raw::new([[0; 5]; 64]);

unsafe extern "win64" fn _lock(n: i32) {
    if (0..64).contains(&n) {
        unsafe { kernel32::EnterCriticalSection(LOCKS.ptr() + n as usize * 40) };
    }
}

unsafe extern "win64" fn _unlock(n: i32) {
    if (0..64).contains(&n) {
        unsafe { kernel32::LeaveCriticalSection(LOCKS.ptr() + n as usize * 40) };
    }
}

unsafe extern "win64" fn _lock_file(f: usize) {
    if f >= iob(0) && f < iob(IOB_ENTRIES) {
        unsafe { _lock(16 + ((f - iob(0)) / FILE_SIZE) as i32) };
    } else if f != 0 {
        unsafe { kernel32::EnterCriticalSection(f + FILE_SIZE) };
    }
}

unsafe extern "win64" fn _unlock_file(f: usize) {
    if f >= iob(0) && f < iob(IOB_ENTRIES) {
        unsafe { _unlock(16 + ((f - iob(0)) / FILE_SIZE) as i32) };
    } else if f != 0 {
        unsafe { kernel32::LeaveCriticalSection(f + FILE_SIZE) };
    }
}

// ---- C++ runtime helpers some programs import from msvcrt ------------------------------

unsafe extern "win64" fn terminate() {
    host::write(b"\r\nterminate called\r\n");
    kernel32::exit_process(3)
}

unsafe extern "win64" fn purecall() -> i32 {
    host::write(b"\r\npure virtual function call\r\n");
    kernel32::exit_process(255)
}

macro_rules! exports {
    ($($name:literal => $f:expr,)*) => {
        /// Address of a C runtime export (function or data) implemented here.
        pub fn lookup(name: &str) -> Option<usize> {
            Some(match name {
                // data exports: the import address table receives the variable's address
                "_commode" => COMMODE.ptr(),
                "_fmode" => FMODE.ptr(),
                "__initenv" | "_environ" => ENVIRON.ptr(),
                "__winitenv" | "_wenviron" => WENVIRON.ptr(),
                "_acmdln" => ACMDLN.ptr(),
                "_wcmdln" => WCMDLN.ptr(),
                "__argc" => ARGC.ptr(),
                "__argv" => ARGV.ptr(),
                "__wargv" => WARGV.ptr(),
                "__mb_cur_max" => MB_CUR_MAX.ptr(),
                "_pctype" => PCTYPE.ptr(),
                "_iob" => iob(0),
                "_HUGE" => HUGE.ptr(),
                $($name => $f as *const () as usize,)*
                _ => return None,
            })
        }
    };
}

exports! {
    "__acrt_iob_func" => __acrt_iob_func,
    "__C_specific_handler" => __C_specific_handler,
    "__dllonexit" => __dllonexit,
    "__doserrno" => __doserrno,
    "__getmainargs" => __getmainargs,
    "__iob_func" => __iob_func,
    "__lconv_init" => ret0,
    "___lc_codepage_func" => ___lc_codepage_func,
    "___mb_cur_max_func" => ___mb_cur_max_func,
    "__p___argc" => __p___argc,
    "__p___argv" => __p___argv,
    "__p___wargv" => __p___wargv,
    "__p__acmdln" => __p__acmdln,
    "__p__commode" => __p__commode,
    "__p__environ" => __p__environ,
    "__p__fmode" => __p__fmode,
    "__p__wcmdln" => __p__wcmdln,
    "__p__wenviron" => __p__wenviron,
    "__pctype_func" => __pctype_func,
    "__set_app_type" => ret0,
    "__setusermatherr" => ret0,
    "__stdio_common_vfprintf" => __stdio_common_vfprintf,
    "__stdio_common_vfscanf" => __stdio_common_vfscanf,
    "__stdio_common_vfwprintf" => __stdio_common_vfwprintf,
    "__stdio_common_vsnprintf_s" => __stdio_common_vsprintf_s,
    "__stdio_common_vsprintf" => __stdio_common_vsprintf,
    "__stdio_common_vsprintf_s" => __stdio_common_vsprintf_s,
    "__stdio_common_vsscanf" => __stdio_common_vsscanf,
    "__stdio_common_vswprintf" => __stdio_common_vswprintf,
    "__wgetmainargs" => __wgetmainargs,
    "_abs64" => llabs,
    "_access" => _access,
    "_aligned_free" => _aligned_free,
    "_aligned_malloc" => _aligned_malloc,
    "_amsg_exit" => _amsg_exit,
    "_assert" => _assert,
    "_beginthread" => _beginthread,
    "_beginthreadex" => _beginthreadex,
    "_c_exit" => _c_exit,
    "_cexit" => _cexit,
    "_chdir" => _chdir,
    "_clearfp" => ret0,
    "_close" => _close,
    "_commit" => _commit,
    "_configthreadlocale" => ret0,
    "_configure_narrow_argv" => ret0,
    "_configure_wide_argv" => ret0,
    "_controlfp" => _controlfp,
    "_controlfp_s" => _controlfp_s,
    "_cputs" => _cputs,
    "_crt_at_quick_exit" => ret0,
    "_crt_atexit" => atexit,
    "_dup" => _dup,
    "_endthread" => _endthread,
    "_endthreadex" => _endthreadex,
    "_eof" => _eof,
    "_errno" => _errno,
    "_execute_onexit_table" => _execute_onexit_table,
    "_exit" => _exit,
    "_Exit" => _exit,
    "_fcloseall" => _fcloseall,
    "_fdopen" => _fdopen,
    "_filbuf" => _filbuf,
    "_filelength" => _filelength,
    "_filelengthi64" => _filelengthi64,
    "_fileno" => _fileno,
    "_finite" => _finite,
    "_flsbuf" => _flsbuf,
    "_fpreset" => ret0,
    "_fseeki64" => _fseeki64,
    "_fstat" => _fstat64i32,
    "_fstat64" => _fstat64,
    "_fstat64i32" => _fstat64i32,
    "_ftelli64" => _ftelli64,
    "_ftime" => _ftime64,
    "_ftime64" => _ftime64,
    "_get_errno" => _get_errno,
    "_get_fmode" => _get_fmode,
    "_get_initial_narrow_environment" => _get_initial_narrow_environment,
    "_get_initial_wide_environment" => _get_initial_wide_environment,
    "_get_osfhandle" => _get_osfhandle,
    "_getch" => _getch,
    "_getche" => _getche,
    "_getcwd" => _getcwd,
    "_getpid" => _getpid,
    "_hypot" => m_hypot,
    "_i64toa" => _i64toa,
    "_initialize_narrow_environment" => ret0,
    "_initialize_onexit_table" => _initialize_onexit_table,
    "_initialize_wide_environment" => ret0,
    "_initterm" => _initterm,
    "_initterm_e" => _initterm_e,
    "_isatty" => _isatty,
    "_isctype" => _isctype,
    "_isnan" => _isnan,
    "_ismbblead" => ret0,
    "_ismbbtrail" => ret0,
    "_itoa" => _itoa,
    "_kbhit" => _kbhit,
    "_lock" => _lock,
    "_lock_file" => _lock_file,
    "_lseek" => _lseek,
    "_lseeki64" => _lseeki64,
    "_ltoa" => _itoa,
    "_mkdir" => _mkdir,
    "_mkgmtime" => _mkgmtime,
    "_mkgmtime64" => _mkgmtime,
    "_mktime64" => mktime,
    "_msize" => _msize,
    "_onexit" => _onexit,
    "_open" => _open,
    "_open_osfhandle" => _open_osfhandle,
    "_purecall" => purecall,
    "_putch" => _putch,
    "_putenv" => _putenv,
    "_putws" => _putws,
    "_read" => _read,
    "_recalloc" => _recalloc,
    "_register_onexit_function" => _register_onexit_function,
    "_register_thread_local_exe_atexit_callback" => ret0,
    "_rmdir" => _rmdir,
    "_scprintf" => _scprintf,
    "_seh_filter_exe" => ret0,
    "_set_app_type" => ret0,
    "_set_errno" => _set_errno,
    "_set_error_mode" => ret0,
    "_set_fmode" => _set_fmode,
    "_set_invalid_parameter_handler" => ret0,
    "_set_new_mode" => ret0,
    "_setmode" => _setmode,
    "_sleep" => _sleep,
    "_snprintf" => _snprintf,
    "_snwprintf" => _snwprintf,
    "_stat" => _stat64i32,
    "_stat64" => _stat64,
    "_stat64i32" => _stat64i32,
    "_statusfp" => ret0,
    "_strdup" => _strdup,
    "_stricmp" => _stricmp,
    "_strcmpi" => _stricmp,
    "_strlwr" => _strlwr,
    "_strnicmp" => _strnicmp,
    "_strrev" => _strrev,
    "_strtoi64" => strtoll,
    "_strtoui64" => strtoull,
    "_strupr" => _strupr,
    "_telli64" => _telli64,
    "_time32" => _time32,
    "_time64" => time,
    "_localtime64" => localtime,
    "_localtime64_s" => localtime_s,
    "_gmtime64" => gmtime,
    "_gmtime64_s" => gmtime_s,
    "_ctime64" => ctime,
    "_difftime64" => difftime,
    "_ui64toa" => _ui64toa,
    "_ultoa" => _ultoa,
    "_ungetch" => _ungetch,
    "_unlink" => remove,
    "_unlock" => _unlock,
    "_unlock_file" => _unlock_file,
    "_vscprintf" => _vscprintf,
    "_vscwprintf" => _vscwprintf,
    "_vsnprintf" => _vsnprintf,
    "_vsnwprintf" => _vsnwprintf,
    "_waccess" => _waccess,
    "_wassert" => _wassert,
    "_wchdir" => _wchdir,
    "_wcsdup" => _wcsdup,
    "_wcsicmp" => _wcsicmp,
    "_wfopen" => _wfopen,
    "_wfopen_s" => _wfopen_s,
    "_wgetcwd" => _wgetcwd,
    "_wgetenv" => _wgetenv,
    "_wmkdir" => _wmkdir,
    "_wopen" => _wopen,
    "_wremove" => _wremove,
    "_wrename" => _wrename,
    "_write" => _write,
    "_wsetlocale" => _wsetlocale,
    "_wstat64" => _wstat64,
    "_wstat64i32" => _wstat64i32,
    "_wtoi" => _wtoi,
    "_wunlink" => _wremove,
    "_XcptFilter" => ret0,
    "abort" => abort,
    "abs" => abs,
    "acos" => m_acos,
    "asctime" => asctime,
    "asin" => m_asin,
    "atan" => m_atan,
    "atan2" => m_atan2,
    "atan2f" => m_atan2f,
    "atanf" => m_atanf,
    "atexit" => atexit,
    "atof" => atof,
    "atoi" => atoi,
    "atol" => atoi,
    "atoll" => atoll,
    "_atoi64" => atoll,
    "bsearch" => bsearch,
    "calloc" => calloc,
    "cbrt" => m_cbrt,
    "ceil" => m_ceil,
    "ceilf" => m_ceilf,
    "clearerr" => clearerr,
    "clock" => clock,
    "cos" => m_cos,
    "cosf" => m_cosf,
    "cosh" => m_cosh,
    "ctime" => ctime,
    "difftime" => difftime,
    "div" => div,
    "exit" => exit,
    "exp" => m_exp,
    "exp2" => m_exp2,
    "expf" => m_expf,
    "expm1" => m_expm1,
    "fabs" => m_fabs,
    "fabsf" => m_fabsf,
    "fclose" => fclose,
    "feof" => feof,
    "ferror" => ferror,
    "fflush" => fflush,
    "fgetc" => fgetc,
    "fgetpos" => fgetpos,
    "fgets" => fgets,
    "fgetwc" => fgetwc,
    "fgetws" => fgetws,
    "floor" => m_floor,
    "floorf" => m_floorf,
    "fmax" => m_fmax,
    "fmin" => m_fmin,
    "fmod" => m_fmod,
    "fmodf" => m_fmodf,
    "fopen" => fopen,
    "fopen_s" => fopen_s,
    "fprintf" => fprintf,
    "fputc" => fputc,
    "fputs" => fputs,
    "fputwc" => fputwc,
    "fputws" => fputws,
    "fread" => fread,
    "free" => free,
    "freopen" => freopen,
    "frexp" => m_frexp,
    "fscanf" => fscanf,
    "fseek" => fseek,
    "fsetpos" => fsetpos,
    "ftell" => ftell,
    "fwprintf" => fwprintf,
    "fwrite" => fwrite,
    "getc" => fgetc,
    "getchar" => getchar,
    "getenv" => getenv,
    "gets" => gets,
    "getwc" => fgetwc,
    "getwchar" => getwchar,
    "gmtime" => gmtime,
    "hypot" => m_hypot,
    "isalnum" => isalnum,
    "isalpha" => isalpha,
    "isascii" => isascii,
    "__isascii" => isascii,
    "isblank" => isblank,
    "iscntrl" => iscntrl,
    "isdigit" => isdigit,
    "isgraph" => isgraph,
    "islower" => islower,
    "isprint" => isprint,
    "ispunct" => ispunct,
    "isspace" => isspace,
    "isupper" => isupper,
    "iswalnum" => iswalnum,
    "iswalpha" => iswalpha,
    "iswdigit" => iswdigit,
    "iswlower" => iswlower,
    "iswprint" => iswprint,
    "iswpunct" => iswpunct,
    "iswspace" => iswspace,
    "iswupper" => iswupper,
    "iswxdigit" => iswxdigit,
    "isxdigit" => isxdigit,
    "labs" => abs,
    "ldexp" => m_ldexp,
    "ldiv" => div,
    "llabs" => llabs,
    "llround" => m_llround,
    "localeconv" => localeconv,
    "localtime" => localtime,
    "localtime_s" => localtime_s,
    "log" => m_log,
    "log10" => m_log10,
    "log1p" => m_log1p,
    "log2" => m_log2,
    "logf" => m_logf,
    "lround" => m_lround,
    "malloc" => malloc,
    "mblen" => mblen,
    "mbstowcs" => mbstowcs,
    "mbtowc" => mbtowc,
    "memchr" => memchr,
    "memcmp" => memcmp,
    "memcpy" => memcpy,
    "memcpy_s" => memcpy_s,
    "memmove" => memcpy,
    "memset" => memset,
    "mktime" => mktime,
    "modf" => m_modf,
    "pow" => m_pow,
    "powf" => m_powf,
    "printf" => printf,
    "putc" => fputc,
    "putchar" => putchar,
    "puts" => puts,
    "putwc" => fputwc,
    "putwchar" => putwchar,
    "qsort" => qsort,
    "raise" => raise,
    "rand" => rand,
    "rand_s" => rand_s,
    "realloc" => realloc,
    "remove" => remove,
    "rename" => rename,
    "rewind" => rewind,
    "round" => m_round,
    "scanf" => scanf,
    "setbuf" => setbuf,
    "setlocale" => setlocale,
    "setvbuf" => setvbuf,
    "signal" => signal,
    "sin" => m_sin,
    "sinf" => m_sinf,
    "sinh" => m_sinh,
    "snprintf" => snprintf,
    "sprintf" => sprintf,
    "sqrt" => m_sqrt,
    "sqrtf" => m_sqrtf,
    "srand" => srand,
    "sscanf" => sscanf,
    "strcat" => strcat,
    "strcat_s" => strcat_s,
    "strchr" => strchr,
    "strcmp" => strcmp,
    "strcoll" => strcmp,
    "strcpy" => strcpy,
    "strcpy_s" => strcpy_s,
    "strcspn" => strcspn,
    "strdup" => _strdup,
    "strerror" => strerror,
    "strerror_s" => strerror_s,
    "strftime" => strftime,
    "stricmp" => _stricmp,
    "strlen" => strlen,
    "strncat" => strncat,
    "strncmp" => strncmp,
    "strncpy" => strncpy,
    "strncpy_s" => strncpy_s,
    "strnicmp" => _strnicmp,
    "strnlen" => strnlen,
    "strpbrk" => strpbrk,
    "strrchr" => strrchr,
    "strspn" => strspn,
    "strstr" => strstr,
    "strtod" => strtod,
    "strtof" => strtof,
    "strtok" => strtok,
    "strtok_s" => strtok_s,
    "strtol" => strtol,
    "strtoll" => strtoll,
    "strtoul" => strtoul,
    "strtoull" => strtoull,
    "swprintf" => swprintf,
    "swscanf" => swscanf,
    "system" => system,
    "tan" => m_tan,
    "tanf" => m_tanf,
    "tanh" => m_tanh,
    "terminate" => terminate,
    "time" => time,
    "tmpfile" => tmpfile,
    "tolower" => tolower,
    "toupper" => toupper,
    "towlower" => towlower,
    "towupper" => towupper,
    "trunc" => m_trunc,
    "ungetc" => ungetc,
    "vfprintf" => vfprintf,
    "vfwprintf" => vfwprintf,
    "vprintf" => vprintf,
    "vsnprintf" => vsnprintf,
    "vsprintf" => vsprintf,
    "vwprintf" => vwprintf,
    "wcscat" => wcscat,
    "wcschr" => wcschr,
    "wcscmp" => wcscmp,
    "wcscpy" => wcscpy,
    "wcsftime" => wcsftime,
    "wcslen" => wcslen,
    "wcsncmp" => wcsncmp,
    "wcsncpy" => wcsncpy,
    "wcsnlen" => wcsnlen,
    "wcsrchr" => wcsrchr,
    "wcsstr" => wcsstr,
    "wcstod" => wcstod,
    "wcstol" => wcstol,
    "wcstombs" => wcstombs,
    "wcstoul" => wcstoul,
    "wctomb" => wctomb,
    "wprintf" => wprintf,
}

/// C runtime functions ntdll.dll also exports.
pub fn lookup_ntdll_crt(name: &str) -> Option<usize> {
    match name {
        "memcpy" | "memmove" | "memset" | "memcmp" | "memchr" | "strlen" | "strcmp" | "strncmp" | "strcpy" | "strcat" | "strchr" | "strrchr" | "strstr" | "_stricmp"
        | "_strnicmp" | "wcslen" | "wcscmp" | "wcscpy" | "wcschr" | "_wcsicmp" | "sprintf" | "_snprintf" | "_vsnprintf" | "swprintf" | "_snwprintf" | "qsort" | "bsearch"
        | "atoi" | "strtol" | "strtoul" | "toupper" | "tolower" | "abs" | "isdigit" | "isspace" | "isalpha" | "sqrt" | "floor" | "ceil" | "sin" | "cos" | "pow"
        | "mbstowcs" | "wcstombs" | "__C_specific_handler" => lookup(name),
        _ => None,
    }
}
