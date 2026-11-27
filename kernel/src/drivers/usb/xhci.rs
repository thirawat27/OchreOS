//! xHCI (USB 3.x) host controller driver.
//!
//! One controller is driven by two kernel threads:
//!
//! * `xhci-evt` owns the event ring. It is woken by the interrupt (MSI-X/MSI
//!   on x86, INTx on ARM) or polls when no interrupt could be set up, and
//!   dispatches command completions, transfer completions (waking waiters or
//!   running interrupt-pipe callbacks) and port status changes. It never
//!   blocks on the hardware itself.
//! * `xhci` (the worker) scans the root hub ports at start, then handles port
//!   status changes (attach: reset, Enable Slot, Address Device, descriptors,
//!   SET_CONFIGURATION, Configure Endpoint, class driver attach; detach:
//!   class driver detach, Disable Slot), the port changes external hubs
//!   report (see `hub`) and endpoint recovery requests.
//!
//! Commands and transfers are synchronous for the caller: the TRBs are queued,
//! the doorbell is rung and the caller sleeps until the event thread reports
//! completion or the timeout expires (the endpoint is then stopped and its
//! ring skipped past the aborted TD).
//!
//! Devices behind external hubs are addressed with the slot context's route
//! string (one 4-bit downstream port number per hub tier) and root hub port;
//! low/full-speed devices behind a high-speed hub also name that hub's
//! transaction translator (TT hub slot and port, MTT). Unplugging a hub
//! removes its whole subtree, deepest devices first.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};

use super::hub::HubState;
use super::{ConfigDesc, DeviceDesc, EndpointDesc, InterfaceDesc, Speed, UsbError};
use crate::drivers::pci::{self, PciDevice};
use crate::drivers::virtio::{DmaBuf, IrqSignal, dma_barrier};
use crate::hal::now_ns;
use crate::sched::{self, Mutex, WaitQueue};
use crate::sync::SpinLock;

// ---- register offsets and bits ---------------------------------------------

// Capability registers
const CAP_HCSPARAMS1: usize = 0x04;
const CAP_HCSPARAMS2: usize = 0x08;
const CAP_HCCPARAMS1: usize = 0x10;
const CAP_DBOFF: usize = 0x14;
const CAP_RTSOFF: usize = 0x18;

// Operational registers
const OP_USBCMD: usize = 0x00;
const OP_USBSTS: usize = 0x04;
const OP_PAGESIZE: usize = 0x08;
const OP_CRCR: usize = 0x18;
const OP_DCBAAP: usize = 0x30;
const OP_CONFIG: usize = 0x38;
const OP_PORTS: usize = 0x400;

const CMD_RS: u32 = 1 << 0;
const CMD_HCRST: u32 = 1 << 1;
const CMD_INTE: u32 = 1 << 2;
const CMD_HSEE: u32 = 1 << 3;

const STS_HCH: u32 = 1 << 0;
const STS_HSE: u32 = 1 << 2;
const STS_EINT: u32 = 1 << 3;
const STS_CNR: u32 = 1 << 11;
const STS_HCE: u32 = 1 << 12;

const CRCR_CA: u64 = 1 << 2;

// Interrupter 0 (runtime registers)
const IR0: usize = 0x20;
const IR_IMAN: usize = IR0;
const IR_IMOD: usize = IR0 + 0x04;
const IR_ERSTSZ: usize = IR0 + 0x08;
const IR_ERSTBA: usize = IR0 + 0x10;
const IR_ERDP: usize = IR0 + 0x18;
const IMAN_IP: u32 = 1 << 0;
const IMAN_IE: u32 = 1 << 1;
const ERDP_EHB: u64 = 1 << 3;

// PORTSC
const PORT_CCS: u32 = 1 << 0;
const PORT_PED: u32 = 1 << 1;
const PORT_PR: u32 = 1 << 4;
const PORT_PP: u32 = 1 << 9;
const PORT_CSC: u32 = 1 << 17;
const PORT_PRC: u32 = 1 << 21;
const PORT_CHANGES: u32 = 0x7f << 17; // CSC PEC WRC OCC PRC PLC CEC
/// Bits that read back their value and are safe to write back unchanged
/// (everything else is RW1C or has a side effect when written as 1).
const PORT_PRESERVE: u32 = (1 << 0) | (1 << 3) | (0xf << 10) | (1 << 30) | (0xf << 5) | (1 << 9) | (3 << 14) | (7 << 25);

// TRB types
const TRB_NORMAL: u32 = 1;
const TRB_SETUP: u32 = 2;
const TRB_DATA: u32 = 3;
const TRB_STATUS: u32 = 4;
const TRB_LINK: u32 = 6;
const TRB_ENABLE_SLOT: u32 = 9;
const TRB_DISABLE_SLOT: u32 = 10;
const TRB_ADDRESS_DEVICE: u32 = 11;
const TRB_CONFIGURE_EP: u32 = 12;
const TRB_EVALUATE_CTX: u32 = 13;
const TRB_RESET_EP: u32 = 14;
const TRB_STOP_EP: u32 = 15;
const TRB_SET_TR_DEQ: u32 = 16;
const EV_TRANSFER: u32 = 32;
const EV_CMD_COMPLETE: u32 = 33;
const EV_PORT_CHANGE: u32 = 34;
const EV_HOST_CONTROLLER: u32 = 37;

// TRB control bits
const TRB_CYCLE: u32 = 1 << 0;
const TRB_TC: u32 = 1 << 1; // link: toggle cycle
const TRB_ISP: u32 = 1 << 2;
const TRB_CH: u32 = 1 << 4;
const TRB_IOC: u32 = 1 << 5;
const TRB_IDT: u32 = 1 << 6;
const TRB_DIR_IN: u32 = 1 << 16;

// Completion codes
const CC_SUCCESS: u8 = 1;
const CC_STALL: u8 = 6;
const CC_SHORT_PACKET: u8 = 13;

// Endpoint context states
const EP_RUNNING: u32 = 1;
const EP_HALTED: u32 = 2;

/// TRBs per ring segment (the last one is the link TRB).
const RING_TRBS: usize = 256;
const EVENT_TRBS: usize = 256;
const CTRL_BUF: usize = 4096;
const CMD_TIMEOUT_MS: u64 = 2000;
const CTRL_TIMEOUT_MS: u64 = 3000;

#[inline]
fn trb_type(t: u32) -> u32 {
    t << 10
}

// ---- MMIO -----------------------------------------------------------------

#[derive(Clone, Copy)]
struct Mmio(usize);

impl Mmio {
    fn r8(&self, off: usize) -> u8 {
        unsafe { ((self.0 + off) as *const u8).read_volatile() }
    }
    fn r32(&self, off: usize) -> u32 {
        unsafe { ((self.0 + off) as *const u32).read_volatile() }
    }
    fn w32(&self, off: usize, v: u32) {
        unsafe { ((self.0 + off) as *mut u32).write_volatile(v) }
    }
    /// 64-bit registers are written as two dwords (low first), which every
    /// controller accepts, unlike a single 64-bit access.
    fn w64(&self, off: usize, v: u64) {
        self.w32(off, v as u32);
        self.w32(off + 4, (v >> 32) as u32);
    }
}

fn dma_r32(b: &DmaBuf, off: usize) -> u32 {
    unsafe { b.ptr::<u32>(off).read_volatile() }
}
fn dma_w32(b: &DmaBuf, off: usize, v: u32) {
    unsafe { b.ptr::<u32>(off).write_volatile(v) }
}
fn dma_w64(b: &DmaBuf, off: usize, v: u64) {
    dma_w32(b, off, v as u32);
    dma_w32(b, off + 4, (v >> 32) as u32);
}

// ---- rings ------------------------------------------------------------------

/// One TRB to be queued: its three non-cycle fields plus, for completion
/// accounting, the offset/length of the data it moves within the transfer.
#[derive(Clone, Copy)]
struct TrbSpec {
    param: u64,
    status: u32,
    control: u32,
    off: usize,
    len: usize,
}

/// A producer ring (command or transfer ring) of one segment closed by a
/// link TRB that toggles the cycle state.
struct Ring {
    buf: DmaBuf,
    enq: usize,
    cycle: bool,
}

