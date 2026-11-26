//! AHCI 1.x SATA host bus adapter driver (PCI class 01.06.01).
//!
//! Supports ATA disks on every implemented port (ATAPI, port multipliers and
//! enclosure bridges are ignored). Each disk uses a single command slot and a
//! physically contiguous bounce buffer; requests larger than the buffer are
//! split. Completion is signalled by the HBA interrupt (MSI on x86, INTx on
//! ARM) when available, with polling as a fallback. Errors reported in the
//! port's task file trigger a port reset and are returned as `Err`.
//!
//! The HBA itself is not reset: firmware may have brought links up (and real
//! controllers can take seconds to re-train after a reset), so ports are just
//! stopped, reprogrammed and restarted.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

use super::pci::PciDevice;
use super::virtio::{DmaBuf, IrqSignal, dma_barrier};
use crate::drivers::block::BlockDevice;
use crate::sched::Mutex;

// ---- HBA registers -----------------------------------------------------------------

const CAP: usize = 0x00;
const GHC: usize = 0x04;
const IS: usize = 0x08;
const PI: usize = 0x0c;
const VS: usize = 0x10;
const CAP2: usize = 0x24;
const BOHC: usize = 0x28;

const CAP_S64A: u32 = 1 << 31;
const CAP_SSS: u32 = 1 << 27;
const CAP2_BOH: u32 = 1 << 0;
const GHC_IE: u32 = 1 << 1;
const GHC_AE: u32 = 1 << 31;
const BOHC_BOS: u32 = 1 << 0;
const BOHC_OOS: u32 = 1 << 1;
const BOHC_BB: u32 = 1 << 4;

// ---- port registers (offset from 0x100 + port * 0x80) ------------------------------

const P_CLB: usize = 0x00;
const P_CLBU: usize = 0x04;
const P_FB: usize = 0x08;
const P_FBU: usize = 0x0c;
const P_IS: usize = 0x10;
const P_IE: usize = 0x14;
const P_CMD: usize = 0x18;
const P_TFD: usize = 0x20;
const P_SIG: usize = 0x24;
const P_SSTS: usize = 0x28;
const P_SCTL: usize = 0x2c;
const P_SERR: usize = 0x30;
const P_CI: usize = 0x38;

const CMD_ST: u32 = 1 << 0;
const CMD_SUD: u32 = 1 << 1;
const CMD_POD: u32 = 1 << 2;
const CMD_FRE: u32 = 1 << 4;
const CMD_FR: u32 = 1 << 14;
const CMD_CR: u32 = 1 << 15;

const TFD_ERR: u32 = 1 << 0;
const TFD_DRQ: u32 = 1 << 3;
const TFD_BSY: u32 = 1 << 7;

/// Port interrupt status bits we enable: D2H register FIS, PIO setup, DMA
/// setup, set device bits, descriptor processed, and the error conditions.
const PIS_DONE: u32 = 0x0000_002f;
/// Error bits: overflow, interface non-fatal/fatal, host bus data/fatal, task file.
const PIS_ERR: u32 = (1 << 24) | (1 << 26) | (1 << 27) | (1 << 28) | (1 << 29) | (1 << 30);

const SIG_ATA: u32 = 0x0000_0101;
const SIG_ATAPI: u32 = 0xeb14_0101;
const SIG_SEMB: u32 = 0xc33c_0101;
const SIG_PM: u32 = 0x9669_0101;

// ---- ATA commands ------------------------------------------------------------------

const ATA_IDENTIFY: u8 = 0xec;
const ATA_READ_DMA: u8 = 0xc8;
const ATA_WRITE_DMA: u8 = 0xca;
const ATA_READ_DMA_EXT: u8 = 0x25;
const ATA_WRITE_DMA_EXT: u8 = 0x35;
const ATA_FLUSH: u8 = 0xe7;
const ATA_FLUSH_EXT: u8 = 0xea;

/// Bounce buffer size = largest single transfer (256 sectors).
const MAX_XFER: usize = 128 * 1024;
/// Bytes covered by one PRDT entry (the hardware limit is 4 MiB).
const PRD_CHUNK: usize = 64 * 1024;

/// Layout of the per-port DMA page: command list (32 headers, 1 KiB aligned),
/// received-FIS area (256 B aligned) and the command table for slot 0
/// (128 B aligned: 64 B CFIS, 16 B ATAPI command, reserved, then the PRDT).
const CLB_OFF: usize = 0x000;
const FB_OFF: usize = 0x400;
const CTBA_OFF: usize = 0x800;
const PRDT_OFF: usize = CTBA_OFF + 0x80;

