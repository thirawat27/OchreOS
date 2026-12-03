//! The socket calls behind listeners and UDP (`NET_BIND`, `NET_LISTEN`,
//! `NET_ACCEPT`, `NET_SENDTO`, `NET_RECVFROM`, `NET_SOCKNAME`): what they
//! must refuse. None of it sends anything on the network. Skipped (passing)
//! on a machine without a network card.

use rt::abi::{SockAddr, err, sock, sys};
use rt::sys::{call2, call3, call5};

fn socket(kind: usize) -> Option<usize> {
    // The network thread may still be starting.
    for _ in 0..100 {
        let r = call2(sys::SOCKET, kind, 0);
        if r >= 0 {
            return Some(r as usize);
        }
        if r != -err::ENETDOWN {
            return None;
        }
        rt::time::sleep_ms(20);
    }
    None
}

fn close(fd: usize) {
    rt::fs::close_fd(fd);
}

fn addr(family: usize, ip: [u8; 4], port: u16) -> SockAddr {
    let mut a = SockAddr { family: family as u32, port, ..SockAddr::default() };
    a.ip[..4].copy_from_slice(&ip);
    a
}

fn ptr<T>(v: &T) -> usize {
    v as *const T as usize
}

/// Address of a buffer the kernel writes into. It must come from a mutable
/// reference: memory behind a shared one is assumed never to change.
fn out_ptr<T>(v: &mut T) -> usize {
    v as *mut T as usize
}

