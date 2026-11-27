//! Preemptive scheduler with per-CPU run queues, work stealing and a
//! priority boost for the focused application.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering};

use crate::hal::{self, Arch, Context, Ipi, Mmu, TrapFrame};
use crate::mm::kvm::{self, KStack};
use crate::percpu::{self, MAX_CPUS};
use crate::proc::Process;
use crate::sync::SpinLock;

pub const TICK_HZ: u32 = 1000;
const SLICE_TICKS: u32 = 10; // 10 ms
pub const KSTACK_SIZE: usize = 64 * 1024;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum State {
    Ready = 0,
    Running = 1,
    Blocked = 2,
    Dead = 3,
}

#[repr(C, align(64))]
pub struct FpuArea(pub [u8; 1024]);

pub struct Thread {
    pub tid: u32,
    pub name: String,
    pub process: Option<Arc<Process>>,
    ctx: UnsafeCell<hal::KContext>,
    kstack: KStack,
    fpu: UnsafeCell<Box<FpuArea>>,
    state: AtomicU8,
    on_cpu: AtomicBool,
    pub cpu: AtomicUsize,
    pub pinned: Option<usize>,
    pub cpu_ns: AtomicU64,
    last_start: AtomicU64,
    entry: UnsafeCell<Option<Box<dyn FnOnce() + Send>>>,
    user_frame: UnsafeCell<Option<TrapFrame>>,
    pub is_idle: bool,
    /// Blocked signals (see `signal`).
    pub sigmask: AtomicU64,
}

unsafe impl Send for Thread {}
unsafe impl Sync for Thread {}

impl Thread {
    pub fn state(&self) -> State {
        match self.state.load(Ordering::Acquire) {
            0 => State::Ready,
            1 => State::Running,
            2 => State::Blocked,
            _ => State::Dead,
        }
    }
    fn set_state(&self, s: State) {
        self.state.store(s as u8, Ordering::Release);
    }
    fn cas_state(&self, from: State, to: State) -> bool {
        self.state.compare_exchange(from as u8, to as u8, Ordering::AcqRel, Ordering::Acquire).is_ok()
    }
    pub fn is_user(&self) -> bool {
        self.process.is_some()
    }
    pub fn pid(&self) -> u32 {
        self.process.as_ref().map(|p| p.pid).unwrap_or(0)
    }
}

struct RunQueue {
    high: VecDeque<Arc<Thread>>,
    normal: VecDeque<Arc<Thread>>,
    high_streak: u32,
}

impl RunQueue {
    const fn new() -> Self {
        RunQueue { high: VecDeque::new(), normal: VecDeque::new(), high_streak: 0 }
    }
    fn len(&self) -> usize {
        self.high.len() + self.normal.len()
    }
    fn pop(&mut self) -> Option<Arc<Thread>> {
        if !self.high.is_empty() && (self.high_streak < 4 || self.normal.is_empty()) {
            self.high_streak += 1;
            return self.high.pop_front();
        }
        self.high_streak = 0;
        self.normal.pop_front().or_else(|| self.high.pop_front())
    }
    /// Steal from the back (cold end), skipping pinned threads.
    fn steal(&mut self, for_cpu: usize) -> Option<Arc<Thread>> {
        for q in [&mut self.normal, &mut self.high] {
            if let Some(i) = q.iter().rposition(|t| t.pinned.is_none() || t.pinned == Some(for_cpu)) {
                return q.remove(i);
            }
        }
        None
    }
}

struct CpuSched {
    rq: SpinLock<RunQueue>,
    current: UnsafeCell<Option<Arc<Thread>>>,
    idle: UnsafeCell<Option<Arc<Thread>>>,
    prev: UnsafeCell<Option<Arc<Thread>>>,
    need_resched: AtomicBool,
    slice: AtomicU32,
    idle_since: AtomicU64,
    in_idle: AtomicBool,
    /// When the thread now running here started (ns) and its process (0:
    /// idle or a kernel thread), so readers of CPU time can add the time not
    /// yet charged at a switch (a thread that runs for seconds without being
    /// switched out, or an idle CPU, would otherwise show 0 and then jump).
    run_start: AtomicU64,
    run_pid: AtomicU32,
}

