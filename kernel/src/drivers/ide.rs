//! Parallel ATA (IDE) disks on a PCI IDE controller (class 01.01), such as the
//! PIIX/ICH IDE function of older PCs and QEMU's `piix3-ide`.
//!
//! Written from the ATA/ATAPI command set: IDENTIFY DEVICE, then PIO
//! READ/WRITE SECTORS (EXT for 48-bit addresses when the drive has them) and
//! FLUSH CACHE. Channels in compatibility mode use the legacy ports
//! (0x1F0/0x3F6 and 0x170/0x376), channels in native mode their BARs. The
//! drive's interrupt is disabled (nIEN) and status is polled; each command has
//! a time limit, so a missing or stuck drive gives an error, not a hang.
//! ATAPI devices (CD/DVD) are skipped. I/O ports exist on x86 only.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::arch::port::{inb, inw, outb, outw};
use crate::drivers::block::BlockDevice;
use crate::drivers::pci::PciDevice;
use crate::sched::Mutex;

// Command block registers (offsets from the I/O base).
const DATA: u16 = 0;
const ERROR: u16 = 1;
const COUNT: u16 = 2;
const LBA0: u16 = 3;
const LBA1: u16 = 4;
const LBA2: u16 = 5;
const DRIVE: u16 = 6;
const CMD: u16 = 7; // status when read

const ST_ERR: u8 = 1 << 0;
const ST_DRQ: u8 = 1 << 3;
const ST_DF: u8 = 1 << 5;
const ST_BSY: u8 = 1 << 7;

const CTL_NIEN: u8 = 1 << 1;

const C_IDENTIFY: u8 = 0xec;
const C_READ: u8 = 0x20;
const C_READ_EXT: u8 = 0x24;
const C_WRITE: u8 = 0x30;
const C_WRITE_EXT: u8 = 0x34;
const C_FLUSH: u8 = 0xe7;
const C_FLUSH_EXT: u8 = 0xea;

/// Time limit for one step of a command.
const TIMEOUT_NS: u64 = 5_000_000_000;
/// Sectors per command (well under the LBA28 limit of 256).
const MAX_SECTORS: usize = 128;

/// One channel (its two drives share the registers).
struct Channel {
    io: u16,
    ctl: u16,
    lock: Mutex<()>,
}

pub struct IdeDisk {
    ch: Arc<Channel>,
    slave: bool,
    lba48: bool,
    sectors: u64,
    name: String,
    model: String,
}

impl Channel {
    fn status(&self) -> u8 {
        unsafe { inb(self.io + CMD) }
    }
    /// About 400 ns: four reads of the alternate status register.
    fn delay(&self) {
        for _ in 0..4 {
            unsafe { inb(self.ctl) };
        }
    }
    fn wait_not_busy(&self) -> Result<u8, ()> {
        let deadline = crate::hal::now_ns() + TIMEOUT_NS;
        loop {
            let s = self.status();
            if s == 0xff {
                return Err(()); // nothing on the bus
            }
            if s & ST_BSY == 0 {
                return Ok(s);
            }
            if crate::hal::now_ns() > deadline {
                return Err(());
            }
            core::hint::spin_loop();
        }
    }
    /// Wait until the drive asks for (or offers) data.
    fn wait_drq(&self) -> Result<(), ()> {
        let deadline = crate::hal::now_ns() + TIMEOUT_NS;
        loop {
            let s = self.status();
            if s & ST_BSY == 0 {
                if s & (ST_ERR | ST_DF) != 0 {
                    return Err(());
                }
                if s & ST_DRQ != 0 {
                    return Ok(());
                }
            }
            if crate::hal::now_ns() > deadline {
                return Err(());
            }
            core::hint::spin_loop();
        }
    }
    fn select(&self, slave: bool, bits: u8) {
        unsafe { outb(self.io + DRIVE, bits | (slave as u8) << 4) };
        self.delay();
    }
}

impl IdeDisk {
    /// Program the address and count, then issue `cmd`.
    fn command(&self, lba: u64, count: usize, cmd28: u8, cmd48: u8) -> Result<(), ()> {
        let ch = &self.ch;
        ch.wait_not_busy()?;
        unsafe {
            if self.lba48 {
                ch.select(self.slave, 0x40);
                outb(ch.io + COUNT, (count >> 8) as u8);
                outb(ch.io + LBA0, (lba >> 24) as u8);
                outb(ch.io + LBA1, (lba >> 32) as u8);
                outb(ch.io + LBA2, (lba >> 40) as u8);
                outb(ch.io + COUNT, count as u8);
                outb(ch.io + LBA0, lba as u8);
                outb(ch.io + LBA1, (lba >> 8) as u8);
                outb(ch.io + LBA2, (lba >> 16) as u8);
                outb(ch.io + CMD, cmd48);
            } else {
                ch.select(self.slave, 0xe0 | ((lba >> 24) & 0xf) as u8);
                outb(ch.io + COUNT, count as u8);
                outb(ch.io + LBA0, lba as u8);
                outb(ch.io + LBA1, (lba >> 8) as u8);
                outb(ch.io + LBA2, (lba >> 16) as u8);
                outb(ch.io + CMD, cmd28);
            }
        }
        ch.delay();
        Ok(())
    }

    fn check_range(&self, lba: u64, len: usize) -> Result<usize, ()> {
        let n = (len / 512) as u64;
        if !crate::drivers::block::in_range(lba, len, self.sectors) || (!self.lba48 && lba + n > 1 << 28) {
            return Err(());
        }
        Ok(n as usize)
    }
}

