//! Descriptor and file calls: `DUP`, `FCNTL`, `FTRUNCATE`, `FSTAT`, `CHDIR`,
//! `GETCWD`, on the RAM file system (`/tmp`) and on ext4 (`/home`), and what
//! they must refuse.

use rt::abi::{err, fcntl, open, seek};
use rt::fs::{self, File};
use rt::{proc, sys};

fn check_all(name: &str, checks: &[bool]) -> bool {
    match checks.iter().position(|ok| !ok) {
        None => true,
        Some(i) => {
            rt::println!("selftest: {}: check {} failed", name, i);
            false
        }
    }
}

/// Every check: (name, passed).
pub fn checks() -> [(&'static str, bool); 10] {
    [
        ("dup / fcntl DUPFD / GETFL", dup_fcntl()),
        ("ftruncate + fstat on /tmp", truncate_on("/tmp/.selftest-trunc")),
        ("ftruncate + fstat on /home", rt::fs::stat("/home").is_err() || truncate_on("/home/.selftest-trunc")),
        ("ftruncate refusals", truncate_refusals()),
        ("chdir / getcwd", crate::run(&["files-cwd"]) == 0),
        ("descriptor calls refuse bad fds", bad_fds()),
        ("symlinks on /tmp", links_on("/tmp/.selftest-links")),
        ("symlinks on /home (ext4)", rt::fs::stat("/home").is_err() || links_on("/home/.selftest-links")),
        ("symlink refusals and loops", link_refusals("/tmp/.selftest-badlinks")),
        ("remove/copy keep link targets", tree_ops_keep_targets()),
    ]
}

fn dup_fcntl() -> bool {
    let Ok((r, w)) = proc::pipe(0) else { return false };
    let d = fs::dup(w);
    let d2 = sys::call3(sys::FCNTL, w, fcntl::DUPFD, 40);
    // Writing through the copies reaches the same pipe.
    let wrote = d.is_ok_and(|d| fs::write_fd(d, b"a") == Ok(1)) && d2 >= 40 && fs::write_fd(d2 as usize, b"b") == Ok(1);
    let mut buf = [0u8; 4];
    let got = fs::read_fd(r, &mut buf) == Ok(2) && &buf[..2] == b"ab";
    let flags = [sys::call3(sys::FCNTL, r, fcntl::GETFL, 0) == open::READ as isize, sys::call3(sys::FCNTL, w, fcntl::GETFL, 0) == open::WRITE as isize];
    let lowest = d.is_ok_and(|d| d < 40);
    for fd in [Some(r), Some(w), d.ok(), (d2 >= 0).then_some(d2 as usize)].into_iter().flatten() {
        fs::close_fd(fd);
    }
    check_all("dup", &[wrote, got, flags[0], flags[1], lowest])
}

fn truncate_on(path: &str) -> bool {
    let Ok(f) = File::open(path, open::READ | open::WRITE | open::CREATE | open::TRUNCATE) else { return false };
    let wrote = f.write(b"hello world") == Ok(11);
    let shrink = f.set_len(5).is_ok() && f.stat().is_ok_and(|s| s.size == 5);
    // Growing fills with zeros (sparse on ext4).
    let grow = f.set_len(1 << 20).is_ok() && f.stat().is_ok_and(|s| s.size == 1 << 20);
    let mut buf = [0xffu8; 8];
    let content = f.seek(0, seek::SET) == Ok(0) && f.read(&mut buf) == Ok(8) && &buf == b"hello\0\0\0";
    let mut tail = [0xffu8; 4];
    let zero_tail = f.seek((1 << 20) - 4, seek::SET).is_ok() && f.read(&mut tail) == Ok(4) && tail == [0; 4];
    let back = f.set_len(0).is_ok() && f.stat().is_ok_and(|s| s.size == 0);
    drop(f);
    let _ = fs::remove(path);
    check_all(path, &[wrote, shrink, grow, content, zero_tail, back])
}

fn truncate_refusals() -> bool {
    let path = "/tmp/.selftest-trunc-ro";
    let _ = fs::write(path, b"x");
    let ro = File::open(path, open::READ);
    let read_only = ro.as_ref().is_ok_and(|f| f.set_len(0) == Err(-err::EBADF));
    drop(ro);
    let rw = File::open(path, open::READ | open::WRITE);
    // Sizes no file system can hold must fail at once, not try to allocate.
    let huge = rw.as_ref().is_ok_and(|f| f.set_len(1 << 62) == Err(-err::ENOSPC) && f.set_len(u64::MAX) == Err(-err::ENOSPC));
    let unchanged = rw.as_ref().is_ok_and(|f| f.stat().is_ok_and(|s| s.size == 1));
    drop(rw);
    let _ = fs::remove(path);
    let home_huge = match File::open("/home/.selftest-huge", open::READ | open::WRITE | open::CREATE | open::TRUNCATE) {
        Ok(f) => {
            let r = f.set_len(1 << 62).is_err();
            drop(f);
            let _ = fs::remove("/home/.selftest-huge");
            r
        }
        Err(_) => true, // no /home disk
    };
    let Ok((r, w)) = proc::pipe(0) else { return false };
    let pipe = sys::call2(sys::FTRUNCATE, w, 0) == -err::EINVAL;
    fs::close_fd(r);
    fs::close_fd(w);
    check_all("ftruncate refusals", &[read_only, huge, unchanged, home_huge, pipe])
}

fn bad_fds() -> bool {
    let mut st = rt::abi::Stat::default();
    let p = &mut st as *mut rt::abi::Stat as usize;
    check_all(
        "bad fds",
        &[
            sys::call1(sys::DUP, 999) == -err::EBADF,
            sys::call1(sys::DUP, usize::MAX) == -err::EBADF,
            sys::call3(sys::FCNTL, 999, fcntl::GETFL, 0) == -err::EBADF,
            sys::call2(sys::FSTAT, 999, p) == -err::EBADF,
            sys::call2(sys::FTRUNCATE, 999, 0) == -err::EBADF,
            // DUPFD at or past the table size.
            sys::call3(sys::FCNTL, dup_source(), fcntl::DUPFD, 64) == -err::EINVAL,
            sys::call3(sys::FCNTL, dup_source(), fcntl::DUPFD, usize::MAX) == -err::EINVAL,
            fcntl_bad_cmd(),
            table_full(),
        ],
    )
}

/// A descriptor that surely exists: a fresh pipe end (leaked on purpose; the
/// process ends soon).
fn dup_source() -> usize {
    proc::pipe(0).map(|(r, _)| r).unwrap_or(0)
}

fn fcntl_bad_cmd() -> bool {
    let fd = dup_source();
    sys::call3(sys::FCNTL, fd, 12345, 0) == -err::EINVAL
}

/// With every descriptor in use, DUP gives EMFILE (and nothing breaks).
fn table_full() -> bool {
    let Ok((r, w)) = proc::pipe(0) else { return false };
    let mut extra = alloc::vec::Vec::new();
    let full = loop {
        match fs::dup(w) {
            Ok(fd) => extra.push(fd),
            Err(e) => break e == -err::EMFILE,
        }
        if extra.len() > 100 {
            break false;
        }
    };
    for fd in extra {
        fs::close_fd(fd);
    }
    fs::close_fd(r);
    fs::close_fd(w);
    full
}

/// Child `selftest files-cwd`: the working directory is per process.
pub fn cwd_child() -> i32 {
    let start = fs::getcwd();
    let ok = [
        fs::chdir("/tmp").is_ok(),
        fs::getcwd().as_deref() == Ok("/tmp"),
        // A relative path now lands in /tmp.
        fs::write(".selftest-rel", b"r").is_ok() && fs::read("/tmp/.selftest-rel").as_deref() == Ok(&b"r"[..]),
        fs::chdir("..").is_ok() && fs::getcwd().as_deref() == Ok("/"),
        fs::chdir("/tmp/.selftest-rel") == Err(-err::ENOTDIR),
        fs::chdir("/no/such/dir") == Err(-err::ENOENT),
        fs::getcwd().as_deref() == Ok("/"),
        // Too small a buffer: ERANGE, nothing written past it.
        {
            let _ = fs::chdir("/tmp");
            let mut b = [0u8; 2];
            sys::call2(sys::GETCWD, b.as_mut_ptr() as usize, b.len()) == -err::ERANGE && b == [0, 0]
        },
        // Not UTF-8: refused, the caller lives on.
        {
            let bad = [b'/', 0xff];
            sys::call2(sys::CHDIR, bad.as_ptr() as usize, bad.len()) == -err::EINVAL
        },
        start.is_ok(),
    ];
    let _ = fs::remove("/tmp/.selftest-rel");
    (!check_all("files-cwd", &ok)) as i32
}

/// Links to a file and to a directory, relative and absolute targets, a link
/// through a link, and removal of the link only.
fn links_on(dir: &str) -> bool {
    let _ = fs::remove_all(dir);
    let p = |n: &str| alloc::format!("{}/{}", dir, n);
    let ok = [
        fs::mkdir(dir).is_ok(),
        fs::mkdir(&p("sub")).is_ok(),
        fs::write(&p("sub/data.txt"), b"linked").is_ok(),
        fs::symlink("sub/data.txt", &p("rel")).is_ok(),
        fs::symlink(&p("sub"), &p("abs-dir")).is_ok(),
        fs::symlink("rel", &p("chain")).is_ok(),
        fs::read(&p("rel")).as_deref() == Ok(&b"linked"[..]),
        fs::read(&p("abs-dir/data.txt")).as_deref() == Ok(&b"linked"[..]),
        fs::read(&p("chain")).as_deref() == Ok(&b"linked"[..]),
        fs::read_link(&p("rel")).as_deref() == Ok("sub/data.txt"),
        fs::read_link(&p("chain")).as_deref() == Ok("rel"),
        // stat follows the link.
        fs::stat(&p("rel")).is_ok_and(|s| s.size == 6 && s.is_link == 0),
        fs::stat(&p("abs-dir")).is_ok_and(|s| s.is_dir != 0),
        // Writing through a link changes the target.
        fs::write(&p("chain"), b"through").is_ok() && fs::read(&p("sub/data.txt")).as_deref() == Ok(&b"through"[..]),
        // Removing a link leaves the target.
        fs::remove(&p("rel")).is_ok() && fs::read(&p("sub/data.txt")).is_ok() && fs::read(&p("chain")) == Err(-err::ENOENT),
    ];
    let _ = fs::remove_all(dir);
    check_all(dir, &ok)
}

fn link_refusals(dir: &str) -> bool {
    let _ = fs::remove_all(dir);
    let p = |n: &str| alloc::format!("{}/{}", dir, n);
    let _ = fs::mkdir(dir);
    let _ = fs::write(&p("file"), b"x");
    let mut small = [0u8; 2];
    let ok = [
        // A loop of two, and a link to itself: ELOOP, not a hang.
        fs::symlink("b", &p("a")).is_ok() && fs::symlink("a", &p("b")).is_ok(),
        fs::read(&p("a")) == Err(-err::ELOOP),
        fs::symlink("self", &p("self")).is_ok() && fs::stat(&p("self")).err() == Some(-err::ELOOP),
        // A dangling link.
        fs::symlink("nowhere", &p("dangling")).is_ok() && fs::read(&p("dangling")) == Err(-err::ENOENT),
        fs::read_link(&p("dangling")).as_deref() == Ok("nowhere"),
        // Over an existing name, an empty target, readlink of a plain file.
        fs::symlink("x", &p("file")) == Err(-err::EEXIST),
        fs::symlink("", &p("empty")) == Err(-err::EINVAL),
        // An empty argument with a dangling pointer (what Rust passes for
        // `""`) is read as empty, never as a bad pointer that kills the caller.
        {
            let l = p("empty2");
            sys::call4(sys::SYMLINK, 1, 0, l.as_ptr() as usize, l.len()) == -err::EINVAL
        },
        fs::read_link(&p("file")) == Err(-err::EINVAL),
        fs::read_link(&p("missing")) == Err(-err::ENOENT),
        // Too small a buffer: ERANGE.
        {
            let l = p("dangling");
            sys::call4(sys::READLINK, l.as_ptr() as usize, l.len(), small.as_mut_ptr() as usize, small.len()) == -err::ERANGE
        },
        // A target longer than a path may be.
        {
            let t = alloc::vec![b'y'; 5000];
            let l = p("long");
            sys::call4(sys::SYMLINK, t.as_ptr() as usize, t.len(), l.as_ptr() as usize, l.len()) == -err::ENAMETOOLONG
        },
        // Removing the loop works (unlink does not follow the last link).
        fs::remove(&p("a")).is_ok() && fs::remove(&p("b")).is_ok(),
    ];
    let _ = fs::remove_all(dir);
    check_all("symlink refusals", &ok)
}

/// Deleting or copying a folder that contains links (one to a folder outside
/// it, one dangling, one pointing at its own parent) acts on the links, never
/// on what they point to.
fn tree_ops_keep_targets() -> bool {
    let (outside, tree, copy) = ("/tmp/.selftest-outside", "/tmp/.selftest-tree", "/tmp/.selftest-tree-copy");
    for d in [outside, tree, copy] {
        let _ = fs::remove_all(d);
    }
    let setup = fs::mkdir(outside).is_ok()
        && fs::write("/tmp/.selftest-outside/keep.txt", b"keep").is_ok()
        && fs::mkdir(tree).is_ok()
        && fs::symlink(outside, "/tmp/.selftest-tree/to-outside").is_ok()
        && fs::symlink("nowhere", "/tmp/.selftest-tree/dangling").is_ok()
        && fs::symlink("..", "/tmp/.selftest-tree/up").is_ok();
    let lstat_link = fs::lstat("/tmp/.selftest-tree/to-outside").is_ok_and(|s| s.is_link != 0);
    let copied = fs::copy(tree, copy).is_ok()
        && fs::read_link("/tmp/.selftest-tree-copy/to-outside").as_deref() == Ok(outside)
        && fs::read_link("/tmp/.selftest-tree-copy/up").as_deref() == Ok("..");
    let removed = fs::remove_all(tree).is_ok() && fs::remove_all(copy).is_ok() && fs::stat(tree).is_err();
    let kept = fs::read("/tmp/.selftest-outside/keep.txt").as_deref() == Ok(&b"keep"[..]);
    let _ = fs::remove_all(outside);
    check_all("tree ops", &[setup, lstat_link, copied, removed, kept])
}
