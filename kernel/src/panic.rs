//! Kernel panic handling: blue screen, register dump, backtrace, halt all CPUs.

use core::panic::PanicInfo;
use core::sync::atomic::{AtomicBool, Ordering};

use crate::hal::{self, Ipi, IrqController, TrapFrame};

static PANICKING: AtomicBool = AtomicBool::new(false);

fn begin() {
    hal::irq_disable();
    if PANICKING.swap(true, Ordering::SeqCst) {
        // Nested panic (or another CPU panicking): just stop.
        hal::halt_forever();
    }
    if crate::percpu::online_count() > 1 {
        <crate::hal::Arch as IrqController>::send_ipi_all_others(Ipi::Halt);
    }
    unsafe { crate::log::force_unlock() };
    crate::wm::panic_takeover();
    crate::log::CONSOLE_ECHO.store(true, Ordering::Relaxed);
    crate::console::panic_screen();
    kprintln!("*** OCHRE KERNEL PANIC on CPU {} ***", hal::cpu_id());
    if let Some(t) = crate::sched::current() {
        kprintln!("thread '{}' (tid {})", t.name, t.tid);
    }
}

fn backtrace(fp: usize) {
    kprintln!("Backtrace:");
    crate::arch::backtrace(fp, |ret| kprintln!("  {:#018x}", ret));
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    begin();
    kprintln!("{}", info.message());
    if let Some(l) = info.location() {
        kprintln!("at {}:{}", l.file(), l.line());
    }
    backtrace(crate::arch::current_fp());
    kprintln!("\nThe system has been halted. Use `cargo gom debug` to attach GDB.");
    hal::halt_forever()
}

/// Unhandled CPU exception in kernel mode.
pub fn kernel_fault(what: &str, info: usize, f: &TrapFrame) -> ! {
    begin();
    kprintln!("{} (info {:#x})", what, info);
    crate::arch::dump_frame(f);
    backtrace(crate::arch::frame_fp(f));
    kprintln!("\nThe system has been halted.");
    hal::halt_forever()
}
