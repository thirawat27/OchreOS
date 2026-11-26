//! NVMe 1.x controller driver (PCI class 01.08.02).
//!
//! One admin queue pair and one I/O queue pair per controller, one command in
//! flight at a time (the queue is protected by a mutex), data through a
//! physically contiguous bounce buffer described by PRP1/PRP2 or a PRP list.
//! Every active namespace (up to 16) becomes a block device. Namespaces with
//! 512-byte or larger logical blocks are supported; the 512-byte sector
//! interface of `BlockDevice` is translated, with read-modify-write for
//! partial blocks. Completions are signalled by MSI-X (x86) or INTx (ARM)
//! with polling as a fallback.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use super::pci::PciDevice;
use super::virtio::{DmaBuf, IrqSignal, dma_barrier};
use crate::drivers::block::BlockDevice;
use crate::mm::PAGE_SIZE;
use crate::sched::Mutex;

// ---- controller registers ----------------------------------------------------------

const CAP: usize = 0x00;
const VS: usize = 0x08;
const INTMS: usize = 0x0c;
const INTMC: usize = 0x10;
const CC: usize = 0x14;
const CSTS: usize = 0x1c;
const AQA: usize = 0x24;
const ASQ: usize = 0x28;
const ACQ: usize = 0x30;
const DOORBELLS: usize = 0x1000;

const CC_EN: u32 = 1 << 0;
const CC_IOSQES: u32 = 6 << 16; // 64-byte submission entries
const CC_IOCQES: u32 = 4 << 20; // 16-byte completion entries
const CSTS_RDY: u32 = 1 << 0;
const CSTS_CFS: u32 = 1 << 1;

// ---- commands ----------------------------------------------------------------------

const ADM_CREATE_SQ: u8 = 0x01;
const ADM_CREATE_CQ: u8 = 0x05;
const ADM_IDENTIFY: u8 = 0x06;
const ADM_SET_FEATURES: u8 = 0x09;
const IO_FLUSH: u8 = 0x00;
const IO_WRITE: u8 = 0x01;
const IO_READ: u8 = 0x02;

const QUEUE_SIZE: usize = 64;
/// Largest transfer per command (also the bounce buffer size).
const MAX_XFER: usize = 128 * 1024;
const ADMIN_TIMEOUT_MS: u64 = 5_000;
const IO_TIMEOUT_MS: u64 = 10_000;
const MAX_NAMESPACES: u32 = 16;

static COUNT: AtomicUsize = AtomicUsize::new(0);

/// A 64-byte submission queue entry.
#[derive(Clone, Copy, Default)]
struct Command {
    opcode: u8,
    nsid: u32,
    prp1: u64,
    prp2: u64,
    cdw10: u32,
    cdw11: u32,
    cdw12: u32,
}

/// A submission/completion queue pair.
struct Queue {
    id: u16,
    sq: DmaBuf,
    cq: DmaBuf,
    size: usize,
    sq_tail: usize,
    sq_head: usize,
    cq_head: usize,
    phase: bool,
    next_cid: u16,
    sq_db: usize,
    cq_db: usize,
}

impl Queue {
    fn new(id: u16, size: usize, regs: usize, stride: usize) -> Option<Queue> {
        Some(Queue {
            id,
            sq: DmaBuf::new(size * 64)?,
            cq: DmaBuf::new(size * 16)?,
            size,
            sq_tail: 0,
            sq_head: 0,
            cq_head: 0,
            phase: true,
            next_cid: 0,
            sq_db: regs + DOORBELLS + (2 * id as usize) * stride,
            cq_db: regs + DOORBELLS + (2 * id as usize + 1) * stride,
        })
    }

    /// Write `c` to the submission queue and ring the doorbell. Returns the command id.
    fn submit(&mut self, c: &Command) -> Option<u16> {
        if (self.sq_tail + 1) % self.size == self.sq_head {
            return None; // full (a previous command never completed)
        }
        let cid = self.next_cid;
        self.next_cid = self.next_cid.wrapping_add(1);
        let e = self.sq.ptr::<u32>(self.sq_tail * 64);
        let dw = [
            c.opcode as u32 | (cid as u32) << 16,
            c.nsid,
            0,
            0,
            0,
            0,
            c.prp1 as u32,
            (c.prp1 >> 32) as u32,
            c.prp2 as u32,
            (c.prp2 >> 32) as u32,
            c.cdw10,
            c.cdw11,
            c.cdw12,
            0,
            0,
            0,
        ];
        for (i, v) in dw.iter().enumerate() {
            unsafe { e.add(i).write_volatile(*v) };
        }
        self.sq_tail = (self.sq_tail + 1) % self.size;
        dma_barrier();
        unsafe { (self.sq_db as *mut u32).write_volatile(self.sq_tail as u32) };
        Some(cid)
    }

