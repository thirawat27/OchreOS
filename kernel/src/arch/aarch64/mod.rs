//! AArch64 architecture support (EL1, QEMU virt / Raspberry Pi 4).

pub mod gic;
pub mod paging;
pub mod platform;
pub mod uart;

use core::arch::{asm, global_asm};
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::hal::{self, Context, Cpu, Ipi, IrqController, Mmu, Platform, Timer};
use crate::percpu;

pub struct Arch;

pub const NAME: &str = "aarch64";
pub const ABI_ARCH: u32 = 2;

static PERCPU_READY: AtomicBool = AtomicBool::new(false);
static TIMER_FREQ: AtomicU64 = AtomicU64::new(0);
static TIMER_BASE: AtomicU64 = AtomicU64::new(0);
static TICK_INTERVAL: AtomicU64 = AtomicU64::new(0);
static PAN: AtomicBool = AtomicBool::new(false);
static PSCI_HVC: AtomicBool = AtomicBool::new(true);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct TrapFrame {
    pub x: [u64; 31],
    pub sp_el0: u64,
    pub elr: u64,
    pub spsr: u64,
    pub esr: u64,
    pub far: u64,
}

impl TrapFrame {
    pub fn from_user(&self) -> bool {
        self.spsr & 0xf == 0
    }
    pub fn pc(&self) -> usize {
        self.elr as usize
    }
    pub fn sp(&self) -> usize {
        self.sp_el0 as usize
    }
    pub fn set_return(&mut self, v: usize) {
        self.x[0] = v as u64;
    }
    /// Set the user stack pointer exactly.
    pub fn set_sp(&mut self, sp: usize) {
        self.sp_el0 = sp as u64;
    }
    pub fn syscall_args(&self) -> (usize, [usize; 6]) {
        (self.x[8] as usize, [self.x[0] as usize, self.x[1] as usize, self.x[2] as usize, self.x[3] as usize, self.x[4] as usize, self.x[5] as usize])
    }
}

#[repr(C)]
#[derive(Default, Debug)]
pub struct KContext {
    pub sp: usize,
}

// ---- boot entry and vectors ------------------------------------------------------

#[repr(C, align(16))]
pub struct BootStack(pub [u8; 256 * 1024]);
#[unsafe(no_mangle)]
pub static mut BOOT_STACK: BootStack = BootStack([0; 256 * 1024]);

