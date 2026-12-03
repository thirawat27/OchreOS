//! USB HID: boot-protocol keyboards and mice, plus absolute pointers
//! (tablets such as QEMU's `usb-tablet`, touch screens) and report-protocol
//! mice described by a minimal report descriptor parser.
//!
//! Every device keeps one interrupt-IN transfer queued; each report is
//! translated into input events on the xHCI event thread. Key codes are
//! HID usage IDs already, which is what the input layer expects. USB
//! keyboards do not repeat keys themselves, so a small thread does that.

use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;

use super::xhci::{ClassDriver, Device};
use super::{DESC_REPORT, InterfaceDesc, KIND_INTERRUPT, REQ_GET_DESCRIPTOR, RT_CLASS_IFACE_OUT, RT_IFACE_IN};
use crate::sync::SpinLock;

const REQ_SET_IDLE: u8 = 0x0a;
const REQ_SET_PROTOCOL: u8 = 0x0b;
const PROTOCOL_BOOT: u16 = 0;

/// Usages as (page << 16 | id).
const USAGE_X: u32 = 0x0001_0030;
const USAGE_Y: u32 = 0x0001_0031;
const USAGE_WHEEL: u32 = 0x0001_0038;
/// Consumer page AC Pan: the horizontal wheel or tilt.
const USAGE_AC_PAN: u32 = 0x000C_0238;
const PAGE_BUTTON: u32 = 0x0009;

pub fn matches(i: &InterfaceDesc) -> bool {
    i.class == 3 && i.find_ep(KIND_INTERRUPT, true).is_some()
}

// ---- report descriptor parsing -------------------------------------------

/// One input field of a report.
#[derive(Clone, Copy, Debug, Default)]
struct Field {
    report_id: u8,
    /// Bit offset within the report (after the report id byte).
    bit: u32,
    size: u32,
    usage: u32,
    relative: bool,
    min: i32,
    max: i32,
}

impl Field {
    fn extract(&self, data: &[u8]) -> Option<i32> {
        if self.size == 0 || self.size > 32 || (self.bit + self.size).div_ceil(8) as usize > data.len() {
            return None;
        }
        let mut v: u64 = 0;
        for i in 0..self.size {
            let b = self.bit + i;
            if data[(b / 8) as usize] >> (b % 8) & 1 != 0 {
                v |= 1 << i;
            }
        }
        if self.min < 0 && self.size < 32 && v & (1 << (self.size - 1)) != 0 {
            v |= !0u64 << self.size; // sign-extend
        }
        Some(v as i64 as i32)
    }
}

#[derive(Clone, Copy, Default)]
struct Globals {
    page: u32,
    lmin: i32,
    lmax: i32,
    size: u32,
    count: u32,
    id: u8,
}

