//! Realtek RTL8139 Fast Ethernet (PCI 10ec:8139). Common on older PCs and
//! emulated by QEMU (`-device rtl8139`) and VirtualBox.
//!
//! Receive: one 8 KiB ring in "wrap" mode (the card writes a frame past the end
//! instead of splitting it, so the buffer has 1.5 KiB of slack). Every frame is
//! a 4-byte header (status, length including the CRC) and the data, padded to
//! 4 bytes; `CAPR` tells the card how far the driver has read (minus 16, a
//! quirk of the chip). A header that makes no sense means the card lost track
//! (it happens on receive overflow), and the receiver is restarted.
//!
//! Transmit: four fixed slots used round-robin, each with its own buffer; the
//! card sets `OWN` in a slot's status when it has finished with it.
//!
//! The chip only addresses the low 4 GiB, so every DMA buffer is checked.

use alloc::boxed::Box;
use alloc::vec::Vec;

use crate::drivers::pci::PciDevice;
use crate::drivers::virtio::{DmaBuf, dma_barrier};
use crate::net::device::{self, MAX_FRAME, NetDevice};

// Registers (byte offsets in the MMIO window, BAR 1).
const IDR0: usize = 0x00;
const MAR0: usize = 0x08;
const TSD0: usize = 0x10;
const TSAD0: usize = 0x20;
const RBSTART: usize = 0x30;
const CR: usize = 0x37;
const CAPR: usize = 0x38;
const IMR: usize = 0x3c;
const ISR: usize = 0x3e;
const TCR: usize = 0x40;
const RCR: usize = 0x44;
const CONFIG1: usize = 0x52;
const MSR: usize = 0x58;

const CR_RST: u8 = 1 << 4;
const CR_RE: u8 = 1 << 3;
const CR_TE: u8 = 1 << 2;
const CR_BUFE: u8 = 1 << 0;

const TSD_OWN: u32 = 1 << 13;

const INT_ROK: u16 = 1 << 0;
const INT_RER: u16 = 1 << 1;
const INT_TOK: u16 = 1 << 2;
const INT_TER: u16 = 1 << 3;
const INT_RXOVW: u16 = 1 << 4;
const INT_LINK: u16 = 1 << 5;
const INT_FOVW: u16 = 1 << 6;

// RCR: accept physical match, multicast, broadcast; wrap; unlimited DMA burst;
// 8 KiB + 16 ring; no receive FIFO threshold.
const RCR_APM: u32 = 1 << 1;
const RCR_AM: u32 = 1 << 2;
const RCR_AB: u32 = 1 << 3;
const RCR_WRAP: u32 = 1 << 7;
const RCR_MXDMA_UNLIMITED: u32 = 7 << 8;
const RCR_RXFTH_NONE: u32 = 7 << 13;
// TCR: 2 KiB DMA burst, standard inter-frame gap.
const TCR_MXDMA_2K: u32 = 7 << 8;
const TCR_IFG_STD: u32 = 3 << 24;

const MSR_LINKB: u8 = 1 << 2;

const RX_RING: usize = 8192;
/// Ring + the 16 bytes the chip reserves + room for a wrapped frame.
const RX_BUF: usize = RX_RING + 16 + 1536 + 16;
const NTX: usize = 4;
const TX_BUF: usize = 2048;
/// Shortest Ethernet frame without the CRC; shorter ones are padded.
const MIN_FRAME: usize = 60;

/// Receive header status: frame received OK.
const RX_ROK: u16 = 1 << 0;

pub struct Rtl8139 {
    mmio: usize,
    rx: DmaBuf,
    tx: DmaBuf,
    /// Read offset in the receive ring.
    rx_off: usize,
    /// Next transmit slot, and which slots hold a frame the card has not finished.
    tx_next: usize,
    tx_busy: [bool; NTX],
    mac: [u8; 6],
    has_irq: bool,
}

unsafe impl Send for Rtl8139 {}

