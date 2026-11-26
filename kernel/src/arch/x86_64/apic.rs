//! Local APIC (xAPIC, MMIO), I/O APIC, timer calibration against HPET/PIT.

use core::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};

use super::port::{inb, outb, rdmsr, rdtsc};
use crate::mm::kvm;

static LAPIC: AtomicUsize = AtomicUsize::new(0);
static IOAPIC: AtomicUsize = AtomicUsize::new(0);
static IOAPIC_GSI_BASE: AtomicU32 = AtomicU32::new(0);
/// LAPIC timer ticks per millisecond (divider 16).
static LAPIC_PER_MS: AtomicU32 = AtomicU32::new(0);
pub static TSC_HZ: AtomicU64 = AtomicU64::new(0);
pub static TSC_BASE: AtomicU64 = AtomicU64::new(0);

pub const TIMER_VECTOR: u8 = 32;
pub const SPURIOUS_VECTOR: u8 = 0xff;
pub const IPI_RESCHED: u8 = 0xf0;
pub const IPI_TLB: u8 = 0xf1;
pub const IPI_HALT: u8 = 0xf2;

const ID: usize = 0x20;
const TPR: usize = 0x80;
const EOI: usize = 0xb0;
const SVR: usize = 0xf0;
const ICR_LO: usize = 0x300;
const ICR_HI: usize = 0x310;
const LVT_TIMER: usize = 0x320;
const LVT_LINT0: usize = 0x350;
const LVT_LINT1: usize = 0x360;
const LVT_ERR: usize = 0x370;
const TIMER_INIT: usize = 0x380;
const TIMER_CUR: usize = 0x390;
const TIMER_DIV: usize = 0x3e0;

#[inline]
fn rd(off: usize) -> u32 {
    unsafe { ((LAPIC.load(Ordering::Relaxed) + off) as *const u32).read_volatile() }
}
#[inline]
fn wr(off: usize, v: u32) {
    unsafe { ((LAPIC.load(Ordering::Relaxed) + off) as *mut u32).write_volatile(v) }
}

pub fn map(base_from_madt: u64) {
    let base = if base_from_madt != 0 { base_from_madt as usize } else { (unsafe { rdmsr(0x1b) } & 0xffff_f000) as usize };
    LAPIC.store(kvm::map_mmio(base, 4096), Ordering::Relaxed);
}

pub fn id() -> u32 {
    rd(ID) >> 24
}

/// Enable the local APIC on this CPU.
pub fn init_local() {
    wr(TPR, 0);
    wr(LVT_LINT0, 1 << 16);
    wr(LVT_LINT1, 1 << 16);
    wr(LVT_ERR, 0xfe);
    wr(SVR, 0x100 | SPURIOUS_VECTOR as u32);
    eoi();
}

#[inline]
pub fn eoi() {
    wr(EOI, 0);
}

pub fn send_ipi(apic_id: u32, vector: u8) {
    while rd(ICR_LO) & (1 << 12) != 0 {
        core::hint::spin_loop();
    }
    wr(ICR_HI, apic_id << 24);
    wr(ICR_LO, vector as u32 | (1 << 14));
}

pub fn send_ipi_others(vector: u8) {
    while rd(ICR_LO) & (1 << 12) != 0 {
        core::hint::spin_loop();
    }
    wr(ICR_HI, 0);
    wr(ICR_LO, vector as u32 | (1 << 14) | (3 << 18));
}

/// Wait `ms` milliseconds using the HPET (if present) or the PIT.
fn calib_wait(ms: u64, hpet: Option<usize>) {
    if let Some(h) = hpet {
        unsafe {
            let cap = ((h) as *const u64).read_volatile();
            let period_fs = cap >> 32;
            let cfg = (h + 0x10) as *mut u64;
            cfg.write_volatile(cfg.read_volatile() | 1);
            let ctr = (h + 0xf0) as *const u64;
            let start = ctr.read_volatile();
            let ticks = ms * 1_000_000_000_000 / period_fs;
            while ctr.read_volatile().wrapping_sub(start) < ticks {
                core::hint::spin_loop();
            }
        }
    } else {
        // PIT channel 2 one-shot
        unsafe {
            let count = (1193182 * ms / 1000) as u16;
            outb(0x61, (inb(0x61) & 0xfd) | 1);
            outb(0x43, 0xb0);
            outb(0x42, count as u8);
            outb(0x42, (count >> 8) as u8);
            let t = inb(0x61) & 0xfe;
            outb(0x61, t);
            outb(0x61, t | 1);
            while inb(0x61) & 0x20 == 0 {
                core::hint::spin_loop();
            }
        }
    }
}

