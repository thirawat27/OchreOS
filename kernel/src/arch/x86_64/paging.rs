//! x86_64 page table entry encoding.

use core::sync::atomic::{AtomicUsize, Ordering};

use super::port::{read_cr3, read_cr4, write_cr3, write_cr4};
use crate::mm::paging::flags;

const P: u64 = 1;
const RW: u64 = 2;
const US: u64 = 4;
const PWT: u64 = 8;
const PCD: u64 = 16;
const PS: u64 = 128;
const G: u64 = 256;
const NX: u64 = 1 << 63;
const ADDR: u64 = 0x000f_ffff_ffff_f000;

pub static KERNEL_ROOT: AtomicUsize = AtomicUsize::new(0);

pub fn pte_table(pa: usize, user: bool) -> u64 {
    pa as u64 | P | RW | if user { US } else { 0 }
}

pub fn pte_leaf(pa: usize, fl: usize, level: usize) -> u64 {
    let mut e = pa as u64 | P;
    if fl & flags::WRITE != 0 {
        e |= RW;
    }
    if fl & flags::USER != 0 {
        e |= US;
    } else if fl & flags::GLOBAL != 0 {
        e |= G;
    }
    if fl & flags::EXEC == 0 {
        e |= NX;
    }
    if fl & flags::DEVICE != 0 {
        e |= PCD | PWT;
    } else if fl & flags::WC != 0 {
        e |= PWT; // PAT entry 1 = write-combining
    }
    if level < 3 {
        e |= PS;
    }
    e
}

pub fn pte_valid(e: u64) -> bool {
    e & P != 0
}

pub fn pte_is_leaf(e: u64, level: usize) -> bool {
    level == 3 || (level > 0 && e & PS != 0)
}

pub fn pte_addr(e: u64) -> usize {
    (e & ADDR) as usize
}

pub fn pte_flags(e: u64) -> usize {
    let mut f = 0;
    if e & RW != 0 {
        f |= flags::WRITE;
    }
    if e & US != 0 {
        f |= flags::USER;
    }
    if e & NX == 0 {
        f |= flags::EXEC;
    }
    if e & G != 0 {
        f |= flags::GLOBAL;
    }
    if e & PCD != 0 {
        f |= flags::DEVICE;
    } else if e & PWT != 0 {
        f |= flags::WC;
    }
    f
}

pub fn activate(root: usize) {
    unsafe {
        if read_cr3() as usize & !0xfff != root {
            write_cr3(root as u64);
        }
    }
}

pub fn flush_page(va: usize) {
    unsafe { core::arch::asm!("invlpg [{}]", in(reg) va, options(nostack, preserves_flags)) };
}

/// Flush everything including global pages.
pub fn flush_all() {
    unsafe {
        let cr4 = read_cr4();
        write_cr4(cr4 & !(1 << 7));
        write_cr4(cr4);
        write_cr3(read_cr3());
    }
}

pub fn kernel_root() -> usize {
    KERNEL_ROOT.load(Ordering::Relaxed)
}