const IO_TIMEOUT_MS: u64 = 10_000;
static COUNT: AtomicUsize = AtomicUsize::new(0);

#[inline]
fn rd(addr: usize) -> u32 {
    unsafe { (addr as *const u32).read_volatile() }
}

#[inline]
fn wr(addr: usize, v: u32) {
    unsafe { (addr as *mut u32).write_volatile(v) }
}

/// Spin until `cond` holds or `ms` milliseconds pass.
fn spin_until(ms: u64, mut cond: impl FnMut() -> bool) -> bool {
    let deadline = crate::hal::now_ns() + ms * 1_000_000;
    loop {
        if cond() {
            return true;
        }
        if crate::hal::now_ns() > deadline {
            return false;
        }
        core::hint::spin_loop();
    }
}

/// Interrupt context shared by all ports of one HBA.
struct HbaIrq {
    abar: usize,
    /// Port interrupt status bits collected by the handler (it must clear the
    /// hardware register to deassert a level-triggered line).
    status: [AtomicU32; 32],
    sig: &'static IrqSignal,
}

fn hba_irq(ctx: usize) {
    let h = unsafe { &*(ctx as *const HbaIrq) };
    let is = rd(h.abar + IS);
    if is == 0 {
        return; // shared line, not ours
    }
    for p in 0..32 {
        if is & (1 << p) != 0 {
            let pr = h.abar + 0x100 + p * 0x80;
            let v = rd(pr + P_IS);
            wr(pr + P_IS, v);
            h.status[p].fetch_or(v, Ordering::AcqRel);
        }
    }
    wr(h.abar + IS, is);
    IrqSignal::handler(h.sig.ctx());
}

struct Inner {
    /// Command list, FIS area and command table.
    mem: DmaBuf,
    /// Bounce buffer for data.
    data: DmaBuf,
}

pub struct AhciDisk {
    port: usize,
    regs: usize, // virtual address of this port's registers
    irq: &'static HbaIrq,
    has_irq: bool,
    inner: Mutex<Inner>,
    sectors: u64,
    lba48: bool,
    name: String,
    model: String,
}

unsafe impl Send for AhciDisk {}
unsafe impl Sync for AhciDisk {}

/// Stop the command engine and FIS receive. Returns false if the port hangs.
fn stop_port(pr: usize) -> bool {
    let cmd = rd(pr + P_CMD);
    if cmd & CMD_ST != 0 {
        wr(pr + P_CMD, cmd & !CMD_ST);
    }
    if !spin_until(500, || rd(pr + P_CMD) & CMD_CR == 0) {
        return false;
    }
    let cmd = rd(pr + P_CMD);
    if cmd & CMD_FRE != 0 {
        wr(pr + P_CMD, cmd & !CMD_FRE);
    }
    spin_until(500, || rd(pr + P_CMD) & CMD_FR == 0)
}

/// Enable FIS receive, then start the command engine once the device is idle.
fn start_port(pr: usize) -> bool {
    wr(pr + P_CMD, rd(pr + P_CMD) | CMD_FRE);
    if !spin_until(1000, || rd(pr + P_TFD) & (TFD_BSY | TFD_DRQ) == 0) {
        return false;
    }
    wr(pr + P_CMD, rd(pr + P_CMD) | CMD_ST);
    true
}

/// COMRESET the link and wait for the device to come back.
fn comreset(pr: usize) -> bool {
    let sctl = rd(pr + P_SCTL) & !0xf;
    wr(pr + P_SCTL, sctl | 1);
    crate::hal::udelay(1500);
    wr(pr + P_SCTL, sctl);
    let ok = spin_until(1000, || rd(pr + P_SSTS) & 0xf == 3);
    wr(pr + P_SERR, 0xffff_ffff);
    ok
}

/// Copy an ATA IDENTIFY string (byte-swapped words) and trim it.
fn ata_string(id: &[u8], word: usize, words: usize) -> String {
    let mut s = String::new();
    for w in 0..words {
        let i = (word + w) * 2;
        for c in [id[i + 1], id[i]] {
            s.push(if (0x20..0x7f).contains(&c) { c as char } else { ' ' });
        }
    }
    String::from(s.trim())
}

