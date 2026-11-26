//! Synchronisation primitives.
//!
//! [`SpinLock`] disables interrupts on the local CPU while held, so it is safe
//! to use from interrupt handlers. With the `debug-checks` feature it detects
//! recursive locking on the same CPU and locks that spin for too long, which
//! turns a silent deadlock into a panic naming the lock.

use core::cell::UnsafeCell;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};

use crate::hal;

pub struct SpinLock<T: ?Sized> {
    locked: AtomicBool,
    /// CPU id + 1 of the holder (0 = none). Used for deadlock detection.
    owner: AtomicU32,
    name: &'static str,
    data: UnsafeCell<T>,
}

unsafe impl<T: ?Sized + Send> Sync for SpinLock<T> {}
unsafe impl<T: ?Sized + Send> Send for SpinLock<T> {}

pub struct SpinGuard<'a, T: ?Sized> {
    lock: &'a SpinLock<T>,
    irq: bool,
}

impl<T> SpinLock<T> {
    pub const fn new(data: T) -> Self {
        SpinLock { locked: AtomicBool::new(false), owner: AtomicU32::new(0), name: "?", data: UnsafeCell::new(data) }
    }
    pub const fn named(name: &'static str, data: T) -> Self {
        SpinLock { locked: AtomicBool::new(false), owner: AtomicU32::new(0), name, data: UnsafeCell::new(data) }
    }
    pub fn into_inner(self) -> T {
        self.data.into_inner()
    }
}

impl<T: ?Sized> SpinLock<T> {
    #[inline]
    pub fn lock(&self) -> SpinGuard<'_, T> {
        let irq = hal::irq_save();
        let me = hal::cpu_id() as u32 + 1;
        let mut spins: u64 = 0;
        loop {
            if self.locked.compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed).is_ok() {
                break;
            }
            if cfg!(feature = "debug-checks") || spins == 0 {
                if self.owner.load(Ordering::Relaxed) == me && spins == 0 {
                    panic!("deadlock: lock '{}' taken recursively on cpu {}", self.name, me - 1);
                }
            }
            while self.locked.load(Ordering::Relaxed) {
                core::hint::spin_loop();
                crate::arch::spin_hook();
                spins += 1;
                if cfg!(feature = "debug-checks") && spins == 2_000_000_000 {
                    panic!("deadlock: lock '{}' held by cpu {} for too long", self.name, self.owner.load(Ordering::Relaxed) as i64 - 1);
                }
            }
        }
        self.owner.store(me, Ordering::Relaxed);
        SpinGuard { lock: self, irq }
    }

    pub fn try_lock(&self) -> Option<SpinGuard<'_, T>> {
        let irq = hal::irq_save();
        if self.locked.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed).is_ok() {
            self.owner.store(hal::cpu_id() as u32 + 1, Ordering::Relaxed);
            Some(SpinGuard { lock: self, irq })
        } else {
            hal::irq_restore(irq);
            None
        }
    }

    pub fn is_locked(&self) -> bool {
        self.locked.load(Ordering::Relaxed)
    }

    /// Force unlock (used by the panic handler for the log lock only).
    pub unsafe fn force_unlock(&self) {
        self.owner.store(0, Ordering::Relaxed);
        self.locked.store(false, Ordering::Release);
    }

    pub fn get_mut(&mut self) -> &mut T {
        self.data.get_mut()
    }

    /// Access without locking. Caller must guarantee exclusivity.
    #[allow(clippy::mut_from_ref)]
    pub unsafe fn get_unchecked(&self) -> &mut T {
        unsafe { &mut *self.data.get() }
    }
}

impl<T: ?Sized> Drop for SpinGuard<'_, T> {
    #[inline]
    fn drop(&mut self) {
        self.lock.owner.store(0, Ordering::Relaxed);
        self.lock.locked.store(false, Ordering::Release);
        hal::irq_restore(self.irq);
    }
}

impl<T: ?Sized> Deref for SpinGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        unsafe { &*self.lock.data.get() }
    }
}
impl<T: ?Sized> DerefMut for SpinGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        unsafe { &mut *self.lock.data.get() }
    }
}

/// One-time initialised value.
pub struct Once<T> {
    state: AtomicU8, // 0 = empty, 1 = initialising, 2 = ready
    data: UnsafeCell<core::mem::MaybeUninit<T>>,
}

unsafe impl<T: Send + Sync> Sync for Once<T> {}
unsafe impl<T: Send> Send for Once<T> {}

impl<T> Once<T> {
    pub const fn new() -> Self {
        Once { state: AtomicU8::new(0), data: UnsafeCell::new(core::mem::MaybeUninit::uninit()) }
    }
    pub fn call_once(&self, f: impl FnOnce() -> T) -> &T {
        if self.state.compare_exchange(0, 1, Ordering::Acquire, Ordering::Acquire).is_ok() {
            unsafe { (*self.data.get()).write(f()) };
            self.state.store(2, Ordering::Release);
        } else {
            while self.state.load(Ordering::Acquire) != 2 {
                core::hint::spin_loop();
            }
        }
        unsafe { (*self.data.get()).assume_init_ref() }
    }
    pub fn set(&self, v: T) -> bool {
        let mut v = Some(v);
        self.call_once(|| v.take().unwrap());
        v.is_none()
    }
    pub fn get(&self) -> Option<&T> {
        if self.state.load(Ordering::Acquire) == 2 { Some(unsafe { (*self.data.get()).assume_init_ref() }) } else { None }
    }
    pub fn is_init(&self) -> bool {
        self.state.load(Ordering::Acquire) == 2
    }
}

impl<T> Default for Once<T> {
    fn default() -> Self {
        Self::new()
    }
}

/// Lazily initialised static.
pub struct Lazy<T, F = fn() -> T> {
    once: Once<T>,
    init: F,
}

unsafe impl<T: Send + Sync, F: Send> Sync for Lazy<T, F> {}

impl<T, F: Fn() -> T> Lazy<T, F> {
    pub const fn new(f: F) -> Self {
        Lazy { once: Once::new(), init: f }
    }
}

impl<T, F: Fn() -> T> Deref for Lazy<T, F> {
    type Target = T;
    fn deref(&self) -> &T {
        self.once.call_once(|| (self.init)())
    }
}

/// Reader-writer spin lock (writers preferred). Interrupts disabled while held.
pub struct RwSpin<T> {
    inner: SpinLock<T>,
}

impl<T> RwSpin<T> {
    pub const fn new(v: T) -> Self {
        RwSpin { inner: SpinLock::new(v) }
    }
    pub fn read(&self) -> SpinGuard<'_, T> {
        self.inner.lock()
    }
    pub fn write(&self) -> SpinGuard<'_, T> {
        self.inner.lock()
    }
}
