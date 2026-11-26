//! Virtio 1.x over PCI (modern transport) with split virtqueues.

pub mod blk;
pub mod gpu;
pub mod input;
pub mod net;
pub mod sound;

use alloc::vec::Vec;
use core::sync::atomic::{Ordering, fence};

use super::pci::PciDevice;
use crate::mm::{PAGE_SIZE, frame, p2v};

pub const STATUS_ACK: u8 = 1;
pub const STATUS_DRIVER: u8 = 2;
pub const STATUS_DRIVER_OK: u8 = 4;
pub const STATUS_FEATURES_OK: u8 = 8;
pub const F_VERSION_1: u64 = 1 << 32;

pub const DESC_NEXT: u16 = 1;
pub const DESC_WRITE: u16 = 2;

pub struct Transport {
    pub pci: PciDevice,
    common: usize,
    notify: usize,
    notify_mul: u32,
    isr: usize,
    pub device_cfg: usize,
    pub msix: bool,
}

#[inline]
pub fn dma_barrier() {
    fence(Ordering::SeqCst);
    #[cfg(target_arch = "aarch64")]
    unsafe {
        core::arch::asm!("dsb sy")
    };
}

impl Transport {
    pub fn new(pci: PciDevice) -> Option<Transport> {
        let mut common = 0;
        let mut notify = 0;
        let mut notify_mul = 0;
        let mut isr = 0;
        let mut device_cfg = 0;
        pci.enable(false);
        for (id, off) in pci.capabilities() {
            if id != 0x09 {
                continue;
            }
            let cfg_type = pci.read8(off + 3);
            let bar = pci.read8(off + 4) as usize;
            let boff = pci.read32(off + 8) as usize;
            let Some(base) = pci.map_bar(bar) else { continue };
            let addr = base + boff;
            match cfg_type {
                1 => common = addr,
                2 => {
                    notify = addr;
                    notify_mul = pci.read32(off + 16);
                }
                3 => isr = addr,
                4 => device_cfg = addr,
                _ => {}
            }
        }
        if common == 0 || notify == 0 {
            klog!("virtio: device {:04x} has no modern capabilities", pci.device);
            return None;
        }
        Some(Transport { pci, common, notify, notify_mul, isr, device_cfg, msix: false })
    }

    fn c8(&self, o: usize) -> *mut u8 {
        (self.common + o) as *mut u8
    }
    fn c16(&self, o: usize) -> *mut u16 {
        (self.common + o) as *mut u16
    }
    fn c32(&self, o: usize) -> *mut u32 {
        (self.common + o) as *mut u32
    }
    fn c64w(&self, o: usize, v: u64) {
        unsafe {
            self.c32(o).write_volatile(v as u32);
            self.c32(o + 4).write_volatile((v >> 32) as u32);
        }
    }

    pub fn status(&self) -> u8 {
        unsafe { self.c8(0x14).read_volatile() }
    }
    pub fn set_status(&self, s: u8) {
        unsafe { self.c8(0x14).write_volatile(s) }
    }

    /// Reset and negotiate features. Returns the accepted feature set.
    pub fn begin_init(&self, wanted: u64) -> Option<u64> {
        self.set_status(0);
        while self.status() != 0 {
            core::hint::spin_loop();
        }
        self.set_status(STATUS_ACK);
        self.set_status(STATUS_ACK | STATUS_DRIVER);
        let mut dev = 0u64;
        unsafe {
            self.c32(0x00).write_volatile(0);
            dev |= self.c32(0x04).read_volatile() as u64;
            self.c32(0x00).write_volatile(1);
            dev |= (self.c32(0x04).read_volatile() as u64) << 32;
        }
        let feat = dev & (wanted | F_VERSION_1);
        unsafe {
            self.c32(0x08).write_volatile(0);
            self.c32(0x0c).write_volatile(feat as u32);
            self.c32(0x08).write_volatile(1);
            self.c32(0x0c).write_volatile((feat >> 32) as u32);
        }
        self.set_status(STATUS_ACK | STATUS_DRIVER | STATUS_FEATURES_OK);
        if self.status() & STATUS_FEATURES_OK == 0 {
            klog!("virtio: features rejected");
            return None;
        }
        Some(feat)
    }

    pub fn finish_init(&self) {
        self.set_status(STATUS_ACK | STATUS_DRIVER | STATUS_FEATURES_OK | STATUS_DRIVER_OK);
    }

    pub fn num_queues(&self) -> u16 {
        unsafe { self.c16(0x12).read_volatile() }
    }

    /// Create virtqueue `idx` with at most `max` entries.
    pub fn setup_queue(&self, idx: u16, max: u16) -> Option<Virtqueue> {
        unsafe {
            self.c16(0x16).write_volatile(idx);
            let dev_size = self.c16(0x18).read_volatile();
            if dev_size == 0 {
                return None;
            }
            let size = dev_size.min(max).next_power_of_two().min(dev_size);
            self.c16(0x18).write_volatile(size);
            let q = Virtqueue::new(size)?;
            self.c64w(0x20, q.desc_pa as u64);
            self.c64w(0x28, q.avail_pa as u64);
            self.c64w(0x30, q.used_pa as u64);
            if self.msix {
                self.c16(0x1a).write_volatile(0);
            }
            let noff = self.c16(0x1e).read_volatile() as usize;
            let notify = self.notify + noff * self.notify_mul as usize;
            self.c16(0x1c).write_volatile(1);
            let mut q = q;
            q.notify = notify;
            q.index = idx;
            Some(q)
        }
    }