impl Ring {
    fn new() -> Option<Ring> {
        let buf = DmaBuf::new(RING_TRBS * 16)?;
        let link = (RING_TRBS - 1) * 16;
        dma_w64(&buf, link, buf.pa as u64);
        dma_w32(&buf, link + 8, 0);
        dma_w32(&buf, link + 12, trb_type(TRB_LINK) | TRB_TC);
        Some(Ring { buf, enq: 0, cycle: true })
    }

    fn pa(&self) -> u64 {
        self.buf.pa as u64
    }

    /// Dequeue pointer (with DCS) matching the current enqueue position, for
    /// Set TR Dequeue Pointer / endpoint contexts.
    fn deq_ptr(&self) -> u64 {
        (self.buf.pa + self.enq * 16) as u64 | self.cycle as u64
    }

    fn write(&mut self, t: &TrbSpec, cycle: bool) -> u64 {
        let off = self.enq * 16;
        dma_w64(&self.buf, off, t.param);
        dma_w32(&self.buf, off + 8, t.status);
        dma_barrier();
        dma_w32(&self.buf, off + 12, (t.control & !TRB_CYCLE) | cycle as u32);
        let pa = (self.buf.pa + off) as u64;
        self.enq += 1;
        if self.enq == RING_TRBS - 1 {
            // Hand the link TRB to the controller (chained if the TD continues).
            let link = (RING_TRBS - 1) * 16;
            let ctl = trb_type(TRB_LINK) | TRB_TC | (t.control & TRB_CH) | self.cycle as u32;
            dma_barrier();
            dma_w32(&self.buf, link + 12, ctl);
            self.cycle = !self.cycle;
            self.enq = 0;
        }
        pa
    }

    /// Queue a TD. The first TRB's cycle bit is flipped last so the
    /// controller can never see a partially written TD.
    fn push_td(&mut self, td: &[TrbSpec]) -> Vec<u64> {
        let mut pas = Vec::with_capacity(td.len());
        let first_cycle = self.cycle;
        for (i, t) in td.iter().enumerate() {
            let c = if i == 0 { !self.cycle } else { self.cycle };
            pas.push(self.write(t, c));
        }
        dma_barrier();
        let off = pas[0] as usize - self.buf.pa;
        let ctl = dma_r32(&self.buf, off + 12);
        dma_w32(&self.buf, off + 12, (ctl & !TRB_CYCLE) | first_cycle as u32);
        dma_barrier();
        pas
    }

    fn push(&mut self, param: u64, status: u32, control: u32) -> u64 {
        self.push_td(&[TrbSpec { param, status, control, off: 0, len: 0 }])[0]
    }
}

/// The consumer side: one event ring segment described by a one-entry ERST.
struct EventRing {
    buf: DmaBuf,
    erst: DmaBuf,
    deq: usize,
    cycle: bool,
}

impl EventRing {
    fn new() -> Option<EventRing> {
        let buf = DmaBuf::new(EVENT_TRBS * 16)?;
        let erst = DmaBuf::new(64)?;
        dma_w64(&erst, 0, buf.pa as u64);
        dma_w32(&erst, 8, EVENT_TRBS as u32);
        dma_w32(&erst, 12, 0);
        Some(EventRing { buf, erst, deq: 0, cycle: true })
    }

    fn pending(&self) -> bool {
        dma_barrier();
        dma_r32(&self.buf, self.deq * 16 + 12) & TRB_CYCLE == self.cycle as u32
    }

    /// Take the next event TRB, if the controller has written one.
    fn next(&mut self) -> Option<[u32; 4]> {
        if !self.pending() {
            return None;
        }
        dma_barrier();
        let off = self.deq * 16;
        let ev = [dma_r32(&self.buf, off), dma_r32(&self.buf, off + 4), dma_r32(&self.buf, off + 8), dma_r32(&self.buf, off + 12)];
        self.deq += 1;
        if self.deq == EVENT_TRBS {
            self.deq = 0;
            self.cycle = !self.cycle;
        }
        Some(ev)
    }

    fn deq_pa(&self) -> u64 {
        (self.buf.pa + self.deq * 16) as u64
    }
}

// ---- devices and endpoints ------------------------------------------------------

/// A class driver bound to one interface; `detach` runs when the device is
/// unplugged (the device is already marked gone, so transfers fail fast).
pub trait ClassDriver: Send + Sync {
    fn detach(&self);
}

/// Callback run on the event thread with each interrupt-IN report.
pub type ReportFn = Arc<dyn Fn(&[u8]) + Send + Sync>;

/// A TD waiting for completion.
struct Pending {
    /// (TRB physical address, data offset, data length) for each TRB.
    trbs: Vec<(u64, usize, usize)>,
    /// Control TD: a short data stage is followed by a status-stage event.
    control: bool,
    actual: usize,
    result: Option<u8>,
}

/// An interrupt-IN transfer, requeued after each report (automatically, or
/// by the owner with [`Device::rearm_interrupt`] when `manual`).
struct IntrPipe {
    buf: DmaBuf,
    len: usize,
    cb: ReportFn,
    trb: u64,
    errors: u32,
    manual: bool,
}

pub struct Endpoint {
    dci: usize,
    desc: Option<EndpointDesc>,
    mps: AtomicU32,
    ring: SpinLock<Ring>,
    pending: SpinLock<Option<Pending>>,
    intr: SpinLock<Option<IntrPipe>>,
    /// Serialises transfers on this endpoint.
    lock: Mutex<()>,
}

impl Endpoint {
    fn new(dci: usize, desc: Option<EndpointDesc>, mps: u16) -> Option<Arc<Endpoint>> {
        Some(Arc::new(Endpoint {
            dci,
            desc,
            mps: AtomicU32::new(mps as u32),
            ring: SpinLock::named("xhci-ring", Ring::new()?),
            pending: SpinLock::named("xhci-pend", None),
            intr: SpinLock::named("xhci-intr", None),
            lock: Mutex::new(()),
        }))
    }
}

/// Where a device sits in the USB tree.
#[derive(Clone, Copy, Debug, Default)]
pub struct Location {
    /// Root hub port the branch hangs off (1-based).
    pub root_port: u8,
    /// xHCI route string: the downstream hub port at each tier, 4 bits per
    /// tier, tier 1 (the hub on the root port) in bits 0..3.
    pub route: u32,
    /// Number of hubs between the root port and the device.
    pub depth: u8,
    /// Parent hub (slot, port) of a device behind a hub.
    pub parent: Option<(u8, u8)>,
    /// Transaction translator (hub slot, hub port, multi-TT) of a low/full-
    /// speed device behind a high-speed hub.
    pub tt: Option<(u8, u8, bool)>,
}

impl Location {
    pub fn root(port: u8) -> Location {
        Location { root_port: port, ..Default::default() }
    }

    /// Port path such as "2" (root port 2) or "2.4.1" (port 1 of the hub on
    /// port 4 of the hub on root port 2).
    pub fn path(&self) -> String {
        let mut s = alloc::format!("{}", self.root_port);
        for t in 0..self.depth as u32 {
            s.push_str(&alloc::format!(".{}", (self.route >> (4 * t)) & 0xf));
        }
        s
    }
}

/// An addressed USB device.
pub struct Device {
    hc: &'static Xhci,
    pub slot: u8,
    pub loc: Location,
    pub speed: Speed,
    desc: SpinLock<DeviceDesc>,
    out_ctx: DmaBuf,
    in_ctx: DmaBuf,
    ctrl_buf: DmaBuf,
    eps: SpinLock<[Option<Arc<Endpoint>>; 32]>,
    gone: AtomicBool,
    drivers: SpinLock<Vec<Box<dyn ClassDriver>>>,
    /// Set for hubs once their descriptor was read.
    pub hub: SpinLock<Option<HubState>>,
}

/// A USB SETUP packet (request type, request, value, index, length) as the
/// immediate data of a Setup TRB.
fn setup_packet(rt: u8, req: u8, value: u16, index: u16, len: usize) -> u64 {
    rt as u64 | (req as u64) << 8 | (value as u64) << 16 | (index as u64) << 32 | (len as u64) << 48
}

impl Device {
    pub fn descriptor(&self) -> DeviceDesc {
        *self.desc.lock()
    }
    pub fn is_gone(&self) -> bool {
        self.gone.load(Ordering::Acquire)
    }
    fn ep(&self, dci: usize) -> Option<Arc<Endpoint>> {
        self.eps.lock().get(dci).cloned().flatten()
    }
    fn ctx_size(&self) -> usize {
        self.hc.csz
    }
    /// Endpoint state from the output device context.
    fn ep_state(&self, dci: usize) -> u32 {
        dma_barrier();
        dma_r32(&self.out_ctx, dci * self.ctx_size()) & 7
    }