/// Parse the variable input fields of a report descriptor. Returns the
/// fields and whether the device uses report ids.
fn parse_report_desc(d: &[u8]) -> (Vec<Field>, bool) {
    let mut fields = Vec::new();
    let mut g = Globals::default();
    let mut stack: Vec<Globals> = Vec::new();
    let mut usages: Vec<u32> = Vec::new();
    let (mut umin, mut umax): (Option<u32>, Option<u32>) = (None, None);
    let mut offsets = [0u32; 256];
    let mut uses_ids = false;
    let mut i = 0;
    while i < d.len() {
        let b = d[i];
        if b == 0xfe {
            // long item
            let n = d.get(i + 1).copied().unwrap_or(0) as usize;
            i += 3 + n;
            continue;
        }
        let size = [0, 1, 2, 4][(b & 3) as usize];
        if i + 1 + size > d.len() {
            break;
        }
        let data = &d[i + 1..i + 1 + size];
        let mut u: u32 = 0;
        for (k, &x) in data.iter().enumerate() {
            u |= (x as u32) << (8 * k);
        }
        let s: i32 = match size {
            1 => u as u8 as i8 as i32,
            2 => u as u16 as i16 as i32,
            _ => u as i32,
        };
        let full_usage = |u: u32, page: u32| if size == 4 { u } else { page << 16 | u };
        match ((b >> 2) & 3, b >> 4) {
            (0, 8) => {
                // Input
                let constant = u & 1 != 0;
                let variable = u & 2 != 0;
                let relative = u & 4 != 0;
                for k in 0..g.count {
                    let usage =
                        if let (Some(lo), Some(hi)) = (umin, umax) { (lo + k).min(hi) } else { usages.get(k as usize).or(usages.last()).copied().unwrap_or(0) };
                    if !constant && variable {
                        fields.push(Field {
                            report_id: g.id,
                            bit: offsets[g.id as usize] + k * g.size,
                            size: g.size,
                            usage,
                            relative,
                            min: g.lmin,
                            max: g.lmax,
                        });
                    }
                }
                offsets[g.id as usize] += g.size * g.count;
                usages.clear();
                (umin, umax) = (None, None);
            }
            (0, _) => {
                // Output, Feature, Collection, End Collection
                usages.clear();
                (umin, umax) = (None, None);
            }
            (1, 0) => g.page = u,
            (1, 1) => g.lmin = s,
            (1, 2) => g.lmax = if g.lmin < 0 { s } else { u as i32 },
            (1, 7) => g.size = u,
            (1, 8) => {
                g.id = u as u8;
                uses_ids = true;
            }
            (1, 9) => g.count = u.min(256),
            (1, 10) => stack.push(g),
            (1, 11) => g = stack.pop().unwrap_or(g),
            (2, 0) => usages.push(full_usage(u, g.page)),
            (2, 1) => umin = Some(full_usage(u, g.page)),
            (2, 2) => umax = Some(full_usage(u, g.page)),
            _ => {}
        }
        i += 1 + size;
    }
    (fields, uses_ids)
}

/// Where the pointer data lives in a report.
#[derive(Clone, Debug)]
struct PointerLayout {
    report_id: u8,
    uses_ids: bool,
    x: Field,
    y: Field,
    wheel: Option<Field>,
    pan: Option<Field>,
    /// Button fields (usage 1 = left, 2 = right, 3 = middle).
    buttons: Vec<Field>,
}

impl PointerLayout {
    fn from_fields(fields: &[Field], uses_ids: bool) -> Option<PointerLayout> {
        let x = *fields.iter().find(|f| f.usage == USAGE_X)?;
        let y = *fields.iter().find(|f| f.usage == USAGE_Y && f.report_id == x.report_id)?;
        let wheel = fields.iter().find(|f| f.usage == USAGE_WHEEL && f.report_id == x.report_id).copied();
        let pan = fields.iter().find(|f| f.usage == USAGE_AC_PAN && f.report_id == x.report_id).copied();
        let buttons = fields.iter().filter(|f| f.usage >> 16 == PAGE_BUTTON && f.report_id == x.report_id).copied().collect();
        Some(PointerLayout { report_id: x.report_id, uses_ids, x, y, wheel, pan, buttons })
    }

    /// QEMU usb-tablet: buttons(8), x(16), y(16), wheel(8), no report id.
    fn qemu_tablet() -> PointerLayout {
        let f = |bit, size, usage, relative, min, max| Field { report_id: 0, bit, size, usage, relative, min, max };
        PointerLayout {
            report_id: 0,
            uses_ids: false,
            x: f(8, 16, USAGE_X, false, 0, 0x7fff),
            y: f(24, 16, USAGE_Y, false, 0, 0x7fff),
            wheel: Some(f(40, 8, USAGE_WHEEL, true, -127, 127)),
            pan: None,
            buttons: (0..3).map(|i| f(i, 1, PAGE_BUTTON << 16 | (i + 1), false, 0, 1)).collect(),
        }
    }
}

// ---- devices ----------------------------------------------------------------

enum Kind {
    BootKeyboard,
    BootMouse,
    Pointer(PointerLayout),
}

struct Hid {
    kind: Kind,
    /// Previous keyboard report (modifiers + 6 keys).
    prev: SpinLock<[u8; 8]>,
    buttons: SpinLock<u32>,
}