impl AhciDisk {
    /// Issue one command on slot 0 and wait for it. `len` bytes of the bounce
    /// buffer are transferred (to the device for the write commands).
    fn command(&self, inner: &mut Inner, cmd: u8, lba: u64, count: u16, len: usize) -> Result<(), ()> {
        let write = cmd == ATA_WRITE_DMA || cmd == ATA_WRITE_DMA_EXT;
        let timeout_ms = match cmd {
            ATA_FLUSH | ATA_FLUSH_EXT => 30_000,
            ATA_IDENTIFY => 5_000,
            _ => IO_TIMEOUT_MS,
        };
        let pr = self.regs;
        let mem = &inner.mem;
        let prdtl = len.div_ceil(PRD_CHUNK);
        // Command table: register host-to-device FIS.
        let fis = mem.ptr::<u8>(CTBA_OFF);
        unsafe {
            core::ptr::write_bytes(fis, 0, 0x80);
            let dev = if cmd == ATA_IDENTIFY || cmd == ATA_FLUSH || cmd == ATA_FLUSH_EXT {
                0
            } else if self.lba48 {
                0x40
            } else {
                0x40 | ((lba >> 24) & 0xf) as u8
            };
            let b = [
                0x27, // FIS type: register H2D
                0x80, // command (not control)
                cmd,
                0, // features
                lba as u8,
                (lba >> 8) as u8,
                (lba >> 16) as u8,
                dev,
                (lba >> 24) as u8,
                (lba >> 32) as u8,
                (lba >> 40) as u8,
                0, // features (exp)
                count as u8,
                (count >> 8) as u8,
                0, // ICC
                0, // control
            ];
            for (i, v) in b.iter().enumerate() {
                fis.add(i).write_volatile(*v);
            }
            // PRDT
            for i in 0..prdtl {
                let e = mem.ptr::<u32>(PRDT_OFF + i * 16);
                let pa = inner.data.pa + i * PRD_CHUNK;
                let n = (len - i * PRD_CHUNK).min(PRD_CHUNK);
                e.write_volatile(pa as u32);
                e.add(1).write_volatile((pa as u64 >> 32) as u32);
                e.add(2).write_volatile(0);
                e.add(3).write_volatile((n as u32 - 1) | if i + 1 == prdtl { 1 << 31 } else { 0 });
            }
            // Command header for slot 0: CFL = 5 dwords, W, PRDTL.
            let h = mem.ptr::<u32>(CLB_OFF);
            let ctba = mem.pa + CTBA_OFF;
            h.write_volatile(5 | if write { 1 << 6 } else { 0 } | (prdtl as u32) << 16);
            h.add(1).write_volatile(0);
            h.add(2).write_volatile(ctba as u32);
            h.add(3).write_volatile((ctba as u64 >> 32) as u32);
        }
        let st = &self.irq.status[self.port];
        st.store(0, Ordering::Relaxed);
        wr(pr + P_IS, rd(pr + P_IS));
        dma_barrier();
        wr(pr + P_CI, 1);
        let failed = || (rd(pr + P_IS) | st.load(Ordering::Acquire)) & PIS_ERR != 0;
        let ok = self.irq.sig.wait(self.has_irq, timeout_ms, || rd(pr + P_CI) & 1 == 0 || failed());
        dma_barrier();
        let tfd = rd(pr + P_TFD);
        if !ok || failed() || tfd & (TFD_ERR | TFD_BSY | TFD_DRQ) != 0 {
            let is = rd(pr + P_IS) | st.load(Ordering::Acquire);
            klog!(
                "{}: command {:#04x} lba {} failed ({}, IS {:#x}, TFD {:#x}, SERR {:#x})",
                self.name,
                cmd,
                lba,
                if ok { "error" } else { "timeout" },
                is,
                tfd,
                rd(pr + P_SERR)
            );
            self.recover(inner);
            return Err(());
        }
        Ok(())
    }

    /// Reset the port after an error so later commands can run.
    fn recover(&self, inner: &Inner) {
        let pr = self.regs;
        if !stop_port(pr) || rd(pr + P_TFD) & (TFD_BSY | TFD_DRQ) != 0 {
            comreset(pr);
            stop_port(pr);
        }
        program_port(pr, &inner.mem);
        if !start_port(pr) {
            klog!("{}: port reset failed (TFD {:#x})", self.name, rd(pr + P_TFD));
        }
    }

    /// Transfer up to MAX_XFER bytes between the device and the bounce buffer.
    fn rw(&self, inner: &mut Inner, lba: u64, len: usize, write: bool) -> Result<(), ()> {
        let count = (len / 512) as u16; // 256 sectors -> 0x100; LBA28 encodes 256 as 0
        if lba + count as u64 > self.sectors {
            return Err(());
        }
        let cmd = match (self.lba48, write) {
            (true, false) => ATA_READ_DMA_EXT,
            (true, true) => ATA_WRITE_DMA_EXT,
            (false, false) => ATA_READ_DMA,
            (false, true) => ATA_WRITE_DMA,
        };
        self.command(inner, cmd, lba, count, len)
    }
}

