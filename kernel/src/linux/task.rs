//! Linux process, thread, signal, time and system information calls.

use alloc::sync::Arc;
use core::sync::atomic::Ordering;

use super::LinuxProc;
use super::nr::Sys;
use crate::hal::TrapFrame;
use crate::mm::user;
use crate::proc::{self, Process};
use crate::sched;
use abi::err;

type R = Result<isize, isize>;

const CLONE_VM: usize = 0x100;
const CLONE_THREAD: usize = 0x1_0000;
const CLONE_SETTLS: usize = 0x8_0000;
const CLONE_PARENT_SETTID: usize = 0x10_0000;
const CLONE_CHILD_CLEARTID: usize = 0x20_0000;
const CLONE_CHILD_SETTID: usize = 0x100_0000;

const SIGKILL: usize = 9;
const SIGPIPE: usize = 13;
const SIGSTOP: usize = 19;
const SIG_IGN: u64 = 1;

pub fn dispatch(p: &Arc<Process>, lx: &LinuxProc, s: Sys, a: [usize; 6], f: &mut TrapFrame) -> R {
    match s {
        Sys::exit => exit_thread(p, a[0] as i32),
        Sys::exit_group => proc::exit_current(a[0] as i32 & 0xff),
        Sys::getpid => Ok(p.pid as isize),
        Sys::gettid => Ok(sched::current_tid() as isize),
        Sys::getppid => Ok(p.ppid as isize),
        Sys::getuid | Sys::geteuid | Sys::getgid | Sys::getegid => Ok(0),
        Sys::setuid | Sys::setgid | Sys::setpgid => Ok(0),
        Sys::getpgrp | Sys::getsid | Sys::setsid => Ok(p.pid as isize),
        Sys::getpgid => Ok(if a[0] == 0 { p.pid as isize } else { a[0] as isize }),
        Sys::getgroups => Ok(0),
        Sys::set_tid_address => {
            if let Some(t) = sched::current() {
                t.clear_child_tid.store(a[0], Ordering::Relaxed);
            }
            Ok(sched::current_tid() as isize)
        }
        Sys::set_robust_list => Ok(0),
        Sys::clone => clone(p, a, f),
        #[cfg(target_arch = "x86_64")]
        Sys::arch_prctl => arch_prctl(a[0], a[1]),
        Sys::prctl => prctl(p, a[0], a[1]),
        Sys::futex => futex(a[0], a[1], a[2] as u32, a[3], a[5] as u32),
        Sys::sched_yield => {
            sched::yield_now();
            Ok(0)
        }
        Sys::sched_getaffinity => affinity(a[1], a[2]),
        Sys::sched_setaffinity => Ok(0),
        Sys::getcpu => {
            if a[0] != 0 {
                user::write_val(a[0], &(crate::hal::cpu_id() as u32))?;
            }
            if a[1] != 0 {
                user::write_val(a[1], &0u32)?;
            }
            Ok(0)
        }
        Sys::getpriority => Ok(20), // nice 0, in the kernel's 40-nice encoding
        Sys::setpriority => Ok(0),
        // ---- signals (remembered, never delivered asynchronously)
        Sys::rt_sigaction => sigaction(lx, a[0], a[1], a[2], a[3]),
        Sys::rt_sigprocmask => sigprocmask(lx, a[0], a[1], a[2], a[3]),
        Sys::sigaltstack => sigaltstack(lx, a[0], a[1]),
        Sys::kill => kill(p, lx, a[0] as i32 as isize, a[1]),
        Sys::tkill => signal_self(p, lx, a[1]),
        Sys::tgkill => {
            if a[0] as u32 != p.pid {
                kill(p, lx, a[0] as i32 as isize, a[2])
            } else {
                signal_self(p, lx, a[2])
            }
        }
        Sys::pause => {
            while !proc::current_killed() {
                sched::sleep_ms(1000);
            }
            Err(-err::EINTR)
        }
        Sys::wait4 | Sys::waitid => Err(-err::ECHILD),
        // ---- time
        Sys::clock_gettime => clock_gettime(p, a[0] as i32, a[1]),
        Sys::clock_getres => {
            if a[1] != 0 {
                user::write_val(a[1], &[0i64, 1])?;
            }
            Ok(0)
        }
        Sys::gettimeofday => {
            if a[0] != 0 {
                let (s, ns) = realtime();
                user::write_val(a[0], &[s as i64, (ns / 1000) as i64])?;
            }
            Ok(0)
        }
        Sys::time => {
            let s = realtime().0 as i64;
            if a[0] != 0 {
                user::write_val(a[0], &s)?;
            }
            Ok(s as isize)
        }
        Sys::nanosleep => sleep(0, 0, a[0], a[1]),
        Sys::clock_nanosleep => sleep(a[0] as i32, a[1], a[2], a[3]),
        Sys::times => {
            let ticks = |ns: u64| (ns / 10_000_000) as i64;
            if a[0] != 0 {
                user::write_val(a[0], &[ticks(p.cpu_ns.load(Ordering::Relaxed)), 0, 0, 0])?;
            }
            Ok(ticks(crate::hal::now_ns()) as isize)
        }
        Sys::getrusage => {
            let mut ru = [0i64; 18];
            let cpu = p.cpu_ns.load(Ordering::Relaxed);
            ru[0] = (cpu / 1_000_000_000) as i64;
            ru[1] = ((cpu / 1000) % 1_000_000) as i64;
            ru[4] = p.aspace.lock().resident_kb() as i64; // ru_maxrss
            user::write_val(a[1], &ru)?;
            Ok(0)
        }
        // ---- system information
        Sys::uname => uname(a[0]),
        Sys::sysinfo => sysinfo(a[0]),
        Sys::getrandom => getrandom(a[0], a[1]),
        Sys::getrlimit => rlimit(a[0], 0, a[1]),
        Sys::setrlimit => Ok(0),
        Sys::prlimit64 => {
            if a[0] != 0 && a[0] as u32 != p.pid {
                return Err(-err::ESRCH);
            }
            rlimit(a[1], a[2], a[3])
        }
        _ => Err(super::UNHANDLED),
    }
}

