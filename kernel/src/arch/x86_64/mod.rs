//! x86_64 architecture support.

pub mod apic;
pub mod context;
pub mod gdt;
pub mod idt;
pub mod paging;
pub mod port;
pub mod serial;

use core::arch::{asm, global_asm};
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

pub use context::KContext;
pub use idt::TrapFrame;

use crate::hal::{self, Context, Cpu, Ipi, IrqController, Mmu, Platform, Timer};
use crate::percpu;
use port::*;

pub struct Arch;

pub const NAME: &str = "x86_64";
pub const ABI_ARCH: u32 = 1;

static SMAP: AtomicBool = AtomicBool::new(false);
static SMEP: AtomicBool = AtomicBool::new(false);
static PERCPU_READY: AtomicBool = AtomicBool::new(false);

// ---- boot entry -------------------------------------------------------------

#[repr(C, align(16))]
pub struct BootStack(pub [u8; 256 * 1024]);
#[unsafe(no_mangle)]
pub static mut BOOT_STACK: BootStack = BootStack([0; 256 * 1024]);

global_asm!(
    ".section .text.boot",
    ".global kernel_entry",
    "kernel_entry:",
    "    lea rsp, [rip + BOOT_STACK + {size}]",
    "    xor ebp, ebp",
    "    call kmain",
    "    ud2",
    ".text",
    size = const 256 * 1024,
);

// ---- HAL implementations -------------------------------------------------------

impl Cpu for Arch {
    #[inline(always)]
    fn id() -> usize {
        if !PERCPU_READY.load(Ordering::Relaxed) {
            return 0;
        }
        let id: usize;
        unsafe { asm!("mov {}, gs:[24]", out(reg) id, options(nostack, preserves_flags, readonly)) };
        id
    }
    #[inline(always)]
    fn irq_enable() {
        unsafe { asm!("sti", options(nomem, nostack)) };
    }
    #[inline(always)]
    fn irq_disable() {
        unsafe { asm!("cli", options(nomem, nostack)) };
    }
    #[inline(always)]
    fn irqs_enabled() -> bool {
        let f: u64;
        unsafe { asm!("pushfq; pop {}", out(reg) f, options(nomem, preserves_flags)) };
        f & 0x200 != 0
    }
    #[inline(always)]
    fn wait_for_interrupt() {
        unsafe { asm!("sti; hlt", options(nomem, nostack)) };
    }
    fn timestamp() -> u64 {
        rdtsc()
    }
}

impl Mmu for Arch {
    const SHARED_KERNEL_ROOT: bool = true;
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
    fn activate_user(root: usize, _asid: u16) {
        paging::activate(root)
    }
    fn kernel_root() -> usize {
        paging::kernel_root()
    }
    fn flush_page(va: usize) {
        paging::flush_page(va)
    }
    fn flush_user_asid(_asid: u16) {}
    fn flush_all() {
        paging::flush_all()
    }
}

impl Timer for Arch {
    fn now_ns() -> u64 {
        apic::tsc_now_ns()
    }
    fn start_tick(hz: u32) {
        apic::start_timer(hz)
    }
}

impl IrqController for Arch {
    fn enable_irq(_irq: u32, _level: bool) {}
    fn send_ipi(cpu: usize, kind: Ipi) {
        let id = percpu::get(cpu).hw_id.load(Ordering::Relaxed) as u32;
        apic::send_ipi(id, ipi_vector(kind));
    }
    fn send_ipi_all_others(kind: Ipi) {
        apic::send_ipi_others(ipi_vector(kind));
    }
}

fn ipi_vector(k: Ipi) -> u8 {
    match k {
        Ipi::Reschedule => apic::IPI_RESCHED,
        Ipi::TlbShootdown => apic::IPI_TLB,
        Ipi::Halt => apic::IPI_HALT,
    }
}

impl Context for Arch {
    fn new_kernel(stack_top: usize, entry: extern "C" fn(usize) -> !, arg: usize) -> KContext {
        context::new_kernel(stack_top, entry, arg)
    }
    fn new_user_frame(entry: usize, sp: usize, a0: usize, a1: usize) -> TrapFrame {
        context::new_user_frame(entry, sp, a0, a1)
    }
    unsafe fn switch(old: *mut KContext, new: *const KContext) {
        unsafe { context::switch(old, new) }
    }
    unsafe fn fpu_save(area: *mut u8) {
        unsafe { context::fpu_save(area) }
    }
    unsafe fn fpu_restore(area: *const u8) {
        unsafe { context::fpu_restore(area) }
    }
    fn fpu_init(area: *mut u8) {
        context::fpu_init(area)
    }
    fn set_kernel_stack(top: usize) {
        let cpu = hal::cpu_id();
        gdt::set_rsp0(cpu, top);
        percpu::get(cpu).kernel_sp.store(top, Ordering::Relaxed);
    }
}

