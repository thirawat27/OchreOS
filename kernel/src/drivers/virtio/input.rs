//! virtio-input: keyboard, mouse and tablet.

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use super::{DmaBuf, Transport, Virtqueue};
use crate::drivers::pci::PciDevice;
use crate::sync::SpinLock;

const EV_SYN: u16 = 0;
const EV_KEY: u16 = 1;
const EV_REL: u16 = 2;
const EV_ABS: u16 = 3;
const NBUF: usize = 64;
/// Poll interval for devices without a working interrupt.
const POLL_MS: u64 = 4;

struct Dev {
    t: Transport,
    q: Virtqueue,
    bufs: DmaBuf,
    abs: (u32, u32, bool),
    abs_max: (u32, u32),
    wheel: i32,
    hwheel: i32,
    rel: (i32, i32),
}

/// Devices whose interrupt could not be set up; serviced by the poll thread.
static POLLED: SpinLock<Vec<&'static SpinLock<Option<Dev>>>> = SpinLock::named("vinput", Vec::new());
static POLLER_STARTED: AtomicBool = AtomicBool::new(false);

fn irq(ctx: usize) {
    let slot = unsafe { &*(ctx as *const SpinLock<Option<Dev>>) };
    let mut g = slot.lock();
    let Some(d) = g.as_mut() else { return };
    d.t.ack_irq();
    let mut n = 0;
    while let Some((id, _)) = d.q.pop_used() {
        let off = id as usize % NBUF * 8;
        let ev = unsafe { core::ptr::read_volatile(d.bufs.ptr::<[u8; 8]>(off)) };
        let kind = u16::from_le_bytes([ev[0], ev[1]]);
        let code = u16::from_le_bytes([ev[2], ev[3]]);
        let value = u32::from_le_bytes([ev[4], ev[5], ev[6], ev[7]]);
        handle(d, kind, code, value);
        let pa = d.bufs.pa + off;
        d.q.add(&[(pa, 8, true)]);
        n += 1;
    }
    if n > 0 {
        d.q.kick();
    }
}

fn handle(d: &mut Dev, kind: u16, code: u16, value: u32) {
    match kind {
        EV_KEY => match code {
            0x110 => crate::input::button(abi::button::LEFT, value != 0),
            0x111 => crate::input::button(abi::button::RIGHT, value != 0),
            0x112 => crate::input::button(abi::button::MIDDLE, value != 0),
            _ => {
                let hid = crate::input::linux_key_to_hid(code);
                if hid != 0 && value != 2 {
                    crate::input::key_event(hid, value != 0);
                } else if hid != 0 && value == 2 {
                    crate::input::key_event(hid, true); // autorepeat
                }
            }
        },
        EV_REL => match code {
            0 => d.rel.0 += value as i32,
            1 => d.rel.1 += value as i32,
            6 => d.hwheel += value as i32,
            // REL_WHEEL is positive away from the user; ours towards.
            8 => d.wheel -= value as i32,
            _ => {}
        },
        EV_ABS => match code {
            0 => {
                d.abs.0 = value;
                d.abs.2 = true;
            }
            1 => {
                d.abs.1 = value;
                d.abs.2 = true;
            }
            _ => {}
        },
        EV_SYN => {
            if d.abs.2 {
                let x = (d.abs.0 as u64 * 32767 / d.abs_max.0.max(1) as u64) as u32;
                let y = (d.abs.1 as u64 * 32767 / d.abs_max.1.max(1) as u64) as u32;
                crate::input::mouse_abs(x, y, core::mem::take(&mut d.wheel));
                d.abs.2 = false;
            } else if d.rel != (0, 0) || d.wheel != 0 {
                crate::input::mouse_rel(d.rel.0, d.rel.1, core::mem::take(&mut d.wheel));
                d.rel = (0, 0);
            }
            crate::input::hwheel(core::mem::take(&mut d.hwheel));
        }
        _ => {}
    }
}

/// Query an absolute axis maximum through the config space.
fn abs_max(t: &Transport, axis: u8) -> u32 {
    t.cfg_write8(0, 0x12); // VIRTIO_INPUT_CFG_ABS_INFO
    t.cfg_write8(1, axis);
    if t.cfg8(2) == 0 {
        return 32767;
    }
    t.cfg32(8 + 4) // struct virtio_input_absinfo { min, max, fuzz, flat, res } at offset 8
}

fn name(t: &Transport) -> alloc::string::String {
    t.cfg_write8(0, 0x01); // ID_NAME
    t.cfg_write8(1, 0);
    let n = t.cfg8(2) as usize;
    (0..n.min(64)).map(|i| t.cfg8(8 + i) as char).collect()
}

pub fn probe(pci: PciDevice) {
    let Some(mut t) = Transport::new(pci) else { return };
    if t.begin_init(0).is_none() {
        return;
    }
    let mx = abs_max(&t, 0);
    let my = abs_max(&t, 1);
    let nm = name(&t);
    let slot: &'static SpinLock<Option<Dev>> = Box::leak(Box::new(SpinLock::named("vinput-dev", None)));
    let has_irq = t.setup_irq(irq, slot as *const _ as usize);
    let Some(mut q) = t.setup_queue(0, NBUF as u16) else { return };
    let bufs = DmaBuf::new(NBUF * 8).expect("oom");
    // Descriptor ids are allocated 0..n in order, so id i <-> buffer i.
    for i in 0..(q.size as usize).min(NBUF) {
        q.add(&[(bufs.pa + i * 8, 8, true)]);
    }
    t.finish_init();
    q.kick();
    *slot.lock() = Some(Dev { t, q, bufs, abs: (0, 0, false), abs_max: (mx, my), wheel: 0, hwheel: 0, rel: (0, 0) });
    klog!("virtio-input: '{}' ({})", nm, if has_irq { "irq" } else { "polled" });
    if !has_irq {
        POLLED.lock().push(slot);
        if !POLLER_STARTED.swap(true, Ordering::AcqRel) {
            crate::sched::spawn_kernel("vinput-poll", poll_loop);
        }
    }
}

/// Service the devices that have no interrupt, forever.
fn poll_loop() {
    loop {
        let devs: Vec<&'static SpinLock<Option<Dev>>> = POLLED.lock().clone();
        for d in devs {
            irq(d as *const _ as usize);
        }
        crate::sched::sleep_ms(POLL_MS);
    }
}
