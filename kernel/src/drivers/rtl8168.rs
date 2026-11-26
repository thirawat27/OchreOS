//! Realtek RTL8168/8111 and RTL8169 gigabit Ethernet (PCI 10ec:8168, 8161,
//! 8169, 8167) and the RTL8101/8102 fast-Ethernet relatives (10ec:8136) that
//! share the descriptor interface. The most common wired network chip in
//! desktop PCs and laptops.
//!
//! Two descriptor rings of 16-byte entries (`opts1`, `opts2`, 64-bit buffer
//! address); `OWN` gives an entry to the card, `EOR` marks the last one. Each
//! entry has its own 2 KiB buffer. Received lengths include the 4-byte CRC.
//!
//! Not exercised by the test suite: QEMU does not emulate this chip. Some chip
//! revisions want PHY firmware for a gigabit link; without it the link may stay
//! down, which the driver reports rather than hides.

use alloc::boxed::Box;
use alloc::vec::Vec;

use crate::drivers::pci::PciDevice;
use crate::drivers::virtio::{DmaBuf, dma_barrier};
use crate::net::device::{self, MAX_FRAME, NetDevice};

const IDR0: usize = 0x00;
const MAR0: usize = 0x08;
const TNPDS: usize = 0x20;
const CR: usize = 0x37;
const TPPOLL: usize = 0x38;
const IMR: usize = 0x3c;
const ISR: usize = 0x3e;
const TCR: usize = 0x40;
const RCR: usize = 0x44;
const CFG9346: usize = 0x50;
const PHY_STATUS: usize = 0x6c;
const RMS: usize = 0xda;
const CPLUS_CMD: usize = 0xe0;
const RDSAR: usize = 0xe4;
const MTPS: usize = 0xec;

const CR_RST: u8 = 1 << 4;
const CR_RE: u8 = 1 << 3;
const CR_TE: u8 = 1 << 2;
const TPPOLL_NPQ: u8 = 1 << 6;
const CFG_UNLOCK: u8 = 0xc0;
const CFG_LOCK: u8 = 0x00;
const PHY_LINK: u8 = 1 << 1;

const INT_ROK: u16 = 1 << 0;
const INT_RER: u16 = 1 << 1;
const INT_TOK: u16 = 1 << 2;
const INT_RDU: u16 = 1 << 4;
const INT_LINK: u16 = 1 << 5;
const INT_FOVW: u16 = 1 << 6;

const RCR_APM: u32 = 1 << 1;
const RCR_AM: u32 = 1 << 2;
const RCR_AB: u32 = 1 << 3;
const RCR_MXDMA_UNLIMITED: u32 = 7 << 8;
const RCR_RXFTH_NONE: u32 = 7 << 13;
const TCR_MXDMA_UNLIMITED: u32 = 7 << 8;
const TCR_IFG_STD: u32 = 3 << 24;

const OWN: u32 = 1 << 31;
const EOR: u32 = 1 << 30;
const FS: u32 = 1 << 29;
const LS: u32 = 1 << 28;
/// Receive error summary.
const RX_RES: u32 = 1 << 21;
const LEN_MASK: u32 = 0x3fff;

const NRX: usize = 64;
const NTX: usize = 64;
const BUF: usize = 2048;
const DESC: usize = 16;

pub struct Rtl8168 {
    mmio: usize,
    rx_ring: DmaBuf,
    tx_ring: DmaBuf,
    rx_bufs: DmaBuf,
    tx_bufs: DmaBuf,
    rx_next: usize,
    tx_head: usize,
    tx_clean: usize,
    mac: [u8; 6],
    has_irq: bool,
}

unsafe impl Send for Rtl8168 {}