impl Platform for Arch {
    fn serial_write(b: &[u8]) {
        serial::write(b)
    }
    fn serial_read() -> Option<u8> {
        serial::read()
    }
    fn shutdown() -> ! {
        shutdown()
    }
    fn reboot() -> ! {
        reboot()
    }
    fn name() -> &'static str {
        "PC (x86_64)"
    }
}

/// Enter user mode for the first time with `frame` (which lives on the
/// current kernel stack).
pub unsafe fn enter_user(frame: *const TrapFrame) -> ! {
    unsafe { idt::trap_return_to(frame) }
}

// ---- CPU bring-up ----------------------------------------------------------------

/// Very first thing on the BSP: serial + per-CPU pointer.
pub fn early_init() {
    serial::init();
    init_percpu(0);
}

fn init_percpu(cpu: usize) {
    gdt::init(cpu);
    let p = percpu::ptr(cpu) as u64;
    unsafe {
        wrmsr(0xc000_0101, p); // GS_BASE
        wrmsr(0xc000_0102, 0); // KERNEL_GS_BASE (user value)
    }
    PERCPU_READY.store(true, Ordering::Relaxed);
}

/// Control registers, PAT, syscall MSRs. Called on every CPU.
fn init_features(cpu: usize) {
    unsafe {
        // CR0: MP, NE, WP; clear EM, TS
        let mut cr0 = read_cr0();
        cr0 |= (1 << 1) | (1 << 5) | (1 << 16);
        cr0 &= !((1 << 2) | (1 << 3));
        write_cr0(cr0);
        // EFER: SCE, NXE
        let efer = rdmsr(0xc000_0080);
        wrmsr(0xc000_0080, efer | 1 | (1 << 11));
        // PAT: PA0 WB, PA1 WC, PA2 UC-, PA3 UC, PA4 WB, PA5 WT, PA6 UC-, PA7 UC
        wrmsr(0x277, 0x0007_0406_0007_0106);
        let (_, b7, c7, _) = cpuid(7, 0);
        let mut cr4 = read_cr4();
        cr4 |= (1 << 9) | (1 << 10) | (1 << 7); // OSFXSR, OSXMMEXCPT, PGE
        if b7 & (1 << 7) != 0 {
            cr4 |= 1 << 20;
            SMEP.store(true, Ordering::Relaxed);
        }
        if b7 & (1 << 20) != 0 {
            cr4 |= 1 << 21;
            SMAP.store(true, Ordering::Relaxed);
        }
        if c7 & (1 << 2) != 0 {
            cr4 |= 1 << 11; // UMIP
        }
        write_cr4(cr4);
        asm!("fninit");
        // syscall
        wrmsr(0xc000_0081, (0x10u64 << 48) | ((gdt::KCODE as u64) << 32));
        wrmsr(0xc000_0082, context::syscall_entry as *const () as usize as u64);
        wrmsr(0xc000_0084, 0x47700); // FMASK: TF DF IF IOPL AC NT
    }
    idt::load();
    let _ = cpu;
}

/// Install a freshly built kernel page table root.
pub fn install_kernel_root(root: usize) {
    paging::KERNEL_ROOT.store(root, Ordering::Relaxed);
    unsafe { write_cr3(root as u64) };
}

/// Pre-allocate the upper-half level-3 tables so that every process can
/// share them by copying the top 256 root entries.
pub fn prepare_kernel_root(root: usize) {
    let t = crate::mm::p2v(root) as *mut u64;
    for i in 256..512 {
        unsafe {
            if *t.add(i) == 0 {
                let pa = crate::mm::frame::alloc_zeroed().expect("oom");
                *t.add(i) = paging::pte_table(pa, false);
            }
        }
    }
}