unsafe impl Sync for CpuSched {}

static CPUS: [CpuSched; MAX_CPUS] = [const {
    CpuSched {
        rq: SpinLock::named("runqueue", RunQueue::new()),
        current: UnsafeCell::new(None),
        idle: UnsafeCell::new(None),
        prev: UnsafeCell::new(None),
        need_resched: AtomicBool::new(false),
        slice: AtomicU32::new(SLICE_TICKS),
        idle_since: AtomicU64::new(0),
        in_idle: AtomicBool::new(false),
        run_start: AtomicU64::new(0),
        run_pid: AtomicU32::new(0),
    }
}; MAX_CPUS];

static NEXT_TID: AtomicU32 = AtomicU32::new(1);
static SCHED_READY: AtomicBool = AtomicBool::new(false);
/// pid whose threads get the priority boost.
pub static FOCUS_PID: AtomicU32 = AtomicU32::new(0);

struct Sleeper {
    deadline: u64,
    t: Arc<Thread>,
}
static SLEEPERS: SpinLock<Vec<Sleeper>> = SpinLock::named("sleepers", Vec::new());

static ALL_THREADS: SpinLock<Vec<alloc::sync::Weak<Thread>>> = SpinLock::named("threads", Vec::new());

fn me() -> &'static CpuSched {
    &CPUS[hal::cpu_id()]
}

pub fn current() -> Option<Arc<Thread>> {
    let irq = hal::irq_save();
    let c = unsafe { (*me().current.get()).clone() };
    hal::irq_restore(irq);
    c
}

/// Raw access to the current thread without cloning (irqs must be off or the
/// result used immediately).
pub fn current_tid() -> u32 {
    let irq = hal::irq_save();
    let t = unsafe { (*me().current.get()).as_ref().map(|t| t.tid).unwrap_or(0) };
    hal::irq_restore(irq);
    t
}

fn new_thread(name: &str, process: Option<Arc<Process>>, pinned: Option<usize>, idle: bool) -> Option<Arc<Thread>> {
    let kstack = kvm::alloc_stack(KSTACK_SIZE)?;
    let fpu = Box::new(FpuArea([0; 1024]));
    let t = Arc::new(Thread {
        tid: NEXT_TID.fetch_add(1, Ordering::Relaxed),
        name: String::from(name),
        process,
        ctx: UnsafeCell::new(hal::KContext::default()),
        kstack,
        fpu: UnsafeCell::new(fpu),
        state: AtomicU8::new(State::Ready as u8),
        on_cpu: AtomicBool::new(false),
        cpu: AtomicUsize::new(pinned.unwrap_or(0)),
        pinned,
        cpu_ns: AtomicU64::new(0),
        last_start: AtomicU64::new(0),
        entry: UnsafeCell::new(None),
        user_frame: UnsafeCell::new(None),
        is_idle: idle,
        sigmask: AtomicU64::new(0),
    });
    unsafe { Arch::fpu_init((*t.fpu.get()).0.as_mut_ptr()) };
    let mut all = ALL_THREADS.lock();
    all.retain(|w| w.strong_count() > 0);
    all.push(Arc::downgrade(&t));
    Some(t)
}

extern "C" fn kernel_thread_start(_arg: usize) -> ! {
    finish_switch();
    hal::irq_enable();
    let t = current().unwrap();
    let f = unsafe { (*t.entry.get()).take() };
    drop(t);
    if let Some(f) = f {
        f();
    }
    exit_thread();
}

extern "C" fn user_thread_start(_arg: usize) -> ! {
    finish_switch();
    let t = current().unwrap();
    let frame = unsafe { (*t.user_frame.get()).take().expect("user thread without frame") };
    let top = t.kstack.top();
    drop(t);
    // Place the frame at the top of the kernel stack, exactly where an entry
    // from user mode would have put it, and "return" to user mode.
    let fp = (top - core::mem::size_of::<TrapFrame>()) as *mut TrapFrame;
    unsafe {
        fp.write(frame);
        crate::arch::enter_user(fp)
    }
}

