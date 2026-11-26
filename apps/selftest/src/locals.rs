//! Local stream sockets (`LOCAL_LISTEN` / `CONNECT` / `ACCEPT`, `SOCKETPAIR`,
//! `LOCAL_PEER`): talking to another process, end of file and broken
//! connections, names coming and going, poll, signals, and what is refused.

use alloc::format;
use alloc::string::String;
use core::sync::atomic::{AtomicU32, Ordering};

use rt::abi::poll::{HUP, IN};
use rt::abi::{PollFd, err, sig};
use rt::{fs, local, proc, signal, sys};

fn check_all(name: &str, checks: &[bool]) -> bool {
    match checks.iter().position(|ok| !ok) {
        None => true,
        Some(i) => {
            rt::println!("selftest: {}: check {} failed", name, i);
            false
        }
    }
}

/// A name no other run uses.
fn unique(what: &str) -> String {
    format!("selftest-{}-{}", proc::getpid(), what)
}

fn read_exact(fd: usize, n: usize) -> alloc::vec::Vec<u8> {
    let mut out = alloc::vec![0u8; n];
    let mut got = 0;
    while got < n {
        match fs::read_fd(fd, &mut out[got..]) {
            Ok(0) | Err(_) => break,
            Ok(k) => got += k,
        }
    }
    out.truncate(got);
    out
}

