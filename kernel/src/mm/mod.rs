//! Memory management: physical frames, kernel heap, page tables, address spaces.

pub mod frame;
pub mod heap;
pub mod kvm;
pub mod paging;
pub mod user;
pub mod vmm;

use core::sync::atomic::{AtomicUsize, Ordering};

pub const PAGE_SIZE: usize = 4096;

static HHDM: AtomicUsize = AtomicUsize::new(0);
static KERNEL_PHYS: AtomicUsize = AtomicUsize::new(0);
static KERNEL_VIRT: AtomicUsize = AtomicUsize::new(0);

pub fn set_hhdm(off: usize) {
    HHDM.store(off, Ordering::Relaxed);
}

pub fn set_kernel_base(phys: usize, virt: usize) {
    KERNEL_PHYS.store(phys, Ordering::Relaxed);
    KERNEL_VIRT.store(virt, Ordering::Relaxed);
}

#[inline(always)]
pub fn hhdm() -> usize {
    HHDM.load(Ordering::Relaxed)
}

/// Physical -> kernel virtual (through the higher-half direct map).
#[inline(always)]
pub fn p2v(pa: usize) -> usize {
    pa + hhdm()
}

pub const fn align_up(x: usize, a: usize) -> usize {
    (x + a - 1) & !(a - 1)
}

pub const fn align_down(x: usize, a: usize) -> usize {
    x & !(a - 1)
}

/// Page-table flags for `prot` (`abi::mmap` bits) of `MMAP`, `MPROTECT` and
/// `MMAP_FD`; writable and executable together is refused (W^X).
pub fn prot_flags(prot: usize) -> Result<usize, isize> {
    let mut fl = 0;
    if prot & abi::mmap::WRITE != 0 {
        fl |= paging::flags::WRITE;
    }
    if prot & abi::mmap::EXEC != 0 {
        fl |= paging::flags::EXEC;
    }
    if fl & paging::flags::WRITE != 0 && fl & paging::flags::EXEC != 0 {
        return Err(-abi::err::EINVAL);
    }
    Ok(fl)
}

unsafe extern "C" {
    static __kernel_start: u8;
    static __text_start: u8;
    static __text_end: u8;
    static __rodata_start: u8;
    static __rodata_end: u8;
    static __data_start: u8;
    static __data_end: u8;
}

pub struct KernelSections {
    pub text: (usize, usize),
    pub rodata: (usize, usize),
    pub data: (usize, usize),
    pub start: usize,
}

pub fn kernel_sections() -> KernelSections {
    unsafe {
        KernelSections {
            start: &__kernel_start as *const u8 as usize,
            text: (&__text_start as *const u8 as usize, &__text_end as *const u8 as usize),
            rodata: (&__rodata_start as *const u8 as usize, &__rodata_end as *const u8 as usize),
            data: (&__data_start as *const u8 as usize, &__data_end as *const u8 as usize),
        }
    }
}

pub fn kernel_phys_base() -> usize {
    KERNEL_PHYS.load(Ordering::Relaxed)
}
pub fn kernel_virt_base() -> usize {
    KERNEL_VIRT.load(Ordering::Relaxed)
}