global_asm!(
    ".section .text.boot",
    ".global kernel_entry",
    "kernel_entry:",
    "    msr spsel, #1",
    "    adrp x0, BOOT_STACK",
    "    add x0, x0, :lo12:BOOT_STACK",
    "    mov x1, #0x40000",
    "    add x0, x0, x1",
    "    mov sp, x0",
    "    mov x29, #0",
    "    mov x30, #0",
    "    bl kmain",
    "1:  wfi",
    "    b 1b",
    "",
    // AP entry from Limine: switch to SP_EL1 keeping the current stack.
    ".global ap_entry_asm",
    "ap_entry_asm:",
    "    mov x9, sp",
    "    msr spsel, #1",
    "    mov sp, x9",
    "    mov x29, #0",
    "    b ap_entry",
    "",
    ".text",
    ".macro SAVE kind",
    "    sub sp, sp, #288",
    "    stp x0, x1, [sp, #0]",
    "    stp x2, x3, [sp, #16]",
    "    stp x4, x5, [sp, #32]",
    "    stp x6, x7, [sp, #48]",
    "    stp x8, x9, [sp, #64]",
    "    stp x10, x11, [sp, #80]",
    "    stp x12, x13, [sp, #96]",
    "    stp x14, x15, [sp, #112]",
    "    stp x16, x17, [sp, #128]",
    "    stp x18, x19, [sp, #144]",
    "    stp x20, x21, [sp, #160]",
    "    stp x22, x23, [sp, #176]",
    "    stp x24, x25, [sp, #192]",
    "    stp x26, x27, [sp, #208]",
    "    stp x28, x29, [sp, #224]",
    "    mrs x21, sp_el0",
    "    stp x30, x21, [sp, #240]",
    "    mrs x22, elr_el1",
    "    mrs x23, spsr_el1",
    "    stp x22, x23, [sp, #256]",
    "    mov x0, sp",
    "    mov x1, #\\kind",
    "    bl aarch64_trap",
    "    b trap_return",
    ".endm",
    "",
    ".balign 2048",
    ".global exception_vectors",
    "exception_vectors:",
    // current EL, SP0
    ".balign 0x80", "SAVE 0",
    ".balign 0x80", "SAVE 0",
    ".balign 0x80", "SAVE 0",
    ".balign 0x80", "SAVE 0",
    // current EL, SPx
    ".balign 0x80", "SAVE 1",
    ".balign 0x80", "SAVE 2",
    ".balign 0x80", "SAVE 3",
    ".balign 0x80", "SAVE 4",
    // lower EL, AArch64
    ".balign 0x80", "SAVE 5",
    ".balign 0x80", "SAVE 6",
    ".balign 0x80", "SAVE 7",
    ".balign 0x80", "SAVE 8",
    // lower EL, AArch32
    ".balign 0x80", "SAVE 0",
    ".balign 0x80", "SAVE 0",
    ".balign 0x80", "SAVE 0",
    ".balign 0x80", "SAVE 0",
    "",
    ".global trap_return",
    "trap_return:",
    "    ldp x22, x23, [sp, #256]",
    "    msr elr_el1, x22",
    "    msr spsr_el1, x23",
    "    ldp x30, x21, [sp, #240]",
    "    msr sp_el0, x21",
    "    ldp x0, x1, [sp, #0]",
    "    ldp x2, x3, [sp, #16]",
    "    ldp x4, x5, [sp, #32]",
    "    ldp x6, x7, [sp, #48]",
    "    ldp x8, x9, [sp, #64]",
    "    ldp x10, x11, [sp, #80]",
    "    ldp x12, x13, [sp, #96]",
    "    ldp x14, x15, [sp, #112]",
    "    ldp x16, x17, [sp, #128]",
    "    ldp x18, x19, [sp, #144]",
    "    ldp x20, x21, [sp, #160]",
    "    ldp x22, x23, [sp, #176]",
    "    ldp x24, x25, [sp, #192]",
    "    ldp x26, x27, [sp, #208]",
    "    ldp x28, x29, [sp, #224]",
    "    add sp, sp, #288",
    "    eret",
    "",
    ".global trap_return_to",
    "trap_return_to:",
    "    mov sp, x0",
    "    b trap_return",
    "",
    // ctx_switch(old: *mut KContext, new: *const KContext)
    ".global ctx_switch",
    "ctx_switch:",
    "    sub sp, sp, #112",
    "    stp x19, x20, [sp, #0]",
    "    stp x21, x22, [sp, #16]",
    "    stp x23, x24, [sp, #32]",
    "    stp x25, x26, [sp, #48]",
    "    stp x27, x28, [sp, #64]",
    "    stp x29, x30, [sp, #80]",
    "    mov x2, sp",
    "    str x2, [x0]",
    "    ldr x2, [x1]",
    "    mov sp, x2",
    "    ldp x19, x20, [sp, #0]",
    "    ldp x21, x22, [sp, #16]",
    "    ldp x23, x24, [sp, #32]",
    "    ldp x25, x26, [sp, #48]",
    "    ldp x27, x28, [sp, #64]",
    "    ldp x29, x30, [sp, #80]",
    "    add sp, sp, #112",
    "    ret",
    "",
    ".global ctx_trampoline",
    "ctx_trampoline:",
    "    mov x0, x20",
    "    blr x19",
    "    brk #0",
    "",
    ".arch_extension fp",
    ".arch_extension simd",
    ".global fpu_save_area",
    "fpu_save_area:",
    "    stp q0, q1, [x0, #0]",
    "    stp q2, q3, [x0, #32]",
    "    stp q4, q5, [x0, #64]",
    "    stp q6, q7, [x0, #96]",
    "    stp q8, q9, [x0, #128]",
    "    stp q10, q11, [x0, #160]",
    "    stp q12, q13, [x0, #192]",
    "    stp q14, q15, [x0, #224]",
    "    stp q16, q17, [x0, #256]",
    "    stp q18, q19, [x0, #288]",
    "    stp q20, q21, [x0, #320]",
    "    stp q22, q23, [x0, #352]",
    "    stp q24, q25, [x0, #384]",
    "    stp q26, q27, [x0, #416]",
    "    stp q28, q29, [x0, #448]",
    "    stp q30, q31, [x0, #480]",
    "    mrs x1, fpcr",
    "    mrs x2, fpsr",
    "    str x1, [x0, #512]",
    "    str x2, [x0, #520]",
    "    ret",
    ".global fpu_restore_area",
    "fpu_restore_area:",
    "    ldp q0, q1, [x0, #0]",
    "    ldp q2, q3, [x0, #32]",
    "    ldp q4, q5, [x0, #64]",
    "    ldp q6, q7, [x0, #96]",
    "    ldp q8, q9, [x0, #128]",
    "    ldp q10, q11, [x0, #160]",
    "    ldp q12, q13, [x0, #192]",
    "    ldp q14, q15, [x0, #224]",
    "    ldp q16, q17, [x0, #256]",
    "    ldp q18, q19, [x0, #288]",
    "    ldp q20, q21, [x0, #320]",
    "    ldp q22, q23, [x0, #352]",
    "    ldp q24, q25, [x0, #384]",
    "    ldp q26, q27, [x0, #416]",
    "    ldp q28, q29, [x0, #448]",
    "    ldp q30, q31, [x0, #480]",
    "    ldr x1, [x0, #512]",
    "    ldr x2, [x0, #520]",
    "    msr fpcr, x1",
    "    msr fpsr, x2",
    "    ret",
);