pub fn security_features() -> &'static str {
    match (SMEP.load(Ordering::Relaxed), SMAP.load(Ordering::Relaxed)) {
        (true, true) => "NX, W^X, SMEP, SMAP, UMIP",
        (true, false) => "NX, W^X, SMEP",
        (false, true) => "NX, W^X, SMAP",
        _ => "NX, W^X",
    }
}

/// BSP: descriptor tables, features, interrupt controllers and timer.
pub fn init_bsp() {
    idt::init_table();
    init_features(0);
    let info = crate::acpi::info();
    apic::map(info.map(|i| i.lapic_base).unwrap_or(0));
    apic::init_local();
    percpu::get(0).hw_id.store(apic::id() as u64, Ordering::Relaxed);
    // Mask the legacy PICs.
    unsafe {
        outb(0x21, 0xff);
        outb(0xa1, 0xff);
    }
    if let Some(i) = info {
        if let Some(&(_, addr, base)) = i.ioapics.first() {
            apic::init_ioapic(addr, base);
        }
    }
    apic::TSC_BASE.store(rdtsc(), Ordering::Relaxed);
    apic::calibrate(info.map(|i| i.hpet_base).unwrap_or(0));
    crate::time::set_ready();
}

/// Route a legacy ISA interrupt (PS/2, RTC) to a vector on the BSP.
pub fn route_isa_irq(irq: u8, vector: u8) {
    apic::route_isa(irq, vector, percpu::get(0).hw_id.load(Ordering::Relaxed) as u32);
}

/// Start the application processors.
pub fn start_aps() {
    let Some(mp) = crate::boot::limine::MP.response() else {
        return;
    };
    let mut idx = 1;
    for cpu in mp.cpus() {
        if cpu.lapic_id == mp.bsp_lapic_id {
            continue;
        }
        if idx >= percpu::MAX_CPUS {
            break;
        }
        percpu::get(idx).hw_id.store(cpu.lapic_id as u64, Ordering::Relaxed);
        cpu.start(ap_entry, idx as u64);
        idx += 1;
    }
    percpu::set_count(idx);
}

unsafe extern "C" fn ap_entry(info: *const crate::boot::limine::MpInfo) -> ! {
    let idx = unsafe { (*info).extra_argument.load(Ordering::SeqCst) } as usize;
    unsafe { write_cr3(paging::kernel_root() as u64) };
    init_percpu(idx);
    init_features(idx);
    apic::init_local();
    crate::smp::ap_main(idx)
}

// ---- traps -------------------------------------------------------------------------

static TLB_PENDING: [AtomicBool; percpu::MAX_CPUS] = [const { AtomicBool::new(false) }; percpu::MAX_CPUS];
static TLB_ACKS: AtomicUsize = AtomicUsize::new(0);
static TLB_LOCK: crate::sync::SpinLock<()> = crate::sync::SpinLock::named("tlb", ());

/// Called from every busy-wait loop: acknowledge pending TLB shootdowns even
/// while interrupts are disabled, so two CPUs can never deadlock on them.
#[inline]
pub fn spin_hook() {
    if PERCPU_READY.load(Ordering::Relaxed) {
        service_tlb();
    }
}

