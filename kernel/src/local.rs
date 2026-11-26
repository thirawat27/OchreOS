//! Local stream sockets: two-way byte streams between processes on this
//! machine, found by name (`LOCAL_LISTEN` / `LOCAL_CONNECT` / `LOCAL_ACCEPT`)
//! or made as a connected pair (`SOCKETPAIR`).
//!
//! A connection is two pipes, one per direction, so reading, writing, end of
//! file, `EPIPE`, non-blocking mode, `POLL` and signals behave exactly as on
//! pipes. Names live in a table of their own (they are not files): a name
//! is taken while its listener is open and freed when the listener closes.
//! Connections still waiting in a closed listener's queue are dropped, which
//! their clients see as end of file.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::string::String;
use alloc::sync::{Arc, Weak};
use core::sync::atomic::{AtomicU32, Ordering};

use abi::{err, local};

use crate::mm::user;
use crate::pipe::{self, PipeEnd};
use crate::proc::{self, FdObj};
use crate::sched::WaitQueue;
use crate::sync::SpinLock;

/// One end of a connection.
pub struct Conn {
    rx: Arc<PipeEnd>,
    tx: Arc<PipeEnd>,
    /// Process holding the other end (0 until a connection is accepted).
    peer: Arc<AtomicU32>,
    /// Process holding this end: the same cell as the other end's `peer`.
    me: Arc<AtomicU32>,
}

impl core::fmt::Debug for Conn {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "local::Conn(peer {})", self.peer())
    }
}

impl Conn {
    fn set_nonblock(&self, on: bool) {
        self.rx.set_nonblock(on);
        self.tx.set_nonblock(on);
    }
    pub fn read_user(&self, buf: usize, len: usize) -> Result<isize, isize> {
        self.rx.read_user(buf, len)
    }
    pub fn write_user(&self, buf: usize, len: usize) -> Result<isize, isize> {
        self.tx.write_user(buf, len)
    }
    /// `POLL` events: readable from the incoming pipe, writable to the outgoing one.
    pub fn poll_events(&self) -> u16 {
        use abi::poll::{ERR, HUP, IN, OUT};
        (self.rx.poll_events() & (IN | HUP)) | (self.tx.poll_events() & (OUT | ERR))
    }
    pub fn peer(&self) -> u32 {
        self.peer.load(Ordering::Acquire)
    }
}

/// Two connected ends; `a` belongs to `pid_a`, `b` to `pid_b`.
fn pair(pid_a: u32, pid_b: u32, nonblock_a: bool) -> (Arc<Conn>, Arc<Conn>) {
    let (a_to_b_r, a_to_b_w) = pipe::new(false, nonblock_a);
    let (b_to_a_r, b_to_a_w) = pipe::new(nonblock_a, false);
    let (pa, pb) = (Arc::new(AtomicU32::new(pid_a)), Arc::new(AtomicU32::new(pid_b)));
    let a = Arc::new(Conn { rx: b_to_a_r, tx: a_to_b_w, peer: pb.clone(), me: pa.clone() });
    let b = Arc::new(Conn { rx: a_to_b_r, tx: b_to_a_w, peer: pa, me: pb });
    (a, b)
}

pub struct Listener {
    name: String,
    queue: SpinLock<VecDeque<Arc<Conn>>>,
    backlog: usize,
    /// Woken when a connection arrives.
    wq: WaitQueue,
}

impl core::fmt::Debug for Listener {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "local::Listener({:?})", self.name)
    }
}

impl Listener {
    pub fn poll_events(&self) -> u16 {
        if self.queue.lock().is_empty() { 0 } else { abi::poll::IN }
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        let mut names = NAMES.lock();
        // The entry is this listener's unless the name was taken again after
        // our last reference went (then it upgrades).
        if names.get(&self.name).is_some_and(|w| w.upgrade().is_none()) {
            names.remove(&self.name);
        }
        drop(names);
        // Pending connections are dropped with the queue: their clients read
        // end of file. Pipe ends wake their waiters when they drop, outside
        // any of our locks.
    }
}

static NAMES: SpinLock<BTreeMap<String, Weak<Listener>>> = SpinLock::new(BTreeMap::new());

fn read_name(ptr: usize, len: usize) -> Result<String, isize> {
    if len == 0 {
        return Err(-err::EINVAL);
    }
    if len > local::MAX_NAME {
        return Err(-err::ENAMETOOLONG);
    }
    let s = user::read_str(ptr, len)?;
    if s.contains('\0') {
        return Err(-err::EINVAL);
    }
    Ok(s)
}

fn cur() -> Result<Arc<proc::Process>, isize> {
    proc::current_process().ok_or(-err::ESRCH)
}