/// Spawn a kernel thread running `f`.
pub fn spawn_kernel(name: &str, f: impl FnOnce() + Send + 'static) -> Arc<Thread> {
    spawn_kernel_on(name, None, f)
}

pub fn spawn_kernel_on(name: &str, cpu: Option<usize>, f: impl FnOnce() + Send + 'static) -> Arc<Thread> {
    let t = new_thread(name, None, cpu, false).expect("out of memory for thread");
    unsafe {
        *t.entry.get() = Some(Box::new(f));
        *t.ctx.get() = Arch::new_kernel(t.kstack.top(), kernel_thread_start, 0);
    }
    make_runnable(t.clone());
    t
}

/// Create a user thread in `p` that starts with `frame`.
pub fn spawn_user(p: Arc<Process>, name: &str, frame: TrapFrame) -> Option<Arc<Thread>> {
    let t = new_thread(name, Some(p), None, false)?;
    unsafe {
        *t.user_frame.get() = Some(frame);
        // Keep the area where the user trap frame will live out of the way of
        // the kernel frames of `user_thread_start`.
        let reserve = (core::mem::size_of::<TrapFrame>() + 64 + 15) & !15;
        *t.ctx.get() = Arch::new_kernel(t.kstack.top() - reserve, user_thread_start, 0);
    }
    Some(t)
}

pub fn start(t: Arc<Thread>) {
    make_runnable(t);
}

fn pick_cpu_for(t: &Thread) -> usize {
    if let Some(c) = t.pinned {
        return c;
    }
    let n = percpu::count();
    let last = t.cpu.load(Ordering::Relaxed).min(n - 1);
    if !SCHED_READY.load(Ordering::Relaxed) || n == 1 {
        return last;
    }
    // Prefer an idle CPU, otherwise the last one.
    if CPUS[last].in_idle.load(Ordering::Relaxed) {
        return last;
    }
    let online = |i: &usize| percpu::get(*i).online.load(Ordering::Relaxed);
    if let Some(i) = (0..n).filter(online).find(|&i| CPUS[i].in_idle.load(Ordering::Relaxed)) {
        return i;
    }
    // Least loaded (CPUs whose queue is busy right now are skipped).
    (0..n).filter(online).filter_map(|i| CPUS[i].rq.try_lock().map(|rq| (rq.len(), i))).min().map_or(last, |(_, i)| i)
}

fn make_runnable(t: Arc<Thread>) {
    t.set_state(State::Ready);
    let cpu = pick_cpu_for(&t);
    let boosted = t.pid() != 0 && t.pid() == FOCUS_PID.load(Ordering::Relaxed);
    {
        let mut rq = CPUS[cpu].rq.lock();
        if boosted { rq.high.push_back(t) } else { rq.normal.push_back(t) }
    }
    if cpu != hal::cpu_id() && SCHED_READY.load(Ordering::Relaxed) && CPUS[cpu].in_idle.load(Ordering::Relaxed) {
        hal::send_ipi(cpu, Ipi::Reschedule);
    }
}

/// Wake a blocked thread. Returns true if it was blocked.
///
/// Woken threads get a priority boost (high queue) and the target CPU is
/// asked to reschedule, so that I/O-bound and interactive threads respond
/// quickly instead of waiting for the current time slice to expire.
pub fn wake(t: &Arc<Thread>) -> bool {
    if t.cas_state(State::Blocked, State::Ready) {
        let t2 = t.clone();
        let cpu = pick_cpu_for(&t2);
        {
            let mut rq = CPUS[cpu].rq.lock();
            rq.high.push_back(t2);
        }
        if cpu != hal::cpu_id() {
            if SCHED_READY.load(Ordering::Relaxed) {
                hal::send_ipi(cpu, Ipi::Reschedule);
            }
        } else {
            set_need_resched();
        }
        true
    } else {
        false
    }
}

