//! POSIX signals.
//!
//! Each process has a handler table and a set of pending signals; each thread
//! has a set of blocked signals. A signal is delivered on the way back to user
//! mode ([`deliver`], called from `proc::on_return_to_user`) to a thread that
//! does not block it:
//!
//! - no handler: the default action, which ignores `CHLD`/`CONT`/`URG`/`WINCH`
//!   and ends the process otherwise (exit code `-signal`);
//! - a handler: the user registers and FPU state are saved in a [`SigFrame`]
//!   on the user stack, the signal is blocked, and the thread continues in the
//!   handler with the signal number as its first argument. When the handler
//!   returns it lands in the process's restorer, which calls `SIG_RETURN`.
//!
//! `SIG_RETURN` ([`sigreturn`]) reads the frame back and trusts nothing in it:
//! the frame must carry the magic value, the program counter and stack pointer
//! must be user addresses, and the privilege-related bits (x86 segments and
//! IOPL/IF/NT, AArch64 exception level and interrupt masks) are forced to user
//! values; the x86 MXCSR is masked to the bits the CPU accepts. A forged or
//! damaged frame ends the process, never the kernel.
//!
//! A CPU fault (bad memory access, illegal instruction, division by zero) is
//! turned into `SEGV`, `ILL` or `FPE` when the process has a handler for it and
//! does not block it ([`fault`]); otherwise the process is ended with a crash
//! report as before. A fault inside the handler for that same signal (it is
//! blocked there) therefore ends the process instead of looping.

use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use abi::{err, sig};

use crate::hal::{Arch, Context, TrapFrame};
use crate::mm::user;
use crate::sync::SpinLock;

const NSIG: usize = sig::MAX as usize + 1;
/// Marks a frame written by the kernel ("OchreSig").
const MAGIC: u64 = 0x4f63_6872_6553_6967;
/// Bytes of FPU state saved in a frame (the thread's FPU area).
const FPU_BYTES: usize = 1024;
/// x86-64 System V: the 128 bytes below the stack pointer belong to the interrupted code.
const RED_ZONE: usize = if cfg!(target_arch = "x86_64") { 128 } else { 0 };
/// Signals that can never be caught or blocked.
const UNBLOCKABLE: u64 = sig::bit(sig::KILL);
/// Valid signal numbers 1..=MAX.
const ALL: u64 = !1 & (u64::MAX >> (63 - sig::MAX as u64));

#[repr(C, align(64))]
#[derive(Clone, Copy)]
struct FpuImage([u8; FPU_BYTES]);

/// What the kernel saves on the user stack while a handler runs.
#[repr(C)]
#[derive(Clone, Copy)]
struct SigFrame {
    magic: u64,
    signal: u64,
    /// The thread's blocked set before the handler.
    old_mask: u64,
    _pad: u64,
    regs: TrapFrame,
    fpu: FpuImage,
}

/// Per-process signal state.
pub struct ProcSignals {
    handlers: SpinLock<[usize; NSIG]>,
    restorer: AtomicUsize,
    pending: AtomicU64,
}

impl ProcSignals {
    pub const fn new() -> ProcSignals {
        ProcSignals { handlers: SpinLock::new([sig::DFL; NSIG]), restorer: AtomicUsize::new(0), pending: AtomicU64::new(0) }
    }
    pub fn pending(&self) -> u64 {
        self.pending.load(Ordering::Acquire)
    }
    fn handler(&self, s: u32) -> usize {
        self.handlers.lock()[s as usize]
    }
}

impl Default for ProcSignals {
    fn default() -> Self {
        Self::new()
    }
}

fn valid(s: u32) -> bool {
    (1..=sig::MAX).contains(&s)
}

fn user_addr(a: usize) -> bool {
    (abi::layout::USER_MIN..abi::layout::USER_MAX).contains(&a)
}

/// `SIG_ACTION(signal, handler, restorer)` -> previous handler.
pub fn action(s: u32, handler: usize, restorer: usize) -> Result<usize, isize> {
    let p = crate::proc::current_process().ok_or(-err::EINVAL)?;
    if !valid(s) || s == sig::KILL || sig::is_stop(s) {
        return Err(-err::EINVAL);
    }
    let custom = handler != sig::DFL && handler != sig::IGN;
    // EINVAL, not EFAULT: the dispatcher treats EFAULT as a bad pointer and ends the caller.
    if custom && (!user_addr(handler) || !user_addr(restorer)) {
        return Err(-err::EINVAL);
    }
    let old = core::mem::replace(&mut p.sig.handlers.lock()[s as usize], handler);
    if custom {
        p.sig.restorer.store(restorer, Ordering::Release);
    }
    // Ignoring a pending signal discards it (POSIX).
    if handler == sig::IGN || (handler == sig::DFL && sig::default_ignored(s)) {
        p.sig.pending.fetch_and(!sig::bit(s), Ordering::AcqRel);
    }
    Ok(old)
}

