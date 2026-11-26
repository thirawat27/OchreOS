//! virtio-net network card (device type 1).
//!
//! Queue 0 receives and queue 1 transmits. Every buffer starts with the
//! 12-byte `virtio_net_hdr` (VERSION_1 layout, including `num_buffers`);
//! no offloads are negotiated, so the header is all zeroes on transmit and
//! ignored on receive. Receive buffers are 2 KiB slices of one DMA region
//! and are handed back to the device as soon as their frame is copied out.

use alloc::boxed::Box;
use alloc::vec::Vec;

use super::{DmaBuf, Transport, Virtqueue};
use crate::drivers::pci::PciDevice;
use crate::net::device::{self, MAX_FRAME, NetDevice};

const F_MAC: u64 = 1 << 5;
const F_STATUS: u64 = 1 << 16;
const S_LINK_UP: u16 = 1;

const HDR: usize = 12;
const BUF: usize = 2048;
const NRX: usize = 64;
const NTX: usize = 64;

pub struct VirtioNet {
    t: &'static Transport,
    rx: Virtqueue,
    tx: Virtqueue,
    rx_bufs: DmaBuf,
    tx_bufs: DmaBuf,
    /// Descriptor head id -> buffer index, for both queues.
    rx_map: Vec<u16>,
    tx_map: Vec<u16>,
    tx_free: Vec<u16>,
    mac: [u8; 6],
    status: bool,
    has_irq: bool,
}

// The transport and DMA memory are only touched by the network thread.
unsafe impl Send for VirtioNet {}

/// Interrupt handler: acknowledge (deasserts INTx) and wake the stack.
fn irq(ctx: usize) {
    let t = unsafe { &*(ctx as *const Transport) };
    t.ack_irq();
    device::notify();
}

impl VirtioNet {
    fn post_rx(&mut self, buf: u16) {
        let pa = self.rx_bufs.pa + buf as usize * BUF;
        if let Some(id) = self.rx.add(&[(pa, BUF, true)]) {
            self.rx_map[id as usize] = buf;
        }
    }

    fn reclaim_tx(&mut self) {
        while let Some((id, _)) = self.tx.pop_used() {
            self.tx_free.push(self.tx_map[id as usize]);
        }
    }
}

impl NetDevice for VirtioNet {
    fn name(&self) -> &'static str {
        "virtio-net"
    }
    fn mac(&self) -> [u8; 6] {
        self.mac
    }
    fn link_up(&self) -> bool {
        !self.status || self.t.cfg16(6) & S_LINK_UP != 0
    }
    fn has_irq(&self) -> bool {
        self.has_irq
    }
    fn can_transmit(&mut self) -> bool {
        self.reclaim_tx();
        !self.tx_free.is_empty() && self.tx.free_count() > 0
    }
    fn transmit(&mut self, frame: &[u8]) -> bool {
        if frame.len() > MAX_FRAME || !self.can_transmit() {
            return false;
        }
        let Some(buf) = self.tx_free.pop() else { return false };
        let off = buf as usize * BUF;
        let s = &mut self.tx_bufs.as_mut_slice()[off..off + HDR + frame.len()];
        s[..HDR].fill(0);
        s[HDR..].copy_from_slice(frame);
        match self.tx.add(&[(self.tx_bufs.pa + off, HDR + frame.len(), false)]) {
            Some(id) => {
                self.tx_map[id as usize] = buf;
                self.tx.kick();
                true
            }
            None => {
                self.tx_free.push(buf);
                false
            }
        }
    }
    fn receive(&mut self) -> Option<Vec<u8>> {
        let (id, len) = self.rx.pop_used()?;
        let buf = self.rx_map[id as usize];
        let off = buf as usize * BUF;
        let len = (len as usize).clamp(HDR, BUF);
        let frame = self.rx_bufs.as_slice()[off + HDR..off + len].to_vec();
        self.post_rx(buf);
        self.rx.kick();
        Some(frame)
    }
}

pub fn probe(pci: PciDevice) {
    let Some(t) = Transport::new(pci) else { return };
    let Some(feat) = t.begin_init(F_MAC | F_STATUS) else { return };
    // The interrupt handler keeps a reference to the transport, so it lives forever.
    let t: &'static mut Transport = Box::leak(Box::new(t));
    let ctx = t as *const Transport as usize;
    let has_irq = t.setup_irq(irq, ctx);
    let (Some(rx), Some(tx)) = (t.setup_queue(0, NRX as u16), t.setup_queue(1, NTX as u16)) else {
        klog!("virtio-net: cannot set up queues");
        t.set_status(0);
        return;
    };
    let mac = if feat & F_MAC != 0 {
        core::array::from_fn(|i| t.cfg8(i))
    } else {
        // No MAC from the device: use a fixed locally administered one.
        [0x02, 0x00, 0x0c, 0x00, 0x00, 0x01]
    };
    let (Some(rx_bufs), Some(tx_bufs)) = (DmaBuf::new(NRX * BUF), DmaBuf::new(NTX * BUF)) else {
        klog!("virtio-net: out of memory");
        t.set_status(0);
        return;
    };
    let t: &'static Transport = t;
    let nrx = (rx.size as usize).min(NRX);
    let ntx = (tx.size as usize).min(NTX);
    let mut dev = VirtioNet {
        t,
        rx_map: alloc::vec![0; rx.size as usize],
        tx_map: alloc::vec![0; tx.size as usize],
        rx,
        tx,
        rx_bufs,
        tx_bufs,
        tx_free: (0..ntx as u16).collect(),
        mac,
        status: feat & F_STATUS != 0,
        has_irq,
    };
    for i in 0..nrx as u16 {
        dev.post_rx(i);
    }
    t.finish_init();
    dev.rx.kick();
    klog!("virtio-net: {} rx / {} tx buffers ({})", nrx, ntx, if has_irq { "irq" } else { "polled" });
    device::register(Box::new(dev));
}
