//! USB mass storage, Bulk-Only Transport with the SCSI transparent command
//! set (class 08, subclass 06, protocol 50): flash drives, card readers and
//! USB disks. Each LUN 0 is exposed as a removable block device `usbN`, which
//! the block layer mounts on /usb when it holds a FAT volume.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use super::xhci::{ClassDriver, Device};
use super::{InterfaceDesc, KIND_BULK, RT_CLASS_IFACE_IN, RT_CLASS_IFACE_OUT, UsbError};
use crate::drivers::block::{self, BlockDevice};
use crate::drivers::virtio::DmaBuf;
use crate::sched::{self, Mutex};

const REQ_GET_MAX_LUN: u8 = 0xfe;
const REQ_BOMS_RESET: u8 = 0xff;
const CBW_SIG: u32 = 0x4342_5355; // "USBC"
const CSW_SIG: u32 = 0x5342_5355; // "USBS"
/// Largest data phase per command.
const MAX_XFER: usize = 64 * 1024;
const CSW_OFF: usize = 512;
const IO_TIMEOUT_MS: u64 = 20_000;

static COUNT: AtomicUsize = AtomicUsize::new(0);

pub fn matches(i: &InterfaceDesc) -> bool {
    i.class == 8 && i.subclass == 6 && i.protocol == 0x50 && i.find_ep(KIND_BULK, true).is_some() && i.find_ep(KIND_BULK, false).is_some()
}

#[derive(Debug)]
enum ScsiError {
    /// CHECK CONDITION: the command failed, sense data explains why.
    Check,
    Usb(UsbError),
    Protocol,
}

struct Inner {
    /// CBW at 0, CSW at CSW_OFF.
    cmd: DmaBuf,
    data: DmaBuf,
    tag: u32,
}

pub struct UsbStorage {
    dev: Arc<Device>,
    iface: u8,
    ep_in: u8,
    ep_out: u8,
    lun: u8,
    inner: Mutex<Inner>,
    block_size: u32,
    blocks: u64,
    name: String,
    gone: AtomicBool,
}

impl UsbStorage {
    /// Run one SCSI command through CBW / data / CSW. Returns the number of
    /// data bytes transferred (into or out of `inner.data`).
    fn bot(&self, inner: &mut Inner, cdb: &[u8], len: usize, dir_in: bool) -> Result<usize, ScsiError> {
        if self.gone.load(Ordering::Relaxed) || self.dev.is_gone() {
            return Err(ScsiError::Usb(UsbError::Gone));
        }
        inner.tag = inner.tag.wrapping_add(1);
        let tag = inner.tag;
        let cbw = inner.cmd.as_mut_slice();
        cbw[..31].fill(0);
        cbw[0..4].copy_from_slice(&CBW_SIG.to_le_bytes());
        cbw[4..8].copy_from_slice(&tag.to_le_bytes());
        cbw[8..12].copy_from_slice(&(len as u32).to_le_bytes());
        cbw[12] = if dir_in { 0x80 } else { 0 };
        cbw[13] = self.lun;
        cbw[14] = cdb.len() as u8;
        cbw[15..15 + cdb.len()].copy_from_slice(cdb);
        if let Err(e) = self.dev.bulk(self.ep_out, &inner.cmd, 0, 31, 5000) {
            self.reset_recovery();
            return Err(ScsiError::Usb(e));
        }

        let mut done = 0;
        if len > 0 {
            let ep = if dir_in { self.ep_in } else { self.ep_out };
            match self.dev.bulk(ep, &inner.data, 0, len, IO_TIMEOUT_MS) {
                Ok(n) => done = n,
                // A stalled data phase still ends with a CSW.
                Err(UsbError::Stall) => {
                    let _ = self.dev.clear_halt(ep);
                }
                Err(e) => {
                    self.reset_recovery();
                    return Err(ScsiError::Usb(e));
                }
            }
        }

        let mut csw = self.dev.bulk(self.ep_in, &inner.cmd, CSW_OFF, 13, 5000);
        if csw == Err(UsbError::Stall) {
            let _ = self.dev.clear_halt(self.ep_in);
            csw = self.dev.bulk(self.ep_in, &inner.cmd, CSW_OFF, 13, 5000);
        }
        let n = match csw {
            Ok(n) => n,
            Err(e) => {
                self.reset_recovery();
                return Err(ScsiError::Usb(e));
            }
        };
        let c = &inner.cmd.as_slice()[CSW_OFF..CSW_OFF + 13];
        let sig = u32::from_le_bytes(c[0..4].try_into().unwrap());
        let ctag = u32::from_le_bytes(c[4..8].try_into().unwrap());
        let residue = u32::from_le_bytes(c[8..12].try_into().unwrap()) as usize;
        if n != 13 || sig != CSW_SIG || ctag != tag {
            klog!("{}: invalid CSW", self.name);
            self.reset_recovery();
            return Err(ScsiError::Protocol);
        }
        match c[12] {
            0 => Ok(done.min(len.saturating_sub(residue))),
            1 => Err(ScsiError::Check),
            _ => {
                klog!("{}: phase error", self.name);
                self.reset_recovery();
                Err(ScsiError::Protocol)
            }
        }
    }

