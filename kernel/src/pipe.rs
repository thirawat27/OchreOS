//! Pipes: a bounded byte queue with a read end and a write end.
//!
//! Each end is a [`PipeEnd`] shared (through `Arc`) by every descriptor that
//! refers to it, like an open file description: `DUP2` and spawning with
//! stdio share the end, and dropping the last reference closes it. Readers
//! block until data arrives or every write end is closed (end of file);
//! writers block while the pipe is full and get `EPIPE` once every read end
//! is closed. An end can be non-blocking (`EAGAIN` instead of waiting).

use alloc::collections::VecDeque;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use crate::mm::user;
use crate::sched::WaitQueue;
use crate::sync::SpinLock;
use abi::err;

/// Capacity of a pipe in bytes (the same as Linux's default).
pub const CAPACITY: usize = 64 * 1024;

struct State {
    data: VecDeque<u8>,
    readers: usize,
    writers: usize,
}

pub struct Pipe {
    state: SpinLock<State>,
    /// Woken whenever data, space or the number of ends changes.
    wq: WaitQueue,
}

/// Woken on every change of any pipe, so that `poll` can wait on several.
pub static POLL_WQ: WaitQueue = WaitQueue::new();

/// One end of a pipe.
pub struct PipeEnd {
    pipe: Arc<Pipe>,
    pub write: bool,
    pub nonblock: AtomicBool,
    /// Made for a terminal: Linux programs see this end as a tty (`isatty`),
    /// so their stdio is line buffered and output shows up live.
    pub tty: bool,
}

/// Readiness of a pipe end for `poll`.
#[derive(Clone, Copy, Default, Debug)]
pub struct Ready {
    pub readable: bool,
    pub writable: bool,
    /// The other side is closed (no writers for a read end, no readers for a write end).
    pub hangup: bool,
}

/// Create a pipe; returns (read end, write end).
pub fn new(nonblock_read: bool, nonblock_write: bool, tty: bool) -> (Arc<PipeEnd>, Arc<PipeEnd>) {
    let p = Arc::new(Pipe { state: SpinLock::named("pipe", State { data: VecDeque::new(), readers: 1, writers: 1 }), wq: WaitQueue::new() });
    let r = Arc::new(PipeEnd { pipe: p.clone(), write: false, nonblock: AtomicBool::new(nonblock_read), tty });
    let w = Arc::new(PipeEnd { pipe: p, write: true, nonblock: AtomicBool::new(nonblock_write), tty });
    (r, w)
}

impl Pipe {
    fn changed(&self) {
        // Never called with the state lock held (wait conditions take it
        // while holding the wait queue lock).
        self.wq.wake_all();
        POLL_WQ.wake_all();
    }
}

impl PipeEnd {
    fn is_nonblock(&self) -> bool {
        self.nonblock.load(Ordering::Relaxed)
    }

    /// Read up to `max` bytes. Returns an empty vector at end of file.
    pub fn read(&self, max: usize) -> Result<Vec<u8>, isize> {
        if self.write {
            return Err(-err::EBADF);
        }
        if max == 0 {
            return Ok(Vec::new());
        }
        let p = &self.pipe;
        let mut out = Vec::new();
        let mut eof = false;
        let take = |out: &mut Vec<u8>, eof: &mut bool| -> bool {
            let mut s = p.state.lock();
            if !s.data.is_empty() {
                let n = s.data.len().min(max);
                out.extend(s.data.drain(..n));
                return true;
            }
            if s.writers == 0 {
                *eof = true;
                return true;
            }
            false
        };
        if self.is_nonblock() {
            if !take(&mut out, &mut eof) {
                return Err(-err::EAGAIN);
            }
        } else if !p.wq.wait_until_timeout(None, || take(&mut out, &mut eof)) {
            return Err(-err::EINTR); // the process is being killed
        }
        if !out.is_empty() {
            p.changed();
        }
        Ok(out)
    }

    /// Write `data`; blocks (unless non-blocking) until all of it fits.
    /// Returns the number of bytes written, which is short only for a
    /// non-blocking end or when the reader went away part way.
    pub fn write(&self, data: &[u8]) -> Result<usize, isize> {
        if !self.write {
            return Err(-err::EBADF);
        }
        let p = &self.pipe;
        let mut done = 0;
        while done < data.len() {
            let mut broken = false;
            let mut put = || -> bool {
                let mut s = p.state.lock();
                if s.readers == 0 {
                    broken = true;
                    return true;
                }
                let room = CAPACITY.saturating_sub(s.data.len());
                if room == 0 {
                    return false;
                }
                let n = room.min(data.len() - done);
                s.data.extend(&data[done..done + n]);
                done += n;
                true
            };
            let ok = if self.is_nonblock() { put() } else { p.wq.wait_until_timeout(None, &mut put) };
            if broken {
                return if done > 0 { Ok(done) } else { Err(-err::EPIPE) };
            }
            if !ok {
                if self.is_nonblock() {
                    return if done > 0 { Ok(done) } else { Err(-err::EAGAIN) };
                }
                return if done > 0 { Ok(done) } else { Err(-err::EINTR) };
            }
            p.changed();
            if self.is_nonblock() && done < data.len() {
                // Took what fitted; do not wait for more room.
                let full = p.state.lock().data.len() >= CAPACITY;
                if full {
                    break;
                }
            }
        }
        Ok(done)
    }

    /// Bytes waiting to be read.
    pub fn available(&self) -> usize {
        self.pipe.state.lock().data.len()
    }

    pub fn ready(&self) -> Ready {
        let s = self.pipe.state.lock();
        if self.write {
            Ready { readable: false, writable: s.readers == 0 || s.data.len() < CAPACITY, hangup: s.readers == 0 }
        } else {
            Ready { readable: !s.data.is_empty() || s.writers == 0, writable: false, hangup: s.writers == 0 }
        }
    }

    /// `READ` into user memory.
    pub fn read_user(&self, buf: usize, len: usize) -> Result<isize, isize> {
        let data = self.read(len.min(CAPACITY))?;
        user::copy_to_user(buf, &data)?;
        Ok(data.len() as isize)
    }

    /// `WRITE` from user memory.
    pub fn write_user(&self, buf: usize, len: usize) -> Result<isize, isize> {
        let mut done = 0;
        while done < len {
            let n = (len - done).min(CAPACITY);
            let data = user::read_bytes(buf + done, n)?;
            let w = self.write(&data)?;
            done += w;
            if w < n {
                break;
            }
        }
        Ok(done as isize)
    }
}

impl Drop for PipeEnd {
    fn drop(&mut self) {
        {
            let mut s = self.pipe.state.lock();
            if self.write {
                s.writers -= 1;
            } else {
                s.readers -= 1;
                if s.readers == 0 {
                    // Nobody will ever read this: free the memory now.
                    s.data = VecDeque::new();
                }
            }
        }
        self.pipe.changed();
    }
}
