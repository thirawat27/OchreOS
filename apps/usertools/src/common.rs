//! Shared by the user tools: reading a password without echo, messages.

use alloc::string::String;

use rt::abi::err;
use rt::{fs, pty};

#[allow(dead_code)]
/// Ask for a password on the terminal, with echo off (restored after).
/// `None` when standard input is not a terminal or input ended.
pub fn read_password(prompt: &str) -> Option<String> {
    let old = pty::mode(0).ok()?;
    pty::set_mode(0, old & !pty::ECHO).ok()?;
    rt::print!("{}", prompt);
    let mut line = alloc::vec::Vec::new();
    let mut b = [0u8; 256];
    let ok = loop {
        match fs::read_fd(0, &mut b) {
            Ok(0) => break false,
            Ok(n) => {
                line.extend_from_slice(&b[..n]);
                if line.ends_with(b"\n") || line.len() > rt::user::MAX_PASSWORD + 1 {
                    break true;
                }
            }
            // A signal (e.g. a resize) interrupted the read: keep reading.
            Err(e) if e == -err::EINTR => {}
            Err(_) => break false,
        }
    };
    let _ = pty::set_mode(0, old);
    rt::println!();
    if !ok {
        return None;
    }
    while line.last().is_some_and(|&c| c == b'\n' || c == b'\r') {
        line.pop();
    }
    String::from_utf8(line).ok()
}

/// Text for an error code.
pub fn why(e: isize) -> &'static str {
    err::name(e)
}

/// A user given as a number or an account name.
#[allow(dead_code)]
pub fn parse_user(s: &str) -> Option<u32> {
    if let Ok(n) = s.parse::<u32>() {
        return Some(n);
    }
    // Accounts have small ids: root, and the desktop's from 1000 up.
    core::iter::once(0).chain(1000..1100).find(|&u| rt::user::name_of(u).is_ok_and(|n| n == s))
}

/// `path` made absolute against the working directory.
#[allow(dead_code)]
pub fn absolute(path: &str) -> String {
    if path.starts_with('/') {
        return String::from(path);
    }
    let cwd = fs::getcwd().unwrap_or_default();
    alloc::format!("{}/{}", cwd.trim_end_matches('/'), path)
}
