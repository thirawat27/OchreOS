//! Generic 4-level page table walker shared by x86_64 and AArch64.

use super::{PAGE_SIZE, frame, p2v};
use crate::hal::{Arch, Mmu};

/// Page flags (architecture neutral). Readable is implied.
pub mod flags {
    pub const WRITE: usize = 1;
    pub const EXEC: usize = 2;
    pub const USER: usize = 4;
    /// Strongly ordered device memory (MMIO).
    pub const DEVICE: usize = 8;
    /// Write-combining (framebuffers).
    pub const WC: usize = 16;
    pub const GLOBAL: usize = 32;
}

const ENTRIES: usize = 512;

#[inline]
fn index(va: usize, level: usize) -> usize {
    (va >> (39 - 9 * level)) & 0x1ff
}

#[inline]
fn level_size(level: usize) -> usize {
    1 << (39 - 9 * level)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageTable {
    pub root: usize,
}

#[derive(Debug)]
pub enum MapError {
    NoMemory,
    AlreadyMapped,
}

impl PageTable {
    pub fn new() -> Option<PageTable> {
        Some(PageTable { root: frame::alloc_zeroed()? })
    }

    pub fn from_root(root: usize) -> PageTable {
        PageTable { root }
    }

    #[inline]
    fn table(pa: usize) -> &'static mut [u64; ENTRIES] {
        unsafe { &mut *(p2v(pa) as *mut [u64; ENTRIES]) }
    }

    /// Walk to the entry for `va` at `target` level (3 = 4 KiB). With `create`,
    /// missing tables are allocated and huge pages on the way are split.
    fn walk(&self, va: usize, target: usize, create: bool, user: bool) -> Result<*mut u64, MapError> {
        let mut table = self.root;
        for level in 0..target {
            let t = Self::table(table);
            let i = index(va, level);
            let e = t[i];
            if !Arch::pte_valid(e) {
                if !create {
                    return Err(MapError::NoMemory);
                }
                let nt = frame::alloc_zeroed().ok_or(MapError::NoMemory)?;
                t[i] = Arch::pte_table(nt, user);
                table = nt;
            } else if Arch::pte_is_leaf(e, level) {
                if !create {
                    return Ok(&mut t[i] as *mut u64);
                }
                // Split the huge page into the next level.
                let nt = frame::alloc_zeroed().ok_or(MapError::NoMemory)?;
                let base = Arch::pte_addr(e);
                let fl = Arch::pte_flags(e);
                let sub = Self::table(nt);
                let step = level_size(level + 1);
                for (j, s) in sub.iter_mut().enumerate() {
                    *s = Arch::pte_leaf(base + j * step, fl, level + 1);
                }
                t[i] = Arch::pte_table(nt, user);
                table = nt;
            } else {
                table = Arch::pte_addr(e);
            }
        }
        Ok(&mut Self::table(table)[index(va, target)] as *mut u64)
    }

    /// Map one 4 KiB page.
    pub fn map(&self, va: usize, pa: usize, fl: usize) -> Result<(), MapError> {
        let e = self.walk(va, 3, true, fl & flags::USER != 0)?;
        unsafe {
            if Arch::pte_valid(*e) {
                return Err(MapError::AlreadyMapped);
            }
            *e = Arch::pte_leaf(pa, fl, 3);
        }
        Ok(())
    }

    /// Map or replace a 4 KiB page.
    pub fn map_replace(&self, va: usize, pa: usize, fl: usize) -> Result<(), MapError> {
        let e = self.walk(va, 3, true, fl & flags::USER != 0)?;
        unsafe { *e = Arch::pte_leaf(pa, fl, 3) };
        Arch::flush_page(va);
        Ok(())
    }

    /// Map a range, using 2 MiB / 1 GiB pages where alignment permits.
    pub fn map_range(&self, va: usize, pa: usize, size: usize, fl: usize, huge: bool) -> Result<(), MapError> {
        let mut off = 0;
        let user = fl & flags::USER != 0;
        while off < size {
            let v = va + off;
            let p = pa + off;
            let left = size - off;
            let mut done = false;
            if huge {
                for level in [2usize] {
                    let ls = level_size(level);
                    if v.is_multiple_of(ls) && p.is_multiple_of(ls) && left >= ls {
                        let e = self.walk(v, level, true, user)?;
                        unsafe {
                            if !Arch::pte_valid(*e) {
                                *e = Arch::pte_leaf(p, fl, level);
                                off += ls;
                                done = true;
                            }
                        }
                        if done {
                            break;
                        }
                    }
                }
            }
            if !done {
                let e = self.walk(v, 3, true, user)?;
                unsafe { *e = Arch::pte_leaf(p, fl, 3) };
                off += PAGE_SIZE;
            }
        }
        Ok(())
    }

    /// Unmap a 4 KiB page; returns the physical address that was mapped.
    pub fn unmap(&self, va: usize) -> Option<usize> {
        let e = self.walk(va, 3, false, false).ok()?;
        unsafe {
            if !Arch::pte_valid(*e) {
                return None;
            }
            let pa = Arch::pte_addr(*e);
            *e = 0;
            Arch::flush_page(va);
            Some(pa)
        }
    }

    /// Translate `va` to (physical address, flags).
    pub fn translate(&self, va: usize) -> Option<(usize, usize)> {
        let mut table = self.root;
        for level in 0..4 {
            let e = Self::table(table)[index(va, level)];
            if !Arch::pte_valid(e) {
                return None;
            }
            if level == 3 || Arch::pte_is_leaf(e, level) {
                let ls = level_size(level);
                return Some((Arch::pte_addr(e) + (va & (ls - 1)), Arch::pte_flags(e)));
            }
            table = Arch::pte_addr(e);
        }
        None
    }

    /// Change the flags of an existing 4 KiB mapping.
    pub fn protect(&self, va: usize, fl: usize) -> bool {
        if let Ok(e) = self.walk(va, 3, false, false) {
            unsafe {
                if Arch::pte_valid(*e) {
                    *e = Arch::pte_leaf(Arch::pte_addr(*e), fl, 3);
                    Arch::flush_page(va);
                    return true;
                }
            }
        }
        false
    }

    /// Free all page-table frames for the user half (indices `0..256` of the
    /// root) and the root itself. Leaf frames are *not* freed (the VMA layer
    /// owns them).
    pub fn destroy_user(self) {
        fn free_level(pa: usize, level: usize) {
            if level < 3 {
                let t = PageTable::table(pa);
                for &e in t.iter() {
                    if Arch::pte_valid(e) && !Arch::pte_is_leaf(e, level) {
                        free_level(Arch::pte_addr(e), level + 1);
                    }
                }
            }
            frame::free(pa);
        }
        let t = Self::table(self.root);
        for &e in t.iter().take(256) {
            if Arch::pte_valid(e) && !Arch::pte_is_leaf(e, 0) {
                free_level(Arch::pte_addr(e), 1);
            }
        }
        frame::free(self.root);
    }
}