impl BlockDevice for AhciDisk {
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
        if !crate::drivers::block::in_range(lba, buf.len(), self.sectors) {
            return Err(());
        }
        let mut inner = self.inner.lock();
        let mut done = 0;
        while done < buf.len() {
            let n = (buf.len() - done).min(MAX_XFER);
            self.rw(&mut inner, lba + (done / 512) as u64, n, false)?;
            buf[done..done + n].copy_from_slice(&inner.data.as_slice()[..n]);
            done += n;
        }
        Ok(())
    }
    fn write(&self, lba: u64, buf: &[u8]) -> Result<(), ()> {
        if !crate::drivers::block::in_range(lba, buf.len(), self.sectors) {
            return Err(());
        }
        let mut inner = self.inner.lock();
        let mut done = 0;
        while done < buf.len() {
            let n = (buf.len() - done).min(MAX_XFER);
            inner.data.as_mut_slice()[..n].copy_from_slice(&buf[done..done + n]);
            self.rw(&mut inner, lba + (done / 512) as u64, n, true)?;
            done += n;
        }
        Ok(())
    }
    fn flush(&self) -> Result<(), ()> {
        let mut inner = self.inner.lock();
        let cmd = if self.lba48 { ATA_FLUSH_EXT } else { ATA_FLUSH };
        self.command(&mut inner, cmd, 0, 0, 0)
    }
}

/// Point the port at its command list and FIS area, clear stale status.
fn program_port(pr: usize, mem: &DmaBuf) {
    let clb = (mem.pa + CLB_OFF) as u64;
    let fb = (mem.pa + FB_OFF) as u64;
    wr(pr + P_CLB, clb as u32);
    wr(pr + P_CLBU, (clb >> 32) as u32);
    wr(pr + P_FB, fb as u32);
    wr(pr + P_FBU, (fb >> 32) as u32);
    wr(pr + P_SERR, 0xffff_ffff);
    wr(pr + P_IS, 0xffff_ffff);
}

/// BIOS/OS ownership handoff (AHCI 1.2 section 10.6.3).
fn bios_handoff(abar: usize) {
    if rd(abar + CAP2) & CAP2_BOH == 0 {
        return;
    }
    wr(abar + BOHC, rd(abar + BOHC) | BOHC_OOS);
    if !spin_until(25, || rd(abar + BOHC) & BOHC_BOS == 0) || rd(abar + BOHC) & BOHC_BB != 0 {
        // The BIOS is busy finishing outstanding commands: allow up to 2 s.
        if !spin_until(2000, || rd(abar + BOHC) & (BOHC_BOS | BOHC_BB) == 0) {
            klog!("ahci: BIOS did not release the HBA, taking it anyway");
        }
    }
}

fn probe(pci: PciDevice) {
    // Enable MMIO and bus mastering; keep INTx off until our handler exists.
    pci.enable(true);
    let Some(abar) = pci.map_bar(5) else {
        klog!("ahci: {:02x}:{:02x}.{} has no ABAR", pci.bus, pci.dev, pci.func);
        return;
    };
    bios_handoff(abar);
    wr(abar + GHC, rd(abar + GHC) | GHC_AE);
    wr(abar + GHC, rd(abar + GHC) & !GHC_IE);
    let cap = rd(abar + CAP);
    let pi = rd(abar + PI);
    let vs = rd(abar + VS);
    klog!(
        "ahci: {:02x}:{:02x}.{} AHCI {}.{}, {} ports (implemented {:#x}), {} slots{}",
        pci.bus,
        pci.dev,
        pci.func,
        vs >> 16,
        (vs >> 8) & 0xff,
        (cap & 0x1f) + 1,
        pi,
        ((cap >> 8) & 0x1f) + 1,
        if cap & CAP_S64A != 0 { ", 64-bit" } else { "" }
    );

    let irq: &'static HbaIrq =
        alloc::boxed::Box::leak(alloc::boxed::Box::new(HbaIrq { abar, status: [const { AtomicU32::new(0) }; 32], sig: IrqSignal::new() }));
    wr(abar + IS, 0xffff_ffff);
    let mode = pci.setup_irq(hba_irq, irq as *const HbaIrq as usize);
    let has_irq = mode.is_some();
    if has_irq {
        wr(abar + GHC, rd(abar + GHC) | GHC_IE);
    }

    let mut disks = Vec::new();
    for port in 0..32 {
        if pi & (1 << port) == 0 {
            continue;
        }
        if let Some(d) = init_port(abar, port, cap, irq, has_irq) {
            disks.push(d);
        }
    }
    klog!("ahci: interrupts: {}", mode.unwrap_or("none (polling)"));
    for d in disks {
        klog!("ahci: {} port {}: '{}', {} sectors{}", d.name, d.port, d.model, d.sectors, if d.lba48 { ", LBA48" } else { "" });
        crate::drivers::block::register(d);
    }
}

