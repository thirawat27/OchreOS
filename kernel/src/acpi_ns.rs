//! The ACPI namespace: the AML of the DSDT and SSDTs, interpreted by
//! `libs/aml`. Gives the sleep values for shutdown (`\_S5`, and `\_PTS` run
//! before it), handles the power button (a fixed event through the SCI on
//! PCs; a Generic Event Device notifying it on hardware-reduced systems such
//! as QEMU's ARM machine), and reports batteries, the AC adapter and the lid.
//!
//! Interrupt handlers only note what happened; a kernel thread evaluates the
//! AML and acts, so firmware code never runs in an interrupt.

use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use aml::{Aml, Value};

use crate::sched::{Mutex, WaitQueue};
use crate::sync::SpinLock;

/// Hardware access for the interpreter.
#[derive(Default)]
struct KHost {
    notes: Vec<(String, u64)>,
}

impl aml::Host for KHost {
    fn read_io(&mut self, port: u16, width: u8) -> u64 {
        #[cfg(target_arch = "x86_64")]
        unsafe {
            use crate::arch::port::{inb, inl, inw};
            match width {
                1 => inb(port) as u64,
                2 => inw(port) as u64,
                4 => inl(port) as u64,
                _ => inl(port) as u64 | (inl(port.wrapping_add(4)) as u64) << 32,
            }
        }
        #[cfg(not(target_arch = "x86_64"))]
        {
            let _ = (port, width);
            u64::MAX
        }
    }
    fn write_io(&mut self, port: u16, width: u8, value: u64) {
        #[cfg(target_arch = "x86_64")]
        unsafe {
            use crate::arch::port::{outb, outl, outw};
            match width {
                1 => outb(port, value as u8),
                2 => outw(port, value as u16),
                4 => outl(port, value as u32),
                _ => {
                    outl(port, value as u32);
                    outl(port.wrapping_add(4), (value >> 32) as u32);
                }
            }
        }
        #[cfg(not(target_arch = "x86_64"))]
        let _ = (port, width, value);
    }
    fn read_mem(&mut self, addr: u64, width: u8) -> u64 {
        let page = addr as usize & !0xfff;
        let va = crate::mm::kvm::map_mmio(page, 0x2000) + (addr as usize & 0xfff);
        unsafe {
            match width {
                1 => (va as *const u8).read_volatile() as u64,
                2 => (va as *const u16).read_unaligned() as u64,
                4 => (va as *const u32).read_volatile() as u64,
                _ => (va as *const u64).read_unaligned(),
            }
        }
    }
    fn write_mem(&mut self, addr: u64, width: u8, value: u64) {
        let page = addr as usize & !0xfff;
        let va = crate::mm::kvm::map_mmio(page, 0x2000) + (addr as usize & 0xfff);
        unsafe {
            match width {
                1 => (va as *mut u8).write_volatile(value as u8),
                2 => (va as *mut u16).write_unaligned(value as u16),
                4 => (va as *mut u32).write_volatile(value as u32),
                _ => (va as *mut u64).write_unaligned(value),
            }
        }
    }
    fn read_pci(&mut self, seg: u16, bus: u8, dev: u8, func: u8, off: u16, width: u8) -> u64 {
        if seg != 0 {
            return u64::MAX;
        }
        crate::drivers::pci::cfg_read(bus, dev, func, off, width)
    }
    fn write_pci(&mut self, seg: u16, bus: u8, dev: u8, func: u8, off: u16, width: u8, value: u64) {
        if seg == 0 {
            crate::drivers::pci::cfg_write(bus, dev, func, off, width, value);
        }
    }
    fn sleep_ms(&mut self, ms: u64) {
        crate::sched::sleep_ms(ms);
    }
    fn notify(&mut self, path: &str, value: u64) {
        if self.notes.len() < 64 {
            self.notes.push((String::from(path), value));
        }
    }
    fn debug(&mut self, v: &Value) {
        let mut s = alloc::format!("{:?}", v);
        s.truncate(120);
        klog!("acpi: debug: {}", s);
    }
    fn timer_100ns(&mut self) -> u64 {
        crate::hal::now_ns() / 100
    }
}

/// What was found in the namespace at load.
#[derive(Default)]
struct Devices {
    power_buttons: Vec<String>,
    batteries: Vec<String>,
    ac: Vec<String>,
    lids: Vec<String>,
    /// Generic Event Devices: path, interrupt, level-triggered.
    geds: Vec<(String, u32, bool)>,
}

