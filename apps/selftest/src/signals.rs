//! POSIX signals: delivery, blocking, default actions, faults turned into
//! signals, and what must be refused. Every case that ends a process runs in
//! a child (`selftest sig-*`), so a failure here never takes the self-test down.
//!
//! The negative cases hand the kernel forged signal frames: a kernel-address
//! program counter must end only that process, and a frame asking for
//! privileged flags (x86 IOPL 3, AArch64 EL1) and an invalid MXCSR must still
//! resume in user mode with the privileged bits dropped.

use core::sync::atomic::{AtomicU32, Ordering};

use rt::abi::{err, sig};
use rt::{proc, signal, sys};

static HITS: AtomicU32 = AtomicU32::new(0);
static LAST: AtomicU32 = AtomicU32::new(0);

extern "C" fn count(s: u32) {
    HITS.fetch_add(1, Ordering::SeqCst);
    LAST.store(s, Ordering::SeqCst);
}

/// Clobbers integer and FPU registers, so a missing save/restore shows up.
extern "C" fn clobber(s: u32) {
    let mut acc = 0.0f64;
    let mut k = 0u64;
    for i in 1..200u64 {
        acc += core::hint::black_box((i as f64) * 3.25 + 1.0 / i as f64);
        k = k.wrapping_mul(6364136223846793005).wrapping_add(i);
    }
    core::hint::black_box((acc, k));
    HITS.fetch_add(1, Ordering::SeqCst);
    LAST.store(s, Ordering::SeqCst);
}

extern "C" fn segv_exit(_s: u32) {
    proc::exit(42);
}