unsafe extern "C" {
    static exception_vectors: u8;
    fn trap_return_to(f: *const TrapFrame) -> !;
    fn ctx_switch(old: *mut KContext, new: *const KContext);
    fn ctx_trampoline();
    fn fpu_save_area(p: *mut u8);
    fn fpu_restore_area(p: *const u8);
}

// ---- HAL ------------------------------------------------------------------------------

impl Cpu for Arch {
    #[inline(always)]
    fn id() -> usize {
        if !PERCPU_READY.load(Ordering::Relaxed) {
            return 0;
        }
        let p: usize;
        unsafe { asm!("mrs {}, tpidr_el1", out(reg) p, options(nomem, nostack, preserves_flags)) };
        unsafe { *((p + 24) as *const usize) }
    }
    #[inline(always)]
    fn irq_enable() {
        unsafe { asm!("msr daifclr, #2", options(nomem, nostack)) };
    }
    #[inline(always)]
    fn irq_disable() {
        unsafe { asm!("msr daifset, #2", options(nomem, nostack)) };
    }
    #[inline(always)]
    fn irqs_enabled() -> bool {
        let d: u64;
        unsafe { asm!("mrs {}, daif", out(reg) d, options(nomem, nostack, preserves_flags)) };
        d & (1 << 7) == 0
    }
    #[inline(always)]
    fn wait_for_interrupt() {
        unsafe { asm!("msr daifclr, #2", "wfi", options(nomem, nostack)) };
    }
    fn timestamp() -> u64 {
        let v: u64;
        unsafe { asm!("mrs {}, cntvct_el0", out(reg) v) };
        v
    }
}

