//! The Rust half of DOOM's C library: memory allocation and the OS calls the
//! C code in `libc/libc.c` builds stdio on.

use alloc::alloc::{Layout, alloc, dealloc, realloc as rrealloc};
use alloc::string::String;
use core::ffi::{c_char, c_int, c_long};

use abi::open;
use rt::sys::{self, call1, call2, call3, call4};

// ---- malloc ----------------------------------------------------------------------
//
// Each block carries a 16-byte header holding its size, so free() can hand
// the right layout back to the Rust allocator.

const HDR: usize = 16;

fn layout(total: usize) -> Layout {
    Layout::from_size_align(total, 16).unwrap()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn malloc(n: usize) -> *mut u8 {
    let total = n.max(1) + HDR;
    let p = unsafe { alloc(layout(total)) };
    if p.is_null() {
        return p;
    }
    unsafe {
        (p as *mut usize).write(total);
        p.add(HDR)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn free(p: *mut u8) {
    if p.is_null() {
        return;
    }
    unsafe {
        let base = p.sub(HDR);
        let total = (base as *const usize).read();
        dealloc(base, layout(total));
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn calloc(n: usize, size: usize) -> *mut u8 {
    let Some(len) = n.checked_mul(size) else { return core::ptr::null_mut() };
    let p = unsafe { malloc(len) };
    if !p.is_null() {
        unsafe { core::ptr::write_bytes(p, 0, len) };
    }
    p
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn realloc(p: *mut u8, n: usize) -> *mut u8 {
    if p.is_null() {
        return unsafe { malloc(n) };
    }
    if n == 0 {
        unsafe { free(p) };
        return core::ptr::null_mut();
    }
    unsafe {
        let base = p.sub(HDR);
        let total = (base as *const usize).read();
        let new_total = n + HDR;
        let q = rrealloc(base, layout(total), new_total);
        if q.is_null() {
            return q;
        }
        (q as *mut usize).write(new_total);
        q.add(HDR)
    }
}

// ---- paths -------------------------------------------------------------------------

/// Where DOOM keeps its config and savegames (relative paths land here).
pub static mut DATA_DIR: &str = "/home/.doom";

unsafe fn c_path(p: *const c_char, len: usize) -> String {
    let bytes = unsafe { core::slice::from_raw_parts(p as *const u8, len) };
    let s = String::from_utf8_lossy(bytes).into_owned();
    if s.starts_with('/') {
        return s;
    }
    let rel = s.trim_start_matches("./");
    let rel = if rel == "." { "" } else { rel };
    let dir = unsafe { DATA_DIR };
    if rel.is_empty() { String::from(dir) } else { alloc::format!("{}/{}", dir, rel) }
}

// ---- files -------------------------------------------------------------------------

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ochre_open(path: *const c_char, len: usize, flags: c_int) -> c_long {
    let p = unsafe { c_path(path, len) };
    let mut f = 0;
    if flags & 1 != 0 {
        f |= open::READ;
    }
    if flags & 2 != 0 {
        f |= open::WRITE;
    }
    if flags & 4 != 0 {
        f |= open::CREATE;
    }
    if flags & 8 != 0 {
        f |= open::TRUNCATE;
    }
    if flags & 16 != 0 {
        f |= open::APPEND;
    }
    call3(sys::OPEN, p.as_ptr() as usize, p.len(), f) as c_long
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ochre_read(fd: c_long, buf: *mut u8, n: usize) -> c_long {
    call3(sys::READ, fd as usize, buf as usize, n) as c_long
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ochre_write(fd: c_long, buf: *const u8, n: usize) -> c_long {
    call3(sys::WRITE, fd as usize, buf as usize, n) as c_long
}

#[unsafe(no_mangle)]
pub extern "C" fn ochre_seek(fd: c_long, off: c_long, whence: c_int) -> c_long {
    call3(sys::SEEK, fd as usize, off as usize, whence as usize) as c_long
}

#[unsafe(no_mangle)]
pub extern "C" fn ochre_close(fd: c_long) {
    call1(sys::CLOSE, fd as usize);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ochre_mkdir(path: *const c_char, len: usize) -> c_long {
    let p = unsafe { c_path(path, len) };
    call2(sys::MKDIR, p.as_ptr() as usize, p.len()) as c_long
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ochre_remove(path: *const c_char, len: usize) -> c_long {
    let p = unsafe { c_path(path, len) };
    call2(sys::UNLINK, p.as_ptr() as usize, p.len()) as c_long
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ochre_rename(from: *const c_char, flen: usize, to: *const c_char, tlen: usize) -> c_long {
    let a = unsafe { c_path(from, flen) };
    let b = unsafe { c_path(to, tlen) };
    call4(sys::RENAME, a.as_ptr() as usize, a.len(), b.as_ptr() as usize, b.len()) as c_long
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ochre_is_dir(path: *const c_char, len: usize) -> c_long {
    let p = unsafe { c_path(path, len) };
    rt::fs::stat(&p).map(|s| (s.is_dir != 0) as c_long).unwrap_or(0)
}

#[unsafe(no_mangle)]
pub extern "C" fn ochre_time_ms() -> u64 {
    rt::time::now_ms()
}

// ---- console -------------------------------------------------------------------------

/// The last lines DOOM wrote to stderr, shown if it exits with an error.
pub static mut STDERR_TAIL: String = String::new();

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ochre_console(stream: c_int, s: *const u8, n: usize) {
    let bytes = unsafe { core::slice::from_raw_parts(s, n) };
    let line = String::from_utf8_lossy(bytes);
    rt::log(&alloc::format!("doom: {}", line));
    if stream == 2 {
        let tail = unsafe { &mut *core::ptr::addr_of_mut!(STDERR_TAIL) };
        tail.push_str(&line);
        tail.push('\n');
        if tail.len() > 2048 {
            let cut = tail.len() - 2048;
            let cut = (cut..tail.len()).find(|&i| tail.is_char_boundary(i)).unwrap_or(tail.len());
            tail.drain(..cut);
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn ochre_exit(code: c_int) -> ! {
    crate::on_exit(code)
}
