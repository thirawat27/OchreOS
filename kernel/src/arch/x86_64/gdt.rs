//! Per-CPU GDT and TSS.
//!
//! Selectors: 0x08 kernel code, 0x10 kernel data, 0x18 user data (|3),
//! 0x20 user code (|3), 0x28 TSS. This order matches what `sysret` expects.

use core::arch::asm;
use core::mem::size_of;

use crate::percpu::MAX_CPUS;

pub const KCODE: u16 = 0x08;
pub const KDATA: u16 = 0x10;
pub const UDATA: u16 = 0x18 | 3;
pub const UCODE: u16 = 0x20 | 3;
pub const TSS_SEL: u16 = 0x28;

#[repr(C, packed)]
pub struct Tss {
    _r0: u32,
    pub rsp: [u64; 3],
    _r1: u64,
    pub ist: [u64; 7],
    _r2: u64,
    _r3: u16,
    pub iomap_base: u16,
}

#[repr(C, align(16))]
struct Gdt {
    entries: [u64; 7],
}

static mut GDTS: [Gdt; MAX_CPUS] = [const { Gdt { entries: [0; 7] } }; MAX_CPUS];
static mut TSSS: [Tss; MAX_CPUS] =
    [const { Tss { _r0: 0, rsp: [0; 3], _r1: 0, ist: [0; 7], _r2: 0, _r3: 0, iomap_base: size_of::<Tss>() as u16 } }; MAX_CPUS];

/// Stacks for double fault / NMI (IST 1 and 2).
#[repr(C, align(16))]
struct IstStack([u8; 16384]);
static mut IST_STACKS: [[IstStack; 2]; MAX_CPUS] = [const { [const { IstStack([0; 16384]) }, const { IstStack([0; 16384]) }] }; MAX_CPUS];

#[repr(C, packed)]
struct Pointer {
    limit: u16,
    base: u64,
}

pub fn init(cpu: usize) {
    unsafe {
        let tss = &raw mut TSSS[cpu];
        (*tss).ist[0] = (&raw const IST_STACKS[cpu][0]) as u64 + 16384;
        (*tss).ist[1] = (&raw const IST_STACKS[cpu][1]) as u64 + 16384;
        let tss_base = tss as u64;
        let tss_limit = (size_of::<Tss>() - 1) as u64;
        let gdt = &raw mut GDTS[cpu];
        (*gdt).entries = [
            0,
            0x00af9a000000ffff, // kernel code 64-bit
            0x00cf92000000ffff, // kernel data
            0x00cff2000000ffff, // user data
            0x00affa000000ffff, // user code 64-bit
            // TSS descriptor (two entries)
            (tss_limit & 0xffff)
                | ((tss_base & 0xffffff) << 16)
                | (0x89u64 << 40)
                | (((tss_limit >> 16) & 0xf) << 48)
                | (((tss_base >> 24) & 0xff) << 56),
            tss_base >> 32,
        ];
        let ptr = Pointer { limit: (size_of::<Gdt>() - 1) as u16, base: gdt as u64 };
        asm!(
            "lgdt [{p}]",
            "push {kc}",
            "lea {t}, [rip + 2f]",
            "push {t}",
            "retfq",
            "2:",
            "mov ds, {kd:x}",
            "mov es, {kd:x}",
            "mov ss, {kd:x}",
            "xor {t:e}, {t:e}",
            "mov fs, {t:x}",
            "mov gs, {t:x}",
            "ltr {ts:x}",
            p = in(reg) &ptr,
            kc = const KCODE as u64,
            kd = in(reg) KDATA as u64,
            ts = in(reg) TSS_SEL as u64,
            t = out(reg) _,
        );
    }
}

pub fn set_rsp0(cpu: usize, sp: usize) {
    unsafe {
        let tss = &raw mut TSSS[cpu];
        core::ptr::write_unaligned(&raw mut (*tss).rsp[0], sp as u64);
    }
}