impl BlockDevice for IdeDisk {
    fn name(&self) -> String {
        self.name.clone()
    }
    fn sectors(&self) -> u64 {
        self.sectors
    }
    fn model(&self) -> String {
        self.model.clone()
    }
    fn read(&self, lba: u64, buf: &mut [u8]) -> Result<(), ()> {
        let n = self.check_range(lba, buf.len())?;
        let _g = self.ch.lock.lock();
        let mut done = 0;
        while done < n {
            let k = (n - done).min(MAX_SECTORS);
            self.command(lba + done as u64, k, C_READ, C_READ_EXT)?;
            for s in 0..k {
                self.ch.wait_drq()?;
                let sec = &mut buf[(done + s) * 512..(done + s + 1) * 512];
                for w in sec.chunks_exact_mut(2) {
                    let v = unsafe { inw(self.ch.io + DATA) };
                    w.copy_from_slice(&v.to_le_bytes());
                }
                self.ch.delay();
            }
            done += k;
        }
        Ok(())
    }
    fn write(&self, lba: u64, buf: &[u8]) -> Result<(), ()> {
        let n = self.check_range(lba, buf.len())?;
        let _g = self.ch.lock.lock();
        let mut done = 0;
        while done < n {
            let k = (n - done).min(MAX_SECTORS);
            self.command(lba + done as u64, k, C_WRITE, C_WRITE_EXT)?;
            for s in 0..k {
                self.ch.wait_drq()?;
                let sec = &buf[(done + s) * 512..(done + s + 1) * 512];
                for w in sec.chunks_exact(2) {
                    unsafe { outw(self.ch.io + DATA, u16::from_le_bytes([w[0], w[1]])) };
                }
                self.ch.delay();
            }
            let st = self.ch.wait_not_busy()?;
            if st & (ST_ERR | ST_DF) != 0 {
                return Err(());
            }
            done += k;
        }
        Ok(())
    }
    fn flush(&self) -> Result<(), ()> {
        let _g = self.ch.lock.lock();
        self.ch.wait_not_busy()?;
        self.ch.select(self.slave, if self.lba48 { 0x40 } else { 0xe0 });
        unsafe { outb(self.ch.io + CMD, if self.lba48 { C_FLUSH_EXT } else { C_FLUSH }) };
        self.ch.delay();
        let st = self.ch.wait_not_busy()?;
        if st & (ST_ERR | ST_DF) != 0 { Err(()) } else { Ok(()) }
    }
}

/// IDENTIFY DEVICE on one drive: (words) or `None` for no drive / ATAPI.
fn identify(ch: &Channel, slave: bool) -> Option<[u16; 256]> {
    ch.select(slave, 0xa0);
    unsafe {
        outb(ch.io + COUNT, 0);
        outb(ch.io + LBA0, 0);
        outb(ch.io + LBA1, 0);
        outb(ch.io + LBA2, 0);
        outb(ch.io + CMD, C_IDENTIFY);
    }
    ch.delay();
    if ch.status() == 0 || ch.status() == 0xff {
        return None;
    }
    ch.wait_not_busy().ok()?;
    // ATAPI and SATA devices answer with a signature in LBA1/LBA2.
    let (mid, high) = unsafe { (inb(ch.io + LBA1), inb(ch.io + LBA2)) };
    if mid != 0 || high != 0 {
        return None;
    }
    ch.wait_drq().ok()?;
    let mut w = [0u16; 256];
    for x in w.iter_mut() {
        *x = unsafe { inw(ch.io + DATA) };
    }
    let _ = unsafe { inb(ch.io + ERROR) };
    Some(w)
}

fn model(w: &[u16; 256]) -> String {
    let mut s = String::new();
    for x in &w[27..47] {
        s.push((x >> 8) as u8 as char);
        s.push((x & 0xff) as u8 as char);
    }
    String::from(s.trim())
}

/// Find the drives on a PCI IDE controller and register them as disks.
pub fn probe(pci: PciDevice) {
    pci.enable(true);
    let native = |bit: u8| pci.prog_if & bit != 0;
    let mut channels = Vec::new();
    // Channel 0: native mode bit 0 (BAR0 command, BAR1 control); channel 1: bit 2.
    for (i, (bit, bar, legacy_io, legacy_ctl)) in [(1u8, 0usize, 0x1f0u16, 0x3f6u16), (4, 2, 0x170, 0x376)].into_iter().enumerate() {
        let ports = if native(bit) {
            match (pci.bar(bar), pci.bar(bar + 1)) {
                (Some((io, _, true)), Some((ctl, _, true))) => Some((io as u16, ctl as u16 + 2)),
                _ => None,
            }
        } else {
            Some((legacy_io, legacy_ctl))
        };
        if let Some((io, ctl)) = ports {
            channels.push((i, Arc::new(Channel { io, ctl, lock: Mutex::new(()) })));
        }
    }
    for (ci, ch) in channels {
        // No interrupts from the drives: the driver polls.
        unsafe { outb(ch.ctl, CTL_NIEN) };
        for slave in [false, true] {
            let Some(w) = identify(&ch, slave) else { continue };
            let lba48 = w[83] & (1 << 10) != 0;
            let sectors = if lba48 {
                w[100] as u64 | (w[101] as u64) << 16 | (w[102] as u64) << 32 | (w[103] as u64) << 48
            } else {
                w[60] as u64 | (w[61] as u64) << 16
            };
            if sectors == 0 {
                continue;
            }
            let name = alloc::format!("ide{}", ci * 2 + slave as usize);
            let d = Arc::new(IdeDisk { ch: ch.clone(), slave, lba48, sectors, name, model: model(&w) });
            klog!("ide: {} ({}): '{}', {} sectors{}", d.name, if slave { "slave" } else { "master" }, d.model, d.sectors, if lba48 { ", LBA48" } else { "" });
            crate::drivers::block::register(d);
        }
    }
}