impl Mmu for Arch {
    const SHARED_KERNEL_ROOT: bool = false;
    fn pte_table(pa: usize, user: bool) -> u64 {
        paging::pte_table(pa, user)
    }
    fn pte_leaf(pa: usize, flags: usize, level: usize) -> u64 {
        paging::pte_leaf(pa, flags, level)
    }
    fn pte_valid(e: u64) -> bool {
        paging::pte_valid(e)
    }
    fn pte_is_leaf(e: u64, level: usize) -> bool {
        paging::pte_is_leaf(e, level)
    }
    fn pte_addr(e: u64) -> usize {
        paging::pte_addr(e)
    }
    fn pte_flags(e: u64) -> usize {
        paging::pte_flags(e)
    }
    fn activate_user(root: usize, asid: u16) {
        paging::activate(root, asid)
    }
    fn kernel_root() -> usize {
        paging::kernel_root()
    }
    fn flush_page(va: usize) {
        paging::flush_page(va)
    }
    fn flush_user_asid(asid: u16) {
        paging::flush_asid(asid)
    }
    fn flush_all() {
        paging::flush_all()
    }
}

impl Timer for Arch {
    fn now_ns() -> u64 {
        let f = TIMER_FREQ.load(Ordering::Relaxed);
        if f == 0 {
            return 0;
        }
        let t = Arch::timestamp().wrapping_sub(TIMER_BASE.load(Ordering::Relaxed));
        ((t as u128 * 1_000_000_000) / f as u128) as u64
    }
    fn start_tick(hz: u32) {
        let f = TIMER_FREQ.load(Ordering::Relaxed);
        let iv = f / hz as u64;
        TICK_INTERVAL.store(iv, Ordering::Relaxed);
        unsafe {
            asm!("msr cntv_tval_el0, {}", in(reg) iv);
            asm!("msr cntv_ctl_el0, {}", in(reg) 1u64);
        }
    }
}

impl IrqController for Arch {
    fn enable_irq(irq: u32, level: bool) {
        gic::enable_spi(irq, level)
    }
    fn send_ipi(cpu: usize, kind: Ipi) {
        let m = percpu::get(cpu).hw_id.load(Ordering::Relaxed);
        gic::send_sgi(sgi(kind), Some(m));
    }
    fn send_ipi_all_others(kind: Ipi) {
        gic::send_sgi(sgi(kind), None);
    }
}

fn sgi(k: Ipi) -> u32 {
    match k {
        Ipi::Reschedule => gic::SGI_RESCHED,
        Ipi::TlbShootdown => gic::SGI_TLB,
        Ipi::Halt => gic::SGI_HALT,
    }
}

impl Context for Arch {
    fn new_kernel(stack_top: usize, entry: extern "C" fn(usize) -> !, arg: usize) -> KContext {
        let top = stack_top & !0xf;
        let sp = top - 112;
        unsafe {
            let p = sp as *mut usize;
            core::ptr::write_bytes(p, 0, 14);
            *p.add(0) = entry as *const () as usize; // x19
            *p.add(1) = arg; // x20
            *p.add(11) = ctx_trampoline as *const () as usize; // x30
        }
        KContext { sp }
    }
    fn new_user_frame(entry: usize, sp: usize, a0: usize, a1: usize) -> TrapFrame {
        let mut f = TrapFrame { elr: entry as u64, sp_el0: sp as u64, spsr: 0, ..Default::default() };
        f.x[0] = a0 as u64;
        f.x[1] = a1 as u64;
        f
    }
    unsafe fn switch(old: *mut KContext, new: *const KContext) {
        unsafe { ctx_switch(old, new) }
    }
    unsafe fn fpu_save(area: *mut u8) {
        unsafe { fpu_save_area(area) }
    }
    unsafe fn fpu_restore(area: *const u8) {
        unsafe { fpu_restore_area(area) }
    }
    fn fpu_init(area: *mut u8) {
        unsafe { core::ptr::write_bytes(area, 0, 528) };
    }
    fn set_kernel_stack(_top: usize) {}
}

impl Platform for Arch {
    fn serial_write(b: &[u8]) {
        uart::write(b)
    }
    fn serial_read() -> Option<u8> {
        uart::read()
    }
    fn shutdown() -> ! {
        psci(0x8400_0008);
        hal::halt_forever()
    }
    fn reboot() -> ! {
        psci(0x8400_0009);
        hal::halt_forever()
    }
    fn name() -> &'static str {
        platform::get().map(|p| p.name).unwrap_or("ARM64")
    }
}

