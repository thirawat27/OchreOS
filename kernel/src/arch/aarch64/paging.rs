//! AArch64 stage-1 translation (4 KiB granule, 48-bit VA). TTBR1 holds the
//! kernel half, TTBR0 the current process.

use core::arch::asm;
use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use crate::mm::paging::flags;

const VALID: u64 = 1;
const TABLE: u64 = 2; // with VALID: table (levels 0-2) or page (level 3)
const AF: u64 = 1 << 10;
const SH_INNER: u64 = 3 << 8;
const AP_EL0: u64 = 1 << 6;
const AP_RO: u64 = 1 << 7;
const NG: u64 = 1 << 11;
const PXN: u64 = 1 << 53;
const UXN: u64 = 1 << 54;
const ADDR: u64 = 0x0000_ffff_ffff_f000;

pub static KERNEL_ROOT: AtomicUsize = AtomicUsize::new(0);
static NORMAL_IDX: AtomicU64 = AtomicU64::new(0);
static DEVICE_IDX: AtomicU64 = AtomicU64::new(1);
static WC_IDX: AtomicU64 = AtomicU64::new(2);
pub static FINAL_MAIR: AtomicU64 = AtomicU64::new(0);
pub static FINAL_TCR: AtomicU64 = AtomicU64::new(0);
pub static EMPTY_TTBR0: AtomicUsize = AtomicUsize::new(0);

/// Choose MAIR indices compatible with the bootloader's MAIR so that we can
/// switch page tables without a window of mismatched attributes.
pub fn choose_attrs() {
    let mair: u64;
    unsafe { asm!("mrs {}, mair_el1", out(reg) mair) };
    let attr = |i: u64| (mair >> (i * 8)) & 0xff;
    let normal = (0..8).find(|&i| attr(i) == 0xff).unwrap_or(0);
    let device = (0..8).find(|&i| i != normal && (attr(i) == 0x04 || attr(i) == 0x00)).unwrap_or(if normal == 1 { 2 } else { 1 });
    let wc = (0..8).find(|&i| i != normal && i != device && attr(i) == 0x44).unwrap_or_else(|| (0..8).find(|&i| i != normal && i != device).unwrap());
    NORMAL_IDX.store(normal, Ordering::Relaxed);
    DEVICE_IDX.store(device, Ordering::Relaxed);
    WC_IDX.store(wc, Ordering::Relaxed);
    let mut m = mair;
    for (i, v) in [(normal, 0xffu64), (device, 0x04), (wc, 0x44)] {
        m &= !(0xff << (i * 8));
        m |= v << (i * 8);
    }
    FINAL_MAIR.store(m, Ordering::Relaxed);
    // TCR: keep the TTBR1 configuration, set up TTBR0 for user space.
    let tcr: u64;
    let mmfr0: u64;
    unsafe {
        asm!("mrs {}, tcr_el1", out(reg) tcr);
        asm!("mrs {}, id_aa64mmfr0_el1", out(reg) mmfr0);
    }
    let mut t = tcr;
    t &= !0xffff; // T0SZ, EPD0, IRGN0, ORGN0, SH0, TG0
    t |= 16 | (1 << 8) | (1 << 10) | (3 << 12); // T0SZ=16, WB WA, inner shareable, TG0=4K
    t &= !(1 << 22); // A1 = 0: ASID from TTBR0
    t &= !(7 << 32);
    t |= (mmfr0 & 7).min(5) << 32; // IPS
    if (mmfr0 >> 4) & 0xf == 2 {
        t |= 1 << 36; // 16-bit ASIDs
    }
    FINAL_TCR.store(t, Ordering::Relaxed);
}

fn attr_bits(fl: usize) -> u64 {
    let idx = if fl & flags::DEVICE != 0 {
        DEVICE_IDX.load(Ordering::Relaxed)
    } else if fl & flags::WC != 0 {
        WC_IDX.load(Ordering::Relaxed)
    } else {
        NORMAL_IDX.load(Ordering::Relaxed)
    };
    idx << 2
}

pub fn pte_table(pa: usize, _user: bool) -> u64 {
    pa as u64 | VALID | TABLE
}

