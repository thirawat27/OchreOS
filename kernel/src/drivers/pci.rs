//! PCI Express enumeration through ECAM, BARs, capabilities and interrupts
//! (MSI/MSI-X on x86, legacy INTx through the GIC on ARM).

use alloc::vec::Vec;

use crate::mm::kvm;
use crate::sync::SpinLock;

#[derive(Clone, Copy, Debug)]
pub struct Ecam {
    pub phys: usize,
    pub bus_start: u8,
    pub bus_end: u8,
}

static ECAMS: SpinLock<Vec<Ecam>> = SpinLock::named("ecam", Vec::new());
static DEVICES: SpinLock<Vec<PciDevice>> = SpinLock::named("pcidevs", Vec::new());

#[derive(Clone, Copy, Debug)]
pub struct PciDevice {
    pub bus: u8,
    pub dev: u8,
    pub func: u8,
    pub vendor: u16,
    pub device: u16,
    pub class: u8,
    pub subclass: u8,
    pub prog_if: u8,
    /// Legacy interrupt pin (1 = INTA .. 4 = INTD, 0 = none); routed only on AArch64.
    #[cfg(target_arch = "aarch64")]
    pub irq_pin: u8,
    cfg: usize, // virtual address of config space
}

impl PciDevice {
    pub fn read32(&self, off: usize) -> u32 {
        unsafe { ((self.cfg + off) as *const u32).read_volatile() }
    }
    pub fn read16(&self, off: usize) -> u16 {
        unsafe { ((self.cfg + off) as *const u16).read_volatile() }
    }
    pub fn read8(&self, off: usize) -> u8 {
        unsafe { ((self.cfg + off) as *const u8).read_volatile() }
    }
    pub fn write32(&self, off: usize, v: u32) {
        unsafe { ((self.cfg + off) as *mut u32).write_volatile(v) }
    }
    pub fn write16(&self, off: usize, v: u16) {
        unsafe { ((self.cfg + off) as *mut u16).write_volatile(v) }
    }

    /// Enable memory space, I/O space and bus mastering; disable INTx if `no_intx`.
    pub fn enable(&self, no_intx: bool) {
        let mut cmd = self.read16(4);
        cmd |= 0x7;
        if no_intx {
            cmd |= 1 << 10;
        } else {
            cmd &= !(1 << 10);
        }
        self.write16(4, cmd);
    }

    /// Physical address and size of a memory BAR.
    pub fn bar(&self, i: usize) -> Option<(usize, usize, bool)> {
        let off = 0x10 + i * 4;
        let lo = self.read32(off);
        if lo & 1 != 0 {
            // I/O BAR
            let port = (lo & !3) as usize;
            self.write32(off, 0xffff_ffff);
            let sz = !(self.read32(off) & !3) as usize + 1;
            self.write32(off, lo);
            return Some((port, sz & 0xffff, true));
        }
        let is64 = (lo >> 1) & 3 == 2;
        let mut addr = (lo & !0xf) as usize;
        // size probe (decode disabled during probe)
        let cmd = self.read16(4);
        self.write16(4, cmd & !3);
        self.write32(off, 0xffff_ffff);
        let mut mask = (self.read32(off) & !0xf) as u64;
        self.write32(off, lo);
        if is64 {
            let hi = self.read32(off + 4);
            addr |= (hi as usize) << 32;
            self.write32(off + 4, 0xffff_ffff);
            mask |= (self.read32(off + 4) as u64) << 32;
            self.write32(off + 4, hi);
        } else {
            mask |= 0xffff_ffff_0000_0000;
        }
        self.write16(4, cmd);
        if addr == 0 {
            return None;
        }
        let size = (!mask).wrapping_add(1) as usize;
        Some((addr, size, false))
    }

    /// Map memory BAR `i` uncached and return its virtual address.
    pub fn map_bar(&self, i: usize) -> Option<usize> {
        let (pa, size, io) = self.bar(i)?;
        if io {
            return None;
        }
        Some(kvm::map_mmio(pa, size.max(4096)))
    }

    /// Iterate capabilities: (id, offset).
    pub fn capabilities(&self) -> Vec<(u8, usize)> {
        let mut v = Vec::new();
        if self.read16(6) & (1 << 4) == 0 {
            return v;
        }
        let mut p = (self.read8(0x34) & !3) as usize;
        let mut n = 0;
        while p != 0 && n < 48 {
            v.push((self.read8(p), p));
            p = (self.read8(p + 1) & !3) as usize;
            n += 1;
        }
        v
    }

