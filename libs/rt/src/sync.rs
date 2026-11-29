//! Futex-based mutex.

use core::cell::UnsafeCell;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicU32, Ordering};

use crate::sys;

pub struct Mutex<T> {
    state: AtomicU32, // 0 unlocked, 1 locked, 2 contended
    data: UnsafeCell<T>,
}

unsafe impl<T: Send> Sync for Mutex<T> {}
unsafe impl<T: Send> Send for Mutex<T> {}

pub struct MutexGuard<'a, T> {
    m: &'a Mutex<T>,
}

impl<T> Mutex<T> {
    pub const fn new(v: T) -> Self {
        Mutex { state: AtomicU32::new(0), data: UnsafeCell::new(v) }
    }
    pub fn lock(&self) -> MutexGuard<'_, T> {
        if self.state.compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed).is_err() {
            while self.state.swap(2, Ordering::Acquire) != 0 {
                sys::call3(sys::FUTEX_WAIT, &self.state as *const _ as usize, 2, usize::MAX);
            }
        }
        MutexGuard { m: self }
    }
}

impl<T> Drop for MutexGuard<'_, T> {
    fn drop(&mut self) {
        if self.m.state.swap(0, Ordering::Release) == 2 {
            sys::call2(sys::FUTEX_WAKE, &self.m.state as *const _ as usize, 1);
        }
    }
}

impl<T> Deref for MutexGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        unsafe { &*self.m.data.get() }
    }
}
impl<T> DerefMut for MutexGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        unsafe { &mut *self.m.data.get() }
    }
}

/// Wakes threads sleeping until something changed (a work queue got work,
/// a result is ready). Waiters read [`seq`](Notify::seq), check their
/// condition, and [`wait`](Notify::wait) with the value they read; any
/// [`notify_all`](Notify::notify_all) after that read wakes them.
pub struct Notify {
    seq: AtomicU32,
}

impl Notify {
    pub const fn new() -> Notify {
        Notify { seq: AtomicU32::new(0) }
    }
    /// The current sequence number.
    pub fn seq(&self) -> u32 {
        self.seq.load(Ordering::Acquire)
    }
    /// Sleep until the sequence is no longer `seen` (returns at once if it
    /// already changed).
    pub fn wait(&self, seen: u32) {
        while self.seq.load(Ordering::Acquire) == seen {
            sys::call3(sys::FUTEX_WAIT, &self.seq as *const _ as usize, seen as usize, usize::MAX);
        }
    }
    /// Wake every waiter.
    pub fn notify_all(&self) {
        self.seq.fetch_add(1, Ordering::Release);
        sys::call2(sys::FUTEX_WAKE, &self.seq as *const _ as usize, usize::MAX);
    }
}

impl Default for Notify {
    fn default() -> Self {
        Self::new()
    }
}
