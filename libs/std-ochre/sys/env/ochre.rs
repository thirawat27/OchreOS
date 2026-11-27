//! Environment variables. Ochre passes none to a new process, so each
//! program starts with the same defaults as the C library's (HOME, PATH,
//! TMPDIR, USER, LOGNAME) and changes stay in the process.

pub use super::common::Env;

use crate::ffi::{OsStr, OsString};
use crate::io;
use crate::sync::Mutex;
use crate::sys::pal::{abi, call};

static VARS: Mutex<Option<Vec<(OsString, OsString)>>> = Mutex::new(None);

fn user_name() -> OsString {
    let uid = call(abi::sys::GETUID, 0, 0, 0);
    if uid == 0 { OsString::from("root") } else { OsString::from("user") }
}

fn with<R>(f: impl FnOnce(&mut Vec<(OsString, OsString)>) -> R) -> R {
    let mut g = VARS.lock().unwrap_or_else(|e| e.into_inner());
    let v = g.get_or_insert_with(|| {
        let user = user_name();
        vec![
            (OsString::from("HOME"), OsString::from("/home")),
            (OsString::from("PATH"), OsString::from("/sys/apps:/home/apps")),
            (OsString::from("TMPDIR"), OsString::from("/tmp")),
            (OsString::from("USER"), user.clone()),
            (OsString::from("LOGNAME"), user),
        ]
    });
    f(v)
}

pub fn env() -> Env {
    Env::new(with(|v| v.clone()))
}

pub fn getenv(k: &OsStr) -> Option<OsString> {
    with(|v| v.iter().find(|(n, _)| n == k).map(|(_, val)| val.clone()))
}

fn valid(k: &OsStr) -> bool {
    let b = k.as_encoded_bytes();
    !b.is_empty() && !b.contains(&b'=') && !b.contains(&0)
}

pub unsafe fn setenv(k: &OsStr, val: &OsStr) -> io::Result<()> {
    if !valid(k) || val.as_encoded_bytes().contains(&0) {
        return Err(io::const_error!(io::ErrorKind::InvalidInput, "invalid environment variable"));
    }
    with(|v| match v.iter_mut().find(|(n, _)| n == k) {
        Some(e) => e.1 = val.to_owned(),
        None => v.push((k.to_owned(), val.to_owned())),
    });
    Ok(())
}

pub unsafe fn unsetenv(k: &OsStr) -> io::Result<()> {
    if !valid(k) {
        return Err(io::const_error!(io::ErrorKind::InvalidInput, "invalid environment variable"));
    }
    with(|v| v.retain(|(n, _)| n != k));
    Ok(())
}