fn steal(cpu: usize) -> Option<Arc<Thread>> {
    let n = percpu::count();
    for k in 1..n {
        let victim = (cpu + k) % n;
        if let Some(mut rq) = CPUS[victim].rq.try_lock()
            && rq.len() > 0
            && let Some(t) = rq.steal(cpu)
        {
            return Some(t);
        }
    }
    None
}

/// Pick the next thread and switch to it.
pub fn schedule() {
    let irq = hal::irq_save();
    let cpu = hal::cpu_id();
    let cs = &CPUS[cpu];
    cs.need_resched.store(false, Ordering::Relaxed);
    let prev = unsafe { (*cs.current.get()).clone().expect("schedule without current") };
    let prev_state = prev.state();

    let mut next = cs.rq.lock().pop();
    if next.is_none() {
        next = steal(cpu);
    }
    let mut next = match next {
        Some(n) => n,
        None => {
            if prev_state == State::Running {
                // Nothing else to do; keep running.
                cs.slice.store(SLICE_TICKS, Ordering::Relaxed);
                hal::irq_restore(irq);
                return;
            }
            unsafe { (*cs.idle.get()).clone().unwrap() }
        }
    };

    if Arc::ptr_eq(&next, &prev) {
        prev.set_state(State::Running);
        cs.slice.store(SLICE_TICKS, Ordering::Relaxed);
        hal::irq_restore(irq);
        return;
    }

    // `next` may still be switching away on another CPU (it was woken while it
    // blocked there). Wait briefly for that, but not forever: that CPU can be
    // spinning here too, for a thread that is still on this CPU (two threads
    // woken while switching out, each queued on the other's CPU). Then give it
    // back to the run queue and run something else; the switch completes and a
    // later schedule() picks it up.
    if next.on_cpu.load(Ordering::Acquire) {
        let mut spins = 0u32;
        while next.on_cpu.load(Ordering::Acquire) && spins < 2000 {
            spins += 1;
            core::hint::spin_loop();
            crate::arch::spin_hook();
        }
        if next.on_cpu.load(Ordering::Acquire) {
            cs.rq.lock().high.push_front(next);
            cs.need_resched.store(true, Ordering::Relaxed);
            if prev_state == State::Running || prev.is_idle {
                // Keep running the current thread (or stay idle) and retry soon.
                if prev_state == State::Running {
                    prev.set_state(State::Running);
                }
                cs.slice.store(SLICE_TICKS, Ordering::Relaxed);
                hal::irq_restore(irq);
                return;
            }
            // The current thread is blocking or exiting: switch to idle.
            next = unsafe { (*cs.idle.get()).clone().unwrap() };
        }
    }

    if prev_state == State::Running && !prev.is_idle {
        // Preempted / yielded: back to the run queue.
        prev.set_state(State::Ready);
        let boosted = prev.pid() != 0 && prev.pid() == FOCUS_PID.load(Ordering::Relaxed);
        let mut rq = cs.rq.lock();
        if boosted { rq.high.push_back(prev.clone()) } else { rq.normal.push_back(prev.clone()) }
    } else if prev.is_idle {
        prev.set_state(State::Ready);
    }

    next.on_cpu.store(true, Ordering::Release);
    next.set_state(State::Running);
    next.cpu.store(cpu, Ordering::Relaxed);

    let now = hal::now_ns();
    let ran = now.saturating_sub(prev.last_start.load(Ordering::Relaxed));
    prev.cpu_ns.fetch_add(ran, Ordering::Relaxed);
    if let Some(p) = &prev.process {
        p.cpu_ns.fetch_add(ran, Ordering::Relaxed);
    }
    let pc = percpu::get(cpu);
    if prev.is_idle {
        pc.idle_ns.fetch_add(ran, Ordering::Relaxed);
        cs.in_idle.store(false, Ordering::Relaxed);
    } else {
        pc.busy_ns.fetch_add(ran, Ordering::Relaxed);
    }
    next.last_start.store(now, Ordering::Relaxed);
    cs.run_start.store(now, Ordering::Relaxed);
    cs.run_pid.store(if next.is_idle { 0 } else { next.pid() }, Ordering::Relaxed);
    if next.is_idle {
        cs.in_idle.store(true, Ordering::Relaxed);
    }

    // Address space
    let same_as = match (&prev.process, &next.process) {
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        _ => false,
    };
    if !same_as {
        match &next.process {
            Some(p) => {
                let a = p.aspace.lock();
                a.activate();
            }
            None => Arch::activate_user(Arch::kernel_root(), 0),
        }
    }
    unsafe {
        if prev.is_user() {
            Arch::fpu_save((*prev.fpu.get()).0.as_mut_ptr());
        }
        if next.is_user() {
            Arch::fpu_restore((*next.fpu.get()).0.as_ptr());
        }
    }
    Arch::set_kernel_stack(next.kstack.top());
    cs.slice.store(SLICE_TICKS, Ordering::Relaxed);

    let prev_ctx = prev.ctx.get();
    let next_ctx = next.ctx.get() as *const hal::KContext;
    unsafe {
        *cs.prev.get() = Some(prev);
        *cs.current.get() = Some(next);
        Arch::switch(prev_ctx, next_ctx);
    }
    // Back on this thread (possibly on another CPU).
    finish_switch();
    hal::irq_restore(irq);
}