    /// Whether the entry at the completion queue head is new (phase tag matches).
    fn has_completion(&self) -> bool {
        dma_barrier();
        let dw3 = unsafe { self.cq.ptr::<u32>(self.cq_head * 16 + 12).read_volatile() };
        (dw3 >> 16) & 1 == self.phase as u32
    }

    /// Consume the entry at the head: (command id, status field).
    fn pop(&mut self) -> (u16, u16) {
        dma_barrier();
        let (dw2, dw3) = unsafe { (self.cq.ptr::<u32>(self.cq_head * 16 + 8).read_volatile(), self.cq.ptr::<u32>(self.cq_head * 16 + 12).read_volatile()) };
        self.sq_head = (dw2 & 0xffff) as usize % self.size;
        self.cq_head += 1;
        if self.cq_head == self.size {
            self.cq_head = 0;
            self.phase = !self.phase;
        }
        unsafe { (self.cq_db as *mut u32).write_volatile(self.cq_head as u32) };
        (dw3 as u16, (dw3 >> 17) as u16)
    }
}

/// Interrupt context: the register base and whether the line is INTx (which
/// must be masked in the handler and unmasked once completions are consumed).
struct NvmeIrq {
    regs: usize,
    intx: AtomicBool,
    sig: &'static IrqSignal,
}

impl NvmeIrq {
    fn intx(&self) -> bool {
        self.intx.load(Ordering::Relaxed)
    }
}

fn nvme_irq(ctx: usize) {
    let h = unsafe { &*(ctx as *const NvmeIrq) };
    if h.intx() {
        unsafe { ((h.regs + INTMS) as *mut u32).write_volatile(1) };
    }
    IrqSignal::handler(h.sig.ctx());
}

struct IoState {
    admin: Queue,
    io: Option<Queue>,
    data: DmaBuf,
    /// PRP list describing pages 1.. of `data`.
    prp_list: DmaBuf,
}

pub struct Controller {
    regs: usize,
    irq: &'static NvmeIrq,
    has_irq: bool,
    state: Mutex<IoState>,
    max_xfer: usize,
    vwc: bool,
    index: usize,
}

unsafe impl Send for Controller {}
unsafe impl Sync for Controller {}

fn rd32(a: usize) -> u32 {
    unsafe { (a as *const u32).read_volatile() }
}
fn wr32(a: usize, v: u32) {
    unsafe { (a as *mut u32).write_volatile(v) }
}
fn rd64(a: usize) -> u64 {
    rd32(a) as u64 | (rd32(a + 4) as u64) << 32
}
fn wr64(a: usize, v: u64) {
    wr32(a, v as u32);
    wr32(a + 4, (v >> 32) as u32);
}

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

impl Controller {
    /// Run one command on the admin queue (`io == false`) or the I/O queue
    /// and wait for its completion. Stale completions of commands that timed
    /// out earlier are skipped.
    fn run(&self, st: &mut IoState, io: bool, c: &Command, timeout_ms: u64) -> Result<(), ()> {
        let q = if io { st.io.as_mut().ok_or(())? } else { &mut st.admin };
        let Some(cid) = q.submit(c) else {
            klog!("nvme{}: queue {} full", self.index, q.id);
            return Err(());
        };
        if self.irq.intx() {
            // Re-arm in case an earlier timeout left the line masked.
            wr32(self.regs + INTMC, 1);
        }
        loop {
            let (regs, intx) = (self.regs, self.irq.intx());
            let ok = self.irq.sig.wait(self.has_irq, timeout_ms, || {
                if q.has_completion() {
                    return true;
                }
                // The handler masks INTx even when a device sharing the line
                // interrupted; unmask while we still wait for ours.
                if intx {
                    wr32(regs + INTMC, 1);
                }
                false
            });
            if !ok {
                klog!("nvme{}: command {:#04x} on queue {} timed out (CSTS {:#x})", self.index, c.opcode, q.id, rd32(self.regs + CSTS));
                return Err(());
            }
            let (got, status) = q.pop();
            if self.irq.intx() {
                wr32(self.regs + INTMC, 1);
            }
            if got != cid {
                continue;
            }
            if status & 0x7ff != 0 {
                klog!("nvme{}: command {:#04x} failed: type {} code {:#x}", self.index, c.opcode, (status >> 8) & 7, status & 0xff);
                return Err(());
            }
            return Ok(());
        }
    }

