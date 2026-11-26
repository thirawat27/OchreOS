//! ext4 volumes in the VFS. Partitions are probed by the superblock magic
//! (0xEF53 at byte 1080); the volume labelled "OCHRE HOME" (or the first
//! ext4 volume on a fixed disk) becomes `/home`, removable ones `/usb`.
//! The format logic lives in `libs/ext4`; this module adapts it to the
//! `Inode` / `FileSystem` traits. Metadata goes through the jbd2 journal on
//! every sync (the VFS flusher syncs every few seconds).

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::any::Any;
use core::sync::atomic::{AtomicBool, Ordering};

use super::{FileSystem, FsResult, Inode, dirent};
use crate::drivers::block::BlockDevice;
use crate::sched::Mutex;
use abi::{DirEntry, Stat, err};
use ext4::{Ext4Fs, Node};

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
    dirty: AtomicBool,
}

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
        match self.vol.fs.lock().meta(self.node) {
            Ok(m) => Stat { size: m.size, mtime: m.mtime.max(0) as u64, is_dir: m.is_dir as u8, read_only: m.read_only as u8, ..Default::default() },
            Err(_) => Stat::default(),
        }
    }
    fn read_at(&self, off: u64, buf: &mut [u8]) -> FsResult<usize> {
        // Reads may update atime (relatime).
        self.dirty();
        self.vol.fs.lock().read(self.node, off, buf).map_err(map_err)
    }
    fn write_at(&self, off: u64, buf: &[u8]) -> FsResult<usize> {
        self.dirty();
        self.vol.fs.lock().write(self.node, off, buf).map_err(map_err)
    }
    fn truncate(&self, size: u64) -> FsResult<()> {
        self.dirty();
        self.vol.fs.lock().truncate(self.node, size).map_err(map_err)
    }
    fn lookup(&self, name: &str) -> FsResult<Arc<dyn Inode>> {
        let n = self.vol.fs.lock().lookup(self.node, name).map_err(map_err)?;
        Ok(self.child(n))
    }
    fn readdir(&self) -> FsResult<Vec<DirEntry>> {
        let v = self.vol.fs.lock().readdir(self.node).map_err(map_err)?;
        Ok(v.iter()
            .filter(|e| e.name != "lost+found")
            .map(|e| dirent(&e.name, if e.meta.is_dir { 0 } else { e.meta.size }, e.meta.is_dir, e.meta.mtime.max(0) as u64))
            .collect())
    }
    fn create(&self, name: &str, dir: bool) -> FsResult<Arc<dyn Inode>> {
        self.dirty();
        let n = self.vol.fs.lock().create(self.node, name, dir).map_err(map_err)?;
        Ok(self.child(n))
    }
    fn unlink(&self, name: &str) -> FsResult<()> {
        self.dirty();
        self.vol.fs.lock().remove(self.node, name).map_err(map_err)
    }
    fn rename(&self, old: &str, new_dir: &Arc<dyn Inode>, new: &str) -> FsResult<()> {
        let target = new_dir.as_any().downcast_ref::<Ext4Inode>().ok_or(-err::EXDEV)?;
        if !Arc::ptr_eq(&target.vol, &self.vol) {
            return Err(-err::EXDEV);
        }
        self.dirty();
        self.vol.fs.lock().rename(self.node, old, target.node, new).map_err(map_err)
    }
    fn sync(&self) -> FsResult<()> {
        self.vol.sync()
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

impl Ext4Volume {
    fn sync(&self) -> FsResult<()> {
        if self.dirty.swap(false, Ordering::AcqRel) {
            self.fs.lock().flush().map_err(map_err)?;
        }
        Ok(())
    }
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

/// Called for every partition of a new disk before the FAT probe. Returns
/// true if the partition is an ext4 volume (mounted or not).
pub fn partition_added(part: &Arc<dyn BlockDevice>, removable: bool) -> bool {
    if !probe(part) {
        return false;
    }
    let name = part.name();
    let mut fs = match Ext4Fs::mount(Dev(part.clone())) {
        Ok(fs) => fs,
        Err(e) => {
            klog!("ext4: {}: cannot mount: {}", name, e);
            return true;
        }
    };
    fs.set_clock(clock);
    let st = fs.replay_stats();
    if st.transactions > 0 || st.blocks_replayed > 0 {
        klog!("ext4: {}: journal replayed ({} transactions, {} blocks, {} revoked)", name, st.transactions, st.blocks_replayed, st.blocks_revoked);
    }
    if let Some(why) = fs.read_only_reason() {
        klog!("ext4: {}: mounted read-only: {}", name, why);
    }
    let label = fs.label();
    let vol = Arc::new(Ext4Volume { fs: Mutex::new(fs), label: label.clone(), dev_name: name.clone(), dirty: AtomicBool::new(true) });
    let have_home = super::mounts().iter().any(|m| m.0 == "/home" && m.2 != "ramfs");
    let target = if removable {
        Some("/usb")
    } else if label.eq_ignore_ascii_case("OCHRE HOME") || !have_home {
        Some("/home")
    } else {
        None
    };
    if let Some(t) = target {
        let src = alloc::format!("{} '{}'", name, label);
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