    /// Control transfer with an IN data stage. Returns the bytes received.
    pub fn control_in(&self, rt: u8, req: u8, value: u16, index: u16, buf: &mut [u8]) -> Result<usize, UsbError> {
        let ep0 = self.ep(1).ok_or(UsbError::Gone)?;
        let _g = ep0.lock.lock();
        let len = buf.len().min(CTRL_BUF);
        let n = self.control_locked(&ep0, setup_packet(rt, req, value, index, len), len, true)?.min(len);
        buf[..n].copy_from_slice(&self.ctrl_buf.as_slice()[..n]);
        Ok(n)
    }

    /// Control transfer with an optional OUT data stage.
    pub fn control_out(&self, rt: u8, req: u8, value: u16, index: u16, data: &[u8]) -> Result<(), UsbError> {
        let ep0 = self.ep(1).ok_or(UsbError::Gone)?;
        let _g = ep0.lock.lock();
        let len = data.len().min(CTRL_BUF);
        self.ctrl_buf.as_mut_slice()[..len].copy_from_slice(&data[..len]);
        self.control_locked(&ep0, setup_packet(rt, req, value, index, len), len, false).map(|_| ())
    }

    /// A control transfer with the 8-byte `setup` packet and `len` bytes of
    /// data in `ctrl_buf` (in or out).
    fn control_locked(&self, ep0: &Endpoint, setup: u64, len: usize, dir_in: bool) -> Result<usize, UsbError> {
        let trt = if len == 0 {
            0
        } else if dir_in {
            3
        } else {
            2
        };
        let mut td = Vec::with_capacity(3);
        td.push(TrbSpec { param: setup, status: 8, control: trb_type(TRB_SETUP) | TRB_IDT | trt << 16, off: 0, len: 0 });
        if len > 0 {
            let dir = if dir_in { TRB_DIR_IN } else { 0 };
            td.push(TrbSpec { param: self.ctrl_buf.pa as u64, status: len as u32, control: trb_type(TRB_DATA) | TRB_ISP | dir, off: 0, len });
        }
        // The status stage runs in the opposite direction of the data stage.
        let sdir = if len == 0 || !dir_in { TRB_DIR_IN } else { 0 };
        td.push(TrbSpec { param: 0, status: 0, control: trb_type(TRB_STATUS) | TRB_IOC | sdir, off: 0, len: 0 });
        self.hc.transfer(self, ep0, &td, true, CTRL_TIMEOUT_MS)
    }

    /// Bulk transfer of `len` bytes at `off` in `buf` on endpoint `addr`.
    /// Returns the bytes actually transferred. A `timeout_ms` of `u64::MAX`
    /// waits until the transfer completes or the device is unplugged (a
    /// network adapter's receive pipe).
    pub fn bulk(&self, addr: u8, buf: &DmaBuf, off: usize, len: usize, timeout_ms: u64) -> Result<usize, UsbError> {
        let ep = self.ep(super::dci(addr)).ok_or(UsbError::Gone)?;
        let _g = ep.lock.lock();
        let len = len.min(buf.len.saturating_sub(off));
        let mps = ep.mps.load(Ordering::Relaxed).max(1) as usize;
        // TRB buffers must not cross a 64 KiB boundary.
        let mut td = Vec::new();
        let mut pos = 0;
        loop {
            let pa = buf.pa + off + pos;
            let n = (len - pos).min(0x10000 - (pa & 0xffff));
            let left_after = len - pos - n;
            let td_size = left_after.div_ceil(mps).min(31) as u32;
            td.push(TrbSpec { param: pa as u64, status: n as u32 | td_size << 17, control: trb_type(TRB_NORMAL) | TRB_ISP | TRB_CH, off: pos, len: n });
            pos += n;
            if pos >= len {
                break;
            }
        }
        let last = td.last_mut().unwrap();
        last.control = (last.control & !TRB_CH) | TRB_IOC;
        self.hc.transfer(self, &ep, &td, false, timeout_ms)
    }

    /// Clear a halt condition on endpoint `addr`: CLEAR_FEATURE(ENDPOINT_HALT)
    /// on the device and a reset of the host side (ring and data toggle).
    pub fn clear_halt(&self, addr: u8) -> Result<(), UsbError> {
        let ep = self.ep(super::dci(addr)).ok_or(UsbError::Gone)?;
        let r = self.control_out(super::RT_EP_OUT, super::REQ_CLEAR_FEATURE, super::FEATURE_ENDPOINT_HALT, addr as u16, &[]);
        let _g = ep.lock.lock();
        if self.ep_state(ep.dci) == EP_HALTED {
            self.hc.reset_endpoint(self, &ep);
        } else {
            // Not halted on the host: re-initialise the endpoint to reset its toggle.
            self.hc.reset_endpoint(self, &ep);
            let _ = self.hc.configure_endpoints(self, core::slice::from_ref(&ep), true);
        }
        r
    }

    /// Start a self-requeueing interrupt-IN transfer of `len` bytes on
    /// endpoint `addr`; `cb` runs on the event thread with each report.
    pub fn start_interrupt_in(&self, addr: u8, len: usize, cb: ReportFn) -> bool {
        self.start_intr(addr, len, cb, false)
    }

    /// Like [`Device::start_interrupt_in`], but after each report the pipe
    /// stays idle until [`Device::rearm_interrupt`] is called.
    pub fn start_interrupt_in_manual(&self, addr: u8, len: usize, cb: ReportFn) -> bool {
        self.start_intr(addr, len, cb, true)
    }

    fn start_intr(&self, addr: u8, len: usize, cb: ReportFn, manual: bool) -> bool {
        let Some(ep) = self.ep(super::dci(addr)) else {
            return false;
        };
        let len = len.max(1);
        let Some(buf) = DmaBuf::new(len) else {
            return false;
        };
        *ep.intr.lock() = Some(IntrPipe { buf, len, cb, trb: 0, errors: 0, manual });
        self.hc.queue_intr(self, &ep);
        true
    }

    /// Queue the next transfer of a manual interrupt pipe (no-op while one
    /// is still pending).
    pub fn rearm_interrupt(&self, addr: u8) {
        if let Some(ep) = self.ep(super::dci(addr))
            && !self.is_gone()
        {
            self.hc.queue_intr(self, &ep);
        }
    }

    pub fn add_driver(&self, d: Box<dyn ClassDriver>) {
        self.drivers.lock().push(d);
    }
}

/// Root hub or hub port state as seen by the worker.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PortState {
    Empty,
    /// Enumeration failed; retried after the next connect change.
    Failed,
    Device(u8),
}

enum Work {
    Port(u8),
    /// Recover a failed interrupt pipe (slot, dci).
    Recover(u8, usize),
    /// Status changes reported by the hub in a slot (bitmap of its ports).
    HubChange(u8, u32),
}

#[derive(Clone, Copy)]
struct CmdResult {
    trb: u64,
    cc: u8,
    slot: u8,
}

/// The class driver (other than the network driver) that handles interface `i`.
fn class_driver(i: &InterfaceDesc) -> Option<&'static str> {
    if super::hub::matches(i) {
        Some("hub")
    } else if super::hid::matches(i) {
        Some("hid")
    } else if super::storage::matches(i) {
        Some("storage")
    } else {
        None
    }
}

// ---- controller -----------------------------------------------------------------

pub struct Xhci {
    name: String,
    op: Mmio,
    rt: Mmio,
    db: Mmio,
    max_slots: u8,
    max_ports: u8,
    /// Context size (32 or 64 bytes, HCCPARAMS1.CSZ).
    csz: usize,
    /// USB major revision of each port (from the Supported Protocol capabilities).
    port_proto: Vec<u8>,
    dcbaa: DmaBuf,
    _scratch: Vec<DmaBuf>,
    cmd_ring: SpinLock<Ring>,
    cmd_lock: Mutex<()>,
    cmd_result: SpinLock<Option<CmdResult>>,
    events: SpinLock<EventRing>,
    sig: &'static IrqSignal,
    has_irq: AtomicBool,
    /// Woken on every command/transfer completion.
    done_wq: WaitQueue,
    slots: SpinLock<Vec<Option<Arc<Device>>>>,
    ports: SpinLock<Vec<PortState>>,
    work: SpinLock<VecDeque<Work>>,
    work_wq: WaitQueue,
}

