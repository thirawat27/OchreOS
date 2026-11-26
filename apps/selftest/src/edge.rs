//! Edge cases of the system call interface: malformed arguments must give an
//! error code (never a crash of the caller or a kernel panic), and partial or
//! oversized memory requests must change exactly what they name.
//!
//! `selftest edge` runs these checks on their own; the boot self-test runs
//! them as part of `selftest: PASS`.

use alloc::vec;
use core::sync::atomic::{AtomicU32, Ordering};

use rt::abi::{err, mmap};
use rt::{println, proc, sys};

const PAGE: usize = 4096;

/// Every check: (name, passed).
pub fn checks() -> [(&'static str, bool); 10] {
    [
        ("bad UTF-8 path -> EINVAL", crate::run(&["badutf8"]) == 0),
        ("oversized spawn args -> E2BIG", oversized_args()),
        ("partial munmap keeps the rest", partial_munmap()),
        ("unmapped hole faults", unmapped_hole_faults()),
        ("huge munmap/mprotect -> EINVAL", huge_lengths()),
        ("munmap of nothing -> EINVAL", munmap_nothing()),
        ("futex wait, huge timeout", futex_huge_timeout()),
        ("process wait, huge timeout", wait_huge_timeout()),
        ("timer limit per process", timer_limit()),
        ("huge /tmp write -> ENOSPC", crate::run(&["tmphuge"]) == 0),
    ]
}

/// `selftest edge`: run the checks and print each result.
pub fn run_all() -> i32 {
    let mut fails = 0;
    for (name, ok) in checks() {
        println!("selftest: {:<28} {}", name, if ok { "ok" } else { "FAILED" });
        fails += !ok as i32;
    }
    println!("edge: {}", if fails == 0 { "PASS" } else { "FAIL" });
    fails
}

/// Child: open a path that is not UTF-8. The kernel must answer EINVAL and
/// leave the process alive (it used to treat this like a bad pointer and
/// kill it).
pub fn bad_utf8_path() -> i32 {
    let path = [b'/', b't', b'm', b'p', b'/', 0xff, 0xfe];
    let r = sys::call3(sys::OPEN, path.as_ptr() as usize, path.len(), 0);
    if r == -err::EINVAL { 0 } else { 1 }
}

/// Child: write one byte far past the end of a file in the RAM file system.
/// It must be refused (the kernel used to panic: the size overflowed, or it
/// tried to allocate the whole range); the file stays usable.
pub fn tmp_huge_write() -> i32 {
    let mut fails = huge_write("/tmp/huge-write", true);
    if rt::fs::stat("/home").is_ok() {
        // ext4 may hold a sparse file up to its block limit (16 TiB with 4 KiB
        // blocks), so only offsets beyond it must be refused.
        fails += huge_write("/home/.selftest-huge-write", false);
    }
    fails
}

fn huge_write(path: &str, ram: bool) -> i32 {
    use rt::abi::{open, seek};
    let Ok(f) = rt::fs::File::open(path, open::READ | open::WRITE | open::CREATE | open::TRUNCATE) else { return 2 };
    let mut bad = 0;
    let offsets: &[i64] = if ram { &[1 << 62, i64::MAX - 1, 1 << 40] } else { &[1 << 62, i64::MAX - 1] };
    for &off in offsets {
        if f.seek(off, seek::SET).is_err() {
            continue; // refusing the seek is fine too
        }
        if f.write(b"x").is_ok() {
            println!("selftest: tmphuge: {}: write at {:#x} was not refused", path, off);
            bad += 1;
        }
    }
    let ok = f.seek(0, seek::SET) == Ok(0) && f.write(b"still fine") == Ok(10) && f.stat().is_ok_and(|s| s.size == 10);
    if !ok {
        println!("selftest: tmphuge: {}: file not usable afterwards", path);
    }
    drop(f);
    let _ = rt::fs::remove(path);
    if ok && bad == 0 { 0 } else { 1 }
}

/// Spawning with an argument list longer than the kernel accepts is refused
/// as a whole (it used to be cut silently).
fn oversized_args() -> bool {
    let path = b"/sys/apps/selftest";
    let args = vec![b'x'; 5000];
    let r = sys::call4(sys::SPAWN, path.as_ptr() as usize, path.len(), args.as_ptr() as usize, args.len());
    r == -err::E2BIG
}

fn pattern(page: usize) -> u32 {
    0x5a5a_0000 | page as u32
}

/// Map four pages and fill each with its pattern.
fn four_pages() -> Option<usize> {
    let a = rt::heap::mmap(4 * PAGE, mmap::READ | mmap::WRITE)?;
    for p in 0..4 {
        unsafe { ((a + p * PAGE) as *mut u32).write_volatile(pattern(p)) };
    }
    Some(a)
}

/// Unmapping the second of four pages leaves the other three mapped with
/// their contents (the whole area used to disappear).
fn partial_munmap() -> bool {
    let Some(a) = four_pages() else { return false };
    let r = sys::call2(sys::MUNMAP, a + PAGE, PAGE);
    let kept = [0, 2, 3].iter().all(|&p| unsafe { ((a + p * PAGE) as *const u32).read_volatile() } == pattern(p));
    sys::call2(sys::MUNMAP, a, 4 * PAGE);
    r == 0 && kept
}

/// Child: touch the page that was unmapped from the middle of an area.
pub fn touch_unmapped_hole() -> i32 {
    let Some(a) = four_pages() else { return 2 };
    sys::call2(sys::MUNMAP, a + PAGE, PAGE);
    unsafe { ((a + PAGE) as *mut u32).write_volatile(1) };
    1 // not reached: the write faults
}

fn unmapped_hole_faults() -> bool {
    crate::run(&["munmaphole"]) == -(100 + rt::abi::fault::PAGE_FAULT)
}

/// Lengths that overflow the address arithmetic are rejected and change
/// nothing (they used to wrap around, or panic a kernel built with overflow
/// checks).
fn huge_lengths() -> bool {
    let Some(a) = four_pages() else { return false };
    let unmap = sys::call2(sys::MUNMAP, a, usize::MAX - 100);
    let protect = sys::call3(sys::MPROTECT, a, usize::MAX - 100, mmap::READ);
    let intact = (0..4).all(|p| unsafe { ((a + p * PAGE) as *const u32).read_volatile() } == pattern(p));
    sys::call2(sys::MUNMAP, a, 4 * PAGE);
    unmap == -err::EINVAL && protect == -err::EINVAL && intact
}

/// Unmapping a range where nothing is mapped, or a misaligned or empty one, fails.
fn munmap_nothing() -> bool {
    let Some(a) = rt::heap::mmap(PAGE, mmap::READ | mmap::WRITE) else { return false };
    sys::call2(sys::MUNMAP, a, PAGE);
    let again = sys::call2(sys::MUNMAP, a, PAGE);
    let misaligned = sys::call2(sys::MUNMAP, a + 1, PAGE);
    let empty = sys::call2(sys::MUNMAP, a, 0);
    again == -err::EINVAL && misaligned == -err::EINVAL && empty == -err::EINVAL
}

static FUTEX_WORD: AtomicU32 = AtomicU32::new(0);
static FUTEX_RESULT: AtomicU32 = AtomicU32::new(u32::MAX);

/// A futex wait with a timeout too large to add to the clock must wait (and
/// be woken), not time out at once from a wrapped deadline.
fn futex_huge_timeout() -> bool {
    FUTEX_WORD.store(0, Ordering::SeqCst);
    FUTEX_RESULT.store(u32::MAX, Ordering::SeqCst);
    let addr = FUTEX_WORD.as_ptr() as usize;
    if rt::thread::spawn(move || {
        let r = sys::call3(sys::FUTEX_WAIT, addr, 0, usize::MAX - 1);
        FUTEX_RESULT.store(r as u32, Ordering::SeqCst);
    })
    .is_err()
    {
        return false;
    }
    // Let the thread block, check it is still waiting, then wake it.
    rt::time::sleep_ms(100);
    let still_waiting = FUTEX_RESULT.load(Ordering::SeqCst) == u32::MAX;
    FUTEX_WORD.store(1, Ordering::SeqCst);
    sys::call2(sys::FUTEX_WAKE, addr, 1);
    let end = rt::time::uptime_ms() + 5000;
    while FUTEX_RESULT.load(Ordering::SeqCst) == u32::MAX && rt::time::uptime_ms() < end {
        rt::time::sleep_ms(5);
    }
    still_waiting && FUTEX_RESULT.load(Ordering::SeqCst) == 0
}

/// Waiting for a process with a timeout too large to add to the clock must
/// wait for the process (here: until it is killed), not time out at once.
fn wait_huge_timeout() -> bool {
    let Ok(pid) = proc::spawn("/sys/apps/selftest", &["spin"]) else { return false };
    if rt::thread::spawn(move || {
        rt::time::sleep_ms(100);
        let _ = proc::kill(pid);
    })
    .is_err()
    {
        let _ = proc::kill(pid);
        return false;
    }
    let t0 = rt::time::uptime_ms();
    let r = sys::call3(sys::WAIT, pid as usize, usize::MAX - 1, 0);
    r == 0 && rt::time::uptime_ms() - t0 >= 50
}

/// A process cannot create timers without limit, and a huge interval is
/// accepted without overflowing the next-expiry time.
fn timer_limit() -> bool {
    const IDS: usize = 1000;
    let mut refused = false;
    let mut set = 0;
    for id in 0..IDS {
        match sys::call2(sys::TIMER_SET, IDS + id, usize::MAX / 2) {
            0 => set += 1,
            r if r == -err::EAGAIN => {
                refused = true;
                break;
            }
            _ => break,
        }
    }
    for id in 0..IDS {
        sys::call2(sys::TIMER_SET, IDS + id, 0);
    }
    // Without a window server (very early boot) there are no timers at all.
    let wm_absent = set == 0 && !refused;
    wm_absent || (refused && set > 0)
}