/// `SIG_MASK(how, set)` -> previous blocked set of the calling thread.
pub fn mask(how: usize, set: u64) -> Result<u64, isize> {
    let t = crate::sched::current().ok_or(-err::EINVAL)?;
    let set = set & ALL & !UNBLOCKABLE;
    let old = t.sigmask.load(Ordering::Acquire);
    let new = match how {
        sig::BLOCK => old | set,
        sig::UNBLOCK => old & !set,
        sig::SETMASK => set,
        _ => return Err(-err::EINVAL),
    };
    t.sigmask.store(new, Ordering::Release);
    Ok(old)
}

/// `SIG_SEND(pid, signal)`.
pub fn send(pid: u32, s: u32) -> Result<(), isize> {
    if s > sig::MAX {
        return Err(-err::EINVAL);
    }
    if sig::is_stop(s) {
        return Err(-err::ENOSYS);
    }
    let p = crate::proc::get(pid).ok_or(-err::ESRCH)?;
    if s == 0 {
        return Ok(());
    }
    raise(&p, s);
    Ok(())
}

/// Make `s` pending in `p` and wake its threads so one of them delivers it.
pub fn raise(p: &crate::proc::Process, s: u32) {
    if s == sig::KILL {
        let _ = crate::proc::kill(p.pid);
        return;
    }
    let h = p.sig.handler(s);
    if h == sig::IGN || (h == sig::DFL && sig::default_ignored(s)) {
        return;
    }
    p.sig.pending.fetch_or(sig::bit(s), Ordering::AcqRel);
    for t in p.threads.lock().iter() {
        crate::sched::wake(t);
    }
    p.event_wq.wake_all();
    crate::sched::set_need_resched();
}

/// A signal the current thread would take on its way to user mode.
pub fn deliverable() -> bool {
    let Some(t) = crate::sched::current() else { return false };
    let Some(p) = &t.process else { return false };
    p.sig.pending() & !t.sigmask.load(Ordering::Acquire) != 0
}

/// A CPU fault in user mode: queue its signal if the process handles it.
/// Returns false when the fault must end the process.
pub fn fault(kind: i32) -> bool {
    let Some(s) = sig::for_fault(kind) else { return false };
    let Some(t) = crate::sched::current() else { return false };
    let Some(p) = &t.process else { return false };
    let h = p.sig.handler(s);
    if h == sig::DFL || h == sig::IGN || t.sigmask.load(Ordering::Acquire) & sig::bit(s) != 0 {
        return false;
    }
    p.sig.pending.fetch_or(sig::bit(s), Ordering::AcqRel);
    true
}

/// Deliver one pending, unblocked signal to the current thread (on its way to
/// user mode with frame `f`). Returns the exit code if the process must end.
pub fn deliver(f: &mut TrapFrame) -> Option<i32> {
    let t = crate::sched::current()?;
    let p = t.process.as_ref()?;
    let blocked = t.sigmask.load(Ordering::Acquire);
    let ready = p.sig.pending() & !blocked;
    if ready == 0 {
        return None;
    }
    let s = ready.trailing_zeros();
    // Another thread may have taken it meanwhile.
    if p.sig.pending.fetch_and(!sig::bit(s), Ordering::AcqRel) & sig::bit(s) == 0 {
        return None;
    }
    let h = p.sig.handler(s);
    if h == sig::IGN || (h == sig::DFL && sig::default_ignored(s)) {
        return None;
    }
    if h == sig::DFL {
        klog!("proc: pid {} ({}) ended by {}", p.pid, p.name, sig::name(s));
        return Some(-(s as i32));
    }
    let restorer = p.sig.restorer.load(Ordering::Acquire);
    let mut fpu = FpuImage([0; FPU_BYTES]);
    unsafe { <Arch as Context>::fpu_save(fpu.0.as_mut_ptr()) };
    let frame = SigFrame { magic: MAGIC, signal: s as u64, old_mask: blocked, _pad: 0, regs: *f, fpu };
    let sp = user_sp(f);
    let at = (sp.wrapping_sub(RED_ZONE).wrapping_sub(core::mem::size_of::<SigFrame>())) & !0x3f;
    // x86: the handler is entered as if called, with the restorer as its return address.
    let entry_sp = if cfg!(target_arch = "x86_64") { at - 8 } else { at };
    let ok = user_addr(at)
        && user_addr(entry_sp)
        && user::write_val(at, &frame).is_ok()
        && (!cfg!(target_arch = "x86_64") || user::write_val(entry_sp, &(restorer as u64)).is_ok());
    if !ok {
        klog!("proc: pid {} ({}): no room for the {} frame on the stack at {:#x}", p.pid, p.name, sig::name(s), sp);
        return Some(-(sig::SEGV as i32));
    }
    t.sigmask.store(blocked | sig::bit(s), Ordering::Release);
    enter_handler(f, h, s as usize, entry_sp, restorer);
    None
}

