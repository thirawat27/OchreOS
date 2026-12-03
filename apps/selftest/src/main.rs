//! Power-on self test: checks process isolation, preemption, W^X, the
//! kernel's pointer validation and pipes. Run at boot; result goes to the kernel log.
#![no_std]
#![no_main]

extern crate alloc;

mod disks;
mod edge;
mod files;
mod fonts;
mod locals;
mod netcalls;
mod notes;
mod perms;
mod polls;
mod ptys;
mod shm;
mod signals;

use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};
use rt::{println, proc};

rt::entry!(main);

/// True if every check passed; otherwise logs the first that failed.
pub(crate) fn check_all(name: &str, checks: &[bool]) -> bool {
    match checks.iter().position(|ok| !ok) {
        None => true,
        Some(i) => {
            rt::println!("selftest: {}: check {} failed", name, i);
            false
        }
    }
}

fn main() -> i32 {
    let args = rt::args();
    if !args.is_empty() {
        // Children crash on purpose: no crash dialog for them.
        rt::sys::call1(rt::sys::PROC_FLAGS, 1);
    }
    match args.first().map(|s| s.as_str()) {
        Some("print") => print_loop(args.get(1).map(|s| s.as_str()).unwrap_or("?")),
        Some("nx") => exec_data(),
        Some("badptr") => bad_pointer(),
        Some("null") => unsafe { core::ptr::write_volatile(8 as *mut u32, 1) },
        Some("wx") => {
            // Asking for a writable+executable mapping must be refused.
            let r = rt::sys::call2(rt::sys::MMAP, 4096, abi_w_x());
            return if r == -rt::abi::err::EINVAL { 0 } else { 1 };
        }
        Some("float") => return float_work(),
        Some("threads") => return threads(),
        Some("notify") => return notify(),
        Some("notes") => return notes::run(),
        Some("post") => return notes::post(args.get(1).is_some_and(|a| a == "quiet")),
        Some("jit") => return jit(),
        Some("jitwrite") => {
            // Writing to code after it was made executable must fault (W^X).
            let a = rt::heap::mmap(4096, rt::abi::mmap::READ | rt::abi::mmap::WRITE).unwrap();
            let _ = rt::mprotect(a, 4096, rt::abi::mmap::READ | rt::abi::mmap::EXEC);
            unsafe { core::ptr::write_volatile(a as *mut u8, 0) };
            return 1;
        }
        Some("spin") => loop {
            core::hint::spin_loop();
        },
        Some("cat") => return cat(),
        Some("stress") => return stress(args.get(1).and_then(|s| s.parse().ok()).unwrap_or(20)),
        Some("badutf8") => return edge::bad_utf8_path(),
        Some("munmaphole") => return edge::touch_unmapped_hole(),
        Some("tmphuge") => return edge::tmp_huge_write(),
        Some("files-cwd") => return files::cwd_child(),
        Some("shm-child") => return shm::child(),
        // `selftest diskcheck MOUNT [repair]`: the Recovery app's disk check, without the UI.
        Some("diskcheck") => {
            let mount = args.get(1).map(|s| s.as_str()).unwrap_or("/home");
            let repair = args.get(2).is_some_and(|s| s == "repair");
            let flags = if repair { rt::abi::disk_check::REPAIR | rt::abi::disk_check::FREE_LOST } else { 0 };
            return match rt::disk_check(mount, flags) {
                Ok(text) => {
                    for l in text.lines().take(40) {
                        println!("diskcheck: {}", l);
                    }
                    println!("diskcheck: done {} {}", mount, if repair { "repair" } else { "check" });
                    0
                }
                Err(e) => {
                    println!("diskcheck: {}: error {}", mount, rt::abi::err::name(e));
                    1
                }
            };
        }
        Some("edge") => return edge::run_all(),
        Some("wmstats") => return wm_stats_report(),
        Some("idle") => return idle_report(args.get(1).and_then(|s| s.parse().ok()).unwrap_or(10)),
        Some(n) if n.starts_with("sig-") => return signals::child(n),
        Some(n) if n.starts_with("poll-") => return polls::child(n),
        Some(n) if n.starts_with("local-") => return locals::child(n, &args[1..]),
        Some(n) if n.starts_with("pty-") => return ptys::child(n),
        Some("perm-user") => return perms::user_child(),
        Some("disk-user") => return disks::user_child(),
        Some("perm-signal") => return perms::signal_child(args.get(1).and_then(|p| p.parse().ok())),
        Some("perm-elevate") => return perms::elevate_child(args.get(1).map(|s| s.as_str())),
        Some("expect") => return expect_file(args.get(1).map(|s| s.as_str()).unwrap_or(""), &args[2.min(args.len())..].join(" ")),
        _ => return orchestrate(),
    }
    0
}

