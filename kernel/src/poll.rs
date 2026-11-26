//! `POLL`: wait until any of several descriptors is ready.
//!
//! Every place that changes the readiness of a pipe or a socket calls
//! [`notify`], which wakes all pollers; each re-checks its own descriptors.
//! Simple and race-free (the check runs under the wait-queue lock, so a change
//! between the check and the sleep is never missed) at the cost of waking
//! pollers that did not care, which is cheap at desktop scale.
//!
//! Regular files are always ready (as on other systems); audio streams are
//! reported writable. A descriptor that is not open gives `NVAL`, a negative
//! descriptor is skipped. `ERR`, `HUP` and `NVAL` are reported even when not
//! asked for. A signal for the caller ends the wait with `EINTR`.

use alloc::vec::Vec;

use abi::poll::{MAX_FDS, NVAL, OUT};
use abi::{PollFd, err};

use crate::mm::user;
use crate::proc::{self, FdObj};
use crate::sched::WaitQueue;

static POLL_WQ: WaitQueue = WaitQueue::new();

/// Something a poller may be waiting for changed.
pub fn notify() {
    POLL_WQ.wake_all();
}

/// Events of one descriptor of the calling process.
fn events_of(fd: i32) -> u16 {
    let Some(p) = proc::current_process() else { return NVAL };
    let Ok(obj) = p.get_fd(fd as usize) else { return NVAL };
    match obj {
        FdObj::File(_) => abi::poll::IN | OUT,
        FdObj::Audio(_) => OUT,
        FdObj::Pipe(end) => end.poll_events(),
        FdObj::Socket(id) => crate::net::poll_events(id),
        FdObj::Shm(_) => abi::poll::IN | OUT,
        FdObj::Local(c) => c.poll_events(),
        FdObj::Listener(l) => l.poll_events(),
        FdObj::Pty(e) => e.poll_events(),
    }
}

/// Fill in `revents`; returns how many entries have any.
fn scan(fds: &mut [PollFd]) -> usize {
    use abi::poll::{ERR, HUP};
    let mut n = 0;
    for f in fds.iter_mut() {
        f.revents = 0;
        if f.fd < 0 {
            continue;
        }
        let e = events_of(f.fd);
        f.revents = e & (f.events | ERR | HUP | NVAL);
        if f.revents != 0 {
            n += 1;
        }
    }
    n
}

/// `POLL(fds, count, timeout_ms)`.
pub fn sys_poll(ptr: usize, count: usize, timeout_ms: usize) -> Result<isize, isize> {
    if count > MAX_FDS {
        return Err(-err::EINVAL);
    }
    let mut fds: Vec<PollFd> = Vec::with_capacity(count);
    for i in 0..count {
        fds.push(user::read_val(ptr + i * core::mem::size_of::<PollFd>())?);
    }
    let deadline = match timeout_ms {
        usize::MAX => None,
        ms => Some(crate::hal::now_ns().saturating_add((ms as u64).saturating_mul(1_000_000))),
    };
    let mut ready = 0;
    let mut interrupted = false;
    POLL_WQ.wait_until_timeout(deadline, || {
        ready = scan(&mut fds);
        interrupted = ready == 0 && (crate::signal::deliverable() || proc::current_killed());
        ready > 0 || interrupted || timeout_ms == 0
    });
    if ready == 0 {
        // Timed out (or no wait at all): report the final state.
        ready = scan(&mut fds);
    }
    if ready == 0 && interrupted {
        return Err(-err::EINTR);
    }
    if count > 0 {
        user::write_slice(ptr, &fds)?;
    }
    Ok(ready as isize)
}
