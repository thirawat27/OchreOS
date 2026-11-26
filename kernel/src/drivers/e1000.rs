//! Intel 8254x / 82574 gigabit Ethernet ("e1000"), QEMU's default x86 NIC.
//!
//! Uses the legacy receive and transmit descriptor formats with one 2 KiB
//! buffer per descriptor. The 82540EM that QEMU emulates has no MSI, so
//! unless the card offers plain MSI (or INTx on ARM) the network thread
//! polls it every couple of milliseconds.

use alloc::boxed::Box;
use alloc::vec::Vec;

use crate::drivers::pci::PciDevice;
use crate::drivers::virtio::{DmaBuf, dma_barrier};
use crate::net::device::{self, MAX_FRAME, NetDevice};

// Registers.
const CTRL: usize = 0x0000;
const STATUS: usize = 0x0008;
const EERD: usize = 0x0014;
const ICR: usize = 0x00c0;
const IMS: usize = 0x00d0;
const IMC: usize = 0x00d8;
const RCTL: usize = 0x0100;
const TCTL: usize = 0x0400;
const TIPG: usize = 0x0410;
const RDBAL: usize = 0x2800;
const RDBAH: usize = 0x2804;
const RDLEN: usize = 0x2808;
const RDH: usize = 0x2810;
const RDT: usize = 0x2818;
const TDBAL: usize = 0x3800;
const TDBAH: usize = 0x3804;
const TDLEN: usize = 0x3808;
const TDH: usize = 0x3810;
const TDT: usize = 0x3818;
const MTA: usize = 0x5200;
const RAL0: usize = 0x5400;
const RAH0: usize = 0x5404;

const CTRL_ASDE: u32 = 1 << 5;
const CTRL_SLU: u32 = 1 << 6;
const CTRL_RST: u32 = 1 << 26;
const CTRL_LRST: u32 = 1 << 3;
const CTRL_ILOS: u32 = 1 << 7;
const CTRL_VME: u32 = 1 << 30;
const CTRL_PHY_RST: u32 = 1 << 31;
const STATUS_LU: u32 = 1 << 1;

const RCTL_EN: u32 = 1 << 1;
const RCTL_MPE: u32 = 1 << 4;
const RCTL_BAM: u32 = 1 << 15;
const RCTL_SECRC: u32 = 1 << 26;
const TCTL_EN: u32 = 1 << 1;
const TCTL_PSP: u32 = 1 << 3;

const INT_LSC: u32 = 1 << 2;
const INT_RXDMT0: u32 = 1 << 4;
const INT_RXO: u32 = 1 << 6;
const INT_RXT0: u32 = 1 << 7;

const TX_CMD_EOP: u8 = 1 << 0;
const TX_CMD_IFCS: u8 = 1 << 1;
const TX_CMD_RS: u8 = 1 << 3;
const DD: u8 = 1 << 0;
const RX_EOP: u8 = 1 << 1;

const NRX: usize = 64;
const NTX: usize = 64;
const BUF: usize = 2048;

