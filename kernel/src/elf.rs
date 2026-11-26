//! Static ELF64 loader (native Ochre apps and static Linux executables).

use crate::mm::paging::flags;
use crate::mm::vmm::{AddressSpace, VmaKind};
use crate::mm::{PAGE_SIZE, align_down, align_up};
use abi::err;

pub const PT_LOAD: u32 = 1;
pub const PT_INTERP: u32 = 3;
pub const PT_PHDR: u32 = 6;
pub const ET_EXEC: u16 = 2;
pub const ET_DYN: u16 = 3;
const PF_X: u32 = 1;
const PF_W: u32 = 2;

#[cfg(target_arch = "x86_64")]
const MACHINE: u16 = 62;
#[cfg(target_arch = "aarch64")]
const MACHINE: u16 = 183;

fn u16at(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
fn u32at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
fn u64at(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}

/// Where an image ended up, for the Linux auxiliary vector and `brk`.
#[derive(Clone, Copy, Debug, Default)]
pub struct LoadInfo {
    pub entry: usize,
    /// Load bias (0 for fixed-address executables).
    pub base: usize,
    /// Address of the program headers in memory (0 if they are not mapped).
    pub phdr: usize,
    pub phnum: usize,
    pub phent: usize,
    /// End of the highest segment (page aligned).
    pub end: usize,
}

/// Check the ELF identification for this CPU; returns
/// (type, phoff, phentsize, phnum) with the program header table in bounds.
pub fn header(image: &[u8]) -> Result<(u16, usize, usize, usize), isize> {
    if image.len() < 64 || &image[0..4] != b"\x7fELF" || image[4] != 2 || image[5] != 1 {
        return Err(-err::ENOEXEC);
    }
    if u16at(image, 18) != MACHINE {
        return Err(-err::ENOEXEC);
    }
    let phoff = u64at(image, 32) as usize;
    let phentsize = u16at(image, 54) as usize;
    let phnum = u16at(image, 56) as usize;
    if phentsize < 56 || phnum.checked_mul(phentsize).and_then(|n| n.checked_add(phoff)).is_none_or(|e| e > image.len()) {
        return Err(-err::ENOEXEC);
    }
    Ok((u16at(image, 16), phoff, phentsize, phnum))
}

/// Program header types present in the image (for personality detection).
pub fn segment_types(image: &[u8]) -> alloc::vec::Vec<u32> {
    let Ok((_, phoff, phentsize, phnum)) = header(image) else { return alloc::vec::Vec::new() };
    (0..phnum).map(|i| u32at(image, phoff + i * phentsize)).collect()
}

/// Load `image` into `aspace`; returns the entry point.
pub fn load(image: &[u8], aspace: &mut AddressSpace) -> Result<usize, isize> {
    let (etype, ..) = header(image)?;
    if etype != ET_EXEC {
        return Err(-err::ENOEXEC); // only static executables
    }
    load_ex(image, aspace, 0, false).map(|i| i.entry)
}

/// Load a static executable (`ET_EXEC`) or, with `dyn_base != 0`, a
/// position-independent one (`ET_DYN`, static-pie) at that bias. With
/// `share_pages` a segment may begin inside the last page of the previous
/// one (common in Linux binaries); that page keeps the earlier permissions,
/// made writable if the later segment needs it and W^X allows.
pub fn load_ex(image: &[u8], aspace: &mut AddressSpace, dyn_base: usize, share_pages: bool) -> Result<LoadInfo, isize> {
    let (etype, phoff, phentsize, phnum) = header(image)?;
    let base = match etype {
        ET_EXEC => 0,
        ET_DYN if dyn_base != 0 => dyn_base,
        _ => return Err(-err::ENOEXEC),
    };
    let entry = (u64at(image, 24) as usize).checked_add(base).ok_or(-err::ENOEXEC)?;
    let mut info = LoadInfo { entry, base, phdr: 0, phnum, phent: phentsize, end: 0 };
    let mut loaded = 0;
    for i in 0..phnum {
        let ph = &image[phoff + i * phentsize..phoff + (i + 1) * phentsize];
        let ptype = u32at(ph, 0);
        let off = u64at(ph, 8) as usize;
        let vaddr = (u64at(ph, 16) as usize).checked_add(base).ok_or(-err::ENOEXEC)?;
        let filesz = u64at(ph, 32) as usize;
        if ptype == PT_PHDR {
            info.phdr = vaddr;
        }
        if ptype != PT_LOAD {
            continue;
        }
        let pflags = u32at(ph, 4);
        let memsz = u64at(ph, 40) as usize;
        if memsz == 0 {
            continue;
        }
        if off.checked_add(filesz).is_none_or(|e| e > image.len()) || filesz > memsz || vaddr.checked_add(memsz).is_none() {
            return Err(-err::ENOEXEC);
        }
        if info.phdr == 0 && off <= phoff && phoff + phnum * phentsize <= off + filesz {
            info.phdr = vaddr + (phoff - off);
        }
        if pflags & PF_W != 0 && pflags & PF_X != 0 {
            klog!("elf: refusing writable+executable segment at {:#x} (W^X)", vaddr);
            return Err(-err::ENOEXEC);
        }
        let mut fl = 0;
        if pflags & PF_W != 0 {
            fl |= flags::WRITE;
        }
        if pflags & PF_X != 0 {
            fl |= flags::EXEC;
        }
        let start = align_down(vaddr, PAGE_SIZE);
        let end = align_up(vaddr + memsz, PAGE_SIZE);
        let mut map_from = start;
        if share_pages {
            if let Some(prev) = aspace.find(start).cloned() {
                // This segment starts inside the previous segment's last page.
                if prev.end - start > PAGE_SIZE || prev.end > end {
                    return Err(-err::ENOEXEC);
                }
                map_from = prev.end;
                if fl & flags::WRITE != 0 && prev.flags & flags::WRITE == 0 {
                    if prev.flags & flags::EXEC != 0 {
                        klog!("elf: segment at {:#x} shares a page with code (W^X)", vaddr);
                        return Err(-err::ENOEXEC);
                    }
                    aspace.protect(start, PAGE_SIZE, (prev.flags & !flags::USER) | flags::WRITE).map_err(|_| -err::ENOEXEC)?;
                }
            }
        }
        if map_from < end {
            aspace.add_vma(map_from, end - map_from, fl, VmaKind::Anon).map_err(|_| -err::ENOEXEC)?;
        }
        aspace.populate(start, end - start, &image[off..off + filesz], vaddr - start).map_err(|_| -err::ENOMEM)?;
        if fl & flags::EXEC != 0 {
            // Code was written through the kernel's alias: make it visible to
            // instruction fetch (needed on real ARM cores).
            let mut va = start;
            while va < end {
                if let Some((pa, _)) = aspace.pt.translate(va) {
                    crate::arch::sync_icache(crate::mm::p2v(pa & !(PAGE_SIZE - 1)), PAGE_SIZE);
                }
                va += PAGE_SIZE;
            }
        }
        info.end = info.end.max(end);
        loaded += 1;
    }
    if loaded == 0 {
        return Err(-err::ENOEXEC);
    }
    Ok(info)
}
