//! Kernel context switching, user-mode entry and the `syscall` entry point.

use core::arch::{asm, global_asm};

use super::gdt::{UCODE, UDATA};
use super::idt::TrapFrame;

/// Saved kernel context of a thread that is not running: just its stack
/// pointer; callee-saved registers live on the stack.
#[repr(C)]
#[derive(Default, Debug)]
pub struct KContext {
    pub rsp: usize,
}

global_asm!(
    ".global ctx_switch",
    "ctx_switch:",
    // rdi = *mut KContext (old), rsi = *const KContext (new)
    "    push rbp",
    "    push rbx",
    "    push r12",
    "    push r13",
    "    push r14",
    "    push r15",
    "    mov [rdi], rsp",
    "    mov rsp, [rsi]",
    "    pop r15",
    "    pop r14",
    "    pop r13",
    "    pop r12",
    "    pop rbx",
    "    pop rbp",
    "    ret",
    "",
    ".global ctx_trampoline",
    "ctx_trampoline:",
    "    mov rdi, r13",
    "    call r12",
    "    ud2",
    "",
    // syscall entry: rcx = user rip, r11 = user rflags. Interrupts are masked by FMASK.
    ".global syscall_entry",
    "syscall_entry:",
    "    swapgs",
    "    mov gs:[16], rsp",
    "    mov rsp, gs:[8]",
    "    push {udata}",
    "    push qword ptr gs:[16]",
    "    push r11",
    "    push {ucode}",
    "    push rcx",
    "    push 0",
    "    push 0x100",
    "    push rax",
    "    push rbx",
    "    push rcx",
    "    push rdx",
    "    push rsi",
    "    push rdi",
    "    push rbp",
    "    push r8",
    "    push r9",
    "    push r10",
    "    push r11",
    "    push r12",
    "    push r13",
    "    push r14",
    "    push r15",
    "    cld",
    "    mov rdi, rsp",
    "    call x86_syscall",
    "    jmp trap_return",
    udata = const UDATA as u64,
    ucode = const UCODE as u64,
);

unsafe extern "C" {
    fn ctx_switch(old: *mut KContext, new: *const KContext);
    fn ctx_trampoline();
    pub fn syscall_entry();
}

pub fn new_kernel(stack_top: usize, entry: extern "C" fn(usize) -> !, arg: usize) -> KContext {
    // Layout popped by ctx_switch: r15 r14 r13 r12 rbx rbp, then ret.
    let top = stack_top & !0xf;
    let frame = [0usize, 0, arg, entry as usize, 0, 0, ctx_trampoline as *const () as usize];
    let sp = top - frame.len() * 8;
    unsafe { core::ptr::copy_nonoverlapping(frame.as_ptr(), sp as *mut usize, frame.len()) };
    KContext { rsp: sp }
}

pub fn new_user_frame(entry: usize, sp: usize, arg0: usize, arg1: usize) -> TrapFrame {
    TrapFrame {
        rip: entry as u64,
        cs: UCODE as u64,
        rflags: 0x202, // IF
        rsp: ((sp & !0xf) - 8) as u64,
        ss: UDATA as u64,
        rdi: arg0 as u64,
        rsi: arg1 as u64,
        ..Default::default()
    }
}

pub unsafe fn switch(old: *mut KContext, new: *const KContext) {
    unsafe { ctx_switch(old, new) };
}

pub unsafe fn fpu_save(area: *mut u8) {
    unsafe { asm!("fxsave64 [{}]", in(reg) area, options(nostack)) };
}

pub unsafe fn fpu_restore(area: *const u8) {
    unsafe { asm!("fxrstor64 [{}]", in(reg) area, options(nostack)) };
}

/// Clean FPU state image: x87 control word 0x37f, MXCSR 0x1f80.
pub fn fpu_init(area: *mut u8) {
    unsafe {
        core::ptr::write_bytes(area, 0, 512);
        (area as *mut u16).write(0x037f); // FCW
        (area.add(24) as *mut u32).write(0x1f80); // MXCSR
        (area.add(28) as *mut u32).write(0xffff); // MXCSR_MASK
    }
}