// ---- threads ---------------------------------------------------------------------

/// Linux `exit`: end the calling thread (the process if it is the last one).
fn exit_thread(p: &Process, code: i32) -> ! {
    if let Some(t) = sched::current() {
        let a = t.clear_child_tid.swap(0, Ordering::Relaxed);
        drop(t);
        if a != 0 {
            // Tell a joining thread (pthread_join waits on this futex).
            let _ = user::write_val(a, &0u32);
            crate::futex::wake_count(a);
        }
    }
    if p.live_threads.load(Ordering::Acquire) <= 1 {
        proc::exit_current(code & 0xff);
    }
    sched::exit_thread()
}

/// `clone` for threads: `CLONE_VM | CLONE_THREAD` with a new stack and TLS.
/// Creating processes (`fork`, `vfork`, `posix_spawn`) is not supported.
fn clone(p: &Process, a: [usize; 6], f: &TrapFrame) -> R {
    let flags = a[0];
    let newsp = a[1];
    let parent_tid = a[2];
    // The argument order differs: x86_64 has (child_tid, tls), the generic
    // table (AArch64) has (tls, child_tid).
    #[cfg(target_arch = "x86_64")]
    let (child_tid, tls) = (a[3], a[4]);
    #[cfg(target_arch = "aarch64")]
    let (tls, child_tid) = (a[3], a[4]);
    if flags & (CLONE_VM | CLONE_THREAD) != CLONE_VM | CLONE_THREAD {
        super::note_once("clone", "only threads can be created (no fork/vfork)");
        return Err(-err::ENOSYS);
    }
    let tls = if flags & CLONE_SETTLS != 0 {
        if tls >= abi::layout::USER_MAX {
            return Err(-err::EINVAL);
        }
        tls
    } else {
        current_tls()
    };
    let mut frame = *f;
    frame.set_return(0);
    if newsp != 0 {
        frame.set_sp(newsp);
    }
    let clear = if flags & CLONE_CHILD_CLEARTID != 0 { child_tid } else { 0 };
    let t = proc::thread_create_frame(frame, tls, clear)?;
    let tid = t.tid;
    if flags & CLONE_PARENT_SETTID != 0 && parent_tid != 0 {
        let _ = user::write_val(parent_tid, &tid);
    }
    if flags & CLONE_CHILD_SETTID != 0 && child_tid != 0 {
        let _ = user::write_val(child_tid, &tid);
    }
    let _ = p;
    sched::start(t);
    Ok(tid as isize)
}

/// The calling thread's user thread pointer.
fn current_tls() -> usize {
    crate::arch::user_tls_save().unwrap_or_else(|| sched::current().map(|t| t.tls.load(Ordering::Relaxed)).unwrap_or(0))
}