fn init_port(abar: usize, port: usize, cap: u32, irq: &'static HbaIrq, has_irq: bool) -> Option<Arc<AhciDisk>> {
    let pr = abar + 0x100 + port * 0x80;
    let ssts = rd(pr + P_SSTS);
    if ssts & 0xf == 0 && rd(pr + P_SIG) == 0xffff_ffff {
        return None;
    }
    if !stop_port(pr) {
        klog!("ahci: port {} does not stop, skipping", port);
        return None;
    }
    let mem = DmaBuf::new(4096)?;
    let data = DmaBuf::new(MAX_XFER)?;
    if cap & CAP_S64A == 0 && (mem.pa | (data.pa + MAX_XFER - 1)) >> 32 != 0 {
        klog!("ahci: port {}: DMA memory above 4 GiB but HBA is 32-bit only", port);
        return None;
    }
    program_port(pr, &mem);
    wr(pr + P_CMD, rd(pr + P_CMD) | CMD_FRE);
    // Spin up the device if firmware has not (SUD is read-only 1 without
    // staggered spin-up support); only then give the link time to come up.
    let cmd = rd(pr + P_CMD);
    let spun_up = cmd & CMD_SUD != 0 || cap & CAP_SSS == 0;
    wr(pr + P_CMD, cmd | CMD_POD | CMD_SUD);
    // Device present with PHY communication established?
    if !spin_until(if spun_up { 1 } else { 20 }, || rd(pr + P_SSTS) & 0xf == 3) {
        return None;
    }
    // Wait for the device's initial D2H register FIS (signature).
    if !spin_until(1000, || rd(pr + P_TFD) & (TFD_BSY | TFD_DRQ) == 0) {
        klog!("ahci: port {}: device stays busy (TFD {:#x})", port, rd(pr + P_TFD));
        return None;
    }
    match rd(pr + P_SIG) {
        SIG_ATA => {}
        SIG_ATAPI => {
            klog!("ahci: port {}: ATAPI device, ignored", port);
            return None;
        }
        SIG_SEMB | SIG_PM => {
            klog!("ahci: port {}: enclosure bridge / port multiplier, ignored", port);
            return None;
        }
        s => {
            klog!("ahci: port {}: unknown signature {:#x}", port, s);
            return None;
        }
    }
    wr(pr + P_SERR, 0xffff_ffff);
    wr(pr + P_IS, 0xffff_ffff);
    wr(pr + P_IE, PIS_DONE | PIS_ERR);
    if !start_port(pr) {
        return None;
    }

    let n = COUNT.load(Ordering::Relaxed);
    let mut disk = AhciDisk {
        port,
        regs: pr,
        irq,
        has_irq,
        inner: Mutex::new(Inner { mem, data }),
        sectors: 0,
        lba48: false,
        name: alloc::format!("sd{}", (b'a' + n as u8) as char),
        model: String::new(),
    };
    let mut id = [0u8; 512];
    {
        let mut inner = disk.inner.lock();
        disk.command(&mut inner, ATA_IDENTIFY, 0, 0, 512).ok()?;
        id.copy_from_slice(&inner.data.as_slice()[..512]);
    }
    let word = |w: usize| u16::from_le_bytes([id[w * 2], id[w * 2 + 1]]);
    disk.lba48 = word(83) & (1 << 10) != 0;
    disk.sectors = if disk.lba48 { (0..4).fold(0u64, |a, i| a | (word(100 + i) as u64) << (16 * i)) } else { word(60) as u64 | (word(61) as u64) << 16 };
    disk.model = ata_string(&id, 27, 20);
    // Logical sector size other than 512 bytes (word 106 bit 12)?
    let w106 = word(106);
    if w106 & 0xc000 == 0x4000 && w106 & (1 << 12) != 0 {
        let words = word(117) as u32 | (word(118) as u32) << 16;
        if words != 256 {
            klog!("ahci: port {}: {}-byte logical sectors not supported", port, words * 2);
            return None;
        }
    }
    if disk.sectors == 0 {
        return None;
    }
    COUNT.fetch_add(1, Ordering::Relaxed);
    Some(Arc::new(disk))
}

/// Probe every AHCI controller.
pub fn probe_all() {
    for d in super::pci::find(|d| d.class == 0x01 && d.subclass == 0x06 && d.prog_if == 0x01) {
        probe(d);
    }
}