/// `selftest expect PATH TEXT`: report on the kernel log whether the file
/// contains the text (for scripted tests, which can only read the log).
fn expect_file(path: &str, text: &str) -> i32 {
    match rt::fs::read(path) {
        Ok(d) if !text.is_empty() && core::str::from_utf8(&d).is_ok_and(|s| s.contains(text)) => {
            println!("expect: ok {}", path);
            0
        }
        Ok(d) => {
            println!("expect: FAIL {} ({} bytes, text not found)", path, d.len());
            1
        }
        Err(e) => {
            println!("expect: FAIL {} (error {})", path, e);
            1
        }
    }
}

/// Copy standard input to standard output until end of file.
fn cat() -> i32 {
    let mut buf = [0u8; 256];
    loop {
        match rt::fs::read_fd(0, &mut buf) {
            Ok(0) => return 0,
            Ok(n) => rt::print!("{}", core::str::from_utf8(&buf[..n]).unwrap_or("?")),
            Err(_) => return 1,
        }
    }
}

/// Run `selftest cat` with pipes as its stdin and stdout (the stdout end
/// passed through a descriptor made with DUP2) and check the round trip.
fn pipe_roundtrip() -> bool {
    const MSG: &[u8] = b"through a pipe\n";
    let Ok((in_r, in_w)) = proc::pipe(0) else { return false };
    let Ok((out_r, out_w)) = proc::pipe(0) else { return false };
    let dup = 20;
    let dup_ok = proc::dup2(out_w, dup) == Ok(dup);
    rt::fs::close_fd(out_w);
    let child = proc::spawn_ex("/sys/apps/selftest", &["cat"], "", [in_r as i32, dup as i32, dup as i32]);
    // The child holds its own references to its ends.
    rt::fs::close_fd(in_r);
    rt::fs::close_fd(dup);
    let sent = child.is_ok() && rt::fs::write_fd(in_w, MSG) == Ok(MSG.len());
    rt::fs::close_fd(in_w);
    let mut got = Vec::new();
    let mut buf = [0u8; 256];
    while let Ok(n @ 1..) = rt::fs::read_fd(out_r, &mut buf) {
        got.extend_from_slice(&buf[..n]);
    }
    rt::fs::close_fd(out_r);
    let Ok(pid) = child else { return false };
    proc::wait(pid) == Ok(0) && dup_ok && sent && got == MSG
}

fn abi_w_x() -> usize {
    rt::abi::mmap::READ | rt::abi::mmap::WRITE | rt::abi::mmap::EXEC
}

fn print_loop(tag: &str) {
    for i in 0..5 {
        println!("selftest: {} {}", tag, i);
        // Busy work so that preemption (not sleeping) interleaves the two.
        let t = rt::time::uptime_ms();
        while rt::time::uptime_ms() < t + 15 {
            core::hint::spin_loop();
        }
    }
}

fn exec_data() {
    #[cfg(target_arch = "x86_64")]
    let code: Vec<u8> = alloc::vec![0xc3]; // ret
    #[cfg(target_arch = "aarch64")]
    let code: Vec<u8> = alloc::vec![0xc0, 0x03, 0x5f, 0xd6]; // ret
    let f: extern "C" fn() = unsafe { core::mem::transmute(code.as_ptr()) };
    f();
    println!("selftest: executed data page (W^X broken!)");
}

fn bad_pointer() {
    #[cfg(target_arch = "x86_64")]
    let kptr = 0xffff_8000_0000_1000usize;
    #[cfg(target_arch = "aarch64")]
    let kptr = 0xffff_0000_0000_1000usize;
    rt::sys::call2(rt::sys::LOG, kptr, 64);
    println!("selftest: kernel accepted a kernel pointer!");
}