fn r8(m: usize, r: usize) -> u8 {
    unsafe { ((m + r) as *const u8).read_volatile() }
}
fn r16(m: usize, r: usize) -> u16 {
    unsafe { ((m + r) as *const u16).read_volatile() }
}
fn r32(m: usize, r: usize) -> u32 {
    unsafe { ((m + r) as *const u32).read_volatile() }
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

/// Interrupt handler: acknowledge (write-1-to-clear) and wake the network thread.
fn irq(mmio: usize) {
    let s = r16(mmio, ISR);
    if s != 0 && s != 0xffff {
        w16(mmio, ISR, s);
        device::notify();
    }
}

/// True if a DMA buffer lies entirely below 4 GiB.
fn low32(b: &DmaBuf) -> bool {
    (b.pa as u64) + (b.len as u64) <= 1 << 32
}

/// Whether a receive header describes a frame this driver can take: status OK
/// and a length (CRC included) between a minimal and a maximal Ethernet frame.
fn rx_header_ok(status: u16, len: u16) -> bool {
    let len = len as usize;
    status & RX_ROK != 0 && (14 + 4..=MAX_FRAME + 4).contains(&len)
}

/// Offset of the next frame after one of `len` bytes (CRC included) at `off`.
fn rx_next_off(off: usize, len: usize) -> usize {
    ((off + 4 + len + 3) & !3) % RX_RING
}

impl Rtl8139 {
    /// Start (or restart) the receiver at the beginning of the ring.
    fn start_rx(&mut self) {
        let m = self.mmio;
        w8(m, CR, CR_TE);
        w32(m, RBSTART, self.rx.pa as u32);
        self.rx_off = 0;
        w16(m, CAPR, (RX_RING as u16).wrapping_sub(16));
        w8(m, CR, CR_RE | CR_TE);
        // The chip wants the receive and transmit configuration after enabling them.
        w32(m, RCR, RCR_APM | RCR_AM | RCR_AB | RCR_WRAP | RCR_MXDMA_UNLIMITED | RCR_RXFTH_NONE);
        w32(m, TCR, TCR_MXDMA_2K | TCR_IFG_STD);
    }
}

impl NetDevice for Rtl8139 {
    fn name(&self) -> &'static str {
        "rtl8139"
    }
    fn mac(&self) -> [u8; 6] {
        self.mac
    }
    fn link_up(&self) -> bool {
        r8(self.mmio, MSR) & MSR_LINKB == 0
    }
    fn has_irq(&self) -> bool {
        self.has_irq
    }
    fn can_transmit(&mut self) -> bool {
        for i in 0..NTX {
            if self.tx_busy[i] && r32(self.mmio, TSD0 + i * 4) & TSD_OWN != 0 {
                self.tx_busy[i] = false;
            }
        }
        !self.tx_busy[self.tx_next]
    }
    fn transmit(&mut self, frame: &[u8]) -> bool {
        if frame.is_empty() || frame.len() > MAX_FRAME || !self.can_transmit() {
            return false;
        }
        let i = self.tx_next;
        let buf = &mut self.tx.as_mut_slice()[i * TX_BUF..(i + 1) * TX_BUF];
        buf[..frame.len()].copy_from_slice(frame);
        let len = frame.len().max(MIN_FRAME);
        buf[frame.len()..len].fill(0);
        dma_barrier();
        w32(self.mmio, TSAD0 + i * 4, (self.tx.pa + i * TX_BUF) as u32);
        // Writing the size with OWN clear hands the slot to the card.
        w32(self.mmio, TSD0 + i * 4, len as u32);
        self.tx_busy[i] = true;
        self.tx_next = (i + 1) % NTX;
        true
    }
    fn receive(&mut self) -> Option<Vec<u8>> {
        let m = self.mmio;
        if !self.has_irq {
            // Polled: keep the status register from filling up.
            let s = r16(m, ISR);
            if s & (INT_ROK | INT_RER | INT_RXOVW | INT_FOVW | INT_TOK | INT_TER | INT_LINK) != 0 {
                w16(m, ISR, s);
            }
        }
        if r8(m, CR) & CR_BUFE != 0 {
            return None;
        }
        dma_barrier();
        let off = self.rx_off;
        let b = self.rx.as_slice();
        let status = u16::from_le_bytes([b[off], b[off + 1]]);
        let len = u16::from_le_bytes([b[off + 2], b[off + 3]]);
        if !rx_header_ok(status, len) {
            klog!("rtl8139: bad receive header {:#06x}/{} at {}, restarting the receiver", status, len, off);
            self.start_rx();
            return None;
        }
        let data = len as usize - 4;
        let frame = b[off + 4..off + 4 + data].to_vec();
        self.rx_off = rx_next_off(off, len as usize);
        w16(m, CAPR, (self.rx_off as u16).wrapping_sub(16));
        Some(frame)
    }
}

pub fn init() {
    for pci in crate::drivers::pci::find(|d| d.vendor == 0x10ec && d.device == 0x8139) {
        probe(pci);
    }
}

fn probe(pci: PciDevice) {
    pci.enable(false);
    let Some(mmio) = pci.map_bar(1) else {
        klog!("rtl8139: BAR1 is not memory mapped");
        return;
    };
    // Power on, then software reset.
    w8(mmio, CONFIG1, 0);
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
        klog!("rtl8139: reset did not finish");
        return;
    }
    w16(mmio, IMR, 0);
    w16(mmio, ISR, 0xffff);

    let mut mac = [0u8; 6];
    for (i, b) in mac.iter_mut().enumerate() {
        *b = r8(mmio, IDR0 + i);
    }
    // All multicast groups (IPv6 neighbour discovery needs them).
    for i in 0..8 {
        w8(mmio, MAR0 + i, 0xff);
    }

    let (Some(rx), Some(tx)) = (DmaBuf::new(RX_BUF), DmaBuf::new(NTX * TX_BUF)) else {
        klog!("rtl8139: out of memory");
        return;
    };
    if !low32(&rx) || !low32(&tx) {
        klog!("rtl8139: no DMA memory below 4 GiB");
        return;
    }
    let mut dev = Rtl8139 { mmio, rx, tx, rx_off: 0, tx_next: 0, tx_busy: [false; NTX], mac, has_irq: false };
    dev.start_rx();

    dev.has_irq = pci.setup_irq(irq, mmio).is_some();
    if dev.has_irq {
        w16(mmio, IMR, INT_ROK | INT_RER | INT_TOK | INT_TER | INT_RXOVW | INT_FOVW | INT_LINK);
    }
    klog!("rtl8139: {}-byte receive ring, {} transmit slots ({})", RX_RING, NTX, if dev.has_irq { "irq" } else { "polled" });
    device::register(Box::new(dev));
}
