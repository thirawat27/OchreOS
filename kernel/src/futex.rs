//! Futexes for userspace locks (used by `rt` mutexes and condvars).

use alloc::collections::BTreeMap;
use alloc::sync::Arc;

use crate::sched::WaitQueue;
use crate::sync::SpinLock;
use abi::err;

static QUEUES: SpinLock<BTreeMap<(u32, usize), Arc<WaitQueue>>> = SpinLock::named("futex", BTreeMap::new());
static SEQ: SpinLock<BTreeMap<(u32, usize), u64>> = SpinLock::named("futexseq", BTreeMap::new());

fn queue(key: (u32, usize)) -> Arc<WaitQueue> {
    QUEUES.lock().entry(key).or_insert_with(|| Arc::new(WaitQueue::new())).clone()
}

pub fn wait(addr: usize, val: u32, timeout_ms: usize) -> Result<isize, isize> {
    if addr % 4 != 0 {
        return Err(-err::EINVAL);
    }
    let pid = crate::proc::current_pid();
    let key = (pid, addr);
    let q = queue(key);
    let start_seq = *SEQ.lock().get(&key).unwrap_or(&0);
    let cur: u32 = crate::mm::user::read_val(addr)?;
    if cur != val {
        return Err(-err::EAGAIN);
    }
    let deadline = if timeout_ms == usize::MAX { None } else { Some(crate::hal::now_ns() + timeout_ms as u64 * 1_000_000) };
    let ok = q.wait_until_timeout(deadline, || *SEQ.lock().get(&key).unwrap_or(&0) != start_seq);
    if ok { Ok(0) } else { Err(-err::ETIMEDOUT) }
}

pub fn wake(addr: usize, _n: usize) -> Result<isize, isize> {
    let pid = crate::proc::current_pid();
    let key = (pid, addr);
    *SEQ.lock().entry(key).or_insert(0) += 1;
    let q = QUEUES.lock().get(&key).cloned();
    if let Some(q) = q {
        q.wake_all();
    }
    Ok(0)
}

/// Like [`wake`], returning how many threads were waiting (Linux `FUTEX_WAKE`
/// reports that). All waiters are woken; futex users tolerate spurious wake-ups.
pub fn wake_count(addr: usize) -> usize {
    let pid = crate::proc::current_pid();
    let key = (pid, addr);
    *SEQ.lock().entry(key).or_insert(0) += 1;
    let q = QUEUES.lock().get(&key).cloned();
    match q {
        Some(q) => {
            let n = q.waiters();
            q.wake_all();
            n
        }
        None => 0,
    }
}
