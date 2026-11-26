//! ARM Generic Interrupt Controller: GICv3 (QEMU virt) and GICv2 (GIC-400,
//! Raspberry Pi 4).

use core::arch::asm;
use core::sync::atomic::{AtomicU8, AtomicUsize, Ordering};

use crate::mm::kvm;

static GICD: AtomicUsize = AtomicUsize::new(0);
static GICR: AtomicUsize = AtomicUsize::new(0);
static GICC: AtomicUsize = AtomicUsize::new(0);
static VERSION: AtomicU8 = AtomicU8::new(3);

pub const SGI_RESCHED: u32 = 0;
pub const SGI_TLB: u32 = 1;
pub const SGI_HALT: u32 = 2;
pub const TIMER_PPI: u32 = 27;

#[inline]
fn d32(off: usize) -> *mut u32 {
    (GICD.load(Ordering::Relaxed) + off) as *mut u32
}

pub fn version() -> u8 {
    VERSION.load(Ordering::Relaxed)
}

pub fn init(gicd: u64, gicr: u64, gicc: u64, version: u8) {
    VERSION.store(version, Ordering::Relaxed);
    GICD.store(kvm::map_mmio(gicd as usize, 0x10000), Ordering::Relaxed);
    if version >= 3 {
        // Map enough redistributor frames for all CPUs (128 KiB each).
        GICR.store(kvm::map_mmio(gicr as usize, 0x20000 * crate::percpu::MAX_CPUS), Ordering::Relaxed);
    } else {
        GICC.store(kvm::map_mmio(gicc as usize, 0x2000), Ordering::Relaxed);
    }
    unsafe {
        // Disable, configure all SPIs as group 1, level, priority 0xa0, disabled.
        d32(0).write_volatile(0);
        let typer = d32(4).read_volatile();
        let lines = ((typer & 0x1f) + 1) * 32;
        for i in (32..lines).step_by(32) {
            d32(0x80 + (i / 32) as usize * 4).write_volatile(0xffff_ffff); // IGROUPR
            d32(0x180 + (i / 32) as usize * 4).write_volatile(0xffff_ffff); // ICENABLER
        }
        for i in (32..lines).step_by(4) {
            d32(0x400 + i as usize).write_volatile(0xa0a0_a0a0);
        }
        if version >= 3 {
            d32(0).write_volatile((1 << 4) | (1 << 1) | 1); // ARE, Grp1, Grp0
            while d32(0).read_volatile() & (1 << 31) != 0 {}
        } else {
            d32(0).write_volatile(3);
        }
    }
}

/// Per-CPU interface and redistributor setup.
pub fn init_cpu() {
    unsafe {
        if version() >= 3 {
            let mpidr: u64;
            asm!("mrs {}, mpidr_el1", out(reg) mpidr);
            let aff = ((mpidr >> 32) & 0xff) << 24 | (mpidr & 0xff_ffff);
            // Find this CPU's redistributor.
            let mut r = GICR.load(Ordering::Relaxed);
            for _ in 0..crate::percpu::MAX_CPUS {
                let typer = ((r + 8) as *const u64).read_volatile();
                if (typer >> 32) == aff {
                    break;
                }
                if typer & (1 << 4) != 0 {
                    break; // last
                }
                r += 0x20000;
            }
            // Wake it up.
            let waker = (r + 0x14) as *mut u32;
            waker.write_volatile(waker.read_volatile() & !(1 << 1));
            while waker.read_volatile() & (1 << 2) != 0 {}
            let sgi = r + 0x10000;
            ((sgi + 0x80) as *mut u32).write_volatile(0xffff_ffff); // IGROUPR0: group 1
            for i in 0..8 {
                ((sgi + 0x400 + i * 4) as *mut u32).write_volatile(0xa0a0_a0a0);
            }
            ((sgi + 0x100) as *mut u32).write_volatile((1 << SGI_RESCHED) | (1 << SGI_TLB) | (1 << SGI_HALT) | (1 << TIMER_PPI));
            // CPU interface (system registers)
            let mut sre: u64;
            asm!("mrs {}, S3_0_C12_C12_5", out(reg) sre);
            sre |= 1;
            asm!("msr S3_0_C12_C12_5, {}", "isb", in(reg) sre);
            asm!("msr S3_0_C4_C6_0, {}", in(reg) 0xffu64); // PMR
            asm!("msr S3_0_C12_C12_3, {}", in(reg) 0u64); // BPR1
            asm!("msr S3_0_C12_C12_4, {}", in(reg) 0u64); // CTLR: EOImode 0
            asm!("msr S3_0_C12_C12_7, {}", "isb", in(reg) 1u64); // IGRPEN1
        } else {
            // Banked SGI/PPI enables in the distributor.
            d32(0x100).write_volatile((1 << SGI_RESCHED) | (1 << SGI_TLB) | (1 << SGI_HALT) | (1 << TIMER_PPI));
            for i in 0..8 {
                d32(0x400 + i * 4).write_volatile(0xa0a0_a0a0);
            }
            let c = GICC.load(Ordering::Relaxed);
            ((c + 4) as *mut u32).write_volatile(0xff); // PMR
            (c as *mut u32).write_volatile(1); // enable
        }
    }
}