struct State {
    ns: Aml,
    devices: Devices,
}

static NS: Mutex<Option<State>> = Mutex::new(None);
static OBJECTS: AtomicU32 = AtomicU32::new(0);
static S5: SpinLock<Option<(u8, u8)>> = SpinLock::new(None);
static FIXED_BUTTON: AtomicBool = AtomicBool::new(false);

/// Events from interrupt handlers for the event thread.
static BUTTON: AtomicBool = AtomicBool::new(false);
static GED_PENDING: AtomicU32 = AtomicU32::new(0); // bit i: GED interrupt i fired
static EVENTS: WaitQueue = WaitQueue::new();
static SHUTTING_DOWN: AtomicBool = AtomicBool::new(false);

/// SCI vector on x86 (ISA IRQ base 0x20, as the keyboard's 0x21).
#[cfg(target_arch = "x86_64")]
const SCI_VECTOR: u8 = 0x29;

/// Load the namespace from the DSDT and SSDTs and set up power events.
/// Called once from init, with the scheduler running.
pub fn init() {
    let Some(info) = crate::acpi::info() else { return };
    if info.dsdt == 0 {
        return;
    }
    let t0 = crate::hal::now_ns();
    let mut ns = Aml::new();
    let mut h = KHost::default();
    let mut errors = 0;
    let mut tables = 1;
    let d = crate::acpi::table(info.dsdt as usize);
    errors += ns.load_table(d.get(36..).unwrap_or(&[]), &mut h).errors;
    for (sig, pa) in &info.tables {
        if sig == b"SSDT" {
            let t = crate::acpi::table(*pa);
            errors += ns.load_table(t.get(36..).unwrap_or(&[]), &mut h).errors;
            tables += 1;
        }
    }
    OBJECTS.store(ns.len() as u32, Ordering::Relaxed);
    // \_S5: the namespace's value replaces the byte scan's.
    if let Ok(Value::Package(p)) = ns.evaluate("\\_S5", &[], &mut h) {
        let v = |i: usize| p.get(i).and_then(|x| x.as_integer().ok()).unwrap_or(0) as u8;
        *S5.lock() = Some((v(0), v(1)));
    }
    let mut dev = Devices {
        power_buttons: ns.devices_with_hid("PNP0C0C", &mut h),
        batteries: ns.devices_with_hid("PNP0C0A", &mut h),
        ac: ns.devices_with_hid("ACPI0003", &mut h),
        lids: ns.devices_with_hid("PNP0C0D", &mut h),
        geds: Vec::new(),
    };
    for g in ns.devices_with_hid("ACPI0013", &mut h) {
        if let Ok(Value::Buffer(b)) = ns.evaluate(&alloc::format!("{}._CRS", g), &[], &mut h) {
            for (irq, level) in interrupts_of(&b) {
                dev.geds.push((g.clone(), irq, level));
            }
        }
    }
    klog!(
        "acpi: namespace: {} objects from {} tables ({} errors) in {} ms; _S5 {:?}; power buttons {}, batteries {}, lids {}, event devices {}",
        ns.len(),
        tables,
        errors,
        (crate::hal::now_ns() - t0) / 1_000_000,
        *S5.lock(),
        dev.power_buttons.len(),
        dev.batteries.len(),
        dev.lids.len(),
        dev.geds.len()
    );
    let geds = dev.geds.clone();
    *NS.lock() = Some(State { ns, devices: dev });
    crate::sched::spawn_kernel("acpi-events", event_thread);
    #[cfg(target_arch = "x86_64")]
    fixed_button_init(info);
    #[cfg(target_arch = "aarch64")]
    for (i, (_, irq, level)) in geds.iter().enumerate().take(32) {
        GED_IRQS.lock().push((*irq, *level));
        crate::irq::register(*irq, ged_irq, i);
        crate::arch::gic::enable_spi(*irq, *level);
    }
    #[cfg(not(target_arch = "aarch64"))]
    let _ = geds;
}