    /// Install the interrupt handler. Must be called before `setup_queue`.
    pub fn setup_irq(&mut self, h: crate::irq::Handler, ctx: usize) -> bool {
        match self.pci.setup_irq(h, ctx) {
            Some("MSI-X") => {
                self.msix = true;
                unsafe { self.c16(0x10).write_volatile(0) };
                true
            }
            Some(_) => true,
            None => false,
        }
    }

    /// Read and acknowledge the ISR (needed for INTx).
    pub fn ack_irq(&self) -> u8 {
        if self.isr == 0 {
            return 1;
        }
        unsafe { (self.isr as *const u8).read_volatile() }
    }

    pub fn cfg8(&self, o: usize) -> u8 {
        unsafe { ((self.device_cfg + o) as *const u8).read_volatile() }
    }
    pub fn cfg16(&self, o: usize) -> u16 {
        unsafe { ((self.device_cfg + o) as *const u16).read_volatile() }
    }
    pub fn cfg32(&self, o: usize) -> u32 {
        unsafe { ((self.device_cfg + o) as *const u32).read_volatile() }
    }
    pub fn cfg_write8(&self, o: usize, v: u8) {
        unsafe { ((self.device_cfg + o) as *mut u8).write_volatile(v) }
    }
    pub fn cfg64(&self, o: usize) -> u64 {
        self.cfg32(o) as u64 | (self.cfg32(o + 4) as u64) << 32
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Desc {
    addr: u64,
    len: u32,
    flags: u16,
    next: u16,
}

pub struct Virtqueue {
    pub size: u16,
    pub index: u16,
    desc: *mut Desc,
    avail: *mut u16,
    used: *mut u8,
    desc_pa: usize,
    avail_pa: usize,
    used_pa: usize,
    free: Vec<u16>,
    avail_idx: u16,
    last_used: u16,
    notify: usize,
    pages: usize,
    base_pa: usize,
}

unsafe impl Send for Virtqueue {}

impl Virtqueue {
    fn new(size: u16) -> Option<Virtqueue> {
        let n = size as usize;
        let desc_sz = 16 * n;
        let avail_sz = 6 + 2 * n;
        let used_off = (desc_sz + avail_sz).next_multiple_of(4096);
        let used_sz = 6 + 8 * n;
        let total = used_off + used_sz;
        let pages = total.div_ceil(PAGE_SIZE);
        let pa = frame::alloc_contig_zeroed(pages, PAGE_SIZE)?;
        let va = p2v(pa);
        Some(Virtqueue {
            size,
            index: 0,
            desc: va as *mut Desc,
            avail: (va + desc_sz) as *mut u16,
            used: (va + used_off) as *mut u8,
            desc_pa: pa,
            avail_pa: pa + desc_sz,
            used_pa: pa + used_off,
            free: (0..size).rev().collect(),
            avail_idx: 0,
            last_used: 0,
            notify: 0,
            pages,
            base_pa: pa,
        })
    }

    pub fn free_count(&self) -> usize {
        self.free.len()
    }

    /// Queue a chain of buffers (phys addr, len, device-writable). Returns head id.
    pub fn add(&mut self, bufs: &[(usize, usize, bool)]) -> Option<u16> {
        if bufs.is_empty() || self.free.len() < bufs.len() {
            return None;
        }
        let ids: Vec<u16> = (0..bufs.len()).map(|_| self.free.pop().unwrap()).collect();
        for (i, &(pa, len, w)) in bufs.iter().enumerate() {
            let mut flags = if w { DESC_WRITE } else { 0 };
            let next = if i + 1 < bufs.len() {
                flags |= DESC_NEXT;
                ids[i + 1]
            } else {
                0
            };
            unsafe { self.desc.add(ids[i] as usize).write_volatile(Desc { addr: pa as u64, len: len as u32, flags, next }) };
        }
        let slot = self.avail_idx % self.size;
        unsafe {
            self.avail.add(2 + slot as usize).write_volatile(ids[0]);
        }
        dma_barrier();
        self.avail_idx = self.avail_idx.wrapping_add(1);
        unsafe { self.avail.add(1).write_volatile(self.avail_idx) };
        dma_barrier();
        Some(ids[0])
    }

    pub fn kick(&self) {
        dma_barrier();
        unsafe { (self.notify as *mut u16).write_volatile(self.index) };
    }

    /// Take one completed chain: (head id, bytes written by device).
    pub fn pop_used(&mut self) -> Option<(u16, u32)> {
        dma_barrier();
        let used_idx = unsafe { (self.used.add(2) as *const u16).read_volatile() };
        if used_idx == self.last_used {
            return None;
        }
        let slot = (self.last_used % self.size) as usize;
        let (id, len) = unsafe {
            let e = self.used.add(4 + slot * 8);
            ((e as *const u32).read_volatile(), (e.add(4) as *const u32).read_volatile())
        };
        self.last_used = self.last_used.wrapping_add(1);
        // Free the chain.
        let mut d = id as u16;
        loop {
            let desc = unsafe { self.desc.add(d as usize).read_volatile() };
            self.free.push(d);
            if desc.flags & DESC_NEXT == 0 {
                break;
            }
            d = desc.next;
        }
        Some((id as u16, len))
    }

    pub fn has_used(&self) -> bool {
        dma_barrier();
        let used_idx = unsafe { (self.used.add(2) as *const u16).read_volatile() };
        used_idx != self.last_used
    }
}

impl Drop for Virtqueue {
    fn drop(&mut self) {
        frame::free_contig(self.base_pa, self.pages);
    }
}

/// A physically contiguous DMA buffer.
pub struct DmaBuf {
    pub pa: usize,
    pub va: usize,
    pub len: usize,
    pages: usize,
}

unsafe impl Send for DmaBuf {}
unsafe impl Sync for DmaBuf {}

impl DmaBuf {
    pub fn new(len: usize) -> Option<DmaBuf> {
        let pages = len.div_ceil(PAGE_SIZE).max(1);
        let pa = frame::alloc_contig_zeroed(pages, PAGE_SIZE)?;
        Some(DmaBuf { pa, va: p2v(pa), len, pages })
    }
    pub fn as_slice(&self) -> &[u8] {
        unsafe { core::slice::from_raw_parts(self.va as *const u8, self.len) }
    }
    #[allow(clippy::mut_from_ref)]
    pub fn as_mut_slice(&self) -> &mut [u8] {
        unsafe { core::slice::from_raw_parts_mut(self.va as *mut u8, self.len) }
    }
    pub fn ptr<T>(&self, off: usize) -> *mut T {
        (self.va + off) as *mut T
    }
}

impl Drop for DmaBuf {
    fn drop(&mut self) {
        frame::free_contig(self.pa, self.pages);
    }
}

/// Probe all virtio PCI devices.
pub fn init() {
    for d in super::pci::find(|d| d.vendor == 0x1af4 && (0x1000..0x1080).contains(&d.device)) {
        // Modern ids are 0x1040 + type; transitional ids map to types 1 (net) and 2 (blk).
        let kind = match d.device {
            0x1000 => 1,
            0x1001 => 2,
            id if id >= 0x1040 => id - 0x1040,
            _ => 0,
        };
        match kind {
            18 => input::probe(d),
            2 => blk::probe(d),
            1 => net::probe(d),
            16 => gpu::probe(d),
            25 => sound::probe(d),
            _ => {}
        }
    }
}

/// Completion signal shared between a driver and its interrupt handler.
pub struct IrqSignal {
    pub done: core::sync::atomic::AtomicBool,
    pub wq: crate::sched::WaitQueue,
    isr: core::sync::atomic::AtomicUsize,
    pub count: core::sync::atomic::AtomicU64,
}

impl IrqSignal {
    pub fn new() -> &'static IrqSignal {
        alloc::boxed::Box::leak(alloc::boxed::Box::new(IrqSignal {
            done: core::sync::atomic::AtomicBool::new(false),
            wq: crate::sched::WaitQueue::new(),
            isr: core::sync::atomic::AtomicUsize::new(0),
            count: core::sync::atomic::AtomicU64::new(0),
        }))
    }
    pub fn ctx(&'static self) -> usize {
        self as *const IrqSignal as usize
    }
    pub fn handler(ctx: usize) {
        let s = unsafe { &*(ctx as *const IrqSignal) };
        let isr = s.isr.load(Ordering::Relaxed);
        if isr != 0 {
            unsafe { (isr as *const u8).read_volatile() };
        }
        s.count.fetch_add(1, Ordering::Relaxed);
        s.done.store(true, Ordering::Release);
        s.wq.wake_all();
    }
    /// Wait until `cond` holds, sleeping between interrupts (or spinning
    /// before the scheduler runs). Returns false on timeout.
    pub fn wait(&self, has_irq: bool, timeout_ms: u64, mut cond: impl FnMut() -> bool) -> bool {
        let deadline = crate::hal::now_ns() + timeout_ms * 1_000_000;
        loop {
            if cond() {
                return true;
            }
            if crate::hal::now_ns() > deadline {
                return false;
            }
            let can_sleep = crate::sched::is_ready() && crate::sched::current().is_some_and(|t| !t.is_idle);
            if has_irq && can_sleep {
                self.wq.wait_until_timeout(Some(crate::hal::now_ns() + 10_000_000), || {
                    self.done.swap(false, Ordering::AcqRel) || cond()
                });
            } else if can_sleep {
                crate::sched::yield_now();
            } else {
                core::hint::spin_loop();
            }
        }
    }
}

impl Transport {
    pub fn bind_signal(&mut self, s: &'static IrqSignal) -> bool {
        s.isr.store(self.isr, Ordering::Relaxed);
        self.setup_irq(IrqSignal::handler, s.ctx())
    }
}
