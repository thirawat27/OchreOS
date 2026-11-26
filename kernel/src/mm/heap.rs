//! Kernel heap.
//!
//! A small front end of per-size-class free lists (one set per CPU, the
//! "slab" layer) over a set of `linked_list_allocator` heaps. When all heaps
//! are full a new physically contiguous chunk is taken from the frame
//! allocator and added as another region.

use core::alloc::{GlobalAlloc, Layout};
use core::ptr::NonNull;
use core::sync::atomic::{AtomicUsize, Ordering};

use linked_list_allocator::Heap;

use super::{PAGE_SIZE, frame, p2v};
use crate::sync::SpinLock;

const MAX_REGIONS: usize = 32;
const MAX_CPUS: usize = crate::percpu::MAX_CPUS;

struct Regions {
    heaps: [Option<(usize, usize, Heap)>; MAX_REGIONS],
    count: usize,
}

static REGIONS: SpinLock<Regions> = SpinLock::named("heap", Regions { heaps: [const { None }; MAX_REGIONS], count: 0 });
static HEAP_BYTES: AtomicUsize = AtomicUsize::new(0);

/// Size classes served by the per-CPU caches.
const CLASSES: [usize; 8] = [16, 32, 64, 128, 256, 512, 1024, 2048];
const CACHE_MAX: usize = 64;

struct Cache {
    lists: [usize; CLASSES.len()], // singly linked free lists (next ptr stored in block)
    counts: [usize; CLASSES.len()],
}

static CACHES: [SpinLock<Cache>; MAX_CPUS] =
    [const { SpinLock::named("slab", Cache { lists: [0; CLASSES.len()], counts: [0; CLASSES.len()] }) }; MAX_CPUS];

fn class_of(l: &Layout) -> Option<usize> {
    if l.align() > 16 {
        return None;
    }
    CLASSES.iter().position(|&c| l.size() <= c)
}

pub struct KernelAllocator;

impl KernelAllocator {
    fn alloc_backend(&self, layout: Layout) -> *mut u8 {
        loop {
            {
                let mut r = REGIONS.lock();
                let n = r.count;
                for i in 0..n {
                    if let Some((_, _, h)) = r.heaps[i].as_mut() {
                        if let Ok(p) = h.allocate_first_fit(layout) {
                            return p.as_ptr();
                        }
                    }
                }
            }
            // Grow: at least 16 MiB or twice the request.
            let want = (layout.size() + layout.align()).max(16 << 20) * 2 / 2;
            if !grow(want) {
                return core::ptr::null_mut();
            }
        }
    }
    fn dealloc_backend(&self, ptr: *mut u8, layout: Layout) {
        let mut r = REGIONS.lock();
        let a = ptr as usize;
        let n = r.count;
        for i in 0..n {
            if let Some((s, e, h)) = r.heaps[i].as_mut() {
                if a >= *s && a < *e {
                    unsafe { h.deallocate(NonNull::new_unchecked(ptr), layout) };
                    return;
                }
            }
        }
        panic!("heap: dealloc of foreign pointer {:#x}", a);
    }
}

unsafe impl GlobalAlloc for KernelAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if let Some(c) = class_of(&layout) {
            let cpu = crate::hal::cpu_id();
            {
                let mut cache = CACHES[cpu].lock();
                let head = cache.lists[c];
                if head != 0 {
                    cache.lists[c] = unsafe { *(head as *const usize) };
                    cache.counts[c] -= 1;
                    return head as *mut u8;
                }
            }
            let l = Layout::from_size_align(CLASSES[c], 16).unwrap();
            return self.alloc_backend(l);
        }
        self.alloc_backend(layout)
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if let Some(c) = class_of(&layout) {
            let cpu = crate::hal::cpu_id();
            {
                let mut cache = CACHES[cpu].lock();
                if cache.counts[c] < CACHE_MAX {
                    unsafe { *(ptr as *mut usize) = cache.lists[c] };
                    cache.lists[c] = ptr as usize;
                    cache.counts[c] += 1;
                    return;
                }
            }
            let l = Layout::from_size_align(CLASSES[c], 16).unwrap();
            return self.dealloc_backend(ptr, l);
        }
        self.dealloc_backend(ptr, layout)
    }
}

#[global_allocator]
static ALLOCATOR: KernelAllocator = KernelAllocator;

/// Add a new heap region of at least `bytes` bytes. Returns false when out of memory.
pub fn grow(bytes: usize) -> bool {
    let frames = bytes.div_ceil(PAGE_SIZE);
    let Some(pa) = frame::alloc_contig(frames, PAGE_SIZE) else {
        return false;
    };
    let start = p2v(pa);
    let size = frames * PAGE_SIZE;
    let mut r = REGIONS.lock();
    if r.count >= MAX_REGIONS {
        drop(r);
        frame::free_contig(pa, frames);
        return false;
    }
    let h = unsafe { Heap::new(start as *mut u8, size) };
    let i = r.count;
    r.heaps[i] = Some((start, start + size, h));
    r.count += 1;
    HEAP_BYTES.fetch_add(size, Ordering::Relaxed);
    true
}

pub fn init(initial: usize) {
    assert!(grow(initial), "cannot allocate initial kernel heap");
}

pub fn total_bytes() -> usize {
    HEAP_BYTES.load(Ordering::Relaxed)
}

pub fn used_bytes() -> usize {
    let r = REGIONS.lock();
    let mut u = 0;
    for i in 0..r.count {
        if let Some((_, _, h)) = r.heaps[i].as_ref() {
            u += h.used();
        }
    }
    u
}