/// Interrupt numbers in a resource template (Extended Interrupt
/// descriptors, tag 0x89), with whether each is level-triggered.
fn interrupts_of(b: &[u8]) -> Vec<(u32, bool)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let tag = b[i];
        if tag & 0x80 == 0 {
            // Small item: length in the low 3 bits; 0x79 ends the template.
            if tag == 0x79 {
                break;
            }
            i += 1 + (tag & 7) as usize;
            continue;
        }
        let Some(len) = b.get(i + 1..i + 3).map(|l| u16::from_le_bytes([l[0], l[1]]) as usize) else { break };
        if tag == 0x89 && len >= 6 {
            let flags = b.get(i + 3).copied().unwrap_or(0);
            let count = b.get(i + 4).copied().unwrap_or(0) as usize;
            for k in 0..count {
                let o = i + 5 + 4 * k;
                if let Some(x) = b.get(o..o + 4) {
                    out.push((u32::from_le_bytes([x[0], x[1], x[2], x[3]]), flags & 2 == 0));
                }
            }
        }
        i += 3 + len;
    }
    out
}

#[cfg(target_arch = "x86_64")]
fn fixed_button_init(info: &crate::acpi::Info) {
    use crate::arch::port::{inw, outb, outw};
    // Hardware-reduced systems and those with a control-method button have
    // no fixed power button.
    if info.pm1a_evt == 0 || info.sci_int == 0 || info.fadt_flags & (1 << 4 | 1 << 20) != 0 {
        return;
    }
    unsafe {
        // Switch the chipset to ACPI mode if the firmware has not (SCI_EN, bit 0 of PM1_CNT).
        if info.pm1a_cnt != 0 && inw(info.pm1a_cnt as u16) & 1 == 0 && info.smi_cmd != 0 && info.acpi_enable != 0 {
            outb(info.smi_cmd as u16, info.acpi_enable);
            for _ in 0..300 {
                if inw(info.pm1a_cnt as u16) & 1 != 0 {
                    break;
                }
                crate::sched::sleep_ms(1);
            }
        }
        let sts = info.pm1a_evt as u16;
        let en = sts + (info.pm1_evt_len as u16 / 2).max(2);
        // PWRBTN_STS / PWRBTN_EN are bit 8: clear a stale press, then enable.
        outw(sts, 1 << 8);
        outw(en, inw(en) | 1 << 8);
    }
    FIXED_BUTTON.store(true, Ordering::Relaxed);
    crate::irq::register(SCI_VECTOR as u32, sci_irq, 0);
    crate::arch::route_isa_irq(info.sci_int as u8, SCI_VECTOR);
    klog!("acpi: power button enabled (SCI on IRQ {})", info.sci_int);
}

#[cfg(target_arch = "x86_64")]
fn sci_irq(_ctx: usize) {
    use crate::arch::port::{inw, outw};
    let Some(info) = crate::acpi::info() else { return };
    let sts = info.pm1a_evt as u16;
    unsafe {
        if inw(sts) & (1 << 8) != 0 {
            outw(sts, 1 << 8);
            BUTTON.store(true, Ordering::Release);
            EVENTS.wake_all();
        }
    }
}

/// Interrupts of the event devices (number, level-triggered), by index.
#[cfg(target_arch = "aarch64")]
static GED_IRQS: SpinLock<Vec<(u32, bool)>> = SpinLock::new(Vec::new());

#[cfg(target_arch = "aarch64")]
fn ged_irq(i: usize) {
    // A level interrupt stays asserted until _EVT has read the event: mask
    // it until the event thread has run it.
    if let Some(&(irq, true)) = GED_IRQS.lock().get(i) {
        crate::arch::gic::set_spi_masked(irq, true);
    }
    GED_PENDING.fetch_or(1 << i, Ordering::AcqRel);
    EVENTS.wake_all();
}

/// Let a served level interrupt fire again.
fn ged_unmask(i: usize) {
    #[cfg(target_arch = "aarch64")]
    if let Some(&(irq, true)) = GED_IRQS.lock().get(i) {
        crate::arch::gic::set_spi_masked(irq, false);
    }
    #[cfg(not(target_arch = "aarch64"))]
    let _ = i;
}

