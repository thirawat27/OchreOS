//! Shared test helpers: an in-memory block device, a deterministic PRNG and
//! wrappers around the e2fsprogs tools (mkfs.ext4, e2fsck, debugfs, dumpe2fs).
//! The tools run through `hostcmd`, so on Windows they run in WSL; every path
//! handed to them goes through [`hp`].
#![allow(dead_code)]

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::process::Command;

use ext4::BlockDev;

pub const MB: usize = 1 << 20;

/// A `Vec<u8>`-backed block device.
pub struct MemDev {
    pub data: RefCell<Vec<u8>>,
    pub writes: Cell<u64>,
    pub flushes: Cell<u64>,
}

impl MemDev {
    pub fn from_vec(v: Vec<u8>) -> Self {
        assert_eq!(v.len() % 512, 0);
        MemDev { data: RefCell::new(v), writes: Cell::new(0), flushes: Cell::new(0) }
    }
    pub fn load(p: &Path) -> Self {
        Self::from_vec(std::fs::read(p).unwrap())
    }
    pub fn save(&self, p: &Path) {
        std::fs::write(p, &*self.data.borrow()).unwrap();
    }
}

impl BlockDev for MemDev {
    fn read(&self, lba: u64, buf: &mut [u8]) -> Result<(), ()> {
        assert_eq!(buf.len() % 512, 0, "unaligned read");
        let d = self.data.borrow();
        let start = lba as usize * 512;
        let end = start.checked_add(buf.len()).ok_or(())?;
        if end > d.len() {
            return Err(());
        }
        buf.copy_from_slice(&d[start..end]);
        Ok(())
    }
    fn write(&self, lba: u64, buf: &[u8]) -> Result<(), ()> {
        assert_eq!(buf.len() % 512, 0, "unaligned write");
        let mut d = self.data.borrow_mut();
        let start = lba as usize * 512;
        let end = start.checked_add(buf.len()).ok_or(())?;
        if end > d.len() {
            return Err(());
        }
        d[start..end].copy_from_slice(buf);
        self.writes.set(self.writes.get() + 1);
        Ok(())
    }
    fn sectors(&self) -> u64 {
        (self.data.borrow().len() / 512) as u64
    }
    fn flush(&self) -> Result<(), ()> {
        self.flushes.set(self.flushes.get() + 1);
        Ok(())
    }
}

/// xorshift64* PRNG.
pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    pub fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    pub fn bytes(&mut self, n: usize) -> Vec<u8> {
        (0..n).map(|_| self.next() as u8).collect()
    }
}

/// An e2fsprogs tool (in WSL on Windows).
pub fn tool(name: &str) -> Command {
    hostcmd::command(name)
}

/// A path as the tools see it.
pub fn hp(p: &Path) -> String {
    hostcmd::path(p)
}

pub fn have_e2fsprogs() -> bool {
    let ok = ["mkfs.ext4", "e2fsck", "debugfs", "dumpe2fs"].iter().all(|t| hostcmd::available(t));
    if !ok {
        eprintln!("e2fsprogs not installed; skipping");
    }
    ok
}

/// `e2fsck <args> img`: (exit code, stdout + stderr).
pub fn e2fsck(img: &Path, args: &str) -> (i32, String) {
    let out = tool("e2fsck").arg(args).arg(hp(img)).output().unwrap();
    (out.status.code().unwrap_or(-1), format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)))
}

/// Run a file of debugfs commands read-write; panics if debugfs fails.
pub fn debugfs_script(img: &Path, script: &Path) {
    let out = tool("debugfs").arg("-w").arg("-f").arg(hp(script)).arg(hp(img)).output().unwrap();
    assert!(out.status.success(), "debugfs failed: {}", String::from_utf8_lossy(&out.stderr));
}

/// A symbolic link `link` -> `target` in a staging folder (made by the Linux
/// tools on Windows, where the staging folder is read through WSL).
pub fn symlink(target: &str, link: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
    #[cfg(not(unix))]
    {
        let out = tool("ln").arg("-s").arg(target).arg(hp(link)).output().unwrap();
        assert!(out.status.success(), "ln -s failed: {}", String::from_utf8_lossy(&out.stderr));
    }
}

pub struct TempDir(pub PathBuf);

impl TempDir {
    pub fn new(name: &str) -> Self {
        let p = std::env::temp_dir().join(format!("ext4-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        TempDir(p)
    }
    pub fn path(&self, f: &str) -> PathBuf {
        self.0.join(f)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        if std::env::var_os("EXT4_TEST_KEEP").is_none() {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

/// Create an ext4 image of `mb` MiB with mkfs.ext4 (fixed UUID/hash seed so
/// runs are reproducible), optionally populated from `staging`. The block
/// size is 4 KiB unless `extra` asks for another (`-b`): mke2fs would
/// otherwise pick it from the host's mke2fs.conf, which gives small volumes
/// 1 KiB blocks on some distributions.
pub fn mkfs(img: &Path, mb: usize, extra: &[&str], staging: Option<&Path>) {
    let _ = std::fs::remove_file(img);
    let f = std::fs::File::create(img).unwrap();
    f.set_len((mb * MB) as u64).unwrap();
    drop(f);
    let mut c = tool("mkfs.ext4");
    hostcmd::env(&mut c, "E2FSPROGS_FAKE_TIME", "1700000000");
    c.args(["-q", "-F", "-L", "TEST", "-U", "6c6f6f70-1234-4321-8888-0123456789ab", "-E", "hash_seed=6c6f6f70-1234-4321-8888-0123456789ab"]).args(extra);
    if !extra.contains(&"-b") {
        c.args(["-b", "4096"]);
    }
    if let Some(s) = staging {
        c.arg("-d").arg(hp(s));
    }
    let out = c.arg(hp(img)).output().unwrap();
    assert!(out.status.success(), "mkfs.ext4 failed: {}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
}

/// Run `e2fsck -fn` and require a clean result (exit code 0).
pub fn fsck_clean(img: &Path) {
    let (code, text) = e2fsck(img, "-fn");
    assert_eq!(code, 0, "e2fsck -fn reported problems:\n{text}");
}

/// Output of a debugfs request (read-only).
pub fn debugfs(img: &Path, req: &str) -> Vec<u8> {
    let out = tool("debugfs").arg("-R").arg(req).arg(hp(img)).output().unwrap();
    assert!(out.status.success(), "debugfs {req} failed: {}", String::from_utf8_lossy(&out.stderr));
    out.stdout
}

/// File contents as seen by debugfs.
pub fn debugfs_cat(img: &Path, path: &str) -> Vec<u8> {
    debugfs(img, &format!("cat \"{path}\""))
}

pub fn clock() -> u64 {
    1_750_000_000
}