#[cfg(target_arch = "x86_64")]
fn arch_prctl(code: usize, addr: usize) -> R {
    const ARCH_SET_FS: usize = 0x1002;
    const ARCH_GET_FS: usize = 0x1003;
    match code {
        ARCH_SET_FS => {
            if addr >= abi::layout::USER_MAX {
                return Err(-err::EPERM);
            }
            let irq = crate::hal::irq_save();
            if let Some(t) = sched::current() {
                t.tls.store(addr, Ordering::Relaxed);
            }
            crate::arch::user_tls_load(addr);
            crate::hal::irq_restore(irq);
            Ok(0)
        }
        ARCH_GET_FS => {
            user::write_val(addr, &(current_tls() as u64))?;
            Ok(0)
        }
        _ => Err(-err::EINVAL),
    }
}

fn prctl(p: &Process, op: usize, arg: usize) -> R {
    const PR_SET_NAME: usize = 15;
    const PR_GET_NAME: usize = 16;
    match op {
        PR_SET_NAME => Ok(0),
        PR_GET_NAME => {
            let mut b = [0u8; 16];
            let n = p.name.len().min(15);
            b[..n].copy_from_slice(&p.name.as_bytes()[..n]);
            user::copy_to_user(arg, &b)?;
            Ok(0)
        }
        _ => Err(-err::EINVAL),
    }
}

/// Linux futex operations on top of the kernel futex (per-process keys).
fn futex(addr: usize, op: usize, val: u32, timeout: usize, val3: u32) -> R {
    const FUTEX_WAIT: usize = 0;
    const FUTEX_WAKE: usize = 1;
    const FUTEX_REQUEUE: usize = 3;
    const FUTEX_CMP_REQUEUE: usize = 4;
    const FUTEX_WAIT_BITSET: usize = 9;
    const FUTEX_WAKE_BITSET: usize = 10;
    const FUTEX_CLOCK_REALTIME: usize = 256;
    let cmd = op & 0x7f;
    match cmd {
        FUTEX_WAIT | FUTEX_WAIT_BITSET => {
            let ms = if timeout == 0 {
                usize::MAX
            } else {
                let ts: [i64; 2] = user::read_val(timeout)?;
                if ts[0] < 0 || !(0..1_000_000_000).contains(&ts[1]) {
                    return Err(-err::EINVAL);
                }
                let mut ns = (ts[0] as u64).saturating_mul(1_000_000_000).saturating_add(ts[1] as u64);
                if cmd == FUTEX_WAIT_BITSET {
                    // Absolute time on CLOCK_MONOTONIC (or REALTIME if asked).
                    let now = if op & FUTEX_CLOCK_REALTIME != 0 {
                        let (s, n) = realtime();
                        s * 1_000_000_000 + n
                    } else {
                        crate::hal::now_ns()
                    };
                    ns = ns.saturating_sub(now);
                }
                ns.div_ceil(1_000_000).min(usize::MAX as u64 - 1) as usize
            };
            match crate::futex::wait(addr, val, ms) {
                Err(e) if e == -err::ETIMEDOUT && proc::current_killed() => Err(-err::EINTR),
                r => r,
            }
        }
        FUTEX_WAKE | FUTEX_WAKE_BITSET => {
            if addr % 4 != 0 {
                return Err(-err::EINVAL);
            }
            Ok(crate::futex::wake_count(addr).min(val as usize) as isize)
        }
        FUTEX_REQUEUE | FUTEX_CMP_REQUEUE => {
            if cmd == FUTEX_CMP_REQUEUE && user::read_val::<u32>(addr)? != val3 {
                return Err(-err::EAGAIN);
            }
            // Waking everyone instead of requeueing is allowed: waiters
            // re-check their condition.
            Ok(crate::futex::wake_count(addr) as isize)
        }
        _ => {
            super::note_once("futex", "operation not supported");
            Err(-err::ENOSYS)
        }
    }
}

fn affinity(len: usize, mask: usize) -> R {
    if len < 8 {
        return Err(-err::EINVAL);
    }
    let n = crate::percpu::online_count().clamp(1, 64);
    let bits: u64 = if n == 64 { u64::MAX } else { (1u64 << n) - 1 };
    user::write_val(mask, &bits)?;
    Ok(8)
}

// ---- signals ---------------------------------------------------------------------