/// `SIG_RETURN`: restore the frame the current handler was entered with.
/// Returns the value to leave in the return register, or the exit code.
pub fn sigreturn(f: &mut TrapFrame) -> Result<usize, i32> {
    let t = crate::sched::current().ok_or(-(sig::SEGV as i32))?;
    // x86: the handler's `ret` popped the restorer address; ARM: sp is unchanged.
    let at = user_sp(f);
    let frame: SigFrame = match user::read_val::<SigFrame>(at) {
        Ok(fr) if user_addr(at) && fr.magic == MAGIC => fr,
        _ => {
            if let Some(p) = &t.process {
                klog!("proc: pid {} ({}): SIG_RETURN without a valid signal frame at {:#x}", p.pid, p.name, at);
            }
            return Err(-(sig::SEGV as i32));
        }
    };
    let regs = frame.regs;
    if !restore_regs(f, &regs) {
        if let Some(p) = &t.process {
            klog!("proc: pid {} ({}): signal frame with a non-user program counter or stack", p.pid, p.name);
        }
        return Err(-(sig::SEGV as i32));
    }
    let mut fpu = frame.fpu;
    sanitize_fpu(&mut fpu);
    unsafe { <Arch as Context>::fpu_restore(fpu.0.as_ptr()) };
    t.sigmask.store(frame.old_mask & ALL & !UNBLOCKABLE, Ordering::Release);
    Ok(return_reg(&regs))
}

// ---- architecture details ------------------------------------------------------------

#[cfg(target_arch = "x86_64")]
fn user_sp(f: &TrapFrame) -> usize {
    f.rsp as usize
}

#[cfg(target_arch = "aarch64")]
fn user_sp(f: &TrapFrame) -> usize {
    f.sp_el0 as usize
}

#[cfg(target_arch = "x86_64")]
fn enter_handler(f: &mut TrapFrame, handler: usize, s: usize, sp: usize, _restorer: usize) {
    f.rip = handler as u64;
    f.rsp = sp as u64;
    f.rdi = s as u64;
    // Clear the direction and trap flags, as for a function call.
    f.rflags &= !((1 << 10) | (1 << 8));
}

#[cfg(target_arch = "aarch64")]
fn enter_handler(f: &mut TrapFrame, handler: usize, s: usize, sp: usize, restorer: usize) {
    f.elr = handler as u64;
    f.sp_el0 = sp as u64;
    f.x[0] = s as u64;
    f.x[30] = restorer as u64;
}

#[cfg(target_arch = "x86_64")]
fn restore_regs(f: &mut TrapFrame, r: &TrapFrame) -> bool {
    use crate::arch::x86_64::gdt::{UCODE, UDATA};
    if !user_addr(r.rip as usize) || !user_addr(r.rsp as usize) {
        return false;
    }
    let (vector, error) = (f.vector, f.error);
    *f = *r;
    f.vector = vector;
    f.error = error;
    f.cs = UCODE as u64;
    f.ss = UDATA as u64;
    // Arithmetic flags and DF only; IF and the reserved bit 1 always set,
    // IOPL, NT, TF, AC and VM always clear.
    const USER_FLAGS: u64 = 0x0cd5;
    f.rflags = (r.rflags & USER_FLAGS) | 0x202;
    true
}

#[cfg(target_arch = "aarch64")]
fn restore_regs(f: &mut TrapFrame, r: &TrapFrame) -> bool {
    if !user_addr(r.elr as usize) || !user_addr(r.sp_el0 as usize) {
        return false;
    }
    let (esr, far) = (f.esr, f.far);
    *f = *r;
    f.esr = esr;
    f.far = far;
    // EL0t, AArch64, interrupts unmasked; only the NZCV condition flags come from the frame.
    f.spsr = r.spsr & 0xf000_0000;
    true
}

#[cfg(target_arch = "x86_64")]
fn return_reg(r: &TrapFrame) -> usize {
    r.rax as usize
}

#[cfg(target_arch = "aarch64")]
fn return_reg(r: &TrapFrame) -> usize {
    r.x[0] as usize
}

/// FXSAVE image: MXCSR at 24; setting a bit outside MXCSR_MASK (at 28; 0 means
/// the default 0xffbf) makes FXRSTOR fault in the kernel.
#[cfg(target_arch = "x86_64")]
fn sanitize_fpu(img: &mut FpuImage) {
    let mut cur = FpuImage([0; FPU_BYTES]);
    unsafe { <Arch as Context>::fpu_save(cur.0.as_mut_ptr()) };
    let m = u32::from_le_bytes(cur.0[28..32].try_into().unwrap());
    let mask = if m == 0 { 0xffbf } else { m };
    let mx = u32::from_le_bytes(img.0[24..28].try_into().unwrap()) & mask;
    img.0[24..28].copy_from_slice(&mx.to_le_bytes());
    img.0[28..32].copy_from_slice(&m.to_le_bytes());
}

/// AArch64: the FP registers and FPSR/FPCR accept any value from EL0's point of view.
#[cfg(target_arch = "aarch64")]
fn sanitize_fpu(_img: &mut FpuImage) {}
