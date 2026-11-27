//! ext4 volumes in the VFS. Partitions are probed by the superblock magic
//! (0xEF53 at byte 1080); the volume labelled "OCHRE HOME" (or the first
//! ext4 volume on a fixed disk) becomes `/home`, removable ones `/usb`.
//! The format logic lives in `libs/ext4`; this module adapts it to the
//! `Inode` / `FileSystem` traits. Metadata goes through the jbd2 journal on
//! every sync (the VFS flusher syncs every few seconds).
//!
//! Consistency checks ([`ext4::check_device`]):
//!
//! * At mount, before anything uses the volume, when the superblock records
//!   errors (set by Linux, or by us when an operation ran into damaged
//!   metadata), after a journal replay, when a checksum mismatch would make
//!   the volume read-only, or when it cannot be mounted at all: a read-only
//!   check, then a repair if that finds problems. The results go to the
//!   kernel log and to [`super::fat::STARTUP_REPORT`].
//! * DISK_CHECK (the Repair & Recovery app) on the mounted volume. The volume
//!   lock is held for the whole check, so no other operation on the volume
//!   runs meanwhile: pending changes are flushed, the checker reads (and
//!   repairs) the device through its own private overlay, and after a repair
//!   the volume is mounted again internally (a fresh [`Ext4Fs`] replaces the
//!   old one, whose caches are stale). This is safe because the VFS above
//!   holds nothing but (inode number, generation) handles: open files keep
//!   working, and files the repair removed report "not found".

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::any::Any;
use core::sync::atomic::{AtomicBool, Ordering};

use super::{FileSystem, FsResult, Inode, dirent};
use crate::drivers::block::BlockDevice;
use crate::sched::Mutex;
use crate::sync::SpinLock;
use abi::{DirEntry, Stat, err};
use ext4::{CheckOptions, Ext4Fs, Node, Report};

struct Dev(Arc<dyn BlockDevice>);

impl ext4::BlockDev for Dev {
    fn read(&self, lba: u64, buf: &mut [u8]) -> Result<(), ()> {
        self.0.read(lba, buf)
    }
    fn write(&self, lba: u64, buf: &[u8]) -> Result<(), ()> {
        self.0.write(lba, buf)
    }
    fn sectors(&self) -> u64 {
        self.0.sectors()
    }
    fn flush(&self) -> Result<(), ()> {
        self.0.flush()
    }
}

pub struct Ext4Volume {
    fs: Mutex<Ext4Fs<Dev>>,
    pub label: String,
    pub dev_name: String,
    part: Arc<dyn BlockDevice>,
    dirty: AtomicBool,
}

/// Mounted ext4 volumes by mount path (for DISK_CHECK).
static VOLUMES: SpinLock<Vec<(String, Arc<Ext4Volume>)>> = SpinLock::named("ext4-volumes", Vec::new());

fn map_err(e: ext4::Error) -> isize {
    match e {
        ext4::Error::Io => -err::EIO,
        ext4::Error::NotFound => -err::ENOENT,
        ext4::Error::Exists => -err::EEXIST,
        ext4::Error::NotDir => -err::ENOTDIR,
        ext4::Error::IsDir => -err::EISDIR,
        ext4::Error::NotEmpty => -err::ENOTEMPTY,
        ext4::Error::NoSpace => -err::ENOSPC,
        ext4::Error::InvalidName => -err::EINVAL,
        ext4::Error::Corrupt => -err::EIO,
        ext4::Error::Unsupported => -err::ENOSYS,
        ext4::Error::ReadOnly => -err::EROFS,
    }
}

pub struct Ext4Inode {
    vol: Arc<Ext4Volume>,
    node: Node,
}

impl Ext4Inode {
    fn child(&self, node: Node) -> Arc<dyn Inode> {
        Arc::new(Ext4Inode { vol: self.vol.clone(), node })
    }
    fn dirty(&self) {
        self.vol.dirty.store(true, Ordering::Relaxed);
    }
}