    /// PRP entries for `len` bytes at the start of the bounce buffer.
    fn prps(st: &IoState, len: usize) -> (u64, u64) {
        let prp1 = st.data.pa as u64;
        let prp2 = if len <= PAGE_SIZE {
            0
        } else if len <= 2 * PAGE_SIZE {
            (st.data.pa + PAGE_SIZE) as u64
        } else {
            st.prp_list.pa as u64
        };
        (prp1, prp2)
    }

    /// Read or write `blocks` logical blocks between the device and the bounce buffer.
    fn rw(&self, st: &mut IoState, ns: &Namespace, lba: u64, blocks: usize, write: bool) -> Result<(), ()> {
        let (prp1, prp2) = Self::prps(st, blocks * ns.block_size);
        let c = Command {
            opcode: if write { IO_WRITE } else { IO_READ },
            nsid: ns.nsid,
            prp1,
            prp2,
            cdw10: lba as u32,
            cdw11: (lba >> 32) as u32,
            cdw12: blocks as u32 - 1,
        };
        self.run(st, true, &c, IO_TIMEOUT_MS)
    }

    fn identify(&self, st: &mut IoState, cns: u32, nsid: u32) -> Result<(), ()> {
        let c = Command { opcode: ADM_IDENTIFY, nsid, prp1: st.data.pa as u64, cdw10: cns, ..Default::default() };
        self.run(st, false, &c, ADMIN_TIMEOUT_MS)
    }
}

/// One namespace exposed as a block device.
pub struct Namespace {
    ctrl: Arc<Controller>,
    nsid: u32,
    /// Logical block size in bytes (512 << n).
    block_size: usize,
    /// Number of logical blocks.
    blocks: u64,
    name: String,
}

impl Namespace {
    fn spb(&self) -> u64 {
        (self.block_size / 512) as u64
    }
    fn max_blocks(&self) -> usize {
        (self.ctrl.max_xfer / self.block_size).max(1)
    }
}

impl BlockDevice for Namespace {
    fn name(&self) -> String {
        self.name.clone()
    }
    fn sectors(&self) -> u64 {
        self.blocks * self.spb()
    }
    fn read(&self, lba: u64, buf: &mut [u8]) -> Result<(), ()> {
        if !crate::drivers::block::in_range(lba, buf.len(), self.sectors()) {
            return Err(());
        }
        let c = &self.ctrl;
        let mut st = c.state.lock();
        let (bs, spb) = (self.block_size, self.spb());
        let mut done = 0;
        while done < buf.len() {
            let sector = lba + (done / 512) as u64;
            let off = ((sector % spb) * 512) as usize;
            let left = buf.len() - done;
            let blocks = (off + left).div_ceil(bs).min(self.max_blocks());
            c.rw(&mut st, self, sector / spb, blocks, false)?;
            let n = (blocks * bs - off).min(left);
            buf[done..done + n].copy_from_slice(&st.data.as_slice()[off..off + n]);
            done += n;
        }
        Ok(())
    }
    fn write(&self, lba: u64, buf: &[u8]) -> Result<(), ()> {
        if !crate::drivers::block::in_range(lba, buf.len(), self.sectors()) {
            return Err(());
        }
        let c = &self.ctrl;
        let mut st = c.state.lock();
        let (bs, spb) = (self.block_size, self.spb());
        let mut done = 0;
        while done < buf.len() {
            let sector = lba + (done / 512) as u64;
            let blk = sector / spb;
            let off = ((sector % spb) * 512) as usize;
            let left = buf.len() - done;
            let n;
            if off != 0 || left < bs {
                // Partial logical block: read, patch, write back.
                n = (bs - off).min(left);
                c.rw(&mut st, self, blk, 1, false)?;
                st.data.as_mut_slice()[off..off + n].copy_from_slice(&buf[done..done + n]);
                c.rw(&mut st, self, blk, 1, true)?;
            } else {
                let blocks = (left / bs).min(self.max_blocks());
                n = blocks * bs;
                st.data.as_mut_slice()[..n].copy_from_slice(&buf[done..done + n]);
                c.rw(&mut st, self, blk, blocks, true)?;
            }
            done += n;
        }
        Ok(())
    }
    fn flush(&self) -> Result<(), ()> {
        if !self.ctrl.vwc {
            return Ok(());
        }
        let mut st = self.ctrl.state.lock();
        let cmd = Command { opcode: IO_FLUSH, nsid: self.nsid, ..Default::default() };
        self.ctrl.run(&mut st, true, &cmd, 30_000)
    }
}