/// Called right after a context switch, on the new thread.
fn finish_switch() {
    let cs = me();
    let prev = unsafe { (*cs.prev.get()).take() };
    if let Some(p) = prev {
        p.on_cpu.store(false, Ordering::Release);
        if p.state() == State::Dead {
            crate::proc::thread_reaped(&p);
        }
        drop(p);
    }
}

pub fn yield_now() {
    schedule();
}

pub fn set_need_resched() {
    me().need_resched.store(true, Ordering::Relaxed);
}

/// Called on interrupt/syscall exit with interrupts disabled.
pub fn preempt_point(_to_user: bool) {
    if !SCHED_READY.load(Ordering::Relaxed) {
        return;
    }
    if me().need_resched.load(Ordering::Relaxed) {
        schedule();
    }
}

pub fn timer_tick() {
    let cpu = hal::cpu_id();
    let pc = percpu::get(cpu);
    pc.ticks.fetch_add(1, Ordering::Relaxed);
    if !SCHED_READY.load(Ordering::Relaxed) {
        if cpu == 0 {
            crate::time::tick();
        }
        return;
    }
    let cs = &CPUS[cpu];
    if cpu == 0 {
        crate::time::tick();
        wake_sleepers();
    }
    let s = cs.slice.load(Ordering::Relaxed);
    if s <= 1 {
        cs.need_resched.store(true, Ordering::Relaxed);
    } else {
        cs.slice.store(s - 1, Ordering::Relaxed);
    }
    if cs.in_idle.load(Ordering::Relaxed) {
        cs.need_resched.store(true, Ordering::Relaxed);
    }
}

fn wake_sleepers() {
    let now = hal::now_ns();
    let mut woken: Vec<Arc<Thread>> = Vec::new();
    {
        let Some(mut s) = SLEEPERS.try_lock() else { return };
        let mut i = 0;
        while i < s.len() {
            if s[i].deadline <= now {
                woken.push(s.swap_remove(i).t);
            } else {
                i += 1;
            }
        }
    }
    for t in woken {
        wake(&t);
    }
}

/// Block the current thread until `deadline` (ns since boot) or an earlier wake.
pub fn sleep_until(deadline: u64) {
    let t = current().unwrap();
    {
        let mut s = SLEEPERS.lock();
        if hal::now_ns() >= deadline {
            return;
        }
        t.set_state(State::Blocked);
        s.push(Sleeper { deadline, t: t.clone() });
    }
    drop(t);
    schedule();
}

pub fn sleep_ms(ms: u64) {
    sleep_until(hal::now_ns().saturating_add(ms.saturating_mul(1_000_000)));
}

pub fn cancel_timeouts(t: &Arc<Thread>) {
    SLEEPERS.lock().retain(|s| !Arc::ptr_eq(&s.t, t));
}

/// Terminate the current thread.
pub fn exit_thread() -> ! {
    hal::irq_disable();
    let t = current().unwrap();
    t.set_state(State::Dead);
    drop(t);
    schedule();
    unreachable!("dead thread rescheduled");
}