pub fn pte_leaf(pa: usize, fl: usize, level: usize) -> u64 {
    let mut e = pa as u64 | VALID | AF | attr_bits(fl);
    if level == 3 {
        e |= TABLE;
    }
    if fl & flags::DEVICE == 0 {
        e |= SH_INNER;
    }
    if fl & flags::WRITE == 0 {
        e |= AP_RO;
    }
    if fl & flags::USER != 0 {
        e |= AP_EL0 | NG | PXN;
        if fl & flags::EXEC == 0 {
            e |= UXN;
        }
    } else {
        e |= UXN;
        if fl & flags::EXEC == 0 {
            e |= PXN;
        }
    }
    e
}

pub fn pte_valid(e: u64) -> bool {
    e & VALID != 0
}

pub fn pte_is_leaf(e: u64, level: usize) -> bool {
    level == 3 || (e & 3) == 1
}

pub fn pte_addr(e: u64) -> usize {
    (e & ADDR) as usize
}

pub fn pte_flags(e: u64) -> usize {
    let mut f = 0;
    if e & AP_RO == 0 {
        f |= flags::WRITE;
    }
    let idx = (e >> 2) & 7;
    if idx == DEVICE_IDX.load(Ordering::Relaxed) {
        f |= flags::DEVICE;
    } else if idx == WC_IDX.load(Ordering::Relaxed) {
        f |= flags::WC;
    }
    if e & AP_EL0 != 0 {
        f |= flags::USER;
        if e & UXN == 0 {
            f |= flags::EXEC;
        }
    } else {
        if e & PXN == 0 {
            f |= flags::EXEC;
        }
        f |= flags::GLOBAL;
    }
    f
}

/// Per-CPU: which root last used each ASID on this CPU (to detect reuse).
static ASID_OWNER: [[AtomicUsize; 256]; crate::percpu::MAX_CPUS] =
    [const { [const { AtomicUsize::new(0) }; 256] }; crate::percpu::MAX_CPUS];

pub fn activate(root: usize, asid: u16) {
    let cpu = crate::hal::cpu_id();
    let (root, asid) = if root == KERNEL_ROOT.load(Ordering::Relaxed) { (EMPTY_TTBR0.load(Ordering::Relaxed), 0) } else { (root, asid) };
    let a = (asid & 0xff) as usize;
    let v = root as u64 | ((a as u64) << 48);
    unsafe {
        asm!("msr ttbr0_el1, {}", "isb", in(reg) v);
        if a != 0 && ASID_OWNER[cpu][a].swap(root, Ordering::Relaxed) != root {
            asm!("dsb ishst", "tlbi aside1, {}", "dsb ish", "isb", in(reg) (a as u64) << 48);
        }
    }
}

pub fn flush_page(va: usize) {
    unsafe { asm!("dsb ishst", "tlbi vaae1is, {}", "dsb ish", "isb", in(reg) (va >> 12) as u64 & 0xfff_ffff_ffff) };
}

pub fn flush_asid(asid: u16) {
    let a = (asid & 0xff) as u64;
    unsafe { asm!("dsb ishst", "tlbi aside1is, {}", "dsb ish", "isb", in(reg) a << 48) };
}

pub fn flush_all() {
    unsafe { asm!("dsb ishst", "tlbi vmalle1is", "dsb ish", "isb") };
}

pub fn kernel_root() -> usize {
    KERNEL_ROOT.load(Ordering::Relaxed)
}

/// Switch this CPU to our kernel tables (TTBR1) and final MAIR/TCR.
pub fn install(root: usize) {
    let tcr = FINAL_TCR.load(Ordering::Relaxed);
    let mair = FINAL_MAIR.load(Ordering::Relaxed);
    let empty = EMPTY_TTBR0.load(Ordering::Relaxed);
    unsafe {
        asm!(
            "dsb ish",
            "msr ttbr1_el1, {root}",
            "msr ttbr0_el1, {empty}",
            "msr tcr_el1, {tcr}",
            "isb",
            "tlbi vmalle1",
            "dsb ish",
            "isb",
            "msr mair_el1, {mair}",
            "isb",
            "tlbi vmalle1",
            "dsb ish",
            "isb",
            root = in(reg) root,
            empty = in(reg) empty,
            tcr = in(reg) tcr,
            mair = in(reg) mair,
        );
    }
}