fn sigaction(lx: &LinuxProc, sig: usize, act: usize, old: usize, size: usize) -> R {
    if !(1..=64).contains(&sig) || size != 8 {
        return Err(-err::EINVAL);
    }
    if act != 0 && (sig == SIGKILL || sig == SIGSTOP) {
        return Err(-err::EINVAL);
    }
    let new: Option<[u64; 4]> = if act != 0 { Some(user::read_val(act)?) } else { None };
    let prev = {
        let mut s = lx.sig.lock();
        let prev = s.actions[sig];
        if let Some(n) = new {
            s.actions[sig] = n;
        }
        prev
    };
    if old != 0 {
        user::write_val(old, &prev)?;
    }
    Ok(0)
}

fn sigprocmask(lx: &LinuxProc, how: usize, set: usize, old: usize, size: usize) -> R {
    if size != 8 {
        return Err(-err::EINVAL);
    }
    let new: Option<u64> = if set != 0 { Some(user::read_val(set)?) } else { None };
    let prev = {
        let mut s = lx.sig.lock();
        let prev = s.mask;
        if let Some(n) = new {
            s.mask = match how {
                0 => prev | n,
                1 => prev & !n,
                2 => n,
                _ => return Err(-err::EINVAL),
            };
        }
        prev
    };
    if old != 0 {
        user::write_val(old, &prev)?;
    }
    Ok(0)
}

fn sigaltstack(lx: &LinuxProc, ss: usize, old: usize) -> R {
    let new: Option<[u64; 3]> = if ss != 0 { Some(user::read_val(ss)?) } else { None };
    let prev = {
        let mut s = lx.sig.lock();
        let prev = s.altstack;
        if let Some(n) = new {
            s.altstack = (n[0], n[1] as u32, n[2]);
        }
        prev
    };
    if old != 0 {
        user::write_val(old, &[prev.0, prev.1 as u64, prev.2])?;
    }
    Ok(0)
}

/// Whether the default action of `sig` is to terminate the process.
fn fatal_by_default(sig: usize) -> bool {
    !matches!(sig, 17 | 18 | 19 | 20 | 21 | 22 | 23 | 28) // CHLD CONT STOP TSTP TTIN TTOU URG WINCH
}

/// A signal sent to the calling process. Handlers cannot run (there is no
/// signal delivery), so a signal either is ignored or ends the process.
fn signal_self(p: &Process, lx: &LinuxProc, sig: usize) -> R {
    if sig == 0 {
        return Ok(0);
    }
    if sig > 64 {
        return Err(-err::EINVAL);
    }
    let handler = lx.sig.lock().actions[sig][0];
    if sig != SIGKILL && (handler == SIG_IGN || !fatal_by_default(sig)) {
        return Ok(0);
    }
    if sig != SIGKILL && handler != 0 {
        super::note_once("signal", "handlers are not run; the signal is ignored");
        return Ok(0);
    }
    klog!("linux: pid {} ({}) terminated by signal {}", p.pid, p.name, sig);
    proc::exit_current(128 + sig as i32)
}

fn kill(p: &Process, lx: &LinuxProc, pid: isize, sig: usize) -> R {
    if pid == 0 || pid == -1 || pid == p.pid as isize || pid == -(p.pid as isize) {
        return signal_self(p, lx, sig);
    }
    let target = proc::get(pid.unsigned_abs() as u32).ok_or(-err::ESRCH)?;
    if sig == 0 || !fatal_by_default(sig) {
        return Ok(0);
    }
    proc::kill(target.pid).map(|_| 0)
}

/// Writing to a pipe without readers: `SIGPIPE`, which ends the process
/// unless it is ignored or handled (then the write fails with `EPIPE`).
pub fn broken_pipe(p: &Process) {
    if let Some(lx) = p.linux.as_deref() {
        let (handler, masked) = {
            let s = lx.sig.lock();
            (s.actions[SIGPIPE][0], s.mask & (1 << (SIGPIPE - 1)) != 0)
        };
        if handler == 0 && !masked {
            proc::exit_current(128 + SIGPIPE as i32);
        }
    }
}

// ---- time ------------------------------------------------------------------------

/// Wall clock as (seconds, nanoseconds).
fn realtime() -> (u64, u64) {
    let ns = crate::hal::now_ns();
    (crate::time::unix_time(), ns % 1_000_000_000)
}