fn psci(func: u64) {
    unsafe {
        if PSCI_HVC.load(Ordering::Relaxed) {
            asm!("hvc #0", inout("x0") func => _, in("x1") 0u64, in("x2") 0u64, in("x3") 0u64);
        } else {
            asm!("smc #0", inout("x0") func => _, in("x1") 0u64, in("x2") 0u64, in("x3") 0u64);
        }
    }
}

pub unsafe fn enter_user(frame: *const TrapFrame) -> ! {
    unsafe { trap_return_to(frame) }
}

pub unsafe fn switch_stack(top: usize, f: extern "C" fn(usize) -> !, arg: usize) -> ! {
    unsafe {
        asm!(
            "mov sp, {top}",
            "mov x29, #0",
            "blr {f}",
            "brk #0",
            top = in(reg) top,
            f = in(reg) f,
            in("x0") arg,
            options(noreturn)
        )
    }
}

// ---- bring-up -------------------------------------------------------------------------

fn init_cpu_regs(cpu: usize) {
    unsafe {
        let p = percpu::ptr(cpu) as u64;
        asm!("msr tpidr_el1, {}", in(reg) p);
        // FP/SIMD access for EL0 and EL1
        let mut cpacr: u64;
        asm!("mrs {}, cpacr_el1", out(reg) cpacr);
        cpacr |= 3 << 20;
        asm!("msr cpacr_el1, {}", "isb", in(reg) cpacr);
        asm!("msr vbar_el1, {}", "isb", in(reg) &exception_vectors as *const u8 as u64);
        // SCTLR: WXN (writable implies never-execute), keep the rest.
        let mut sctlr: u64;
        asm!("mrs {}, sctlr_el1", out(reg) sctlr);
        sctlr |= 1 << 19; // WXN
        // Let EL0 read CTR_EL0 and use DC ZVA / cache maintenance by VA, as
        // Linux does (libc string routines and JITs rely on it).
        sctlr |= (1 << 15) | (1 << 14) | (1 << 26); // UCT, DZE, UCI
        sctlr &= !(1 << 23); // SPAN = 0: set PAN on exception entry
        asm!("msr sctlr_el1, {}", "isb", in(reg) sctlr);
        // PAN (ARMv8.1)
        let mmfr1: u64;
        asm!("mrs {}, id_aa64mmfr1_el1", out(reg) mmfr1);
        if (mmfr1 >> 20) & 0xf != 0 {
            asm!("msr S3_0_C4_C2_3, {}", "isb", in(reg) 1u64 << 22); // PAN register
            PAN.store(true, Ordering::Relaxed);
        }
        let mpidr: u64;
        asm!("mrs {}, mpidr_el1", out(reg) mpidr);
        percpu::get(cpu).hw_id.store(mpidr & 0xff_00ff_ffff, Ordering::Relaxed);
    }
    PERCPU_READY.store(true, Ordering::Relaxed);
}

pub fn early_init() {
    init_cpu_regs(0);
}

pub fn prepare_kernel_root(_root: usize) {
    paging::choose_attrs();
    let empty = crate::mm::frame::alloc_zeroed().expect("oom");
    paging::EMPTY_TTBR0.store(empty, Ordering::Relaxed);
}

pub fn install_kernel_root(root: usize) {
    paging::KERNEL_ROOT.store(root, Ordering::Relaxed);
    paging::install(root);
}

/// Discover the board (device tree and/or ACPI) and bring up the console UART
/// once our page tables are live. QEMU's UART address (0x0900_0000) is only
/// used on QEMU: on the Raspberry Pi 4 it is ordinary RAM.
pub fn post_mm_init(b: &crate::boot::BootInfo) {
    let p = platform::detect(b);
    match p.uart {
        Some((pa, platform::UartKind::Pl011)) => uart::init(crate::mm::kvm::map_mmio(pa as usize, 0x1000)),
        Some((pa, platform::UartKind::MiniUart)) => uart::init_mini(crate::mm::kvm::map_mmio(pa as usize, 0x100)),
        None => return,
    }
    // Replay what was logged before the console existed (ACPI/DTB discovery).
    let mut buf = alloc::vec![0u8; 4096];
    let n = crate::log::read(&mut buf);
    let mut lines = buf[..n].split(|&c| c == b'\n').peekable();
    while let Some(l) = lines.next() {
        if lines.peek().is_some() {
            uart::write(l);
            uart::write(b"\r\n");
        }
    }
}

