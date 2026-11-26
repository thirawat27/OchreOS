//! User address spaces: a page table plus a list of virtual memory areas.
//!
//! Anonymous areas are populated lazily on page fault. Every page is either
//! writable or executable, never both (W^X); the kernel refuses mappings that
//! ask for both.

use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU16, Ordering};

use super::paging::{PageTable, flags};
use super::{PAGE_SIZE, align_up, frame, p2v};
use crate::hal::{Arch, Mmu};
use abi::layout;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VmaKind {
    /// Zero-filled on demand; frames owned by the area.
    Anon,
    /// Frames supplied by someone else (window buffers); not freed on unmap.
    Shared,
    /// Frames of a shared memory object, kept alive by `Vma::owner`; mapped
    /// eagerly, never freed by the area itself.
    Object,
}

#[derive(Clone, Debug)]
pub struct Vma {
    pub start: usize,
    pub end: usize,
    /// paging::flags (USER is implied)
    pub flags: usize,
    pub kind: VmaKind,
    /// The object an `Object` area maps (each piece of a split area holds a reference).
    pub owner: Option<Arc<crate::shm::ShmObj>>,
}

pub struct AddressSpace {
    pub pt: PageTable,
    pub vmas: BTreeMap<usize, Vma>,
    pub asid: u16,
    mmap_next: usize,
    /// Number of resident pages owned by this address space.
    pub resident: usize,
}

static NEXT_ASID: AtomicU16 = AtomicU16::new(1);

/// End of [start, start+len) rounded up to a page boundary, without overflow
/// (`len` comes from user space).
fn page_end(start: usize, len: usize) -> Result<usize, VmError> {
    start.checked_add(len).and_then(|e| e.checked_next_multiple_of(PAGE_SIZE)).ok_or(VmError::Invalid)
}

#[derive(Debug, PartialEq, Eq)]
pub enum VmError {
    NoMemory,
    Overlap,
    Invalid,
}

impl AddressSpace {
    pub fn new() -> Option<AddressSpace> {
        let pt = PageTable::new()?;
        if Arch::SHARED_KERNEL_ROOT {
            // Share the kernel half (entries 256..512 are pre-allocated at boot,
            // so they never change after this copy).
            let src = p2v(Arch::kernel_root()) as *const u64;
            let dst = p2v(pt.root) as *mut u64;
            unsafe {
                for i in 256..512 {
                    *dst.add(i) = *src.add(i);
                }
            }
        }
        let mut asid = NEXT_ASID.fetch_add(1, Ordering::Relaxed);
        if asid == 0 {
            asid = NEXT_ASID.fetch_add(1, Ordering::Relaxed);
        }
        Arch::flush_user_asid(asid);
        Some(AddressSpace { pt, vmas: BTreeMap::new(), asid, mmap_next: layout::MMAP_BASE, resident: 0 })
    }

    pub fn find(&self, va: usize) -> Option<&Vma> {
        let (_, v) = self.vmas.range(..=va).next_back()?;
        if va < v.end { Some(v) } else { None }
    }

    fn overlaps(&self, start: usize, end: usize) -> bool {
        if let Some((_, v)) = self.vmas.range(..end).next_back()
            && v.end > start
        {
            return true;
        }
        false
    }

    /// Add an area. `fl` must not contain both WRITE and EXEC.
    pub fn add_vma(&mut self, start: usize, len: usize, fl: usize, kind: VmaKind) -> Result<(), VmError> {
        if fl & flags::WRITE != 0 && fl & flags::EXEC != 0 {
            return Err(VmError::Invalid);
        }
        let end = page_end(start, len)?;
        if !start.is_multiple_of(PAGE_SIZE) || start < layout::USER_MIN || end > layout::USER_MAX {
            return Err(VmError::Invalid);
        }
        if self.overlaps(start, end) {
            return Err(VmError::Overlap);
        }
        self.vmas.insert(start, Vma { start, end, flags: fl | flags::USER, kind, owner: None });
        Ok(())
    }

    /// Map `pages` pages of `obj` starting at its page `first`, shared.
    pub fn map_object(&mut self, obj: Arc<crate::shm::ShmObj>, first: usize, pages: usize, fl: usize) -> Result<usize, VmError> {
        let frames = obj.frames().get(first..first.checked_add(pages).ok_or(VmError::Invalid)?).ok_or(VmError::Invalid)?.to_vec();
        let len = pages * PAGE_SIZE;
        let addr = self.find_gap(len).ok_or(VmError::NoMemory)?;
        self.add_vma(addr, len, fl, VmaKind::Object)?;
        if let Some(v) = self.vmas.get_mut(&addr) {
            v.owner = Some(obj);
        }
        for (i, &pa) in frames.iter().enumerate() {
            if self.pt.map(addr + i * PAGE_SIZE, pa, fl | flags::USER).is_err() {
                let _ = self.unmap(addr, len);
                return Err(VmError::NoMemory);
            }
        }
        Ok(addr)
    }