/// Idle loop for a CPU.
fn idle_loop() -> ! {
    loop {
        hal::irq_disable();
        let cs = me();
        let has = cs.rq.lock().len() > 0;
        if has || cs.need_resched.load(Ordering::Relaxed) {
            schedule();
            hal::irq_enable();
            continue;
        }
        // Try to steal work before halting.
        if percpu::count() > 1
            && let Some(t) = steal(hal::cpu_id())
        {
            cs.rq.lock().normal.push_front(t);
            schedule();
            hal::irq_enable();
            continue;
        }
        cs.idle_since.store(hal::now_ns(), Ordering::Relaxed);
        hal::wait_for_interrupt(); // enables interrupts and halts
    }
}

/// Turn the current boot flow into the idle thread of this CPU and start
/// scheduling. Never returns.
pub fn run_cpu(cpu: usize) -> ! {
    let idle = new_thread("idle", None, Some(cpu), true).expect("idle thread");
    // The idle thread adopts the current stack (the boot stack / AP stack).
    idle.set_state(State::Running);
    idle.on_cpu.store(true, Ordering::Relaxed);
    idle.last_start.store(hal::now_ns(), Ordering::Relaxed);
    let cs = &CPUS[cpu];
    unsafe {
        *cs.idle.get() = Some(idle.clone());
        *cs.current.get() = Some(idle);
    }
    cs.run_start.store(hal::now_ns(), Ordering::Relaxed);
    cs.run_pid.store(0, Ordering::Relaxed);
    cs.in_idle.store(true, Ordering::Relaxed);
    percpu::get(cpu).online.store(true, Ordering::Release);
    if cpu == 0 {
        SCHED_READY.store(true, Ordering::Release);
    }
    <Arch as crate::hal::Timer>::start_tick(TICK_HZ);
    hal::irq_enable();
    idle_loop()
}

pub fn is_ready() -> bool {
    SCHED_READY.load(Ordering::Acquire)
}

// ---- wait queues ------------------------------------------------------------------

pub struct WaitQueue {
    waiters: SpinLock<VecDeque<Arc<Thread>>>,
}

impl WaitQueue {
    pub const fn new() -> Self {
        WaitQueue { waiters: SpinLock::named("waitq", VecDeque::new()) }
    }

    /// Block until `cond()` returns true. `cond` is evaluated with the queue
    /// locked, so a `wake_all` after making the condition true cannot be lost.
    pub fn wait_until(&self, mut cond: impl FnMut() -> bool) {
        loop {
            let t = current().unwrap();
            {
                let mut w = self.waiters.lock();
                if cond() {
                    return;
                }
                t.set_state(State::Blocked);
                w.push_back(t.clone());
            }
            schedule();
            self.waiters.lock().retain(|x| !Arc::ptr_eq(x, &t));
        }
    }

    /// Like `wait_until` but gives up at `deadline` (ns) or when the current
    /// process is killed. Returns true if the condition became true.
    pub fn wait_until_timeout(&self, deadline: Option<u64>, mut cond: impl FnMut() -> bool) -> bool {
        loop {
            let t = current().unwrap();
            {
                let mut w = self.waiters.lock();
                if cond() {
                    return true;
                }
                if let Some(d) = deadline
                    && hal::now_ns() >= d
                {
                    return false;
                }
                if crate::proc::current_killed() {
                    return false;
                }
                t.set_state(State::Blocked);
                w.push_back(t.clone());
                // Register the timeout in the same critical section that marks
                // the thread blocked. Registering it after the waiters lock was
                // released left a window with interrupts on: a preemption there
                // switched the thread out as blocked with no timeout recorded,
                // and a wait that only a timeout ends (SLEEP) never woke again.
                // (Lock order: waiters, then SLEEPERS; nothing takes them the other way.)
                if let Some(d) = deadline {
                    SLEEPERS.lock().push(Sleeper { deadline: d, t: t.clone() });
                }
            }
            schedule();
            self.waiters.lock().retain(|x| !Arc::ptr_eq(x, &t));
            if deadline.is_some() {
                cancel_timeouts(&t);
            }
        }
    }