impl Hid {
    fn report(&self, r: &[u8]) {
        match &self.kind {
            Kind::BootKeyboard => self.keyboard(r),
            Kind::BootMouse => {
                if r.len() < 3 {
                    return;
                }
                // Move first so a click lands where the pointer went.
                let (dx, dy) = (r[1] as i8 as i32, r[2] as i8 as i32);
                // HID counts a turn away from the user as positive.
                let wheel = -r.get(3).map_or(0, |&w| w as i8 as i32);
                if dx != 0 || dy != 0 || wheel != 0 {
                    crate::input::mouse_rel(dx, dy, wheel);
                }
                self.set_buttons(r[0] as u32 & 7);
            }
            Kind::Pointer(l) => self.pointer(l, r),
        }
    }

    fn set_buttons(&self, b: u32) {
        let mut cur = self.buttons.lock();
        if *cur != b {
            *cur = b;
            crate::input::buttons(b);
        }
    }

    fn keyboard(&self, r: &[u8]) {
        if r.len() < 3 {
            return;
        }
        let mut new = [0u8; 8];
        let n = r.len().min(8);
        new[..n].copy_from_slice(&r[..n]);
        // ErrorRollOver (too many keys): keep the previous key state.
        if new[2..].contains(&1) {
            return;
        }
        let old = core::mem::replace(&mut *self.prev.lock(), new);
        let changed = old[0] ^ new[0];
        for bit in 0..8 {
            if changed & (1 << bit) != 0 {
                crate::input::key_event(0xe0 + bit, new[0] & (1 << bit) != 0);
            }
        }
        for &k in &old[2..] {
            if k > 3 && !new[2..].contains(&k) {
                crate::input::key_event(k as u32, false);
                repeat::release(k as u32);
            }
        }
        for &k in &new[2..] {
            if k > 3 && !old[2..].contains(&k) {
                crate::input::key_event(k as u32, true);
                repeat::press(k as u32);
            }
        }
    }

    fn pointer(&self, l: &PointerLayout, r: &[u8]) {
        let data = if l.uses_ids {
            match r.split_first() {
                Some((&id, rest)) if id == l.report_id => rest,
                _ => return,
            }
        } else {
            r
        };
        let mut b = 0;
        for f in &l.buttons {
            if f.extract(data).unwrap_or(0) != 0 {
                b |= match f.usage & 0xffff {
                    1 => abi::button::LEFT,
                    2 => abi::button::RIGHT,
                    3 => abi::button::MIDDLE,
                    _ => 0,
                };
            }
        }
        let (Some(x), Some(y)) = (l.x.extract(data), l.y.extract(data)) else {
            self.set_buttons(b);
            return;
        };
        // HID counts a turn away from the user as positive.
        let wheel = -l.wheel.and_then(|w| w.extract(data)).unwrap_or(0);
        if l.x.relative {
            if x != 0 || y != 0 || wheel != 0 {
                crate::input::mouse_rel(x, y, wheel);
            }
        } else {
            let scale = |v: i32, f: &Field| {
                let span = (f.max as i64 - f.min as i64).max(1);
                ((v as i64 - f.min as i64).clamp(0, span) * 32767 / span) as u32
            };
            crate::input::mouse_abs(scale(x, &l.x), scale(y, &l.y), wheel);
        }
        crate::input::hwheel(l.pan.and_then(|p| p.extract(data)).unwrap_or(0));
        // Move first so a click lands where the pointer went.
        self.set_buttons(b);
    }
}

struct HidDriver(Arc<Hid>);

impl ClassDriver for HidDriver {
    fn detach(&self) {
        // Release whatever was held so nothing stays stuck down.
        let hid = &self.0;
        if let Kind::BootKeyboard = hid.kind {
            hid.keyboard(&[0; 8]);
        }
        hid.set_buttons(0);
    }
}