impl Inode for Ext4Inode {
    fn stat(&self) -> Stat {
        match self.vol.op(|fs| fs.meta(self.node)) {
            Ok(m) => Stat {
                size: m.size,
                mtime: m.mtime.max(0) as u64,
                is_dir: m.is_dir as u8,
                read_only: m.read_only as u8,
                is_link: (m.kind == ext4::FileKind::Symlink) as u8,
                uid: m.uid,
                gid: m.gid,
                mode: m.mode & 0o7777,
                ..Default::default()
            },
            Err(_) => Stat::default(),
        }
    }
    fn read_at(&self, off: u64, buf: &mut [u8]) -> FsResult<usize> {
        // Reads may update atime (relatime).
        self.dirty();
        self.vol.op(|fs| fs.read(self.node, off, buf)).map_err(map_err)
    }
    fn write_at(&self, off: u64, buf: &[u8]) -> FsResult<usize> {
        self.dirty();
        self.vol.op(|fs| fs.write(self.node, off, buf)).map_err(map_err)
    }
    fn truncate(&self, size: u64) -> FsResult<()> {
        self.dirty();
        self.vol.op(|fs| fs.truncate(self.node, size)).map_err(map_err)
    }
    fn lookup(&self, name: &str) -> FsResult<Arc<dyn Inode>> {
        let n = self.vol.op(|fs| fs.lookup(self.node, name)).map_err(map_err)?;
        Ok(self.child(n))
    }
    fn readdir(&self) -> FsResult<Vec<DirEntry>> {
        let node = self.node;
        let v = self
            .vol
            .op(|fs| {
                let mut v = fs.readdir(node)?;
                // lost+found is only shown while the disk check has put something there.
                if node.is_root() {
                    v.retain(|e| e.name != "lost+found" || fs.readdir(e.node).is_ok_and(|l| !l.is_empty()));
                }
                Ok(v)
            })
            .map_err(map_err)?;
        Ok(v.iter().map(|e| dirent(&e.name, if e.meta.is_dir { 0 } else { e.meta.size }, e.meta.is_dir, e.meta.mtime.max(0) as u64)).collect())
    }
    fn create(&self, name: &str, dir: bool, owner: Option<super::Owner>) -> FsResult<Arc<dyn Inode>> {
        self.dirty();
        let o = owner.map(|o| ext4::Owner { uid: o.uid, gid: o.gid, perm: o.perm });
        let n = self.vol.op(|fs| fs.create_as(self.node, name, dir, o)).map_err(map_err)?;
        Ok(self.child(n))
    }
    fn set_attr(&self, perm: Option<u16>, owner: Option<(u32, u32)>) -> FsResult<()> {
        if perm.is_some_and(|p| p & !0o7777 != 0) {
            return Err(-err::EINVAL);
        }
        self.dirty();
        self.vol.op(|fs| fs.set_attr(self.node, perm, owner)).map_err(map_err)
    }
    fn readlink(&self) -> FsResult<String> {
        self.vol.op(|fs| fs.read_link(self.node)).map_err(map_err)
    }
    fn symlink(&self, name: &str, target: &str, owner: Option<(u32, u32)>) -> FsResult<Arc<dyn Inode>> {
        self.dirty();
        let n = self.vol.op(|fs| fs.symlink_as(self.node, name, target, owner)).map_err(map_err)?;
        Ok(self.child(n))
    }
    fn unlink(&self, name: &str) -> FsResult<()> {
        self.dirty();
        self.vol.op(|fs| fs.remove(self.node, name)).map_err(map_err)
    }
    fn rename(&self, old: &str, new_dir: &Arc<dyn Inode>, new: &str) -> FsResult<()> {
        let target = new_dir.as_any().downcast_ref::<Ext4Inode>().ok_or(-err::EXDEV)?;
        if !Arc::ptr_eq(&target.vol, &self.vol) {
            return Err(-err::EXDEV);
        }
        self.dirty();
        self.vol.op(|fs| fs.rename(self.node, old, target.node, new)).map_err(map_err)
    }
    fn sync(&self) -> FsResult<()> {
        self.vol.sync()
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

impl Ext4Volume {
    /// Run an operation. Damaged metadata found on the way is recorded in
    /// the superblock, so the volume is checked at the next mount.
    fn op<T>(&self, f: impl FnOnce(&mut Ext4Fs<Dev>) -> Result<T, ext4::Error>) -> Result<T, ext4::Error> {
        let mut fs = self.fs.lock();
        let r = f(&mut fs);
        if matches!(r, Err(ext4::Error::Corrupt)) && !fs.read_only() && !fs.has_errors() {
            klog!("ext4: {}: damaged metadata found; the volume will be checked at the next start", self.dev_name);
            fs.mark_errors();
            self.dirty.store(true, Ordering::Release);
        }
        r
    }

    fn sync(&self) -> FsResult<()> {
        if self.dirty.swap(false, Ordering::AcqRel) {
            self.fs.lock().flush().map_err(map_err)?;
        }
        Ok(())
    }

    fn name(&self, mount: &str) -> String {
        format!("{} ({} '{}')", mount, self.dev_name, self.label)
    }

    /// Check (and with `repair`, repair) the mounted volume; see the module
    /// documentation.
    fn check(&self, repair: bool) -> Result<Report, ext4::Error> {
        let mut fs = self.fs.lock();
        self.dirty.store(false, Ordering::Release);
        fs.flush()?;
        let (r, _) = ext4::check_device(Dev(self.part.clone()), &CheckOptions { repair, clock })?;
        if repair && r.fixed() > 0 {
            match mount_fs(&self.part) {
                Ok(n) => *fs = n,
                Err(e) => {
                    klog!("ext4: {}: cannot mount again after the repair: {}", self.dev_name, e);
                    fs.set_read_only("the volume could not be mounted again after a repair");
                }
            }
        }
        Ok(r)
    }
}

/// DISK_CHECK on an ext4 volume: `None` if `path` is not on a mounted ext4
/// volume, otherwise the report text (a `volume` line, then
/// [`Report::to_text`]).
pub fn check_mounted(path: &str, repair: bool) -> Option<FsResult<String>> {
    let mounted: Vec<String> = super::mounts().into_iter().filter(|m| m.2 == "ext4").map(|m| m.0).collect();
    let (mount, vol) = {
        let v = VOLUMES.lock();
        v.iter()
            .filter(|(m, _)| mounted.contains(m))
            .filter(|(m, _)| path == m || (path.starts_with(m.as_str()) && path.as_bytes().get(m.len()) == Some(&b'/')))
            .max_by_key(|(m, _)| m.len())
            .map(|(m, v)| (m.clone(), v.clone()))?
    };
    let t0 = crate::hal::now_ns();
    let r = match vol.check(repair) {
        Ok(r) => r,
        Err(e) => return Some(Err(map_err(e))),
    };
    klog!(
        "ext4: {} by pid {}: {}: {} problems, {} repaired ({} ms)",
        if repair { "repair" } else { "check" },
        crate::proc::current_pid(),
        vol.name(&mount),
        r.problems(),
        r.fixed(),
        (crate::hal::now_ns() - t0) / 1_000_000
    );
    for i in r.issues.iter().take(20) {
        klog!("ext4:   {} {}: {}{}", i.kind.id(), i.path, i.detail, if i.fixed { " (fixed)" } else { "" });
    }
    Some(Ok(format!("volume\t{}\t{} '{}'\tuser\ttime={}\n{}", mount, vol.dev_name, vol.label, crate::time::unix_time(), r.to_text())))
}

pub struct Ext4Mount(pub Arc<Ext4Volume>);

impl FileSystem for Ext4Mount {
    fn root(&self) -> Arc<dyn Inode> {
        let root = self.0.fs.lock().root();
        Arc::new(Ext4Inode { vol: self.0.clone(), node: root })
    }
    fn name(&self) -> &'static str {
        "ext4"
    }
    fn sync(&self) -> FsResult<()> {
        self.0.sync()
    }
}

fn clock() -> u64 {
    crate::time::unix_time()
}

/// Whether the partition holds an ext2/3/4 superblock.
pub fn probe(d: &Arc<dyn BlockDevice>) -> bool {
    let mut s = alloc::vec![0u8; 512];
    d.sectors() > 4 && d.read(2, &mut s).is_ok() && ext4::probe(&s)
}

/// The volume label, read from the superblock.
fn label_of(part: &Arc<dyn BlockDevice>) -> String {
    let mut s = alloc::vec![0u8; 1024];
    if part.read(2, &mut s).is_err() {
        return String::new();
    }
    let l = &s[0x78..0x88];
    let end = l.iter().position(|&b| b == 0).unwrap_or(16);
    String::from_utf8_lossy(&l[..end]).into_owned()
}

fn mount_fs(part: &Arc<dyn BlockDevice>) -> Result<Ext4Fs<Dev>, ext4::Error> {
    let mut fs = Ext4Fs::mount(Dev(part.clone()))?;
    fs.set_clock(clock);
    Ok(fs)
}

/// The check at mount time (see the module documentation); `why` is what
/// triggered it. A read-only check first, a repair only if it finds problems.
fn mount_check(part: &Arc<dyn BlockDevice>, mount: &str, why: &str) {
    let name = part.name();
    let source = format!("{} '{}'", name, label_of(part));
    let t0 = crate::hal::now_ns();
    let mut result = ext4::check_device(Dev(part.clone()), &CheckOptions { repair: false, clock }).map(|r| r.0);
    if let Ok(r) = &result
        && !r.is_clean()
    {
        result = ext4::check_device(Dev(part.clone()), &CheckOptions { repair: true, clock }).map(|r| r.0);
    }
    let ms = (crate::hal::now_ns() - t0) / 1_000_000;
    let report = match result {
        Ok(r) => r,
        Err(e) => {
            klog!("ext4: checking {} failed: {}", name, e);
            super::fat::record_startup(mount, &source, why, &format!("error\t{}\n", e));
            return;
        }
    };
    if report.repair {
        klog!("ext4: {} ({}): {} problems, repaired {} ({} ms)", name, why, report.problems(), report.fixed(), ms);
    } else {
        klog!("ext4: {} ({}) is clean ({} files, {} folders, checked in {} ms)", name, why, report.files, report.dirs, ms);
    }
    for i in report.issues.iter().take(20) {
        klog!("ext4:   {} {}: {}{}", i.kind.id(), i.path, i.detail, if i.fixed { " (fixed)" } else { "" });
    }
    super::fat::record_startup(mount, &source, why, &report.to_text());
}

/// Called for every partition of a new disk before the FAT probe. Returns
/// true if the partition is an ext4 volume (mounted or not).
pub fn partition_added(part: &Arc<dyn BlockDevice>, removable: bool) -> bool {
    if !probe(part) {
        return false;
    }
    let name = part.name();
    let have_home = super::mounts().iter().any(|m| m.0 == "/home" && m.2 != "ramfs");
    let target = if removable {
        Some("/usb")
    } else if label_of(part).eq_ignore_ascii_case("OCHRE HOME") || !have_home {
        Some("/home")
    } else {
        None
    };
    let at = target.unwrap_or("-");
    let mut fs = match mount_fs(part) {
        Ok(fs) => fs,
        Err(ext4::Error::Unsupported) => {
            klog!("ext4: {}: cannot mount: unsupported features", name);
            return true;
        }
        Err(e) => {
            klog!("ext4: {}: cannot mount ({}); checking it", name, e);
            mount_check(part, at, "mount-failed");
            match mount_fs(part) {
                Ok(fs) => fs,
                Err(e) => {
                    klog!("ext4: {}: cannot mount: {}", name, e);
                    return true;
                }
            }
        }
    };
    let st = fs.replay_stats();
    if st.transactions > 0 || st.blocks_replayed > 0 {
        klog!("ext4: {}: journal replayed ({} transactions, {} blocks, {} revoked)", name, st.transactions, st.blocks_replayed, st.blocks_revoked);
    }
    let why = if fs.has_errors() {
        Some("errors")
    } else if st.transactions > 0 {
        Some("journal")
    } else if fs.read_only_reason().is_some_and(|r| r.contains("checksum")) {
        Some("checksum")
    } else {
        None
    };
    if let Some(why) = why {
        // Nothing uses the volume yet: check (and repair) it on the device.
        drop(fs);
        mount_check(part, at, why);
        fs = match mount_fs(part) {
            Ok(fs) => fs,
            Err(e) => {
                klog!("ext4: {}: cannot mount: {}", name, e);
                return true;
            }
        };
    }
    if let Some(why) = fs.read_only_reason() {
        klog!("ext4: {}: mounted read-only: {}", name, why);
    }
    let label = fs.label();
    let vol = Arc::new(Ext4Volume { fs: Mutex::new(fs), label: label.clone(), dev_name: name.clone(), part: part.clone(), dirty: AtomicBool::new(true) });
    if let Some(t) = target {
        let src = alloc::format!("{} '{}'", name, label);
        {
            let mut v = VOLUMES.lock();
            v.retain(|x| x.0 != t);
            v.push((String::from(t), vol.clone()));
        }
        if t == "/home" {
            // Before anything can use it.
            prepare_home(&vol);
        }
        super::mount(t, Arc::new(Ext4Mount(vol)), &src);
        if t == "/home" {
            for dir in ["/home/Documents", "/home/Pictures", "/home/Music", "/home/apps"] {
                let _ = super::mkdir(dir);
            }
            let _ = super::sync_all_quiet();
        }
        if removable {
            crate::wm::usb_changed();
        }
    }
    true
}

/// Set up the owners of a `/home` made before Ochre had users: the folder
/// itself becomes root's, writable by everyone and sticky (like `/tmp`, so
/// the private `/home/.ochre` cannot be moved away by others), and everything
/// in it goes to the desktop's account: files Ochre wrote (root's) and files
/// a tool on another computer put there (`mkfs.ext4 -d` keeps the owner the
/// files had on that computer, e.g. uid 1001 on a CI runner, which means
/// nothing here). Runs once: afterwards the folder is already root's and
/// sticky.
fn prepare_home(vol: &Ext4Volume) {
    let r = vol.op(|fs| {
        let root = fs.root();
        let m = fs.meta(root)?;
        if (m.uid == 0 && m.mode & 0o7777 == 0o1777) || fs.read_only() {
            return Ok(None);
        }
        let mut changed = 0;
        let mut stack = alloc::vec![root];
        while let Some(d) = stack.pop() {
            for e in fs.readdir(d)? {
                if d.is_root() && (e.name == "lost+found" || e.name == ".ochre") {
                    continue;
                }
                if e.meta.kind == ext4::FileKind::Dir {
                    stack.push(e.node);
                }
                if (e.meta.uid, e.meta.gid) != (abi::user::DEFAULT_UID, abi::user::DEFAULT_GID) {
                    fs.set_attr(e.node, None, Some((abi::user::DEFAULT_UID, abi::user::DEFAULT_GID)))?;
                    changed += 1;
                }
            }
        }
        fs.set_attr(root, Some(0o1777), Some((0, 0)))?;
        Ok(Some(changed))
    });
    match r {
        Ok(Some(n)) => {
            vol.dirty.store(true, Ordering::Release);
            klog!("ext4: /home: set up for users ({} entries given to uid {})", n, abi::user::DEFAULT_UID);
        }
        Ok(None) => {}
        Err(e) => klog!("ext4: /home: cannot set up owners: {:?}", e),
    }
}
