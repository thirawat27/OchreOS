//! Hardware abstraction layer.
//!
//! Everything architecture specific lives in `arch/<arch>/` and implements the
//! traits below on the zero-sized type `arch::Arch`. The rest of the kernel
//! only talks to the hardware through this module.

pub use crate::arch::Arch;
pub use crate::arch::{KContext, TrapFrame};

/// Basic CPU control.
pub trait Cpu {
    /// Index of the current CPU (0 = bootstrap processor).
    fn id() -> usize;
    fn irq_enable();
    fn irq_disable();
    fn irqs_enabled() -> bool;
    /// Wait for the next interrupt (interrupts must be enabled to wake up).
    fn wait_for_interrupt();
    /// Monotonic cycle-ish counter used for short delays/profiling.
    fn timestamp() -> u64;
}

/// Page table entry encoding and address-space switching.
///
/// The walker in `mm::paging` is generic: both supported architectures use
/// 4-level, 512-entry, 4 KiB-granule tables with 48-bit virtual addresses.
pub trait Mmu {
    /// Whether user page tables also contain the kernel half (x86) or the
    /// kernel uses a separate root register (AArch64 TTBR1).
    const SHARED_KERNEL_ROOT: bool;
    fn pte_table(pa: usize, user: bool) -> u64;
    /// Leaf entry. `level` is 1 (1 GiB), 2 (2 MiB) or 3 (4 KiB).
    fn pte_leaf(pa: usize, flags: usize, level: usize) -> u64;
    fn pte_valid(e: u64) -> bool;
    fn pte_is_leaf(e: u64, level: usize) -> bool;
    fn pte_addr(e: u64) -> usize;
    fn pte_flags(e: u64) -> usize;
    /// Install `root` as the user address space with the given ASID.
    fn activate_user(root: usize, asid: u16);
    fn kernel_root() -> usize;
    fn flush_page(va: usize);
    fn flush_user_asid(asid: u16);
    fn flush_all();
}

/// Per-CPU periodic timer and monotonic clock.
pub trait Timer {
    fn now_ns() -> u64;
    /// Start the periodic scheduler tick on this CPU.
    fn start_tick(hz: u32);
}

/// Interrupt controller.
pub trait IrqController {
    fn enable_irq(irq: u32, level_triggered: bool);
    fn send_ipi(cpu: usize, kind: Ipi);
    fn send_ipi_all_others(kind: Ipi);
}

/// Task context switching and user mode entry.
pub trait Context {
    /// Prepare a context that starts executing `entry(arg)` on `stack_top`.
    fn new_kernel(stack_top: usize, entry: extern "C" fn(usize) -> !, arg: usize) -> KContext;
    /// Build the trap frame for a fresh user thread.
    fn new_user_frame(entry: usize, sp: usize, arg0: usize, arg1: usize) -> TrapFrame;
    /// Save the current context into `old` and resume `new`.
    unsafe fn switch(old: *mut KContext, new: *const KContext);
    /// Save / restore the user FPU/SIMD state (512+ bytes, 64-byte aligned).
    unsafe fn fpu_save(area: *mut u8);
    unsafe fn fpu_restore(area: *const u8);
    fn fpu_init(area: *mut u8);
    /// Kernel stack pointer used when entering the kernel from user mode on this CPU.
    fn set_kernel_stack(top: usize);
}

/// Board / platform services.
pub trait Platform {
    fn serial_write(bytes: &[u8]);
    fn serial_read() -> Option<u8>;
    fn shutdown() -> !;
    fn reboot() -> !;
    fn name() -> &'static str;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ipi {
    Reschedule,
    TlbShootdown,
    Halt,
}

// ---- convenience wrappers ------------------------------------------------

#[inline(always)]
pub fn cpu_id() -> usize {
    <Arch as Cpu>::id()
}

#[inline(always)]
pub fn irq_save() -> bool {
    let was = <Arch as Cpu>::irqs_enabled();
    if was {
        <Arch as Cpu>::irq_disable();
    }
    was
}

#[inline(always)]
pub fn irq_restore(was: bool) {
    if was {
        <Arch as Cpu>::irq_enable();
    }
}

#[inline(always)]
pub fn irq_enable() {
    <Arch as Cpu>::irq_enable()
}

#[inline(always)]
pub fn irq_disable() {
    <Arch as Cpu>::irq_disable()
}

#[inline(always)]
pub fn irqs_enabled() -> bool {
    <Arch as Cpu>::irqs_enabled()
}

#[inline(always)]
pub fn wait_for_interrupt() {
    <Arch as Cpu>::wait_for_interrupt()
}

pub fn halt_forever() -> ! {
    loop {
        irq_disable();
        <Arch as Cpu>::wait_for_interrupt();
    }
}

#[inline(always)]
pub fn now_ns() -> u64 {
    <Arch as Timer>::now_ns()
}

pub fn now_ms() -> u64 {
    now_ns() / 1_000_000
}

pub fn serial_write(b: &[u8]) {
    <Arch as Platform>::serial_write(b)
}

pub fn send_ipi(cpu: usize, k: Ipi) {
    <Arch as IrqController>::send_ipi(cpu, k)
}

/// Busy-wait for `us` microseconds.
pub fn udelay(us: u64) {
    let end = now_ns() + us * 1000;
    while now_ns() < end {
        core::hint::spin_loop();
    }
}
