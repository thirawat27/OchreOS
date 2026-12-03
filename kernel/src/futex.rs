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
    match crate::mm::user::read_val::<u32>(addr) {
        Ok(cur) if cur == val => {}
        other => {
            release(key, q);
            return Err(other.map_or_else(isize::from, |_| -err::EAGAIN));
        }
    }
    let deadline = if timeout_ms == usize::MAX { None } else { Some(crate::hal::now_ns().saturating_add((timeout_ms as u64).saturating_mul(1_000_000))) };
    let ok = q.wait_until_timeout(deadline, || *SEQ.lock().get(&key).unwrap_or(&0) != start_seq);
    release(key, q);
    if ok { Ok(0) } else { Err(-err::ETIMEDOUT) }
}

/// Forget the state of `key` once its last waiter is done with it, so a
/// long-running program that uses locks at ever new addresses (locks inside
/// heap objects) does not grow the tables until it exits.
fn release(key: (u32, usize), q: Arc<WaitQueue>) {
    let mut queues = QUEUES.lock();
    // Two references (the table's and `q`) mean no other waiter or waker
    // holds the queue, and none can take it while the table is locked.
    if Arc::strong_count(&q) == 2 {
        queues.remove(&key);
        SEQ.lock().remove(&key);
    }
}

pub fn wake(addr: usize, _n: usize) -> Result<isize, isize> {
    let pid = crate::proc::current_pid();
    let key = (pid, addr);
    // No queue means nobody waits: a waiter that has not created it yet will
    // read the value the waker already changed and not sleep. Recording a
    // sequence number here would leave an entry for every address ever woken.
    let Some(q) = QUEUES.lock().get(&key).cloned() else { return Ok(0) };
    *SEQ.lock().entry(key).or_insert(0) += 1;
    // How many were waiting (callers such as reader-writer locks decide
    // whom else to wake from it).
    Ok(q.wake_all_count() as isize)
}
