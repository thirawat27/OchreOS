//! `stdio.h` streams (C11 7.21): buffered reading and writing of
//! descriptors. The `printf` and `scanf` families are in their own modules.
//!
//! A program started without a descriptor 1 (or 2), as programs started
//! from the desktop are, has `stdout` (or `stderr`) going to the kernel log,
//! line by line, the way `rt::println!` does.

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::ffi::{c_char, c_int, c_long, c_void};
use core::ptr::null_mut;

use crate::unistd::{O_APPEND, O_CREAT, O_EXCL, O_RDONLY, O_RDWR, O_TRUNC, O_WRONLY, close, lseek, open_mode, read, write};
use crate::{EBADF, EINVAL, Global, cstr, errno, set_errno};

pub const EOF: c_int = -1;
const IOFBF: c_int = 0;
const IOLBF: c_int = 1;
const IONBF: c_int = 2;
const BUFSIZ: usize = 4096;

pub struct FILE {
    fd: c_int,
    /// Writes go to the kernel log (no descriptor).
    log: bool,
    readable: bool,
    writable: bool,
    /// Bytes written but not yet passed on.
    wbuf: Vec<u8>,
    /// Bytes read ahead, and how many of them were used.
    rbuf: Vec<u8>,
    rpos: usize,
    /// Bytes given back with `ungetc` (last in, first out).
    unget: Vec<u8>,
    mode: c_int,
    eof: bool,
    error: bool,
    /// A `tmpfile` to remove when closed.
    tmp: Option<Vec<u8>>,
    /// `stdin`, `stdout` and `stderr` are never freed.
    standard: bool,
}

impl FILE {
    fn new(fd: c_int, readable: bool, writable: bool) -> FILE {
        FILE {
            fd,
            log: false,
            readable,
            writable,
            wbuf: Vec::new(),
            rbuf: Vec::new(),
            rpos: 0,
            unget: Vec::new(),
            mode: IOFBF,
            eof: false,
            error: false,
            tmp: None,
            standard: false,
        }
    }

    fn pending_read(&self) -> usize {
        self.rbuf.len() - self.rpos + self.unget.len()
    }

    /// Pass written bytes on.
    fn flush(&mut self) -> bool {
        if self.wbuf.is_empty() {
            return true;
        }
        if self.log {
            // Whole lines only, unless closing (see `finish`).
            return true;
        }
        let mut done = 0;
        while done < self.wbuf.len() {
            let r = unsafe { write(self.fd, self.wbuf[done..].as_ptr() as *const c_void, self.wbuf.len() - done) };
            if r <= 0 {
                self.error = true;
                self.wbuf.drain(..done);
                return false;
            }
            done += r as usize;
        }
        self.wbuf.clear();
        true
    }

    fn flush_log(&mut self, all: bool) {
        while let Some(i) = self.wbuf.iter().position(|&b| b == b'\n') {
            rt::log(&alloc::string::String::from_utf8_lossy(&self.wbuf[..=i]));
            self.wbuf.drain(..=i);
        }
        if all && !self.wbuf.is_empty() {
            rt::log(&alloc::string::String::from_utf8_lossy(&self.wbuf));
            self.wbuf.clear();
        }
    }

    /// Switching from reading to writing: give back what was read ahead.
    fn drop_read_ahead(&mut self) {
        let n = self.pending_read();
        if n > 0 && !self.log {
            lseek(self.fd, -(n as i64), 1);
        }
        self.rbuf.clear();
        self.rpos = 0;
        self.unget.clear();
    }

    pub(crate) fn put(&mut self, b: &[u8]) -> bool {
        if !self.writable {
            self.error = true;
            set_errno(EBADF);
            return false;
        }
        if self.pending_read() > 0 {
            self.drop_read_ahead();
        }
        self.wbuf.extend_from_slice(b);
        if self.log {
            self.flush_log(self.mode == IONBF);
            return true;
        }

        match self.mode {
            IONBF => self.flush(),
            IOLBF if b.contains(&b'\n') => self.flush(),
            _ if self.wbuf.len() >= BUFSIZ => self.flush(),
            _ => true,
        }
    }