fn r8(m: usize, r: usize) -> u8 {
    unsafe { ((m + r) as *const u8).read_volatile() }
}
fn r16(m: usize, r: usize) -> u16 {
    unsafe { ((m + r) as *const u16).read_volatile() }
}
fn w8(m: usize, r: usize, v: u8) {
    unsafe { ((m + r) as *mut u8).write_volatile(v) }
}
fn w16(m: usize, r: usize, v: u16) {
    unsafe { ((m + r) as *mut u16).write_volatile(v) }
}
fn w32(m: usize, r: usize, v: u32) {
    unsafe { ((m + r) as *mut u32).write_volatile(v) }
}
/// 64-bit registers are written low half first.
fn w64(m: usize, r: usize, v: u64) {
    w32(m, r, v as u32);
    w32(m, r + 4, (v >> 32) as u32);
}

fn irq(mmio: usize) {
    let s = r16(mmio, ISR);
    if s != 0 && s != 0xffff {
        w16(mmio, ISR, s);
        device::notify();
    }
}

/// Read descriptor `i` of `ring`: (opts1, opts2, address).
fn desc_opts1(ring: &DmaBuf, i: usize) -> u32 {
    unsafe { ring.ptr::<u32>(i * DESC).read_volatile() }
}
fn set_desc(ring: &DmaBuf, i: usize, opts1: u32, addr: u64) {
    unsafe {
        ring.ptr::<u32>(i * DESC + 4).write_volatile(0);
        ring.ptr::<u64>(i * DESC + 8).write_volatile(addr);
    }
    // OWN last, after the address is visible.
    dma_barrier();
    unsafe { ring.ptr::<u32>(i * DESC).write_volatile(opts1) };
}

impl Rtl8168 {
    fn give_rx(&self, i: usize) {
        let eor = if i == NRX - 1 { EOR } else { 0 };
        set_desc(&self.rx_ring, i, OWN | eor | BUF as u32, (self.rx_bufs.pa + i * BUF) as u64);
    }
}

impl NetDevice for Rtl8168 {
    fn name(&self) -> &'static str {
        "rtl8168"
    }
    fn mac(&self) -> [u8; 6] {
        self.mac
    }
    fn link_up(&self) -> bool {
        r8(self.mmio, PHY_STATUS) & PHY_LINK != 0
    }
    fn has_irq(&self) -> bool {
        self.has_irq
    }
    fn can_transmit(&mut self) -> bool {
        while self.tx_clean != self.tx_head {
            dma_barrier();
            if desc_opts1(&self.tx_ring, self.tx_clean) & OWN != 0 {
                break;
            }
            self.tx_clean = (self.tx_clean + 1) % NTX;
        }
        (self.tx_head + 1) % NTX != self.tx_clean
    }
    fn transmit(&mut self, frame: &[u8]) -> bool {
        if frame.is_empty() || frame.len() > MAX_FRAME || !self.can_transmit() {
            return false;
        }
        let i = self.tx_head;
        // The card pads short frames itself.
        self.tx_bufs.as_mut_slice()[i * BUF..i * BUF + frame.len()].copy_from_slice(frame);
        let eor = if i == NTX - 1 { EOR } else { 0 };
        set_desc(&self.tx_ring, i, OWN | eor | FS | LS | frame.len() as u32, (self.tx_bufs.pa + i * BUF) as u64);
        self.tx_head = (i + 1) % NTX;
        w8(self.mmio, TPPOLL, TPPOLL_NPQ);
        true
    }
    fn receive(&mut self) -> Option<Vec<u8>> {
        if !self.has_irq {
            let s = r16(self.mmio, ISR);
            if s != 0 && s != 0xffff {
                w16(self.mmio, ISR, s);
            }
        }
        loop {
            let i = self.rx_next;
            dma_barrier();
            let o = desc_opts1(&self.rx_ring, i);
            if o & OWN != 0 {
                return None;
            }
            let len = (o & LEN_MASK) as usize;
            // Whole frames only (a 2 KiB buffer holds any frame), no errors, CRC included.
            let ok = o & (FS | LS) == (FS | LS) && o & RX_RES == 0 && (14 + 4..=MAX_FRAME + 4).contains(&len);
            let frame = ok.then(|| self.rx_bufs.as_slice()[i * BUF..i * BUF + len - 4].to_vec());
            self.give_rx(i);
            self.rx_next = (i + 1) % NRX;
            if frame.is_some() {
                return frame;
            }
        }
    }
}

