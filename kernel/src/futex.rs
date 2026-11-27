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

/// Drop the futex state of a process that is being torn down (all its
/// threads are gone, so nobody waits on these queues any more). Without this
/// both tables would grow with every process that ever used a lock.
pub fn process_exited(pid: u32) {
    let range = (pid, 0)..=(pid, usize::MAX);
    let keys: alloc::vec::Vec<(u32, usize)> = QUEUES.lock().range(range.clone()).map(|(k, _)| *k).collect();
    {
        let mut q = QUEUES.lock();
        for k in &keys {
            q.remove(k);
        }
    }
    let mut s = SEQ.lock();
    let seq_keys: alloc::vec::Vec<(u32, usize)> = s.range(range).map(|(k, _)| *k).collect();
    for k in seq_keys {
        s.remove(&k);
    }
}

pub fn wait(addr: usize, val: u32, timeout_ms: usize) -> Result<isize, isize> {
    if !addr.is_multiple_of(4) {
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
    let deadline = if timeout_ms == usize::MAX { None } else { Some(crate::hal::now_ns().saturating_add((timeout_ms as u64).saturating_mul(1_000_000))) };
    let ok = q.wait_until_timeout(deadline, || *SEQ.lock().get(&key).unwrap_or(&0) != start_seq);
    if ok { Ok(0) } else { Err(-err::ETIMEDOUT) }
}

pub fn wake(addr: usize, _n: usize) -> Result<isize, isize> {
    let pid = crate::proc::current_pid();
    let key = (pid, addr);
    *SEQ.lock().entry(key).or_insert(0) += 1;
    let q = QUEUES.lock().get(&key).cloned();
    // How many were waiting (callers such as reader-writer locks decide
    // whom else to wake from it).
    Ok(q.map_or(0, |q| q.wake_all_count()) as isize)
}