/// Measure the TSC and LAPIC timer frequencies (BSP only).
pub fn calibrate(hpet_base: u64) {
    let hpet = if hpet_base != 0 { Some(kvm::map_mmio(hpet_base as usize, 4096)) } else { None };
    wr(TIMER_DIV, 0x3); // divide by 16
    wr(LVT_TIMER, 1 << 16); // masked
    wr(TIMER_INIT, 0xffff_ffff);
    let t0 = rdtsc();
    calib_wait(50, hpet);
    let t1 = rdtsc();
    let left = rd(TIMER_CUR);
    wr(TIMER_INIT, 0);
    let lapic_ticks = 0xffff_ffffu32 - left;
    LAPIC_PER_MS.store(lapic_ticks / 50, Ordering::Relaxed);
    TSC_HZ.store((t1 - t0) * 20, Ordering::Relaxed);
    klog!(
        "apic: TSC {} MHz, LAPIC timer {} kHz (calibrated against {})",
        (t1 - t0) * 20 / 1_000_000,
        lapic_ticks / 50 * 16,
        if hpet.is_some() { "HPET" } else { "PIT" }
    );
}

pub fn start_timer(hz: u32) {
    let per_ms = LAPIC_PER_MS.load(Ordering::Relaxed);
    wr(TIMER_DIV, 0x3);
    wr(LVT_TIMER, TIMER_VECTOR as u32 | (1 << 17)); // periodic
    wr(TIMER_INIT, (per_ms * 1000 / hz).max(1));
}

// ---- I/O APIC -------------------------------------------------------------

fn io_rd(reg: u32) -> u32 {
    let b = IOAPIC.load(Ordering::Relaxed);
    unsafe {
        (b as *mut u32).write_volatile(reg);
        ((b + 0x10) as *const u32).read_volatile()
    }
}
fn io_wr(reg: u32, v: u32) {
    let b = IOAPIC.load(Ordering::Relaxed);
    unsafe {
        (b as *mut u32).write_volatile(reg);
        ((b + 0x10) as *mut u32).write_volatile(v);
    }
}

pub fn init_ioapic(addr: u64, gsi_base: u32) {
    IOAPIC.store(kvm::map_mmio(addr as usize, 4096), Ordering::Relaxed);
    IOAPIC_GSI_BASE.store(gsi_base, Ordering::Relaxed);
    let max = (io_rd(1) >> 16) & 0xff;
    for i in 0..=max {
        io_wr(0x10 + 2 * i, 1 << 16); // masked
    }
}

/// Route ISA IRQ `irq` (after overrides) to `vector` on the CPU with `apic_id`.
pub fn route_isa(irq: u8, vector: u8, apic_id: u32) {
    if IOAPIC.load(Ordering::Relaxed) == 0 {
        return;
    }
    let mut gsi = irq as u32;
    let mut flags = 0u16;
    if let Some(info) = crate::acpi::info() {
        if let Some(&(_, g, f)) = info.overrides.iter().find(|o| o.0 == irq) {
            gsi = g;
            flags = f;
        }
    }
    let pin = gsi - IOAPIC_GSI_BASE.load(Ordering::Relaxed);
    let mut lo = vector as u32;
    if flags & 3 == 3 {
        lo |= 1 << 13; // active low
    }
    if (flags >> 2) & 3 == 3 {
        lo |= 1 << 15; // level
    }
    io_wr(0x10 + 2 * pin + 1, apic_id << 24);
    io_wr(0x10 + 2 * pin, lo);
}

pub fn tsc_now_ns() -> u64 {
    let hz = TSC_HZ.load(Ordering::Relaxed);
    if hz == 0 {
        return 0;
    }
    let d = rdtsc().wrapping_sub(TSC_BASE.load(Ordering::Relaxed));
    ((d as u128 * 1_000_000_000) / hz as u128) as u64
}
