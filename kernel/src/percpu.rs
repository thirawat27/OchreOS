//! Per-CPU data. The architecture keeps a pointer to the current CPU's
//! [`PerCpu`] in GS base (x86_64) or TPIDR_EL1 (AArch64).

use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

pub const MAX_CPUS: usize = 64;

/// Layout is relied upon by assembly: keep the first four fields in place.
#[repr(C)]
pub struct PerCpu {
    /// 0: pointer to this structure
    pub self_ptr: usize,
    /// 8: kernel stack top for the running thread (syscall entry)
    pub kernel_sp: AtomicUsize,
    /// 16: scratch for the user stack pointer during syscall entry
    pub user_sp: AtomicUsize,
    /// 24: logical CPU index
    pub id: usize,
    /// Hardware id (LAPIC id / MPIDR affinity)
    pub hw_id: AtomicU64,
    pub online: AtomicBool,
    /// Timer ticks handled on this CPU.
    pub ticks: AtomicU64,
    /// Nanoseconds spent in the idle thread / elsewhere.
    pub idle_ns: AtomicU64,
    pub busy_ns: AtomicU64,
    /// Nonzero while handling an interrupt.
    pub irq_depth: AtomicUsize,
}

impl PerCpu {
    const fn new(id: usize) -> PerCpu {
        PerCpu {
            self_ptr: 0,
            kernel_sp: AtomicUsize::new(0),
            user_sp: AtomicUsize::new(0),
            id,
            hw_id: AtomicU64::new(0),
            online: AtomicBool::new(false),
            ticks: AtomicU64::new(0),
            idle_ns: AtomicU64::new(0),
            busy_ns: AtomicU64::new(0),
            irq_depth: AtomicUsize::new(0),
        }
    }
}

static mut PERCPU: [PerCpu; MAX_CPUS] = {
    let mut a = [const { PerCpu::new(0) }; MAX_CPUS];
    let mut i = 0;
    while i < MAX_CPUS {
        a[i].id = i;
        i += 1;
    }
    a
};

static NCPU: AtomicUsize = AtomicUsize::new(1);

/// Raw pointer to CPU `i`'s block (fills in `self_ptr`).
pub fn ptr(i: usize) -> *mut PerCpu {
    unsafe {
        let p = &raw mut PERCPU[i];
        (*p).self_ptr = p as usize;
        p
    }
}

pub fn get(i: usize) -> &'static PerCpu {
    unsafe { &*(&raw const PERCPU[i]) }
}

pub fn this() -> &'static PerCpu {
    get(crate::hal::cpu_id())
}

pub fn set_count(n: usize) {
    NCPU.store(n, Ordering::Relaxed);
}

pub fn count() -> usize {
    NCPU.load(Ordering::Relaxed)
}

pub fn online_count() -> usize {
    (0..count()).filter(|&i| get(i).online.load(Ordering::Relaxed)).count()
}
