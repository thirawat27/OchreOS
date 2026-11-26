//! Users and permissions: who a program runs as, changing file permissions,
//! becoming root with a password (`sudo`), and passwords.

use alloc::string::String;

use crate::sys::{call1, call2, call3, call4, check};
use abi::sys;

pub use abi::user::{DEFAULT_GID, DEFAULT_UID, KEEP, MAX_PASSWORD, ROOT};

pub fn uid() -> u32 {
    call1(sys::GETUID, 0) as u32
}

pub fn gid() -> u32 {
    call1(sys::GETGID, 0) as u32
}

/// Run as `uid` from now on (root only, or to the current uid).
pub fn set_uid(uid: u32) -> Result<(), isize> {
    check(call1(sys::SETUID, uid as usize)).map(|_| ())
}

pub fn set_gid(gid: u32) -> Result<(), isize> {
    check(call1(sys::SETGID, gid as usize)).map(|_| ())
}

/// Set permission bits (owner or root).
pub fn chmod(path: &str, mode: u16) -> Result<(), isize> {
    check(call3(sys::CHMOD, path.as_ptr() as usize, path.len(), mode as usize)).map(|_| ())
}

/// Give a file to another owner/group (root only); `KEEP` leaves one as is.
pub fn chown(path: &str, uid: u32, gid: u32) -> Result<(), isize> {
    check(call4(sys::CHOWN, path.as_ptr() as usize, path.len(), uid as usize, gid as usize)).map(|_| ())
}

/// Become root, given the caller's own password (an administrator's).
pub fn elevate(password: &str) -> Result<(), isize> {
    check(call2(sys::ELEVATE, password.as_ptr() as usize, password.len())).map(|_| ())
}

/// Change the caller's password (`old` empty when none is set; `new`
/// empty removes it).
pub fn change_password(old: &str, new: &str) -> Result<(), isize> {
    check(call4(sys::PASSWD, old.as_ptr() as usize, old.len(), new.as_ptr() as usize, new.len())).map(|_| ())
}

/// Account name of `uid`.
pub fn name_of(uid: u32) -> Result<String, isize> {
    let mut buf = [0u8; 64];
    let n = check(call3(sys::USER_NAME, uid as usize, buf.as_mut_ptr() as usize, buf.len()))?;
    Ok(String::from_utf8_lossy(&buf[..n]).into_owned())
}

/// `rwxr-xr-x`-style text of permission bits (with `d` for directories).
pub fn mode_string(mode: u16, dir: bool) -> String {
    let mut s = String::from(if dir { "d" } else { "-" });
    for shift in [6, 3, 0] {
        let b = (mode >> shift) & 7;
        s.push(if b & 4 != 0 { 'r' } else { '-' });
        s.push(if b & 2 != 0 { 'w' } else { '-' });
        let x = b & 1 != 0;
        // Sticky bit in the others' execute position.
        s.push(match (shift, mode & 0o1000 != 0, x) {
            (0, true, true) => 't',
            (0, true, false) => 'T',
            (_, _, true) => 'x',
            _ => '-',
        });
    }
    s
}
