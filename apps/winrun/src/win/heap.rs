//! The heap behind malloc, HeapAlloc, LocalAlloc and GlobalAlloc.
//!
//! Blocks come from the Ochre allocator with a 16-byte header holding the
//! size and a check word, so `free` and `HeapSize` work without the caller
//! passing a size, and a pointer that did not come from here is ignored
//! (and logged) instead of corrupting the heap.

use alloc::alloc::{Layout, alloc, alloc_zeroed, dealloc};

const HDR: usize = 16;
const MAGIC: usize = 0x5749_4e52_4845_4150; // "WINRHEAP"
/// Largest single allocation (4 GiB).
const MAX: usize = 1 << 32;

fn layout(size: usize) -> Option<Layout> {
    Layout::from_size_align(size.checked_add(HDR)?, 16).ok()
}

/// Allocate `size` bytes (16-byte aligned); 0 on failure.
pub fn alloc_block(size: usize, zero: bool) -> usize {
    if size > MAX {
        return 0;
    }
    let Some(l) = layout(size) else { return 0 };
    let p = unsafe { if zero { alloc_zeroed(l) } else { alloc(l) } } as usize;
    if p == 0 {
        return 0;
    }
    unsafe {
        *(p as *mut usize) = size;
        *((p + 8) as *mut usize) = MAGIC ^ p;
    }
    p + HDR
}

/// Size of a block, or None if `p` is not one of ours.
pub fn block_size(p: usize) -> Option<usize> {
    if p < HDR || p % 16 != 0 {
        return None;
    }
    let h = p - HDR;
    let ok = unsafe { *((h + 8) as *const usize) } == MAGIC ^ h;
    ok.then(|| unsafe { *(h as *const usize) })
}

pub fn free_block(p: usize) -> bool {
    if p == 0 {
        return true;
    }
    let Some(size) = block_size(p) else {
        rt::println!("winrun: free() of an unknown pointer {:#x} ignored", p);
        return false;
    };
    let h = p - HDR;
    unsafe {
        *((h + 8) as *mut usize) = 0;
        if let Some(l) = layout(size) {
            dealloc(h as *mut u8, l);
        }
    }
    true
}

/// realloc semantics: NULL allocates, size 0 frees (returns 0).
pub fn realloc_block(p: usize, size: usize, zero_new: bool) -> usize {
    if p == 0 {
        return alloc_block(size, zero_new);
    }
    let Some(old) = block_size(p) else { return 0 };
    if size == 0 {
        free_block(p);
        return 0;
    }
    let n = alloc_block(size, zero_new);
    if n == 0 {
        return 0;
    }
    unsafe { core::ptr::copy_nonoverlapping(p as *const u8, n as *mut u8, old.min(size)) };
    free_block(p);
    n
}

/// Allocation with a larger alignment (_aligned_malloc): the real block's
/// address is stored just below the returned pointer.
pub fn alloc_aligned(size: usize, align: usize) -> usize {
    let align = align.max(16);
    if !align.is_power_of_two() || align > 1 << 20 {
        return 0;
    }
    let Some(total) = size.checked_add(align + 8) else { return 0 };
    let raw = alloc_block(total, false);
    if raw == 0 {
        return 0;
    }
    let p = (raw + 8 + align - 1) & !(align - 1);
    unsafe { *((p - 8) as *mut usize) = raw };
    p
}

pub fn free_aligned(p: usize) {
    if p != 0 && p >= 8 {
        let raw = unsafe { *((p - 8) as *const usize) };
        free_block(raw);
    }
}
