//! rtest: exercises Rust std on Ochre's Linux personality: stdout, args,
//! environment, files, directories, threads with locks and channels, time,
//! hashing (random seeds) and stdin. Prints "rtest: PASS" on success.

use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant, SystemTime};

fn main() {
    let mut fails = 0;
    let mut check = |ok: bool, what: String| {
        println!("  {} {}", if ok { "ok  " } else { "FAIL" }, what);
        if !ok {
            fails += 1;
        }
    };
    let args: Vec<String> = std::env::args().collect();
    println!("rtest: hello from Rust std on {} ({} args: {:?})", std::env::consts::ARCH, args.len(), args);
    check(std::env::var("HOME").is_ok(), format!("HOME={:?}", std::env::var("HOME")));
    check(std::env::current_dir().is_ok(), format!("cwd {:?}", std::env::current_dir()));

    // Files and directories.
    let dir = "/tmp/rtest";
    let _ = std::fs::remove_dir_all(dir);
    check(std::fs::create_dir_all(format!("{dir}/sub")).is_ok(), "create_dir_all".into());
    let text: String = (0..50).map(|i| format!("row {i}\n")).collect();
    check(std::fs::write(format!("{dir}/data.txt"), &text).is_ok(), "fs::write".into());
    let back = std::fs::read_to_string(format!("{dir}/data.txt")).unwrap_or_default();
    check(back == text, format!("read_to_string: {} bytes", back.len()));
    let meta = std::fs::metadata(format!("{dir}/data.txt"));
    check(meta.as_ref().map(|m| m.len() as usize == text.len() && m.is_file()).unwrap_or(false), "metadata".into());
    let names: Vec<String> = std::fs::read_dir(dir).map(|r| r.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).collect()).unwrap_or_default();
    check(names.contains(&"data.txt".to_string()) && names.contains(&"sub".to_string()), format!("read_dir: {names:?}"));
    check(std::fs::rename(format!("{dir}/data.txt"), format!("{dir}/sub/moved.txt")).is_ok(), "rename".into());
    check(std::fs::remove_dir_all(dir).is_ok() && std::fs::metadata(dir).is_err(), "remove_dir_all".into());
    let out = format!("written by rtest ({})\n", std::env::consts::ARCH);
    check(std::fs::write("/home/linux/rtest-out.txt", &out).is_ok(), "write /home/linux/rtest-out.txt".into());

    // Threads: a shared counter and a channel.
    let counter = Arc::new(Mutex::new(0u64));
    let (tx, rx) = mpsc::channel();
    let handles: Vec<_> = (0..4)
        .map(|i| {
            let c = counter.clone();
            let tx = tx.clone();
            std::thread::spawn(move || {
                for _ in 0..50_000 {
                    *c.lock().unwrap() += 1;
                }
                tx.send(i * 10).unwrap();
                i
            })
        })
        .collect();
    drop(tx);
    let ids: u64 = handles.into_iter().map(|h| h.join().unwrap_or(100)).sum();
    let msgs: u64 = rx.iter().sum();
    check(*counter.lock().unwrap() == 200_000 && ids == 6 && msgs == 60, format!("4 threads: counter {}, ids {ids}, messages {msgs}", counter.lock().unwrap()));
    println!("  threads available: {:?}", std::thread::available_parallelism().map(|n| n.get()));

    // Time.
    let t0 = Instant::now();
    std::thread::sleep(Duration::from_millis(30));
    let dt = t0.elapsed();
    check(dt >= Duration::from_millis(28) && dt < Duration::from_secs(1), format!("sleep 30 ms took {dt:?}"));
    let since = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    check(since > 1_600_000_000, format!("unix time {since}"));

    // Hashing uses random keys from getrandom.
    let mut h = HashMap::new();
    for i in 0..1000 {
        h.insert(i, i * i);
    }
    check(h.len() == 1000 && h[&31] == 961, "HashMap".into());
    let v: Vec<u32> = (0..100_000).rev().collect();
    let mut s = v.clone();
    s.sort();
    check(s[0] == 0 && s[99_999] == 99_999, "sort 100k".into());

    println!("rtest: {} ({} failures)", if fails == 0 { "PASS" } else { "FAIL" }, fails);
    println!("rtest: type lines (Ctrl+D ends)");
    let _ = std::io::stdout().flush();
    let mut n = 0;
    let mut words = 0;
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        n += 1;
        words += line.split_whitespace().count();
        println!("rtest: stdin line {n}: {} chars, reversed: {}", line.chars().count(), line.chars().rev().collect::<String>());
    }
    println!("rtest: stdin closed after {n} lines, {words} words");
    std::process::exit(if fails == 0 { 0 } else { 1 });
}
