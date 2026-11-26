//! Linux memory calls: `brk`, `mmap` (anonymous, or a private copy of a
//! file), `munmap`, `mprotect`, `madvise`.
//!
//! W^X stays enforced: a mapping that asks for write and execute at once
//! fails with `EACCES` (as on a Linux system with a strict policy).

use alloc::sync::Arc;
use alloc::vec::Vec;

use super::nr::Sys;
use super::{Brk, LinuxProc};
use crate::mm::paging::flags;
use crate::mm::vmm::{AddressSpace, NOACCESS, VmaKind};
use crate::mm::{PAGE_SIZE, align_up, p2v};
use crate::proc::{FdObj, Process};
use abi::{err, layout};

type R = Result<isize, isize>;

const PROT_WRITE: usize = 2;
const PROT_EXEC: usize = 4;
const PROT_MASK: usize = 7;
const MAP_SHARED: usize = 0x01;
const MAP_FIXED: usize = 0x10;
const MAP_ANONYMOUS: usize = 0x20;
const MAP_FIXED_NOREPLACE: usize = 0x10_0000;
const MADV_DONTNEED: usize = 4;
const MADV_FREE: usize = 8;

/// Largest single mapping accepted.
const MAX_MAP: usize = 1 << 40;

pub fn dispatch(p: &Arc<Process>, lx: &LinuxProc, s: Sys, a: [usize; 6]) -> R {
    match s {
        Sys::brk => Ok(brk(p, &mut lx.brk.lock(), a[0]) as isize),
        Sys::mmap => mmap(p, a[0], a[1], a[2], a[3], a[4], a[5]),
        Sys::munmap => munmap(p, a[0], a[1]),
        Sys::mprotect => mprotect(p, a[0], a[1], a[2]),
        Sys::madvise => madvise(p, a[0], a[1], a[2]),
        // Growing in place is not supported; libc falls back to copying.
        Sys::mremap => Err(-err::ENOMEM),
        Sys::msync | Sys::mlock | Sys::munlock => Ok(0),
        _ => Err(super::UNHANDLED),
    }
}

/// Translate `PROT_*` bits to VMA flags.
fn prot_flags(prot: usize) -> Result<usize, isize> {
    if prot & !PROT_MASK != 0 {
        return Err(-err::EINVAL);
    }
    if prot & PROT_WRITE != 0 && prot & PROT_EXEC != 0 {
        return Err(-super::lerr::EACCES); // W^X
    }
    let mut fl = 0;
    if prot & PROT_WRITE != 0 {
        fl |= flags::WRITE;
    }
    if prot & PROT_EXEC != 0 {
        fl |= flags::EXEC;
    }
    if prot == 0 {
        fl |= NOACCESS;
    }
    Ok(fl)
}

/// `brk`: move the program break. Always returns the (possibly unchanged) break.
fn brk(p: &Process, b: &mut Brk, addr: usize) -> usize {
    if addr < b.start || addr >= layout::MMAP_BASE {
        return b.cur;
    }
    let want = align_up(addr, PAGE_SIZE);
    let mut a = p.aspace.lock();
    if want > b.mapped {
        if !a.is_free(b.mapped, want) || a.add_vma(b.mapped, want - b.mapped, flags::WRITE, VmaKind::Anon).is_err() {
            return b.cur;
        }
    } else if want < b.mapped && a.unmap_exact(want, b.mapped - want).is_err() {
        return b.cur;
    }
    b.mapped = want;
    b.cur = addr;
    addr
}

/// Read `len` bytes of a file from `off` for a private file mapping.
fn file_contents(p: &Process, fd: usize, off: usize, len: usize) -> Result<Vec<u8>, isize> {
    let f = match p.get_fd(fd)? {
        FdObj::File(f) => f,
        _ => return Err(-err::ENODEV),
    };
    if f.flags & abi::open::READ == 0 {
        return Err(-super::lerr::EACCES);
    }
    let size = f.inode.stat().size as usize;
    let n = size.saturating_sub(off).min(len);
    let mut v = alloc::vec![0u8; n];
    let mut done = 0;
    while done < n {
        let k = f.inode.read_at((off + done) as u64, &mut v[done..])?;
        if k == 0 {
            break;
        }
        done += k;
    }
    v.truncate(done);
    Ok(v)
}