pub fn ack() -> u32 {
    unsafe {
        if version() >= 3 {
            let v: u64;
            asm!("mrs {}, S3_0_C12_C12_0", out(reg) v);
            v as u32 & 0xff_ffff
        } else {
            ((GICC.load(Ordering::Relaxed) + 0xc) as *const u32).read_volatile() & 0x3ff
        }
    }
}

pub fn eoi(id: u32) {
    unsafe {
        if version() >= 3 {
            asm!("msr S3_0_C12_C12_1, {}", in(reg) id as u64);
        } else {
            ((GICC.load(Ordering::Relaxed) + 0x10) as *mut u32).write_volatile(id);
        }
    }
}

/// Enable an SPI and route it to CPU 0.
pub fn enable_spi(id: u32, level: bool) {
    if id < 32 {
        return;
    }
    unsafe {
        let cfg = d32(0xc00 + (id as usize / 16) * 4);
        let shift = (id % 16) * 2;
        let mut v = cfg.read_volatile();
        v &= !(3 << shift);
        if !level {
            v |= 2 << shift;
        }
        cfg.write_volatile(v);
        if version() >= 3 {
            let mpidr = crate::percpu::get(0).hw_id.load(Ordering::Relaxed);
            let route = (GICD.load(Ordering::Relaxed) + 0x6000 + id as usize * 8) as *mut u64;
            route.write_volatile(mpidr & 0xff_00ff_ffff);
        } else {
            let t = (GICD.load(Ordering::Relaxed) + 0x800 + id as usize) as *mut u8;
            t.write_volatile(1);
        }
        d32(0x100 + (id as usize / 32) * 4).write_volatile(1 << (id % 32));
    }
}

/// Send SGI `id` to the CPU with affinity `mpidr`, or to all others.
pub fn send_sgi(id: u32, mpidr: Option<u64>) {
    unsafe {
        if version() >= 3 {
            let v = match mpidr {
                Some(m) => {
                    let aff1 = (m >> 8) & 0xff;
                    let aff2 = (m >> 16) & 0xff;
                    let aff3 = (m >> 32) & 0xff;
                    let target = 1u64 << (m & 0xf);
                    (aff3 << 48) | (aff2 << 32) | ((id as u64) << 24) | (aff1 << 16) | target
                }
                None => (1 << 40) | ((id as u64) << 24),
            };
            asm!("msr S3_0_C12_C11_5, {}", "isb", in(reg) v);
        } else {
            let v = match mpidr {
                Some(m) => (1u32 << (16 + (m & 7))) | id,
                None => (1 << 24) | id,
            };
            d32(0xf00).write_volatile(v);
        }
    }
}