    /// Fill the read buffer; false at end of file or on an error.
    fn fill(&mut self) -> bool {
        if !self.readable {
            self.error = true;
            set_errno(EBADF);
            return false;
        }
        if self.eof {
            return false;
        }
        if !self.wbuf.is_empty() && !self.flush() {
            return false;
        }
        if self.standard && self.fd == 0 {
            // Prompts appear before the program waits for an answer.
            flush_stream(unsafe { stdout });
        }
        self.rbuf.resize(BUFSIZ, 0);
        let n = unsafe { read(self.fd, self.rbuf.as_mut_ptr() as *mut c_void, BUFSIZ) };
        self.rpos = 0;
        if n <= 0 {
            self.rbuf.clear();
            if n == 0 {
                self.eof = true;
            } else {
                self.error = true;
            }
            return false;
        }
        self.rbuf.truncate(n as usize);
        true
    }

    pub(crate) fn getc(&mut self) -> c_int {
        if let Some(b) = self.unget.pop() {
            return b as c_int;
        }
        if self.rpos >= self.rbuf.len() && !self.fill() {
            return EOF;
        }
        let b = self.rbuf[self.rpos];
        self.rpos += 1;
        b as c_int
    }

    pub(crate) fn ungetc(&mut self, c: c_int) -> c_int {
        if c == EOF {
            return EOF;
        }
        self.unget.push(c as u8);
        self.eof = false;
        c & 0xff
    }
}

// ---- the standard streams and the list of open streams -------------------------------

#[unsafe(no_mangle)]
pub static mut stdin: *mut FILE = null_mut();
#[unsafe(no_mangle)]
pub static mut stdout: *mut FILE = null_mut();
#[unsafe(no_mangle)]
pub static mut stderr: *mut FILE = null_mut();

static OPEN: Global<Vec<*mut FILE>> = Global::new(Vec::new());

fn register(f: FILE) -> *mut FILE {
    let p = Box::into_raw(Box::new(f));
    OPEN.get().push(p);
    p
}

fn writable_fd(fd: usize) -> bool {
    rt::fs::write_fd(fd, &[]).is_ok()
}

pub(crate) fn init() {
    let mut i = FILE::new(0, true, false);
    i.standard = true;
    let mut o = FILE::new(1, false, true);
    o.standard = true;
    o.log = !writable_fd(1);
    o.mode = if o.log || rt::pty::is_terminal(1) { IOLBF } else { IOFBF };
    let mut e = FILE::new(2, false, true);
    e.standard = true;
    e.log = !writable_fd(2);
    e.mode = if e.log { IOLBF } else { IONBF };
    unsafe {
        stdin = register(i);
        stdout = register(o);
        stderr = register(e);
    }
}

fn flush_stream(f: *mut FILE) -> bool {
    if f.is_null() {
        return true;
    }
    let f = unsafe { &mut *f };
    if f.log {
        f.flush_log(false);
        return true;
    }
    f.flush()
}

/// At exit: flush everything, remove temporary files.
pub(crate) fn finish() {
    for &f in OPEN.get().iter() {
        let s = unsafe { &mut *f };
        if s.log {
            s.flush_log(true);
        } else {
            s.flush();
        }
        if let Some(t) = &s.tmp {
            call_unlink(t);
        }
    }
}

fn call_unlink(p: &[u8]) {
    rt::sys::call2(rt::sys::UNLINK, p.as_ptr() as usize, p.len());
}

/// Write a line to stderr from inside the library.
pub(crate) fn err_line(parts: &[&[u8]]) {
    let e = unsafe { &mut *stderr };
    for p in parts {
        e.put(p);
    }
    e.put(b"\n");
}

/// A stream pointer from C, or `EBADF`.
fn stream<'a>(f: *mut FILE) -> Option<&'a mut FILE> {
    if f.is_null() || !OPEN.get().contains(&f) {
        set_errno(EBADF);
        return None;
    }
    Some(unsafe { &mut *f })
}

// ---- opening and closing --------------------------------------------------------------

/// `fopen` mode letters to `open` flags.
fn mode_flags(m: &[u8]) -> Option<c_int> {
    let (first, rest) = m.split_first()?;
    let mut f = match first {
        b'r' => O_RDONLY,
        b'w' => O_WRONLY | O_CREAT | O_TRUNC,
        b'a' => O_WRONLY | O_CREAT | O_APPEND,
        _ => return None,
    };
    for &c in rest {
        match c {
            b'+' => f = (f & !(O_RDONLY | O_WRONLY)) | O_RDWR,
            b'b' | b'e' => {}
            b'x' if *first == b'w' => f |= O_EXCL,
            _ => return None,
        }
    }
    Some(f)
}