#[repr(C)]
#[derive(Clone, Copy)]
struct RxDesc {
    addr: u64,
    len: u16,
    csum: u16,
    status: u8,
    errors: u8,
    special: u16,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct TxDesc {
    addr: u64,
    len: u16,
    cso: u8,
    cmd: u8,
    status: u8,
    css: u8,
    special: u16,
}

pub struct E1000 {
    mmio: usize,
    rx_ring: DmaBuf,
    tx_ring: DmaBuf,
    rx_bufs: DmaBuf,
    tx_bufs: DmaBuf,
    rx_next: usize,
    tx_tail: usize,
    tx_clean: usize,
    mac: [u8; 6],
    has_irq: bool,
    name: &'static str,
}

unsafe impl Send for E1000 {}

fn rd(mmio: usize, r: usize) -> u32 {
    unsafe { ((mmio + r) as *const u32).read_volatile() }
}
fn wr(mmio: usize, r: usize, v: u32) {
    unsafe { ((mmio + r) as *mut u32).write_volatile(v) }
}

/// Interrupt handler: reading ICR acknowledges (and deasserts) the interrupt.
fn irq(mmio: usize) {
    if rd(mmio, ICR) != 0 {
        device::notify();
    }
}

impl E1000 {
    fn rx_desc(&self, i: usize) -> *mut RxDesc {
        self.rx_ring.ptr::<RxDesc>(i * 16)
    }
    fn tx_desc(&self, i: usize) -> *mut TxDesc {
        self.tx_ring.ptr::<TxDesc>(i * 16)
    }
}

impl NetDevice for E1000 {
    fn name(&self) -> &'static str {
        self.name
    }
    fn mac(&self) -> [u8; 6] {
        self.mac
    }
    fn link_up(&self) -> bool {
        rd(self.mmio, STATUS) & STATUS_LU != 0
    }
    fn has_irq(&self) -> bool {
        self.has_irq
    }
    fn can_transmit(&mut self) -> bool {
        // Reclaim descriptors the card has finished with.
        while self.tx_clean != self.tx_tail {
            let st = unsafe { core::ptr::addr_of!((*self.tx_desc(self.tx_clean)).status).read_volatile() };
            if st & DD == 0 {
                break;
            }
            self.tx_clean = (self.tx_clean + 1) % NTX;
        }
        (self.tx_tail + 1) % NTX != self.tx_clean
    }
    fn transmit(&mut self, frame: &[u8]) -> bool {
        if frame.len() > MAX_FRAME || !self.can_transmit() {
            return false;
        }
        let i = self.tx_tail;
        let off = i * BUF;
        self.tx_bufs.as_mut_slice()[off..off + frame.len()].copy_from_slice(frame);
        let d = TxDesc {
            addr: (self.tx_bufs.pa + off) as u64,
            len: frame.len() as u16,
            cso: 0,
            cmd: TX_CMD_EOP | TX_CMD_IFCS | TX_CMD_RS,
            status: 0,
            css: 0,
            special: 0,
        };
        unsafe { self.tx_desc(i).write_volatile(d) };
        dma_barrier();
        self.tx_tail = (i + 1) % NTX;
        wr(self.mmio, TDT, self.tx_tail as u32);
        true
    }
    fn receive(&mut self) -> Option<Vec<u8>> {
        loop {
            let i = self.rx_next;
            dma_barrier();
            let d = unsafe { self.rx_desc(i).read_volatile() };
            if d.status & DD == 0 {
                return None;
            }
            // Frames never span buffers (2 KiB > max frame), so a descriptor
            // without EOP or with errors is dropped.
            let ok = d.status & RX_EOP != 0 && d.errors == 0 && (d.len as usize) <= BUF;
            let frame = ok.then(|| self.rx_bufs.as_slice()[i * BUF..i * BUF + d.len as usize].to_vec());
            unsafe {
                self.rx_desc(i).write_volatile(RxDesc { addr: (self.rx_bufs.pa + i * BUF) as u64, len: 0, csum: 0, status: 0, errors: 0, special: 0 });
            }
            dma_barrier();
            // Give the descriptor back: the tail points at the last valid one.
            wr(self.mmio, RDT, i as u32);
            self.rx_next = (i + 1) % NRX;
            if frame.is_some() {
                return frame;
            }
        }
    }
}

/// Read a word from the EEPROM. The 82541+/82574 use a different EERD layout.
fn eeprom_read(mmio: usize, addr: u8, new_layout: bool) -> Option<u16> {
    let (shift, done) = if new_layout { (2, 1 << 1) } else { (8, 1 << 4) };
    wr(mmio, EERD, ((addr as u32) << shift) | 1);
    for _ in 0..10_000 {
        let v = rd(mmio, EERD);
        if v & done != 0 {
            return Some((v >> 16) as u16);
        }
        crate::hal::udelay(5);
    }
    None
}

fn read_mac(mmio: usize, new_layout: bool) -> [u8; 6] {
    let lo = rd(mmio, RAL0);
    let hi = rd(mmio, RAH0);
    if lo != 0 && lo != 0xffff_ffff {
        let mut m = [0u8; 6];
        m[..4].copy_from_slice(&lo.to_le_bytes());
        m[4..].copy_from_slice(&(hi as u16).to_le_bytes());
        return m;
    }
    let mut m = [0x02, 0x00, 0x0c, 0x00, 0x00, 0x02];
    if let (Some(a), Some(b), Some(c)) = (eeprom_read(mmio, 0, new_layout), eeprom_read(mmio, 1, new_layout), eeprom_read(mmio, 2, new_layout)) {
        m[..2].copy_from_slice(&a.to_le_bytes());
        m[2..4].copy_from_slice(&b.to_le_bytes());
        m[4..].copy_from_slice(&c.to_le_bytes());
    }
    // Program the receive address filter with what we found.
    wr(mmio, RAL0, u32::from_le_bytes([m[0], m[1], m[2], m[3]]));
    wr(mmio, RAH0, u16::from_le_bytes([m[4], m[5]]) as u32 | 1 << 31);
    m
}