pub fn security_features() -> &'static str {
    if PAN.load(Ordering::Relaxed) { "W^X (WXN), PXN/UXN, PAN" } else { "W^X (WXN), PXN/UXN (no PAN on this CPU)" }
}

pub fn init_bsp() {
    let p = platform::get().expect("platform not detected");
    platform::log_summary(p);
    PSCI_HVC.store(p.psci_hvc, Ordering::Relaxed);
    let g = p.gic;
    gic::set_timer_irq(p.timer_irq);
    gic::init(g.dist, g.redist, g.cpu, g.version);
    gic::init_cpu();
    let mut f: u64;
    unsafe { asm!("mrs {}, cntfrq_el0", out(reg) f) };
    if f == 0 {
        // Some firmware forgets CNTFRQ_EL0; the DT timer node may know it
        // (the BCM2711 crystal is 54 MHz).
        f = if p.timer_freq != 0 { p.timer_freq as u64 } else if p.board == platform::Board::RaspberryPi4 { 54_000_000 } else { 62_500_000 };
        klog!("timer: CNTFRQ_EL0 is 0, assuming {} Hz", f);
    }
    TIMER_BASE.store(Arch::timestamp(), Ordering::Relaxed);
    TIMER_FREQ.store(f, Ordering::Relaxed);
    crate::time::set_ready();
    if g.version >= 3 {
        klog!("gic: v{} dist {:#x} redist {:#x}, timer {} MHz", g.version, g.dist, g.redist, f / 1_000_000);
    } else {
        klog!("gic: v{} dist {:#x} cpu {:#x}, timer {} MHz", g.version, g.dist, g.cpu, f / 1_000_000);
    }
}

pub fn route_isa_irq(_irq: u8, _vector: u8) {}

pub fn start_aps() {
    let Some(mp) = crate::boot::limine::MP.response() else {
        return;
    };
    let mut idx = 1;
    for cpu in mp.cpus() {
        if cpu.mpidr == mp.bsp_mpidr {
            continue;
        }
        if idx >= percpu::MAX_CPUS {
            break;
        }
        cpu.start(unsafe { core::mem::transmute::<unsafe extern "C" fn(), crate::boot::limine::GotoAddress>(ap_entry_asm) }, idx as u64);
        idx += 1;
    }
    percpu::set_count(idx);
}

unsafe extern "C" {
    fn ap_entry_asm();
}

#[unsafe(no_mangle)]
unsafe extern "C" fn ap_entry(info: *const crate::boot::limine::MpInfo) -> ! {
    let idx = unsafe { (*info).extra_argument.load(Ordering::SeqCst) } as usize;
    paging::install(paging::kernel_root());
    init_cpu_regs(idx);
    gic::init_cpu();
    crate::smp::ap_main(idx)
}

pub fn tlb_shootdown_user(_asid: u16) {
    // TLBI ... IS instructions are broadcast in the inner shareable domain.
}

pub fn tlb_shootdown_kernel() {}

/// A hardware random number from RNDR (ARMv8.5-RNG), if implemented.
pub fn hw_random() -> Option<u64> {
    let isar0: u64;
    unsafe { core::arch::asm!("mrs {}, id_aa64isar0_el1", out(reg) isar0) };
    if (isar0 >> 60) & 0xf == 0 {
        return None;
    }
    for _ in 0..10 {
        let v: u64;
        let ok: u64;
        // RNDR is s3_3_c2_c4_0; it sets Z (and returns 0) on failure.
        unsafe { core::arch::asm!("mrs {v}, s3_3_c2_c4_0", "cset {ok}, ne", v = out(reg) v, ok = out(reg) ok) };
        if ok != 0 {
            return Some(v);
        }
    }
    None
}