fn mmap(p: &Process, addr: usize, len: usize, prot: usize, mflags: usize, fd: usize, off: usize) -> R {
    if len == 0 || len > MAX_MAP || off % PAGE_SIZE != 0 {
        return Err(-err::EINVAL);
    }
    let len = align_up(len, PAGE_SIZE);
    let fl = prot_flags(prot)?;
    let data = if mflags & MAP_ANONYMOUS == 0 {
        if mflags & MAP_SHARED != 0 && prot & PROT_WRITE != 0 {
            super::note_once("mmap", "shared writable file mapping is a private copy");
        }
        Some(file_contents(p, fd, off, len)?)
    } else {
        None
    };
    let mut a = p.aspace.lock();
    let fixed = mflags & (MAP_FIXED | MAP_FIXED_NOREPLACE) != 0;
    let in_range = addr % PAGE_SIZE == 0 && addr >= layout::USER_MIN && addr.checked_add(len).is_some_and(|e| e <= layout::USER_MAX);
    let start = if fixed {
        if !in_range {
            return Err(-err::EINVAL);
        }
        if !a.is_free(addr, addr + len) {
            if mflags & MAP_FIXED_NOREPLACE != 0 {
                return Err(-err::EEXIST);
            }
            a.unmap_exact(addr, len).map_err(|_| -err::EINVAL)?;
        }
        addr
    } else if addr != 0 && in_range && a.is_free(addr, addr + len) {
        addr
    } else {
        a.find_gap(len).ok_or(-err::ENOMEM)?
    };
    a.add_vma(start, len, fl, VmaKind::Anon).map_err(|_| -err::ENOMEM)?;
    if let Some(d) = data {
        if !d.is_empty() {
            if let Err(_) = fill(&mut a, start, &d, fl) {
                let _ = a.unmap_exact(start, len);
                return Err(-err::ENOMEM);
            }
        }
    }
    Ok(start as isize)
}

/// Copy file data into a fresh mapping (made executable afterwards if asked).
fn fill(a: &mut AddressSpace, start: usize, data: &[u8], fl: usize) -> Result<(), ()> {
    if fl & NOACCESS != 0 {
        return Ok(()); // never readable: nothing to copy
    }
    a.populate(start, data.len(), data, 0).map_err(|_| ())?;
    if fl & flags::EXEC != 0 {
        let mut va = start;
        while va < start + data.len() {
            if let Some((pa, _)) = a.pt.translate(va) {
                crate::arch::sync_icache(p2v(pa & !(PAGE_SIZE - 1)), PAGE_SIZE);
            }
            va += PAGE_SIZE;
        }
    }
    Ok(())
}

fn munmap(p: &Process, addr: usize, len: usize) -> R {
    if addr % PAGE_SIZE != 0 || len == 0 || addr.checked_add(len).is_none() {
        return Err(-err::EINVAL);
    }
    p.aspace.lock().unmap_exact(addr, len).map(|_| 0).map_err(|_| -err::EINVAL)
}

/// `mprotect` over a range that may span several areas (all must be mapped).
fn mprotect(p: &Process, addr: usize, len: usize, prot: usize) -> R {
    if addr % PAGE_SIZE != 0 {
        return Err(-err::EINVAL);
    }
    if len == 0 {
        return Ok(0);
    }
    let fl = prot_flags(prot)?;
    let end = addr.checked_add(align_up(len, PAGE_SIZE)).ok_or(-err::ENOMEM)?;
    let mut a = p.aspace.lock();
    // Check first that the whole range is mapped by anonymous areas.
    let mut va = addr;
    while va < end {
        match a.find(va) {
            Some(v) if v.kind == VmaKind::Anon => va = v.end,
            _ => return Err(-err::ENOMEM),
        }
    }
    let mut va = addr;
    while va < end {
        let vend = a.find(va).map(|v| v.end).ok_or(-err::ENOMEM)?.min(end);
        a.protect(va, vend - va, fl).map_err(|_| -err::EINVAL)?;
        va = vend;
    }
    Ok(0)
}

fn madvise(p: &Process, addr: usize, len: usize, advice: usize) -> R {
    if addr % PAGE_SIZE != 0 {
        return Err(-err::EINVAL);
    }
    if advice == MADV_DONTNEED || advice == MADV_FREE {
        let end = addr.saturating_add(align_up(len, PAGE_SIZE));
        p.aspace.lock().discard(addr, end);
    }
    Ok(0)
}