    pub fn find_cap(&self, id: u8) -> Option<usize> {
        self.capabilities().into_iter().find(|c| c.0 == id).map(|c| c.1)
    }

    /// Set up one interrupt for this device and register `h`. Uses MSI-X
    /// (vector 0) or MSI on x86, INTx on ARM. Returns a description.
    pub fn setup_irq(&self, h: crate::irq::Handler, ctx: usize) -> Option<&'static str> {
        #[cfg(target_arch = "x86_64")]
        {
            if let Some(cap) = self.find_cap(0x11) {
                let (_, addr, data) = crate::irq::alloc_msi(h, ctx)?;
                let table = self.read32(cap + 4);
                let bir = (table & 7) as usize;
                let off = (table & !7) as usize;
                let base = self.map_bar(bir)? + off;
                let count = (self.read16(cap + 2) & 0x7ff) as usize + 1;
                for i in 0..count {
                    let e = base + i * 16;
                    unsafe {
                        (e as *mut u32).write_volatile(addr as u32);
                        ((e + 4) as *mut u32).write_volatile((addr >> 32) as u32);
                        ((e + 8) as *mut u32).write_volatile(data);
                        ((e + 12) as *mut u32).write_volatile(0); // unmasked
                    }
                }
                let ctl = self.read16(cap + 2);
                self.write16(cap + 2, (ctl | 0x8000) & !0x4000);
                self.enable(true);
                return Some("MSI-X");
            }
            if let Some(cap) = self.find_cap(0x05) {
                let (_, addr, data) = crate::irq::alloc_msi(h, ctx)?;
                let ctl = self.read16(cap + 2);
                let is64 = ctl & (1 << 7) != 0;
                self.write32(cap + 4, addr as u32);
                if is64 {
                    self.write32(cap + 8, (addr >> 32) as u32);
                    self.write16(cap + 12, data as u16);
                } else {
                    self.write16(cap + 8, data as u16);
                }
                self.write16(cap + 2, (ctl & !(7 << 4)) | 1); // one vector, enable
                self.enable(true);
                return Some("MSI");
            }
            None
        }
        #[cfg(target_arch = "aarch64")]
        {
            if self.irq_pin == 0 {
                return None;
            }
            let intid = intx_irq(self)?;
            crate::irq::register(intid, h, ctx);
            crate::arch::gic::enable_spi(intid, true);
            self.enable(false);
            Some("INTx")
        }
    }
}

/// QEMU virt routes INTA..INTD of bus 0 slot S to SPI 3 + ((S + pin - 1) % 4).
#[cfg(target_arch = "aarch64")]
fn intx_irq(d: &PciDevice) -> Option<u32> {
    /// GIC interrupt ID of INTA on slot 0: SPI 3.
    const INTX_SPI_BASE: u32 = 32 + 3;
    Some(INTX_SPI_BASE + ((d.dev as u32 + d.irq_pin as u32 - 1) % 4))
}

pub fn init() {
    // AArch64: the platform layer merges ACPI MCFG, DT `pci-host-ecam-generic`
    // and the QEMU virt default, and leaves the list empty on boards whose
    // PCIe is not ECAM-compatible (Raspberry Pi 4).
    #[cfg(target_arch = "aarch64")]
    if let Some(p) = crate::arch::platform::get() {
        for &(base, s, e) in &p.ecam {
            add_ecam(base as usize, s, e);
        }
    }
    #[cfg(not(target_arch = "aarch64"))]
    if let Some(info) = crate::acpi::info() {
        for &(base, _segment, s, e) in &info.ecam {
            add_ecam(base as usize, s, e);
        }
    }
    if ECAMS.lock().is_empty() {
        klog!("pci: no ECAM window, skipping PCI enumeration");
        return;
    }
    scan();
}

fn add_ecam(phys: usize, bus_start: u8, bus_end: u8) {
    // Map lazily per bus when scanning (1 MiB per bus).
    ECAMS.lock().push(Ecam { phys, bus_start, bus_end });
}

fn cfg_addr(e: &Ecam, bus: u8, dev: u8, func: u8) -> usize {
    let off = ((bus - e.bus_start) as usize) << 20 | (dev as usize) << 15 | (func as usize) << 12;
    kvm::map_mmio(e.phys + off, 4096)
}