    /// Bulk-Only Mass Storage Reset followed by clearing both endpoints.
    fn reset_recovery(&self) {
        if self.dev.is_gone() {
            return;
        }
        let _ = self.dev.control_out(RT_CLASS_IFACE_OUT, REQ_BOMS_RESET, 0, self.iface as u16, &[]);
        let _ = self.dev.clear_halt(self.ep_in);
        let _ = self.dev.clear_halt(self.ep_out);
    }

    /// REQUEST SENSE: (sense key, ASC, ASCQ).
    fn sense(&self, inner: &mut Inner) -> Option<(u8, u8, u8)> {
        let n = self.bot(inner, &[0x03, 0, 0, 0, 18, 0], 18, true).ok()?;
        let s = inner.data.as_slice();
        (n >= 14).then(|| (s[2] & 0xf, s[12], s[13]))
    }

    /// Run a command, retrying after CHECK CONDITION (e.g. unit attention).
    fn command(&self, inner: &mut Inner, cdb: &[u8], len: usize, dir_in: bool) -> Result<usize, ScsiError> {
        let mut tries = 0;
        loop {
            match self.bot(inner, cdb, len, dir_in) {
                Err(ScsiError::Check) if tries < 3 => {
                    let s = self.sense(inner);
                    if tries == 2 {
                        klog!("{}: command {:#04x} failed, sense {:?}", self.name, cdb[0], s);
                    }
                }
                Err(ScsiError::Usb(UsbError::Gone)) => return Err(ScsiError::Usb(UsbError::Gone)),
                Err(e) if tries < 1 => {
                    klog!("{}: command {:#04x}: {:?}, retrying", self.name, cdb[0], e)
                }
                r => return r,
            }
            tries += 1;
        }
    }

    /// Read or write `count` device blocks at `lba` through `inner.data`.
    fn rw_blocks(&self, inner: &mut Inner, lba: u64, count: u32, write: bool) -> Result<(), ()> {
        let len = count as usize * self.block_size as usize;
        let cdb: alloc::vec::Vec<u8> = if lba + count as u64 <= u32::MAX as u64 && count <= 0xffff {
            let mut c = alloc::vec![0u8; 10];
            c[0] = if write { 0x2a } else { 0x28 };
            c[2..6].copy_from_slice(&(lba as u32).to_be_bytes());
            c[7..9].copy_from_slice(&(count as u16).to_be_bytes());
            c
        } else {
            let mut c = alloc::vec![0u8; 16];
            c[0] = if write { 0x8a } else { 0x88 };
            c[2..10].copy_from_slice(&lba.to_be_bytes());
            c[10..14].copy_from_slice(&count.to_be_bytes());
            c
        };
        match self.command(inner, &cdb, len, !write) {
            Ok(n) if n == len => Ok(()),
            Ok(n) => {
                klog!("{}: short {} at {} ({} of {} bytes)", self.name, if write { "write" } else { "read" }, lba, n, len);
                Err(())
            }
            Err(ScsiError::Usb(UsbError::Gone)) => Err(()),
            Err(e) => {
                klog!("{}: {} at {} failed: {:?}", self.name, if write { "write" } else { "read" }, lba, e);
                Err(())
            }
        }
    }