    pub fn wake_all(&self) {
        let ws: Vec<Arc<Thread>> = self.waiters.lock().drain(..).collect();
        for t in ws {
            wake(&t);
        }
    }

    /// Wake every waiter; returns how many there were.
    pub fn wake_all_count(&self) -> usize {
        let ws: Vec<Arc<Thread>> = self.waiters.lock().drain(..).collect();
        let n = ws.len();
        for t in ws {
            wake(&t);
        }
        n
    }

    pub fn wake_one(&self) {
        let t = self.waiters.lock().pop_front();
        if let Some(t) = t {
            wake(&t);
        }
    }
}

impl Default for WaitQueue {
    fn default() -> Self {
        Self::new()
    }
}

/// Sleeping mutex for long critical sections (filesystems, drivers).
pub struct Mutex<T> {
    locked: AtomicBool,
    wq: WaitQueue,
    data: UnsafeCell<T>,
}

unsafe impl<T: Send> Sync for Mutex<T> {}
unsafe impl<T: Send> Send for Mutex<T> {}

pub struct MutexGuard<'a, T> {
    m: &'a Mutex<T>,
}

impl<T> Mutex<T> {
    pub const fn new(v: T) -> Self {
        Mutex { locked: AtomicBool::new(false), wq: WaitQueue::new(), data: UnsafeCell::new(v) }
    }
    #[track_caller]
    pub fn lock(&self) -> MutexGuard<'_, T> {
        if !is_ready() || current().is_none() {
            while self.locked.swap(true, Ordering::Acquire) {
                core::hint::spin_loop();
            }
            return MutexGuard { m: self };
        }
        if self.locked.swap(true, Ordering::Acquire) {
            // About to sleep. With interrupts off (inside a spin lock) that can
            // deadlock the machine; report it once so the suite catches it.
            if !<Arch as hal::Cpu>::irqs_enabled() && !SLEEP_IN_ATOMIC_REPORTED.swap(true, Ordering::Relaxed) {
                let at = core::panic::Location::caller();
                let cpu = hal::cpu_id();
                klog!(
                    "BUG: sleeping lock waited on with interrupts off (inside a spin lock?) on cpu {} at {}:{} (last spin lock taken: '{}')",
                    cpu,
                    at.file(),
                    at.line(),
                    crate::sync::last_spin_lock(cpu)
                );
            }
            self.wq.wait_until(|| !self.locked.swap(true, Ordering::Acquire));
        }
        MutexGuard { m: self }
    }
    /// The lock if it is free now, without waiting.
    pub fn try_lock(&self) -> Option<MutexGuard<'_, T>> {
        if self.locked.swap(true, Ordering::Acquire) { None } else { Some(MutexGuard { m: self }) }
    }
}

/// Set once the first "sleeping lock with interrupts off" was logged.
static SLEEP_IN_ATOMIC_REPORTED: AtomicBool = AtomicBool::new(false);

impl<T> Drop for MutexGuard<'_, T> {
    fn drop(&mut self) {
        self.m.locked.store(false, Ordering::Release);
        self.m.wq.wake_one();
    }
}

impl<T> core::ops::Deref for MutexGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        unsafe { &*self.m.data.get() }
    }
}
impl<T> core::ops::DerefMut for MutexGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        unsafe { &mut *self.m.data.get() }
    }
}

// ---- statistics --------------------------------------------------------------------

/// What `cpu` is doing now and for how long it has not been charged:
/// (idle, pid of the running process or 0, nanoseconds since its switch).
pub fn uncharged(cpu: usize) -> (bool, u32, u64) {
    let cs = &CPUS[cpu];
    let start = cs.run_start.load(Ordering::Relaxed);
    let ns = if start == 0 { 0 } else { hal::now_ns().saturating_sub(start) };
    (cs.in_idle.load(Ordering::Relaxed), cs.run_pid.load(Ordering::Relaxed), ns)
}

pub fn runnable_on(cpu: usize) -> usize {
    CPUS[cpu].rq.lock().len()
}
