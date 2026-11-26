//! Kernel virtual memory: a region above the direct map used for kernel
//! stacks (with guard pages), window buffers and other non-contiguous
//! allocations, plus MMIO mappings into the direct map.

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use super::paging::{PageTable, flags};
use super::{PAGE_SIZE, align_down, align_up, frame, p2v};
use crate::hal::{Arch, Mmu};
use crate::sync::SpinLock;

pub const KVM_BASE: usize = 0xffff_c000_0000_0000;
pub const KVM_SIZE: usize = 0x0000_1000_0000_0000; // 16 TiB

struct Space {
    /// free ranges: start -> len
    free: BTreeMap<usize, usize>,
}

static SPACE: SpinLock<Option<Space>> = SpinLock::named("kvm", None);

pub fn init() {
    let mut free = BTreeMap::new();
    free.insert(KVM_BASE, KVM_SIZE);
    *SPACE.lock() = Some(Space { free });
}

pub fn kernel_pt() -> PageTable {
    PageTable::from_root(Arch::kernel_root())
}

/// Reserve `pages` of virtual address space.
pub fn reserve(pages: usize) -> Option<usize> {
    let size = pages * PAGE_SIZE;
    let mut g = SPACE.lock();
    let s = g.as_mut()?;
    let (&start, &len) = s.free.iter().find(|&(_, &l)| l >= size)?;
    s.free.remove(&start);
    if len > size {
        s.free.insert(start + size, len - size);
    }
    Some(start)
}

pub fn release(va: usize, pages: usize) {
    let mut g = SPACE.lock();
    let s = g.as_mut().unwrap();
    let mut start = va;
    let mut len = pages * PAGE_SIZE;
    // merge with next
    if let Some(&nl) = s.free.get(&(start + len)) {
        s.free.remove(&(start + len));
        len += nl;
    }
    // merge with previous
    if let Some((&ps, &pl)) = s.free.range(..start).next_back() {
        if ps + pl == start {
            s.free.remove(&ps);
            start = ps;
            len += pl;
        }
    }
    s.free.insert(start, len);
}

/// A kernel stack with a guard page below it.
pub struct KStack {
    pub base: usize, // lowest mapped address
    pub pages: usize,
    frames: Vec<usize>,
}

impl KStack {
    pub fn top(&self) -> usize {
        self.base + self.pages * PAGE_SIZE
    }
}

pub fn alloc_stack(size: usize) -> Option<KStack> {
    let pages = size.div_ceil(PAGE_SIZE);
    let va = reserve(pages + 1)?; // +1 guard
    let base = va + PAGE_SIZE;
    let pt = kernel_pt();
    let mut frames = Vec::with_capacity(pages);
    for i in 0..pages {
        let pa = frame::alloc()?;
        frames.push(pa);
        pt.map(base + i * PAGE_SIZE, pa, flags::WRITE | flags::GLOBAL).ok()?;
    }
    Some(KStack { base, pages, frames })
}

impl Drop for KStack {
    fn drop(&mut self) {
        let pt = kernel_pt();
        for i in 0..self.pages {
            pt.unmap(self.base + i * PAGE_SIZE);
        }
        crate::arch::tlb_shootdown_kernel();
        for &f in &self.frames {
            frame::free(f);
        }
        release(self.base - PAGE_SIZE, self.pages + 1);
    }
}

/// Map a list of frames contiguously in kernel virtual space.
pub fn map_frames(frames: &[usize], fl: usize) -> Option<usize> {
    let va = reserve(frames.len())?;
    let pt = kernel_pt();
    for (i, &pa) in frames.iter().enumerate() {
        pt.map(va + i * PAGE_SIZE, pa, fl | flags::GLOBAL).ok()?;
    }
    Some(va)
}

pub fn unmap_frames(va: usize, n: usize) {
    let pt = kernel_pt();
    for i in 0..n {
        pt.unmap(va + i * PAGE_SIZE);
    }
    crate::arch::tlb_shootdown_kernel();
    release(va, n);
}

/// Map device memory into the direct map region (idempotent).
pub fn map_mmio(pa: usize, size: usize) -> usize {
    map_phys(pa, size, flags::WRITE | flags::DEVICE | flags::GLOBAL)
}

/// Map a framebuffer (write-combining) into the direct map.
pub fn map_wc(pa: usize, size: usize) -> usize {
    map_phys(pa, size, flags::WRITE | flags::WC | flags::GLOBAL)
}

/// Map normal cacheable memory (e.g. firmware tables) into the direct map.
pub fn map_normal(pa: usize, size: usize) -> usize {
    map_phys(pa, size, flags::GLOBAL)
}

fn map_phys(pa: usize, size: usize, fl: usize) -> usize {
    static LOCK: SpinLock<()> = SpinLock::named("mmio", ());
    let _g = LOCK.lock();
    let start = align_down(pa, PAGE_SIZE);
    let end = align_up(pa + size, PAGE_SIZE);
    let pt = kernel_pt();
    let mut p = start;
    while p < end {
        let va = p2v(p);
        match pt.translate(va) {
            Some((mapped, f)) if mapped == p && (f & (flags::DEVICE | flags::WC)) == (fl & (flags::DEVICE | flags::WC)) => {}
            _ => {
                let _ = pt.map_replace(va, p, fl);
            }
        }
        p += PAGE_SIZE;
    }
    p2v(pa)
}

pub fn translate(va: usize) -> Option<usize> {
    kernel_pt().translate(va).map(|(pa, _)| pa)
}