    /// Transfer the 512-byte-sector range starting at `lba` to/from `buf`,
    /// handling device block sizes other than 512 (read-modify-write).
    fn io(&self, lba: u64, buf: &mut [u8], src: Option<&[u8]>) -> Result<(), ()> {
        if self.gone.load(Ordering::Relaxed) {
            return Err(());
        }
        let bs = self.block_size as u64;
        let len = if let Some(s) = src { s.len() } else { buf.len() };
        if !crate::drivers::block::in_range(lba, len, self.blocks * bs / 512) {
            return Err(());
        }
        let start = lba * 512;
        let end = start + len as u64;
        let mut inner = self.inner.lock();
        let max_blocks = (MAX_XFER as u64 / bs).max(1);
        let mut pos = start;
        while pos < end {
            let blk = pos / bs;
            let skip = (pos % bs) as usize;
            let nblk = ((end - blk * bs).div_ceil(bs)).min(max_blocks);
            let span = (nblk * bs) as usize;
            let n = (span - skip).min((end - pos) as usize);
            let done = (pos - start) as usize;
            match src {
                None => {
                    self.rw_blocks(&mut inner, blk, nblk as u32, false)?;
                    buf[done..done + n].copy_from_slice(&inner.data.as_slice()[skip..skip + n]);
                }
                Some(s) => {
                    if skip != 0 || n != span {
                        self.rw_blocks(&mut inner, blk, nblk as u32, false)?;
                    }
                    inner.data.as_mut_slice()[skip..skip + n].copy_from_slice(&s[done..done + n]);
                    self.rw_blocks(&mut inner, blk, nblk as u32, true)?;
                }
            }
            pos += n as u64;
        }
        Ok(())
    }
}

impl BlockDevice for UsbStorage {
    fn name(&self) -> String {
        self.name.clone()
    }
    fn sectors(&self) -> u64 {
        self.blocks * self.block_size as u64 / 512
    }
    fn read(&self, lba: u64, buf: &mut [u8]) -> Result<(), ()> {
        self.io(lba, buf, None)
    }
    fn write(&self, lba: u64, buf: &[u8]) -> Result<(), ()> {
        self.io(lba, &mut [], Some(buf))
    }
    fn flush(&self) -> Result<(), ()> {
        if self.gone.load(Ordering::Relaxed) {
            return Err(());
        }
        let mut inner = self.inner.lock();
        // SYNCHRONIZE CACHE(10); devices without a cache may reject it.
        match self.bot(&mut inner, &[0x35, 0, 0, 0, 0, 0, 0, 0, 0, 0], 0, false) {
            Err(ScsiError::Usb(_)) => Err(()),
            _ => Ok(()),
        }
    }
    fn removable(&self) -> bool {
        true
    }
}

struct StorageDriver(Arc<UsbStorage>);

impl ClassDriver for StorageDriver {
    fn detach(&self) {
        let s = &self.0;
        s.gone.store(true, Ordering::Relaxed);
        crate::fs::fat::disk_removed(&s.name);
        block::unregister(&s.name);
        klog!("usb-storage: {} removed", s.name);
    }
}

fn ascii(b: &[u8]) -> String {
    let s: String = b.iter().map(|&c| if (0x20..0x7f).contains(&c) { c as char } else { ' ' }).collect();
    String::from(s.trim())
}