/// Make code written through `kva` (a kernel alias) visible to instruction
/// fetch on all cores: clean the data cache to the point of unification,
/// then invalidate the instruction caches.
pub fn sync_icache(kva: usize, len: usize) {
    let ctr: u64;
    unsafe { core::arch::asm!("mrs {}, ctr_el0", out(reg) ctr) };
    let dline = 4usize << ((ctr >> 16) & 0xf);
    let mut a = kva & !(dline - 1);
    while a < kva + len {
        unsafe { core::arch::asm!("dc cvau, {}", in(reg) a) };
        a += dline;
    }
    unsafe { core::arch::asm!("dsb ish", "ic ialluis", "dsb ish", "isb") };
}

// ---- user thread pointer (TLS) -----------------------------------------------------

/// EL0 may write TPIDR_EL0 itself, so save it when a user thread is switched out.
#[inline]
pub fn user_tls_save() -> Option<usize> {
    let v: usize;
    unsafe { asm!("mrs {}, tpidr_el0", out(reg) v, options(nomem, nostack, preserves_flags)) };
    Some(v)
}

/// Install the user thread pointer of the thread about to run.
#[inline]
pub fn user_tls_load(v: usize) {
    unsafe { asm!("msr tpidr_el0, {}", in(reg) v, options(nomem, nostack, preserves_flags)) };
}

/// `AT_HWCAP` for Linux programs, derived from the ID registers (only
/// features the CPU really has, so programs never pick missing instructions).
pub fn linux_hwcap() -> usize {
    let pfr0: u64;
    let isar0: u64;
    unsafe {
        asm!("mrs {}, id_aa64pfr0_el1", out(reg) pfr0);
        asm!("mrs {}, id_aa64isar0_el1", out(reg) isar0);
    }
    let field = |v: u64, shift: u32| (v >> shift) & 0xf;
    let mut h = 0usize;
    if field(pfr0, 16) != 0xf {
        h |= 1 << 0; // FP
    }
    if field(pfr0, 20) != 0xf {
        h |= 1 << 1; // ASIMD
    }
    if field(isar0, 4) >= 1 {
        h |= 1 << 3; // AES
    }
    if field(isar0, 4) >= 2 {
        h |= 1 << 4; // PMULL
    }
    if field(isar0, 8) >= 1 {
        h |= 1 << 5; // SHA1
    }
    if field(isar0, 12) >= 1 {
        h |= 1 << 6; // SHA2
    }
    if field(isar0, 16) >= 1 {
        h |= 1 << 7; // CRC32
    }
    if field(isar0, 20) >= 2 {
        h |= 1 << 8; // ATOMICS (LSE)
    }
    h
}

/// Busy-wait hook (TLB maintenance is broadcast in hardware on ARM).
#[inline]
pub fn spin_hook() {}

// ---- traps ---------------------------------------------------------------------------

#[unsafe(no_mangle)]
extern "C" fn aarch64_trap(f: &mut TrapFrame, kind: u64) {
    match kind {
        1 | 5 => sync_exception(f, kind == 5),
        2 | 6 => irq(f),
        _ => {
            let esr: u64;
            unsafe { asm!("mrs {}, esr_el1", out(reg) esr) };
            f.esr = esr;
            crate::panic::kernel_fault("unexpected exception (FIQ/SError)", kind as usize, f);
        }
    }
    if f.from_user() {
        crate::proc::on_return_to_user();
    }
}

