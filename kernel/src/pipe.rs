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

/// Capacity of a pipe in bytes.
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

/// One end of a pipe.
pub struct PipeEnd {
    pipe: Arc<Pipe>,
    write: bool,
    nonblock: AtomicBool,
}

/// Create a pipe; returns (read end, write end).
pub fn new(nonblock_read: bool, nonblock_write: bool) -> (Arc<PipeEnd>, Arc<PipeEnd>) {
    let p = Arc::new(Pipe { state: SpinLock::named("pipe", State { data: VecDeque::new(), readers: 1, writers: 1 }), wq: WaitQueue::new() });
    let r = Arc::new(PipeEnd { pipe: p.clone(), write: false, nonblock: AtomicBool::new(nonblock_read) });
    let w = Arc::new(PipeEnd { pipe: p, write: true, nonblock: AtomicBool::new(nonblock_write) });
    (r, w)
}

impl Pipe {
    fn changed(&self) {
        // Never called with the state lock held (wait conditions take it
        // while holding the wait queue lock).
        self.wq.wake_all();
        crate::poll::notify();
    }
}

impl PipeEnd {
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
        if self.nonblock.load(Ordering::Relaxed) {
            if !take(&mut out, &mut eof) {
                return Err(-err::EAGAIN);
            }
        } else {
            // A signal for this thread ends the wait with EINTR (no data is
            // lost: nothing was taken).
            let woke = p.wq.wait_until_timeout(None, || take(&mut out, &mut eof) || crate::signal::deliverable());
            if !woke || (out.is_empty() && !eof) {
                return Err(-err::EINTR); // killed, or a signal
            }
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
            let nonblock = self.nonblock.load(Ordering::Relaxed);
            let mut signalled = false;
            let ok = if nonblock {
                put()
            } else {
                let woke = p.wq.wait_until_timeout(None, || {
                    put() || {
                        signalled = crate::signal::deliverable();
                        signalled
                    }
                });
                woke && !signalled
            };
            if broken {
                return if done > 0 { Ok(done) } else { Err(-err::EPIPE) };
            }
            if !ok {
                if nonblock {
                    return if done > 0 { Ok(done) } else { Err(-err::EAGAIN) };
                }
                return if done > 0 { Ok(done) } else { Err(-err::EINTR) };
            }
            p.changed();
            if nonblock && done < data.len() {
                // Took what fitted; do not wait for more room.
                let full = p.state.lock().data.len() >= CAPACITY;
                if full {
                    break;
                }
            }
        }
        Ok(done)
    }

    /// Make waiting calls on this end return `EAGAIN` instead (or wait again).
    pub fn set_nonblock(&self, on: bool) {
        self.nonblock.store(on, Ordering::Relaxed);
    }

    pub fn is_write_end(&self) -> bool {
        self.write
    }

    /// `POLL` events of this end: readable (data, or end of file), writable
    /// (room, or the reader is gone, which a write reports as EPIPE).
    pub fn poll_events(&self) -> u16 {
        use abi::poll::{ERR, HUP, IN, OUT};
        let s = self.pipe.state.lock();
        if self.write {
            if s.readers == 0 {
                OUT | ERR
            } else if s.data.len() < CAPACITY {
                OUT
            } else {
                0
            }
        } else {
            let mut e = 0;
            if !s.data.is_empty() {
                e |= IN;
            }
            if s.writers == 0 {
                e |= IN | HUP;
            }
            e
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
            // An error after some chunks went through (a signal, the reader
            // closing) reports what was written, as POSIX asks.
            let w = match self.write(&data) {
                Ok(w) => w,
                Err(_) if done > 0 => break,
                Err(e) => return Err(e),
            };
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