    /// Find a free gap of `len` bytes in the mmap region (with a guard page after).
    pub fn find_gap(&mut self, len: usize) -> Option<usize> {
        let len = align_up(len, PAGE_SIZE);
        let mut addr = self.mmap_next;
        loop {
            let end = addr + len;
            if end > layout::STACK_TOP - 64 * layout::STACK_SIZE {
                // wrap once to the base
                if self.mmap_next != layout::MMAP_BASE {
                    self.mmap_next = layout::MMAP_BASE;
                    addr = layout::MMAP_BASE;
                    continue;
                }
                return None;
            }
            match self.vmas.range(..end + PAGE_SIZE).next_back() {
                Some((_, v)) if v.end + PAGE_SIZE > addr => {
                    addr = v.end + PAGE_SIZE;
                }
                _ => {
                    self.mmap_next = end + PAGE_SIZE;
                    return Some(addr);
                }
            }
        }
    }

    /// Map an anonymous area somewhere in the mmap region.
    pub fn mmap_anon(&mut self, len: usize, fl: usize) -> Result<usize, VmError> {
        let addr = self.find_gap(len).ok_or(VmError::NoMemory)?;
        self.add_vma(addr, len, fl, VmaKind::Anon)?;
        Ok(addr)
    }

    /// Map caller-supplied frames (e.g. a window buffer).
    pub fn map_shared(&mut self, frames: &[usize], fl: usize) -> Result<usize, VmError> {
        let len = frames.len() * PAGE_SIZE;
        let addr = self.find_gap(len).ok_or(VmError::NoMemory)?;
        self.add_vma(addr, len, fl, VmaKind::Shared)?;
        for (i, &pa) in frames.iter().enumerate() {
            self.pt.map(addr + i * PAGE_SIZE, pa, fl | flags::USER).map_err(|_| VmError::NoMemory)?;
        }
        Ok(addr)
    }

    /// Change the permissions of [start, start+len) inside one anonymous area
    /// (splitting it as needed). Still enforces W^X. Pages made executable
    /// get their instruction cache synchronised.
    pub fn protect(&mut self, start: usize, len: usize, fl: usize) -> Result<(), VmError> {
        if fl & flags::WRITE != 0 && fl & flags::EXEC != 0 {
            return Err(VmError::Invalid);
        }
        if !start.is_multiple_of(PAGE_SIZE) || len == 0 {
            return Err(VmError::Invalid);
        }
        let end = page_end(start, len)?;
        let v = self.find(start).cloned().ok_or(VmError::Invalid)?;
        if end > v.end || v.kind != VmaKind::Anon {
            return Err(VmError::Invalid);
        }
        self.vmas.remove(&v.start);
        if v.start < start {
            self.vmas.insert(v.start, Vma { start: v.start, end: start, ..v.clone() });
        }
        self.vmas.insert(start, Vma { start, end, flags: fl | flags::USER, kind: VmaKind::Anon, owner: None });
        if end < v.end {
            self.vmas.insert(end, Vma { start: end, end: v.end, ..v.clone() });
        }
        let mut va = start;
        while va < end {
            if let Some((pa, _)) = self.pt.translate(va) {
                if fl & flags::EXEC != 0 {
                    crate::arch::sync_icache(p2v(pa & !(PAGE_SIZE - 1)), PAGE_SIZE);
                }
                self.pt.protect(va, fl | flags::USER);
            }
            va += PAGE_SIZE;
        }
        crate::arch::tlb_shootdown_user(self.asid);
        Ok(())
    }

    /// Unmap [start, start+len) (`len` rounded up to whole pages). Areas that
    /// stick out of the range are split, so only the pages inside it go away.
    /// Fails, changing nothing, if the range is malformed or nothing in it is
    /// mapped.
    pub fn unmap(&mut self, start: usize, len: usize) -> Result<(), VmError> {
        self.unmap_range(start, len, false)
    }

    /// Like [`unmap`](Self::unmap), for `munmap`: also fails if the range
    /// touches a window buffer (released by the window server). Shared memory
    /// mappings may be unmapped; the object lives on while referenced.
    pub fn unmap_anon(&mut self, start: usize, len: usize) -> Result<(), VmError> {
        self.unmap_range(start, len, true)
    }

