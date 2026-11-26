//! FAT volumes in the VFS. When a disk appears, each partition is probed:
//! the volume labelled "OCHRE HOME" (or the first FAT volume on a fixed disk
//! that is not the boot volume) becomes `/home`; removable disks (USB flash
//! drives) are mounted on `/usb`.
//!
//! Consistency: while a volume has changes that may not be on the disk yet,
//! its "not cleanly unmounted" mark (FAT entry 1 / boot sector state bit,
//! see [`fat::FatFs::set_dirty_mark`]) is set. The flusher clears it again
//! once everything is written and the volume was idle for a flusher round,
//! and shutdown / reboot / unmount clear it. A volume found marked at mount
//! time (power loss, crash, reset) is checked and repaired before it is
//! used; fixed disks are also checked read-only at every mount and repaired
//! if that finds problems. The results go to the kernel log and to
//! [`STARTUP_REPORT`] for the Repair & Recovery app.

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::any::Any;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use super::{FileSystem, FsResult, Inode, dirent};
use crate::drivers::block::{self, BlockDevice};
use crate::sched::Mutex;
use crate::sync::SpinLock;
use abi::{DirEntry, Stat, err};
use fat::{CheckOptions, FatFs, LostAction, Node, Report};

/// Report of the checks done when volumes were mounted (read by the
/// Repair & Recovery app): one block per checked volume, a
/// `volume\t<mount>\t<source>\t<reason>` line followed by the lines of
/// [`Report::to_text`].
pub const STARTUP_REPORT: &str = "/tmp/startup-repair.txt";

struct Dev(Arc<dyn BlockDevice>);

impl fat::BlockDev for Dev {
    fn read(&self, lba: u64, buf: &mut [u8]) -> Result<(), ()> {
        self.0.read(lba, buf)
    }
    fn write(&self, lba: u64, buf: &[u8]) -> Result<(), ()> {
        self.0.write(lba, buf)
    }
    fn sectors(&self) -> u64 {
        self.0.sectors()
    }
}

pub struct FatVolume {
    fs: Mutex<FatFs<Dev>>,
    pub label: String,
    pub dev_name: String,
    /// Changed since the last flush.
    dirty: AtomicBool,
    /// The on-disk "not cleanly unmounted" mark is set (by us). Only
    /// changed with `fs` locked.
    marked: AtomicBool,
    /// Flusher rounds without changes while `marked`.
    idle_rounds: AtomicU32,
}

/// Mounted FAT volumes by mount path (for the flusher, shutdown and
/// DISK_CHECK).
static VOLUMES: SpinLock<Vec<(String, Arc<FatVolume>)>> = SpinLock::named("fat-volumes", Vec::new());

fn map_err(e: fat::Error) -> isize {
    match e {
        fat::Error::Io => -err::EIO,
        fat::Error::NotFound => -err::ENOENT,
        fat::Error::Exists => -err::EEXIST,
        fat::Error::NotDir => -err::ENOTDIR,
        fat::Error::IsDir => -err::EISDIR,
        fat::Error::NotEmpty => -err::ENOTEMPTY,
        fat::Error::NoSpace => -err::ENOSPC,
        fat::Error::InvalidName => -err::EINVAL,
        fat::Error::Corrupt => -err::EIO,
        fat::Error::Unsupported => -err::ENODEV,
    }
}

pub struct FatInode {
    vol: Arc<FatVolume>,
    node: Mutex<Node>,
}

impl FatInode {
    fn node(&self) -> Node {
        *self.node.lock()
    }
    fn child(&self, node: Node) -> Arc<dyn Inode> {
        Arc::new(FatInode { vol: self.vol.clone(), node: Mutex::new(node) })
    }
}