static COUNT: AtomicUsize = AtomicUsize::new(0);

/// Find every xHCI controller (PCI class 0c.03.30) and start a driver thread for it.
pub fn probe_all() {
    for d in pci::find(|d| d.class == 0x0c && d.subclass == 0x03 && d.prog_if == 0x30) {
        let idx = COUNT.fetch_add(1, Ordering::Relaxed);
        sched::spawn_kernel("xhci", move || {
            let Some(hc) = Xhci::start(d, idx) else {
                return;
            };
            sched::spawn_kernel("xhci-evt", move || hc.event_loop());
            hc.worker();
        });
    }
}

/// Poll `cond` every millisecond until it holds or `ms` milliseconds passed.
fn poll_ms(ms: u64, mut cond: impl FnMut() -> bool) -> bool {
    let deadline = now_ns() + ms * 1_000_000;
    loop {
        if cond() {
            return true;
        }
        if now_ns() >= deadline {
            return cond();
        }
        sched::sleep_ms(1);
    }
}

fn irq_handler(ctx: usize) {
    let hc = unsafe { &*(ctx as *const Xhci) };
    // Acknowledge: USBSTS.EINT then IMAN.IP (both RW1C; needed for INTx).
    if hc.op.r32(OP_USBSTS) & STS_EINT != 0 {
        hc.op.w32(OP_USBSTS, STS_EINT);
    }
    let iman = hc.rt.r32(IR_IMAN);
    if iman & IMAN_IP != 0 {
        hc.rt.w32(IR_IMAN, iman | IMAN_IP);
    }
    IrqSignal::handler(hc.sig.ctx());
}

/// Hand the controller over from the firmware (USB Legacy Support capability).
fn bios_handoff(name: &str, base: Mmio, hcc1: u32) {
    let mut off = ((hcc1 >> 16) as usize) << 2;
    let mut n = 0;
    while off != 0 && n < 64 {
        let cap = base.r32(off);
        if cap & 0xff == 1 {
            if cap & (1 << 16) != 0 {
                base.w32(off, cap | (1 << 24)); // OS owned semaphore
                if !poll_ms(1000, || base.r32(off) & (1 << 16) == 0) {
                    klog!("{}: BIOS did not release the controller, taking it anyway", name);
                    base.w32(off, base.r32(off) & !(1 << 16));
                }
            }
            // Disable SMIs and clear the pending SMI events (RW1C).
            let ctl = base.r32(off + 4);
            base.w32(off + 4, (ctl & !((1 << 0) | (1 << 4) | (7 << 13))) | (7 << 29));
            return;
        }
        let next = ((cap >> 8) & 0xff) as usize;
        if next == 0 {
            break;
        }
        off += next << 2;
        n += 1;
    }
}

/// Intel 7/8/9-series chipsets power up with their ports routed to the EHCI
/// controllers; switch the SuperSpeed terminations and USB2 ports to xHCI.
fn intel_route_ports(pci: &PciDevice) {
    if pci.vendor != 0x8086 || ![0x1e31, 0x8c31, 0x8cb1, 0x9c31, 0x9cb1].contains(&pci.device) {
        return;
    }
    pci.write32(0xd8, pci.read32(0xdc)); // USB3_PSSEN <- USB3PRM
    pci.write32(0xd0, pci.read32(0xd4)); // XUSB2PR <- XUSB2PRM
}

/// Major USB revision per port from the Supported Protocol capabilities.
fn port_protocols(base: Mmio, hcc1: u32, ports: usize) -> Vec<u8> {
    let mut v = alloc::vec![0u8; ports];
    let mut off = ((hcc1 >> 16) as usize) << 2;
    let mut n = 0;
    while off != 0 && n < 64 {
        let cap = base.r32(off);
        if cap & 0xff == 2 {
            let major = (cap >> 24) as u8;
            let p = base.r32(off + 8);
            let first = (p & 0xff) as usize;
            let count = ((p >> 8) & 0xff) as usize;
            for i in first..first + count {
                if (1..=ports).contains(&i) {
                    v[i - 1] = major;
                }
            }
        }
        let next = ((cap >> 8) & 0xff) as usize;
        if next == 0 {
            break;
        }
        off += next << 2;
        n += 1;
    }
    v
}

impl Xhci {
    /// Take over, reset and start the controller.
    fn start(pci: PciDevice, idx: usize) -> Option<&'static Xhci> {
        let name = alloc::format!("xhci{}", idx);
        pci.enable(false);
        intel_route_ports(&pci);
        let Some(base) = pci.map_bar(0) else {
            klog!("{}: no memory BAR", name);
            return None;
        };
        let cap = Mmio(base);
        let caplen = cap.r8(0) as usize;
        let version = cap.r32(0) >> 16;
        let hcs1 = cap.r32(CAP_HCSPARAMS1);
        let hcs2 = cap.r32(CAP_HCSPARAMS2);
        let hcc1 = cap.r32(CAP_HCCPARAMS1);
        let op = Mmio(base + caplen);
        let rt = Mmio(base + (cap.r32(CAP_RTSOFF) & !0x1f) as usize);
        let db = Mmio(base + (cap.r32(CAP_DBOFF) & !3) as usize);
        if hcs1 == 0xffff_ffff {
            klog!("{}: controller not responding", name);
            return None;
        }

        bios_handoff(&name, cap, hcc1);

        // Halt, then reset.
        op.w32(OP_USBCMD, op.r32(OP_USBCMD) & !(CMD_RS | CMD_INTE));
        if !poll_ms(100, || op.r32(OP_USBSTS) & STS_HCH != 0) {
            klog!("{}: controller did not halt", name);
        }
        op.w32(OP_USBCMD, CMD_HCRST);
        sched::sleep_ms(1);
        if !poll_ms(1000, || op.r32(OP_USBCMD) & CMD_HCRST == 0 && op.r32(OP_USBSTS) & STS_CNR == 0) {
            klog!("{}: reset timed out", name);
            return None;
        }

        let max_slots = (hcs1 & 0xff) as u8;
        let max_ports = (hcs1 >> 24) as u8;
        let csz = if hcc1 & (1 << 2) != 0 { 64 } else { 32 };
        let page_size = (op.r32(OP_PAGESIZE) & 0xffff).trailing_zeros() as usize;
        let page_size = 4096usize << page_size;
        if hcc1 & 1 == 0 {
            klog!("{}: controller is 32-bit only (AC64=0)", name);
        }
        op.w32(OP_CONFIG, (op.r32(OP_CONFIG) & !0xff) | max_slots as u32);

        // Device context base address array (+ scratchpad buffers).
        let dcbaa = DmaBuf::new((max_slots as usize + 1) * 8)?;
        let nscratch = (((hcs2 >> 21) & 0x1f) << 5 | (hcs2 >> 27) & 0x1f) as usize;
        let mut scratch = Vec::new();
        if nscratch > 0 {
            let arr = DmaBuf::new(nscratch * 8)?;
            for i in 0..nscratch {
                let b = DmaBuf::new(page_size)?;
                dma_w64(&arr, i * 8, b.pa as u64);
                scratch.push(b);
            }
            dma_w64(&dcbaa, 0, arr.pa as u64);
            scratch.push(arr);
        }
        dma_barrier();
        op.w64(OP_DCBAAP, dcbaa.pa as u64);

        // Command ring.
        let cmd_ring = Ring::new()?;
        op.w64(OP_CRCR, cmd_ring.pa() | 1);

        // Event ring for interrupter 0.
        let events = EventRing::new()?;
        rt.w32(IR_ERSTSZ, 1);
        rt.w64(IR_ERDP, events.buf.pa as u64);
        rt.w64(IR_ERSTBA, events.erst.pa as u64);
        rt.w32(IR_IMOD, 160); // 40 us moderation interval

