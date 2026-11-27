//! A first program with Rust's standard library on Ochre: arguments,
//! printing, collections, clocks, files and folders, and the refusals the
//! file system gives (each checked; the result goes to the system log).
use std::collections::HashMap;
use std::fs;
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::os::ochre::log;
use std::time::{Duration, Instant, SystemTime};

mod procs;
mod threads;

fn check(name: &str, ok: bool, failed: &mut u32) {
    log(&format!("hello: {name}: {}", if ok { "ok" } else { "FAILED" }));
    if !ok {
        *failed += 1;
    }
}

/// UDP and listener checks of `hello --net HOST:PORT UDP_PORT` (the UDP port
/// echoes each datagram with "echo:" in front).
fn net_more(host: &str, udp_port: u16, check: &mut impl FnMut(&str, bool)) {
    use std::io::ErrorKind;
    use std::net::{SocketAddr, TcpListener, ToSocketAddrs, UdpSocket};
    let to: SocketAddr = match (host, udp_port).to_socket_addrs().ok().and_then(|mut a| a.next()) {
        Some(a) => a,
        None => return check("echo server address", false),
    };
    let u = UdpSocket::bind("0.0.0.0:0");
    check("UdpSocket bound to a free port", u.as_ref().is_ok_and(|u| u.local_addr().is_ok_and(|a| a.port() != 0)));
    let Ok(u) = u else { return };
    let _ = u.set_read_timeout(Some(Duration::from_secs(5)));
    let mut buf = [0u8; 64];
    let sent = u.send_to(b"ping-ochre", to);
    let got = u.recv_from(&mut buf);
    check("UDP send_to / recv_from round trip", sent.is_ok_and(|n| n == 10) && got.as_ref().is_ok_and(|&(n, from)| &buf[..n] == b"echo:ping-ochre" && from == to));
    // Cut to the buffer: the rest of the datagram is dropped.
    let mut small = [0u8; 4];
    let _ = u.send_to(b"longer", to);
    check("UDP datagram cut to the buffer", u.recv_from(&mut small).is_ok_and(|(n, _)| n == 4 && &small == b"echo"));
    check("UDP datagram over 1472 bytes refused", u.send_to(&[0u8; 2000], to).is_err());
    check("zero timeout refused", u.set_read_timeout(Some(Duration::ZERO)).is_err_and(|e| e.kind() == ErrorKind::InvalidInput));
    let _ = u.set_read_timeout(Some(Duration::from_millis(300)));
    let t = Instant::now();
    let r = u.recv_from(&mut buf);
    check("UDP read timeout", r.is_err() && t.elapsed() >= Duration::from_millis(250) && t.elapsed() < Duration::from_secs(3));
    let _ = u.set_nonblocking(true);
    check("UDP non-blocking read", u.recv_from(&mut buf).is_err_and(|e| e.kind() == ErrorKind::WouldBlock));
    let _ = u.set_nonblocking(false);
    let _ = u.set_read_timeout(Some(Duration::from_secs(5)));
    let c = UdpSocket::bind("0.0.0.0:0").and_then(|c| {
        c.set_read_timeout(Some(Duration::from_secs(5)))?;
        c.connect(to)?;
        c.send(b"hi")?;
        let n = c.recv(&mut buf)?;
        Ok(n == 7 && &buf[..7] == b"echo:hi" && c.peer_addr()? == to)
    });
    check("connected UDP send / recv", c.is_ok_and(|ok| ok));
    let port = u.local_addr().map(|a| a.port()).unwrap_or(0);
    check("UDP port already bound refused", UdpSocket::bind(("0.0.0.0", port)).is_err_and(|e| e.kind() == ErrorKind::AddrInUse));
    check("unconnected UDP send refused", u.send(b"x").is_err_and(|e| e.kind() == ErrorKind::NotConnected));
    // Listeners.
    let l = TcpListener::bind("0.0.0.0:0");
    check("TcpListener bound to a free port", l.as_ref().is_ok_and(|l| l.local_addr().is_ok_and(|a| a.port() != 0)));
    let Ok(l) = l else { return };
    let lp = l.local_addr().map(|a| a.port()).unwrap_or(0);
    check("TCP port already listening refused", TcpListener::bind(("0.0.0.0", lp)).is_err_and(|e| e.kind() == ErrorKind::AddrInUse));
    let _ = l.set_nonblocking(true);
    check("accept without a connection would block", l.accept().is_err_and(|e| e.kind() == ErrorKind::WouldBlock));
    drop(l);
    check("port free again after the listener closed", TcpListener::bind(("0.0.0.0", lp)).is_ok());
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    // Child modes used by the process checks.
    match args.get(1).map(|s| s.as_str()) {
        Some("--echo") => {
            println!("echo: {:?}", &args[2..]);
            return;
        }
        Some("--exit") => std::process::exit(args.get(2).and_then(|s| s.parse().ok()).unwrap_or(1)),
        Some("--cat") => {
            let mut s = String::new();
            let _ = std::io::Read::read_to_string(&mut std::io::stdin(), &mut s);
            print!("{s}");
            eprintln!("cat: done");
            return;
        }
        Some("--pwd") => {
            println!("{}", std::env::current_dir().map(|p| p.display().to_string()).unwrap_or_default());
            return;
        }
        Some("--net") => {
            // `hello --net HOST:PORT`: TCP with std::net against a test server.
            let target = args.get(2).cloned().unwrap_or_default();
            let mut failed = 0;
            let mut check = |name: &str, ok: bool| {
                std::os::ochre::log(&format!("hello: net {name}: {}", if ok { "ok" } else { "FAILED" }));
                failed += !ok as u32;
            };
            use std::io::{Read, Write};
            use std::net::{TcpStream, ToSocketAddrs};
            let page = TcpStream::connect(target.as_str()).and_then(|mut s| {
                s.write_all(b"GET / HTTP/1.0\r\nHost: test\r\n\r\n")?;
                let mut v = String::new();
                s.read_to_string(&mut v)?;
                Ok(v)
            });
            check("GET over TcpStream", page.as_ref().is_ok_and(|p| p.starts_with("HTTP/1.") && p.contains("ochre-http-ok")));
            if let Ok(mut s) = TcpStream::connect(target.as_str()) {
                use std::io::ErrorKind;
                let mut b = [0u8; 16];
                check("TCP reads wait without a limit by default", s.read_timeout().is_ok_and(|t| t.is_none()));
                check("zero TCP timeout refused", s.set_read_timeout(Some(Duration::ZERO)).is_err_and(|e| e.kind() == ErrorKind::InvalidInput));
                let _ = s.set_read_timeout(Some(Duration::from_millis(300)));
                let t = Instant::now();
                let r = s.read(&mut b);
                check("TCP read timeout", r.is_err() && t.elapsed() >= Duration::from_millis(250) && t.elapsed() < Duration::from_secs(3));
                check("TCP read timeout reported", s.read_timeout().is_ok_and(|t| t == Some(Duration::from_millis(300))));
                let _ = s.set_nonblocking(true);
                check("TCP non-blocking read", s.read(&mut b).is_err_and(|e| e.kind() == ErrorKind::WouldBlock));
                let _ = s.set_nonblocking(false);
                let _ = s.set_read_timeout(Some(Duration::from_secs(10)));
                // Half-close: the request, then shutdown(Write); the answer still arrives.
                let mut page = String::new();
                let half = s.write_all(b"GET / HTTP/1.0\r\nHost: test\r\n\r\n").and_then(|_| s.shutdown(std::net::Shutdown::Write)).and_then(|_| s.read_to_string(&mut page));
                check("reading after shutdown(Write)", half.is_ok() && page.contains("ochre-http-ok"));
                check("writing after shutdown(Write) refused", s.write(b"x").is_err());
            }
            if let Ok(mut s) = TcpStream::connect(target.as_str()) {
                let mut b = [0u8; 16];
                check("shutdown(Read): reads end at once", s.shutdown(std::net::Shutdown::Read).is_ok() && s.read(&mut b).is_ok_and(|n| n == 0));
            }
            let host = target.rsplit_once(':').map(|(h, _)| h.to_string()).unwrap_or_default();
            check("closed port refused", TcpStream::connect((host.as_str(), 1)).is_err());
            check("port 0 refused", TcpStream::connect((host.as_str(), 0)).is_err_and(|e| e.kind() == std::io::ErrorKind::InvalidInput));
            check("bad host name refused", ("no such host.invalid", 80).to_socket_addrs().is_err());
            check("empty host name refused", ("", 80).to_socket_addrs().is_err());
            if let Some(udp_port) = args.get(3).and_then(|p| p.parse::<u16>().ok()) {
                net_more(&host, udp_port, &mut check);
            }
            std::os::ochre::log(&format!("hello: net checks {}", if failed == 0 { "PASS".to_string() } else { format!("FAILED ({failed})") }));
            std::process::exit(if failed == 0 { 0 } else { 1 });
        }
        Some("--serve") => {
            // `hello --serve PORT N`: a TcpListener answering N connections,
            // each one line back as "echo: <line>".
            use std::io::{BufRead, BufReader, Write};
            let port: u16 = args.get(2).and_then(|p| p.parse().ok()).unwrap_or(8090);
            let n: usize = args.get(3).and_then(|p| p.parse().ok()).unwrap_or(1);
            let l = match std::net::TcpListener::bind(("0.0.0.0", port)) {
                Ok(l) => l,
                Err(e) => {
                    std::os::ochre::log(&format!("hello: serve: bind: {e}"));
                    std::process::exit(1);
                }
            };
            std::os::ochre::log(&format!("hello: listening on {}", l.local_addr().map(|a| a.port()).unwrap_or(0)));
            for _ in 0..n {
                let (mut c, peer) = match l.accept() {
                    Ok(x) => x,
                    Err(e) => {
                        std::os::ochre::log(&format!("hello: serve: accept: {e}"));
                        std::process::exit(1);
                    }
                };
                let mut line = String::new();
                let _ = BufReader::new(&c).read_line(&mut line);
                let _ = c.write_all(format!("echo: {}\n", line.trim()).as_bytes());
                std::os::ochre::log(&format!("hello: served {} ({})", peer.ip(), line.trim()));
            }
            std::os::ochre::log("hello: serve done");
            return;
        }
        Some("--sleep") => {
            std::thread::sleep(Duration::from_secs(30));
            return;
        }
        _ => {}
    }
    println!("hello from std on Ochre, args: {:?}", &args[1..]);
    log(&format!("hello: args {:?}", &args[1..]));
    let mut failed = 0;
    let f = &mut failed;

    let mut m = HashMap::new();
    for w in ["a", "b", "a"] {
        *m.entry(w).or_insert(0) += 1;
    }
    check("HashMap", m["a"] == 2 && m["b"] == 1, f);
    let t = Instant::now();
    std::thread::sleep(Duration::from_millis(20));
    check("Instant and sleep", t.elapsed() >= Duration::from_millis(20), f);
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default();
    check("SystemTime after 2020", now.as_secs() > 1_577_836_800, f);

    // Files.
    let dir = std::env::temp_dir().join("std-test");
    let _ = fs::remove_dir_all(&dir);
    check("create_dir", fs::create_dir(&dir).is_ok(), f);
    let p = dir.join("a.txt");
    check("write", fs::write(&p, "hello, ไทย\n").is_ok(), f);
    check("read_to_string", fs::read_to_string(&p).ok().as_deref() == Some("hello, ไทย\n"), f);
    let mut file = fs::OpenOptions::new().append(true).open(&p).unwrap();
    check("append", file.write_all(b"more\n").is_ok(), f);
    drop(file);
    let mut file = fs::File::open(&p).unwrap();
    let mut s = String::new();
    file.seek(SeekFrom::Start(7)).unwrap();
    file.read_to_string(&mut s).unwrap();
    check("seek and read", s == "ไทย\nmore\n", f);
    let len = "hello, ไทย\nmore\n".len() as u64; // 22 bytes: Thai letters are 3 bytes each
    check("metadata", fs::metadata(&p).map(|m| m.len() == len && m.is_file()).unwrap_or(false), f);
    check("rename", fs::rename(&p, dir.join("b.txt")).is_ok(), f);
    check("copy", fs::copy(dir.join("b.txt"), dir.join("c.txt")).ok() == Some(len), f);
    let mut names: Vec<String> = fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    names.sort();
    check("read_dir", names == ["b.txt", "c.txt"], f);
    check("current_dir", std::env::set_current_dir(&dir).is_ok() && std::env::current_dir().ok() == Some(dir.clone()), f);
    check("relative path", fs::read("c.txt").map(|d| d.len() as u64).ok() == Some(len), f);

    // Refusals.
    let kind = |r: std::io::Result<()>| r.err().map(|e| e.kind());
    check("missing file is NotFound", kind(fs::File::open("/nowhere/x").map(|_| ())) == Some(ErrorKind::NotFound), f);
    check("create_new on an existing file", kind(fs::OpenOptions::new().write(true).create_new(true).open("c.txt").map(|_| ())) == Some(ErrorKind::AlreadyExists), f);
    check("remove_file of a folder", fs::remove_file(&dir).is_err(), f);
    check("remove_dir of a file", fs::remove_dir("c.txt").is_err(), f);
    check("read_dir of a file", fs::read_dir("c.txt").is_err(), f);
    check("write in /sys", fs::write("/sys/nope.txt", "x").is_err(), f);
    check("open without read or write", fs::OpenOptions::new().open("c.txt").is_err(), f);
    check("remove_dir_all", fs::remove_dir_all(&dir).is_ok() && !dir.exists(), f);

    threads::run(&mut |name, ok| check(name, ok, f));
    procs::run(&mut |name, ok| check(name, ok, f));

    eprintln!("std checks: {} failed", failed);
    log(&format!("hello: std checks {}", if failed == 0 { "PASS".to_string() } else { format!("FAILED ({failed})") }));
    std::process::exit(if failed == 0 { 0 } else { 1 });
}
