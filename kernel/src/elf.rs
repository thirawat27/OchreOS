//! Static ELF64 loader.

use crate::mm::paging::flags;
use crate::mm::vmm::{AddressSpace, VmaKind};
use crate::mm::{PAGE_SIZE, align_down, align_up};
use abi::err;

const PT_LOAD: u32 = 1;
const ET_EXEC: u16 = 2;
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

/// Check the ELF identification for this CPU; returns
/// (type, phoff, phentsize, phnum) with the program header table in bounds.
fn header(image: &[u8]) -> Result<(u16, usize, usize, usize), isize> {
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

/// Load a static executable (`ET_EXEC`) into `aspace`; returns the entry point.
pub fn load(image: &[u8], aspace: &mut AddressSpace) -> Result<usize, isize> {
    let (etype, phoff, phentsize, phnum) = header(image)?;
    if etype != ET_EXEC {
        return Err(-err::ENOEXEC); // only static executables
    }
    let entry = u64at(image, 24) as usize;
    let mut loaded = 0;
    for i in 0..phnum {
        let ph = &image[phoff + i * phentsize..phoff + (i + 1) * phentsize];
        let ptype = u32at(ph, 0);
        let off = u64at(ph, 8) as usize;
        let vaddr = u64at(ph, 16) as usize;
        let filesz = u64at(ph, 32) as usize;
        if ptype != PT_LOAD {
            continue;
        }
        let pflags = u32at(ph, 4);
        let memsz = u64at(ph, 40) as usize;
        if memsz == 0 {
            continue;
        }
        // The segment must lie in user space; this also keeps the page
        // rounding of its end below from overflowing.
        if off.checked_add(filesz).is_none_or(|e| e > image.len())
            || filesz > memsz
            || vaddr < abi::layout::USER_MIN
            || vaddr.checked_add(memsz).is_none_or(|e| e > abi::layout::USER_MAX)
        {
            return Err(-err::ENOEXEC);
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
        aspace.add_vma(start, end - start, fl, VmaKind::Anon).map_err(|_| -err::ENOEXEC)?;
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
        loaded += 1;
    }
    if loaded == 0 {
        return Err(-err::ENOEXEC);
    }
    Ok(entry)
}
