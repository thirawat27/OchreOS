//! Thread-local storage keys. The kernel keeps no per-thread pointer for
//! user programs, so each thread's values live in a table found by its
//! thread id (GETTID). Destructors registered with a key run when a thread
//! started by std ends.

use crate::boxed::Box;
use crate::collections::BTreeMap;
use crate::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use crate::sys::pal::{abi, call};

pub type Key = usize;
pub type Dtor = unsafe extern "C" fn(*mut u8);

const KEYS: usize = 256;

static LOCK: AtomicBool = AtomicBool::new(false);
static NEXT: AtomicUsize = AtomicUsize::new(1);
static mut TABLE: BTreeMap<u32, Box<[*mut u8; KEYS]>> = BTreeMap::new();
static mut DTORS: [Option<Dtor>; KEYS] = [None; KEYS];

fn with<R>(f: impl FnOnce(&mut BTreeMap<u32, Box<[*mut u8; KEYS]>>, &mut [Option<Dtor>; KEYS]) -> R) -> R {
    while LOCK.compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
        core::hint::spin_loop();
    }
    // SAFETY: only touched under LOCK.
    let r = unsafe { f(&mut *(&raw mut TABLE), &mut *(&raw mut DTORS)) };
    LOCK.store(false, Ordering::Release);
    r
}

fn tid() -> u32 {
    call(abi::sys::GETTID, 0, 0, 0) as u32
}

pub fn create(dtor: Option<Dtor>) -> Key {
    let key = NEXT.fetch_add(1, Ordering::Relaxed);
    if key >= KEYS {
        crate::sys::pal::abort_internal();
    }
    with(|_, d| d[key] = dtor);
    key
}

pub unsafe fn set(key: Key, value: *mut u8) {
    let t = tid();
    with(|m, _| m.entry(t).or_insert_with(|| Box::new([core::ptr::null_mut(); KEYS]))[key % KEYS] = value);
}

pub unsafe fn get(key: Key) -> *mut u8 {
    let t = tid();
    with(|m, _| m.get(&t).map_or(core::ptr::null_mut(), |v| v[key % KEYS]))
}

pub unsafe fn destroy(_key: Key) {
    // Keys are few and live as long as the program.
}

/// Run the destructors of the calling thread's values (repeatedly, since a
/// destructor may set others), then forget its table.
pub unsafe fn destroy_tls() {
    let t = tid();
    for _ in 0..5 {
        let pending: crate::vec::Vec<(Dtor, *mut u8)> = with(|m, d| {
            let Some(v) = m.get_mut(&t) else { return crate::vec::Vec::new() };
            let mut out = crate::vec::Vec::new();
            for k in 1..KEYS {
                if !v[k].is_null()
                    && let Some(f) = d[k]
                {
                    out.push((f, v[k]));
                    v[k] = core::ptr::null_mut();
                }
            }
            out
        });
        if pending.is_empty() {
            break;
        }
        for (f, p) in pending {
            unsafe { f(p) };
        }
    }
    with(|m, _| m.remove(&t));
}
