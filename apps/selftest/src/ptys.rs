//! Pseudo-terminals (`PTY_OPEN`, `PTY_CTL`): line editing, echo, end of file,
//! raw mode, signals to the foreground program, hang-up, and refusals.

use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

use rt::abi::{err, pty as P, sig};
use rt::{fs, proc, pty, signal, sys};

fn check_all(name: &str, checks: &[bool]) -> bool {
    match checks.iter().position(|ok| !ok) {
        None => true,
        Some(i) => {
            rt::println!("selftest: {}: check {} failed", name, i);
            false
        }
    }
}

/// One read (waits unless the descriptor is non-blocking).
fn read1(fd: usize) -> Result<Vec<u8>, isize> {
    let mut b = alloc::vec![0u8; 8192];
    let n = fs::read_fd(fd, &mut b)?;
    b.truncate(n);
    Ok(b)
}

/// One read of the slave, giving up after 2 s (a failed check must not hang
/// the self-test).
fn rd(fd: usize) -> Result<Vec<u8>, isize> {
    let mut f = [rt::abi::PollFd { fd: fd as i32, events: rt::abi::poll::IN, revents: 0 }];
    if fs::poll(&mut f, Some(2000))? == 0 {
        return Err(-err::ETIMEDOUT);
    }
    read1(fd)
}

/// Everything the master has to read now (master opened non-blocking).
fn drain(m: usize) -> Vec<u8> {
    let mut out = Vec::new();
    while let Ok(b) = read1(m) {
        if b.is_empty() {
            break;
        }
        out.extend(b);
    }
    out
}

fn with_pty(f: impl FnOnce(usize, usize) -> bool) -> bool {
    let Ok((m, s)) = pty::open(pty::MASTER_NONBLOCK) else { return false };
    let r = f(m, s);
    fs::close_fd(s);
    fs::close_fd(m);
    r
}

