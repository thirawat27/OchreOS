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
    /// Model name reported by the device, if any.
    fn model(&self) -> String {
        String::new()
    }
}

/// Whether a request of `len` bytes at `lba` is whole sectors and ends inside
/// a device of `sectors` sectors (without overflowing).
pub fn in_range(lba: u64, len: usize, sectors: u64) -> bool {
    len.is_multiple_of(512) && lba.checked_add(len as u64 / 512).is_some_and(|e| e <= sectors)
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
        if !in_range(lba, buf.len(), self.len) {
            return Err(());
        }
        self.dev.read(self.start + lba, buf)
    }
    fn write(&self, lba: u64, buf: &[u8]) -> Result<(), ()> {
        if !in_range(lba, buf.len(), self.len) {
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

/// Disks the system was started from (by the boot loader's disk identity,
/// or holding the boot volume).
static BOOT_DISKS: SpinLock<Vec<String>> = SpinLock::named("boot-disks", Vec::new());
/// Disks open for raw writing (at most one writer each).
static RAW_WRITERS: SpinLock<Vec<String>> = SpinLock::named("raw-writers", Vec::new());

static BOOT_FILES: SpinLock<(Option<crate::boot::KernelFile>, Option<&'static [u8]>)> = SpinLock::named("boot-files", (None, None));

/// Record what the boot loader loaded (called once, before the drivers).
pub fn set_boot_files(kernel: Option<crate::boot::KernelFile>, initrd: Option<&'static [u8]>) {
    *BOOT_FILES.lock() = (kernel, initrd);
}

/// A file the boot loader loaded (`abi::boot_file`).
pub fn boot_file(which: usize) -> Result<&'static [u8], isize> {
    let (k, i) = *BOOT_FILES.lock();
    match which {
        abi::boot_file::KERNEL => k.map(|k| k.data).ok_or(-abi::err::ENOENT),
        abi::boot_file::INITRD => i.ok_or(-abi::err::ENOENT),
        _ => Err(-abi::err::EINVAL),
    }
}

/// Mark `name` as the disk the system was started from.
pub fn mark_boot_disk(name: &str) {
    let mut b = BOOT_DISKS.lock();
    if !b.iter().any(|n| n == name) {
        klog!("block: {} holds the running system", name);
        b.push(String::from(name));
    }
}

pub fn is_boot_disk(name: &str) -> bool {
    BOOT_DISKS.lock().iter().any(|n| n == name)
}

/// Whether the boot loader says the kernel came from this disk (its GPT
/// disk GUID or MBR signature).
fn loaded_from(d: &dyn BlockDevice) -> bool {
    let Some(k) = BOOT_FILES.lock().0 else { return false };
    let mut s = alloc::vec![0u8; 1024];
    if d.read(0, &mut s).is_err() {
        return false;
    }
    if k.gpt_disk_uuid != [0; 16] && &s[512..520] == b"EFI PART" && s[512 + 56..512 + 72] == k.gpt_disk_uuid {
        return true;
    }
    k.mbr_disk_id != 0 && s[510] == 0x55 && s[511] == 0xaa && u32::from_le_bytes(s[440..444].try_into().unwrap()) == k.mbr_disk_id
}

/// Whether a volume of disk `name` is in the mount list (sources look like
/// `vda 'LABEL'` or `vdap1 'LABEL'`).
pub fn has_mounted_volume(name: &str, mounts: &[(String, String, &'static str)]) -> bool {
    mounts.iter().any(|m| {
        m.1.strip_prefix(name).is_some_and(|rest| rest.starts_with(' ') || (rest.starts_with('p') && rest[1..].starts_with(|c: char| c.is_ascii_digit())))
    })
}

/// The registered whole disks.
pub fn disks() -> Vec<Arc<dyn BlockDevice>> {
    DISKS.lock().clone()
}

/// Raw access to a whole disk (root has been checked by the caller).
pub fn open_raw(name: &str, write: bool) -> Result<Arc<dyn crate::fs::Inode>, isize> {
    let d = DISKS.lock().iter().find(|d| d.name() == name).cloned().ok_or(-abi::err::ENOENT)?;
    if is_boot_disk(name) || has_mounted_volume(name, &crate::fs::mounts()) {
        return Err(-abi::err::EBUSY);
    }
    if write {
        let mut w = RAW_WRITERS.lock();
        if w.iter().any(|n| n == name) {
            return Err(-abi::err::EBUSY);
        }
        w.push(String::from(name));
    }
    klog!("block: {} opened for raw {}", name, if write { "writing" } else { "reading" });
    Ok(Arc::new(RawDisk { dev: d, write }))
}

/// A whole disk as a file: offsets and lengths in whole sectors.
struct RawDisk {
    dev: Arc<dyn BlockDevice>,
    write: bool,
}

impl RawDisk {
    fn span(&self, off: u64, len: usize) -> Result<usize, isize> {
        if !off.is_multiple_of(512) || !len.is_multiple_of(512) {
            return Err(-abi::err::EINVAL);
        }
        let size = self.dev.sectors() * 512;
        Ok(size.saturating_sub(off).min(len as u64) as usize)
    }
}

impl crate::fs::Inode for RawDisk {
    fn stat(&self) -> abi::Stat {
        abi::Stat { size: self.dev.sectors() * 512, mode: 0o600, ..Default::default() }
    }
    fn read_at(&self, off: u64, buf: &mut [u8]) -> crate::fs::FsResult<usize> {
        let n = self.span(off, buf.len())?;
        if n > 0 {
            self.dev.read(off / 512, &mut buf[..n]).map_err(|_| -abi::err::EIO)?;
        }
        Ok(n)
    }
    fn write_at(&self, off: u64, buf: &[u8]) -> crate::fs::FsResult<usize> {
        let n = self.span(off, buf.len())?;
        if n < buf.len() {
            return Err(-abi::err::ENOSPC);
        }
        if n > 0 {
            self.dev.write(off / 512, buf).map_err(|_| -abi::err::EIO)?;
        }
        Ok(n)
    }
    fn sync(&self) -> crate::fs::FsResult<()> {
        self.dev.flush().map_err(|_| -abi::err::EIO)
    }
    fn as_any(&self) -> &dyn core::any::Any {
        self
    }
}

impl Drop for RawDisk {
    fn drop(&mut self) {
        if self.write {
            let name = self.dev.name();
            RAW_WRITERS.lock().retain(|n| *n != name);
            let _ = self.dev.flush();
        }
    }
}

pub fn register(d: Arc<dyn BlockDevice>) {
    klog!("block: {} ({} MiB{})", d.name(), d.sectors() / 2048, if d.removable() { ", removable" } else { "" });
    check_ranges(&*d);
    if loaded_from(&*d) {
        mark_boot_disk(&d.name());
    }
    DISKS.lock().push(d.clone());
    crate::fs::fat::disk_added(d);
}

/// Negative checks every driver must pass: requests past the end, ones whose
/// end overflows, and lengths that are not whole sectors are refused (read
/// only, so nothing on the disk changes).
fn check_ranges(d: &dyn BlockDevice) {
    let mut one = [0u8; 512];
    let mut two = [0u8; 1024];
    let mut odd = [0u8; 100];
    let n = d.sectors();
    let ok =
        d.read(n, &mut one).is_err() && d.read(u64::MAX, &mut one).is_err() && d.read(n.saturating_sub(1), &mut two).is_err() && d.read(0, &mut odd).is_err();
    if ok {
        klog!("block: {}: range checks ok", d.name());
    } else {
        klog!("block: {}: range checks FAILED", d.name());
    }
}

pub fn unregister(name: &str) {
    DISKS.lock().retain(|d| d.name() != name);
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
                    // A corrupt entry (end before start, or past the disk) is skipped.
                    if last < first || last >= d.sectors() {
                        continue;
                    }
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
        if kind != 0 && len != 0 && start.checked_add(len).is_some_and(|e| e <= d.sectors()) {
            out.push(Arc::new(Partition { dev: d.clone(), start, len, index: i + 1 }));
        }
    }
    if out.is_empty() {
        out.push(d.clone());
    }
    out
}
