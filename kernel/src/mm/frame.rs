//! Bitmap physical frame allocator (1 bit per 4 KiB frame).

use super::{PAGE_SIZE, align_down, align_up, p2v};
use crate::sync::SpinLock;

struct Bitmap {
    bits: &'static mut [u64],
    nframes: usize,
    free: usize,
    total: usize,
    hint: usize,
}

static FRAMES: SpinLock<Option<Bitmap>> = SpinLock::named("frames", None);

#[derive(Clone, Copy)]
pub struct Region {
    pub base: usize,
    pub len: usize,
}

/// Initialise from the list of usable regions. The bitmap itself is placed in
/// the first region large enough to hold it.
pub fn init(regions: &[Region]) {
    let max = regions.iter().map(|r| r.base + r.len).max().unwrap_or(0);
    let nframes = max / PAGE_SIZE;
    let words = nframes.div_ceil(64);
    let bytes = align_up(words * 8, PAGE_SIZE);
    let host = regions.iter().find(|r| align_up(r.base, PAGE_SIZE) + bytes <= r.base + r.len).expect("no room for frame bitmap");
    let bm_base = align_up(host.base, PAGE_SIZE);
    let bits = unsafe { core::slice::from_raw_parts_mut(p2v(bm_base) as *mut u64, words) };
    bits.fill(!0);
    let mut b = Bitmap { bits, nframes, free: 0, total: 0, hint: 0 };
    for r in regions {
        let s = align_up(r.base, PAGE_SIZE) / PAGE_SIZE;
        let e = align_down(r.base + r.len, PAGE_SIZE) / PAGE_SIZE;
        for f in s..e {
            b.clear(f);
        }
    }
    // Never hand out frame 0, and reserve the bitmap.
    if b.nframes > 0 && !b.test(0) {
        b.set(0);
    }
    for f in bm_base / PAGE_SIZE..(bm_base + bytes) / PAGE_SIZE {
        if !b.test(f) {
            b.set(f);
        }
    }
    b.total = b.free;
    *FRAMES.lock() = Some(b);
}

impl Bitmap {
    #[inline]
    fn test(&self, f: usize) -> bool {
        self.bits[f / 64] & (1 << (f % 64)) != 0
    }
    #[inline]
    fn set(&mut self, f: usize) {
        debug_assert!(!self.test(f));
        self.bits[f / 64] |= 1 << (f % 64);
        self.free -= 1;
    }
    #[inline]
    fn clear(&mut self, f: usize) {
        if self.test(f) {
            self.bits[f / 64] &= !(1 << (f % 64));
            self.free += 1;
        }
    }
    fn alloc_one(&mut self) -> Option<usize> {
        let words = self.bits.len();
        let start = self.hint / 64;
        for i in 0..words {
            let w = (start + i) % words;
            let v = self.bits[w];
            if v != !0 {
                let bit = (!v).trailing_zeros() as usize;
                let f = w * 64 + bit;
                if f >= self.nframes {
                    continue;
                }
                self.set(f);
                self.hint = f + 1;
                return Some(f);
            }
        }
        None
    }
    fn alloc_contig(&mut self, n: usize, align: usize) -> Option<usize> {
        let align = align.max(1);
        let mut f = 0;
        while f + n <= self.nframes {
            if f % align != 0 {
                f = align_up(f, align);
                continue;
            }
            // Skip full words quickly.
            if f % 64 == 0 && self.bits[f / 64] == !0 {
                f += 64;
                continue;
            }
            let mut ok = true;
            for j in 0..n {
                if self.test(f + j) {
                    ok = false;
                    f = align_up(f + j + 1, align);
                    break;
                }
            }
            if ok {
                for j in 0..n {
                    self.set(f + j);
                }
                return Some(f);
            }
        }
        None
    }
}

/// Allocate one frame (contents undefined). Returns its physical address.
pub fn alloc() -> Option<usize> {
    FRAMES.lock().as_mut().unwrap().alloc_one().map(|f| f * PAGE_SIZE)
}

/// Allocate one zeroed frame.
pub fn alloc_zeroed() -> Option<usize> {
    let pa = alloc()?;
    unsafe { core::ptr::write_bytes(p2v(pa) as *mut u8, 0, PAGE_SIZE) };
    Some(pa)
}

/// Allocate `n` physically contiguous frames aligned to `align` bytes.
pub fn alloc_contig(n: usize, align: usize) -> Option<usize> {
    FRAMES.lock().as_mut().unwrap().alloc_contig(n, align / PAGE_SIZE).map(|f| f * PAGE_SIZE)
}

pub fn alloc_contig_zeroed(n: usize, align: usize) -> Option<usize> {
    let pa = alloc_contig(n, align)?;
    unsafe { core::ptr::write_bytes(p2v(pa) as *mut u8, 0, n * PAGE_SIZE) };
    Some(pa)
}

pub fn free(pa: usize) {
    let mut g = FRAMES.lock();
    let b = g.as_mut().unwrap();
    let f = pa / PAGE_SIZE;
    assert!(b.test(f), "double free of frame {:#x}", pa);
    b.clear(f);
}

pub fn free_contig(pa: usize, n: usize) {
    let mut g = FRAMES.lock();
    let b = g.as_mut().unwrap();
    for i in 0..n {
        b.clear(pa / PAGE_SIZE + i);
    }
}

/// Add a region (e.g. reclaimed bootloader memory) to the free pool.
pub fn add_region(r: Region) {
    let mut g = FRAMES.lock();
    let b = g.as_mut().unwrap();
    let s = align_up(r.base, PAGE_SIZE) / PAGE_SIZE;
    let e = (align_down(r.base + r.len, PAGE_SIZE) / PAGE_SIZE).min(b.nframes);
    for f in s..e {
        if b.test(f) {
            b.clear(f);
            b.total += 1;
        }
    }
}

/// (total, free) in bytes.
pub fn stats() -> (usize, usize) {
    let g = FRAMES.lock();
    let b = g.as_ref().unwrap();
    (b.total * PAGE_SIZE, b.free * PAGE_SIZE)
}
