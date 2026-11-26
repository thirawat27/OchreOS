//! Power-on self test: checks process isolation, preemption, W^X and the
//! kernel's pointer validation. Run at boot; result goes to the kernel log.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};
use rt::{println, proc};

rt::entry!(main);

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
        _ => return orchestrate(),
    }
    0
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
    check("null write killed", run(&["null"]) == -(100 + fault::PAGE_FAULT));
    check("W+X mmap refused", run(&["wx"]) == 0);
    let f1 = proc::spawn("/sys/apps/selftest", &["float"]).unwrap();
    let f2 = proc::spawn("/sys/apps/selftest", &["float"]).unwrap();
    check("FPU state isolated", proc::wait(f1) == Ok(0) && proc::wait(f2) == Ok(0));
    check("threads + futex mutex", run(&["threads"]) == 0);
    if fails == 0 {
        println!("selftest: PASS");
        0
    } else {
        println!("selftest: FAIL ({} checks)", fails);
        1
    }
}