impl Inode for FatInode {
    fn stat(&self) -> Stat {
        let m = self.vol.fs.lock().meta(self.node());
        match m {
            // FAT has no owners: everything belongs to the desktop's account, as
            // Unix systems mount such disks for the user who plugged them in.
            Ok(m) => Stat {
                size: m.size,
                mtime: m.mtime,
                is_dir: m.is_dir as u8,
                read_only: m.read_only as u8,
                uid: abi::user::DEFAULT_UID,
                gid: abi::user::DEFAULT_GID,
                mode: match (m.is_dir, m.read_only) {
                    (true, false) => 0o755,
                    (true, true) => 0o555,
                    (false, false) => 0o644,
                    (false, true) => 0o444,
                },
                ..Default::default()
            },
            Err(_) => Stat::default(),
        }
    }
    fn read_at(&self, off: u64, buf: &mut [u8]) -> FsResult<usize> {
        self.vol.fs.lock().read(self.node(), off, buf).map_err(map_err)
    }
    fn write_at(&self, off: u64, buf: &[u8]) -> FsResult<usize> {
        let node = self.node();
        self.vol.modify(|fs| fs.write(node, off, buf))
    }
    fn truncate(&self, size: u64) -> FsResult<()> {
        let node = self.node();
        self.vol.modify(|fs| fs.truncate(node, size))
    }
    fn lookup(&self, name: &str) -> FsResult<Arc<dyn Inode>> {
        let n = self.vol.fs.lock().lookup(self.node(), name).map_err(map_err)?;
        Ok(self.child(n))
    }
    fn readdir(&self) -> FsResult<Vec<DirEntry>> {
        let v = self.vol.fs.lock().readdir(self.node()).map_err(map_err)?;
        Ok(v.iter().map(|e| dirent(&e.name, e.meta.size, e.meta.is_dir, e.meta.mtime)).collect())
    }
    fn create(&self, name: &str, dir: bool, _owner: Option<super::Owner>) -> FsResult<Arc<dyn Inode>> {
        let node = self.node();
        let n = self.vol.modify(|fs| fs.create(node, name, dir))?;
        Ok(self.child(n))
    }
    fn unlink(&self, name: &str) -> FsResult<()> {
        let node = self.node();
        self.vol.modify(|fs| fs.remove(node, name))
    }
    fn rename(&self, old: &str, new_dir: &Arc<dyn Inode>, new: &str) -> FsResult<()> {
        let target = new_dir.as_any().downcast_ref::<FatInode>().ok_or(-err::EXDEV)?;
        if !Arc::ptr_eq(&target.vol, &self.vol) {
            return Err(-err::EXDEV);
        }
        let (from, to) = (self.node(), target.node());
        self.vol.modify(|fs| {
            // Replace an existing target file, like POSIX rename.
            if let Ok(existing) = fs.lookup(to, new)
                && fs.meta(existing).map(|m| !m.is_dir).unwrap_or(false)
                && !new.eq_ignore_ascii_case(old)
            {
                fs.remove(to, new)?;
            }
            fs.rename(from, old, to, new)
        })
    }
    fn sync(&self) -> FsResult<()> {
        self.vol.sync()
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

impl FatVolume {
    /// Run a modifying operation: sets the on-disk "in use" mark first if
    /// it is not set yet, so an interrupted change is noticed at the next
    /// mount.
    fn modify<T>(&self, f: impl FnOnce(&mut FatFs<Dev>) -> Result<T, fat::Error>) -> FsResult<T> {
        let mut fs = self.fs.lock();
        if !self.marked.load(Ordering::Relaxed) {
            match fs.set_dirty_mark(true) {
                Ok(()) => self.marked.store(true, Ordering::Relaxed),
                Err(e) => klog!("fat: {}: cannot set the in-use mark: {}", self.dev_name, e),
            }
        }
        self.idle_rounds.store(0, Ordering::Relaxed);
        let r = f(&mut fs);
        self.dirty.store(true, Ordering::Release);
        r.map_err(map_err)
    }

    fn sync(&self) -> FsResult<()> {
        if self.dirty.swap(false, Ordering::AcqRel) {
            self.fs.lock().flush().map_err(map_err)?;
        }
        Ok(())
    }

    /// Flush and clear the in-use mark (shutdown, unmount, after the
    /// repair at mount). The mark may also be one found on the disk, so it
    /// is always cleared (nothing is written if it is not set).
    fn mark_clean(&self) -> FsResult<()> {
        let mut fs = self.fs.lock();
        self.dirty.store(false, Ordering::Release);
        fs.set_dirty_mark(false).map_err(map_err)?;
        self.marked.store(false, Ordering::Relaxed);
        Ok(())
    }

    /// One flusher round: after a round without changes (everything was
    /// written by the previous one) the volume is consistent on disk, so
    /// its in-use mark is cleared.
    fn idle_tick(&self) {
        if !self.marked.load(Ordering::Relaxed) || self.dirty.load(Ordering::Acquire) {
            return;
        }
        if self.idle_rounds.fetch_add(1, Ordering::Relaxed) < 1 {
            return;
        }
        let mut fs = self.fs.lock();
        // Re-check under the lock: `modify` sets both while holding it.
        if self.dirty.load(Ordering::Acquire) || !self.marked.load(Ordering::Relaxed) {
            return;
        }
        if fs.set_dirty_mark(false).is_ok() {
            self.marked.store(false, Ordering::Relaxed);
        }
    }

    /// Check (and with `repair`, repair) the mounted volume. Open files
    /// keep working; entries the repair removed report "not found".
    fn check(&self, opts: &CheckOptions) -> Result<Report, fat::Error> {
        let mut fs = self.fs.lock();
        let mut r = fs.check(opts)?;
        // While mounted, the in-use mark is our own, not a sign of trouble.
        if self.marked.load(Ordering::Relaxed) {
            r.was_dirty = false;
        }
        Ok(r)
    }

    fn name(&self, mount: &str) -> String {
        format!("{} ({} '{}')", mount, self.dev_name, self.label)
    }

    /// The check done when the volume is mounted on `mount`.
    fn mount_check(&self, mount: &str, removable: bool) {
        let name = self.name(mount);
        let dirty = self.fs.lock().is_marked_dirty().unwrap_or(false);
        let t0 = crate::hal::now_ns();
        let result = if dirty {
            self.check(&CheckOptions::REPAIR)
        } else if removable {
            // Removable media can be large; they are checked when the user asks.
            return;
        } else {
            match self.check(&CheckOptions::CHECK) {
                Ok(r) if !r.is_clean() => self.check(&CheckOptions::REPAIR),
                other => other,
            }
        };
        let ms = (crate::hal::now_ns() - t0) / 1_000_000;
        let report = match result {
            Ok(r) => r,
            Err(e) => {
                klog!("fat: checking {} failed: {}", name, e);
                record_startup(mount, &self.dev_name, if dirty { "unclean" } else { "mount" }, &format!("error\t{}\n", e));
                return;
            }
        };
        if dirty {
            if self.mark_clean().is_err() {
                klog!("fat: {}: cannot clear the in-use mark", name);
            }
            klog!("fat: {} was not shut down cleanly, repaired {} problems ({} ms)", name, report.fixed(), ms);
        } else if report.repair {
            klog!("fat: {} had {} problems, repaired {} ({} ms)", name, report.problems(), report.fixed(), ms);
        } else {
            klog!("fat: {} is clean ({} files, {} folders, checked in {} ms)", name, report.files, report.dirs, ms);
        }
        for i in report.issues.iter().take(20) {
            klog!("fat:   {} {}: {}{}", i.kind.id(), i.path, i.detail, if i.fixed { " (fixed)" } else { "" });
        }
        record_startup(mount, &self.dev_name, if dirty { "unclean" } else { "mount" }, &report.to_text());
    }
}

/// Append a block to [`STARTUP_REPORT`].
pub(super) fn record_startup(mount: &str, source: &str, reason: &str, body: &str) {
    let mut s = super::read_file(STARTUP_REPORT).map(|v| String::from_utf8_lossy(&v).into_owned()).unwrap_or_default();
    s.push_str(&format!("volume\t{}\t{}\t{}\ttime={}\n", mount, source, reason, crate::time::unix_time()));
    s.push_str(body);
    let _ = super::write_file(STARTUP_REPORT, s.as_bytes());
}

/// Called by the flusher after every round.
pub fn idle_tick() {
    let vols: Vec<Arc<FatVolume>> = VOLUMES.lock().iter().map(|v| v.1.clone()).collect();
    for v in vols {
        v.idle_tick();
    }
}

/// Shutdown / reboot: write everything and mark all volumes clean.
pub fn mark_all_clean() {
    let vols: Vec<(String, Arc<FatVolume>)> = VOLUMES.lock().clone();
    for (path, v) in vols {
        if let Err(e) = v.mark_clean() {
            klog!("fat: cannot cleanly unmount {}: {}", path, abi::err::name(e));
        }
    }
}

/// Options word of the DISK_CHECK system call.
pub fn check_options(flags: usize) -> CheckOptions {
    CheckOptions {
        repair: flags & abi::disk_check::REPAIR != 0,
        lost: if flags & abi::disk_check::FREE_LOST != 0 { LostAction::Free } else { LostAction::Save },
    }
}

/// DISK_CHECK: check the FAT volume mounted at `path` (a mount point or a
/// path inside one); returns the report text: a `volume` line, then
/// [`Report::to_text`].
pub fn check_mounted(path: &str, opts: &CheckOptions) -> FsResult<String> {
    let vol = {
        let v = VOLUMES.lock();
        v.iter()
            .filter(|(m, _)| path == m || (path.starts_with(m.as_str()) && path.as_bytes().get(m.len()) == Some(&b'/')))
            .max_by_key(|(m, _)| m.len())
            .map(|(m, v)| (m.clone(), v.clone()))
    };
    let Some((mount, vol)) = vol else { return Err(-err::ENODEV) };
    let _ = vol.sync();
    let r = vol.check(opts).map_err(map_err)?;
    klog!(
        "fat: {} by pid {}: {}: {} problems, {} repaired",
        if opts.repair { "repair" } else { "check" },
        crate::proc::current_pid(),
        vol.name(&mount),
        r.problems(),
        r.fixed()
    );
    if opts.repair && r.fixed() > 0 {
        vol.dirty.store(true, Ordering::Release);
    }
    Ok(format!("volume\t{}\t{} '{}'\tuser\ttime={}\n{}", mount, vol.dev_name, vol.label, crate::time::unix_time(), r.to_text()))
}

pub struct FatMount(pub Arc<FatVolume>);

impl FileSystem for FatMount {
    fn root(&self) -> Arc<dyn Inode> {
        let root = self.0.fs.lock().root();
        Arc::new(FatInode { vol: self.0.clone(), node: Mutex::new(root) })
    }
    fn name(&self) -> &'static str {
        "fat32"
    }
    fn sync(&self) -> FsResult<()> {
        self.0.sync()
    }
}

fn clock() -> u64 {
    crate::time::unix_time()
}

fn try_mount(d: Arc<dyn BlockDevice>) -> Option<Arc<FatVolume>> {
    let name = d.name();
    let mut fs = match FatFs::mount(Dev(d.clone())) {
        Ok(fs) => fs,
        Err(_) => {
            // A damaged FAT32 boot sector is restored from its backup copy;
            // anything else is not a (usable) FAT volume.
            let issue = fat::restore_boot_sector(&Dev(d.clone()), true).ok()??;
            klog!("fat: {}: {}; restored from the backup copy", name, issue.detail);
            FatFs::mount(Dev(d)).ok()?
        }
    };
    fs.set_clock(clock);
    let label = fs.label();
    Some(Arc::new(FatVolume {
        fs: Mutex::new(fs),
        label,
        dev_name: name,
        dirty: AtomicBool::new(false),
        marked: AtomicBool::new(false),
        idle_rounds: AtomicU32::new(0),
    }))
}

/// Called by the block layer for every new disk.
pub fn disk_added(d: Arc<dyn BlockDevice>) {
    let removable = d.removable();
    for part in block::partitions(&d) {
        if super::ext4::partition_added(&part, removable) {
            continue;
        }
        let Some(vol) = try_mount(part.clone()) else { continue };
        let label = vol.label.clone();
        let is_boot = label.eq_ignore_ascii_case("OCHRE BOOT") || {
            let fs = &vol.fs;
            let mut g = fs.lock();
            let root = g.root();
            g.lookup(root, "boot").and_then(|b| g.lookup(b, "kernel")).is_ok()
        };
        if is_boot {
            block::mark_boot_disk(&d.name());
        }
        let have_home = super::mounts().iter().any(|m| m.0 == "/home" && (m.2 == "fat32" || m.2 == "ext4"));
        let target = if removable {
            Some("/usb")
        } else if label.eq_ignore_ascii_case("OCHRE HOME") || (!have_home && !is_boot) {
            Some("/home")
        } else {
            None
        };
        if let Some(t) = target {
            vol.mount_check(t, removable);
            let src = alloc::format!("{} '{}'", vol.dev_name, label);
            {
                let mut v = VOLUMES.lock();
                v.retain(|x| x.0 != t);
                v.push((String::from(t), vol.clone()));
            }
            super::mount(t, Arc::new(FatMount(vol.clone())), &src);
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
    }
}

/// A removable disk went away.
pub fn disk_removed(name: &str) {
    let ms = super::mounts();
    for (path, src, _) in ms {
        if src.starts_with(name) {
            VOLUMES.lock().retain(|x| x.0 != path);
            super::unmount(&path);
            crate::wm::usb_changed();
        }
    }
}

/// Make sure `/home` exists even without a data disk (RAM-backed then).
pub fn ensure_home() {
    if !super::mounts().iter().any(|m| m.0 == "/home") {
        klog!("fat: no data disk found, /home is in memory (not persistent)");
        super::mount("/home", Arc::new(super::ramfs::RamFs::new()), "ramfs");
        for dir in ["/home/Documents", "/home/Pictures", "/home/Music", "/home/apps"] {
            let _ = super::mkdir(dir);
        }
    }
}