/// Every check: (name, passed).
pub fn checks() -> [(&'static str, bool); 4] {
    let up = rt::net::info().up != 0;
    if !up {
        rt::log("selftest: net calls: no network card, skipped");
    }
    [
        ("net: listener refusals", !up || listener()),
        ("net: datagram refusals", !up || datagrams()),
        ("net: calls on other descriptors", !up || other_fds()),
        ("net: option and shutdown refusals", !up || options()),
    ]
}

fn listener() -> bool {
    let (Some(s), Some(t)) = (socket(sock::TCP), socket(sock::TCP)) else { return false };
    let ok = core::cell::Cell::new(true);
    let expect = |name: &str, got: isize, want: isize| {
        if got != want {
            rt::log(&alloc::format!("selftest: net {name}: {got}, expected {want}"));
            ok.set(false);
        }
    };
    expect("listen before bind", call2(sys::NET_LISTEN, s, 4), -err::EINVAL);
    expect("accept before listen", call3(sys::NET_ACCEPT, s, 0, 0), -err::EINVAL);
    expect("port out of range", call2(sys::NET_BIND, s, 70_000), -err::EINVAL);
    let port = call2(sys::NET_BIND, s, 0);
    if port <= 0 {
        rt::log("selftest: net bind to a free port failed");
        ok.set(false);
    }
    expect("bind twice", call2(sys::NET_BIND, s, 0), -err::EINVAL);
    expect("port in use", call2(sys::NET_BIND, t, port as usize), -err::EADDRINUSE);
    expect("accept on a bound socket", call3(sys::NET_ACCEPT, s, 0, 0), -err::EINVAL);
    // A huge backlog is cut to the most allowed.
    expect("listen", call2(sys::NET_LISTEN, s, usize::MAX), 0);
    expect("listen twice", call2(sys::NET_LISTEN, s, 4), -err::EINVAL);
    expect("accept with nothing waiting (no wait)", call3(sys::NET_ACCEPT, s, 0, 0), -err::EAGAIN);
    let t0 = rt::time::uptime_ms();
    expect("accept with nothing waiting (50 ms)", call3(sys::NET_ACCEPT, s, 0, 50), -err::ETIMEDOUT);
    let waited = rt::time::uptime_ms() - t0;
    if !(40..2000).contains(&waited) {
        rt::log(&alloc::format!("selftest: net accept waited {waited} ms for a 50 ms limit"));
        ok.set(false);
    }
    expect("connect a listener", call3(sys::CONNECT, s, 0x0a00_0202, 80), -err::EINVAL);
    let a = addr(sock::AF_INET, [10, 0, 2, 2], 9);
    expect("datagram on TCP", unsafe { rt::sys::syscall6(sys::NET_SENDTO, s, ptr(&a), 1, ptr(&a), 0, 0) }, -err::EINVAL);
    let mut b = [0u8; 4];
    expect("receive datagram on TCP", call5(sys::NET_RECVFROM, s, b.as_mut_ptr() as usize, 4, 0, 0), -err::EINVAL);
    let mut name = SockAddr::default();
    expect("listener name", call2(sys::NET_SOCKNAME, s, out_ptr(&mut name)), 0);
    if name.port as isize != port {
        rt::log(&alloc::format!("selftest: net listener name port {} vs {port}", name.port));
        ok.set(false);
    }
    close(s);
    // The port is free again once the listener is closed.
    expect("port free after close", call2(sys::NET_BIND, t, port as usize), port);
    close(t);
    ok.get()
}

fn datagrams() -> bool {
    let Some(u) = socket(sock::UDP) else { return false };
    let ok = core::cell::Cell::new(true);
    let expect = |name: &str, got: isize, want: isize| {
        if got != want {
            rt::log(&alloc::format!("selftest: net {name}: {got}, expected {want}"));
            ok.set(false);
        }
    };
    let mut b = [0u8; 8];
    expect("receive on an unbound socket", call5(sys::NET_RECVFROM, u, b.as_mut_ptr() as usize, 8, 0, 0), -err::EINVAL);
    let send = |a: &SockAddr, len: usize| unsafe { rt::sys::syscall6(sys::NET_SENDTO, u, b.as_ptr() as usize, len, ptr(a), 0, 0) };
    expect("unknown address family", send(&addr(9, [10, 0, 2, 2], 9), 1), -err::EINVAL);
    expect("port 0", send(&addr(sock::AF_INET, [10, 0, 2, 2], 0), 1), -err::EINVAL);
    expect("unspecified address", send(&addr(sock::AF_INET, [0, 0, 0, 0], 9), 1), -err::EINVAL);
    expect("datagram too large", send(&addr(sock::AF_INET, [10, 0, 2, 2], 9), sock::MAX_DATAGRAM + 1), -err::EINVAL);
    let mut name = SockAddr::default();
    expect("name before bind", call2(sys::NET_SOCKNAME, u, out_ptr(&mut name)), 0);
    if name.port != 0 {
        ok.set(false);
    }
    let port = call2(sys::NET_BIND, u, 0);
    expect("name after bind", call2(sys::NET_SOCKNAME, u, out_ptr(&mut name)), 0);
    if port <= 0 || name.port as isize != port || name.family as usize != sock::AF_INET {
        rt::log(&alloc::format!("selftest: net bound name {:?} vs port {port}", name));
        ok.set(false);
    }
    expect("receive with nothing waiting (no wait)", call5(sys::NET_RECVFROM, u, b.as_mut_ptr() as usize, 8, 0, 0), -err::EAGAIN);
    expect("listen on UDP", call2(sys::NET_LISTEN, u, 1), -err::EINVAL);
    close(u);
    ok.get()
}

fn options() -> bool {
    let (Some(t), Some(u)) = (socket(sock::TCP), socket(sock::UDP)) else { return false };
    let mut bad = alloc::vec::Vec::new();
    for (name, got, want) in [
        ("unknown option", call3(sys::NET_SETOPT, t, 99, 1), -err::EINVAL),
        ("zero read time limit", call3(sys::NET_SETOPT, t, sock::OPT_RECV_TIMEOUT, 0), -err::EINVAL),
        ("zero send time limit", call3(sys::NET_SETOPT, t, sock::OPT_SEND_TIMEOUT, 0), -err::EINVAL),
        ("non-blocking 2", call3(sys::NET_SETOPT, t, sock::OPT_NONBLOCK, 2), -err::EINVAL),
        ("read time limit", call3(sys::NET_SETOPT, t, sock::OPT_RECV_TIMEOUT, 500), 0),
        ("no read time limit", call3(sys::NET_SETOPT, t, sock::OPT_RECV_TIMEOUT, usize::MAX), 0),
        ("non-blocking on", call3(sys::NET_SETOPT, t, sock::OPT_NONBLOCK, 1), 0),
        ("shutdown unconnected", call2(sys::NET_SHUTDOWN, t, sock::SHUT_BOTH), -err::ENOTCONN),
        ("shutdown direction 7", call2(sys::NET_SHUTDOWN, t, 7), -err::EINVAL),
        ("shutdown UDP", call2(sys::NET_SHUTDOWN, u, sock::SHUT_WRITE), -err::EINVAL),
        ("option on a closed descriptor", call3(sys::NET_SETOPT, 4000, sock::OPT_NONBLOCK, 1), -err::EBADF),
    ] {
        if got != want {
            bad.push(alloc::format!("{name}: {got}, expected {want}"));
        }
    }
    // A non-blocking unconnected socket still says it is not connected.
    let mut b = [0u8; 4];
    let r = call3(sys::RECV, t, b.as_mut_ptr() as usize, 4);
    if r != -err::ENOTCONN {
        bad.push(alloc::format!("read on a non-blocking unconnected socket: {r}"));
    }
    for m in &bad {
        rt::log(&alloc::format!("selftest: net {m}"));
    }
    close(t);
    close(u);
    bad.is_empty()
}

fn other_fds() -> bool {
    // Pipe ends and a descriptor that is not open are not sockets.
    let Ok((r, w)) = rt::proc::pipe(0) else { return false };
    let bad = 4000;
    let mut ok = true;
    for fd in [r, w, bad] {
        for (n, got) in [
            ("bind", call2(sys::NET_BIND, fd, 0)),
            ("listen", call2(sys::NET_LISTEN, fd, 1)),
            ("accept", call3(sys::NET_ACCEPT, fd, 0, 0)),
            ("name", call2(sys::NET_SOCKNAME, fd, 0)),
        ] {
            if got != -err::EBADF {
                rt::log(&alloc::format!("selftest: net {n} on fd {fd}: {got}"));
                ok = false;
            }
        }
    }
    close(r);
    close(w);
    ok
}