fn service_tlb() {
    let me = hal::cpu_id();
    if TLB_PENDING[me].load(Ordering::Relaxed) && TLB_PENDING[me].swap(false, Ordering::AcqRel) {
        paging::flush_all();
        TLB_ACKS.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Flush all TLBs on all other online CPUs and wait for them.
fn shootdown() {
    let n = percpu::count();
    if percpu::online_count() <= 1 {
        return;
    }
    let me = hal::cpu_id();
    let _g = TLB_LOCK.lock();
    let mut targets = 0;
    for c in 0..n {
        if c != me && percpu::get(c).online.load(Ordering::Relaxed) {
            TLB_PENDING[c].store(true, Ordering::Release);
            targets += 1;
        }
    }
    TLB_ACKS.store(targets, Ordering::Release);
    apic::send_ipi_others(apic::IPI_TLB);
    let start = rdtsc();
    while TLB_ACKS.load(Ordering::Acquire) != 0 {
        service_tlb();
        core::hint::spin_loop();
        if rdtsc() - start > 10_000_000_000 {
            klog!("tlb: shootdown timeout");
            break;
        }
    }
}

/// A hardware random number (RDSEED, else RDRAND), if the CPU has one.
pub fn hw_random() -> Option<u64> {
    let (_, b7, _, _) = port::cpuid(7, 0);
    let (_, _, c1, _) = port::cpuid(1, 0);
    let try_insn = |seed: bool| -> Option<u64> {
        for _ in 0..10 {
            let v: u64;
            let ok: u8;
            unsafe {
                if seed {
                    core::arch::asm!("rdseed {v}", "setc {ok}", v = out(reg) v, ok = out(reg_byte) ok);
                } else {
                    core::arch::asm!("rdrand {v}", "setc {ok}", v = out(reg) v, ok = out(reg_byte) ok);
                }
            }
            if ok != 0 {
                return Some(v);
            }
        }
        None
    };
    if b7 & (1 << 18) != 0 {
        if let Some(v) = try_insn(true) {
            return Some(v);
        }
    }
    if c1 & (1 << 30) != 0 { try_insn(false) } else { None }
}

// ---- user thread pointer (TLS) ---------------------------------------------------

const FS_BASE: u32 = 0xc000_0100;

/// The user thread pointer can only change through the kernel on x86
/// (FSGSBASE is not enabled), so the scheduler's copy is always current.
#[inline]
pub fn user_tls_save() -> Option<usize> {
    None
}

/// Install the user thread pointer (the FS base) of the thread about to run.
/// `v` must be a canonical user address (callers check against USER_MAX).
#[inline]
pub fn user_tls_load(v: usize) {
    if v < abi::layout::USER_MAX {
        unsafe { wrmsr(FS_BASE, v as u64) };
    }
}

/// `AT_HWCAP` for Linux programs: CPUID leaf 1 EDX, as Linux reports it.
pub fn linux_hwcap() -> usize {
    port::cpuid(1, 0).3 as usize
}

/// x86 keeps instruction and data caches coherent.
pub fn sync_icache(_kva: usize, _len: usize) {}

pub fn tlb_shootdown_user(_asid: u16) {
    paging::flush_all();
    shootdown();
}

pub fn tlb_shootdown_kernel() {
    paging::flush_all();
    shootdown();
}

#[unsafe(no_mangle)]
extern "C" fn x86_trap(f: &mut TrapFrame) {
    let v = f.vector as u8;
    if f.vector < 32 {
        exception(f);
        if f.from_user() {
            crate::proc::on_return_to_user();
        }
        return;
    }
    let cpu = percpu::this();
    cpu.irq_depth.fetch_add(1, Ordering::Relaxed);
    match v {
        apic::TIMER_VECTOR => {
            apic::eoi();
            crate::sched::timer_tick();
        }
        apic::IPI_RESCHED => {
            apic::eoi();
            crate::sched::set_need_resched();
        }
        apic::IPI_TLB => {
            service_tlb();
            apic::eoi();
        }
        apic::IPI_HALT => {
            apic::eoi();
            hal::halt_forever();
        }
        apic::SPURIOUS_VECTOR => {}
        _ => {
            crate::irq::dispatch(v as u32);
            apic::eoi();
        }
    }
    cpu.irq_depth.fetch_sub(1, Ordering::Relaxed);
    // Preempt if the interrupted context had interrupts enabled.
    if f.rflags & 0x200 != 0 {
        crate::sched::preempt_point(f.from_user());
    }
    if f.from_user() {
        crate::proc::on_return_to_user();
    }
}

#[unsafe(no_mangle)]
extern "C" fn x86_syscall(f: &mut TrapFrame) {
    hal::irq_enable();
    let (num, args) = f.syscall_args();
    let r = crate::syscall::dispatch(num, args, f);
    f.set_return(r as usize);
    hal::irq_disable();
    crate::sched::preempt_point(true);
    crate::proc::on_return_to_user();
}

fn exception(f: &mut TrapFrame) {
    let v = f.vector;
    if v == 14 {
        let addr = unsafe { read_cr2() } as usize;
        let write = f.error & 2 != 0;
        let exec = f.error & 16 != 0;
        let user = f.error & 4 != 0;
        if user {
            hal::irq_enable();
            let handled = crate::proc::handle_page_fault(addr, write, exec);
            hal::irq_disable();
            if handled {
                return;
            }
            crate::proc::user_fault(abi::fault::PAGE_FAULT, addr, f.pc());
        }
        crate::panic::kernel_fault("page fault", addr, f);
    }
    if f.from_user() {
        let kind = match v {
            0 => abi::fault::DIVIDE,
            6 => abi::fault::ILLEGAL_INSTRUCTION,
            13 => abi::fault::PROTECTION,
            _ => abi::fault::OTHER,
        };
        crate::proc::user_fault(kind, 0, f.pc());
    }
    let name = match v {
        0 => "divide error",
        1 => "debug",
        2 => "NMI",
        3 => "breakpoint",
        6 => "invalid opcode",
        8 => "double fault",
        13 => "general protection fault",
        _ => "CPU exception",
    };
    crate::panic::kernel_fault(name, f.error as usize, f);
}

pub fn dump_frame(f: &TrapFrame) {
    kprintln!("  RIP {:#018x}  CS {:#x}  RFLAGS {:#x}  vector {} error {:#x}", f.rip, f.cs, f.rflags, f.vector, f.error);
    kprintln!("  RAX {:#018x} RBX {:#018x} RCX {:#018x} RDX {:#018x}", f.rax, f.rbx, f.rcx, f.rdx);
    kprintln!("  RSI {:#018x} RDI {:#018x} RBP {:#018x} RSP {:#018x}", f.rsi, f.rdi, f.rbp, f.rsp);
    kprintln!("  R8  {:#018x} R9  {:#018x} R10 {:#018x} R11 {:#018x}", f.r8, f.r9, f.r10, f.r11);
    kprintln!("  R12 {:#018x} R13 {:#018x} R14 {:#018x} R15 {:#018x}", f.r12, f.r13, f.r14, f.r15);
    unsafe { kprintln!("  CR2 {:#018x} CR3 {:#018x} CR4 {:#x}", read_cr2(), read_cr3(), read_cr4()) };
}

/// Walk the frame-pointer chain for a backtrace.
pub fn backtrace(mut rbp: usize, mut f: impl FnMut(usize)) {
    for _ in 0..16 {
        if rbp < 0xffff_8000_0000_0000 || rbp % 8 != 0 {
            break;
        }
        let ret = unsafe { *((rbp + 8) as *const usize) };
        if ret == 0 {
            break;
        }
        f(ret);
        rbp = unsafe { *(rbp as *const usize) };
    }
}

pub fn current_fp() -> usize {
    let fp: usize;
    unsafe { asm!("mov {}, rbp", out(reg) fp) };
    fp
}

pub fn frame_fp(f: &TrapFrame) -> usize {
    f.rbp as usize
}

// ---- power ---------------------------------------------------------------------------

pub fn shutdown() -> ! {
    hal::irq_disable();
    if let Some(i) = crate::acpi::info() {
        if let (Some((a, _)), true) = (i.s5, i.pm1a_cnt != 0) {
            unsafe {
                outw(i.pm1a_cnt as u16, ((a as u16) << 10) | (1 << 13));
                if i.pm1b_cnt != 0 {
                    outw(i.pm1b_cnt as u16, ((a as u16) << 10) | (1 << 13));
                }
            }
        }
    }
    // QEMU / Bochs fallbacks
    unsafe {
        outw(0x604, 0x2000);
        outw(0xb004, 0x2000);
    }
    hal::halt_forever()
}

pub fn reboot() -> ! {
    hal::irq_disable();
    if let Some(i) = crate::acpi::info() {
        if let Some(r) = i.reset_reg {
            if r.space == 1 {
                unsafe { outb(r.address as u16, i.reset_value) };
            }
        }
    }
    unsafe {
        outb(0xcf9, 0x06);
        // keyboard controller pulse
        for _ in 0..1000 {
            if inb(0x64) & 2 == 0 {
                break;
            }
        }
        outb(0x64, 0xfe);
        // triple fault
        let null = [0u8; 10];
        asm!("lidt [{}]", "int3", in(reg) &null);
    }
    hal::halt_forever()
}

pub fn pci_config_ports() -> bool {
    true
}

/// Switch to a new stack and call `f(arg)`.
pub unsafe fn switch_stack(top: usize, f: extern "C" fn(usize) -> !, arg: usize) -> ! {
    unsafe {
        asm!(
            "mov rsp, {top}",
            "xor ebp, ebp",
            "call {f}",
            "ud2",
            top = in(reg) top,
            f = in(reg) f,
            in("rdi") arg,
            options(noreturn)
        )
    }
}

/// Hook after memory management is up (nothing to do on x86).
pub fn post_mm_init(_b: &crate::boot::BootInfo) {}
