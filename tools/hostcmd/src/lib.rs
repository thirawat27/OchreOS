//! Running the Linux tools the build and the host tests need (mtools,
//! e2fsprogs, xorriso, a C compiler for Limine, `sh`).
//!
//! On Linux and macOS a tool runs directly. Windows has none of them, so
//! there a tool runs inside WSL: [`command`] returns `wsl.exe -e <tool>` and
//! every path handed to the tool must go through [`path`], which turns
//! `D:\OchreOS\build\x.img` into `/mnt/d/OchreOS/build/x.img`. Environment
//! variables set with [`env`] are forwarded into WSL (`WSLENV`).
//!
//! Only these tools go through WSL. Cargo, QEMU and Python run natively on
//! every host.

use std::ffi::OsStr;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::OnceLock;

/// PATH for tools started in WSL.
const WSL_PATH: &str = "PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

/// Whether Linux tools are reached through WSL (true on Windows).
pub fn via_wsl() -> bool {
    cfg!(windows)
}

/// A command running the Linux tool `name` (a program name or a path that
/// was translated with [`path`]).
pub fn command(name: &str) -> Command {
    if via_wsl() {
        // `wsl -e` searches a PATH without the sbin folders, where mkfs.ext4,
        // debugfs and e2fsck live: start the tool through env with a full one.
        let mut c = Command::new("wsl.exe");
        c.args(["-e", "/usr/bin/env", WSL_PATH, name]);
        c
    } else {
        Command::new(name)
    }
}

/// `p` as the tool sees it: unchanged on Unix, the `/mnt/<drive>/...` form
/// under WSL.
pub fn path(p: &Path) -> String {
    let s = p.to_string_lossy();
    if via_wsl() { windows_to_wsl(&s) } else { s.into_owned() }
}

/// Translate a Windows path to its WSL mount path (`C:\a\b` -> `/mnt/c/a/b`).
/// Relative paths only get their separators changed.
pub fn windows_to_wsl(s: &str) -> String {
    let s = s.strip_prefix(r"\\?\").unwrap_or(s);
    let b = s.as_bytes();
    if b.len() >= 2 && b[1] == b':' && b[0].is_ascii_alphabetic() {
        let rest = s[2..].replace('\\', "/");
        let rest = rest.trim_end_matches('/');
        format!("/mnt/{}{}", (b[0] as char).to_ascii_lowercase(), if rest.is_empty() { "/" } else { rest })
    } else {
        s.replace('\\', "/")
    }
}

/// Set an environment variable for the tool (also forwarded into WSL).
pub fn env(c: &mut Command, key: &str, value: impl AsRef<OsStr>) {
    c.env(key, value);
    if via_wsl() {
        let prev = c.get_envs().find(|(k, _)| *k == "WSLENV").and_then(|(_, v)| v.map(|v| v.to_string_lossy().into_owned()));
        let list = match prev.or_else(|| std::env::var("WSLENV").ok()).filter(|p| !p.is_empty()) {
            Some(p) => format!("{p}:{key}"),
            None => key.to_string(),
        };
        c.env("WSLENV", list);
    }
}

/// Whether the tool exists on this host (inside WSL on Windows).
pub fn available(name: &str) -> bool {
    let probe = format!("command -v {name} >/dev/null 2>&1");
    let mut c = command("sh");
    c.args(["-c", &probe]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    c.status().is_ok_and(|s| s.success())
}

/// Whether WSL itself can run commands (always true off Windows). Checked
/// once per process.
pub fn wsl_ready() -> bool {
    static READY: OnceLock<bool> = OnceLock::new();
    *READY.get_or_init(|| !via_wsl() || command("true").stdin(Stdio::null()).status().is_ok_and(|s| s.success()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drive_paths() {
        assert_eq!(windows_to_wsl(r"D:\OchreOS\build\x.img"), "/mnt/d/OchreOS/build/x.img");
        assert_eq!(windows_to_wsl(r"c:\Users\a b\t"), "/mnt/c/Users/a b/t");
        assert_eq!(windows_to_wsl(r"\\?\C:\x\y"), "/mnt/c/x/y");
        assert_eq!(windows_to_wsl(r"E:\"), "/mnt/e/");
        assert_eq!(windows_to_wsl("D:/mixed/sep"), "/mnt/d/mixed/sep");
    }

    #[test]
    fn relative_and_unix_paths() {
        assert_eq!(windows_to_wsl(r"build\a.img"), "build/a.img");
        assert_eq!(windows_to_wsl("/already/unix"), "/already/unix");
        assert_eq!(windows_to_wsl(""), "");
    }

    #[test]
    fn wslenv_accumulates() {
        let mut c = Command::new("x");
        env(&mut c, "A", "1");
        env(&mut c, "B", "2");
        if via_wsl() {
            let w = c.get_envs().find(|(k, _)| *k == "WSLENV").and_then(|(_, v)| v).unwrap().to_string_lossy().into_owned();
            assert!(w.ends_with("A:B"), "{w}");
        }
    }
}
