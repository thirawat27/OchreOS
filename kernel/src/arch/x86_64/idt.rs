//! Interrupt descriptor table, entry stubs and the common trap path.

use core::arch::{asm, global_asm};

use super::gdt::KCODE;

/// Register state saved on every kernel entry (interrupt, exception, syscall).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct TrapFrame {
    pub r15: u64,
    pub r14: u64,
    pub r13: u64,
    pub r12: u64,
    pub r11: u64,
    pub r10: u64,
    pub r9: u64,
    pub r8: u64,
    pub rbp: u64,
    pub rdi: u64,
    pub rsi: u64,
    pub rdx: u64,
    pub rcx: u64,
    pub rbx: u64,
    pub rax: u64,
    pub vector: u64,
    pub error: u64,
    pub rip: u64,
    pub cs: u64,
    pub rflags: u64,
    pub rsp: u64,
    pub ss: u64,
}

impl TrapFrame {
    pub fn from_user(&self) -> bool {
        self.cs & 3 != 0
    }
    pub fn pc(&self) -> usize {
        self.rip as usize
    }
    pub fn sp(&self) -> usize {
        self.rsp as usize
    }
    pub fn set_return(&mut self, v: usize) {
        self.rax = v as u64;
    }
    /// Set the user stack pointer exactly (no alignment adjustment).
    pub fn set_sp(&mut self, sp: usize) {
        self.rsp = sp as u64;
    }
    pub fn syscall_args(&self) -> (usize, [usize; 6]) {
        (self.rax as usize, [self.rdi as usize, self.rsi as usize, self.rdx as usize, self.r10 as usize, self.r8 as usize, self.r9 as usize])
    }
}

pub const SYSCALL_VECTOR: u64 = 0x100;

#[repr(C, packed)]
#[derive(Clone, Copy)]
struct Entry {
    off_lo: u16,
    sel: u16,
    ist: u8,
    attr: u8,
    off_mid: u16,
    off_hi: u32,
    _r: u32,
}

static mut IDT: [Entry; 256] = [Entry { off_lo: 0, sel: 0, ist: 0, attr: 0, off_mid: 0, off_hi: 0, _r: 0 }; 256];

unsafe extern "C" {
    static isr_base: u8;
    pub fn trap_return_to(frame: *const TrapFrame) -> !;
}

// Exceptions that push an error code: 8, 10-14, 17, 21, 29, 30.
// Every stub is 16-byte aligned so that stub `i` lives at `isr_base + 16*i`.
global_asm!(
    ".text",
    ".balign 16",
    ".global isr_base",
    "isr_base:",
    ".set i, 0",
    ".rept 256",
    "  .balign 16",
    "  .if (i == 8) || ((i >= 10) && (i <= 14)) || (i == 17) || (i == 21) || (i == 29) || (i == 30)",
    "  .else",
    "    push 0",
    "  .endif",
    "    push i",
    "    jmp trap_common",
    "  .set i, i+1",
    ".endr",
    "",
    ".global trap_common",
    "trap_common:",
    "    test qword ptr [rsp + 24], 3",
    "    jz 1f",
    "    swapgs",
    "1:",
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
    "    call x86_trap",
    ".global trap_return",
    "trap_return:",
    "    pop r15",
    "    pop r14",
    "    pop r13",
    "    pop r12",
    "    pop r11",
    "    pop r10",
    "    pop r9",
    "    pop r8",
    "    pop rbp",
    "    pop rdi",
    "    pop rsi",
    "    pop rdx",
    "    pop rcx",
    "    pop rbx",
    "    pop rax",
    "    test qword ptr [rsp + 24], 3",
    "    jz 2f",
    "    swapgs",
    "2:",
    "    add rsp, 16",
    "    iretq",
    "",
    ".global trap_return_to",
    "trap_return_to:",
    "    mov rsp, rdi",
    "    jmp trap_return",
);

pub fn init_table() {
    unsafe {
        for i in 0..256 {
            let addr = (&isr_base as *const u8 as u64) + 16 * i as u64;
            let ist = match i {
                8 => 1,  // double fault
                2 => 2,  // NMI
                _ => 0,
            };
            IDT[i] = Entry {
                off_lo: addr as u16,
                sel: KCODE,
                ist,
                attr: 0x8e, // present, ring 0, interrupt gate
                off_mid: (addr >> 16) as u16,
                off_hi: (addr >> 32) as u32,
                _r: 0,
            };
        }
    }
}

pub fn load() {
    #[repr(C, packed)]
    struct Ptr {
        limit: u16,
        base: u64,
    }
    let p = Ptr { limit: (core::mem::size_of::<[Entry; 256]>() - 1) as u16, base: (&raw const IDT) as u64 };
    unsafe { asm!("lidt [{}]", in(reg) &p) };
}