/// Every check: (name, passed).
pub fn checks() -> [(&'static str, bool); 8] {
    [
        ("pty: lines and echo", with_pty(lines_and_echo)),
        ("pty: line editing", with_pty(editing)),
        ("pty: end of file keeps its place", with_pty(end_of_file)),
        ("pty: raw mode and output newlines", with_pty(raw_mode)),
        ("pty: Ctrl+C and resize reach the program", ctrl_c_and_resize()),
        ("pty: closing the terminal hangs up", hang_up()),
        ("pty: limits", with_pty(limits)),
        ("pty: refusals", refusals()),
    ]
}

fn lines_and_echo(m: usize, s: usize) -> bool {
    let typed = fs::write_fd(m, b"hello\r") == Ok(6);
    let line = rd(s).as_deref() == Ok(&b"hello\n"[..]);
    // Echo, with the newline as CR LF.
    let echo = drain(m) == b"hello\r\n";
    // Two lines typed at once are read one per call.
    let _ = fs::write_fd(m, b"one\ntwo\n");
    let one = rd(s).as_deref() == Ok(&b"one\n"[..]);
    let two = rd(s).as_deref() == Ok(&b"two\n"[..]);
    let tty = pty::is_terminal(m) && pty::is_terminal(s) && pty::mode(s) == Ok(P::DEFAULT_MODE);
    check_all("pty lines", &[typed, line, echo, one, two, tty])
}

fn editing(m: usize, s: usize) -> bool {
    let _ = fs::write_fd(m, b"abx\x7fc\n");
    let erase = rd(s).as_deref() == Ok(&b"abc\n"[..]);
    let _ = fs::write_fd(m, b"junk\x15ok\n");
    let kill = rd(s).as_deref() == Ok(&b"ok\n"[..]);
    // Backspace removes a whole UTF-8 character.
    let _ = fs::write_fd(m, "aé\x7f\n".as_bytes());
    let utf8 = rd(s).as_deref() == Ok(&b"a\n"[..]);
    // Backspace on an empty line does nothing.
    let _ = fs::write_fd(m, b"\x7f\x7fz\n");
    let empty = rd(s).as_deref() == Ok(&b"z\n"[..]);
    // Nothing reaches the reader before Enter.
    let _ = fs::write_fd(m, b"pending");
    let mut f = [rt::abi::PollFd { fd: s as i32, events: rt::abi::poll::IN, revents: 0 }];
    let not_yet = fs::poll(&mut f, Some(0)) == Ok(0);
    let _ = fs::write_fd(m, b"\n");
    let then = rd(s).as_deref() == Ok(&b"pending\n"[..]);
    check_all("pty editing", &[erase, kill, utf8, empty, not_yet, then])
}

fn end_of_file(m: usize, s: usize) -> bool {
    // A line, end of file, another line: read in that order.
    let _ = fs::write_fd(m, b"a\n\x04b\n");
    let first = rd(s).as_deref() == Ok(&b"a\n"[..]);
    let eof = rd(s).as_deref() == Ok(&b""[..]);
    let after = rd(s).as_deref() == Ok(&b"b\n"[..]);
    // Ctrl+D after some text hands the text over without a newline.
    let _ = fs::write_fd(m, b"xy\x04");
    let partial = rd(s).as_deref() == Ok(&b"xy"[..]);
    check_all("pty eof", &[first, eof, after, partial])
}

fn raw_mode(m: usize, s: usize) -> bool {
    // Half a line typed, then raw mode: the half line is input at once.
    let _ = fs::write_fd(m, b"ha");
    let set = pty::set_mode(s, P::ONLCR).is_ok();
    let flushed = rd(s).as_deref() == Ok(&b"ha"[..]);
    let _ = drain(m);
    // Each key arrives alone, unechoed; Ctrl+C is just a byte without ISIG.
    let _ = fs::write_fd(m, b"q\x03");
    let keys = rd(s).as_deref() == Ok(&b"q\x03"[..]);
    let no_echo = drain(m).is_empty();
    // Output newline translation.
    let _ = fs::write_fd(s, b"x\n");
    let crlf = drain(m) == b"x\r\n";
    let _ = pty::set_mode(s, 0);
    let _ = fs::write_fd(s, b"y\n");
    let lf = drain(m) == b"y\n";
    check_all("pty raw", &[set, flushed, keys, no_echo, crlf, lf])
}

static INTS: AtomicU32 = AtomicU32::new(0);
static WINCHES: AtomicU32 = AtomicU32::new(0);

extern "C" fn on_int(_s: u32) {
    INTS.fetch_add(1, Ordering::SeqCst);
}
extern "C" fn on_winch(_s: u32) {
    WINCHES.fetch_add(1, Ordering::SeqCst);
}

/// The child (`selftest pty-child`) runs on the slave; the test types Ctrl+C
/// and resizes the terminal, then types `done`.
fn ctrl_c_and_resize() -> bool {
    let Ok((m, s)) = pty::open(pty::MASTER_NONBLOCK) else { return false };
    let child = proc::spawn_ex("/sys/apps/selftest", &["pty-child"], "", [s as i32, s as i32, s as i32]);
    fs::close_fd(s);
    let Ok(pid) = child else {
        fs::close_fd(m);
        return false;
    };
    let fg = pty::set_foreground(m, pid).is_ok() && pty::foreground(m) == Ok(pid);
    // Wait for the child to say it is ready.
    let mut seen = Vec::new();
    let t0 = rt::time::uptime_ms();
    while !seen.windows(5).any(|w| w == b"ready") && rt::time::uptime_ms() - t0 < 10_000 {
        seen.extend(drain(m));
        rt::time::sleep_ms(10);
    }
    let resized = pty::set_size(m, 30, 100).is_ok() && pty::size(m) == Ok((30, 100));
    let _ = fs::write_fd(m, b"\x03");
    rt::time::sleep_ms(200);
    let _ = fs::write_fd(m, b"done\n");
    let code = proc::wait_timeout(pid, 10_000);
    fs::close_fd(m);
    check_all("pty signals", &[fg, resized, code == Ok(0)])
}

/// Closing the master ends a foreground program that does not handle SIGHUP.
fn hang_up() -> bool {
    let Ok((m, s)) = pty::open(0) else { return false };
    let child = proc::spawn_ex("/sys/apps/selftest", &["pty-wait"], "", [s as i32, s as i32, s as i32]);
    let Ok(pid) = child else {
        fs::close_fd(m);
        fs::close_fd(s);
        return false;
    };
    let _ = pty::set_foreground(m, pid);
    rt::time::sleep_ms(100);
    fs::close_fd(m);
    let killed = proc::wait_timeout(pid, 10_000) == Ok(-(sig::HUP as i32));
    // Our own slave end now reads end of file and cannot write.
    let eof = rd(s).as_deref() == Ok(&b""[..]);
    let eio = fs::write_fd(s, b"x") == Err(-err::EIO);
    fs::close_fd(s);
    check_all("pty hang-up", &[killed, eof, eio])
}

fn limits(m: usize, s: usize) -> bool {
    // A line longer than the limit is cut, and Enter still ends it.
    let long = alloc::vec![b'k'; P::MAX_LINE + 900];
    let _ = fs::write_fd(m, &long);
    let _ = fs::write_fd(m, b"\n");
    let mut got = Vec::new();
    while !got.ends_with(b"\n") {
        match rd(s) {
            Ok(b) if !b.is_empty() => got.extend(b),
            _ => break,
        }
    }
    let cut = got.len() == P::MAX_LINE + 1;
    // A flood of raw keys nobody reads never blocks the typist.
    let _ = drain(m);
    let _ = pty::set_mode(s, 0);
    let flood = alloc::vec![b'f'; 200_000];
    let typed = fs::write_fd(m, &flood) == Ok(flood.len());
    let empty = read1(m) == Err(-err::EAGAIN); // no echo in raw mode
    check_all("pty limits", &[cut, typed, empty])
}

fn refusals() -> bool {
    let (pr, pw) = proc::pipe(0).unwrap_or((998, 997));
    let ctl = |fd: usize, cmd: usize, arg: usize| sys::call3(sys::PTY_CTL, fd, cmd, arg);
    let ok = with_pty(|m, s| {
        check_all(
            "pty refusals",
            &[
                ctl(pr, P::cmd::GET_MODE, 0) == -err::ENOTTY,
                !pty::is_terminal(pw),
                ctl(999, P::cmd::GET_MODE, 0) == -err::EBADF,
                ctl(m, 12345, 0) == -err::EINVAL,
                pty::set_mode(s, 0x8000) == Err(-err::EINVAL),
                ctl(m, P::cmd::SET_SIZE, 0) == -err::EINVAL,
                pty::set_size(m, 5000, 80) == Err(-err::EINVAL),
                pty::set_size(m, 24, 0) == Err(-err::EINVAL),
                ctl(m, P::cmd::SET_SIZE, (1 << 32) | (24 << 16) | 80) == -err::EINVAL,
                pty::set_foreground(m, 0x7fff_fff0) == Err(-err::ESRCH),
                ctl(m, P::cmd::SET_FG, 1 << 33) == -err::EINVAL,
                // The mode did not change through all that.
                pty::mode(m) == Ok(P::DEFAULT_MODE),
                // A non-blocking master with nothing to read.
                read1(m) == Err(-err::EAGAIN),
                sys::call2(sys::PTY_OPEN, 0x1000, 0x80) == -err::EINVAL,
            ],
        )
    });
    fs::close_fd(pr);
    fs::close_fd(pw);
    ok
}

/// Print to the terminal and to the system log.
fn say(s: &str) {
    rt::println!("{}", s);
    rt::log(s);
}

/// Children: `selftest pty-*`.
pub fn child(name: &str) -> i32 {
    match name {
        "pty-child" => {
            signal::handle(sig::INT, on_int).unwrap();
            signal::handle(sig::WINCH, on_winch).unwrap();
            if fs::write_fd(1, b"ready\n").is_err() {
                return 2;
            }
            loop {
                match read1(0) {
                    Ok(l) if l == b"done\n" => {
                        let (i, w) = (INTS.load(Ordering::SeqCst), WINCHES.load(Ordering::SeqCst));
                        return if i == 1 && w == 1 { 0 } else { 10 + (i * 4 + w) as i32 };
                    }
                    Ok(l) if l.is_empty() => return 3, // end of file
                    Ok(_) | Err(_) => {}               // EINTR from a signal, or a stray line
                }
            }
        }
        // Run from the Terminal by the `terminal-pty` boot case; what they print
        // goes to the Terminal window, and also to the system log for the case.
        "pty-info" => {
            if pty::is_terminal(0) {
                let (rows, cols) = pty::size(0).unwrap_or((0, 0));
                let fg = pty::foreground(0) == Ok(proc::getpid());
                say(&alloc::format!("selftest: tty: terminal {}x{}{}", cols, rows, if fg { " foreground" } else { "" }));
            } else {
                say("selftest: tty: not a terminal");
            }
            0
        }
        "pty-rawkeys" => {
            let Ok(old) = pty::mode(0) else { return 2 };
            if pty::set_mode(0, old & !(P::ICANON | P::ECHO | P::ISIG)).is_err() {
                return 3;
            }
            say("selftest: rawkeys: ready");
            // Keys are typed by a person (or the boot case's script): wait up to 10 s.
            let mut got = Vec::new();
            let t0 = rt::time::uptime_ms();
            while got.len() < 5 && rt::time::uptime_ms() - t0 < 10_000 {
                if let Ok(b) = rd(0) {
                    got.extend(b);
                }
            }
            let hex: Vec<alloc::string::String> = got.iter().map(|b| alloc::format!("{:02x}", b)).collect();
            say(&alloc::format!("selftest: rawkeys: {}", hex.join(" ")));
            let _ = pty::set_mode(0, old);
            // Back in line mode: a whole line arrives at once.
            let line = read1(0).unwrap_or_default();
            say(&alloc::format!("selftest: rawkeys: line {:?}", core::str::from_utf8(&line).unwrap_or("?").trim_end()));
            0
        }
        "pty-wait" => {
            let _ = read1(0);
            rt::time::sleep_ms(10_000);
            4
        }
        _ => 1,
    }
}