    fn unmap_range(&mut self, start: usize, len: usize, anon_only: bool) -> Result<(), VmError> {
        if !start.is_multiple_of(PAGE_SIZE) || len == 0 {
            return Err(VmError::Invalid);
        }
        let end = page_end(start, len).ok().filter(|&e| e <= layout::USER_MAX).ok_or(VmError::Invalid)?;
        let hit: Vec<Vma> = self.vmas.range(..end).map(|(_, v)| v).filter(|v| v.end > start).cloned().collect();
        if hit.is_empty() || (anon_only && hit.iter().any(|v| v.kind == VmaKind::Shared)) {
            return Err(VmError::Invalid);
        }
        for v in hit {
            self.vmas.remove(&v.start);
            if v.start < start {
                self.vmas.insert(v.start, Vma { end: start, ..v.clone() });
            }
            if v.end > end {
                self.vmas.insert(end, Vma { start: end, ..v.clone() });
            }
            self.release_pages(&Vma { start: v.start.max(start), end: v.end.min(end), ..v });
        }
        crate::arch::tlb_shootdown_user(self.asid);
        Ok(())
    }

    fn release_pages(&mut self, v: &Vma) {
        let mut va = v.start;
        while va < v.end {
            if let Some(pa) = self.pt.unmap(va)
                && v.kind == VmaKind::Anon
            {
                frame::free(pa);
                self.resident -= 1;
            }
            va += PAGE_SIZE;
        }
    }

    /// Populate the page containing `va` for an access. Returns false if the
    /// access is not allowed (the caller then kills the process).
    pub fn handle_fault(&mut self, va: usize, write: bool, exec: bool) -> bool {
        let Some(v) = self.find(va) else { return false };
        if (write && v.flags & flags::WRITE == 0) || (exec && v.flags & flags::EXEC == 0) {
            return false;
        }
        if v.kind != VmaKind::Anon {
            return false;
        }
        let page = va & !(PAGE_SIZE - 1);
        if self.pt.translate(page).is_some() {
            // Already present: spurious (another CPU raced us) or a real
            // permission problem already checked above.
            return true;
        }
        let fl = v.flags;
        let Some(pa) = frame::alloc_zeroed() else { return false };
        if self.pt.map(page, pa, fl).is_err() {
            frame::free(pa);
            return false;
        }
        self.resident += 1;
        true
    }

    /// Ensure the page for `va` is present and permits the access, returning
    /// its physical address.
    pub fn resolve(&mut self, va: usize, write: bool) -> Option<usize> {
        let v = self.find(va)?;
        if write && v.flags & flags::WRITE == 0 {
            return None;
        }
        if let Some((pa, _)) = self.pt.translate(va) {
            return Some(pa);
        }
        if !self.handle_fault(va, write, false) {
            return None;
        }
        self.pt.translate(va).map(|(pa, _)| pa)
    }

    /// Populate an area eagerly and copy `data` into it at `offset`.
    pub fn populate(&mut self, start: usize, len: usize, data: &[u8], offset: usize) -> Result<(), VmError> {
        let end = align_up(start + len, PAGE_SIZE);
        let mut va = start & !(PAGE_SIZE - 1);
        while va < end {
            let pa = match self.pt.translate(va) {
                Some((pa, _)) => pa,
                None => {
                    let v = self.find(va).ok_or(VmError::Invalid)?.clone();
                    let pa = frame::alloc_zeroed().ok_or(VmError::NoMemory)?;
                    self.pt.map(va, pa, v.flags).map_err(|_| VmError::NoMemory)?;
                    self.resident += 1;
                    pa
                }
            };
            // copy the part of data that falls into this page
            let page_lo = va;
            let page_hi = va + PAGE_SIZE;
            let d_lo = start + offset;
            let d_hi = d_lo + data.len();
            let lo = page_lo.max(d_lo);
            let hi = page_hi.min(d_hi);
            if lo < hi {
                unsafe {
                    core::ptr::copy_nonoverlapping(data.as_ptr().add(lo - d_lo), (p2v(pa) + (lo - page_lo)) as *mut u8, hi - lo);
                }
            }
            va += PAGE_SIZE;
        }
        Ok(())
    }

    pub fn activate(&self) {
        Arch::activate_user(self.pt.root, self.asid);
    }

    pub fn resident_kb(&self) -> usize {
        self.resident * 4
    }
}

impl Drop for AddressSpace {
    fn drop(&mut self) {
        let vmas: Vec<Vma> = self.vmas.values().cloned().collect();
        for v in &vmas {
            self.release_pages(v);
        }
        self.vmas.clear();
        Arch::flush_user_asid(self.asid);
        let pt = core::mem::replace(&mut self.pt, PageTable { root: 0 });
        pt.destroy_user();
    }
}
