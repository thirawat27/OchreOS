//! Threads, locks, channels, thread-locals and their refusals.
use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex, OnceLock, RwLock};
use std::thread;
use std::time::Duration;

pub fn run(check: &mut dyn FnMut(&str, bool)) {
    // 8 threads x 10 000 increments under a Mutex.
    let m = Arc::new(Mutex::new(0u64));
    let hs: Vec<_> = (0..8)
        .map(|_| {
            let m = m.clone();
            thread::spawn(move || {
                for _ in 0..10_000 {
                    *m.lock().unwrap() += 1;
                }
            })
        })
        .collect();
    let joined = hs.into_iter().all(|h| h.join().is_ok());
    check("8 threads share a Mutex", joined && *m.lock().unwrap() == 80_000);

    // Join returns the value.
    let h = thread::spawn(|| (1..=100u64).sum::<u64>());
    check("join returns the result", h.join().ok() == Some(5050));

    // Condvar ping-pong.
    let pair = Arc::new((Mutex::new(0u32), Condvar::new()));
    let p2 = pair.clone();
    let h = thread::spawn(move || {
        let (l, c) = &*p2;
        for i in 0..50 {
            let mut g = l.lock().unwrap();
            while *g != i * 2 {
                g = c.wait(g).unwrap();
            }
            *g += 1;
            c.notify_all();
        }
    });
    {
        let (l, c) = &*pair;
        for i in 0..50 {
            let mut g = l.lock().unwrap();
            while *g != i * 2 + 1 {
                g = c.wait(g).unwrap();
            }
            *g += 1;
            c.notify_all();
        }
    }
    check("Condvar ping-pong", h.join().is_ok() && *pair.0.lock().unwrap() == 100);

    // Condvar wait with a timeout that runs out.
    let (l, c) = (Mutex::new(()), Condvar::new());
    let (_g, t) = c.wait_timeout(l.lock().unwrap(), Duration::from_millis(30)).unwrap();
    check("Condvar timeout", t.timed_out());

    // mpsc with many senders.
    let (tx, rx) = mpsc::channel();
    for i in 0..6 {
        let tx = tx.clone();
        thread::spawn(move || {
            for j in 0..100 {
                tx.send(i * 1000 + j).unwrap();
            }
        });
    }
    drop(tx);
    let got: Vec<i32> = rx.iter().collect();
    check("mpsc with 6 senders", got.len() == 600);

    // RwLock: readers together, a writer alone.
    let rw = Arc::new(RwLock::new(0));
    let readers: Vec<_> = (0..4)
        .map(|_| {
            let rw = rw.clone();
            thread::spawn(move || {
                for _ in 0..200 {
                    let _r = rw.read().unwrap();
                }
            })
        })
        .collect();
    let w = {
        let rw = rw.clone();
        thread::spawn(move || {
            for _ in 0..200 {
                *rw.write().unwrap() += 1;
            }
        })
    };
    let ok = readers.into_iter().all(|h| h.join().is_ok()) && w.join().is_ok();
    check("RwLock readers and a writer", ok && *rw.read().unwrap() == 200);

    // thread_local values per thread.
    thread_local!(static T: Cell<u32> = const { Cell::new(0) });
    T.with(|t| t.set(7));
    let other = thread::spawn(|| {
        T.with(|t| {
            let first = t.get();
            t.set(9);
            (first, t.get())
        })
    })
    .join()
    .unwrap();
    check("thread_local per thread", other == (0, 9) && T.with(|t| t.get()) == 7);

    // Destructors of thread-locals run when the thread ends.
    static DROPS: AtomicUsize = AtomicUsize::new(0);
    struct D;
    impl Drop for D {
        fn drop(&mut self) {
            DROPS.fetch_add(1, Ordering::SeqCst);
        }
    }
    thread_local!(static DD: D = const { D });
    thread::spawn(|| DD.with(|_| ())).join().unwrap();
    check("thread_local destructor runs", DROPS.load(Ordering::SeqCst) == 1);

    // OnceLock raced by many threads.
    static ONCE: OnceLock<u32> = OnceLock::new();
    static RUNS: AtomicUsize = AtomicUsize::new(0);
    let hs: Vec<_> = (0..6).map(|i| thread::spawn(move || *ONCE.get_or_init(|| { RUNS.fetch_add(1, Ordering::SeqCst); i }))).collect();
    let vals: Vec<u32> = hs.into_iter().map(|h| h.join().unwrap()).collect();
    check("OnceLock initialised once", RUNS.load(Ordering::SeqCst) == 1 && vals.windows(2).all(|w| w[0] == w[1]));

    // Names, ids, parallelism, sleep.
    let n = thread::Builder::new().name("worker".into()).spawn(|| thread::current().name().map(String::from)).unwrap().join().unwrap();
    check("thread names", n.as_deref() == Some("worker"));
    let a = thread::spawn(|| thread::current().id()).join().unwrap();
    check("thread ids differ", a != thread::current().id());
    check("available_parallelism", thread::available_parallelism().map(|n| n.get() >= 1).unwrap_or(false));
    // Refusal: an absurd stack size fails cleanly instead of crashing.
    let huge = thread::Builder::new().stack_size(usize::MAX / 2).spawn(|| ());
    check("absurd stack size refused", huge.is_err());
    // Many short threads one after another (stacks are given back).
    let mut ok = true;
    for i in 0..200 {
        ok &= thread::spawn(move || i * 2).join().ok() == Some(i * 2);
    }
    check("200 threads in turn", ok);
}