/// Copy an ASCII identify field and trim it.
fn id_string(b: &[u8]) -> String {
    let s: String = b.iter().map(|&c| if (0x20..0x7f).contains(&c) { c as char } else { ' ' }).collect();
    String::from(s.trim())
}

fn probe(pci: PciDevice) {
    let index = COUNT.fetch_add(1, Ordering::Relaxed);
    // Memory space + bus mastering, INTx disabled until the handler is installed.
    pci.enable(true);
    let Some(regs) = pci.map_bar(0) else {
        klog!("nvme{}: no BAR0", index);
        return;
    };
    let cap = rd64(regs + CAP);
    let vs = rd32(regs + VS);
    let timeout_ms = ((cap >> 24) & 0xff).max(1) * 500;
    let stride = 4usize << ((cap >> 32) & 0xf);
    let mqes = (cap & 0xffff) as usize + 1;
    if (cap >> 37) & 1 == 0 {
        klog!("nvme{}: NVM command set not supported", index);
        return;
    }
    if (cap >> 48) & 0xf != 0 {
        klog!("nvme{}: minimum page size {} not supported", index, 4096u64 << ((cap >> 48) & 0xf));
        return;
    }

    // Reset: disable and wait until the controller is idle.
    let cc = rd32(regs + CC);
    if cc & CC_EN != 0 {
        wr32(regs + CC, cc & !CC_EN);
    }
    if !spin_until(timeout_ms, || rd32(regs + CSTS) & CSTS_RDY == 0) {
        klog!("nvme{}: controller does not reset (CSTS {:#x})", index, rd32(regs + CSTS));
        return;
    }

    let qsize = QUEUE_SIZE.min(mqes);
    let (Some(admin), Some(data), Some(prp_list)) = (Queue::new(0, qsize, regs, stride), DmaBuf::new(MAX_XFER), DmaBuf::new(PAGE_SIZE)) else {
        klog!("nvme{}: out of memory", index);
        return;
    };
    for i in 1..MAX_XFER / PAGE_SIZE {
        unsafe { prp_list.ptr::<u64>((i - 1) * 8).write_volatile((data.pa + i * PAGE_SIZE) as u64) };
    }
    wr32(regs + AQA, ((qsize as u32 - 1) << 16) | (qsize as u32 - 1));
    wr64(regs + ASQ, admin.sq.pa as u64);
    wr64(regs + ACQ, admin.cq.pa as u64);
    dma_barrier();
    // NVM command set, 4 KiB pages, round-robin arbitration.
    wr32(regs + CC, CC_IOSQES | CC_IOCQES | CC_EN);
    if !spin_until(timeout_ms, || rd32(regs + CSTS) & (CSTS_RDY | CSTS_CFS) != 0) || rd32(regs + CSTS) & CSTS_CFS != 0 {
        klog!("nvme{}: controller failed to become ready (CSTS {:#x})", index, rd32(regs + CSTS));
        return;
    }
    // Pin-based interrupts stay masked until the handler is installed.
    wr32(regs + INTMS, 0xffff_ffff);

    let irq: &'static NvmeIrq = alloc::boxed::Box::leak(alloc::boxed::Box::new(NvmeIrq { regs, intx: AtomicBool::new(false), sig: IrqSignal::new() }));
    let mut ctrl =
        Controller { regs, irq, has_irq: false, state: Mutex::new(IoState { admin, io: None, data, prp_list }), max_xfer: MAX_XFER, vwc: false, index };

    // Identify controller.
    let mut st = ctrl.state.lock();
    if ctrl.identify(&mut st, 1, 0).is_err() {
        return;
    }
    let id = st.data.as_slice();
    let model = id_string(&id[24..64]);
    let serial = id_string(&id[4..24]);
    let mdts = id[77];
    let nn = u32::from_le_bytes(id[516..520].try_into().unwrap());
    let vwc = id[525] & 1 != 0;
    let max_xfer = if mdts == 0 { MAX_XFER } else { MAX_XFER.min(PAGE_SIZE << mdts) };
    klog!("nvme{}: '{}' serial '{}', NVMe {}.{}, {} namespace(s), max transfer {} KiB", index, model, serial, vs >> 16, (vs >> 8) & 0xff, nn, max_xfer / 1024);

    // Interrupts (vector 0 for every queue).
    let mode = pci.setup_irq(nvme_irq, irq as *const NvmeIrq as usize);
    irq.intx.store(mode == Some("INTx"), Ordering::Relaxed);
    if mode.is_some() && mode != Some("MSI-X") {
        wr32(regs + INTMC, 0xffff_ffff);
    }
    let has_irq = mode.is_some();

    // One I/O queue pair.
    let feat = Command { opcode: ADM_SET_FEATURES, cdw10: 0x07, cdw11: 0, ..Default::default() };
    let _ = ctrl.run(&mut st, false, &feat, ADMIN_TIMEOUT_MS);
    let Some(io) = Queue::new(1, qsize, regs, stride) else {
        klog!("nvme{}: out of memory", index);
        return;
    };
    let size_field = (qsize as u32 - 1) << 16;
    let ien = if has_irq { 1 << 1 } else { 0 };
    let ccq = Command { opcode: ADM_CREATE_CQ, prp1: io.cq.pa as u64, cdw10: size_field | 1, cdw11: 1 | ien, ..Default::default() };
    let csq = Command { opcode: ADM_CREATE_SQ, prp1: io.sq.pa as u64, cdw10: size_field | 1, cdw11: 1 | (1 << 16), ..Default::default() };
    if ctrl.run(&mut st, false, &ccq, ADMIN_TIMEOUT_MS).is_err() || ctrl.run(&mut st, false, &csq, ADMIN_TIMEOUT_MS).is_err() {
        klog!("nvme{}: cannot create I/O queues", index);
        return;
    }
    st.io = Some(io);

    // Namespaces.
    let mut found = Vec::new();
    for nsid in 1..=nn.min(MAX_NAMESPACES) {
        if ctrl.identify(&mut st, 0, nsid).is_err() {
            continue;
        }
        let id = st.data.as_slice();
        let nsze = u64::from_le_bytes(id[0..8].try_into().unwrap());
        if nsze == 0 {
            continue; // inactive
        }
        let flbas = id[26];
        let fmt = ((flbas & 0xf) | ((flbas >> 5) & 3) << 4) as usize;
        let lbaf = u32::from_le_bytes(id[128 + fmt * 4..132 + fmt * 4].try_into().unwrap());
        let ms = lbaf & 0xffff;
        let lbads = (lbaf >> 16) & 0xff;
        if !(9..=16).contains(&lbads) || ms != 0 {
            klog!("nvme{}n{}: unsupported LBA format (2^{} bytes, {} bytes metadata)", index, nsid, lbads, ms);
            continue;
        }
        found.push((nsid, 1usize << lbads, nsze));
    }
    drop(st);
    ctrl.has_irq = has_irq;
    ctrl.max_xfer = max_xfer;
    ctrl.vwc = vwc;
    klog!("nvme{}: interrupts: {}", index, mode.unwrap_or("none (polling)"));
    let ctrl = Arc::new(ctrl);
    for (nsid, block_size, blocks) in found {
        let ns = Namespace { ctrl: ctrl.clone(), nsid, block_size, blocks, name: alloc::format!("nvme{}n{}", index, nsid) };
        klog!("nvme{}n{}: {} blocks of {} bytes", index, nsid, blocks, block_size);
        crate::drivers::block::register(Arc::new(ns));
    }
}

/// Probe every NVMe controller.
pub fn probe_all() {
    for d in super::pci::find(|d| d.class == 0x01 && d.subclass == 0x08 && d.prog_if == 0x02) {
        probe(d);
    }
}