/// Every check: (name, passed).
pub fn checks() -> [(&'static str, bool); 9] {
    [
        ("local: socket pair both ways", pair_both_ways()),
        ("local: client and server processes", with_child()),
        ("local: end of file and broken pipe", closed_ends()),
        ("local: names taken and freed", names()),
        ("local: full queue -> EAGAIN", backlog()),
        ("local: poll readiness", polled()),
        ("local: signal ends accept -> EINTR", crate::run(&["local-eintr"]) == 0),
        ("local: signal ends a read -> EINTR", crate::run(&["local-read-eintr"]) == 0),
        ("local: refusals", refusals()),
    ]
}

fn pair_both_ways() -> bool {
    let Ok((a, b)) = local::pair(0) else { return false };
    let me = proc::getpid();
    let ok = [
        fs::write_fd(a, b"ping") == Ok(4),
        read_exact(b, 4) == b"ping",
        fs::write_fd(b, b"pong!") == Ok(5),
        read_exact(a, 5) == b"pong!",
        local::peer(a) == Ok(me) && local::peer(b) == Ok(me),
    ];
    fs::close_fd(a);
    fs::close_fd(b);
    check_all("local pair", &ok)
}

/// The child (`selftest local-client NAME PARENT-PID`) connects, says hello, waits for
/// the answer and checks who it talks to.
fn with_child() -> bool {
    let name = unique("server");
    let Ok(l) = local::listen(&name, 4) else { return false };
    let me = format!("{}", proc::getpid());
    let Ok(child) = proc::spawn_ex("/sys/apps/selftest", &["local-client", &name, &me], "", [-1, -1, -1]) else {
        fs::close_fd(l);
        return false;
    };
    let ok = match local::accept(l, 0) {
        Ok(c) => {
            let hello = read_exact(c, 5) == b"hello";
            let wrote = fs::write_fd(c, b"world") == Ok(5);
            let peer = local::peer(c) == Ok(child);
            fs::close_fd(c);
            [hello, wrote, peer]
        }
        Err(_) => [false; 3],
    };
    let code = proc::wait(child);
    fs::close_fd(l);
    check_all("local child", &[ok[0], ok[1], ok[2], code == Ok(0)])
}

fn closed_ends() -> bool {
    let Ok((a, b)) = local::pair(0) else { return false };
    let _ = fs::write_fd(a, b"last");
    fs::close_fd(a);
    // What was sent before the close still arrives, then end of file.
    let rest = read_exact(b, 4) == b"last";
    let mut buf = [0u8; 4];
    let eof = fs::read_fd(b, &mut buf) == Ok(0);
    let broken = fs::write_fd(b, b"x") == Err(-err::EPIPE);
    fs::close_fd(b);
    check_all("local closed", &[rest, eof, broken])
}

fn names() -> bool {
    let name = unique("names");
    let first = local::listen(&name, 2);
    let taken = local::listen(&name, 2) == Err(-err::EADDRINUSE);
    // A connection still waiting when the listener closes reads end of file.
    let waiting = local::connect(&name, 0);
    if let Ok(l) = first {
        fs::close_fd(l);
    }
    let mut buf = [0u8; 1];
    let dropped = waiting.is_ok_and(|c| fs::read_fd(c, &mut buf) == Ok(0) && fs::write_fd(c, b"x") == Err(-err::EPIPE));
    if let Ok(c) = waiting {
        fs::close_fd(c);
    }
    let refused = local::connect(&name, 0) == Err(-err::ECONNREFUSED);
    let again = local::listen(&name, 2);
    let reused = again.is_ok();
    if let Ok(l) = again {
        fs::close_fd(l);
    }
    check_all("local names", &[first.is_ok(), taken, waiting.is_ok(), dropped, refused, reused])
}

fn backlog() -> bool {
    let name = unique("backlog");
    let Ok(l) = local::listen(&name, 1) else { return false };
    let c1 = local::connect(&name, 0);
    let c2 = local::connect(&name, 0);
    let full = c2 == Err(-err::EAGAIN);
    // Accepting makes room again.
    let accepted = local::accept(l, local::NONBLOCK);
    let c3 = local::connect(&name, 0);
    let ok = [c1.is_ok(), full, accepted.is_ok(), c3.is_ok()];
    for fd in [c1.ok(), c2.ok(), accepted.ok(), c3.ok(), Some(l)].into_iter().flatten() {
        fs::close_fd(fd);
    }
    check_all("local backlog", &ok)
}

fn polled() -> bool {
    let name = unique("poll");
    let Ok(l) = local::listen(&name, 2) else { return false };
    let pf = |fd: usize| PollFd { fd: fd as i32, events: IN, revents: 0 };
    let mut f = [pf(l)];
    let idle = fs::poll(&mut f, Some(0)) == Ok(0);
    let c = local::connect(&name, 0);
    let mut f = [pf(l)];
    let pending = fs::poll(&mut f, Some(0)) == Ok(1) && f[0].revents & IN != 0;
    let s = local::accept(l, local::NONBLOCK);
    let (mut data, mut hup) = (false, false);
    if let (Ok(c), Ok(s)) = (c, s) {
        let _ = fs::write_fd(c, b"!");
        let mut f = [pf(s)];
        data = fs::poll(&mut f, Some(1000)) == Ok(1) && f[0].revents & IN != 0;
        let _ = read_exact(s, 1);
        fs::close_fd(c);
        let mut f = [pf(s)];
        hup = fs::poll(&mut f, Some(1000)) == Ok(1) && f[0].revents & HUP != 0;
        fs::close_fd(s);
    }
    // Non-blocking accept with nobody waiting.
    let empty = local::accept(l, local::NONBLOCK) == Err(-err::EAGAIN);
    fs::close_fd(l);
    check_all("local poll", &[idle, pending, data, hup, empty])
}

fn refusals() -> bool {
    let long = "n".repeat(local::MAX_NAME + 1);
    let max = unique("x") + &"m".repeat(local::MAX_NAME - unique("x").len());
    let (pr, pw) = proc::pipe(0).unwrap_or((998, 997));
    let pair = local::pair(local::NONBLOCK);
    let name = unique("refusals");
    let l = local::listen(&name, 1);
    let lfd = *l.as_ref().unwrap_or(&996);
    let mut buf = [0u8; 4];
    let ok = [
        local::listen("", 1) == Err(-err::EINVAL),
        local::listen(&long, 1) == Err(-err::ENAMETOOLONG),
        local::listen("a\0b", 1) == Err(-err::EINVAL),
        local::listen("zero-backlog", 0) == Err(-err::EINVAL),
        local::listen("big-backlog", local::MAX_BACKLOG + 1) == Err(-err::EINVAL),
        // The longest name is fine.
        local::listen(&max, 1).is_ok_and(|fd| {
            fs::close_fd(fd);
            true
        }),
        local::connect("selftest-nobody-listens", 0) == Err(-err::ECONNREFUSED),
        local::connect(&name, 0x80) == Err(-err::EINVAL),
        local::accept(lfd, 0x80) == Err(-err::EINVAL),
        local::accept(pr, 0) == Err(-err::ENOTSOCK),
        pair.is_ok_and(|(a, _)| local::accept(a, 0) == Err(-err::EINVAL)),
        local::accept(999, 0) == Err(-err::EBADF),
        fs::read_fd(lfd, &mut buf) == Err(-err::ENOTCONN),
        local::peer(lfd) == Err(-err::ENOTCONN),
        local::peer(pw) == Err(-err::ENOTSOCK),
        // A non-blocking pair with nothing to read.
        pair.is_ok_and(|(a, _)| fs::read_fd(a, &mut buf) == Err(-err::EAGAIN)),
        sys::call2(sys::SOCKETPAIR, 0, 0x80) == -err::EINVAL,
    ];
    for fd in [Some(pr), Some(pw), l.ok(), pair.ok().map(|p| p.0), pair.ok().map(|p| p.1)].into_iter().flatten() {
        fs::close_fd(fd);
    }
    check_all("local refusals", &ok)
}

static HITS: AtomicU32 = AtomicU32::new(0);

extern "C" fn count(_s: u32) {
    HITS.fetch_add(1, Ordering::SeqCst);
}

/// Children: `selftest local-*`.
pub fn child(name: &str, args: &[String]) -> i32 {
    match name {
        "local-client" => {
            let (Some(server), Some(parent)) = (args.first(), args.get(1).and_then(|p| p.parse::<u32>().ok())) else { return 2 };
            let Ok(c) = local::connect(server, 0) else { return 3 };
            if fs::write_fd(c, b"hello") != Ok(5) {
                return 4;
            }
            if read_exact(c, 5) != b"world" {
                return 5;
            }
            // The server answered from the parent process.
            if local::peer(c) != Ok(parent) {
                return 6;
            }
            0
        }
        "local-eintr" | "local-read-eintr" => {
            let Ok(l) = local::listen(&unique("eintr"), 1) else { return 2 };
            let Ok((a, _b)) = local::pair(0) else { return 2 };
            signal::handle(sig::USR1, count).unwrap();
            let me = proc::getpid();
            // The sender blocks USR1 itself, so only the accepting thread takes it.
            let _ = rt::thread::spawn(move || {
                let _ = signal::block(sig::bit(sig::USR1));
                rt::time::sleep_ms(300);
                let _ = signal::send(me, sig::USR1);
            });
            let r = if name == "local-eintr" { local::accept(l, 0) } else { fs::read_fd(a, &mut [0u8; 4]) };
            (r == Err(-err::EINTR) && HITS.load(Ordering::SeqCst) == 1) as i32 ^ 1
        }
        _ => 1,
    }
}
