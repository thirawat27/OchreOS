//! Userspace allocator: size-class free lists carved from mmap'd chunks;
//! large allocations get their own mapping.

use core::alloc::{GlobalAlloc, Layout};
use core::sync::atomic::{AtomicBool, Ordering};

use crate::sys;

const CLASSES: [usize; 13] = [16, 32, 64, 128, 256, 512, 1024, 2048, 4096, 8192, 16384, 32768, 65536];
const CHUNK: usize = 1 << 20;

struct State {
    free: [usize; CLASSES.len()],
    cur: usize,
    end: usize,
}

struct Heap {
    lock: AtomicBool,
    st: core::cell::UnsafeCell<State>,
}

unsafe impl Sync for Heap {}

#[global_allocator]
static HEAP: Heap = Heap { lock: AtomicBool::new(false), st: core::cell::UnsafeCell::new(State { free: [0; CLASSES.len()], cur: 0, end: 0 }) };

pub fn init() {}

pub fn mmap(len: usize, prot: usize) -> Option<usize> {
    let r = sys::call2(sys::MMAP, len, prot);
    if r <= 0 { None } else { Some(r as usize) }
}

pub fn munmap(addr: usize, len: usize) {
    sys::call2(sys::MUNMAP, addr, len);
}

impl Heap {
    fn lock(&self) {
        while self.lock.compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
            core::hint::spin_loop();
        }
    }
    fn unlock(&self) {
        self.lock.store(false, Ordering::Release);
    }
}

fn class(size: usize) -> Option<usize> {
    CLASSES.iter().position(|&c| size <= c)
}

unsafe impl GlobalAlloc for Heap {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let size = l.size().max(l.align()).max(16);
        let Some(c) = class(size) else {
            let len = (size + 4095) & !4095;
            return mmap(len, abi::mmap::READ | abi::mmap::WRITE).map(|a| a as *mut u8).unwrap_or(core::ptr::null_mut());
        };
        self.lock();
        let st = unsafe { &mut *self.st.get() };
        let head = st.free[c];
        let r = if head != 0 {
            st.free[c] = unsafe { *(head as *const usize) };
            head
        } else {
            let sz = CLASSES[c];
            let align = sz.min(4096);
            let mut p = (st.cur + align - 1) & !(align - 1);
            if p + sz > st.end || st.cur == 0 {
                match mmap(CHUNK.max(sz), abi::mmap::READ | abi::mmap::WRITE) {
                    Some(a) => {
                        st.cur = a;
                        st.end = a + CHUNK.max(sz);
                        p = a;
                    }
                    None => {
                        self.unlock();
                        return core::ptr::null_mut();
                    }
                }
            }
            st.cur = p + sz;
            p
        };
        self.unlock();
        r as *mut u8
    }

    unsafe fn dealloc(&self, ptr: *mut u8, l: Layout) {
        let size = l.size().max(l.align()).max(16);
        let Some(c) = class(size) else {
            munmap(ptr as usize, (size + 4095) & !4095);
            return;
        };
        self.lock();
        let st = unsafe { &mut *self.st.get() };
        unsafe { *(ptr as *mut usize) = st.free[c] };
        st.free[c] = ptr as usize;
        self.unlock();
    }
}
