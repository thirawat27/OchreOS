//! `POLL`: readiness of pipes (and, from a scripted boot case, of a TCP
//! socket), waking when another thread writes, time limits, interruption by a
//! signal, and what must be refused.

use core::sync::atomic::{AtomicU32, Ordering};

use rt::abi::poll::{ERR, HUP, IN, MAX_FDS, NVAL, OUT};
use rt::abi::{PollFd, err, sig};
use rt::{fs, proc, signal, sys};

fn pfd(fd: usize, events: u16) -> PollFd {
    PollFd { fd: fd as i32, events, revents: 0 }
}

fn now_ms() -> u64 {
    rt::time::uptime_ms()
}

/// Every check: (name, passed).
pub fn checks() -> [(&'static str, bool); 9] {
    [
        ("poll: pipe readiness", pipe_readiness()),
        ("poll: pipe end closed -> HUP/ERR", closed_ends()),
        ("poll: wakes on a write", wakes_on_write(Some(10_000))),
        ("poll: huge timeout still waits", wakes_on_write(Some(u64::MAX))),
        ("poll: time limit honoured", time_limit()),
        ("poll: signal -> EINTR", crate::run(&["poll-eintr"]) == 0),
        ("poll: bad fds -> NVAL / skipped", bad_fds()),
        ("poll: too many entries -> EINVAL", too_many()),
        ("poll: bad pointer kills caller", crate::run(&["poll-badptr"]) == -(100 + rt::abi::fault::BAD_SYSCALL_POINTER)),
    ]
}

fn pipe_readiness() -> bool {
    let Ok((r, w)) = proc::pipe(0) else { return false };
    let mut f = [pfd(r, IN), pfd(w, OUT)];
    let before = fs::poll(&mut f, Some(0)) == Ok(1) && f[0].revents == 0 && f[1].revents == OUT;
    let _ = fs::write_fd(w, b"x");
    let after = fs::poll(&mut f, Some(0)) == Ok(2) && f[0].revents == IN && f[1].revents == OUT;
    fs::close_fd(r);
    fs::close_fd(w);
    before && after
}

fn closed_ends() -> bool {
    let Ok((r, w)) = proc::pipe(0) else { return false };
    fs::close_fd(w);
    let mut f = [pfd(r, IN)];
    let eof = fs::poll(&mut f, Some(0)) == Ok(1) && f[0].revents == IN | HUP;
    fs::close_fd(r);
    let Ok((r, w)) = proc::pipe(0) else { return false };
    fs::close_fd(r);
    // ERR is reported even though only OUT was asked for.
    let mut f = [pfd(w, OUT)];
    let broken = fs::poll(&mut f, Some(0)) == Ok(1) && f[0].revents == OUT | ERR;
    fs::close_fd(w);
    eof && broken
}

/// A thread writes after 300 ms; poll must sleep until then, not return early.
fn wakes_on_write(timeout: Option<u64>) -> bool {
    let Ok((r, w)) = proc::pipe(0) else { return false };
    let t0 = now_ms();
    let writer = rt::thread::spawn(move || {
        rt::time::sleep_ms(300);
        let _ = fs::write_fd(w, b"y");
    });
    let mut f = [pfd(r, IN)];
    let n = fs::poll(&mut f, timeout);
    let waited = now_ms() - t0;
    let ok = writer.is_ok() && n == Ok(1) && f[0].revents == IN && waited >= 250;
    if !ok {
        rt::println!("selftest: poll wake: {:?} revents {:#x} after {} ms", n, f[0].revents, waited);
    }
    rt::time::sleep_ms(50);
    fs::close_fd(r);
    fs::close_fd(w);
    ok
}

fn time_limit() -> bool {
    let Ok((r, w)) = proc::pipe(0) else { return false };
    let t0 = now_ms();
    let mut f = [pfd(r, IN)];
    let n = fs::poll(&mut f, Some(200));
    let waited = now_ms() - t0;
    fs::close_fd(r);
    fs::close_fd(w);
    n == Ok(0) && f[0].revents == 0 && (150..5000).contains(&waited)
}

fn bad_fds() -> bool {
    let mut f = [pfd(999, IN), PollFd { fd: -1, events: IN, revents: 0x7777 }];
    // NVAL is reported without being asked for; a negative fd is skipped.
    fs::poll(&mut f, Some(0)) == Ok(1) && f[0].revents == NVAL && f[1].revents == 0
}

fn too_many() -> bool {
    let mut f = alloc::vec![PollFd { fd: -1, events: 0, revents: 0 }; MAX_FDS + 1];
    let over = fs::poll(&mut f, Some(0)) == Err(-err::EINVAL);
    let at_limit = fs::poll(&mut f[..MAX_FDS], Some(0)) == Ok(0);
    // A count that would overflow the address computation.
    let huge = sys::call3(sys::POLL, f.as_mut_ptr() as usize, usize::MAX, 0) == -err::EINVAL;
    over && at_limit && huge
}

static HITS: AtomicU32 = AtomicU32::new(0);

extern "C" fn count(_s: u32) {
    HITS.fetch_add(1, Ordering::SeqCst);
}

/// Children: `selftest poll-*`.
pub fn child(name: &str) -> i32 {
    match name {
        "poll-eintr" => {
            let Ok((r, _w)) = proc::pipe(0) else { return 2 };
            signal::handle(sig::USR1, count).unwrap();
            let me = proc::getpid();
            // The sender blocks USR1 itself, so only the polling thread can take it.
            let _ = rt::thread::spawn(move || {
                let _ = signal::block(sig::bit(sig::USR1));
                rt::time::sleep_ms(300);
                let _ = signal::send(me, sig::USR1);
            });
            let mut f = [pfd(r, IN)];
            let n = fs::poll(&mut f, None);
            (n == Err(-err::EINTR) && HITS.load(Ordering::SeqCst) == 1) as i32 ^ 1
        }
        "poll-badptr" => {
            sys::call3(sys::POLL, 0xffff_8000_0000_0000, 1, 0);
            1
        }
        "poll-net" => net(),
        _ => 2,
    }
}

/// `selftest poll-net IP PORT`: TCP readiness against an HTTP server.
fn net() -> i32 {
    let args = rt::args();
    let ip = args.get(1).and_then(|s| rt::net::parse_ip(s));
    let port = args.get(2).and_then(|s| s.parse::<u16>().ok());
    let (Some(ip), Some(port)) = (ip, port) else { return 2 };
    let Ok(s) = rt::net::TcpStream::connect(ip, port) else { return 3 };
    let fd = s.fd();
    let mut f = [pfd(fd, IN | OUT)];
    // Connected and nothing received yet: writable, not readable.
    let writable = fs::poll(&mut f, Some(0)) == Ok(1) && f[0].revents == OUT;
    let _ = s.send_all(b"GET / HTTP/1.0\r\nHost: x\r\n\r\n");
    let mut f = [pfd(fd, IN)];
    let readable = fs::poll(&mut f, Some(10_000)) == Ok(1) && f[0].revents & IN != 0;
    let mut buf = [0u8; 4096];
    while let Ok(1..) = s.recv(&mut buf) {}
    // The server closed the connection: end of stream.
    let mut f = [pfd(fd, IN)];
    let hup = fs::poll(&mut f, Some(5_000)) == Ok(1) && f[0].revents & (IN | HUP) == IN | HUP;
    rt::println!("selftest: poll-net writable={} readable={} hup={}", writable, readable, hup);
    if writable && readable && hup {
        rt::println!("selftest: poll-net PASS");
        0
    } else {
        1
    }
}