        let port_proto = port_protocols(cap, hcc1, max_ports as usize);
        let hc: &'static Xhci = Box::leak(Box::new(Xhci {
            name,
            op,
            rt,
            db,
            max_slots,
            max_ports,
            csz,
            port_proto,
            dcbaa,
            _scratch: scratch,
            cmd_ring: SpinLock::named("xhci-cmd", cmd_ring),
            cmd_lock: Mutex::new(()),
            cmd_result: SpinLock::named("xhci-cmdres", None),
            events: SpinLock::named("xhci-evt", events),
            sig: IrqSignal::new(),
            has_irq: AtomicBool::new(false),
            done_wq: WaitQueue::new(),
            slots: SpinLock::named("xhci-slots", alloc::vec![None; max_slots as usize + 1]),
            ports: SpinLock::named("xhci-ports", alloc::vec![PortState::Empty; max_ports as usize + 1]),
            work: SpinLock::named("xhci-work", VecDeque::new()),
            work_wq: WaitQueue::new(),
        }));

        let irq = pci.setup_irq(irq_handler, hc as *const Xhci as usize);
        hc.has_irq.store(irq.is_some(), Ordering::Relaxed);
        rt.w32(IR_IMAN, IMAN_IE | IMAN_IP);
        op.w32(OP_USBCMD, CMD_RS | CMD_INTE | CMD_HSEE);
        if !poll_ms(100, || op.r32(OP_USBSTS) & STS_HCH == 0) {
            klog!("{}: controller did not start", hc.name);
            return None;
        }

        let usb2: Vec<usize> = (1..=max_ports as usize).filter(|&p| hc.port_proto[p - 1] == 2).collect();
        let usb3: Vec<usize> = (1..=max_ports as usize).filter(|&p| hc.port_proto[p - 1] >= 3).collect();
        klog!(
            "{}: {:02x}:{:02x}.{} {:04x}:{:04x} xHCI {}.{:02x}, {} slots, {} ports ({} USB2, {} USB3), {}-byte contexts, {} scratchpads, {}",
            hc.name,
            pci.bus,
            pci.dev,
            pci.func,
            pci.vendor,
            pci.device,
            version >> 8,
            version & 0xff,
            max_slots,
            max_ports,
            usb2.len(),
            usb3.len(),
            csz,
            nscratch,
            irq.unwrap_or("polled")
        );

        // Power the ports if the controller has port power switches.
        let mut powered = false;
        for p in 1..=max_ports {
            let sc = hc.portsc(p);
            if sc & PORT_PP == 0 {
                hc.set_portsc(p, (sc & PORT_PRESERVE) | PORT_PP);
                powered = true;
            }
        }
        if powered {
            sched::sleep_ms(20);
        }
        Some(hc)
    }

    fn port_reg(p: u8) -> usize {
        OP_PORTS + 0x10 * (p as usize - 1)
    }
    fn portsc(&self, p: u8) -> u32 {
        self.op.r32(Self::port_reg(p))
    }
    fn set_portsc(&self, p: u8, v: u32) {
        self.op.w32(Self::port_reg(p), v);
    }

    fn ring_doorbell(&self, slot: u8, target: u32) {
        dma_barrier();
        self.db.w32(slot as usize * 4, target);
    }

    /// Sleep until `cond` holds or `deadline` (ns) passes.
    fn wait_for(&self, deadline: u64, mut cond: impl FnMut() -> bool) -> bool {
        loop {
            if cond() {
                return true;
            }
            if now_ns() >= deadline {
                return false;
            }
            // u64::MAX: no deadline (see `Device::bulk`).
            let limit = (deadline != u64::MAX).then_some(deadline);
            if !self.done_wq.wait_until_timeout(limit, &mut cond) && now_ns() < deadline {
                // Woken early (e.g. the calling process was killed): don't spin.
                sched::sleep_ms(1);
            }
        }
    }

    // ---- event thread ------------------------------------------------------------

    fn event_loop(&'static self) {
        let mut last_irqs = 0;
        let mut misses = 0;
        loop {
            let n = self.process_events();
            let has_irq = self.has_irq.load(Ordering::Relaxed);
            if has_irq {
                // Interrupts that never arrive (bad routing) degrade to polling.
                let irqs = self.sig.count.load(Ordering::Relaxed);
                if n > 0 && irqs == last_irqs {
                    misses += 1;
                    if misses == 5 {
                        klog!("{}: no interrupts arriving, switching to polling", self.name);
                        self.has_irq.store(false, Ordering::Relaxed);
                    }
                } else if irqs != last_irqs {
                    misses = 0;
                }
                last_irqs = irqs;
                let sig = self.sig;
                sig.wq.wait_until_timeout(Some(now_ns() + 50_000_000), || sig.done.swap(false, Ordering::AcqRel) || self.events.lock().pending());
            } else {
                sched::sleep_ms(1);
            }
        }
    }

    /// Drain the event ring. Returns the number of events handled.
    fn process_events(&self) -> usize {
        let mut n = 0;
        loop {
            let ev = self.events.lock().next();
            let Some(ev) = ev else { break };
            self.dispatch(ev);
            n += 1;
            if n % 64 == 0 {
                self.update_erdp();
            }
        }
        if n > 0 {
            self.update_erdp();
        }
        let sts = self.op.r32(OP_USBSTS);
        if sts & (STS_HSE | STS_HCE) != 0 {
            static REPORTED: AtomicBool = AtomicBool::new(false);
            if !REPORTED.swap(true, Ordering::Relaxed) {
                klog!("{}: host controller error (USBSTS {:#x})", self.name, sts);
            }
        }
        n
    }

    fn update_erdp(&self) {
        let pa = self.events.lock().deq_pa();
        self.rt.w64(IR_ERDP, pa | ERDP_EHB);
    }

    fn dispatch(&self, ev: [u32; 4]) {
        let param = ev[0] as u64 | (ev[1] as u64) << 32;
        let cc = (ev[2] >> 24) as u8;
        let kind = (ev[3] >> 10) & 0x3f;
        let slot = (ev[3] >> 24) as u8;
        match kind {
            EV_TRANSFER => {
                let dci = ((ev[3] >> 16) & 0x1f) as usize;
                self.on_transfer(slot, dci, param, cc, (ev[2] & 0xff_ffff) as usize);
            }
            EV_CMD_COMPLETE => {
                *self.cmd_result.lock() = Some(CmdResult { trb: param, cc, slot });
                self.done_wq.wake_all();
            }
            EV_PORT_CHANGE => {
                let port = (param >> 24) as u8;
                self.queue_work(Work::Port(port));
            }
            EV_HOST_CONTROLLER => klog!("{}: host controller event, code {}", self.name, cc),
            _ => {}
        }
    }

    fn on_transfer(&self, slot: u8, dci: usize, trb: u64, cc: u8, residual: usize) {
        let dev = self.slots.lock().get(slot as usize).cloned().flatten();
        let Some(dev) = dev else { return };
        let Some(ep) = dev.ep(dci) else { return };

        // Interrupt pipe report?
        let mut report: Option<(ReportFn, Vec<u8>, bool)> = None;
        let mut failed = false;
        {
            let mut ip = ep.intr.lock();
            if let Some(p) = ip.as_mut().filter(|p| p.trb == trb) {
                p.trb = 0;
                if cc == CC_SUCCESS || cc == CC_SHORT_PACKET {
                    let n = p.len - residual.min(p.len);
                    dma_barrier();
                    report = Some((p.cb.clone(), p.buf.as_slice()[..n].to_vec(), p.manual));
                    p.errors = 0;
                } else {
                    p.errors += 1;
                    failed = true;
                }
            }
        }
        if let Some((cb, data, manual)) = report {
            cb(&data);
            if !dev.is_gone() && !manual {
                self.queue_intr(&dev, &ep);
            }
            return;
        }
        if failed {
            if !dev.is_gone() {
                self.queue_work(Work::Recover(slot, dci));
            }
            return;
        }

        // Synchronous transfer completion.
        {
            let mut pg = ep.pending.lock();
            let Some(p) = pg.as_mut().filter(|p| p.result.is_none()) else {
                return;
            };
            let Some(i) = p.trbs.iter().position(|t| t.0 == trb) else {
                return;
            };
            let (_, off, len) = p.trbs[i];
            let last = i + 1 == p.trbs.len();
            match cc {
                CC_SUCCESS => {
                    if last {
                        p.result = Some(cc);
                    }
                }
                CC_SHORT_PACKET => {
                    if len > 0 {
                        p.actual = off + len - residual.min(len);
                    }
                    if last || !p.control {
                        p.result = Some(cc);
                    }
                }
                _ => p.result = Some(cc),
            }
        }
        self.done_wq.wake_all();
    }

    fn queue_work(&self, w: Work) {
        self.work.lock().push_back(w);
        self.work_wq.wake_all();
    }

    /// Queue port changes reported by the hub in `slot` (merged with changes
    /// for the same hub that are still waiting).
    pub fn queue_hub_change(&self, slot: u8, bits: u32) {
        {
            let mut q = self.work.lock();
            let mut merged = false;
            for w in q.iter_mut() {
                if let Work::HubChange(s, b) = w
                    && *s == slot
                {
                    *b |= bits;
                    merged = true;
                }
            }
            if !merged {
                q.push_back(Work::HubChange(slot, bits));
            }
        }
        self.work_wq.wake_all();
    }

    fn queue_intr(&self, dev: &Device, ep: &Endpoint) {
        let mut ip = ep.intr.lock();
        let Some(p) = ip.as_mut() else { return };
        if p.trb != 0 {
            return;
        }
        let t = TrbSpec { param: p.buf.pa as u64, status: p.len as u32, control: trb_type(TRB_NORMAL) | TRB_ISP | TRB_IOC, off: 0, len: p.len };
        p.trb = ep.ring.lock().push_td(&[t])[0];
        drop(ip);
        self.ring_doorbell(dev.slot, ep.dci as u32);
    }

    // ---- commands and transfers ------------------------------------------------

    /// Run a command; returns the slot id from the completion event.
    fn command(&self, param: u64, control: u32) -> Result<u8, u8> {
        let _g = self.cmd_lock.lock();
        *self.cmd_result.lock() = None;
        let pa = self.cmd_ring.lock().push(param, 0, control);
        self.ring_doorbell(0, 0);
        let deadline = now_ns() + CMD_TIMEOUT_MS * 1_000_000;
        let done = || self.cmd_result.lock().is_some_and(|r| r.trb == pa);
        if !self.wait_for(deadline, done) {
            klog!("{}: command type {} timed out", self.name, (control >> 10) & 0x3f);
            // Abort the command ring; the next doorbell restarts it.
            self.op.w64(OP_CRCR, CRCR_CA);
            poll_ms(100, || self.op.r32(OP_CRCR) & (1 << 3) == 0);
            return Err(0);
        }
        let r = self.cmd_result.lock().take().unwrap();
        if r.cc == CC_SUCCESS { Ok(r.slot) } else { Err(r.cc) }
    }

    /// Queue a TD on `ep`, ring its doorbell and wait for completion.
    fn transfer(&self, dev: &Device, ep: &Endpoint, td: &[TrbSpec], control: bool, timeout_ms: u64) -> Result<usize, UsbError> {
        if dev.is_gone() {
            return Err(UsbError::Gone);
        }
        let total: usize = td.iter().map(|t| t.len).sum();
        {
            // Hold `pending` while queueing so the completion can't be missed.
            let mut pg = ep.pending.lock();
            let pas = ep.ring.lock().push_td(td);
            *pg = Some(Pending { trbs: pas.iter().zip(td).map(|(&pa, t)| (pa, t.off, t.len)).collect(), control, actual: total, result: None });
        }
        self.ring_doorbell(dev.slot, ep.dci as u32);
        let deadline = if timeout_ms == u64::MAX { u64::MAX } else { now_ns().saturating_add(timeout_ms.saturating_mul(1_000_000)) };
        self.wait_for(deadline, || dev.is_gone() || ep.pending.lock().as_ref().is_some_and(|p| p.result.is_some()));
        let p = ep.pending.lock().take();
        if dev.is_gone() {
            return Err(UsbError::Gone);
        }
        dma_barrier();
        match p.and_then(|p| p.result.map(|r| (r, p.actual))) {
            Some((CC_SUCCESS | CC_SHORT_PACKET, n)) => Ok(n),
            Some((CC_STALL, _)) => {
                self.reset_endpoint(dev, ep);
                Err(UsbError::Stall)
            }
            Some((cc, _)) => {
                klog!("{}: slot {} ep {} transfer failed, code {}", self.name, dev.slot, ep.dci, cc);
                self.reset_endpoint(dev, ep);
                Err(UsbError::Failed(cc))
            }
            None => {
                klog!("{}: slot {} ep {} transfer timed out", self.name, dev.slot, ep.dci);
                self.reset_endpoint(dev, ep);
                Err(UsbError::Timeout)
            }
        }
    }

    /// Bring an endpoint back to a usable state after an error or timeout:
    /// reset it if halted, stop it if running, then move its dequeue pointer
    /// past everything queued so far.
    fn reset_endpoint(&self, dev: &Device, ep: &Endpoint) {
        if dev.is_gone() {
            return;
        }
        let ctl = (dev.slot as u32) << 24 | (ep.dci as u32) << 16;
        match dev.ep_state(ep.dci) {
            EP_HALTED => {
                let _ = self.command(0, trb_type(TRB_RESET_EP) | ctl);
            }
            EP_RUNNING => {
                let _ = self.command(0, trb_type(TRB_STOP_EP) | ctl);
            }
            _ => {}
        }
        *ep.pending.lock() = None;
        let deq = ep.ring.lock().deq_ptr();
        if let Err(cc) = self.command(deq, trb_type(TRB_SET_TR_DEQ) | ctl) {
            klog!("{}: slot {} ep {}: set dequeue pointer failed ({})", self.name, dev.slot, ep.dci, cc);
        }
    }

    /// Write an endpoint context into the input context.
    fn write_ep_ctx(&self, dev: &Device, ep: &Endpoint) {
        let base = (ep.dci + 1) * self.csz;
        let ctx = &dev.in_ctx;
        for i in 0..self.csz / 4 {
            dma_w32(ctx, base + i * 4, 0);
        }
        let deq = ep.ring.lock().deq_ptr();
        let Some(d) = ep.desc else {
            // EP0 (control)
            let mps = ep.mps.load(Ordering::Relaxed);
            dma_w32(ctx, base + 4, 3 << 1 | 4 << 3 | mps << 16);
            dma_w64(ctx, base + 8, deq);
            dma_w32(ctx, base + 16, 8);
            return;
        };
        let ep_type = match (d.kind, d.is_in()) {
            (1, false) => 1,
            (2, false) => 2,
            (3, false) => 3,
            (1, true) => 5,
            (2, true) => 6,
            _ => 7,
        };
        let mps = (d.max_packet & 0x7ff) as u32;
        let burst = match dev.speed {
            Speed::Super | Speed::SuperPlus => d.max_burst as u32,
            Speed::High if d.kind == 1 || d.kind == 3 => ((d.max_packet >> 11) & 3) as u32,
            _ => 0,
        };
        let interval = match (dev.speed, d.kind) {
            (_, 2) => 0,
            (Speed::Low | Speed::Full, 3) => {
                // bInterval in frames (ms): exponent of 125 us units.
                let v = d.interval.max(1) as u32 * 8;
                (31 - v.leading_zeros()).clamp(3, 10)
            }
            (Speed::Full, 1) => (d.interval.clamp(1, 16) as u32 - 1) + 3,
            _ => d.interval.clamp(1, 16) as u32 - 1,
        };
        let cerr = if d.kind == 1 { 0 } else { 3 };
        let esit = if d.kind == 2 { 0 } else { mps * (burst + 1) };
        let avg = match d.kind {
            2 => 3072,
            _ => mps,
        };
        dma_w32(ctx, base, interval << 16 | (esit >> 16) << 24);
        dma_w32(ctx, base + 4, cerr << 1 | ep_type << 3 | burst << 8 | mps << 16);
        dma_w64(ctx, base + 8, deq);
        dma_w32(ctx, base + 16, avg | (esit & 0xffff) << 16);
    }

    /// Write the slot context into the input context: speed, route string,
    /// root port, hub fields (once the device is known to be a hub) and the
    /// transaction translator.
    fn write_slot_ctx(&self, dev: &Device, entries: u32) {
        let base = self.csz;
        for i in 0..self.csz / 4 {
            dma_w32(&dev.in_ctx, base + i * 4, 0);
        }
        let loc = dev.loc;
        let hub = dev.hub.lock().as_ref().map(|h| (h.nports as u32, h.ttt as u32, h.mtt));
        let mut dw0 = loc.route & 0xf_ffff | (dev.speed as u32) << 20 | entries << 27;
        let mtt = match hub {
            Some((_, _, mtt)) => mtt && dev.speed == Speed::High,
            None => loc.tt.is_some_and(|t| t.2),
        };
        if mtt {
            dw0 |= 1 << 25;
        }
        if hub.is_some() {
            dw0 |= 1 << 26;
        }
        let (nports, ttt) = hub.map_or((0, 0), |h| (h.0, h.1));
        let (tt_slot, tt_port) = loc.tt.map_or((0, 0), |t| (t.0 as u32, t.1 as u32));
        dma_w32(&dev.in_ctx, base, dw0);
        dma_w32(&dev.in_ctx, base + 4, (loc.root_port as u32) << 16 | nports << 24);
        dma_w32(&dev.in_ctx, base + 8, tt_slot | tt_port << 8 | ttt << 16);
    }

    fn clear_input_ctl(&self, dev: &Device, drop: u32, add: u32) {
        for i in 0..self.csz / 4 {
            dma_w32(&dev.in_ctx, i * 4, 0);
        }
        dma_w32(&dev.in_ctx, 0, drop);
        dma_w32(&dev.in_ctx, 4, add);
    }

    /// Configure Endpoint for `eps` (adding them, or re-initialising them
    /// with drop + add when `reinit`).
    fn configure_endpoints(&self, dev: &Device, eps: &[Arc<Endpoint>], reinit: bool) -> Result<(), u8> {
        let mut add = 1;
        let mut drop = 0;
        for ep in eps {
            add |= 1 << ep.dci;
            if reinit {
                drop |= 1 << ep.dci;
            }
        }
        self.clear_input_ctl(dev, drop, add);
        let max_dci = (1..32).rev().find(|&i| dev.ep(i).is_some()).unwrap_or(1) as u32;
        self.write_slot_ctx(dev, max_dci);
        for ep in eps {
            self.write_ep_ctx(dev, ep);
        }
        dma_barrier();
        self.command(dev.in_ctx.pa as u64, trb_type(TRB_CONFIGURE_EP) | (dev.slot as u32) << 24).map(|_| ())
    }

    // ---- worker: ports and enumeration ---------------------------------------------

    fn worker(&'static self) {
        for p in 1..=self.max_ports {
            self.handle_port(p);
        }
        loop {
            self.work_wq.wait_until(|| !self.work.lock().is_empty());
            let w = self.work.lock().pop_front();
            match w {
                Some(Work::Port(p)) => self.handle_port(p),
                Some(Work::Recover(slot, dci)) => self.recover_intr(slot, dci),
                Some(Work::HubChange(slot, bits)) => {
                    let dev = self.slots.lock().get(slot as usize).cloned().flatten();
                    if let Some(dev) = dev {
                        super::hub::handle_change(self, &dev, bits);
                    }
                }
                None => {}
            }
        }
    }

    fn handle_port(&'static self, p: u8) {
        if p == 0 || p > self.max_ports {
            return;
        }
        let sc = self.portsc(p);
        if sc & PORT_CHANGES != 0 {
            self.set_portsc(p, (sc & PORT_PRESERVE) | (sc & PORT_CHANGES));
        }
        let connected = sc & PORT_CCS != 0;
        let state = self.ports.lock()[p as usize];
        if state != PortState::Empty && (!connected || sc & PORT_CSC != 0) {
            self.detach(p);
        }
        if connected && self.ports.lock()[p as usize] == PortState::Empty {
            let ok = self.attach(p);
            if !ok {
                let mut ports = self.ports.lock();
                if ports[p as usize] == PortState::Empty {
                    ports[p as usize] = PortState::Failed;
                }
            }
        }
    }

    /// Reset the port if needed and enumerate the device on it.
    fn attach(&'static self, p: u8) -> bool {
        sched::sleep_ms(50); // connect debounce
        let mut sc = self.portsc(p);
        if sc & PORT_CCS == 0 {
            return true;
        }
        if sc & PORT_PED == 0 {
            // USB2 ports need a reset to enable; USB3 ports normally train
            // on their own, a reset (hot reset) does no harm there either.
            self.set_portsc(p, (sc & PORT_PRESERVE) | PORT_PR);
            if !poll_ms(500, || self.portsc(p) & (PORT_PRC | PORT_PED) != 0 && self.portsc(p) & PORT_PR == 0) {
                klog!("{}: port {}: reset timed out", self.name, p);
                return false;
            }
            sc = self.portsc(p);
            self.set_portsc(p, (sc & PORT_PRESERVE) | (sc & PORT_CHANGES & !PORT_CSC));
            sched::sleep_ms(10); // reset recovery
            sc = self.portsc(p);
            if sc & PORT_PED == 0 {
                klog!("{}: port {}: not enabled after reset (PORTSC {:#x})", self.name, p, sc);
                return false;
            }
        }
        let Some(speed) = Speed::from_portsc((sc >> 10) & 0xf) else {
            klog!("{}: port {}: unknown speed (PORTSC {:#x})", self.name, p, sc);
            return false;
        };
        match self.enumerate(Location::root(p), speed, &|slot| self.ports.lock()[p as usize] = PortState::Device(slot)) {
            Ok(()) => true,
            Err(e) => {
                klog!("{}: port {}: enumeration failed: {}", self.name, p, e);
                self.detach(p); // frees the slot if one was enabled
                self.ports.lock()[p as usize] = PortState::Failed;
                false
            }
        }
    }

    /// Address and configure the device at `loc` and attach class drivers.
    /// `record` is told the slot as soon as one is enabled, so the caller can
    /// free it (through its port state) if a later step fails.
    pub fn enumerate(&'static self, loc: Location, speed: Speed, record: &dyn Fn(u8)) -> Result<(), &'static str> {
        let slot = self.command(0, trb_type(TRB_ENABLE_SLOT)).map_err(|_| "Enable Slot failed")?;
        if slot == 0 || slot > self.max_slots {
            return Err("bad slot id");
        }
        let ctx_bytes = 33 * self.csz;
        let mps0 = speed.default_mps0();
        let dev = Arc::new(Device {
            hc: self,
            slot,
            loc,
            speed,
            desc: SpinLock::named("usb-desc", DeviceDesc::default()),
            out_ctx: DmaBuf::new(ctx_bytes).ok_or("out of memory")?,
            in_ctx: DmaBuf::new(ctx_bytes).ok_or("out of memory")?,
            ctrl_buf: DmaBuf::new(CTRL_BUF).ok_or("out of memory")?,
            eps: SpinLock::named("usb-eps", Default::default()),
            gone: AtomicBool::new(false),
            drivers: SpinLock::named("usb-drv", Vec::new()),
            hub: SpinLock::named("usb-hub", None),
        });
        let ep0 = Endpoint::new(1, None, mps0).ok_or("out of memory")?;
        dev.eps.lock()[1] = Some(ep0.clone());
        dma_w64(&self.dcbaa, slot as usize * 8, dev.out_ctx.pa as u64);
        self.slots.lock()[slot as usize] = Some(dev.clone());
        record(slot);

        // Address Device with slot + EP0 contexts.
        self.clear_input_ctl(&dev, 0, 0b11);
        self.write_slot_ctx(&dev, 1);
        self.write_ep_ctx(&dev, &ep0);
        dma_barrier();
        self.command(dev.in_ctx.pa as u64, trb_type(TRB_ADDRESS_DEVICE) | (slot as u32) << 24).map_err(|_| "Address Device failed")?;
        sched::sleep_ms(2);

        // The real EP0 max packet size is in the first 8 bytes of the device descriptor.
        let mut b = [0u8; 18];
        dev.control_in(super::RT_DEV_IN, super::REQ_GET_DESCRIPTOR, (super::DESC_DEVICE as u16) << 8, 0, &mut b[..8])
            .map_err(|_| "GET_DESCRIPTOR(device) failed")?;
        let real_mps = match speed {
            Speed::Super | Speed::SuperPlus => 1u16 << b[7].min(9),
            _ => (b[7] as u16).max(8),
        };
        if real_mps != mps0 {
            ep0.mps.store(real_mps as u32, Ordering::Relaxed);
            self.clear_input_ctl(&dev, 0, 0b10);
            self.write_ep_ctx(&dev, &ep0);
            dma_barrier();
            self.command(dev.in_ctx.pa as u64, trb_type(TRB_EVALUATE_CTX) | (slot as u32) << 24).map_err(|_| "Evaluate Context failed")?;
        }
        let n = dev
            .control_in(super::RT_DEV_IN, super::REQ_GET_DESCRIPTOR, (super::DESC_DEVICE as u16) << 8, 0, &mut b)
            .map_err(|_| "GET_DESCRIPTOR(device) failed")?;
        let desc = DeviceDesc::parse(&b[..n]).ok_or("bad device descriptor")?;
        *dev.desc.lock() = desc;
        klog!(
            "usb: port {} slot {}: {} device {:04x}:{:04x} class {:02x}.{:02x}.{:02x} ({}), USB {:x}.{:x}, EP0 {} bytes{}",
            loc.path(),
            slot,
            speed.name(),
            desc.vendor,
            desc.product,
            desc.class,
            desc.subclass,
            desc.protocol,
            super::class_name(desc.class),
            desc.usb_version >> 8,
            (desc.usb_version >> 4) & 0xf,
            real_mps,
            match (loc.parent, loc.tt) {
                (Some((hs, hp)), Some((ts, tp, mtt))) => alloc::format!(
                    ", behind hub slot {} port {}, route {:#x}, TT hub slot {} port {}{}",
                    hs,
                    hp,
                    loc.route,
                    ts,
                    tp,
                    if mtt { " (MTT)" } else { "" }
                ),
                (Some((hs, hp)), None) => alloc::format!(", behind hub slot {} port {}, route {:#x}", hs, hp, loc.route),
                _ => String::new(),
            }
        );

        // Configurations: most devices have one. Of several (a network
        // adapter may offer RNDIS and CDC-ECM in two) the one our drivers
        // handle best is used; the first wins a tie.
        let mut best: Option<(u8, ConfigDesc, Option<usbnet::Function>)> = None;
        for idx in 0..desc.num_configs.clamp(1, 8) {
            let Ok(raw) = self.read_config(&dev, idx) else { continue };
            let Some(cfg) = ConfigDesc::parse(&raw) else { continue };
            let net = super::net::choose(&raw);
            let rank = match &net {
                Some(f) => 1 + super::net::rank(f),
                None => cfg.interfaces.iter().any(|i| class_driver(i).is_some()) as u8,
            };
            if best.as_ref().is_none_or(|b| rank > b.0) {
                best = Some((rank, cfg, net));
            }
        }
        let (_, cfg, net) = best.ok_or("no readable configuration descriptor")?;
        if desc.num_configs > 1 {
            klog!("usb: slot {}: configuration {} of {}", slot, cfg.value, desc.num_configs);
        }

        // Pick the interfaces our class drivers handle.
        let mut claimed: Vec<(InterfaceDesc, &'static str)> = Vec::new();
        for i in &cfg.interfaces {
            let in_net = net.as_ref().is_some_and(|f| f.control_iface == i.number || f.data_iface == i.number);
            let drv = if in_net { Some("net") } else { class_driver(i) };
            klog!(
                "usb: slot {} interface {}: class {:02x}.{:02x}.{:02x} ({}), {} endpoints -> {}",
                slot,
                i.number,
                i.class,
                i.subclass,
                i.protocol,
                super::class_name(i.class),
                i.endpoints.len(),
                drv.unwrap_or("no driver")
            );
            if let Some(d) = drv
                && !in_net
            {
                claimed.push((i.clone(), d));
            }
        }

        dev.control_out(super::RT_DEV_OUT, super::REQ_SET_CONFIGURATION, cfg.value as u16, 0, &[]).map_err(|_| "SET_CONFIGURATION failed")?;

        // A hub must be described in the slot context before its endpoint is configured.
        if let Some((i, _)) = claimed.iter().find(|(_, d)| *d == "hub") {
            super::hub::configure(&dev, i)?;
        }

        // Configure the endpoints of the claimed interfaces.
        let mut eps = Vec::new();
        let net_eps = net.as_ref().map(super::net::endpoints).unwrap_or_default();
        for e in claimed.iter().flat_map(|(i, _)| i.endpoints.iter()).chain(net_eps.iter()) {
            if e.kind == super::KIND_BULK || e.kind == super::KIND_INTERRUPT {
                let ep = Endpoint::new(e.dci(), Some(*e), e.max_packet & 0x7ff).ok_or("out of memory")?;
                dev.eps.lock()[e.dci()] = Some(ep.clone());
                eps.push(ep);
            }
        }
        if !eps.is_empty() {
            self.configure_endpoints(&dev, &eps, false).map_err(|_| "Configure Endpoint failed")?;
        }

        for (i, d) in &claimed {
            let drv = match *d {
                "hub" => super::hub::start(self, &dev),
                "hid" => super::hid::attach(&dev, i),
                _ => super::storage::attach(&dev, i),
            };
            if let Some(drv) = drv {
                dev.add_driver(drv);
            }
        }
        if let Some(f) = &net
            && let Some(drv) = super::net::attach(&dev, f)
        {
            dev.add_driver(drv);
        }
        Ok(())
    }

    /// Read configuration descriptor `idx` with all its sub-descriptors
    /// (the header first for the total length).
    fn read_config(&self, dev: &Device, idx: u8) -> Result<Vec<u8>, &'static str> {
        let value = (super::DESC_CONFIG as u16) << 8 | idx as u16;
        let mut h = [0u8; 9];
        dev.control_in(super::RT_DEV_IN, super::REQ_GET_DESCRIPTOR, value, 0, &mut h).map_err(|_| "GET_DESCRIPTOR(config) failed")?;
        let total = (u16::from_le_bytes([h[2], h[3]]) as usize).clamp(9, CTRL_BUF);
        let mut cb = alloc::vec![0u8; total];
        let n = dev.control_in(super::RT_DEV_IN, super::REQ_GET_DESCRIPTOR, value, 0, &mut cb).map_err(|_| "GET_DESCRIPTOR(config) failed")?;
        cb.truncate(n);
        Ok(cb)
    }

    /// The device on root port `p` went away: detach it (and, for a hub,
    /// everything behind it).
    fn detach(&'static self, p: u8) {
        let state = core::mem::replace(&mut self.ports.lock()[p as usize], PortState::Empty);
        if let PortState::Device(slot) = state {
            self.detach_slot(slot);
        }
    }

    /// Detach the device in `slot`: first the devices behind it if it is a
    /// hub, then its class drivers; finally free the slot.
    pub fn detach_slot(&'static self, slot: u8) {
        if slot == 0 || slot > self.max_slots {
            return;
        }
        let dev = self.slots.lock()[slot as usize].take();
        if let Some(dev) = dev {
            dev.gone.store(true, Ordering::Release);
            self.done_wq.wake_all();
            let children: Vec<u8> = dev
                .hub
                .lock()
                .as_mut()
                .map(|h| {
                    h.ports
                        .iter_mut()
                        .filter_map(|s| match core::mem::replace(s, PortState::Empty) {
                            PortState::Device(c) => Some(c),
                            _ => None,
                        })
                        .collect()
                })
                .unwrap_or_default();
            for c in children {
                self.detach_slot(c);
            }
            let drivers: Vec<Box<dyn ClassDriver>> = dev.drivers.lock().drain(..).collect();
            for d in drivers {
                d.detach();
            }
            let desc = dev.descriptor();
            klog!(
                "usb: port {} slot {}: {}device {:04x}:{:04x} disconnected",
                dev.loc.path(),
                slot,
                if dev.hub.lock().is_some() { "hub " } else { "" },
                desc.vendor,
                desc.product
            );
        }
        if let Err(cc) = self.command(0, trb_type(TRB_DISABLE_SLOT) | (slot as u32) << 24) {
            klog!("{}: Disable Slot {} failed ({})", self.name, slot, cc);
        }
        dma_w64(&self.dcbaa, slot as usize * 8, 0);
    }

    /// Restart a failed interrupt pipe (runs on the worker).
    fn recover_intr(&'static self, slot: u8, dci: usize) {
        let dev = self.slots.lock().get(slot as usize).cloned().flatten();
        let Some(dev) = dev else { return };
        let Some(ep) = dev.ep(dci) else { return };
        let errors = ep.intr.lock().as_ref().map_or(0, |p| p.errors);
        if errors > 10 {
            klog!("{}: slot {} ep {}: interrupt pipe keeps failing, giving up", self.name, slot, dci);
            return;
        }
        let halted = dev.ep_state(dci) == EP_HALTED;
        self.reset_endpoint(&dev, &ep);
        if halted && let Some(d) = ep.desc {
            let _ = dev.control_out(super::RT_EP_OUT, super::REQ_CLEAR_FEATURE, super::FEATURE_ENDPOINT_HALT, d.address as u16, &[]);
        }
        if errors > 1 {
            sched::sleep_ms(10 * errors as u64);
        }
        self.queue_intr(&dev, &ep);
    }
}