fn irq(f: &mut TrapFrame) {
    let cpu = percpu::this();
    cpu.irq_depth.fetch_add(1, Ordering::Relaxed);
    loop {
        let id = gic::ack();
        if id >= 1020 {
            break;
        }
        match id {
            id if id == gic::timer_irq() => {
                let iv = TICK_INTERVAL.load(Ordering::Relaxed);
                unsafe { asm!("msr cntv_tval_el0, {}", in(reg) iv) };
                gic::eoi(id);
                crate::sched::timer_tick();
            }
            gic::SGI_RESCHED => {
                gic::eoi(id);
                crate::sched::set_need_resched();
            }
            gic::SGI_TLB => {
                gic::eoi(id);
                paging::flush_all();
            }
            gic::SGI_HALT => {
                gic::eoi(id);
                hal::halt_forever();
            }
            _ => {
                crate::irq::dispatch(id);
                gic::eoi(id);
            }
        }
    }
    cpu.irq_depth.fetch_sub(1, Ordering::Relaxed);
    if f.spsr & (1 << 7) == 0 {
        crate::sched::preempt_point(f.from_user());
    }
}

fn sync_exception(f: &mut TrapFrame, from_user: bool) {
    let esr: u64;
    let far: u64;
    unsafe {
        asm!("mrs {}, esr_el1", out(reg) esr);
        asm!("mrs {}, far_el1", out(reg) far);
    }
    f.esr = esr;
    f.far = far;
    let ec = (esr >> 26) & 0x3f;
    if from_user {
        match ec {
            0x15 => {
                // SVC
                hal::irq_enable();
                let (num, args) = f.syscall_args();
                let r = crate::syscall::dispatch(num, args, f);
                f.set_return(r as usize);
                hal::irq_disable();
                crate::sched::preempt_point(true);
            }
            0x20 | 0x24 => {
                let fsc = esr & 0x3f;
                let write = ec == 0x24 && esr & (1 << 6) != 0;
                let exec = ec == 0x20;
                // translation faults (lazy allocation) at any level
                if (fsc & 0x3c) == 0x04 {
                    hal::irq_enable();
                    let ok = crate::proc::handle_page_fault(far as usize, write, exec);
                    hal::irq_disable();
                    if ok {
                        return;
                    }
                }
                let kind = if (fsc & 0x3c) == 0x0c { abi::fault::PROTECTION } else { abi::fault::PAGE_FAULT };
                crate::proc::user_fault(kind, far as usize, f.pc());
            }
            0x00 | 0x0e => crate::proc::user_fault(abi::fault::ILLEGAL_INSTRUCTION, 0, f.pc()),
            _ => crate::proc::user_fault(abi::fault::OTHER, far as usize, f.pc()),
        }
    } else {
        let what = match ec {
            0x25 => "data abort",
            0x21 => "instruction abort",
            0x00 => "undefined instruction",
            0x3c => "breakpoint",
            0x22 => "PC alignment fault",
            0x26 => "SP alignment fault",
            _ => "synchronous exception",
        };
        crate::panic::kernel_fault(what, far as usize, f);
    }
}

pub fn dump_frame(f: &TrapFrame) {
    kprintln!("  ELR {:#018x}  SPSR {:#x}  ESR {:#x} (EC {:#x})  FAR {:#018x}", f.elr, f.spsr, f.esr, f.esr >> 26, f.far);
    for i in (0..31).step_by(4) {
        let mut s = alloc::string::String::new();
        for j in i..(i + 4).min(31) {
            s.push_str(&alloc::format!("x{:<2} {:#018x}  ", j, f.x[j]));
        }
        kprintln!("  {}", s);
    }
    kprintln!("  SP_EL0 {:#018x}", f.sp_el0);
}

pub fn backtrace(mut fp: usize, mut f: impl FnMut(usize)) {
    for _ in 0..16 {
        if fp < 0xffff_0000_0000_0000 || fp % 8 != 0 {
            break;
        }
        let ret = unsafe { *((fp + 8) as *const usize) };
        if ret == 0 {
            break;
        }
        f(ret);
        fp = unsafe { *(fp as *const usize) };
    }
}

pub fn current_fp() -> usize {
    let fp: usize;
    unsafe { asm!("mov {}, x29", out(reg) fp) };
    fp
}

pub fn frame_fp(f: &TrapFrame) -> usize {
    f.x[29] as usize
}

pub fn shutdown() -> ! {
    <Arch as Platform>::shutdown()
}
