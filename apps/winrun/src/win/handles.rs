//! Kernel object handles (files, console, find searches, threads, events, mutexes).
//!
//! A HANDLE is `BASE + 4 * slot`. Slots 0..3 are the console's standard input,
//! output and error. Objects that threads wait on are reference counted so a
//! waiter keeps working after the handle is closed.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

use rt::sync::Mutex;

pub const BASE: usize = 0x100;
pub const STDIN: usize = BASE;
pub const STDOUT: usize = BASE + 4;
pub const STDERR: usize = BASE + 8;
pub const INVALID: usize = usize::MAX;
/// GetCurrentProcess() / GetCurrentThread() pseudo handles.
pub const CURRENT_PROCESS: usize = usize::MAX;
pub const CURRENT_THREAD: usize = usize::MAX - 1;

/// Something a thread can wait for: threads, events, mutexes, semaphores.
pub struct Waitable {
    /// Futex word: bumped on every state change.
    pub seq: AtomicU32,
    pub state: Mutex<WaitState>,
}

pub struct WaitState {
    pub kind: WaitKind,
    /// Signalled (event set / thread finished) or available count (semaphore).
    pub count: u32,
    /// Owning thread and recursion for mutexes.
    pub owner: u32,
    pub recursion: u32,
    /// Exit code for threads.
    pub code: u32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum WaitKind {
    Thread,
    ManualEvent,
    AutoEvent,
    Mutex,
    Semaphore { max: u32 },
}

impl Waitable {
    pub fn new(kind: WaitKind, count: u32) -> Arc<Waitable> {
        Arc::new(Waitable { seq: AtomicU32::new(0), state: Mutex::new(WaitState { kind, count, owner: 0, recursion: 0, code: 259 }) })
    }

    /// Try to acquire (consume the signal) for thread `tid`. Returns true on success.
    pub fn try_acquire(&self, tid: u32) -> bool {
        let mut s = self.state.lock();
        match s.kind {
            WaitKind::Thread | WaitKind::ManualEvent => s.count > 0,
            WaitKind::AutoEvent => {
                if s.count > 0 {
                    s.count = 0;
                    true
                } else {
                    false
                }
            }
            WaitKind::Semaphore { .. } => {
                if s.count > 0 {
                    s.count -= 1;
                    true
                } else {
                    false
                }
            }
            WaitKind::Mutex => {
                if s.owner == 0 || s.owner == tid {
                    s.owner = tid;
                    s.recursion += 1;
                    true
                } else {
                    false
                }
            }
        }
    }

    /// Wake every waiter after a state change.
    pub fn notify(&self) {
        self.seq.fetch_add(1, Ordering::Release);
        rt::sys::call2(rt::sys::FUTEX_WAKE, &self.seq as *const AtomicU32 as usize, usize::MAX);
    }

    /// Wait until acquired or `ms` elapsed (u32::MAX = forever). Returns true if acquired.
    pub fn wait(&self, tid: u32, ms: u32) -> bool {
        let deadline = if ms == u32::MAX { u64::MAX } else { rt::time::uptime_ms() + ms as u64 };
        loop {
            let seen = self.seq.load(Ordering::Acquire);
            if self.try_acquire(tid) {
                return true;
            }
            let now = rt::time::uptime_ms();
            if now >= deadline {
                return false;
            }
            let left = if deadline == u64::MAX { usize::MAX } else { (deadline - now) as usize };
            rt::sys::call3(rt::sys::FUTEX_WAIT, &self.seq as *const AtomicU32 as usize, seen as usize, left);
        }
    }
}

/// One entry of a FindFirstFile search.
#[derive(Clone)]
pub struct FoundFile {
    pub name: String,
    pub size: u64,
    pub mtime: u64,
    pub dir: bool,
}

pub enum Obj {
    /// 0 = input, 1 = output, 2 = error.
    Console(u8),
    File { fd: usize, path: String, append: bool, delete_on_close: bool },
    Find { entries: Vec<FoundFile>, pos: usize },
    Wait(Arc<Waitable>),
    /// A private heap from HeapCreate (all heaps share one allocator).
    Heap,
    /// The NUL device: writes are discarded, reads return end of file.
    Null,
}

impl Drop for Obj {
    fn drop(&mut self) {
        if let Obj::File { fd, path, delete_on_close, .. } = self {
            rt::sys::call1(rt::sys::CLOSE, *fd);
            if *delete_on_close {
                let _ = rt::fs::remove(path);
            }
        }
    }
}

pub static TABLE: Mutex<Vec<Option<Obj>>> = Mutex::new(Vec::new());

/// Create the three console handles (call once at start).
pub fn init() {
    let mut t = TABLE.lock();
    t.clear();
    t.push(Some(Obj::Console(0)));
    t.push(Some(Obj::Console(1)));
    t.push(Some(Obj::Console(2)));
}

fn slot(h: usize) -> Option<usize> {
    if h < BASE || (h - BASE) % 4 != 0 {
        return None;
    }
    Some((h - BASE) / 4)
}

/// Store an object and return its handle.
pub fn insert(o: Obj) -> usize {
    let mut t = TABLE.lock();
    let i = match t.iter().skip(3).position(|e| e.is_none()) {
        Some(i) => i + 3,
        None => {
            t.push(None);
            t.len() - 1
        }
    };
    t[i] = Some(o);
    BASE + 4 * i
}

/// Remove a handle. Console handles stay valid. Returns false for an invalid handle.
pub fn close(h: usize) -> bool {
    let Some(i) = slot(h) else { return false };
    let old = {
        let mut t = TABLE.lock();
        match t.get_mut(i) {
            Some(e @ Some(_)) if i >= 3 => e.take(),
            Some(Some(_)) => return true,
            _ => return false,
        }
    };
    drop(old); // closes files outside the lock
    true
}

/// What a handle refers to, copied out so the caller does not hold the table lock.
#[derive(Clone)]
pub enum Kind {
    Console(u8),
    File { fd: usize, append: bool },
    Wait(Arc<Waitable>),
    Find,
    Heap,
    Null,
}

pub fn kind(h: usize) -> Option<Kind> {
    let i = slot(h)?;
    let t = TABLE.lock();
    Some(match t.get(i)?.as_ref()? {
        Obj::Console(n) => Kind::Console(*n),
        Obj::File { fd, append, .. } => Kind::File { fd: *fd, append: *append },
        Obj::Wait(w) => Kind::Wait(w.clone()),
        Obj::Find { .. } => Kind::Find,
        Obj::Heap => Kind::Heap,
        Obj::Null => Kind::Null,
    })
}

/// Run `f` on the object behind `h` while holding the table lock.
pub fn with<R>(h: usize, f: impl FnOnce(&mut Obj) -> R) -> Option<R> {
    let i = slot(h)?;
    let mut t = TABLE.lock();
    t.get_mut(i)?.as_mut().map(f)
}

/// The path of a file handle.
pub fn file_path(h: usize) -> Option<String> {
    with(h, |o| if let Obj::File { path, .. } = o { Some(path.clone()) } else { None }).flatten()
}