/// Configuration space of `bus:dev.func` at `off` (`width` bytes), for the
/// ACPI interpreter. All ones when no host bridge covers the bus.
pub fn cfg_read(bus: u8, dev: u8, func: u8, off: u16, width: u8) -> u64 {
    let Some(e) = ECAMS.lock().iter().find(|e| (e.bus_start..=e.bus_end).contains(&bus)).copied() else { return u64::MAX };
    if dev > 31 || func > 7 || off as usize + width as usize > 4096 {
        return u64::MAX;
    }
    let p = cfg_addr(&e, bus, dev, func) + off as usize;
    unsafe {
        match width {
            1 => (p as *const u8).read_volatile() as u64,
            2 => (p as *const u16).read_volatile() as u64,
            _ => (p as *const u32).read_volatile() as u64,
        }
    }
}

pub fn cfg_write(bus: u8, dev: u8, func: u8, off: u16, width: u8, v: u64) {
    let Some(e) = ECAMS.lock().iter().find(|e| (e.bus_start..=e.bus_end).contains(&bus)).copied() else { return };
    if dev > 31 || func > 7 || off as usize + width as usize > 4096 {
        return;
    }
    let p = cfg_addr(&e, bus, dev, func) + off as usize;
    unsafe {
        match width {
            1 => (p as *mut u8).write_volatile(v as u8),
            2 => (p as *mut u16).write_volatile(v as u16),
            _ => (p as *mut u32).write_volatile(v as u32),
        }
    }
}

fn scan() {
    let ecams: Vec<Ecam> = ECAMS.lock().clone();
    let mut found = Vec::new();
    for e in &ecams {
        let mut buses = Vec::from([e.bus_start]);
        let mut seen = Vec::new();
        while let Some(bus) = buses.pop() {
            if seen.contains(&bus) || bus > e.bus_end {
                continue;
            }
            seen.push(bus);
            for dev in 0..32u8 {
                for func in 0..8u8 {
                    let cfg = cfg_addr(e, bus, dev, func);
                    let id = unsafe { (cfg as *const u32).read_volatile() };
                    if id == 0xffff_ffff || id == 0 {
                        if func == 0 {
                            break;
                        }
                        continue;
                    }
                    let class = unsafe { ((cfg + 8) as *const u32).read_volatile() };
                    let hdr = unsafe { ((cfg + 0xe) as *const u8).read_volatile() };
                    let d = PciDevice {
                        bus,
                        dev,
                        func,
                        vendor: id as u16,
                        device: (id >> 16) as u16,
                        class: (class >> 24) as u8,
                        subclass: (class >> 16) as u8,
                        prog_if: (class >> 8) as u8,
                        #[cfg(target_arch = "aarch64")]
                        irq_pin: unsafe { ((cfg + 0x3d) as *const u8).read_volatile() },
                        cfg,
                    };
                    if hdr & 0x7f == 1 {
                        // PCI-to-PCI bridge: scan the secondary bus
                        let sec = unsafe { ((cfg + 0x19) as *const u8).read_volatile() };
                        if sec != 0 {
                            buses.push(sec);
                        }
                    }
                    found.push(d);
                    if func == 0 && hdr & 0x80 == 0 {
                        break;
                    }
                }
            }
        }
    }
    for d in &found {
        klog!(
            "pci: {:02x}:{:02x}.{} {:04x}:{:04x} class {:02x}.{:02x}.{:02x} {}",
            d.bus,
            d.dev,
            d.func,
            d.vendor,
            d.device,
            d.class,
            d.subclass,
            d.prog_if,
            describe(d)
        );
    }
    *DEVICES.lock() = found;
}

pub fn describe(d: &PciDevice) -> &'static str {
    match (d.vendor, d.device, d.class, d.subclass) {
        (0x1af4, 0x1041, ..) | (0x1af4, 0x1000, ..) => "virtio-net",
        (0x1af4, 0x1042, ..) | (0x1af4, 0x1001, ..) => "virtio-blk",
        (0x1af4, 0x1050, ..) => "virtio-gpu",
        (0x1af4, 0x1052, ..) => "virtio-input",
        (0x1af4, 0x1059, ..) => "virtio-sound",
        (0x8086, 0x100e, ..) => "Intel e1000",
        (_, _, 0x01, 0x06) => "AHCI SATA",
        (_, _, 0x01, 0x08) => "NVMe",
        (_, _, 0x0c, 0x03) => "USB controller",
        (_, _, 0x04, 0x03) => "HD Audio",
        (_, _, 0x03, _) => "display",
        (_, _, 0x06, _) => "bridge",
        _ => "",
    }
}

/// Find devices matching a predicate.
pub fn find(f: impl Fn(&PciDevice) -> bool) -> Vec<PciDevice> {
    DEVICES.lock().iter().filter(|d| f(d)).copied().collect()
}
