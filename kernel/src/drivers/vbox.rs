//! VirtualBox guest integration through the VMM device (PCI 80ee:cafe):
//! mouse integration (the host pointer moves the guest pointer, no capture)
//! and following the size of the VirtualBox window (display change requests).
//!
//! Written from the publicly documented request protocol: a request is a
//! 24-byte header (size, version 0x10001, type, return code, two reserved
//! words) and a payload in memory below 4 GiB; the guest writes its physical
//! address to the device's I/O port and the host answers in place. The
//! device's interrupt is a legacy line, so a kernel thread polls instead
//! (every 15 ms for the pointer, every 500 ms for the window size).
//!
//! Untested in Ochre's suite: QEMU has no such device. VirtualBox's display
//! adapter (80ee:beef) is the Bochs-compatible one `bga.rs` drives.

use core::sync::atomic::{AtomicBool, Ordering};

use crate::arch::port::outl;
use crate::drivers::pci::PciDevice;
use crate::drivers::virtio::{DmaBuf, dma_barrier};

const VERSION: u32 = 0x0001_0001;
const REQ_GET_MOUSE_STATUS: u32 = 1;
const REQ_SET_MOUSE_STATUS: u32 = 2;
const REQ_REPORT_GUEST_INFO: u32 = 50;
const REQ_GET_DISPLAY_CHANGE2: u32 = 54;
const REQ_SET_GUEST_CAPS: u32 = 55;

/// Interface version reported to the host.
const INTERFACE_VERSION: u32 = 0x0001_0004;

const MOUSE_GUEST_CAN_ABSOLUTE: u32 = 1 << 0;
const MOUSE_HOST_WANTS_ABSOLUTE: u32 = 1 << 1;
const MOUSE_NEW_PROTOCOL: u32 = 1 << 4;
const CAPS_GRAPHICS: u32 = 1 << 2;

static STARTED: AtomicBool = AtomicBool::new(false);

struct Vmm {
    port: u16,
    req: DmaBuf,
}

impl Vmm {
    /// Send request `ty` with `payload` words; returns the answered payload,
    /// or `None` when the host refused it.
    fn request(&self, ty: u32, payload: &[u32]) -> Option<[u32; 8]> {
        let words = 6 + payload.len();
        let size = (words * 4) as u32;
        unsafe {
            let p = self.req.ptr::<u32>(0);
            p.write_volatile(size);
            p.add(1).write_volatile(VERSION);
            p.add(2).write_volatile(ty);
            p.add(3).write_volatile(u32::MAX); // rc: set by the host
            p.add(4).write_volatile(0);
            p.add(5).write_volatile(0);
            for (i, &w) in payload.iter().enumerate() {
                p.add(6 + i).write_volatile(w);
            }
            dma_barrier();
            outl(self.port, self.req.pa as u32);
            dma_barrier();
            let rc = p.add(3).read_volatile() as i32;
            if rc < 0 {
                return None;
            }
            let mut out = [0u32; 8];
            for (i, o) in out.iter_mut().enumerate().take(payload.len().min(8)) {
                *o = p.add(6 + i).read_volatile();
            }
            Some(out)
        }
    }
}

pub fn probe(pci: PciDevice) {
    if STARTED.swap(true, Ordering::AcqRel) {
        return;
    }
    let Some((port, _, true)) = pci.bar(0) else {
        klog!("vbox: VMM device without an I/O port");
        return;
    };
    pci.enable(true);
    let Some(req) = DmaBuf::new(4096) else { return };
    if req.pa >> 32 != 0 {
        klog!("vbox: request buffer above 4 GiB");
        return;
    }
    let vmm = Vmm { port: port as u16, req };
    if vmm.request(REQ_REPORT_GUEST_INFO, &[INTERFACE_VERSION, 0]).is_none() {
        klog!("vbox: the host refused the guest information; integration off");
        return;
    }
    let mouse = vmm.request(REQ_SET_MOUSE_STATUS, &[MOUSE_GUEST_CAN_ABSOLUTE | MOUSE_NEW_PROTOCOL, 0, 0]).is_some();
    let display = vmm.request(REQ_SET_GUEST_CAPS, &[CAPS_GRAPHICS, 0]).is_some();
    klog!("vbox: guest integration: mouse {}, display size {}", if mouse { "on" } else { "off" }, if display { "on" } else { "off" });
    crate::sched::spawn_kernel("vbox", move || poll(vmm, mouse, display));
}

fn poll(vmm: Vmm, mouse: bool, mut display: bool) {
    let mut last_pos = (u32::MAX, u32::MAX);
    let mut last_size = (0u32, 0u32);
    let mut tick = 0u32;
    loop {
        crate::sched::sleep_ms(15);
        tick = tick.wrapping_add(1);
        if mouse
            && let Some(m) = vmm.request(REQ_GET_MOUSE_STATUS, &[0, 0, 0])
            && m[0] & MOUSE_HOST_WANTS_ABSOLUTE != 0
        {
            // Host coordinates are 0..=0xFFFF; the input layer uses 0..=32767.
            let pos = (m[1].min(0xffff) >> 1, m[2].min(0xffff) >> 1);
            if pos != last_pos {
                last_pos = pos;
                crate::input::mouse_abs(pos.0, pos.1, 0);
            }
        }
        if display && tick.is_multiple_of(33) {
            match vmm.request(REQ_GET_DISPLAY_CHANGE2, &[0, 0, 0, 0, 0]) {
                Some(d) => {
                    let (w, h) = (d[0], d[1]);
                    // Widths the display adapter accepts are multiples of 8.
                    let w = w & !7;
                    if w >= 640 && h >= 480 && (w, h) != last_size {
                        last_size = (w, h);
                        klog!("vbox: window is {}x{}", w, h);
                        let _ = crate::config::set(abi::config::RESOLUTION, ((w as i64) << 16) | h as i64);
                    }
                }
                None => {
                    klog!("vbox: display change requests unavailable");
                    display = false;
                }
            }
        }
    }
}