fn float_work() -> i32 {
    // Two processes doing FP concurrently must not corrupt each other's registers.
    let mut x = 1.0f64;
    for i in 0..200_000 {
        x = x * 1.000001 + (i as f64) * 1e-9;
    }
    let expect = {
        let mut y = 1.0f64;
        for i in 0..200_000 {
            y = y * 1.000001 + (i as f64) * 1e-9;
        }
        y
    };
    if (x - expect).abs() < 1e-12 { 0 } else { 2 }
}

/// Write a tiny function into a RW page, flip it to RX with mprotect, call it.
fn jit() -> i32 {
    #[cfg(target_arch = "x86_64")]
    let code: &[u8] = &[0xb8, 42, 0, 0, 0, 0xc3]; // mov eax, 42; ret
    #[cfg(target_arch = "aarch64")]
    let code: &[u8] = &[0x40, 0x05, 0x80, 0x52, 0xc0, 0x03, 0x5f, 0xd6]; // mov w0, #42; ret
    let Some(a) = rt::heap::mmap(4096, rt::abi::mmap::READ | rt::abi::mmap::WRITE) else { return 2 };
    unsafe { core::ptr::copy_nonoverlapping(code.as_ptr(), a as *mut u8, code.len()) };
    if rt::mprotect(a, 4096, rt::abi::mmap::READ | rt::abi::mmap::EXEC).is_err() {
        return 3;
    }
    let f: extern "C" fn() -> u32 = unsafe { core::mem::transmute(a) };
    if f() == 42 { 0 } else { 4 }
}

static COUNTER: rt::sync::Mutex<u32> = rt::sync::Mutex::new(0);
static DONE: AtomicU32 = AtomicU32::new(0);

fn threads() -> i32 {
    for _ in 0..4 {
        rt::thread::spawn(|| {
            for _ in 0..1000 {
                *COUNTER.lock() += 1;
            }
            DONE.fetch_add(1, Ordering::SeqCst);
        })
        .ok();
    }
    let start = rt::time::uptime_ms();
    while DONE.load(Ordering::SeqCst) < 4 && rt::time::uptime_ms() < start + 10_000 {
        rt::time::sleep_ms(5);
    }
    println!("selftest: threads finished in {} ms (done={})", rt::time::uptime_ms() - start, DONE.load(Ordering::SeqCst));
    if *COUNTER.lock() == 4000 { 0 } else { 3 }
}

static NOTIFY: rt::sync::Notify = rt::sync::Notify::new();
static FLAG: AtomicU32 = AtomicU32::new(0);
static WOKEN: AtomicU32 = AtomicU32::new(0);
static DEEP: AtomicU32 = AtomicU32::new(0);

/// A thread sleeping on a `Notify` wakes when notified (and sees what was
/// published before); a thread with a 1 MiB stack can use most of it.
fn notify() -> i32 {
    let seen = NOTIFY.seq();
    rt::thread::spawn(move || {
        let mut s = seen;
        while FLAG.load(Ordering::Acquire) == 0 {
            NOTIFY.wait(s);
            s = NOTIFY.seq();
        }
        WOKEN.store(1, Ordering::Release);
    })
    .ok();
    rt::thread::spawn_with_stack(1 << 20, || {
        let mut buf = [0u8; 900 * 1024];
        for (i, b) in buf.iter_mut().enumerate().step_by(4096) {
            *b = i as u8;
        }
        DEEP.store(core::hint::black_box(&buf)[4096] as u32 + 1, Ordering::Release);
    })
    .ok();
    rt::time::sleep_ms(50);
    FLAG.store(1, Ordering::Release);
    NOTIFY.notify_all();
    let start = rt::time::uptime_ms();
    while (WOKEN.load(Ordering::Acquire) == 0 || DEEP.load(Ordering::Acquire) == 0) && rt::time::uptime_ms() < start + 2000 {
        rt::time::sleep_ms(5);
    }
    let ok = WOKEN.load(Ordering::Acquire) == 1 && DEEP.load(Ordering::Acquire) == 1;
    if ok { 0 } else { 5 }
}

// ---- stress test (`selftest stress [seconds]`) --------------------------------------------

static STOP: AtomicU32 = AtomicU32::new(0);
static ERRORS: AtomicU32 = AtomicU32::new(0);
static OPS: AtomicU32 = AtomicU32::new(0);
static SHARED: rt::sync::Mutex<u64> = rt::sync::Mutex::new(0);
static EXPECT: AtomicU32 = AtomicU32::new(0);