pub fn attach(dev: &Arc<Device>, i: &InterfaceDesc) -> Option<Box<dyn ClassDriver>> {
    let ep_in = i.find_ep(KIND_BULK, true)?.address;
    let ep_out = i.find_ep(KIND_BULK, false)?.address;
    // Get Max LUN; devices with a single LUN may STALL it.
    let mut b = [0u8; 1];
    let luns = match dev.control_in(RT_CLASS_IFACE_IN, REQ_GET_MAX_LUN, 0, i.number as u16, &mut b) {
        Ok(1) => b[0] as u32 + 1,
        _ => 1,
    };
    let mut s = UsbStorage {
        dev: dev.clone(),
        iface: i.number,
        ep_in,
        ep_out,
        lun: 0,
        inner: Mutex::new(Inner { cmd: DmaBuf::new(1024)?, data: DmaBuf::new(MAX_XFER)?, tag: 0 }),
        block_size: 512,
        blocks: 0,
        name: String::new(),
        gone: AtomicBool::new(false),
    };
    let mut inner = s.inner.lock();

    // INQUIRY
    let (vendor, product, removable) = match s.command(&mut inner, &[0x12, 0, 0, 0, 36, 0], 36, true) {
        Ok(n) if n >= 32 => {
            let d = inner.data.as_slice();
            if d[0] & 0x1f != 0 {
                klog!("usb-storage: slot {}: not a direct-access device (type {:#x})", dev.slot, d[0] & 0x1f);
                return None;
            }
            (ascii(&d[8..16]), ascii(&d[16..32]), d[1] & 0x80 != 0)
        }
        r => {
            klog!("usb-storage: slot {}: INQUIRY failed ({:?})", dev.slot, r.err());
            return None;
        }
    };

    // TEST UNIT READY until the medium is ready (card readers can take a while).
    let mut ready = false;
    for _ in 0..30 {
        match s.bot(&mut inner, &[0, 0, 0, 0, 0, 0], 0, false) {
            Ok(_) => {
                ready = true;
                break;
            }
            Err(ScsiError::Usb(UsbError::Gone)) => return None,
            Err(_) => {
                let _ = s.sense(&mut inner);
                sched::sleep_ms(100);
            }
        }
    }
    if !ready {
        klog!("usb-storage: slot {}: '{} {}' has no medium", dev.slot, vendor, product);
        return None;
    }

    // READ CAPACITY(10), or (16) for disks of 2 TiB and more.
    let (mut last, mut bs) = match s.command(&mut inner, &[0x25, 0, 0, 0, 0, 0, 0, 0, 0, 0], 8, true) {
        Ok(8) => {
            let d = inner.data.as_slice();
            (u32::from_be_bytes(d[0..4].try_into().unwrap()) as u64, u32::from_be_bytes(d[4..8].try_into().unwrap()))
        }
        r => {
            klog!("usb-storage: slot {}: READ CAPACITY failed ({:?})", dev.slot, r.err());
            return None;
        }
    };
    if last == 0xffff_ffff {
        let mut cdb = [0u8; 16];
        cdb[0] = 0x9e;
        cdb[1] = 0x10;
        cdb[13] = 32;
        if let Ok(n) = s.command(&mut inner, &cdb, 32, true)
            && n >= 12
        {
            let d = inner.data.as_slice();
            last = u64::from_be_bytes(d[0..8].try_into().unwrap());
            bs = u32::from_be_bytes(d[8..12].try_into().unwrap());
        }
    }
    if !(512..=65536).contains(&bs) || bs % 512 != 0 {
        klog!("usb-storage: slot {}: unsupported block size {}", dev.slot, bs);
        return None;
    }
    drop(inner);
    s.block_size = bs;
    s.blocks = last + 1;
    s.name = alloc::format!("usb{}", COUNT.fetch_add(1, Ordering::Relaxed));
    klog!(
        "usb-storage: {}: '{} {}' {} MiB ({} x {} bytes){}, {} LUN(s)",
        s.name,
        vendor,
        product,
        (s.blocks * bs as u64) >> 20,
        s.blocks,
        bs,
        if removable { ", removable medium" } else { "" },
        luns
    );
    let s = Arc::new(s);
    block::register(s.clone());
    Some(Box::new(StorageDriver(s)))
}
