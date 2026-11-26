//! Block device layer: registry of disks and partitions.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::sync::SpinLock;

pub trait BlockDevice: Send + Sync {
    fn name(&self) -> String;
    /// Number of 512-byte sectors.
    fn sectors(&self) -> u64;
    /// Read `buf.len() / 512` sectors starting at `lba`.
    fn read(&self, lba: u64, buf: &mut [u8]) -> Result<(), ()>;
    fn write(&self, lba: u64, buf: &[u8]) -> Result<(), ()>;
    fn flush(&self) -> Result<(), ()> {
        Ok(())
    }
    fn removable(&self) -> bool {
        false
    }
}

/// A window onto part of another device.
pub struct Partition {
    pub dev: Arc<dyn BlockDevice>,
    pub start: u64,
    pub len: u64,
    pub index: usize,
}

impl BlockDevice for Partition {
    fn name(&self) -> String {
        alloc::format!("{}p{}", self.dev.name(), self.index)
    }
    fn sectors(&self) -> u64 {
        self.len
    }
    fn read(&self, lba: u64, buf: &mut [u8]) -> Result<(), ()> {
        if lba + (buf.len() as u64 / 512) > self.len {
            return Err(());
        }
        self.dev.read(self.start + lba, buf)
    }
    fn write(&self, lba: u64, buf: &[u8]) -> Result<(), ()> {
        if lba + (buf.len() as u64 / 512) > self.len {
            return Err(());
        }
        self.dev.write(self.start + lba, buf)
    }
    fn flush(&self) -> Result<(), ()> {
        self.dev.flush()
    }
    fn removable(&self) -> bool {
        self.dev.removable()
    }
}

static DISKS: SpinLock<Vec<Arc<dyn BlockDevice>>> = SpinLock::named("disks", Vec::new());

pub fn register(d: Arc<dyn BlockDevice>) {
    klog!("block: {} ({} MiB{})", d.name(), d.sectors() / 2048, if d.removable() { ", removable" } else { "" });
    DISKS.lock().push(d.clone());
    crate::fs::fat::disk_added(d);
}

pub fn unregister(name: &str) {
    DISKS.lock().retain(|d| d.name() != name);
}

pub fn disks() -> Vec<Arc<dyn BlockDevice>> {
    DISKS.lock().clone()
}

/// Split a disk into partitions (MBR or GPT). Returns the disk itself if it
/// has no partition table.
pub fn partitions(d: &Arc<dyn BlockDevice>) -> Vec<Arc<dyn BlockDevice>> {
    let mut out: Vec<Arc<dyn BlockDevice>> = Vec::new();
    let mut s = alloc::vec![0u8; 512];
    if d.read(0, &mut s).is_err() || s[510] != 0x55 || s[511] != 0xaa {
        out.push(d.clone());
        return out;
    }
    // A FAT boot sector at LBA 0 means "superfloppy" (no partition table).
    let looks_fat = (&s[82..87] == b"FAT32" || &s[54..57] == b"FAT") && s[11] == 0 && s[12] == 2;
    if s[450] == 0xee {
        // GPT
        let mut h = alloc::vec![0u8; 512];
        if d.read(1, &mut h).is_ok() && &h[0..8] == b"EFI PART" {
            let lba = u64::from_le_bytes(h[72..80].try_into().unwrap());
            let n = u32::from_le_bytes(h[80..84].try_into().unwrap()).min(128) as usize;
            let esz = u32::from_le_bytes(h[84..88].try_into().unwrap()) as usize;
            let mut ents = alloc::vec![0u8; (n * esz).div_ceil(512) * 512];
            if d.read(lba, &mut ents).is_ok() {
                for i in 0..n {
                    let e = &ents[i * esz..i * esz + esz];
                    if e[0..16].iter().all(|&b| b == 0) {
                        continue;
                    }
                    let first = u64::from_le_bytes(e[32..40].try_into().unwrap());
                    let last = u64::from_le_bytes(e[40..48].try_into().unwrap());
                    out.push(Arc::new(Partition { dev: d.clone(), start: first, len: last - first + 1, index: i + 1 }));
                }
            }
        }
        return out;
    }
    if looks_fat {
        out.push(d.clone());
        return out;
    }
    for i in 0..4 {
        let e = &s[446 + i * 16..462 + i * 16];
        let kind = e[4];
        let start = u32::from_le_bytes(e[8..12].try_into().unwrap()) as u64;
        let len = u32::from_le_bytes(e[12..16].try_into().unwrap()) as u64;
        if kind != 0 && len != 0 {
            out.push(Arc::new(Partition { dev: d.clone(), start, len, index: i + 1 }));
        }
    }
    if out.is_empty() {
        out.push(d.clone());
    }
    out
}