fn clock_gettime(p: &Process, clk: i32, out: usize) -> R {
    const CLOCK_REALTIME: i32 = 0;
    const CLOCK_PROCESS_CPUTIME_ID: i32 = 2;
    const CLOCK_THREAD_CPUTIME_ID: i32 = 3;
    const CLOCK_REALTIME_COARSE: i32 = 5;
    const CLOCK_TAI: i32 = 11;
    let (s, ns) = match clk {
        CLOCK_REALTIME | CLOCK_REALTIME_COARSE | CLOCK_TAI => realtime(),
        CLOCK_PROCESS_CPUTIME_ID | CLOCK_THREAD_CPUTIME_ID => {
            let c = p.cpu_ns.load(Ordering::Relaxed);
            (c / 1_000_000_000, c % 1_000_000_000)
        }
        1 | 4 | 6 | 7 | 8 | 9 => {
            // MONOTONIC, MONOTONIC_RAW, MONOTONIC_COARSE, BOOTTIME (+ALARM variants)
            let n = crate::hal::now_ns();
            (n / 1_000_000_000, n % 1_000_000_000)
        }
        c if c < 0 => {
            // Per-thread / per-process CPU clocks encoded in the id.
            let c = p.cpu_ns.load(Ordering::Relaxed);
            (c / 1_000_000_000, c % 1_000_000_000)
        }
        _ => return Err(-err::EINVAL),
    };
    user::write_val(out, &[s as i64, ns as i64])?;
    Ok(0)
}

fn sleep(clk: i32, flags: usize, req: usize, rem: usize) -> R {
    const TIMER_ABSTIME: usize = 1;
    let ts: [i64; 2] = user::read_val(req)?;
    if ts[0] < 0 || !(0..1_000_000_000).contains(&ts[1]) {
        return Err(-err::EINVAL);
    }
    let want = (ts[0] as u64).saturating_mul(1_000_000_000).saturating_add(ts[1] as u64);
    let now = crate::hal::now_ns();
    let deadline = if flags & TIMER_ABSTIME != 0 {
        if clk == 0 {
            let (s, n) = realtime();
            now.saturating_add(want.saturating_sub(s * 1_000_000_000 + n))
        } else {
            want
        }
    } else {
        now.saturating_add(want)
    };
    sched::sleep_until(deadline);
    if proc::current_killed() {
        if rem != 0 && flags & TIMER_ABSTIME == 0 {
            let left = deadline.saturating_sub(crate::hal::now_ns());
            let _ = user::write_val(rem, &[(left / 1_000_000_000) as i64, (left % 1_000_000_000) as i64]);
        }
        return Err(-err::EINTR);
    }
    Ok(0)
}

// ---- system information ----------------------------------------------------------

fn uname(out: usize) -> R {
    let mut b = [0u8; 65 * 6];
    let fields: [&str; 6] = ["Ochre", "ochre", "6.1.0-ochre", abi::VERSION, crate::arch::NAME, "(none)"];
    for (i, f) in fields.iter().enumerate() {
        let n = f.len().min(64);
        b[i * 65..i * 65 + n].copy_from_slice(&f.as_bytes()[..n]);
    }
    user::copy_to_user(out, &b)?;
    Ok(0)
}

fn sysinfo(out: usize) -> R {
    let (total, free) = crate::mm::frame::stats();
    let mut b = [0u8; 112];
    let mut put = |off: usize, v: u64| b[off..off + 8].copy_from_slice(&v.to_le_bytes());
    put(0, crate::hal::now_ns() / 1_000_000_000);
    put(32, total as u64);
    put(40, free as u64);
    b[80..82].copy_from_slice(&(proc::all().len().min(u16::MAX as usize) as u16).to_le_bytes());
    b[104..108].copy_from_slice(&1u32.to_le_bytes()); // mem_unit: bytes
    user::copy_to_user(out, &b)?;
    Ok(0)
}

fn getrandom(buf: usize, len: usize) -> R {
    let len = len.min(32 << 20);
    let mut tmp = [0u8; 256];
    let mut done = 0;
    while done < len {
        let n = (len - done).min(tmp.len());
        crate::random::fill(&mut tmp[..n]);
        user::copy_to_user(buf + done, &tmp[..n])?;
        done += n;
    }
    Ok(len as isize)
}

/// `getrlimit` / `prlimit64` (new limits are accepted and ignored).
fn rlimit(res: usize, _new: usize, old: usize) -> R {
    const RLIMIT_STACK: usize = 3;
    const RLIMIT_NOFILE: usize = 7;
    const INF: u64 = u64::MAX;
    if res > 15 {
        return Err(-err::EINVAL);
    }
    let v: [u64; 2] = match res {
        RLIMIT_STACK => [8 << 20, INF],
        RLIMIT_NOFILE => [proc::MAX_FDS as u64, proc::MAX_FDS as u64],
        _ => [INF, INF],
    };
    if old != 0 {
        user::write_val(old, &v)?;
    }
    Ok(0)
}