fn rng(state: &mut u32) -> u32 {
    *state ^= *state << 13;
    *state ^= *state >> 17;
    *state ^= *state << 5;
    *state
}

/// One worker: heap churn with verification, mmap/munmap, futex contention,
/// floating point, and file I/O on /tmp, until `STOP` is set.
fn stress_worker(id: u32) {
    let mut seed = 0x9e37_79b9u32 ^ id.wrapping_mul(2654435761);
    let mut round = 0u32;
    while STOP.load(Ordering::Relaxed) == 0 {
        round += 1;
        // heap: allocate, fill with a pattern, verify, free
        let n = 1 + (rng(&mut seed) % 60_000) as usize;
        let tag = (rng(&mut seed) & 0xff) as u8;
        let mut v: Vec<u8> = alloc::vec![0; n];
        for (i, b) in v.iter_mut().enumerate() {
            *b = tag.wrapping_add(i as u8);
        }
        if v.iter().enumerate().any(|(i, &b)| b != tag.wrapping_add(i as u8)) {
            ERRORS.fetch_add(1, Ordering::Relaxed);
        }
        drop(v);
        // mmap / write / verify / munmap
        if round.is_multiple_of(4) {
            let len = 4096 * (1 + (rng(&mut seed) % 8) as usize);
            match rt::heap::mmap(len, rt::abi::mmap::READ | rt::abi::mmap::WRITE) {
                Some(a) => {
                    let p = a as *mut u32;
                    let words = len / 4;
                    for i in 0..words {
                        unsafe { p.add(i).write_volatile(i as u32 ^ id) };
                    }
                    if (0..words).any(|i| unsafe { p.add(i).read_volatile() } != i as u32 ^ id) {
                        ERRORS.fetch_add(1, Ordering::Relaxed);
                    }
                    rt::heap::munmap(a, len);
                }
                None => {
                    ERRORS.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
        // futex mutex contention
        for _ in 0..50 {
            *SHARED.lock() += 1;
            EXPECT.fetch_add(1, Ordering::SeqCst);
        }
        // floating point must survive preemption
        let mut x = 1.0f64 + id as f64;
        for _ in 0..200 {
            x = x * 1.0000001 + 0.5;
        }
        if x.is_nan() || x <= 1.0 {
            ERRORS.fetch_add(1, Ordering::Relaxed);
        }
        // file I/O in the RAM filesystem
        if round.is_multiple_of(8) {
            let path = alloc::format!("/tmp/stress-{}", id);
            let data = alloc::vec![id as u8; 3000 + (rng(&mut seed) % 5000) as usize];
            if rt::fs::write(&path, &data).is_err() || rt::fs::read(&path).map(|r| r != data).unwrap_or(true) {
                ERRORS.fetch_add(1, Ordering::Relaxed);
            }
            let _ = rt::fs::remove(&path);
        }
        OPS.fetch_add(1, Ordering::Relaxed);
        if round.is_multiple_of(16) {
            rt::time::sleep_ms(1);
        }
    }
    DONE.fetch_add(1, Ordering::SeqCst);
}

fn stress(seconds: u64) -> i32 {
    const WORKERS: u32 = 8;
    println!("stress: {} workers for {} s", WORKERS, seconds);
    for id in 0..WORKERS {
        if rt::thread::spawn(move || stress_worker(id)).is_err() {
            println!("stress: cannot start worker {}", id);
            return 1;
        }
    }
    // Meanwhile: start short-lived children and kill runaway ones.
    let t0 = rt::time::uptime_ms();
    let (mut spawned, mut killed) = (0u32, 0u32);
    while rt::time::uptime_ms() < t0 + seconds * 1000 {
        if let Ok(pid) = proc::spawn("/sys/apps/selftest", &["float"]) {
            spawned += 1;
            if proc::wait(pid) != Ok(0) {
                ERRORS.fetch_add(1, Ordering::Relaxed);
            }
        }
        if let Ok(pid) = proc::spawn("/sys/apps/selftest", &["spin"]) {
            spawned += 1;
            rt::time::sleep_ms(20);
            if proc::kill(pid).is_ok() {
                killed += 1;
            }
            let _ = proc::wait(pid);
        }
    }
    STOP.store(1, Ordering::SeqCst);
    let end = rt::time::uptime_ms() + 15_000;
    while DONE.load(Ordering::SeqCst) < WORKERS && rt::time::uptime_ms() < end {
        rt::time::sleep_ms(5);
    }
    let done = DONE.load(Ordering::SeqCst);
    let shared = *SHARED.lock();
    let expect = EXPECT.load(Ordering::SeqCst) as u64;
    let errors = ERRORS.load(Ordering::SeqCst);
    println!(
        "stress: {} worker rounds, {} children started ({} killed), mutex {}/{}, errors {}, workers done {}/{}",
        OPS.load(Ordering::Relaxed),
        spawned,
        killed,
        shared,
        expect,
        errors,
        done,
        WORKERS
    );
    if errors == 0 && done == WORKERS && shared == expect {
        println!("stress: PASS");
        0
    } else {
        println!("stress: FAIL");
        1
    }
}

/// Play 0.5 s of a 440 Hz sine as 44.1 kHz mono (so the kernel has to
/// resample and upmix). With a 250 ms stream buffer the writes can only
/// finish if the device really consumes samples in real time.
fn audio_tone() -> bool {
    let info = rt::audio::info();
    let name_len = info.driver.iter().position(|&b| b == 0).unwrap_or(info.driver.len());
    let name = core::str::from_utf8(&info.driver[..name_len]).unwrap_or("?");
    const RATE: u32 = 44100;
    let Ok(s) = rt::audio::Stream::open(RATE, 1) else {
        println!("selftest: audio open failed");
        return false;
    };
    // Sine by rotating a unit vector; cos/sin of the small step angle by Taylor series.
    let w = 2.0 * core::f64::consts::PI * 440.0 / RATE as f64;
    let (cw, sw) = (1.0 - w * w / 2.0 + w * w * w * w / 24.0, w - w * w * w / 6.0 + w * w * w * w * w / 120.0);
    let (mut c, mut sn) = (1.0f64, 0.0f64);
    let n = RATE as usize / 2;
    let mut buf: Vec<i16> = Vec::with_capacity(n);
    for _ in 0..n {
        buf.push((sn * 12000.0) as i16);
        (c, sn) = (c * cw - sn * sw, sn * cw + c * sw);
    }
    let t = rt::time::uptime_ms();
    let mut done = 0;
    while done < n {
        match s.write(&buf[done..]) {
            Ok(k) if k > 0 => done += k,
            _ => break,
        }
    }
    let ms = rt::time::uptime_ms() - t;
    drop(s); // the queued tail plays out after close
    println!("selftest: audio {} {} Hz {} ch: wrote {}/{} frames in {} ms", name, info.rate, info.channels, done, n, ms);
    // 500 ms of audio through a 250 ms buffer takes at least ~200 ms to write.
    done == n && (150..3000).contains(&ms)
}

fn run(args: &[&str]) -> i32 {
    match proc::spawn("/sys/apps/selftest", args) {
        Ok(pid) => proc::wait(pid).unwrap_or(-1000),
        Err(_) => -2000,
    }
}

fn orchestrate() -> i32 {
    use rt::abi::fault;
    let mut fails = 0;
    let mut check = |name: &str, ok: bool| {
        println!("selftest: {:<28} {}", name, if ok { "ok" } else { "FAILED" });
        if !ok {
            fails += 1;
        }
    };
    // Preemption: two CPU-bound processes run at the same time.
    let a = proc::spawn("/sys/apps/selftest", &["print", "A"]).unwrap();
    let b = proc::spawn("/sys/apps/selftest", &["print", "B"]).unwrap();
    let ra = proc::wait(a).unwrap_or(-1);
    let rb = proc::wait(b).unwrap_or(-1);
    check("two processes interleave", ra == 0 && rb == 0);
    let c = run(&["nx"]);
    check("exec from data page killed", c == -(100 + fault::PAGE_FAULT) || c == -(100 + fault::PROTECTION));
    check("kernel pointer killed", run(&["badptr"]) == -(100 + fault::BAD_SYSCALL_POINTER));
    check("CPU time fully accounted", cpu_time_accounted());
    check("ext4 shared by threads", ext4_threads());
    check("null write killed", run(&["null"]) == -(100 + fault::PAGE_FAULT));
    check("W+X mmap refused", run(&["wx"]) == 0);
    let f1 = proc::spawn("/sys/apps/selftest", &["float"]).unwrap();
    let f2 = proc::spawn("/sys/apps/selftest", &["float"]).unwrap();
    check("FPU state isolated", proc::wait(f1) == Ok(0) && proc::wait(f2) == Ok(0));
    check("threads + futex mutex", run(&["threads"]) == 0);
    check("notify wakes a sleeping thread; 1 MiB thread stack", run(&["notify"]) == 0);
    check("mprotect RW -> RX runs code", run(&["jit"]) == 0);
    let jw = run(&["jitwrite"]);
    check("write to RX page killed", jw == -(100 + fault::PAGE_FAULT) || jw == -(100 + fault::PROTECTION));
    let (mut r1, mut r2) = ([0u8; 32], [0u8; 32]);
    rt::random_fill(&mut r1);
    rt::random_fill(&mut r2);
    check("getrandom returns fresh bytes", r1 != r2 && r1.iter().any(|&b| b != 0));
    check("pipes as a child's stdio", pipe_roundtrip());
    for (name, ok) in edge::checks() {
        check(name, ok);
    }
    for (name, ok) in signals::checks() {
        check(name, ok);
    }
    for (name, ok) in polls::checks() {
        check(name, ok);
    }
    for (name, ok) in netcalls::checks() {
        check(name, ok);
    }
    for (name, ok) in files::checks() {
        check(name, ok);
    }
    for (name, ok) in shm::checks() {
        check(name, ok);
    }
    for (name, ok) in locals::checks() {
        check(name, ok);
    }
    for (name, ok) in ptys::checks() {
        check(name, ok);
    }
    for (name, ok) in perms::checks() {
        check(name, ok);
    }
    for (name, ok) in disks::checks() {
        check(name, ok);
    }
    for (name, ok) in fonts::checks() {
        check(name, ok);
    }
    check("settings: refusals", settings_refusals());
    // The C library's test program (capps/ctest; built only where clang is installed).
    if rt::fs::exists("/sys/apps/ctest") {
        check("C library (ctest)", proc::spawn("/sys/apps/ctest", &[]).and_then(proc::wait) == Ok(0));
    } else {
        println!("selftest: no C programs in this build (clang missing); C library not checked");
    }
    check("ACPI power info consistent", power_info_consistent());
    if rt::audio::info().present != 0 {
        check("audio stream plays", audio_tone());
    }
    if fails == 0 {
        println!("selftest: PASS");
        0
    } else {
        println!("selftest: FAIL ({} checks)", fails);
        1
    }
}

/// `POWER_INFO` is consistent: no ACPI means nothing found; a battery count
/// of zero means no charge; every field in its range.
fn power_info_consistent() -> bool {
    let p = rt::power_info();
    let ranges = p.percent <= 100 || p.percent == 255;
    let ranges = ranges && p.battery_state <= 2 && p.ac <= 2 && p.lid <= 2 && p.power_button <= 1 && p._pad == [0, 0];
    let no_acpi = p.objects != 0 || (p.power_button == 0 && p.batteries == 0 && p.ac == 0 && p.lid == 0);
    let no_battery = p.batteries != 0 || (p.percent == 255 && p.battery_state == 0);
    // QEMU has no battery or lid.
    let qemu = p.batteries == 0 && p.lid == 0;
    if !(ranges && no_acpi && no_battery && qemu) {
        println!("selftest: power info {:?}", p);
    }
    ranges && no_acpi && no_battery && qemu
}

/// `selftest wmstats`: the compositor's work since boot, in the log (for
/// tests/cases/graphics-perf.test).
/// Four threads list /home and seek to the end of a file on it at the
/// same time, so the ext4 volume's lock is contended. Listing and seeking
/// used to call the file system while holding a spin lock (interrupts
/// off); when the volume was busy the kernel slept there ("BUG: sleeping
/// lock", which fails every suite case).
fn ext4_threads() -> bool {
    use core::sync::atomic::{AtomicU32, Ordering};
    static DONE: AtomicU32 = AtomicU32::new(0);
    static BAD: AtomicU32 = AtomicU32::new(0);
    if !rt::fs::mounts().lines().any(|l| l.starts_with("/home ") && l.ends_with("ext4")) {
        return true;
    }
    let path = "/home/.selftest-seek";
    if rt::fs::write(path, b"0123456789").is_err() {
        return false;
    }
    DONE.store(0, Ordering::SeqCst);
    BAD.store(0, Ordering::SeqCst);
    for _ in 0..4 {
        let ok = rt::thread::spawn(move || {
            for _ in 0..150 {
                if rt::fs::read_dir("/home").is_err() {
                    BAD.fetch_add(1, Ordering::SeqCst);
                }
                match rt::fs::File::open_read(path) {
                    Ok(f) => {
                        if f.seek(0, 2) /* SEEK_END */ != Ok(10) {
                            BAD.fetch_add(1, Ordering::SeqCst);
                        }
                    }
                    Err(_) => {
                        BAD.fetch_add(1, Ordering::SeqCst);
                    }
                }
            }
            DONE.fetch_add(1, Ordering::SeqCst);
        });
        if ok.is_err() {
            return false;
        }
    }
    let start = rt::time::uptime_ms();
    while DONE.load(Ordering::SeqCst) < 4 && rt::time::uptime_ms() - start < 60_000 {
        rt::time::sleep_ms(20);
    }
    let _ = rt::fs::remove(path);
    DONE.load(Ordering::SeqCst) == 4 && BAD.load(Ordering::SeqCst) == 0
}

/// Busy plus idle time of every CPU over 400 ms of mostly idle CPUs must
/// add up to the time that passed (it used to be counted only when a CPU
/// switched threads, so a CPU idle the whole time reported nothing and Task
/// Manager's graphs jumped between 0 and 100 %). Also a process's CPU time
/// must grow while it computes without being switched out.
fn cpu_time_accounted() -> bool {
    let (c0, t0) = (rt::cpu_stats(), rt::time::uptime_ms());
    rt::time::sleep_ms(400);
    let (c1, t1) = (rt::cpu_stats(), rt::time::uptime_ms());
    let dt = (t1 - t0) * c1.len() as u64;
    let acc: u64 = c1.iter().zip(c0.iter()).map(|(a, b)| (a.busy_ms + a.idle_ms).saturating_sub(b.busy_ms + b.idle_ms)).sum();
    let wall_ok = acc * 100 >= dt * 80 && acc * 100 <= dt * 120;
    // Spin for 200 ms. Busy plus idle time of every CPU must cover the window
    // (time is charged while a thread runs, not only when a CPU switches
    // threads), and our own share must show right away. Kernel threads such as
    // the window manager are in the CPUs' busy time but in no process, and on a
    // busy single CPU our share can be well under 200 ms.
    let me = rt::proc::getpid();
    let spent = |c: &[rt::abi::CpuStat]| -> u64 { c.iter().map(|c| c.busy_ms + c.idle_ms).sum() };
    let (ps0, cs0, start) = (rt::proc::ps(), rt::cpu_stats(), rt::time::uptime_ms());
    let mut x = 0u64;
    while rt::time::uptime_ms() - start < 200 {
        x = x.wrapping_mul(6364136223846793005).wrapping_add(1);
    }
    core::hint::black_box(x);
    let (ps1, cs1, end) = (rt::proc::ps(), rt::cpu_stats(), rt::time::uptime_ms());
    let mine = |ps: &[rt::abi::ProcInfo]| ps.iter().find(|p| p.pid == me).map(|p| p.cpu_ms).unwrap_or(0);
    let spun = mine(&ps1).saturating_sub(mine(&ps0));
    let window = (end - start) * cs1.len() as u64;
    let covered = spent(&cs1).saturating_sub(spent(&cs0));
    rt::log(&alloc::format!("selftest: cpu accounting: {acc} of {dt} ms over {} cpus; spin window {covered} of {window} ms covered, {spun} ms ours", c1.len()));
    wall_ok && spun >= 40 && covered * 100 >= window * 70 && covered * 100 <= window * 130
}

/// `selftest idle SECONDS`: sample the system once a second and log, for
/// each second, total CPU busy time, free memory, and the processes that
/// used CPU (for finding what keeps an idle system busy).
fn idle_report(secs: u32) -> i32 {
    let secs = secs.clamp(1, 120);
    let mut prev_ps = rt::proc::ps();
    let mut prev_cpu = rt::cpu_stats();
    let mut prev_t = rt::time::uptime_ms();
    for i in 0..secs {
        rt::time::sleep_ms(1000);
        let (ps, cpu, t) = (rt::proc::ps(), rt::cpu_stats(), rt::time::uptime_ms());
        let dt = (t - prev_t).max(1);
        let busy: u64 = cpu.iter().zip(prev_cpu.iter()).map(|(a, b)| a.busy_ms.saturating_sub(b.busy_ms)).sum();
        let si = rt::sysinfo();
        let mut users = alloc::vec::Vec::new();
        for p in &ps {
            let before = prev_ps.iter().find(|q| q.pid == p.pid).map(|q| q.cpu_ms).unwrap_or(p.cpu_ms);
            let d = p.cpu_ms.saturating_sub(before);
            if d > 0 {
                users.push(alloc::format!("{}={}ms/{}K", p.name(), d, p.mem_kb));
            }
        }
        rt::log(&alloc::format!(
            "idle: s{} busy {}% of {} cpus, free {} MiB, heap {} KiB, {}",
            i + 1,
            busy * 100 / (dt * cpu.len().max(1) as u64),
            cpu.len(),
            si.free_mem >> 20,
            si.kernel_heap >> 10,
            users.join(" ")
        ));
        (prev_ps, prev_cpu, prev_t) = (ps, cpu, t);
    }
    0
}

fn wm_stats_report() -> i32 {
    let s = rt::win::wm_stats();
    let avg = if s.frames == 0 { 0.0 } else { s.compose_ns_total as f64 / s.frames as f64 / 1e6 };
    let line = alloc::format!(
        "selftest: wm: {} frames, {:.2} ms average ({:.2} drawing, {:.2} present, {:.2} flush), {:.2} ms longest, {} megapixels, {} areas hidden by a window",
        s.frames,
        avg,
        avg - (s.present_ns_total + s.flush_ns_total) as f64 / s.frames.max(1) as f64 / 1e6,
        s.present_ns_total as f64 / s.frames.max(1) as f64 / 1e6,
        s.flush_ns_total as f64 / s.frames.max(1) as f64 / 1e6,
        s.compose_ns_max as f64 / 1e6,
        s.pixels / 1_000_000,
        s.occluded
    );
    rt::log(&line);
    if s.frames > 0 && s.compose_ns_max >= s.compose_ns_last { 0 } else { 1 }
}

/// Settings that must be refused without changing anything: switches set
/// to values other than 0/1, text settings that are not single words, and
/// default apps in settings.ini that are not among the apps for that kind
/// of file (so an edited file can never make Files run another program).
/// Nothing valid is written: the real settings stay as they are.
fn settings_refusals() -> bool {
    use rt::abi::{config, err};
    let before = (rt::config_get(config::CLOCK_12H), rt::config_get(config::ERA_CE), rt::config_get(config::EFFECTS));
    let ok = [
        rt::config_set(config::CLOCK_12H, 2) == Err(-err::EINVAL),
        rt::config_set(config::ERA_CE, -1) == Err(-err::EINVAL),
        rt::config_set(config::EFFECTS, 7) == Err(-err::EINVAL),
        rt::config_set(99, 1) == Err(-err::EINVAL),
        (rt::config_get(config::CLOCK_12H), rt::config_get(config::ERA_CE), rt::config_get(config::EFFECTS)) == before,
        rt::settings::store_str("a b", "x") == Err(-err::EINVAL),
        rt::settings::store_str("default.text", "x\ny") == Err(-err::EINVAL),
        rt::settings::store_str("default.text", "") == Err(-err::EINVAL),
        ui::dialog::app_choice("text", Some("../../sys/apps/sudo")) == Some("notepad"),
        ui::dialog::app_choice("text", Some("browser")) == Some("browser"),
        ui::dialog::app_choice("image", Some("paint")) == Some("paint"),
        ui::dialog::app_choice("image", Some("terminal")) == Some("imageview"),
        ui::dialog::app_choice("nothing", Some("notepad")).is_none(),
        ui::dialog::file_kind("A.ZIP") == Some("archive") && ui::dialog::file_kind("noext").is_none(),
    ];
    match ok.iter().position(|x| !x) {
        None => true,
        Some(i) => {
            println!("selftest: settings refusal {} failed", i);
            false
        }
    }
}