fn from_fd(fd: c_int, flags: c_int) -> *mut FILE {
    let acc = flags & 3;
    register(FILE::new(fd, acc != O_WRONLY, acc != O_RDONLY))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fopen(p: *const c_char, mode: *const c_char) -> *mut FILE {
    let Some(flags) = (if mode.is_null() { None } else { mode_flags(unsafe { cstr(mode) }) }) else {
        set_errno(EINVAL);
        return null_mut();
    };
    let fd = unsafe { open_mode(p, flags, 0o666) };
    if fd < 0 {
        return null_mut();
    }
    from_fd(fd, flags)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fdopen(fd: c_int, mode: *const c_char) -> *mut FILE {
    let Some(flags) = (if mode.is_null() { None } else { mode_flags(unsafe { cstr(mode) }) }) else {
        set_errno(EINVAL);
        return null_mut();
    };
    if unsafe { crate::unistd::fcntl(fd, 3) } < 0 {
        return null_mut();
    }
    from_fd(fd, flags)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn freopen(p: *const c_char, mode: *const c_char, f: *mut FILE) -> *mut FILE {
    let Some(s) = stream(f) else { return null_mut() };
    let Some(flags) = (if mode.is_null() { None } else { mode_flags(unsafe { cstr(mode) }) }) else {
        set_errno(EINVAL);
        return null_mut();
    };
    if p.is_null() {
        // Changing the mode of the same file is not supported.
        set_errno(EINVAL);
        return null_mut();
    }
    s.flush();
    let fd = unsafe { open_mode(p, flags, 0o666) };
    if fd < 0 {
        return null_mut();
    }
    let old = s.fd;
    // Keep the descriptor number (stdout stays descriptor 1).
    let fd = if crate::unistd::dup2(fd, old) == old {
        close(fd);
        old
    } else {
        close(old);
        fd
    };
    let standard = s.standard;
    *s = FILE::new(fd, flags & 3 != O_WRONLY, flags & 3 != O_RDONLY);
    s.standard = standard;
    f
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fclose(f: *mut FILE) -> c_int {
    let Some(s) = stream(f) else { return EOF };
    let ok = if s.log {
        s.flush_log(true);
        true
    } else {
        s.flush()
    };
    let closed = s.log || close(s.fd) == 0;
    if let Some(t) = s.tmp.take() {
        call_unlink(&t);
    }
    OPEN.get().retain(|&x| x != f);
    if !s.standard {
        drop(unsafe { Box::from_raw(f) });
    }
    if ok && closed { 0 } else { EOF }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fflush(f: *mut FILE) -> c_int {
    if f.is_null() {
        let all = OPEN.get().clone();
        return if all.into_iter().all(flush_stream) { 0 } else { EOF };
    }
    let Some(s) = stream(f) else { return EOF };
    if s.pending_read() > 0 && !s.log {
        s.drop_read_ahead();
    }
    if flush_stream(f) { 0 } else { EOF }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fileno(f: *mut FILE) -> c_int {
    match stream(f) {
        Some(s) if !s.log => s.fd,
        Some(_) => {
            set_errno(EBADF);
            -1
        }
        None => -1,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn setvbuf(f: *mut FILE, _buf: *mut c_char, mode: c_int, _size: usize) -> c_int {
    let Some(s) = stream(f) else { return -1 };
    if !(IOFBF..=IONBF).contains(&mode) {
        set_errno(EINVAL);
        return -1;
    }
    s.flush();
    // The library keeps its own buffer; `buf` is not used.
    s.mode = mode;
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn setbuf(f: *mut FILE, buf: *mut c_char) {
    unsafe { setvbuf(f, buf, if buf.is_null() { IONBF } else { IOFBF }, BUFSIZ) };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn setlinebuf(f: *mut FILE) {
    unsafe { setvbuf(f, null_mut(), IOLBF, 0) };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn feof(f: *mut FILE) -> c_int {
    stream(f).is_some_and(|s| s.eof) as c_int
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ferror(f: *mut FILE) -> c_int {
    stream(f).is_some_and(|s| s.error) as c_int
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn clearerr(f: *mut FILE) {
    if let Some(s) = stream(f) {
        s.eof = false;
        s.error = false;
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn flockfile(_f: *mut FILE) {}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn funlockfile(_f: *mut FILE) {}

// ---- characters and lines ---------------------------------------------------------------

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fgetc(f: *mut FILE) -> c_int {
    stream(f).map_or(EOF, |s| s.getc())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn getc(f: *mut FILE) -> c_int {
    unsafe { fgetc(f) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn getc_unlocked(f: *mut FILE) -> c_int {
    unsafe { fgetc(f) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn getchar() -> c_int {
    unsafe { fgetc(stdin) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ungetc(c: c_int, f: *mut FILE) -> c_int {
    stream(f).map_or(EOF, |s| s.ungetc(c))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fputc(c: c_int, f: *mut FILE) -> c_int {
    match stream(f) {
        Some(s) => {
            if s.put(&[c as u8]) {
                c & 0xff
            } else {
                EOF
            }
        }
        None => EOF,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn putc(c: c_int, f: *mut FILE) -> c_int {
    unsafe { fputc(c, f) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn putc_unlocked(c: c_int, f: *mut FILE) -> c_int {
    unsafe { fputc(c, f) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn putchar(c: c_int) -> c_int {
    unsafe { fputc(c, stdout) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fputs(s: *const c_char, f: *mut FILE) -> c_int {
    match stream(f) {
        Some(st) => {
            if st.put(unsafe { cstr(s) }) {
                0
            } else {
                EOF
            }
        }
        None => EOF,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn puts(s: *const c_char) -> c_int {
    match stream(unsafe { stdout }) {
        Some(st) => {
            if st.put(unsafe { cstr(s) }) && st.put(b"\n") {
                0
            } else {
                EOF
            }
        }
        None => EOF,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fgets(buf: *mut c_char, n: c_int, f: *mut FILE) -> *mut c_char {
    let Some(s) = stream(f) else { return null_mut() };
    if n <= 0 || buf.is_null() {
        set_errno(EINVAL);
        return null_mut();
    }
    let mut i = 0usize;
    while i + 1 < n as usize {
        let c = s.getc();
        if c == EOF {
            break;
        }
        unsafe { *buf.add(i) = c as c_char };
        i += 1;
        if c == b'\n' as c_int {
            break;
        }
    }
    if i == 0 && n > 1 {
        return null_mut();
    }
    unsafe { *buf.add(i) = 0 };
    buf
}

/// POSIX `getdelim`: the line in a buffer grown with `realloc`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn getdelim(line: *mut *mut c_char, cap: *mut usize, delim: c_int, f: *mut FILE) -> isize {
    if line.is_null() || cap.is_null() {
        set_errno(EINVAL);
        return -1;
    }
    let Some(s) = stream(f) else { return -1 };
    let mut v: Vec<u8> = Vec::new();
    loop {
        let c = s.getc();
        if c == EOF {
            break;
        }
        v.push(c as u8);
        if c == delim & 0xff {
            break;
        }
    }
    if v.is_empty() {
        return -1;
    }
    unsafe {
        if (*line).is_null() || *cap < v.len() + 1 {
            let n = crate::stdlib::realloc(*line as *mut c_void, v.len() + 1);
            if n.is_null() {
                return -1;
            }
            *line = n as *mut c_char;
            *cap = v.len() + 1;
        }
        core::ptr::copy_nonoverlapping(v.as_ptr(), *line as *mut u8, v.len());
        *(*line).add(v.len()) = 0;
    }
    v.len() as isize
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn getline(line: *mut *mut c_char, cap: *mut usize, f: *mut FILE) -> isize {
    unsafe { getdelim(line, cap, b'\n' as c_int, f) }
}

// ---- blocks --------------------------------------------------------------------------------

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fread(buf: *mut c_void, size: usize, n: usize, f: *mut FILE) -> usize {
    let Some(s) = stream(f) else { return 0 };
    let Some(total) = size.checked_mul(n) else {
        set_errno(EINVAL);
        s.error = true;
        return 0;
    };
    if total == 0 {
        return 0;
    }
    let out = unsafe { core::slice::from_raw_parts_mut(buf as *mut u8, total) };
    let mut done = 0;
    while done < total {
        if let Some(b) = s.unget.pop() {
            out[done] = b;
            done += 1;
            continue;
        }
        if s.rpos < s.rbuf.len() {
            let k = (s.rbuf.len() - s.rpos).min(total - done);
            out[done..done + k].copy_from_slice(&s.rbuf[s.rpos..s.rpos + k]);
            s.rpos += k;
            done += k;
            continue;
        }
        if !s.fill() {
            break;
        }
    }
    done / size
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fwrite(buf: *const c_void, size: usize, n: usize, f: *mut FILE) -> usize {
    let Some(s) = stream(f) else { return 0 };
    let Some(total) = size.checked_mul(n) else {
        set_errno(EINVAL);
        s.error = true;
        return 0;
    };
    if total == 0 {
        return 0;
    }
    if s.put(unsafe { core::slice::from_raw_parts(buf as *const u8, total) }) { n } else { 0 }
}

// ---- positions --------------------------------------------------------------------------------

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fseeko(f: *mut FILE, off: i64, whence: c_int) -> c_int {
    let Some(s) = stream(f) else { return -1 };
    if s.log || !(0..=2).contains(&whence) {
        set_errno(if s.log { abi::err::ESPIPE as c_int } else { EINVAL });
        return -1;
    }
    if !s.flush() {
        return -1;
    }
    let off = if whence == 1 { off - s.pending_read() as i64 } else { off };
    if lseek(s.fd, off, whence) < 0 {
        return -1;
    }
    s.rbuf.clear();
    s.rpos = 0;
    s.unget.clear();
    s.eof = false;
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fseek(f: *mut FILE, off: c_long, whence: c_int) -> c_int {
    unsafe { fseeko(f, off, whence) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ftello(f: *mut FILE) -> i64 {
    let Some(s) = stream(f) else { return -1 };
    if s.log {
        set_errno(abi::err::ESPIPE as c_int);
        return -1;
    }
    let pos = lseek(s.fd, 0, 1);
    if pos < 0 {
        return -1;
    }
    pos - s.pending_read() as i64 + s.wbuf.len() as i64
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ftell(f: *mut FILE) -> c_long {
    unsafe { ftello(f) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rewind(f: *mut FILE) {
    if unsafe { fseeko(f, 0, 0) } == 0 {
        unsafe { clearerr(f) };
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fgetpos(f: *mut FILE, pos: *mut i64) -> c_int {
    let p = unsafe { ftello(f) };
    if p < 0 {
        return -1;
    }
    unsafe { *pos = p };
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fsetpos(f: *mut FILE, pos: *const i64) -> c_int {
    unsafe { fseeko(f, *pos, 0) }
}

// ---- errors and temporary files ------------------------------------------------------------------

#[unsafe(no_mangle)]
pub unsafe extern "C" fn perror(s: *const c_char) {
    let msg = unsafe { cstr(crate::string::strerror(errno())) };
    let s = unsafe { cstr(s) };
    if s.is_empty() {
        err_line(&[msg]);
    } else {
        err_line(&[s, b": ", msg]);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tmpfile() -> *mut FILE {
    let mut name = *b"/tmp/tmpfileXXXXXX\0";
    let fd = unsafe { crate::stdlib::mkstemp(name.as_mut_ptr() as *mut c_char) };
    if fd < 0 {
        return null_mut();
    }
    let f = from_fd(fd, O_RDWR);
    unsafe { (*f).tmp = Some(name[..name.len() - 1].to_vec()) };
    f
}

static TMPNAM: Global<[u8; 32]> = Global::new([0; 32]);

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tmpnam(buf: *mut c_char) -> *mut c_char {
    let mut r = [0u8; 8];
    rt::random_fill(&mut r);
    let s = alloc::format!("/tmp/tmp{:016x}\0", u64::from_le_bytes(r));
    let dst = if buf.is_null() { TMPNAM.get().as_mut_ptr() as *mut c_char } else { buf };
    unsafe { core::ptr::copy_nonoverlapping(s.as_ptr(), dst as *mut u8, s.len()) };
    dst
}

/// There is no command interpreter to run commands with.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn popen(_cmd: *const c_char, _mode: *const c_char) -> *mut FILE {
    set_errno(crate::ENOSYS);
    null_mut()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pclose(_f: *mut FILE) -> c_int {
    set_errno(abi::err::ECHILD as c_int);
    -1
}

/// For the formatting functions: write to a stream.
pub(crate) fn put_stream(f: *mut FILE, b: &[u8]) -> bool {
    stream(f).is_some_and(|s| s.put(b))
}

/// For `scanf`: the stream, if it is one.
pub(crate) fn stream_mut<'a>(f: *mut FILE) -> Option<&'a mut FILE> {
    stream(f)
}
