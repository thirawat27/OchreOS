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
            let host = target.rsplit_once(':').map(|(h, _)| h.to_string()).unwrap_or_default();
            check("closed port refused", TcpStream::connect((host.as_str(), 1)).is_err());
            check("port 0 refused", TcpStream::connect((host.as_str(), 0)).is_err_and(|e| e.kind() == std::io::ErrorKind::InvalidInput));
            check("bad host name refused", ("no such host.invalid", 80).to_socket_addrs().is_err());
            check("empty host name refused", ("", 80).to_socket_addrs().is_err());
            std::os::ochre::log(&format!("hello: net checks {}", if failed == 0 { "PASS".to_string() } else { format!("FAILED ({failed})") }));
            std::process::exit(if failed == 0 { 0 } else { 1 });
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