/// `LOCAL_LISTEN(name, len, backlog)`.
pub fn sys_listen(name: usize, len: usize, backlog: usize) -> Result<isize, isize> {
    let name = read_name(name, len)?;
    if backlog == 0 || backlog > local::MAX_BACKLOG {
        return Err(-err::EINVAL);
    }
    let p = cur()?;
    let l = Arc::new(Listener { name: name.clone(), queue: SpinLock::new(VecDeque::new()), backlog, wq: WaitQueue::new() });
    {
        let mut names = NAMES.lock();
        if names.get(&name).is_some_and(|w| w.strong_count() > 0) {
            return Err(-err::EADDRINUSE);
        }
        names.insert(name, Arc::downgrade(&l));
    }
    // On failure `l` drops and frees the name again.
    p.alloc_fd(FdObj::Listener(l)).map(|fd| fd as isize)
}

/// `LOCAL_CONNECT(name, len, flags)`.
pub fn sys_connect(name: usize, len: usize, flags: usize) -> Result<isize, isize> {
    let name = read_name(name, len)?;
    if flags & !local::NONBLOCK != 0 {
        return Err(-err::EINVAL);
    }
    let p = cur()?;
    let l = NAMES.lock().get(&name).and_then(|w| w.upgrade()).ok_or(-err::ECONNREFUSED)?;
    // The accepting process is not known yet; `accept` fills it in.
    let (mine, theirs) = pair(p.pid, 0, flags & local::NONBLOCK != 0);
    // Take the descriptor first, so a full table leaves nothing queued.
    let fd = p.alloc_fd(FdObj::Local(mine))?;
    {
        let mut q = l.queue.lock();
        if q.len() >= l.backlog {
            drop(q);
            let _ = p.take_fd(fd);
            return Err(-err::EAGAIN);
        }
        q.push_back(theirs);
    }
    l.wq.wake_all();
    crate::poll::notify();
    Ok(fd as isize)
}

/// `LOCAL_ACCEPT(fd, flags)`.
pub fn sys_accept(fd: usize, flags: usize) -> Result<isize, isize> {
    if flags & !local::NONBLOCK != 0 {
        return Err(-err::EINVAL);
    }
    let p = cur()?;
    let l = match p.get_fd(fd)? {
        FdObj::Listener(l) => l,
        FdObj::Local(_) => return Err(-err::EINVAL), // connected, not listening
        _ => return Err(-err::ENOTSOCK),
    };
    let mut got = None;
    let mut take = || {
        got = l.queue.lock().pop_front();
        got.is_some()
    };
    if flags & local::NONBLOCK != 0 {
        if !take() {
            return Err(-err::EAGAIN);
        }
    } else {
        let woke = l.wq.wait_until_timeout(None, || take() || crate::signal::deliverable());
        if !woke || got.is_none() {
            return Err(-err::EINTR);
        }
    }
    let c = got.ok_or(-err::EINTR)?;
    c.set_nonblock(flags & local::NONBLOCK != 0);
    // Tell the client who accepted.
    match p.alloc_fd(FdObj::Local(c.clone())) {
        Ok(n) => {
            c.me.store(p.pid, Ordering::Release);
            Ok(n as isize)
        }
        Err(e) => {
            // Put it back for a later accept with a free descriptor.
            l.queue.lock().push_front(c);
            Err(e)
        }
    }
}

/// `SOCKETPAIR(out, flags)`.
pub fn sys_socketpair(out: usize, flags: usize) -> Result<isize, isize> {
    if flags & !local::NONBLOCK != 0 {
        return Err(-err::EINVAL);
    }
    let p = cur()?;
    let (a, b) = pair(p.pid, p.pid, flags & local::NONBLOCK != 0);
    b.set_nonblock(flags & local::NONBLOCK != 0);
    let fa = p.alloc_fd(FdObj::Local(a))?;
    let fb = match p.alloc_fd(FdObj::Local(b)) {
        Ok(f) => f,
        Err(e) => {
            let _ = p.take_fd(fa);
            return Err(e);
        }
    };
    if let Err(f) = user::write_val(out, &[fa as u32, fb as u32]) {
        let _ = p.take_fd(fa);
        let _ = p.take_fd(fb);
        return Err(f.into());
    }
    Ok(0)
}

/// `LOCAL_PEER(fd)`.
pub fn sys_peer(fd: usize) -> Result<isize, isize> {
    match cur()?.get_fd(fd)? {
        FdObj::Local(c) => Ok(c.peer() as isize),
        FdObj::Listener(_) => Err(-err::ENOTCONN),
        _ => Err(-err::ENOTSOCK),
    }
}