pub fn attach(dev: &Arc<Device>, i: &InterfaceDesc) -> Option<Box<dyn ClassDriver>> {
    let ep = i.find_ep(KIND_INTERRUPT, true)?;
    let d = dev.descriptor();
    let iface = i.number as u16;
    let kind = match (i.subclass, i.protocol) {
        (1, 1) => Kind::BootKeyboard,
        (1, 2) => Kind::BootMouse,
        _ => {
            let len = if i.hid_report_len > 0 { i.hid_report_len as usize } else { 512 };
            let mut desc = alloc::vec![0u8; len.min(4096)];
            let layout = match dev.control_in(RT_IFACE_IN, REQ_GET_DESCRIPTOR, (DESC_REPORT as u16) << 8, iface, &mut desc) {
                Ok(n) => {
                    let (fields, ids) = parse_report_desc(&desc[..n]);
                    PointerLayout::from_fields(&fields, ids)
                }
                Err(e) => {
                    klog!("usb-hid: slot {}: report descriptor unavailable ({:?})", dev.slot, e);
                    None
                }
            };
            match layout {
                Some(l) => Kind::Pointer(l),
                None if (d.vendor, d.product) == (0x0627, 0x0001) => Kind::Pointer(PointerLayout::qemu_tablet()),
                None => {
                    klog!("usb-hid: slot {} interface {}: unsupported report layout", dev.slot, i.number);
                    return None;
                }
            }
        }
    };
    if matches!(kind, Kind::BootKeyboard | Kind::BootMouse)
        && let Err(e) = dev.control_out(RT_CLASS_IFACE_OUT, REQ_SET_PROTOCOL, PROTOCOL_BOOT, iface, &[])
    {
        klog!("usb-hid: slot {}: SET_PROTOCOL failed ({:?})", dev.slot, e);
    }
    // Report only on change; a STALL here is allowed (mice often refuse).
    let _ = dev.control_out(RT_CLASS_IFACE_OUT, REQ_SET_IDLE, 0, iface, &[]);
    let what = match &kind {
        Kind::BootKeyboard => "keyboard (boot protocol)",
        Kind::BootMouse => "mouse (boot protocol)",
        Kind::Pointer(l) if l.x.relative => "mouse (report protocol)",
        Kind::Pointer(_) => "absolute pointer",
    };
    if matches!(kind, Kind::BootKeyboard) {
        repeat::start();
    }
    let hid = Arc::new(Hid { kind, prev: SpinLock::named("hid-prev", [0; 8]), buttons: SpinLock::named("hid-btn", 0) });
    let h = hid.clone();
    let len = (ep.max_packet & 0x7ff).clamp(8, 64) as usize;
    if !dev.start_interrupt_in(ep.address, len, Arc::new(move |r: &[u8]| h.report(r))) {
        klog!("usb-hid: slot {}: could not start the interrupt pipe", dev.slot);
        return None;
    }
    klog!("usb-hid: slot {} interface {}: {} {:04x}:{:04x}, endpoint {:#x}", dev.slot, i.number, what, d.vendor, d.product, ep.address);
    Some(Box::new(HidDriver(hid)))
}

/// Software key repeat for USB keyboards: 500 ms delay, then 30 per second.
mod repeat {
    use crate::hal::now_ns;
    use crate::sched::{self, WaitQueue};
    use crate::sync::SpinLock;
    use core::sync::atomic::{AtomicBool, Ordering};

    const DELAY_NS: u64 = 500_000_000;
    const RATE_NS: u64 = 33_000_000;

    /// Key being repeated and when it repeats next.
    static HELD: SpinLock<Option<(u32, u64)>> = SpinLock::named("hid-repeat", None);
    static WQ: WaitQueue = WaitQueue::new();
    static STARTED: AtomicBool = AtomicBool::new(false);

    pub fn start() {
        if !STARTED.swap(true, Ordering::Relaxed) {
            sched::spawn_kernel("usb-kbd-repeat", run);
        }
    }

    pub fn press(code: u32) {
        // Modifiers and lock keys don't repeat.
        if code >= 0xe0 || code == 0x39 || code == 0x53 || code == 0x47 {
            return;
        }
        *HELD.lock() = Some((code, now_ns() + DELAY_NS));
        WQ.wake_all();
    }

    pub fn release(code: u32) {
        let mut h = HELD.lock();
        if h.is_some_and(|(c, _)| c == code) {
            *h = None;
        }
    }

    fn run() {
        loop {
            WQ.wait_until(|| HELD.lock().is_some());
            let Some((code, next)) = *HELD.lock() else {
                continue;
            };
            if now_ns() >= next {
                let mut h = HELD.lock();
                if *h == Some((code, next)) {
                    *h = Some((code, now_ns() + RATE_NS));
                    drop(h);
                    crate::input::key_event(code, true);
                }
            } else {
                sched::sleep_until(next);
            }
        }
    }
}
