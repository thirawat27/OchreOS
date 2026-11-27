//! `dirent.h` (POSIX): reading directories. `d_type` is `DT_DIR` or
//! `DT_REG` (links show as what Ochre's directory listing reports).

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::ffi::{c_char, c_int, c_long};
use core::ptr::null_mut;

use crate::unistd::{O_DIRECTORY, O_RDONLY, close, open_mode};
use crate::{EBADF, set_errno};
use rt::sys::{self, call3};

#[repr(C)]
pub struct dirent {
    d_ino: u64,
    d_off: i64,
    d_reclen: u16,
    d_type: u8,
    d_name: [c_char; 256],
}

pub struct DIR {
    fd: c_int,
    batch: Vec<abi::DirEntry>,
    next: usize,
    pos: c_long,
    ent: dirent,
}

const DT_DIR: u8 = 4;
const DT_REG: u8 = 8;

#[unsafe(no_mangle)]
pub unsafe extern "C" fn opendir(p: *const c_char) -> *mut DIR {
    let fd = unsafe { open_mode(p, O_RDONLY | O_DIRECTORY, 0) };
    if fd < 0 {
        return null_mut();
    }
    unsafe { fdopendir(fd) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fdopendir(fd: c_int) -> *mut DIR {
    if fd < 0 {
        set_errno(EBADF);
        return null_mut();
    }
    let ent = dirent { d_ino: 0, d_off: 0, d_reclen: size_of::<dirent>() as u16, d_type: 0, d_name: [0; 256] };
    Box::into_raw(Box::new(DIR { fd, batch: Vec::new(), next: 0, pos: 0, ent }))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn readdir(d: *mut DIR) -> *mut dirent {
    if d.is_null() {
        set_errno(EBADF);
        return null_mut();
    }
    let d = unsafe { &mut *d };
    if d.next >= d.batch.len() {
        d.batch = alloc::vec![abi::DirEntry::default(); 32];
        let n = crate::sysret(call3(sys::READDIR, d.fd as usize, d.batch.as_mut_ptr() as usize, d.batch.len()));
        if n <= 0 {
            // End of the directory (errno untouched) or an error (errno set).
            d.batch.clear();
            return null_mut();
        }
        d.batch.truncate(n as usize);
        d.next = 0;
    }
    let e = &d.batch[d.next];
    d.next += 1;
    d.pos += 1;
    let name = e.name();
    let n = name.len().min(255);
    for (dst, &b) in d.ent.d_name.iter_mut().zip(&name.as_bytes()[..n]) {
        *dst = b as c_char;
    }
    d.ent.d_name[n] = 0;
    d.ent.d_type = if e.is_dir != 0 { DT_DIR } else { DT_REG };
    d.ent.d_off = d.pos;
    d.ent.d_ino = d.pos as u64;
    &mut d.ent
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn closedir(d: *mut DIR) -> c_int {
    if d.is_null() {
        set_errno(EBADF);
        return -1;
    }
    let d = unsafe { Box::from_raw(d) };
    close(d.fd)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rewinddir(d: *mut DIR) {
    if d.is_null() {
        return;
    }
    let d = unsafe { &mut *d };
    crate::unistd::lseek(d.fd, 0, 0);
    d.batch.clear();
    d.next = 0;
    d.pos = 0;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn telldir(d: *mut DIR) -> c_long {
    if d.is_null() { -1 } else { unsafe { (*d).pos } }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dirfd(d: *mut DIR) -> c_int {
    if d.is_null() {
        set_errno(EBADF);
        return -1;
    }
    unsafe { (*d).fd }
}
