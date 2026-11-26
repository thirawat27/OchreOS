//! Shared test helpers: an in-memory block device, a deterministic PRNG, a
//! temporary folder and wrappers around mtools and fsck.fat. The tools run
//! through `hostcmd` (in WSL on Windows).
#![allow(dead_code)]

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::process::Output;

use fat::BlockDev;

/// A `Vec<u8>`-backed block device that counts device calls.
pub struct MemDev {
    pub data: RefCell<Vec<u8>>,
    pub reads: Cell<u64>,
    pub writes: Cell<u64>,
    pub sectors_read: Cell<u64>,
}

impl MemDev {
    pub fn new(bytes: usize) -> Self {
        Self::from_vec(vec![0; bytes])
    }
    pub fn from_vec(v: Vec<u8>) -> Self {
        assert_eq!(v.len() % 512, 0);
        MemDev { data: RefCell::new(v), reads: Cell::new(0), writes: Cell::new(0), sectors_read: Cell::new(0) }
    }
    pub fn into_vec(self) -> Vec<u8> {
        self.data.into_inner()
    }
    pub fn reset_counters(&self) {
        self.reads.set(0);
        self.writes.set(0);
        self.sectors_read.set(0);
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
        self.reads.set(self.reads.get() + 1);
        self.sectors_read.set(self.sectors_read.get() + buf.len() as u64 / 512);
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
        self.data.borrow().len() as u64 / 512
    }
}

/// xorshift64* PRNG.
pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    pub fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    pub fn bytes(&mut self, n: usize) -> Vec<u8> {
        (0..n).map(|_| self.next() as u8).collect()
    }
}

pub const MB: usize = 1024 * 1024;

/// A temporary folder, removed when dropped.
pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new(name: &str) -> Self {
        let p = std::env::temp_dir().join(format!("fat-test-{}-{name}", std::process::id()));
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
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Whether all the mtools in `tools` are installed (prints why not).
pub fn have_mtools(tools: &[&str]) -> bool {
    let ok = tools.iter().all(|t| hostcmd::available(t));
    if !ok {
        eprintln!("mtools not installed; skipping");
    }
    ok
}

/// Run an mtools command on `img`; panics if it fails.
pub fn mt(tool: &str, img: &Path, args: &[&str]) -> Output {
    let mut c = hostcmd::command(tool);
    for (k, v) in [("MTOOLS_SKIP_CHECK", "1"), ("LC_ALL", "C.UTF-8"), ("MTOOLSRC", "/dev/null")] {
        hostcmd::env(&mut c, k, v);
    }
    let out = c.arg("-i").arg(hostcmd::path(img)).args(args).output().unwrap();
    assert!(out.status.success(), "{tool} {args:?} failed: {}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    out
}

/// Copy `data` into the image as `path` with mcopy.
pub fn mput(img: &Path, tmp: &TempDir, path: &str, data: &[u8]) {
    let src = tmp.path("mput.in");
    std::fs::write(&src, data).unwrap();
    mt("mcopy", img, &["-o", &hostcmd::path(&src), path]);
}

/// Copy a file out of the image with mcopy and return its contents.
pub fn mget(img: &Path, tmp: &TempDir, path: &str) -> Vec<u8> {
    let dst = tmp.path("mget.out");
    let _ = std::fs::remove_file(&dst);
    mt("mcopy", img, &["-n", "-o", path, &hostcmd::path(&dst)]);
    std::fs::read(&dst).unwrap()
}

/// `fsck.fat -n`: None if fsck.fat is not installed, else whether it found
/// nothing to complain about, and its output.
pub fn fsck(img: &Path) -> Option<(bool, String)> {
    if !hostcmd::available("fsck.fat") {
        return None;
    }
    let out = hostcmd::command("fsck.fat").arg("-n").arg(hostcmd::path(img)).output().ok()?;
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    // Apart from the banner and the summary line, any output is a finding.
    let findings = text.lines().filter(|l| !l.starts_with("fsck.fat ") && !l.contains(" files, ") && !l.trim().is_empty()).count();
    Some((out.status.success() && findings == 0, text))
}