/// Supported device ids and their names.
fn model(device: u16) -> Option<(&'static str, bool)> {
    // (name, uses the 82541+ EERD layout)
    match device {
        0x100e => Some(("e1000", false)),           // 82540EM
        0x100f | 0x1011 => Some(("e1000", false)),  // 82545EM
        0x1004 => Some(("e1000", false)),           // 82543GC
        0x10d3 => Some(("e1000e", true)),           // 82574L
        0x107c | 0x1076 => Some(("e1000", true)),   // 82541
        _ => None,
    }
}

pub fn init() {
    for pci in crate::drivers::pci::find(|d| d.vendor == 0x8086 && model(d.device).is_some()) {
        probe(pci);
    }
}

fn probe(pci: PciDevice) {
    let Some((name, new_layout)) = model(pci.device) else { return };
    pci.enable(false);
    let Some(mmio) = pci.map_bar(0) else {
        klog!("{}: BAR0 is not memory mapped", name);
        return;
    };
    // Reset the controller and mask all interrupts.
    wr(mmio, IMC, 0xffff_ffff);
    wr(mmio, CTRL, rd(mmio, CTRL) | CTRL_RST);
    crate::hal::udelay(1000);
    for _ in 0..1000 {
        if rd(mmio, CTRL) & CTRL_RST == 0 {
            break;
        }
        crate::hal::udelay(10);
    }
    wr(mmio, IMC, 0xffff_ffff);
    rd(mmio, ICR);
    let ctrl = rd(mmio, CTRL) & !(CTRL_LRST | CTRL_PHY_RST | CTRL_ILOS | CTRL_VME);
    wr(mmio, CTRL, ctrl | CTRL_SLU | CTRL_ASDE);

    let mac = read_mac(mmio, new_layout);
    for i in 0..128 {
        wr(mmio, MTA + i * 4, 0);
    }

    let (Some(rx_ring), Some(tx_ring), Some(rx_bufs), Some(tx_bufs)) =
        (DmaBuf::new(NRX * 16), DmaBuf::new(NTX * 16), DmaBuf::new(NRX * BUF), DmaBuf::new(NTX * BUF))
    else {
        klog!("{}: out of memory", name);
        return;
    };
    for i in 0..NRX {
        let d = RxDesc { addr: (rx_bufs.pa + i * BUF) as u64, len: 0, csum: 0, status: 0, errors: 0, special: 0 };
        unsafe { rx_ring.ptr::<RxDesc>(i * 16).write_volatile(d) };
    }
    dma_barrier();

    // Receive ring: RDT = last descriptor owned by the card.
    wr(mmio, RDBAL, rx_ring.pa as u32);
    wr(mmio, RDBAH, (rx_ring.pa as u64 >> 32) as u32);
    wr(mmio, RDLEN, (NRX * 16) as u32);
    wr(mmio, RDH, 0);
    wr(mmio, RDT, (NRX - 1) as u32);
    // Broadcast and multicast accept (IPv6 neighbour discovery needs the
    // all-nodes and solicited-node groups), strip CRC, 2 KiB buffers (BSIZE = 00).
    wr(mmio, RCTL, RCTL_EN | RCTL_BAM | RCTL_MPE | RCTL_SECRC);

    // Transmit ring.
    wr(mmio, TDBAL, tx_ring.pa as u32);
    wr(mmio, TDBAH, (tx_ring.pa as u64 >> 32) as u32);
    wr(mmio, TDLEN, (NTX * 16) as u32);
    wr(mmio, TDH, 0);
    wr(mmio, TDT, 0);
    wr(mmio, TCTL, TCTL_EN | TCTL_PSP | (0x10 << 4) | (0x40 << 12));
    wr(mmio, TIPG, 10 | (8 << 10) | (6 << 20));

    // Interrupts: plain MSI on x86 (MSI-X on the 82574 would need IVAR
    // programming), INTx on ARM; otherwise the network thread polls.
    let msix = pci.find_cap(0x11).is_some();
    let has_irq = if cfg!(target_arch = "x86_64") && msix { false } else { pci.setup_irq(irq, mmio).is_some() };
    if has_irq {
        wr(mmio, IMS, INT_RXT0 | INT_RXO | INT_RXDMT0 | INT_LSC);
    }
    klog!("{}: {:04x} with {} rx / {} tx descriptors ({})", name, pci.device, NRX, NTX, if has_irq { "irq" } else { "polled" });
    let dev = E1000 { mmio, rx_ring, tx_ring, rx_bufs, tx_bufs, rx_next: 0, tx_tail: 0, tx_clean: 0, mac, has_irq, name };
    device::register(Box::new(dev));
}