/// Every check: (name, passed).
pub fn checks() -> [(&'static str, bool); 12] {
    [
        ("signal handler runs", crate::run(&["sig-handler"]) == 0),
        ("registers survive a handler", crate::run(&["sig-regs"]) == 0),
        ("blocked signal waits", crate::run(&["sig-block"]) == 0),
        ("SIGSEGV handler gets fault", crate::run(&["sig-segv"]) == 42),
        ("SIGTERM default ends process", default_term()),
        ("ignored signal is dropped", crate::run(&["sig-ign"]) == 0),
        ("sleep interrupted -> EINTR", sleep_interrupted()),
        ("SIGCHLD reaches the parent", crate::run(&["sig-chld"]) == 0),
        ("bad signal calls refused", crate::run(&["sig-bad"]) == 0),
        ("SIG_RETURN w/o frame killed", crate::run(&["sig-noframe"]) == -(sig::SEGV as i32)),
        ("forged kernel pc killed", crate::run(&["sig-forge-pc"]) == -(sig::SEGV as i32)),
        ("forged privileged flags", crate::run(&["sig-forge-flags"]) == 77),
    ]
}

/// Children: `selftest sig-<name>`. Returns the exit code.
pub fn child(name: &str) -> i32 {
    match name {
        "sig-handler" => {
            signal::handle(sig::USR1, count).unwrap();
            signal::raise(sig::USR1).unwrap();
            (HITS.load(Ordering::SeqCst) == 1 && LAST.load(Ordering::SeqCst) == sig::USR1) as i32 ^ 1
        }
        "sig-regs" => {
            signal::handle(sig::USR1, clobber).unwrap();
            let quiet = work(None);
            let loud = work(Some(500));
            (quiet == loud && HITS.load(Ordering::SeqCst) == 1) as i32 ^ 1
        }
        "sig-block" => {
            signal::handle(sig::USR2, count).unwrap();
            signal::block(sig::bit(sig::USR2)).unwrap();
            signal::raise(sig::USR2).unwrap();
            let held = HITS.load(Ordering::SeqCst) == 0;
            signal::unblock(sig::bit(sig::USR2)).unwrap();
            (held && HITS.load(Ordering::SeqCst) == 1) as i32 ^ 1
        }
        "sig-segv" => {
            signal::handle(sig::SEGV, segv_exit).unwrap();
            unsafe { core::ptr::write_volatile(8 as *mut u32, 1) };
            1
        }
        "sig-ign" => {
            signal::ignore(sig::TERM).unwrap();
            signal::raise(sig::TERM).unwrap();
            0
        }
        "sig-sleep" => {
            signal::handle(sig::USR1, count).unwrap();
            let r = sys::call1(sys::SLEEP, 20_000);
            (r == -err::EINTR && HITS.load(Ordering::SeqCst) == 1) as i32 ^ 1
        }
        "sig-chld" => {
            signal::handle(sig::CHLD, count).unwrap();
            let pid = proc::spawn("/sys/apps/selftest", &["wx"]).unwrap();
            let _ = proc::wait(pid);
            // The signal is delivered on the way back from WAIT at the latest.
            (HITS.load(Ordering::SeqCst) >= 1 && LAST.load(Ordering::SeqCst) == sig::CHLD) as i32 ^ 1
        }
        "sig-bad" => bad_calls(),
        "sig-noframe" => {
            signal::bogus_return();
            1
        }
        "sig-forge-pc" => forge(0xffff_8000_0000_1000),
        "sig-forge-flags" => forge(landing as *const () as usize),
        _ => 2,
    }
}

/// The same arithmetic with or without a signal in the middle; the results
/// must be identical to the bit.
#[inline(never)]
fn work(signal_at: Option<u64>) -> (u64, u64) {
    let mut x = 1.5f64;
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for i in 0..1000u64 {
        x = x * 1.000_1 + core::hint::black_box(i as f64) * 0.5;
        h = (h ^ i).wrapping_mul(0x100_0000_01b3);
        if Some(i) == signal_at {
            signal::raise(sig::USR1).unwrap();
        }
    }
    (x.to_bits(), h)
}

fn bad_calls() -> i32 {
    let me = proc::getpid();
    let h = count as *const () as usize;
    let r = signal::restorer();
    let checks = [
        // SIGKILL cannot be caught or ignored; stop signals are unsupported.
        sys::call3(sys::SIG_ACTION, sig::KILL as usize, h, r) == -err::EINVAL,
        sys::call3(sys::SIG_ACTION, sig::KILL as usize, sig::IGN, r) == -err::EINVAL,
        sys::call3(sys::SIG_ACTION, sig::STOP as usize, h, r) == -err::EINVAL,
        // Signal numbers out of range.
        sys::call3(sys::SIG_ACTION, 0, h, r) == -err::EINVAL,
        sys::call3(sys::SIG_ACTION, 32, h, r) == -err::EINVAL,
        sys::call3(sys::SIG_ACTION, usize::MAX, h, r) == -err::EINVAL,
        sys::call2(sys::SIG_SEND, me as usize, 99) == -err::EINVAL,
        sys::call2(sys::SIG_SEND, me as usize, sig::STOP as usize) == -err::ENOSYS,
        // Handlers and restorers must be user addresses (an error, not the end of the caller).
        sys::call3(sys::SIG_ACTION, sig::USR1 as usize, 0xffff_8000_0000_0000, r) == -err::EINVAL,
        sys::call3(sys::SIG_ACTION, sig::USR1 as usize, h, 0) == -err::EINVAL,
        sys::call3(sys::SIG_ACTION, sig::USR1 as usize, 0x1000, r) == -err::EINVAL,
        // No such process; signal 0 only checks existence.
        sys::call2(sys::SIG_SEND, 0x7fff_fff0, sig::TERM as usize) == -err::ESRCH,
        sys::call2(sys::SIG_SEND, me as usize, 0) == 0,
        // A bad SIG_MASK operation; SIGKILL never ends up blocked.
        sys::call2(sys::SIG_MASK, 7, 0) == -err::EINVAL,
        signal::block(u64::MAX).is_ok() && signal::block(0).unwrap() & sig::bit(sig::KILL) == 0,
    ];
    let _ = signal::set_mask(0);
    let failed = checks.iter().position(|ok| !ok);
    if let Some(i) = failed {
        rt::println!("selftest: sig-bad check {} failed", i);
    }
    failed.is_some() as i32
}

fn default_term() -> bool {
    let Ok(pid) = proc::spawn("/sys/apps/selftest", &["spin"]) else { return false };
    rt::time::sleep_ms(200);
    signal::send(pid, sig::TERM).is_ok() && proc::wait_timeout(pid, 10_000) == Ok(-(sig::TERM as i32))
}

fn sleep_interrupted() -> bool {
    let Ok(pid) = proc::spawn("/sys/apps/selftest", &["sig-sleep"]) else { return false };
    // Give the child time to install its handler and start sleeping.
    rt::time::sleep_ms(1500);
    signal::send(pid, sig::USR1).is_ok() && proc::wait_timeout(pid, 10_000) == Ok(0)
}

// ---- forged frames ---------------------------------------------------------------------

/// Layout of the kernel's signal frame: 32 bytes of header, the trap frame, the
/// FPU image at the next 64-byte boundary (1024 bytes).
#[cfg(target_arch = "x86_64")]
mod frame {
    pub const REGS: usize = 32;
    /// Trap frame fields (u64): r15..rax, vector, error, rip, cs, rflags, rsp, ss.
    pub const PC: usize = REGS + 17 * 8;
    pub const FLAGS: usize = REGS + 19 * 8;
    pub const SP: usize = REGS + 20 * 8;
    pub const FPU: usize = 256;
    /// IOPL 3 and the nested-task flag: never allowed for user code.
    pub const EVIL_FLAGS: u64 = 0x3000 | 0x4000 | 0x202;
}

#[cfg(target_arch = "aarch64")]
mod frame {
    pub const REGS: usize = 32;
    /// Trap frame fields (u64): x0..x30, sp_el0, elr, spsr, esr, far.
    pub const SP: usize = REGS + 31 * 8;
    pub const PC: usize = REGS + 32 * 8;
    pub const FLAGS: usize = REGS + 33 * 8;
    pub const FPU: usize = 320;
    /// EL1h with interrupts masked: kernel mode.
    pub const EVIL_FLAGS: u64 = 0x3c5;
}

const FRAME_BYTES: usize = frame::FPU + 1024;
const MAGIC: u64 = 0x4f63_6872_6553_6967;

#[repr(C, align(64))]
struct Buf([u8; FRAME_BYTES + 64 * 1024]);
static mut FORGED: Buf = Buf([0; FRAME_BYTES + 64 * 1024]);

/// Where a forged frame with a valid program counter lands: still in user mode.
extern "C" fn landing() -> ! {
    proc::exit(77)
}

fn put(b: &mut [u8], off: usize, v: u64) {
    b[off..off + 8].copy_from_slice(&v.to_le_bytes());
}

/// Build a frame by hand and issue SIG_RETURN on it.
fn forge(pc: usize) -> i32 {
    let base = core::ptr::addr_of_mut!(FORGED) as usize;
    let b = unsafe { &mut (*core::ptr::addr_of_mut!(FORGED)).0 };
    // The frame sits at the top; the space below it is the landing stack.
    let at = base + b.len() - FRAME_BYTES;
    let off = at - base;
    let f = &mut b[off..off + FRAME_BYTES];
    put(f, 0, MAGIC);
    put(f, frame::PC, pc as u64);
    put(f, frame::FLAGS, frame::EVIL_FLAGS);
    // x86: a function is entered with rsp = 8 mod 16.
    let sp = (at - 4096) & !0xf;
    put(f, frame::SP, (if cfg!(target_arch = "x86_64") { sp - 8 } else { sp }) as u64);
    // x86: MXCSR with every bit set (reserved ones included).
    if cfg!(target_arch = "x86_64") {
        f[frame::FPU + 24..frame::FPU + 28].copy_from_slice(&u32::MAX.to_le_bytes());
    }
    unsafe { sigreturn_at(at) }
}

#[cfg(target_arch = "x86_64")]
unsafe fn sigreturn_at(at: usize) -> i32 {
    unsafe {
        core::arch::asm!(
            "mov rsp, {at}",
            "mov eax, {n}",
            "syscall",
            "ud2",
            at = in(reg) at,
            n = const sys::SIG_RETURN,
            options(noreturn)
        )
    }
}

#[cfg(target_arch = "aarch64")]
unsafe fn sigreturn_at(at: usize) -> i32 {
    unsafe {
        core::arch::asm!(
            "mov sp, {at}",
            "mov x8, #{n}",
            "svc #0",
            "brk #0",
            at = in(reg) at,
            n = const sys::SIG_RETURN,
            options(noreturn)
        )
    }
}