fn supported(d: &PciDevice) -> bool {
    d.vendor == 0x10ec && matches!(d.device, 0x8168 | 0x8161 | 0x8169 | 0x8167 | 0x8136)
}

pub fn init() {
    for pci in crate::drivers::pci::find(supported) {
        probe(pci);
    }
}

fn probe(pci: PciDevice) {
    pci.enable(false);
    // Memory BAR: 2 on most RTL8168 boards (BAR 0 is I/O), 1 on the RTL8169.
    let Some(mmio) = [2, 1].into_iter().find_map(|b| match pci.bar(b) {
        Some((_, size, false)) if size >= 256 => pci.map_bar(b),
        _ => None,
    }) else {
        klog!("rtl8168: {:04x} has no memory-mapped registers", pci.device);
        return;
    };
    w16(mmio, IMR, 0);
    w8(mmio, CR, CR_RST);
    let mut reset = false;
    for _ in 0..1000 {
        if r8(mmio, CR) & CR_RST == 0 {
            reset = true;
            break;
        }
        crate::hal::udelay(10);
    }
    if !reset {
        klog!("rtl8168: {:04x} reset did not finish", pci.device);
        return;
    }
    w16(mmio, ISR, 0xffff);

    let mut mac = [0u8; 6];
    for (i, b) in mac.iter_mut().enumerate() {
        *b = r8(mmio, IDR0 + i);
    }
    if mac == [0; 6] || mac == [0xff; 6] {
        klog!("rtl8168: {:04x} has no station address", pci.device);
        return;
    }

    let (Some(rx_ring), Some(tx_ring), Some(rx_bufs), Some(tx_bufs)) =
        (DmaBuf::new(NRX * DESC), DmaBuf::new(NTX * DESC), DmaBuf::new(NRX * BUF), DmaBuf::new(NTX * BUF))
    else {
        klog!("rtl8168: out of memory");
        return;
    };
    let mut dev = Rtl8168 { mmio, rx_ring, tx_ring, rx_bufs, tx_bufs, rx_next: 0, tx_head: 0, tx_clean: 0, mac, has_irq: false };
    for i in 0..NRX {
        dev.give_rx(i);
    }
    for i in 0..NTX {
        let eor = if i == NTX - 1 { EOR } else { 0 };
        set_desc(&dev.tx_ring, i, eor, 0);
    }
    dma_barrier();

    // The configuration registers are writable only while unlocked.
    w8(mmio, CFG9346, CFG_UNLOCK);
    w16(mmio, CPLUS_CMD, r16(mmio, CPLUS_CMD) & !((1 << 5) | (1 << 6))); // no checksum / VLAN offload
    w16(mmio, RMS, BUF as u16);
    w8(mmio, MTPS, 0x3f);
    w64(mmio, TNPDS, dev.tx_ring.pa as u64);
    w64(mmio, RDSAR, dev.rx_ring.pa as u64);
    w8(mmio, CR, CR_RE | CR_TE);
    w32(mmio, TCR, TCR_MXDMA_UNLIMITED | TCR_IFG_STD);
    w32(mmio, RCR, RCR_APM | RCR_AM | RCR_AB | RCR_MXDMA_UNLIMITED | RCR_RXFTH_NONE);
    for i in 0..8 {
        w8(mmio, MAR0 + i, 0xff);
    }
    w8(mmio, CFG9346, CFG_LOCK);

    dev.has_irq = pci.setup_irq(irq, mmio).is_some();
    if dev.has_irq {
        w16(mmio, IMR, INT_ROK | INT_RER | INT_TOK | INT_RDU | INT_LINK | INT_FOVW);
    }
    klog!(
        "rtl8168: {:04x} with {} rx / {} tx descriptors ({}), link {}",
        pci.device,
        NRX,
        NTX,
        if dev.has_irq { "irq" } else { "polled" },
        if dev.link_up() { "up" } else { "down (no cable, or the PHY needs firmware)" }
    );
    device::register(Box::new(dev));
}