fn event_thread() {
    loop {
        EVENTS.wait_until(|| BUTTON.load(Ordering::Acquire) || GED_PENDING.load(Ordering::Acquire) != 0);
        let mut pressed = BUTTON.swap(false, Ordering::AcqRel);
        let ged = GED_PENDING.swap(0, Ordering::AcqRel);
        if ged != 0 {
            let mut g = NS.lock();
            if let Some(st) = g.as_mut() {
                let mut h = KHost::default();
                for (i, (dev, irq, _)) in st.devices.geds.clone().iter().enumerate() {
                    if ged & (1 << i) == 0 {
                        continue;
                    }
                    if let Err(e) = st.ns.evaluate(&alloc::format!("{}._EVT", dev), &[Value::Integer(*irq as u64)], &mut h) {
                        klog!("acpi: {}._EVT: {}", dev, e.text());
                    }
                    ged_unmask(i);
                }
                // A power button notified with 0x80 ("pressed").
                for (path, v) in &h.notes {
                    if *v == 0x80 && st.devices.power_buttons.contains(path) {
                        pressed = true;
                    }
                }
            }
        }
        if pressed && !SHUTTING_DOWN.swap(true, Ordering::AcqRel) {
            klog!("acpi: power button pressed: shutting down");
            crate::fs::shutdown_all();
            crate::wm::power_screen(false);
            crate::power::shutdown();
        }
    }
}

/// `\_S5` from the namespace, if it was loaded (used by the x86 shutdown;
/// ARM powers off through PSCI).
#[cfg_attr(not(target_arch = "x86_64"), allow(dead_code))]
pub fn s5() -> Option<(u8, u8)> {
    *S5.lock()
}

/// Run `\_PTS(state)` before entering a sleep state (5: soft off). Skipped
/// if the namespace is busy, so shutting down never waits on it.
pub fn prepare_sleep(state: u64) {
    if let Some(mut g) = NS.try_lock()
        && let Some(st) = g.as_mut()
        && st.ns.exists("\\_PTS")
    {
        let mut h = KHost::default();
        if let Err(e) = st.ns.evaluate("\\_PTS", &[Value::Integer(state)], &mut h) {
            klog!("acpi: _PTS: {}", e.text());
        }
    }
}

/// `POWER_INFO`.
pub fn power_info() -> abi::PowerInfo {
    let mut p = abi::PowerInfo { objects: OBJECTS.load(Ordering::Relaxed), percent: 255, ..Default::default() };
    let mut g = NS.lock();
    let Some(st) = g.as_mut() else { return p };
    let mut h = KHost::default();
    p.power_button = (FIXED_BUTTON.load(Ordering::Relaxed) || (!st.devices.power_buttons.is_empty() && !st.devices.geds.is_empty())) as u8;
    let int = |st: &mut State, h: &mut KHost, path: String| st.ns.evaluate(&path, &[], h).ok().and_then(|v| v.as_integer().ok());
    for b in st.devices.batteries.clone() {
        // _STA bit 4: battery present.
        if st.ns.status(&b, &mut h) & 0x10 == 0 {
            continue;
        }
        p.batteries += 1;
        if p.batteries > 1 {
            continue;
        }
        let full = ["_BIX", "_BIF"].iter().find_map(|m| {
            let v = st.ns.evaluate(&alloc::format!("{}.{}", b, m), &[], &mut h).ok()?;
            // Last full charge capacity: _BIF[2], _BIX[3].
            v.as_package().ok()?.get(if *m == "_BIX" { 3 } else { 2 })?.as_integer().ok()
        });
        if let Ok(Value::Package(bst)) = st.ns.evaluate(&alloc::format!("{}._BST", b), &[], &mut h) {
            let state = bst.first().and_then(|x| x.as_integer().ok()).unwrap_or(0);
            p.battery_state = if state & 2 != 0 {
                1
            } else if state & 1 != 0 {
                2
            } else {
                0
            };
            let left = bst.get(2).and_then(|x| x.as_integer().ok());
            if let (Some(l), Some(f)) = (left, full)
                && f != 0
                && f != u32::MAX as u64
                && l != u32::MAX as u64
            {
                p.percent = (l.saturating_mul(100) / f).min(100) as u8;
            }
        }
    }
    if let Some(a) = st.devices.ac.first().cloned() {
        p.ac = match int(st, &mut h, alloc::format!("{}._PSR", a)) {
            Some(0) => 2,
            Some(_) => 1,
            None => 0,
        };
    }
    if let Some(l) = st.devices.lids.first().cloned() {
        p.lid = match int(st, &mut h, alloc::format!("{}._LID", l)) {
            Some(0) => 2,
            Some(_) => 1,
            None => 0,
        };
    }
    p
}
