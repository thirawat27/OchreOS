//! FAT volumes in the VFS. When a disk appears, each partition is probed:
//! the volume labelled "OCHRE HOME" (or the first FAT volume on a fixed disk
//! that is not the boot volume) becomes `/home`; removable disks (USB flash
//! drives) are mounted on `/usb`.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::any::Any;
use core::sync::atomic::{AtomicBool, Ordering};

use super::{FileSystem, FsResult, Inode, dirent};
use crate::drivers::block::{self, BlockDevice};
use crate::sched::Mutex;
use abi::{DirEntry, Stat, err};
use fat::{FatFs, Node};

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
    dirty: AtomicBool,
}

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
            Ok(m) => Stat { size: m.size, mtime: m.mtime, is_dir: m.is_dir as u8, read_only: m.read_only as u8, ..Default::default() },
            Err(_) => Stat::default(),
        }
    }
    fn read_at(&self, off: u64, buf: &mut [u8]) -> FsResult<usize> {
        self.vol.fs.lock().read(self.node(), off, buf).map_err(map_err)
    }
    fn write_at(&self, off: u64, buf: &[u8]) -> FsResult<usize> {
        self.vol.dirty.store(true, Ordering::Relaxed);
        self.vol.fs.lock().write(self.node(), off, buf).map_err(map_err)
    }
    fn truncate(&self, size: u64) -> FsResult<()> {
        self.vol.dirty.store(true, Ordering::Relaxed);
        self.vol.fs.lock().truncate(self.node(), size).map_err(map_err)
    }
    fn lookup(&self, name: &str) -> FsResult<Arc<dyn Inode>> {
        let n = self.vol.fs.lock().lookup(self.node(), name).map_err(map_err)?;
        Ok(self.child(n))
    }
    fn readdir(&self) -> FsResult<Vec<DirEntry>> {
        let v = self.vol.fs.lock().readdir(self.node()).map_err(map_err)?;
        Ok(v.iter().map(|e| dirent(&e.name, e.meta.size, e.meta.is_dir, e.meta.mtime)).collect())
    }
    fn create(&self, name: &str, dir: bool) -> FsResult<Arc<dyn Inode>> {
        self.vol.dirty.store(true, Ordering::Relaxed);
        let n = self.vol.fs.lock().create(self.node(), name, dir).map_err(map_err)?;
        Ok(self.child(n))
    }
    fn unlink(&self, name: &str) -> FsResult<()> {
        self.vol.dirty.store(true, Ordering::Relaxed);
        self.vol.fs.lock().remove(self.node(), name).map_err(map_err)
    }
    fn rename(&self, old: &str, new_dir: &Arc<dyn Inode>, new: &str) -> FsResult<()> {
        let target = new_dir.as_any().downcast_ref::<FatInode>().ok_or(-err::EXDEV)?;
        if !Arc::ptr_eq(&target.vol, &self.vol) {
            return Err(-err::EXDEV);
        }
        self.vol.dirty.store(true, Ordering::Relaxed);
        let mut fs = self.vol.fs.lock();
        // Replace an existing target file, like POSIX rename.
        if let Ok(existing) = fs.lookup(target.node(), new) {
            if fs.meta(existing).map(|m| !m.is_dir).unwrap_or(false) && !new.eq_ignore_ascii_case(old) {
                fs.remove(target.node(), new).map_err(map_err)?;
            }
        }
        fs.rename(self.node(), old, target.node(), new).map_err(map_err)
    }
    fn sync(&self) -> FsResult<()> {
        self.vol.sync()
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

impl FatVolume {
    fn sync(&self) -> FsResult<()> {
        if self.dirty.swap(false, Ordering::AcqRel) {
            self.fs.lock().flush().map_err(map_err)?;
        }
        Ok(())
    }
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
    let mut fs = FatFs::mount(Dev(d)).ok()?;
    fs.set_clock(clock);
    let label = fs.label();
    Some(Arc::new(FatVolume { fs: Mutex::new(fs), label, dev_name: name, dirty: AtomicBool::new(false) }))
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
        let have_home = super::mounts().iter().any(|m| m.0 == "/home" && (m.2 == "fat32" || m.2 == "ext4"));
        let target = if removable {
            Some("/usb")
        } else if label.eq_ignore_ascii_case("OCHRE HOME") || (!have_home && !is_boot) {
            Some("/home")
        } else {
            None
        };
        if let Some(t) = target {
            let src = alloc::format!("{} '{}'", vol.dev_name, label);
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

/// Format a removable device as FAT32 (used by the Files app).
pub fn format(d: &Arc<dyn BlockDevice>, label: &str) -> FsResult<()> {
    fat::format(&Dev(d.clone()), label).map_err(map_err)
}
