//! The heap: small blocks from size classes carved out of 64 KiB chunks the
//! kernel maps, large ones mapped (and unmapped) whole. Fresh mappings are
//! zero-filled by the kernel.

use crate::alloc::Layout;
use crate::ptr;
use crate::sync::atomic::{AtomicBool, Ordering};
use crate::sys::pal::{abi, call};

const CLASSES: [usize; 12] = [16, 32, 48, 64, 96, 128, 256, 512, 1024, 2048, 4096, 8192];
const CHUNK: usize = 64 * 1024;
const PAGE: usize = 4096;

struct State {
    free: [usize; CLASSES.len()],
    cur: usize,
    end: usize,
}

static LOCK: AtomicBool = AtomicBool::new(false);
static mut STATE: State = State { free: [0; CLASSES.len()], cur: 0, end: 0 };

fn lock() {
    while LOCK.compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
        core::hint::spin_loop();
    }
}
fn unlock() {
    LOCK.store(false, Ordering::Release);
}

fn map(len: usize) -> *mut u8 {
    let r = call(abi::sys::MMAP, len, abi::mmap::READ | abi::mmap::WRITE, 0);
    if r <= 0 { ptr::null_mut() } else { r as *mut u8 }
}

fn class(size: usize) -> Option<usize> {
    CLASSES.iter().position(|&c| size <= c)
}

fn size_of(l: Layout) -> usize {
    l.size().max(l.align()).max(16)
}

    #[inline]
pub unsafe fn alloc(l: Layout) -> *mut u8 {
        let size = size_of(l);
        // Classes are multiples of 16 and chunks are page-aligned, so a block
        // of class c is aligned to the largest power of two dividing c; more
        // alignment than that goes the large way (page-aligned).
        let Some(c) = class(size).filter(|&c| l.align() <= 16 || CLASSES[c] % l.align() == 0) else {
            if l.align() > PAGE {
                return ptr::null_mut();
            }
            return map((size + PAGE - 1) & !(PAGE - 1));
        };
        lock();
        let st = unsafe { &mut *(&raw mut STATE) };
        let p = if st.free[c] != 0 {
            let p = st.free[c];
            st.free[c] = unsafe { *(p as *const usize) };
            p as *mut u8
        } else {
            let need = CLASSES[c];
            if st.cur + need > st.end {
                let m = map(CHUNK);
                if m.is_null() {
                    unlock();
                    return ptr::null_mut();
                }
                st.cur = m as usize;
                st.end = st.cur + CHUNK;
            }
            // Align the bump pointer to the block size's alignment.
            let a = 1usize << need.trailing_zeros().min(12);
            st.cur = (st.cur + a - 1) & !(a - 1);
            if st.cur + need > st.end {
                let m = map(CHUNK);
                if m.is_null() {
                    unlock();
                    return ptr::null_mut();
                }
                st.cur = m as usize;
                st.end = st.cur + CHUNK;
            }
            let p = st.cur;
            st.cur += need;
            p as *mut u8
        };
        unlock();
        p
    }

    #[inline]
pub unsafe fn alloc_zeroed(l: Layout) -> *mut u8 {
        let p = unsafe { alloc(l) };
        if !p.is_null() {
            unsafe { ptr::write_bytes(p, 0, l.size()) };
        }
        p
    }

    #[inline]
pub unsafe fn dealloc(p: *mut u8, l: Layout) {
        let size = size_of(l);
        match class(size).filter(|&c| l.align() <= 16 || CLASSES[c] % l.align() == 0) {
            Some(c) => {
                lock();
                let st = unsafe { &mut *(&raw mut STATE) };
                unsafe { *(p as *mut usize) = st.free[c] };
                st.free[c] = p as usize;
                unlock();
            }
            None => {
                call(abi::sys::MUNMAP, p as usize, (size + PAGE - 1) & !(PAGE - 1), 0);
            }
        }
    }

    #[inline]
pub unsafe fn realloc(p: *mut u8, l: Layout, new_size: usize) -> *mut u8 {
        let old = size_of(l);
        if let (Some(a), Some(b)) = (class(old), class(new_size.max(l.align()).max(16)))
            && a == b
            && l.align() <= 16
        {
            return p;
        }
        unsafe {
            let nl = Layout::from_size_align_unchecked(new_size, l.align());
            let n = alloc(nl);
            if !n.is_null() {
                ptr::copy_nonoverlapping(p, n, l.size().min(new_size));
                dealloc(p, l);
            }
            n
        }
    }
