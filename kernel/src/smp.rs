//! Bring-up of the other CPU cores.

use core::sync::atomic::{AtomicUsize, Ordering};

use crate::percpu;

static STARTED: AtomicUsize = AtomicUsize::new(1);

/// Start all application processors and wait for them to come online, unless
/// the command line asks for a single CPU (`nosmp`, the safe-mode boot entry).
pub fn start(cmdline: &str) {
    if cmdline.split_whitespace().any(|w| w == "nosmp") {
        klog!("smp: disabled by 'nosmp', using 1 CPU");
        return;
    }
    crate::arch::start_aps();
    let n = percpu::count();
    let deadline = crate::hal::now_ns() + 2_000_000_000;
    while STARTED.load(Ordering::Acquire) < n && crate::hal::now_ns() < deadline {
        core::hint::spin_loop();
    }
    klog!("smp: {} of {} CPUs online", STARTED.load(Ordering::Acquire), n);
}

/// Entry point of an application processor after arch setup.
pub fn ap_main(cpu: usize) -> ! {
    STARTED.fetch_add(1, Ordering::AcqRel);
    // Wait until the BSP has started scheduling.
    while !crate::sched::is_ready() {
        core::hint::spin_loop();
    }
    // Switch to a proper kernel stack (the Limine AP stack lives in
    // bootloader-reclaimable memory).
    let stack = crate::mm::kvm::alloc_stack(64 * 1024).expect("AP stack");
    let top = stack.top();
    core::mem::forget(stack);
    unsafe { crate::arch::switch_stack(top, ap_idle, cpu) }
}

extern "C" fn ap_idle(cpu: usize) -> ! {
    crate::sched::run_cpu(cpu)
}
